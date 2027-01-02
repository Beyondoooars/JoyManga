//! 登录凭据（账号与密码）的本地加密存储。
//!
//! `config.json` 是明文 JSON，直接写账号或密码会让任何能读到文件的工具（备份、
//! 文件管理器、云同步）看到明文。这里用 AES-256-GCM 加密后以 `enc:v1:<base64>`
//! 形式落盘：
//!
//! - 密钥由本机随机安装盐（`.credential-salt`）经 HKDF-SHA256 派生，换设备无法解密；
//! - 每次加密使用新的随机 nonce，相同密码两次加密的密文不同；
//! - 解密失败（密钥变化、文件被改）返回错误而非静默清空，由调用方决定如何提示；
//! - 历史明文账号/密码原样读出，保存时自动转为密文；同时兼容将 `v0.4.0` 遗留的
//!   `credentials.json` 本机加密凭据一次性无感迁回 `config.json`。
//!
//! 加密与派生的底层算法都来自 `ring`（AES-256-GCM、HKDF-SHA256），不自行实现。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, ensure, Context};
use base64::engine::general_purpose;
use base64::Engine as _;
use parking_lot::RwLock;
use ring::aead;
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;

/// 密文前缀。带版本号，方便以后换算法时识别旧格式。
const CIPHER_PREFIX: &str = "enc:v1:";
/// GCM nonce 长度（96 位，`ring` 要求）。
const NONCE_LEN: usize = 12;
/// GCM 认证标签长度。
const TAG_LEN: usize = 16;
const SALT_FILE_NAME: &str = ".credential-salt";
const LEGACY_V040_VAULT_FILE: &str = "credentials.json";
const AAD_DEVICE_V2: &[u8] = b"joymanga:vault:v2:device";

/// 本次安装生成的随机凭据盐（`<base64>|<os>`），避免 Android 等无 HOME 环境下所有设备共用同一密钥。
static INSTALL_SALT: RwLock<Option<String>> = RwLock::new(None);

/// 旧版本使用的环境变量派生盐；初始化前（单测）与历史配置升级解密兜底沿用它。
fn legacy_machine_salt() -> String {
    let base = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| "joymanga".to_string());
    format!("{base}|{}", std::env::consts::OS)
}

fn active_machine_salt() -> String {
    INSTALL_SALT
        .read()
        .clone()
        .unwrap_or_else(legacy_machine_salt)
}

fn load_or_create_install_salt(base_dir: &Path) -> Option<String> {
    let salt_path = base_dir.join(SALT_FILE_NAME);
    if let Ok(existing) = std::fs::read_to_string(&salt_path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Some(format!("{trimmed}|{}", std::env::consts::OS));
        }
    }
    let mut raw = [0u8; 32];
    if SystemRandom::new().fill(&mut raw).is_err() {
        tracing::warn!("生成随机凭据盐失败，沿用环境变量派生");
        return None;
    }
    let encoded = general_purpose::URL_SAFE_NO_PAD.encode(raw);
    if let Err(error) = crate::atomic_fs::write(&salt_path, &encoded) {
        tracing::warn!(error = %error, "写入安装凭据盐失败，沿用环境变量派生");
        return None;
    }
    Some(format!("{encoded}|{}", std::env::consts::OS))
}

/// 在应用配置目录初始化本机随机安装盐（存在则读取，不存在则生成并原子落盘）。
/// 落盘失败时保持回退旧盐，避免只读环境下写入内存盐后下次启动无法解密。
pub fn init_install_salt(base_dir: &Path) {
    if let Some(salt) = load_or_create_install_salt(base_dir) {
        *INSTALL_SALT.write() = Some(salt);
    }
}

pub fn is_encrypted(stored: &str) -> bool {
    stored.starts_with(CIPHER_PREFIX)
}

/// `hkdf` 要求实现 `KeyType`，这里只需要固定的 32 字节。
struct KeyLength;
impl hkdf::KeyType for KeyLength {
    fn len(&self) -> usize {
        32
    }
}

fn derive_hkdf_key(
    machine: &str,
    domain_salt: &[u8],
    info_label: &[u8],
) -> anyhow::Result<[u8; 32]> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, machine.as_bytes());
    let material = salt.extract(domain_salt);
    let info: [&[u8]; 1] = [info_label];
    let okm = material
        .expand(&info, KeyLength)
        .map_err(|_| anyhow!("派生凭据密钥失败"))?;
    let mut key = [0u8; 32];
    okm.fill(&mut key)
        .map_err(|_| anyhow!("派生凭据密钥失败"))?;
    Ok(key)
}

/// 由本机标识经 HKDF-SHA256 派生 v1 密钥。
fn derive_key(machine: &str) -> anyhow::Result<aead::LessSafeKey> {
    let key = derive_hkdf_key(machine, b"joymanga-credential-v1", b"config-password")?;
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, &key)
        .map_err(|_| anyhow!("初始化加密算法失败"))?;
    Ok(aead::LessSafeKey::new(unbound))
}

/// 加密凭据；空字符串原样返回（不给空密码造密文，方便识别"未保存"）。
pub fn encrypt(plaintext: &str, machine: &str) -> anyhow::Result<String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let key = derive_key(machine)?;
    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| anyhow!("生成加密随机数失败"))?;
    let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.as_bytes().to_vec();
    key.seal_in_place_append_tag(
        nonce,
        aead::Aad::from(CIPHER_PREFIX.as_bytes()),
        &mut in_out,
    )
    .map_err(|_| anyhow!("加密凭据失败"))?;

    let mut payload = Vec::with_capacity(NONCE_LEN + in_out.len());
    payload.extend_from_slice(&nonce_bytes);
    payload.extend_from_slice(&in_out);
    Ok(format!(
        "{CIPHER_PREFIX}{}",
        general_purpose::STANDARD.encode(payload)
    ))
}

/// 解密凭据。非加密格式（历史明文配置）原样返回，便于一次性迁移。
pub fn decrypt(stored: &str, machine: &str) -> anyhow::Result<String> {
    let Some(encoded) = stored.strip_prefix(CIPHER_PREFIX) else {
        return Ok(stored.to_string());
    };
    let payload = general_purpose::STANDARD
        .decode(encoded)
        .context("凭据密文不是有效的 base64")?;
    ensure!(
        payload.len() > NONCE_LEN + TAG_LEN,
        "凭据密文长度异常，可能已损坏"
    );
    let (nonce_bytes, ciphertext) = payload.split_at(NONCE_LEN);
    let mut nonce_array = [0u8; NONCE_LEN];
    nonce_array.copy_from_slice(nonce_bytes);
    let key = derive_key(machine)?;
    let mut in_out = ciphertext.to_vec();
    let plain = key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce_array),
            aead::Aad::from(CIPHER_PREFIX.as_bytes()),
            &mut in_out,
        )
        .map_err(|_| anyhow!("解密凭据失败：密钥不匹配或密文已被修改"))?;
    String::from_utf8(plain.to_vec()).context("凭据明文不是有效的 UTF-8")
}

/// 供配置层使用：用当前安装专属密钥加密。
pub fn encrypt_for_this_machine(plaintext: &str) -> anyhow::Result<String> {
    encrypt(plaintext, &active_machine_salt())
}

fn decrypt_with_fallback(stored: &str, active: &str, legacy: &str) -> anyhow::Result<String> {
    match decrypt(stored, active) {
        Ok(plain) => Ok(plain),
        Err(error) => {
            if legacy != active {
                if let Ok(plain) = decrypt(stored, legacy) {
                    return Ok(plain);
                }
            }
            Err(error)
        }
    }
}

/// 供配置层使用：优先用当前安装专属密钥解密；若失败则回退旧版环境变量盐，保证升级无缝迁移。
pub fn decrypt_for_this_machine(stored: &str) -> anyhow::Result<String> {
    decrypt_with_fallback(stored, &active_machine_salt(), &legacy_machine_salt())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyV040VaultEnvelope {
    version: u8,
    protection_mode: String,
    nonce: String,
    ciphertext: String,
    auto_login: bool,
}

#[derive(Deserialize)]
struct LegacyV040VaultPayload {
    username: String,
    password: String,
}

fn open_v040_device_envelope(
    envelope: &LegacyV040VaultEnvelope,
    machine_salt: &str,
) -> Option<LegacyV040VaultPayload> {
    if envelope.version != 2 || envelope.protection_mode != "DeviceKey" {
        return None;
    }
    let nonce_vec = general_purpose::STANDARD.decode(&envelope.nonce).ok()?;
    if nonce_vec.len() != NONCE_LEN {
        return None;
    }
    let mut nonce_arr = [0u8; NONCE_LEN];
    nonce_arr.copy_from_slice(&nonce_vec);
    let mut ciphertext = general_purpose::STANDARD
        .decode(&envelope.ciphertext)
        .ok()?;
    if ciphertext.len() < TAG_LEN {
        return None;
    }
    let key_bytes = derive_hkdf_key(
        machine_salt,
        b"joymanga-credential-vault-v2",
        b"vault-device-key",
    )
    .ok()?;
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, &key_bytes).ok()?;
    let key = aead::LessSafeKey::new(unbound);
    let plain = key
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce_arr),
            aead::Aad::from(AAD_DEVICE_V2),
            &mut ciphertext,
        )
        .ok()?;
    serde_json::from_slice::<LegacyV040VaultPayload>(plain).ok()
}

/// 待清理的 `v0.4.0` 遗留 `credentials.json` 句柄。
///
/// 只有在新的 `config.json` 已成功原子落盘（或确认同账号凭据已存在于配置中）后，
/// 调用方才可调用 [`Self::remove_legacy_file`] 删除旧文件，杜绝写盘失败或进程中断导致凭据永久丢失。
#[must_use]
#[derive(Debug)]
pub struct MigratedV040Vault {
    path: PathBuf,
    needs_config_save: bool,
}

impl MigratedV040Vault {
    pub fn needs_config_save(&self) -> bool {
        self.needs_config_save
    }

    pub fn remove_legacy_file(self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    path = %self.path.display(),
                    %error,
                    "删除已迁移的 v0.4.0 遗留凭据文件失败"
                );
            }
        }
    }
}

/// 若检测到 `v0.4.0` 遗留的 `credentials.json`，在配置尚无账密时将本机加密凭据无感迁回内存配置，
/// 并返回待清理句柄；解析或解密失败时绝不删除原文件。
pub fn migrate_v040_vault_if_present(
    base_dir: &Path,
    config: &mut crate::config::Config,
) -> Option<MigratedV040Vault> {
    let path = base_dir.join(LEGACY_V040_VAULT_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "读取 v0.4.0 遗留凭据文件失败，保留原文件");
            return None;
        }
    };
    let envelope = match serde_json::from_str::<LegacyV040VaultEnvelope>(&raw) {
        Ok(envelope) => envelope,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "解析 v0.4.0 遗留凭据文件失败，保留原文件");
            return None;
        }
    };
    let active = active_machine_salt();
    let legacy = legacy_machine_salt();
    let Some(creds) = open_v040_device_envelope(&envelope, &active).or_else(|| {
        if legacy != active {
            open_v040_device_envelope(&envelope, &legacy)
        } else {
            None
        }
    }) else {
        tracing::warn!(
            path = %path.display(),
            "解密 v0.4.0 遗留凭据文件失败或保护模式不受支持，保留原文件"
        );
        return None;
    };
    if creds.username.trim().is_empty() || creds.password.is_empty() {
        return None;
    }

    if config.username.trim().is_empty() && config.password.is_empty() {
        config.username = creds.username;
        config.password = creds.password;
        config.auto_login = envelope.auto_login;
        tracing::info!("已将 v0.4.0 本机加密凭据平滑迁回配置文件（待新配置落盘后清理旧文件）");
        return Some(MigratedV040Vault {
            path,
            needs_config_save: true,
        });
    }

    // 若上一次启动已完成 config.json 落盘但在删除 credentials.json 前中断，确认同账号已落盘后补删。
    if config.username.trim() == creds.username.trim() {
        return Some(MigratedV040Vault {
            path,
            needs_config_save: false,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MACHINE: &str = "test-machine";

    #[test]
    fn roundtrip_preserves_plaintext() {
        let plaintext = "correct horse battery staple 密码";
        let encrypted = encrypt(plaintext, MACHINE).unwrap();
        assert!(encrypted.starts_with(CIPHER_PREFIX));
        assert!(!encrypted.contains(plaintext));
        assert_eq!(decrypt(&encrypted, MACHINE).unwrap(), plaintext);
    }

    #[test]
    fn same_plaintext_encrypts_differently_each_time() {
        let first = encrypt("secret", MACHINE).unwrap();
        let second = encrypt("secret", MACHINE).unwrap();
        assert_ne!(first, second);
        assert_eq!(decrypt(&first, MACHINE).unwrap(), "secret");
        assert_eq!(decrypt(&second, MACHINE).unwrap(), "secret");
    }

    #[test]
    fn wrong_machine_cannot_decrypt() {
        let encrypted = encrypt("secret", MACHINE).unwrap();
        assert!(decrypt(&encrypted, "another-machine").is_err());
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let encrypted = encrypt("secret", MACHINE).unwrap();
        let encoded = encrypted.strip_prefix(CIPHER_PREFIX).unwrap();
        let mut payload = general_purpose::STANDARD.decode(encoded).unwrap();
        let last = payload.len() - 1;
        payload[last] ^= 0x01;
        let tampered = format!(
            "{CIPHER_PREFIX}{}",
            general_purpose::STANDARD.encode(payload)
        );
        assert!(decrypt(&tampered, MACHINE).is_err());
    }

    #[test]
    fn legacy_plaintext_is_returned_unchanged() {
        assert_eq!(
            decrypt("plain-password", MACHINE).unwrap(),
            "plain-password"
        );
    }

    #[test]
    fn empty_value_stays_empty() {
        assert_eq!(encrypt("", MACHINE).unwrap(), "");
        assert_eq!(decrypt("", MACHINE).unwrap(), "");
    }

    #[test]
    fn install_salt_persists_roundtrip_and_falls_back_to_legacy_salt() {
        let root = std::env::temp_dir().join(format!("jm-salt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let first_salt = load_or_create_install_salt(&root).unwrap();
        let second_salt = load_or_create_install_salt(&root).unwrap();
        assert_eq!(first_salt, second_salt);
        assert!(root.join(SALT_FILE_NAME).exists());

        let legacy = legacy_machine_salt();
        assert_ne!(first_salt, legacy);

        let encrypted_install = encrypt("new-secret", &first_salt).unwrap();
        assert_eq!(
            decrypt_with_fallback(&encrypted_install, &first_salt, &legacy).unwrap(),
            "new-secret"
        );

        let encrypted_legacy = encrypt("old-secret", &legacy).unwrap();
        assert_eq!(
            decrypt_with_fallback(&encrypted_legacy, &first_salt, &legacy).unwrap(),
            "old-secret"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrates_v040_device_vault_only_removes_file_after_explicit_commit() {
        let root = std::env::temp_dir().join(format!("jm-v040-mig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let vault_path = root.join(LEGACY_V040_VAULT_FILE);

        let key_bytes = derive_hkdf_key(
            &active_machine_salt(),
            b"joymanga-credential-vault-v2",
            b"vault-device-key",
        )
        .unwrap();
        let key =
            aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &key_bytes).unwrap());
        let nonce_bytes = [7u8; NONCE_LEN];
        let mut buf = br#"{"username":"reader040","password":"pw!"}"#.to_vec();
        key.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce_bytes),
            aead::Aad::from(AAD_DEVICE_V2),
            &mut buf,
        )
        .unwrap();
        let vault_json = serde_json::json!({
            "version": 2,
            "protectionMode": "DeviceKey",
            "nonce": general_purpose::STANDARD.encode(nonce_bytes),
            "ciphertext": general_purpose::STANDARD.encode(buf),
            "autoLogin": true,
        });
        std::fs::write(&vault_path, serde_json::to_string(&vault_json).unwrap()).unwrap();

        let mut cfg = crate::config::Config::default(&root);
        let pending = migrate_v040_vault_if_present(&root, &mut cfg).expect("should migrate");
        assert!(pending.needs_config_save());
        assert_eq!(cfg.username, "reader040");
        assert_eq!(cfg.password, "pw!");
        assert!(cfg.auto_login);
        // 新配置尚未落盘前，旧文件必须保留在磁盘上以便崩溃后重试。
        assert!(vault_path.exists());

        // 模拟落盘失败放弃清理，再次启动仍能再次迁出相同账密。
        drop(pending);
        assert!(vault_path.exists());
        let mut retry_cfg = crate::config::Config::default(&root);
        let retry_pending =
            migrate_v040_vault_if_present(&root, &mut retry_cfg).expect("retry should migrate");
        assert_eq!(retry_cfg.username, "reader040");
        assert_eq!(retry_cfg.password, "pw!");
        retry_cfg.save_to_path(&root.join("config.json")).unwrap();
        retry_pending.remove_legacy_file();
        assert!(!vault_path.exists());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_or_undecryptable_v040_vault_is_never_deleted() {
        let root = std::env::temp_dir().join(format!("jm-v040-corrupt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let vault_path = root.join(LEGACY_V040_VAULT_FILE);

        for raw in [
            "{truncated-json",
            r#"{"version":2,"protectionMode":"MasterPassword","nonce":"AAAAAAAAAAAA","ciphertext":"AAAAAAAAAAAAAAAAAAAAAA==","autoLogin":true}"#,
            r#"{"version":2,"protectionMode":"DeviceKey","nonce":"AAAAAAAAAAAA","ciphertext":"AAAAAAAAAAAAAAAAAAAAAA==","autoLogin":true}"#,
        ] {
            std::fs::write(&vault_path, raw).unwrap();
            let mut cfg = crate::config::Config::default(&root);
            assert!(migrate_v040_vault_if_present(&root, &mut cfg).is_none());
            assert!(vault_path.exists(), "must preserve vault for: {raw}");
            assert!(cfg.username.is_empty());
        }

        std::fs::remove_dir_all(root).unwrap();
    }
}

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

use std::path::Path;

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

/// 若检测到 `v0.4.0` 遗留的 `credentials.json`，在配置尚无账密时将本机加密凭据无感迁回
/// `config.json` 并删除旧文件，保障覆盖升级平滑衔接。
pub fn migrate_v040_vault_if_present(base_dir: &Path, config: &mut crate::config::Config) -> bool {
    let path = base_dir.join(LEGACY_V040_VAULT_FILE);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let mut migrated = false;
    if config.username.trim().is_empty() && config.password.is_empty() {
        if let Ok(envelope) = serde_json::from_str::<LegacyV040VaultEnvelope>(&raw) {
            let active = active_machine_salt();
            let legacy = legacy_machine_salt();
            let payload = open_v040_device_envelope(&envelope, &active).or_else(|| {
                if legacy != active {
                    open_v040_device_envelope(&envelope, &legacy)
                } else {
                    None
                }
            });
            if let Some(creds) = payload {
                if !creds.username.trim().is_empty() && !creds.password.is_empty() {
                    config.username = creds.username;
                    config.password = creds.password;
                    config.auto_login = envelope.auto_login;
                    migrated = true;
                    tracing::info!("已将 v0.4.0 本机加密凭据平滑迁回配置文件");
                }
            }
        }
    }
    let _ = std::fs::remove_file(&path);
    migrated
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
    fn migrates_v040_device_vault_back_to_config_and_removes_file() {
        let root = std::env::temp_dir().join(format!("jm-v040-mig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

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
        std::fs::write(
            root.join(LEGACY_V040_VAULT_FILE),
            serde_json::to_string(&vault_json).unwrap(),
        )
        .unwrap();

        let mut cfg = crate::config::Config::default(&root);
        assert!(migrate_v040_vault_if_present(&root, &mut cfg));
        assert_eq!(cfg.username, "reader040");
        assert_eq!(cfg.password, "pw!");
        assert!(cfg.auto_login);
        assert!(!root.join(LEGACY_V040_VAULT_FILE).exists());

        std::fs::remove_dir_all(root).unwrap();
    }
}

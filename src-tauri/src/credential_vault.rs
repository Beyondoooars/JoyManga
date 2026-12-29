//! 独立凭据加密保险箱（`credentials.json`）。
//!
//! 职责：
//! - 将登录账号与密码从普通配置文件 `config.json` 中彻底剥离，以独立的加密信封文件落盘；
//! - 支持两种用户可控的加密保护模式：
//!   1. `DeviceKey`：本机安装随机盐 + HKDF-SHA256 + AES-256-GCM，支持无缝自动登录；
//!   2. `MasterPassphrase`：用户自设主口令 + 随机盐 + PBKDF2-HMAC-SHA256（210,000 次）+ AES-256-GCM，
//!      密钥永不落盘，冷启动保持锁定，解锁后仅驻留内存并在锁定/退出时覆写清零；
//! - 前端永不接触已保存的密码明文，只获取脱敏后的 [`CredentialVaultStatus`]，自动登录与一键登录
//!   由后端在内存中直接解密并提交。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, ensure, Context};
use base64::engine::general_purpose;
use base64::Engine as _;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::atomic_fs;
use crate::credential_cipher::{
    self, SecretKey, CIPHER_SUITE, KDF_DEVICE, KDF_PASSPHRASE, NONCE_LEN, PASSPHRASE_SALT_LEN,
    PBKDF2_ITERATIONS,
};

const VAULT_FILE_NAME: &str = "credentials.json";
const VAULT_FORMAT_VERSION: u8 = 2;
const AAD_DEVICE_V2: &[u8] = b"joymanga:vault:v2:device";
const AAD_PASSPHRASE_V2: &[u8] = b"joymanga:vault:v2:passphrase";
const MIN_PASSPHRASE_CHARS: usize = 4;
const MAX_PASSPHRASE_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type, Default)]
pub enum VaultProtectionMode {
    /// 尚未保存登录凭据
    #[default]
    None,
    /// 本机密钥自动加密（支持自动登录）
    DeviceKey,
    /// 主口令加密（需解锁口令方可解密登录）
    MasterPassphrase,
}

/// 暴露给前端与诊断的脱敏状态快照（绝不包含密码明文或密钥材料）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CredentialVaultStatus {
    pub has_credentials: bool,
    pub username_hint: String,
    pub protection_mode: VaultProtectionMode,
    pub locked: bool,
    pub auto_login: bool,
    pub cipher_suite: String,
    pub kdf: String,
    pub updated_at: Option<u64>,
}

impl Default for CredentialVaultStatus {
    fn default() -> Self {
        Self {
            has_credentials: false,
            username_hint: String::new(),
            protection_mode: VaultProtectionMode::None,
            locked: false,
            auto_login: false,
            cipher_suite: CIPHER_SUITE.to_string(),
            kdf: String::new(),
            updated_at: None,
        }
    }
}

/// 后端内存短期持有的已解密凭据；释放时覆写清零内存。
pub struct SavedCredentials {
    pub username: String,
    pub password: String,
}

impl Drop for SavedCredentials {
    fn drop(&mut self) {
        // SAFETY: 清零已分配 UTF-8 字符串的底层字节缓冲区，随后立即清空长度。
        unsafe {
            for b in self.username.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
            for b in self.password.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        self.username.clear();
        self.password.clear();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultEnvelope {
    version: u8,
    protection_mode: VaultProtectionMode,
    cipher_suite: String,
    kdf: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kdf_iterations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    salt: Option<String>,
    nonce: String,
    ciphertext: String,
    username_hint: String,
    auto_login: bool,
    updated_at: u64,
}

#[derive(Serialize, Deserialize)]
struct VaultSecretPayload {
    username: String,
    password: String,
}

struct VaultInner {
    envelope: Option<VaultEnvelope>,
    /// 仅在 `MasterPassphrase` 模式解锁后驻留内存，`lock()` / `clear()` / `Drop` 时清零。
    unlocked_key: Option<SecretKey>,
}

pub struct CredentialVault {
    path: PathBuf,
    inner: RwLock<VaultInner>,
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn validate_passphrase(passphrase: &str) -> anyhow::Result<&str> {
    let trimmed = passphrase.trim();
    let len = trimmed.chars().count();
    ensure!(
        (MIN_PASSPHRASE_CHARS..=MAX_PASSPHRASE_CHARS).contains(&len),
        "主口令长度须在 {MIN_PASSPHRASE_CHARS} 到 {MAX_PASSPHRASE_CHARS} 个字符之间"
    );
    Ok(trimmed)
}

fn decode_nonce(encoded: &str) -> anyhow::Result<[u8; NONCE_LEN]> {
    let bytes = general_purpose::STANDARD
        .decode(encoded)
        .context("保险箱 nonce 编码无效")?;
    ensure!(bytes.len() == NONCE_LEN, "保险箱 nonce 长度异常");
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&bytes);
    Ok(nonce)
}

fn seal_payload_with_device(
    username: &str,
    password: &str,
    auto_login: bool,
) -> anyhow::Result<VaultEnvelope> {
    let key = credential_cipher::derive_device_vault_key()?;
    let payload_bytes = serde_json::to_vec(&VaultSecretPayload {
        username: username.to_string(),
        password: password.to_string(),
    })
    .context("序列化凭据载荷失败")?;
    let payload_guard = credential_cipher::ZeroizingBytes::new(payload_bytes);
    let (nonce, ciphertext) =
        credential_cipher::seal_with_key(&key, AAD_DEVICE_V2, payload_guard.as_slice())?;
    Ok(VaultEnvelope {
        version: VAULT_FORMAT_VERSION,
        protection_mode: VaultProtectionMode::DeviceKey,
        cipher_suite: CIPHER_SUITE.to_string(),
        kdf: KDF_DEVICE.to_string(),
        kdf_iterations: None,
        salt: None,
        nonce: general_purpose::STANDARD.encode(nonce),
        ciphertext: general_purpose::STANDARD.encode(ciphertext),
        username_hint: credential_cipher::mask_username(username),
        auto_login,
        updated_at: now_millis(),
    })
}

fn seal_payload_with_passphrase_key(
    username: &str,
    password: &str,
    auto_login: bool,
    key: &SecretKey,
    salt_b64: String,
    iterations: u32,
) -> anyhow::Result<VaultEnvelope> {
    let payload_bytes = serde_json::to_vec(&VaultSecretPayload {
        username: username.to_string(),
        password: password.to_string(),
    })
    .context("序列化凭据载荷失败")?;
    let payload_guard = credential_cipher::ZeroizingBytes::new(payload_bytes);
    let (nonce, ciphertext) =
        credential_cipher::seal_with_key(key, AAD_PASSPHRASE_V2, payload_guard.as_slice())?;
    Ok(VaultEnvelope {
        version: VAULT_FORMAT_VERSION,
        protection_mode: VaultProtectionMode::MasterPassphrase,
        cipher_suite: CIPHER_SUITE.to_string(),
        kdf: KDF_PASSPHRASE.to_string(),
        kdf_iterations: Some(iterations),
        salt: Some(salt_b64),
        nonce: general_purpose::STANDARD.encode(nonce),
        ciphertext: general_purpose::STANDARD.encode(ciphertext),
        username_hint: credential_cipher::mask_username(username),
        auto_login,
        updated_at: now_millis(),
    })
}

fn open_envelope_with_key(
    envelope: &VaultEnvelope,
    key: &SecretKey,
) -> anyhow::Result<SavedCredentials> {
    let aad = match envelope.protection_mode {
        VaultProtectionMode::DeviceKey => AAD_DEVICE_V2,
        VaultProtectionMode::MasterPassphrase => AAD_PASSPHRASE_V2,
        VaultProtectionMode::None => return Err(anyhow!("保险箱保护模式无效")),
    };
    let nonce = decode_nonce(&envelope.nonce)?;
    let ciphertext = general_purpose::STANDARD
        .decode(&envelope.ciphertext)
        .context("保险箱密文编码无效")?;
    let plain = credential_cipher::open_with_key(key, aad, &nonce, &ciphertext)?;
    let decoded: VaultSecretPayload =
        serde_json::from_slice(plain.as_slice()).context("解析凭据明文载荷失败")?;
    ensure!(
        !decoded.username.trim().is_empty() && !decoded.password.is_empty(),
        "凭据内容不完整"
    );
    Ok(SavedCredentials {
        username: decoded.username,
        password: decoded.password,
    })
}

fn derive_key_for_passphrase_envelope(
    envelope: &VaultEnvelope,
    passphrase: &str,
) -> anyhow::Result<SecretKey> {
    let salt_b64 = envelope
        .salt
        .as_deref()
        .ok_or_else(|| anyhow!("保险箱缺少密钥派生盐"))?;
    let salt = general_purpose::STANDARD
        .decode(salt_b64)
        .context("保险箱密钥派生盐无效")?;
    let iterations = envelope.kdf_iterations.unwrap_or(PBKDF2_ITERATIONS);
    credential_cipher::derive_passphrase_key(passphrase.trim(), &salt, iterations)
}

fn status_from_inner(inner: &VaultInner) -> CredentialVaultStatus {
    let Some(envelope) = &inner.envelope else {
        return CredentialVaultStatus::default();
    };
    let locked = envelope.protection_mode == VaultProtectionMode::MasterPassphrase
        && inner.unlocked_key.is_none();
    CredentialVaultStatus {
        has_credentials: true,
        username_hint: envelope.username_hint.clone(),
        protection_mode: envelope.protection_mode,
        locked,
        auto_login: envelope.auto_login,
        cipher_suite: envelope.cipher_suite.clone(),
        kdf: envelope.kdf.clone(),
        updated_at: Some(envelope.updated_at),
    }
}

impl CredentialVault {
    pub fn load(base_dir: &Path) -> Self {
        let path = base_dir.join(VAULT_FILE_NAME);
        let envelope = Self::read_envelope_from_disk(&path);
        Self {
            path,
            inner: RwLock::new(VaultInner {
                envelope,
                unlocked_key: None,
            }),
        }
    }

    fn read_envelope_from_disk(path: &Path) -> Option<VaultEnvelope> {
        let _ = atomic_fs::recover_file_backup(path);
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "读取凭据保险箱失败");
                return None;
            }
        };
        match serde_json::from_str::<VaultEnvelope>(&raw) {
            Ok(env)
                if env.version == VAULT_FORMAT_VERSION
                    && matches!(
                        env.protection_mode,
                        VaultProtectionMode::DeviceKey | VaultProtectionMode::MasterPassphrase
                    ) =>
            {
                Some(env)
            }
            Ok(_) => {
                tracing::warn!(path = %path.display(), "凭据保险箱格式版本不受支持，已忽略");
                None
            }
            Err(error) => {
                let backup = path.with_file_name(format!(
                    "{VAULT_FILE_NAME}.corrupt-{}",
                    uuid::Uuid::new_v4()
                ));
                let _ = std::fs::rename(path, &backup);
                tracing::error!(%error, backup = %backup.display(), "凭据保险箱损坏，已备份原文件并重置为空");
                None
            }
        }
    }

    fn persist_envelope(&self, envelope: &VaultEnvelope) -> anyhow::Result<()> {
        let serialized = serde_json::to_string_pretty(envelope).context("序列化凭据保险箱失败")?;
        atomic_fs::write(&self.path, serialized).context("写入凭据保险箱失败")?;
        Ok(())
    }

    /// 启动期一次性将旧版 `config.json` 中保存的账号密码迁移至独立保险箱，并清空旧配置凭据字段。
    pub fn migrate_from_legacy_config(
        &self,
        config: &mut crate::config::Config,
    ) -> anyhow::Result<bool> {
        let legacy_user = config.username.trim().to_string();
        let legacy_pass = config.password.clone();
        let legacy_auto_login = config.auto_login;
        if legacy_user.is_empty() && legacy_pass.is_empty() {
            return Ok(false);
        }
        let mut inner = self.inner.write();
        if inner.envelope.is_none() && !legacy_user.is_empty() && !legacy_pass.is_empty() {
            let envelope = seal_payload_with_device(&legacy_user, &legacy_pass, legacy_auto_login)?;
            self.persist_envelope(&envelope)?;
            inner.envelope = Some(envelope);
            inner.unlocked_key = None;
            tracing::info!("已将旧版配置中的登录凭据自动迁移至独立加密保险箱");
        }
        config.username.clear();
        config.password.clear();
        config.auto_login = false;
        Ok(true)
    }

    pub fn status(&self) -> CredentialVaultStatus {
        status_from_inner(&self.inner.read())
    }

    /// 保存账号凭据。若当前已启用主口令且已锁定，须传入正确主口令验证；
    /// 若当前为 `None`/`DeviceKey` 且传入了新主口令，直接以主口令模式加密保存。
    pub fn save(
        &self,
        username: &str,
        password: &str,
        auto_login: bool,
        passphrase: Option<&str>,
    ) -> anyhow::Result<CredentialVaultStatus> {
        let clean_user = username.trim();
        ensure!(!clean_user.is_empty(), "用户名不能为空");
        ensure!(!password.is_empty(), "密码不能为空");

        let mut inner = self.inner.write();
        let passphrase_trimmed = passphrase.map(str::trim).filter(|s| !s.is_empty());

        let (next_envelope, next_key) = match inner.envelope.as_ref() {
            Some(existing) if existing.protection_mode == VaultProtectionMode::MasterPassphrase => {
                // 已有主口令保护：若传入口令须验证旧口令匹配，否则沿用当前已解锁密钥
                let verified_key = if let Some(pass) = passphrase_trimmed {
                    let key = derive_key_for_passphrase_envelope(existing, pass)?;
                    open_envelope_with_key(existing, &key)
                        .map_err(|_| anyhow!("当前主口令错误，无法更新已锁定的凭据保险箱"))?;
                    Some(key)
                } else {
                    None
                };
                let key_ref = verified_key
                    .as_ref()
                    .or(inner.unlocked_key.as_ref())
                    .ok_or_else(|| anyhow!("凭据保险箱已锁定，请先输入主口令解锁或清除旧凭据"))?;
                let salt_b64 = existing
                    .salt
                    .clone()
                    .ok_or_else(|| anyhow!("保险箱缺少密钥派生盐"))?;
                let iterations = existing.kdf_iterations.unwrap_or(PBKDF2_ITERATIONS);
                let envelope = seal_payload_with_passphrase_key(
                    clean_user, password, auto_login, key_ref, salt_b64, iterations,
                )?;
                let keep_key = verified_key.or_else(|| inner.unlocked_key.take());
                (envelope, keep_key)
            }
            _ => {
                if let Some(pass) = passphrase_trimmed {
                    let valid = validate_passphrase(pass)?;
                    let salt = credential_cipher::random_bytes::<PASSPHRASE_SALT_LEN>()?;
                    let key =
                        credential_cipher::derive_passphrase_key(valid, &salt, PBKDF2_ITERATIONS)?;
                    let envelope = seal_payload_with_passphrase_key(
                        clean_user,
                        password,
                        auto_login,
                        &key,
                        general_purpose::STANDARD.encode(salt),
                        PBKDF2_ITERATIONS,
                    )?;
                    (envelope, Some(key))
                } else {
                    let envelope = seal_payload_with_device(clean_user, password, auto_login)?;
                    (envelope, None)
                }
            }
        };

        self.persist_envelope(&next_envelope)?;
        inner.envelope = Some(next_envelope);
        inner.unlocked_key = next_key;
        Ok(status_from_inner(&inner))
    }

    /// 供登录命令直接解密已保存凭据；若开启主口令且未解锁，则利用传入的 `passphrase` 验证并解锁。
    pub fn resolve_credentials(
        &self,
        passphrase: Option<&str>,
    ) -> anyhow::Result<SavedCredentials> {
        let mut inner = self.inner.write();
        let envelope = inner
            .envelope
            .as_ref()
            .ok_or_else(|| anyhow!("尚未保存登录凭据"))?
            .clone();

        match envelope.protection_mode {
            VaultProtectionMode::DeviceKey => {
                let key = credential_cipher::derive_device_vault_key()?;
                open_envelope_with_key(&envelope, &key)
            }
            VaultProtectionMode::MasterPassphrase => {
                if let Some(key) = inner.unlocked_key.as_ref() {
                    return open_envelope_with_key(&envelope, key);
                }
                let pass = passphrase
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("凭据保险箱已锁定，请输入主口令解锁"))?;
                let key = derive_key_for_passphrase_envelope(&envelope, pass)?;
                let creds = open_envelope_with_key(&envelope, &key)
                    .map_err(|_| anyhow!("主口令错误，无法解锁凭据保险箱"))?;
                inner.unlocked_key = Some(key);
                Ok(creds)
            }
            VaultProtectionMode::None => Err(anyhow!("尚未保存登录凭据")),
        }
    }

    /// 供 401 无感刷新会话使用：仅当开启自动登录且保险箱当前可直接解密（DeviceKey 或已解锁）时返回。
    pub fn resolve_for_session_refresh(&self) -> Option<SavedCredentials> {
        let inner = self.inner.read();
        let envelope = inner.envelope.as_ref()?;
        if !envelope.auto_login {
            return None;
        }
        match envelope.protection_mode {
            VaultProtectionMode::DeviceKey => {
                let key = credential_cipher::derive_device_vault_key().ok()?;
                open_envelope_with_key(envelope, &key).ok()
            }
            VaultProtectionMode::MasterPassphrase => {
                let key = inner.unlocked_key.as_ref()?;
                open_envelope_with_key(envelope, key).ok()
            }
            VaultProtectionMode::None => None,
        }
    }

    /// 用主口令解锁保险箱，验证密文认证标签并将派生密钥暂存于内存。
    pub fn unlock(&self, passphrase: &str) -> anyhow::Result<CredentialVaultStatus> {
        let pass = passphrase.trim();
        ensure!(!pass.is_empty(), "请输入主口令");
        let mut inner = self.inner.write();
        let envelope = inner
            .envelope
            .as_ref()
            .ok_or_else(|| anyhow!("尚未保存登录凭据"))?
            .clone();
        ensure!(
            envelope.protection_mode == VaultProtectionMode::MasterPassphrase,
            "当前凭据未启用主口令锁定"
        );
        let key = derive_key_for_passphrase_envelope(&envelope, pass)?;
        let _verified = open_envelope_with_key(&envelope, &key)
            .map_err(|_| anyhow!("主口令错误，无法解锁凭据保险箱"))?;
        inner.unlocked_key = Some(key);
        Ok(status_from_inner(&inner))
    }

    /// 立即锁定保险箱并覆写清零内存中的主口令派生密钥。
    pub fn lock(&self) -> CredentialVaultStatus {
        let mut inner = self.inner.write();
        inner.unlocked_key = None;
        status_from_inner(&inner)
    }

    /// 设置或修改主口令：将已保存凭据以新的 PBKDF2 随机盐与 AES-256-GCM 密文重新加密。
    pub fn set_master_passphrase(
        &self,
        current_passphrase: Option<&str>,
        new_passphrase: &str,
    ) -> anyhow::Result<CredentialVaultStatus> {
        let new_pass = validate_passphrase(new_passphrase)?;
        let mut inner = self.inner.write();
        let envelope = inner
            .envelope
            .as_ref()
            .ok_or_else(|| anyhow!("请先登录并保存账号凭据，再设置主口令"))?
            .clone();

        let creds = match envelope.protection_mode {
            VaultProtectionMode::DeviceKey => {
                let key = credential_cipher::derive_device_vault_key()?;
                open_envelope_with_key(&envelope, &key)?
            }
            VaultProtectionMode::MasterPassphrase => {
                let cur = current_passphrase
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("修改主口令前请先输入当前主口令"))?;
                let old_key = derive_key_for_passphrase_envelope(&envelope, cur)?;
                open_envelope_with_key(&envelope, &old_key)
                    .map_err(|_| anyhow!("当前主口令错误"))?
            }
            VaultProtectionMode::None => return Err(anyhow!("尚未保存登录凭据")),
        };

        let salt = credential_cipher::random_bytes::<PASSPHRASE_SALT_LEN>()?;
        let new_key = credential_cipher::derive_passphrase_key(new_pass, &salt, PBKDF2_ITERATIONS)?;
        let next_envelope = seal_payload_with_passphrase_key(
            &creds.username,
            &creds.password,
            envelope.auto_login,
            &new_key,
            general_purpose::STANDARD.encode(salt),
            PBKDF2_ITERATIONS,
        )?;
        self.persist_envelope(&next_envelope)?;
        inner.envelope = Some(next_envelope);
        inner.unlocked_key = Some(new_key);
        Ok(status_from_inner(&inner))
    }

    /// 验证当前主口令后关闭主口令锁定，改回本机自动加密模式（`DeviceKey`）。
    pub fn disable_master_passphrase(
        &self,
        current_passphrase: &str,
    ) -> anyhow::Result<CredentialVaultStatus> {
        let cur = current_passphrase.trim();
        ensure!(!cur.is_empty(), "请输入当前主口令");
        let mut inner = self.inner.write();
        let envelope = inner
            .envelope
            .as_ref()
            .ok_or_else(|| anyhow!("尚未保存登录凭据"))?
            .clone();
        ensure!(
            envelope.protection_mode == VaultProtectionMode::MasterPassphrase,
            "当前未启用主口令保护"
        );
        let old_key = derive_key_for_passphrase_envelope(&envelope, cur)?;
        let creds =
            open_envelope_with_key(&envelope, &old_key).map_err(|_| anyhow!("当前主口令错误"))?;
        let next_envelope =
            seal_payload_with_device(&creds.username, &creds.password, envelope.auto_login)?;
        self.persist_envelope(&next_envelope)?;
        inner.envelope = Some(next_envelope);
        inner.unlocked_key = None;
        Ok(status_from_inner(&inner))
    }

    /// 切换已保存凭据的自动登录偏好（不触碰明文密码）。
    pub fn set_auto_login(&self, enabled: bool) -> anyhow::Result<CredentialVaultStatus> {
        let mut inner = self.inner.write();
        let Some(envelope) = inner.envelope.as_mut() else {
            return Err(anyhow!("尚未保存登录凭据"));
        };
        if envelope.auto_login != enabled {
            envelope.auto_login = enabled;
            envelope.updated_at = now_millis();
            let snapshot = envelope.clone();
            self.persist_envelope(&snapshot)?;
        }
        Ok(status_from_inner(&inner))
    }

    /// 彻底清除已保存凭据并清零内存密钥。
    pub fn clear(&self) -> anyhow::Result<CredentialVaultStatus> {
        let mut inner = self.inner.write();
        inner.unlocked_key = None;
        inner.envelope = None;
        if let Err(error) = std::fs::remove_file(&self.path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error).context("删除凭据保险箱文件失败");
            }
        }
        Ok(status_from_inner(&inner))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jm-{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn device_mode_save_reload_and_clear() {
        let dir = temp_dir("vault-device");
        let vault = CredentialVault::load(&dir);
        assert!(!vault.status().has_credentials);

        let status = vault.save("alice", "s3cr3t!", true, None).unwrap();
        assert!(status.has_credentials);
        assert_eq!(status.protection_mode, VaultProtectionMode::DeviceKey);
        assert!(!status.locked);
        assert!(status.auto_login);
        assert_eq!(status.username_hint, "al***ce");

        // 磁盘内容绝不含明文账号或密码
        let raw = std::fs::read_to_string(dir.join(VAULT_FILE_NAME)).unwrap();
        assert!(!raw.contains("alice"));
        assert!(!raw.contains("s3cr3t!"));

        // 重新加载后可直接解密
        let reloaded = CredentialVault::load(&dir);
        let creds = reloaded.resolve_credentials(None).unwrap();
        assert_eq!(creds.username, "alice");
        assert_eq!(creds.password, "s3cr3t!");

        let cleared = reloaded.clear().unwrap();
        assert!(!cleared.has_credentials);
        assert!(!dir.join(VAULT_FILE_NAME).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn master_passphrase_lifecycle_lock_unlock_rotate_and_disable() {
        let dir = temp_dir("vault-passphrase");
        let vault = CredentialVault::load(&dir);
        vault.save("bob_reader", "pass-999", true, None).unwrap();

        // 升级为主口令模式
        let upgraded = vault.set_master_passphrase(None, "lock1234").unwrap();
        assert_eq!(
            upgraded.protection_mode,
            VaultProtectionMode::MasterPassphrase
        );
        assert!(!upgraded.locked);
        assert_eq!(upgraded.kdf, KDF_PASSPHRASE);

        // 锁定后内存清零，无法无口令解密，也不参与静默 401 刷新
        let locked = vault.lock();
        assert!(locked.locked);
        assert!(vault.resolve_credentials(None).is_err());
        assert!(vault.resolve_for_session_refresh().is_none());

        // 错口令拒绝
        assert!(vault.unlock("wrong-pass").is_err());
        assert!(vault.status().locked);

        // 正确口令解锁并允许静默刷新
        let unlocked = vault.unlock("lock1234").unwrap();
        assert!(!unlocked.locked);
        let creds = vault.resolve_for_session_refresh().unwrap();
        assert_eq!(creds.username, "bob_reader");
        assert_eq!(creds.password, "pass-999");

        // 修改主口令（旧口令错则拒，对则生效）
        assert!(vault.set_master_passphrase(Some("bad"), "new5678").is_err());
        vault
            .set_master_passphrase(Some("lock1234"), "new5678")
            .unwrap();

        // 模拟冷重启：必须用新主口令才能解开
        let restarted = CredentialVault::load(&dir);
        assert!(restarted.status().locked);
        assert!(restarted.resolve_credentials(Some("lock1234")).is_err());
        let opened = restarted.resolve_credentials(Some("new5678")).unwrap();
        assert_eq!(opened.username, "bob_reader");
        assert_eq!(opened.password, "pass-999");

        // 降级回本机自动加密
        assert!(restarted.disable_master_passphrase("lock1234").is_err());
        let downgraded = restarted.disable_master_passphrase("new5678").unwrap();
        assert_eq!(downgraded.protection_mode, VaultProtectionMode::DeviceKey);
        assert!(!downgraded.locked);
        let plain = CredentialVault::load(&dir)
            .resolve_credentials(None)
            .unwrap();
        assert_eq!(plain.password, "pass-999");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrates_legacy_config_credentials_once_and_scrubs_config() {
        let dir = temp_dir("vault-migrate");
        let vault = CredentialVault::load(&dir);
        let mut config = crate::config::Config::default(&dir);
        config.username = "legacy_user".into();
        config.password = "legacy_pass".into();
        config.auto_login = true;

        assert!(vault.migrate_from_legacy_config(&mut config).unwrap());
        assert!(config.username.is_empty());
        assert!(config.password.is_empty());
        assert!(!config.auto_login);

        let status = vault.status();
        assert!(status.has_credentials);
        assert!(status.auto_login);
        let creds = vault.resolve_credentials(None).unwrap();
        assert_eq!(creds.username, "legacy_user");
        assert_eq!(creds.password, "legacy_pass");

        std::fs::remove_dir_all(dir).unwrap();
    }
}

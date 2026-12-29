//! 登录凭据的本地加密原语（基于 `ring`）。
//!
//! 统一提供两层加密能力：
//! 1. 历史配置字段兼容格式 `enc:v1:<base64>`（HKDF-SHA256 + AES-256-GCM，由本机安装盐派生）；
//! 2. 新版独立凭据保险箱（v2）：
//!    - 本机自动加密模式（`DeviceKey`）：安装随机盐 + HKDF-SHA256 + AES-256-GCM；
//!    - 主口令保护模式（`MasterPassphrase`）：随机 16 字节盐 + PBKDF2-HMAC-SHA256（210,000 次迭代）+ AES-256-GCM。
//!
//! 所有底层密码学原语均来自经过审计的 `ring`，不自行发明加密算法；派生密钥使用
//! [`SecretKey`] 封装并在释放时覆写清零内存。

use std::num::NonZeroU32;
use std::sync::atomic::{compiler_fence, Ordering};

use anyhow::{anyhow, ensure, Context};
use base64::engine::general_purpose;
use base64::Engine as _;
use parking_lot::RwLock;
use ring::aead;
use ring::hkdf;
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};

/// 历史配置字段密文前缀。
const CIPHER_PREFIX: &str = "enc:v1:";
/// AES-256-GCM nonce 长度（96 位，`ring` 要求）。
pub const NONCE_LEN: usize = 12;
/// AES-256-GCM 认证标签长度。
const TAG_LEN: usize = 16;
/// 主口令模式 PBKDF2 盐长度（128 位）。
pub const PASSPHRASE_SALT_LEN: usize = 16;
/// 主口令模式 PBKDF2-HMAC-SHA256 迭代次数（兼顾移动端解锁延迟与抗暴力破解强度；单元测试降低以保持调试构建执行速度）。
#[cfg(not(test))]
pub const PBKDF2_ITERATIONS: u32 = 210_000;
#[cfg(test)]
pub const PBKDF2_ITERATIONS: u32 = 2_000;
/// 密码套件展示名称。
pub const CIPHER_SUITE: &str = "AES-256-GCM";
pub const KDF_DEVICE: &str = "HKDF-SHA256";
pub const KDF_PASSPHRASE: &str = "PBKDF2-HMAC-SHA256";
const SALT_FILE_NAME: &str = ".credential-salt";

/// 释放时安全覆写清零的 256 位对称密钥。
pub struct SecretKey([u8; 32]);

impl SecretKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` 是本结构体独占的有效可变引用，volatile 写入避免编译器优化掉清零操作。
            unsafe {
                std::ptr::write_volatile(byte, 0);
            }
        }
        compiler_fence(Ordering::SeqCst);
    }
}

/// 释放时安全覆写清零的临时字节缓冲区（用于承载解密后的明文 JSON）。
pub struct ZeroizingBytes(Vec<u8>);

impl ZeroizingBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for ZeroizingBytes {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            // SAFETY: `byte` 是本 Vec 独占的有效可变元素引用。
            unsafe {
                std::ptr::write_volatile(byte, 0);
            }
        }
        compiler_fence(Ordering::SeqCst);
    }
}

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

fn load_or_create_install_salt(base_dir: &std::path::Path) -> Option<String> {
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
pub fn init_install_salt(base_dir: &std::path::Path) {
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
) -> anyhow::Result<SecretKey> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, machine.as_bytes());
    let material = salt.extract(domain_salt);
    let info: [&[u8]; 1] = [info_label];
    let okm = material
        .expand(&info, KeyLength)
        .map_err(|_| anyhow!("派生凭据密钥失败"))?;
    let mut key = [0u8; 32];
    okm.fill(&mut key)
        .map_err(|_| anyhow!("派生凭据密钥失败"))?;
    Ok(SecretKey::from_bytes(key))
}

/// 由本机标识经 HKDF-SHA256 派生 v1 兼容密钥。
fn derive_legacy_v1_key(machine: &str) -> anyhow::Result<SecretKey> {
    derive_hkdf_key(machine, b"joymanga-credential-v1", b"config-password")
}

/// 派生新版凭据保险箱（`DeviceKey` 模式）的 256 位密钥。
pub fn derive_device_vault_key() -> anyhow::Result<SecretKey> {
    derive_hkdf_key(
        &active_machine_salt(),
        b"joymanga-credential-vault-v2",
        b"vault-device-key",
    )
}

/// 派生新版凭据保险箱（`MasterPassphrase` 模式）的 256 位密钥（PBKDF2-HMAC-SHA256）。
pub fn derive_passphrase_key(
    passphrase: &str,
    salt: &[u8],
    iterations: u32,
) -> anyhow::Result<SecretKey> {
    let count = NonZeroU32::new(iterations).ok_or_else(|| anyhow!("密钥派生迭代次数无效"))?;
    ensure!(salt.len() >= PASSPHRASE_SALT_LEN, "密钥派生盐长度不足");
    let mut key = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        count,
        salt,
        passphrase.as_bytes(),
        &mut key,
    );
    Ok(SecretKey::from_bytes(key))
}

/// 生成密码学安全随机字节数组。
pub fn random_bytes<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut buf = [0u8; N];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow!("生成随机数失败"))?;
    Ok(buf)
}

/// 使用 AES-256-GCM 与 AAD 密封任意明文字节，返回 `(nonce, ciphertext_with_tag)`。
pub fn seal_with_key(
    key: &SecretKey,
    aad: &[u8],
    plaintext: &[u8],
) -> anyhow::Result<([u8; NONCE_LEN], Vec<u8>)> {
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, key.as_bytes())
        .map_err(|_| anyhow!("初始化加密算法失败"))?;
    let less_safe = aead::LessSafeKey::new(unbound);
    let nonce_bytes = random_bytes::<NONCE_LEN>()?;
    let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.to_vec();
    less_safe
        .seal_in_place_append_tag(nonce, aead::Aad::from(aad), &mut in_out)
        .map_err(|_| anyhow!("加密凭据失败"))?;
    Ok((nonce_bytes, in_out))
}

/// 使用 AES-256-GCM 与 AAD 解封密文，返回释放时自动清零的明文包装。
pub fn open_with_key(
    key: &SecretKey,
    aad: &[u8],
    nonce: &[u8; NONCE_LEN],
    ciphertext: &[u8],
) -> anyhow::Result<ZeroizingBytes> {
    ensure!(ciphertext.len() >= TAG_LEN, "凭据密文长度异常，可能已损坏");
    let unbound = aead::UnboundKey::new(&aead::AES_256_GCM, key.as_bytes())
        .map_err(|_| anyhow!("初始化解密算法失败"))?;
    let less_safe = aead::LessSafeKey::new(unbound);
    let mut in_out = ciphertext.to_vec();
    let plain_len = less_safe
        .open_in_place(
            aead::Nonce::assume_unique_for_key(*nonce),
            aead::Aad::from(aad),
            &mut in_out,
        )
        .map_err(|_| anyhow!("凭据解密失败：密钥不匹配或密文已损坏"))?
        .len();
    in_out.truncate(plain_len);
    Ok(ZeroizingBytes::new(in_out))
}

/// 对账号名做 Unicode 字符级脱敏，供锁定状态提示展示。
pub fn mask_username(username: &str) -> String {
    let trimmed = username.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    match chars.len() {
        1 => "*".to_string(),
        2 => format!("{}*", chars[0]),
        3..=4 => format!("{}**{}", chars[0], chars[chars.len() - 1]),
        _ => format!(
            "{}{}***{}{}",
            chars[0],
            chars[1],
            chars[chars.len() - 2],
            chars[chars.len() - 1]
        ),
    }
}

/// 加密凭据（v1 格式，供旧配置兼容与状态事务备份使用）；空字符串原样返回。
pub fn encrypt(plaintext: &str, machine: &str) -> anyhow::Result<String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    let key = derive_legacy_v1_key(machine)?;
    let (nonce_bytes, in_out) =
        seal_with_key(&key, CIPHER_PREFIX.as_bytes(), plaintext.as_bytes())?;
    let mut payload = Vec::with_capacity(NONCE_LEN + in_out.len());
    payload.extend_from_slice(&nonce_bytes);
    payload.extend_from_slice(&in_out);
    Ok(format!(
        "{CIPHER_PREFIX}{}",
        general_purpose::STANDARD.encode(payload)
    ))
}

/// 解密凭据（v1 格式）。非加密格式（历史明文配置）原样返回，便于一次性迁移。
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
    let mut nonce_bytes_array = [0u8; NONCE_LEN];
    nonce_bytes_array.copy_from_slice(nonce_bytes);
    let key = derive_legacy_v1_key(machine)?;
    let plain = open_with_key(
        &key,
        CIPHER_PREFIX.as_bytes(),
        &nonce_bytes_array,
        ciphertext,
    )?;
    String::from_utf8(plain.as_slice().to_vec()).context("凭据明文不是有效的 UTF-8")
}

/// 供配置层使用：用当前安装专属密钥加密（v1 格式）。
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
    fn passphrase_kdf_and_aead_roundtrip_and_reject_wrong_passphrase() {
        let salt = random_bytes::<PASSPHRASE_SALT_LEN>().unwrap();
        let key = derive_passphrase_key("MyPass#2026", &salt, 10_000).unwrap();
        let aad = b"joymanga:vault:v2:passphrase";
        let (nonce, cipher) = seal_with_key(&key, aad, b"top-secret-payload").unwrap();
        let opened = open_with_key(&key, aad, &nonce, &cipher).unwrap();
        assert_eq!(opened.as_slice(), b"top-secret-payload");

        let wrong_key = derive_passphrase_key("WrongPass#2026", &salt, 10_000).unwrap();
        assert!(open_with_key(&wrong_key, aad, &nonce, &cipher).is_err());
        assert!(open_with_key(&key, b"wrong-aad", &nonce, &cipher).is_err());
    }

    #[test]
    fn mask_username_handles_ascii_and_unicode() {
        assert_eq!(mask_username(""), "");
        assert_eq!(mask_username("a"), "*");
        assert_eq!(mask_username("ab"), "a*");
        assert_eq!(mask_username("猫狗鸟"), "猫**鸟");
        assert_eq!(mask_username("alice123"), "al***23");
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
}

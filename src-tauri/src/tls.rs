//! TLS 根证书与密码提供者策略。

/// 安装进程级 rustls 密码提供者（统一复用 `ring`，避免 Android Release 重复编入 `aws-lc-rs`）。
pub(crate) fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// 创建使用应用默认根证书配置的 HTTP 客户端构建器。
///
/// reqwest 0.13 的 `rustls-no-provider` 默认走 rustls-platform-verifier；Android 端不打包
/// 额外的平台校验 Kotlin 组件，因此改用内置 Mozilla 根证书（与 `webpki-root-certs` 一致）；
/// 桌面端沿用系统证书库以便跟随操作系统根证书更新。
pub(crate) fn client_builder() -> reqwest::ClientBuilder {
    ensure_crypto_provider();
    #[cfg(target_os = "android")]
    {
        static MOZILLA_ROOT_CERTS: std::sync::OnceLock<Vec<reqwest::Certificate>> =
            std::sync::OnceLock::new();
        let roots = MOZILLA_ROOT_CERTS.get_or_init(|| {
            webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .map(|der| {
                    reqwest::Certificate::from_der(der.as_ref())
                        .expect("内置的 Mozilla 根证书必须是合法的 DER 编码")
                })
                .collect()
        });
        reqwest::ClientBuilder::new().tls_certs_only(roots.iter().cloned())
    }
    #[cfg(not(target_os = "android"))]
    {
        reqwest::ClientBuilder::new()
    }
}

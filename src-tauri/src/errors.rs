use serde::Serialize;
use specta::Type;

use crate::extensions::AnyhowErrorToStringChain;
use crate::types::{now_millis, truncate_failure_message, FailureKind, TaskFailure, TaskStage};

pub type CommandResult<T> = Result<T, CommandError>;

/// 登录被新的登录请求取消。
///
/// 用独立类型而不是文案判断：前端/调用方需要可靠地知道“这不是网络失败”，
/// 重试只会再次打断用户的登录。
#[derive(Debug)]
pub struct LoginCancelled;

impl std::fmt::Display for LoginCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("登录已取消")
    }
}

impl std::error::Error for LoginCancelled {}

/// 登录期间网络设置发生变化，本次登录结果不再可信。
#[derive(Debug)]
pub struct LoginSettingsChanged;

impl std::fmt::Display for LoginSettingsChanged {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("登录期间网络设置已改变，请重试")
    }
}

impl std::error::Error for LoginSettingsChanged {}

/// 登录期间网络路径（VPN/代理/默认网络）发生变化，本次登录结果不再可信。
///
/// 与 [`LoginCancelled`] 分开归类：网络切换不是用户取消，自动登录应当
/// 换上新路径重试，而不是把整个会话的自动登录判死。
#[derive(Debug)]
pub struct LoginNetworkChanged;

impl std::fmt::Display for LoginNetworkChanged {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("登录期间网络路径已变化，请重试")
    }
}

impl std::error::Error for LoginNetworkChanged {}

pub(crate) fn login_cancelled() -> anyhow::Error {
    anyhow::Error::new(LoginCancelled)
}

pub(crate) fn login_settings_changed() -> anyhow::Error {
    anyhow::Error::new(LoginSettingsChanged)
}

pub(crate) fn login_network_changed() -> anyhow::Error {
    anyhow::Error::new(LoginNetworkChanged)
}

/// 错误类别：前端据此决定给用户什么操作，而不是解析中文文案。
///
/// 只做**决策相关**的粗分类；更细的定位仍看 `err_message`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type, Default)]
pub enum CommandErrorKind {
    /// 网络不通、连接被重置、DNS/代理问题：建议换线路或检查网络
    Network,
    /// 请求超时：建议重试
    Timeout,
    /// 需要登录 / 登录已失效：建议重新登录
    Auth,
    /// 资源不存在（漫画被下架、章节被删）：重试无意义
    NotFound,
    /// 用户主动取消，或登录期间网络设置改变：不应重试
    Cancelled,
    /// 磁盘写入失败、空间不足、权限问题：建议清理空间或换目录
    Storage,
    /// 其他未归类
    #[default]
    Unknown,
}

#[derive(Debug, Type, Serialize)]
pub struct CommandError {
    pub err_title: String,
    pub err_message: String,
    /// 错误类别（旧前端忽略该字段即可，保持向后兼容）
    pub kind: CommandErrorKind,
}

impl CommandError {
    pub fn from<E>(err_title: &str, err: E) -> Self
    where
        E: Into<anyhow::Error>,
    {
        let error = err.into();
        let kind = classify(&error);
        let string_chain = error.to_string_chain();
        tracing::error!(err_title, message = string_chain, ?kind);
        Self {
            err_title: err_title.to_string(),
            err_message: string_chain,
            kind,
        }
    }

    /// 显式指定类别（用于调用方比自动分类更清楚的情况，例如业务层已知 404 语义）。
    pub fn with_kind<E>(err_title: &str, err: E, kind: CommandErrorKind) -> Self
    where
        E: Into<anyhow::Error>,
    {
        let error = err.into();
        let string_chain = error.to_string_chain();
        tracing::error!(err_title, message = string_chain, ?kind);
        Self {
            err_title: err_title.to_string(),
            err_message: string_chain,
            kind,
        }
    }
}

/// 按错误链里的类型与文案做粗分类。
///
/// reqwest 的错误类型最可靠（有 `is_timeout` / `is_connect` / `status`），
/// 其余（文件系统、业务错误）只能看错误链文本；宁可归到 Unknown 也不要误判，
/// 因为前端会按类别改变主操作按钮。
pub fn classify(error: &anyhow::Error) -> CommandErrorKind {
    for cause in error.chain() {
        // 网络路径变化可重试（自动登录会换新路径再试），不能归入不可重试的取消。
        if cause.downcast_ref::<LoginNetworkChanged>().is_some() {
            return CommandErrorKind::Network;
        }
        if cause.downcast_ref::<LoginCancelled>().is_some()
            || cause.downcast_ref::<LoginSettingsChanged>().is_some()
        {
            return CommandErrorKind::Cancelled;
        }
        if let Some(failure) = cause.downcast_ref::<crate::jm_client::ApiFailure>() {
            if failure.authentication {
                return CommandErrorKind::Auth;
            }
            if failure.unavailable {
                return CommandErrorKind::Network;
            }
            if matches!(failure.status.as_u16(), 404 | 410) {
                return CommandErrorKind::NotFound;
            }
        }
        if let Some(err) = cause.downcast_ref::<reqwest::Error>() {
            if let Some(kind) = kind_for_reqwest_error(err) {
                return kind;
            }
        }
        if let Some(err) = cause.downcast_ref::<reqwest_middleware::Error>() {
            if let Some(err) = reqwest_error_in_middleware(err) {
                if let Some(kind) = kind_for_reqwest_error(err) {
                    return kind;
                }
            }
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return kind_for_io(io.kind());
        }
    }

    let message = error.to_string();
    let lower = message.to_lowercase();
    if lower.contains("timeout") || lower.contains("超时") {
        return CommandErrorKind::Timeout;
    }
    if lower.contains("登录")
        || lower.contains("未登录")
        || lower.contains("avs")
        || lower.contains("密码错误")
        || lower.contains("密碼錯誤")
        || lower.contains("账号或密码")
        || lower.contains("帳號或密碼")
        || lower.contains("账号不存在")
        || lower.contains("帳號不存在")
    {
        return CommandErrorKind::Auth;
    }
    if lower.contains("磁盘") || lower.contains("空间") || lower.contains("no space") {
        return CommandErrorKind::Storage;
    }
    if lower.contains("network") || lower.contains("连接") || lower.contains("dns") {
        return CommandErrorKind::Network;
    }
    if lower.contains("不存在") || lower.contains("not found") || lower.contains("已下架") {
        return CommandErrorKind::NotFound;
    }
    CommandErrorKind::Unknown
}

fn kind_for_reqwest_error(err: &reqwest::Error) -> Option<CommandErrorKind> {
    if err.is_timeout() {
        return Some(CommandErrorKind::Timeout);
    }
    if err.is_connect() || err.is_request() {
        return Some(CommandErrorKind::Network);
    }
    err.status().map(kind_for_status)
}

fn kind_for_status(status: reqwest::StatusCode) -> CommandErrorKind {
    match status.as_u16() {
        401 | 403 => CommandErrorKind::Auth,
        404 | 410 => CommandErrorKind::NotFound,
        408 | 504 => CommandErrorKind::Timeout,
        429 | 500..=599 => CommandErrorKind::Network,
        _ => CommandErrorKind::Unknown,
    }
}

fn kind_for_io(kind: std::io::ErrorKind) -> CommandErrorKind {
    match kind {
        std::io::ErrorKind::TimedOut => CommandErrorKind::Timeout,
        std::io::ErrorKind::NotFound => CommandErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::StorageFull => {
            CommandErrorKind::Storage
        }
        std::io::ErrorKind::ConnectionRefused
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::NotConnected => CommandErrorKind::Network,
        _ => CommandErrorKind::Unknown,
    }
}

/// 将下载 / 归档链路上的错误归类为可诊断的 `TaskFailure`。
///
/// 与 `classify` 的区别：这里保留「上游 5xx」与「网络」的区分，并附带阶段、
/// 可重试性与线路，供任务快照和诊断包直接使用。
pub fn classify_failure(error: &anyhow::Error, stage: TaskStage) -> TaskFailure {
    let kind = failure_kind(error);
    TaskFailure {
        kind,
        message: truncate_failure_message(&format!("{error:#}")),
        retryable: is_retryable(kind, stage),
        stage,
        attempts: 1,
        line: None,
        at: now_millis(),
    }
}

/// 网络 / 上游错误值得重试；解析错误只在接口阶段（换线路或站点恢复后）可重试，
/// 图片解码和归档解析失败重试通常只会得到同样结果。
pub fn is_retryable(kind: FailureKind, stage: TaskStage) -> bool {
    match kind {
        FailureKind::Network | FailureKind::Upstream => true,
        FailureKind::Parse => stage == TaskStage::FetchMeta,
        FailureKind::Business | FailureKind::Storage | FailureKind::Unknown => false,
    }
}

/// 从 reqwest-middleware 的错误里取出底层的 reqwest 错误。
///
/// reqwest-retry 0.9 会把最终失败包成 `RetryError::WithRetries { err }` / `RetryError::Error(err)`，
/// 外层 `Error::Middleware(_)` 的 `is_timeout()` / `status()` 恒为 false / None；
/// 若不沿包装链解包，超时、连接失败和 429 都会被误归为 Unknown。
pub(crate) fn reqwest_error_in_middleware(
    error: &reqwest_middleware::Error,
) -> Option<&reqwest::Error> {
    match error {
        reqwest_middleware::Error::Reqwest(error) => Some(error),
        reqwest_middleware::Error::Middleware(error) => {
            let retry = error.downcast_ref::<reqwest_retry::RetryError>()?;
            match retry {
                reqwest_retry::RetryError::WithRetries { err, .. }
                | reqwest_retry::RetryError::Error(err) => reqwest_error_in_middleware(err),
            }
        }
    }
}

fn failure_kind(error: &anyhow::Error) -> FailureKind {
    for cause in error.chain() {
        if let Some(failure) = cause.downcast_ref::<crate::jm_client::ApiFailure>() {
            if failure.authentication || matches!(failure.status.as_u16(), 404 | 410) {
                return FailureKind::Business;
            }
            if failure.unavailable {
                return FailureKind::Upstream;
            }
        }
        if let Some(img_status) = cause.downcast_ref::<crate::jm_client::ImageHttpStatusError>() {
            return failure_kind_for_status(img_status.status);
        }
        if let Some(err) = cause.downcast_ref::<reqwest::Error>() {
            return failure_kind_for_reqwest(err);
        }
        if let Some(err) = cause.downcast_ref::<reqwest_middleware::Error>() {
            return reqwest_error_in_middleware(err)
                .map_or(FailureKind::Unknown, failure_kind_for_reqwest);
        }
        if let Some(err) = cause.downcast_ref::<std::io::Error>() {
            return failure_kind_for_io(err.kind());
        }
        if let Some(err) = cause.downcast_ref::<zip::result::ZipError>() {
            return match err {
                zip::result::ZipError::Io(_) => FailureKind::Storage,
                _ => FailureKind::Parse,
            };
        }
        if cause.downcast_ref::<image::ImageError>().is_some()
            || cause
                .downcast_ref::<crate::image_data::ImageDataError>()
                .is_some()
            || cause.downcast_ref::<serde_json::Error>().is_some()
        {
            return FailureKind::Parse;
        }
    }
    failure_kind_from_message(&format!("{error:#}"))
}

fn failure_kind_for_reqwest(err: &reqwest::Error) -> FailureKind {
    if err.is_timeout() || err.is_connect() || err.is_request() || err.is_body() {
        return FailureKind::Network;
    }
    if err.is_decode() {
        return FailureKind::Parse;
    }
    err.status()
        .map_or(FailureKind::Unknown, failure_kind_for_status)
}

fn failure_kind_for_status(status: reqwest::StatusCode) -> FailureKind {
    match status.as_u16() {
        401 | 403 | 404 | 410 => FailureKind::Business,
        408 | 429 | 500..=599 => FailureKind::Upstream,
        _ => FailureKind::Unknown,
    }
}

fn failure_kind_for_io(kind: std::io::ErrorKind) -> FailureKind {
    match kind {
        std::io::ErrorKind::TimedOut
        | std::io::ErrorKind::ConnectionRefused
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::NotConnected
        | std::io::ErrorKind::UnexpectedEof => FailureKind::Network,
        _ => FailureKind::Storage,
    }
}

/// 剥离错误文本中的 HTTP/HTTPS URL，避免章节号或图片路径中的 `401`/`403`/`404` 数字干扰状态码兜底分类。
fn strip_urls_for_classification(message: &str) -> String {
    message
        .split_whitespace()
        .map(|token| {
            let trimmed = token.trim_matches(|c: char| {
                matches!(c, '`' | '\'' | '"' | '(' | ')' | '，' | '。' | ':')
            });
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                ""
            } else {
                token
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 类型匹配不到时的兜底：宁可 Unknown，也不能把存储失败说成网络失败。
fn failure_kind_from_message(message: &str) -> FailureKind {
    let lower = strip_urls_for_classification(message).to_lowercase();
    if lower.contains("timeout") || lower.contains("超时") {
        return FailureKind::Network;
    }
    if lower.contains("gateway")
        || lower.contains("cloudflare")
        || lower.contains("状态码`5")
        || lower.contains("状态码 5")
        || lower.contains("status 5")
        || lower.contains("http 5")
        || lower.contains("429")
        || lower.contains("限流")
        || lower.contains("网关")
    {
        return FailureKind::Upstream;
    }
    if lower.contains("登录")
        || lower.contains("未登录")
        || lower.contains("avs")
        || lower.contains("401")
        || lower.contains("403")
        || lower.contains("404")
        || lower.contains("不存在")
        || lower.contains("已下架")
        || lower.contains("not found")
    {
        return FailureKind::Business;
    }
    if lower.contains("json")
        || lower.contains("html")
        || lower.contains("解析")
        || lower.contains("解码")
        || lower.contains("格式")
        || lower.contains("parse")
        || lower.contains("decode")
    {
        return FailureKind::Parse;
    }
    if lower.contains("磁盘")
        || lower.contains("空间")
        || lower.contains("权限")
        || lower.contains("存储")
        || lower.contains("写入")
        || lower.contains("no space")
        || lower.contains("permission")
        || lower.contains("read-only")
    {
        return FailureKind::Storage;
    }
    if lower.contains("network")
        || lower.contains("连接")
        || lower.contains("dns")
        || lower.contains("代理")
        || lower.contains("断流")
        || lower.contains("reset")
    {
        return FailureKind::Network;
    }
    FailureKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn io_errors_map_to_actionable_kinds() {
        let disk = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert_eq!(classify(&disk), CommandErrorKind::Storage);

        let missing = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(classify(&missing), CommandErrorKind::NotFound);

        let reset = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert_eq!(classify(&reset), CommandErrorKind::Network);
    }

    #[test]
    fn chinese_messages_are_classified_conservatively() {
        let auth = anyhow::anyhow!("尚未登录，请先登录");
        assert_eq!(classify(&auth), CommandErrorKind::Auth);

        let timeout = anyhow::anyhow!("请求超时，请重试");
        assert_eq!(classify(&timeout), CommandErrorKind::Timeout);

        // 站点登录接口的业务错误不带「登录」二字，仍应视为账号问题而不是可重试的网络错误
        let wrong_password = anyhow::anyhow!("帳號或密碼錯誤");
        assert_eq!(classify(&wrong_password), CommandErrorKind::Auth);

        let unknown = anyhow::anyhow!("序列化失败的奇怪问题");
        assert_eq!(classify(&unknown), CommandErrorKind::Unknown);
    }

    #[test]
    fn login_cancellation_is_typed_and_not_network_retryable() {
        let cancelled = CommandError::from("登录失败", login_cancelled());
        assert_eq!(cancelled.kind, CommandErrorKind::Cancelled);
        assert!(cancelled.err_message.contains("登录已取消"));

        let settings = CommandError::from("登录失败", login_settings_changed());
        assert_eq!(settings.kind, CommandErrorKind::Cancelled);
        // 文案里带“登录”也必须是 Cancelled，而不是按文本兜底成 Auth。
        assert!(settings.err_message.contains("登录期间网络设置已改变"));
    }

    #[test]
    fn login_network_change_is_retryable_network_error() {
        let changed = CommandError::from("登录失败", login_network_changed());
        assert_eq!(changed.kind, CommandErrorKind::Network);
        assert!(changed.err_message.contains("登录期间网络路径已变化"));
    }

    #[test]
    fn explicit_kind_wins_over_inference() {
        let error = CommandError::with_kind(
            "读取失败",
            anyhow::anyhow!("whatever"),
            CommandErrorKind::NotFound,
        );
        assert_eq!(error.kind, CommandErrorKind::NotFound);
    }

    #[test]
    fn failure_classification_prefers_error_types() {
        let disk = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
        let failure = classify_failure(&disk, TaskStage::Downloading);
        assert_eq!(failure.kind, FailureKind::Storage);
        assert!(!failure.retryable);

        let reset = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        let failure = classify_failure(&reset, TaskStage::Downloading);
        assert_eq!(failure.kind, FailureKind::Network);
        assert!(failure.retryable);
    }

    #[test]
    fn failure_parse_retryability_depends_on_stage() {
        let error = anyhow::anyhow!("解析图片列表失败：expected value at line 1");
        let fetching = classify_failure(&error, TaskStage::FetchMeta);
        assert_eq!(fetching.kind, FailureKind::Parse);
        assert!(fetching.retryable);

        let downloading = classify_failure(&error, TaskStage::Downloading);
        assert_eq!(downloading.kind, FailureKind::Parse);
        assert!(!downloading.retryable);
    }

    #[test]
    fn failure_message_fallback_keeps_storage_and_upstream_apart() {
        let no_space = anyhow::anyhow!("no space left on device");
        assert_eq!(
            classify_failure(&no_space, TaskStage::Archiving).kind,
            FailureKind::Storage
        );

        let upstream = anyhow::anyhow!("下载图片失败，预料之外的状态码`503`: gateway");
        assert_eq!(
            classify_failure(&upstream, TaskStage::Downloading).kind,
            FailureKind::Upstream
        );

        let business = anyhow::anyhow!("章节不存在或已下架");
        let failure = classify_failure(&business, TaskStage::FetchMeta);
        assert_eq!(failure.kind, FailureKind::Business);
        assert!(!failure.retryable);
    }

    #[test]
    fn failure_carries_stage_and_timestamp() {
        let failure =
            classify_failure(&anyhow::anyhow!("请求超时，请重试"), TaskStage::Downloading);
        assert_eq!(failure.stage, TaskStage::Downloading);
        assert!(failure.at > 0);
        assert_eq!(failure.attempts, 1);
    }

    fn wrap_with_retries(error: reqwest_middleware::Error) -> reqwest_middleware::Error {
        reqwest_middleware::Error::Middleware(
            reqwest_retry::RetryError::WithRetries {
                retries: 2,
                err: error,
            }
            .into(),
        )
    }

    #[tokio::test]
    async fn retry_middleware_errors_keep_transport_classification() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 连接失败：指向本机未监听的端口，确保是 is_connect。
        let connect = crate::tls::client_builder()
            .build()
            .unwrap()
            .get("http://127.0.0.1:1/")
            .send()
            .await
            .expect_err("本机 1 端口不应有服务");
        assert!(connect.is_connect());
        let wrapped = anyhow::Error::from(wrap_with_retries(reqwest_middleware::Error::Reqwest(
            connect,
        )));
        assert_eq!(classify(&wrapped), CommandErrorKind::Network);
        assert_eq!(
            classify_failure(&wrapped, TaskStage::Downloading).kind,
            FailureKind::Network
        );

        // 超时：本地连接成功后不返回响应，客户端 100ms 超时。
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let timeout = crate::tls::client_builder()
            .timeout(Duration::from_millis(100))
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .expect_err("服务端不响应时应超时");
        server.abort();
        assert!(timeout.is_timeout());
        let wrapped = anyhow::Error::from(wrap_with_retries(reqwest_middleware::Error::Reqwest(
            timeout,
        )));
        assert_eq!(classify(&wrapped), CommandErrorKind::Timeout);
        assert_eq!(
            classify_failure(&wrapped, TaskStage::Downloading).kind,
            FailureKind::Network
        );

        // 429：上游限流必须保留状态码，不能被包装成 Unknown。
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            socket
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let error = crate::tls::client_builder()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .expect_err("429 应被 error_for_status 视为错误");
        server.await.unwrap();
        assert_eq!(error.status(), Some(reqwest::StatusCode::TOO_MANY_REQUESTS));
        let wrapped =
            anyhow::Error::from(wrap_with_retries(reqwest_middleware::Error::Reqwest(error)));
        assert_eq!(classify(&wrapped), CommandErrorKind::Network);
        assert_eq!(
            classify_failure(&wrapped, TaskStage::Downloading).kind,
            FailureKind::Upstream
        );
    }

    #[test]
    fn api_failure_classification_handles_route_auth_not_found_and_business() {
        use crate::jm_client::api_failure;
        use reqwest::StatusCode;

        let err_401 = api_failure(StatusCode::UNAUTHORIZED, Some(401), "未登录");
        assert_eq!(classify(&err_401), CommandErrorKind::Auth);
        let fail_401 = classify_failure(&err_401, TaskStage::FetchMeta);
        assert_eq!(fail_401.kind, FailureKind::Business);
        assert!(!fail_401.retryable);

        let err_405 = api_failure(StatusCode::METHOD_NOT_ALLOWED, None, "");
        assert_eq!(classify(&err_405), CommandErrorKind::Network);
        let fail_405 = classify_failure(&err_405, TaskStage::FetchMeta);
        assert_eq!(fail_405.kind, FailureKind::Upstream);
        assert!(fail_405.retryable);

        let err_lander = api_failure(
            StatusCode::OK,
            None,
            r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#,
        );
        assert_eq!(classify(&err_lander), CommandErrorKind::Network);
        let fail_lander = classify_failure(&err_lander, TaskStage::FetchMeta);
        assert_eq!(fail_lander.kind, FailureKind::Upstream);
        assert!(fail_lander.retryable);

        let err_404 = api_failure(StatusCode::NOT_FOUND, Some(404), "资源不存在");
        assert_eq!(classify(&err_404), CommandErrorKind::NotFound);
        let fail_404 = classify_failure(&err_404, TaskStage::FetchMeta);
        assert_eq!(fail_404.kind, FailureKind::Business);
        assert!(!fail_404.retryable);

        let err_wrong_pwd = api_failure(StatusCode::OK, Some(200), "帳號或密碼錯誤");
        assert_eq!(classify(&err_wrong_pwd), CommandErrorKind::Auth);
    }

    #[test]
    fn image_http_status_and_url_digits_classify_upstream_vs_business_accurately() {
        use crate::jm_client::ImageHttpStatusError;
        use reqwest::StatusCode;

        let err_503 = anyhow::Error::new(ImageHttpStatusError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            url: "https://cdn.example/media/photos/404123/00403.webp".to_string(),
            snippet: "Service Temporarily Unavailable".to_string(),
        })
        .context("请求 https://cdn.example/media/photos/404123/00403.webp 失败");
        let fail_503 = classify_failure(&err_503, TaskStage::Downloading);
        assert_eq!(fail_503.kind, FailureKind::Upstream);
        assert!(fail_503.retryable);

        // 纯文本兜底同样应剥离 URL 中的 403/404 章节数字，识别 HTTP状态码 503 为 Upstream
        let text_503 = anyhow::anyhow!(
            "下载 https://cdn.example/media/photos/404123/00401.webp 异常：HTTP状态码 503"
        );
        let fail_text_503 = classify_failure(&text_503, TaskStage::Downloading);
        assert_eq!(fail_text_503.kind, FailureKind::Upstream);
        assert!(fail_text_503.retryable);

        let err_404 = anyhow::Error::new(ImageHttpStatusError {
            status: StatusCode::NOT_FOUND,
            url: "https://cdn.example/media/photos/100/00001.webp".to_string(),
            snippet: String::new(),
        });
        let fail_404 = classify_failure(&err_404, TaskStage::Downloading);
        assert_eq!(fail_404.kind, FailureKind::Business);
    }
}

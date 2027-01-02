use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context};
use bytes::{Bytes, BytesMut};
use image::ImageFormat;
use parking_lot::{Mutex, RwLock};
use reqwest::{header, StatusCode, Url};
use serde_json::json;
use tauri::AppHandle;
use tauri_specta::Event;

use crate::config::{ApiDomainMode, Config};
use crate::events::{FavoriteChangedEvent, SessionChangedEvent};
use crate::extensions::AppHandleExt;
use crate::responses::{
    DailyCheckInRespData, GetChapterRespData, GetComicRespData, GetFavoriteRespData,
    GetUserProfileRespData, GetWeeklyInfoRespData, GetWeeklyRespData, JmResp, LoginRespData,
    SearchResp, SearchRespData, ToggleFavoriteRespData,
};
use crate::types::{DailyCheckInOutcome, DailyCheckInState, FavoriteSort, SearchSort};

pub(crate) mod crypto;
mod daily_check_in;
mod domains;
mod favorite;
mod session;

pub(crate) use crypto::APP_TOKEN_SECRET;
use crypto::{api_token, decrypt_data};
use daily_check_in::reconcile_daily_check_in;
use domains::{load_cached_api_domains, preset_mode_for_domain};
use favorite::{can_failover_favorite_write, reconcile_favorite_write, FavoriteStatus};
pub(crate) use session::SessionIdentity;
use session::{read_with_auth_refresh, refresh_already_completed, SessionState};

pub(crate) const APP_VERSION: &str = "2.0.13";
/// 与官方 App 一致的图片请求头，降低被 CDN 拒绝的概率。
pub(crate) const IMAGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";
pub(crate) const IMAGE_ACCEPT: &str =
    "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
/// 官方 App 的包名标识，CDN 据此放行；与本应用自身的包名无关，勿随品牌改名。
pub(crate) const IMAGE_REQUESTED_WITH: &str = "com.JMComic3.app";
pub(crate) const IMAGE_ACCEPT_LANGUAGE: &str = "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7";
/// 一轮候选线路尝试的总时间预算。单个请求本身有超时，但没有总预算时
/// "所有线路都卡到超时"会让用户干等 N 倍超时时间。
const CANDIDATE_TOTAL_BUDGET: Duration = Duration::from_secs(45);
const MAX_API_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGE_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_COVER_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ERROR_RESPONSE_BYTES: usize = 16 * 1024;
const MAX_ERROR_BODY_CHARS: usize = 512;

#[derive(Debug)]
pub(crate) struct ImageHttpStatusError {
    pub(crate) status: StatusCode,
    pub(crate) url: String,
    pub(crate) snippet: String,
}

impl std::fmt::Display for ImageHttpStatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "下载图片 {} 失败，预料之外的状态码 {}: {}",
            self.url, self.status, self.snippet
        )
    }
}

impl std::error::Error for ImageHttpStatusError {}

#[derive(Debug)]
pub(crate) struct ApiFailure {
    pub(crate) status: StatusCode,
    pub(crate) authentication: bool,
    pub(crate) unavailable: bool,
    login_revision: Option<u64>,
    message: String,
}
impl std::fmt::Display for ApiFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}（HTTP {}）", self.message, self.status)
    }
}
impl std::error::Error for ApiFailure {}

fn request_login_revision(error: &anyhow::Error) -> Option<u64> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ApiFailure>())
        .and_then(|failure| failure.login_revision)
}

fn extract_api_error_message(value: &serde_json::Value) -> Option<String> {
    ["errorMsg", "error_msg", "msg", "message"]
        .into_iter()
        .filter_map(|key| value.get(key)?.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_ERROR_BODY_CHARS).collect())
}

pub(crate) fn api_failure(status: StatusCode, code: Option<i64>, message: &str) -> anyhow::Error {
    api_failure_with_revision(status, code, message, None)
}

fn api_failure_with_revision(
    status: StatusCode,
    code: Option<i64>,
    message: &str,
    login_revision: Option<u64>,
) -> anyhow::Error {
    let authentication = status == StatusCode::UNAUTHORIZED
        || code == Some(401)
        || [
            "未登录",
            "未登入",
            "請先登入",
            "请先登录",
            "Cookie无效",
            "Cookie已过期",
        ]
        .iter()
        .any(|s| message.contains(s));
    let message: String = message.chars().take(MAX_ERROR_BODY_CHARS).collect();
    // 有明确业务包络时停止容灾，不能把封禁/限流换成另一线路重复提交。
    let gateway_unavailable = code.is_none()
        && matches!(
            status,
            StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT
        );
    // 被墙或拦截的线路常返回无业务包络的 403 或劫持 HTML；这类响应允许换线路重试。
    // 带业务包络（code 存在）的 403 是明确业务错误，不能换线路重复提交。
    //
    // 405 同理：不同镜像线路的接口集合并不一致，某条线路不提供 /login 或 /week 时
    // 会直接回 405 Method Not Allowed。它不是账号或网络问题，换一条线路通常就正常；
    // 若按普通业务错误直接返回，用户看到的就是「登录失败/每周必看加载失败：HTTP 405」，
    // 而其余候选线路根本没被尝试过。带业务包络的 405 仍按业务错误处理。
    let blocked = (!authentication && code.is_none() && status == StatusCode::FORBIDDEN)
        || (code.is_none() && status == StatusCode::METHOD_NOT_ALLOWED)
        || (code.is_none() && is_blocked_page(&message));
    anyhow::Error::new(ApiFailure {
        status,
        authentication,
        unavailable: gateway_unavailable || blocked,
        login_revision,
        message,
    })
}

fn has_blocked_or_parked_marker(message: &str) -> bool {
    const MARKERS: &[&str] = &[
        "网页防火墙",
        "Access denied",
        "Access Denied",
        "安全验证",
        "Cloudflare",
        "cf-error",
        "Just a moment",
        "window.location.href=\"/lander\"",
        "window.location.href='/lander'",
        "location.href=\"/lander\"",
        "location.href='/lander'",
    ];
    MARKERS.iter().any(|marker| message.contains(marker))
}

/// 网关/拦截/停放页面特征：换一条线路可能恢复，且报文不代表真正的业务响应。
fn is_blocked_page(message: &str) -> bool {
    // 域名过期后常被停放商接管：HTTP 200 + 一个 HTML 跳转页（例如
    // `window.location.href="/lander"`）。业务响应一定是 JSON，出现 HTML 就说明
    // 这条线路已经不再提供服务。此前它被当成普通业务错误直接终止整轮请求，
    // 明明刷新后已有可用线路，却一条都不会被尝试。
    has_blocked_or_parked_marker(message) || is_html_page(message)
}

/// 报文是否是 HTML 文档而不是 API 的 JSON。
fn is_html_page(message: &str) -> bool {
    let trimmed = message.trim_start();
    let head: String = trimmed.chars().take(200).collect::<String>().to_lowercase();
    // 停放页可能以注释、空白或 BOM 开头，不能只看第一个字符
    head.contains("<!doctype html") || head.contains("<html")
}

fn is_authentication_error(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<ApiFailure>()
            .is_some_and(|e| e.authentication)
    })
}

fn reject_api_redirect(status: StatusCode, login_revision: Option<u64>) -> anyhow::Result<()> {
    if status.is_redirection() {
        return Err(ApiFailure {
            status,
            authentication: false,
            unavailable: true,
            login_revision,
            message: "接口线路返回重定向，无法确认服务端状态".into(),
        }
        .into());
    }
    Ok(())
}

pub(crate) fn is_route_unreachable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        if let Some(e) = cause.downcast_ref::<ApiFailure>() {
            return e.unavailable;
        }
        if let Some(e) = cause.downcast_ref::<reqwest::Error>() {
            return e.is_connect() || e.is_timeout() || e.is_request() || e.is_body();
        }
        false
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApiPath {
    // 登录与获取用户信息共用 /login：带 AVS 请求即可取回用户信息，无需账号密码
    Login,
    Search,
    GetComic,
    GetChapter,
    GetScrambleId,
    GetFavoriteFolder,
    ToggleFavorite,
    GetWeeklyInfo,
    GetWeekly,
    Setting,
    DailyCheckInStatus,
    DailyCheckIn,
}
impl ApiPath {
    fn as_str(&self) -> &'static str {
        match self {
            ApiPath::Login => "/login",
            ApiPath::Search => "/search",
            ApiPath::GetComic => "/album",
            ApiPath::GetChapter => "/chapter",
            ApiPath::GetScrambleId => "/chapter_view_template",
            ApiPath::GetFavoriteFolder | ApiPath::ToggleFavorite => "/favorite",
            ApiPath::GetWeeklyInfo => "/week",
            ApiPath::GetWeekly => "/week/filter",
            ApiPath::Setting => "/setting",
            ApiPath::DailyCheckInStatus => "/daily",
            ApiPath::DailyCheckIn => "/daily_chk",
        }
    }

    /// 解析错误时展示的中文动作名。
    fn action_name(self) -> &'static str {
        match self {
            ApiPath::Login => "登录",
            ApiPath::Search => "搜索",
            ApiPath::GetComic => "获取漫画",
            ApiPath::GetChapter => "获取章节",
            ApiPath::GetScrambleId => "获取图片信息",
            ApiPath::GetFavoriteFolder => "获取收藏夹",
            ApiPath::ToggleFavorite => "收藏/取消收藏",
            ApiPath::GetWeeklyInfo | ApiPath::GetWeekly => "获取每周必看信息",
            ApiPath::Setting => "获取设置",
            ApiPath::DailyCheckInStatus => "获取签到状态",
            ApiPath::DailyCheckIn => "签到",
        }
    }
}

#[derive(Clone, Copy)]
enum CandidateFailover {
    RouteError,
    FavoriteWrite,
    Disabled,
}

impl CandidateFailover {
    fn allows(self, error: &anyhow::Error) -> bool {
        match self {
            Self::RouteError => true,
            Self::FavoriteWrite => can_failover_favorite_write(error),
            Self::Disabled => false,
        }
    }
}

#[derive(Clone)]
pub struct JmClient {
    app: AppHandle,
    api_client: Arc<RwLock<reqwest::Client>>,
    /// 非幂等写入（签到、收藏切换）专用的持久客户端：显式关闭连接池底层自动重放，避免每次请求新建 Client。
    api_write_client: Arc<RwLock<reqwest::Client>>,
    session: Arc<RwLock<SessionState>>,
    auth_lock: Arc<tokio::sync::Mutex<()>>,
    favorite_lock: Arc<tokio::sync::Mutex<()>>,
    /// 签到串行锁：写接口不能连点重复提交
    daily_check_in_lock: Arc<tokio::sync::Mutex<()>>,
    auth_generation: Arc<AtomicU64>,
    auth_cancel: tokio::sync::watch::Sender<u64>,
    /// 最近一次因网络路径变化而取消的登录代际（用于区分是换网重试还是用户取消）
    auth_cancel_network_generation: Arc<AtomicU64>,
    img_client: Arc<RwLock<reqwest::Client>>,
    cover_client: Arc<RwLock<reqwest::Client>>,
    /// 从官方地址动态获取的最新 API 域名（优先于内置预设使用）
    updated_api_domains: Arc<RwLock<Vec<String>>>,
    domain_refresh_at: Arc<RwLock<Option<std::time::Instant>>>,
    domain_refresh_lock: Arc<tokio::sync::Mutex<()>>,
    /// 动态域名列表最近一次成功获取的 Unix 秒时间戳（启动先取本地缓存，刷新后覆盖）
    domain_list_updated_at: Arc<RwLock<Option<u64>>>,
    /// 最近一次成功的线路（内存态，仅用于优先复用，不写入配置）
    last_success_domain: Arc<RwLock<Option<String>>>,
    /// 各线路的连续失败与延迟记录，用于候选排序（见 domain_health 模块）
    domain_health: Arc<crate::domain_health::DomainHealthStore>,
    /// 图片 CDN 会话级健康记录：主图片域名持续超时/5xx 时，后续页面自动提拔健康的备用图片 CDN
    image_domain_health: Arc<crate::domain_health::DomainHealthStore>,
    /// APP 接口版本号（初始化时为内置版本，可从 /setting 更新）
    app_version: Arc<RwLock<String>>,
    /// 串行化 HTTP 客户端重建：保存代理设置与网络变化可能同时触发，
    /// 交错写入会让 API 与图片客户端落在不同路径上。
    reload_lock: Arc<Mutex<()>>,
}

impl JmClient {
    pub fn new(app: AppHandle) -> Self {
        let (api_client, api_write_client) = create_api_clients(&app);
        let api_client = Arc::new(RwLock::new(api_client));
        let api_write_client = Arc::new(RwLock::new(api_write_client));

        let img_client = create_img_client(&app);
        let img_client = Arc::new(RwLock::new(img_client));
        let cover_client = Arc::new(RwLock::new(create_cover_client(&app)));

        // 启动时先应用本地缓存的动态域名（秒级生效），随后仍会后台请求官方地址刷新覆盖。
        let (cached_api_domains, cached_api_domains_updated_at) = load_cached_api_domains(&app);

        Self {
            app,
            api_client,
            api_write_client,
            session: Arc::new(RwLock::new(SessionState::default())),
            auth_lock: Arc::new(tokio::sync::Mutex::new(())),
            favorite_lock: Arc::new(tokio::sync::Mutex::new(())),
            daily_check_in_lock: Arc::new(tokio::sync::Mutex::new(())),
            auth_generation: Arc::new(AtomicU64::new(0)),
            auth_cancel: tokio::sync::watch::channel(0).0,
            auth_cancel_network_generation: Arc::new(AtomicU64::new(0)),
            img_client,
            cover_client,
            updated_api_domains: Arc::new(RwLock::new(cached_api_domains)),
            domain_refresh_at: Arc::new(RwLock::new(None)),
            domain_refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            domain_list_updated_at: Arc::new(RwLock::new(cached_api_domains_updated_at)),
            last_success_domain: Arc::new(RwLock::new(None)),
            domain_health: Arc::new(crate::domain_health::DomainHealthStore::new()),
            image_domain_health: Arc::new(crate::domain_health::DomainHealthStore::new()),
            app_version: Arc::new(RwLock::new(APP_VERSION.to_string())),
            reload_lock: Arc::new(Mutex::new(())),
        }
    }

    /// VPN/代理/默认网络改变了实际网络路径：旧路径的延迟与冷却记录不再适用。
    ///
    /// 先推进全局网络代际，再清空旧路径状态。仍在旧路径上进行的请求会在写回
    /// 健康状态前发现代际不符，从而不会把旧网络的结果带回新路径。
    pub fn reload_client_for_network_change(&self, network_changed: bool) {
        // 全部客户端必须作为一组构建并写入；否则两个并发调用会交错出
        // 「API 走旧代理、图片走新代理」这类混合状态。
        let _reload_guard = self.reload_lock.lock();
        if network_changed {
            crate::network_state::change_network_path(|| {
                *self.last_success_domain.write() = None;
                self.domain_health.clear();
                self.image_domain_health.clear();
            });
        }
        let (api_client, api_write_client) = create_api_clients(&self.app);
        *self.api_client.write() = api_client;
        *self.api_write_client.write() = api_write_client;
        *self.img_client.write() = create_img_client(&self.app);
        *self.cover_client.write() = create_cover_client(&self.app);
    }

    /// 按当前配置与会话健康度生成图片 CDN 尝试序列：
    /// 主线路未冷却时排第一，备用线路按健康度/延迟排序；若主线路连续故障已进入冷却且启用自动换线，
    /// 则将健康的备用线路提前，避免整话几十页在死主线上逐页重复罚站。
    pub(crate) fn image_domain_candidates(&self, config: &Config) -> Vec<String> {
        let primary = config.get_image_domain();
        if !config.image_auto_failover {
            return vec![primary];
        }
        let fallbacks = config.fallback_image_domains();
        if fallbacks.is_empty() {
            return vec![primary];
        }
        let mut list = Vec::with_capacity(1 + fallbacks.len());
        let primary_failing = self.image_domain_health.is_failing(&primary);
        if !primary_failing {
            list.push(primary.clone());
        }
        let mut sorted_fallbacks = fallbacks;
        self.image_domain_health
            .sort_candidates(&mut sorted_fallbacks);
        list.extend(sorted_fallbacks);
        if primary_failing {
            list.push(primary);
            self.image_domain_health.sort_candidates(&mut list);
        }
        list
    }

    pub(crate) fn record_image_domain_success(&self, epoch: u64, domain: &str, latency: Duration) {
        crate::network_state::with_current_epoch(epoch, || {
            self.image_domain_health.record_success(domain, latency);
        });
    }

    pub(crate) fn record_image_domain_failure(&self, epoch: u64, domain: &str) {
        crate::network_state::with_current_epoch(epoch, || {
            self.image_domain_health.record_failure(domain);
        });
    }

    /// 只有网络代际未变化时才记入线路健康状态与最近成功线路。
    fn record_success_if_current(&self, epoch: u64, domain: &str, latency: Duration) {
        let recorded = crate::network_state::with_current_epoch(epoch, || {
            self.domain_health.record_success(domain, latency);
            *self.last_success_domain.write() = Some(domain.to_string());
        });
        if recorded.is_none() {
            tracing::debug!(domain, "网络路径已变化，丢弃旧路径的成功记录");
        }
    }

    /// 只有网络代际未变化时才记录失败；旧路径的超时不能给出新路径的线路降温。
    fn record_failure_if_current(&self, epoch: u64, domain: &str) {
        crate::network_state::with_current_epoch(epoch, || {
            self.domain_health.record_failure(domain);
        });
    }

    /// 从 /setting 获取官方最新 APP 版本号并用于接口签名（失败静默）。
    pub async fn refresh_app_version(&self) {
        let result = self
            .with_candidates(|api_domain, ts| async move {
                let (http_resp, _) = self
                    .jm_request_on(
                        reqwest::Method::GET,
                        ApiPath::Setting,
                        None,
                        None,
                        ts,
                        true,
                        &api_domain,
                        None,
                    )
                    .await?;
                let status = http_resp.status();
                let body =
                    read_limited_text_body(http_resp, MAX_API_RESPONSE_BYTES, "设置响应体").await?;
                parse_setting_version(status, &body, ts)
            })
            .await;

        match result {
            Ok(version) if is_valid_version(&version) => {
                let current = self.app_version();
                if compare_versions(&version, &current) == std::cmp::Ordering::Greater {
                    tracing::info!(from = %current, to = %version, "已更新APP接口版本号");
                    *self.app_version.write() = version;
                }
            }
            Ok(version) => {
                tracing::warn!(version, "官方返回的版本号格式无效，保持使用内置版本");
            }
            Err(error) => {
                tracing::warn!(error = %error, "获取最新APP版本号失败，保持使用内置版本");
            }
        }
    }

    pub fn session_snapshot(&self) -> SessionChangedEvent {
        let state = self.session.read();
        SessionChangedEvent {
            session_epoch: state.epoch,
            profile: state.profile.clone(),
        }
    }

    pub(crate) fn require_session(&self, action: &str) -> anyhow::Result<SessionIdentity> {
        self.session
            .read()
            .identity()
            .with_context(|| format!("尚未登录，请登录后{action}"))
    }

    pub(crate) fn ensure_current_session(
        &self,
        identity: &SessionIdentity,
        action: &str,
    ) -> anyhow::Result<()> {
        identity.ensure_current(&self.session.read(), action)
    }

    pub(crate) fn guard_current_session<'a>(
        &'a self,
        identity: &SessionIdentity,
        action: &str,
    ) -> anyhow::Result<impl Drop + 'a> {
        identity.guard_current(&self.session, action)
    }

    pub fn cancel_login(&self) {
        self.cancel_login_with_reason(false);
    }

    /// 网络路径变化导致登录作废：与用户主动取消/改设置分开，自动登录应换路径重试。
    pub fn cancel_login_for_network_change(&self) {
        self.cancel_login_with_reason(true);
    }

    fn cancel_login_with_reason(&self, network_changed: bool) {
        let generation = self.auth_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if network_changed {
            self.auth_cancel_network_generation
                .store(generation, Ordering::SeqCst);
        } else {
            self.auth_cancel_network_generation
                .store(0, Ordering::SeqCst);
        }
        self.auth_cancel.send_if_modified(|current| {
            if generation > *current {
                *current = generation;
                true
            } else {
                false
            }
        });
    }

    /// 登录被取消时返回对应类别：若在本轮 `generation` 之后发生过因网络路径变化触发的取消，
    /// 则即使新一轮登录已再次递增 `auth_generation`，旧登录仍应收到可重试的 `LoginNetworkChanged`。
    fn cancelled_login_error(&self, generation: u64) -> anyhow::Error {
        if self.auth_cancel_network_generation.load(Ordering::SeqCst) > generation {
            crate::errors::login_network_changed()
        } else {
            crate::errors::login_cancelled()
        }
    }

    pub fn invalidate_session(&self) {
        self.cancel_login();
        let snapshot = {
            let mut state = self.session.write();
            state.epoch += 1;
            state.login_account.clear();
            state.token.clear();
            state.profile = None;
            SessionChangedEvent {
                session_epoch: state.epoch,
                profile: None,
            }
        };
        let _ = snapshot.emit(&self.app);
    }

    pub fn logout(&self) -> anyhow::Result<()> {
        let config = self.app.get_config();
        let write_guard = crate::config_updates::write_guard();
        let mut next = config.read().clone();
        next.username.clear();
        next.password.clear();
        next.auto_login = false;
        // 即使持久化失败也先使会话失效，调用方会明确收到保存错误。
        self.invalidate_session();
        let saved = crate::config_updates::commit(&self.app, &write_guard, next)?;
        drop(write_guard);
        crate::config_updates::publish(&self.app, &saved);
        Ok(())
    }

    fn app_version(&self) -> String {
        self.app_version.read().clone()
    }

    /// 当前接口签名使用的 APP 版本号（官方可动态升级），供连接诊断等功能复用。
    pub fn current_app_version(&self) -> String {
        self.app_version()
    }

    /// 在指定线路上发送请求（只做传输层，不换线路、不记录成功线路）。
    ///
    /// - `retry=true`：使用退避重试辅助并在网关级异常（502/503/504）时返回
    ///   可换线路的错误；仅用于可安全重放的读接口。
    /// - `retry=false`：写接口只发送一次，结果交由调用方核对。
    #[allow(clippy::too_many_arguments)]
    async fn jm_request_on(
        &self,
        method: reqwest::Method,
        path: ApiPath,
        query: Option<serde_json::Value>,
        form: Option<serde_json::Value>,
        ts: u64,
        retry: bool,
        api_domain: &str,
        identity: Option<&SessionIdentity>,
    ) -> anyhow::Result<(reqwest::Response, u64)> {
        self.jm_request_on_with_cookie(
            method, path, query, form, ts, retry, api_domain, identity, true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn jm_request_on_with_cookie(
        &self,
        method: reqwest::Method,
        path: ApiPath,
        query: Option<serde_json::Value>,
        form: Option<serde_json::Value>,
        ts: u64,
        retry: bool,
        api_domain: &str,
        identity: Option<&SessionIdentity>,
        include_cookie: bool,
    ) -> anyhow::Result<(reqwest::Response, u64)> {
        let tokenparam = format!("{ts},{}", self.app_version());
        let token = api_token(ts, path == ApiPath::GetScrambleId);
        let (login_revision, avs) = self
            .session
            .read()
            .request_credentials(identity, path.action_name())?;
        let path_str = path.as_str();
        let is_credential_login = path_str == "/login" && form.is_some();
        let url = format!("https://{api_domain}{path_str}");
        let client = if matches!(path, ApiPath::DailyCheckIn | ApiPath::ToggleFavorite) {
            self.api_write_client.read().clone()
        } else {
            self.api_client.read().clone()
        };
        let attach_cookie = include_cookie && !avs.is_empty() && !is_credential_login;
        let cookie_header = attach_cookie.then(|| format!("AVS={avs}"));

        let build_request = || {
            let mut request = client
                .request(method.clone(), &url)
                .header("token", &token)
                .header("tokenparam", &tokenparam)
                .header(
                    "user-agent",
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
                );
            if let Some(ref cookie) = cookie_header {
                request = request.header("cookie", cookie);
            }
            match &form {
                Some(payload) => request.query(&query).form(payload),
                None => request.query(&query),
            }
        };

        let send_result = if retry {
            send_with_transient_retry(build_request).await
        } else {
            build_request().send().await
        };
        let http_resp = match send_result {
            Ok(http_resp) => http_resp,
            Err(e) => {
                let timed_out = e.is_timeout();
                let error = if timed_out {
                    anyhow::Error::from(e).context("网络请求超时，请检查网络或线路后重试")
                } else {
                    anyhow::Error::from(e)
                };
                return Err(error);
            }
        };
        let status = http_resp.status();
        reject_api_redirect(status, Some(login_revision))?;
        if retry
            && matches!(
                status,
                StatusCode::BAD_GATEWAY
                    | StatusCode::SERVICE_UNAVAILABLE
                    | StatusCode::GATEWAY_TIMEOUT
            )
        {
            return Err(api_failure(status, None, "网关异常"));
        }
        Ok((http_resp, login_revision))
    }

    /// 所有请求共用的换线路闭环：传输层不可达、网关异常或被拦截的响应会换下一条
    /// 候选线路重试；业务解析成功后才会把该线路记为最近成功，避免被墙线路被优先复用。
    async fn with_candidates<T, Fut, F>(&self, mut attempt: F) -> anyhow::Result<T>
    where
        F: FnMut(String, u64) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>>,
    {
        self.run_candidates(true, CandidateFailover::RouteError, &mut attempt)
            .await
    }

    async fn run_candidates<T, Fut, F>(
        &self,
        retry: bool,
        failover: CandidateFailover,
        attempt: &mut F,
    ) -> anyhow::Result<T>
    where
        F: FnMut(String, u64) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<T>>,
    {
        let candidates = self.api_domain_candidates();
        // 请求开始时记录网络路径代际；换 VPN/代理/默认网络后，旧请求的结果
        // 不能写回新路径的线路健康状态。
        let network_epoch = crate::network_state::network_epoch();
        let mut last_error: Option<anyhow::Error> = None;
        // 总预算随用户设置的单请求超时动态扩展（保证即使设为 35s~60s 弱网档，也至少有预算轮换尝试 3 条候选线路）。
        let timeout_secs = u64::from(
            self.app
                .get_config()
                .read()
                .network_timeout_secs
                .clamp(5, 60),
        );
        let total_budget = Duration::from_secs(
            (timeout_secs.saturating_mul(3)).max(CANDIDATE_TOTAL_BUDGET.as_secs()),
        );
        let per_attempt_cap = Duration::from_secs(timeout_secs.saturating_add(6));
        let budget = tokio::time::Instant::now() + total_budget;
        for candidate in candidates {
            let now = tokio::time::Instant::now();
            if now >= budget {
                tracing::warn!(retry, "候选线路尝试超过总预算，提前返回");
                break;
            }
            let started = std::time::Instant::now();
            let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let attempt_deadline = (now + per_attempt_cap).min(budget);
            let attempt_res =
                match tokio::time::timeout_at(attempt_deadline, attempt(candidate.clone(), ts))
                    .await
                {
                    Ok(res) => res,
                    Err(_) => Err(anyhow::Error::from(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "候选线路请求超时，请检查网络或线路后重试",
                    ))),
                };
            match attempt_res {
                Ok(value) => {
                    self.record_success_if_current(network_epoch, &candidate, started.elapsed());
                    return Ok(value);
                }
                Err(error) if is_route_unreachable(&error) => {
                    self.record_failure_if_current(network_epoch, &candidate);
                    if !failover.allows(&error) {
                        return Err(error);
                    }
                    tracing::warn!(
                        domain = %candidate,
                        retry,
                        error = %error,
                        "线路不可用，尝试下一候选线路"
                    );
                    last_error = Some(error);
                }
                Err(error) => {
                    // 不该换线路的失败（业务错误、认证失败）直接终止；把它记下来，
                    // 否则「登录/每周必看失败」在日志里只有前端一句提示，无法定位。
                    tracing::warn!(
                        domain = %candidate,
                        retry,
                        error = %error,
                        "线路返回不可重试的失败，停止换线路"
                    );
                    return Err(error);
                }
            }
        }
        self.spawn_domain_refresh_in_background();
        let error = last_error.unwrap_or_else(|| anyhow!("没有可用线路"));
        Err(if retry {
            error.context("候选线路未能完成请求，请在设置 → 网络中检查线路或代理")
        } else {
            error.context("连接失败，请在设置 → 网络中检查线路或代理后重试")
        })
    }

    async fn jm_get_parsed<T: serde::de::DeserializeOwned>(
        &self,
        path: ApiPath,
        query: Option<serde_json::Value>,
    ) -> anyhow::Result<T> {
        self.jm_get_in_session(path, query, None).await
    }

    async fn jm_get_anonymous<T: serde::de::DeserializeOwned>(
        &self,
        path: ApiPath,
        query: Option<serde_json::Value>,
    ) -> anyhow::Result<T> {
        let action = path.action_name();
        self.with_candidates(|api_domain, ts| {
            let query = query.clone();
            async move {
                let (http_resp, login_revision) = self
                    .jm_request_on_with_cookie(
                        reqwest::Method::GET,
                        path,
                        query,
                        None,
                        ts,
                        true,
                        &api_domain,
                        None,
                        false,
                    )
                    .await?;
                parse_encrypted_resp_with_revision(http_resp, ts, action, login_revision).await
            }
        })
        .await
    }

    async fn jm_get_in_session<T: serde::de::DeserializeOwned>(
        &self,
        path: ApiPath,
        query: Option<serde_json::Value>,
        identity: Option<&SessionIdentity>,
    ) -> anyhow::Result<T> {
        let action = path.action_name();
        self.with_candidates(|api_domain, ts| {
            let query = query.clone();
            async move {
                let (http_resp, login_revision) = self
                    .jm_request_on(
                        reqwest::Method::GET,
                        path,
                        query,
                        None,
                        ts,
                        true,
                        &api_domain,
                        identity,
                    )
                    .await?;
                parse_encrypted_resp_with_revision(http_resp, ts, action, login_revision).await
            }
        })
        .await
    }

    /// 禁用中间件重试。签到只发一次，收藏仅在可确认请求未执行时换线。
    async fn post_without_retry_parsed<T: serde::de::DeserializeOwned>(
        &self,
        path: ApiPath,
        query: Option<serde_json::Value>,
        payload: Option<serde_json::Value>,
        action: &str,
        identity: &SessionIdentity,
    ) -> anyhow::Result<T> {
        self.run_candidates(
            false,
            match path {
                ApiPath::DailyCheckIn => CandidateFailover::Disabled,
                ApiPath::ToggleFavorite => CandidateFailover::FavoriteWrite,
                _ => CandidateFailover::RouteError,
            },
            &mut |api_domain, ts| {
                let query = query.clone();
                let payload = payload.clone();
                async move {
                    let (http_resp, login_revision) = self
                        .jm_request_on(
                            reqwest::Method::POST,
                            path,
                            query,
                            payload,
                            ts,
                            false,
                            &api_domain,
                            Some(identity),
                        )
                        .await?;
                    parse_encrypted_resp_with_revision(http_resp, ts, action, login_revision).await
                }
            },
        )
        .await
    }

    pub async fn login(&self, username: &str, password: &str) -> anyhow::Result<LoginRespData> {
        let started = Instant::now();
        let generation = self.auth_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.auth_cancel.send_if_modified(|current| {
            if generation > *current {
                *current = generation;
                true
            } else {
                false
            }
        });
        let mut cancellation = self.auth_cancel.subscribe();
        tracing::info!(
            generation,
            username_len = username.trim().chars().count(),
            "开始登录"
        );
        let _guard = self.auth_lock.lock().await;
        let current_generation = self.auth_generation.load(Ordering::SeqCst);
        if generation != current_generation {
            tracing::info!(
                generation,
                current_generation,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "登录在排队期间被取消"
            );
            return Err(self.cancelled_login_error(generation));
        }
        let config = self.app.get_config().read().clone();
        let single_login_secs = u64::from(config.network_timeout_secs.clamp(8, 35));
        let outer_login_timeout =
            Duration::from_secs((single_login_secs.saturating_mul(3)).max(45));
        let result = tokio::select! {
            result = tokio::time::timeout(outer_login_timeout, self.login_candidates(&config, username, password, generation, None)) => {
                result.map_err(|_| anyhow!("登录整体超时，请在设置 → 网络中检查线路或代理"))?
            },
            _ = cancellation.wait_for(|&cancel_gen| cancel_gen > generation) => {
                let current_generation = self.auth_generation.load(Ordering::SeqCst);
                let network_changed = self
                    .auth_cancel_network_generation
                    .load(Ordering::SeqCst) > generation;
                tracing::info!(
                    generation,
                    current_generation,
                    network_changed,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "登录等待期间收到取消通知"
                );
                Err(self.cancelled_login_error(generation))
            },
        };
        match &result {
            Ok(data) => tracing::info!(
                generation,
                session_epoch = data.session_epoch,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "登录成功"
            ),
            Err(error) => tracing::warn!(
                generation,
                elapsed_ms = started.elapsed().as_millis() as u64,
                error = %error,
                "登录失败"
            ),
        }
        result
    }

    fn ensure_login_attempt_valid(
        &self,
        base: &Config,
        generation: u64,
        network_epoch: u64,
    ) -> anyhow::Result<()> {
        {
            let config = self.app.get_config();
            let current = config.read();
            if !login_network_settings_unchanged(&current, base) {
                return Err(crate::errors::login_settings_changed());
            }
        }
        let current_generation = self.auth_generation.load(Ordering::SeqCst);
        if generation != current_generation {
            return Err(self.cancelled_login_error(generation));
        }
        if !crate::network_state::epoch_is_current(network_epoch) {
            return Err(crate::errors::login_network_changed());
        }
        Ok(())
    }

    async fn login_candidates(
        &self,
        config: &Config,
        username: &str,
        password: &str,
        generation: u64,
        refresh: Option<&SessionIdentity>,
    ) -> anyhow::Result<LoginRespData> {
        // 登录客户端在开始时按当时的 VPN/代理路径构建；路径变化后整轮结果作废。
        let network_epoch = crate::network_state::network_epoch();
        let login_timeout =
            Duration::from_secs(u64::from(config.network_timeout_secs.clamp(8, 35)));
        let client = config
            .apply_proxy(jm_api_client_builder(login_timeout))?
            .build()?;
        let form = json!({"username": username.trim(), "password": password});
        let candidates = self.api_domain_candidates();
        tracing::info!(
            generation,
            candidate_count = candidates.len(),
            api_domain_mode = ?config.api_domain_mode,
            proxy_mode = ?config.proxy_mode,
            "登录候选线路已准备"
        );
        let mut last_error = None;
        for (index, candidate) in candidates.iter().enumerate() {
            let attempt_started = Instant::now();
            self.ensure_login_attempt_valid(config, generation, network_epoch)?;
            if let Some(identity) = refresh {
                self.ensure_current_session(identity, "会话刷新")?;
            }
            tracing::info!(
                generation,
                attempt = index + 1,
                candidate_count = candidates.len(),
                domain = %candidate,
                "尝试登录线路"
            );
            let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let request = client
                .post(format!("https://{candidate}/login"))
                .header("token", api_token(ts, false))
                .header("tokenparam", format!("{ts},{}", self.app_version()))
                .header(
                    "user-agent",
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
                )
                .form(&form);
            let result = async {
                let response = request.send().await?;
                parse_encrypted_resp::<GetUserProfileRespData>(response, ts, "登录").await
            }
            .await;
            // 请求发出后网络路径可能已经切换（例如手动代理被跳过）：旧客户端
            // 拿到的结果不能提交会话，也不能写回新路径的健康状态。
            self.ensure_login_attempt_valid(config, generation, network_epoch)?;
            if let Some(identity) = refresh {
                self.ensure_current_session(identity, "会话刷新")?;
            }
            match result {
                Ok(profile) => {
                    tracing::info!(
                        generation,
                        attempt = index + 1,
                        domain = %candidate,
                        elapsed_ms = attempt_started.elapsed().as_millis() as u64,
                        "登录线路成功"
                    );
                    self.record_success_if_current(
                        network_epoch,
                        candidate,
                        attempt_started.elapsed(),
                    );
                    // 自动优选模式下保持 Auto，不把配置锁定到单条预设；
                    // 用户手动选某条预设时，若换线落到另一内置预设则同步该预设。
                    let mode = if config.api_domain_mode == ApiDomainMode::Auto
                        || candidate == &config.get_api_domain()
                    {
                        config.api_domain_mode
                    } else {
                        preset_mode_for_domain(candidate).unwrap_or(config.api_domain_mode)
                    };
                    let outcome = self.commit_login(
                        config,
                        username,
                        mode,
                        profile,
                        generation,
                        network_epoch,
                        refresh,
                    );
                    if let Err(error) = &outcome {
                        tracing::warn!(
                            generation,
                            domain = %candidate,
                            error = %error,
                            "登录提交失败"
                        );
                    }
                    return outcome;
                }
                Err(error) if is_route_unreachable(&error) => {
                    tracing::warn!(
                        generation,
                        attempt = index + 1,
                        domain = %candidate,
                        elapsed_ms = attempt_started.elapsed().as_millis() as u64,
                        error = %error,
                        "登录线路不可达，尝试下一条"
                    );
                    self.record_failure_if_current(network_epoch, candidate);
                    last_error = Some(error);
                }
                Err(error) => {
                    tracing::warn!(
                        generation,
                        attempt = index + 1,
                        domain = %candidate,
                        elapsed_ms = attempt_started.elapsed().as_millis() as u64,
                        error = %error,
                        "登录请求失败，停止换线"
                    );
                    return Err(error);
                }
            }
        }
        // 登录候选线路全部失败：同样触发一次后台静默重解析。
        self.spawn_domain_refresh_in_background();
        tracing::warn!(
            generation,
            candidate_count = candidates.len(),
            "登录候选线路全部失败"
        );

        Err(last_error
            .unwrap_or_else(|| anyhow!("没有可用线路"))
            .context("连接失败，请在设置 → 网络中手动切换线路"))
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_login(
        &self,
        base: &Config,
        username: &str,
        mode: ApiDomainMode,
        mut profile: GetUserProfileRespData,
        generation: u64,
        network_epoch: u64,
        refresh: Option<&SessionIdentity>,
    ) -> anyhow::Result<LoginRespData> {
        anyhow::ensure!(
            !profile.uid.is_empty() && !profile.s.is_empty(),
            "登录响应缺少有效账号或会话"
        );
        let config = self.app.get_config();
        {
            let current = config.read();
            if !login_network_settings_unchanged(&current, base) {
                return Err(crate::errors::login_settings_changed());
            }
        }
        let current_generation = self.auth_generation.load(Ordering::SeqCst);
        if generation != current_generation {
            return Err(self.cancelled_login_error(generation));
        }
        let (saved, epoch) = crate::network_state::with_current_epoch(network_epoch, || {
            let write_guard = crate::config_updates::write_guard();
            let current_generation = self.auth_generation.load(Ordering::SeqCst);
            if generation != current_generation {
                return Err(self.cancelled_login_error(generation));
            }
            let current = config.read().clone();
            if !login_network_settings_unchanged(&current, base) {
                return Err(crate::errors::login_settings_changed());
            }
            self.session.read().validate_login(refresh, &profile.uid)?;
            let mut next = current.clone();
            next.api_domain_mode = mode;
            let saved = if next.api_domain_mode != current.api_domain_mode {
                crate::config_updates::commit(&self.app, &write_guard, next)?
            } else {
                current
            };
            let token = profile.s.clone();
            profile.s.clear();
            profile.jar.clear();
            profile.photo = absolute_profile_photo(&saved.get_image_domain(), &profile.photo);
            let mut state = self.session.write();
            let current_generation = self.auth_generation.load(Ordering::SeqCst);
            if current_generation != generation {
                return Err(self.cancelled_login_error(generation));
            }
            state.install_login(refresh, username, token, profile.clone())?;
            Ok((saved, state.epoch))
        })
        .ok_or_else(|| {
            let current = config.read();
            if !login_network_settings_unchanged(&current, base) {
                crate::errors::login_settings_changed()
            } else {
                let current_generation = self.auth_generation.load(Ordering::SeqCst);
                if generation != current_generation {
                    self.cancelled_login_error(generation)
                } else {
                    crate::errors::login_network_changed()
                }
            }
        })??;
        crate::config_updates::publish(&self.app, &saved);
        let _ = SessionChangedEvent {
            session_epoch: epoch,
            profile: Some(profile.clone()),
        }
        .emit(&self.app);
        Ok(LoginRespData {
            profile,
            session_epoch: epoch,
            switched_api_domain_mode: (mode != base.api_domain_mode).then_some(mode),
        })
    }

    pub async fn get_user_profile(&self) -> anyhow::Result<GetUserProfileRespData> {
        let identity = self.require_session("刷新用户资料")?;
        self.get_user_profile_in_session(&identity).await
    }

    async fn get_user_profile_in_session(
        &self,
        identity: &SessionIdentity,
    ) -> anyhow::Result<GetUserProfileRespData> {
        let mut profile: GetUserProfileRespData = read_with_auth_refresh(
            || self.post_without_retry_parsed(ApiPath::Login, None, None, "刷新用户资料", identity),
            |revision| self.refresh_session(identity, revision),
        )
        .await?;
        let config = self.app.get_config();
        {
            let config = config.read();
            let mut session = self.session.write();
            identity.ensure_current(&session, "刷新用户资料")?;
            anyhow::ensure!(profile.uid == identity.uid, "账号已改变，忽略过期用户资料");
            if !profile.s.is_empty() {
                session.token = profile.s.clone();
            }
            profile.s.clear();
            profile.jar.clear();
            profile.photo = absolute_profile_photo(&config.get_image_domain(), &profile.photo);
            session.profile = Some(profile.clone());
        }
        let _ = SessionChangedEvent {
            session_epoch: identity.epoch,
            profile: Some(profile.clone()),
        }
        .emit(&self.app);
        Ok(profile)
    }

    async fn refresh_session(
        &self,
        identity: &SessionIdentity,
        login_revision: u64,
    ) -> anyhow::Result<()> {
        self.ensure_current_session(identity, "会话刷新")?;
        let _guard = self.auth_lock.lock().await;
        // 等待期间可能已切换会话。在同一临界区核对身份、去重和读取凭据。
        let (config, generation) = {
            let config = self.app.get_config();
            let config = config.read();
            let state = self.session.read();
            identity.ensure_current(&state, "会话刷新")?;
            if refresh_already_completed(&state, identity.epoch, login_revision) {
                return Ok(());
            }
            if !config.auto_login
                || config.username.trim().is_empty()
                || config.password.is_empty()
                || state.login_account != config.username.trim()
            {
                return Err(anyhow!("登录已失效，请重新登录"));
            }
            (config.clone(), self.auth_generation.load(Ordering::SeqCst))
        };
        let mut cancellation = self.auth_cancel.subscribe();
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(35), self.login_candidates(&config, &config.username, &config.password, generation, Some(identity))) => {
                result.map_err(|_| anyhow!("刷新登录超时"))??; Ok(())
            },
            _ = cancellation.wait_for(|&cancel_gen| cancel_gen > generation) => {
                Err(self.cancelled_login_error(generation))
            },
        }
    }

    pub async fn set_favorite(
        &self,
        aid: i64,
        desired: bool,
        session_epoch: u64,
    ) -> anyhow::Result<FavoriteChangedEvent> {
        anyhow::ensure!(aid > 0, "本地导入漫画不能加入云端收藏");
        let identity = self.require_session("收藏操作")?;
        anyhow::ensure!(
            identity.epoch == session_epoch,
            "账号已改变或退出，请重新确认收藏操作"
        );
        let _guard = self.favorite_lock.lock().await;
        self.ensure_current_session(&identity, "收藏操作")?;
        let before = self
            .get_favorite_status(aid, &identity)
            .await
            .context("核对云端收藏状态失败")?;
        let reconciled = if before == desired {
            Ok((desired, None))
        } else {
            let written = self
                .toggle_favorite_comic(aid, &identity)
                .await
                .and_then(ToggleFavoriteRespData::into_is_favorite);
            let operation_identity = &identity;
            reconcile_favorite_write(desired, written, |revision| async move {
                if let Some(revision) = revision {
                    self.refresh_session(operation_identity, revision).await?;
                }
                self.get_favorite_status(aid, operation_identity).await
            })
            .await
        };
        self.ensure_current_session(&identity, "收藏操作")?;
        let (actual, failure) = reconciled?;
        let event = FavoriteChangedEvent {
            comic_id: aid,
            is_favorite: actual,
            session_epoch: identity.epoch,
        };
        let _ = event.emit(&self.app);
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(event)
    }

    async fn get_favorite_status(
        &self,
        aid: i64,
        identity: &SessionIdentity,
    ) -> anyhow::Result<bool> {
        let status: FavoriteStatus = self
            .get_with_auth_refresh(ApiPath::GetComic, json!({"id": aid}), identity)
            .await?;
        status.confirmed_for(aid)
    }

    /// 当月签到面板。`GET /daily?user_id=...`
    pub async fn get_daily_check_in(&self) -> anyhow::Result<DailyCheckInState> {
        let identity = self.require_session("获取签到状态")?;
        self.get_daily_check_in_for(&identity).await
    }

    async fn get_daily_check_in_for(
        &self,
        identity: &SessionIdentity,
    ) -> anyhow::Result<DailyCheckInState> {
        let resp: DailyCheckInRespData = self
            .get_with_auth_refresh(
                ApiPath::DailyCheckInStatus,
                json!({ "user_id": identity.uid }),
                identity,
            )
            .await?;
        Ok(DailyCheckInState::from_resp_data(resp))
    }

    /// 今日签到。`POST /daily_chk`
    ///
    /// 写接口语义：服务端对「今天已签过」同样回 200 + 一句文案，所以成败不能只看
    /// HTTP 状态，也不能匹配中文文案（文案随时会改）。做法是签到后重新拉一次面板，
    /// 用「已签天数是否增加」判定，并把最新面板一并返回供界面刷新。
    pub async fn daily_check_in(&self, session_epoch: u64) -> anyhow::Result<DailyCheckInOutcome> {
        let identity = self.require_session("签到")?;
        anyhow::ensure!(
            identity.epoch == session_epoch,
            "账号已改变或退出，请重新确认签到"
        );
        // 写入和回查使用同一把锁，重叠的调用不进入等待队列。
        let _guard = self
            .daily_check_in_lock
            .try_lock()
            .context("正在核对上一笔签到，请稍后刷新签到状态")?;
        let before = self.get_daily_check_in_for(&identity).await?;
        anyhow::ensure!(
            before.daily_id > 0,
            "签到活动信息缺失，请在「我的」页下拉刷新后重试"
        );
        let payload = json!({ "user_id": identity.uid, "daily_id": before.daily_id.to_string() });
        let outcome = reconcile_daily_check_in(
            before.signed_days,
            self.post_without_retry_parsed(
                ApiPath::DailyCheckIn,
                None,
                Some(payload),
                "签到",
                &identity,
            ),
            self.get_daily_check_in_for(&identity),
        )
        .await?;
        if outcome.just_signed {
            // 金币与经验都挂靠在用户资料上，签到后需要重新拉取才能看到新数值
            if let Err(error) = self.get_user_profile_in_session(&identity).await {
                tracing::warn!(error = %error, "签到成功但刷新用户资料失败");
            }
        }

        self.ensure_current_session(&identity, "签到")?;
        Ok(outcome)
    }

    pub async fn search(
        &self,
        keyword: &str,
        page: i64,
        sort: SearchSort,
    ) -> anyhow::Result<SearchResp> {
        let query = json!({
            "main_tag": 0,
            "search_query": keyword,
            "page": page,
            "o": sort.as_str(),
        });
        let data = self
            .with_candidates(|api_domain, ts| {
                let query = query.clone();
                async move {
                    let (http_resp, _) = self
                        .jm_request_on(
                            reqwest::Method::GET,
                            ApiPath::Search,
                            Some(query),
                            None,
                            ts,
                            true,
                            &api_domain,
                            None,
                        )
                        .await?;
                    parse_encrypted_raw_data(http_resp, ts, "搜索").await
                }
            })
            .await?;
        let summarize_payload = |raw: &str| -> String {
            let preview: String = raw.chars().take(512).collect();
            if raw.chars().nth(512).is_some() {
                format!("{preview}...(truncated)")
            } else {
                preview
            }
        };
        let value: serde_json::Value = serde_json::from_str(&data)
            .with_context(|| format!("解析搜索响应失败: {}", summarize_payload(&data)))?;
        // 只有显式存在且大于 0 的 redirect_aid 才算 JM 号跳转
        if let Some(aid) = crate::responses::redirect_aid(&value) {
            let comic_resp_data = self.get_comic(aid).await?;
            return Ok(SearchResp::ComicRespData(Box::new(comic_resp_data)));
        }
        let search_resp_data: SearchRespData =
            serde_json::from_value(value).with_context(|| {
                format!(
                    "将解密后的数据解析为SearchRespData失败: {}",
                    summarize_payload(&data)
                )
            })?;
        Ok(SearchResp::SearchRespData(search_resp_data))
    }

    pub(crate) async fn get_comic_in_session(
        &self,
        aid: i64,
        identity: Option<&SessionIdentity>,
    ) -> anyhow::Result<GetComicRespData> {
        if let Some(identity) = identity {
            self.get_with_auth_refresh(ApiPath::GetComic, json!({"id": aid}), identity)
                .await
        } else {
            self.get_comic(aid).await
        }
    }

    pub async fn get_comic(&self, aid: i64) -> anyhow::Result<GetComicRespData> {
        let query = json!({"id": aid});
        let current_identity = self.session.read().identity();
        if let Some(identity) = current_identity {
            let auto_login = self.app.get_config().read().auto_login;
            get_comic_with_optional_auth(
                auto_login,
                || self.jm_get_in_session(ApiPath::GetComic, Some(query.clone()), Some(&identity)),
                |revision| self.refresh_session(&identity, revision),
                || self.session.read().identity().as_ref() != Some(&identity),
                || self.jm_get_anonymous(ApiPath::GetComic, Some(query.clone())),
            )
            .await
        } else {
            match self
                .jm_get_in_session(ApiPath::GetComic, Some(query.clone()), None)
                .await
            {
                Err(error) if is_authentication_error(&error) => {
                    self.jm_get_anonymous(ApiPath::GetComic, Some(query)).await
                }
                other => other,
            }
        }
    }

    pub async fn get_chapter(&self, id: i64) -> anyhow::Result<GetChapterRespData> {
        self.with_candidates(|domain, ts| async move {
            let (response, revision) = self
                .jm_request_on(
                    reqwest::Method::GET,
                    ApiPath::GetChapter,
                    Some(json!({"id": id})),
                    None,
                    ts,
                    true,
                    &domain,
                    None,
                )
                .await?;
            parse_chapter_response(response, ts, id, revision).await
        })
        .await
    }

    pub async fn get_scramble_id(&self, id: i64) -> anyhow::Result<i64> {
        let query_base = json!({
            "id": id,
            "mode": "vertical",
            "page": 0,
            "app_img_shunt": 1,
            "express": "off",
        });
        self.with_candidates(|api_domain, ts| {
            let mut query = query_base.clone();
            query["v"] = json!(ts);
            async move {
                let (http_resp, _) = self
                    .jm_request_on(
                        reqwest::Method::GET,
                        ApiPath::GetScrambleId,
                        Some(query),
                        None,
                        ts,
                        true,
                        &api_domain,
                        None,
                    )
                    .await?;
                let status = http_resp.status();
                let body =
                    read_limited_text_body(http_resp, MAX_API_RESPONSE_BYTES, "API响应体").await?;
                parse_scramble_id_response(status, &body)
            }
        })
        .await
    }

    pub async fn get_favorite_folder(
        &self,
        folder_id: i64,
        page: i64,
        sort: FavoriteSort,
    ) -> anyhow::Result<GetFavoriteRespData> {
        let identity = self.require_session("获取收藏夹")?;
        self.get_favorite_folder_for(folder_id, page, sort, &identity)
            .await
    }

    pub(crate) async fn get_favorite_folder_for(
        &self,
        folder_id: i64,
        page: i64,
        sort: FavoriteSort,
        identity: &SessionIdentity,
    ) -> anyhow::Result<GetFavoriteRespData> {
        let query = json!({"page": page, "o": sort.as_str(), "folder_id": folder_id});
        self.get_with_auth_refresh(ApiPath::GetFavoriteFolder, query, identity)
            .await
    }

    async fn get_with_auth_refresh<T: serde::de::DeserializeOwned>(
        &self,
        path: ApiPath,
        query: serde_json::Value,
        identity: &SessionIdentity,
    ) -> anyhow::Result<T> {
        let fetch = || self.jm_get_in_session(path, Some(query.clone()), Some(identity));
        let result =
            read_with_auth_refresh(fetch, |revision| self.refresh_session(identity, revision))
                .await;
        self.ensure_current_session(identity, path.action_name())?;
        result
    }

    pub async fn get_weekly_info(&self) -> anyhow::Result<GetWeeklyInfoRespData> {
        self.jm_get_parsed(ApiPath::GetWeeklyInfo, None).await
    }

    pub async fn get_weekly(
        &self,
        category_id: &str,
        type_id: &str,
    ) -> anyhow::Result<GetWeeklyRespData> {
        let query = json!({
            "id": category_id,
            "type": type_id,
        });
        self.jm_get_parsed(ApiPath::GetWeekly, Some(query)).await
    }

    async fn toggle_favorite_comic(
        &self,
        aid: i64,
        identity: &SessionIdentity,
    ) -> anyhow::Result<ToggleFavoriteRespData> {
        let form = json!({
            "aid": aid,
        });
        self.post_without_retry_parsed(
            ApiPath::ToggleFavorite,
            None,
            Some(form),
            ApiPath::ToggleFavorite.action_name(),
            identity,
        )
        .await
    }

    pub(crate) async fn get_img_data_and_format(
        &self,
        url: &str,
        validator: Option<&str>,
    ) -> anyhow::Result<ImageResponse> {
        let url = Url::parse(url)?;
        let primary_domain = {
            let config = self.app.get_config();
            let config = config.read();
            self.primary_api_domain(&config)
        };
        let referer = format!("https://{primary_domain}");
        let build_request = || {
            self.img_client
                .read()
                .get(url.clone())
                .header("user-agent", IMAGE_USER_AGENT)
                .header("accept", IMAGE_ACCEPT)
                .header("x-requested-with", IMAGE_REQUESTED_WITH)
                .header("accept-language", IMAGE_ACCEPT_LANGUAGE)
                .header("referer", referer.clone())
        };

        let validator = validator.filter(|etag| is_strong_etag(etag));
        let mut request = build_request();
        if let Some(etag) = validator {
            request = request
                .header(header::IF_NONE_MATCH, etag)
                .header(header::CACHE_CONTROL, "no-cache");
        }
        let mut response = request.send().await.map_err(image_request_error)?;
        if response.status() == StatusCode::NOT_MODIFIED && validator.is_some() {
            if confirms_cached_image(&response, &url, validator) {
                return Ok(ImageResponse::Unchanged);
            }
            // 没有匹配的强 ETag 时重新请求完整图片。
            response = build_request().send().await.map_err(image_request_error)?;
        }
        let (mut data, mut etag) =
            decode_image_response(response, &url, MAX_IMAGE_RESPONSE_BYTES).await?;

        if data.is_empty() {
            // 上游偶发返回空缓存。带时间戳重新请求，不复用不同 URL 的 ETag。
            let ts = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let response = build_request()
                .query(&[("ts", ts)])
                .send()
                .await
                .map_err(image_request_error)?;
            (data, _) = decode_image_response(response, &url, MAX_IMAGE_RESPONSE_BYTES).await?;
            etag = None;
        }

        let format = image::guess_format(&data)
            .context("无法从图片数据中猜测出图片格式，可能图片数据不完整或已损坏")?;
        Ok(ImageResponse::Downloaded { data, format, etag })
    }

    /// 供 `jmimg://` 在线封面与头像协议使用的快速下载入口：
    /// 使用独立短超时的 `cover_client`（无同域名退避死磕重试），并严格限制响应体不超过 4 MB。
    pub(crate) async fn get_online_cover_bytes(&self, url: &str) -> anyhow::Result<Bytes> {
        let parsed_url = Url::parse(url)?;
        let primary_domain = {
            let config = self.app.get_config();
            let config = config.read();
            self.primary_api_domain(&config)
        };
        let referer = format!("https://{primary_domain}");
        let client = self.cover_client.read().clone();
        let response = client
            .get(parsed_url.clone())
            .header("user-agent", IMAGE_USER_AGENT)
            .header("accept", IMAGE_ACCEPT)
            .header("x-requested-with", IMAGE_REQUESTED_WITH)
            .header("accept-language", IMAGE_ACCEPT_LANGUAGE)
            .header("referer", referer)
            .send()
            .await
            .context("在线封面请求失败")?;
        let (data, _) =
            decode_image_response(response, &parsed_url, MAX_COVER_RESPONSE_BYTES).await?;
        anyhow::ensure!(!data.is_empty(), "在线封面响应为空");
        Ok(data)
    }
}

pub(crate) enum ImageResponse {
    Unchanged,
    Downloaded {
        data: Bytes,
        format: ImageFormat,
        etag: Option<String>,
    },
}

pub(crate) fn is_strong_etag(value: &str) -> bool {
    value.len() <= 512
        && value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .is_some_and(|opaque| {
                opaque
                    .bytes()
                    .all(|byte| byte == 0x21 || (0x23..=0x7e).contains(&byte))
            })
}

fn strong_etag(headers: &header::HeaderMap) -> Option<&str> {
    let mut tags = headers.get_all(header::ETAG).iter();
    let value = tags.next()?.to_str().ok()?;
    (tags.next().is_none() && is_strong_etag(value)).then_some(value)
}

fn confirms_cached_image(response: &reqwest::Response, url: &Url, expected: Option<&str>) -> bool {
    response.status() == StatusCode::NOT_MODIFIED
        && response.url() == url
        && strong_etag(response.headers()).is_some_and(|etag| Some(etag) == expected)
}

async fn decode_image_response(
    response: reqwest::Response,
    url: &Url,
    max_bytes: usize,
) -> anyhow::Result<(Bytes, Option<String>)> {
    let status = response.status();
    if status != StatusCode::OK {
        let text =
            read_limited_text_body(response, MAX_ERROR_RESPONSE_BYTES, "图片错误响应体").await?;
        let snippet: String = text.chars().take(MAX_ERROR_BODY_CHARS).collect();
        return Err(anyhow::Error::new(ImageHttpStatusError {
            status,
            url: url.to_string(),
            snippet,
        }));
    }
    let etag = if response.url() == url {
        strong_etag(response.headers()).map(str::to_owned)
    } else {
        None
    };
    Ok((
        read_limited_body(response, max_bytes, "图片响应体").await?,
        etag,
    ))
}

fn image_request_error(error: reqwest::Error) -> anyhow::Error {
    let timed_out = error.is_timeout();
    if timed_out {
        anyhow::Error::from(error).context("图片请求超时，请检查网络或线路后重试")
    } else {
        anyhow::Error::from(error).context("图片请求失败")
    }
}

fn checked_accumulated_len(
    current_len: usize,
    chunk_len: usize,
    limit: usize,
) -> anyhow::Result<usize> {
    let next_len = current_len
        .checked_add(chunk_len)
        .context("响应体长度计算溢出")?;
    if next_len > limit {
        return Err(anyhow!(
            "响应体实际大小至少为`{next_len}`字节，超过上限`{limit}`字节"
        ));
    }
    Ok(next_len)
}

async fn read_limited_body(
    mut http_resp: reqwest::Response,
    limit: usize,
    body_name: &str,
) -> anyhow::Result<Bytes> {
    if let Some(content_length) = http_resp.content_length() {
        let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
        if content_length > limit_u64 {
            return Err(anyhow!(
                "{body_name}声明的大小`{content_length}`字节超过上限`{limit}`字节"
            ));
        }
    }

    let initial_capacity = http_resp
        .content_length()
        .and_then(|length| usize::try_from(length).ok())
        .map_or(0, |length| length.min(limit));
    let mut body = BytesMut::with_capacity(initial_capacity);
    while let Some(chunk) = http_resp.chunk().await.map_err(|error| {
        let reason = if error.is_timeout() {
            "读取超时"
        } else {
            "读取失败"
        };
        anyhow::Error::from(error).context(format!("{body_name}{reason}"))
    })? {
        checked_accumulated_len(body.len(), chunk.len(), limit)
            .context(format!("读取{body_name}失败"))?;
        body.extend_from_slice(&chunk);
    }
    Ok(body.freeze())
}

async fn read_limited_text_body(
    http_resp: reqwest::Response,
    limit: usize,
    body_name: &str,
) -> anyhow::Result<String> {
    let body = read_limited_body(http_resp, limit, body_name).await?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn login_network_settings_unchanged(current: &Config, base: &Config) -> bool {
    current.api_domain_mode == base.api_domain_mode
        && current.get_api_domain() == base.get_api_domain()
        && current.proxy_mode == base.proxy_mode
        && current.proxy_host == base.proxy_host
        && current.proxy_port == base.proxy_port
        && current.bypass_proxy_when_vpn == base.bypass_proxy_when_vpn
}

fn https_only_redirect_policy(max_hops: usize) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= max_hops || attempt.url().scheme() != "https" {
            attempt.stop()
        } else {
            attempt.follow()
        }
    })
}

pub(super) fn timed_client_builder(total_timeout: Duration) -> reqwest::ClientBuilder {
    let connect_secs = (total_timeout.as_secs() / 2).clamp(4, 15);
    let read_secs = total_timeout.as_secs().clamp(5, 45);
    crate::tls::client_builder()
        .connect_timeout(Duration::from_secs(connect_secs))
        .read_timeout(Duration::from_secs(read_secs))
        .timeout(total_timeout)
}

fn jm_api_client_builder(total_timeout: Duration) -> reqwest::ClientBuilder {
    // 凭据只发给当前候选。换线由业务层选取下一项并重新核对会话。
    timed_client_builder(total_timeout).redirect(reqwest::redirect::Policy::none())
}

const API_RETRY_TOTAL_BUDGET: Duration = Duration::from_secs(5);
const API_RETRY_BASE_DELAY_MS: u64 = 850;

fn is_transient_api_error(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
}

fn is_transient_api_status(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
        )
}

async fn send_with_transient_retry(
    mut build_request: impl FnMut() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, reqwest::Error> {
    let started = Instant::now();
    let mut attempt = 0u32;
    loop {
        let result = build_request().send().await;
        let should_retry = match &result {
            Ok(resp) => is_transient_api_status(resp.status()),
            Err(err) => is_transient_api_error(err),
        };
        if !should_retry {
            return result;
        }
        let jitter_ms = u64::from((attempt.wrapping_mul(73)) % 151);
        let delay = Duration::from_millis(API_RETRY_BASE_DELAY_MS + jitter_ms);
        if started.elapsed().saturating_add(delay) > API_RETRY_TOTAL_BUDGET {
            return result;
        }
        attempt = attempt.saturating_add(1);
        tokio::time::sleep(delay).await;
    }
}

async fn get_comic_with_optional_auth<T, AuthFut, RefreshFut, AnonFut>(
    auto_login: bool,
    mut auth_read: impl FnMut() -> AuthFut,
    refresh: impl FnOnce(u64) -> RefreshFut,
    session_changed: impl Fn() -> bool,
    anon_read: impl FnOnce() -> AnonFut,
) -> anyhow::Result<T>
where
    AuthFut: std::future::Future<Output = anyhow::Result<T>>,
    RefreshFut: std::future::Future<Output = anyhow::Result<()>>,
    AnonFut: std::future::Future<Output = anyhow::Result<T>>,
{
    match auth_read().await {
        Ok(resp) => Ok(resp),
        Err(error) if is_authentication_error(&error) => {
            if auto_login {
                if let Some(revision) = request_login_revision(&error) {
                    match refresh(revision).await {
                        Ok(()) => match auth_read().await {
                            Ok(resp) => return Ok(resp),
                            Err(retry_err)
                                if is_authentication_error(&retry_err) || session_changed() =>
                            {
                                tracing::warn!(
                                    error = %retry_err,
                                    "刷新会话后获取漫画详情仍遇会话异常，回退匿名请求"
                                );
                            }
                            Err(retry_err) => return Err(retry_err),
                        },
                        Err(refresh_err) => {
                            tracing::warn!(
                                error = %refresh_err,
                                "获取漫画详情自动刷新会话失败，回退匿名请求"
                            );
                        }
                    }
                }
            } else {
                tracing::warn!("获取漫画详情时登录态已过期且未启用自动登录，回退匿名请求");
            }
            anon_read().await
        }
        Err(_) if session_changed() => anon_read().await,
        Err(error) => Err(error),
    }
}

fn build_client_or_fallback(
    builder: reqwest::ClientBuilder,
    fallback: impl FnOnce() -> reqwest::ClientBuilder,
    label: &str,
) -> reqwest::Client {
    match builder.build() {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(label, %error, "构建 HTTP 客户端失败，回退无代理默认配置");
            fallback()
                .no_proxy()
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        }
    }
}

/// 构建两套持久 API 客户端：
/// 普通读/登录客户端复用连接池；非幂等写接口客户端显式关闭底层连接重放重试。
pub fn create_api_clients(app: &AppHandle) -> (reqwest::Client, reqwest::Client) {
    let timeout = api_client_timeout(app);
    let read_client = build_client_or_fallback(
        api_reqwest_client_builder(app),
        || jm_api_client_builder(timeout),
        "JmClient",
    );
    let write_client = build_client_or_fallback(
        api_reqwest_client_builder(app).retry(reqwest::retry::never()),
        || jm_api_client_builder(timeout).retry(reqwest::retry::never()),
        "JmClientWrite",
    );
    (read_client, write_client)
}

fn api_client_timeout(app: &AppHandle) -> Duration {
    let config = app.get_config();
    let config = config.read();
    Duration::from_secs(u64::from(config.network_timeout_secs.clamp(5, 60)))
}

fn api_reqwest_client_builder(app: &AppHandle) -> reqwest::ClientBuilder {
    let config = app.get_config();
    let config = config.read();
    let timeout = Duration::from_secs(u64::from(config.network_timeout_secs.clamp(5, 60)));
    let builder = jm_api_client_builder(timeout);
    config.apply_proxy_best_effort(builder, "JmClient")
}

pub fn create_img_client(app: &AppHandle) -> reqwest::Client {
    let config = app.get_config();
    let cfg = config.read();
    let timeout_secs = u64::from(cfg.network_timeout_secs.clamp(5, 60));
    let connect_secs = (timeout_secs / 2).clamp(5, 15);
    let read_idle_secs = timeout_secs.clamp(15, 60);
    // 章节大图靠单次 chunk 空闲 read_timeout 检测死连接，不用 120s 总挂钟超时掐断弱网稳定传输的大体积长条图；
    // 也不在同域名上叠加盲重试，将重试机会直接让给 image_download 的跨备用 CDN 容灾换线。
    let make_base = || {
        crate::tls::client_builder()
            .connect_timeout(Duration::from_secs(connect_secs))
            .read_timeout(Duration::from_secs(read_idle_secs))
            .timeout(Duration::from_secs(600))
            .redirect(https_only_redirect_policy(3))
            .pool_max_idle_per_host(16)
            .tcp_nodelay(true)
    };
    let builder = cfg.apply_proxy_best_effort(make_base(), "JmClient图片");
    build_client_or_fallback(builder, make_base, "JmClient图片")
}

pub fn create_cover_client(app: &AppHandle) -> reqwest::Client {
    let config = app.get_config();
    let cfg = config.read();
    let timeout_secs = u64::from(cfg.network_timeout_secs.clamp(5, 60));
    let connect_secs = (timeout_secs / 4).clamp(3, 6);
    let read_secs = (timeout_secs / 2).clamp(5, 10);
    let total_secs = timeout_secs.clamp(6, 12);
    let make_base = || {
        crate::tls::client_builder()
            .connect_timeout(Duration::from_secs(connect_secs))
            .read_timeout(Duration::from_secs(read_secs))
            .timeout(Duration::from_secs(total_secs))
            .redirect(https_only_redirect_policy(3))
            .pool_max_idle_per_host(8)
            .tcp_nodelay(true)
    };
    let builder = cfg.apply_proxy_best_effort(make_base(), "JmClient在线封面");
    build_client_or_fallback(builder, make_base, "JmClient在线封面")
}

/// 头像地址：接口通常只返回文件名（如 `u/xxx.jpg`），补全为图片域名下的完整地址；
/// 已带协议或为空的返回值保持原样，避免拼出 `https://cdn/media/users/https://...`。
fn absolute_profile_photo(image_domain: &str, photo: &str) -> String {
    let photo = photo.trim();
    if photo.is_empty() || photo.starts_with("http://") || photo.starts_with("https://") {
        return photo.to_string();
    }
    let photo = photo.trim_start_matches('/');
    format!("https://{image_domain}/media/users/{photo}")
}

fn is_valid_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (1..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |version: &str| -> Vec<u64> {
        version
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let mut left = parse(a);
    let mut right = parse(b);
    let length = left.len().max(right.len());
    left.resize(length, 0);
    right.resize(length, 0);
    left.cmp(&right)
}

fn parse_setting_version(status: StatusCode, body: &str, ts: u64) -> anyhow::Result<String> {
    let snippet: String = body.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if status != StatusCode::OK {
        let detail = if snippet.trim().is_empty() {
            "获取设置响应失败"
        } else {
            &snippet
        };
        return Err(api_failure(status, None, detail));
    }

    let mut value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => {
            return Err(api_failure(status, None, &snippet).context("解析/setting响应失败"));
        }
    };
    // 响应可能是明文 JSON，也可能是 data 字段的加密包络
    if let Some(data) = value.get("data").and_then(|v| v.as_str()) {
        if let Ok(decrypted) = decrypt_data(ts, data) {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&decrypted) {
                value = parsed;
            }
        }
    }
    value
        .get("jm3_version")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .context("/setting响应缺少jm3_version字段")
}

fn parse_scramble_id_response(status: StatusCode, body: &str) -> anyhow::Result<i64> {
    let snippet: String = body.chars().take(MAX_ERROR_BODY_CHARS).collect();
    if status != StatusCode::OK {
        let detail = if snippet.trim().is_empty() {
            "获取scramble_id失败"
        } else {
            &snippet
        };
        return Err(api_failure(status, None, detail));
    }
    // 解析失败必须报错而不是猜默认值：块数错误会让反混淆后的图片
    // “能打开但内容错乱”，静默写入会污染整章。
    if let Some(scramble_id) = body
        .split("var scramble_id = ")
        .nth(1)
        .and_then(|s| s.split(';').next())
        .and_then(|s| s.trim().parse::<i64>().ok())
    {
        return Ok(scramble_id);
    }
    if has_blocked_or_parked_marker(body) {
        return Err(anyhow::Error::new(ApiFailure {
            status,
            authentication: false,
            unavailable: true,
            login_revision: None,
            message: snippet,
        })
        .context("获取scramble_id命中拦截或停放页"));
    }
    Err(anyhow!("解析scramble_id失败，页面结构可能已变化"))
}

async fn parse_encrypted_raw_data(
    http_resp: reqwest::Response,
    ts: u64,
    action_name: &str,
) -> anyhow::Result<String> {
    parse_encrypted_raw_data_with_revision(http_resp, ts, action_name, None).await
}

async fn parse_encrypted_raw_data_with_revision(
    http_resp: reqwest::Response,
    ts: u64,
    action_name: &str,
    login_revision: Option<u64>,
) -> anyhow::Result<String> {
    let envelope = read_api_envelope(http_resp, login_revision).await?;
    decrypt_api_payload(&envelope, ts, action_name)
}

async fn read_api_envelope(
    http_resp: reqwest::Response,
    login_revision: Option<u64>,
) -> anyhow::Result<JmResp> {
    let status = http_resp.status();
    reject_api_redirect(status, login_revision)?;
    let body = read_limited_text_body(http_resp, MAX_API_RESPONSE_BYTES, "API响应体").await?;
    let value: serde_json::Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) => {
            // 非 JSON 响应通常是网关/拦截页面：截取开头作为特征判断能否换线路
            let snippet: String = body.chars().take(MAX_ERROR_BODY_CHARS).collect();
            return Err(api_failure_with_revision(
                status,
                None,
                &snippet,
                login_revision,
            ));
        }
    };
    let message = extract_api_error_message(&value);
    let code = value.get("code").and_then(serde_json::Value::as_i64);
    if status != StatusCode::OK || code != Some(200) {
        return Err(api_failure_with_revision(
            status,
            code,
            message.as_deref().unwrap_or("服务器未返回成功状态"),
            login_revision,
        ));
    }
    serde_json::from_value(value).context("服务器响应包络格式无效")
}

fn decrypt_api_payload(envelope: &JmResp, ts: u64, action_name: &str) -> anyhow::Result<String> {
    let data = envelope
        .data
        .as_str()
        .context(format!("{action_name}失败，data字段不是字符串"))?;
    decrypt_data(ts, data)
}

async fn parse_chapter_response(
    response: reqwest::Response,
    ts: u64,
    chapter_id: i64,
    login_revision: u64,
) -> anyhow::Result<GetChapterRespData> {
    let envelope = read_api_envelope(response, Some(login_revision)).await?;
    // 某些镜像返回成功包络，但 data 本身是 []，或解密后的 images 为空。
    // 在候选线路内验证清单，避免将空响应记为成功并结束换线。
    if !envelope.data.as_array().is_some_and(Vec::is_empty) {
        let data = decrypt_api_payload(&envelope, ts, ApiPath::GetChapter.action_name())?;
        let chapter: GetChapterRespData =
            serde_json::from_str(&data).context("解密后的响应字段格式无效")?;
        if !chapter.images.is_empty() {
            return Ok(chapter);
        }
    }
    Err(ApiFailure {
        status: StatusCode::OK,
        authentication: false,
        unavailable: true,
        login_revision: Some(login_revision),
        message: format!("当前漫画信息线路未返回章节 {chapter_id} 的图片清单"),
    }
    .into())
}

pub(crate) async fn parse_encrypted_resp<T: serde::de::DeserializeOwned>(
    http_resp: reqwest::Response,
    ts: u64,
    action_name: &str,
) -> anyhow::Result<T> {
    parse_encrypted_resp_inner(http_resp, ts, action_name, None).await
}

async fn parse_encrypted_resp_with_revision<T: serde::de::DeserializeOwned>(
    http_resp: reqwest::Response,
    ts: u64,
    action_name: &str,
    login_revision: u64,
) -> anyhow::Result<T> {
    parse_encrypted_resp_inner(http_resp, ts, action_name, Some(login_revision)).await
}

async fn parse_encrypted_resp_inner<T: serde::de::DeserializeOwned>(
    http_resp: reqwest::Response,
    ts: u64,
    action_name: &str,
    login_revision: Option<u64>,
) -> anyhow::Result<T> {
    let data =
        parse_encrypted_raw_data_with_revision(http_resp, ts, action_name, login_revision).await?;
    serde_json::from_str::<T>(&data).context("解密后的响应字段格式无效")
}

#[cfg(test)]
mod tests {
    use super::{
        absolute_profile_photo, api_failure, checked_accumulated_len, is_route_unreachable,
    };

    #[test]
    fn profile_photo_becomes_absolute_only_once() {
        assert_eq!(
            absolute_profile_photo("img.example.com", "u/123.jpg"),
            "https://img.example.com/media/users/u/123.jpg"
        );
        assert_eq!(
            absolute_profile_photo("img.example.com", "https://other.example/x.jpg"),
            "https://other.example/x.jpg"
        );
        assert_eq!(absolute_profile_photo("img.example.com", ""), "");
    }

    #[test]
    fn blocked_and_gateway_responses_are_retryable_on_other_lines() {
        use reqwest::StatusCode;
        let blocked = api_failure(StatusCode::OK, None, "<html>Access Denied</html>");
        assert!(is_route_unreachable(&blocked));
        // 域名被停放商接管：HTTP 200 + HTML 跳转页，必须换线路而不是直接失败
        let parked = api_failure(
            StatusCode::OK,
            None,
            r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#,
        );
        assert!(is_route_unreachable(&parked));
        // 业务响应是 JSON：不能因为报文里出现 html 字样就误判
        let business = api_failure(StatusCode::OK, Some(201), "目标漫画不存在");
        assert!(!is_route_unreachable(&business));
        let forbidden = api_failure(StatusCode::FORBIDDEN, None, "forbidden");
        assert!(is_route_unreachable(&forbidden));
        let gateway = api_failure(StatusCode::BAD_GATEWAY, None, "bad gateway");
        assert!(is_route_unreachable(&gateway));
        // 某条镜像线路不提供该接口时回 405：换线路可能恢复，不能直接判失败
        let method_not_allowed = api_failure(StatusCode::METHOD_NOT_ALLOWED, None, "");
        assert!(is_route_unreachable(&method_not_allowed));
        // 带业务包络的 405 是明确业务错误
        let business_405 = api_failure(StatusCode::METHOD_NOT_ALLOWED, Some(405), "不支持");
        assert!(!is_route_unreachable(&business_405));
        // 业务错误不能换线路重复提交
        let business = api_failure(StatusCode::OK, Some(201), "目标漫画不存在");
        assert!(!is_route_unreachable(&business));
        // 登录失效不换线路
        let auth = api_failure(StatusCode::FORBIDDEN, Some(401), "未登录");
        assert!(!is_route_unreachable(&auth));
    }

    #[tokio::test]
    async fn transient_retry_helper_retries_503_once_and_preserves_reqwest_errors() {
        use reqwest::StatusCode;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_hits = hits.clone();
        let server = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req = [0u8; 1024];
                let _ = socket.read(&mut req).await;
                server_hits.fetch_add(1, Ordering::SeqCst);
                let reply: &[u8] = if idx == 0 {
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                socket.write_all(reply).await.unwrap();
            }
        });

        let client = crate::tls::client_builder().no_proxy().build().unwrap();
        let resp = super::send_with_transient_retry(|| client.get(format!("http://{addr}/")))
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn get_comic_auth_refresh_and_anonymous_fallback_never_break_detail_view() {
        use reqwest::StatusCode;
        use std::cell::Cell;

        // 1. auto_login=true 且会话刷新成功 -> 返回已登录收藏态结果
        let auth_calls = Cell::new(0);
        let refreshed = Cell::new(0);
        let res = super::get_comic_with_optional_auth(
            true,
            || {
                let n = auth_calls.get();
                auth_calls.set(n + 1);
                std::future::ready(if n == 0 {
                    Err(super::api_failure_with_revision(
                        StatusCode::UNAUTHORIZED,
                        Some(401),
                        "未登录",
                        Some(5),
                    ))
                } else {
                    Ok("authenticated-favorite-true")
                })
            },
            |rev| {
                assert_eq!(rev, 5);
                refreshed.set(refreshed.get() + 1);
                std::future::ready(Ok(()))
            },
            || false,
            || -> std::future::Ready<anyhow::Result<&str>> {
                panic!("刷新成功后不应退化为匿名请求")
            },
        )
        .await
        .unwrap();
        assert_eq!(res, "authenticated-favorite-true");
        assert_eq!(refreshed.get(), 1);

        // 2. auto_login=true 但会话刷新失败 -> 回退匿名请求而不报错
        let res_fallback = super::get_comic_with_optional_auth(
            true,
            || {
                std::future::ready(Err::<&str, _>(super::api_failure_with_revision(
                    StatusCode::UNAUTHORIZED,
                    Some(401),
                    "Cookie已过期",
                    Some(6),
                )))
            },
            |_| std::future::ready(Err(anyhow::anyhow!("密码已变更"))),
            || false,
            || std::future::ready(Ok("anonymous-detail")),
        )
        .await
        .unwrap();
        assert_eq!(res_fallback, "anonymous-detail");

        // 3. auto_login=false 且旧 AVS 过期 -> 直接回退匿名请求而不触发刷新
        let res_no_auto = super::get_comic_with_optional_auth(
            false,
            || {
                std::future::ready(Err::<&str, _>(super::api_failure_with_revision(
                    StatusCode::UNAUTHORIZED,
                    Some(401),
                    "未登录",
                    Some(7),
                )))
            },
            |_| -> std::future::Ready<anyhow::Result<()>> {
                panic!("未开启自动登录时不应尝试刷新")
            },
            || false,
            || std::future::ready(Ok("anonymous-no-auto")),
        )
        .await
        .unwrap();
        assert_eq!(res_no_auto, "anonymous-no-auto");
    }

    #[tokio::test]
    async fn route_unreachable_accepts_request_errors_without_allowing_favorite_failover() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 1. 服务端 accept 后立即断开（未返回响应头）-> reqwest::Error::is_request()
        let req_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let req_addr = req_listener.local_addr().unwrap();
        let req_server = tokio::spawn(async move {
            let (socket, _) = req_listener.accept().await.unwrap();
            drop(socket);
        });
        let req_err = crate::tls::client_builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{req_addr}/"))
            .send()
            .await
            .expect_err("空连接关闭应触发 request 错误");
        req_server.await.unwrap();
        assert!(req_err.is_request(), "unexpected req_err: {req_err:?}");
        let direct_err = anyhow::Error::from(req_err);
        assert!(is_route_unreachable(&direct_err));
        assert!(!super::CandidateFailover::FavoriteWrite.allows(&direct_err));

        // 2. 服务端返回 200 后在响应体未传完前断开 -> reqwest::Error::is_decode()（非 is_body/is_request）
        let body_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let body_addr = body_listener.local_addr().unwrap();
        let body_server = tokio::spawn(async move {
            let (mut socket, _) = body_listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello")
                .await
                .unwrap();
            drop(socket);
        });
        let resp = crate::tls::client_builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{body_addr}/"))
            .send()
            .await
            .unwrap();
        let decode_err = resp
            .bytes()
            .await
            .expect_err("截断响应体应触发 decode 错误");
        body_server.await.unwrap();
        assert!(decode_err.is_decode());
        assert!(!is_route_unreachable(&anyhow::Error::from(decode_err)));
    }

    #[test]
    fn accumulated_body_length_accepts_exact_limit() {
        assert_eq!(checked_accumulated_len(4, 6, 10).unwrap(), 10);
        assert_eq!(checked_accumulated_len(0, 0, 0).unwrap(), 0);
    }

    #[test]
    fn accumulated_body_length_rejects_limit_overrun_and_overflow() {
        assert!(checked_accumulated_len(10, 1, 10).is_err());
        assert!(checked_accumulated_len(usize::MAX, 1, usize::MAX).is_err());
    }

    #[tokio::test]
    async fn stalled_response_body_times_out_with_actionable_error() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nx")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        let result = tokio::time::timeout(Duration::from_secs(3), async {
            let client = super::timed_client_builder(Duration::from_secs(2))
                .read_timeout(Duration::from_millis(50))
                .no_proxy()
                .build()
                .unwrap();
            let response = client
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            super::read_limited_body(response, 100, "测试响应体")
                .await
                .unwrap_err()
        })
        .await;
        server.abort();
        assert!(format!("{:#}", result.unwrap()).contains("读取超时"));
    }
}

#[cfg(test)]
mod review_regression_tests {
    use super::*;

    #[test]
    fn cached_image_revalidation_requires_a_matching_strong_etag_on_the_original_url() {
        use reqwest::ResponseBuilderExt;
        let url = Url::parse("https://example.test/page.png").unwrap();
        let make_response = |status, resource, etag: Option<&str>| {
            let mut response = tauri::http::Response::builder()
                .status(status)
                .url(resource);
            if let Some(tag) = etag {
                response = response.header(header::ETAG, tag);
            }
            reqwest::Response::from(response.body("").unwrap())
        };
        let tag = r#""page-v1""#;
        let expected = Some(tag);
        let unchanged = make_response(StatusCode::NOT_MODIFIED, url.clone(), expected);
        assert!(confirms_cached_image(&unchanged, &url, expected));
        for changed in [
            make_response(StatusCode::OK, url.clone(), Some(r#""page-v2""#)),
            make_response(
                StatusCode::NOT_MODIFIED,
                url.clone(),
                Some(r#"W/"page-v1""#),
            ),
            make_response(StatusCode::NOT_MODIFIED, url.clone(), None),
            make_response(
                StatusCode::NOT_MODIFIED,
                url.join("other.png").unwrap(),
                expected,
            ),
        ] {
            assert!(!confirms_cached_image(&changed, &url, expected));
        }
    }

    #[tokio::test]
    async fn chapter_candidates_require_pages_and_preserve_business_errors() {
        const TS: u64 = 1_700_000_000;
        const ID: i64 = 1_146_986;
        // 固定签名时刻的合成响应分别含 0 页和 2 页。
        let empty = "QaCVKfkTBULNqaAY4sREdYOAqYd772sesMWT1VQQMfM=";
        let pages = "QaCVKfkTBULNqaAY4sREdeQqZEX3ewWzy/VD6HkciyQhkZlCu2oelzCddgtPwift+GPz4wyLI12jnLPDTPM9eA==";
        let response = |body: serde_json::Value| {
            reqwest::Response::from(tauri::http::Response::new(body.to_string()))
        };
        for payload in [json!(empty), json!([])] {
            let err =
                parse_chapter_response(response(json!({"code":200,"data":payload})), TS, ID, 7)
                    .await
                    .unwrap_err();
            assert!(is_route_unreachable(&err));
            assert!(CandidateFailover::RouteError.allows(&err));
        }
        let chapter = parse_chapter_response(response(json!({"code":200,"data":pages})), TS, ID, 7)
            .await
            .unwrap();
        assert_eq!(chapter.id, ID);
        assert_eq!(chapter.images, ["00001.webp", "00002.webp"]);

        for code in [401, 404] {
            let err = parse_chapter_response(response(json!({"code":code,"data":[]})), TS, ID, 7)
                .await
                .unwrap_err();
            assert!(!is_route_unreachable(&err));
            assert_eq!(is_authentication_error(&err), code == 401);
        }
    }

    #[test]
    fn messages_are_soft_fields_and_business_errors_do_not_switch_routes() {
        for body in [
            r#"{"code":200,"data":"x","errorMsg":null,"message":"ok","msg":""}"#,
            r#"{"code":200,"data":"x","errorMsg":{},"msg":17}"#,
        ] {
            let response: JmResp = serde_json::from_str(body).unwrap();
            assert_eq!(response.code, 200);
        }
        assert_eq!(
            extract_api_error_message(&json!({"errorMsg": null, "msg": "  帳號或密碼錯誤  "}))
                .as_deref(),
            Some("帳號或密碼錯誤")
        );
        assert!(!is_route_unreachable(&api_failure(
            StatusCode::UNAUTHORIZED,
            None,
            "密码错误"
        )));
        // 403 + 业务包络（如"拒绝访问"）是明确业务错误，不应换线路重复提交；
        // 无包络的 403 才按拦截页处理（见 tests::blocked_and_gateway_responses_are_retryable_on_other_lines）
        assert!(!is_route_unreachable(&api_failure(
            StatusCode::FORBIDDEN,
            Some(403),
            "拒绝访问"
        )));
        assert!(!is_route_unreachable(&api_failure(
            StatusCode::SERVICE_UNAVAILABLE,
            Some(400),
            "账号受限"
        )));
        assert!(is_route_unreachable(&api_failure(
            StatusCode::BAD_GATEWAY,
            None,
            "gateway"
        )));
        assert!(is_authentication_error(&api_failure(
            StatusCode::OK,
            Some(401),
            "未登录"
        )));
    }

    #[test]
    fn version_helpers_validate_and_compare_versions() {
        assert!(is_valid_version("2.1.7"));
        assert!(is_valid_version("2.0.13.1"));
        assert!(!is_valid_version(""));
        assert!(!is_valid_version("2.x"));
        assert!(!is_valid_version("2."));
        assert_eq!(
            compare_versions("2.1.7", "2.0.13"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_versions("2.0.13", "2.0.13"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(compare_versions("1.9", "2.0.1"), std::cmp::Ordering::Less);
        assert_eq!(compare_versions("2.0", "2.0.0"), std::cmp::Ordering::Equal);
    }

    #[test]
    fn wrapped_errors_preserve_route_and_auth_classification() {
        use crate::extensions::AnyhowErrorToStringChain;

        for unavailable_err in [
            api_failure_with_revision(StatusCode::METHOD_NOT_ALLOWED, None, "", Some(1)),
            api_failure_with_revision(
                StatusCode::OK,
                None,
                r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#,
                Some(1),
            ),
            api_failure_with_revision(StatusCode::FORBIDDEN, None, "forbidden", Some(1)),
            api_failure_with_revision(StatusCode::BAD_GATEWAY, None, "bad gateway", Some(1)),
        ] {
            assert!(is_route_unreachable(&unavailable_err));
            let wrapped = unavailable_err.context("获取每周必看信息失败");
            assert!(is_route_unreachable(&wrapped));
        }

        let error =
            api_failure_with_revision(StatusCode::UNAUTHORIZED, Some(401), "未登录", Some(2));
        assert!(is_authentication_error(&error));
        assert_eq!(request_login_revision(&error), Some(2));
        let wrapped = error.context("收藏操作失败");
        assert_eq!(wrapped.to_string(), "收藏操作失败");
        assert!(is_authentication_error(&wrapped));
        assert_eq!(request_login_revision(&wrapped), Some(2));
        let chain = wrapped.to_string_chain();
        let lines: Vec<&str> = chain.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_ne!(lines[0], lines[1]);
    }

    #[tokio::test]
    async fn parse_encrypted_resp_with_revision_preserves_route_and_auth_failures() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn send_mock_response(
            status_line: &str,
            content_type: &str,
            body: &str,
        ) -> reqwest::Response {
            let raw = format!(
                "{status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req = [0u8; 2048];
                let _ = socket.read(&mut req).await;
                socket.write_all(raw.as_bytes()).await.unwrap();
            });
            let resp = crate::tls::client_builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("http://{address}/"))
                .send()
                .await
                .unwrap();
            server.await.unwrap();
            resp
        }

        let resp_405 =
            send_mock_response("HTTP/1.1 405 Method Not Allowed", "text/plain", "").await;
        let err_405 = parse_encrypted_resp_with_revision::<serde_json::Value>(
            resp_405,
            1_700_000_000,
            "测试",
            7,
        )
        .await
        .unwrap_err();
        assert!(is_route_unreachable(&err_405));

        let resp_lander = send_mock_response(
            "HTTP/1.1 200 OK",
            "text/html",
            r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#,
        )
        .await;
        let err_lander = parse_encrypted_resp_with_revision::<serde_json::Value>(
            resp_lander,
            1_700_000_000,
            "测试",
            7,
        )
        .await
        .unwrap_err();
        assert!(is_route_unreachable(&err_lander));

        let resp_401 = send_mock_response(
            "HTTP/1.1 401 Unauthorized",
            "application/json",
            r#"{"code":401,"msg":"未登录"}"#,
        )
        .await;
        let err_401 = parse_encrypted_resp_with_revision::<serde_json::Value>(
            resp_401,
            1_700_000_000,
            "测试",
            7,
        )
        .await
        .unwrap_err();
        assert!(is_authentication_error(&err_401));
        assert_eq!(request_login_revision(&err_401), Some(7));
    }

    #[tokio::test]
    async fn jm_api_rejects_redirects_and_accepts_an_explicit_candidate_response() {
        use std::net::SocketAddr;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn serve_once(response: String) -> (SocketAddr, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 2048];
                assert_ne!(socket.read(&mut request).await.unwrap(), 0);
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            (address, server)
        }

        fn response(status: &str, headers: &str, body: &str) -> String {
            format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        }

        // 同一个合成签名时刻下的合法收藏状态响应，跳转目标会返回匿名 false。
        const TS: u64 = 1_700_000_000;
        let favorite_false =
            r#"{"code":200,"data":"KLAvX3ftyGizhrr49+a3IBrM+/qcUd+Z2ly7eAK87IA="}"#;
        let (target, redirected) = serve_once(response("200 OK", "", favorite_false)).await;
        let location = format!(
            "Location: http://redirect.fixture.test:{}/album\r\n",
            target.port()
        );
        let client = jm_api_client_builder(Duration::from_secs(3))
            .no_proxy()
            .resolve("redirect.fixture.test", target)
            .build()
            .unwrap();
        for (redirect_status, status_code) in [
            ("302 Found", StatusCode::FOUND),
            ("307 Temporary Redirect", StatusCode::TEMPORARY_REDIRECT),
        ] {
            // 跳转响应可以伪装成成功结果或认证错误，均按线路错误处理。
            let body = if status_code == StatusCode::FOUND {
                favorite_false
            } else {
                r#"{"code":401,"msg":"未登录"}"#
            };
            let (source, served) = serve_once(response(redirect_status, &location, body)).await;
            let outgoing = if status_code == StatusCode::FOUND {
                client
                    .get(format!("http://{source}/album"))
                    .header("cookie", "AVS=fixture-A")
            } else {
                client
                    .post(format!("http://{source}/login"))
                    .form(&[("username", "fixture-A"), ("password", "fixture-pass")])
            };
            let received = outgoing.send().await.unwrap();
            assert_eq!(received.status(), status_code);
            let parsed =
                parse_encrypted_resp_with_revision::<FavoriteStatus>(received, TS, "核对收藏", 7)
                    .await;
            let error = parsed.err().expect("重定向不能确认收藏状态");
            assert!(is_route_unreachable(&error));
            assert!(!is_authentication_error(&error));
            assert!(!CandidateFailover::FavoriteWrite.allows(&error));
            assert_eq!(request_login_revision(&error), Some(7));
            served.await.unwrap();
        }
        assert!(!redirected.is_finished(), "跳转目标不能收到请求");
        redirected.abort();
        assert!(redirected.await.unwrap_err().is_cancelled());

        let (candidate, served) = serve_once(response("200 OK", "", favorite_false)).await;
        let received = client
            .get(format!("http://{candidate}/album"))
            .header("cookie", "AVS=fixture-A")
            .send()
            .await
            .unwrap();
        let verified =
            parse_encrypted_resp_with_revision::<FavoriteStatus>(received, TS, "核对收藏", 7)
                .await
                .unwrap();
        assert!(!verified.confirmed_for(7).unwrap());
        served.await.unwrap();
    }

    #[test]
    fn setting_and_scramble_parsers_switch_routes_only_for_unavailable_pages() {
        let setting_lander = parse_setting_version(
            StatusCode::OK,
            r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#,
            1_700_000_000,
        )
        .unwrap_err();
        assert!(is_route_unreachable(&setting_lander));

        let setting_405 =
            parse_setting_version(StatusCode::METHOD_NOT_ALLOWED, "", 1_700_000_000).unwrap_err();
        assert!(is_route_unreachable(&setting_405));

        let setting_bad_json =
            parse_setting_version(StatusCode::OK, "not json payload", 1_700_000_000).unwrap_err();
        assert!(!is_route_unreachable(&setting_bad_json));

        let setting_ok =
            parse_setting_version(StatusCode::OK, r#"{"jm3_version":"2.1.14"}"#, 1_700_000_000)
                .unwrap();
        assert_eq!(setting_ok, "2.1.14");

        let scramble_ok = parse_scramble_id_response(
            StatusCode::OK,
            "<script>var scramble_id = 220980;</script>",
        )
        .unwrap();
        assert_eq!(scramble_ok, 220980);

        let scramble_lander = parse_scramble_id_response(
            StatusCode::OK,
            r#"<!DOCTYPE html><html><head><script>window.onload=function(){window.location.href="/lander"}</script></head></html>"#,
        )
        .unwrap_err();
        assert!(is_route_unreachable(&scramble_lander));

        let scramble_cf = parse_scramble_id_response(
            StatusCode::OK,
            "<html><title>Just a moment...</title></html>",
        )
        .unwrap_err();
        assert!(is_route_unreachable(&scramble_cf));

        let scramble_changed = parse_scramble_id_response(
            StatusCode::OK,
            "<html><body><div>template updated</div></body></html>",
        )
        .unwrap_err();
        assert!(!is_route_unreachable(&scramble_changed));
    }
}

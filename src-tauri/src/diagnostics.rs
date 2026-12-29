use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::archive_intents::ArchiveIntentStore;
use crate::config::Config;
use crate::download_manager::DownloadTaskState;
use crate::download_queue::DownloadTaskSnapshot;
use crate::extensions::AppHandleExt;
use crate::types::{
    now_millis, CbzMode, FailureCount, LogLevel, ProxyMode, ReaderFitMode, ReadingDirection,
    ReadingMode, SearchSort, TaskFailure, TaskStage,
};

const MAX_REPORT_BYTES: usize = 5 * 1024 * 1024;
const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOG_FILE_BYTES: usize = 512 * 1024;
const MAX_CRASH_FILE_BYTES: usize = 256 * 1024;
const MAX_FRONTEND_LOG_BYTES: usize = 1024 * 1024;
const MAX_FRONTEND_LOG_LINES: usize = 5_000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsReport {
    pub generated_at: i64,
    pub app: AppInfo,
    pub device: DeviceInfo,
    pub network: NetworkInfo,
    pub config: ConfigInfo,
    pub queue: Vec<QueueTaskInfo>,
    pub archive_intents: Vec<ArchiveIntentInfo>,
    pub logs: Vec<LogFileInfo>,
    pub recent_logs: Vec<String>,
    pub frontend_logs: Vec<String>,
    pub crashes: Vec<CrashInfo>,
    pub notes: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub os: &'static str,
    pub arch: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkInfo {
    pub api_domain: String,
    pub image_domain: String,
    /// 系统是否报告为计费网络；`known == false` 表示还没收到 Android 侧事件。
    pub metered: bool,
    pub metered_known: bool,
    pub vpn: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigInfo {
    /// 是否开启了自动登录；只报告配置意图，不暴露账号密码。
    pub auto_login: bool,
    /// 账号 / 密码是否已保存；排查自动登录是否因缺少凭据而未触发。
    pub username_saved: bool,
    pub password_saved: bool,
    pub download_dir: PathBuf,
    pub proxy_mode: ProxyMode,
    pub proxy_host: String,
    pub proxy_port: u16,
    pub chapter_concurrency: usize,
    pub img_concurrency: usize,
    pub api_domain_mode: crate::config::ApiDomainMode,
    pub custom_api_domain: String,
    pub image_domain_mode: crate::config::ImageDomainMode,
    pub custom_image_domain: String,
    pub default_cbz_mode: CbzMode,
    pub reading_direction: ReadingDirection,
    pub reading_mode: ReadingMode,
    pub keep_screen_on: bool,
    pub volume_key_paging: bool,
    pub download_only_wifi: bool,
    pub log_level: LogLevel,
    pub image_auto_failover: bool,
    pub bypass_proxy_when_vpn: bool,
    pub network_timeout_secs: u16,
    pub default_fit_mode: ReaderFitMode,
    pub reader_fullscreen: bool,
    pub invert_volume_paging: bool,
    pub default_search_sort: SearchSort,
    pub default_search_language: String,
    pub auto_check_update: bool,
}

pub(crate) fn redact_proxy_host(host: &str) -> String {
    match host.rsplit_once('@') {
        Some((_, clean_host)) => format!("***@{clean_host}"),
        None => host.to_string(),
    }
}

impl From<&Config> for ConfigInfo {
    fn from(config: &Config) -> Self {
        Self {
            auto_login: config.auto_login,
            username_saved: !config.username.is_empty(),
            password_saved: !config.password.is_empty(),
            download_dir: config.download_dir.clone(),
            proxy_mode: config.proxy_mode.clone(),
            proxy_host: redact_proxy_host(&config.proxy_host),
            proxy_port: config.proxy_port,
            chapter_concurrency: config.chapter_concurrency,
            img_concurrency: config.img_concurrency,
            api_domain_mode: config.api_domain_mode,
            custom_api_domain: config.custom_api_domain.clone(),
            image_domain_mode: config.image_domain_mode,
            custom_image_domain: config.custom_image_domain.clone(),
            default_cbz_mode: config.default_cbz_mode,
            reading_direction: config.reading_direction,
            reading_mode: config.reading_mode,
            keep_screen_on: config.keep_screen_on,
            volume_key_paging: config.volume_key_paging,
            download_only_wifi: config.download_only_wifi,
            log_level: config.log_level,
            image_auto_failover: config.image_auto_failover,
            bypass_proxy_when_vpn: config.bypass_proxy_when_vpn,
            network_timeout_secs: config.network_timeout_secs,
            default_fit_mode: config.default_fit_mode,
            reader_fullscreen: config.reader_fullscreen,
            invert_volume_paging: config.invert_volume_paging,
            default_search_sort: config.default_search_sort,
            default_search_language: config.default_search_language.clone(),
            auto_check_update: config.auto_check_update,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueTaskInfo {
    pub task_id: String,
    pub comic_id: i64,
    pub comic_name: String,
    pub chapter_id: i64,
    pub chapter_title: String,
    pub state: DownloadTaskState,
    pub stage: TaskStage,
    pub downloaded_img_count: u32,
    pub total_img_count: u32,
    pub attempts: u32,
    pub failure: Option<TaskFailure>,
    pub image_failures: Vec<FailureCount>,
    pub error_message: Option<String>,
}

impl From<DownloadTaskSnapshot> for QueueTaskInfo {
    fn from(snapshot: DownloadTaskSnapshot) -> Self {
        let failure = snapshot.failure.map(|mut failure| {
            failure.message = redact_text(&failure.message);
            failure.line = failure.line.map(|line| redact_text(&line));
            failure
        });
        Self {
            task_id: snapshot.task_id,
            comic_id: snapshot.comic.id,
            comic_name: snapshot.comic.name.clone(),
            chapter_id: snapshot.chapter_info.chapter_id,
            chapter_title: snapshot.chapter_info.chapter_title.clone(),
            state: snapshot.state,
            stage: snapshot.stage,
            downloaded_img_count: snapshot.downloaded_img_count,
            total_img_count: snapshot.total_img_count,
            attempts: snapshot.attempts,
            failure,
            image_failures: snapshot.image_failures,
            error_message: snapshot.error_message.map(|msg| redact_text(&msg)),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveIntentInfo {
    pub comic_id: i64,
    pub mode: CbzMode,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFileInfo {
    pub file: String,
    pub content: String,
    pub truncated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashInfo {
    pub file: String,
    pub size: u64,
    pub content: String,
}

/// 组装诊断包。只收集定位问题所需的字段：完整配置里的账号、密码、cookie
/// 一律不进入报告；日志和 URL 在写入前再做一次脱敏。
pub fn build_report(
    app: &AppHandle,
    frontend_logs: Option<Vec<String>>,
) -> anyhow::Result<DiagnosticsReport> {
    let config = app.get_config().read().clone();
    let entries = app.get_download_manager().queue.entries();
    let mut intent_ids: std::collections::BTreeSet<_> = entries
        .iter()
        .filter(|e| e.archive_on_completion && e.snapshot.state != DownloadTaskState::Cancelled)
        .map(|e| e.snapshot.comic.id)
        .collect();
    if let Some(store) = app.try_state::<ArchiveIntentStore>() {
        intent_ids.extend(store.entries().into_iter().map(|(id, _)| id));
    }
    let archive_intents = intent_ids
        .into_iter()
        .map(|comic_id| ArchiveIntentInfo {
            comic_id,
            mode: CbzMode::Merge,
        })
        .collect();
    let queue = entries
        .into_iter()
        .map(|entry| QueueTaskInfo::from(entry.snapshot))
        .collect();
    let mut notes = Vec::new();
    if let Some(startup) = app.try_state::<crate::download_queue::StartupNotices>() {
        notes.extend(startup.messages());
    }
    let manager = app.get_download_manager();
    notes.push(format!("队列状态文件：{}", manager.queue.path().display()));
    if let Some(store) = app.try_state::<ArchiveIntentStore>() {
        notes.push(format!("归档意图文件：{}", store.path().display()));
    }
    let logs = collect_logs(app, &mut notes);
    let recent_logs = collect_recent_logs();
    let crashes = collect_crashes(app, &mut notes);
    let frontend_logs = collect_frontend_logs(frontend_logs, &mut notes);

    let mut config_info = ConfigInfo::from(&config);
    if let Some(vault) = app.try_state::<crate::credential_vault::CredentialVault>() {
        let status = vault.status();
        config_info.auto_login = status.auto_login;
        config_info.username_saved = status.has_credentials;
        config_info.password_saved = status.has_credentials;
    }

    let mut report = DiagnosticsReport {
        generated_at: now_millis(),
        app: AppInfo {
            version: app.package_info().version.to_string(),
        },
        device: DeviceInfo {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        network: NetworkInfo {
            api_domain: config.get_api_domain(),
            image_domain: config.get_image_domain(),
            metered: crate::network_state::is_metered(),
            metered_known: crate::network_state::is_known(),
            vpn: crate::network_state::is_vpn_active(),
        },
        config: config_info,
        queue,
        archive_intents,
        logs,
        recent_logs,
        frontend_logs,
        crashes,
        notes,
    };

    // 极端情况下（日志很多、崩溃报告带大 backtrace）可能超过 5MB；先去掉正文，
    // 保留任务与失败详情，保证诊断包仍然可解析、可发送。
    let bytes = serde_json::to_vec_pretty(&report)?;
    if bytes.len() > MAX_REPORT_BYTES {
        report.logs.clear();
        report.recent_logs.clear();
        report.frontend_logs.clear();
        for crash in &mut report.crashes {
            crash.content.clear();
        }
        report
            .notes
            .push("报告超过 5MB，已省略日志与崩溃正文".to_string());
    }
    Ok(report)
}

fn collect_recent_logs() -> Vec<String> {
    redact_recent_logs(crate::logger::recent_logs())
}

fn redact_recent_logs(lines: Vec<String>) -> Vec<String> {
    lines.into_iter().map(|line| redact_text(&line)).collect()
}

fn collect_logs(app: &AppHandle, notes: &mut Vec<String>) -> Vec<LogFileInfo> {
    let Ok(logs_dir) = crate::logger::logs_dir(app) else {
        notes.push("日志目录不可用".to_string());
        return Vec::new();
    };
    collect_logs_from_dir(&logs_dir, notes)
}

fn collect_logs_from_dir(logs_dir: &std::path::Path, notes: &mut Vec<String>) -> Vec<LogFileInfo> {
    let retention = std::time::Duration::from_secs(7 * 24 * 60 * 60);
    let now = std::time::SystemTime::now();
    let mut files: Vec<(String, PathBuf, std::time::SystemTime)> = std::fs::read_dir(logs_dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_string();
            let is_rolling = name.starts_with(crate::logger::LOG_FILE_PREFIX)
                && name.ends_with(".log")
                && !name.starts_with(crate::logger::DIAGNOSTIC_LOG_PREFIX);
            if !is_rolling || !entry.file_type().ok()?.is_file() {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            if now.duration_since(modified).unwrap_or_default() > retention {
                return None;
            }
            Some((name, path, modified))
        })
        .collect();
    files.sort_by_key(|(_, _, modified)| std::cmp::Reverse(*modified));

    let mut logs = Vec::new();
    let mut total_bytes = 0usize;
    for (file, path, _) in files {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let redacted = redact_text(&content);
        let (content, truncated) = truncate_log_tail(&redacted, MAX_LOG_FILE_BYTES);
        if total_bytes + content.len() > MAX_LOG_BYTES {
            notes.push(format!("日志总量超过 4MB，已省略较早文件（从 {file} 起）"));
            break;
        }
        total_bytes += content.len();
        logs.push(LogFileInfo {
            file,
            content,
            truncated,
        });
    }
    logs
}

fn truncate_log_tail(content: &str, max_bytes: usize) -> (String, bool) {
    if content.len() <= max_bytes {
        return (content.to_string(), false);
    }
    let raw_start = content.len() - max_bytes;
    let start = ceil_char_boundary(content, raw_start);
    let mut tail = &content[start..];
    // 若截断落在行中，尽量从下一行开头开始，避免首行残缺
    if start > 0 && content.as_bytes()[start - 1] != b'\n' {
        if let Some(newline) = tail.find('\n') {
            if newline + 1 < tail.len() {
                tail = &tail[newline + 1..];
            }
        }
    }
    (tail.to_string(), true)
}

fn collect_crashes(app: &AppHandle, notes: &mut Vec<String>) -> Vec<CrashInfo> {
    let Ok(logs_dir) = crate::logger::logs_dir(app) else {
        return Vec::new();
    };
    let mut crashes = Vec::new();
    let entries = match std::fs::read_dir(&logs_dir) {
        Ok(entries) => entries,
        Err(_) => return crashes,
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let is_crash = name.starts_with(crate::logger::CRASH_LOG_PREFIX)
            || (name.starts_with("panic") && name.ends_with(".log"));
        if !is_crash {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let mut content = std::fs::read_to_string(&path)
            .map(|content| redact_text(&content))
            .unwrap_or_default();
        let truncated = content.len() > MAX_CRASH_FILE_BYTES;
        if truncated {
            let (tail, _) = truncate_log_tail(&content, MAX_CRASH_FILE_BYTES);
            content = tail;
            notes.push(format!("崩溃报告 {name} 超过 256KB，已截断"));
        }
        crashes.push(CrashInfo {
            file: name.to_string(),
            size: metadata.len(),
            content,
        });
    }
    crashes.sort_by(|left, right| left.file.cmp(&right.file));
    crashes
}

fn collect_frontend_logs(
    frontend_logs: Option<Vec<String>>,
    notes: &mut Vec<String>,
) -> Vec<String> {
    collect_frontend_logs_with_limits(
        frontend_logs,
        notes,
        MAX_FRONTEND_LOG_BYTES,
        MAX_FRONTEND_LOG_LINES,
    )
}

fn collect_frontend_logs_with_limits(
    frontend_logs: Option<Vec<String>>,
    notes: &mut Vec<String>,
    max_bytes: usize,
    max_lines: usize,
) -> Vec<String> {
    let Some(frontend_logs) = frontend_logs else {
        return Vec::new();
    };
    let mut total_bytes = 0usize;
    let mut logs = Vec::new();
    for line in frontend_logs.into_iter().rev() {
        if logs.len() >= max_lines {
            notes.push(format!("前端日志超过 {max_lines} 条，已省略较早记录"));
            break;
        }
        let line = redact_text(&line.chars().take(4_000).collect::<String>());
        if total_bytes + line.len() > max_bytes {
            notes.push("前端日志超过 1MB，已省略较早记录".to_string());
            break;
        }
        total_bytes += line.len();
        logs.push(line);
    }
    logs.reverse();
    logs
}

/// 日志与诊断包共用的脱敏：去掉 URL 查询串，替换敏感键的值。
pub fn redact_text(text: &str) -> String {
    text.lines()
        .map(|line| redact_secrets(&strip_url_queries(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

const SENSITIVE_KEYS: [&str; 8] = [
    "password",
    "passwd",
    "pwd",
    "cookie",
    "authorization",
    "token",
    "avs",
    "username",
];

fn strip_url_queries(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(index) = find_url_start(rest) {
        let (before, after) = rest.split_at(index);
        out.push_str(before);
        let end = after
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '"' | '\'' | ')' | ']' | ',' | ';')
            })
            .unwrap_or(after.len());
        let token = &after[..end];
        let base = match token.find('?') {
            Some(query) => &token[..query],
            None => token,
        };
        if let Some(scheme_sep) = base.find("://") {
            let scheme_end = scheme_sep + 3;
            let after_scheme = &base[scheme_end..];
            let authority_end = after_scheme.find(['/', '#']).unwrap_or(after_scheme.len());
            let authority = &after_scheme[..authority_end];
            if let Some(at_pos) = authority.rfind('@') {
                out.push_str(&base[..scheme_end]);
                out.push_str("***@");
                out.push_str(&after_scheme[at_pos + 1..]);
            } else {
                out.push_str(base);
            }
        } else {
            out.push_str(base);
        }
        if token.contains('?') {
            out.push_str("?<redacted>");
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn find_url_start(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    [
        "http://",
        "https://",
        "socks5://",
        "socks5h://",
        "socks4://",
        "socks4a://",
    ]
    .into_iter()
    .filter_map(|scheme| lower.find(scheme))
    .min()
}

fn strip_auth_scheme_prefix(bytes: &[u8], lower_bytes: &[u8], start: usize, end: usize) -> usize {
    const SCHEMES: [&[u8]; 8] = [
        b"bearer",
        b"basic",
        b"digest",
        b"token",
        b"oauth",
        b"negotiate",
        b"ntlm",
        b"apikey",
    ];
    let slice = &lower_bytes[start..end];
    for scheme in SCHEMES {
        if slice.starts_with(scheme) {
            let mut after = start + scheme.len();
            let mut saw_space = false;
            while after < end && matches!(bytes[after], b' ' | b'\t') {
                saw_space = true;
                after += 1;
            }
            if saw_space && after < end && !is_secret_value_delimiter(bytes[after]) {
                return after;
            }
        }
    }
    start
}

fn consume_secret_quote(bytes: &[u8], pos: usize) -> Option<(usize, u8, bool)> {
    if pos + 1 < bytes.len() && bytes[pos] == b'\\' && matches!(bytes[pos + 1], b'"' | b'\'') {
        Some((pos + 2, bytes[pos + 1], true))
    } else if pos < bytes.len() && matches!(bytes[pos], b'"' | b'\'') {
        Some((pos + 1, bytes[pos], false))
    } else {
        None
    }
}

fn redact_secrets(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0usize;
    let mut index = 0usize;

    while index < lower_bytes.len() {
        let Some(key) = SENSITIVE_KEYS
            .iter()
            .find(|key| lower_bytes[index..].starts_with(key.as_bytes()))
        else {
            index += 1;
            continue;
        };
        let mut pos = index + key.len();
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        // JSON / JS / 转义 JSON 字符串里的键通常带引号或转义引号："password": "secret" / \"password\":\"secret\"。
        if let Some((next_pos, _, _)) = consume_secret_quote(bytes, pos) {
            let mut after_quote = next_pos;
            while after_quote < bytes.len() && bytes[after_quote].is_ascii_whitespace() {
                after_quote += 1;
            }
            if after_quote < bytes.len() && matches!(bytes[after_quote], b'=' | b':') {
                pos = after_quote;
            } else {
                index += key.len();
                continue;
            }
        }
        if pos < bytes.len() && matches!(bytes[pos], b'=' | b':') {
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            let quote =
                if let Some((next_pos, quote_byte, escaped)) = consume_secret_quote(bytes, pos) {
                    pos = next_pos;
                    Some((quote_byte, escaped))
                } else {
                    None
                };
            let mut value_start = pos;
            match quote {
                Some((quote_byte, false)) => {
                    while pos < bytes.len() && bytes[pos] != quote_byte {
                        // 跳过反斜杠转义，避免把 \" 当成值的结束。
                        pos += if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                            2
                        } else {
                            1
                        };
                    }
                    if *key == "authorization" {
                        value_start =
                            strip_auth_scheme_prefix(bytes, lower_bytes, value_start, pos);
                    }
                }
                Some((quote_byte, true)) => {
                    while pos < bytes.len() {
                        if bytes[pos] == b'\\' {
                            let mut bs = 0usize;
                            while pos + bs < bytes.len() && bytes[pos + bs] == b'\\' {
                                bs += 1;
                            }
                            if pos + bs < bytes.len() && bytes[pos + bs] == quote_byte {
                                // 4k+1 个反斜杠表示前 4k 个为内层字面反斜杠 + 结束引号 \"；
                                // 4k+3（如 \\\"）表示内层转义引号，不能提前截断。
                                if bs % 4 == 1 {
                                    pos += bs - 1;
                                    break;
                                }
                                pos += bs + 1;
                            } else if bs >= 2 {
                                pos += bs;
                            } else if pos + 1 < bytes.len() {
                                pos += 2;
                            } else {
                                pos += 1;
                            }
                        } else {
                            pos += 1;
                        }
                    }
                    if *key == "authorization" {
                        value_start =
                            strip_auth_scheme_prefix(bytes, lower_bytes, value_start, pos);
                    }
                }
                None => {
                    if *key == "authorization" {
                        let token_start =
                            strip_auth_scheme_prefix(bytes, lower_bytes, value_start, bytes.len());
                        if token_start > value_start {
                            value_start = token_start;
                            pos = token_start;
                        }
                    }
                    let has_cookie_semicolon = *key == "cookie"
                        && bytes[pos..]
                            .iter()
                            .take_while(|&&b| !matches!(b, b'"' | b'\''))
                            .any(|&b| b == b';');
                    if has_cookie_semicolon {
                        while pos < bytes.len() && !matches!(bytes[pos], b'"' | b'\'') {
                            pos += 1;
                        }
                    } else {
                        while pos < bytes.len() && !is_secret_value_delimiter(bytes[pos]) {
                            if pos + 1 < bytes.len()
                                && bytes[pos] == b'\\'
                                && matches!(bytes[pos + 1], b'"' | b'\'')
                            {
                                break;
                            }
                            pos += 1;
                        }
                    }
                }
            }
            if value_start < pos {
                out.push_str(&line[cursor..value_start]);
                out.push_str("***");
                cursor = pos;
                index = pos;
                continue;
            }
        }
        index += key.len();
    }
    out.push_str(&line[cursor..]);
    out
}

fn is_secret_value_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'&' | b',' | b';' | b'"' | b'\'' | b'}' | b']')
}

fn ceil_char_boundary(text: &str, min_bytes: usize) -> usize {
    if min_bytes >= text.len() {
        return text.len();
    }
    let mut index = min_bytes;
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_queries_are_removed_but_paths_and_hosts_are_kept() {
        let line = "GET https://cdn.example/media/1.jpg?token=abc&sig=1 failed";
        let redacted = redact_text(line);
        assert_eq!(
            redacted,
            "GET https://cdn.example/media/1.jpg?<redacted> failed"
        );
        assert!(!redacted.contains("token=abc"));
    }

    #[test]
    fn multiple_urls_and_bracketed_urls_are_redacted() {
        let line = "a https://x/1?x=1 b http://y/2?y=2) c";
        let redacted = redact_text(line);
        assert_eq!(
            redacted,
            "a https://x/1?<redacted> b http://y/2?<redacted>) c"
        );
    }

    #[test]
    fn sensitive_values_are_replaced() {
        let line = "login username=alice password=secret cookie=abc123 token: xyz";
        let redacted = redact_text(line);
        assert_eq!(
            redacted,
            "login username=*** password=*** cookie=*** token: ***"
        );
    }

    #[test]
    fn json_style_sensitive_values_are_replaced() {
        let line = r#"{"username":"alice","password":"s3cret","token": "abc","ok":true}"#;
        assert_eq!(
            redact_text(line),
            r#"{"username":"***","password":"***","token": "***","ok":true}"#
        );
    }

    #[test]
    fn quoted_single_values_and_escaped_quotes_are_replaced() {
        let line = r#"password='s3cr\'et' username: 'bob'"#;
        assert_eq!(redact_text(line), "password='***' username: '***'");
    }

    #[test]
    fn config_info_reports_credential_presence_without_values() {
        let mut config = Config::default(std::path::Path::new("test-app-data"));
        config.auto_login = true;
        config.username = "alice".to_string();
        config.password = "secret".to_string();

        let info = ConfigInfo::from(&config);
        assert!(info.auto_login);
        assert!(info.username_saved);
        assert!(info.password_saved);

        let json = serde_json::to_string(&info).unwrap();
        assert!(!json.contains("alice"));
        assert!(!json.contains("secret"));
    }

    #[test]
    fn plain_text_is_unchanged() {
        let line = "第 3 张图片读取超时，请重试";
        assert_eq!(redact_text(line), line);
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let text = "错".repeat(10);
        let index = ceil_char_boundary(&text, 4);
        assert!(text.is_char_boundary(index));
        assert_eq!(&text[index..], "错".repeat(8));
    }

    #[test]
    fn socks_urls_authorization_cookies_and_double_escaped_quotes_are_redacted() {
        // 1. socks4/4a/5/5h URL 凭据与查询串
        for scheme in ["socks5", "socks5h", "socks4", "socks4a"] {
            let line = format!("proxy {scheme}://user:pass@127.0.0.1:1080/path?token=xyz failed");
            let redacted = redact_text(&line);
            assert_eq!(
                redacted,
                format!("proxy {scheme}://***@127.0.0.1:1080/path?<redacted> failed")
            );
            assert!(!redacted.contains("user:pass"));
            assert!(!redacted.contains("token=xyz"));
        }

        // 2. Authorization / Proxy-Authorization 保留方案并脱敏后续 token
        assert_eq!(
            redact_text("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret, ok=1"),
            "Authorization: Bearer ***, ok=1"
        );
        assert_eq!(
            redact_text("Proxy-Authorization: Basic dXNlcjpwYXNz"),
            "Proxy-Authorization: Basic ***"
        );

        // 3. Cookie / Set-Cookie 遇到分号不中断，脱敏至引号或行尾
        assert_eq!(
            redact_text("Cookie: avs=secret1; session=secret2; Path=/"),
            "Cookie: ***"
        );
        assert_eq!(
            redact_text("Set-Cookie: sid=xyz; Path=/; HttpOnly"),
            "Set-Cookie: ***"
        );
        assert_eq!(
            redact_text(r#"Cookie: avs=secret1; b=2" next=keep"#),
            r#"Cookie: ***" next=keep"#
        );

        // 4. 转义引号分支中的连续转义 \\\" 不提前截断
        let escaped_line = r#"{\"password\":\"sec\\\"ret\",\"ok\":true}"#;
        assert_eq!(
            redact_text(escaped_line),
            r#"{\"password\":\"***\",\"ok\":true}"#
        );
        let escaped_backslash_line = r#"{\"password\":\"sec\\\\\",\"ok\":true}"#;
        assert_eq!(
            redact_text(escaped_backslash_line),
            r#"{\"password\":\"***\",\"ok\":true}"#
        );
    }

    #[test]
    fn log_tail_and_frontend_logs_keep_newest_records_when_over_limit() {
        // 文件尾部截断：保留最新尾部并尽量对齐换行
        let content = "old-line-1\nold-line-2\nmid-line-3\nnew-line-4\nnew-line-5\n";
        let (tail, truncated) = truncate_log_tail(content, 24);
        assert!(truncated);
        assert!(tail.len() <= 24);
        assert!(tail.ends_with("new-line-5\n"));
        assert!(!tail.contains("old-line-1"));

        let dir = std::env::temp_dir().join(format!("jm-diag-logs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("joymanga.2026-12-13.log");
        let old_prefix = "VERY_OLD_HEAD_LINE\n";
        let mid_padding = "MID_LOG_ENTRY_2026\n".repeat(35_000);
        let newest_suffix = "NEWEST_TAIL_LINE_2026";
        std::fs::write(
            &log_path,
            format!("{old_prefix}{mid_padding}{newest_suffix}\n"),
        )
        .unwrap();
        let mut notes = Vec::new();
        let collected = collect_logs_from_dir(&dir, &mut notes);
        assert_eq!(collected.len(), 1);
        assert!(collected[0].truncated);
        assert!(collected[0].content.len() <= MAX_LOG_FILE_BYTES);
        assert!(collected[0].content.ends_with(newest_suffix));
        assert!(!collected[0].content.contains("VERY_OLD_HEAD_LINE"));
        std::fs::remove_dir_all(&dir).unwrap();

        // 前端日志超限：从最新记录向前累计并恢复时间正序
        let mut notes = Vec::new();
        let entries = vec![
            "001-oldest".to_string(),
            "002-older".to_string(),
            "003-newer".to_string(),
            "004-newest".to_string(),
        ];
        let kept = collect_frontend_logs_with_limits(Some(entries), &mut notes, 22, 100);
        assert_eq!(kept, vec!["003-newer", "004-newest"]);
        assert_eq!(notes, vec!["前端日志超过 1MB，已省略较早记录"]);

        let mut line_notes = Vec::new();
        let line_entries = vec![
            "1-old".to_string(),
            "2-mid".to_string(),
            "3-new".to_string(),
        ];
        let kept_lines =
            collect_frontend_logs_with_limits(Some(line_entries), &mut line_notes, 1024, 2);
        assert_eq!(kept_lines, vec!["2-mid", "3-new"]);
        assert!(!line_notes.is_empty());
    }

    #[test]
    fn recent_logs_are_redacted_before_entering_report() {
        let redacted = redact_recent_logs(vec![
            "2026-11-19 INFO login username=alice password=secret".to_string(),
            "2026-11-19 WARN GET https://cdn.example/a.jpg?token=xyz".to_string(),
        ]);
        assert_eq!(redacted.len(), 2);
        assert!(!redacted[0].contains("alice"));
        assert!(!redacted[0].contains("secret"));
        assert!(!redacted[1].contains("token=xyz"));
    }
}

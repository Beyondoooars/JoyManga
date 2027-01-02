use std::path::{Path, PathBuf};

use anyhow::{anyhow, ensure, Context};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager};

use crate::config::ConfigStorage;
use crate::diagnostics;
use crate::errors::{CommandError, CommandResult};
use crate::extensions::AppHandleExt;
use crate::logger;
use crate::utils;

#[tauri::command(async)]
#[specta::specta]
pub async fn clear_logs(app: AppHandle) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || clear_logs_blocking(&app))
        .await
        .map_err(|err| CommandError::from("清理日志任务失败", err))?
}

fn clear_logs_blocking(app: &AppHandle) -> CommandResult<()> {
    // 清理前先关闭当前滚动日志句柄并同步 CURRENT_LEVEL，避免 Windows 下被占用文件无法删除
    // 以及清理过程中 watcher 看到删除事件后立刻重建文件层；删除完后再按原等级恢复。
    let prev_level = logger::current_log_level();
    if prev_level != crate::types::LogLevel::Off {
        logger::apply_log_level(crate::types::LogLevel::Off);
    }
    // 两处都要清：应用数据目录里的滚动日志，以及用户导出到书库 logs 的诊断日志。
    // 导出后诊断日志就搬到了书库，只清前者会让「清理日志」看起来没生效。
    let mut failures = 0;
    for logs_dir in all_logs_dirs(app) {
        if logs_dir.exists() {
            // 只删除本应用管理的日志，用户放进日志目录的其他文件保持原样
            failures += logger::clear_managed_logs(&logs_dir);
        }
    }
    logger::clear_recent_logs();
    if prev_level != crate::types::LogLevel::Off {
        logger::apply_log_level(prev_level);
    }
    if failures > 0 {
        return Err(CommandError::from(
            "清理日志失败",
            anyhow!("{failures} 个日志文件未能删除，其余日志已清理"),
        ));
    }
    tracing::info!("已清空应用日志");
    Ok(())
}

/// 应用日志可能落在三处：书库 `logs`（滚动日志、崩溃报告、导出的诊断日志都在这里），
/// 以及书库不可写时退回的应用数据目录。清理与大小统计必须覆盖同一组目录，
/// 否则「清理日志」会看起来没生效。
fn all_logs_dirs(app: &AppHandle) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let library_logs = diagnostic_logs_dir(&app.get_config().read().download_dir);
    dirs.push(library_logs);
    if let Ok(dir) = logger::logs_dir(app) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    // 书库可写时 logs_dir 就是书库 logs；退回配置目录时这里补上，两边都不漏。
    let storage = app.state::<ConfigStorage>();
    let fallback = storage.logs_dir().to_path_buf();
    if !dirs.contains(&fallback) && fallback.exists() {
        dirs.push(fallback);
    }
    let internal_library_logs = storage.base_dir().join("library").join("logs");
    if !dirs.contains(&internal_library_logs) && internal_library_logs.exists() {
        dirs.push(internal_library_logs);
    }
    dirs
}

#[tauri::command(async)]
#[specta::specta]
pub async fn clear_cache(app: AppHandle) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || clear_cache_blocking(&app))
        .await
        .map_err(|err| CommandError::from("清理缓存任务失败", err))?
}

fn clear_cache_blocking(app: &AppHandle) -> CommandResult<()> {
    crate::commands::reader_commands::release_all_handles();
    let storage = app.state::<ConfigStorage>();
    let cache_dir = storage.webview_data_dir();
    let result = clear_app_caches_with(
        cache_dir,
        crate::cover_cache::dir().as_deref(),
        crate::page_size::sizes_cache::dir().as_deref(),
        || {
            if let Some(cache) = app.try_state::<crate::library_catalog::DownloadedLibraryCache>() {
                cache.invalidate();
            }
        },
    );
    if let Ok(sys_cache_dir) = app.path().app_cache_dir() {
        if sys_cache_dir != cache_dir {
            let _ = clear_webview_caches(&sys_cache_dir);
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = std::fs::remove_dir_all(sys_cache_dir.join("android-imports"));
        }
    }
    for dir in [
        crate::commands::reader_commands::thumb_cache::dir(),
        crate::commands::reader_commands::online_cover_cache::dir(),
    ]
    .into_iter()
    .flatten()
    {
        let _ = std::fs::remove_dir_all(dir);
    }
    // Android 侧 `android-imports` / `android-opens` 的活跃状态唯一归口 Kotlin `StagingDirectories` 管理，
    // 并已由前端通过 `clearAndroidNativeCache` 清理；Rust 侧在 Android 上不再做 10 分钟 mtime 盲删，避免误删长耗时导入源文件。
    #[cfg(not(target_os = "android"))]
    clear_stale_android_staging(storage.base_dir());
    let download_dir = app.get_config().read().download_dir.clone();
    app.get_download_manager()
        .cleanup_orphan_temp_downloads(&download_dir);
    result.map_err(|err| CommandError::from("清理缓存失败", err))?;
    tracing::info!("已清空应用缓存");
    Ok(())
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_cache_size(app: AppHandle) -> CommandResult<u64> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<ConfigStorage>();
        let webview_dir = storage.webview_data_dir();
        let mut total = sum_webview_cache_bytes(webview_dir);
        if let Ok(sys_cache_dir) = app.path().app_cache_dir() {
            if sys_cache_dir != webview_dir {
                total = total.saturating_add(sum_webview_cache_bytes(&sys_cache_dir));
            }
            #[cfg(not(target_os = "android"))]
            {
                total = total.saturating_add(sum_dir_bytes(&sys_cache_dir.join("android-imports")));
            }
        }
        for dir in [
            crate::cover_cache::dir(),
            crate::page_size::sizes_cache::dir(),
            crate::commands::reader_commands::thumb_cache::dir(),
            crate::commands::reader_commands::online_cover_cache::dir(),
        ]
        .into_iter()
        .flatten()
        {
            total = total.saturating_add(sum_dir_bytes(&dir));
        }
        #[cfg(not(target_os = "android"))]
        {
            total = total.saturating_add(sum_stale_android_staging_bytes(storage.base_dir()));
        }
        let download_dir = app.get_config().read().download_dir.clone();
        total = total.saturating_add(
            app.get_download_manager()
                .orphan_temp_download_bytes(&download_dir),
        );
        Ok(total)
    })
    .await
    .map_err(|err| CommandError::from("获取缓存大小任务失败", err))?
}

#[cfg(not(target_os = "android"))]
const STALE_STAGING_AGE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

#[cfg(not(target_os = "android"))]
fn stale_staging_subdirs(base_dir: &Path) -> Vec<PathBuf> {
    let now = std::time::SystemTime::now();
    let mut stale = Vec::new();
    for folder in ["android-imports", "android-opens"] {
        for candidate_root in [base_dir.join(folder), base_dir.join("files").join(folder)] {
            let Ok(entries) = std::fs::read_dir(&candidate_root) else {
                continue;
            };
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if stale.contains(&path) {
                    continue;
                }
                let is_stale = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|mtime| now.duration_since(mtime).ok())
                    .is_some_and(|age| age >= STALE_STAGING_AGE);
                if is_stale {
                    stale.push(path);
                }
            }
        }
    }
    stale
}

#[cfg(not(target_os = "android"))]
fn sum_stale_android_staging_bytes(base_dir: &Path) -> u64 {
    stale_staging_subdirs(base_dir)
        .into_iter()
        .map(|dir| {
            if dir.is_file() {
                dir.metadata().map_or(0, |m| m.len())
            } else {
                sum_dir_bytes(&dir)
            }
        })
        .sum()
}

#[cfg(not(target_os = "android"))]
fn clear_stale_android_staging(base_dir: &Path) {
    for path in stale_staging_subdirs(base_dir) {
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LatestReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LatestReleaseInfo {
    pub tag_name: String,
    pub body: String,
    pub html_url: String,
    pub assets: Vec<LatestReleaseAsset>,
}

/// 经 Rust 客户端与当前代理设置（SOCKS5 / HTTP / 直连 / VPN 自动跳过）查询 GitHub 最新 Release，
/// 避免 Android WebView `window.fetch` 绕过软件内手动代理导致超时与直连泄漏。
#[tauri::command(async)]
#[specta::specta]
pub async fn fetch_latest_release(app: AppHandle) -> CommandResult<LatestReleaseInfo> {
    let config = app.get_config().read().clone();
    let timeout_secs = u64::from(config.network_timeout_secs.clamp(10, 30));
    let builder = config
        .apply_proxy(
            crate::tls::client_builder()
                .connect_timeout(std::time::Duration::from_secs(6))
                .timeout(std::time::Duration::from_secs(timeout_secs)),
        )
        .map_err(|err| CommandError::from("检查更新失败", err))?;
    let client = builder
        .build()
        .map_err(|err| CommandError::from("检查更新失败", err))?;
    let user_agent = format!("JoyManga/{}", app.package_info().version);
    let mut resp = client
        .get("https://api.github.com/repos/Beyondoooars/JoyManga/releases/latest")
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", user_agent)
        .send()
        .await
        .map_err(|err| {
            let msg = if err.is_timeout() {
                anyhow!("检查更新请求超时，请检查网络连接或代理配置")
            } else {
                anyhow::Error::from(err).context("连接 GitHub 更新接口失败，请检查网络或代理配置")
            };
            CommandError::from("检查更新失败", msg)
        })?;
    let status = resp.status();
    if !status.is_success() {
        let msg = if status.as_u16() == 404 {
            anyhow!("未在 GitHub 找到已发布的 Release 版本")
        } else {
            anyhow!("GitHub 接口响应异常 (HTTP {})", status.as_u16())
        };
        return Err(CommandError::from("检查更新失败", msg));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|err| CommandError::from("检查更新失败", err))?
    {
        if body.len().saturating_add(chunk.len()) > 1024 * 1024 {
            return Err(CommandError::from(
                "检查更新失败",
                anyhow!("更新响应体积超过 1MB 安全上限"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    let raw: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|err| CommandError::from("检查更新失败", anyhow!("解析版本信息失败：{err}")))?;
    let tag_name = raw
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let release_body = raw
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let html_url = raw
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("https://github.com/Beyondoooars/JoyManga/releases")
        .to_string();
    let assets = raw
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    let name = item.get("name")?.as_str()?.to_string();
                    let browser_download_url =
                        item.get("browser_download_url")?.as_str()?.to_string();
                    Some(LatestReleaseAsset {
                        name,
                        browser_download_url,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(LatestReleaseInfo {
        tag_name,
        body: release_body,
        html_url,
        assets,
    })
}

fn sum_dir_bytes(dir: &Path) -> u64 {
    if !dir.exists() {
        return 0;
    }
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn is_webview_cache_dir_name(name: &str) -> bool {
    matches!(
        name,
        "Cache"
            | "Code Cache"
            | "GPUCache"
            | "DawnCache"
            | "CacheStorage"
            | "WebView"
            | "HTTP Cache"
            | "Cache_Data"
            | "org.chromium.android_webview"
    )
}

/// 收集互不嵌套的顶层 WebView 缓存目录，防止 Android `WebView/Default/HTTP Cache` 与子目录 `Code Cache` 被重复累加。
fn collect_top_webview_cache_roots(root: &Path) -> Vec<PathBuf> {
    if !root.exists() {
        return Vec::new();
    }
    let mut roots = Vec::new();
    let mut iter = walkdir::WalkDir::new(root).follow_links(false).into_iter();
    while let Some(entry) = iter.next() {
        let Ok(entry) = entry else {
            continue;
        };
        if entry.depth() > 0
            && entry.file_type().is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(is_webview_cache_dir_name)
        {
            roots.push(entry.path().to_path_buf());
            iter.skip_current_dir();
        }
    }
    roots
}

fn sum_webview_cache_bytes(root: &Path) -> u64 {
    collect_top_webview_cache_roots(root)
        .into_iter()
        .map(|cache_dir| sum_dir_bytes(&cache_dir))
        .sum()
}

fn clear_app_caches_with(
    webview_dir: &Path,
    cover_dir: Option<&Path>,
    sizes_dir: Option<&Path>,
    invalidate_library_cache: impl FnOnce(),
) -> anyhow::Result<()> {
    let webview_result = clear_webview_caches(webview_dir);
    // 封面缩略图与页面尺寸缓存都是可重建的派生数据，无论 WebView 缓存是否部分被占用都一并清理。
    if let Some(cover_dir) = cover_dir {
        let _ = std::fs::remove_dir_all(cover_dir);
    }
    if let Some(sizes_dir) = sizes_dir {
        let _ = std::fs::remove_dir_all(sizes_dir);
    }
    invalidate_library_cache();
    webview_result
}

fn clear_webview_caches(root: &Path) -> anyhow::Result<()> {
    if !root.exists() {
        return Ok(());
    }
    let canonical_root = match std::fs::canonicalize(root) {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    // 只清理缓存目录，保留 Local Storage 中的阅读记录、书签和登录存储。
    let cache_roots = collect_top_webview_cache_roots(root);
    let mut failures = 0;
    for cache in cache_roots {
        for entry in walkdir::WalkDir::new(cache).follow_links(false) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err)
                    if err
                        .io_error()
                        .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::NotFound) =>
                {
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let target = match std::fs::canonicalize(entry.path()) {
                Ok(target) => target,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            };
            utils::validate_delete_target(&canonical_root, &target)?;
            match std::fs::remove_file(&target) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => failures += 1,
            }
        }
    }
    ensure!(
        failures == 0,
        "{failures} 个缓存文件仍被占用，其余缓存已清理；阅读记录和书签未删除"
    );
    Ok(())
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_logs_dir_size(app: AppHandle) -> CommandResult<u64> {
    tauri::async_runtime::spawn_blocking(move || {
        // 与「清理日志」覆盖同一组目录，否则导出到书库的日志不会计入占用
        let logs_dir_size = all_logs_dirs(&app)
            .into_iter()
            .filter(|dir| dir.exists())
            .flat_map(|dir| {
                walkdir::WalkDir::new(dir)
                    .into_iter()
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_file())
                    .filter_map(|entry| entry.metadata().ok())
                    .map(|metadata| metadata.len())
                    .collect::<Vec<_>>()
            })
            .sum::<u64>();
        tracing::debug!("获取日志目录大小成功");
        Ok(logs_dir_size)
    })
    .await
    .map_err(|err| CommandError::from("获取日志目录大小任务失败", err))?
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExportLogsResult {
    pub success: bool,
    pub file_path: String,
    pub message: String,
}

/// 诊断日志的固定位置：书库下的 `logs` 目录。
///
/// 书库默认是公共 `Download/JoyManga`，日志在文件管理器里直接可见，卸载应用也不会
/// 被系统清理；用户主动导出的诊断日志属于反馈材料，不该随应用数据一起消失。
/// 不提供修改入口，导出位置只有这一个。
pub(crate) fn diagnostic_logs_dir(library_dir: &Path) -> PathBuf {
    library_dir.join("logs")
}

#[tauri::command(async)]
#[specta::specta]
pub async fn export_logs(
    app: AppHandle,
    frontend_logs: Option<Vec<String>>,
) -> CommandResult<ExportLogsResult> {
    tauri::async_runtime::spawn_blocking(move || export_logs_blocking(&app, frontend_logs))
        .await
        .map_err(|err| CommandError::from("导出诊断包任务失败", err))?
}

fn export_logs_blocking(
    app: &AppHandle,
    frontend_logs: Option<Vec<String>>,
) -> CommandResult<ExportLogsResult> {
    let config = app.get_config().read().clone();

    let target_dir = diagnostic_logs_dir(&config.download_dir);
    std::fs::create_dir_all(&target_dir)
        .context(format!("创建日志目录`{}`失败", target_dir.display()))
        .map_err(|err| CommandError::from("导出日志失败", err))?;

    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let log_file_name = format!("{}{timestamp}.json", crate::logger::DIAGNOSTIC_JSON_PREFIX);
    let target_file_path = target_dir.join(log_file_name);

    let report = diagnostics::build_report(app, frontend_logs)
        .context("组装诊断包失败")
        .map_err(|err| CommandError::from("导出诊断包失败", err))?;
    let bytes = serde_json::to_vec_pretty(&report)
        .context("序列化诊断包失败")
        .map_err(|err| CommandError::from("导出诊断包失败", err))?;

    std::fs::write(&target_file_path, &bytes)
        .context(format!("写入诊断包`{}`失败", target_file_path.display()))
        .map_err(|err| CommandError::from("导出诊断包失败", err))?;

    let file_path_str = target_file_path.to_string_lossy().to_string();

    tracing::info!(path = %file_path_str, bytes = %bytes.len(), "已导出诊断包");

    Ok(ExportLogsResult {
        success: true,
        file_path: file_path_str,
        message: format!("诊断包已成功导出至：{}", target_file_path.display()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_cleanup_preserves_reading_and_login_storage() {
        let root = std::env::temp_dir().join(format!("jm-cache-{}", uuid::Uuid::new_v4()));
        let cache = root.join("Default/Cache/Cache_Data");
        let storage = root.join("Default/Local Storage/leveldb");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&storage).unwrap();
        std::fs::write(cache.join("cached-page"), b"cache").unwrap();
        std::fs::write(storage.join("reading-state"), b"keep").unwrap();
        clear_webview_caches(&root).unwrap();
        assert!(!cache.join("cached-page").exists());
        assert_eq!(
            std::fs::read(storage.join("reading-state")).unwrap(),
            b"keep"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn diagnostic_logs_live_under_the_library() {
        let library = Path::new("/tmp/JoyManga");
        assert_eq!(diagnostic_logs_dir(library), library.join("logs"));
    }

    #[test]
    fn test_check_directory_writable() {
        let temp_dir =
            std::env::temp_dir().join(format!("jm-writable-test-{}", uuid::Uuid::new_v4()));
        assert!(crate::utils::probe_directory_writable(&temp_dir));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[cfg(windows)]
    #[test]
    fn locked_webview_cache_still_clears_app_caches_and_invalidates_library_cache() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!("jm-cache-partial-{}", uuid::Uuid::new_v4()));
        let webview = root.join("webview");
        let cache = webview.join("Default/Cache/Cache_Data");
        let cover_dir = root.join("cover_cache");
        let sizes_dir = root.join("sizes_cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&cover_dir).unwrap();
        std::fs::create_dir_all(&sizes_dir).unwrap();

        let locked_file = cache.join("locked");
        let unlocked_file = cache.join("unlocked");
        std::fs::write(&locked_file, b"busy").unwrap();
        std::fs::write(&unlocked_file, b"free").unwrap();
        std::fs::write(cover_dir.join("thumb.jpg"), b"thumb").unwrap();
        std::fs::write(sizes_dir.join("page.json"), b"{}").unwrap();

        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked_file)
            .unwrap();

        let mut invalidated = false;
        let err = clear_app_caches_with(&webview, Some(&cover_dir), Some(&sizes_dir), || {
            invalidated = true;
        })
        .unwrap_err();
        assert!(err.to_string().contains("仍被占用"));
        assert!(!unlocked_file.exists());
        assert!(!cover_dir.exists());
        assert!(!sizes_dir.exists());
        assert!(invalidated);

        drop(_lock);
        std::fs::remove_dir_all(root).unwrap();
    }
}

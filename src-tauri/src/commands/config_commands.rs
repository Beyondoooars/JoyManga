use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, ensure, Context};
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::archive_intents::{ArchiveIntentStore, IntentFile};
use crate::atomic_fs;
use crate::config::{Config, ConfigStorage};
use crate::download_queue::{DownloadQueue, StoredDownload};
use crate::errors::{CommandError, CommandResult};
use crate::extensions::AppHandleExt;
use crate::library_catalog::{
    catalog_path, DownloadedLibraryCache, LibraryCatalog, LibraryTagsSnapshot, CATALOG_LOCK,
};

const BACKUP_FORMAT_VERSION: u32 = 2;
const MAX_BACKUP_BYTES: usize = 8 * 1024 * 1024;
const MAX_READING_STATE_BYTES: usize = 2 * 1024 * 1024;

fn normalize_path(path: &Path) -> PathBuf {
    crate::utils::normalize_lexical_path(path)
}

/// 校验 Android 书库目录是否落在 4 类合法落点之一：
/// 1. `<base_dir>/library`
/// 2. `<base_dir>/files/library`（`getExternalFilesDir(null)` 为空时的 `filesDir/library` 兜底）
/// 3. `.../Android/data/<pkg>/files/library`
/// 4. 公共默认书库 `/storage/<volume>/Download/JoyManga`
#[cfg(any(test, target_os = "android"))]
fn validate_android_library_dir(
    raw: &Path,
    base_dir: &Path,
    app_identifier: &str,
) -> anyhow::Result<PathBuf> {
    #[cfg(target_os = "android")]
    let has_root = raw.is_absolute();
    // 主机（如 Windows）单元测试中 Android POSIX 路径没有盘符，`is_absolute()` 为 false，
    // 这里按根组件判断（相对路径仍无根组件而被拒绝）。
    #[cfg(not(target_os = "android"))]
    let has_root = raw.is_absolute() || raw.has_root();
    if !has_root {
        return Err(anyhow!("应用书库路径无效"));
    }
    let candidate = normalize_path(raw);
    let internal = normalize_path(&base_dir.join("library"));
    let internal_files = normalize_path(&base_dir.join("files").join("library"));
    let suffix = PathBuf::from("Android")
        .join("data")
        .join(app_identifier)
        .join("files")
        .join("library");
    if candidate != internal
        && candidate != internal_files
        && !candidate.ends_with(&suffix)
        && !crate::config::is_public_library_dir(&candidate)
    {
        return Err(anyhow!("应用书库路径无效"));
    }
    Ok(candidate)
}

/// 恢复备份与重置设置时的 Android 已存在书库路径校验：
/// 除 4 类默认落点外，同样允许用户通过「更改位置」合法选在公共卷 `/storage/...` 下的可写目录，
/// 避免自定义公共存储书库在同机恢复备份或重置设置时被误判无效而丢失路径。
#[cfg(any(test, target_os = "android"))]
fn validate_existing_android_library_dir(
    raw: &Path,
    base_dir: &Path,
    app_identifier: &str,
) -> anyhow::Result<PathBuf> {
    if let Ok(default_valid) = validate_android_library_dir(raw, base_dir, app_identifier) {
        return Ok(default_valid);
    }
    #[cfg(target_os = "android")]
    let has_root = raw.is_absolute();
    #[cfg(not(target_os = "android"))]
    let has_root = raw.is_absolute() || raw.has_root();
    if !has_root {
        return Err(anyhow!("应用书库路径无效"));
    }
    if raw
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(anyhow!("应用书库路径不能包含上级目录（..）"));
    }
    let normalized = normalize_path(raw);
    let normalized_base = normalize_path(base_dir);
    if normalized == normalized_base || normalized.starts_with(&normalized_base) {
        return Err(anyhow!("应用书库路径不能指向配置内部目录"));
    }
    let canonical = std::fs::canonicalize(raw).unwrap_or_else(|_| normalized.clone());
    let canonical_base = std::fs::canonicalize(base_dir).unwrap_or(normalized_base);
    if canonical == canonical_base || canonical.starts_with(&canonical_base) {
        return Err(anyhow!("应用书库路径不能指向配置内部目录"));
    }
    if canonical != Path::new("/storage") && canonical.starts_with("/storage") {
        return Ok(canonical);
    }
    Err(anyhow!("应用书库路径无效"))
}

#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)]
pub fn get_config(app: AppHandle) -> Config {
    app.get_config().read().clone()
}

#[tauri::command(async)]
#[specta::specta]
pub async fn save_config(
    app: AppHandle,
    config: Config,
    base_config: Config,
) -> CommandResult<Config> {
    tauri::async_runtime::spawn_blocking(move || save_config_blocking(&app, config, base_config))
        .await
        .map_err(|err| CommandError::from("保存配置任务失败", err))?
}

fn save_config_blocking(
    app: &AppHandle,
    config: Config,
    base_config: Config,
) -> CommandResult<Config> {
    let state = app.get_config();
    let (previous, next) = crate::network_state::with_download_policy(|| {
        let manager = app.get_download_manager();
        let tasks_guard = manager.download_tasks.read();
        let write_guard = crate::config_updates::write_guard();
        let previous = state.read().clone();
        let candidate =
            crate::config_updates::merge_config_changes(&previous, &base_config, &config)
                .map_err(|err| CommandError::from("设置存在冲突", err))?;
        if previous.download_dir != candidate.download_dir {
            let has_active_tasks =
                crate::download_manager::has_tasks_blocking_root_change(&tasks_guard);
            if has_active_tasks {
                return Err(CommandError::from(
                    "保存配置失败",
                    anyhow!("仍有下载或封包任务正在进行，请暂停或等待完成后再修改书库目录"),
                ));
            }
            if app
                .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
                .is_some_and(|finalize| finalize.is_any_running())
            {
                return Err(CommandError::from(
                    "保存配置失败",
                    anyhow!("正在整理 CBZ，请稍后再修改书库目录"),
                ));
            }
        }
        let next = crate::config_updates::commit(app, &write_guard, candidate)
            .map_err(|err| CommandError::from("保存配置失败", err))?;
        // 释放配置写锁与任务读锁后再切换会话与下载队列，保持全局锁序：
        // DOWNLOAD_NETWORK_LOCK → download_tasks → CONFIG_WRITE_LOCK → Config
        drop(write_guard);
        drop(tasks_guard);
        if previous.get_api_domain() != next.get_api_domain() {
            app.get_jm_client().invalidate_session();
        }
        if previous.download_only_wifi != next.download_only_wifi {
            crate::network_state::notify_download_policy_changed();
        }
        if !previous.download_only_wifi
            && next.download_only_wifi
            && crate::network_state::is_metered()
        {
            let paused = app
                .get_download_manager()
                .pause_active_tasks_for_metered_network();
            if paused > 0 {
                tracing::info!(
                    paused,
                    "开启仅 Wi-Fi 下载且当前为计费网络，自动暂停在途下载任务"
                );
            }
        }
        Ok((previous, next))
    })?;
    apply_config_effects(app, &previous, &next);
    crate::config_updates::publish(app, &next);
    if previous.download_dir != next.download_dir {
        app.get_download_manager()
            .restore_pending()
            .map_err(|e| CommandError::from("切换书库后恢复下载失败", e))?;
    }
    Ok(next)
}

fn apply_config_effects(app: &AppHandle, previous: &Config, next: &Config) {
    if previous.download_dir != next.download_dir {
        crate::commands::reader_commands::release_all_handles();
        app.get_download_manager()
            .evict_foreign_paused_tasks(&next.download_dir);
        // 日志与崩溃报告跟着书库走：无论旧日志等级是否为 Off，崩溃目录都必须切到新书库。
        crate::logger::reset_logs_dir();
        if next.log_level != crate::types::LogLevel::Off {
            if let Err(error) = crate::logger::reload_file_logger(next.log_level) {
                tracing::warn!(error = %error, "书库变更后切换日志目录失败");
            }
        } else if previous.log_level != crate::types::LogLevel::Off {
            crate::logger::apply_log_level(crate::types::LogLevel::Off);
        }
        if let Ok(dir) = crate::logger::logs_dir(app) {
            crate::crash::set_dir(&dir);
        }
    } else if previous.log_level != next.log_level {
        crate::logger::apply_log_level(next.log_level);
        if let Ok(dir) = crate::logger::logs_dir(app) {
            crate::crash::set_dir(&dir);
        }
    }
    if previous.proxy_mode != next.proxy_mode
        || previous.proxy_host != next.proxy_host
        || previous.proxy_port != next.proxy_port
        || previous.bypass_proxy_when_vpn != next.bypass_proxy_when_vpn
    {
        // 代理变化与 VPN 跳过策略变化等价于网络路径切换：旧代理下的冷却与“最近成功线路”不能沿用到新路径。
        app.get_jm_client().cancel_login();
        app.get_jm_client().reload_client_for_network_change(true);
    } else if previous.network_timeout_secs != next.network_timeout_secs {
        app.get_jm_client().reload_client_for_network_change(false);
    }
    if previous.chapter_concurrency != next.chapter_concurrency
        || previous.img_concurrency != next.img_concurrency
    {
        app.get_download_manager().reload_concurrency();
    }
}

#[tauri::command(async)]
#[specta::specta]
pub async fn initialize_android_storage(
    app: AppHandle,
    library_dir: String,
    expected_root: Option<String>,
) -> CommandResult<Config> {
    #[cfg(target_os = "android")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            // 首次引导只允许默认落点。手动选择必须是已存在、可写且未经替换的公共目录。
            let raw = Path::new(&library_dir);
            let candidate = if expected_root.is_some() {
                super::storage_commands::ensure_browsable(raw).and_then(|path| {
                    ensure!(
                        path == raw && path != Path::new("/storage"),
                        "目录已变更，请重新选择"
                    );
                    ensure!(
                        crate::utils::probe_directory_writable(&path),
                        "书库目录不可写，请检查存储权限"
                    );
                    Ok(path)
                })
            } else {
                validate_android_library_dir(
                    raw,
                    app.state::<ConfigStorage>().base_dir(),
                    &app.config().identifier,
                )
            }
            .map_err(|err| CommandError::from("初始化书库失败", err))?;
            let mut changed_pair: Option<(Config, Config)> = None;
            let saved = crate::network_state::with_download_policy(|| {
                let manager = app.get_download_manager();
                let tasks_guard = manager.download_tasks.read();
                let write_guard = crate::config_updates::write_guard();
                let previous = app.get_config().read().clone();
                if expected_root
                    .as_deref()
                    .is_some_and(|root| Path::new(root) != previous.download_dir)
                {
                    return Err(CommandError::from(
                        "更改书库失败",
                        anyhow!("当前书库已切换，请重新选择目录"),
                    ));
                }
                let mut next = previous.clone();
                if previous.download_dir != candidate {
                    let has_active_tasks =
                        crate::download_manager::has_tasks_blocking_root_change(&tasks_guard);
                    if has_active_tasks {
                        return Err(CommandError::from(
                            "初始化书库失败",
                            anyhow!("仍有下载或封包任务正在进行，请暂停或等待完成后再切换书库目录"),
                        ));
                    }
                    if app
                        .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
                        .is_some_and(|finalize| finalize.is_any_running())
                    {
                        return Err(CommandError::from(
                            "初始化书库失败",
                            anyhow!("正在整理 CBZ，请稍后再切换书库目录"),
                        ));
                    }
                }
                next.download_dir = candidate;
                next.android_storage_initialized = true;
                let saved = crate::config_updates::commit(&app, &write_guard, next)
                    .map_err(|err| CommandError::from("初始化书库失败", err))?;
                changed_pair = Some((previous, saved.clone()));
                Ok(saved)
            })?;
            if let Some((previous, next)) = changed_pair {
                apply_config_effects(&app, &previous, &next);
                crate::config_updates::publish(&app, &next);
                if previous.download_dir != next.download_dir {
                    app.get_download_manager()
                        .restore_pending()
                        .map_err(|e| CommandError::from("初始化书库后恢复下载失败", e))?;
                }
            }
            Ok(saved)
        })
        .await
        .map_err(|err| CommandError::from("初始化书库任务失败", err))?
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (library_dir, expected_root);
        Ok(get_config(app))
    }
}

#[tauri::command]
#[specta::specta]
pub fn get_api_domain_presets() -> Vec<crate::config::ApiDomainPreset> {
    crate::config::api_domain_presets()
}

#[tauri::command(async)]
#[specta::specta]
pub async fn reset_app_state(app: AppHandle) -> CommandResult<Config> {
    tauri::async_runtime::spawn_blocking(move || {
        let storage = app.state::<ConfigStorage>();
        #[allow(unused_mut)]
        let mut default_config = Config::default(storage.base_dir());
        #[cfg(target_os = "android")]
        {
            let current = app.get_config().read().clone();
            if current.android_storage_initialized
                && validate_existing_android_library_dir(
                    &current.download_dir,
                    storage.base_dir(),
                    &app.config().identifier,
                )
                .is_ok()
            {
                default_config.download_dir = current.download_dir;
                default_config.android_storage_initialized = true;
            }
        }
        replace_config_and_queue(
            &app,
            default_config,
            Vec::new(),
            Some(IntentFile::default()),
            None,
            None,
        )?;

        tracing::info!("应用已恢复出厂设置并重置任务队列");
        Ok(get_config(app))
    })
    .await
    .map_err(|err| CommandError::from("重置状态任务失败", err))?
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreOutcome {
    pub config: Config,
    pub reading_state: Option<serde_json::Value>,
    pub archive_intents_restored: Option<u32>,
    pub backup_version: u32,
}

struct ParsedBackup {
    config: Config,
    entries: Vec<StoredDownload>,
    reading_state: Option<serde_json::Value>,
    intents: Option<IntentFile>,
    library_tags: Option<LibraryTagsSnapshot>,
    backup_version: u32,
}

fn validate_reading_state_section(value: &Option<serde_json::Value>) -> anyhow::Result<()> {
    let Some(value) = value else {
        return Ok(());
    };
    let object = value.as_object().context("阅读记录格式无效")?;
    ensure!(
        object.get("version").and_then(serde_json::Value::as_f64) == Some(1.0),
        "阅读记录版本不受支持"
    );
    let progress = object
        .get("progress")
        .and_then(serde_json::Value::as_object)
        .context("阅读记录进度格式无效")?;
    let bookmarks = object
        .get("bookmarks")
        .and_then(serde_json::Value::as_array)
        .context("阅读记录书签格式无效")?;
    ensure!(
        progress.len() <= 1_000 && bookmarks.len() <= 500,
        "阅读记录条目过多"
    );
    let size = serde_json::to_vec(value)
        .context("序列化阅读记录失败")?
        .len();
    ensure!(size <= MAX_READING_STATE_BYTES, "阅读记录超过 2MB");

    for (key, entry) in progress {
        let (comic, _, _) = reading_position(entry).context("阅读进度条目无效")?;
        ensure!(*key == comic.to_string(), "阅读进度与漫画编号不匹配");
    }

    if let Some(viewers) = object.get("bookViewers") {
        let viewers_map = viewers.as_object().context("本书阅读方式格式无效")?;
        ensure!(
            viewers_map.len() <= crate::reading_state::MAX_BOOK_VIEWERS,
            "本书阅读方式条目过多"
        );
        for (key, mode) in viewers_map {
            let id = key.parse::<i64>().context("本书阅读方式的作品编号无效")?;
            ensure!(
                id.unsigned_abs() <= 9_007_199_254_740_991 && *key == id.to_string(),
                "本书阅读方式的作品编号无效"
            );
            ensure!(
                matches!(
                    mode.as_str(),
                    Some("RightToLeft" | "LeftToRight" | "Scroll")
                ),
                "本书阅读方式无效"
            );
        }
    }

    let mut seen = std::collections::HashSet::with_capacity(bookmarks.len());
    for entry in bookmarks {
        let (comic, chapter, page) = reading_position(entry).context("阅读书签条目无效")?;
        let id = entry
            .get("id")
            .and_then(serde_json::Value::as_str)
            .context("缺少阅读书签编号")?;
        ensure!(
            id == format!("{comic}:{chapter}:{page}"),
            "阅读书签与页面位置不匹配"
        );
        ensure!(seen.insert(id), "阅读记录包含重复书签");
    }
    Ok(())
}

// 与 WebView 阅读状态契约一致：ID 与页码必须能由 JavaScript 无损表示。
fn reading_position(entry: &serde_json::Value) -> anyhow::Result<(i64, i64, i64)> {
    const MAX_SAFE_JS_INTEGER: f64 = 9_007_199_254_740_991.0;

    let integer = |key| -> anyhow::Result<i64> {
        let value = entry
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .with_context(|| format!("缺少整数 {key}"))?;
        ensure!(
            value.fract() == 0.0 && value.abs() <= MAX_SAFE_JS_INTEGER,
            "整数 {key} 超出可表示范围"
        );
        Ok(value as i64)
    };

    let comic = integer("comicId")?;
    let chapter = integer("chapterId")?;
    let page = integer("page")?;
    ensure!(
        page >= 1 && integer("totalPages")? >= page,
        "阅读页码超出范围"
    );
    ensure!(
        entry
            .get("comicTitle")
            .is_some_and(serde_json::Value::is_string)
            && entry
                .get("chapterTitle")
                .is_some_and(serde_json::Value::is_string)
            && entry
                .get("updatedAt")
                .and_then(serde_json::Value::as_f64)
                .is_some_and(f64::is_finite),
        "阅读记录的标题或时间无效"
    );
    Ok((comic, chapter, page))
}

fn parse_backup_document(backup_value: &serde_json::Value) -> anyhow::Result<ParsedBackup> {
    let backup_version = match backup_value.get("backupVersion") {
        None => 1,
        Some(serde_json::Value::Number(number)) => {
            let version = number.as_u64().context("备份格式版本无效")?;
            ensure!((1..=2).contains(&version), "备份格式版本不受支持");
            version as u32
        }
        Some(_) => return Err(anyhow!("备份格式版本无效")),
    };
    let app_name = backup_value.get("app").and_then(serde_json::Value::as_str);
    if backup_version >= 2 {
        ensure!(app_name == Some("joymanga"), "备份应用标记不匹配");
    } else if app_name != Some("joymanga") {
        tracing::warn!(app = ?app_name, "旧备份缺少应用标记，仍按兼容格式尝试恢复");
    }

    let config_value = backup_value
        .get("config")
        .context("备份文件中缺少 config 字段")?;
    let mut config = crate::config::deserialize_config_value(config_value.clone())
        .context("解析备份配置失败")?;
    config.apply_storage_policy();
    config.validate().context("备份配置校验失败")?;

    let entries = DownloadQueue::parse_backup_entries(backup_value.get("queue"), backup_version)
        .context("备份队列校验失败")?;
    let reading_state = backup_value
        .get("readingState")
        .filter(|value| !value.is_null())
        .cloned();
    validate_reading_state_section(&reading_state).context("备份阅读记录校验失败")?;
    let intents = ArchiveIntentStore::parse_backup_section(backup_value.get("archiveIntents"))
        .context("备份归档意图校验失败")?;
    let library_tags = match backup_value.get("libraryTags") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => {
            let snapshot: LibraryTagsSnapshot =
                serde_json::from_value(value.clone()).context("备份自定义标签格式无效")?;
            LibraryCatalog::validate_tags_snapshot(&snapshot).context("备份自定义标签校验失败")?;
            Some(snapshot)
        }
    };

    Ok(ParsedBackup {
        config,
        entries,
        reading_state,
        intents,
        library_tags,
        backup_version,
    })
}

fn replace_config_and_queue(
    app: &AppHandle,
    config: Config,
    entries: Vec<StoredDownload>,
    intents: Option<IntentFile>,
    tags: Option<LibraryTagsSnapshot>,
    reading_state: Option<crate::reading_state::ReadingStatePayload>,
) -> CommandResult<()> {
    let manager = app.get_download_manager();
    let mut changes = None;
    manager
        .with_idle_downloads(|| {
            let config_write_guard = crate::config_updates::write_guard();
            let previous = app.get_config().read().clone();
            let previous_entries = manager.queue.entries();
            let storage = app.state::<ConfigStorage>();
            let queue_path = manager.queue.path();
            let previous_queue = match std::fs::read(queue_path) {
                Ok(bytes) => {
                    Some(serde_json::from_slice(&bytes).context("解析旧下载队列快照失败")?)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error).context("读取旧下载队列快照失败"),
            };
            let intents_managed = intents.is_some();
            let previous_intents = if intents_managed {
                let store = app.state::<ArchiveIntentStore>();
                crate::archive_intents::read_file_snapshot(store.path())
                    .context("读取旧归档意图快照失败")?
            } else {
                None
            };
            // 和导入同序：先拿配置写锁，再拿目录锁与阅读状态锁。提交前读取原快照，遇到坏文件直接退出。
            let _catalog_guard = tags.as_ref().map(|_| CATALOG_LOCK.lock());
            let _reading_guard = reading_state
                .as_ref()
                .map(|_| crate::reading_state::READING_STATE_LOCK.lock());
            let reading_state_managed = reading_state.is_some();
            let previous_reading_state = if reading_state_managed {
                crate::reading_state::read_raw_file_snapshot_locked(storage.config_path())?
            } else {
                None
            };
            let path = catalog_path(app);
            let tag_change = tags
                .map(|snapshot| -> anyhow::Result<_> {
                    let mut catalog = LibraryCatalog::load_for_scan(&path)?;
                    let prior = (
                        config.download_dir.clone(),
                        catalog.tags_snapshot(&config.download_dir),
                    );
                    catalog.replace_tags_snapshot(&config.download_dir, snapshot);
                    Ok((prior, catalog))
                })
                .transpose()?;
            let journal_path = storage.config_path().with_file_name(".state-replace.json");
            let mut journal = crate::state_transactions::StateJournal {
                previous_config: previous.clone(),
                previous_queue,
                previous_intents: previous_intents.clone(),
                intents_managed,
                previous_tags: tag_change.as_ref().map(|(prior, _)| prior.clone()),
                previous_reading_state: previous_reading_state.clone(),
                reading_state_managed,
                committed: false,
            };
            journal.save(&journal_path)?;
            let result = (|| -> anyhow::Result<Config> {
                let next = crate::config_updates::commit(app, &config_write_guard, config)?;
                manager.queue.replace_entries(entries)?;
                if let Some(intents) = intents {
                    app.state::<ArchiveIntentStore>().replace_entries(intents)?;
                }
                if let Some((_, catalog)) = tag_change {
                    catalog.save(&path).context("保存恢复的自定义标签失败")?;
                }
                if let Some(restored_reading) = reading_state {
                    crate::reading_state::apply_restored_backup_locked(
                        storage.config_path(),
                        &next.download_dir,
                        restored_reading,
                    )
                    .context("保存恢复的阅读记录失败")?;
                }
                journal.committed = true;
                journal.save(&journal_path)?;
                Ok(next)
            })();
            match result {
                Ok(next) => {
                    app.get_jm_client().invalidate_session();
                    if let Some(cache) = app.try_state::<DownloadedLibraryCache>() {
                        cache.invalidate();
                    }
                    changes = Some((previous, next));
                    if let Err(error) = std::fs::remove_file(&journal_path) {
                        tracing::warn!(error = %error, "状态恢复已完成，提交记录留待下次清理");
                    }
                    Ok(())
                }
                Err(error) => {
                    let mut rollback_errors = Vec::new();
                    if reading_state_managed {
                        if let Err(rollback_error) = crate::reading_state::restore_raw_file_snapshot(
                            storage.config_path(),
                            previous_reading_state.as_ref(),
                        ) {
                            rollback_errors.push(format!("回退阅读记录失败：{rollback_error:#}"));
                        }
                    }
                    if let Err(rollback_error) = journal.restore_tags(storage.config_path()) {
                        rollback_errors.push(format!("回退自定义标签失败：{rollback_error:#}"));
                    }
                    if intents_managed {
                        if let Err(rollback_error) = app
                            .state::<ArchiveIntentStore>()
                            .restore_snapshot(previous_intents.clone())
                        {
                            rollback_errors.push(format!("回退归档意图失败：{rollback_error:#}"));
                        }
                    }
                    if let Err(rollback_error) = manager.queue.replace_entries(previous_entries) {
                        rollback_errors.push(format!("回退下载队列失败：{rollback_error:#}"));
                    }
                    if let Err(rollback_error) =
                        crate::config_updates::commit(app, &config_write_guard, previous)
                    {
                        rollback_errors.push(format!("回退配置失败：{rollback_error:#}"));
                    }
                    if rollback_errors.is_empty() {
                        if let Err(remove_error) = std::fs::remove_file(&journal_path) {
                            tracing::warn!(
                                error = %remove_error,
                                "回退完成但提交记录删除失败，留待下次清理"
                            );
                        }
                        Err(error)
                    } else {
                        Err(error.context(format!(
                            "回退尚未完成，已保留恢复记录：{}",
                            rollback_errors.join("；")
                        )))
                    }
                }
            }
        })
        .map_err(|err| CommandError::from("替换应用状态失败", err))?;
    if let Some((previous, next)) = changes {
        apply_config_effects(app, &previous, &next);
        crate::config_updates::publish(app, &next);
        manager.cleanup_orphan_temp_downloads(&previous.download_dir);
        if next.download_dir != previous.download_dir {
            manager.cleanup_orphan_temp_downloads(&next.download_dir);
        }
    }
    Ok(())
}

#[tauri::command(async)]
#[specta::specta]
pub async fn backup_app_data(
    app: AppHandle,
    reading_state: Option<serde_json::Value>,
) -> CommandResult<String> {
    tauri::async_runtime::spawn_blocking(move || backup_app_data_blocking(&app, reading_state))
        .await
        .map_err(|err| CommandError::from("导出备份任务失败", err))?
}

fn backup_app_data_blocking(
    app: &AppHandle,
    reading_state: Option<serde_json::Value>,
) -> CommandResult<String> {
    let config_state = app.get_config();
    let config = {
        let lock = config_state.read();
        lock.clone()
    };
    let reading_state = match reading_state {
        Some(provided) => {
            let opt = Some(provided);
            validate_reading_state_section(&opt)
                .context("阅读记录格式无效")
                .map_err(|err| CommandError::from("导出备份失败", err))?;
            opt
        }
        None => {
            let storage = app.state::<ConfigStorage>();
            let exported = crate::reading_state::export_backup_value(
                storage.config_path(),
                &config.download_dir,
            )
            .map_err(|err| CommandError::from("导出阅读记录失败", err))?;
            let opt = Some(exported);
            validate_reading_state_section(&opt)
                .context("阅读记录格式无效")
                .map_err(|err| CommandError::from("导出备份失败", err))?;
            opt
        }
    };
    let queue_content = app.get_download_manager().queue.backup_snapshot();
    let intents = app.state::<ArchiveIntentStore>().snapshot();
    let library_tags = {
        let _guard = CATALOG_LOCK.lock();
        let path = catalog_path(app);
        let snapshot = LibraryCatalog::load_for_scan(&path)
            .map_err(|err| CommandError::from("导出书库标签失败", err))?
            .tags_snapshot(&config.download_dir);
        LibraryCatalog::validate_tags_snapshot(&snapshot)
            .map_err(|err| CommandError::from("导出书库标签失败", err))?;
        Some(snapshot)
    };

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let backup_data = build_backup_data(
        &config,
        queue_content,
        intents,
        reading_state,
        library_tags,
        &app.package_info().version.to_string(),
        timestamp,
    );

    let filename = format!("joymanga_backup_{timestamp}.json");
    let backup_dir = config.download_dir.clone();
    let _ = std::fs::create_dir_all(&backup_dir);
    let target_path = backup_dir.join(&filename);

    let content_str = serde_json::to_string_pretty(&backup_data)
        .context("序列化备份数据失败")
        .map_err(|err| CommandError::from("导出备份失败", err))?;
    if content_str.len() > MAX_BACKUP_BYTES {
        return Err(CommandError::from(
            "导出备份失败",
            anyhow!("备份数据超过 8MB，无法写入"),
        ));
    }
    atomic_fs::write(&target_path, content_str)
        .context("写入备份文件失败")
        .map_err(|err| CommandError::from("导出备份失败", err))?;

    tracing::info!(path = %target_path.display(), "已创建应用数据备份");
    Ok(target_path.to_string_lossy().to_string())
}

fn build_backup_data(
    config: &Config,
    queue_content: serde_json::Value,
    intents: IntentFile,
    reading_state: Option<serde_json::Value>,
    library_tags: Option<LibraryTagsSnapshot>,
    version: &str,
    timestamp: u64,
) -> serde_json::Value {
    // 备份可能位于用户指定的共享目录，不能把内存中的登录凭据写入其中。
    let mut backup_config = config.clone();
    backup_config.username.clear();
    backup_config.password.clear();
    backup_config.auto_login = false;
    serde_json::json!({
        "app": "joymanga",
        "backupVersion": BACKUP_FORMAT_VERSION,
        "version": version,
        "timestamp": timestamp,
        "config": backup_config,
        "queue": queue_content,
        "archiveIntents": intents,
        "readingState": reading_state,
        "libraryTags": library_tags,
    })
}

#[tauri::command(async)]
#[specta::specta]
pub async fn restore_app_data(
    app: AppHandle,
    backup_path: String,
) -> CommandResult<RestoreOutcome> {
    tauri::async_runtime::spawn_blocking(move || restore_app_data_blocking(app, backup_path))
        .await
        .map_err(|err| CommandError::from("恢复备份任务失败", err))?
}

fn restore_app_data_blocking(app: AppHandle, backup_path: String) -> CommandResult<RestoreOutcome> {
    let path = PathBuf::from(&backup_path);
    if !path.is_file() {
        return Err(CommandError::from(
            "恢复备份失败",
            anyhow!("备份文件不存在"),
        ));
    }

    let file = std::fs::File::open(&path).map_err(|err| CommandError::from("恢复备份失败", err))?;
    let bytes = crate::image_data::read_limited(
        &file,
        file.metadata()
            .map_err(|err| CommandError::from("恢复备份失败", err))?
            .len(),
        MAX_BACKUP_BYTES as u64,
    )
    .map_err(|err| CommandError::from("恢复备份失败", err))?;
    let content = String::from_utf8(bytes)
        .context("读取备份文件失败")
        .map_err(|err| CommandError::from("恢复备份失败", err))?;

    let backup_value: serde_json::Value = serde_json::from_str(&content)
        .context("备份文件格式不正确（无法解析 JSON）")
        .map_err(|err| CommandError::from("恢复备份失败", err))?;

    // 备份里的账号密码若已是 enc:v1 密文，必须和正常启动一样先解密；
    // 否则密文会被当成明文继续保存、并用于登录。
    let ParsedBackup {
        #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
        mut config,
        entries,
        reading_state,
        intents,
        library_tags,
        backup_version,
    } = parse_backup_document(&backup_value)
        .map_err(|err| CommandError::from("恢复备份失败", err))?;
    let storage = app.state::<ConfigStorage>();
    let base_dir = storage.base_dir();
    if normalize_path(&config.download_dir) == normalize_path(base_dir) {
        return Err(CommandError::from(
            "恢复备份失败",
            anyhow!("备份中的书库路径不能指向应用配置根目录"),
        ));
    }
    #[cfg(target_os = "android")]
    {
        let valid_on_device = validate_existing_android_library_dir(
            &config.download_dir,
            base_dir,
            &app.config().identifier,
        )
        .ok()
        .filter(|candidate| crate::utils::probe_directory_writable(candidate));
        if let Some(candidate) = valid_on_device {
            config.download_dir = candidate;
        } else {
            let current = app.get_config().read().clone();
            tracing::warn!(
                backup_dir = %config.download_dir.display(),
                fallback_dir = %current.download_dir.display(),
                "备份中的书库路径在当前 Android 设备上不可用，已保留本机现有书库位置"
            );
            config.download_dir = current.download_dir;
            config.android_storage_initialized = current.android_storage_initialized;
        }
    }
    let archive_intents_restored = intents
        .as_ref()
        .map(|entries| u32::try_from(entries.len()).unwrap_or(u32::MAX));
    let parsed_reading_payload = reading_state
        .as_ref()
        .map(|val| {
            serde_json::from_value::<crate::reading_state::ReadingStatePayload>(val.clone())
                .context("解析备份阅读记录失败")
        })
        .transpose()
        .map_err(|err| CommandError::from("恢复备份失败", err))?;
    replace_config_and_queue(
        &app,
        config,
        entries,
        intents,
        library_tags,
        parsed_reading_payload,
    )?;
    app.get_download_manager()
        .restore_pending_after_commit()
        .map_err(|err| CommandError::from("恢复下载队列失败", err))?;

    tracing::info!(
        path = %backup_path,
        backup_version,
        intents = archive_intents_restored.unwrap_or(0),
        "已从备份恢复应用数据"
    );
    Ok(RestoreOutcome {
        config: get_config(app),
        reading_state,
        archive_intents_restored,
        backup_version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_queue() -> serde_json::Value {
        serde_json::json!({ "version": 1, "tasks": [] })
    }

    #[test]
    fn reading_backup_validates_optional_book_viewers_before_restore() {
        let mut state = reading_state();
        assert!(validate_reading_state_section(&Some(state.clone())).is_ok());
        state["bookViewers"] = serde_json::json!({ "-12": "Scroll", "17": "RightToLeft" });
        assert!(validate_reading_state_section(&Some(state.clone())).is_ok());
        state["bookViewers"]["17"] = serde_json::json!("other");
        assert!(validate_reading_state_section(&Some(state)).is_err());
    }

    fn reading_state() -> serde_json::Value {
        serde_json::json!({ "version": 1, "progress": {}, "bookmarks": [] })
    }

    #[test]
    fn exported_backup_excludes_credentials_without_changing_live_config() {
        let mut config = Config::default(std::path::Path::new("app-data"));
        config.username = "private-user".into();
        config.password = "private-password".into();
        let backup = build_backup_data(
            &config,
            empty_queue(),
            IntentFile::default(),
            None,
            None,
            "test",
            1,
        );
        let serialized = serde_json::to_string(&backup).unwrap();
        assert!(!serialized.contains("private-user"));
        assert!(!serialized.contains("private-password"));
        assert_eq!(backup["config"]["username"], "");
        assert_eq!(backup["config"]["password"], "");
        assert_eq!(config.username, "private-user");
        assert_eq!(config.password, "private-password");
    }

    #[test]
    fn v2_round_trips_all_previous_tag_colors_but_rejects_unknown_colors() {
        let config = Config::default(Path::new("app-data"));
        for color in [
            "pink", "blue", "slate", "teal", "amber", "purple", "unknown",
        ] {
            let snapshot = LibraryTagsSnapshot {
                tags: vec![crate::library_catalog::LibraryTag {
                    id: "tag1".into(),
                    name: "旧书签".into(),
                    color: color.into(),
                }],
                comic_tags: std::collections::BTreeMap::from([("-42".into(), vec!["tag1".into()])]),
            };
            let backup = build_backup_data(
                &config,
                empty_queue(),
                IntentFile::default(),
                Some(reading_state()),
                Some(snapshot.clone()),
                "0.4.1",
                1,
            );
            let parsed = parse_backup_document(&backup);
            if color == "unknown" {
                assert!(parsed.is_err());
            } else {
                let parsed = parsed.unwrap();
                assert_eq!(parsed.library_tags, Some(snapshot));
                assert_eq!(parsed.reading_state, Some(reading_state()));
            }
        }
    }

    #[test]
    fn v2_backup_marks_format_and_includes_new_sections() {
        let config = Config::default(std::path::Path::new("app-data"));
        let root = std::env::temp_dir();
        let manual = serde_json::json!([{
            "comic_id": 73,
            "root": root,
            "sources": [{"chapter_id": 701, "path": root.join("old.cbz")}],
        }]);
        let intents = ArchiveIntentStore::parse_backup_section(Some(&serde_json::json!({
            "version": 1,
            "entries": {"42": "merge"},
            "manual": manual,
        })))
        .unwrap()
        .unwrap();
        let tags = LibraryTagsSnapshot {
            tags: vec![crate::library_catalog::LibraryTag {
                id: "tag1".into(),
                name: "完结精选".into(),
                color: "pink".into(),
            }],
            comic_tags: std::collections::BTreeMap::from([("42".into(), vec!["tag1".into()])]),
        };
        let backup = build_backup_data(
            &config,
            empty_queue(),
            intents,
            Some(reading_state()),
            Some(tags.clone()),
            "test",
            1,
        );
        assert_eq!(backup["backupVersion"], 2);
        assert_eq!(backup["archiveIntents"]["version"], 1);
        assert_eq!(backup["archiveIntents"]["entries"]["42"], "merge");
        assert_eq!(backup["readingState"], reading_state());
        let parsed = parse_backup_document(&backup).unwrap();
        assert_eq!(parsed.library_tags, Some(tags));

        let parsed = parse_backup_document(&backup).unwrap();
        assert_eq!(parsed.backup_version, 2);
        assert_eq!(parsed.reading_state, Some(reading_state()));
        let intents = parsed.intents.unwrap();
        assert_eq!(intents.len(), 2);
        let reserialized = serde_json::to_value(intents).unwrap();
        let record = &reserialized["scoped"][0];
        assert_eq!(record["root"], manual[0]["root"]);
        assert_eq!(record["manual"], true);
        assert_eq!(record["cleanup"]["sources"], manual[0]["sources"]);
    }

    #[test]
    fn v2_queue_is_required_and_explicit_empty_queue_restores() {
        let config = Config::default(std::path::Path::new("app-data"));
        let mut backup = serde_json::json!({"backupVersion":2,"app":"joymanga","config":config});
        assert!(parse_backup_document(&backup).is_err());
        backup["queue"] = serde_json::Value::Null;
        assert!(parse_backup_document(&backup).is_err());
        backup["queue"] = empty_queue();
        assert!(parse_backup_document(&backup).unwrap().entries.is_empty());
    }

    #[test]
    fn v1_backup_without_new_sections_remains_restorable() {
        let config = Config::default(std::path::Path::new("app-data"));
        let backup = serde_json::json!({
            "config": config,
            "queue": empty_queue(),
        });
        let parsed = parse_backup_document(&backup).unwrap();
        assert_eq!(parsed.backup_version, 1);
        assert!(parsed.reading_state.is_none());
        assert!(parsed.intents.is_none());
        assert!(parsed.entries.is_empty());
    }

    #[test]
    fn v2_backup_requires_matching_app_marker() {
        let config = Config::default(std::path::Path::new("app-data"));
        let mut backup = build_backup_data(
            &config,
            empty_queue(),
            IntentFile::default(),
            None,
            None,
            "test",
            1,
        );
        backup["app"] = serde_json::json!("other-app");
        assert!(parse_backup_document(&backup).is_err());
    }

    #[test]
    fn unsupported_backup_version_is_rejected() {
        let config = Config::default(std::path::Path::new("app-data"));
        let mut backup = build_backup_data(
            &config,
            empty_queue(),
            IntentFile::default(),
            None,
            None,
            "test",
            1,
        );
        backup["backupVersion"] = serde_json::json!(3);
        assert!(parse_backup_document(&backup).is_err());
    }

    #[test]
    fn backup_parser_validates_each_reading_item_before_restore() {
        use serde_json::json;
        let config = Config::default(std::path::Path::new("app-data"));
        let progress = json!({
            "comicId": 12, "chapterId": 25, "comicTitle": "测试漫画",
            "chapterTitle": "第一章", "page": 8, "totalPages": 20, "updatedAt": 123
        });
        let mut bookmark = progress.clone();
        bookmark["id"] = json!("12:25:8");
        let build = |state| {
            build_backup_data(
                &config,
                empty_queue(),
                IntentFile::default(),
                Some(state),
                None,
                "test",
                1,
            )
        };
        let valid =
            json!({ "version": 1, "progress": { "12": progress }, "bookmarks": [bookmark] });
        assert!(parse_backup_document(&build(valid.clone())).is_ok());
        let replacements = [
            ("page", json!(21)),
            ("chapterId", json!(9007199254740992_i64)),
            ("comicId", json!(13)),
            ("chapterTitle", json!(null)),
            ("updatedAt", json!("123")),
        ];
        for (key, value) in replacements {
            let mut invalid = valid.clone();
            invalid["progress"]["12"][key] = value;
            assert!(parse_backup_document(&build(invalid)).is_err(), "{key}");
        }
        let mut invalid = valid.clone();
        invalid["bookmarks"][0]["id"] = json!("12:25:9");
        assert!(parse_backup_document(&build(invalid)).is_err());
        let mut invalid = valid.clone();
        invalid["bookmarks"].as_array_mut().unwrap().push(bookmark);
        assert!(parse_backup_document(&build(invalid)).is_err());
    }

    #[test]
    fn malformed_reading_state_is_rejected() {
        let config = Config::default(std::path::Path::new("app-data"));
        let invalid = serde_json::json!({
            "version": 1,
            "progress": [],
            "bookmarks": [],
        });
        let backup = build_backup_data(
            &config,
            empty_queue(),
            IntentFile::default(),
            Some(invalid),
            None,
            "test",
            1,
        );
        assert!(parse_backup_document(&backup).is_err());
    }

    #[test]
    fn android_storage_whitelist_allows_all_four_valid_roots_and_rejects_escapes() {
        let base_dir = Path::new("/data/user/0/com.joymanga.app");
        let app_id = "com.joymanga.app";

        // 1. base_dir().join("library")
        assert_eq!(
            super::validate_android_library_dir(
                Path::new("/data/user/0/com.joymanga.app/library"),
                base_dir,
                app_id
            )
            .unwrap(),
            PathBuf::from("/data/user/0/com.joymanga.app/library")
        );
        // 2. base_dir().join("files").join("library") 兜底路径
        assert_eq!(
            super::validate_android_library_dir(
                Path::new("/data/user/0/com.joymanga.app/files/library"),
                base_dir,
                app_id
            )
            .unwrap(),
            PathBuf::from("/data/user/0/com.joymanga.app/files/library")
        );
        // 3. Android/data/<pkg>/files/library
        assert_eq!(
            super::validate_android_library_dir(
                Path::new("/storage/emulated/0/Android/data/com.joymanga.app/files/library"),
                base_dir,
                app_id
            )
            .unwrap(),
            PathBuf::from("/storage/emulated/0/Android/data/com.joymanga.app/files/library")
        );
        // 4. 公共 Download/JoyManga
        assert_eq!(
            super::validate_android_library_dir(
                Path::new("/storage/emulated/0/Download/JoyManga"),
                base_dir,
                app_id
            )
            .unwrap(),
            PathBuf::from("/storage/emulated/0/Download/JoyManga")
        );

        // 非法越界与伪造路径必须全部拒绝
        for invalid in [
            "data/user/0/com.joymanga.app/files/library",
            "/storage/emulated/0/Download/../Documents/JoyManga",
            "/storage/emulated/0/Download/JoyManga/../../evil/library",
            "/data/user/0/com.joymanga.app/files/library/../../other",
            "/storage/emulated/0/Android/data/other.app/files/library",
            "/storage/emulated/0/NotDownload/JoyManga",
            "/data/user/0/com.joymanga.app/files/other",
        ] {
            assert!(
                super::validate_android_library_dir(Path::new(invalid), base_dir, app_id).is_err(),
                "expected invalid path to be rejected: {invalid}"
            );
        }

        // 已存在的用户自定义公共存储书库在重置/恢复备份时必须予以保留，同时继续拒绝内部目录和 .. 越界
        assert_eq!(
            super::validate_existing_android_library_dir(
                Path::new("/storage/emulated/0/Comics/JoyManga"),
                base_dir,
                app_id
            )
            .unwrap(),
            PathBuf::from("/storage/emulated/0/Comics/JoyManga")
        );
        for invalid_existing in [
            "/storage",
            "/storage/emulated/0/Comics/../secret",
            "/data/user/0/com.joymanga.app",
            "/data/user/0/com.joymanga.app/config.json",
            "relative/storage/Comics",
        ] {
            assert!(
                super::validate_existing_android_library_dir(
                    Path::new(invalid_existing),
                    base_dir,
                    app_id
                )
                .is_err(),
                "expected invalid existing path to be rejected: {invalid_existing}"
            );
        }
    }
}

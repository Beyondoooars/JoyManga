use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

use crate::config::ConfigStorage;
use crate::config_updates::{write_guard, LibraryRoot};
use crate::download_queue::{DownloadQueue, DownloadSettings, StoredDownload};
use crate::download_scheduler::DownloadLimiter;
use crate::events::DownloadTaskEvent;
use crate::extensions::AppHandleExt;
use crate::types::{ChapterInfo, Comic, FailureKind, TaskFailure, TaskStage};
use crate::DownloadSpeedEvent;

pub(crate) mod download_task;
pub(crate) mod image_download;
pub(crate) mod package;
pub(crate) mod scramble;

pub(crate) use download_task::DownloadTask;

/// 用于管理下载任务
///
/// 克隆 `DownloadManager` 的开销极小，性能开销几乎可以忽略不计。
/// 可以放心地在多个线程中传递和使用它的克隆副本。
///
/// 具体来说：
/// - `client`和`app`的克隆开销很小。
/// - 其他字段都被 `Arc` 包裹，这些字段的克隆操作仅仅是增加引用计数。
#[derive(Clone)]
pub struct DownloadManager {
    app: AppHandle,
    pub(crate) chapter_sem: Arc<DownloadLimiter>,
    pub(crate) img_sem: Arc<DownloadLimiter>,
    /// 同时持有已下载图片的任务上限：网络许可只管请求并发，
    /// 这里防止多章节并发时缓冲图片随章节数放大。
    pub(crate) buffer_sem: Arc<DownloadLimiter>,
    pub(crate) byte_per_sec: Arc<AtomicU64>,
    pub(crate) download_tasks: Arc<RwLock<HashMap<i64, DownloadTask>>>,
    pub(crate) queue: Arc<DownloadQueue>,
}

#[derive(Default, Serialize, Type)]
pub struct CreateDownloadTasksResult {
    pub created: usize,
    pub skipped: usize,
    pub failed: Vec<(i64, String)>,
}

impl CreateDownloadTasksResult {
    pub(crate) fn require_one(self) -> anyhow::Result<()> {
        if let Some((_, error)) = self.failed.into_iter().next() {
            return Err(anyhow!(error));
        }
        anyhow::ensure!(
            self.created == 1,
            "该章节已有下载任务，可在传输页继续或取消后重试"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum DownloadTaskState {
    Pending,
    Downloading,
    Paused,
    Cancelled,
    Completed,
    Failed,
}

fn cleanup_temp_download_dir(chapter: &ChapterInfo, root: &Path) {
    let Ok(path) = chapter.get_temp_download_dir() else {
        return;
    };
    let Ok(root) = root.canonicalize() else {
        return;
    };
    let Ok(metadata) = path.symlink_metadata() else {
        return;
    };
    if !metadata.is_dir()
        || !path
            .canonicalize()
            .is_ok_and(|path| path != root && path.starts_with(&root))
    {
        return;
    }
    if let Err(error) = std::fs::remove_dir_all(&path) {
        tracing::warn!(path = %path.display(), error = %error, "清理已取消下载的临时目录失败");
    }
}

/// 缓冲名额：允许本地处理与网络下载重叠，但把同时持有已下载图片的任务数
/// 限制在网络并发的两倍并受 CPU 硬件并行度封顶，防止调高图片并发时在移动端堆积数十张原图引发 OOM。
fn buffer_limit(img_concurrency: usize) -> usize {
    let cpu_cap = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .saturating_mul(3)
        .max(16);
    img_concurrency.max(1).saturating_mul(2).min(cpu_cap)
}

impl DownloadManager {
    pub fn new(app: AppHandle) -> anyhow::Result<Self> {
        let (chapter_concurrency, img_concurrency) = {
            let config = app.get_config();
            let config = config.read();
            (config.chapter_concurrency, config.img_concurrency)
        };

        let queue_path =
            crate::download_queue::queue_path(app.state::<ConfigStorage>().config_path());
        let (queue, notices) = DownloadQueue::load_for_app(queue_path, Some(app.clone()))?;
        app.state::<crate::download_queue::StartupNotices>()
            .extend(notices);
        let queue = Arc::new(queue);
        let manager = DownloadManager {
            app,
            chapter_sem: DownloadLimiter::new(chapter_concurrency),
            img_sem: DownloadLimiter::new(img_concurrency),
            buffer_sem: DownloadLimiter::new(buffer_limit(img_concurrency)),
            byte_per_sec: Arc::new(AtomicU64::new(0)),
            download_tasks: Arc::new(RwLock::new(HashMap::new())),
            queue,
        };

        tauri::async_runtime::spawn(manager.clone().emit_download_speed_loop());

        Ok(manager)
    }

    pub fn snapshots(&self) -> Vec<crate::download_queue::TransferSnapshot> {
        self.queue
            .entries()
            .into_iter()
            .map(|entry| entry.snapshot.for_display(&entry.settings.download_dir))
            .collect()
    }

    /// 该漫画是否仍有活跃的下载任务。
    ///
    /// 只有排队中/下载中的任务算“活跃”；已暂停、失败、取消或完成的任务不阻塞归档整合，
    /// 否则暂停一章就会让整本永远无法自动合并，手动“整理为整本”也会被误拦。
    pub fn has_active_tasks_for_comic(&self, comic_id: i64) -> bool {
        self.download_tasks.read().values().any(|task| {
            task.comic.id == comic_id
                && matches!(
                    *task.state_sender.borrow(),
                    DownloadTaskState::Pending | DownloadTaskState::Downloading
                )
        })
    }

    pub(crate) fn has_incomplete_tasks_for_comic(&self, comic_id: i64, root: &Path) -> bool {
        self.queue.entries().into_iter().any(|entry| {
            entry.snapshot.comic.id == comic_id
                && entry.settings.ensure_current_root(root).is_ok()
                && matches!(
                    entry.snapshot.state,
                    DownloadTaskState::Pending
                        | DownloadTaskState::Downloading
                        | DownloadTaskState::Paused
                        | DownloadTaskState::Failed
                )
        })
    }

    /// 在“没有任何活跃/封包中下载任务且没有归档整合进行中”时执行清理类操作
    /// （恢复备份、重置设置等），自动卸载仅在内存中等待唤醒的纯 `Paused` 协程（队列快照仍保留），
    /// 避免暂停任务阻塞整个运行期的备份恢复与设置重置。
    pub fn with_idle_downloads<T>(
        &self,
        action: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut tasks = self.download_tasks.write();
        anyhow::ensure!(
            !has_tasks_blocking_root_change(&tasks),
            "仍有下载或封包任务正在运行，请暂停或等待完成后重试"
        );
        if let Some(state) = self
            .app
            .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
        {
            anyhow::ensure!(!state.is_any_running(), "正在整理 CBZ，请稍候再试");
        }
        tasks.retain(|_, task| !task.evict_if_idle_paused());
        anyhow::ensure!(tasks.is_empty(), "仍有下载任务运行，请等待完成或取消后重试");
        action()
    }

    /// 切换书库目录后卸载不属于新根目录的纯 `Paused` 内存驻留协程（其持久化条目留在 `DownloadQueue`，切回原目录时自动恢复）。
    pub fn evict_foreign_paused_tasks(&self, current_root: &Path) {
        let mut tasks = self.download_tasks.write();
        tasks.retain(|_, task| {
            if task.settings.ensure_current_root(current_root).is_ok() {
                true
            } else {
                !task.evict_if_idle_paused()
            }
        });
    }

    /// 正在运行、排队等待或处于封包提交阶段的活跃下载任务数（供 Android 前台服务在锁屏 WebView 冻结时自检收敛）。
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn active_running_or_pending_count(&self) -> usize {
        let tasks = self.download_tasks.read();
        tasks
            .values()
            .filter(|task| {
                is_task_state_blocking_finalize(
                    *task.state_sender.borrow(),
                    task.archiving_started.load(Ordering::Acquire),
                )
            })
            .count()
    }

    /// 原生通知栏「取消当前」的 JNI 直连兜底：跳过已进入归档提交阶段的任务，
    /// 优先取消正在下载（Downloading）的章节，其次排队（Pending）章节；单个取消失败时继续尝试其余活跃任务。
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn cancel_first_active_task(&self) -> bool {
        let candidates = {
            let tasks = self.download_tasks.read();
            select_cancellable_active_targets(tasks.values().map(|task| {
                (
                    task.chapter_info.chapter_id,
                    task.task_id.to_string(),
                    *task.state_sender.borrow(),
                    task.archiving_started.load(Ordering::Acquire),
                )
            }))
        };
        for (chapter_id, task_id) in candidates {
            match self.cancel_download_task(chapter_id, &task_id) {
                Ok(()) => return true,
                Err(error) => {
                    tracing::warn!(
                        chapter_id,
                        %error,
                        "原生 JNI 取消单个下载任务未能完成，继续尝试下一活跃任务"
                    );
                }
            }
        }
        false
    }

    fn protected_temp_downloads(&self) -> ProtectedTempDownloads {
        let tasks = self.download_tasks.read();
        let entries = self.queue.entries();
        ProtectedTempDownloads::collect(&entries, &tasks)
    }

    /// 统计指定书库根目录下不属于任何活跃、排队、已暂停或失败任务的残留 `.downloading-*` 临时目录字节数。
    pub(crate) fn orphan_temp_download_bytes(&self, root: &Path) -> u64 {
        let protected = self.protected_temp_downloads();
        collect_orphan_temp_download_dirs(root, &protected)
            .into_iter()
            .map(|dir| sum_temp_dir_bytes(&dir))
            .sum()
    }

    /// 清理指定书库根目录下无队列任务引用的残留 `.downloading-*` 临时目录。
    ///
    /// 删除每个目录前会在 `download_tasks` 读锁内二次复核并原子改名移出，杜绝误删刚入队或处于暂停/失败状态的章节续传页面。
    pub(crate) fn cleanup_orphan_temp_downloads(&self, root: &Path) -> usize {
        if !root.is_dir() {
            return 0;
        }
        let Ok(canonical_root) = std::fs::canonicalize(root) else {
            return 0;
        };
        let initial_protected = self.protected_temp_downloads();
        let candidates = collect_orphan_temp_download_dirs(&canonical_root, &initial_protected);
        let mut cleaned = 0usize;
        for candidate in candidates {
            let staged_to_remove = {
                let tasks = self.download_tasks.read();
                let entries = self.queue.entries();
                let latest_protected = ProtectedTempDownloads::collect(&entries, &tasks);
                let Some(chapter_id) = candidate
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(parse_downloading_dir_chapter_id)
                else {
                    continue;
                };
                let Ok(canonical_target) = std::fs::canonicalize(&candidate) else {
                    continue;
                };
                if crate::utils::validate_delete_target(&canonical_root, &canonical_target).is_err()
                    || latest_protected.is_protected(chapter_id, &canonical_target)
                {
                    continue;
                }
                let trash_name = format!(
                    ".{}.trash-{}",
                    crate::utils::truncate_utf8_by_bytes(
                        &canonical_target
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy(),
                        100,
                    ),
                    uuid::Uuid::new_v4()
                );
                let trash_path = canonical_target.with_file_name(trash_name);
                match std::fs::rename(&canonical_target, &trash_path) {
                    Ok(()) => Some(trash_path),
                    Err(error) => {
                        tracing::debug!(
                            path = %canonical_target.display(),
                            %error,
                            "隔离重命名残留下载临时目录失败，跳过本次清理以避免锁外竞态"
                        );
                        None
                    }
                }
            };
            if let Some(target) = staged_to_remove {
                if std::fs::remove_dir_all(&target).is_ok() {
                    cleaned += 1;
                }
            }
        }
        if cleaned > 0 {
            tracing::info!(root = %root.display(), cleaned, "已清理无任务引用的残留下载临时目录");
        }
        cleaned
    }

    pub fn restore_pending(&self) -> anyhow::Result<()> {
        self.restore_pending_with_recovery(false)
    }

    /// 配置替换已提交时，重建失败只保留错误快照，不能让已经成功落盘的备份被误报为整体失败。
    pub fn restore_pending_after_commit(&self) -> anyhow::Result<()> {
        self.restore_pending_with_recovery(true)
    }

    pub(crate) fn restore_pending_for_comic(&self, comic_id: i64) -> anyhow::Result<()> {
        crate::network_state::with_download_state(|| {
            self.restore_pending_locked(Some(comic_id), false)
        })
    }

    fn restore_pending_with_recovery(&self, allow_recovery: bool) -> anyhow::Result<()> {
        crate::network_state::with_download_state(|| {
            self.restore_pending_locked(None, allow_recovery)
        })
    }

    fn restore_pending_locked(
        &self,
        only_comic: Option<i64>,
        allow_recovery: bool,
    ) -> anyhow::Result<()> {
        use std::collections::HashSet;
        // 队列快照必须在任务锁内读取，避免恢复已经取消或被状态事务替换的任务。
        let mut tasks = self.download_tasks.write();
        let entries = self.queue.entries();
        let (settings, pause_for_metered) = {
            let state = self.app.get_config();
            let config = state.read();
            (
                DownloadSettings::from(&*config),
                crate::network_state::should_pause_restored_download(config.download_only_wifi),
            )
        };
        let mut recoverable_archives = if only_comic.is_none() {
            self.app
                .state::<crate::archive_intents::ArchiveIntentStore>()
                .recoverable_ids(
                    &settings.download_dir,
                    entries.iter().filter_map(|entry| {
                        (entry.snapshot.stage == TaskStage::Done
                            && entry.snapshot.state == DownloadTaskState::Completed
                            && entry
                                .settings
                                .ensure_current_root(&settings.download_dir)
                                .is_ok())
                        .then_some(entry.snapshot.comic.id)
                    }),
                )
        } else {
            indexmap::IndexSet::new()
        };
        if only_comic.is_none() {
            recoverable_archives.extend(
                entries
                    .iter()
                    .filter(|e| {
                        e.archive_on_completion
                            && e.settings == settings
                            && e.snapshot.state == DownloadTaskState::Completed
                            && e.snapshot.stage == TaskStage::Done
                    })
                    .map(|e| e.snapshot.comic.id),
            );
        }
        let mut prepared = HashMap::new();
        let mut pending = Vec::new();
        let mut failed = Vec::new();
        let mut deferred_comics = HashSet::new();
        for entry in entries {
            if entry.snapshot.stage == TaskStage::Done
                || only_comic.is_some_and(|id| id != entry.snapshot.comic.id)
            {
                continue;
            }
            if matches!(
                entry.snapshot.state,
                DownloadTaskState::Failed
                    | DownloadTaskState::Completed
                    | DownloadTaskState::Cancelled
            ) || tasks.contains_key(&entry.snapshot.chapter_info.chapter_id)
            {
                continue;
            }
            if entry.settings != settings {
                if matches!(
                    entry.snapshot.state,
                    DownloadTaskState::Downloading | DownloadTaskState::Pending
                ) {
                    let mut snapshot = entry.snapshot;
                    snapshot.state = DownloadTaskState::Paused;
                    failed.push(snapshot);
                }
                continue;
            }
            if self
                .app
                .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
                .is_some_and(|state| {
                    state
                        .ensure_download_allowed(entry.snapshot.comic.id)
                        .is_err()
                })
            {
                deferred_comics.insert(entry.snapshot.comic.id);
                continue;
            }
            let restore = (|| -> anyhow::Result<DownloadTask> {
                let task_id =
                    uuid::Uuid::parse_str(&entry.snapshot.task_id).context("下载任务标识无效")?;
                let mut resumed_state = entry.resumed_state(&settings)?;
                if pause_for_metered && resumed_state == DownloadTaskState::Pending {
                    resumed_state = DownloadTaskState::Paused;
                }
                let book = match prepared.entry(Arc::as_ptr(&entry.snapshot.comic)) {
                    std::collections::hash_map::Entry::Occupied(book) => Arc::clone(book.get()),
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        let mut book = (*entry.snapshot.comic).clone();
                        book.apply_download_dir(&settings)?;
                        Arc::clone(slot.insert(Arc::new(book)))
                    }
                };
                let mut task = DownloadTask::new(
                    self.app.clone(),
                    book,
                    entry.snapshot.chapter_info.chapter_id,
                    settings.clone(),
                )?;
                // 重建时沿用持久化身份，保存失败也不会留下无法写回队列的新任务。
                task.task_id = task_id;
                task.state_sender.send_replace(resumed_state);
                task.downloaded_img_count
                    .store(entry.snapshot.downloaded_img_count, Ordering::Relaxed);
                task.total_img_count
                    .store(entry.snapshot.total_img_count, Ordering::Relaxed);
                task.attempts
                    .store(entry.snapshot.attempts.max(1), Ordering::Relaxed);
                *task.stage.write() = if resumed_state == DownloadTaskState::Pending {
                    TaskStage::Queued
                } else {
                    entry.snapshot.stage
                };
                Ok(task)
            })();
            match restore {
                Ok(task) => pending.push(task),
                Err(error) => {
                    let mut snapshot = entry.snapshot;
                    let message =
                        crate::types::truncate_failure_message(&format!("恢复任务失败：{error:#}"));
                    snapshot.state = DownloadTaskState::Failed;
                    snapshot.stage = TaskStage::Queued;
                    snapshot.error_message = Some(message.clone());
                    snapshot.failure = Some(TaskFailure {
                        kind: FailureKind::Business,
                        message,
                        retryable: false,
                        stage: TaskStage::Queued,
                        attempts: snapshot.attempts.max(1),
                        line: None,
                        at: crate::types::now_millis(),
                    });
                    failed.push(snapshot);
                }
            }
        }
        let entries = pending
            .iter()
            .map(|task| StoredDownload {
                snapshot: task.snapshot(),
                archive_on_completion: true,
                settings: task.settings.clone(),
            })
            .collect();
        if let Err(error) = self.queue.insert_many(entries, true) {
            let title = if allow_recovery {
                "备份已恢复，但下载状态未能完整保存，重启后可能不一致"
            } else {
                "下载状态未能完整保存，将继续尝试恢复，重启后可能不一致"
            };
            crate::download_queue::background_failure(
                Some(&self.app),
                "download-queue",
                title,
                &error,
            );
            self.app
                .state::<crate::download_queue::StartupNotices>()
                .extend([format!("{title}：{error:#}")]);
        }
        for snapshot in self.queue.update_many(failed) {
            if let Some(stored) = self.queue.entry(snapshot.chapter_info.chapter_id) {
                let _ =
                    DownloadTaskEvent::Create(snapshot.for_display(&stored.settings.download_dir))
                        .emit(&self.app);
            }
        }
        if !deferred_comics.is_empty() {
            self.app
                .state::<crate::download_queue::StartupNotices>()
                .extend([format!(
                    "{}本漫画正在整理CBZ，相关下载已延后，整理结束后自动恢复",
                    deferred_comics.len()
                )]);
        }
        for task in &pending {
            tasks.insert(task.chapter_info.chapter_id, task.clone());
        }
        for comic_id in recoverable_archives {
            let state = self
                .app
                .state::<crate::archive_finalize::ArchiveFinalizeState>();
            if let Some(run) =
                state.begin_with_downloads_locked(&tasks, comic_id, &settings.download_dir)
            {
                crate::archive_finalize::spawn_registered_finalize(self.app.clone(), run);
            }
        }
        drop(tasks);
        for task in pending {
            tauri::async_runtime::spawn(task.process());
        }
        Ok(())
    }

    pub(crate) fn retry_download_task(&self, chapter_id: i64, task_id: &str) -> anyhow::Result<()> {
        let root = LibraryRoot::accept(&self.app.get_config(), None)?;
        let entry = self.queue.verified_entry(chapter_id, task_id, &root.path)?;
        let result = crate::network_state::with_download_permission(|| {
            crate::network_state::download_allowed(self.app.get_config().read().download_only_wifi)
                .map_err(anyhow::Error::msg)?;
            self.create_download_tasks_locked(
                (*entry.snapshot.comic).clone(),
                &[chapter_id],
                &root,
                None,
                Some(task_id),
            )
        })?;
        result.require_one()
    }

    pub(crate) fn create_download_tasks_with_intent(
        &self,
        comic: Comic,
        chapter_ids: &[i64],
        root: &LibraryRoot,
        session: Option<&crate::jm_client::SessionIdentity>,
    ) -> anyhow::Result<CreateDownloadTasksResult> {
        crate::network_state::with_download_permission(|| {
            crate::network_state::download_allowed(self.app.get_config().read().download_only_wifi)
                .map_err(anyhow::Error::msg)?;
            self.create_download_tasks_locked(comic, chapter_ids, root, session, None)
        })
    }

    fn create_download_tasks_locked(
        &self,
        comic: Comic,
        chapter_ids: &[i64],
        root: &LibraryRoot,
        session: Option<&crate::jm_client::SessionIdentity>,
        retry: Option<&str>,
    ) -> anyhow::Result<CreateDownloadTasksResult> {
        use DownloadTaskState::{Downloading, Paused, Pending};
        let mut result = CreateDownloadTasksResult::default();
        let mut tasks = self.download_tasks.write();
        // 换根也要取得任务锁，故此处验证后直到入队都不会换书库。
        root.verify(&self.app.get_config(), &write_guard())?;
        if let Some(task_id) = retry {
            let id = *chapter_ids.first().context("没有要重试的章节")?;
            let saved = self.queue.verified_entry(id, task_id, &root.path)?;
            anyhow::ensure!(
                saved.snapshot.state == DownloadTaskState::Failed,
                "仅能重试失败的任务"
            );
        }
        if let Some(state) = self
            .app
            .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
        {
            state.ensure_download_allowed(comic.id)?;
        }
        let mut pending = Vec::new();
        let settings = DownloadSettings::from(&*self.app.get_config().read());
        anyhow::ensure!(
            settings
                .download_dir
                .metadata()
                .context("无法访问下载任务的书库目录")?
                .is_dir(),
            "下载任务的书库位置不是目录"
        );
        let mut comic = comic;
        comic.apply_download_dir(&settings)?;
        let comic = Arc::new(comic);
        let mut seen = std::collections::HashSet::new();
        for &chapter_id in chapter_ids {
            if !seen.insert(chapter_id) {
                result.skipped += 1;
                continue;
            }
            if let Some(existing_task) = tasks.get(&chapter_id) {
                if matches!(
                    *existing_task.state_sender.borrow(),
                    Pending | Downloading | Paused
                ) {
                    if existing_task.settings == settings {
                        result.skipped += 1;
                    } else {
                        result.failed.push((
                            chapter_id,
                            "任务属于另一书库，请切回原目录或先取消原任务".to_owned(),
                        ));
                    }
                    continue;
                }
            }
            if self.queue.foreign_unfinished(chapter_id, &settings) {
                result.failed.push((
                    chapter_id,
                    "任务属于另一书库，请切回原目录或先取消原任务".to_owned(),
                ));
                continue;
            }
            match DownloadTask::new(
                self.app.clone(),
                comic.clone(),
                chapter_id,
                settings.clone(),
            ) {
                Ok(task) => pending.push(task),
                Err(error) => result
                    .failed
                    .push((chapter_id, format!("DownloadTask创建失败：{error:#}"))),
            }
        }
        if pending.is_empty() {
            return Ok(result);
        }
        let entries: Vec<_> = pending
            .iter()
            .map(|task| StoredDownload {
                snapshot: task.snapshot(),
                archive_on_completion: true,
                settings: task.settings.clone(),
            })
            .collect();
        // 下载任务锁先于会话锁。只在持久化提交期间阻止会话换代。
        let session_client = session.map(|identity| (self.app.get_jm_client(), identity));
        let session_guard = session_client
            .as_ref()
            .map(|(client, identity)| client.guard_current_session(identity, "下载收藏夹"))
            .transpose()?;
        if let Err(error) = self.queue.insert_many(entries, true) {
            result.failed.extend(
                pending
                    .iter()
                    .map(|task| (task.chapter_info.chapter_id, format!("{error:#}"))),
            );
            return Ok(result);
        }
        // 自动归档意图与新任务同文件提交，失败时旧任务仍在。
        for task in &pending {
            result.created += 1;
            tasks.insert(task.chapter_info.chapter_id, task.clone());
        }
        drop(session_guard);
        drop(tasks);
        for task in pending {
            tauri::async_runtime::spawn(task.process());
        }
        Ok(result)
    }

    pub fn reload_concurrency(&self) {
        let config = self.app.get_config();
        let config = config.read();
        self.chapter_sem.set_limit(config.chapter_concurrency);
        self.img_sem.set_limit(config.img_concurrency);
        self.buffer_sem
            .set_limit(buffer_limit(config.img_concurrency));
    }

    pub(crate) fn finish_task(&self, task: &DownloadTask) {
        let mut tasks = self.download_tasks.write();
        let chapter_id = task.chapter_info.chapter_id;
        if !tasks
            .get(&chapter_id)
            .is_some_and(|current| current.task_id == task.task_id)
        {
            return;
        }
        let completed = *task.state_sender.borrow() == DownloadTaskState::Completed;
        tasks.remove(&chapter_id);
        let comic_id = task.comic.id;
        let root = self.app.get_config().read().download_dir.clone();
        let same_root = task.settings.ensure_current_root(&root).is_ok();
        let intents = self
            .app
            .state::<crate::archive_intents::ArchiveIntentStore>();
        if same_root
            && (completed || has_pending_archive_work(&self.queue, &intents, comic_id, &root))
            && !has_blocking_task_for_comic(&tasks, comic_id)
        {
            if let Some(run) = self
                .app
                .state::<crate::archive_finalize::ArchiveFinalizeState>()
                .begin_with_downloads_locked(&tasks, comic_id, &root)
            {
                crate::archive_finalize::spawn_registered_finalize(self.app.clone(), run);
            }
        }
    }

    fn maybe_spawn_archive_finalize(&self, comic_ids: impl IntoIterator<Item = i64>) {
        let comic_ids: std::collections::HashSet<i64> = comic_ids.into_iter().collect();
        if comic_ids.is_empty() {
            return;
        }
        let Some(intents) = self
            .app
            .try_state::<crate::archive_intents::ArchiveIntentStore>()
        else {
            return;
        };
        let Some(finalize) = self
            .app
            .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
        else {
            return;
        };
        let tasks = self.download_tasks.read();
        let root = self.app.get_config().read().download_dir.clone();
        for comic_id in comic_ids {
            if let Some(run) = try_begin_finalize_for_comic(
                &tasks,
                &self.queue,
                &intents,
                &finalize,
                comic_id,
                &root,
            ) {
                crate::archive_finalize::spawn_registered_finalize(self.app.clone(), run);
            }
        }
    }

    pub fn pause_download_task(&self, chapter_id: i64, task_id: &str) -> anyhow::Result<()> {
        let tasks = self.download_tasks.read();
        self.queue.verified_entry(
            chapter_id,
            task_id,
            &self.app.get_config().read().download_dir,
        )?;
        let task = tasks
            .get(&chapter_id)
            .cloned()
            .ok_or_else(|| anyhow!("未找到章节ID为`{chapter_id}`的下载任务"))?;
        let paused = task.change_state(
            DownloadTaskState::Paused,
            &[DownloadTaskState::Pending, DownloadTaskState::Downloading],
        );
        drop(tasks);
        if paused {
            self.maybe_spawn_archive_finalize([task.comic.id]);
        }
        Ok(())
    }

    /// 当开启「仅 Wi-Fi 下载」且处于计费网络时，自动暂停所有排队中/下载中的任务。
    pub fn pause_active_tasks_for_metered_network(&self) -> usize {
        let tasks: Vec<_> = self.download_tasks.read().values().cloned().collect();
        let mut snapshots = Vec::new();
        let mut paused_comics = std::collections::HashSet::new();
        for task in &tasks {
            if let Some(snapshot) = task.pause_for_metered_network() {
                paused_comics.insert(snapshot.comic.id);
                snapshots.push(snapshot);
            }
        }
        let count = snapshots.len();
        let updated = self.queue.update_many(snapshots);
        for snapshot in updated {
            DownloadTask::emit_update_event(&self.app, snapshot);
        }
        self.maybe_spawn_archive_finalize(paused_comics);
        count
    }

    pub fn resume_download_task(&self, chapter_id: i64, task_id: &str) -> anyhow::Result<()> {
        crate::network_state::with_download_permission(|| {
            crate::network_state::download_allowed(self.app.get_config().read().download_only_wifi)
                .map_err(anyhow::Error::msg)?;
            let mut tasks = self.download_tasks.write();
            let settings = DownloadSettings::from(&*self.app.get_config().read());
            let saved = self
                .queue
                .verified_entry(chapter_id, task_id, &settings.download_dir)?;
            if let Some(task) = tasks.get(&chapter_id) {
                task.settings.ensure_current_root(&settings.download_dir)?;
                if let Some(state) = self
                    .app
                    .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
                {
                    state.ensure_download_allowed(task.comic.id)?;
                }
                task.change_state(DownloadTaskState::Pending, &[DownloadTaskState::Paused]);
                return Ok(());
            }
            // 维护操作可能卸载已暂停的内存任务，使用原来的持久化身份重建。
            if saved.snapshot.state == DownloadTaskState::Paused {
                let entry = saved;
                if let Some(state) = self
                    .app
                    .try_state::<crate::archive_finalize::ArchiveFinalizeState>()
                {
                    state.ensure_download_allowed(entry.snapshot.comic.id)?;
                }
                let task_id =
                    uuid::Uuid::parse_str(&entry.snapshot.task_id).context("下载任务标识无效")?;
                let mut book = (*entry.snapshot.comic).clone();
                book.apply_download_dir(&settings)?;
                let mut task =
                    DownloadTask::new(self.app.clone(), Arc::new(book), chapter_id, settings)?;
                task.task_id = task_id;
                task.downloaded_img_count
                    .store(entry.snapshot.downloaded_img_count, Ordering::Relaxed);
                task.total_img_count
                    .store(entry.snapshot.total_img_count, Ordering::Relaxed);
                task.attempts
                    .store(entry.snapshot.attempts.max(1), Ordering::Relaxed);
                tasks.insert(chapter_id, task.clone());
                drop(tasks);
                tauri::async_runtime::spawn(task.process());
                return Ok(());
            }
            Err(anyhow!("未找到章节ID为`{chapter_id}`的下载任务"))
        })
    }

    pub fn cancel_download_task(&self, chapter_id: i64, task_id: &str) -> anyhow::Result<()> {
        // 占有任务映射直到取消栅栏和清理完成，避免新任务复用同一章节临时目录。
        let tasks = self.download_tasks.write();
        let current_root = self.app.get_config().read().download_dir.clone();
        let entry = self
            .queue
            .verified_entry(chapter_id, task_id, &current_root)?;
        if let Some(task) = tasks.get(&chapter_id) {
            Self::cancel_live_task(task, &current_root);
            anyhow::ensure!(
                *task.state_sender.borrow() == DownloadTaskState::Cancelled,
                "任务已进入提交阶段，未能取消"
            );
        } else {
            anyhow::ensure!(
                !matches!(
                    entry.snapshot.state,
                    DownloadTaskState::Completed | DownloadTaskState::Cancelled
                ),
                "任务已经结束"
            );
            self.cancel_stored_task(entry, &current_root);
        }
        Ok(())
    }

    pub(crate) fn cancel_downloads_for_removal(
        &self,
        removal: &crate::archive_finalize::RemovalFinalizeGuard<'_>,
    ) {
        let tasks = self.download_tasks.write();
        for task in tasks
            .values()
            .filter(|task| removal.matches_download(task.comic.id, &task.settings))
        {
            Self::cancel_live_task(task, removal.root());
        }
        for entry in self.queue.entries().into_iter().filter(|entry| {
            removal.matches_download(entry.snapshot.comic.id, &entry.settings)
                && !tasks.contains_key(&entry.snapshot.chapter_info.chapter_id)
        }) {
            self.cancel_stored_task(entry, removal.root());
        }
    }

    fn cancel_live_task(task: &DownloadTask, current_root: &Path) {
        task.change_state(
            DownloadTaskState::Cancelled,
            &[
                DownloadTaskState::Pending,
                DownloadTaskState::Downloading,
                DownloadTaskState::Paused,
                DownloadTaskState::Failed,
            ],
        );
        if *task.state_sender.borrow() == DownloadTaskState::Cancelled
            && task.settings.ensure_current_root(current_root).is_ok()
        {
            cleanup_temp_download_dir(&task.chapter_info, current_root);
        }
    }

    fn cancel_stored_task(&self, entry: StoredDownload, current_root: &Path) {
        let mut snapshot = entry.snapshot;
        if matches!(
            snapshot.state,
            DownloadTaskState::Completed | DownloadTaskState::Cancelled
        ) {
            return;
        }
        snapshot.state = DownloadTaskState::Cancelled;
        if let Some(snapshot) = self.queue.update(snapshot) {
            if entry.settings.ensure_current_root(current_root).is_ok() {
                cleanup_temp_download_dir(&snapshot.chapter_info, current_root);
            }
            let _ = DownloadTaskEvent::Create(snapshot.for_display(&entry.settings.download_dir))
                .emit(&self.app);
        }
    }

    #[allow(clippy::cast_precision_loss)]
    async fn emit_download_speed_loop(self) {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        let mut was_zero = true;

        loop {
            interval.tick().await;
            let byte_per_sec = self.byte_per_sec.swap(0, Ordering::Relaxed);
            if byte_per_sec == 0 {
                if was_zero {
                    continue;
                }
                was_zero = true;
            } else {
                was_zero = false;
            }
            let mega_byte_per_sec = byte_per_sec as f64 / 1024.0 / 1024.0;
            let speed = format!("{mega_byte_per_sec:.2}MB/s");
            // 发送总进度条下载速度事件
            let _ = DownloadSpeedEvent { speed }.emit(&self.app);
        }
    }
}

fn select_cancellable_active_targets(
    items: impl IntoIterator<Item = (i64, String, DownloadTaskState, bool)>,
) -> Vec<(i64, String)> {
    let mut downloading = Vec::new();
    let mut pending = Vec::new();
    for (chapter_id, task_id, state, archiving_started) in items {
        if archiving_started {
            continue;
        }
        match state {
            DownloadTaskState::Downloading => downloading.push((chapter_id, task_id)),
            DownloadTaskState::Pending => pending.push((chapter_id, task_id)),
            _ => {}
        }
    }
    downloading.sort_by_key(|(chapter_id, _)| *chapter_id);
    pending.sort_by_key(|(chapter_id, _)| *chapter_id);
    downloading.extend(pending);
    downloading
}

const TEMP_DOWNLOAD_DIR_PREFIX: &str = ".downloading-";

fn parse_downloading_dir_chapter_id(dir_name: &str) -> Option<i64> {
    let rest = dir_name.strip_prefix(TEMP_DOWNLOAD_DIR_PREFIX)?;
    let (title_part, id_part) = rest.rsplit_once('-')?;
    if title_part.is_empty() {
        return None;
    }
    id_part.parse::<i64>().ok()
}

#[derive(Default)]
pub(crate) struct ProtectedTempDownloads {
    /// 未终结章节 ID -> 已知的在盘临时目录集合（为空集合时无条件保护该章节名下的所有 `.downloading-*-<id>`）。
    by_chapter: HashMap<i64, HashSet<PathBuf>>,
}

impl ProtectedTempDownloads {
    fn collect(entries: &[StoredDownload], live_tasks: &HashMap<i64, DownloadTask>) -> Self {
        let mut protected = Self::default();
        for entry in entries {
            if matches!(
                entry.snapshot.state,
                DownloadTaskState::Completed | DownloadTaskState::Cancelled
            ) {
                continue;
            }
            let chapter_id = entry.snapshot.chapter_info.chapter_id;
            let expected = expected_temp_dir_for_entry(entry);
            protected.record(chapter_id, expected);
        }
        for (&chapter_id, task) in live_tasks {
            if matches!(
                *task.state_sender.borrow(),
                DownloadTaskState::Completed | DownloadTaskState::Cancelled
            ) {
                continue;
            }
            protected.record(chapter_id, task.chapter_info.get_temp_download_dir().ok());
        }
        protected
    }

    fn record(&mut self, chapter_id: i64, expected_dir: Option<PathBuf>) {
        let dirs = self.by_chapter.entry(chapter_id).or_default();
        if let Some(dir) = expected_dir {
            if let Ok(canonical) = std::fs::canonicalize(&dir) {
                dirs.insert(canonical);
            }
        }
    }

    fn is_protected(&self, chapter_id: i64, candidate_dir: &Path) -> bool {
        let Some(known_existing_dirs) = self.by_chapter.get(&chapter_id) else {
            return false;
        };
        if known_existing_dirs.is_empty() {
            // 尚未在目标位置建立新目录（或旧格式未携带具体路径）时保守保护该章节全部续传目录。
            return true;
        }
        let canonical =
            std::fs::canonicalize(candidate_dir).unwrap_or_else(|_| candidate_dir.to_path_buf());
        known_existing_dirs.contains(&canonical)
    }
}

fn expected_temp_dir_for_entry(entry: &StoredDownload) -> Option<PathBuf> {
    if let Ok(dir) = entry.snapshot.chapter_info.get_temp_download_dir() {
        return Some(dir);
    }
    let mut chapter = (*entry.snapshot.chapter_info).clone();
    chapter.chapter_download_dir = Some(entry.settings.download_dir.join(
        crate::comic_scanner::storage_cbz_filename(
            &entry.snapshot.comic.name,
            entry.snapshot.comic.id,
            chapter.chapter_id,
        ),
    ));
    chapter.get_temp_download_dir().ok()
}

fn collect_orphan_temp_download_dirs(
    root: &Path,
    protected: &ProtectedTempDownloads,
) -> Vec<PathBuf> {
    if !root.is_dir() {
        return Vec::new();
    }
    let Ok(canonical_root) = std::fs::canonicalize(root) else {
        return Vec::new();
    };
    let mut orphans = Vec::new();
    let mut iter = walkdir::WalkDir::new(&canonical_root)
        .follow_links(false)
        .min_depth(1)
        .max_depth(2)
        .into_iter();
    while let Some(entry) = iter.next() {
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if name == "logs" || name.contains(".trash-") {
            iter.skip_current_dir();
            continue;
        }
        if name.starts_with(TEMP_DOWNLOAD_DIR_PREFIX) {
            iter.skip_current_dir();
            let Some(chapter_id) = parse_downloading_dir_chapter_id(&name) else {
                continue;
            };
            let path = entry.path().to_path_buf();
            if !protected.is_protected(chapter_id, &path) {
                orphans.push(path);
            }
        }
    }
    orphans
}

fn sum_temp_dir_bytes(dir: &Path) -> u64 {
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok())
        .map(|meta| meta.len())
        .sum()
}

pub(crate) fn has_tasks_blocking_root_change(tasks: &HashMap<i64, DownloadTask>) -> bool {
    tasks.values().any(|task| {
        is_task_state_blocking_finalize(
            *task.state_sender.borrow(),
            task.archiving_started.load(Ordering::Acquire),
        )
    })
}

fn is_task_state_blocking_finalize(state: DownloadTaskState, archiving_started: bool) -> bool {
    matches!(
        state,
        DownloadTaskState::Pending | DownloadTaskState::Downloading
    ) || (state == DownloadTaskState::Paused && archiving_started)
}

fn has_blocking_task_for_comic(tasks: &HashMap<i64, DownloadTask>, comic_id: i64) -> bool {
    tasks.values().any(|task| {
        task.comic.id == comic_id
            && is_task_state_blocking_finalize(
                *task.state_sender.borrow(),
                task.archiving_started.load(Ordering::Acquire),
            )
    })
}

fn has_pending_archive_work(
    queue: &DownloadQueue,
    intents: &crate::archive_intents::ArchiveIntentStore,
    comic_id: i64,
    root: &Path,
) -> bool {
    queue.has_pending_auto_archive(comic_id, root) || intents.has_independent_work(comic_id, root)
}

fn try_begin_finalize_for_comic(
    tasks: &HashMap<i64, DownloadTask>,
    queue: &DownloadQueue,
    intents: &crate::archive_intents::ArchiveIntentStore,
    finalize: &crate::archive_finalize::ArchiveFinalizeState,
    comic_id: i64,
    root: &Path,
) -> Option<crate::archive_finalize::ArchiveRun> {
    if has_blocking_task_for_comic(tasks, comic_id)
        || !has_pending_archive_work(queue, intents, comic_id, root)
    {
        return None;
    }
    finalize.begin_with_downloads_locked(tasks, comic_id, root)
}

#[cfg(test)]
mod regression_tests {
    use super::download_task::TaskFileWrites;
    use super::image_download::{
        release_inactive_image_permit, save_img, verified_file, NetworkRequestState,
    };
    use super::scramble::stitch_img;
    use super::*;
    use crate::atomic_fs;
    use crate::download_scheduler::DownloadLimiter;
    use crate::types::{ChapterInfo, Comic};
    use bytes::Bytes;
    use image::{ImageFormat, RgbImage};
    use std::io::Cursor;
    use std::path::{Path, PathBuf};
    use tokio::sync::watch;

    #[test]
    fn buffer_limit_allows_overlap_but_bounds_per_chapters() {
        assert_eq!(buffer_limit(1), 2);
        assert_eq!(buffer_limit(8), 16);
        assert_eq!(buffer_limit(0), 2);
    }

    #[tokio::test]
    async fn coalesced_pause_resume_releases_image_slot_for_other_chapter() {
        let chapters = DownloadLimiter::new(1);
        let images = DownloadLimiter::new(1);
        let first_chapter = chapters.acquire().await;
        let mut image_request = NetworkRequestState {
            buffer_permit: None,
            permit: Some(images.acquire().await),
            in_request: false,
        };
        let (state, receiver) = watch::channel(DownloadTaskState::Downloading);

        state.send_replace(DownloadTaskState::Paused);
        drop(first_chapter);
        let second_chapter = chapters.acquire().await;
        // 图片任务尚未被调度，直接观察到 Pending，跳过了 Paused。
        state.send_replace(DownloadTaskState::Pending);
        release_inactive_image_permit(*receiver.borrow(), &mut image_request);

        let second_image = tokio::time::timeout(Duration::from_secs(1), images.acquire())
            .await
            .expect("排队章节不能占住图片名额");
        drop(second_image);
        drop(second_chapter);
        let _resumed = tokio::time::timeout(Duration::from_secs(1), chapters.acquire())
            .await
            .expect("恢复的章节可以继续执行");
    }

    #[test]
    fn cancelled_worker_cannot_overwrite_retry_or_recreate_old_format() {
        let root = std::env::temp_dir().join(format!("jm-cancel-{}", uuid::Uuid::new_v4()));
        let old_writes = Arc::new(TaskFileWrites::default());
        let worker_writes = old_writes.clone();
        let worker_root = root.clone();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            wait.recv().unwrap();
            worker_writes.run(|| atomic_fs::write(&worker_root.join("0001.png"), b"old"))
        });
        old_writes.cancel();
        let retry = TaskFileWrites::default();
        retry
            .run(|| atomic_fs::write(&root.join("0001.jpg"), b"new"))
            .unwrap();
        release.send(()).unwrap();
        assert!(worker.join().unwrap().is_err());
        assert!(!root.join("0001.png").exists());
        assert_eq!(std::fs::read(root.join("0001.jpg")).unwrap(), b"new");
        assert!(old_writes
            .run(|| atomic_fs::write(&root.join("0001.jpg"), b"old"))
            .is_err());
        assert_eq!(std::fs::read(root.join("0001.jpg")).unwrap(), b"new");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancel_waits_for_an_in_progress_commit_and_blocks_later_commits() {
        let writes = Arc::new(TaskFileWrites::default());
        let worker_writes = writes.clone();
        let (entered, started) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            worker_writes.run(|| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
        });
        started.recv().unwrap();
        assert!(writes.cancelled.try_lock().is_none());
        let cancelling_writes = writes.clone();
        let (cancel_started, cancelling) = std::sync::mpsc::channel();
        let canceller = std::thread::spawn(move || {
            cancel_started.send(()).unwrap();
            cancelling_writes.cancel();
        });
        cancelling.recv().unwrap();
        release.send(()).unwrap();
        writer.join().unwrap().unwrap();
        canceller.join().unwrap();
        assert!(writes.run(|| Ok(())).is_err());
    }

    #[tokio::test]
    async fn rayon_image_save_checks_cancellation_before_committing() {
        let root = std::env::temp_dir().join(format!("jm-encode-{}", uuid::Uuid::new_v4()));
        let path = root.join("0001.png");
        let mut source = Cursor::new(Vec::new());
        RgbImage::new(2, 2)
            .write_to(&mut source, ImageFormat::Png)
            .unwrap();
        let writes = Arc::new(TaskFileWrites::default());
        writes.cancel();
        let source = Bytes::from(source.into_inner());
        let result = save_img(
            &path,
            0,
            source.clone(),
            ImageFormat::Png,
            writes,
            None,
            None,
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("保存图片"));
        assert!(!root.exists());
        save_img(
            &path,
            0,
            source,
            ImageFormat::Png,
            Arc::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert!(verified_file(&path).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flat_layout_is_applied_and_missing_chapters_are_rejected() {
        let settings = DownloadSettings {
            download_dir: PathBuf::from("downloads"),
        };
        // 没有章节信息时拒绝更新，避免写入一个指向空目录的库路径
        let mut empty = Comic::default();
        assert!(empty.apply_download_dir(&settings).is_err());
        assert!(empty.comic_download_dir.is_none());

        // 固定平铺布局：书库目录 + 本子名 [JM本子号-章节号].cbz
        let mut comic = Comic {
            id: 42,
            name: "测试本子".into(),
            chapter_infos: vec![ChapterInfo {
                chapter_id: 1,
                chapter_title: "第一章".into(),
                order: 1,
                is_downloaded: None,
                chapter_download_dir: None,
            }],
            ..Comic::default()
        };
        comic.apply_download_dir(&settings).unwrap();
        assert_eq!(
            comic.comic_download_dir.as_deref(),
            Some(Path::new("downloads"))
        );
        let chapter_dir = comic.chapter_infos[0]
            .chapter_download_dir
            .as_ref()
            .unwrap();
        assert_eq!(chapter_dir.parent(), Some(Path::new("downloads")));
        assert_eq!(
            chapter_dir.file_name().and_then(|name| name.to_str()),
            Some("测试本子 [JM42-1].cbz")
        );
    }

    #[test]
    fn stitch_img_produces_identical_output_to_reference() {
        fn reference_stitch(src: &image::RgbImage, block_num: u32) -> image::RgbImage {
            let (width, height) = src.dimensions();
            let mut stitched = image::ImageBuffer::new(width, height);
            let remainder_height = height % block_num;
            for i in 0..block_num {
                let mut block_height = height / block_num;
                let src_img_y_start = height - (block_height * (i + 1)) - remainder_height;
                let mut dst_img_y_start = block_height * i;
                if i == 0 {
                    block_height += remainder_height;
                } else {
                    dst_img_y_start += remainder_height;
                }
                for y in 0..block_height {
                    let src_y = src_img_y_start + y;
                    let dst_y = dst_img_y_start + y;
                    for x in 0..width {
                        stitched.put_pixel(x, dst_y, *src.get_pixel(x, src_y));
                    }
                }
            }
            stitched
        }

        let width = 37u32;
        let height = 53u32;
        let mut test_img = image::RgbImage::new(width, height);
        for y in 0..height {
            for x in 0..width {
                test_img.put_pixel(
                    x,
                    y,
                    image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8]),
                );
            }
        }

        for blocks in [1, 2, 3, 5, 8, 10] {
            let mut img_copy = test_img.clone();
            let optimized = stitch_img(&mut img_copy, blocks);
            let reference = reference_stitch(&test_img, blocks);
            assert_eq!(
                optimized.as_raw(),
                reference.as_raw(),
                "mismatch for block_num={blocks}"
            );
        }

        // 边界条件测试
        let mut img_copy = test_img.clone();
        assert_eq!(stitch_img(&mut img_copy, 0).as_raw(), test_img.as_raw());
        assert_eq!(stitch_img(&mut img_copy, 999).as_raw(), test_img.as_raw());
    }

    #[test]
    fn pending_auto_archive_triggers_finalize_after_sibling_fails_cancels_or_pauses() {
        let root = std::env::temp_dir().join(format!("jm-mgr-arch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let lib_root = root.join("library");
        std::fs::create_dir_all(&lib_root).unwrap();

        let queue = DownloadQueue::load(root.join("download-queue.json")).unwrap();
        let intents =
            crate::archive_intents::ArchiveIntentStore::load(root.join("archive-intents.json"))
                .unwrap();
        let tasks = HashMap::new();

        let comic = Arc::new(Comic {
            id: 55,
            name: "测试本".into(),
            ..Comic::default()
        });
        let make_entry =
            |chapter_id: i64, state: DownloadTaskState, stage: TaskStage| StoredDownload {
                archive_on_completion: true,
                settings: DownloadSettings {
                    download_dir: lib_root.clone(),
                },
                snapshot: crate::download_queue::DownloadTaskSnapshot {
                    task_id: uuid::Uuid::new_v4().to_string(),
                    revision: 0,
                    state,
                    comic: comic.clone(),
                    chapter_info: Box::new(ChapterInfo {
                        chapter_id,
                        chapter_title: format!("第{chapter_id}话"),
                        order: chapter_id,
                        is_downloaded: None,
                        chapter_download_dir: None,
                    }),
                    downloaded_img_count: 1,
                    total_img_count: 1,
                    error_message: None,
                    stage,
                    failure: None,
                    attempts: 0,
                    image_failures: Vec::new(),
                },
            };

        // 仅存在未完成/失败/取消/暂停章节且无已完成章节时，不触发整理。
        queue
            .insert(make_entry(
                2,
                DownloadTaskState::Failed,
                TaskStage::Downloading,
            ))
            .unwrap();
        let finalize = crate::archive_finalize::ArchiveFinalizeState::default();
        assert!(
            try_begin_finalize_for_comic(&tasks, &queue, &intents, &finalize, 55, &lib_root)
                .is_none()
        );

        // 第一章 Completed + Done，第二章分别为 Failed / Cancelled / Paused 后均能判定待归档并触发整理。
        let completed = make_entry(1, DownloadTaskState::Completed, TaskStage::Done);
        for sibling_state in [
            DownloadTaskState::Failed,
            DownloadTaskState::Cancelled,
            DownloadTaskState::Paused,
        ] {
            let sibling = make_entry(2, sibling_state, TaskStage::Downloading);
            queue
                .replace_entries(vec![completed.clone(), sibling])
                .unwrap();
            let finalize = crate::archive_finalize::ArchiveFinalizeState::default();
            assert!(has_pending_archive_work(&queue, &intents, 55, &lib_root));
            assert!(
                try_begin_finalize_for_comic(&tasks, &queue, &intents, &finalize, 55, &lib_root)
                    .is_some(),
                "expected finalize trigger when sibling is {sibling_state:?}"
            );
            assert!(finalize.is_any_running());
        }

        // Paused 但仍在 Archiving 阶段时延后触发，待 finish_task 收敛；普通 Paused 不阻塞。
        assert!(is_task_state_blocking_finalize(
            DownloadTaskState::Paused,
            true
        ));
        assert!(!is_task_state_blocking_finalize(
            DownloadTaskState::Paused,
            false
        ));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellable_target_selection_skips_archiving_and_prioritizes_downloading() {
        let targets = select_cancellable_active_targets([
            (10, "t10".to_string(), DownloadTaskState::Downloading, true),
            (30, "t30".to_string(), DownloadTaskState::Pending, false),
            (20, "t20".to_string(), DownloadTaskState::Downloading, false),
            (15, "t15".to_string(), DownloadTaskState::Paused, false),
            (25, "t25".to_string(), DownloadTaskState::Pending, true),
        ]);
        assert_eq!(
            targets,
            vec![(20, "t20".to_string()), (30, "t30".to_string())]
        );
    }

    #[test]
    fn orphan_temp_download_scanner_preserves_paused_and_failed_tasks_and_detects_orphans() {
        let root = std::env::temp_dir().join(format!("jm-orphan-dl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let comic = Arc::new(Comic {
            id: 88,
            name: "测试漫画".into(),
            ..Comic::default()
        });
        let make = |chapter_id: i64, title: &str, state: DownloadTaskState| StoredDownload {
            archive_on_completion: true,
            settings: DownloadSettings {
                download_dir: root.clone(),
            },
            snapshot: crate::download_queue::DownloadTaskSnapshot {
                task_id: uuid::Uuid::new_v4().to_string(),
                revision: 1,
                state,
                comic: comic.clone(),
                chapter_info: Box::new(ChapterInfo {
                    chapter_id,
                    chapter_title: title.into(),
                    order: chapter_id,
                    is_downloaded: None,
                    chapter_download_dir: Some(
                        root.join(format!("测试漫画 [JM88-{chapter_id}].cbz")),
                    ),
                }),
                downloaded_img_count: 1,
                total_img_count: 5,
                error_message: None,
                stage: TaskStage::Downloading,
                failure: None,
                attempts: 1,
                image_failures: Vec::new(),
            },
        };
        let paused_entry = make(101, "第1话", DownloadTaskState::Paused);
        let failed_entry = make(102, "第2话", DownloadTaskState::Failed);
        let completed_entry = make(103, "第3话", DownloadTaskState::Completed);

        let paused_dir = paused_entry
            .snapshot
            .chapter_info
            .get_temp_download_dir()
            .unwrap();
        let failed_dir = failed_entry
            .snapshot
            .chapter_info
            .get_temp_download_dir()
            .unwrap();
        let stale_renamed_dir = root.join(".downloading-旧漫画名 [JM88-101].cbz-101");
        let completed_orphan = completed_entry
            .snapshot
            .chapter_info
            .get_temp_download_dir()
            .unwrap();
        let unreferenced_orphan = root.join(".downloading-测试漫画 [JM88-104].cbz-104");
        for dir in [
            &paused_dir,
            &failed_dir,
            &stale_renamed_dir,
            &completed_orphan,
            &unreferenced_orphan,
        ] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("0001.jpg"), b"cached").unwrap();
        }

        let entries = vec![paused_entry, failed_entry, completed_entry];
        let protected = ProtectedTempDownloads::collect(&entries, &HashMap::new());
        let orphans = collect_orphan_temp_download_dirs(&root, &protected);

        let canonical_paused = std::fs::canonicalize(&paused_dir).unwrap();
        let canonical_failed = std::fs::canonicalize(&failed_dir).unwrap();
        assert!(!orphans.contains(&canonical_paused));
        assert!(!orphans.contains(&canonical_failed));
        assert!(orphans.contains(&std::fs::canonicalize(&stale_renamed_dir).unwrap()));
        assert!(orphans.contains(&std::fs::canonicalize(&completed_orphan).unwrap()));
        assert!(orphans.contains(&std::fs::canonicalize(&unreferenced_orphan).unwrap()));

        std::fs::remove_dir_all(root).unwrap();
    }
}

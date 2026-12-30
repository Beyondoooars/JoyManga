use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{ensure, Context};
use indexmap::IndexMap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Default)]
pub(crate) struct StartupNotices {
    messages: Mutex<Vec<String>>,
}

impl StartupNotices {
    pub fn extend(&self, messages: impl IntoIterator<Item = String>) {
        self.messages.lock().extend(messages);
    }

    pub fn messages(&self) -> Vec<String> {
        self.messages.lock().clone()
    }
}

pub fn background_failure(
    app: Option<&tauri::AppHandle>,
    domain: &'static str,
    title: &'static str,
    error: &anyhow::Error,
) {
    state_recovery::background_failure(app, domain, title, error);
}

use crate::{
    atomic_fs,
    config::Config,
    download_manager::DownloadTaskState,
    state_recovery,
    types::{ChapterInfo, Comic, FailureCount, TaskFailure, TaskStage},
};

pub const QUEUE_FORMAT_VERSION: u32 = 2;
const MAX_FINISHED_HISTORY: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DownloadTaskSnapshot<C = Arc<Comic>> {
    pub task_id: String,
    pub revision: u64,
    pub state: DownloadTaskState,
    pub comic: C,
    pub chapter_info: Box<ChapterInfo>,
    pub downloaded_img_count: u32,
    pub total_img_count: u32,
    pub error_message: Option<String>,
    /// 当前步骤；旧队列没有该字段时按 `Queued` 处理。
    #[serde(default)]
    pub stage: TaskStage,
    /// 首次失败详情；成功/重试后的新任务会重新置空。
    #[serde(default)]
    pub failure: Option<TaskFailure>,
    /// 已发生的尝试次数（图片重试、恢复尝试）。
    #[serde(default)]
    pub attempts: u32,
    /// 按类型聚合的图片失败数，仅在任务失败或阶段切换时落盘。
    #[serde(default)]
    pub image_failures: Vec<FailureCount>,
}

/// WebView 只需要显示信息。完整章节目录留在队列中供恢复和重试复用。
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TransferComic {
    pub id: i64,
    pub name: String,
    pub comic_download_dir: PathBuf,
}

pub type TransferSnapshot = DownloadTaskSnapshot<TransferComic>;

impl DownloadTaskSnapshot {
    pub(crate) fn for_display(self, root: &Path) -> TransferSnapshot {
        self.map_comic(|c| TransferComic {
            id: c.id,
            name: c.name.clone(),
            comic_download_dir: root.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadSettings {
    pub download_dir: PathBuf,
}

impl From<&Config> for DownloadSettings {
    fn from(config: &Config) -> Self {
        Self {
            download_dir: config.download_dir.clone(),
        }
    }
}

impl DownloadSettings {
    pub(crate) fn ensure_current_root(&self, current: &std::path::Path) -> anyhow::Result<()> {
        ensure!(
            self.download_dir == current,
            "下载目录已改变，请恢复原配置后重试，或按当前配置重新下载"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredDownload<C = Arc<Comic>> {
    pub snapshot: DownloadTaskSnapshot<C>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archive_on_completion: bool,
    pub settings: DownloadSettings,
}

impl StoredDownload {
    pub fn resumed_state(&self, settings: &DownloadSettings) -> anyhow::Result<DownloadTaskState> {
        self.settings.ensure_current_root(&settings.download_dir)?;
        Ok(match self.snapshot.state {
            DownloadTaskState::Downloading => DownloadTaskState::Pending,
            state => state,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct QueueFile {
    version: u32,
    tasks: Vec<StoredDownload>,
}

impl QueueFile {
    fn restorable_entries(self) -> anyhow::Result<Vec<StoredDownload>> {
        ensure!(self.version == 1, "下载队列版本 {} 不受支持", self.version);
        validate_entries(self.tasks)
    }
}

fn validate_entries(tasks: Vec<StoredDownload>) -> anyhow::Result<Vec<StoredDownload>> {
    let mut ids = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for entry in tasks {
        let entry = normalize_restored_entry(entry);
        if should_persist(&entry.snapshot) {
            ensure!(
                ids.insert(entry.snapshot.chapter_info.chapter_id),
                "下载队列包含重复的章节任务"
            );
            entries.push(entry);
        }
    }
    Ok(entries)
}

mod format;
use format::{build_queue_file, CompactQueue, QueueDocument};

fn parse_queue(bytes: &[u8]) -> anyhow::Result<Vec<StoredDownload>> {
    serde_json::from_slice::<QueueDocument>(bytes)?.entries()
}

fn active_queue_path(path: &Path) -> PathBuf {
    state_recovery::active_path_with(path, "download-queue", |bytes| parse_queue(bytes).is_ok())
}

/// 原生服务在 WebView 暂停时无法收到前端的批次结果。只追踪本次运行中实际
/// 入队或恢复的章节，历史完成记录不能作为本轮成功的依据。
#[derive(Default)]
struct DownloadBatch {
    active: std::collections::HashSet<i64>,
    all_succeeded: bool,
}

impl DownloadBatch {
    fn observe(&mut self, snapshot: &DownloadTaskSnapshot) {
        let id = snapshot.chapter_info.chapter_id;
        if matches!(
            snapshot.state,
            DownloadTaskState::Pending | DownloadTaskState::Downloading
        ) {
            if self.active.is_empty() {
                self.all_succeeded = true;
            }
            self.active.insert(id);
        } else if self.active.remove(&id) {
            self.all_succeeded &=
                snapshot.state == DownloadTaskState::Completed && snapshot.stage == TaskStage::Done;
        }
    }
}

#[derive(Default)]
struct QueueState {
    batch: DownloadBatch,
    revision: u64,
    entries: IndexMap<i64, StoredDownload>,
    mutation_seq: u64,
    persisted_seq: u64,
    dirty: bool,
}

pub struct DownloadQueue {
    path: PathBuf,
    app: Option<tauri::AppHandle>,
    state: Mutex<QueueState>,
    // 严格锁序：persist_lock → state；序列化所有磁盘读写而不阻塞内存状态查询。
    persist_lock: Mutex<()>,
    #[cfg(test)]
    save_count: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    on_write: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn should_restore(state: DownloadTaskState) -> bool {
    !matches!(
        state,
        DownloadTaskState::Completed | DownloadTaskState::Cancelled
    )
}

fn compact_finished(mut entry: StoredDownload) -> StoredDownload {
    if entry.snapshot.state == DownloadTaskState::Completed
        && entry.snapshot.stage == TaskStage::Done
    {
        entry.snapshot.chapter_info.chapter_download_dir = None;
        // 完成历史只需要漫画身份、显示名称、所在位置和当前章节。
        // 保留目录供完成列表“打开所在位置”使用，其他网络元数据不必反复写盘。
        let comic = &entry.snapshot.comic;
        entry.snapshot.comic = Arc::new(crate::types::Comic {
            id: comic.id,
            name: comic.name.clone(),
            chapter_infos: vec![(*entry.snapshot.chapter_info).clone()],
            is_downloaded: Some(true),
            comic_download_dir: comic.comic_download_dir.clone(),
            ..crate::types::Comic::default()
        });
    }
    entry
}

fn should_persist(snapshot: &DownloadTaskSnapshot) -> bool {
    should_restore(snapshot.state)
        || (snapshot.state == DownloadTaskState::Completed && snapshot.stage == TaskStage::Done)
}

/// 只有已经开始的任务能凭 Done 认回已提交 CBZ；取消/失败不被改写成完成。
fn normalize_restored_entry(mut entry: StoredDownload) -> StoredDownload {
    if entry.snapshot.stage == TaskStage::Done
        && matches!(
            entry.snapshot.state,
            DownloadTaskState::Pending | DownloadTaskState::Downloading | DownloadTaskState::Paused
        )
    {
        entry.snapshot.state = DownloadTaskState::Completed;
        entry.snapshot.error_message = None;
        entry.snapshot.failure = None;
    }
    entry
}

pub(crate) fn queue_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("download-queue.json")
}

pub(crate) fn restore_queue_file(
    config_path: &Path,
    value: Option<&serde_json::Value>,
) -> anyhow::Result<PathBuf> {
    let path = active_queue_path(&queue_path(config_path));
    state_recovery::restore_file(&path, "download-queue", value)?;
    Ok(path)
}

impl DownloadQueue {
    pub fn parse_backup_entries(
        value: Option<&serde_json::Value>,
        backup_version: u32,
    ) -> anyhow::Result<Vec<StoredDownload>> {
        let Some(value) = value.filter(|value| !value.is_null()) else {
            ensure!(backup_version == 1, "备份缺少下载队列");
            return Ok(Vec::new());
        };
        serde_json::from_value::<QueueDocument>(value.clone())
            .context("解析备份下载队列失败")?
            .entries()
    }

    /// 先完整写入候选队列，再替换内存状态，写入失败时保留原队列。
    pub fn replace_entries(&self, entries: Vec<StoredDownload>) -> anyhow::Result<()> {
        let _persist = self.persist_lock.lock();
        let mut candidate_revision = self.state.lock().revision;
        let mut candidate_entries = IndexMap::with_capacity(entries.len());
        for mut entry in entries {
            candidate_revision += 1;
            entry.snapshot.revision = candidate_revision;
            candidate_entries.insert(entry.snapshot.chapter_info.chapter_id, entry);
        }
        let file = build_queue_file(&candidate_entries);
        self.write_queue_file(&file)?;
        let mut state = self.state.lock();
        state.revision = candidate_revision;
        state.entries = candidate_entries;
        state.batch = DownloadBatch::default();
        state.mutation_seq += 1;
        state.persisted_seq = state.mutation_seq;
        state.dirty = false;
        Ok(())
    }

    #[cfg(test)]
    pub fn load(path: PathBuf) -> anyhow::Result<Self> {
        Self::load_for_app(path, None).map(|(queue, _)| queue)
    }

    pub fn load_for_app(
        path: PathBuf,
        app: Option<tauri::AppHandle>,
    ) -> anyhow::Result<(Self, Vec<String>)> {
        let mut notices = Vec::new();
        let mut path = active_queue_path(&path);
        if let Some(notice) = state_recovery::recover_file_backup(&path)? {
            notices.push(notice);
        }
        let mut state = QueueState::default();
        if path.exists() {
            match std::fs::read(&path) {
                Ok(bytes) => match parse_queue(&bytes) {
                    Ok(entries) => {
                        for mut entry in entries {
                            state.revision += 1;
                            entry.snapshot.revision = state.revision;
                            state
                                .entries
                                .insert(entry.snapshot.chapter_info.chapter_id, entry);
                        }
                    }
                    Err(error) => {
                        let (active, notice) = state_recovery::preserve_or_use_fallback(
                            &path,
                            "download-queue",
                            &format!("下载队列损坏，本次未载入：{error}"),
                        );
                        path = active;
                        notices.push(notice);
                    }
                },
                Err(error) => {
                    // 无法读取时不假定目录可写；独立运行文件避免覆盖可能仍存在的原件。
                    path = path.with_file_name(".download-queue.runtime.json");
                    let message = format!("下载队列读取失败，本次使用独立运行文件：{error}");
                    tracing::error!(error = %error, "读取下载队列失败");
                    notices.push(message);
                }
            }
        }
        Ok((
            Self {
                path,
                app,
                state: Mutex::new(state),
                persist_lock: Mutex::new(()),
                #[cfg(test)]
                save_count: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(test)]
                on_write: Mutex::new(None),
            },
            notices,
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn foreign_unfinished(&self, chapter_id: i64, settings: &DownloadSettings) -> bool {
        self.state
            .lock()
            .entries
            .get(&chapter_id)
            .is_some_and(|entry| {
                entry.settings != *settings && should_restore(entry.snapshot.state)
            })
    }

    pub(crate) fn entry(&self, chapter_id: i64) -> Option<StoredDownload> {
        self.state.lock().entries.get(&chapter_id).cloned()
    }

    pub(crate) fn verified_entry(
        &self,
        chapter_id: i64,
        task_id: &str,
        root: &Path,
    ) -> anyhow::Result<StoredDownload> {
        let entry = self
            .entry(chapter_id)
            .context("下载任务已移除，请刷新队列")?;
        ensure!(
            entry.snapshot.task_id == task_id,
            "下载任务已更新，请重新选择"
        );
        entry.settings.ensure_current_root(root)?;
        Ok(entry)
    }

    #[cfg(any(test, target_os = "android"))]
    pub(crate) fn batch_completed(&self) -> bool {
        self.state
            .try_lock()
            .is_some_and(|state| state.batch.active.is_empty() && state.batch.all_succeeded)
    }

    pub fn entries(&self) -> Vec<StoredDownload> {
        self.state.lock().entries.values().cloned().collect()
    }

    /// 备份包含完成历史，使恢复后仍可按归档意图补跑。
    pub fn backup_snapshot(&self) -> serde_json::Value {
        let file = build_queue_file(&self.state.lock().entries);
        serde_json::json!(file)
    }

    /// 同一批次只落盘一次。失败时整批恢复，不留下半批任务。
    pub fn insert_many(
        &self,
        entries: Vec<StoredDownload>,
        replace_existing: bool,
    ) -> anyhow::Result<Vec<DownloadTaskSnapshot>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let _persist = self.persist_lock.lock();
        let (base_seq, base_revision, candidate_revision, candidate_entries, file, mut snapshots) = {
            let state = self.state.lock();
            let base_seq = state.mutation_seq;
            let base_revision = state.revision;
            let mut candidate_revision = state.revision;
            let mut candidate_entries = state.entries.clone();
            let mut snapshots = Vec::with_capacity(entries.len());
            for mut entry in entries.clone() {
                let id = entry.snapshot.chapter_info.chapter_id;
                if !replace_existing && candidate_entries.contains_key(&id) {
                    anyhow::bail!("章节ID为`{id}`的下载任务已存在");
                }
                candidate_revision += 1;
                entry.snapshot.revision = candidate_revision;
                snapshots.push(entry.snapshot.clone());
                candidate_entries.insert(id, entry);
            }
            trim_finished_entries(&mut candidate_entries);
            let file = build_queue_file(&candidate_entries);
            (
                base_seq,
                base_revision,
                candidate_revision,
                candidate_entries,
                file,
                snapshots,
            )
        };
        self.write_queue_file(&file)?;
        let need_follow_up_flush = {
            let mut state = self.state.lock();
            for snapshot in &snapshots {
                state.batch.observe(snapshot);
            }
            if state.mutation_seq == base_seq && state.revision == base_revision {
                state.revision = candidate_revision;
                state.entries = candidate_entries;
                state.mutation_seq += 1;
                state.persisted_seq = state.mutation_seq;
                state.dirty = false;
                false
            } else {
                let seq_unchanged = state.mutation_seq == base_seq;
                snapshots.clear();
                for mut entry in entries {
                    let id = entry.snapshot.chapter_info.chapter_id;
                    state.revision += 1;
                    entry.snapshot.revision = state.revision;
                    snapshots.push(entry.snapshot.clone());
                    state.entries.insert(id, entry);
                }
                trim_finished_entries(&mut state.entries);
                state.mutation_seq += 1;
                if seq_unchanged {
                    state.persisted_seq = state.mutation_seq;
                    state.dirty = false;
                    false
                } else {
                    state.dirty = true;
                    true
                }
            }
        };
        if need_follow_up_flush {
            self.flush_with_persist_guard();
        }
        Ok(snapshots)
    }

    pub(crate) fn has_pending_auto_archive(&self, comic_id: i64, root: &Path) -> bool {
        self.state.lock().entries.values().any(|entry| {
            entry.archive_on_completion
                && entry.settings.download_dir == root
                && entry.snapshot.comic.id == comic_id
                && entry.snapshot.state == DownloadTaskState::Completed
                && entry.snapshot.stage == TaskStage::Done
        })
    }

    /// 归档文件与清理回执已提交，只有当前书库已经完成的任务可以结算。
    pub(crate) fn settle_archived(&self, root: &Path, comic_id: i64) {
        let changed = {
            let mut state = self.state.lock();
            let mut changed = false;
            for entry in state.entries.values_mut() {
                if entry.archive_on_completion
                    && entry.settings.download_dir == root
                    && entry.snapshot.comic.id == comic_id
                    && entry.snapshot.state == DownloadTaskState::Completed
                    && entry.snapshot.stage == TaskStage::Done
                {
                    entry.archive_on_completion = false;
                    changed = true;
                }
            }
            if changed {
                state.mutation_seq += 1;
                state.dirty = true;
                self.trim_finished(&mut state);
            }
            changed
        };
        if changed {
            self.persist_dirty();
        }
    }

    /// 删除本地作品文件时同步清理队列中属于该书库与作品的已完成历史记录，防止重启后已删漫画重新出现在「传输 -> 已完成」。
    pub fn remove_completed_for_comic(&self, root: &Path, comic_id: i64) {
        let changed = {
            let mut state = self.state.lock();
            let before = state.entries.len();
            state.entries.retain(|_, entry| {
                !(entry.settings.download_dir == root
                    && entry.snapshot.comic.id == comic_id
                    && entry.snapshot.state == DownloadTaskState::Completed)
            });
            let removed = state.entries.len() != before;
            if removed {
                state.mutation_seq += 1;
                state.dirty = true;
            }
            removed
        };
        if changed {
            self.persist_dirty();
        }
    }

    #[cfg(test)]
    pub fn insert(&self, entry: StoredDownload) -> anyhow::Result<DownloadTaskSnapshot> {
        Ok(self.insert_many(vec![entry], true)?.remove(0))
    }

    fn update_locked(
        &self,
        state: &mut QueueState,
        mut snapshot: DownloadTaskSnapshot,
    ) -> Option<DownloadTaskSnapshot> {
        let entry = state.entries.get(&snapshot.chapter_info.chapter_id)?;
        // 重试会创建新的 task_id，丢弃旧任务迟到的事件。
        if entry.snapshot.task_id != snapshot.task_id {
            return None;
        }
        // 迟到的暂停、打包或重试事件不能把已完成/已取消的任务拉回运行态。
        if matches!(
            entry.snapshot.state,
            DownloadTaskState::Completed | DownloadTaskState::Cancelled
        ) && entry.snapshot.state != snapshot.state
        {
            return None;
        }
        // 已失败任务允许取消（从界面移除）或同状态更新，但不能被并发的计费暂停覆写成 Paused。
        if entry.snapshot.state == DownloadTaskState::Failed
            && !matches!(
                snapshot.state,
                DownloadTaskState::Failed | DownloadTaskState::Cancelled
            )
        {
            return None;
        }
        let persist = entry.snapshot.state != snapshot.state
            || entry.snapshot.error_message != snapshot.error_message
            || entry.snapshot.stage != snapshot.stage
            || entry.snapshot.failure != snapshot.failure
            || entry.snapshot.attempts != snapshot.attempts
            || entry.snapshot.image_failures != snapshot.image_failures;
        if entry.snapshot.state != snapshot.state {
            state.batch.observe(&snapshot);
        }
        state.revision += 1;
        snapshot.revision = state.revision;
        state
            .entries
            .get_mut(&snapshot.chapter_info.chapter_id)?
            .snapshot = snapshot.clone();
        if persist || !should_persist(&snapshot) {
            state.mutation_seq += 1;
            state.dirty = true;
        }
        Some(snapshot)
    }

    fn persist_dirty(&self) {
        let _persist = self.persist_lock.lock();
        self.flush_with_persist_guard();
    }

    fn flush_with_persist_guard(&self) {
        let (target_seq, file) = {
            let state = self.state.lock();
            if !state.dirty {
                return;
            }
            (state.mutation_seq, build_queue_file(&state.entries))
        };
        let result = self.write_queue_file(&file);
        match result {
            Ok(()) => {
                let mut state = self.state.lock();
                state.persisted_seq = state.persisted_seq.max(target_seq);
                state.dirty = state.mutation_seq > state.persisted_seq;
            }
            Err(error) => {
                let app = self.app.clone();
                background_failure(
                    app.as_ref(),
                    "download-queue",
                    "下载状态未保存，重启后可能恢复为较早状态",
                    &error,
                );
            }
        }
    }

    fn trim_finished(&self, state: &mut QueueState) {
        if trim_finished_entries(&mut state.entries) {
            state.mutation_seq += 1;
            state.dirty = true;
        }
    }

    pub fn update_many(&self, snapshots: Vec<DownloadTaskSnapshot>) -> Vec<DownloadTaskSnapshot> {
        if snapshots.is_empty() {
            return Vec::new();
        }
        let (updated, should_flush) = {
            let mut state = self.state.lock();
            let updated: Vec<_> = snapshots
                .into_iter()
                .filter_map(|snapshot| self.update_locked(&mut state, snapshot))
                .collect();
            self.trim_finished(&mut state);
            (updated, state.dirty)
        };
        if should_flush {
            self.persist_dirty();
        }
        updated
    }

    pub fn update(&self, snapshot: DownloadTaskSnapshot) -> Option<DownloadTaskSnapshot> {
        let (updated, should_flush) = {
            let mut state = self.state.lock();
            let updated = self.update_locked(&mut state, snapshot);
            self.trim_finished(&mut state);
            (updated, state.dirty)
        };
        if should_flush {
            self.persist_dirty();
        }
        updated
    }

    fn write_queue_file(&self, file: &CompactQueue) -> anyhow::Result<()> {
        #[cfg(test)]
        self.save_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        atomic_fs::write(&self.path, serde_json::to_vec_pretty(file)?)
            .context("保存下载队列失败")?;
        #[cfg(test)]
        if let Some(hook) = self.on_write.lock().take() {
            hook();
        }
        Ok(())
    }
}

fn trim_finished_entries(entries: &mut IndexMap<i64, StoredDownload>) -> bool {
    // 未完成和失败任务始终保留；限制本次运行的完成历史大小。
    let finished: Vec<_> = entries
        .iter()
        .filter(|(_, entry)| {
            !should_restore(entry.snapshot.state)
                && !(entry.archive_on_completion
                    && entry.snapshot.state == DownloadTaskState::Completed)
        })
        .map(|(id, _)| *id)
        .collect();
    let mut removed = false;
    for id in finished
        .iter()
        .take(finished.len().saturating_sub(MAX_FINISHED_HISTORY))
    {
        removed |= entries.shift_remove(id).is_some();
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, state: DownloadTaskState) -> StoredDownload {
        StoredDownload {
            archive_on_completion: false,
            snapshot: DownloadTaskSnapshot {
                task_id: uuid::Uuid::new_v4().to_string(),
                revision: 0,
                state,
                comic: Arc::default(),
                chapter_info: Box::new(ChapterInfo {
                    chapter_id: id,
                    chapter_title: "测试章节".into(),
                    order: 1,
                    is_downloaded: None,
                    chapter_download_dir: None,
                }),
                downloaded_img_count: 2,
                total_img_count: 5,
                error_message: None,
                stage: TaskStage::Queued,
                failure: None,
                attempts: 0,
                image_failures: Vec::new(),
            },
            settings: DownloadSettings {
                download_dir: PathBuf::from("downloads"),
            },
        }
    }

    #[test]
    fn native_batch_needs_confirmed_success_for_every_active_task() {
        use DownloadTaskState::{Cancelled, Completed, Downloading, Failed, Paused, Pending};
        let root = std::env::temp_dir().join(format!("jm-batch-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        assert!(!queue.batch_completed());
        for (id, terminal) in [(1, Failed), (3, Paused), (5, Cancelled), (7, Completed)] {
            let mut tasks = queue
                .insert_many(vec![entry(id, Downloading), entry(id + 1, Pending)], false)
                .unwrap();
            assert!(!queue.batch_completed());
            tasks[0].state = terminal;
            if terminal == Completed {
                tasks[0].stage = TaskStage::Done;
            }
            queue.update(tasks[0].clone()).unwrap();
            assert!(!queue.batch_completed());
            tasks[1].state = Completed;
            tasks[1].stage = TaskStage::Done;
            queue.update(tasks[1].clone()).unwrap();
            assert_eq!(queue.batch_completed(), terminal == Completed);
        }
        assert!(!DownloadQueue::load(path).unwrap().batch_completed());
        queue.replace_entries(vec![]).unwrap();
        assert!(!queue.batch_completed());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn batch_updates_persist_the_queue_only_once() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        let mut first = queue
            .insert(entry(1, DownloadTaskState::Downloading))
            .unwrap();
        let mut second = queue.insert(entry(2, DownloadTaskState::Pending)).unwrap();
        let before = queue.save_count.load(std::sync::atomic::Ordering::Relaxed);
        first.state = DownloadTaskState::Paused;
        second.state = DownloadTaskState::Paused;
        assert_eq!(queue.update_many(vec![first, second]).len(), 2);
        assert_eq!(
            queue.save_count.load(std::sync::atomic::Ordering::Relaxed),
            before + 1
        );
        assert_eq!(queue.update_many(Vec::new()).len(), 0);
        let loaded = DownloadQueue::load(path).unwrap().entries();
        assert!(loaded
            .iter()
            .all(|entry| entry.snapshot.state == DownloadTaskState::Paused));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restart_keeps_unfinished_failed_and_completed_but_drops_cancelled() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("download-queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        for (id, state) in [
            (1, DownloadTaskState::Downloading),
            (2, DownloadTaskState::Paused),
            (3, DownloadTaskState::Failed),
            (4, DownloadTaskState::Completed),
            (5, DownloadTaskState::Cancelled),
        ] {
            let mut entry = entry(id, state);
            if state == DownloadTaskState::Completed {
                entry.snapshot.stage = TaskStage::Done;
            }
            queue.insert(entry).unwrap();
        }
        let restored = DownloadQueue::load(path).unwrap().entries();
        assert_eq!(restored.len(), 4);
        assert_eq!(restored[1].snapshot.state, DownloadTaskState::Paused);
        assert_eq!(restored[2].snapshot.state, DownloadTaskState::Failed);
        assert_eq!(restored[3].snapshot.state, DownloadTaskState::Completed);
        assert_eq!(restored[3].snapshot.stage, TaskStage::Done);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_book_round_trips_large_and_mixed_root_queues() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let queue = DownloadQueue::load(root.join("queue.json")).unwrap();
        let mut tasks: Vec<_> = (1..=200)
            .map(|id| entry(id, DownloadTaskState::Paused))
            .collect();
        let comic = Arc::new(Comic {
            id: 23,
            name: "长篇".into(),
            chapter_infos: tasks
                .iter()
                .map(|e| (*e.snapshot.chapter_info).clone())
                .collect(),
            ..Comic::default()
        });
        for task in &mut tasks {
            task.snapshot.comic = comic.clone();
            task.archive_on_completion = true;
        }
        tasks.last_mut().unwrap().settings.download_dir = root.join("other");
        queue.replace_entries(tasks).unwrap();
        let mut backup = queue.backup_snapshot();
        assert_eq!(backup["books"].as_array().unwrap().len(), 2);
        assert!(serde_json::to_vec_pretty(&backup).unwrap().len() < 512 * 1024);
        let restored = DownloadQueue::parse_backup_entries(Some(&backup), 2).unwrap();
        assert_eq!(restored.len(), 200);
        let visible: Vec<_> = restored
            .iter()
            .map(|e| e.snapshot.clone().for_display(&e.settings.download_dir))
            .collect();
        assert!(serde_json::to_vec(&visible).unwrap().len() < 200 * 1024);
        assert!(serde_json::to_value(&visible[0]).unwrap()["comic"]
            .get("chapterInfos")
            .is_none());
        assert_eq!(visible[199].comic.comic_download_dir, root.join("other"));
        let first = &visible[0];
        let id = first.chapter_info.chapter_id;
        assert!(queue
            .verified_entry(id, &first.task_id, &root.join("other"))
            .is_err());
        assert!(queue
            .verified_entry(id, "earlier-task", &first.comic.comic_download_dir)
            .is_err());
        assert_eq!(
            queue
                .verified_entry(id, &first.task_id, &first.comic.comic_download_dir)
                .unwrap()
                .snapshot
                .comic
                .chapter_infos
                .len(),
            200
        );
        assert!(Arc::ptr_eq(
            &restored[0].snapshot.comic,
            &restored[198].snapshot.comic
        ));
        assert_eq!(restored[199].settings.download_dir, root.join("other"));
        assert!(restored[199].archive_on_completion);
        backup["tasks"][0]["snapshot"]["comic"] = serde_json::json!(1);
        assert!(DownloadQueue::parse_backup_entries(Some(&backup), 2).is_err());
        backup["tasks"][0]["snapshot"]["comic"] = serde_json::json!(1000);
        assert!(DownloadQueue::parse_backup_entries(Some(&backup), 2).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn auto_archive_is_committed_with_task_and_settled_only_for_its_root() {
        let root = std::env::temp_dir().join(format!("jm-admit-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        let mut completed = entry(1, DownloadTaskState::Completed);
        completed.snapshot.stage = TaskStage::Done;
        completed.archive_on_completion = true;
        let mut other = completed.clone();
        other.snapshot.chapter_info.chapter_id = 2;
        other.settings.download_dir = root.join("other");
        queue.insert_many(vec![completed, other], true).unwrap();
        queue.settle_archived(Path::new("downloads"), 0);
        let loaded = DownloadQueue::load(path).unwrap().entries();
        assert!(!loaded[0].archive_on_completion && loaded[1].archive_on_completion);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backup_snapshot_contains_restorable_tasks_and_done_history() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let queue = DownloadQueue::load(root.join("queue.json")).unwrap();
        queue.insert(entry(1, DownloadTaskState::Pending)).unwrap();
        let mut completed = entry(2, DownloadTaskState::Completed);
        completed.snapshot.stage = TaskStage::Done;
        queue.insert(completed).unwrap();
        queue
            .insert(entry(3, DownloadTaskState::Cancelled))
            .unwrap();

        let value = queue.backup_snapshot();
        assert_eq!(value["version"], 2);
        let backup = DownloadQueue::parse_backup_entries(Some(&value), 2).unwrap();
        assert_eq!(backup.len(), 2);
        assert_eq!(backup[0].snapshot.chapter_info.chapter_id, 1);
        assert_eq!(backup[1].snapshot.chapter_info.chapter_id, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restart_recovers_queue_left_between_atomic_renames() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("download-queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        let snapshot = queue.insert(entry(1, DownloadTaskState::Paused)).unwrap();
        let backup = root.join(format!(
            ".download-queue.json.backup-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::rename(&path, &backup).unwrap();
        let restored = DownloadQueue::load(path).unwrap().entries();
        assert_eq!(restored[0].snapshot.task_id, snapshot.task_id);
        assert_eq!(restored[0].snapshot.state, DownloadTaskState::Paused);
        assert!(!backup.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_retry_admission_keeps_stored_failure_on_disk_and_in_memory() {
        let root = std::env::temp_dir().join(format!("jm-retry-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let mut queue = DownloadQueue::load(path.clone()).unwrap();
        let mut old = entry(1, DownloadTaskState::Failed);
        old.snapshot.error_message = Some("original".into());
        let original = queue.insert(old).unwrap();
        let mut retry = entry(1, DownloadTaskState::Pending);
        retry.archive_on_completion = true;
        queue.path = path.join("cannot-write");
        assert!(queue.insert_many(vec![retry], true).is_err());
        for stored in [
            queue.entries(),
            DownloadQueue::load(path).unwrap().entries(),
        ] {
            assert_eq!(stored[0].snapshot.task_id, original.task_id);
            assert_eq!(
                stored[0].snapshot.error_message.as_deref(),
                Some("original")
            );
            assert!(!stored[0].archive_on_completion);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_task_cannot_overwrite_retry_and_failed_write_rolls_back() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let queue = DownloadQueue::load(root.join("queue.json")).unwrap();
        let old = queue.insert(entry(1, DownloadTaskState::Failed)).unwrap();
        let fresh = queue.insert(entry(1, DownloadTaskState::Pending)).unwrap();
        assert!(queue.update(old).is_none());
        assert_eq!(queue.entries()[0].snapshot.task_id, fresh.task_id);
        let blocked_path = root.join("file-as-parent");
        std::fs::write(&blocked_path, b"not a directory").unwrap();
        let blocked = DownloadQueue {
            path: blocked_path.join("queue.json"),
            app: None,
            state: Mutex::default(),
            persist_lock: Mutex::new(()),
            #[cfg(test)]
            save_count: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            on_write: Mutex::new(None),
        };
        assert!(blocked
            .insert(entry(2, DownloadTaskState::Pending))
            .is_err());
        assert!(blocked.entries().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_queue_is_preserved_in_backup() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("queue.json");
        std::fs::write(&path, b"broken json").unwrap();
        assert!(DownloadQueue::load(path).unwrap().entries().is_empty());
        let backup = std::fs::read_dir(&root)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read(backup).unwrap(), b"broken json");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn state_changes_and_failure_details_survive_restart_and_cancel_clears_queue() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        let mut snapshot = queue.insert(entry(1, DownloadTaskState::Pending)).unwrap();
        snapshot.state = DownloadTaskState::Failed;
        snapshot.error_message = Some("第 3 张图片读取超时".into());
        queue.update(snapshot.clone()).unwrap();
        let loaded = DownloadQueue::load(path.clone()).unwrap().entries();
        assert_eq!(loaded[0].snapshot.state, DownloadTaskState::Failed);
        assert_eq!(loaded[0].snapshot.error_message, snapshot.error_message);
        snapshot.state = DownloadTaskState::Cancelled;
        queue.update(snapshot).unwrap();
        assert!(DownloadQueue::load(path).unwrap().entries().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn old_queue_without_observability_fields_loads_with_defaults() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("queue.json");
        let mut value = serde_json::to_value(QueueFile {
            version: 1,
            tasks: vec![entry(1, DownloadTaskState::Paused)],
        })
        .unwrap();
        for task in value["tasks"].as_array_mut().unwrap() {
            let snapshot = task["snapshot"].as_object_mut().unwrap();
            snapshot.remove("stage");
            snapshot.remove("failure");
            snapshot.remove("attempts");
            snapshot.remove("imageFailures");
        }
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();

        let loaded = DownloadQueue::load(path).unwrap().entries();
        let snapshot = &loaded[0].snapshot;
        assert_eq!(snapshot.state, DownloadTaskState::Paused);
        assert_eq!(snapshot.stage, TaskStage::Queued);
        assert!(snapshot.failure.is_none());
        assert_eq!(snapshot.attempts, 0);
        assert!(snapshot.image_failures.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failure_details_survive_restart() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        let mut snapshot = queue.insert(entry(1, DownloadTaskState::Pending)).unwrap();
        snapshot.state = DownloadTaskState::Failed;
        snapshot.stage = TaskStage::Downloading;
        snapshot.attempts = 2;
        snapshot.error_message = Some("第 3 张图片读取超时".into());
        snapshot.failure = Some(TaskFailure {
            kind: crate::types::FailureKind::Network,
            message: "第 3 张图片读取超时".into(),
            retryable: true,
            stage: TaskStage::Downloading,
            attempts: 2,
            line: Some("cdn.example".into()),
            at: 1_700_000_000_000,
        });
        snapshot.image_failures = vec![FailureCount {
            kind: crate::types::FailureKind::Network,
            count: 2,
        }];
        queue.update(snapshot).unwrap();

        let loaded = DownloadQueue::load(path).unwrap().entries();
        let restored = &loaded[0].snapshot;
        assert_eq!(restored.stage, TaskStage::Downloading);
        assert_eq!(restored.attempts, 2);
        assert_eq!(
            restored
                .failure
                .as_ref()
                .map(|failure| failure.line.clone()),
            Some(Some("cdn.example".into()))
        );
        assert_eq!(restored.image_failures.len(), 1);
        assert_eq!(restored.image_failures[0].count, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finished_history_limit_is_saved_and_runtime_fallback_stays_active() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("download-queue.json");
        let queue = DownloadQueue::load(path.clone()).unwrap();
        let mut first = queue.insert(entry(1, DownloadTaskState::Pending)).unwrap();
        for id in 2..=(MAX_FINISHED_HISTORY as i64 + 2) {
            let mut entry = entry(id, DownloadTaskState::Completed);
            entry.snapshot.stage = TaskStage::Done;
            queue.insert(entry).unwrap();
        }
        first.state = DownloadTaskState::Paused;
        queue.update(first).unwrap();
        assert_eq!(queue.entries().len(), MAX_FINISHED_HISTORY + 1);
        assert!(!queue
            .entries()
            .iter()
            .any(|entry| entry.snapshot.chapter_info.chapter_id == 2));

        // 原件不可读时，备用文件承载故障期间的活动状态。
        std::fs::rename(&path, path.with_file_name(".download-queue.runtime.json")).unwrap();
        let restored = DownloadQueue::load(path.clone()).unwrap();
        assert!(restored.path().file_name().unwrap() == ".download-queue.runtime.json");
        assert_eq!(restored.entries().len(), MAX_FINISHED_HISTORY + 1);

        // 原件恢复可读后必须重新使用原件；未确认可清理前保留备用副本。
        let primary_file = QueueFile {
            version: 1,
            tasks: vec![entry(1, DownloadTaskState::Paused)],
        };
        std::fs::write(&path, serde_json::to_vec_pretty(&primary_file).unwrap()).unwrap();
        let primary = DownloadQueue::load(path.clone()).unwrap();
        assert_eq!(primary.path(), path);
        assert!(path.with_file_name(".download-queue.runtime.json").exists());
        assert_eq!(primary.entries().len(), 1);
        assert_eq!(primary.entries()[0].snapshot.chapter_info.chapter_id, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn semantic_primary_errors_preserve_and_restore_the_runtime_queue() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config = root.join("config.json");
        let primary = queue_path(&config);
        let fallback = root.join(".download-queue.runtime.json");
        let paused = entry(42, DownloadTaskState::Paused);
        let snapshot = serde_json::json!({ "version": 1, "tasks": [paused] });
        for invalid in [
            serde_json::json!({}),
            serde_json::json!({ "version": 2, "tasks": [] }),
            serde_json::json!({ "version": 1, "tasks": [paused, paused] }),
        ] {
            std::fs::write(&primary, serde_json::to_vec(&invalid).unwrap()).unwrap();
            std::fs::write(&fallback, serde_json::to_vec(&snapshot).unwrap()).unwrap();
            assert_eq!(
                restore_queue_file(&config, Some(&snapshot)).unwrap(),
                fallback
            );
            for _ in 0..2 {
                let restored = DownloadQueue::load(primary.clone()).unwrap();
                assert_eq!(restored.path(), fallback);
                let entries = restored.entries();
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].snapshot.chapter_info.chapter_id, 42);
                assert_eq!(entries[0].snapshot.state, DownloadTaskState::Paused);
            }
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&std::fs::read(&primary).unwrap())
                    .unwrap(),
                invalid
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_preserves_pause_and_rejects_changed_storage_settings() {
        let mut download = entry(1, DownloadTaskState::Downloading);
        assert_eq!(
            download.resumed_state(&download.settings).unwrap(),
            DownloadTaskState::Pending
        );
        download.snapshot.state = DownloadTaskState::Paused;
        assert_eq!(
            download.resumed_state(&download.settings).unwrap(),
            DownloadTaskState::Paused
        );
        let mut changed = download.settings.clone();
        changed.download_dir = PathBuf::from("different");
        assert!(download.resumed_state(&changed).is_err());
    }

    #[test]
    fn failed_state_write_is_retried_on_next_update() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let good_path = root.join("queue.json");
        let mut queue = DownloadQueue::load(good_path.clone()).unwrap();
        let mut snapshot = queue.insert(entry(1, DownloadTaskState::Pending)).unwrap();
        let blocked = root.join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        queue.path = blocked.join("queue.json");
        snapshot.state = DownloadTaskState::Paused;
        queue.update(snapshot.clone()).unwrap();
        assert!(queue.state.lock().dirty);
        queue.path = good_path.clone();
        queue.update(snapshot).unwrap();
        assert!(!queue.state.lock().dirty);
        assert_eq!(
            DownloadQueue::load(good_path).unwrap().entries()[0]
                .snapshot
                .state,
            DownloadTaskState::Paused
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn replacement_updates_memory_and_disk_and_rolls_back_on_write_failure() {
        let root = std::env::temp_dir().join(format!("jm-queue-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let mut queue = DownloadQueue::load(path.clone()).unwrap();
        queue.insert(entry(1, DownloadTaskState::Failed)).unwrap();
        queue
            .replace_entries(vec![entry(2, DownloadTaskState::Paused)])
            .unwrap();
        assert_eq!(queue.entries()[0].snapshot.chapter_info.chapter_id, 2);
        assert_eq!(
            DownloadQueue::load(path.clone()).unwrap().entries()[0]
                .snapshot
                .chapter_info
                .chapter_id,
            2
        );
        let blocked = root.join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        queue.path = blocked.join("queue.json");
        assert!(queue.replace_entries(Vec::new()).is_err());
        assert_eq!(queue.entries()[0].snapshot.chapter_info.chapter_id, 2);
        queue.path = path.clone();
        queue.replace_entries(Vec::new()).unwrap();
        assert!(queue.entries().is_empty());
        assert!(DownloadQueue::load(path).unwrap().entries().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backups_reject_duplicate_chapters_and_keep_original_roots() {
        let download = entry(1, DownloadTaskState::Paused);
        let settings = download.settings.clone();
        let duplicate = serde_json::to_value(QueueFile {
            version: 1,
            tasks: vec![download.clone(), download.clone()],
        })
        .unwrap();
        assert!(DownloadQueue::parse_backup_entries(Some(&duplicate), 2).is_err());
        let valid = serde_json::to_value(QueueFile {
            version: 1,
            tasks: vec![download],
        })
        .unwrap();
        assert_eq!(
            DownloadQueue::parse_backup_entries(Some(&valid), 2)
                .unwrap()
                .len(),
            1
        );
        let mut changed = settings;
        changed.download_dir = PathBuf::from("other");
        let entries = DownloadQueue::parse_backup_entries(Some(&valid), 2).unwrap();
        assert!(entries[0].resumed_state(&changed).is_err());
        assert!(DownloadQueue::parse_backup_entries(None, 2).is_err());
        assert!(DownloadQueue::parse_backup_entries(Some(&serde_json::Value::Null), 2).is_err());
    }

    #[test]
    fn entries_remain_readable_while_persist_lock_is_held() {
        let root = std::env::temp_dir().join(format!("jm-queue-lock-{}", uuid::Uuid::new_v4()));
        let queue = std::sync::Arc::new(DownloadQueue::load(root.join("queue.json")).unwrap());
        queue
            .insert(entry(1, DownloadTaskState::Downloading))
            .unwrap();

        let _persist = queue.persist_lock.lock();
        let reader_queue = std::sync::Arc::clone(&queue);
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let len = reader_queue.entries().len();
            tx.send(len).unwrap();
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(2))
                .expect("entries() must not block on persist_lock"),
            1
        );
        handle.join().unwrap();
        drop(_persist);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_task_rejects_stale_paused_update_but_allows_cancelled() {
        let root = std::env::temp_dir().join(format!("jm-queue-failed-{}", uuid::Uuid::new_v4()));
        let queue = DownloadQueue::load(root.join("queue.json")).unwrap();
        let mut snapshot = queue
            .insert(entry(1, DownloadTaskState::Downloading))
            .unwrap();

        snapshot.state = DownloadTaskState::Failed;
        let failed = queue.update(snapshot).expect("Failed state should apply");

        let mut stale_paused = failed.clone();
        stale_paused.state = DownloadTaskState::Paused;
        assert!(
            queue.update(stale_paused).is_none(),
            "stale Paused event must not overwrite Failed"
        );
        assert_eq!(queue.entries()[0].snapshot.state, DownloadTaskState::Failed);

        let mut cancelled = failed;
        cancelled.state = DownloadTaskState::Cancelled;
        let updated = queue
            .update(cancelled)
            .expect("Cancelled transition from Failed must succeed");
        assert_eq!(updated.state, DownloadTaskState::Cancelled);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn insert_many_preserves_concurrent_progress_and_monotonic_revision() {
        let root = std::env::temp_dir().join(format!("jm-queue-rev-{}", uuid::Uuid::new_v4()));
        let path = root.join("queue.json");
        let queue = Arc::new(DownloadQueue::load(path.clone()).unwrap());
        let first = queue
            .insert(entry(1, DownloadTaskState::Downloading))
            .unwrap();
        let initial_rev = first.revision;

        let progress_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let hook_queue = Arc::clone(&queue);
        let hook_progress_rev = Arc::clone(&progress_rev);
        let mut progress_update = first;
        progress_update.downloaded_img_count = 4;
        *queue.on_write.lock() = Some(Box::new(move || {
            let updated = hook_queue
                .update(progress_update)
                .expect("concurrent progress update must apply");
            hook_progress_rev.store(updated.revision, std::sync::atomic::Ordering::SeqCst);
        }));

        let inserted = queue
            .insert_many(vec![entry(2, DownloadTaskState::Pending)], true)
            .unwrap();
        let mid_rev = progress_rev.load(std::sync::atomic::Ordering::SeqCst);
        assert!(mid_rev > initial_rev);
        assert_eq!(inserted.len(), 1);
        assert!(
            inserted[0].revision > mid_rev,
            "new task revision {} must exceed concurrent progress revision {}",
            inserted[0].revision,
            mid_rev
        );

        let entries = queue.entries();
        let task1 = entries
            .iter()
            .find(|e| e.snapshot.chapter_info.chapter_id == 1)
            .unwrap();
        assert_eq!(task1.snapshot.downloaded_img_count, 4);
        assert_eq!(task1.snapshot.revision, mid_rev);

        let persisted = DownloadQueue::load(path).unwrap().entries();
        assert_eq!(persisted.len(), 2);
        assert!(persisted
            .iter()
            .any(|e| e.snapshot.chapter_info.chapter_id == 2));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn has_pending_auto_archive_detects_done_chapter_across_sibling_outcomes() {
        let root = std::env::temp_dir().join(format!("jm-queue-arch-{}", uuid::Uuid::new_v4()));
        let queue = DownloadQueue::load(root.join("queue.json")).unwrap();
        let lib_root = PathBuf::from("downloads");
        let comic = Arc::new(Comic {
            id: 77,
            name: "测试漫画".into(),
            ..Comic::default()
        });

        let mut completed = entry(1, DownloadTaskState::Completed);
        completed.snapshot.comic = comic.clone();
        completed.snapshot.stage = TaskStage::Done;
        completed.archive_on_completion = true;

        for sibling_state in [
            DownloadTaskState::Failed,
            DownloadTaskState::Cancelled,
            DownloadTaskState::Paused,
        ] {
            let mut sibling = entry(2, sibling_state);
            sibling.snapshot.comic = comic.clone();
            sibling.archive_on_completion = true;
            queue
                .replace_entries(vec![completed.clone(), sibling])
                .unwrap();
            assert!(queue.has_pending_auto_archive(77, &lib_root));
            assert!(!queue.has_pending_auto_archive(77, Path::new("other")));
            assert!(!queue.has_pending_auto_archive(78, &lib_root));
        }

        queue.settle_archived(&lib_root, 77);
        assert!(!queue.has_pending_auto_archive(77, &lib_root));

        let mut unarchived = completed.clone();
        unarchived.archive_on_completion = false;
        let mut not_done = completed;
        not_done.snapshot.chapter_info.chapter_id = 3;
        not_done.snapshot.stage = TaskStage::Archiving;
        queue.replace_entries(vec![unarchived, not_done]).unwrap();
        assert!(!queue.has_pending_auto_archive(77, &lib_root));

        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod resumed_state_tests {
    use super::*;
    #[test]
    fn old_queue_resumes_under_current_settings_without_accepting_a_changed_root() {
        let current = DownloadSettings::from(&Config::default(std::path::Path::new("library")));
        let old = current.clone();
        let stored = StoredDownload {
            archive_on_completion: false,
            settings: old,
            snapshot: DownloadTaskSnapshot {
                task_id: "old".into(),
                revision: 0,
                state: DownloadTaskState::Paused,
                comic: Arc::new(Comic::default()),
                chapter_info: Box::new(ChapterInfo {
                    chapter_id: 1,
                    chapter_title: "第1话".into(),
                    order: 1,
                    is_downloaded: None,
                    chapter_download_dir: None,
                }),
                downloaded_img_count: 0,
                total_img_count: 1,
                error_message: None,
                stage: TaskStage::Queued,
                failure: None,
                attempts: 0,
                image_failures: Vec::new(),
            },
        };
        assert_eq!(
            stored.resumed_state(&current).unwrap(),
            DownloadTaskState::Paused
        );
        let mut changed = current;
        changed.download_dir = "different".into();
        assert!(stored.resumed_state(&changed).is_err());
    }
}

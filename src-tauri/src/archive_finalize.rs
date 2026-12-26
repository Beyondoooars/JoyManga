use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use parking_lot::Mutex;
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

use crate::archive_intents::{ArchiveCleanupPlan, ArchiveIntentStore};
use crate::errors::classify_failure;
use crate::events::{ArchiveChange, ComicArchiveEvent, ComicArchiveSnapshot};
use crate::extensions::AppHandleExt;
use crate::library_catalog::{
    catalog_path, DownloadedLibraryCache, LibraryCatalog, LibraryScanTicket, CATALOG_LOCK,
};
use crate::types::{ArchiveStage, CbzMode, ChapterInfo, Comic, TaskStage};
mod sources;

use self::sources::{
    cleanup_candidates, cleanup_committed_sources, committed_target, merged_target_covers_sources,
    resolve_merged_target,
};

#[derive(Default)]
struct FinalizeRuns {
    /// 正在执行归档最终整合的漫画 ID。
    running: HashMap<i64, PathBuf>,
    /// 整合运行期间又被请求调度的漫画 ID：收尾后必须再跑一次。
    rerun: HashSet<i64>,
    /// 正在执行删除操作的漫画 ID：阻止删除期间启动新的归档整合。
    removing: HashSet<i64>,
}

/// 正在执行归档最终整合的漫画集合（同一本漫画同时只允许一个整合任务）。
#[derive(Default)]
pub struct ArchiveFinalizeState {
    runs: Mutex<FinalizeRuns>,
    status: Mutex<ArchiveStatus>,
}

#[derive(Default)]
struct ArchiveStatus {
    revision: u64,
    latest: HashMap<(PathBuf, i64), ComicArchiveEvent>,
}

impl ArchiveStatus {
    fn record(&mut self, root: &Path, change: ArchiveChange) -> ComicArchiveEvent {
        let id = match &change {
            ArchiveChange::Start { comic_id, .. }
            | ArchiveChange::Progress { comic_id, .. }
            | ArchiveChange::End { comic_id, .. }
            | ArchiveChange::Error { comic_id, .. } => *comic_id,
        };
        self.revision += 1;
        let event = ComicArchiveEvent {
            root: root.to_owned(),
            revision: self.revision,
            change,
        };
        let key = (root.to_owned(), id);
        if matches!(event.change, ArchiveChange::End { .. }) {
            self.latest.remove(&key);
        } else {
            self.latest.insert(key, event.clone());
        }
        event
    }

    fn snapshot(&self) -> ComicArchiveSnapshot {
        ComicArchiveSnapshot {
            revision: self.revision,
            events: self.latest.values().cloned().collect(),
        }
    }
}

impl ArchiveFinalizeState {
    pub(crate) fn snapshot(&self) -> ComicArchiveSnapshot {
        self.status.lock().snapshot()
    }
}

fn publish(app: &AppHandle, root: &Path, change: ArchiveChange) {
    let event = app
        .state::<ArchiveFinalizeState>()
        .status
        .lock()
        .record(root, change);
    let _ = event.emit(app);
}

/// 删除漫画期间持有的整合互斥守卫；释放后解除对该漫画的整合封锁。
pub(crate) struct RemovalFinalizeGuard<'a> {
    state: &'a ArchiveFinalizeState,
    comic_id: i64,
    root: PathBuf,
}

impl RemovalFinalizeGuard<'_> {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn comic_id(&self) -> i64 {
        self.comic_id
    }

    pub(crate) fn matches_download(
        &self,
        comic_id: i64,
        settings: &crate::download_queue::DownloadSettings,
    ) -> bool {
        self.comic_id == comic_id && settings.ensure_current_root(&self.root).is_ok()
    }
}

impl Drop for RemovalFinalizeGuard<'_> {
    fn drop(&mut self) {
        self.state.runs.lock().removing.remove(&self.comic_id);
    }
}

impl ArchiveFinalizeState {
    /// 与换根共用任务映射锁，原子核对请求根目录并登记删除。
    /// 守卫只保留登记，事务期间不持有任务、配置或归档状态锁。
    pub(crate) fn try_lock_comic_for_removal(
        &self,
        tasks: &parking_lot::RwLock<
            std::collections::HashMap<i64, crate::download_manager::DownloadTask>,
        >,
        config: &parking_lot::RwLock<crate::config::Config>,
        expected_root: &Path,
        comic_id: i64,
    ) -> anyhow::Result<RemovalFinalizeGuard<'_>> {
        let _tasks = tasks.write();
        let root = config.read().download_dir.clone();
        anyhow::ensure!(
            root == expected_root,
            "书库目录已切换，请重新选择要删除的漫画"
        );
        let mut runs = self.runs.lock();
        anyhow::ensure!(
            !runs.running.contains_key(&comic_id)
                && !runs.rerun.contains(&comic_id)
                && runs.removing.insert(comic_id),
            "该漫画正在整理或移除，请稍后再试"
        );
        Ok(RemovalFinalizeGuard {
            state: self,
            comic_id,
            root,
        })
    }

    /// 补跑保留原登记。配置保存与收尾都可能持有任务读锁，只能在 runs 锁下完成交接。
    fn finish_or_rerun(
        &self,
        tasks: &HashMap<i64, crate::download_manager::DownloadTask>,
        run: &ArchiveRun,
    ) -> bool {
        let mut runs = self.runs.lock();
        let comic_id = run.comic_id;
        if runs.running.get(&comic_id) != Some(&run.root) {
            return false;
        }
        if runs.rerun.remove(&comic_id) && !has_active_download(tasks, comic_id) {
            return true;
        }
        runs.running.remove(&comic_id);
        false
    }

    fn request_rerun(&self, run: &ArchiveRun) {
        let mut runs = self.runs.lock();
        if runs.running.get(&run.comic_id) == Some(&run.root) {
            runs.rerun.insert(run.comic_id);
        }
    }

    fn is_rerun_pending(&self, comic_id: i64) -> bool {
        self.runs.lock().rerun.contains(&comic_id)
    }

    /// 调用方必须持有任务映射写锁；这里只检查协调状态，不等待磁盘 I/O。
    pub fn ensure_download_allowed(&self, comic_id: i64) -> anyhow::Result<()> {
        let runs = self.runs.lock();
        anyhow::ensure!(
            !runs.running.contains_key(&comic_id)
                && !runs.rerun.contains(&comic_id)
                && !runs.removing.contains(&comic_id),
            "该漫画正在整理 CBZ，请稍后再下载"
        );
        Ok(())
    }

    fn begin_manual(
        &self,
        tasks: &parking_lot::RwLock<HashMap<i64, crate::download_manager::DownloadTask>>,
        config: &parking_lot::RwLock<crate::config::Config>,
        comic_id: i64,
        expected_root: &Path,
    ) -> anyhow::Result<ArchiveRun> {
        let tasks = tasks.write();
        let root = config.read().download_dir.clone();
        anyhow::ensure!(
            root == expected_root,
            "书库目录已切换，请重新选择要整理的漫画"
        );
        self.begin_with_downloads_locked(&tasks, comic_id, &root)
            .context("该漫画仍有下载或整理任务正在进行，请稍后再试")
    }

    /// 与配置切换共用任务锁。调用者提供同一临界区内取得的根目录。
    pub(crate) fn begin_with_downloads_locked(
        &self,
        tasks: &HashMap<i64, crate::download_manager::DownloadTask>,
        comic_id: i64,
        root: &Path,
    ) -> Option<ArchiveRun> {
        let mut runs = self.runs.lock();
        if runs.removing.contains(&comic_id) || has_active_download(tasks, comic_id) {
            return None;
        }
        if let Some(running_root) = runs.running.get(&comic_id) {
            if running_root == root {
                runs.rerun.insert(comic_id);
            }
            return None;
        }
        runs.running.insert(comic_id, root.to_path_buf());
        Some(ArchiveRun {
            comic_id,
            root: root.to_path_buf(),
        })
    }

    /// 是否有任意漫画正在整合（供清理类命令判断）。
    pub fn is_any_running(&self) -> bool {
        let runs = self.runs.lock();
        !runs.running.is_empty() || !runs.removing.is_empty()
    }
}

fn has_active_download(
    tasks: &HashMap<i64, crate::download_manager::DownloadTask>,
    comic_id: i64,
) -> bool {
    use crate::download_manager::DownloadTaskState::{Downloading, Pending};
    tasks.values().any(|task| {
        task.comic.id == comic_id && matches!(*task.state_sender.borrow(), Pending | Downloading)
    })
}

#[derive(Clone)]
pub(crate) struct ArchiveRun {
    comic_id: i64,
    root: PathBuf,
}

/// 运行期间保留根目录的归档登记，正常与异常收尾均释放或原子交接。
struct FinalizeGuard {
    app: AppHandle,
    run: ArchiveRun,
}

impl Drop for FinalizeGuard {
    fn drop(&mut self) {
        let manager = self.app.get_download_manager();
        let should_spawn = self
            .app
            .state::<ArchiveFinalizeState>()
            .finish_or_rerun(&manager.download_tasks.read(), &self.run);
        if should_spawn {
            spawn_registered_finalize(self.app.clone(), self.run.clone());
        } else if let Err(error) = manager.restore_pending_for_comic(self.run.comic_id) {
            tracing::error!(comic_id = self.run.comic_id, error = %error, "归档结束后恢复下载失败");
        }
    }
}

/// 调用方已在任务映射锁内登记运行权和根目录。
pub(crate) fn spawn_registered_finalize(app: AppHandle, run: ArchiveRun) {
    spawn_finalize(app, run, None);
}

fn spawn_finalize(app: AppHandle, run: ArchiveRun, prepared: Option<(Comic, LibraryScanTicket)>) {
    tauri::async_runtime::spawn_blocking(move || {
        let guard = FinalizeGuard {
            app: app.clone(),
            run,
        };
        finalize_comic_archive(&app, &guard.run, prepared);
    });
}

pub(crate) fn request_manual_finalize(
    app: &AppHandle,
    comic_id: i64,
    expected_root: &Path,
) -> anyhow::Result<()> {
    let manager = app.get_download_manager();
    let run = app.state::<ArchiveFinalizeState>().begin_manual(
        &manager.download_tasks,
        &app.get_config(),
        comic_id,
        expected_root,
    )?;
    let registered = (|| -> anyhow::Result<_> {
        let prepared = crate::library_sources::find_archive_comic_at(app, &run.root, comic_id)?;
        app.state::<ArchiveIntentStore>()
            .set_manual(comic_id, &run.root)?;
        Ok(prepared)
    })();
    let prepared = match registered {
        Ok(prepared) => prepared,
        Err(error) => {
            drop(FinalizeGuard {
                app: app.clone(),
                run,
            });
            return Err(error);
        }
    };
    spawn_finalize(app.clone(), run, Some(prepared));
    Ok(())
}

fn finalize_comic_archive(
    app: &AppHandle,
    run: &ArchiveRun,
    prepared: Option<(Comic, LibraryScanTicket)>,
) {
    let comic_id = run.comic_id;
    let root = &run.root;
    if app.get_config().read().download_dir != *root {
        tracing::warn!(comic_id, "放弃根目录已变更的归档运行");
        return;
    }
    let run_id = next_run_id();
    // 排队期间可能又创建了新任务，再次确认空闲状态；运行期间新章节完成会重新调度
    if app
        .get_download_manager()
        .has_active_tasks_for_comic(comic_id)
    {
        return;
    }
    let intents = app.state::<ArchiveIntentStore>();
    let removed = {
        let _catalog = CATALOG_LOCK.lock();
        LibraryCatalog::load(&catalog_path(app))
            .map(|catalog| catalog.removed_ids(root).contains(&comic_id))
    };
    if matches!(removed, Ok(true)) {
        // 删除事务先恢复目录记录。已提交的移除标记使剩余意图失效。
        intents.discard_for_removal(comic_id, root);
        app.get_download_manager()
            .queue
            .settle_archived(root, comic_id);
        return;
    }
    let comic = match removed.and_then(|_| {
        if let Some((comic, ticket)) = prepared {
            if ticket.root == *root && app.state::<DownloadedLibraryCache>().is_current(&ticket) {
                return Ok(comic);
            }
        }
        crate::library_sources::find_archive_comic_at(app, root, comic_id).map(|(comic, _)| comic)
    }) {
        Ok(comic) => comic,
        Err(error) => {
            tracing::error!(comic_id, error = %error, "归档最终整合：读取本地漫画失败");
            let failure = classify_failure(&error, TaskStage::Archiving);
            publish(
                app,
                root,
                ArchiveChange::Error {
                    comic_id,
                    comic_title: format!("JM{comic_id}"),
                    message: failure.message.clone(),
                    run_id,
                    failure,
                },
            );
            return;
        }
    };
    let mode = CbzMode::Merge;
    let comic_title = comic.name.clone();
    let total = downloaded_chapter_count(&comic);
    publish(
        app,
        root,
        ArchiveChange::Start {
            comic_id,
            comic_title: comic_title.clone(),
            mode,
            run_id,
            total,
        },
    );
    let mut progress =
        ArchiveProgressReporter::new(app.clone(), root.clone(), comic_id, run_id, total);

    let result = root
        .canonicalize()
        .context("无法解析下载根目录")
        .and_then(|canonical_root| {
            let previous = intents.cleanup_plan(comic_id, &canonical_root);
            run_finalize(
                &canonical_root,
                &comic,
                previous.as_ref(),
                |plan| intents.record_cleanup(comic_id, &canonical_root, plan),
                || {
                    anyhow::ensure!(
                        app.get_config().read().download_dir == *root
                            && root.canonicalize().is_ok_and(|path| path == canonical_root),
                        "归档期间书库根目录已改变"
                    );
                    Ok(())
                },
                |stage, current| progress.emit(stage, current),
            )
        });
    // 整本包可能已提交而来源清理失败，两种结果都必须使旧章节路径失效。
    if let Some(cache) = app.try_state::<crate::library_catalog::DownloadedLibraryCache>() {
        cache.invalidate();
    }
    match result {
        Ok(outcome) => {
            let manager = app.get_download_manager();
            let has_incomplete_tasks = manager.has_incomplete_tasks_for_comic(comic_id, root);
            let state = app.state::<ArchiveFinalizeState>();
            let rerun_pending = state.is_rerun_pending(comic_id) || outcome.remaining_chapters;
            if intents
                .complete_for_root(comic_id, root, rerun_pending, has_incomplete_tasks)
                .is_ok()
            {
                if outcome.remaining_chapters {
                    state.request_rerun(run);
                } else if !rerun_pending {
                    manager.queue.settle_archived(root, comic_id);
                }
            }
            let archive_path = outcome.path;
            // 若存在待原地续跑的下一轮整合（如恢复回执后仍有剩余新章节待并入），
            // 暂不提前发出 End，避免前端在下一轮扫描完成发出 Start 前过早解除 isArchiving 防护。
            if !rerun_pending {
                publish(
                    app,
                    root,
                    ArchiveChange::End {
                        comic_id,
                        comic_title,
                        mode,
                        archive_path,
                        run_id,
                    },
                );
            }
        }
        Err(error) => {
            let message = format!("{error:#}");
            tracing::error!(comic_id, error = %error, "归档最终整合失败");
            let failure = classify_failure(&error, TaskStage::Archiving);
            publish(
                app,
                root,
                ArchiveChange::Error {
                    comic_id,
                    comic_title,
                    message,
                    run_id,
                    failure,
                },
            );
        }
    }
}

fn next_run_id() -> u64 {
    static NEXT_RUN_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_RUN_ID.fetch_add(1, Ordering::Relaxed)
}

fn downloaded_chapter_count(comic: &Comic) -> u32 {
    let count = comic
        .chapter_infos
        .iter()
        .filter(|chapter| {
            chapter.is_downloaded == Some(true) && chapter.chapter_download_dir.is_some()
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// 归档进度上报：阶段切换立即发，进度最多约每 5% 或 250ms 发一次。
/// 100 章的合并不会因为逐章事件把前端刷爆。
struct ArchiveProgressReporter {
    app: AppHandle,
    root: PathBuf,
    comic_id: i64,
    run_id: u64,
    total: u32,
    stage: Option<ArchiveStage>,
    last_emit: Instant,
    last_current: u32,
}

impl ArchiveProgressReporter {
    fn new(app: AppHandle, root: PathBuf, comic_id: i64, run_id: u64, total: u32) -> Self {
        Self {
            app,
            root,
            comic_id,
            run_id,
            total,
            stage: None,
            last_emit: Instant::now(),
            last_current: 0,
        }
    }

    fn emit(&mut self, stage: ArchiveStage, current: u32) {
        let stage_changed = self.stage != Some(stage);
        let step = (self.total / 20).max(1);
        let enough_progress = current >= self.last_current.saturating_add(step);
        let enough_time = self.last_emit.elapsed() >= Duration::from_millis(250);
        if !stage_changed && !enough_progress && !enough_time {
            return;
        }
        self.stage = Some(stage);
        self.last_current = current;
        self.last_emit = Instant::now();
        publish(
            &self.app,
            &self.root,
            ArchiveChange::Progress {
                comic_id: self.comic_id,
                run_id: self.run_id,
                stage,
                current,
                total: self.total,
            },
        );
    }
}

struct FinalizeOutcome {
    path: PathBuf,
    remaining_chapters: bool,
}

fn run_finalize(
    canonical_root: &Path,
    comic: &Comic,
    previous: Option<&ArchiveCleanupPlan>,
    record_cleanup: impl FnOnce(ArchiveCleanupPlan) -> anyhow::Result<()>,
    check_root: impl Fn() -> anyhow::Result<()>,
    mut progress: impl FnMut(ArchiveStage, u32),
) -> anyhow::Result<FinalizeOutcome> {
    check_root()?;
    if let Some(plan) = previous {
        if let Some((target, archived)) = committed_target(canonical_root, comic.id, plan)? {
            progress(ArchiveStage::Cleaning, downloaded_chapter_count(comic));
            check_root()?;
            cleanup_committed_sources(canonical_root, target, comic.id, &plan.sources)?;
            let remaining_chapters = comic.chapter_infos.iter().any(|chapter| {
                chapter.is_downloaded == Some(true)
                    && chapter.chapter_download_dir.is_some()
                    && !archived
                        .iter()
                        .any(|known| known.chapter_id == chapter.chapter_id)
            });
            return Ok(FinalizeOutcome {
                path: target.to_path_buf(),
                remaining_chapters,
            });
        }
    }
    progress(ArchiveStage::Collecting, 0);
    let mut downloaded: Vec<&ChapterInfo> = comic
        .chapter_infos
        .iter()
        .filter(|chapter| {
            chapter.is_downloaded == Some(true) && chapter.chapter_download_dir.is_some()
        })
        .collect();
    progress(ArchiveStage::Sorting, 0);
    downloaded.sort_by_key(|chapter| (chapter.order, chapter.chapter_id));
    if downloaded.is_empty() {
        return Err(anyhow!("没有可整合的已下载章节"));
    }

    let existing = downloaded[0]
        .chapter_download_dir
        .as_ref()
        .and_then(|path| path.canonicalize().ok())
        .filter(|path| path.parent() == Some(canonical_root));
    let existing = match existing {
        Some(path) if merged_target_covers_sources(&path, comic.id, &downloaded)? => Some(path),
        _ => None,
    };
    let already_merged = existing.is_some();
    let target = match existing {
        Some(path) => path,
        None => resolve_merged_target(canonical_root, comic)?,
    };
    let total = u32::try_from(downloaded.len()).unwrap_or(u32::MAX);
    // 旧计划只保存来源。若本次重新打包，先把这些来源一起持久化，避免清理失败后丢失记录。
    let mut sources = previous
        .filter(|plan| plan.receipt.is_none())
        .map_or_else(Vec::new, |plan| plan.sources.clone());
    if !already_merged {
        anyhow::ensure!(!target.is_symlink(), "拒绝替换符号链接归档");
        let receipt = uuid::Uuid::new_v4().to_string();
        sources.extend(cleanup_candidates(canonical_root, &target, &downloaded));
        record_cleanup(ArchiveCleanupPlan {
            target: Some(target.clone()),
            receipt: Some(receipt.clone()),
            sources: sources.clone(),
        })?;
        progress(ArchiveStage::Packing, 0);
        check_root()?;
        crate::archive_merge::write_merged_cbz_archive_with_receipt(
            comic,
            &downloaded,
            &target,
            &receipt,
            &check_root,
            |current| progress(ArchiveStage::Packing, current),
        )?;
    }
    progress(ArchiveStage::Finalizing, total);
    progress(ArchiveStage::Cleaning, total);
    check_root()?;
    cleanup_committed_sources(canonical_root, &target, comic.id, &sources)?;
    tracing::info!(
        comic_title = %comic.name,
        archive = %target.display(),
        chapters = downloaded.len(),
        "已自动合并为整本CBZ并清理来源章节文件"
    );
    Ok(FinalizeOutcome {
        path: target,
        remaining_chapters: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_archive_rejects_the_old_card_root_before_registering_same_id() {
        let state = ArchiveFinalizeState::default();
        let tasks = parking_lot::RwLock::new(HashMap::new());
        let first = Path::new("library-a");
        let second = Path::new("library-b");
        let mut config = crate::config::Config::default(Path::new("app"));
        config.download_dir = second.to_path_buf();
        let config = parking_lot::RwLock::new(config);

        let error = state.begin_manual(&tasks, &config, 7, first).err().unwrap();
        assert!(error.to_string().contains("书库目录已切换"));
        assert!(!state.is_any_running());
        assert!(!state.is_rerun_pending(7));

        let current = state.begin_manual(&tasks, &config, 7, second).unwrap();
        assert_eq!(current.root, second);
        assert!(state.begin_manual(&tasks, &config, 7, first).is_err());
        assert!(!state.is_rerun_pending(7));
        assert!(!state.finish_or_rerun(&tasks.read(), &current));
    }

    #[test]
    fn rerun_keeps_original_root_reserved_until_the_last_worker_finishes() {
        let state = ArchiveFinalizeState::default();
        let tasks = parking_lot::RwLock::new(HashMap::new());
        let first = Path::new("first");
        let second = Path::new("second");
        let run = state
            .begin_with_downloads_locked(&tasks.write(), 7, first)
            .unwrap();
        assert!(state
            .begin_with_downloads_locked(&tasks.write(), 7, second)
            .is_none());
        assert!(!state.is_rerun_pending(7));
        assert!(state
            .begin_with_downloads_locked(&tasks.write(), 7, first)
            .is_none());

        let acquired_read_locks = std::sync::Barrier::new(2);
        let handed_off = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _config_task_guard = tasks.read();
                acquired_read_locks.wait();
                assert!(state.is_any_running(), "配置提交在交接前看到运行登记");
                handed_off.wait();
                assert!(state.is_any_running(), "配置提交在交接后仍看到同一登记");
            });
            let worker_tasks = tasks.read();
            acquired_read_locks.wait();
            assert!(state.finish_or_rerun(&worker_tasks, &run));
            handed_off.wait();
        });
        assert_eq!(run.root, first);
        assert!(!state.finish_or_rerun(&tasks.read(), &run));
        let next = state
            .begin_with_downloads_locked(&tasks.write(), 7, second)
            .unwrap();
        assert_eq!(next.root, second);
    }
}

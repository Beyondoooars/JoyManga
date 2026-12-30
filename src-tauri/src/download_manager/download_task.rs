use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context};
use parking_lot::{Mutex, RwLock};
use tauri::AppHandle;
use tauri_specta::Event;
use tokio::sync::watch;

use crate::download_queue::{DownloadSettings, DownloadTaskSnapshot};
use crate::download_scheduler::{run_bounded, DownloadPermit};
use crate::errors::{classify_failure, is_retryable};
use crate::events::DownloadTaskEvent;
use crate::extensions::{AnyhowErrorToStringChain, AppHandleExt};
use crate::types::{
    now_millis, truncate_failure_message, ChapterInfo, Comic, FailureCount, FailureKind,
    TaskFailure, TaskStage,
};
use crate::utils;

use super::image_download::DownloadImgTask;
use super::package::package_chapter_to_cbz;
use super::scramble::calculate_block_num;
use super::{DownloadManager, DownloadTaskState};

#[derive(Default)]
pub(crate) struct TaskFileWrites {
    pub(crate) cancelled: Mutex<bool>,
    root: Option<(AppHandle, DownloadSettings)>,
}

impl TaskFileWrites {
    pub(crate) fn cancel(&self) {
        *self.cancelled.lock() = true;
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.cancelled.lock()
    }

    pub(crate) fn run<T>(&self, write: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let cancelled = self.cancelled.lock();
        anyhow::ensure!(!*cancelled, "下载任务已取消，跳过文件写入");
        if let Some((app, settings)) = &self.root {
            return Self::write_at_root(&app.get_config(), settings, write);
        }
        write()
    }

    fn write_at_root<T>(
        config: &RwLock<crate::config::Config>,
        settings: &DownloadSettings,
        write: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        // 配置提交等待已开始的写入，已排队的旧任务在换根后由同一校验拦下。
        let config = config.read();
        settings.ensure_current_root(&config.download_dir)?;
        write()
    }
}

#[derive(Clone)]
pub(crate) struct DownloadTask {
    pub(crate) task_id: uuid::Uuid,
    pub(crate) app: AppHandle,
    pub(crate) download_manager: DownloadManager,
    pub(crate) comic: Arc<Comic>,
    pub(crate) chapter_info: Arc<ChapterInfo>,
    pub(crate) state_sender: watch::Sender<DownloadTaskState>,
    pub(crate) downloaded_img_count: Arc<AtomicU32>,
    pub(crate) total_img_count: Arc<AtomicU32>,
    pub(crate) error_message: Arc<RwLock<Option<String>>>,
    pub(crate) stage: Arc<RwLock<TaskStage>>,
    pub(crate) archiving_started: Arc<AtomicBool>,
    pub(crate) packaging_committed: Arc<AtomicBool>,
    pub(crate) evicted: Arc<AtomicBool>,
    pub(crate) failure: Arc<RwLock<Option<TaskFailure>>>,
    pub(crate) attempts: Arc<AtomicU32>,
    pub(crate) image_failures: Arc<Mutex<Vec<FailureCount>>>,
    pub(crate) started_at: Instant,
    pub(crate) event_lock: Arc<Mutex<()>>,
    pub(crate) file_writes: Arc<TaskFileWrites>,
    pub(crate) settings: DownloadSettings,
    pub(crate) downloaded_bytes: Arc<AtomicU64>,
    /// 网络请求耗时（从发起 `get_img_data_and_format` 到拿到响应，
    /// 含其内部重试与图片层的整请求重试）。
    pub(crate) transfer_network_nanos: Arc<AtomicU64>,
    /// 图片解码/反混淆/编码耗时。
    pub(crate) image_processing_nanos: Arc<AtomicU64>,
    /// 图片落盘（含原子写入与 fsync）耗时。
    pub(crate) image_write_nanos: Arc<AtomicU64>,
}

impl DownloadTask {
    pub(crate) fn new(
        app: AppHandle,
        comic: Arc<Comic>,
        chapter_id: i64,
        settings: DownloadSettings,
    ) -> anyhow::Result<Self> {
        let chapter_info = comic
            .chapter_infos
            .iter()
            .find(|chapter| chapter.chapter_id == chapter_id)
            .cloned()
            .context(format!("未找到章节ID为`{chapter_id}`的章节信息"))?;

        let download_manager = app.get_download_manager().inner().clone();
        let (state_sender, _) = watch::channel(DownloadTaskState::Pending);

        let task = Self {
            task_id: uuid::Uuid::new_v4(),
            app: app.clone(),
            download_manager,
            comic,
            chapter_info: Arc::new(chapter_info),
            state_sender,
            downloaded_img_count: Arc::new(AtomicU32::new(0)),
            total_img_count: Arc::new(AtomicU32::new(0)),
            error_message: Arc::new(RwLock::new(None)),
            stage: Arc::new(RwLock::new(TaskStage::Queued)),
            archiving_started: Arc::new(AtomicBool::new(false)),
            packaging_committed: Arc::new(AtomicBool::new(false)),
            evicted: Arc::new(AtomicBool::new(false)),
            failure: Arc::new(RwLock::new(None)),
            // 第一次执行也算一次尝试；图片重试会在此基础上累加。
            attempts: Arc::new(AtomicU32::new(1)),
            image_failures: Arc::new(Mutex::new(Vec::new())),
            started_at: Instant::now(),
            event_lock: Arc::new(Mutex::new(())),
            file_writes: Arc::new(TaskFileWrites {
                root: Some((app, settings.clone())),
                ..TaskFileWrites::default()
            }),
            settings,
            downloaded_bytes: Arc::new(AtomicU64::new(0)),
            transfer_network_nanos: Arc::new(AtomicU64::new(0)),
            image_processing_nanos: Arc::new(AtomicU64::new(0)),
            image_write_nanos: Arc::new(AtomicU64::new(0)),
        };

        Ok(task)
    }

    pub(crate) async fn process(self) {
        self.emit_download_task_create_event();

        let download_comic_task = self.download_chapter();
        let state_receiver = self.state_sender.subscribe();
        run_task_state_machine(
            download_comic_task,
            state_receiver,
            &self.archiving_started,
            |has_permit| self.acquire_chapter_permit(has_permit),
            |permit, receiver| self.handle_state_change(permit, receiver),
        )
        .await;

        self.download_manager.finish_task(&self);
    }

    async fn download_chapter(&self) {
        // 恢复时先显示上次进度，开始执行后按实际有效图片重新计数。
        self.downloaded_img_count.store(0, Ordering::Relaxed);
        self.total_img_count.store(0, Ordering::Relaxed);
        self.downloaded_bytes.store(0, Ordering::Relaxed);
        self.transfer_network_nanos.store(0, Ordering::Relaxed);
        self.image_processing_nanos.store(0, Ordering::Relaxed);
        self.image_write_nanos.store(0, Ordering::Relaxed);
        let transfer_started = Instant::now();
        self.set_stage(TaskStage::FetchMeta);
        let comic_title = &self.comic.name;
        let chapter_title = &self.chapter_info.chapter_title;
        let chapter_id = self.chapter_info.chapter_id;

        // 获取此章节每张图片的下载链接以及对应的block_num
        let Some(urls_with_block_num) = self.get_urls_with_block_num(chapter_id).await else {
            return;
        };
        // 记录总共需要下载的图片数量
        #[allow(clippy::cast_possible_truncation)]
        self.total_img_count
            .store(urls_with_block_num.len() as u32, Ordering::Relaxed);
        self.set_stage(TaskStage::Downloading);
        let expected_pages = urls_with_block_num.len();
        let task = self.clone();
        let preparation = tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<_> {
            let temp = task
                .create_temp_download_dir()
                .map_err(|(title, error)| error.context(title))?;
            let pages = super::image_download::index_saved_pages(&temp, expected_pages)?;
            if let Some(source) = &task.chapter_info.chapter_download_dir {
                task.file_writes.run(|| {
                    if source.is_file() {
                        super::package::ensure_archive_identity(
                            source,
                            &task.comic,
                            &task.chapter_info,
                        )?;
                    }
                    Ok(())
                })?;
            }
            let work: Vec<_> = urls_with_block_num
                .into_iter()
                .zip(pages)
                .enumerate()
                .map(|(index, ((url, block_num), cached))| {
                    let cached = cached.and_then(|page| page.for_revalidation(&url, block_num));
                    (index, (url, block_num, cached))
                })
                .collect();
            Ok((temp, work))
        })
        .await;
        let (temp_download_dir, work) = match preparation
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            Ok(prepared) => prepared,
            Err(error) => {
                self.fail_with_error("准备章节下载目录或复用页面失败".to_string(), &error);
                return;
            }
        };

        let pages = Arc::new(Mutex::new(vec![None; expected_pages]));
        let window_size = super::buffer_limit(self.app.get_config().read().img_concurrency);
        if let Err(error) = run_bounded(work, window_size, |(index, (url, block_num, cached))| {
            let task = DownloadImgTask::new(
                self,
                url,
                index,
                temp_download_dir.clone(),
                block_num,
                cached,
            );
            let pages = pages.clone();
            async move {
                if let Some(page) = task.process().await {
                    pages.lock()[index] = Some(page);
                }
            }
        })
        .await
        {
            self.fail_with_error("图片任务异常退出".to_string(), &error);
            return;
        }
        // `chapter_transfer_completed` 是整章传输阶段的端到端指标：分母从获取元数据
        // 之前开始，包含本地页面复用、排队、暂停以及图片处理/落盘；分子只是本次
        // 成功保存的新下载字节。它不能当作 HTTP 吞吐，只用于章节整体趋势对比。
        // 需要拆分网络、处理与写入耗时时看下面的分项计数。
        let end_to_end_elapsed = transfer_started.elapsed();
        let downloaded_bytes = self.downloaded_bytes.load(Ordering::Relaxed);
        // 两个并发度必须用同一个读锁快照：parking_lot 写优先，若持有第一个读锁时
        // 再次 read()，遇到排队的写者会形成互相等待。
        let (img_concurrency, chapter_concurrency) = {
            let config = self.app.get_config();
            let config = config.read();
            (config.img_concurrency, config.chapter_concurrency)
        };
        tracing::info!(
            task_id = %self.task_id,
            comic_id = self.comic.id,
            chapter_id = self.chapter_info.chapter_id,
            bytes = downloaded_bytes,
            end_to_end_elapsed_ms = u64::try_from(end_to_end_elapsed.as_millis()).unwrap_or(u64::MAX),
            end_to_end_bytes_per_second = downloaded_bytes as f64 / end_to_end_elapsed.as_secs_f64().max(0.001),
            transfer_network_ms = self.transfer_network_nanos.load(Ordering::Relaxed) / 1_000_000,
            image_processing_ms = self.image_processing_nanos.load(Ordering::Relaxed) / 1_000_000,
            image_write_ms = self.image_write_nanos.load(Ordering::Relaxed) / 1_000_000,
            img_concurrency,
            chapter_concurrency,
            vpn = crate::network_state::is_vpn_active(),
            "chapter_transfer_completed"
        );
        tracing::trace!(comic_title, chapter_title, "所有图片下载任务完成");
        self.set_stage(TaskStage::Verifying);
        // 检查此章节的图片是否全部下载成功
        let downloaded_img_count = self.downloaded_img_count.load(Ordering::Relaxed);
        let total_img_count = self.total_img_count.load(Ordering::Relaxed);
        let verified_pages = std::mem::take(&mut *pages.lock())
            .into_iter()
            .collect::<Option<Vec<_>>>();
        let Some(verified_pages) = verified_pages else {
            // 此章节的图片未全部下载成功
            let err_title = format!("`{comic_title} - {chapter_title}`下载不完整");
            let err_msg =
                format!("总共有`{total_img_count}`张图片，但只下载了`{downloaded_img_count}`张");
            tracing::error!(err_title, message = err_msg);

            let detail = self.error_message.read().clone().unwrap_or_default();
            self.fail_recorded(format!("{err_msg}。{detail}"));

            return;
        };

        // 图片全部下载并反混淆校验完成，打包为CBZ并清理临时散图目录
        self.archiving_started.store(true, Ordering::Release);
        self.set_stage(TaskStage::Archiving);
        let archive_started = Instant::now();
        let pack_result = {
            let task = self.clone();
            let temp_dir = temp_download_dir.clone();
            tauri::async_runtime::spawn_blocking(move || {
                package_chapter_to_cbz(
                    &task.comic,
                    &task.chapter_info,
                    &task.app,
                    &task.settings.download_dir,
                    &temp_dir,
                    &verified_pages,
                    &task.file_writes,
                    || {
                        task.packaging_committed.store(true, Ordering::Release);
                    },
                )
            })
            .await
        };
        let pack_err = match pack_result {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(err),
            Err(err) => Some(err.into()),
        };
        if let Some(err) = pack_err {
            if *self.state_sender.borrow() == DownloadTaskState::Cancelled {
                return;
            }
            let err_title = format!("`{comic_title} - {chapter_title}`打包CBZ失败");
            let string_chain = err.to_string_chain();
            tracing::error!(err_title, message = string_chain);

            self.fail_with_error(err_title, &err);

            return;
        }

        tracing::info!(comic_title, chapter_title, "章节下载与打包成功");
        tracing::info!(
            task_id = %self.task_id,
            comic_id = self.comic.id,
            chapter_id = self.chapter_info.chapter_id,
            archive_ms = u64::try_from(archive_started.elapsed().as_millis()).unwrap_or(u64::MAX),
            total_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
            "chapter_download_completed"
        );
        self.finish_packaging();

        // 完成收尾可收敛收尾瞬间的 Paused，但不能覆盖取消或失败。
    }

    fn create_temp_download_dir(&self) -> Result<PathBuf, (String, anyhow::Error)> {
        let comic_title = &self.comic.name;
        let chapter_title = &self.chapter_info.chapter_title;

        let temp_download_dir = self.chapter_info.get_temp_download_dir().map_err(|err| {
            let err_title = format!("`{comic_title} - {chapter_title}`获取临时下载目录失败");
            let string_chain = err.to_string_chain();
            tracing::error!(err_title, message = string_chain);
            (err_title, err)
        })?;

        self.file_writes
            .run(|| std::fs::create_dir_all(&temp_download_dir).map_err(anyhow::Error::from))
            .map_err(|err| {
                let err_title = format!(
                    "`{comic_title} - {chapter_title}`创建临时下载目录`{}`失败",
                    temp_download_dir.display()
                );
                let string_chain = err.to_string_chain();
                tracing::error!(err_title, message = string_chain);
                (err_title, err)
            })?;

        tracing::trace!(
            comic_title,
            chapter_title,
            "创建临时下载目录`{}`成功",
            temp_download_dir.display()
        );

        Ok(temp_download_dir)
    }

    async fn get_urls_with_block_num(&self, chapter_id: i64) -> Option<Vec<(String, u32)>> {
        let comic_title = &self.comic.name;
        let chapter_title = &self.chapter_info.chapter_title;
        let jm_client = self.app.get_jm_client();

        let res = tokio::try_join!(
            jm_client.get_scramble_id(chapter_id),
            jm_client.get_chapter(chapter_id)
        );

        let (scramble_id, chapter_resp_data) = match res {
            Ok(data) => data,
            Err(err) => {
                let err_title = format!("`{comic_title} - {chapter_title}`获取图片下载链接失败");
                let string_chain = err.to_string_chain();
                tracing::error!(err_title, message = string_chain);

                self.fail_with_error(err_title, &err);

                return None;
            }
        };
        // 构造图片下载链接
        let image_domain = self.app.get_config().read().get_image_domain();
        let urls_with_block_num = chapter_resp_data
            .images
            .into_iter()
            .map(|filename| -> anyhow::Result<(String, u32)> {
                let file_path = Path::new(&filename);
                let ext = file_path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(str::to_lowercase)
                    .context(format!("图片文件名`{filename}`没有有效扩展名"))?;
                let url = format!("https://{image_domain}/media/photos/{chapter_id}/{filename}");
                if ext == "gif" {
                    return Ok((url, 0));
                }
                if !matches!(ext.as_str(), "webp" | "jpg" | "jpeg" | "png") {
                    return Err(anyhow!("不支持的图片扩展名`{ext}`：{filename}"));
                }

                let filename_without_ext = file_path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .context(format!("图片文件名`{filename}`没有有效主文件名"))?;
                let block_num = calculate_block_num(scramble_id, chapter_id, filename_without_ext);
                Ok((url, block_num))
            })
            .collect::<anyhow::Result<Vec<_>>>();

        let urls_with_block_num = match urls_with_block_num {
            Ok(urls) => urls,
            Err(err) => {
                tracing::error!(comic_title, chapter_title, error = %err, "解析图片列表失败");
                self.fail_with_error("解析图片列表失败".to_string(), &err);
                return None;
            }
        };

        tracing::trace!(comic_title, chapter_title, "获取图片链接成功");

        Some(urls_with_block_num)
    }

    async fn acquire_chapter_permit(
        &self,
        has_permit: bool,
    ) -> ControlFlow<(), Option<DownloadPermit>> {
        let comic_title = &self.comic.name;
        let chapter_title = &self.chapter_info.chapter_title;

        tracing::debug!(comic_title, chapter_title, "章节开始排队");

        self.emit_download_task_update_event();
        if cfg!(target_os = "android") {
            crate::network_state::wait_for_initial_download_network(|| {
                self.app.get_config().read().download_only_wifi
            })
            .await;
        }
        let acquired = if has_permit {
            None
        } else {
            Some(self.download_manager.chapter_sem.acquire().await)
        };
        self.change_state(
            DownloadTaskState::Downloading,
            &[DownloadTaskState::Pending],
        );
        ControlFlow::Continue(acquired)
    }

    fn handle_state_change(
        &self,
        permit: &mut Option<DownloadPermit>,
        state_receiver: &mut watch::Receiver<DownloadTaskState>,
    ) -> ControlFlow<()> {
        if self.evicted.load(Ordering::Acquire) {
            if let Some(permit) = permit.take() {
                drop(permit);
            }
            return ControlFlow::Break(());
        }
        let comic_title = &self.comic.name;
        let chapter_title = &self.chapter_info.chapter_title;

        self.emit_download_task_update_event();
        let state = *state_receiver.borrow();
        match state {
            DownloadTaskState::Paused => {
                tracing::debug!(comic_title, chapter_title, "章节暂停中");
                if let Some(permit) = permit.take() {
                    drop(permit);
                }
                ControlFlow::Continue(())
            }
            DownloadTaskState::Cancelled
            | DownloadTaskState::Failed
            | DownloadTaskState::Completed => {
                tracing::debug!(comic_title, chapter_title, ?state, "章节下载任务结束");
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        }
    }

    pub(crate) fn evict_if_idle_paused(&self) -> bool {
        let _guard = self.event_lock.lock();
        if *self.state_sender.borrow() != DownloadTaskState::Paused
            || self.archiving_started.load(Ordering::Acquire)
        {
            return false;
        }
        self.evicted.store(true, Ordering::Release);
        self.file_writes.cancel();
        self.state_sender.send_modify(|_| {});
        true
    }

    pub(crate) fn change_state(
        &self,
        state: DownloadTaskState,
        allowed: &[DownloadTaskState],
    ) -> bool {
        let _guard = self.event_lock.lock();
        let current = *self.state_sender.borrow();
        if allowed.contains(&current) {
            if state == DownloadTaskState::Cancelled {
                // 等待已开始的写入完成，并禁止后台编码任务提交迟到结果；
                // 若单话 CBZ 已在释放写入锁前正式提交入库，则拒绝再转为 Cancelled，保持磁盘与完成态一致。
                self.file_writes.cancel();
                if self.packaging_committed.load(Ordering::Acquire) {
                    return false;
                }
            }
            self.state_sender.send_replace(state);
            self.publish_update();
            true
        } else {
            false
        }
    }

    pub(crate) fn pause_for_metered_network(&self) -> Option<DownloadTaskSnapshot> {
        let _guard = self.event_lock.lock();
        let current = *self.state_sender.borrow();
        if !matches!(
            current,
            DownloadTaskState::Pending | DownloadTaskState::Downloading
        ) {
            return None;
        }
        self.state_sender.send_replace(DownloadTaskState::Paused);
        Some(self.snapshot())
    }

    /// 记录当前步骤并立即推送一次状态，保证界面能看到「获取信息 / 下载中 / 校验 / 打包」。
    fn finish_packaging(&self) {
        let _guard = self.event_lock.lock();
        if matches!(
            *self.state_sender.borrow(),
            DownloadTaskState::Cancelled | DownloadTaskState::Failed | DownloadTaskState::Completed
        ) {
            return;
        }
        self.clear_recorded_failure();
        *self.stage.write() = TaskStage::Done;
        self.state_sender.send_replace(DownloadTaskState::Completed);
        self.publish_update();
    }

    pub(crate) fn set_stage(&self, stage: TaskStage) {
        let _guard = self.event_lock.lock();
        if *self.stage.read() == stage {
            return;
        }
        *self.stage.write() = stage;
        tracing::debug!(
            task_id = %self.task_id,
            comic_id = self.comic.id,
            chapter_id = self.chapter_info.chapter_id,
            stage = ?stage,
            "task_stage"
        );
        self.publish_update();
    }

    /// 把错误归类为可诊断的失败详情，并保留调用方补充的上下文。
    pub(crate) fn fail_with_error(&self, context: String, error: &anyhow::Error) {
        let stage = *self.stage.read();
        let mut failure = classify_failure(error, stage);
        failure.message = truncate_failure_message(&format!("{context}：{error:#}"));
        self.fail_with_failure(failure);
    }

    /// 图片全部下载后仍不完整：沿用第一张失败图片的类别与线路。
    pub(crate) fn fail_recorded(&self, message: String) {
        let stage = *self.stage.read();
        let mut failure = self.failure.read().clone().unwrap_or_else(|| TaskFailure {
            kind: FailureKind::Unknown,
            message: String::new(),
            retryable: is_retryable(FailureKind::Unknown, stage),
            stage,
            attempts: self.attempts.load(Ordering::Relaxed),
            line: None,
            at: now_millis(),
        });
        failure.message = truncate_failure_message(&message);
        self.fail_with_failure(failure);
    }

    fn fail_with_failure(&self, mut failure: TaskFailure) {
        let _guard = self.event_lock.lock();
        if matches!(
            *self.state_sender.borrow(),
            DownloadTaskState::Cancelled | DownloadTaskState::Failed | DownloadTaskState::Completed
        ) {
            return;
        }
        failure.stage = *self.stage.read();
        failure.attempts = self.attempts.load(Ordering::Relaxed);
        failure.at = now_millis();
        failure.message = truncate_failure_message(&failure.message);
        self.file_writes.cancel();
        *self.error_message.write() = Some(failure.message.clone());
        *self.failure.write() = Some(failure.clone());
        self.state_sender.send_replace(DownloadTaskState::Failed);
        tracing::error!(
            task_id = %self.task_id,
            comic_id = self.comic.id,
            chapter_id = self.chapter_info.chapter_id,
            stage = ?failure.stage,
            kind = ?failure.kind,
            attempt = failure.attempts,
            line = failure.line.as_deref().unwrap_or("-"),
            elapsed_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
            err = %failure.message,
            "task_failed"
        );
        self.publish_update();
    }

    pub(crate) fn record_image_error(
        &self,
        message: String,
        kind: FailureKind,
        line: Option<String>,
    ) {
        let _guard = self.event_lock.lock();
        let message = truncate_failure_message(&message);
        {
            let mut error = self.error_message.write();
            if error.is_none() {
                *error = Some(message.clone());
            }
        }
        {
            let mut failures = self.image_failures.lock();
            if let Some(count) = failures.iter_mut().find(|count| count.kind == kind) {
                count.count += 1;
            } else {
                failures.push(FailureCount { kind, count: 1 });
            }
        }
        let mut failure = self.failure.write();
        if failure.is_none() {
            let stage = *self.stage.read();
            *failure = Some(TaskFailure {
                kind,
                message,
                retryable: is_retryable(kind, stage),
                stage,
                attempts: self.attempts.load(Ordering::Relaxed),
                line,
                at: now_millis(),
            });
        }
    }

    fn clear_recorded_failure(&self) {
        *self.failure.write() = None;
        self.image_failures.lock().clear();
        *self.error_message.write() = None;
    }

    pub(crate) fn snapshot(&self) -> DownloadTaskSnapshot {
        DownloadTaskSnapshot {
            task_id: self.task_id.to_string(),
            revision: 0,
            state: *self.state_sender.borrow(),
            comic: self.comic.clone(),
            chapter_info: Box::new(self.chapter_info.as_ref().clone()),
            downloaded_img_count: self.downloaded_img_count.load(Ordering::Relaxed),
            total_img_count: self.total_img_count.load(Ordering::Relaxed),
            error_message: self.error_message.read().clone(),
            stage: *self.stage.read(),
            failure: self.failure.read().clone(),
            attempts: self.attempts.load(Ordering::Relaxed),
            image_failures: self.image_failures.lock().clone(),
        }
    }

    pub(crate) fn emit_update_event(app: &AppHandle, snapshot: DownloadTaskSnapshot) {
        let _ = DownloadTaskEvent::Update {
            chapter_id: snapshot.chapter_info.chapter_id,
            revision: snapshot.revision,
            state: snapshot.state,
            stage: snapshot.stage,
            downloaded_img_count: snapshot.downloaded_img_count,
            total_img_count: snapshot.total_img_count,
            failure: snapshot.failure,
            attempts: snapshot.attempts,
            image_failures: snapshot.image_failures,
            error_message: snapshot.error_message,
        }
        .emit(app);
    }

    pub(crate) fn publish_update(&self) {
        if let Some(snapshot) = self.download_manager.queue.update(self.snapshot()) {
            Self::emit_update_event(&self.app, snapshot);
        }
    }

    pub(crate) fn emit_download_task_update_event(&self) {
        let _guard = self.event_lock.lock();
        self.publish_update();
    }

    pub(crate) fn emit_download_task_create_event(&self) {
        let _guard = self.event_lock.lock();
        if let Some(snapshot) = self.download_manager.queue.update(self.snapshot()) {
            let _ = DownloadTaskEvent::Create(snapshot.for_display(&self.settings.download_dir))
                .emit(&self.app);
        }
    }
}

pub(super) fn should_poll_download_task(
    state: DownloadTaskState,
    has_permit: bool,
    archiving_started: bool,
) -> bool {
    match state {
        DownloadTaskState::Downloading => has_permit || archiving_started,
        DownloadTaskState::Paused | DownloadTaskState::Pending => archiving_started,
        DownloadTaskState::Cancelled | DownloadTaskState::Failed | DownloadTaskState::Completed => {
            false
        }
    }
}

async fn run_task_state_machine<DFut, AFut>(
    download_future: DFut,
    mut state_receiver: watch::Receiver<DownloadTaskState>,
    archiving_started: &AtomicBool,
    mut acquire_permit: impl FnMut(bool) -> AFut,
    mut on_state_change: impl FnMut(
        &mut Option<DownloadPermit>,
        &mut watch::Receiver<DownloadTaskState>,
    ) -> ControlFlow<()>,
) where
    DFut: std::future::Future<Output = ()>,
    AFut: std::future::Future<Output = ControlFlow<(), Option<DownloadPermit>>>,
{
    tokio::pin!(download_future);
    state_receiver.mark_changed();
    let mut permit = None;
    loop {
        let state = *state_receiver.borrow();
        let archiving = archiving_started.load(Ordering::Acquire);
        let poll_download = should_poll_download_task(state, permit.is_some(), archiving);
        let poll_acquire = state == DownloadTaskState::Pending && !archiving;
        let has_permit = permit.is_some();
        tokio::select! {
            () = &mut download_future, if poll_download => break,
            control_flow = acquire_permit(has_permit), if poll_acquire => {
                match control_flow {
                    ControlFlow::Continue(acquired) => {
                        if let Some(new_permit) = acquired {
                            permit = Some(new_permit);
                        }
                        continue;
                    }
                    ControlFlow::Break(()) => break,
                }
            },
            changed = state_receiver.changed() => {
                if changed.is_err() {
                    break;
                }
                match on_state_change(&mut permit, &mut state_receiver) {
                    ControlFlow::Continue(()) => continue,
                    ControlFlow::Break(()) => break,
                }
            }
        }
    }
}

impl Comic {
    /// 根据下载设置更新 `comic_download_dir` 与 `chapter_infos.chapter_download_dir`。
    ///
    /// 目录布局已固定为「书库目录 / 本子名 [JM本子号-章节号].cbz」的平铺结构，
    /// 不再支持用户自定义目录模板。
    pub(crate) fn apply_download_dir(&mut self, settings: &DownloadSettings) -> anyhow::Result<()> {
        if self.chapter_infos.is_empty() {
            return Err(anyhow!("没有章节信息，无法更新下载目录字段"));
        }

        let comic_dir = settings.download_dir.clone();
        for chapter_info in &mut self.chapter_infos {
            // 保留身份匹配的旧包，不迁移用户已有文件；新文件始终使用唯一 ID。
            let keep_existing = chapter_info
                .chapter_download_dir
                .as_ref()
                .is_some_and(|path| {
                    path.is_file()
                        && std::fs::canonicalize(path).is_ok_and(|path| {
                            std::fs::canonicalize(&comic_dir)
                                .is_ok_and(|root| path.starts_with(root))
                        })
                        && super::package::ensure_archive_identity(
                            path,
                            &Comic {
                                id: self.id,
                                ..Default::default()
                            },
                            chapter_info,
                        )
                        .is_ok()
                });
            if !keep_existing {
                chapter_info.chapter_download_dir =
                    Some(comic_dir.join(crate::comic_scanner::storage_cbz_filename(
                        &self.name,
                        self.id,
                        chapter_info.chapter_id,
                    )));
            }
        }

        self.comic_download_dir = Some(comic_dir);

        Ok(())
    }
}

impl ChapterInfo {
    pub(crate) fn get_temp_download_dir(&self) -> anyhow::Result<PathBuf> {
        let chapter_download_dir = self
            .chapter_download_dir
            .as_ref()
            .context("`chapter_download_dir`字段为`None`")?;

        let chapter_download_dir_name = self
            .get_chapter_download_dir_name()
            .context("获取章节下载目录名失败")?;

        let parent = chapter_download_dir.parent().context(format!(
            "`{}`的父目录不存在",
            chapter_download_dir.display()
        ))?;

        let safe_dir_name = utils::truncate_utf8_by_bytes(&chapter_download_dir_name, 120);
        let safe_dir_name = if safe_dir_name.is_empty() {
            "chapter"
        } else {
            safe_dir_name
        };
        let temp_download_dir =
            parent.join(format!(".downloading-{safe_dir_name}-{}", self.chapter_id));
        Ok(temp_download_dir)
    }
}

#[cfg(test)]
mod file_write_tests {
    use std::sync::Barrier;

    use super::*;

    #[test]
    fn root_switch_waits_for_in_flight_write_and_rejects_late_old_root_write() {
        let config = RwLock::new(crate::config::Config::default(Path::new("first")));
        let settings = DownloadSettings::from(&*config.read());
        let writes = TaskFileWrites::default();
        let entered = Barrier::new(2);
        let finish = Barrier::new(2);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                writes
                    .run(|| {
                        TaskFileWrites::write_at_root(&config, &settings, || {
                            entered.wait();
                            finish.wait();
                            Ok(())
                        })
                    })
                    .unwrap();
            });
            entered.wait();
            assert!(config.try_write().is_none());
            finish.wait();
        });

        config.write().download_dir = PathBuf::from("another library");
        assert!(writes
            .run::<()>(
                || TaskFileWrites::write_at_root(&config, &settings, || panic!(
                    "旧任务越过根目录校验"
                ))
            )
            .is_err());
        assert!(settings
            .ensure_current_root(&config.read().download_dir)
            .is_err());
        config.write().download_dir = settings.download_dir.clone();
        assert!(writes
            .run(|| TaskFileWrites::write_at_root(&config, &settings, || Ok(())))
            .is_ok());
    }

    #[test]
    fn cancelled_task_fences_late_writes_after_an_in_flight_write() {
        let writes = TaskFileWrites::default();
        let entered = Barrier::new(2);
        let finish = Barrier::new(2);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                writes
                    .run(|| {
                        entered.wait();
                        finish.wait();
                        Ok(())
                    })
                    .unwrap()
            });
            entered.wait();
            assert!(writes.cancelled.try_lock().is_none());
            scope.spawn(|| writes.cancel());
            finish.wait();
        });

        assert!(writes.is_cancelled());
        assert!(writes
            .run::<()>(|| panic!("取消后的阻塞任务仍在写文件"))
            .is_err());
    }
}

#[cfg(test)]
mod state_machine_tests {
    use super::*;
    use crate::download_scheduler::DownloadLimiter;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn pause_during_archiving_releases_permit_and_converges_to_completed() {
        let limiter = DownloadLimiter::new(1);
        let (state_sender, state_receiver) = watch::channel(DownloadTaskState::Pending);
        let archiving_started = Arc::new(AtomicBool::new(false));
        let (entered_archiving_tx, entered_archiving_rx) = oneshot::channel();
        let (finish_pack_tx, finish_pack_rx) = oneshot::channel::<()>();

        let task_archiving = Arc::clone(&archiving_started);
        let task_sender = state_sender.clone();
        let download_future = async move {
            task_archiving.store(true, Ordering::Release);
            let _ = entered_archiving_tx.send(());
            let _ = finish_pack_rx.await;
            if !matches!(
                *task_sender.borrow(),
                DownloadTaskState::Cancelled
                    | DownloadTaskState::Failed
                    | DownloadTaskState::Completed
            ) {
                task_sender.send_replace(DownloadTaskState::Completed);
            }
        };

        let machine = tokio::spawn({
            let limiter = limiter.clone();
            let archiving = Arc::clone(&archiving_started);
            let sender = state_sender.clone();
            async move {
                run_task_state_machine(
                    download_future,
                    state_receiver,
                    &archiving,
                    |has_permit| {
                        let limiter = limiter.clone();
                        let sender = sender.clone();
                        async move {
                            let acquired = if has_permit {
                                None
                            } else {
                                Some(limiter.acquire().await)
                            };
                            if *sender.borrow() == DownloadTaskState::Pending {
                                sender.send_replace(DownloadTaskState::Downloading);
                            }
                            ControlFlow::Continue(acquired)
                        }
                    },
                    |permit, receiver| match *receiver.borrow() {
                        DownloadTaskState::Paused => {
                            drop(permit.take());
                            ControlFlow::Continue(())
                        }
                        DownloadTaskState::Cancelled
                        | DownloadTaskState::Failed
                        | DownloadTaskState::Completed => ControlFlow::Break(()),
                        _ => ControlFlow::Continue(()),
                    },
                )
                .await;
            }
        });

        entered_archiving_rx.await.unwrap();
        assert_eq!(*state_sender.borrow(), DownloadTaskState::Downloading);

        // 打包期间暂停，释放章节许可。
        state_sender.send_replace(DownloadTaskState::Paused);
        let reacquired = tokio::time::timeout(std::time::Duration::from_secs(1), limiter.acquire())
            .await
            .expect("暂停打包期间应释放章节许可");
        drop(reacquired);

        // 后台打包完成后，状态机必须继续 poll 并收敛至 Completed。
        finish_pack_tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), machine)
            .await
            .expect("打包完成后任务不应卡死在 Paused")
            .unwrap();
        assert_eq!(*state_sender.borrow(), DownloadTaskState::Completed);
    }

    #[tokio::test]
    async fn cancel_during_archiving_exits_as_cancelled_and_pause_before_archiving_waits() {
        assert!(!should_poll_download_task(
            DownloadTaskState::Paused,
            false,
            false
        ));
        assert!(should_poll_download_task(
            DownloadTaskState::Paused,
            false,
            true
        ));
        assert!(!should_poll_download_task(
            DownloadTaskState::Cancelled,
            false,
            true
        ));

        let limiter = DownloadLimiter::new(1);
        let (state_sender, state_receiver) = watch::channel(DownloadTaskState::Pending);
        let archiving_started = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = oneshot::channel();
        let (_hold_tx, hold_rx) = oneshot::channel::<()>();

        let task_archiving = Arc::clone(&archiving_started);
        let task_sender = state_sender.clone();
        let download_future = async move {
            task_archiving.store(true, Ordering::Release);
            let _ = entered_tx.send(());
            let _ = hold_rx.await;
            task_sender.send_replace(DownloadTaskState::Completed);
        };

        let machine = tokio::spawn({
            let limiter = limiter.clone();
            let archiving = Arc::clone(&archiving_started);
            let sender = state_sender.clone();
            async move {
                run_task_state_machine(
                    download_future,
                    state_receiver,
                    &archiving,
                    |has_permit| {
                        let limiter = limiter.clone();
                        let sender = sender.clone();
                        async move {
                            let acquired = if has_permit {
                                None
                            } else {
                                Some(limiter.acquire().await)
                            };
                            if *sender.borrow() == DownloadTaskState::Pending {
                                sender.send_replace(DownloadTaskState::Downloading);
                            }
                            ControlFlow::Continue(acquired)
                        }
                    },
                    |permit, receiver| match *receiver.borrow() {
                        DownloadTaskState::Paused => {
                            drop(permit.take());
                            ControlFlow::Continue(())
                        }
                        DownloadTaskState::Cancelled
                        | DownloadTaskState::Failed
                        | DownloadTaskState::Completed => ControlFlow::Break(()),
                        _ => ControlFlow::Continue(()),
                    },
                )
                .await;
            }
        });

        entered_rx.await.unwrap();
        state_sender.send_replace(DownloadTaskState::Cancelled);
        tokio::time::timeout(std::time::Duration::from_secs(1), machine)
            .await
            .expect("取消应立即退出状态机")
            .unwrap();
        assert_eq!(*state_sender.borrow(), DownloadTaskState::Cancelled);
    }
}

use std::io::{Cursor, Read, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{ensure, Context};
use bytes::Bytes;
use image::ImageFormat;
use parking_lot::Mutex;
use tauri::AppHandle;
use tokio::sync::watch;

use crate::atomic_fs;
use crate::download_scheduler::DownloadPermit;
use crate::errors::classify_failure;
use crate::extensions::{AnyhowErrorToStringChain, AppHandleExt};
use crate::file_fingerprint::FileFingerprint;
use crate::image_data::{self, decode_image_limited, MAX_PAGE_BYTES};
use crate::jm_client::{is_strong_etag, ImageResponse};
use crate::types::TaskStage;

use super::download_task::{DownloadTask, TaskFileWrites};
use super::scramble::stitch_img;
use super::{DownloadManager, DownloadTaskState};

/// 单张图片的网络请求与缓冲许可状态。
///
/// 从拿到 `buffer_sem` 到网络响应读取完毕期间（含等待 `img_sem` 与重试），
/// 暂停都必须立即归还两类许可并重建 future；进入 `save_img` 后缓冲许可移交
/// 给落盘流程，在写盘结束时立即释放，既不阻塞其他章节，也不重复计数已完成页面。
#[derive(Default)]
pub(crate) struct NetworkRequestState {
    pub(crate) buffer_permit: Option<DownloadPermit>,
    pub(crate) permit: Option<DownloadPermit>,
    pub(crate) in_request: bool,
}

pub(crate) struct DownloadImgTask {
    app: AppHandle,
    download_manager: DownloadManager,
    download_task: DownloadTask,
    url: String,
    index: usize,
    temp_download_path: PathBuf,
    block_num: u32,
    cached: Option<CachedPage>,
    /// 全局图片许可与请求阶段。暂停/取消时由 `process` 立即归还许可；
    /// 若请求已经发出，还会重建下载 future，确保恢复后重新获取许可。
    network_request: Mutex<NetworkRequestState>,
}

impl DownloadImgTask {
    pub(crate) fn new(
        download_task: &DownloadTask,
        url: String,
        index: usize,
        temp_download_path: PathBuf,
        block_num: u32,
        cached: Option<CachedPage>,
    ) -> Self {
        Self {
            app: download_task.app.clone(),
            download_manager: download_task.download_manager.clone(),
            download_task: download_task.clone(),
            url,
            index,
            temp_download_path,
            block_num,
            cached,
            network_request: Mutex::new(NetworkRequestState::default()),
        }
    }

    pub(crate) async fn process(self) -> Option<VerifiedPage> {
        let mut download_img_task = Box::pin(self.download_img());

        let mut state_receiver = self.download_task.state_sender.subscribe();
        state_receiver.mark_changed();

        loop {
            let state = *state_receiver.borrow();
            // 网络许可只在请求期间持有；暂停、排队或取消时立即归还。
            // 若暂停时请求已经发出，future 会停在 await 上，必须重建它，
            // 否则恢复后会在没有许可的情况下继续下载。
            let restart = {
                let mut request = self.network_request.lock();
                release_inactive_image_permit(state, &mut request)
            };
            if restart {
                download_img_task = Box::pin(self.download_img());
            }
            tokio::select! {
                page = &mut download_img_task, if state == DownloadTaskState::Downloading => return page,
                changed = state_receiver.changed() => {
                    if changed.is_err() {
                        return None;
                    }
                    match self.handle_state_change(&mut state_receiver) {
                        ControlFlow::Continue(()) => continue,
                        ControlFlow::Break(()) => return None,
                    }
                }
            }
        }
    }

    async fn download_img(&self) -> Option<VerifiedPage> {
        let comic_title = &self.download_task.comic.name;
        let chapter_title = &self.download_task.chapter_info.chapter_title;
        let temp_download_path = &self.temp_download_path;

        let index_filename = format!("{:04}", self.index + 1);
        let client = self.app.get_jm_client();
        let candidate_domains = {
            let config = self.app.get_config();
            let cfg = config.read();
            client.image_domain_candidates(&cfg)
        };
        let has_fallbacks = candidate_domains.len() > 1;
        let max_retries = if has_fallbacks {
            candidate_domains.len().min(3) - 1
        } else {
            1
        };
        let mut active_domain = candidate_domains[0].clone();
        let primary_url = rewrite_photo_cdn_domain(&self.url, &active_domain);
        let mut current_url = primary_url.clone();

        tracing::trace!(url = %current_url, comic_title, chapter_title, "开始下载图片");

        // 限制同时持有已下载图片的任务数；网络许可只限制请求并发，
        // 这里防止多章节并发时缓冲图片随章节数放大。
        // 放入 `network_request` 以便在等待 `img_sem` 或网络传输期间暂停时能立即归还。
        let buffer_permit = self.download_manager.buffer_sem.acquire().await;
        {
            let mut request = self.network_request.lock();
            request.buffer_permit = Some(buffer_permit);
            request.in_request = true;
        }

        // CDN 偶发断流或单条图片线路不可用时自动重试：开启 `image_auto_failover` 时
        // 重试阶段自动轮转到健康的内置备用图片 CDN，避免单线故障卡死整话。
        let mut attempt = 0usize;
        let response = loop {
            let network_epoch = crate::network_state::network_epoch();
            // 全局图片并发只限制网络请求：拿到响应后立刻归还许可，
            // 后续解码、反混淆、编码与落盘不再占用其他章节的下载名额。
            let permit = self.download_manager.img_sem.acquire().await;
            {
                let mut request = self.network_request.lock();
                request.permit = Some(permit);
                request.in_request = true;
            }

            let request_started = Instant::now();
            // 仅在同源 URL 上发送缓存页的强 ETag，避免切换备用图片 CDN 后跨源发送 ETag。
            let validator = (current_url == primary_url)
                .then(|| self.cached.as_ref().map(|cached| cached.etag.as_str()))
                .flatten();
            let result = client
                .get_img_data_and_format(&current_url, validator)
                .await;
            let elapsed = request_started.elapsed();
            self.download_task.transfer_network_nanos.fetch_add(
                u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX),
                Ordering::Relaxed,
            );
            // 成功或失败都先归还网络许可，再决定重试或进入本地处理。
            self.network_request.lock().permit = None;

            match result {
                Ok(data) => {
                    client.record_image_domain_success(network_epoch, &active_domain, elapsed);
                    break data;
                }
                Err(err)
                    if attempt < max_retries
                        && !self.download_task.file_writes.is_cancelled()
                        && should_retry_image_error(&err, has_fallbacks) =>
                {
                    if is_cdn_health_degrading_error(&err) {
                        client.record_image_domain_failure(network_epoch, &active_domain);
                    }
                    attempt += 1;
                    self.download_task.attempts.fetch_add(1, Ordering::Relaxed);
                    if has_fallbacks {
                        let tail = &candidate_domains[1..];
                        let next_domain = &tail[(self.index + attempt - 1) % tail.len()];
                        let previous_url = current_url;
                        active_domain = next_domain.clone();
                        current_url = rewrite_photo_cdn_domain(&self.url, next_domain);
                        tracing::warn!(
                            from_url = %previous_url,
                            to_domain = %next_domain,
                            attempt,
                            comic_title,
                            chapter_title,
                            error = %err,
                            "图片下载失败，自动切换备用图片线路重试"
                        );
                    } else {
                        tracing::warn!(
                            url = %current_url,
                            comic_title,
                            chapter_title,
                            error = %err,
                            "图片下载失败，重试一次"
                        );
                    }
                }
                Err(err) => {
                    if is_cdn_health_degrading_error(&err) {
                        client.record_image_domain_failure(network_epoch, &active_domain);
                    }
                    {
                        let mut request = self.network_request.lock();
                        request.buffer_permit = None;
                        request.in_request = false;
                    }
                    let err_title = format!("下载图片`{current_url}`失败");
                    let string_chain = err.to_string_chain();
                    tracing::error!(err_title, message = string_chain);
                    let failure = classify_failure(&err, TaskStage::Downloading);
                    self.download_task.record_image_error(
                        format!("第 {} 张图片下载失败：{err:#}", self.index + 1),
                        failure.kind,
                        image_line(&current_url),
                    );
                    return None;
                }
            }
        };
        let url = current_url.as_str();
        // 网络接收已完成，进入本地处理/落盘：将 `in_request` 置为 false，防止落盘期间
        // 暂停导致已完成页面被重建重复计数；缓冲许可移交给 `save_img` 的 Rayon 闭包持有，
        // 直至解码、反混淆与重编码真正结束才释放，防止暂停期间新任务涌入突破内存上限。
        let buffer_permit = {
            let mut request = self.network_request.lock();
            request.in_request = false;
            request.buffer_permit.take()
        };
        let ImageResponse::Downloaded {
            data: img_data,
            format,
            etag,
        } = response
        else {
            drop(buffer_permit);
            let page = self.cached.as_ref()?.page.clone();
            self.record_page_download();
            return Some(page);
        };
        let img_data_len = img_data.len() as u64;

        tracing::trace!(url, comic_title, chapter_title, "图片成功下载到内存");

        let save_ext = saved_page_extension(format, &img_data, self.block_num);
        let save_path = temp_download_path.join(format!("{index_filename}.{save_ext}"));

        let block_num = self.block_num;
        // 保存图片（网络许可已归还，本地处理/写盘不再占用网络并发名额）
        let save_result = save_img(
            &save_path,
            block_num,
            img_data,
            format,
            self.download_task.file_writes.clone(),
            etag.map(|etag| PageValidator {
                source: source_id(url, block_num),
                etag,
            }),
            buffer_permit,
        )
        .await;
        let page = match save_result {
            Ok(metrics) => {
                self.download_task
                    .image_processing_nanos
                    .fetch_add(metrics.processing_nanos, Ordering::Relaxed);
                self.download_task
                    .image_write_nanos
                    .fetch_add(metrics.write_nanos, Ordering::Relaxed);
                metrics.page
            }
            Err(err) => {
                let err_title = format!("保存图片`{url}`失败");
                let string_chain = err.to_string_chain();
                tracing::error!(err_title, message = string_chain);
                let failure = classify_failure(&err, TaskStage::Downloading);
                self.download_task.record_image_error(
                    format!("第 {} 张图片处理或保存失败：{err:#}", self.index + 1),
                    failure.kind,
                    image_line(url),
                );
                return None;
            }
        };

        tracing::trace!(
            url,
            comic_title,
            chapter_title,
            "图片成功保存到`{}`",
            page.path.display()
        );

        // 统计实际网络接收量；命中本地页面的任务保持为 0，便于对比下载吞吐。
        self.download_task
            .downloaded_bytes
            .fetch_add(img_data_len, Ordering::Relaxed);
        self.download_manager
            .byte_per_sec
            .fetch_add(img_data_len, Ordering::Relaxed);

        self.record_page_download();
        Some(page)
    }

    fn record_page_download(&self) {
        self.download_task
            .downloaded_img_count
            .fetch_add(1, Ordering::Relaxed);
        self.download_task.emit_download_task_update_event();
    }

    fn handle_state_change(
        &self,
        state_receiver: &mut watch::Receiver<DownloadTaskState>,
    ) -> ControlFlow<()> {
        let url = &self.url;
        let comic_title = &self.download_task.comic.name;
        let chapter_title = &self.download_task.chapter_info.chapter_title;

        let state = *state_receiver.borrow();
        match state {
            DownloadTaskState::Paused => {
                tracing::trace!(comic_title, chapter_title, url, "图片暂停下载");
                ControlFlow::Continue(())
            }
            DownloadTaskState::Cancelled | DownloadTaskState::Failed => {
                tracing::trace!(comic_title, chapter_title, url, "图片取消下载");
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        }
    }
}

/// 释放非下载状态下的网络与缓冲许可；返回是否需要重建下载 future。
///
/// 请求阶段（含已拿到 `buffer_sem` 等待 `img_sem`、或网络请求已发出）仅释放许可不够：
/// future 会停在 await 上，恢复后不会再重新获取许可。返回 true 让调用方丢弃并重建 future。
/// 进入本地落盘后 `in_request` 为 false：此时释放 `buffer_permit` 但不重建 future，避免重复计数。
pub(crate) fn release_inactive_image_permit(
    state: DownloadTaskState,
    request: &mut NetworkRequestState,
) -> bool {
    if state == DownloadTaskState::Downloading {
        return false;
    }
    // watch 可能合并 Paused -> Pending 通知，不能只在观察到 Paused 时释放名额。
    let restart = request.in_request;
    request.buffer_permit = None;
    request.permit = None;
    request.in_request = false;
    restart
}

/// 封包时按同一页序和摘要读取，公共存储中的文件在验证后变化也不能混入归档。
#[derive(Debug, Clone)]
pub(crate) struct VerifiedPage {
    pub(crate) path: PathBuf,
    fingerprint: FileFingerprint,
}

impl VerifiedPage {
    fn from_encoded(path: PathBuf, bytes: &[u8]) -> anyhow::Result<Self> {
        check_page_size(bytes)?;
        Ok(Self {
            path,
            fingerprint: FileFingerprint::stream(bytes, std::io::sink())?,
        })
    }

    pub(crate) fn write_to_archive(
        &self,
        writer: impl Write,
    ) -> anyhow::Result<Option<crate::types::PageSize>> {
        let mut file = std::fs::File::open(&self.path)?;
        ensure!(
            file.metadata()?.len() == self.fingerprint.bytes,
            "章节图片在验证后发生变化"
        );
        let size = crate::page_size::size_from_opened_file(&mut file);
        let copied = FileFingerprint::stream(file.take(self.fingerprint.bytes + 1), writer)?;
        ensure!(copied == self.fingerprint, "章节图片在验证后发生变化");
        Ok(size)
    }
}

fn check_page_size(bytes: &[u8]) -> anyhow::Result<()> {
    if bytes.len() as u64 > MAX_PAGE_BYTES {
        return Err(image_data::ImageDataError::FileTooLarge {
            limit_bytes: MAX_PAGE_BYTES,
        }
        .into());
    }
    Ok(())
}

fn verify_page(path: &Path, bytes: &[u8]) -> anyhow::Result<VerifiedPage> {
    check_page_size(bytes)?;
    let format = image::guess_format(bytes)?;
    ensure!(
        ImageFormat::from_path(path).ok() == Some(format),
        "图片扩展名与实际格式不匹配"
    );
    image_data::verify_pixels(bytes, format)?;
    VerifiedPage::from_encoded(path.to_path_buf(), bytes)
}

#[derive(Debug)]
pub(crate) struct SavedImage {
    pub(crate) page: VerifiedPage,
    pub(crate) processing_nanos: u64,
    pub(crate) write_nanos: u64,
}

fn elapsed_nanos(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

const MAX_WEBP_DIMENSION: u32 = 16_384;
const MAX_JPEG_DIMENSION: u32 = 65_535;

/// 检测 RIFF WebP 字节流是否为无透明通道的纯有损（`VP8 `）图像：
/// - 简单有损容器（`VP8 ` 块）：有损；
/// - 扩展容器（`VP8X` 块）：仅当未置 Alpha（`0x10`）与 Animation（`0x02`）标志，
///   且后续块不含 `ALPH`/`VP8L`/`ANIM`/`ANMF` 并确实出现 `VP8 ` 数据块时判为有损；
/// - 无损 `VP8L`、带透明通道或动画的 WebP 均返回 `false`，保持无损编码。
fn is_lossy_webp(bytes: &[u8]) -> bool {
    if bytes.len() < 20 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    let mut pos = 12usize;
    let mut saw_lossy_vp8 = false;
    while let Some(header) = bytes.get(pos..pos + 8) {
        let fourcc = &header[0..4];
        let chunk_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let Some(payload_start) = pos.checked_add(8) else {
            break;
        };
        let Some(payload_end) = payload_start.checked_add(chunk_len) else {
            break;
        };
        let Some(payload) = bytes.get(payload_start..payload_end) else {
            break;
        };
        match fourcc {
            b"VP8X" => {
                if payload.first().is_none_or(|&flags| (flags & 0x12) != 0) {
                    return false;
                }
            }
            b"ALPH" | b"VP8L" | b"ANIM" | b"ANMF" => return false,
            b"VP8 " => saw_lossy_vp8 = true,
            _ => {}
        }
        let padded_end = payload_end.saturating_add(chunk_len & 1);
        if padded_end <= pos {
            break;
        }
        pos = padded_end;
    }
    saw_lossy_vp8
}

fn is_lossy_source(format: ImageFormat, bytes: &[u8]) -> bool {
    match format {
        ImageFormat::Jpeg => true,
        ImageFormat::WebP => is_lossy_webp(bytes),
        _ => false,
    }
}

pub(super) async fn save_img(
    save_path: &Path,
    block_num: u32,
    src_img_data: Bytes,
    src_format: ImageFormat,
    file_writes: Arc<TaskFileWrites>,
    validator: Option<PageValidator>,
    buffer_permit: Option<DownloadPermit>,
) -> anyhow::Result<SavedImage> {
    let mut path = save_path.to_path_buf();
    let process_img = move || -> anyhow::Result<SavedImage> {
        let _buffer_permit = buffer_permit;
        ensure!(
            !file_writes.is_cancelled(),
            "保存图片`{}`失败：下载任务已取消",
            path.display()
        );
        let started = Instant::now();
        let (page, output) = if src_format == ImageFormat::Gif || block_num == 0 {
            // 校验像素再保存原始字节，保留 GIF 动画及 JPEG 画质。
            (verify_page(&path, &src_img_data)?, src_img_data)
        } else {
            let lossy_source = is_lossy_source(src_format, &src_img_data);
            let mut src_img = decode_image_limited(&src_img_data)
                .context("解码图片失败")?
                .into_rgb8();
            drop(src_img_data);
            let dst_img = stitch_img(&mut src_img, block_num);
            drop(src_img);
            // 有损源（JPEG 或无透明有损 VP8/VP8X WebP）反混淆后直接编码为质量 92 的 JPEG，
            // 避免纯无损 VP8L WebP 编码器把含 DCT 量化噪点的彩漫放大数倍并拖慢移动端落盘；
            // 无损源（PNG、VP8L、带 Alpha 的 WebP）仍保持无损 WebP（超 16,384 px 回退 PNG）。
            let fits_jpeg =
                dst_img.width() <= MAX_JPEG_DIMENSION && dst_img.height() <= MAX_JPEG_DIMENSION;
            let oversized_for_webp =
                dst_img.width() > MAX_WEBP_DIMENSION || dst_img.height() > MAX_WEBP_DIMENSION;
            let mut encoded = Vec::new();
            if lossy_source && fits_jpeg {
                path.set_extension("jpg");
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 92)
                    .encode_image(&dst_img)?;
            } else if oversized_for_webp {
                path.set_extension("png");
                dst_img.write_to(&mut Cursor::new(&mut encoded), ImageFormat::Png)?;
            } else {
                path.set_extension("webp");
                dst_img.write_to(&mut Cursor::new(&mut encoded), ImageFormat::WebP)?;
            }
            if encoded.len() as u64 > MAX_PAGE_BYTES && fits_jpeg {
                for quality in [90_u8, 75_u8] {
                    encoded.clear();
                    encoded.shrink_to_fit();
                    path.set_extension("jpg");
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality)
                        .encode_image(&dst_img)?;
                    if encoded.len() as u64 <= MAX_PAGE_BYTES {
                        break;
                    }
                }
            }
            drop(dst_img);
            (
                VerifiedPage::from_encoded(path.clone(), &encoded)?,
                Bytes::from(encoded),
            )
        };
        let processing_nanos = elapsed_nanos(started);
        let started = Instant::now();
        file_writes
            .run(|| {
                atomic_fs::write(&path, output)?;
                if let Some(validator) = validator {
                    let receipt = PageReceipt { validator, fingerprint: page.fingerprint };
                    if let Err(error) = receipt.write(&path) {
                        tracing::warn!(error = %error, "无法保存图片续传凭据，下次重试将重新下载该页");
                    }
                }
                Ok(())
            })
            .with_context(|| format!("保存图片`{}`失败", path.display()))?;
        Ok(SavedImage {
            page,
            processing_nanos,
            write_nanos: elapsed_nanos(started),
        })
    };
    // 原图验证与反混淆共用 Rayon 的并行预算。
    let (sender, receiver) = tokio::sync::oneshot::channel();
    rayon::spawn(move || {
        let _ = sender.send(process_img());
    });
    receiver.await?
}

/// 判断图片请求失败是否应当重试或切换备用 CDN：
/// - 同域名重试：网络超时/连接错误、HTTP 200 传输中途断流（`is_decode`）、408/429/5xx 上游错误；
/// - 跨备用图片 CDN 容灾（`has_fallback_cdn == true`）：额外覆盖单节点返回 200 HTML 拦截/停放页
///   （`guess_format` 失败）以及边缘节点不同步或 WAF 拦截返回的 `403`/`404`。
fn should_retry_image_error(error: &anyhow::Error, has_fallback_cdn: bool) -> bool {
    if classify_failure(error, TaskStage::Downloading).retryable {
        return true;
    }
    for cause in error.chain() {
        if let Some(req_err) = cause.downcast_ref::<reqwest::Error>() {
            if req_err.is_decode() {
                return true;
            }
        }
        if has_fallback_cdn {
            if let Some(img_status) = cause.downcast_ref::<crate::jm_client::ImageHttpStatusError>()
            {
                if matches!(
                    img_status.status.as_u16(),
                    403 | 404 | 408 | 429 | 500..=599
                ) {
                    return true;
                }
            }
            if cause.downcast_ref::<image::ImageError>().is_some() {
                return true;
            }
        }
    }
    false
}

/// 哪些错误说明该图片 CDN 本身处于故障/被拦截（计入域名冷却，供后续页面自动降级）。
fn is_cdn_health_degrading_error(error: &anyhow::Error) -> bool {
    if matches!(
        classify_failure(error, TaskStage::Downloading).kind,
        crate::types::FailureKind::Network | crate::types::FailureKind::Upstream
    ) {
        return true;
    }
    error.chain().any(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_decode)
            || cause.downcast_ref::<image::ImageError>().is_some()
            || cause
                .downcast_ref::<crate::jm_client::ImageHttpStatusError>()
                .is_some_and(|s| matches!(s.status.as_u16(), 403 | 408 | 429 | 500..=599))
    })
}

/// 暂停的任务恢复下载时改用当前最新配置的图片 CDN 域名，保留 `/media/photos/...` 路径与查询串。
fn rewrite_photo_cdn_domain(original_url: &str, current_image_domain: &str) -> String {
    let domain = current_image_domain.trim();
    if domain.is_empty() || !original_url.contains("/media/photos/") {
        return original_url.to_string();
    }
    let Some((scheme, rest)) = original_url.split_once("://") else {
        return original_url.to_string();
    };
    let Some((_, path_and_query)) = rest.split_once('/') else {
        return original_url.to_string();
    };
    format!("{scheme}://{domain}/{path_and_query}")
}

/// 图片线路只保留主机名，避免带签名的完整 URL 进入失败详情和诊断包。
fn image_line(url: &str) -> Option<String> {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .filter(|host| !host.is_empty())
        .map(str::to_string)
}

pub(super) fn verified_file(path: &Path) -> anyhow::Result<VerifiedPage> {
    let file = std::fs::File::open(path)?;
    let bytes = image_data::read_limited(&file, file.metadata()?.len(), MAX_PAGE_BYTES)?;
    verify_page(path, &bytes)
}

/// 图片格式对应的落盘扩展名（原始模式按源格式保存时使用）。
fn source_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Png => "png",
        ImageFormat::WebP => "webp",
        ImageFormat::Gif => "gif",
        _ => "webp",
    }
}

/// 页面落盘扩展名，必须与实际写入的字节一致。
///
/// GIF 由 `save_img` 原样保存、不参与反混淆，扩展名恒为 `gif`；
/// 未混淆的页面保留源格式；需要反混淆时，有损源（JPEG / 无透明有损 WebP）编码为 `jpg`，
/// 无损源编码为 `webp`（超 16,384 px 时由 `save_img` 回退为 `png`）。
fn saved_page_extension(format: ImageFormat, src_bytes: &[u8], block_num: u32) -> &'static str {
    if format == ImageFormat::Gif || block_num == 0 {
        source_extension(format)
    } else if is_lossy_source(format, src_bytes) {
        "jpg"
    } else {
        "webp"
    }
}

/// 临时目录只枚举一次。每个页码优先选择最近写入且可以解码的文件。
pub(crate) fn index_saved_pages(
    dir: &Path,
    expected: usize,
) -> anyhow::Result<Vec<Option<VerifiedPage>>> {
    let mut candidates = vec![Vec::new(); expected];
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Ok(page) = stem.parse::<usize>() else {
            continue;
        };
        if page == 0
            || page > expected
            || stem != format!("{page:04}")
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        if !matches!(
            ImageFormat::from_path(&path),
            Ok(ImageFormat::Gif | ImageFormat::WebP | ImageFormat::Png | ImageFormat::Jpeg)
        ) {
            continue;
        }
        let modified = entry.metadata()?.modified().ok();
        candidates[page - 1].push((modified, path));
    }
    Ok(candidates
        .into_iter()
        .map(|mut pages| {
            pages.sort_unstable_by(|a, b| b.cmp(a));
            pages
                .into_iter()
                .find_map(|(_, path)| verified_file(&path).ok())
        })
        .collect())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct PageValidator {
    source: [u8; 32],
    etag: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PageReceipt {
    validator: PageValidator,
    fingerprint: FileFingerprint,
}

pub(crate) struct CachedPage {
    page: VerifiedPage,
    etag: String,
}

impl PageReceipt {
    fn write(&self, path: &Path) -> anyhow::Result<()> {
        atomic_fs::write(
            &path.with_extension("resume.json"),
            serde_json::to_vec(self)?,
        )
    }
}

fn source_id(url: &str, block_num: u32) -> [u8; 32] {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(&block_num.to_be_bytes());
    hash.update(url.as_bytes());
    let mut digest = [0; 32];
    digest.copy_from_slice(hash.finish().as_ref());
    digest
}

impl VerifiedPage {
    pub(crate) fn for_revalidation(self, url: &str, block_num: u32) -> Option<CachedPage> {
        // 无可信标记的旧页或损坏的回执只会降低复用率，仍可从原线路完整下载。
        let receipt = std::fs::File::open(self.path.with_extension("resume.json")).ok()?;
        let receipt: PageReceipt = serde_json::from_reader(receipt.take(4096)).ok()?;
        let PageReceipt {
            validator,
            fingerprint,
        } = receipt;
        (fingerprint == self.fingerprint
            && validator.source == source_id(url, block_num)
            && is_strong_etag(&validator.etag))
        .then_some(CachedPage {
            page: self,
            etag: validator.etag,
        })
    }
}

#[cfg(test)]
mod page_reuse_tests {
    use super::*;

    #[test]
    fn revalidation_requires_same_page_source_scrambling_and_bytes() {
        let root = std::env::temp_dir().join(format!("jm-page-validator-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("0002.png");
        let url = "https://example.test/old-page.png";
        let page = VerifiedPage::from_encoded(path.clone(), b"saved").unwrap();
        assert!(page.clone().for_revalidation(url, 4).is_none());

        let mut receipt = PageReceipt {
            validator: PageValidator {
                source: source_id(url, 4),
                etag: r#""old-bytes""#.into(),
            },
            fingerprint: page.fingerprint,
        };
        receipt.write(&path).unwrap();

        assert!(page
            .clone()
            .for_revalidation("https://example.test/inserted.png", 4)
            .is_none());
        assert!(page.clone().for_revalidation(url, 5).is_none());
        let changed = VerifiedPage::from_encoded(path.clone(), b"changed").unwrap();
        assert!(changed.for_revalidation(url, 4).is_none());
        assert_eq!(
            page.clone().for_revalidation(url, 4).unwrap().etag,
            r#""old-bytes""#
        );
        receipt.validator.etag = r#"W/"old-bytes""#.into();
        receipt.write(&path).unwrap();
        assert!(page.for_revalidation(url, 4).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod permit_release_tests {
    use super::*;

    #[test]
    fn pause_while_idle_releases_without_restart() {
        let mut request = NetworkRequestState::default();
        assert!(!release_inactive_image_permit(
            DownloadTaskState::Paused,
            &mut request
        ));
    }

    #[test]
    fn pause_mid_request_requires_future_restart() {
        let mut request = NetworkRequestState {
            buffer_permit: None,
            permit: None,
            in_request: true,
        };
        // 请求已发出时只释放许可不够：必须重建 future，恢复后才能重新获取。
        assert!(release_inactive_image_permit(
            DownloadTaskState::Paused,
            &mut request
        ));
        assert!(!request.in_request);
    }

    #[tokio::test]
    async fn pause_while_holding_buffer_permit_releases_it() {
        let buffer_limiter = crate::download_scheduler::DownloadLimiter::new(1);
        let mut request = NetworkRequestState {
            buffer_permit: Some(buffer_limiter.acquire().await),
            permit: None,
            in_request: true,
        };
        assert!(release_inactive_image_permit(
            DownloadTaskState::Paused,
            &mut request
        ));
        assert!(request.buffer_permit.is_none());
        let reacquired = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            buffer_limiter.acquire(),
        )
        .await;
        assert!(reacquired.is_ok());
    }

    #[tokio::test]
    async fn downloading_state_keeps_permit() {
        let limiter = crate::download_scheduler::DownloadLimiter::new(1);
        let mut request = NetworkRequestState {
            buffer_permit: None,
            permit: Some(limiter.acquire().await),
            in_request: true,
        };
        assert!(!release_inactive_image_permit(
            DownloadTaskState::Downloading,
            &mut request
        ));
        assert!(request.permit.is_some());
    }
}

#[cfg(test)]
mod animated_page_tests {
    use super::*;

    #[test]
    fn png_and_webp_must_decode_later_animation_frames() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        // 独立封面加两帧 16 位灰度图，验证完整扫描不要求 RGBA8 格式。
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 2, 2);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Sixteen);
            encoder.set_animated(2, 0).unwrap();
            encoder.set_sep_def_img(true).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for byte in [0, 127, 255] {
                writer.write_image_data(&[byte; 8]).unwrap();
            }
            writer.finish().unwrap();
        }
        // fdAT 标签和四字节序列号之后才是帧的压缩数据。
        let png_last_frame = png.windows(4).rposition(|tag| tag == b"fdAT").unwrap() + 8;
        // 两帧 2×2 的无损 WebP。VP8L 标签及四字节长度之后是压缩数据。
        let webp = STANDARD
            .decode(concat!(
                "UklGRoQAAABXRUJQVlA4WAoAAAACAAAAAQAAAQAAQU5JTQYAAAAAAAAAAABBTk1GKAAAAAAAAAAA",
                "AAEAAAEAAHgAAAJWUDhMDwAAAC8BQAAABxD9j/4HIqL/AQBBTk1GKAAAAAAAAAAAAAEAAAEAAHgA",
                "AABWUDhMDwAAAC8BQAAABxDR//4HIqL/AQA="
            ))
            .unwrap();
        let webp_last_frame = webp.windows(4).rposition(|tag| tag == b"VP8L").unwrap() + 8;
        for (name, mut bytes, second_frame_start) in [
            ("0001.png", png, png_last_frame),
            ("0002.webp", webp, webp_last_frame),
        ] {
            assert!(verify_page(Path::new(name), &bytes).is_ok(), "{name}");
            bytes[second_frame_start] = 0;
            assert!(
                decode_image_limited(&bytes).is_ok(),
                "first frame of {name}"
            );
            assert!(
                verify_page(Path::new(name), &bytes).is_err(),
                "later frame of {name}"
            );
        }
    }
    #[tokio::test]
    async fn gif_source_is_written_verbatim_instead_of_re_encoding() {
        let path = std::env::temp_dir().join(format!("jm-gif-{}.gif", uuid::Uuid::new_v4()));
        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            for red in [0, 255] {
                let frame = image::RgbaImage::from_pixel(2, 2, image::Rgba([red, 0, 0, 255]));
                encoder.encode_frame(image::Frame::new(frame)).unwrap();
            }
        }
        let original = gif.clone();
        save_img(
            &path,
            20,
            Bytes::from(gif),
            ImageFormat::Gif,
            Arc::new(TaskFileWrites::default()),
            None,
            None,
        )
        .await
        .unwrap();
        // GIF 原样保存，避免二次编码丢帧
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let mut truncated = original;
        truncated.truncate(truncated.len() - 5);
        assert!(save_img(
            &path,
            20,
            Bytes::from(truncated),
            ImageFormat::Gif,
            Arc::default(),
            None,
            None,
        )
        .await
        .is_err());
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod output_boundary_tests {
    use super::*;

    #[tokio::test]
    async fn raw_images_and_encoded_output_respect_reader_limits() {
        let path = std::env::temp_dir().join(format!("jm-boundary-{}.png", uuid::Uuid::new_v4()));
        let oversized = vec![0; usize::try_from(MAX_PAGE_BYTES + 1).unwrap()];
        assert!(VerifiedPage::from_encoded(path.clone(), &oversized)
            .unwrap_err()
            .is::<image_data::ImageDataError>());
        let err = save_img(
            &path,
            0,
            Bytes::from(oversized),
            ImageFormat::Png,
            Arc::default(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.is::<image_data::ImageDataError>());
        // 格式签名足以通过上游识别，但没有完整像素。
        let truncated = Bytes::from_static(b"\x89PNG\r\n\x1a\n");
        assert!(image::guess_format(&truncated).is_ok());
        assert!(save_img(
            &path,
            0,
            truncated,
            ImageFormat::Png,
            Arc::default(),
            None,
            None
        )
        .await
        .is_err());
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod save_metrics_tests {
    use super::*;

    #[tokio::test]
    async fn scrambled_page_reports_processing_time_separately_from_write() {
        let path = std::env::temp_dir().join(format!("jm-timing-{}.webp", uuid::Uuid::new_v4()));
        let mut source = Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut source, ImageFormat::Png)
            .unwrap();
        let metrics = save_img(
            &path,
            1,
            Bytes::from(source.into_inner()),
            ImageFormat::Png,
            Arc::default(),
            None,
            None,
        )
        .await
        .unwrap();
        // 反混淆路径必须先解码再编码，处理耗时会被单独统计。
        assert!(metrics.processing_nanos > 0);
        assert_eq!(
            image::guess_format(&std::fs::read(&path).unwrap()).unwrap(),
            ImageFormat::WebP
        );
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn oversized_scrambled_image_falls_back_to_png_and_passes_verify_page() {
        let root = std::env::temp_dir().join(format!("jm-tall-png-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let webp_path = root.join("0001.webp");
        let mut source = Cursor::new(Vec::new());
        image::RgbImage::new(64, 16_500)
            .write_to(&mut source, ImageFormat::Png)
            .unwrap();
        let url = "https://example.test/tall.png";
        let validator = PageValidator {
            source: source_id(url, 10),
            etag: r#""tall-etag""#.into(),
        };

        let metrics = save_img(
            &webp_path,
            10,
            Bytes::from(source.into_inner()),
            ImageFormat::Png,
            Arc::default(),
            Some(validator),
            None,
        )
        .await
        .unwrap();

        let png_path = root.join("0001.png");
        assert_eq!(metrics.page.path, png_path);
        assert!(!webp_path.exists());
        assert!(png_path.is_file());
        assert_eq!(
            image::guess_format(&std::fs::read(&png_path).unwrap()).unwrap(),
            ImageFormat::Png
        );
        let verified = verified_file(&metrics.page.path).unwrap();
        assert_eq!(
            verified.for_revalidation(url, 10).unwrap().etag,
            r#""tall-etag""#
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn oversized_jpeg_scrambled_webtoon_encodes_as_jpeg_within_page_budget() {
        let root = std::env::temp_dir().join(format!("jm-tall-jpg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let webp_path = root.join("0001.webp");
        let mut source = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut source, 85)
            .encode_image(&image::RgbImage::from_fn(64, 16_500, |x, y| {
                image::Rgb([(x * 37 + y) as u8, (y * 13) as u8, (x ^ y) as u8])
            }))
            .unwrap();

        let metrics = save_img(
            &webp_path,
            10,
            Bytes::from(source),
            ImageFormat::Jpeg,
            Arc::default(),
            None,
            None,
        )
        .await
        .unwrap();

        let jpg_path = root.join("0001.jpg");
        assert_eq!(metrics.page.path, jpg_path);
        assert!(!webp_path.exists());
        assert!(jpg_path.is_file());
        assert_eq!(
            image::guess_format(&std::fs::read(&jpg_path).unwrap()).unwrap(),
            ImageFormat::Jpeg
        );
        assert!(verified_file(&metrics.page.path).is_ok());

        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod retry_policy_tests {
    use super::*;
    use crate::jm_client::ImageHttpStatusError;
    use reqwest::StatusCode;

    #[test]
    fn only_retryable_image_errors_get_the_extra_attempt() {
        // 无备用 CDN 时，业务错误（403/404、内容下架）同源盲目重试没有意义
        let business = anyhow::anyhow!("章节不存在或已下架");
        assert!(!should_retry_image_error(&business, false));
        let status_404 = anyhow::Error::new(ImageHttpStatusError {
            status: StatusCode::NOT_FOUND,
            url: "https://cdn1.example/media/photos/1/0001.webp".to_string(),
            snippet: String::new(),
        });
        assert!(!should_retry_image_error(&status_404, false));

        // 存在备用图片 CDN 容灾候选时，单节点 403/404 或 200 HTML 拦截页允许换线重试
        assert!(should_retry_image_error(&status_404, true));
        let html_disguised =
            anyhow::Error::from(image::guess_format(b"<html>Cloudflare</html>").unwrap_err());
        assert!(!should_retry_image_error(&html_disguised, false));
        assert!(should_retry_image_error(&html_disguised, true));

        // 网络断流与 503 上游故障无论是否有备用 CDN 都值得重试
        let network = anyhow::anyhow!("连接被重置");
        assert!(should_retry_image_error(&network, false));
        let status_503 = anyhow::Error::new(ImageHttpStatusError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            url: "https://cdn1.example/media/photos/1/0001.webp".to_string(),
            snippet: "503".to_string(),
        });
        assert!(should_retry_image_error(&status_503, false));
        assert!(is_cdn_health_degrading_error(&status_503));

        // 存储错误重试只会得到同样结果
        let storage = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert!(!should_retry_image_error(&storage, false));
        assert!(!should_retry_image_error(&storage, true));
    }
}

#[cfg(test)]
mod saved_page_extension_tests {
    use super::*;

    fn sample_lossy_vp8_webp() -> Vec<u8> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        // 合法的 1×1 有损 VP8 WebP
        STANDARD
            .decode("UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA")
            .unwrap()
    }

    fn wrap_vp8x_webp(flags: u8, extra_chunks: &[(&[u8; 4], &[u8])], bitstream: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"WEBP");
        // VP8X chunk: 10 bytes payload (flags + 3 reserved + 24-bit width-1 + 24-bit height-1)
        body.extend_from_slice(b"VP8X");
        body.extend_from_slice(&10_u32.to_le_bytes());
        body.extend_from_slice(&[flags, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for (fourcc, payload) in extra_chunks {
            body.extend_from_slice(*fourcc);
            body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            body.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                body.push(0);
            }
        }
        body.extend_from_slice(bitstream);

        let mut riff = Vec::with_capacity(8 + body.len());
        riff.extend_from_slice(b"RIFF");
        riff.extend_from_slice(&(body.len() as u32).to_le_bytes());
        riff.extend_from_slice(&body);
        riff
    }

    #[test]
    fn extension_always_matches_the_bytes_actually_written() {
        let lossy_webp = sample_lossy_vp8_webp();
        let vp8_chunk = &lossy_webp[12..];
        let lossy_vp8x = wrap_vp8x_webp(0x20, &[(b"ICCP", &[1, 2, 3, 4])], vp8_chunk);
        let alpha_vp8x = wrap_vp8x_webp(0x10, &[(b"ALPH", &[0, 0])], vp8_chunk);

        let mut lossless_webp = Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut lossless_webp, ImageFormat::WebP)
            .unwrap();
        let lossless_webp = lossless_webp.into_inner();

        // GIF 原样落盘，即使 block_num 非零也不能命名为 webp/jpg
        assert_eq!(saved_page_extension(ImageFormat::Gif, b"", 0), "gif");
        assert_eq!(saved_page_extension(ImageFormat::Gif, b"", 20), "gif");
        // 未混淆页面保留源格式
        assert_eq!(saved_page_extension(ImageFormat::Jpeg, b"", 0), "jpg");
        assert_eq!(saved_page_extension(ImageFormat::Png, b"", 0), "png");
        assert_eq!(
            saved_page_extension(ImageFormat::WebP, &lossy_webp, 0),
            "webp"
        );
        // 反混淆页面：有损源（JPEG、VP8 WebP、无透明 VP8X WebP）输出 jpg；无损/透明源保持 webp
        assert_eq!(saved_page_extension(ImageFormat::Jpeg, b"", 20), "jpg");
        assert_eq!(
            saved_page_extension(ImageFormat::WebP, &lossy_webp, 20),
            "jpg"
        );
        assert_eq!(
            saved_page_extension(ImageFormat::WebP, &lossy_vp8x, 20),
            "jpg"
        );
        assert_eq!(
            saved_page_extension(ImageFormat::WebP, &alpha_vp8x, 20),
            "webp"
        );
        assert_eq!(
            saved_page_extension(ImageFormat::WebP, &lossless_webp, 20),
            "webp"
        );
        assert_eq!(saved_page_extension(ImageFormat::Png, b"", 20), "webp");
    }

    #[tokio::test]
    async fn lossy_scrambled_jpeg_and_vp8_webp_encode_as_jpg_and_resume_cleanly() {
        let root = std::env::temp_dir().join(format!("jm-lossy-deobf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        // 1. 普通尺寸有损 JPEG 反混淆 -> 0001.jpg + 续传回执 + index_saved_pages 可识别
        let mut jpeg_src = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_src, 85)
            .encode_image(&image::RgbImage::from_fn(32, 40, |x, y| {
                image::Rgb([(x * 7) as u8, (y * 5) as u8, ((x + y) * 3) as u8])
            }))
            .unwrap();
        let url_jpg = "https://cdn.example/media/photos/1/00001.jpg";
        let saved_jpg = save_img(
            &root.join("0001.jpg"),
            4,
            Bytes::from(jpeg_src),
            ImageFormat::Jpeg,
            Arc::default(),
            Some(PageValidator {
                source: source_id(url_jpg, 4),
                etag: r#""etag-jpg""#.into(),
            }),
            None,
        )
        .await
        .unwrap();
        assert_eq!(saved_jpg.page.path, root.join("0001.jpg"));
        assert_eq!(
            image::guess_format(&std::fs::read(&saved_jpg.page.path).unwrap()).unwrap(),
            ImageFormat::Jpeg
        );

        // 2. 有损 VP8 WebP 反混淆 -> 0002.jpg
        let lossy_webp = sample_lossy_vp8_webp();
        let saved_webp_lossy = save_img(
            &root.join("0002.jpg"),
            1,
            Bytes::from(lossy_webp),
            ImageFormat::WebP,
            Arc::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(saved_webp_lossy.page.path, root.join("0002.jpg"));
        assert_eq!(
            image::guess_format(&std::fs::read(&saved_webp_lossy.page.path).unwrap()).unwrap(),
            ImageFormat::Jpeg
        );

        // 3. 无损 VP8L WebP 反混淆 -> 保持 0003.webp
        let mut lossless_webp = Cursor::new(Vec::new());
        image::RgbImage::new(8, 8)
            .write_to(&mut lossless_webp, ImageFormat::WebP)
            .unwrap();
        let saved_webp_lossless = save_img(
            &root.join("0003.webp"),
            2,
            Bytes::from(lossless_webp.into_inner()),
            ImageFormat::WebP,
            Arc::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(saved_webp_lossless.page.path, root.join("0003.webp"));
        assert_eq!(
            image::guess_format(&std::fs::read(&saved_webp_lossless.page.path).unwrap()).unwrap(),
            ImageFormat::WebP
        );

        let indexed = index_saved_pages(&root, 3).unwrap();
        assert_eq!(indexed[0].as_ref().unwrap().path, root.join("0001.jpg"));
        assert_eq!(
            indexed[0]
                .clone()
                .unwrap()
                .for_revalidation(url_jpg, 4)
                .unwrap()
                .etag,
            r#""etag-jpg""#
        );
        assert_eq!(indexed[1].as_ref().unwrap().path, root.join("0002.jpg"));
        assert_eq!(indexed[2].as_ref().unwrap().path, root.join("0003.webp"));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn descramble_decode_rejects_oversized_pixel_header_before_allocating() {
        use image::ImageEncoder;
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc: u32 = 0xffff_ffff;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }

        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[0, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        png[16..20].copy_from_slice(&8001_u32.to_be_bytes());
        png[20..24].copy_from_slice(&8000_u32.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());

        let err = decode_image_limited(&png).unwrap_err();
        assert!(matches!(
            err.downcast_ref::<crate::image_data::ImageDataError>(),
            Some(crate::image_data::ImageDataError::PixelsTooLarge { .. })
        ));
    }
}

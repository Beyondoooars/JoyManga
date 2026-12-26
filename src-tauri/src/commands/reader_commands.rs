use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{anyhow, Context};
use parking_lot::Mutex;
use tauri::AppHandle;

use crate::errors::{CommandError, CommandResult};
use crate::extensions::{mime_for_image, AppHandleExt};
use crate::types::Comic;
use crate::utils;

struct CachedArchive {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    len: u64,
    archive: zip::ZipArchive<std::fs::File>,
}

/// 阅读器当前打开的 CBZ。阅读是一页一页的，单槽缓存足够，且避免长期占着文件句柄。
static ACTIVE_ARCHIVE: OnceLock<Mutex<Option<CachedArchive>>> = OnceLock::new();

fn archive_matches_target(cached_path: &Path, canonical_target: &Path) -> bool {
    cached_path == canonical_target || cached_path.starts_with(canonical_target)
}

/// 提交（重命名/覆盖）目标文件前释放占用的读句柄；只放掉匹配目标的句柄，
/// 并在单次 `ACTIVE_ARCHIVE` 持锁内完成校验与释放，避免分片锁下的 TOCTOU 竞态。
pub fn release_handle_for(target: &Path) {
    let Some(lock) = ACTIVE_ARCHIVE.get() else {
        return;
    };
    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let mut guard = lock.lock();
    if guard
        .as_ref()
        .is_some_and(|cached| archive_matches_target(&cached.path, &canonical))
    {
        guard.take();
    }
}

/// 关闭阅读器、切换书库根目录或清空缓存时主动释放当前打开的 CBZ 句柄与导入路径缓存索引。
pub fn release_all_handles() {
    if let Some(lock) = ACTIVE_ARCHIVE.get() {
        lock.lock().take();
    }
    if let Some(index_lock) = IMPORTED_CBZ_INDEX.get() {
        index_lock.lock().take();
    }
}

#[tauri::command]
#[specta::specta]
pub fn close_reader_archive() {
    release_all_handles();
}

/// 在启动时注册到 atomic_fs：提交方持有替换锁后调用，锁住「释放→改名」窗口。
pub fn install_commit_hook() {
    crate::atomic_fs::set_pre_commit_hook(release_handle_for);
}

/// 导入的 CBZ 路径集合（规范化后）。`jmimg://` 每一页都要校验路径，
/// 若每次都重读书库记录，翻页会产生大量同步读盘；这里按记录文件
/// `(mtime, 长度)` 失效。根目录也必须参与比较：`visible_imports` 以书库
/// 根目录为键，运行时切换书库位置后旧索引对新的根目录并不成立。
struct ImportedCbzIndex {
    root: PathBuf,
    fingerprint: Option<(std::time::SystemTime, u64)>,
    paths: Vec<PathBuf>,
}

static IMPORTED_CBZ_INDEX: OnceLock<Mutex<Option<ImportedCbzIndex>>> = OnceLock::new();

/// 前端读取页面图片使用的自定义协议；Android 上地址为 `http://jmimg.localhost/<path>`。
pub const IMAGE_SCHEME: &str = "jmimg";
/// 在线漫画封面代理前缀：开启手动 HTTP/SOCKS5 代理或直连封面失败时，经 Rust 客户端与本地磁盘缓存加载。
pub const ONLINE_COVER_PREFIX: &str = "__online_cover__/";
/// 在线用户头像代理前缀：开启手动 HTTP/SOCKS5 代理或直连失败时，经 Rust 客户端代理加载避免直连泄漏。
pub const ONLINE_AVATAR_PREFIX: &str = "__online_avatar__/";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ChapterNavInfo {
    pub chapter_id: i64,
    pub chapter_title: String,
    pub order: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ChapterReaderData {
    pub comic_id: i64,
    pub comic_title: String,
    pub chapter_id: i64,
    pub chapter_title: String,
    pub prev_chapter: Option<ChapterNavInfo>,
    pub next_chapter: Option<ChapterNavInfo>,
    pub total_images: usize,
    pub image_paths: Vec<String>,
    /// 与 `image_paths` 等长；`None` 表示该页尺寸不可知（文件损坏或文件头超出读取预算），
    /// 阅读器不为它预留高度。
    pub page_sizes: Vec<Option<crate::types::PageSize>>,
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_chapter_reader_data(
    app: AppHandle,
    comic_id: i64,
    chapter_id: i64,
    reader_token: Option<String>,
) -> CommandResult<ChapterReaderData> {
    tauri::async_runtime::spawn_blocking(move || match reader_token {
        Some(token) => super::library_features::read_external_comic(
            &app,
            &token,
            comic_id,
            chapter_id,
            chapter_reader_data_from_comic,
        ),
        None => chapter_reader_data_from_comic(local_comic(&app, comic_id)?, chapter_id),
    })
    .await
    .map_err(|err| CommandError::from("读取章节失败", err))?
}

pub(crate) fn local_comic(app: &AppHandle, comic_id: i64) -> CommandResult<Comic> {
    crate::library_sources::find_local_comic(app, comic_id)
        .map_err(|err| CommandError::from("读取本地漫画失败", err))
}

pub(crate) fn chapter_reader_data_from_comic(
    comic: Comic,
    chapter_id: i64,
) -> CommandResult<ChapterReaderData> {
    let mut sorted_chapters = comic.chapter_infos.clone();
    sorted_chapters.sort_by_key(|c| c.order);

    let current_index = sorted_chapters
        .iter()
        .position(|c| c.chapter_id == chapter_id)
        .ok_or_else(|| {
            CommandError::from("读取章节失败", anyhow!("未找到章节ID `{chapter_id}`"))
        })?;

    let current_chapter = &sorted_chapters[current_index];

    let nav_info = |chapter: &crate::types::ChapterInfo| ChapterNavInfo {
        chapter_id: chapter.chapter_id,
        chapter_title: chapter.chapter_title.clone(),
        order: chapter.order,
    };
    let prev_chapter = sorted_chapters[..current_index]
        .iter()
        .rev()
        .find(|chapter| chapter.is_downloaded == Some(true))
        .map(nav_info);
    let next_chapter = sorted_chapters[current_index + 1..]
        .iter()
        .find(|chapter| chapter.is_downloaded == Some(true))
        .map(nav_info);

    let chapter_target = current_chapter
        .chapter_download_dir
        .as_ref()
        .ok_or_else(|| CommandError::from("读取章节失败", anyhow!("章节尚未下载完成")))?;

    // 两个分支各自产出 (路径列表, 等长尺寸列表)，else 分支直接返回错误。
    // 尺寸与路径在构造时一一对应，前端按下标取 `pageSizes` 的契约由此保证。
    let (image_paths_str, page_sizes): (Vec<String>, Vec<Option<crate::types::PageSize>>) =
        if chapter_target.is_file() {
            // 与 read_page_bytes 的句柄协议同序：先拿替换锁再开归档，
            // 提交方「释放句柄 → 重命名」的窗口内不会被这次打开插进
            //（FUSE 下会重新触发 ETXTBSY / 覆盖写截断）。
            // 尺寸解析要逐页读文件头，归档打开的时长不可忽略，必须纳入协议。
            let _replace_guard = crate::atomic_fs::commit_guard(chapter_target);
            let file = std::fs::File::open(chapter_target)
                .context(format!("打开章节CBZ文件`{}`失败", chapter_target.display()))
                .map_err(|err| CommandError::from("读取章节图片失败", err))?;
            let mut archive = zip::ZipArchive::new(file)
                .context(format!("解析章节CBZ文件`{}`失败", chapter_target.display()))
                .map_err(|err| CommandError::from("读取章节图片失败", err))?;

            let mut img_names = crate::comic_scanner::image_entry_names(&mut archive);

            // 独立章节文件直接使用全部页面；整本合并归档按话切片，只显示本章的页面。
            let is_own_chapter_file =
                crate::comic_scanner::read_chapter_identity_from_archive(&mut archive)
                    .ok()
                    .flatten()
                    == Some((comic.id, chapter_id));
            let img_names = if is_own_chapter_file {
                img_names.sort_by(|a, b| utils::natural_cmp(a, b));
                img_names
            } else {
                let slice_order = crate::comic_scanner::read_merged_chapter_orders_from_archive(
                    &mut archive,
                    comic.id,
                )
                .get(&chapter_id)
                .copied()
                .unwrap_or(current_chapter.order);
                crate::comic_scanner::select_archive_chapter_pages(
                    &mut archive,
                    &img_names,
                    slice_order,
                )
                .ok_or_else(|| {
                    CommandError::from("读取章节失败", anyhow!("归档中没有该章节的页面"))
                })?
            };

            // 尺寸必须在把 img_names 挪走之前取：优先命中原归档自带的 pages.json，
            // 其次磁盘指纹缓存（导入/旧版书库免重读），最后现读文件头。
            // 取不到就是 None，阅读器该页不预留高度。
            let page_sizes =
                crate::page_size::resolve_archive_sizes(&mut archive, &img_names, chapter_target);

            if let Ok(canonical_cbz_path) = std::fs::canonicalize(chapter_target) {
                let (modified, len) = std::fs::metadata(&canonical_cbz_path)
                    .ok()
                    .map_or((None, 0), |m| (m.modified().ok(), m.len()));
                let active_lock = ACTIVE_ARCHIVE.get_or_init(|| Mutex::new(None));
                *active_lock.lock() = Some(CachedArchive {
                    path: canonical_cbz_path,
                    modified,
                    len,
                    archive,
                });
            }

            let chapter_target_str = chapter_target.to_string_lossy();
            let image_paths_str = img_names
                .into_iter()
                .map(|entry_name| format!("{chapter_target_str}|{entry_name}"))
                .collect::<Vec<_>>();
            (image_paths_str, page_sizes)
        } else if chapter_target.is_dir() {
            let image_paths = crate::comic_scanner::collect_page_images(chapter_target)
                .map_err(|err| CommandError::from("读取章节图片失败", err))?;

            let page_sizes = image_paths
                .iter()
                .map(|path| crate::page_size::size_from_path(path))
                .collect();
            let image_paths_str = image_paths
                .into_iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect::<Vec<_>>();
            (image_paths_str, page_sizes)
        } else {
            return Err(CommandError::from(
                "读取章节失败",
                anyhow!("章节文件不存在"),
            ));
        };

    let total_images = image_paths_str.len();
    if total_images == 0 {
        return Err(CommandError::from(
            "读取章节失败",
            anyhow!("章节中没有可阅读的图片"),
        ));
    }
    debug_assert_eq!(
        page_sizes.len(),
        total_images,
        "page_sizes 与 image_paths 必须等长（前端按下标一一对应）"
    );

    Ok(ChapterReaderData {
        comic_id: comic.id,
        comic_title: comic.name,
        chapter_id,
        chapter_title: current_chapter.chapter_title.clone(),
        prev_chapter,
        next_chapter,
        total_images,
        image_paths: image_paths_str,
        page_sizes,
    })
}

/// 切分阅读器页面标识中的 `<CBZ路径>|<条目名>`。
///
/// Linux / Android 目录名可能合法包含 `|`（如 `/storage/.../Manga|Comics/...`）：
/// - 若整个字符串本身就是磁盘上已存在的散图文件，按散图路径直接返回 `None`；
/// - 否则优先按不区分大小写的 `.cbz|` 边界切分，避免在父目录名的 `|` 处提前截断。
fn split_archive_entry(file_path: &str) -> Option<(&str, &str)> {
    if !file_path.contains('|') {
        return None;
    }
    if Path::new(file_path).is_file() {
        return None;
    }
    let bytes = file_path.as_bytes();
    for (idx, window) in bytes.windows(5).enumerate() {
        if window[0] == b'.'
            && window[1].eq_ignore_ascii_case(&b'c')
            && window[2].eq_ignore_ascii_case(&b'b')
            && window[3].eq_ignore_ascii_case(&b'z')
            && window[4] == b'|'
        {
            return Some((&file_path[..idx + 4], &file_path[idx + 5..]));
        }
    }
    file_path.rsplit_once('|')
}

/// 读取阅读器的一页，返回原始字节与 MIME。
///
/// `file_path` 有两种形态：目录书库的图片绝对路径，或 CBZ 的
/// `<归档路径>|<条目名>`。两条路径都会重新规范化并校验，防止前端传入越界路径。
fn read_page_bytes(app: &AppHandle, file_path: &str) -> anyhow::Result<(Vec<u8>, &'static str)> {
    let download_dir = app.get_config().read().download_dir.clone();
    let canonical_download_dir = std::fs::canonicalize(&download_dir)
        .with_context(|| format!("无法解析下载根目录`{}`", download_dir.display()))?;

    if let Some((cbz_path_str, entry_name)) = split_archive_entry(file_path) {
        let canonical_cbz_path = std::fs::canonicalize(cbz_path_str)
            .with_context(|| format!("无法解析CBZ路径`{cbz_path_str}`"))?;

        if !canonical_cbz_path.starts_with(&canonical_download_dir)
            && !is_imported_cbz(app, &canonical_download_dir, &canonical_cbz_path)
        {
            return Err(anyhow!("CBZ文件不在下载根目录内"));
        }

        let active_lock = ACTIVE_ARCHIVE.get_or_init(|| Mutex::new(None));
        // 与 atomic_fs::REPLACE_LOCK 同序：先替换锁再归档锁。提交方会在持有替换锁时
        // 释放归档句柄，「释放 → 重命名」之间就不会插进一次重新打开，ETXTBSY 才真正消除。
        // 读写会在此短暂互斥：常规提交是毫秒级改名，只有目标被占用时的整文件覆盖会稍慢。
        let _replace_guard = crate::atomic_fs::commit_guard(&canonical_cbz_path);
        let mut guard = active_lock.lock();
        let fingerprint = std::fs::metadata(&canonical_cbz_path)
            .ok()
            .and_then(|m| m.modified().ok().map(|modified| (modified, m.len())));
        let is_match = fingerprint
            .zip(guard.as_ref())
            .is_some_and(|((modified, len), cached)| {
                cached.path == canonical_cbz_path
                    && cached.modified == Some(modified)
                    && cached.len == len
            });
        if !is_match {
            let file = std::fs::File::open(&canonical_cbz_path)
                .with_context(|| format!("打开CBZ文件`{}`失败", canonical_cbz_path.display()))?;
            let (modified, len) = match fingerprint {
                Some((modified, len)) => (Some(modified), len),
                None => file
                    .metadata()
                    .ok()
                    .map_or((None, 0), |m| (m.modified().ok(), m.len())),
            };
            let archive = zip::ZipArchive::new(file)
                .with_context(|| format!("解析CBZ文件`{}`失败", canonical_cbz_path.display()))?;
            *guard = Some(CachedArchive {
                path: canonical_cbz_path.clone(),
                modified,
                len,
                archive,
            });
        }
        let cached = guard.as_mut().unwrap();
        let mut entry = cached
            .archive
            .by_name(entry_name)
            .with_context(|| format!("CBZ内未找到图片条目`{entry_name}`"))?;

        let declared_size = entry.size();
        let bytes = crate::image_data::read_limited(
            &mut entry,
            declared_size,
            crate::image_data::MAX_PAGE_BYTES,
        )
        .and_then(|bytes| {
            crate::image_data::validate_image(&bytes)?;
            Ok(bytes)
        })?;
        drop(entry);
        drop(guard);

        let mime = sniffed_mime(&bytes).unwrap_or_else(|| mime_for_image(Path::new(entry_name)));
        return Ok((bytes, mime));
    }

    let canonical_path = std::fs::canonicalize(file_path)
        .with_context(|| format!("无法解析图片路径`{file_path}`"))?;
    if !canonical_path.starts_with(&canonical_download_dir) {
        return Err(anyhow!("图片路径不在下载根目录内"));
    }
    let bytes = crate::image_data::read_image(&canonical_path)
        .with_context(|| format!("读取文件`{}`失败", canonical_path.display()))?;
    let mime = sniffed_mime(&bytes).unwrap_or_else(|| mime_for_image(&canonical_path));
    Ok((bytes, mime))
}

fn sniffed_mime(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::WebP => Some("image/webp"),
        image::ImageFormat::Gif => Some("image/gif"),
        _ => None,
    }
}

pub(crate) mod thumb_cache {
    use std::path::PathBuf;

    use crate::disk_cache::{source_stamp, DiskCache};

    static CACHE: DiskCache = DiskCache::new(1200, 64, "jpg", false);

    pub fn set_dir(dir: Option<PathBuf>) {
        CACHE.set_dir(dir);
    }

    pub fn dir() -> Option<PathBuf> {
        CACHE.dir()
    }

    fn key_parts(file_path: &str) -> Option<(PathBuf, (u64, u64), [u64; 1])> {
        if let Some((cbz_path, entry_name)) = super::split_archive_entry(file_path) {
            let source = PathBuf::from(cbz_path);
            let stamp = source_stamp(&source)?;
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in entry_name.as_bytes() {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            Some((source, stamp, [hash]))
        } else {
            let source = PathBuf::from(file_path);
            let stamp = source_stamp(&source)?;
            Some((source, stamp, [0]))
        }
    }

    pub fn read(file_path: &str) -> Option<Vec<u8>> {
        let (source, stamp, salt) = key_parts(file_path)?;
        let (cache_path, bytes) = CACHE.read_raw(&source, stamp, &salt)?;
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            DiskCache::touch(&cache_path);
            Some(bytes)
        } else {
            None
        }
    }

    pub fn write(file_path: &str, bytes: &[u8]) {
        if let Some((source, stamp, salt)) = key_parts(file_path) {
            CACHE.write_raw(&source, stamp, &salt, bytes);
        }
    }
}

pub(crate) mod online_cover_cache {
    use std::path::{Path, PathBuf};

    use crate::disk_cache::DiskCache;

    const MAX_ENTRIES: usize = 800;
    const PRUNE_EVERY: u32 = 32;
    const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

    static CACHE: DiskCache = DiskCache::new(MAX_ENTRIES, PRUNE_EVERY, "img", false);

    pub fn set_dir(dir: Option<PathBuf>) {
        CACHE.set_dir(dir);
    }

    pub fn dir() -> Option<PathBuf> {
        CACHE.dir()
    }

    fn fnv1a_hash(key: &str) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in key.as_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    pub fn read_key(cache_key: &str, stamp_id: u64) -> Option<Vec<u8>> {
        if cache_key.is_empty() {
            return None;
        }
        let (cache_path, bytes) =
            CACHE.read_raw(Path::new(cache_key), (stamp_id, fnv1a_hash(cache_key)), &[])?;
        if super::sniffed_mime(&bytes).is_some()
            && crate::image_data::validate_image(&bytes).is_ok()
        {
            DiskCache::touch(&cache_path);
            Some(bytes)
        } else {
            let _ = std::fs::remove_file(&cache_path);
            None
        }
    }

    pub fn write_key(cache_key: &str, stamp_id: u64, bytes: &[u8]) {
        if cache_key.is_empty() {
            return;
        }
        CACHE.write_raw(
            Path::new(cache_key),
            (stamp_id, fnv1a_hash(cache_key)),
            &[],
            bytes,
        );
        if let Some(cache_dir) = CACHE.dir() {
            CACHE.prune_with_byte_limit(&cache_dir, MAX_ENTRIES, Some(MAX_TOTAL_BYTES));
        }
    }

    pub fn read(comic_id: i64) -> Option<Vec<u8>> {
        if comic_id <= 0 {
            return None;
        }
        let key = format!("album-{comic_id}");
        let (cache_path, bytes) = CACHE.read_raw(Path::new(&key), (comic_id as u64, 0), &[])?;
        if super::sniffed_mime(&bytes).is_some()
            && crate::image_data::validate_image(&bytes).is_ok()
        {
            DiskCache::touch(&cache_path);
            Some(bytes)
        } else {
            let _ = std::fs::remove_file(&cache_path);
            None
        }
    }

    pub fn write(comic_id: i64, bytes: &[u8]) {
        if comic_id <= 0 {
            return;
        }
        let key = format!("album-{comic_id}");
        CACHE.write_raw(Path::new(&key), (comic_id as u64, 0), &[], bytes);
        if let Some(cache_dir) = CACHE.dir() {
            CACHE.prune_with_byte_limit(&cache_dir, MAX_ENTRIES, Some(MAX_TOTAL_BYTES));
        }
    }
}

pub fn parse_online_cover_comic_id(request: &tauri::http::Request<Vec<u8>>) -> Option<i64> {
    let url = tauri::Url::parse(&request.uri().to_string()).ok()?;
    let decoded = image_path_from_url(&url).ok()?;
    let id_str = decoded.strip_prefix(ONLINE_COVER_PREFIX)?;
    let id_part = id_str.split('?').next().unwrap_or(id_str);
    id_part.parse::<i64>().ok().filter(|&id| id > 0)
}

pub fn parse_online_avatar_path(request: &tauri::http::Request<Vec<u8>>) -> Option<String> {
    let url = tauri::Url::parse(&request.uri().to_string()).ok()?;
    let decoded = image_path_from_url(&url).ok()?;
    let raw = decoded.strip_prefix(ONLINE_AVATAR_PREFIX)?;
    let clean = raw
        .split('?')
        .next()
        .unwrap_or(raw)
        .trim()
        .trim_start_matches('/');
    if clean.is_empty()
        || clean.len() > 160
        || clean.contains("..")
        || clean.contains("://")
        || clean.contains('\\')
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return None;
    }
    Some(clean.to_string())
}

type OnlineAssetCell = std::sync::Arc<tokio::sync::OnceCell<Option<(&'static str, Vec<u8>)>>>;

fn online_asset_inflight_map() -> &'static Mutex<std::collections::HashMap<String, OnlineAssetCell>>
{
    static INFLIGHT: OnceLock<Mutex<std::collections::HashMap<String, OnlineAssetCell>>> =
        OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn is_online_cover_404(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<crate::jm_client::ImageHttpStatusError>()
            .is_some_and(|s| matches!(s.status.as_u16(), 404 | 410))
    })
}

async fn serve_online_asset(
    app: &AppHandle,
    flight_key: String,
    media_subpath: String,
    read_cached: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
    write_cached: impl FnOnce(&[u8]) + Send + 'static,
) -> tauri::http::Response<Vec<u8>> {
    let respond = |status: u16, mime: &str, body: Vec<u8>| {
        let cache_control = if status == 200 {
            "private, max-age=600"
        } else {
            "no-store"
        };
        tauri::http::Response::builder()
            .status(status)
            .header(tauri::http::header::CONTENT_TYPE, mime)
            .header(tauri::http::header::CACHE_CONTROL, cache_control)
            .header("X-Content-Type-Options", "nosniff")
            .body(body)
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
    };

    if let Ok(Some(cached)) = tauri::async_runtime::spawn_blocking(read_cached).await {
        if let Some(mime) = sniffed_mime(&cached) {
            return respond(200, mime, cached);
        }
    }

    let (cell, is_leader) = {
        let mut map = online_asset_inflight_map().lock();
        if let Some(existing) = map.get(&flight_key) {
            (existing.clone(), false)
        } else {
            let created = std::sync::Arc::new(tokio::sync::OnceCell::new());
            map.insert(flight_key.clone(), created.clone());
            (created, true)
        }
    };

    struct InflightCleanup {
        key: Option<String>,
    }
    impl Drop for InflightCleanup {
        fn drop(&mut self) {
            if let Some(key) = self.key.take() {
                online_asset_inflight_map().lock().remove(&key);
            }
        }
    }
    let _cleanup = InflightCleanup {
        key: is_leader.then(|| flight_key.clone()),
    };

    let app_clone = app.clone();
    let result = cell
        .get_or_init(|| async move {
            static ONLINE_COVER_SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
            let sem = ONLINE_COVER_SEM.get_or_init(|| tokio::sync::Semaphore::new(12));
            let _permit = sem.acquire().await.ok()?;

            let client = app_clone.get_jm_client();
            let started_epoch = crate::network_state::network_epoch();
            let domains = {
                let config = app_clone.get_config();
                let cfg = config.read();
                client
                    .image_domain_candidates(&cfg)
                    .into_iter()
                    .take(3)
                    .collect::<Vec<_>>()
            };

            let mut saw_not_found = false;
            let mut write_fn = Some(write_cached);
            for domain in domains {
                let current_epoch = crate::network_state::network_epoch();
                let active_domain = if current_epoch != started_epoch {
                    let config = app_clone.get_config();
                    let cfg = config.read();
                    cfg.get_image_domain()
                } else {
                    domain
                };
                let url = format!("https://{active_domain}/{media_subpath}");
                let req_started = std::time::Instant::now();
                match client.get_online_cover_bytes(&url).await {
                    Ok(data) => {
                        let data_vec = data.to_vec();
                        let writer = write_fn.take();
                        let verified = tauri::async_runtime::spawn_blocking(move || {
                            let mime = sniffed_mime(&data_vec)?;
                            // 完整解码校验像素与尺寸上限，杜绝半截残缺 JPEG 或像素炸弹永久污染缓存。
                            crate::image_data::decode_image_limited(&data_vec).ok()?;
                            if let Some(w) = writer {
                                w(&data_vec);
                            }
                            Some((mime, data_vec))
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some((mime, valid_bytes)) = verified {
                            client.record_image_domain_success(
                                current_epoch,
                                &active_domain,
                                req_started.elapsed(),
                            );
                            return Some((mime, valid_bytes));
                        }
                        client.record_image_domain_failure(current_epoch, &active_domain);
                    }
                    Err(err) => {
                        if is_online_cover_404(&err) {
                            if saw_not_found {
                                break;
                            }
                            saw_not_found = true;
                        } else {
                            client.record_image_domain_failure(current_epoch, &active_domain);
                        }
                    }
                }
                if current_epoch != started_epoch {
                    break;
                }
            }
            None
        })
        .await;

    match result {
        Some((mime, bytes)) => respond(200, mime, bytes.clone()),
        None => respond(
            404,
            "text/plain; charset=utf-8",
            b"cover unavailable".to_vec(),
        ),
    }
}

pub async fn serve_online_cover(app: &AppHandle, comic_id: i64) -> tauri::http::Response<Vec<u8>> {
    serve_online_asset(
        app,
        format!("album-{comic_id}"),
        format!("media/albums/{comic_id}_3x4.jpg"),
        move || online_cover_cache::read(comic_id),
        move |bytes| online_cover_cache::write(comic_id, bytes),
    )
    .await
}

pub async fn serve_online_avatar(
    app: &AppHandle,
    avatar_rel_path: String,
) -> tauri::http::Response<Vec<u8>> {
    let key_read = format!("avatar-{avatar_rel_path}");
    let key_write = key_read.clone();
    serve_online_asset(
        app,
        key_read.clone(),
        format!("media/users/{avatar_rel_path}"),
        move || online_cover_cache::read_key(&key_read, 0),
        move |bytes| online_cover_cache::write_key(&key_write, 0, bytes),
    )
    .await
}

/// 判断 CBZ 是否来自「导入」：书库记录里登记过的外部归档。
///
/// 阅读时每页都会调用，所以结果按记录文件的修改时间缓存，避免逐页同步读盘。
fn is_imported_cbz(app: &AppHandle, canonical_root: &Path, cbz_path: &Path) -> bool {
    let catalog_path = crate::library_catalog::catalog_path(app);
    let index_lock = IMPORTED_CBZ_INDEX.get_or_init(|| Mutex::new(None));
    is_imported_cbz_in_catalog(&catalog_path, canonical_root, cbz_path, index_lock)
}

fn is_imported_cbz_in_catalog(
    catalog_path: &Path,
    canonical_root: &Path,
    cbz_path: &Path,
    index_lock: &Mutex<Option<ImportedCbzIndex>>,
) -> bool {
    let fingerprint = std::fs::metadata(catalog_path)
        .ok()
        .and_then(|meta| meta.modified().ok().map(|modified| (modified, meta.len())));
    // 调用方已规范化过书库根目录，直接用它作缓存键：既省一次 canonicalize，
    // 也避免目录暂时不可访问时键在「规范化/原始」两种形式间摆动导致缓存反复失效。
    let mut guard = index_lock.lock();
    let stale = guard
        .as_ref()
        .is_none_or(|index| index.fingerprint != fingerprint || index.root != canonical_root);
    if stale {
        let loaded = {
            let _guard = crate::library_catalog::CATALOG_LOCK.lock();
            crate::library_catalog::LibraryCatalog::load(catalog_path)
        };
        let imported = match loaded {
            Ok(catalog) => catalog
                .visible_imports(canonical_root)
                .into_iter()
                .map(|record| record.path)
                .collect::<Vec<_>>(),
            Err(error) => {
                tracing::warn!(error = %error, "读取书库记录失败，导入归档校验将回退");
                return false;
            }
        };
        *guard = Some(ImportedCbzIndex {
            root: canonical_root.to_path_buf(),
            fingerprint,
            paths: imported,
        });
    }
    guard
        .as_ref()
        .is_some_and(|index| index.paths.iter().any(|path| path == cbz_path))
}

/// 解码图片协议地址里的页面标识。
///
/// 前端发出的是 `http://jmimg.localhost/<百分号编码的页面标识>`，wry 会把主机名
/// 改写成自定义 scheme，于是这里收到 `jmimg://localhost/<页面标识>`。
/// 页面标识沿用了原命令的格式：目录页面是绝对路径，CBZ 页面是 `归档路径|条目名`。
fn image_path_from_url(url: &tauri::Url) -> anyhow::Result<String> {
    anyhow::ensure!(url.scheme() == IMAGE_SCHEME, "图片地址协议不匹配");
    let encoded = url.path().trim_start_matches('/');
    percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .context("图片地址不是有效的 UTF-8")
        .map(|decoded| decoded.into_owned())
}

const MAX_LAST_IMAGE_ERRORS: usize = 64;
static LAST_IMAGE_ERRORS: OnceLock<Mutex<indexmap::IndexMap<String, String>>> = OnceLock::new();

fn last_image_errors() -> &'static Mutex<indexmap::IndexMap<String, String>> {
    LAST_IMAGE_ERRORS.get_or_init(|| Mutex::new(indexmap::IndexMap::new()))
}

fn record_image_error(file_path: &str, message: &str) {
    let mut errors = last_image_errors().lock();
    errors.shift_remove(file_path);
    while errors.len() >= MAX_LAST_IMAGE_ERRORS {
        errors.shift_remove_index(0);
    }
    errors.insert(file_path.to_string(), message.to_string());
}

fn clear_image_error(file_path: &str) {
    if let Some(lock) = LAST_IMAGE_ERRORS.get() {
        lock.lock().shift_remove(file_path);
    }
}

fn classify_image_error(error: &anyhow::Error) -> (u16, &'static str, String) {
    if let Some(limit_error) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::image_data::ImageDataError>())
    {
        return match limit_error {
            crate::image_data::ImageDataError::FileTooLarge { limit_bytes } => (
                413,
                "file-too-large",
                format!(
                    "图片体积超过限制（上限 {} MB）",
                    (*limit_bytes / 1024 / 1024).max(1)
                ),
            ),
            crate::image_data::ImageDataError::PixelsTooLarge { max_pixels, .. } => (
                413,
                "pixels-too-large",
                format!("图片像素超过限制（上限 {} 万像素）", max_pixels / 10_000),
            ),
            crate::image_data::ImageDataError::InvalidImage(_) => (
                422,
                "invalid-image",
                "图片无法解码，文件可能已损坏".to_string(),
            ),
        };
    }
    if error
        .chain()
        .any(|cause| cause.downcast_ref::<image::ImageError>().is_some())
    {
        return (
            422,
            "invalid-image",
            "图片无法解码，文件可能已损坏".to_string(),
        );
    }
    (404, "read-error", "图片文件不存在或无法读取".to_string())
}

/// 查询最近一次 `jmimg://` 读取失败的可读原因，供阅读器在 `<img>` `@error` 时区分
/// 「图片尺寸或体积超限」与「文件损坏」。纯内存查询，不重新读取磁盘。
#[tauri::command]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)]
pub fn get_reader_image_error(file_path: String) -> Option<String> {
    LAST_IMAGE_ERRORS
        .get()
        .and_then(|lock| lock.lock().get(&file_path).cloned())
}

/// `jmimg://` 协议处理器：直接返回图片字节，省掉 base64 编码与 IPC 往返。
pub fn serve_image(
    app: &AppHandle,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let respond = |status: u16, mime: &str, error_code: Option<&str>, body: Vec<u8>| {
        let cache_control = if status == 200 {
            // 与 ReaderDialog 的预取及重试（`?retry=` 绕过缓存）配合：
            // 仅缓存成功响应；错误响应一律 no-store，避免超限或临时占用被长期缓存。
            "private, max-age=300"
        } else {
            "no-store"
        };
        let mut builder = tauri::http::Response::builder()
            .status(status)
            .header(tauri::http::header::CONTENT_TYPE, mime)
            .header(tauri::http::header::CACHE_CONTROL, cache_control)
            .header("X-Content-Type-Options", "nosniff");
        if let Some(code) = error_code {
            builder = builder.header("X-JoyManga-Image-Error", code);
        }
        builder
            .body(body)
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
    };
    let url = match tauri::Url::parse(&request.uri().to_string()) {
        Ok(url) => url,
        Err(error) => {
            tracing::warn!(error = %error, "解析图片协议地址失败");
            return respond(
                400,
                "text/plain; charset=utf-8",
                None,
                b"bad request".to_vec(),
            );
        }
    };
    let file_path = match image_path_from_url(&url) {
        Ok(file_path) => file_path,
        Err(error) => {
            tracing::warn!(error = %error, "解析图片协议路径失败");
            return respond(
                400,
                "text/plain; charset=utf-8",
                None,
                b"bad request".to_vec(),
            );
        }
    };
    let thumbnail = url
        .query_pairs()
        .any(|(key, value)| key == "thumb" && value == "1");
    let result = if thumbnail {
        if let Some(cached_jpeg) = thumb_cache::read(&file_path) {
            Ok((cached_jpeg, "image/jpeg"))
        } else {
            // 同时只读取和解码一张预览原图，浏览器和协议响应只接收缩小后的 JPEG。
            static THUMBNAIL_DECODE: Mutex<()> = Mutex::new(());
            let _guard = THUMBNAIL_DECODE.lock();
            if let Some(cached_jpeg) = thumb_cache::read(&file_path) {
                Ok((cached_jpeg, "image/jpeg"))
            } else {
                read_page_bytes(app, &file_path).and_then(|(bytes, _)| {
                    let image = crate::image_data::decode_image_limited(&bytes)?;
                    let encoded = crate::image_data::encode_thumbnail(&image)?;
                    thumb_cache::write(&file_path, &encoded);
                    Ok((encoded, "image/jpeg"))
                })
            }
        }
    } else {
        read_page_bytes(app, &file_path)
    };
    match result {
        Ok((bytes, mime)) => {
            if !thumbnail {
                clear_image_error(&file_path);
            }
            respond(200, mime, None, bytes)
        }
        Err(error) => {
            let (status, code, user_message) = classify_image_error(&error);
            if !thumbnail {
                record_image_error(&file_path, &user_message);
            }
            tracing::warn!(status, code, error = %error, "读取阅读器图片失败");
            respond(
                status,
                "text/plain; charset=utf-8",
                Some(code),
                user_message.into_bytes(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ChapterInfo;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn image_url_decodes_percent_encoded_page_identity() {
        // 前端用 encodeURIComponent 编码：`/`、空格、`|`、中文都变成 %XX
        let url = tauri::Url::parse(
            "jmimg://localhost/%2Fstorage%2Femulated%2F0%2F%E6%BC%AB%E7%94%BB%20%E7%AC%AC1%E8%AF%9D%2F001.jpg",
        )
        .unwrap();
        assert_eq!(
            image_path_from_url(&url).unwrap(),
            "/storage/emulated/0/漫画 第1话/001.jpg"
        );

        let cbz = tauri::Url::parse("jmimg://localhost/a.cbz%7C001.jpg").unwrap();
        assert_eq!(image_path_from_url(&cbz).unwrap(), "a.cbz|001.jpg");
    }

    #[test]
    fn image_url_rejects_other_schemes() {
        let url = tauri::Url::parse("http://localhost/a.cbz").unwrap();
        assert!(image_path_from_url(&url).is_err());
    }

    #[test]
    fn online_cover_url_parses_only_positive_numeric_comic_ids() {
        let valid = tauri::http::Request::builder()
            .uri("jmimg://localhost/__online_cover__%2F350234")
            .body(Vec::new())
            .unwrap();
        assert_eq!(parse_online_cover_comic_id(&valid), Some(350234));

        let unencoded = tauri::http::Request::builder()
            .uri("jmimg://localhost/__online_cover__/422866")
            .body(Vec::new())
            .unwrap();
        assert_eq!(parse_online_cover_comic_id(&unencoded), Some(422866));

        for invalid_uri in [
            "jmimg://localhost/__online_cover__/0",
            "jmimg://localhost/__online_cover__/-12",
            "jmimg://localhost/__online_cover__/350234/../../etc",
            "jmimg://localhost/storage/emulated/0/book.cbz",
        ] {
            let req = tauri::http::Request::builder()
                .uri(invalid_uri)
                .body(Vec::new())
                .unwrap();
            assert_eq!(parse_online_cover_comic_id(&req), None, "{invalid_uri}");
        }
    }

    #[test]
    fn split_archive_entry_handles_pipe_characters_in_parent_directories() {
        assert_eq!(
            split_archive_entry("/storage/emulated/0/Manga|Comics/Book.CBZ|[01] Ch1/0001.jpg"),
            Some((
                "/storage/emulated/0/Manga|Comics/Book.CBZ",
                "[01] Ch1/0001.jpg"
            ))
        );
        #[cfg(not(windows))]
        {
            let dir = std::env::temp_dir().join(format!("jm-pipe|dir-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let img = dir.join("0001.jpg");
            std::fs::write(&img, b"img").unwrap();
            assert_eq!(split_archive_entry(img.to_str().unwrap()), None);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn merged_flat_cbz_reader_uses_each_chapters_file_and_skips_undownloaded_gaps() {
        let root = std::env::temp_dir().join(format!("jm-reader-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let comic = Comic {
            id: 100,
            name: "测试漫画".into(),
            chapter_infos: (1..=3)
                .map(|order| ChapterInfo {
                    chapter_id: 100 + order,
                    chapter_title: format!("第{order}话"),
                    order,
                    is_downloaded: None,
                    chapter_download_dir: None,
                })
                .collect(),
            ..Comic::default()
        };
        let mut paths = Vec::new();
        for chapter in [&comic.chapter_infos[0], &comic.chapter_infos[2]] {
            let path = root.join(crate::comic_scanner::cbz_filename(
                &comic.name,
                comic.id,
                &chapter.chapter_title,
                chapter.chapter_id,
                chapter.order,
                comic.chapter_infos.len(),
            ));
            let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            archive
                .start_file("元数据.json", SimpleFileOptions::default())
                .unwrap();
            archive
                .write_all(&serde_json::to_vec(&comic).unwrap())
                .unwrap();
            archive
                .start_file("0001.jpg", SimpleFileOptions::default())
                .unwrap();
            archive.write_all(b"test-image").unwrap();
            archive.finish().unwrap();
            paths.push(path);
        }
        let merged = crate::library_sources::scan_downloaded_comics(&root)
            .unwrap()
            .comics
            .remove(0);
        let first = chapter_reader_data_from_comic(merged.clone(), 101).unwrap();
        let third = chapter_reader_data_from_comic(merged, 103).unwrap();
        assert!(first.image_paths[0].starts_with(paths[0].to_str().unwrap()));
        assert!(third.image_paths[0].starts_with(paths[1].to_str().unwrap()));
        assert_eq!(first.next_chapter.unwrap().chapter_id, 103);
        assert_eq!(third.prev_chapter.unwrap().chapter_id, 101);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn image_errors_classify_limits_corruption_and_missing_distinctly() {
        let too_large = anyhow::Error::new(crate::image_data::ImageDataError::FileTooLarge {
            limit_bytes: 32 * 1024 * 1024,
        })
        .context("包装上下文");
        let (status, code, msg) = classify_image_error(&too_large);
        assert_eq!(status, 413);
        assert_eq!(code, "file-too-large");
        assert!(msg.contains("32 MB"));

        let too_many_pixels =
            anyhow::Error::new(crate::image_data::ImageDataError::PixelsTooLarge {
                width: 9000,
                height: 8000,
                max_pixels: 64_000_000,
            });
        let (status, code, msg) = classify_image_error(&too_many_pixels);
        assert_eq!(status, 413);
        assert_eq!(code, "pixels-too-large");
        assert!(msg.contains("6400 万像素"));

        let invalid = anyhow::Error::new(crate::image_data::ImageDataError::InvalidImage(
            "bad".into(),
        ));
        let (status, code, msg) = classify_image_error(&invalid);
        assert_eq!(status, 422);
        assert_eq!(code, "invalid-image");
        assert!(msg.contains("无法解码"));

        let (status, code, _) = classify_image_error(&anyhow::anyhow!("missing"));
        assert_eq!(status, 404);
        assert_eq!(code, "read-error");
    }

    #[test]
    fn get_reader_image_error_returns_recorded_message() {
        let key = format!("test-path-{}", uuid::Uuid::new_v4());
        record_image_error(&key, "图片像素超过限制");
        assert_eq!(
            get_reader_image_error(key.clone()).as_deref(),
            Some("图片像素超过限制")
        );
        clear_image_error(&key);
        assert!(get_reader_image_error(key).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn imported_cbz_load_failure_does_not_poison_cache_and_recovers_when_readable() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!("jm-imported-cache-{}", uuid::Uuid::new_v4()));
        let library = root.join("library");
        let imported = root.join("outside.cbz");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(&imported, b"cbz").unwrap();
        let canonical_root = std::fs::canonicalize(&library).unwrap();
        let canonical_cbz = std::fs::canonicalize(&imported).unwrap();

        let catalog_path = root.join(".library.json");
        let mut catalog = crate::library_catalog::LibraryCatalog::default();
        catalog.register(&canonical_root, &canonical_cbz).unwrap();
        catalog.save(&catalog_path).unwrap();

        let index_lock = Mutex::new(None);
        // 锁住 catalog 文件模拟短暂读取失败
        let exclusive = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&catalog_path)
            .unwrap();
        assert!(!is_imported_cbz_in_catalog(
            &catalog_path,
            &canonical_root,
            &canonical_cbz,
            &index_lock
        ));
        assert!(
            index_lock.lock().is_none(),
            "读取失败时绝不能将空列表写入缓存"
        );

        // 释放锁（不改变文件 mtime 与长度）后必须能恢复放行
        drop(exclusive);
        assert!(is_imported_cbz_in_catalog(
            &catalog_path,
            &canonical_root,
            &canonical_cbz,
            &index_lock
        ));
        assert!(index_lock.lock().is_some());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn external_single_folder_cbz_opens_all_pages_in_reader() {
        let root = std::env::temp_dir().join(format!("jm-ext-reader-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let cbz_path = root.join("[2024] Author.cbz");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&cbz_path).unwrap());
            for entry in ["[2024] Author/001.jpg", "[2024] Author/002.jpg"] {
                zip.start_file(entry, SimpleFileOptions::default()).unwrap();
                zip.write_all(b"page").unwrap();
            }
            zip.finish().unwrap();
        }
        let mut catalog = crate::library_catalog::LibraryCatalog::default();
        let (id, _) = catalog.register(&root, &cbz_path).unwrap();
        let record = catalog.visible_imports(&root).into_iter().next().unwrap();
        assert_eq!(record.id, id);
        let comic = crate::library_catalog::registered_cbz_comic(&record).unwrap();
        let chapter_id = comic.chapter_infos[0].chapter_id;
        let data = chapter_reader_data_from_comic(comic, chapter_id).unwrap();
        assert_eq!(data.total_images, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parse_online_avatar_and_cover_requests_validate_and_reject_traversal() {
        let build_req = |encoded_path: &str| {
            tauri::http::Request::builder()
                .uri(format!("jmimg://localhost/{encoded_path}"))
                .body(Vec::new())
                .unwrap()
        };

        let cover_req = build_req("__online_cover__%2F350234?retry=2");
        assert_eq!(super::parse_online_cover_comic_id(&cover_req), Some(350234));

        let avatar_req = build_req("__online_avatar__%2Fsub%2F123_avatar.jpg?retry=1");
        assert_eq!(
            super::parse_online_avatar_path(&avatar_req).as_deref(),
            Some("sub/123_avatar.jpg")
        );

        for invalid in [
            "__online_avatar__%2F..%2Fsecret.png",
            "__online_avatar__%2Fhttps%3A%2F%2Fevil.example%2Fa.png",
            "__online_avatar__%2F",
            "__online_avatar__%2Fbad%5Cpath.jpg",
        ] {
            let req = build_req(invalid);
            assert!(
                super::parse_online_avatar_path(&req).is_none(),
                "expected invalid avatar request to be rejected: {invalid}"
            );
        }
    }
}

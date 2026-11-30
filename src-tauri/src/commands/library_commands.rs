use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{ensure, Context};
use indexmap::IndexMap;
use tauri::{AppHandle, Manager};

use crate::comic_scanner::is_library_storage_error;
use crate::errors::{CommandError, CommandErrorKind, CommandResult};
use crate::extensions::{AnyhowErrorToStringChain, PathIsCbz};
use crate::library_catalog::{
    CommittedBookLocation, DownloadedLibraryCache, LibraryScanTicket, LIBRARY_SCAN_ATTEMPTS,
};
use crate::types::Comic;

/// 书库扫描结果：漫画列表 + 扫描过程中被跳过的项。
///
/// 单独返回原因而不是只打日志：书库页拿到空列表时，用户看到的永远是「暂无漫画」，
/// 而真正的原因（某个 CBZ 损坏、目录不可读）只留在日志里，等于无法排查。
#[derive(Debug, Default)]
pub(crate) struct LibraryScan {
    pub comics: Vec<Comic>,
    pub skipped: Vec<String>,
    pub(crate) io_gap: Option<String>,
    file_order: HashMap<i64, ScanFileOrder>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ScanFileOrder {
    modified: Reverse<SystemTime>,
    path: PathBuf,
}

impl ScanFileOrder {
    fn new(path: PathBuf) -> Self {
        let modified = path
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        Self {
            modified: Reverse(modified),
            path,
        }
    }
}

impl LibraryScan {
    pub(crate) fn require_archive_completeness(&self) -> anyhow::Result<()> {
        if let Some(reason) = self.io_gap.as_ref().or_else(|| self.skipped.first()) {
            anyhow::bail!("书库扫描未能核验全部来源，请恢复存储或归档后重试：{reason}");
        }
        Ok(())
    }

    fn record_skip(&mut self, message: String, affects_path_index: bool) {
        if affects_path_index {
            self.io_gap.get_or_insert_with(|| message.clone());
        }
        tracing::warn!(message, "书库扫描跳过一项");
        self.skipped.push(message);
    }

    fn record_file_error(&mut self, path: &Path, error: &anyhow::Error) {
        self.record_skip(
            format!("{}：{}", path.display(), error.to_string_chain()),
            is_library_storage_error(error),
        );
    }

    fn into_downloaded_snapshot(
        self,
        root: PathBuf,
        revision: u64,
    ) -> CommandResult<DownloadedLibrarySnapshot> {
        let complete = self.io_gap.is_none();
        if let Some(error) = self.io_gap.filter(|_| self.comics.is_empty()) {
            return Err(CommandError::with_kind(
                "读取本地书库失败",
                anyhow::anyhow!(error)
                    .context("扫描未完整，尚未确认任何可见漫画。请检查存储后重试"),
                CommandErrorKind::Storage,
            ));
        }
        Ok(DownloadedLibrarySnapshot {
            comics: self.comics,
            complete,
            root,
            revision,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, specta::Type)]
pub struct DownloadedLibrarySnapshot {
    pub comics: Vec<Comic>,
    /// 只有完整扫描才能确认未列出的漫画未下载。
    pub complete: bool,
    pub root: PathBuf,
    /// 目录枚举开始时的缓存代际，用于确认导入事件是否已经反映在列表中。
    pub revision: u64,
}

#[allow(clippy::too_many_lines)]
#[tauri::command(async)]
#[specta::specta]
pub async fn get_downloaded_comics(app: AppHandle) -> CommandResult<DownloadedLibrarySnapshot> {
    current_library_response(app, "读取本地书库失败", |app, ticket| {
        scan_and_publish(app, ticket, false)
            .map_err(|error| library_storage_error(&ticket.root, error))?
            .map(|scan| scan.into_downloaded_snapshot(ticket.root.clone(), ticket.generation))
            .transpose()
    })
    .await
}

fn library_storage_error(root: &Path, error: std::io::Error) -> CommandError {
    CommandError::with_kind(
        "读取本地书库失败",
        anyhow::Error::new(error).context(format!("无法读取书库目录 `{}`", root.display())),
        CommandErrorKind::Storage,
    )
}

/// 只应答当前代际的结果和错误。耗尽后让调用方保留旧快照并允许重试。
async fn current_library_response<T: Send + 'static>(
    app: AppHandle,
    title: &str,
    operation: impl Fn(&AppHandle, &LibraryScanTicket) -> CommandResult<Option<T>>
        + Copy
        + Send
        + 'static,
) -> CommandResult<T> {
    for _ in 0..LIBRARY_SCAN_ATTEMPTS {
        let worker = app.clone();
        let (ticket, response) = tauri::async_runtime::spawn_blocking(move || {
            let ticket = worker.state::<DownloadedLibraryCache>().begin(&worker);
            let response = operation(&worker, &ticket);
            (ticket, response)
        })
        .await
        .map_err(|error| CommandError::from(title, error))?;
        if app.state::<DownloadedLibraryCache>().is_current(&ticket) {
            if let Some(response) = response? {
                return Ok(response);
            }
        }
    }
    Err(CommandError::from(
        title,
        anyhow::anyhow!("扫描期间书库有更新，请重试"),
    ))
}

pub(crate) fn find_local_comic(app: &AppHandle, comic_id: i64) -> anyhow::Result<Comic> {
    lookup_local_comic(app, None, comic_id, LocalComicLookup::Visible).map(|(comic, _)| comic)
}

pub(crate) fn find_local_comic_at(
    app: &AppHandle,
    root: &Path,
    comic_id: i64,
    include_removed: bool,
) -> anyhow::Result<(Comic, LibraryScanTicket)> {
    let lookup = if include_removed {
        LocalComicLookup::IncludeRemoved
    } else {
        LocalComicLookup::Visible
    };
    lookup_local_comic(app, Some(root), comic_id, lookup)
}

pub(crate) fn find_archive_comic_at(
    app: &AppHandle,
    root: &Path,
    comic_id: i64,
) -> anyhow::Result<(Comic, LibraryScanTicket)> {
    lookup_local_comic(app, Some(root), comic_id, LocalComicLookup::Archive)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalComicLookup {
    Visible,
    IncludeRemoved,
    Archive,
}

/// 删除流程允许定位已隐藏的漫画。正常路径命中缓存或只扫描一次，失效最多补扫一次。
fn lookup_local_comic(
    app: &AppHandle,
    expected_root: Option<&Path>,
    comic_id: i64,
    lookup: LocalComicLookup,
) -> anyhow::Result<(Comic, LibraryScanTicket)> {
    let cache = app.state::<DownloadedLibraryCache>();
    for _ in 0..LIBRARY_SCAN_ATTEMPTS {
        let ticket = cache.begin(app);
        ensure!(
            expected_root.is_none_or(|root| root == ticket.root),
            "书库目录已切换，请重新选择漫画"
        );
        // 归档会写入整本包并清理来源，须由本次完整扫描提供来源。
        if lookup != LocalComicLookup::Archive {
            if let Some(comic) = cache.comic(&ticket.root, comic_id) {
                if cache.is_current(&ticket) {
                    return Ok((comic, ticket));
                }
                continue;
            }
        }
        let scan = scan_and_publish(app, &ticket, lookup == LocalComicLookup::IncludeRemoved);
        if cache.is_current(&ticket) {
            if let Some(scan) =
                scan.with_context(|| format!("无法读取书库目录 `{}`", ticket.root.display()))?
            {
                if lookup == LocalComicLookup::Archive {
                    scan.require_archive_completeness()?;
                }
                return scan
                    .comics
                    .into_iter()
                    .find(|comic| comic.id == comic_id)
                    .map(|comic| (comic, ticket))
                    .with_context(|| format!("本地书库没有漫画ID `{comic_id}`"));
            }
        }
    }
    anyhow::bail!("书库正在更新，请稍后重试")
}

fn scan_and_publish(
    app: &AppHandle,
    ticket: &LibraryScanTicket,
    include_removed: bool,
) -> std::io::Result<Option<LibraryScan>> {
    let download_dir = &ticket.root;
    let mut scan = scan_downloaded_comics(download_dir)?;
    let catalog = {
        let _guard = crate::library_catalog::CATALOG_LOCK.lock();
        crate::library_catalog::LibraryCatalog::load_for_scan(
            &crate::library_catalog::catalog_path(app),
        )
    };
    let (catalog, catalog_readable) = match catalog {
        Ok(catalog) => (catalog, true),
        Err(error) => {
            scan.record_skip(format!("无法读取书库记录：{error:#}"), true);
            (crate::library_catalog::LibraryCatalog::default(), false)
        }
    };
    let removed = catalog.removed_ids(download_dir);
    let confirmed = if catalog_readable {
        reconcile_committed_imports(&mut scan, download_dir, &removed, &ticket.pending_imports)
    } else {
        Vec::new()
    };
    for record in catalog.visible_imports(download_dir) {
        match crate::library_catalog::registered_cbz_comic(&record) {
            Ok(comic) => scan.comics.push(comic),
            Err(error) => scan.record_file_error(&record.path, &error),
        }
    }
    let cache = app.state::<DownloadedLibraryCache>();
    // 缓存只保存可见漫画：已移除的记录不能借缓存重新进入阅读器或删除逻辑。
    let visible: Vec<_> = scan
        .comics
        .iter()
        .filter(|comic| !removed.contains(&comic.id))
        .collect();
    if !cache.publish_scan(
        ticket,
        &visible,
        scan.skipped.clone(),
        scan.io_gap.clone(),
        &confirmed,
    ) {
        return Ok(None);
    }
    if !include_removed {
        scan.comics.retain(|comic| !removed.contains(&comic.id));
    }
    Ok(Some(scan))
}

pub(super) fn reconcile_committed_imports(
    scan: &mut LibraryScan,
    root: &Path,
    removed: &HashSet<i64>,
    pending: &[CommittedBookLocation],
) -> Vec<i64> {
    fn same_path(left: &Path, right: &Path) -> bool {
        left == right
            || left
                .canonicalize()
                .is_ok_and(|left| right.canonicalize().is_ok_and(|right| left == right))
    }

    let mut confirmed = Vec::new();
    let mut added = Vec::new();
    let mut canonical_root = None;
    for book in pending {
        if removed.contains(&book.comic_id) {
            confirmed.push(book.comic_id);
            continue;
        }
        let existing = scan
            .comics
            .iter_mut()
            .find(|comic| comic.id == book.comic_id);
        if let Some(comic) = existing.as_deref() {
            if !comic
                .comic_download_dir
                .as_ref()
                .is_some_and(|path| same_path(path, &book.book_path))
            {
                continue;
            }
            if comic.chapter_infos.iter().any(|chapter| {
                chapter.is_downloaded == Some(true)
                    && chapter.chapter_download_dir.as_ref().is_some_and(|path| {
                        book.archive_path
                            .as_ref()
                            .is_none_or(|archive| same_path(path, archive))
                    })
            }) {
                confirmed.push(book.comic_id);
                continue;
            }
        }
        match super::library_features::read_committed_book(root, book) {
            Ok((mut comic, _)) => {
                if let Some(existing) = existing {
                    if comic.local_cover_data.is_none() {
                        comic.local_cover_data = existing.local_cover_data.take();
                    }
                    *existing = comic;
                } else {
                    let mut source_file = if book.book_path.is_dir() {
                        book.book_path.join("元数据.json")
                    } else {
                        book.book_path.clone()
                    };
                    // 提交路径通常已经规范化。时间相同时仍按扫描使用的路径表示比较。
                    if !source_file.starts_with(root) {
                        if let Some(canonical) =
                            canonical_root.get_or_insert_with(|| root.canonicalize().ok())
                        {
                            if let Ok(relative) = source_file.strip_prefix(canonical) {
                                source_file = root.join(relative);
                            }
                        }
                    }
                    scan.file_order
                        .insert(comic.id, ScanFileOrder::new(source_file));
                    added.push(comic);
                }
            }
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                confirmed.push(book.comic_id);
            }
            Err(error) => scan.record_file_error(&book.book_path, &error),
        }
    }
    if !added.is_empty() {
        scan.comics.extend(added);
        scan.comics
            .sort_by_key(|comic| scan.file_order.get(&comic.id));
    }
    confirmed
}

pub(crate) fn scan_downloaded_comics(download_dir: &Path) -> std::io::Result<LibraryScan> {
    let mut scan = LibraryScan::default();
    // 1. 根目录无法遍历时中断，错误不能被发布为有效的空书库。
    let mut flat_cbz_items = Vec::new();
    for entry in std::fs::read_dir(download_dir)? {
        let path = entry?.path();
        if !path.is_cbz() {
            continue;
        }
        match path.metadata() {
            Ok(metadata) if metadata.is_file() => {
                let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                flat_cbz_items.push((
                    ScanFileOrder {
                        modified: Reverse(modified),
                        path,
                    },
                    true,
                ));
            }
            Ok(_) => {}
            Err(error) => scan.record_file_error(&path, &error.into()),
        }
    }

    // 2. 遍历历史子目录中的 元数据.json
    let mut metadata_items = Vec::new();
    for entry in crate::comic_scanner::walk_comic_metadata_files(download_dir) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                scan.record_skip(format!("无法遍历漫画目录：{error:#}"), true);
                continue;
            }
        };
        metadata_items.push((ScanFileOrder::new(entry.into_path()), false));
    }

    let mut all_items = flat_cbz_items;
    all_items.extend(metadata_items);
    // 按照文件修改时间排序，最新的排在最前面
    all_items.sort_by(|(a, _), (b, _)| a.cmp(b));

    let mut downloaded_comics = Vec::new();
    for (order, is_cbz) in all_items {
        let path = &order.path;
        let res = if is_cbz {
            Comic::from_cbz(path).context(format!("从CBZ`{}`转为Comic失败", path.display()))
        } else {
            Comic::from_metadata(path).context(format!("从元数据`{}`转为Comic失败", path.display()))
        };
        match res {
            Ok(comic) => {
                scan.file_order.entry(comic.id).or_insert(order);
                downloaded_comics.push(comic);
            }
            Err(error) => scan.record_file_error(path, &error),
        }
    }

    // 按照漫画ID分组，支持多话CBZ合并
    let mut comics_by_id: IndexMap<i64, Vec<Comic>> = IndexMap::new();
    for comic in downloaded_comics {
        comics_by_id.entry(comic.id).or_default().push(comic);
    }

    let mut unique_comics = Vec::new();
    for (_comic_id, mut comics) in comics_by_id {
        let mut base_comic = comics.remove(0);
        for other in comics {
            if base_comic.local_cover_data.is_none() && other.local_cover_data.is_some() {
                base_comic.local_cover_data = other.local_cover_data;
            }
            for other_ch in other.chapter_infos {
                if other_ch.is_downloaded == Some(true) {
                    // 只按 chapter_id 认定同一章。order 只是展示序号：服务端增减章节会让
                    // 它整体偏移，外部导入的 ComicInfo 也可能出现重复 Number；用它兜底
                    // 会把不同章节当成同一章，导致已下载标记与文件路径串位。
                    if let Some(base_ch) = base_comic
                        .chapter_infos
                        .iter_mut()
                        .find(|c| c.chapter_id == other_ch.chapter_id)
                    {
                        base_ch.is_downloaded = Some(true);
                        if base_ch.chapter_download_dir.is_none() {
                            base_ch.chapter_download_dir = other_ch.chapter_download_dir;
                        }
                    } else {
                        base_comic.chapter_infos.push(other_ch);
                    }
                }
            }
        }
        base_comic.chapter_infos.sort_by_key(|c| c.order);
        base_comic.is_downloaded = Some(true);
        unique_comics.push(base_comic);
    }

    scan.comics = unique_comics;
    Ok(scan)
}

/// 书库诊断：没有报错时返回 `None`，有需要用户处理的异常时返回可展示的中文说明。
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryDiagnosis {
    /// `Missing`：目录不存在；`Empty`：目录存在但一本都没有；`Unreadable`：无法读取
    pub kind: String,
    pub message: String,
    /// 扫描时被跳过的文件（最多前 5 条），附原因
    pub skipped: Vec<String>,
}

/// 检查本地书库当前是否真的读到了内容，供书库页在「空列表」时给出原因。
///
/// Android 上最常见的两种「下载完成却看不到本子」：
/// 1. 配置里的书库目录与文件实际落点不一致（例如仍是旧的私有目录）；
/// 2. 目录不可读（权限被撤销）或其中的 CBZ 无法识别，扫描全部失败。
/// 这两种情况此前都只呈现为「暂无漫画」，用户无从判断。
#[tauri::command(async)]
#[specta::specta]
pub async fn diagnose_library(app: AppHandle) -> CommandResult<Option<LibraryDiagnosis>> {
    current_library_response(app, "诊断书库失败", |app, ticket| {
        let summary = app
            .state::<DownloadedLibraryCache>()
            .scan_summary(&ticket.root);
        let (comic_count, skipped, incomplete) = match summary {
            Some(summary) => {
                // 有缓存时仍探测根目录读取权限，成功后继续使用摘要。
                if let Err(error) = std::fs::read_dir(&ticket.root)
                    .and_then(|mut entries| entries.next().transpose())
                {
                    return Ok(Some(Some(root_read_diagnosis(&ticket.root, &error))));
                }
                summary
            }
            None => match scan_and_publish(app, ticket, false) {
                Ok(Some(scan)) => (scan.comics.len(), scan.skipped, scan.io_gap.is_some()),
                Ok(None) => return Ok(None),
                Err(error) => return Ok(Some(Some(root_read_diagnosis(&ticket.root, &error)))),
            },
        };
        Ok(Some(diagnosis_for_scan(
            &ticket.root,
            comic_count,
            skipped,
            incomplete,
        )))
    })
    .await
}

fn root_read_diagnosis(root: &Path, error: &std::io::Error) -> LibraryDiagnosis {
    LibraryDiagnosis {
        kind: if error.kind() == std::io::ErrorKind::NotFound {
            "Missing"
        } else {
            "Unreadable"
        }
        .into(),
        message: format!(
            "无法读取书库目录 `{}`：{error}。请检查存储权限，或在设置中重新选择书库位置。",
            root.display()
        ),
        skipped: Vec::new(),
    }
}

fn diagnosis_for_scan(
    download_dir: &Path,
    comic_count: usize,
    all_skipped: Vec<String>,
    incomplete: bool,
) -> Option<LibraryDiagnosis> {
    let skipped_count = all_skipped.len();
    let skipped: Vec<String> = all_skipped.into_iter().take(5).collect();
    if incomplete {
        return Some(LibraryDiagnosis {
            kind: "Partial".into(),
            message: format!(
                "书库扫描未完整。已识别 {comic_count} 本漫画，有 {skipped_count} 项需要检查。"
            ),
            skipped,
        });
    }
    if comic_count > 0 {
        // 有内容时只有"部分文件被跳过"值得提示
        if skipped.is_empty() {
            return None;
        }
        return Some(LibraryDiagnosis {
            kind: "Partial".into(),
            message: format!(
                "书库中有 {skipped_count} 个文件无法读取，已跳过；它们不会显示在列表中。"
            ),
            skipped,
        });
    }
    Some(LibraryDiagnosis {
        kind: "Empty".into(),
        message: format!(
            "书库目录 `{}` 中没有可识别的漫画。若文件管理器里能在别处看到 .cbz，可以在设置中更改书库位置。",
            download_dir.display()
        ),
        skipped,
    })
}

#[cfg(test)]
mod end_to_end_scan_tests {
    use super::{
        diagnosis_for_scan, library_storage_error, root_read_diagnosis, scan_downloaded_comics,
        LibraryScan,
    };
    use crate::types::{ChapterInfo, Comic};
    use std::io::Write;
    use std::path::Path;

    /// 照下载打包的真实产物写一个单话 CBZ：
    /// 文件名 `本子名 [JM{comic_id}-{chapter_id}].cbz`，包内带 `元数据.json` 与 `chapter.json`。
    fn write_downloaded_chapter(path: &Path, comic: &Comic, chapter: &ChapterInfo) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let mut metadata = comic.clone();
        metadata.is_downloaded = None;
        metadata.comic_download_dir = None;
        metadata.local_cover_data = None;
        for ch in &mut metadata.chapter_infos {
            ch.is_downloaded = None;
            ch.chapter_download_dir = None;
        }
        zip.start_file("元数据.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(serde_json::to_string(&metadata).unwrap().as_bytes())
            .unwrap();
        zip.start_file("chapter.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            serde_json::to_string(&serde_json::json!({
                "comicId": comic.id, "chapterId": chapter.chapter_id
            }))
            .unwrap()
            .as_bytes(),
        )
        .unwrap();
        for page in [1, 2] {
            zip.start_file(
                format!("000{page}.jpg"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"not-a-real-jpeg").unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn freshly_downloaded_chapter_shows_up_in_library_scan() {
        let root = std::env::temp_dir().join(format!("jm-scan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let chapter = ChapterInfo {
            chapter_id: 456,
            chapter_title: "第1话".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: None,
        };
        let comic = Comic {
            id: 123,
            name: "测试本子".into(),
            chapter_infos: vec![chapter.clone()],
            ..Comic::default()
        };
        let path = root.join(crate::comic_scanner::storage_cbz_filename(
            &comic.name,
            comic.id,
            456,
        ));
        write_downloaded_chapter(&path, &comic, &chapter);
        assert!(path.is_file(), "打包产物应当存在于书库根目录");

        let scanned = scan_downloaded_comics(&root).unwrap().comics;
        assert_eq!(scanned.len(), 1, "刚下载的本子必须出现在书库扫描结果里");
        assert_eq!(scanned[0].id, 123);
        assert_eq!(scanned[0].is_downloaded, Some(true));
        assert_eq!(
            scanned[0].chapter_infos[0].chapter_download_dir.as_deref(),
            Some(path.as_path())
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn inaccessible_roots_are_errors_and_preserve_a_distinct_diagnosis() {
        let root = std::env::temp_dir().join(format!("jm-scan-root-{}", uuid::Uuid::new_v4()));
        let error = scan_downloaded_comics(&root).unwrap_err();
        assert_eq!(root_read_diagnosis(&root, &error).kind, "Missing");

        std::fs::write(&root, b"a file cannot be scanned as a directory").unwrap();
        let error = scan_downloaded_comics(&root).unwrap_err();
        assert_eq!(root_read_diagnosis(&root, &error).kind, "Unreadable");
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(root_read_diagnosis(&root, &denied).kind, "Unreadable");
        assert_eq!(
            library_storage_error(&root, denied).kind,
            crate::errors::CommandErrorKind::Storage
        );

        std::fs::remove_file(&root).unwrap();
        std::fs::create_dir(&root).unwrap();
        let empty = scan_downloaded_comics(&root).unwrap();
        assert_eq!(
            serde_json::to_value(&empty.comics).unwrap(),
            serde_json::json!([])
        );
        assert_eq!(
            diagnosis_for_scan(&root, empty.comics.len(), empty.skipped, false)
                .unwrap()
                .kind,
            "Empty"
        );
        std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn unreadable_archives_are_reported_instead_of_silently_hidden() {
        // 书库里只有一个坏文件时，旧实现只打一行日志，界面永远是「暂无漫画」。
        let root = std::env::temp_dir().join(format!("jm-scan-bad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("损坏的本子.cbz"), b"not a zip").unwrap();

        let scan = scan_downloaded_comics(&root).unwrap();
        assert!(scan.comics.is_empty());
        assert_eq!(scan.skipped.len(), 1, "扫描失败的文件必须带原因返回");
        assert!(scan.skipped[0].contains("损坏的本子.cbz"));
        assert!(scan.io_gap.is_none(), "CBZ 格式错误没有遮住未读存储");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_scan_without_readable_comics_is_not_diagnosed_as_empty() {
        let diagnosis = diagnosis_for_scan(
            Path::new("library"),
            0,
            vec!["unreadable child".into()],
            true,
        )
        .unwrap();
        assert_eq!(diagnosis.kind, "Partial");
        assert_eq!(diagnosis.skipped, ["unreadable child"]);
    }

    #[test]
    fn list_returns_an_error_for_an_unverified_empty_scan_and_exposes_verified_partial_items() {
        let missing = || LibraryScan {
            comics: Vec::new(),
            skipped: vec!["unreadable child".into()],
            io_gap: Some("unreadable child".into()),
            ..LibraryScan::default()
        };
        let error = missing()
            .into_downloaded_snapshot("library".into(), 0)
            .unwrap_err();
        assert_eq!(error.kind, crate::errors::CommandErrorKind::Storage);
        assert!(error.err_message.contains("重试"));

        let mut partial = missing();
        partial.comics.push(Comic {
            id: 7,
            ..Comic::default()
        });
        assert!(partial.require_archive_completeness().is_err());
        let partial = partial
            .into_downloaded_snapshot("library".into(), 0)
            .unwrap();
        assert_eq!(partial.comics[0].id, 7);
        assert!(!partial.complete);
        assert_eq!(partial.root, Path::new("library"));

        let empty = LibraryScan {
            io_gap: None,
            ..missing()
        }
        .into_downloaded_snapshot("library".into(), 0)
        .unwrap();
        assert!(empty.comics.is_empty());
        assert!(empty.complete);
    }
}

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{ensure, Context};
use indexmap::IndexMap;
use tauri::{AppHandle, Manager};

use crate::comic_scanner::is_library_storage_error;
use crate::extensions::{AnyhowErrorToStringChain, PathIsCbz};
use crate::file_fingerprint::FileFingerprint;
use crate::library_catalog::{
    CommittedBookLocation, DownloadedLibraryCache, LibraryScanTicket, LIBRARY_SCAN_ATTEMPTS,
};
use crate::types::Comic;
use crate::utils;

/// 书库扫描结果：漫画列表 + 扫描过程中被跳过的项。
///
/// 单独返回原因而不是只打日志：书库页拿到空列表时，用户看到的永远是「暂无漫画」，
/// 而真正的原因（某个 CBZ 损坏、目录不可读）只留在日志里，等于无法排查。
#[derive(Debug, Default)]
pub(crate) struct LibraryScan {
    pub comics: Vec<Comic>,
    pub skipped: Vec<String>,
    pub(crate) unparsed: Vec<PathBuf>,
    pub(crate) io_gap: Option<String>,
    pub(crate) file_order: HashMap<i64, ScanFileOrder>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ScanFileOrder {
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
    pub(crate) fn require_archive_completeness(
        &self,
        root: &Path,
        comic_id: i64,
    ) -> anyhow::Result<()> {
        if let Some(reason) = &self.io_gap {
            anyhow::bail!("书库扫描未能核验全部来源，请恢复存储后重试：{reason}");
        }
        let comic = self
            .comics
            .iter()
            .find(|comic| comic.id == comic_id)
            .context("未找到可归档的作品")?;
        if self.unparsed.is_empty() {
            return Ok(());
        }
        let mut expected: HashSet<PathBuf> =
            merged_archive_paths(root, comic).into_iter().collect();
        for chapter in &comic.chapter_infos {
            expected.insert(root.join(crate::comic_scanner::storage_cbz_filename(
                &comic.name,
                comic_id,
                chapter.chapter_id,
            )));
            expected.insert(root.join(crate::comic_scanner::cbz_filename(
                &comic.name,
                comic_id,
                &chapter.chapter_title,
                chapter.chapter_id,
                chapter.order,
                comic.chapter_infos.len(),
            )));
            expected.extend(chapter.chapter_download_dir.iter().cloned());
        }
        for path in &self.unparsed {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let owned_name = stem
                .rsplit_once(" [JM")
                .and_then(|(_, tail)| tail.strip_suffix(']'))
                .and_then(|tag| tag.split('-').next())
                .and_then(|id| id.parse::<i64>().ok())
                == Some(comic_id);
            ensure!(
                path.is_cbz() && !owned_name && !expected.contains(path),
                "无法核验本书来源 {}，请修复后重试",
                path.display()
            );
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
        self.unparsed.push(path.to_path_buf());
        self.record_skip(
            format!("{}：{}", path.display(), error.to_string_chain()),
            is_library_storage_error(error),
        );
    }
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
        let scan = scan_library(
            app,
            &ticket,
            lookup == LocalComicLookup::IncludeRemoved,
            (lookup == LocalComicLookup::Archive).then_some(comic_id),
        );
        if cache.is_current(&ticket) {
            if let Some(scan) =
                scan.with_context(|| format!("无法读取书库目录 `{}`", ticket.root.display()))?
            {
                if lookup == LocalComicLookup::Archive {
                    scan.require_archive_completeness(&ticket.root, comic_id)?;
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

pub(crate) fn scan_and_publish(
    app: &AppHandle,
    ticket: &LibraryScanTicket,
    include_removed: bool,
) -> std::io::Result<Option<LibraryScan>> {
    scan_library(app, ticket, include_removed, None)
}

fn scan_library(
    app: &AppHandle,
    ticket: &LibraryScanTicket,
    include_removed: bool,
    target: Option<i64>,
) -> std::io::Result<Option<LibraryScan>> {
    let download_dir = &ticket.root;
    let mut scan = scan_sources(download_dir, target)?;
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
        let pending: Vec<_> = ticket
            .pending_imports
            .iter()
            .filter(|book| target.is_none_or(|id| book.comic_id == id))
            .cloned()
            .collect();
        reconcile_committed_imports(&mut scan, download_dir, &removed, &pending)
    } else {
        Vec::new()
    };
    for record in catalog
        .visible_imports(download_dir)
        .into_iter()
        .filter(|record| target.is_none_or(|id| record.id == id))
    {
        match crate::library_catalog::registered_cbz_comic(&record) {
            Ok(comic) => {
                // 已登记在书库记录中的外部无元数据 CBZ 若恰好放在当前书库根目录下，
                // scan_sources 初扫时因无内嵌元数据记下的跳过警告不再适用于已识别条目。
                let prefix_raw = format!("{}：", record.path.display());
                let prefix_alt = record
                    .path
                    .file_name()
                    .map(|name| format!("{}：", download_dir.join(name).display()));
                scan.skipped.retain(|msg| {
                    !msg.starts_with(&prefix_raw)
                        && !prefix_alt
                            .as_deref()
                            .is_some_and(|prefix| msg.starts_with(prefix))
                });
                scan.comics.push(comic);
            }
            Err(error) => {
                if target == Some(record.id) {
                    scan.record_skip(format!("{}：{error:#}", record.path.display()), true);
                } else {
                    scan.record_file_error(&record.path, &error);
                }
            }
        }
    }
    let cache = app.state::<DownloadedLibraryCache>();
    // 缓存只保存可见漫画：已移除的记录不能借缓存重新进入阅读器或删除逻辑。
    let visible: Vec<_> = scan
        .comics
        .iter()
        .filter(|comic| !removed.contains(&comic.id))
        .collect();
    if target.is_none()
        && !cache.publish_scan(
            ticket,
            &visible,
            scan.skipped.clone(),
            scan.io_gap.clone(),
            &confirmed,
        )
    {
        return Ok(None);
    }
    if !include_removed {
        scan.comics.retain(|comic| !removed.contains(&comic.id));
    }
    Ok(Some(scan))
}

pub(crate) fn reconcile_committed_imports(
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
        match read_committed_book(root, book) {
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
    scan_sources(download_dir, None)
}

fn scan_sources(download_dir: &Path, target: Option<i64>) -> std::io::Result<LibraryScan> {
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
        if let Some(id) = target {
            let owner = if is_cbz {
                crate::comic_scanner::read_comic_id_from_cbz(path)
            } else {
                crate::library_catalog::read_comic_id(path)
            };
            match owner {
                Ok(owner) if owner != id => continue,
                Err(error) => {
                    scan.record_file_error(path, &error);
                    continue;
                }
                _ => {}
            }
        }
        let res = if is_cbz {
            crate::comic_scanner::from_cbz_with_cover(path, false)
                .context(format!("从CBZ`{}`转为Comic失败", path.display()))
        } else {
            Comic::from_metadata(path).context(format!("从元数据`{}`转为Comic失败", path.display()))
        };
        match res {
            Ok(comic) => {
                scan.file_order.entry(comic.id).or_insert(order);
                downloaded_comics.push(comic);
            }
            Err(error) if target.is_some() => {
                scan.record_skip(format!("{}：{error:#}", path.display()), true)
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
        let first_downloaded_path = base_comic
            .chapter_infos
            .iter()
            .find(|chapter| chapter.is_downloaded == Some(true))
            .and_then(|chapter| chapter.chapter_download_dir.clone());
        let has_downloaded_chapter = first_downloaded_path.is_some();
        if has_downloaded_chapter && base_comic.local_cover_data.is_none() {
            if let Some(cover_source) = first_downloaded_path
                .as_deref()
                .or(base_comic.comic_download_dir.as_deref())
            {
                base_comic.local_cover_data =
                    crate::comic_scanner::load_local_cover_data(cover_source);
            }
        }
        base_comic.is_downloaded = Some(has_downloaded_chapter);
        if has_downloaded_chapter {
            unique_comics.push(base_comic);
        }
    }

    scan.comics = unique_comics;
    Ok(scan)
}

pub(crate) fn read_committed_book(
    root: &Path,
    book: &CommittedBookLocation,
) -> anyhow::Result<(Comic, HashMap<i64, PathBuf>)> {
    let canonical_root = root.canonicalize().context("无法解析书库根目录")?;
    let book_path = book
        .book_path
        .canonicalize()
        .context("无法定位已导入的漫画")?;
    ensure!(
        book_path.starts_with(&canonical_root),
        "导入作品不在当前书库中"
    );
    let comic = if book_path.is_dir() {
        ensure!(
            crate::comic_scanner::pending_import_journal(&book_path)?.is_none(),
            "漫画导入尚未完成，请重试导入"
        );
        let metadata = book_path
            .join("元数据.json")
            .canonicalize()
            .context("无法定位已导入漫画的元数据")?;
        ensure!(
            metadata.parent() == Some(book_path.as_path()),
            "导入作品元数据不在漫画目录中"
        );
        match book
            .archive_path
            .as_ref()
            .map(|archive| archive.canonicalize())
            .transpose()
        {
            Ok(Some(archive)) => {
                ensure!(
                    archive.parent() == Some(book_path.as_path()) && archive.is_cbz(),
                    "章节归档不在漫画目录中"
                );
                crate::comic_scanner::from_metadata_with_archive(&metadata, &archive)?
            }
            Err(error) => return Err(error).context("无法定位已导入漫画的归档"),
            Ok(None) => Comic::from_metadata(&metadata)?,
        }
    } else {
        ensure!(
            book_path.parent() == Some(canonical_root.as_path()) && book_path.is_cbz(),
            "导入作品不在当前书库中"
        );
        Comic::from_cbz(&book_path)?
    };
    ensure!(
        comic.id == book.comic_id,
        "已入库漫画的编号与导入内容不匹配"
    );
    let mut chapter_paths = HashMap::new();
    for chapter in &comic.chapter_infos {
        let Some(path) = &chapter.chapter_download_dir else {
            continue;
        };
        let canonical = path.canonicalize()?;
        ensure!(
            canonical.starts_with(&canonical_root),
            "章节文件不在当前书库中"
        );
        chapter_paths.insert(chapter.chapter_id, canonical);
    }
    ensure!(!chapter_paths.is_empty(), "漫画没有可阅读的章节");
    Ok((comic, chapter_paths))
}

pub(crate) fn merged_archive_paths(root: &Path, comic: &Comic) -> [PathBuf; 2] {
    const MAX_TOTAL_BYTES: usize = 180;
    let title = utils::filename_filter(&comic.name);
    let title = if title.is_empty() {
        format!("comic-{}", comic.id)
    } else {
        title
    };

    let plain = root.join(format!(
        "{}.cbz",
        utils::truncate_utf8_by_bytes(&title, MAX_TOTAL_BYTES.saturating_sub(".cbz".len()))
    ));
    let id_suffix = format!(" [JM{}].cbz", comic.id);
    let with_id = root.join(format!(
        "{}{}",
        utils::truncate_utf8_by_bytes(&title, MAX_TOTAL_BYTES.saturating_sub(id_suffix.len())),
        id_suffix
    ));
    [plain, with_id]
}

pub(crate) fn known_cbz_paths(
    download_dir: &Path,
) -> std::io::Result<HashMap<PathBuf, (i64, PathBuf)>> {
    let scan = match scan_downloaded_comics(download_dir) {
        Ok(scan) => scan,
        // 首次导入时目标根目录可由导入流程创建。
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error),
    };
    let mut paths = HashMap::new();
    for comic in scan.comics {
        let Some(book_path) = comic.comic_download_dir else {
            continue;
        };
        for path in comic
            .chapter_infos
            .iter()
            .filter_map(|chapter| chapter.chapter_download_dir.as_ref())
            .filter(|path| path.is_cbz())
        {
            if let Ok(canonical) = path.canonicalize() {
                paths.entry(canonical).or_insert_with(|| {
                    (
                        comic.id,
                        if book_path.is_dir() {
                            book_path.clone()
                        } else {
                            path.clone()
                        },
                    )
                });
            }
        }
    }
    Ok(paths)
}

pub(crate) struct MatchedArchive {
    pub(crate) book: CommittedBookLocation,
    path: PathBuf,
    fingerprint: crate::file_fingerprint::FileFingerprint,
}

impl MatchedArchive {
    pub(crate) fn verify(&self, root: &Path) -> anyhow::Result<()> {
        ensure!(
            self.path.canonicalize()? == self.path && self.path.starts_with(root.canonicalize()?),
            "已匹配的书库文件位置已变更"
        );
        if self.book.book_path.is_dir() {
            ensure!(
                crate::library_catalog::read_comic_id(&self.book.book_path.join("元数据.json"))?
                    == self.book.comic_id,
                "已匹配的书库作品身份已变更"
            );
        }
        ensure!(
            crate::file_fingerprint::FileFingerprint::read(&self.path)? == Some(self.fingerprint),
            "已匹配的书库文件内容已变更，请重新打开"
        );
        Ok(())
    }
}

struct ArchiveContents<'a> {
    source: &'a Path,
    length: u64,
    fingerprint: Option<FileFingerprint>,
}

impl<'a> ArchiveContents<'a> {
    fn new(source: &'a Path) -> anyhow::Result<Self> {
        Ok(Self {
            source,
            length: source.metadata()?.len(),
            fingerprint: None,
        })
    }

    fn match_file(
        &mut self,
        path: &Path,
        recorded: Option<FileFingerprint>,
    ) -> anyhow::Result<Option<FileFingerprint>> {
        if recorded.is_some_and(|fp| fp.bytes != self.length) {
            return Ok(None);
        }
        // 无法证明候选内容相同就不复用它，仍可从本次选择的文件建立独立副本。
        let metadata = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                tracing::warn!(path=%path.display(),error=%e,"无法核对候选归档");
                return Ok(None);
            }
        };
        if !metadata.is_file() || metadata.len() != self.length {
            return Ok(None);
        }
        let expected = match self.fingerprint {
            Some(fp) => fp,
            None => {
                let fp = FileFingerprint::read(self.source)?.context("暂存的漫画已移除")?;
                self.fingerprint = Some(fp);
                fp
            }
        };
        if recorded.is_some_and(|fp| fp != expected) {
            return Ok(None);
        }
        match FileFingerprint::read(path) {
            Ok(actual) => Ok(actual.filter(|fp| *fp == expected)),
            Err(e) => {
                tracing::warn!(path=%path.display(),error=%e,"无法读取候选归档摘要");
                Ok(None)
            }
        }
    }
}

pub(crate) fn match_library_archive(
    source: &Path,
    known: &HashMap<PathBuf, (i64, PathBuf)>,
) -> anyhow::Result<Option<MatchedArchive>> {
    if known.is_empty() {
        return Ok(None);
    }
    let embedded = crate::comic_scanner::read_embedded_comic_id_from_cbz(source)?;
    let mut input = ArchiveContents::new(source)?;
    let mut matched: Option<MatchedArchive> = None;
    let mut candidates: Vec<_> = known
        .iter()
        .filter(|(_, (id, _))| embedded.is_none_or(|expected| expected == *id))
        .collect();
    candidates.sort_by_key(|(path, _)| *path);
    for (path, (comic_id, book_path)) in candidates {
        let Some(fingerprint) = input.match_file(path, None)? else {
            continue;
        };
        if let Some(previous) = &matched {
            if previous.book.comic_id != *comic_id {
                return Ok(None);
            }
            continue;
        }
        matched = Some(MatchedArchive {
            book: CommittedBookLocation {
                comic_id: *comic_id,
                book_path: book_path.clone(),
                archive_path: Some(path.clone()),
            },
            path: path.clone(),
            fingerprint,
        });
    }
    Ok(matched)
}

/// 旧版按路径登记的外部书籍保有独立的作品和章节编号。
pub(crate) fn match_registered_copy(
    source: &Path,
    records: &[crate::library_catalog::RegisteredCbz],
) -> anyhow::Result<Option<(crate::library_catalog::RegisteredCbz, FileFingerprint)>> {
    let mut input = ArchiveContents::new(source)?;
    let mut matched = None;
    for record in records {
        let Some(fp) = input.match_file(&record.path, record.fingerprint)? else {
            continue;
        };
        if record.path == source {
            return Ok(Some((record.clone(), fp)));
        }
        if matched.is_some() {
            return Ok(None);
        }
        matched = Some((record.clone(), fp));
    }
    Ok(matched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ChapterInfo;

    #[test]
    fn scan_sources_excludes_shell_metadata_directory_without_downloaded_chapters() {
        let root = std::env::temp_dir().join(format!("jm-shell-scan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let shell_dir = root.join("空壳漫画");
        std::fs::create_dir_all(&shell_dir).unwrap();
        let shell_comic = Comic {
            id: 101,
            name: "空壳漫画".into(),
            chapter_infos: vec![ChapterInfo {
                chapter_id: 1011,
                chapter_title: "第1话".into(),
                order: 1,
                is_downloaded: None,
                chapter_download_dir: None,
            }],
            ..Comic::default()
        };
        std::fs::write(
            shell_dir.join("元数据.json"),
            serde_json::to_vec(&shell_comic).unwrap(),
        )
        .unwrap();

        let valid_dir = root.join("有效散图漫画");
        let valid_ch = valid_dir.join("第1话");
        std::fs::create_dir_all(&valid_ch).unwrap();
        let valid_comic = Comic {
            id: 102,
            name: "有效散图漫画".into(),
            chapter_infos: vec![ChapterInfo {
                chapter_id: 1021,
                chapter_title: "第1话".into(),
                order: 1,
                is_downloaded: None,
                chapter_download_dir: None,
            }],
            ..Comic::default()
        };
        std::fs::write(
            valid_dir.join("元数据.json"),
            serde_json::to_vec(&valid_comic).unwrap(),
        )
        .unwrap();
        std::fs::write(valid_ch.join("0001.jpg"), b"page").unwrap();

        let scan = scan_downloaded_comics(&root).unwrap();
        assert_eq!(scan.comics.len(), 1);
        assert_eq!(scan.comics[0].id, 102);
        assert_eq!(scan.comics[0].is_downloaded, Some(true));

        std::fs::remove_dir_all(root).unwrap();
    }
}

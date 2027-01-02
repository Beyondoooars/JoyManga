use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::{
    atomic_fs,
    comic_scanner::{
        file_metadata_if_present, is_library_storage_error, read_comic_id_from_cbz,
        recognized_archive_data, walk_comic_metadata_files,
    },
    config::ConfigStorage,
    extensions::{AppHandleExt, PathIsCbz},
    types::Comic,
};

pub(crate) const LIBRARY_SCAN_ATTEMPTS: usize = 2;
pub(crate) static CATALOG_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub(crate) struct LibraryScanTicket {
    pub root: PathBuf,
    pub generation: u64,
    order: u64,
    pub pending_imports: Vec<CommittedBookLocation>,
}

struct PublishedLibrary {
    root: PathBuf,
    paths: PathIndex,
    scan: Option<PublishedScan>,
}

type PathIndex = Result<HashMap<i64, PathBuf>, String>;

struct PublishedScan {
    order: u64,
    comics: HashMap<i64, Comic>,
    comic_count: usize,
    skipped: Vec<String>,
}

#[derive(Default)]
struct LibraryCacheState {
    generation: u64,
    next_order: u64,
    published: Option<PublishedLibrary>,
    external_reader: Option<ExternalReaderLocation>,
    external_reader_request: u64,
    pending_imports: Option<(PathBuf, HashMap<i64, CommittedBookLocation>)>,
}

#[derive(Clone)]
pub(crate) struct CommittedBookLocation {
    pub comic_id: i64,
    pub book_path: PathBuf,
    pub archive_path: Option<PathBuf>,
}

/// 最近一次外部打开的已验证定位，与整库扫描快照分开保存。
#[derive(Clone)]
pub(crate) struct ExternalReaderLocation {
    pub token: String,
    pub root: PathBuf,
    pub root_generation: u64,
    pub book: CommittedBookLocation,
    pub registered_fingerprint: Option<crate::file_fingerprint::FileFingerprint>,
    pub chapter_paths: HashMap<i64, PathBuf>,
}

#[derive(Default)]
pub struct DownloadedLibraryCache(RwLock<LibraryCacheState>);

impl DownloadedLibraryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn begin_external_reader_request(&self) -> u64 {
        let mut state = self.0.write();
        state.external_reader_request += 1;
        state.external_reader_request
    }

    pub(crate) fn is_latest_external_reader_request(&self, request: u64) -> bool {
        self.0.read().external_reader_request == request
    }

    pub(crate) fn publish_external_reader(
        &self,
        request: u64,
        location: ExternalReaderLocation,
    ) -> bool {
        let mut state = self.0.write();
        if state.external_reader_request != request {
            return false;
        }
        // 新请求接单只是取得发布资格，成功前仍保持已打开的阅读位置。
        state.external_reader = Some(location);
        true
    }

    pub(crate) fn external_reader(&self, token: &str) -> Option<ExternalReaderLocation> {
        self.0
            .read()
            .external_reader
            .as_ref()
            .filter(|location| location.token == token)
            .cloned()
    }

    /// 只保存等待正常目录扫描确认的路径，和扫描快照共用同一代际。
    pub(crate) fn record_committed_imports(
        &self,
        root: &Path,
        books: Vec<CommittedBookLocation>,
    ) -> Option<u64> {
        let mut state = self.0.write();
        state.generation += 1;
        state.published = None;
        if books.is_empty() {
            return None;
        }
        let (pending_root, pending) = state
            .pending_imports
            .get_or_insert_with(|| (root.to_path_buf(), HashMap::new()));
        if *pending_root != root {
            *pending_root = root.to_path_buf();
            pending.clear();
        }
        for book in books {
            if book.archive_path.is_none()
                && pending.get(&book.comic_id).is_some_and(|previous| {
                    previous.book_path == book.book_path && previous.archive_path.is_some()
                })
            {
                // 同一目标的重复导入可能只带目录，保留首次提交给出的确切归档。
                continue;
            }
            pending.insert(book.comic_id, book);
        }
        Some(state.generation)
    }

    pub(crate) fn forget_import(&self, root: &Path, comic_id: i64) {
        let mut state = self.0.write();
        if state
            .external_reader
            .as_ref()
            .is_some_and(|location| location.root == root && location.book.comic_id == comic_id)
        {
            state.external_reader = None;
        }
        if let Some((_, books)) = state
            .pending_imports
            .as_mut()
            .filter(|(pending_root, _)| pending_root == root)
        {
            books.remove(&comic_id);
        }
    }

    pub(crate) fn invalidate_root(&self) {
        let mut state = self.0.write();
        state.generation += 1;
        state.published = None;
        state.external_reader = None;
        state.pending_imports = None;
    }

    /// 固定配置根目录和缓存代际。切换根目录时持有同一配置锁并推进代际。
    pub(crate) fn begin(&self, app: &AppHandle) -> LibraryScanTicket {
        let config = app.get_config();
        let config = config.read();
        self.begin_at(&config.download_dir)
    }

    pub(crate) fn begin_at(&self, root: &Path) -> LibraryScanTicket {
        let mut state = self.0.write();
        state.next_order += 1;
        LibraryScanTicket {
            root: root.to_path_buf(),
            generation: state.generation,
            order: state.next_order,
            pending_imports: state
                .pending_imports
                .as_ref()
                .filter(|(pending_root, _)| pending_root == root)
                .map_or_else(Vec::new, |(_, books)| books.values().cloned().collect()),
        }
    }

    fn accepts(state: &LibraryCacheState, ticket: &LibraryScanTicket) -> bool {
        state.generation == ticket.generation
            && state
                .published
                .as_ref()
                .and_then(|published| published.scan.as_ref())
                .is_none_or(|scan| scan.order <= ticket.order)
    }

    pub(crate) fn is_current(&self, ticket: &LibraryScanTicket) -> bool {
        Self::accepts(&self.0.read(), ticket)
    }

    #[cfg(test)]
    pub(crate) fn is_same_generation(&self, ticket: &LibraryScanTicket) -> bool {
        self.0.read().generation == ticket.generation
    }

    pub(crate) fn publish_scan(
        &self,
        ticket: &LibraryScanTicket,
        visible: &[&Comic],
        skipped: Vec<String>,
        io_gap: Option<String>,
        confirmed_imports: &[i64],
    ) -> bool {
        let mut paths = HashMap::new();
        let mut comics = HashMap::new();
        for comic in visible {
            if let Some(path) = &comic.comic_download_dir {
                paths.insert(comic.id, path.clone());
            }
            let mut comic = (*comic).clone();
            comic.local_cover_data = None;
            comics.insert(comic.id, comic);
        }
        let mut state = self.0.write();
        if !Self::accepts(&state, ticket) {
            return false;
        }
        let complete = io_gap.is_none();
        state.published = Some(PublishedLibrary {
            root: ticket.root.clone(),
            paths: io_gap.map_or(Ok(paths), Err),
            scan: Some(PublishedScan {
                order: ticket.order,
                comics,
                comic_count: visible.len(),
                skipped,
            }),
        });
        // 发布与确认在同一写锁内完成；已发出的扫描票据保有接单时的补查路径。
        if complete {
            if let Some((_, pending)) = state
                .pending_imports
                .as_mut()
                .filter(|(root, _)| *root == ticket.root)
            {
                for id in confirmed_imports {
                    pending.remove(id);
                }
            }
        }
        true
    }

    /// 路径发现只填充缺失的索引；完整扫描的路径、漫画与摘要始终同时替换。
    fn publish_paths(&self, ticket: &LibraryScanTicket, paths: PathIndex) -> Option<PathIndex> {
        let mut state = self.0.write();
        if state.generation != ticket.generation {
            return None;
        }
        if let Some(published) = state
            .published
            .as_ref()
            .filter(|data| data.root == ticket.root)
        {
            return Some(published.paths.clone());
        }
        state.published = Some(PublishedLibrary {
            root: ticket.root.clone(),
            paths: paths.clone(),
            scan: None,
        });
        Some(paths)
    }

    pub fn scan_summary(&self, root: &Path) -> Option<(usize, Vec<String>, bool)> {
        let state = self.0.read();
        let published = state.published.as_ref().filter(|data| data.root == root)?;
        let scan = published.scan.as_ref()?;
        Some((
            scan.comic_count,
            scan.skipped.clone(),
            published.paths.is_err(),
        ))
    }

    fn get(&self, root: &Path) -> Option<PathIndex> {
        let state = self.0.read();
        let published = state.published.as_ref().filter(|data| data.root == root)?;
        Some(published.paths.clone())
    }

    pub fn invalidate(&self) {
        let mut state = self.0.write();
        state.generation += 1;
        state.published = None;
    }

    pub fn comic(&self, root: &Path, id: i64) -> Option<Comic> {
        let state = self.0.read();
        let published = state.published.as_ref().filter(|data| data.root == root)?;
        published.scan.as_ref()?.comics.get(&id).cloned()
    }
}

pub fn create_id_to_dir_map(app: &AppHandle) -> anyhow::Result<HashMap<i64, PathBuf>> {
    let cache = app.state::<DownloadedLibraryCache>();
    for _ in 0..LIBRARY_SCAN_ATTEMPTS {
        let ticket = cache.begin(app);
        if let Some(index) = cache.get(&ticket.root) {
            // 已缓存的索引也要检查当前根目录是否仍可读取，不进行整库重扫。
            let readable =
                std::fs::read_dir(&ticket.root).and_then(|mut entries| entries.next().transpose());
            if cache.is_current(&ticket) {
                readable
                    .with_context(|| format!("无法读取书库目录 `{}`", ticket.root.display()))?;
                return index.map_err(anyhow::Error::msg);
            }
            continue;
        }
        let catalog = {
            let _guard = CATALOG_LOCK.lock();
            LibraryCatalog::load_for_scan(&catalog_path(app))
        };
        let index = catalog
            .and_then(|catalog| scan_id_to_dir_map(&ticket.root, &catalog))
            .map_err(|error| format!("{error:#}"));
        if let Some(index) = cache.publish_paths(&ticket, index) {
            return index.map_err(anyhow::Error::msg);
        }
    }
    anyhow::bail!("书库正在更新，请稍后重试")
}

fn scan_id_to_dir_map(
    download_dir: &Path,
    catalog: &LibraryCatalog,
) -> anyhow::Result<HashMap<i64, PathBuf>> {
    let removed = catalog.removed_ids(download_dir);
    let mut id_to_dir_map = HashMap::new();
    // 1. 扫描下载根目录下的平铺 .cbz 文件
    for entry in std::fs::read_dir(download_dir)
        .with_context(|| format!("无法读取书库目录 `{}`", download_dir.display()))?
    {
        let path = entry
            .with_context(|| format!("无法枚举书库目录 `{}`", download_dir.display()))?
            .path();
        if !path.is_cbz()
            || !std::fs::metadata(&path)
                .with_context(|| format!("无法检查归档路径 `{}`", path.display()))?
                .is_file()
        {
            continue;
        }
        if let Some(id) = recognized_archive_data(read_comic_id_from_cbz(&path))
            .with_context(|| format!("无法读取归档身份 `{}`", path.display()))?
        {
            let is_chapter_file = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(crate::comic_scanner::has_jm_chapter_tag);
            match id_to_dir_map.entry(id) {
                std::collections::hash_map::Entry::Vacant(vacant) => {
                    vacant.insert(path);
                }
                std::collections::hash_map::Entry::Occupied(mut occupied) if !is_chapter_file => {
                    let existing_is_chapter = occupied
                        .get()
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(crate::comic_scanner::has_jm_chapter_tag);
                    if existing_is_chapter {
                        occupied.insert(path);
                    }
                }
                std::collections::hash_map::Entry::Occupied(_) => {}
            }
        }
    }

    // 2. 扫描历史子目录中的 元数据.json
    for entry in walk_comic_metadata_files(download_dir) {
        let entry = entry?;
        let path = entry.path();
        let id = match read_comic_id(path) {
            Ok(id) => id,
            Err(error) if is_library_storage_error(&error) => return Err(error),
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "跳过损坏的漫画元数据"
                );
                continue;
            }
        };

        let parent = path
            .parent()
            .context(format!("`{}`没有父目录", path.display()))?;

        id_to_dir_map.entry(id).or_insert(parent.to_path_buf());
    }

    for record in catalog.visible_imports(download_dir) {
        if record.existing_archive()?.is_some() {
            std::fs::File::open(&record.path)
                .with_context(|| format!("无法读取已登记归档 `{}`", record.path.display()))?;
            id_to_dir_map.insert(record.id, record.path);
        }
    }
    id_to_dir_map.retain(|id, _| !removed.contains(id));
    Ok(id_to_dir_map)
}

pub(crate) fn read_comic_id(path: &Path) -> anyhow::Result<i64> {
    let metadata_str =
        std::fs::read_to_string(path).context(format!("读取`{}`失败", path.display()))?;
    let comic_json: serde_json::Value = serde_json::from_str(&metadata_str).context(format!(
        "将`{}`反序列化为serde_json::Value失败",
        path.display()
    ))?;
    comic_json
        .get("id")
        .and_then(serde_json::Value::as_i64)
        .context(format!("`{}`没有有效的`id`字段", path.display()))
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct RegisteredCbz {
    root: String,
    pub id: i64,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<crate::file_fingerprint::FileFingerprint>,
}

impl RegisteredCbz {
    fn existing_archive(&self) -> anyhow::Result<Option<&Path>> {
        let metadata = file_metadata_if_present(&self.path)
            .with_context(|| format!("无法检查已登记归档 `{}`", self.path.display()))?;
        Ok(metadata
            .filter(std::fs::Metadata::is_file)
            .map(|_| self.path.as_path()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryTag {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LibraryTagsSnapshot {
    #[serde(default)]
    pub tags: Vec<LibraryTag>,
    /// 以字符串形式保存 `comicId`（兼容 JS/JSON 对象键及负数本地导入 ID）→ 有序去重标签 ID 列表。
    #[serde(default)]
    pub comic_tags: BTreeMap<String, Vec<String>>,
}

pub(crate) const VALID_TAG_COLORS: &[&str] = &["pink", "blue", "slate"];
// 存量标签按原始值往返备份。新建只能使用当前 UI 的色板。
const LEGACY_TAG_COLORS: &[&str] = &["teal", "amber", "purple"];
const MAX_LIBRARY_TAGS: usize = 64;
const MAX_TAG_NAME_CHARS: usize = 24;
const MAX_TAGS_PER_COMIC: usize = 20;

fn normalize_tag_name(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "标签名称不能为空");
    let count = trimmed.chars().count();
    ensure!(
        count <= MAX_TAG_NAME_CHARS,
        "标签名称不能超过 {MAX_TAG_NAME_CHARS} 个字符"
    );
    ensure!(
        !trimmed.chars().any(char::is_control),
        "标签名称不能包含控制字符"
    );
    Ok(trimmed.to_string())
}

fn normalize_tag_color(raw: &str) -> anyhow::Result<String> {
    let lower = raw.trim().to_ascii_lowercase();
    ensure!(
        VALID_TAG_COLORS.contains(&lower.as_str()),
        "不支持的标签颜色：{raw}"
    );
    Ok(lower)
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct RemovedRecord {
    root: String,
    id: i64,
}

/// 只撤销本次移除新增的隐藏记录、删除的私有清单以及清理的自定义标签关联。
#[derive(Serialize, Deserialize)]
pub(crate) struct RemovalCatalogUndo {
    added_marks: Vec<RemovedRecord>,
    forgotten_files: BTreeMap<PathBuf, BTreeMap<PathBuf, crate::file_fingerprint::FileFingerprint>>,
    #[serde(default)]
    removed_tags: Vec<(String, String, Vec<String>)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LibraryCatalog {
    version: u8,
    imports: Vec<RegisteredCbz>,
    removed: Vec<RemovedRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    copied_files: BTreeMap<PathBuf, BTreeMap<PathBuf, crate::file_fingerprint::FileFingerprint>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tags_by_root: BTreeMap<String, LibraryTagsSnapshot>,
}

impl Default for LibraryCatalog {
    fn default() -> Self {
        Self {
            version: 1,
            imports: Vec::new(),
            removed: Vec::new(),
            copied_files: BTreeMap::new(),
            tags_by_root: BTreeMap::new(),
        }
    }
}

pub(crate) fn root_key(root: &Path) -> String {
    let path =
        std::fs::canonicalize(root).unwrap_or_else(|_| crate::utils::normalize_lexical_path(root));
    path.to_string_lossy().into_owned()
}

pub(crate) fn catalog_path(app: &AppHandle) -> PathBuf {
    app.state::<ConfigStorage>()
        .config_path()
        .with_file_name(".library.json")
}

/// 重新下载章节成功落盘后，若该漫画曾被「移除出书库」，自动清除移除黑名单使其恢复可见与可合并。
pub(crate) fn restore_comic_in_catalog(app: &AppHandle, root: &Path, comic_id: i64) {
    let _guard = CATALOG_LOCK.lock();
    let path = catalog_path(app);
    let mut catalog = match LibraryCatalog::load(&path) {
        Ok(catalog) => catalog,
        Err(error) => {
            tracing::warn!(comic_id, error = %error, "加载书库记录以恢复已移除漫画失败");
            return;
        }
    };
    if catalog.restore(root, comic_id) {
        if let Err(error) = catalog.save(&path) {
            tracing::warn!(comic_id, error = %error, "保存解除移除标记的书库记录失败");
        }
    }
}

impl LibraryCatalog {
    pub(crate) fn removal_undo(&self, next: &Self) -> RemovalCatalogUndo {
        let mut removed_tags = Vec::new();
        for (root, old_snap) in &self.tags_by_root {
            let next_map = next.tags_by_root.get(root);
            for (comic_key, tag_ids) in &old_snap.comic_tags {
                let still_present = next_map.is_some_and(|s| s.comic_tags.contains_key(comic_key));
                if !still_present {
                    removed_tags.push((root.clone(), comic_key.clone(), tag_ids.clone()));
                }
            }
        }
        RemovalCatalogUndo {
            added_marks: next
                .removed
                .iter()
                .filter(|mark| !self.removed.contains(mark))
                .cloned()
                .collect(),
            forgotten_files: self
                .copied_files
                .iter()
                .filter(|(path, _)| !next.copied_files.contains_key(*path))
                .map(|(path, files)| (path.clone(), files.clone()))
                .collect(),
            removed_tags,
        }
    }

    pub(crate) fn undo_removal_at(path: &Path, undo: &RemovalCatalogUndo) -> anyhow::Result<()> {
        let mut current = Self::load_for_scan(path)?;
        let previous_marks = current.removed.len();
        current
            .removed
            .retain(|mark| !undo.added_marks.contains(mark));
        let mut changed = current.removed.len() != previous_marks;
        for (book, files) in &undo.forgotten_files {
            // 同路径已经重新导入的新清单必须保留。
            if let std::collections::btree_map::Entry::Vacant(entry) =
                current.copied_files.entry(book.clone())
            {
                entry.insert(files.clone());
                changed = true;
            }
        }
        for (root, comic_key, tag_ids) in &undo.removed_tags {
            if let Some(snap) = current.tags_by_root.get_mut(root) {
                let valid: HashSet<&str> = snap.tags.iter().map(|t| t.id.as_str()).collect();
                let restored: Vec<String> = tag_ids
                    .iter()
                    .filter(|id| valid.contains(id.as_str()))
                    .cloned()
                    .collect();
                if !restored.is_empty() && !snap.comic_tags.contains_key(comic_key) {
                    snap.comic_tags.insert(comic_key.clone(), restored);
                    changed = true;
                }
            }
        }
        if changed {
            current.save(path)?;
        }
        Ok(())
    }

    pub(crate) fn record_copied_files(
        &mut self,
        book: PathBuf,
        files: BTreeMap<PathBuf, crate::file_fingerprint::FileFingerprint>,
    ) {
        self.copied_files.insert(book, files);
    }

    pub(crate) fn forget_copied_files(&mut self, path: &Path) {
        self.copied_files.remove(path);
    }

    pub(crate) fn copied_files(
        &self,
        book: &Path,
    ) -> Option<&BTreeMap<PathBuf, crate::file_fingerprint::FileFingerprint>> {
        self.copied_files.get(book)
    }

    /// 扫描和诊断可以查看单个旧备份或覆盖写恢复副本；若目录可写则顺带自愈还原，不可写或损坏时保留原状。
    pub(crate) fn load_for_scan(path: &Path) -> anyhow::Result<Self> {
        let active_path = crate::state_recovery::active_path_with(path, "library", |bytes| {
            Self::parse(bytes).is_ok()
        });
        match std::fs::read(&active_path) {
            Ok(bytes) => match Self::parse(&bytes) {
                Ok(catalog) => Ok(catalog),
                Err(primary_err) => {
                    if let Some(recover) = atomic_fs::find_overwrite_recover_backup(path)? {
                        if let Ok(recover_bytes) = std::fs::read(&recover) {
                            if let Ok(catalog) = Self::parse(&recover_bytes) {
                                return Ok(catalog);
                            }
                        }
                    }
                    Err(primary_err)
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(recover) = atomic_fs::find_overwrite_recover_backup(path)? {
                    Self::parse(&std::fs::read(&recover).context("读取书库记录恢复副本失败")?)
                } else if let Some(backup) = atomic_fs::find_legacy_file_backup(path)? {
                    Self::parse(&std::fs::read(&backup).context("读取书库记录备份失败")?)
                } else {
                    Ok(Self::default())
                }
            }
            Err(error) => Err(error).context("读取书库记录失败"),
        }
        .with_context(|| format!("无法核对书库记录 `{}`", path.display()))
    }

    /// 读取书库记录。覆盖写中断留有 `.recover-<uuid>` 时优先无损还原；
    /// 真正损坏时先把原文件改名备份（便于恢复与排查），再以空记录继续，避免坏文件让整个书库无法自愈。
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let active_path = crate::state_recovery::active_path_with(path, "library", |bytes| {
            Self::parse(bytes).is_ok()
        });
        atomic_fs::recover_file_backup(&active_path)?;
        let bytes = match std::fs::read(&active_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error).context("读取书库记录失败"),
        };
        match Self::parse(&bytes) {
            Ok(catalog) => Ok(catalog),
            Err(error) => {
                let backup = active_path.with_file_name(format!(
                    "{}.corrupt-{}",
                    active_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    uuid::Uuid::new_v4()
                ));
                match std::fs::rename(&active_path, &backup) {
                    Ok(()) => tracing::error!(
                        error = %error,
                        backup = %backup.display(),
                        "书库记录损坏，已备份原文件并以空记录继续"
                    ),
                    Err(rename_error) => tracing::error!(
                        error = %error,
                        rename_error = %rename_error,
                        "书库记录损坏且无法备份，本次以空记录继续"
                    ),
                }
                Ok(Self::default())
            }
        }
    }

    fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let catalog: Self = serde_json::from_slice(bytes).context("书库记录文件损坏")?;
        ensure!(catalog.version == 1, "不支持的书库记录版本");
        Ok(catalog)
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        atomic_fs::write(path, serde_json::to_vec_pretty(self)?)
    }

    /// 删除事务回滚/恢复使用：这些路径已在“隔离改名失败”分支被直接删除，
    /// 不能再把它们的导入记录写回书库。
    ///
    /// 只丢弃当前确实不存在的路径：若崩溃发生在删除之前，文件仍在，记录必须保留。
    pub fn forget_missing_paths(&mut self, paths: &[PathBuf]) {
        let missing: Vec<&PathBuf> = paths.iter().filter(|path| !path.exists()).collect();
        if missing.is_empty() {
            return;
        }
        self.imports.retain(|record| {
            let record_path =
                std::fs::canonicalize(&record.path).unwrap_or_else(|_| record.path.clone());
            !missing
                .iter()
                .any(|path| record_path == **path || record_path.starts_with(*path))
        });
    }

    pub fn removed_ids(&self, root: &Path) -> HashSet<i64> {
        let key = root_key(root);
        self.removed
            .iter()
            .filter(|record| record.root == key)
            .map(|record| record.id)
            .collect()
    }

    pub fn visible_imports(&self, root: &Path) -> Vec<RegisteredCbz> {
        let key = root_key(root);
        let removed = self.removed_ids(root);
        self.imports
            .iter()
            .filter(|record| record.root == key && !removed.contains(&record.id))
            .cloned()
            .collect()
    }

    pub(crate) fn has_import_in_another_root(&self, root: &Path, canonical_path: &Path) -> bool {
        let key = root_key(root);
        self.imports.iter().any(|record| {
            record.root != key
                && (record.path == canonical_path
                    || record
                        .path
                        .canonicalize()
                        .is_ok_and(|path| path == canonical_path))
        })
    }

    pub fn restore(&mut self, root: &Path, id: i64) -> bool {
        let key = root_key(root);
        let before = self.removed.len();
        self.removed
            .retain(|record| record.root != key || record.id != id);
        before != self.removed.len()
    }

    pub fn remove(&mut self, root: &Path, id: i64) {
        let key = root_key(root);
        let record = RemovedRecord {
            root: key.clone(),
            id,
        };
        if !self.removed.contains(&record) {
            self.removed.push(record);
        }
        if let Some(snap) = self.tags_by_root.get_mut(&key) {
            snap.comic_tags.remove(&id.to_string());
        }
    }

    pub(crate) fn tags_snapshot(&self, root: &Path) -> LibraryTagsSnapshot {
        self.tags_by_root
            .get(&root_key(root))
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn create_tag(
        &mut self,
        root: &Path,
        name: &str,
        color: &str,
    ) -> anyhow::Result<LibraryTagsSnapshot> {
        let clean_name = normalize_tag_name(name)?;
        let clean_color = normalize_tag_color(color)?;
        let key = root_key(root);
        let snap = self.tags_by_root.entry(key).or_default();
        ensure!(
            snap.tags.len() < MAX_LIBRARY_TAGS,
            "自定义标签最多支持 {MAX_LIBRARY_TAGS} 个"
        );
        let lower_name = clean_name.to_lowercase();
        ensure!(
            !snap
                .tags
                .iter()
                .any(|tag| tag.name.to_lowercase() == lower_name),
            "标签「{clean_name}」已存在"
        );
        snap.tags.push(LibraryTag {
            id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
            name: clean_name,
            color: clean_color,
        });
        Ok(snap.clone())
    }

    pub(crate) fn update_tag(
        &mut self,
        root: &Path,
        tag_id: &str,
        name: &str,
        color: &str,
    ) -> anyhow::Result<LibraryTagsSnapshot> {
        let clean_name = normalize_tag_name(name)?;
        let key = root_key(root);
        let snap = self.tags_by_root.get_mut(&key).context("目标标签不存在")?;
        let lower_name = clean_name.to_lowercase();
        ensure!(
            !snap
                .tags
                .iter()
                .any(|tag| tag.id != tag_id && tag.name.to_lowercase() == lower_name),
            "标签「{clean_name}」已存在"
        );
        let target = snap
            .tags
            .iter_mut()
            .find(|tag| tag.id == tag_id)
            .context("目标标签不存在")?;
        if color != target.color || !LEGACY_TAG_COLORS.contains(&color) {
            target.color = normalize_tag_color(color)?;
        }
        target.name = clean_name;
        Ok(snap.clone())
    }

    pub(crate) fn delete_tag(
        &mut self,
        root: &Path,
        tag_id: &str,
    ) -> anyhow::Result<LibraryTagsSnapshot> {
        let key = root_key(root);
        let snap = self.tags_by_root.entry(key).or_default();
        let before = snap.tags.len();
        snap.tags.retain(|tag| tag.id != tag_id);
        ensure!(snap.tags.len() != before, "目标标签不存在");
        snap.comic_tags.retain(|_, ids| {
            ids.retain(|id| id != tag_id);
            !ids.is_empty()
        });
        Ok(snap.clone())
    }

    pub(crate) fn set_comic_tags(
        &mut self,
        root: &Path,
        comic_ids: &[i64],
        add_tag_ids: &[String],
        remove_tag_ids: &[String],
    ) -> anyhow::Result<LibraryTagsSnapshot> {
        ensure!(!comic_ids.is_empty(), "请先选择至少一本漫画");
        let key = root_key(root);
        let snap = self.tags_by_root.entry(key).or_default();
        let valid_ids: HashSet<&str> = snap.tags.iter().map(|t| t.id.as_str()).collect();
        for tag_id in add_tag_ids {
            ensure!(
                valid_ids.contains(tag_id.as_str()),
                "要添加的标签不存在或已被删除"
            );
        }
        let remove_set: HashSet<&str> = remove_tag_ids.iter().map(String::as_str).collect();
        for &comic_id in comic_ids {
            let comic_key = comic_id.to_string();
            let entry = snap.comic_tags.entry(comic_key.clone()).or_default();
            entry.retain(|id| valid_ids.contains(id.as_str()) && !remove_set.contains(id.as_str()));
            for tag_id in add_tag_ids {
                if !entry.contains(tag_id) {
                    ensure!(
                        entry.len() < MAX_TAGS_PER_COMIC,
                        "单本漫画最多绑定 {MAX_TAGS_PER_COMIC} 个标签"
                    );
                    entry.push(tag_id.clone());
                }
            }
            if entry.is_empty() {
                snap.comic_tags.remove(&comic_key);
            }
        }
        Ok(snap.clone())
    }

    pub(crate) fn validate_tags_snapshot(snapshot: &LibraryTagsSnapshot) -> anyhow::Result<()> {
        ensure!(
            snapshot.tags.len() <= MAX_LIBRARY_TAGS,
            "自定义标签数量超出上限"
        );
        let mut seen_ids = HashSet::with_capacity(snapshot.tags.len());
        let mut seen_names = HashSet::with_capacity(snapshot.tags.len());
        for tag in &snapshot.tags {
            ensure!(
                !tag.id.trim().is_empty() && tag.id.len() <= 64,
                "标签编号格式无效"
            );
            ensure!(seen_ids.insert(tag.id.as_str()), "存在重复标签编号");
            let clean_name = normalize_tag_name(&tag.name)?;
            ensure!(
                seen_names.insert(clean_name.to_lowercase()),
                "存在重复标签名称"
            );
            if !LEGACY_TAG_COLORS.contains(&tag.color.as_str()) {
                normalize_tag_color(&tag.color)?;
            }
        }
        for (comic_key, tag_ids) in &snapshot.comic_tags {
            let parsed = comic_key.parse::<i64>().context("标签关联的作品编号无效")?;
            ensure!(
                comic_key == &parsed.to_string(),
                "标签关联的作品编号格式无效"
            );
            ensure!(
                tag_ids.len() <= MAX_TAGS_PER_COMIC,
                "单本漫画绑定的标签过多"
            );
            let mut comic_seen = HashSet::with_capacity(tag_ids.len());
            for id in tag_ids {
                ensure!(seen_ids.contains(id.as_str()), "标签关联引用了不存在的标签");
                ensure!(comic_seen.insert(id.as_str()), "同一作品包含重复标签引用");
            }
        }
        Ok(())
    }

    pub(crate) fn replace_tags_snapshot(&mut self, root: &Path, snapshot: LibraryTagsSnapshot) {
        let key = root_key(root);
        if snapshot.tags.is_empty() && snapshot.comic_tags.is_empty() {
            self.tags_by_root.remove(&key);
        } else {
            self.tags_by_root.insert(key, snapshot);
        }
    }

    #[cfg(test)]
    pub(crate) fn register(&mut self, root: &Path, path: &Path) -> anyhow::Result<(i64, bool)> {
        let fingerprint =
            crate::file_fingerprint::FileFingerprint::read(path)?.context("归档已移除")?;
        self.register_verified(root, path, fingerprint)
    }

    pub(crate) fn register_verified(
        &mut self,
        root: &Path,
        path: &Path,
        fingerprint: crate::file_fingerprint::FileFingerprint,
    ) -> anyhow::Result<(i64, bool)> {
        let path = std::fs::canonicalize(path)?;
        let key = root_key(root);
        if let Some(record) = self
            .imports
            .iter_mut()
            .find(|record| record.root == key && root_key(&record.path) == root_key(&path))
        {
            ensure!(
                record.fingerprint.is_none_or(|old| old == fingerprint),
                "原登记路径上的文件内容已改变，请复制导入新书"
            );
            record.fingerprint = Some(fingerprint);
            let id = record.id;
            return Ok((id, self.restore(root, id)));
        }
        let digest = format!("{:x}", md5::compute(root_key(&path)));
        let id = -i64::from_str_radix(&digest[..13], 16)?.max(1);
        ensure!(
            !self
                .imports
                .iter()
                .any(|record| record.root == key && record.id == id),
            "导入文件的编号发生冲突"
        );
        self.imports.push(RegisteredCbz {
            root: key,
            id,
            path,
            fingerprint: Some(fingerprint),
        });
        self.restore(root, id);
        Ok((id, true))
    }
}

pub(crate) fn registered_cbz_comic(record: &RegisteredCbz) -> anyhow::Result<crate::types::Comic> {
    use crate::types::{ChapterInfo, Comic};
    let path = record
        .existing_archive()?
        .context("已登记的 CBZ 文件不存在")?;
    let original = recognized_archive_data(Comic::from_cbz(path))?;
    let local_cover_data = original
        .as_ref()
        .and_then(|comic| comic.local_cover_data.clone())
        .or_else(|| crate::comic_scanner::load_local_cover_data(&record.path));
    let title = record
        .path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let inspected = recognized_archive_data(crate::comic_scanner::inspect_cbz_chapters(path))?
        .unwrap_or_default();
    let chapter_infos = if inspected.is_empty() {
        vec![ChapterInfo {
            chapter_id: record.id - 1,
            chapter_title: "第1话".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(record.path.clone()),
        }]
    } else {
        inspected
            .into_iter()
            .enumerate()
            .map(|(idx, (order, chapter_title))| ChapterInfo {
                chapter_id: record
                    .id
                    .saturating_sub(i64::try_from(idx + 1).unwrap_or(i64::MAX)),
                chapter_title,
                order,
                is_downloaded: Some(true),
                chapter_download_dir: Some(record.path.clone()),
            })
            .collect()
    };
    Ok(Comic {
        id: record.id,
        name: original.as_ref().map_or(title, |comic| comic.name.clone()),
        author: original
            .as_ref()
            .map_or_else(Vec::new, |comic| comic.author.clone()),
        tags: original
            .as_ref()
            .map_or_else(Vec::new, |comic| comic.tags.clone()),
        chapter_infos,
        comic_download_dir: Some(record.path.clone()),
        is_downloaded: Some(true),
        local_cover_data,
        ..Comic::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_scan_keeps_legacy_archives_and_skips_unrelated_or_invalid_content() {
        use std::io::Write;

        let root = std::env::temp_dir().join(format!("jm-index-format-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("invalid-meta")).unwrap();
        let legacy = root.join("legacy.cbz");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&legacy).unwrap());
        writer
            .start_file("1.jpg", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"fixture page").unwrap();
        writer.finish().unwrap();
        std::fs::write(root.join("broken.cbz"), b"not a ZIP").unwrap();
        std::fs::write(root.join("unrelated.txt"), b"notes").unwrap();
        std::fs::write(root.join("invalid-meta").join("元数据.json"), b"{}").unwrap();

        let map = scan_id_to_dir_map(&root, &LibraryCatalog::default()).unwrap();
        assert_eq!(
            map,
            HashMap::from([(crate::comic_scanner::external_cbz_id(&legacy), legacy)])
        );
        assert!(scan_id_to_dir_map(&root.join("missing"), &LibraryCatalog::default()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scan_reads_legacy_catalog_backup_without_renaming_or_quarantining_files() {
        let root =
            std::env::temp_dir().join(format!("jm-read-only-catalog-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(".library.json");
        let backup = root.join(format!("..library.json.backup-{}", uuid::Uuid::new_v4()));
        let mut saved = LibraryCatalog::default();
        saved.remove(&root, 7);
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&backup, &bytes).unwrap();

        assert!(LibraryCatalog::load_for_scan(&path)
            .unwrap()
            .removed_ids(&root)
            .contains(&7));
        assert!(!path.exists());
        assert_eq!(std::fs::read(&backup).unwrap(), bytes);

        std::fs::write(&path, b"corrupt catalog").unwrap();
        assert!(LibraryCatalog::load_for_scan(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt catalog");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn unreadable_metadata_invalidates_both_cold_and_cached_partial_path_indexes() {
        use crate::library_sources::scan_downloaded_comics;
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!("jm-index-io-{}", uuid::Uuid::new_v4()));
        for id in [1, 2] {
            let book_dir = root.join(id.to_string());
            let chapter_dir = book_dir.join("第1话");
            std::fs::create_dir_all(&chapter_dir).unwrap();
            let comic = Comic {
                id,
                chapter_infos: vec![crate::types::ChapterInfo {
                    chapter_id: id * 10,
                    chapter_title: "第1话".into(),
                    order: 1,
                    is_downloaded: None,
                    chapter_download_dir: None,
                }],
                ..Comic::default()
            };
            std::fs::write(
                book_dir.join("元数据.json"),
                serde_json::to_vec(&comic).unwrap(),
            )
            .unwrap();
            std::fs::write(chapter_dir.join("0001.jpg"), b"page").unwrap();
        }
        let metadata = root.join("2").join("元数据.json");
        let exclusive = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&metadata)
            .unwrap();

        let cache = DownloadedLibraryCache::new();
        let paths = cache.begin_at(&root);
        let full = cache.begin_at(&root);
        let cold_error = scan_id_to_dir_map(&root, &LibraryCatalog::default()).unwrap_err();
        assert!(is_library_storage_error(&cold_error));
        assert!(format!("{cold_error:#}").contains(&metadata.display().to_string()));
        let scan = scan_downloaded_comics(&root).unwrap();
        let gap = scan
            .io_gap
            .clone()
            .expect("unreadable metadata must mark the scan incomplete");
        assert_eq!(
            scan.comics.iter().map(|comic| comic.id).collect::<Vec<_>>(),
            [1]
        );
        assert!(cache.publish_scan(
            &full,
            &scan.comics.iter().collect::<Vec<_>>(),
            scan.skipped.clone(),
            scan.io_gap,
            &[]
        ));
        assert_eq!(cache.get(&root), Some(Err(gap.clone())));
        assert_eq!(cache.scan_summary(&root), Some((1, scan.skipped, true)));
        assert!(cache.comic(&root, 1).is_some());
        assert_eq!(
            cache.publish_paths(&paths, Ok(HashMap::new())),
            Some(Err(gap))
        );

        drop(exclusive);
        let recovered = scan_downloaded_comics(&root).unwrap();
        assert!(recovered.io_gap.is_none());
        assert!(cache.publish_scan(
            &cache.begin_at(&root),
            &recovered.comics.iter().collect::<Vec<_>>(),
            recovered.skipped,
            recovered.io_gap,
            &[]
        ));
        assert_eq!(cache.get(&root).unwrap().unwrap().len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn path_scan_errors_are_reused_until_invalidation_or_a_full_scan() {
        let cache = DownloadedLibraryCache::new();
        let root = Path::new("downloads");
        let first = cache.begin_at(root);
        let failure = Err("cannot read a child directory".into());
        assert_eq!(
            cache.publish_paths(&first, failure.clone()),
            Some(failure.clone())
        );
        assert_eq!(cache.get(root), Some(failure.clone()));
        assert_eq!(
            cache.publish_paths(&cache.begin_at(root), Ok(HashMap::new())),
            Some(failure)
        );
        cache.invalidate();
        assert!(cache.get(root).is_none());
    }

    #[test]
    fn removed_records_survive_restart_preserve_files_and_can_be_reimported() {
        let root = std::env::temp_dir().join(format!("jm-catalog-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("漫画.cbz");
        std::fs::write(&source, b"original data").unwrap();
        let path = root.join("catalog.json");
        let mut catalog = LibraryCatalog::default();
        let (id, added) = catalog.register(&root, &source).unwrap();
        assert!(added);
        catalog.remove(&root, id);
        catalog.save(&path).unwrap();
        let mut restored = LibraryCatalog::load(&path).unwrap();
        assert!(restored.visible_imports(&root).is_empty());
        assert!(!restored
            .removed_ids(&root.join("other-library"))
            .contains(&id));
        assert_eq!(std::fs::read(&source).unwrap(), b"original data");
        assert_eq!(restored.register(&root, &source).unwrap(), (id, true));
        assert_eq!(restored.visible_imports(&root).len(), 1);
        assert_eq!(restored.register(&root, &source).unwrap(), (id, false));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_backs_up_corrupt_catalog_and_starts_empty() {
        let root = std::env::temp_dir().join(format!("jm-catalog-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(".library.json");
        std::fs::write(&path, b"{ not json").unwrap();
        let catalog = LibraryCatalog::load(&path).unwrap();
        assert!(catalog.visible_imports(&root).is_empty());
        assert!(!path.exists(), "损坏文件应被改名而不是留在原位");
        let backups = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
            .count();
        assert_eq!(backups, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn forget_missing_paths_keeps_records_for_files_that_still_exist() {
        let root = std::env::temp_dir().join(format!("jm-catalog-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let kept = root.join("kept.cbz");
        let deleted = root.join("deleted.cbz");
        std::fs::write(&kept, b"kept").unwrap();
        std::fs::write(&deleted, b"deleted").unwrap();
        let kept = std::fs::canonicalize(kept).unwrap();
        let deleted = std::fs::canonicalize(deleted).unwrap();
        let mut catalog = LibraryCatalog::default();
        let (kept_id, _) = catalog.register(&root, &kept).unwrap();
        let (deleted_id, _) = catalog.register(&root, &deleted).unwrap();
        std::fs::remove_file(&deleted).unwrap();

        catalog.forget_missing_paths(&[deleted]);
        // 文件仍存在的路径不能误删记录（崩溃可能发生在真正删除之前）
        catalog.forget_missing_paths(&[kept]);

        let ids: Vec<i64> = catalog
            .visible_imports(&root)
            .iter()
            .map(|record| record.id)
            .collect();
        assert_eq!(ids, vec![kept_id]);
        assert!(!ids.contains(&deleted_id));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalidation_fences_both_scan_paths_and_late_ipc_responses() {
        use std::sync::Barrier;

        let cache = DownloadedLibraryCache::new();
        let root = Path::new("downloads");
        let old_snapshot_taken = Barrier::new(2);
        let allow_old_publication = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let paths = cache.begin_at(root);
                let full = cache.begin_at(root);
                let comic = Comic {
                    id: 1,
                    comic_download_dir: Some(root.join("old.cbz")),
                    ..Comic::default()
                };
                old_snapshot_taken.wait();
                allow_old_publication.wait();
                assert!(cache
                    .publish_paths(&paths, Ok(HashMap::from([(1, root.join("old.cbz"))])))
                    .is_none());
                assert!(!cache.publish_scan(&full, &[&comic], vec!["old".into()], None, &[]));
                assert!(!cache.is_current(&full));
            });
            old_snapshot_taken.wait();
            cache.invalidate();
            let latest = cache.begin_at(root);
            assert!(cache.publish_scan(&latest, &[], vec!["new".into()], None, &[]));
            allow_old_publication.wait();
        });
        assert!(cache.get(root).unwrap().unwrap().is_empty());
        assert!(cache.comic(root, 1).is_none());
        assert_eq!(
            cache.scan_summary(root),
            Some((0, vec!["new".into()], false))
        );
    }

    #[test]
    fn full_scan_replaces_all_views_and_outlives_late_path_only_scans() {
        let cache = DownloadedLibraryCache::new();
        let root = Path::new("downloads");
        let old_full = cache.begin_at(root);
        let full = cache.begin_at(root);
        let paths = cache.begin_at(root);
        let comic = Comic {
            id: 1,
            comic_download_dir: Some(root.join("chapter.cbz")),
            local_cover_data: Some("large-cover".into()),
            ..Comic::default()
        };
        assert!(cache.publish_scan(&full, &[&comic], vec!["one".into()], None, &[]));
        assert!(!cache.publish_scan(&old_full, &[], Vec::new(), None, &[]));
        assert!(!cache.is_current(&old_full));
        assert!(cache.is_same_generation(&old_full));
        assert_eq!(
            cache.publish_paths(&paths, Ok(HashMap::new())),
            cache.get(root)
        );
        assert_eq!(
            cache.get(root).unwrap().unwrap().get(&1),
            comic.comic_download_dir.as_ref()
        );
        assert!(cache.comic(root, 1).unwrap().local_cover_data.is_none());
        assert_eq!(
            cache.scan_summary(root),
            Some((1, vec!["one".into()], false))
        );
        assert!(cache.comic(Path::new("other"), 1).is_none());
        cache.invalidate();
        assert!(!cache.is_same_generation(&full));
        assert!(cache.scan_summary(root).is_none());
    }

    #[test]
    fn switching_away_and_back_rejects_the_original_root_ticket() {
        let cache = DownloadedLibraryCache::new();
        let root = Path::new("first");
        let original = cache.begin_at(root);
        cache.invalidate();
        let second = cache.begin_at(Path::new("second"));
        assert!(cache.publish_paths(&second, Ok(HashMap::new())).is_some());
        cache.invalidate();
        let returned = cache.begin_at(root);
        assert!(cache.publish_scan(&returned, &[], Vec::new(), None, &[]));
        assert!(!cache.is_current(&original));
        assert!(!cache.is_current(&second));
        assert!(cache.is_current(&returned));
    }

    #[test]
    fn restore_clears_removed_id_for_matching_root() {
        let root = std::env::temp_dir().join(format!("jm-restore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let mut catalog = LibraryCatalog::default();
        catalog.remove(&root, 42);
        catalog.remove(&other, 42);

        assert!(catalog.removed_ids(&root).contains(&42));
        assert!(catalog.restore(&root, 42));
        assert!(!catalog.restore(&root, 42));
        assert!(!catalog.removed_ids(&root).contains(&42));
        assert!(catalog.removed_ids(&other).contains(&42));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn online_detail_marks_both_legacy_subdir_and_flat_cbz_chapters_downloaded() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("jm-online-coexist-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let legacy_dir = root.join("历史标题");
        let legacy_cbz_dir = legacy_dir.join("cbz");
        std::fs::create_dir_all(&legacy_cbz_dir).unwrap();
        std::fs::write(legacy_dir.join("元数据.json"), br#"{"id":777}"#).unwrap();
        {
            let mut zip = zip::ZipWriter::new(
                std::fs::File::create(legacy_cbz_dir.join("第1话.cbz")).unwrap(),
            );
            zip.start_file("0001.jpg", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"p1").unwrap();
            zip.finish().unwrap();
        }
        let flat_cbz = root.join(crate::comic_scanner::storage_cbz_filename(
            "新标题",
            777,
            7772,
        ));
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&flat_cbz).unwrap());
            zip.start_file("元数据.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(br#"{"id":777}"#).unwrap();
            zip.start_file("chapter.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(br#"{"comicId":777,"chapterId":7772}"#)
                .unwrap();
            zip.start_file("0001.jpg", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"p2").unwrap();
            zip.finish().unwrap();
        }

        let map = scan_id_to_dir_map(&root, &LibraryCatalog::default()).unwrap();
        let mut online = Comic {
            id: 777,
            name: "新标题".into(),
            chapter_infos: vec![
                crate::types::ChapterInfo {
                    chapter_id: 7771,
                    chapter_title: "第1话".into(),
                    order: 1,
                    is_downloaded: None,
                    chapter_download_dir: None,
                },
                crate::types::ChapterInfo {
                    chapter_id: 7772,
                    chapter_title: "第2话".into(),
                    order: 2,
                    is_downloaded: None,
                    chapter_download_dir: None,
                },
            ],
            ..Comic::default()
        };
        online.update_fields(&map).unwrap();
        assert_eq!(online.is_downloaded, Some(true));
        assert_eq!(online.chapter_infos[0].is_downloaded, Some(true));
        assert_eq!(online.chapter_infos[1].is_downloaded, Some(true));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_library_tags_crud_batch_assign_and_removal_undo() {
        let dir = std::env::temp_dir().join(format!("jm-tags-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let root_a = dir.join("root-a");
        let root_b = dir.join("root-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let catalog_file = dir.join(".library.json");

        let mut catalog = LibraryCatalog::default();
        let snap1 = catalog.create_tag(&root_a, " 精品收藏 ", "pink").unwrap();
        assert_eq!(snap1.tags.len(), 1);
        let tag_a = snap1.tags[0].id.clone();
        // 同书库忽略大小写防重名
        assert!(catalog.create_tag(&root_a, "精品收藏", "blue").is_err());
        // 不同书库互不干扰
        assert!(catalog.create_tag(&root_b, "精品收藏", "blue").is_ok());

        let snap2 = catalog.create_tag(&root_a, "待补完", "blue").unwrap();
        let tag_b = snap2.tags[1].id.clone();

        // 批量打标签并去重
        let assigned = catalog
            .set_comic_tags(
                &root_a,
                &[1001, -2002],
                &[tag_a.clone(), tag_b.clone()],
                &[],
            )
            .unwrap();
        assert_eq!(
            assigned.comic_tags.get("1001"),
            Some(&vec![tag_a.clone(), tag_b.clone()])
        );
        assert_eq!(
            assigned.comic_tags.get("-2002"),
            Some(&vec![tag_a.clone(), tag_b.clone()])
        );

        // 修改名称和颜色保持关联 ID 不变
        let renamed = catalog
            .update_tag(&root_a, &tag_a, "年度必看", "slate")
            .unwrap();
        assert_eq!(renamed.tags[0].name, "年度必看");
        assert_eq!(renamed.tags[0].color, "slate");
        assert_eq!(renamed.comic_tags.get("1001").unwrap()[0], tag_a);

        // 移除漫画记录时清除关联并支持事务撤销恢复
        catalog.save(&catalog_file).unwrap();
        let before_remove = catalog.clone();
        catalog.remove(&root_a, 1001);
        assert!(!catalog
            .tags_snapshot(&root_a)
            .comic_tags
            .contains_key("1001"));
        let undo = before_remove.removal_undo(&catalog);
        catalog.save(&catalog_file).unwrap();
        LibraryCatalog::undo_removal_at(&catalog_file, &undo).unwrap();
        let after_undo = LibraryCatalog::load(&catalog_file).unwrap();
        assert_eq!(
            after_undo.tags_snapshot(&root_a).comic_tags.get("1001"),
            Some(&vec![tag_a.clone(), tag_b.clone()])
        );

        // 删除标签时级联清理所有漫画引用
        let mut reloaded = after_undo;
        let after_del = reloaded.delete_tag(&root_a, &tag_a).unwrap();
        assert_eq!(after_del.tags.len(), 1);
        assert_eq!(after_del.comic_tags.get("1001"), Some(&vec![tag_b.clone()]));
        assert!(LibraryCatalog::validate_tags_snapshot(&after_del).is_ok());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn truncated_library_catalog_restores_from_overwrite_recover_without_quarantine() {
        let dir = std::env::temp_dir().join(format!("jm-cat-recover-{}", uuid::Uuid::new_v4()));
        let root = dir.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let catalog_file = dir.join(".library.json");

        let mut catalog = LibraryCatalog::default();
        let snap = catalog.create_tag(&root, "连载追更", "pink").unwrap();
        let tag_id = snap.tags[0].id.clone();
        catalog
            .set_comic_tags(&root, &[777], std::slice::from_ref(&tag_id), &[])
            .unwrap();
        catalog.remove(&root, 888);
        catalog.save(&catalog_file).unwrap();
        let valid_bytes = std::fs::read(&catalog_file).unwrap();

        // 1. load 恢复覆盖写半截损坏的 .library.json
        let recover_a = dir.join(format!("..library.json.recover-{}", uuid::Uuid::new_v4()));
        std::fs::write(&recover_a, &valid_bytes).unwrap();
        std::fs::write(&catalog_file, b"{\"version\":1,\"trun").unwrap();

        let loaded = LibraryCatalog::load(&catalog_file).unwrap();
        assert_eq!(loaded.tags_snapshot(&root).tags.len(), 1);
        assert_eq!(
            loaded.tags_snapshot(&root).comic_tags.get("777"),
            Some(&vec![tag_id.clone()])
        );
        assert!(loaded.removed_ids(&root).contains(&888));
        assert!(!recover_a.exists());
        assert!(
            !std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().contains(".corrupt-")),
            "恢复成功时不应将 .library.json 误隔离为 .corrupt-*"
        );

        // 2. load_for_scan 同样能从 .recover-* 还原
        let recover_b = dir.join(format!("..library.json.recover-{}", uuid::Uuid::new_v4()));
        std::fs::write(&recover_b, &valid_bytes).unwrap();
        std::fs::write(&catalog_file, b"{").unwrap();
        let scanned = LibraryCatalog::load_for_scan(&catalog_file).unwrap();
        assert_eq!(scanned.tags_snapshot(&root).tags.len(), 1);
        assert!(!recover_b.exists());

        std::fs::remove_dir_all(dir).unwrap();
    }
}

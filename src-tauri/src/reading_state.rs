//! 按书库根目录隔离的阅读进度、书签与单书阅读方式原子持久化模块。
//!
//! - 落盘路径：`<config_base_dir>/reading-state.json`，采用 [`crate::atomic_fs`] 与
//!   [`crate::state_recovery::active_path_with`] 自动恢复覆盖写中断留下的 `.recover-<uuid>`；
//! - 升级兼容：`legacy` 桶承接旧版 WebView `localStorage`（`joymanga_reading_state_v1`）一次性导入，
//!   各书库根目录读取时自动叠加 `legacy`（扣除该书库单独忘却的作品/单条删除的书签/清除的单书视图），
//!   使已有用户在任意书库升级后均 100% 保留进度与书签，且在书库 A 删除作品绝不误伤书库 B；
//! - 事务一致：纳入 [`crate::state_transactions::StateJournal`]，恢复备份中途失败或崩溃可原子回滚。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use parking_lot::Mutex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use specta::Type;
use tauri::{AppHandle, Manager};

use crate::config::ConfigStorage;
use crate::errors::{CommandError, CommandResult};
use crate::extensions::AppHandleExt;
use crate::{atomic_fs, state_recovery};

pub const READING_STATE_VERSION: u32 = 1;
const STORE_FORMAT_VERSION: u32 = 1;
pub const MAX_PROGRESS_ENTRIES: usize = 1_000;
pub const MAX_BOOKMARKS: usize = 500;
pub const MAX_BOOK_VIEWERS: usize = 1_000;
pub const MAX_TITLE_CHARS: usize = 256;
pub const MAX_SAFE_JS_INTEGER: i64 = 9_007_199_254_740_991;

/// 全局阅读状态持久化互斥锁。锁序位于 `CONFIG_WRITE_LOCK` / `CATALOG_LOCK` 之后，内部不再获取其他外层锁。
pub(crate) static READING_STATE_LOCK: Mutex<()> = Mutex::new(());

fn serialize_js_number<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if value.is_finite()
        && value.fract() == 0.0
        && *value >= -(MAX_SAFE_JS_INTEGER as f64)
        && *value <= (MAX_SAFE_JS_INTEGER as f64)
    {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

fn deserialize_book_viewers<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, BookViewer>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<BTreeMap<String, BookViewer>>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum BookViewer {
    RightToLeft,
    LeftToRight,
    Scroll,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReadingProgress {
    pub comic_id: i64,
    pub chapter_id: i64,
    pub comic_title: String,
    pub chapter_title: String,
    pub page: i64,
    pub total_pages: i64,
    #[serde(serialize_with = "serialize_js_number")]
    #[specta(type = f64)]
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReadingBookmark {
    pub id: String,
    pub comic_id: i64,
    pub chapter_id: i64,
    pub comic_title: String,
    pub chapter_title: String,
    pub page: i64,
    pub total_pages: i64,
    #[serde(serialize_with = "serialize_js_number")]
    #[specta(type = f64)]
    pub updated_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReadingStatePayload {
    pub version: u32,
    pub progress: BTreeMap<String, ReadingProgress>,
    pub bookmarks: Vec<ReadingBookmark>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_book_viewers"
    )]
    #[specta(type = BTreeMap<String, BookViewer>)]
    pub book_viewers: BTreeMap<String, BookViewer>,
}

impl Default for ReadingStatePayload {
    fn default() -> Self {
        Self {
            version: READING_STATE_VERSION,
            progress: BTreeMap::new(),
            bookmarks: Vec::new(),
            book_viewers: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReadingStateSnapshot {
    pub state: ReadingStatePayload,
    pub local_storage_migrated: bool,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScopedReadingState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    progress: BTreeMap<String, ReadingProgress>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bookmarks: Vec<ReadingBookmark>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_book_viewers"
    )]
    book_viewers: BTreeMap<String, BookViewer>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    forgotten_comics: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    removed_legacy_bookmarks: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    cleared_legacy_viewers: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingStateFile {
    version: u32,
    #[serde(default)]
    local_storage_migrated: bool,
    #[serde(default)]
    legacy: ScopedReadingState,
    #[serde(default)]
    libraries: BTreeMap<String, ScopedReadingState>,
}

impl Default for ReadingStateFile {
    fn default() -> Self {
        Self {
            version: STORE_FORMAT_VERSION,
            local_storage_migrated: false,
            legacy: ScopedReadingState::default(),
            libraries: BTreeMap::new(),
        }
    }
}

pub(crate) fn reading_state_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("reading-state.json")
}

fn is_safe_js_i64(value: i64) -> bool {
    value.unsigned_abs() <= (MAX_SAFE_JS_INTEGER as u64)
}

fn valid_progress_fields(
    comic_id: i64,
    chapter_id: i64,
    page: i64,
    total_pages: i64,
    updated_at: f64,
) -> bool {
    is_safe_js_i64(comic_id)
        && is_safe_js_i64(chapter_id)
        && is_safe_js_i64(page)
        && is_safe_js_i64(total_pages)
        && page >= 1
        && total_pages >= page
        && updated_at.is_finite()
}

fn truncate_title(title: &str) -> String {
    let mut chars = title.chars();
    let truncated: String = chars.by_ref().take(MAX_TITLE_CHARS).collect();
    if chars.next().is_none() {
        title.to_string()
    } else {
        truncated
    }
}

fn normalize_progress(mut item: ReadingProgress) -> ReadingProgress {
    item.comic_title = truncate_title(&item.comic_title);
    item.chapter_title = truncate_title(&item.chapter_title);
    item
}

fn normalize_bookmark(mut item: ReadingBookmark) -> ReadingBookmark {
    item.comic_title = truncate_title(&item.comic_title);
    item.chapter_title = truncate_title(&item.chapter_title);
    item
}

pub(crate) fn bookmark_id(comic_id: i64, chapter_id: i64, page: i64) -> String {
    format!("{comic_id}:{chapter_id}:{page}")
}

fn normalize_comic_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = trimmed.parse::<i64>().ok()?;
    let canonical = parsed.to_string();
    (is_safe_js_i64(parsed) && trimmed == canonical).then_some(canonical)
}

/// 按前端 `sanitizeReadingStateValue` 完全一致的规则清洗、截断、排序并裁剪上限。
pub fn sanitize_payload(payload: ReadingStatePayload) -> ReadingStatePayload {
    let mut latest: HashMap<i64, ReadingProgress> = HashMap::new();
    for item in payload.progress.into_values() {
        if !valid_progress_fields(
            item.comic_id,
            item.chapter_id,
            item.page,
            item.total_pages,
            item.updated_at,
        ) {
            continue;
        }
        let normalized = normalize_progress(item);
        match latest.entry(normalized.comic_id) {
            std::collections::hash_map::Entry::Occupied(mut occ) => {
                if normalized.updated_at > occ.get().updated_at {
                    occ.insert(normalized);
                }
            }
            std::collections::hash_map::Entry::Vacant(vac) => {
                vac.insert(normalized);
            }
        }
    }
    let mut sorted_progress: Vec<ReadingProgress> = latest.into_values().collect();
    sorted_progress.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
    sorted_progress.truncate(MAX_PROGRESS_ENTRIES);
    let progress = sorted_progress
        .into_iter()
        .map(|item| (item.comic_id.to_string(), item))
        .collect();

    let mut seen_bookmarks = HashSet::new();
    let mut bookmarks = Vec::new();
    for item in payload.bookmarks {
        if !valid_progress_fields(
            item.comic_id,
            item.chapter_id,
            item.page,
            item.total_pages,
            item.updated_at,
        ) {
            continue;
        }
        if item.id != bookmark_id(item.comic_id, item.chapter_id, item.page) {
            continue;
        }
        if !seen_bookmarks.insert(item.id.clone()) {
            continue;
        }
        bookmarks.push(normalize_bookmark(item));
        if bookmarks.len() >= MAX_BOOKMARKS {
            break;
        }
    }

    let mut book_viewers = BTreeMap::new();
    for (key, mode) in payload.book_viewers {
        if let Some(canonical) = normalize_comic_key(&key) {
            book_viewers.insert(canonical, mode);
            if book_viewers.len() >= MAX_BOOK_VIEWERS {
                break;
            }
        }
    }

    ReadingStatePayload {
        version: READING_STATE_VERSION,
        progress,
        bookmarks,
        book_viewers,
    }
}

fn sanitize_scoped(mut scoped: ScopedReadingState) -> ScopedReadingState {
    let cleaned = sanitize_payload(ReadingStatePayload {
        version: READING_STATE_VERSION,
        progress: scoped.progress,
        bookmarks: scoped.bookmarks,
        book_viewers: scoped.book_viewers,
    });
    scoped.progress = cleaned.progress;
    scoped.bookmarks = cleaned.bookmarks;
    scoped.book_viewers = cleaned.book_viewers;
    scoped.forgotten_comics = scoped
        .forgotten_comics
        .into_iter()
        .filter_map(|id| normalize_comic_key(&id))
        .collect();
    scoped
}

fn parse_store_value(value: serde_json::Value) -> anyhow::Result<ReadingStateFile> {
    let obj = value
        .as_object()
        .context("阅读状态存储文件不是 JSON 对象")?;
    let version = obj
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .context("阅读状态存储文件缺少有效的 version 字段")?;
    ensure!(
        version == u64::from(STORE_FORMAT_VERSION),
        "不支持的阅读状态存储版本: {version}"
    );

    // 兼容两种形态：
    // 1. 多书库容器 `{ version: 1, localStorageMigrated, legacy, libraries }`
    // 2. 扁平单快照 `{ version: 1, progress, bookmarks, bookViewers? }`（放入 legacy 桶）
    if obj.contains_key("progress") || obj.contains_key("bookmarks") {
        let flat: ReadingStatePayload =
            serde_json::from_value(value).context("解析扁平阅读状态失败")?;
        let flat = sanitize_payload(flat);
        return Ok(ReadingStateFile {
            version: STORE_FORMAT_VERSION,
            local_storage_migrated: true,
            legacy: ScopedReadingState {
                progress: flat.progress,
                bookmarks: flat.bookmarks,
                book_viewers: flat.book_viewers,
                ..ScopedReadingState::default()
            },
            libraries: BTreeMap::new(),
        });
    }

    let mut parsed: ReadingStateFile =
        serde_json::from_value(value).context("解析多书库阅读状态失败")?;
    parsed.legacy = sanitize_scoped(parsed.legacy);
    parsed.libraries = parsed
        .libraries
        .into_iter()
        .map(|(root, scope)| (root, sanitize_scoped(scope)))
        .collect();
    Ok(parsed)
}

fn parse_store_bytes(bytes: &[u8]) -> anyhow::Result<ReadingStateFile> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).context("阅读状态文件 JSON 语法损坏")?;
    parse_store_value(value)
}

fn active_store_path(config_path: &Path) -> PathBuf {
    let path = reading_state_path(config_path);
    state_recovery::active_path_with(&path, "reading-state", |bytes| {
        parse_store_bytes(bytes).is_ok()
    })
}

fn load_store_locked(config_path: &Path) -> anyhow::Result<(PathBuf, ReadingStateFile)> {
    let mut active_path = active_store_path(config_path);
    let _ = state_recovery::recover_file_backup(&active_path)?;
    if !active_path.exists() {
        return Ok((active_path, ReadingStateFile::default()));
    }
    match std::fs::read(&active_path) {
        Ok(bytes) => match parse_store_bytes(&bytes) {
            Ok(store) => Ok((active_path, store)),
            Err(error) => {
                let (next_path, _) = state_recovery::preserve_or_use_fallback(
                    &active_path,
                    "reading-state",
                    &format!("阅读状态文件损坏，已隔离保留原件：{error}"),
                );
                active_path = next_path;
                Ok((active_path, ReadingStateFile::default()))
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok((active_path, ReadingStateFile::default()))
        }
        Err(error) => Err(error).context("读取阅读状态文件失败"),
    }
}

fn save_store_locked(path: &Path, store: &ReadingStateFile) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(store).context("序列化阅读状态失败")?;
    atomic_fs::write(path, bytes).with_context(|| format!("写入阅读状态`{}`失败", path.display()))
}

impl ReadingStateFile {
    fn merge_for_root(&self, root_key: &str) -> ReadingStatePayload {
        let scope = self.libraries.get(root_key);
        let is_forgotten = |cid: &str| scope.is_some_and(|s| s.forgotten_comics.contains(cid));
        let is_removed_bookmark =
            |bid: &str| scope.is_some_and(|s| s.removed_legacy_bookmarks.contains(bid));
        let is_cleared_viewer =
            |cid: &str| scope.is_some_and(|s| s.cleared_legacy_viewers.contains(cid));

        let mut merged_progress: HashMap<String, ReadingProgress> = self
            .legacy
            .progress
            .iter()
            .filter(|(cid, _)| !is_forgotten(cid))
            .map(|(cid, item)| (cid.clone(), item.clone()))
            .collect();
        if let Some(scope) = scope {
            for (cid, item) in &scope.progress {
                if !is_forgotten(cid) {
                    merged_progress.insert(cid.clone(), item.clone());
                }
            }
        }
        let mut progress_list: Vec<ReadingProgress> = merged_progress.into_values().collect();
        progress_list.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
        progress_list.truncate(MAX_PROGRESS_ENTRIES);
        let progress = progress_list
            .into_iter()
            .map(|item| (item.comic_id.to_string(), item))
            .collect();

        let mut seen_bookmarks = HashSet::new();
        let mut bookmarks = Vec::new();
        if let Some(scope) = scope {
            for item in &scope.bookmarks {
                let cid = item.comic_id.to_string();
                if !is_forgotten(&cid) && seen_bookmarks.insert(item.id.clone()) {
                    bookmarks.push(item.clone());
                    if bookmarks.len() >= MAX_BOOKMARKS {
                        break;
                    }
                }
            }
        }
        if bookmarks.len() < MAX_BOOKMARKS {
            for item in &self.legacy.bookmarks {
                let cid = item.comic_id.to_string();
                if !is_forgotten(&cid)
                    && !is_removed_bookmark(&item.id)
                    && seen_bookmarks.insert(item.id.clone())
                {
                    bookmarks.push(item.clone());
                    if bookmarks.len() >= MAX_BOOKMARKS {
                        break;
                    }
                }
            }
        }

        let mut book_viewers = BTreeMap::new();
        for (cid, mode) in &self.legacy.book_viewers {
            if !is_forgotten(cid) && !is_cleared_viewer(cid) {
                book_viewers.insert(cid.clone(), *mode);
            }
        }
        if let Some(scope) = scope {
            for (cid, mode) in &scope.book_viewers {
                if !is_forgotten(cid) {
                    book_viewers.insert(cid.clone(), *mode);
                }
            }
        }
        while book_viewers.len() > MAX_BOOK_VIEWERS {
            let Some(first_key) = book_viewers.keys().next().cloned() else {
                break;
            };
            book_viewers.remove(&first_key);
        }

        ReadingStatePayload {
            version: READING_STATE_VERSION,
            progress,
            bookmarks,
            book_viewers,
        }
    }

    fn update_for_root(
        &mut self,
        root_key: &str,
        state: ReadingStatePayload,
        forgotten_comic_ids: Option<Vec<String>>,
    ) -> ReadingStatePayload {
        let mut clean = sanitize_payload(state);
        let scope = self.libraries.entry(root_key.to_string()).or_default();

        // 若某部曾被遗忘的作品在当前提交中重新产生了进度/书签/阅读方式，自动解除遗忘标记。
        for cid in clean.progress.keys() {
            scope.forgotten_comics.remove(cid);
        }
        for bm in &clean.bookmarks {
            scope.forgotten_comics.remove(&bm.comic_id.to_string());
        }
        for cid in clean.book_viewers.keys() {
            scope.forgotten_comics.remove(cid);
        }

        if let Some(forgotten_ids) = forgotten_comic_ids {
            for raw_id in forgotten_ids {
                if let Some(cid) = normalize_comic_key(&raw_id) {
                    clean.progress.remove(&cid);
                    clean.bookmarks.retain(|bm| bm.comic_id.to_string() != cid);
                    clean.book_viewers.remove(&cid);
                    scope
                        .removed_legacy_bookmarks
                        .retain(|bid| !bid.starts_with(&format!("{cid}:")));
                    scope.cleared_legacy_viewers.remove(&cid);
                    scope.forgotten_comics.insert(cid);
                }
            }
        }

        // 记录单条移除的 legacy 书签与清除的 legacy 阅读方式，避免下次合并从 legacy 复活，同时不影响其他书库。
        for legacy_bm in &self.legacy.bookmarks {
            let cid = legacy_bm.comic_id.to_string();
            if scope.forgotten_comics.contains(&cid) {
                continue;
            }
            if clean.bookmarks.iter().any(|bm| bm.id == legacy_bm.id) {
                scope.removed_legacy_bookmarks.remove(&legacy_bm.id);
            } else {
                scope.removed_legacy_bookmarks.insert(legacy_bm.id.clone());
            }
        }
        for cid in self.legacy.book_viewers.keys() {
            if scope.forgotten_comics.contains(cid) {
                continue;
            }
            if clean.book_viewers.contains_key(cid) {
                scope.cleared_legacy_viewers.remove(cid);
            } else {
                scope.cleared_legacy_viewers.insert(cid.clone());
            }
        }

        scope.progress = clean.progress;
        scope.bookmarks = clean.bookmarks;
        scope.book_viewers = clean.book_viewers;

        self.merge_for_root(root_key)
    }

    fn import_legacy(&mut self, legacy_payload: ReadingStatePayload) {
        let clean = sanitize_payload(legacy_payload);
        for (cid, item) in clean.progress {
            let replace = self
                .legacy
                .progress
                .get(&cid)
                .is_none_or(|existing| item.updated_at > existing.updated_at);
            if replace {
                self.legacy.progress.insert(cid, item);
            }
        }
        if self.legacy.progress.len() > MAX_PROGRESS_ENTRIES {
            let mut all: Vec<ReadingProgress> = std::mem::take(&mut self.legacy.progress)
                .into_values()
                .collect();
            all.sort_by(|a, b| b.updated_at.total_cmp(&a.updated_at));
            all.truncate(MAX_PROGRESS_ENTRIES);
            self.legacy.progress = all
                .into_iter()
                .map(|item| (item.comic_id.to_string(), item))
                .collect();
        }

        let mut existing_ids: HashSet<String> =
            self.legacy.bookmarks.iter().map(|b| b.id.clone()).collect();
        for bm in clean.bookmarks {
            if self.legacy.bookmarks.len() >= MAX_BOOKMARKS {
                break;
            }
            if existing_ids.insert(bm.id.clone()) {
                self.legacy.bookmarks.push(bm);
            }
        }

        for (cid, viewer) in clean.book_viewers {
            if self.legacy.book_viewers.len() >= MAX_BOOK_VIEWERS
                && !self.legacy.book_viewers.contains_key(&cid)
            {
                continue;
            }
            self.legacy.book_viewers.entry(cid).or_insert(viewer);
        }

        self.local_storage_migrated = true;
    }

    fn replace_root_from_backup(&mut self, root_key: &str, restored: ReadingStatePayload) {
        let clean = sanitize_payload(restored);
        let mut active_cids: HashSet<String> = clean.progress.keys().cloned().collect();
        for bm in &clean.bookmarks {
            active_cids.insert(bm.comic_id.to_string());
        }
        for cid in clean.book_viewers.keys() {
            active_cids.insert(cid.clone());
        }

        let mut forgotten_comics = BTreeSet::new();
        for cid in self.legacy.progress.keys() {
            if !active_cids.contains(cid) {
                forgotten_comics.insert(cid.clone());
            }
        }
        for bm in &self.legacy.bookmarks {
            let cid = bm.comic_id.to_string();
            if !active_cids.contains(&cid) {
                forgotten_comics.insert(cid);
            }
        }
        for cid in self.legacy.book_viewers.keys() {
            if !active_cids.contains(cid) {
                forgotten_comics.insert(cid.clone());
            }
        }

        let mut removed_legacy_bookmarks = BTreeSet::new();
        for bm in &self.legacy.bookmarks {
            let cid = bm.comic_id.to_string();
            if !forgotten_comics.contains(&cid)
                && !clean.bookmarks.iter().any(|item| item.id == bm.id)
            {
                removed_legacy_bookmarks.insert(bm.id.clone());
            }
        }

        let mut cleared_legacy_viewers = BTreeSet::new();
        for cid in self.legacy.book_viewers.keys() {
            if !forgotten_comics.contains(cid) && !clean.book_viewers.contains_key(cid) {
                cleared_legacy_viewers.insert(cid.clone());
            }
        }

        self.libraries.insert(
            root_key.to_string(),
            ScopedReadingState {
                progress: clean.progress,
                bookmarks: clean.bookmarks,
                book_viewers: clean.book_viewers,
                forgotten_comics,
                removed_legacy_bookmarks,
                cleared_legacy_viewers,
            },
        );
        self.local_storage_migrated = true;
    }
}

fn resolve_target_root(app: &AppHandle, library_root: Option<String>) -> PathBuf {
    library_root
        .map(|raw| raw.trim().to_string())
        .filter(|trimmed| !trimmed.is_empty())
        .map_or_else(
            || app.get_config().read().download_dir.clone(),
            PathBuf::from,
        )
}

pub(crate) fn get_reading_state_at(
    config_path: &Path,
    library_root: &Path,
) -> anyhow::Result<ReadingStateSnapshot> {
    let _guard = READING_STATE_LOCK.lock();
    let (_, store) = load_store_locked(config_path)?;
    let key = crate::library_catalog::root_key(library_root);
    Ok(ReadingStateSnapshot {
        state: store.merge_for_root(&key),
        local_storage_migrated: store.local_storage_migrated,
    })
}

pub(crate) fn save_reading_state_at(
    config_path: &Path,
    library_root: &Path,
    state: ReadingStatePayload,
    forgotten_comic_ids: Option<Vec<String>>,
) -> anyhow::Result<ReadingStateSnapshot> {
    let _guard = READING_STATE_LOCK.lock();
    let (active_path, mut store) = load_store_locked(config_path)?;
    let key = crate::library_catalog::root_key(library_root);
    let merged = store.update_for_root(&key, state, forgotten_comic_ids);
    save_store_locked(&active_path, &store)?;
    Ok(ReadingStateSnapshot {
        state: merged,
        local_storage_migrated: store.local_storage_migrated,
    })
}

pub(crate) fn import_legacy_reading_state_at(
    config_path: &Path,
    current_root: &Path,
    legacy_state: ReadingStatePayload,
) -> anyhow::Result<ReadingStateSnapshot> {
    let _guard = READING_STATE_LOCK.lock();
    let (active_path, mut store) = load_store_locked(config_path)?;
    store.import_legacy(legacy_state);
    save_store_locked(&active_path, &store)?;
    let key = crate::library_catalog::root_key(current_root);
    Ok(ReadingStateSnapshot {
        state: store.merge_for_root(&key),
        local_storage_migrated: store.local_storage_migrated,
    })
}

/// 供 `backup_app_data(None)` 导出指定书库根目录的阅读状态 JSON。
pub(crate) fn export_backup_value(
    config_path: &Path,
    library_root: &Path,
) -> anyhow::Result<serde_json::Value> {
    let snapshot = get_reading_state_at(config_path, library_root)?;
    serde_json::to_value(snapshot.state).context("序列化备份阅读记录失败")
}

/// 供 `StateJournal` 事务开始前读取原始 `reading-state.json` 快照（调用方已持有 [`READING_STATE_LOCK`]）。
/// 文件存在但损坏时直接返回错误中止替换事务，避免覆盖尚未排查的原文件。
pub(crate) fn read_raw_file_snapshot_locked(
    config_path: &Path,
) -> anyhow::Result<Option<serde_json::Value>> {
    let active_path = active_store_path(config_path);
    let _ = state_recovery::recover_file_backup(&active_path)?;
    match std::fs::read(&active_path) {
        Ok(bytes) => {
            let value: serde_json::Value =
                serde_json::from_slice(&bytes).context("解析旧阅读状态快照失败")?;
            parse_store_value(value.clone()).context("校验旧阅读状态快照失败")?;
            Ok(Some(value))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("读取旧阅读状态快照失败"),
    }
}

/// 供 `restore_app_data` 在 `StateJournal` 保护下提交新阅读状态（调用方已持有 [`READING_STATE_LOCK`]）。
pub(crate) fn apply_restored_backup_locked(
    config_path: &Path,
    library_root: &Path,
    restored: ReadingStatePayload,
) -> anyhow::Result<()> {
    let active_path = active_store_path(config_path);
    let mut store = match std::fs::read(&active_path) {
        Ok(bytes) => parse_store_bytes(&bytes).context("读取待更新的阅读状态文件失败")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ReadingStateFile::default(),
        Err(error) => return Err(error).context("读取待更新的阅读状态文件失败"),
    };
    let key = crate::library_catalog::root_key(library_root);
    store.replace_root_from_backup(&key, restored);
    save_store_locked(&active_path, &store)
}

pub(crate) fn validate_store_snapshot(value: &serde_json::Value) -> anyhow::Result<()> {
    parse_store_value(value.clone()).map(|_| ())
}

pub(crate) fn restore_raw_file_snapshot(
    config_path: &Path,
    snapshot: Option<&serde_json::Value>,
) -> anyhow::Result<()> {
    let active_path = active_store_path(config_path);
    state_recovery::restore_file(&active_path, "reading-state", snapshot)
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_reading_state(
    app: AppHandle,
    library_root: Option<String>,
) -> CommandResult<ReadingStateSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = resolve_target_root(&app, library_root);
        let storage = app.state::<ConfigStorage>();
        get_reading_state_at(storage.config_path(), &root)
            .map_err(|err| CommandError::from("读取阅读记录失败", err))
    })
    .await
    .map_err(|err| CommandError::from("读取阅读记录任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn save_reading_state(
    app: AppHandle,
    library_root: Option<String>,
    state: ReadingStatePayload,
    forgotten_comic_ids: Option<Vec<String>>,
) -> CommandResult<ReadingStateSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = resolve_target_root(&app, library_root);
        let storage = app.state::<ConfigStorage>();
        save_reading_state_at(storage.config_path(), &root, state, forgotten_comic_ids)
            .map_err(|err| CommandError::from("保存阅读记录失败", err))
    })
    .await
    .map_err(|err| CommandError::from("保存阅读记录任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn import_legacy_reading_state(
    app: AppHandle,
    state: ReadingStatePayload,
) -> CommandResult<ReadingStateSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let current_root = app.get_config().read().download_dir.clone();
        let storage = app.state::<ConfigStorage>();
        import_legacy_reading_state_at(storage.config_path(), &current_root, state)
            .map_err(|err| CommandError::from("迁移阅读记录失败", err))
    })
    .await
    .map_err(|err| CommandError::from("迁移阅读记录任务失败", err))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_progress(
        comic_id: i64,
        chapter_id: i64,
        page: i64,
        updated_at: f64,
    ) -> ReadingProgress {
        ReadingProgress {
            comic_id,
            chapter_id,
            comic_title: format!("漫画{comic_id}"),
            chapter_title: format!("第{chapter_id}话"),
            page,
            total_pages: 30,
            updated_at,
        }
    }

    fn sample_bookmark(
        comic_id: i64,
        chapter_id: i64,
        page: i64,
        updated_at: f64,
    ) -> ReadingBookmark {
        ReadingBookmark {
            id: bookmark_id(comic_id, chapter_id, page),
            comic_id,
            chapter_id,
            comic_title: format!("漫画{comic_id}"),
            chapter_title: format!("第{chapter_id}话"),
            page,
            total_pages: 30,
            updated_at,
        }
    }

    #[test]
    fn legacy_migration_is_shared_across_roots_while_forget_and_new_progress_stay_isolated() {
        let dir = std::env::temp_dir().join(format!("jm-reading-scope-{}", uuid::Uuid::new_v4()));
        let root_a = dir.join("lib-a");
        let root_b = dir.join("lib-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let config_path = dir.join("config.json");

        // 1. 初始尚未迁移
        let init = get_reading_state_at(&config_path, &root_a).unwrap();
        assert!(!init.local_storage_migrated);
        assert!(init.state.progress.is_empty());

        // 2. 从旧 localStorage 导入两本漫画（含书签与单书视图）
        let mut legacy = ReadingStatePayload::default();
        legacy
            .progress
            .insert("10".into(), sample_progress(10, 101, 5, 100.0));
        legacy
            .progress
            .insert("20".into(), sample_progress(20, 201, 8, 200.0));
        legacy.bookmarks = vec![
            sample_bookmark(10, 101, 5, 100.0),
            sample_bookmark(20, 201, 8, 200.0),
        ];
        legacy.book_viewers.insert("10".into(), BookViewer::Scroll);

        let after_mig = import_legacy_reading_state_at(&config_path, &root_a, legacy).unwrap();
        assert!(after_mig.local_storage_migrated);
        assert_eq!(after_mig.state.progress.len(), 2);
        assert_eq!(
            get_reading_state_at(&config_path, &root_b)
                .unwrap()
                .state
                .progress
                .len(),
            2
        );

        // 3. 在书库 A 删除作品 10 并新增本地导入漫画 -42，且单独移除作品 20 的书签：
        //    书库 B 中的作品 10 进度/书签/视图以及作品 20 的书签必须 100% 完好，且不会看到书库 A 的 -42！
        let mut state_a = after_mig.state;
        state_a.progress.remove("10");
        state_a
            .progress
            .insert("-42".into(), sample_progress(-42, -42, 12, 300.0));
        state_a.bookmarks.clear();
        state_a.book_viewers.remove("10");

        let saved_a =
            save_reading_state_at(&config_path, &root_a, state_a, Some(vec!["10".into()])).unwrap();
        assert!(!saved_a.state.progress.contains_key("10"));
        assert!(saved_a.state.progress.contains_key("20"));
        assert!(saved_a.state.progress.contains_key("-42"));
        assert!(saved_a.state.bookmarks.is_empty());
        assert!(!saved_a.state.book_viewers.contains_key("10"));

        // 重新从磁盘读取书库 A，被移除的 legacy 作品 10 与作品 20 的书签不会复活
        let reload_a = get_reading_state_at(&config_path, &root_a).unwrap();
        assert_eq!(reload_a.state, saved_a.state);

        // 切换到书库 B：作品 10 与作品 20 的全部进度、书签、单书阅读方式完好无损，且不含书库 A 的 -42
        let reload_b = get_reading_state_at(&config_path, &root_b).unwrap();
        assert!(reload_b.state.progress.contains_key("10"));
        assert!(reload_b.state.progress.contains_key("20"));
        assert!(!reload_b.state.progress.contains_key("-42"));
        assert_eq!(reload_b.state.bookmarks.len(), 2);
        assert_eq!(
            reload_b.state.book_viewers.get("10"),
            Some(&BookViewer::Scroll)
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn truncated_reading_state_restores_from_overwrite_recover_backup() {
        let dir = std::env::temp_dir().join(format!("jm-reading-rec-{}", uuid::Uuid::new_v4()));
        let root = dir.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let config_path = dir.join("config.json");
        let rs_path = reading_state_path(&config_path);

        let mut state = ReadingStatePayload::default();
        state
            .progress
            .insert("99".into(), sample_progress(99, 991, 7, 500.0));
        save_reading_state_at(&config_path, &root, state.clone(), None).unwrap();
        let valid_bytes = std::fs::read(&rs_path).unwrap();

        let recover = dir.join(format!(
            ".reading-state.json.recover-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&recover, &valid_bytes).unwrap();
        std::fs::write(&rs_path, b"{\"version\":1,\"trun").unwrap();

        let loaded = get_reading_state_at(&config_path, &root).unwrap();
        assert_eq!(loaded.state, state);
        assert!(!recover.exists());

        std::fs::remove_dir_all(dir).unwrap();
    }
}

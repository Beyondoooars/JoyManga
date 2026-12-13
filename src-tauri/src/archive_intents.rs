use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use indexmap::{IndexMap, IndexSet};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::atomic_fs;
use crate::state_recovery;
use crate::types::CbzMode;

const MAX_INTENTS: usize = 2000;
pub const INTENTS_FILE_NAME: &str = "archive-intents.json";

/// 归档意图文件与配置同目录；启动、备份与事务恢复共用同一路径。
pub fn intents_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name(INTENTS_FILE_NAME)
}

fn default_version() -> u32 {
    1
}

/// v1 的 entries 保持兼容。新字段分别标记自动归档的根与独立的手动请求。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct IntentFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    entries: IndexMap<i64, CbzMode>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    download_roots: IndexMap<i64, PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    manual: Vec<ManualArchiveIntent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    scoped: Vec<ScopedArchiveIntent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ManualArchiveIntent {
    comic_id: i64,
    root: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sources: Vec<ArchiveCleanupSource>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ScopedArchiveIntent {
    comic_id: i64,
    root: PathBuf,
    #[serde(default)]
    manual: bool,
    #[serde(default)]
    automatic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cleanup: Option<ArchiveCleanupPlan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ArchiveCleanupPlan {
    #[serde(default)]
    pub target: Option<PathBuf>,
    #[serde(default)]
    pub receipt: Option<String>,
    pub sources: Vec<ArchiveCleanupSource>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ArchiveCleanupSource {
    pub chapter_id: i64,
    pub path: PathBuf,
}

impl Default for IntentFile {
    fn default() -> Self {
        Self {
            version: default_version(),
            entries: IndexMap::new(),
            download_roots: IndexMap::new(),
            manual: Vec::new(),
            scoped: Vec::new(),
        }
    }
}

impl IntentFile {
    fn trim(&mut self) {
        while self.entries.len() > MAX_INTENTS {
            self.entries.shift_remove_index(0);
        }
        self.download_roots
            .retain(|id, _| self.entries.contains_key(id));
        let mut excess = self.scoped.len().saturating_sub(MAX_INTENTS);
        self.scoped.retain(|item| {
            if excess > 0 && item.cleanup.is_none() {
                excess -= 1;
                return false;
            }
            true
        });
    }

    fn scoped(&self, comic_id: i64, root: &Path) -> Option<&ScopedArchiveIntent> {
        self.scoped
            .iter()
            .find(|item| item.comic_id == comic_id && item.root == root)
    }

    fn scoped_mut(&mut self, comic_id: i64, root: PathBuf) -> &mut ScopedArchiveIntent {
        if let Some(index) = self
            .scoped
            .iter()
            .position(|item| item.comic_id == comic_id && item.root == root)
        {
            return &mut self.scoped[index];
        }
        self.scoped.push(ScopedArchiveIntent {
            comic_id,
            root,
            manual: false,
            automatic: false,
            cleanup: None,
        });
        self.scoped
            .last_mut()
            .expect("just inserted archive intent")
    }

    fn ids(&self) -> IndexSet<i64> {
        self.entries
            .keys()
            .copied()
            .chain(self.scoped.iter().map(|item| item.comic_id))
            .collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.ids().len()
    }

    fn has_legacy_auto(&self, comic_id: i64, root: &Path) -> bool {
        self.entries.contains_key(&comic_id)
            && self
                .download_roots
                .get(&comic_id)
                .is_none_or(|saved| saved == root)
    }
}

pub(crate) fn parse_intent_value(value: serde_json::Value) -> anyhow::Result<IntentFile> {
    let mut file: IntentFile = serde_json::from_value(value).context("解析归档意图失败")?;
    ensure!(file.version == default_version(), "归档意图版本不受支持");
    ensure!(
        file.manual.iter().all(|item| item.root.is_absolute())
            && file.scoped.iter().all(|item| item.root.is_absolute()),
        "归档意图缺少可验证的根目录"
    );
    let mut keys = IndexSet::new();
    ensure!(
        file.scoped
            .iter()
            .all(|item| keys.insert((item.comic_id, &item.root))),
        "归档意图包含重复的书库和漫画记录"
    );
    for old in std::mem::take(&mut file.manual) {
        let record = file.scoped_mut(old.comic_id, old.root);
        record.manual = true;
        if record.cleanup.is_none() && !old.sources.is_empty() {
            record.cleanup = Some(ArchiveCleanupPlan {
                target: None,
                receipt: None,
                sources: old.sources,
            });
        }
    }
    file.trim();
    Ok(file)
}

fn parse_intent_bytes(bytes: &[u8]) -> anyhow::Result<IntentFile> {
    serde_json::from_slice(bytes)
        .map_err(anyhow::Error::from)
        .and_then(parse_intent_value)
}

fn active_intents_path(path: &Path) -> PathBuf {
    state_recovery::active_path_with(path, "archive-intents", |bytes| {
        parse_intent_bytes(bytes).is_ok()
    })
}

fn write_intents_file(path: &Path, file: &IntentFile) -> anyhow::Result<()> {
    atomic_fs::write(path, serde_json::to_vec_pretty(file)?).context("保存归档意图失败")
}

fn remove_intents_file(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("删除归档意图失败"),
    }
}

pub(crate) fn read_file_snapshot(path: &Path) -> anyhow::Result<Option<serde_json::Value>> {
    let path = active_intents_path(path);
    if path.exists() {
        Ok(Some(serde_json::from_slice(&std::fs::read(path)?)?))
    } else {
        Ok(None)
    }
}

/// 事务恢复使用：把备份中的意图快照写回磁盘；`None` 表示恢复为“没有意图文件”。
pub(crate) fn restore_intents_file(
    path: &Path,
    value: Option<&serde_json::Value>,
) -> anyhow::Result<()> {
    let path = &active_intents_path(path);
    match value {
        Some(value) => {
            let entries = parse_intent_value(value.clone())?;
            write_intents_file(path, &entries)
        }
        None => remove_intents_file(path),
    }
}

/// 记录每本漫画期望的 CBZ 归档意图（下载完成后的自动整本合并）。
///
/// 与下载队列相互独立：队列负责任务级恢复，这里只负责「这本漫画下载完后是否需要整理」。
/// 整合成功后移除对应记录；移除保存失败时保留内存状态并通知后台错误。
pub struct ArchiveIntentStore {
    path: PathBuf,
    app: Option<AppHandle>,
    state: Mutex<IntentFile>,
}

impl ArchiveIntentStore {
    #[cfg(test)]
    pub fn load(path: PathBuf) -> anyhow::Result<Self> {
        Self::load_for_app(path, None).map(|(store, _)| store)
    }

    pub fn load_for_app(
        path: PathBuf,
        app: Option<AppHandle>,
    ) -> anyhow::Result<(Self, Vec<String>)> {
        let mut path = active_intents_path(&path);
        let mut notices = Vec::new();
        if let Some(notice) = state_recovery::recover_file_backup(&path)? {
            notices.push(notice);
        }
        let mut state = IntentFile::default();
        if path.exists() {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let problem = match parse_intent_bytes(&bytes) {
                        Ok(file) => {
                            state = file;
                            None
                        }
                        Err(error) => Some(format!("归档意图无法读取，本次未载入：{error:#}")),
                    };
                    if let Some(problem) = problem {
                        let (active, notice) = state_recovery::preserve_or_use_fallback(
                            &path,
                            "archive-intents",
                            &problem,
                        );
                        path = active;
                        notices.push(notice);
                    }
                }
                Err(error) => {
                    path = path.with_file_name(".archive-intents.runtime.json");
                    tracing::error!(error = %error, "读取归档意图失败");
                    notices.push(format!("归档意图读取失败，本次使用独立运行文件：{error}"));
                }
            }
        }
        Ok((
            Self {
                path,
                app,
                state: Mutex::new(state),
            },
            notices,
        ))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn snapshot(&self) -> IntentFile {
        self.state.lock().clone()
    }

    /// 整批替换：先成功落盘，再替换内存；失败时内存保持原样。
    pub(crate) fn replace_entries(&self, mut next: IntentFile) -> anyhow::Result<()> {
        next.trim();
        let mut state = self.state.lock();
        write_intents_file(&self.path, &next)?;
        *state = next;
        Ok(())
    }

    pub(crate) fn restore_snapshot(&self, value: Option<serde_json::Value>) -> anyhow::Result<()> {
        if let Some(value) = value {
            return self.replace_entries(parse_intent_value(value)?);
        }
        let mut state = self.state.lock();
        remove_intents_file(&self.path)?;
        *state = IntentFile::default();
        Ok(())
    }

    /// 缺省/null 保留原意图，显式空记录清空全部意图。
    pub(crate) fn parse_backup_section(
        value: Option<&serde_json::Value>,
    ) -> anyhow::Result<Option<IntentFile>> {
        value
            .filter(|value| !value.is_null())
            .cloned()
            .map(parse_intent_value)
            .transpose()
    }

    pub fn entries(&self) -> Vec<(i64, CbzMode)> {
        self.state
            .lock()
            .ids()
            .into_iter()
            .map(|id| (id, CbzMode::Merge))
            .collect()
    }

    /// 旧版无根意图只凭同根 Done 恢复；明确的手动请求和已准备清理的任务不依赖队列历史。
    pub(crate) fn recoverable_ids(
        &self,
        root: &Path,
        done_here: impl Iterator<Item = i64>,
    ) -> IndexSet<i64> {
        let canonical = root.canonicalize().ok();
        let state = self.state.lock();
        let mut ids: IndexSet<_> = done_here
            .filter(|id| {
                state.has_legacy_auto(*id, root)
                    || canonical.as_ref().is_some_and(|root| {
                        state.scoped(*id, root).is_some_and(|item| item.automatic)
                    })
            })
            .collect();
        if let Some(canonical) = canonical {
            ids.extend(
                state
                    .scoped
                    .iter()
                    .filter(|item| {
                        item.root == canonical && (item.manual || item.cleanup.is_some())
                    })
                    .map(|item| item.comic_id),
            );
        }
        ids
    }

    pub(crate) fn has_independent_work(&self, comic_id: i64, root: &Path) -> bool {
        root.canonicalize().is_ok_and(|root| {
            self.state
                .lock()
                .scoped(comic_id, &root)
                .is_some_and(|item| item.manual || item.cleanup.is_some())
        })
    }

    pub(crate) fn set_manual(&self, comic_id: i64, root: &Path) -> anyhow::Result<()> {
        let root = root
            .canonicalize()
            .context("无法解析手动归档的书库根目录")?;
        self.update(|file| {
            let item = file.scoped_mut(comic_id, root);
            !std::mem::replace(&mut item.manual, true)
        })
    }

    pub(crate) fn cleanup_plan(&self, comic_id: i64, root: &Path) -> Option<ArchiveCleanupPlan> {
        self.state.lock().scoped(comic_id, root)?.cleanup.clone()
    }

    /// 任一归档在提交前持久化来源与目标回执，共用同一书库/漫画记录。
    pub(crate) fn record_cleanup(
        &self,
        comic_id: i64,
        canonical_root: &Path,
        plan: ArchiveCleanupPlan,
    ) -> anyhow::Result<()> {
        self.update(|file| {
            let item = file.scoped_mut(comic_id, canonical_root.to_path_buf());
            if item.cleanup.as_ref() == Some(&plan) {
                return false;
            }
            item.cleanup = Some(plan);
            true
        })
    }

    #[cfg(test)]
    pub(crate) fn set_auto(&self, comic_id: i64, root: &Path) -> anyhow::Result<()> {
        let canonical = root
            .canonicalize()
            .context("无法解析自动归档的书库根目录")?;
        self.update(|file| {
            let item = file.scoped_mut(comic_id, canonical);
            !std::mem::replace(&mut item.automatic, true)
        })
    }

    pub(crate) fn complete_for_root(
        &self,
        comic_id: i64,
        root: &Path,
        rerun: bool,
        incomplete: bool,
    ) -> anyhow::Result<()> {
        self.clear_for_root(comic_id, root, !rerun, !rerun && !incomplete, true)
    }

    pub(crate) fn discard_for_removal(&self, comic_id: i64, root: &Path) {
        let _ = self.clear_for_root(comic_id, root, true, true, false);
    }

    fn clear_for_root(
        &self,
        comic_id: i64,
        root: &Path,
        clear_manual: bool,
        clear_auto: bool,
        clear_unbound: bool,
    ) -> anyhow::Result<()> {
        let canonical = root.canonicalize().ok();
        self.update(|file| {
            let mut changed = false;
            if let Some(item) = file
                .scoped
                .iter_mut()
                .find(|item| item.comic_id == comic_id && canonical.as_ref() == Some(&item.root))
            {
                changed = item.cleanup.take().is_some();
                if clear_manual {
                    changed |= std::mem::take(&mut item.manual);
                }
                if clear_auto {
                    changed |= std::mem::take(&mut item.automatic);
                }
                file.scoped
                    .retain(|item| item.manual || item.automatic || item.cleanup.is_some());
            }
            if clear_auto
                && (file
                    .download_roots
                    .get(&comic_id)
                    .is_some_and(|saved| saved == root)
                    || (clear_unbound && file.has_legacy_auto(comic_id, root)))
            {
                file.entries.shift_remove(&comic_id);
                file.download_roots.shift_remove(&comic_id);
                changed = true;
            }
            changed
        })
    }

    fn update(&self, change: impl FnOnce(&mut IntentFile) -> bool) -> anyhow::Result<()> {
        let mut state = self.state.lock();
        let mut next = state.clone();
        if !change(&mut next) {
            return Ok(());
        }
        next.trim();
        if let Err(error) = write_intents_file(&self.path, &next) {
            drop(state);
            state_recovery::background_failure(
                self.app.as_ref(),
                "archive-intents",
                "归档意图状态未保存",
                &error,
            );
            return Err(error);
        }
        *state = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_intents_resume_without_done_only_at_their_own_root() {
        let temp = std::env::temp_dir().join(format!("jm-intents-{}", uuid::Uuid::new_v4()));
        let root = temp.join("library");
        let other = temp.join("other");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let path = temp.join("archive-intents.json");
        {
            let store = ArchiveIntentStore::load(path.clone()).unwrap();
            store.set_manual(101, &root).unwrap();
            store.set_manual(101, &root).unwrap();
            store.set_manual(101, &other).unwrap();
            store.set_auto(102, &root).unwrap();
        }
        let reloaded = ArchiveIntentStore::load(path.clone()).unwrap();
        assert_eq!(
            reloaded.recoverable_ids(&root, std::iter::empty()),
            IndexSet::from([101])
        );
        assert_eq!(
            reloaded.recoverable_ids(&root, [102].into_iter()),
            IndexSet::from([102, 101])
        );
        assert_eq!(
            reloaded.recoverable_ids(&other, [102].into_iter()),
            IndexSet::from([101])
        );
        reloaded
            .complete_for_root(101, &root, false, false)
            .unwrap();
        let reloaded = ArchiveIntentStore::load(path).unwrap();
        assert!(reloaded
            .recoverable_ids(&root, std::iter::empty())
            .is_empty());
        assert_eq!(
            reloaded.recoverable_ids(&other, std::iter::empty()),
            IndexSet::from([101])
        );
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn backup_keeps_automatic_cleanup_for_same_id_in_distinct_roots() {
        let temp = std::env::temp_dir().join(format!("jm-scoped-intents-{}", uuid::Uuid::new_v4()));
        let a = temp.join("a");
        let b = temp.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let a = a.canonicalize().unwrap();
        let b = b.canonicalize().unwrap();
        let store = ArchiveIntentStore::load(temp.join("intents.json")).unwrap();
        let comic_id = 42;
        let plan_for = |root: &Path| ArchiveCleanupPlan {
            target: Some(root.join("merged.cbz")),
            receipt: Some(uuid::Uuid::new_v4().to_string()),
            sources: vec![ArchiveCleanupSource {
                path: root.join("chapter.cbz"),
                chapter_id: 420,
            }],
        };
        let plan_a = plan_for(&a);
        let plan_b = plan_for(&b);
        for (root, plan) in [(&a, &plan_a), (&b, &plan_b)] {
            store.set_auto(comic_id, root).unwrap();
            store.record_cleanup(comic_id, root, plan.clone()).unwrap();
        }
        let backup = serde_json::to_value(store.snapshot()).unwrap();
        let restored_path = temp.join("restored.json");
        restore_intents_file(&restored_path, Some(&backup)).unwrap();
        let restored = ArchiveIntentStore::load(restored_path).unwrap();
        assert_eq!(restored.cleanup_plan(comic_id, &a), Some(plan_a));
        assert_eq!(restored.cleanup_plan(comic_id, &b), Some(plan_b));
        assert!(restored
            .recoverable_ids(&a, std::iter::empty())
            .contains(&comic_id));
        assert!(restored
            .recoverable_ids(&b, std::iter::empty())
            .contains(&comic_id));
        restored.discard_for_removal(comic_id, &b);
        assert!(restored
            .recoverable_ids(&a, std::iter::empty())
            .contains(&comic_id));
        assert!(restored
            .recoverable_ids(&b, [comic_id].into_iter())
            .is_empty());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn legacy_per_chapter_intent_loads_as_merge() {
        let root = std::env::temp_dir().join(format!("jm-intents-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("archive-intents.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "entries": {"102": "perChapter"},
            }))
            .unwrap(),
        )
        .unwrap();
        let store = ArchiveIntentStore::load(path).unwrap();
        assert_eq!(store.entries(), vec![(102, CbzMode::Merge)]);
        assert!(store.recoverable_ids(&root, std::iter::empty()).is_empty());
        assert_eq!(
            store.recoverable_ids(&root, [102].into_iter()),
            IndexSet::from([102])
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backup_section_distinguishes_missing_from_empty() {
        let empty = ArchiveIntentStore::parse_backup_section(Some(&serde_json::json!({
            "version": 1,
            "entries": {},
        })))
        .unwrap();
        assert!(empty.unwrap().len() == 0);
        let legacy = ArchiveIntentStore::parse_backup_section(Some(&serde_json::json!({
            "version": 1,
            "entries": {"102": "perChapter"},
        })))
        .unwrap()
        .unwrap();
        assert_eq!(legacy.entries.get(&102), Some(&CbzMode::Merge));
        assert!(ArchiveIntentStore::parse_backup_section(None)
            .unwrap()
            .is_none());
        assert!(
            ArchiveIntentStore::parse_backup_section(Some(&serde_json::Value::Null))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn backup_section_rejects_unknown_version() {
        let error = ArchiveIntentStore::parse_backup_section(Some(&serde_json::json!({
            "version": 2,
            "entries": {},
        })))
        .unwrap_err();
        assert!(error.to_string().contains("版本"));
    }

    #[test]
    fn corrupt_intent_file_is_backed_up_and_ignored() {
        let root = std::env::temp_dir().join(format!("jm-intents-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("archive-intents.json");
        std::fs::write(&path, b"broken json").unwrap();
        let store = ArchiveIntentStore::load(path.clone()).unwrap();
        assert!(store.entries().is_empty());
        assert!(!path.exists());
        let backup_count = std::fs::read_dir(&root).unwrap().count();
        assert_eq!(backup_count, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn semantic_primary_errors_preserve_and_load_runtime_intents_fallback() {
        let root = std::env::temp_dir().join(format!("jm-intents-sem-{}", uuid::Uuid::new_v4()));
        let lib_root = root.join("library");
        std::fs::create_dir_all(&lib_root).unwrap();
        let lib_root = lib_root.canonicalize().unwrap();
        let primary = root.join("archive-intents.json");
        let fallback = root.join(".archive-intents.runtime.json");

        let valid_fallback = serde_json::json!({
            "version": 1,
            "scoped": [{
                "comic_id": 42,
                "root": lib_root,
                "manual": true,
                "automatic": false
            }]
        });

        for invalid_primary in [
            serde_json::json!({ "version": 2, "entries": {} }),
            serde_json::json!({
                "version": 1,
                "scoped": [{ "comic_id": 42, "root": "relative/library", "manual": true }]
            }),
            serde_json::json!({
                "version": 1,
                "scoped": [
                    { "comic_id": 42, "root": lib_root, "manual": true },
                    { "comic_id": 42, "root": lib_root, "automatic": true }
                ]
            }),
        ] {
            std::fs::write(&primary, serde_json::to_vec(&invalid_primary).unwrap()).unwrap();
            std::fs::write(&fallback, serde_json::to_vec(&valid_fallback).unwrap()).unwrap();

            assert_eq!(
                read_file_snapshot(&primary).unwrap(),
                Some(valid_fallback.clone())
            );

            let store = ArchiveIntentStore::load(primary.clone()).unwrap();
            assert_eq!(store.path(), fallback);
            assert_eq!(store.entries(), vec![(42, CbzMode::Merge)]);
            assert!(store.has_independent_work(42, &lib_root));

            // 事务恢复也必须写入活动备用文件，不能覆盖语法合法但语义损坏的原件。
            let updated_backup = serde_json::json!({
                "version": 1,
                "scoped": [{
                    "comic_id": 99,
                    "root": lib_root,
                    "manual": true,
                    "automatic": false
                }]
            });
            restore_intents_file(&primary, Some(&updated_backup)).unwrap();
            let reloaded = ArchiveIntentStore::load(primary.clone()).unwrap();
            assert_eq!(reloaded.path(), fallback);
            assert_eq!(reloaded.entries(), vec![(99, CbzMode::Merge)]);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&std::fs::read(&primary).unwrap())
                    .unwrap(),
                invalid_primary
            );
        }

        std::fs::remove_dir_all(root).unwrap();
    }
}

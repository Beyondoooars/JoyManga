use crate::atomic_fs;
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::file_fingerprint::FileFingerprint;

#[derive(Serialize, Deserialize)]
pub(crate) struct StateJournal {
    pub previous_config: crate::config::Config,
    #[serde(default)]
    pub previous_queue: Option<serde_json::Value>,
    /// 恢复归档意图时的旧文件快照；`None` 表示旧事务日志，不应触碰意图文件。
    #[serde(default)]
    pub previous_intents: Option<serde_json::Value>,
    #[serde(default)]
    pub intents_managed: bool,
    /// 仅管理本次恢复所写的书库。旧事务或未提供标签的备份不触碰目录记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_tags: Option<(PathBuf, crate::library_catalog::LibraryTagsSnapshot)>,
    /// 恢复包含阅读记录的备份时的旧阅读状态文件快照；`reading_state_managed == false` 时不触碰阅读记录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_reading_state: Option<serde_json::Value>,
    #[serde(default)]
    pub reading_state_managed: bool,
    pub committed: bool,
}

impl StateJournal {
    pub(crate) fn restore_tags(&self, config_path: &Path) -> anyhow::Result<()> {
        let Some((root, tags)) = &self.previous_tags else {
            return Ok(());
        };
        let path = config_path.with_file_name(".library.json");
        let mut catalog = crate::library_catalog::LibraryCatalog::load_for_scan(&path)?;
        if catalog.tags_snapshot(root) != *tags {
            catalog.replace_tags_snapshot(root, tags.clone());
            catalog.save(&path)?;
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let mut sanitized = StateJournal {
            previous_config: self.previous_config.clone(),
            previous_queue: self.previous_queue.clone(),
            previous_intents: self.previous_intents.clone(),
            intents_managed: self.intents_managed,
            previous_tags: self.previous_tags.clone(),
            previous_reading_state: self.previous_reading_state.clone(),
            reading_state_managed: self.reading_state_managed,
            committed: self.committed,
        };
        if !sanitized.previous_config.username.is_empty()
            && !crate::credential_cipher::is_encrypted(&sanitized.previous_config.username)
        {
            sanitized.previous_config.username =
                crate::credential_cipher::encrypt_for_this_machine(
                    &sanitized.previous_config.username,
                )
                .context("加密事务日志中的登录账号失败")?;
        }
        if !sanitized.previous_config.password.is_empty()
            && !crate::credential_cipher::is_encrypted(&sanitized.previous_config.password)
        {
            sanitized.previous_config.password =
                crate::credential_cipher::encrypt_for_this_machine(
                    &sanitized.previous_config.password,
                )
                .context("加密事务日志中的登录密码失败")?;
        }
        atomic_fs::write(path, serde_json::to_vec(&sanitized)?)
    }
}

#[derive(Serialize, Deserialize)]
struct RemovalJournal {
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    previous_catalog: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catalog_undo: Option<crate::library_catalog::RemovalCatalogUndo>,
    #[serde(default)]
    catalog_restored: bool,
    moves: Vec<(PathBuf, PathBuf)>,
    /// 新事务只移动叶文件；旧日志可能隔离过整棵目录。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    empty_dirs: Option<Vec<PathBuf>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fingerprints: BTreeMap<PathBuf, FileFingerprint>,
    /// 隔离改名失败、已被直接删除的路径。回滚/恢复时不能把它们的书库记录写回去；
    /// `serde(default)` 兼容旧版本没有该字段的事务日志。
    #[serde(default)]
    direct_deletes: Vec<PathBuf>,
    committed: bool,
}

fn save_removal(path: &Path, journal: &RemovalJournal) -> anyhow::Result<()> {
    atomic_fs::write(path, serde_json::to_vec(journal)?)
}

fn validate_move(original: &Path, staged: &Path) -> anyhow::Result<()> {
    ensure!(original.parent() == staged.parent(), "隔离文件父目录不匹配");
    let name = staged
        .file_name()
        .context("隔离文件没有文件名")?
        .to_string_lossy();
    let (prefix, suffix) = name.rsplit_once(".trash-").context("隔离文件名无效")?;
    ensure!(
        prefix.starts_with('.') && uuid::Uuid::parse_str(suffix).is_ok(),
        "隔离文件名无效"
    );
    Ok(())
}

fn optional_metadata(path: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn restore_single_move(original: &Path, staged: &Path, has_empty_dirs: bool) -> anyhow::Result<()> {
    validate_move(original, staged)?;
    let Some(meta) = optional_metadata(staged)? else {
        if has_empty_dirs {
            ensure!(
                optional_metadata(original)?.is_some(),
                "原文件与隔离件均无法定位，保留恢复日志"
            );
        }
        return Ok(());
    };
    if let Some(current) = optional_metadata(original)? {
        // 老 FUSE 的独占复制可能在读回成功后、删除隔离件前中断。
        // 原名内容确实完整相同时只回收副本，绝不覆盖原名。
        ensure!(
            has_empty_dirs
                && meta.is_file()
                && current.is_file()
                && original.canonicalize()? == *original
                && staged.canonicalize()? == *staged,
            "原路径已出现其他内容，保留双方等待确认"
        );
        let original_hash = FileFingerprint::read(original)?.context("原文件已变化")?;
        ensure!(
            FileFingerprint::read(staged)? == Some(original_hash),
            "原路径已出现其他文件，保留隔离文件等待确认"
        );
        std::fs::remove_file(staged)?;
        return Ok(());
    }
    if !has_empty_dirs {
        std::fs::rename(staged, original).context("恢复旧隔离文件失败")?;
    } else {
        ensure!(
            meta.is_file() && staged.canonicalize()? == *staged,
            "隔离文件路径已改变"
        );
        match atomic_fs::move_file_no_replace(staged, original) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                // 旧 FUSE 不支持独占改名：只向独占新建的原路径复制，保留隔离件直到读回成功。
                let mut out = std::fs::File::create_new(original)?;
                let copied = FileFingerprint::stream(std::fs::File::open(staged)?, &mut out)?;
                out.sync_all()?;
                drop(out);
                ensure!(
                    FileFingerprint::read(original)? == Some(copied),
                    "恢复文件读回不一致"
                );
                std::fs::remove_file(staged)?;
            }
            Err(error) => return Err(error).context("恢复隔离文件失败"),
        }
    }
    Ok(())
}

fn restore_moves(journal: &RemovalJournal) -> anyhow::Result<()> {
    let has_empty_dirs = journal.empty_dirs.is_some();
    let mut errors = Vec::new();
    for (original, staged) in journal.moves.iter().rev() {
        if let Err(error) = restore_single_move(original, staged, has_empty_dirs) {
            errors.push(format!("{}: {error:#}", original.display()));
        }
    }
    ensure!(
        errors.is_empty(),
        "部分隔离文件恢复失败：{}",
        errors.join("；")
    );
    Ok(())
}

fn cleanup_moves(journal: &RemovalJournal) -> anyhow::Result<()> {
    for (original, staged) in &journal.moves {
        validate_move(original, staged)?;
        let Some(meta) = optional_metadata(staged)? else {
            continue;
        };
        if journal.empty_dirs.is_some() {
            let expected = journal
                .fingerprints
                .get(original)
                .context("缺少已隔离文件的指纹")?;
            ensure!(
                meta.is_file()
                    && staged.canonicalize()? == *staged
                    && FileFingerprint::read(staged)? == Some(*expected),
                "隔离文件已变化，已保留"
            );
            std::fs::remove_file(staged)?;
        } else if meta.is_dir() {
            // 仅旧版本日志的 moves 可指向整目录。
            std::fs::remove_dir_all(staged)?;
        } else {
            std::fs::remove_file(staged)?;
        }
    }
    if let Some(dirs) = &journal.empty_dirs {
        for dir in dirs {
            ensure!(
                journal
                    .moves
                    .iter()
                    .any(|(file, _)| file != dir && file.starts_with(dir)),
                "目录并非隔离文件的父目录"
            );
            let Some(meta) = optional_metadata(dir)? else {
                continue;
            };
            // 目录或其父路径在提交后被替换：保留新内容。
            if !meta.is_dir() || dir.canonicalize()? != *dir {
                continue;
            }
            if let Err(error) = std::fs::remove_dir(dir) {
                if !matches!(
                    error.kind(),
                    std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
                ) {
                    return Err(error.into());
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn remove_with_catalog(
    records_path: &Path,
    paths: Vec<PathBuf>,
    mut empty_dirs: Vec<PathBuf>,
    previous: &crate::library_catalog::LibraryCatalog,
    next: &crate::library_catalog::LibraryCatalog,
    verify: impl Fn(&Path, &Path) -> anyhow::Result<FileFingerprint>,
) -> anyhow::Result<()> {
    let journal_path =
        records_path.with_file_name(format!(".library-delete-{}.json", uuid::Uuid::new_v4()));
    empty_dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    let mut journal = RemovalJournal {
        previous_catalog: serde_json::Value::Null,
        catalog_undo: Some(previous.removal_undo(next)),
        catalog_restored: false,
        moves: Vec::new(),
        empty_dirs: Some(empty_dirs),
        fingerprints: BTreeMap::new(),
        direct_deletes: Vec::new(),
        committed: false,
    };
    for original in paths {
        let file_name = original
            .file_name()
            .context("删除目标没有文件名")?
            .to_string_lossy();
        let staged = original.with_file_name(format!(
            ".{}.trash-{}",
            crate::utils::truncate_utf8_by_bytes(&file_name, 100),
            uuid::Uuid::new_v4()
        ));
        journal.moves.push((original, staged));
    }
    save_removal(&journal_path, &journal)?;
    let result = (|| -> anyhow::Result<()> {
        for (original, staged) in &journal.moves {
            ensure!(
                original.symlink_metadata()?.is_file() && original.canonicalize()? == *original,
                "待删除文件已改变"
            );
            ensure!(
                optional_metadata(staged)?.is_none(),
                "隔离位置已存在其他文件"
            );
            let _guard = crate::atomic_fs::commit_guard(original);
            crate::commands::reader_commands::release_handle_for(original);
            std::fs::rename(original, staged).with_context(|| {
                format!(
                    "无法隔离删除目标 {}，请关闭占用文件的应用后重试",
                    original.display()
                )
            })?;
            // 核验实际隔离的内容，避免同路径文件在扫描后被其他应用替换。
            let fingerprint = verify(original, staged)?;
            journal.fingerprints.insert(original.clone(), fingerprint);
        }
        // 隔离期间外部应用可能写入新文件。提交前复查，此后也只清理空目录。
        let allowed: std::collections::HashSet<&Path> = journal
            .moves
            .iter()
            .map(|(_, staged)| staged.as_path())
            .chain(journal.empty_dirs.iter().flatten().map(PathBuf::as_path))
            .collect();
        for dir in journal.empty_dirs.iter().flatten() {
            ensure!(dir.canonicalize()? == *dir, "待清理目录路径已改变");
            for entry in std::fs::read_dir(dir)? {
                let path = entry?.path();
                ensure!(
                    allowed.contains(path.as_path()),
                    "目录在隔离期间出现了其他内容：{}",
                    path.display()
                );
            }
        }
        next.save(records_path)?;
        journal.committed = true;
        save_removal(&journal_path, &journal)?;
        Ok(())
    })();
    if let Err(error) = result {
        journal.committed = false;
        let rollback = rollback_removal(records_path, &journal_path, &mut journal);
        if let Err(rollback_error) = rollback {
            return Err(error.context(format!("回退尚未完成，已保留恢复记录：{rollback_error:#}")));
        }
        return Err(error);
    }
    if let Err(error) = cleanup_moves(&journal).and_then(|_| {
        std::fs::remove_file(&journal_path)?;
        Ok(())
    }) {
        // 保留已提交的事务日志：启动恢复会按 committed=true 再次清理，
        // 避免启动扫尾把还能回滚的隔离文件提前删掉。
        tracing::warn!(error = %error, "漫画已移除，残留隔离文件将在下次启动清理");
    }
    Ok(())
}

/// 启动时恢复未完成的配置替换与书库删除事务。
///
/// 恢复是尽力而为的：单个日志损坏或某一步失败只记录错误并保留/隔离该日志，
/// 不让一个损坏的事务日志导致应用无法启动。
pub(crate) fn recover(config_path: &Path) {
    let state_path = config_path.with_file_name(".state-replace.json");
    if state_path.is_file() {
        if let Err(error) = recover_state_replace(config_path, &state_path) {
            tracing::error!(error = %error, "恢复配置替换事务失败，已保留日志以便排查");
        }
    }
    let records_path = config_path.with_file_name(".library.json");
    let Some(parent) = config_path.parent() else {
        return;
    };
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(error = %error, "读取配置目录以恢复书库删除事务失败");
            return;
        }
    };
    let mut removal_entries: Vec<(std::time::SystemTime, std::fs::DirEntry)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(".library-delete-") && name.ends_with(".json")
        })
        .map(|entry| {
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            (modified, entry)
        })
        .collect();
    removal_entries.sort_by_key(|(modified, _)| *modified);
    for (_, entry) in removal_entries {
        if let Err(error) = recover_removal(&records_path, &entry) {
            tracing::error!(path = %entry.path().display(), error = %error, "恢复书库删除事务失败，已保留日志以便排查");
        }
    }
}

fn recover_state_replace(config_path: &Path, state_path: &Path) -> anyhow::Result<()> {
    let journal: StateJournal = match serde_json::from_slice(&std::fs::read(state_path)?) {
        Ok(journal) => journal,
        Err(error) => {
            quarantine(state_path);
            return Err(error).context("配置替换日志损坏，已隔离");
        }
    };
    if !journal.committed {
        journal
            .restore_tags(config_path)
            .context("恢复原书库标签失败，事务日志已保留")?;
        // 旧配置可能来自更早的 schema：逐字段修复而不是整体拒绝，避免启动失败
        let base_dir = config_path
            .parent()
            .context("配置路径没有父目录")?
            .to_path_buf();
        let previous = serde_json::to_value(&journal.previous_config)?;
        let repaired = crate::config::Config::merge_config(&previous.to_string(), &base_dir);
        repaired.validate()?;
        // 必须使用存储序列化器：账号/密码在这里重新加密，不能把明文写回 config.json。
        atomic_fs::write(
            config_path,
            crate::config::serialize_config_for_storage(&repaired)?,
        )?;
        crate::download_queue::restore_queue_file(config_path, journal.previous_queue.as_ref())
            .context("恢复下载队列失败，事务日志已保留")?;
        if journal.intents_managed {
            let intents_path = crate::archive_intents::intents_path(config_path);
            if let Some(previous_intents) = journal.previous_intents.as_ref() {
                if let Err(error) =
                    crate::archive_intents::parse_intent_value(previous_intents.clone())
                {
                    // 语义非法的归档意图快照不能再写回；隔离日志并保留原件，
                    // 避免每次启动都重复回滚用户后来修改的配置。磁盘写回错误则保留日志重试。
                    quarantine(state_path);
                    return Err(error).context("归档意图备份无效，事务日志已隔离保留");
                }
            }
            crate::archive_intents::restore_intents_file(
                &intents_path,
                journal.previous_intents.as_ref(),
            )
            .context("恢复归档意图失败，事务日志已保留")?;
        }
        if journal.reading_state_managed {
            if let Some(previous_rs) = journal.previous_reading_state.as_ref() {
                if let Err(error) = crate::reading_state::validate_store_snapshot(previous_rs) {
                    quarantine(state_path);
                    return Err(error).context("阅读记录事务快照无效，事务日志已隔离保留");
                }
            }
            crate::reading_state::restore_raw_file_snapshot(
                config_path,
                journal.previous_reading_state.as_ref(),
            )
            .context("恢复阅读记录失败，事务日志已保留")?;
        }
    }
    std::fs::remove_file(state_path)?;
    Ok(())
}

fn recover_removal(records_path: &Path, entry: &std::fs::DirEntry) -> anyhow::Result<()> {
    let name = entry.file_name();
    let name = name.to_string_lossy();
    let Some(id) = name
        .strip_prefix(".library-delete-")
        .and_then(|s| s.strip_suffix(".json"))
    else {
        return Ok(());
    };
    if uuid::Uuid::parse_str(id).is_err() || !entry.file_type()?.is_file() {
        return Ok(());
    }
    let mut journal: RemovalJournal = match serde_json::from_slice(&std::fs::read(entry.path())?) {
        Ok(journal) => journal,
        Err(error) => {
            quarantine(&entry.path());
            return Err(error).context("书库删除日志损坏，已隔离");
        }
    };
    if !journal.committed {
        return rollback_removal(records_path, &entry.path(), &mut journal);
    }
    cleanup_moves(&journal)?;
    std::fs::remove_file(entry.path())?;
    Ok(())
}

fn rollback_removal(
    records_path: &Path,
    journal_path: &Path,
    journal: &mut RemovalJournal,
) -> anyhow::Result<()> {
    if !journal.catalog_restored {
        if let Some(undo) = &journal.catalog_undo {
            crate::library_catalog::LibraryCatalog::undo_removal_at(records_path, undo)?;
        } else {
            // 旧日志只有完整快照，并可能记录无法恢复的直接删除。
            let mut previous: crate::library_catalog::LibraryCatalog =
                serde_json::from_value(journal.previous_catalog.clone())?;
            previous.forget_missing_paths(&journal.direct_deletes);
            previous.save(records_path)?;
        }
        journal.catalog_restored = true;
        save_removal(journal_path, journal)?;
    }
    restore_moves(journal)?;
    std::fs::remove_file(journal_path)?;
    Ok(())
}

/// 把无法解析的事务日志改名保留，避免每次启动重复失败，同时不覆盖损坏原件。
fn quarantine(path: &Path) {
    let target = path.with_file_name(format!(
        "{}.corrupt-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        uuid::Uuid::new_v4()
    ));
    if let Err(error) = std::fs::rename(path, &target) {
        tracing::warn!(error = %error, path = %path.display(), "隔离损坏事务日志失败");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_restore_rolls_back_only_the_managed_library_tags() -> anyhow::Result<()> {
        use crate::library_catalog::LibraryCatalog;
        for committed in [false, true] {
            let dir =
                std::env::temp_dir().join(format!("jm-restore-tags-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir)?;
            let root = dir.join("A");
            let other = dir.join("B");
            let config = dir.join("config.json");
            let path = dir.join(".library.json");
            let mut catalog = LibraryCatalog::default();
            let before = catalog.create_tag(&root, "之前", "blue")?;
            let journal = StateJournal {
                previous_config: crate::config::Config::default(&dir),
                previous_queue: None,
                previous_intents: None,
                intents_managed: false,
                previous_tags: Some((root.clone(), before.clone())),
                previous_reading_state: None,
                reading_state_managed: false,
                committed,
            };
            journal.save(&dir.join(".state-replace.json"))?;
            let after = catalog.create_tag(&root, "恢复", "pink")?;
            let unrelated = catalog.create_tag(&other, "另一书库", "slate")?;
            catalog.save(&path)?;
            recover(&config);
            recover(&config);
            let restored = LibraryCatalog::load_for_scan(&path)?;
            assert_eq!(
                restored.tags_snapshot(&root),
                if committed { after } else { before }
            );
            assert_eq!(restored.tags_snapshot(&other), unrelated);
            assert!(!dir.join(".state-replace.json").exists());
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    #[test]
    fn interrupted_state_replace_restores_archive_intents() {
        let root = std::env::temp_dir().join(format!("jm-state-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.json");
        let intents_path = crate::archive_intents::intents_path(&config_path);
        std::fs::write(
            &intents_path,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "entries": { "2": "perChapter" },
            }))
            .unwrap(),
        )
        .unwrap();
        let manual_root = root.canonicalize().unwrap();
        let manual = serde_json::json!([{
            "comic_id": 7,
            "root": manual_root,
            "sources": [{"chapter_id": 701, "path": manual_root.join("old.cbz")}],
        }]);
        let journal = StateJournal {
            previous_tags: None,
            previous_config: crate::config::Config::default(&root),
            previous_queue: None,
            previous_intents: Some(serde_json::json!({
                "version": 1,
                "entries": { "1": "merge" },
                "manual": manual,
            })),
            intents_managed: true,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&root.join(".state-replace.json")).unwrap();

        recover(&config_path);

        let restored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&intents_path).unwrap()).unwrap();
        assert_eq!(restored["entries"]["1"], "merge");
        assert!(restored["entries"].get("2").is_none());
        assert_eq!(restored["scoped"][0]["root"], manual[0]["root"]);
        assert_eq!(restored["scoped"][0]["manual"], true);
        assert_eq!(
            restored["scoped"][0]["cleanup"]["sources"],
            manual[0]["sources"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn old_state_journal_leaves_archive_intents_untouched() {
        let root = std::env::temp_dir().join(format!("jm-state-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.json");
        let intents_path = crate::archive_intents::intents_path(&config_path);
        let original = serde_json::json!({
            "version": 1,
            "entries": { "7": "perChapter" },
        });
        std::fs::write(&intents_path, serde_json::to_vec(&original).unwrap()).unwrap();
        let journal = StateJournal {
            previous_tags: None,
            previous_config: crate::config::Config::default(&root),
            previous_queue: None,
            previous_intents: None,
            intents_managed: false,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&root.join(".state-replace.json")).unwrap();

        recover(&config_path);

        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&intents_path).unwrap()).unwrap();
        assert_eq!(stored, original);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_state_replace_re_encrypts_credentials() {
        let root = std::env::temp_dir().join(format!("jm-state-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.json");
        let password = "test-password";
        let mut previous = crate::config::Config::default(&root);
        previous.username = "alice".to_string();
        previous.password = password.to_string();
        let journal = StateJournal {
            previous_tags: None,
            previous_config: previous,
            previous_queue: None,
            previous_intents: None,
            intents_managed: false,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&root.join(".state-replace.json")).unwrap();

        recover(&config_path);

        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
        assert!(stored["username"].as_str().unwrap().starts_with("enc:v1:"));
        assert!(stored["password"].as_str().unwrap().starts_with("enc:v1:"));
        assert!(!stored.to_string().contains(password));
        let restored = crate::config::deserialize_config_value(stored).unwrap();
        assert_eq!(restored.username, "alice");
        assert_eq!(restored.password, password);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_archive_intents_do_not_block_state_recovery() {
        let root = std::env::temp_dir().join(format!("jm-state-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.json");
        let state_path = root.join(".state-replace.json");
        let intents_path = crate::archive_intents::intents_path(&config_path);
        let original = serde_json::json!({
            "version": 1,
            "entries": { "2": "perChapter" },
        });
        std::fs::write(&intents_path, serde_json::to_vec(&original).unwrap()).unwrap();
        let journal = StateJournal {
            previous_tags: None,
            previous_config: crate::config::Config::default(&root),
            previous_queue: None,
            // 不受支持的旧备份不能再写回；保留隔离日志，而不是每次启动重做配置回滚。
            previous_intents: Some(serde_json::json!({ "version": 99, "entries": {} })),
            intents_managed: true,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&state_path).unwrap();

        recover(&config_path);

        assert!(config_path.exists());
        assert!(
            !state_path.exists(),
            "无法重放的旧备份已隔离，不再重复回滚配置"
        );
        assert!(std::fs::read_dir(&root).unwrap().any(|entry| {
            entry.is_ok_and(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".state-replace.json.corrupt-")
            })
        }));
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&intents_path).unwrap()).unwrap();
        assert_eq!(stored, original, "恢复失败时应保持原意图文件不变");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_removal_restores_original_and_catalog() {
        let root = std::env::temp_dir().join(format!("jm-removal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let original = root.join("book.cbz");
        std::fs::write(&original, b"original").unwrap();
        let staged = original.with_file_name(format!(".book.cbz.trash-{}", uuid::Uuid::new_v4()));
        let records = root.join(".library.json");
        let previous = crate::library_catalog::LibraryCatalog::default();
        previous.save(&records).unwrap();
        let journal = RemovalJournal {
            previous_catalog: serde_json::to_value(&previous).unwrap(),
            catalog_undo: None,
            catalog_restored: false,
            moves: vec![(original.clone(), staged.clone())],
            empty_dirs: None,
            fingerprints: BTreeMap::new(),
            direct_deletes: Vec::new(),
            committed: false,
        };
        save_removal(
            &root.join(format!(".library-delete-{}.json", uuid::Uuid::new_v4())),
            &journal,
        )
        .unwrap();
        std::fs::rename(&original, &staged).unwrap();
        recover(&root.join("config.json"));
        assert_eq!(std::fs::read(original).unwrap(), b"original");
        assert!(!staged.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_leaf_removal_recovers_partial_moves_without_overwriting_replacements() {
        let root = std::env::temp_dir().join(format!("jm-leaf-rollback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("book/chapter")).unwrap();
        let root = root.canonicalize().unwrap();
        let chapter = root.join("book/chapter");
        let page = chapter.join("0001.png");
        let metadata = root.join("book/元数据.json");
        let staged = chapter.join(format!(".0001.png.trash-{}", uuid::Uuid::new_v4()));
        let other_stage = root
            .join("book")
            .join(format!(".meta.trash-{}", uuid::Uuid::new_v4()));
        let catalog = crate::library_catalog::LibraryCatalog::default();
        let records = root.join(".library.json");
        let mut next = catalog.clone();
        next.remove(&root, 123);
        let mut persisted = next.clone();
        persisted.remove(&root, 456);
        persisted.save(&records).unwrap();
        let journal = RemovalJournal {
            previous_catalog: serde_json::Value::Null,
            catalog_undo: Some(catalog.removal_undo(&next)),
            catalog_restored: false,
            moves: vec![
                (metadata.clone(), other_stage),
                (page.clone(), staged.clone()),
            ],
            empty_dirs: Some(vec![chapter, root.join("book")]),
            fingerprints: BTreeMap::new(),
            direct_deletes: Vec::new(),
            committed: false,
        };
        let path = root.join(format!(".library-delete-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&metadata, b"metadata").unwrap();
        std::fs::write(&page, b"page").unwrap();
        save_removal(&path, &journal).unwrap();
        std::fs::rename(&page, &staged).unwrap();
        let config = root.join("config.json");
        // 元数据未移动；隔离后原名出现了部分写入或另一文件，保留双方以及日志。
        std::fs::write(&page, b"pag").unwrap();
        recover(&config);
        assert_eq!(std::fs::read(&page).unwrap(), b"pag");
        assert_eq!(std::fs::read(&staged).unwrap(), b"page");
        assert!(path.is_file());
        let mut current = crate::library_catalog::LibraryCatalog::load(&records).unwrap();
        assert!(current.removed_ids(&root).contains(&456));
        assert!(!current.removed_ids(&root).contains(&123));
        // 两次重启间的用户操作不能被仍在等待恢复文件的旧事务撤销。
        current.remove(&root, 789);
        current.remove(&root, 123);
        current.save(&records).unwrap();
        recover(&config);
        let current = crate::library_catalog::LibraryCatalog::load(&records).unwrap();
        assert!(current.removed_ids(&root).contains(&789));
        assert!(current.removed_ids(&root).contains(&123));
        std::fs::remove_file(&page).unwrap();
        recover(&config);
        assert!(!path.exists() && !staged.exists());
        assert_eq!(std::fs::read(&page).unwrap(), b"page");
        assert_eq!(std::fs::read(&metadata).unwrap(), b"metadata");
        // 兼容独占复制完成、隔离副本尚未回收的中断。
        save_removal(&path, &journal).unwrap();
        std::fs::copy(&page, &staged).unwrap();
        recover(&config);
        recover(&config);
        assert!(!path.exists() && !staged.exists());
        assert_eq!(std::fs::read(&page).unwrap(), b"page");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn committed_leaf_cleanup_keeps_late_files_and_replaced_quarantine() {
        let root = std::env::temp_dir().join(format!("jm-leaf-commit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("book/chapter")).unwrap();
        let root = root.canonicalize().unwrap();
        let book = root.join("book");
        let chapter = book.join("chapter");
        let original = chapter.join("0001.png");
        let staged = chapter.join(format!(".0001.png.trash-{}", uuid::Uuid::new_v4()));
        std::fs::write(&staged, b"page").unwrap();
        let journal = RemovalJournal {
            previous_catalog: serde_json::Value::Null,
            catalog_undo: None,
            catalog_restored: false,
            fingerprints: BTreeMap::from([(
                original.clone(),
                FileFingerprint::read(&staged).unwrap().unwrap(),
            )]),
            moves: vec![(original, staged.clone())],
            empty_dirs: Some(vec![chapter.clone(), book.clone()]),
            direct_deletes: Vec::new(),
            committed: true,
        };
        let path = root.join(format!(".library-delete-{}.json", uuid::Uuid::new_v4()));
        save_removal(&path, &journal).unwrap();
        let user_file = book.join("notes.txt");
        std::fs::write(&user_file, b"keep").unwrap();
        std::fs::write(&staged, b"other").unwrap();
        recover(&root.join("config.json"));
        assert!(path.is_file());
        assert_eq!(std::fs::read(&staged).unwrap(), b"other");
        std::fs::write(&staged, b"page").unwrap();
        recover(&root.join("config.json"));
        recover(&root.join("config.json"));
        assert!(!path.exists() && !chapter.exists());
        assert_eq!(std::fs::read(user_file).unwrap(), b"keep");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_removal_drops_catalog_records_for_directly_deleted_files() {
        let root = std::env::temp_dir().join(format!("jm-removal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let kept = root.join("kept.cbz");
        let deleted = root.join("deleted.cbz");
        std::fs::write(&kept, b"kept").unwrap();
        std::fs::write(&deleted, b"deleted").unwrap();
        let kept = std::fs::canonicalize(kept).unwrap();
        let deleted = std::fs::canonicalize(deleted).unwrap();
        let records = root.join(".library.json");
        let mut catalog = crate::library_catalog::LibraryCatalog::default();
        let (kept_id, _) = catalog.register(&root, &kept).unwrap();
        let (deleted_id, _) = catalog.register(&root, &deleted).unwrap();
        catalog.save(&records).unwrap();
        // 模拟隔离改名失败后的直接删除：文件已不存在，事务日志记录了这个决定。
        std::fs::remove_file(&deleted).unwrap();
        let journal = RemovalJournal {
            previous_catalog: serde_json::to_value(&catalog).unwrap(),
            catalog_undo: None,
            catalog_restored: false,
            moves: vec![(
                deleted.clone(),
                deleted.with_file_name(format!(".deleted.cbz.trash-{}", uuid::Uuid::new_v4())),
            )],
            empty_dirs: None,
            fingerprints: BTreeMap::new(),
            direct_deletes: vec![deleted.clone()],
            committed: false,
        };
        save_removal(
            &root.join(format!(".library-delete-{}.json", uuid::Uuid::new_v4())),
            &journal,
        )
        .unwrap();

        recover(&root.join("config.json"));

        let restored = crate::library_catalog::LibraryCatalog::load(&records).unwrap();
        let ids: Vec<i64> = restored
            .visible_imports(&root)
            .iter()
            .map(|record| record.id)
            .collect();
        assert_eq!(ids, vec![kept_id]);
        assert!(!ids.contains(&deleted_id));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn state_journal_encrypts_credentials_on_disk() {
        let root = std::env::temp_dir().join(format!("jm-journal-cipher-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let state_path = root.join(".state-replace.json");
        let mut config = crate::config::Config::default(&root);
        config.username = "plain_user_name".to_string();
        config.password = "plain_super_secret".to_string();
        let journal = StateJournal {
            previous_tags: None,
            previous_config: config,
            previous_queue: None,
            previous_intents: None,
            intents_managed: false,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&state_path).unwrap();

        let raw = std::fs::read_to_string(&state_path).unwrap();
        assert!(!raw.contains("plain_user_name"));
        assert!(!raw.contains("plain_super_secret"));
        let saved: StateJournal = serde_json::from_str(&raw).unwrap();
        assert!(crate::credential_cipher::is_encrypted(
            &saved.previous_config.username
        ));
        assert!(crate::credential_cipher::is_encrypted(
            &saved.previous_config.password
        ));
        assert_eq!(
            crate::credential_cipher::decrypt_for_this_machine(&saved.previous_config.username)
                .unwrap(),
            "plain_user_name"
        );
        assert_eq!(
            crate::credential_cipher::decrypt_for_this_machine(&saved.previous_config.password)
                .unwrap(),
            "plain_super_secret"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_moves_recovers_all_intact_files_even_when_last_move_fails() {
        let root = std::env::temp_dir().join(format!("jm-restore-all-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();

        let file1 = root.join("0001.png");
        let file2 = root.join("0002.png");
        let file3 = root.join("0003.png");
        let staged1 = root.join(format!(".0001.png.trash-{}", uuid::Uuid::new_v4()));
        let staged2 = root.join(format!(".0002.png.trash-{}", uuid::Uuid::new_v4()));
        let staged3 = root.join(format!(".0003.png.trash-{}", uuid::Uuid::new_v4()));

        std::fs::write(&staged1, b"page1").unwrap();
        std::fs::write(&staged2, b"page2").unwrap();
        // 最后一项（倒序最先处理）在原路径出现不同内容，制造冲突；前两项应继续恢复。
        std::fs::write(&staged3, b"page3").unwrap();
        std::fs::write(&file3, b"conflict").unwrap();

        let journal = RemovalJournal {
            previous_catalog: serde_json::Value::Null,
            catalog_undo: None,
            catalog_restored: true,
            moves: vec![
                (file1.clone(), staged1.clone()),
                (file2.clone(), staged2.clone()),
                (file3.clone(), staged3.clone()),
            ],
            empty_dirs: Some(vec![root.clone()]),
            fingerprints: BTreeMap::new(),
            direct_deletes: Vec::new(),
            committed: false,
        };

        let err = restore_moves(&journal).unwrap_err();
        assert!(err.to_string().contains("部分隔离文件恢复失败"));
        assert_eq!(std::fs::read(&file1).unwrap(), b"page1");
        assert_eq!(std::fs::read(&file2).unwrap(), b"page2");
        assert!(!staged1.exists());
        assert!(!staged2.exists());
        assert_eq!(std::fs::read(&file3).unwrap(), b"conflict");
        assert_eq!(std::fs::read(&staged3).unwrap(), b"page3");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn semantic_invalid_archive_intents_with_version_1_are_quarantined() {
        let root = std::env::temp_dir().join(format!("jm-state-v1bad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.json");
        let state_path = root.join(".state-replace.json");
        let intents_path = crate::archive_intents::intents_path(&config_path);
        let original = serde_json::json!({
            "version": 1,
            "entries": { "2": "perChapter" },
        });
        std::fs::write(&intents_path, serde_json::to_vec(&original).unwrap()).unwrap();

        let journal = StateJournal {
            previous_tags: None,
            previous_config: crate::config::Config::default(&root),
            previous_queue: None,
            previous_intents: Some(serde_json::json!({
                "version": 1,
                "scoped": [{ "comic_id": 7, "root": "relative/path", "manual": true }]
            })),
            intents_managed: true,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&state_path).unwrap();

        recover(&config_path);

        assert!(!state_path.exists(), "version=1 但语义非法的日志必须被隔离");
        assert!(std::fs::read_dir(&root).unwrap().any(|entry| {
            entry.is_ok_and(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".state-replace.json.corrupt-")
            })
        }));
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&intents_path).unwrap()).unwrap();
        assert_eq!(stored, original);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_intents_omitting_version_restore_normally() {
        let root = std::env::temp_dir().join(format!("jm-state-nover-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let config_path = root.join("config.json");
        let state_path = root.join(".state-replace.json");
        let intents_path = crate::archive_intents::intents_path(&config_path);
        std::fs::write(
            &intents_path,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "entries": { "9": "merge" },
            }))
            .unwrap(),
        )
        .unwrap();

        let journal = StateJournal {
            previous_tags: None,
            previous_config: crate::config::Config::default(&root),
            previous_queue: None,
            previous_intents: Some(serde_json::json!({
                "entries": { "1": "merge" },
            })),
            intents_managed: true,
            previous_reading_state: None,
            reading_state_managed: false,
            committed: false,
        };
        journal.save(&state_path).unwrap();

        recover(&config_path);

        assert!(!state_path.exists());
        assert!(!std::fs::read_dir(&root).unwrap().any(|entry| {
            entry.is_ok_and(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".state-replace.json.corrupt-")
            })
        }));
        let restored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&intents_path).unwrap()).unwrap();
        assert_eq!(restored["entries"]["1"], "merge");
        assert!(restored["entries"].get("9").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_state_replace_rolls_back_managed_reading_state() {
        let root = std::env::temp_dir().join(format!("jm-state-rs-{}", uuid::Uuid::new_v4()));
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let config_path = root.join("config.json");
        let state_path = root.join(".state-replace.json");
        let rs_path = crate::reading_state::reading_state_path(&config_path);

        let mut before = crate::reading_state::ReadingStatePayload::default();
        before.progress.insert(
            "11".into(),
            crate::reading_state::ReadingProgress {
                comic_id: 11,
                chapter_id: 110,
                comic_title: "回滚前".into(),
                chapter_title: "第1话".into(),
                page: 3,
                total_pages: 10,
                updated_at: 100.0,
            },
        );
        crate::reading_state::save_reading_state_at(&config_path, &lib, before.clone(), None)
            .unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&rs_path).unwrap()).unwrap();

        // 覆盖写入新阅读状态，模拟事务提交前中断
        let mut partial = crate::reading_state::ReadingStatePayload::default();
        partial.progress.insert(
            "22".into(),
            crate::reading_state::ReadingProgress {
                comic_id: 22,
                chapter_id: 220,
                comic_title: "半途状态".into(),
                chapter_title: "第2话".into(),
                page: 5,
                total_pages: 10,
                updated_at: 200.0,
            },
        );
        crate::reading_state::save_reading_state_at(&config_path, &lib, partial, None).unwrap();

        let journal = StateJournal {
            previous_tags: None,
            previous_config: crate::config::Config::default(&root),
            previous_queue: None,
            previous_intents: None,
            intents_managed: false,
            previous_reading_state: Some(snapshot),
            reading_state_managed: true,
            committed: false,
        };
        journal.save(&state_path).unwrap();

        recover(&config_path);

        assert!(!state_path.exists());
        let restored = crate::reading_state::get_reading_state_at(&config_path, &lib).unwrap();
        assert_eq!(restored.state, before);
        std::fs::remove_dir_all(root).unwrap();
    }
}

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use serde::Serialize;
use specta::Type;
use tauri::{AppHandle, Manager};
use tauri_specta::Event;

use crate::archive_finalize::{ArchiveFinalizeState, RemovalFinalizeGuard};
use crate::archive_intents::ArchiveIntentStore;
use crate::errors::{CommandError, CommandErrorKind, CommandResult};
use crate::extensions::{AppHandleExt, PathIsCbz};
use crate::library_catalog::{catalog_path, DownloadedLibraryCache, LibraryCatalog, CATALOG_LOCK};
use crate::types::Comic;
use crate::utils;

mod import;
pub(super) use import::read_committed_book;
pub(crate) use import::read_external_comic;
pub(crate) use import::recover_interrupted_imports;

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportedReaderTarget {
    token: String,
    comic_id: i64,
    comic_title: String,
    chapter_ids: Vec<i64>,
}

#[derive(Default, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    imported: usize,
    skipped: usize,
    errors: Vec<String>,
    /// 按处理顺序去重的可读漫画 ID，包含已入库和恢复的漫画。
    comic_ids: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reader_target: Option<ImportedReaderTarget>,
}

#[tauri::command(async)]
#[specta::specta]
pub async fn import_local_comics(
    app: AppHandle,
    paths: Vec<String>,
    expected_root: Option<PathBuf>,
    for_reading: Option<bool>,
) -> CommandResult<ImportReport> {
    let cache = app.state::<DownloadedLibraryCache>();
    let reader_request = for_reading
        .unwrap_or(false)
        .then(|| cache.begin_external_reader_request());
    let result = async {
        import::validate_batch(&paths).map_err(|err| CommandError::from("导入失败", err))?;
        let root = import::ImportRoot::accept(&app.get_config(), expected_root.as_deref())
            .map_err(|err| CommandError::from("导入失败", err))?;
        let records_path = catalog_path(&app);
        let worker = app.clone();
        tokio::task::spawn_blocking(move || {
            import::import_batch(
                &paths,
                &root,
                &worker.get_config(),
                &records_path,
                &worker.state::<DownloadedLibraryCache>(),
                reader_request,
                |event| {
                    if let Err(error) = event.emit(&worker) {
                        tracing::warn!(%error, "发送书库导入事件失败");
                    }
                },
            )
        })
        .await
        .map_err(|err| CommandError::from("导入任务失败", err))?
        .map_err(|err| CommandError::from("导入失败", err))
    }
    .await;
    finish_external_import(&cache, reader_request, result)
}

fn finish_external_import(
    cache: &DownloadedLibraryCache,
    reader_request: Option<u64>,
    result: CommandResult<ImportReport>,
) -> CommandResult<ImportReport> {
    if reader_request.is_some_and(|request| !cache.is_latest_external_reader_request(request)) {
        return Err(CommandError {
            err_title: "打开文件已取消".into(),
            err_message: "已接收更新的外部打开请求".into(),
            kind: CommandErrorKind::Cancelled,
        });
    }
    result
}

#[tauri::command(async)]
#[specta::specta]
pub async fn remove_library_comic(
    app: AppHandle,
    comic_id: i64,
    delete_files: bool,
    expected_root: PathBuf,
) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        remove_library_comic_blocking(&app, comic_id, delete_files, &expected_root)
    })
    .await
    .map_err(|err| CommandError::from("移除漫画任务失败", err))?
}

fn remove_library_comic_blocking(
    app: &AppHandle,
    comic_id: i64,
    delete_files: bool,
    expected_root: &Path,
) -> CommandResult<()> {
    let manager = app.get_download_manager();
    let finalize = app.state::<ArchiveFinalizeState>();
    let removal = finalize
        .try_lock_comic_for_removal(
            &manager.download_tasks,
            &app.get_config(),
            expected_root,
            comic_id,
        )
        .map_err(|err| CommandError::from("移除漫画失败", err))?;
    let comic = if delete_files {
        manager.cancel_downloads_for_removal(&removal);
        Some(
            super::library_commands::find_local_comic_at(app, removal.root(), comic_id, true)
                .map_err(|err| CommandError::from("读取本地漫画失败", err))?
                .0,
        )
    } else {
        // 仅移除记录不需要扫描磁盘。
        None
    };
    commit_comic_removal(
        &removal,
        &catalog_path(app),
        comic.as_ref(),
        &app.state::<DownloadedLibraryCache>(),
        &app.state::<ArchiveIntentStore>(),
    )
    .map_err(|err| CommandError::from("移除漫画失败", err))?;
    tracing::info!(comic_id, delete_files, "移除书库记录成功");
    Ok(())
}

fn commit_comic_removal(
    removal: &RemovalFinalizeGuard<'_>,
    records_path: &Path,
    comic: Option<&Comic>,
    cache: &DownloadedLibraryCache,
    intents: &ArchiveIntentStore,
) -> anyhow::Result<()> {
    {
        let _catalog = CATALOG_LOCK.lock();
        let previous = LibraryCatalog::load(records_path).context("读取书库记录失败")?;
        let mut next = previous.clone();
        next.remove(removal.root(), removal.comic_id());
        let result = if let Some(comic) = comic {
            ensure!(comic.id == removal.comic_id(), "删除目标与登记的漫画不符");
            let paths = collect_delete_paths(removal.root(), comic, &previous)
                .context("检查删除目标失败")?;
            crate::state_transactions::remove_with_catalog(records_path, paths, &previous, &next)
        } else {
            next.save(records_path).context("保存书库记录失败")
        };
        // 直接删除分支可能改变文件后才报错。提交与回滚期间启动的扫描也需要失效。
        if result.is_ok() {
            cache.forget_import(removal.root(), removal.comic_id());
        }
        cache.invalidate();
        result?;
    }
    // 若进程在意图清理前退出，已提交的书库移除标记仍会阻止同根重放。
    intents.discard_for_removal(removal.comic_id(), removal.root());
    Ok(())
}

fn collect_delete_paths(
    root: &Path,
    comic: &Comic,
    catalog: &LibraryCatalog,
) -> anyhow::Result<Vec<PathBuf>> {
    let source = comic
        .comic_download_dir
        .as_ref()
        .context("漫画没有本地路径")?;
    if !source.exists() {
        return Ok(Vec::new());
    }
    let canonical_source = std::fs::canonicalize(source)?;
    if comic.id < 0
        && canonical_source.is_file()
        && catalog.visible_imports(root).iter().any(|record| {
            record.id == comic.id
                && std::fs::canonicalize(&record.path).is_ok_and(|path| path == canonical_source)
        })
    {
        ensure!(
            !catalog.has_import_in_another_root(root, &canonical_source),
            "该文件仍由另一书库引用，只能移除当前书库的记录"
        );
        return Ok(vec![canonical_source]);
    }
    let canonical_root = std::fs::canonicalize(root)?;
    let mut files = HashSet::new();
    let mut dir_roots = Vec::new();
    if canonical_source.is_dir() && canonical_source != canonical_root {
        utils::validate_delete_target(&canonical_root, &canonical_source)?;
        dir_roots.push(canonical_source.clone());
        files.insert(canonical_source.clone());
    }
    for path in comic
        .chapter_infos
        .iter()
        .filter_map(|chapter| chapter.chapter_download_dir.as_ref())
        .chain(canonical_source.is_file().then_some(&canonical_source))
    {
        if !path.exists() {
            continue;
        }
        let path = std::fs::canonicalize(path)?;
        utils::validate_delete_target(&canonical_root, &path)?;
        ensure!(
            path.is_file() || (path.is_dir() && path != canonical_root),
            "删除路径无效"
        );
        if dir_roots.iter().any(|dir| path.starts_with(dir)) {
            continue;
        }
        files.insert(path);
    }
    if comic.id > 0 {
        let comic_name_filtered = utils::filename_filter(&comic.name);
        let id_chapter_tag = format!("[JM{}-", comic.id);
        let id_merged_tag = format!("[JM{}].cbz", comic.id);
        if let Ok(entries) = std::fs::read_dir(&canonical_root) {
            for entry in entries.filter_map(Result::ok) {
                let entry_path = entry.path();
                if !entry_path.is_file() || !entry_path.is_cbz() {
                    continue;
                }
                let Some(file_name) = entry_path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                let name_candidate = file_name.contains(&id_chapter_tag)
                    || file_name.ends_with(&id_merged_tag)
                    || (!comic_name_filtered.is_empty()
                        && file_name.starts_with(&comic_name_filtered));
                if !name_candidate {
                    continue;
                }
                if crate::comic_scanner::read_comic_id_from_cbz(&entry_path).ok() == Some(comic.id)
                {
                    if let Ok(canonical_entry) = std::fs::canonicalize(&entry_path) {
                        if utils::validate_delete_target(&canonical_root, &canonical_entry).is_ok()
                        {
                            files.insert(canonical_entry);
                        }
                    }
                }
            }
        }
    }
    // 若目录本身在待删列表中，去掉位于其内部的冗余子路径，避免二次移动出错。
    let dirs: Vec<PathBuf> = files.iter().filter(|path| path.is_dir()).cloned().collect();
    files.retain(|path| !dirs.iter().any(|dir| path != dir && path.starts_with(dir)));
    Ok(files.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_uses_the_request_root_even_when_two_libraries_have_the_same_id() {
        use crate::config::Config;
        use crate::download_queue::DownloadSettings;
        use parking_lot::RwLock;

        let scratch = std::env::temp_dir().join(format!("jm-delete-race-{}", uuid::Uuid::new_v4()));
        let root_a = scratch.join("library-a");
        let root_b = scratch.join("library-b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        let a = root_a.join("book.cbz");
        let b = root_b.join("book.cbz");
        std::fs::write(&a, b"A").unwrap();
        std::fs::write(&b, b"B").unwrap();
        let records = scratch.join(".library.json");
        let intent_store = ArchiveIntentStore::load(scratch.join("archive-intents.json")).unwrap();
        let comic_id = 42;
        intent_store.set_manual(comic_id, &root_a).unwrap();
        intent_store.set_manual(comic_id, &root_b).unwrap();
        intent_store.set_auto(comic_id, &root_b).unwrap();

        let mut initial = Config::default(&scratch);
        initial.download_dir = root_a.clone();
        let config = RwLock::new(initial);
        let tasks = RwLock::default();
        let finalize = ArchiveFinalizeState::default();
        let cache = DownloadedLibraryCache::new();

        // 与 save_config 同序：切换持有任务读锁，先完成根目录提交，旧请求才有机会登记。
        let attempting = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let switch = tasks.read();
            let request = scope.spawn(|| {
                attempting.wait();
                finalize
                    .try_lock_comic_for_removal(&tasks, &config, &root_a, comic_id)
                    .is_err()
            });
            attempting.wait();
            assert!(!finalize.is_any_running());
            config.write().download_dir = root_b.clone();
            drop(switch);
            assert!(request.join().unwrap());
        });
        assert!(!finalize.is_any_running());
        assert_eq!(std::fs::read(&a).unwrap(), b"A");
        assert_eq!(std::fs::read(&b).unwrap(), b"B");
        assert!(!records.exists());

        let ticket = cache.begin_at(&root_b);
        let removal = finalize
            .try_lock_comic_for_removal(&tasks, &config, &root_b, comic_id)
            .unwrap();
        assert!(!removal.matches_download(
            comic_id,
            &DownloadSettings {
                download_dir: root_a.clone()
            }
        ));
        assert!(removal.matches_download(
            comic_id,
            &DownloadSettings {
                download_dir: root_b.clone()
            }
        ));
        // 保留登记即可让后到的换根看到忙状态，也可以重取任务锁来取消下载。
        {
            let tasks = tasks.try_write().expect("guard must release the task map");
            assert!(config.try_write().is_some());
            assert!(finalize.is_any_running());
            assert!(finalize
                .begin_with_downloads_locked(&tasks, comic_id, &root_b)
                .is_none());
        }

        let mut comic = Comic {
            id: comic_id,
            comic_download_dir: Some(a.clone()),
            ..Comic::default()
        };
        assert!(
            commit_comic_removal(&removal, &records, Some(&comic), &cache, &intent_store).is_err()
        );
        assert!(a.exists());
        assert!(b.exists());

        comic.comic_download_dir = Some(b.clone());
        commit_comic_removal(&removal, &records, Some(&comic), &cache, &intent_store).unwrap();
        let catalog = LibraryCatalog::load(&records).unwrap();
        assert!(!catalog.removed_ids(&root_a).contains(&comic_id));
        assert!(catalog.removed_ids(&root_b).contains(&comic_id));
        assert_eq!(std::fs::read(&a).unwrap(), b"A");
        assert!(!b.exists());
        assert_eq!(
            intent_store
                .recoverable_ids(&root_a, std::iter::empty())
                .into_iter()
                .collect::<Vec<_>>(),
            [comic_id]
        );
        assert!(intent_store
            .recoverable_ids(&root_b, [comic_id].into_iter())
            .is_empty());
        assert!(!cache.publish_scan(&ticket, &[&comic], Vec::new(), None, &[]));

        drop(removal);
        assert!(!finalize.is_any_running());
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn external_cbz_deletion_requires_matching_catalog_record() {
        let root = std::env::temp_dir().join(format!("jm-delete-{}", uuid::Uuid::new_v4()));
        let library = root.join("library");
        let source = root.join("external.cbz");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(&source, b"archive").unwrap();

        let mut catalog = LibraryCatalog::default();
        let (id, _) = catalog.register(&library, &source).unwrap();
        let mut comic = Comic {
            id,
            comic_download_dir: Some(source.clone()),
            ..Comic::default()
        };
        assert_eq!(
            collect_delete_paths(&library, &comic, &catalog).unwrap(),
            [source.canonicalize().unwrap()]
        );

        let another_library = root.join("another-library");
        std::fs::create_dir_all(&another_library).unwrap();
        catalog.register(&another_library, &source).unwrap();
        assert!(collect_delete_paths(&library, &comic, &catalog).is_err());
        assert!(source.exists());

        catalog.remove(&library, id);
        assert!(collect_delete_paths(&library, &comic, &catalog).is_err());
        assert!(source.exists());
        catalog.restore(&library, id);
        comic.id = 123;
        assert!(collect_delete_paths(&library, &comic, &catalog).is_err());
        assert!(source.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}

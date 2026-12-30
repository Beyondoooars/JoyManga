use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use parking_lot::RwLock;
use tauri::{AppHandle, Manager};

use crate::config::Config;
use crate::config_updates::write_guard;
pub(super) use crate::config_updates::LibraryRoot as ImportRoot;
use crate::errors::{CommandError, CommandResult};
use crate::events::LibraryImportsCommittedEvent;
use crate::extensions::{AppHandleExt, PathIsCbz, PathIsImg};
use crate::file_fingerprint::FileFingerprint;
use crate::library_catalog::{
    catalog_path, CommittedBookLocation, DownloadedLibraryCache, ExternalReaderLocation,
    LibraryCatalog, CATALOG_LOCK,
};
#[cfg(test)]
use crate::library_sources::scan_downloaded_comics;
use crate::library_sources::{known_cbz_paths, match_library_archive, read_committed_book};
use crate::types::Comic;
use crate::utils;

use super::{ImportReport, ImportedReaderTarget};

mod source;
pub(super) use source::copy_archive_with_content_id;
pub(crate) use source::recover_interrupted_imports;

const MAX_PAGES: usize = 10_000;

enum ImportOutcome {
    Staged(source::StagedImport),
    Existing {
        id: i64,
        path: PathBuf,
        book_path: PathBuf,
    },
    MatchedArchive(crate::library_sources::MatchedArchive),
    RegisteredCopy(crate::library_catalog::RegisteredCbz, FileFingerprint),
    RegisterPath(PathBuf, FileFingerprint),
    Skipped,
}

type PreparedImport = (PathBuf, anyhow::Result<ImportOutcome>);

struct CommittedImport {
    report: ImportReport,
    reader_location: Option<ExternalReaderLocation>,
    revision: Option<u64>,
}

pub(super) fn import_batch(
    paths: &[String],
    root: &ImportRoot,
    config: &RwLock<Config>,
    records_path: &Path,
    cache: &DownloadedLibraryCache,
    reader_request: Option<u64>,
    notify_committed: impl FnOnce(LibraryImportsCommittedEvent),
) -> anyhow::Result<ImportReport> {
    root.verify(config, &write_guard())?;
    if reader_request.is_some() {
        ensure!(
            paths.len() == 1 && Path::new(&paths[0]).is_cbz() && Path::new(&paths[0]).is_file(),
            "请选择单个 CBZ 文件打开"
        );
    }
    let registrations = {
        let guard = write_guard();
        root.verify(config, &guard)?;
        let _catalog = CATALOG_LOCK.lock();
        LibraryCatalog::load(records_path)?.visible_imports(&root.path)
    };
    let prepared = prepare_with_registrations(paths, &root.path, true, &registrations)?;
    // prepared 在提交锁外创建并销毁；取消时只回收该批次的隐藏暂存目录。
    publish_imports(
        &prepared,
        root,
        config,
        records_path,
        cache,
        reader_request,
        notify_committed,
    )
}

fn publish_imports(
    prepared: &[PreparedImport],
    root: &ImportRoot,
    config: &RwLock<Config>,
    records_path: &Path,
    cache: &DownloadedLibraryCache,
    reader_request: Option<u64>,
    notify_committed: impl FnOnce(LibraryImportsCommittedEvent),
) -> anyhow::Result<ImportReport> {
    let CommittedImport {
        mut report,
        reader_location,
        revision,
    } = commit_imports(
        root,
        config,
        records_path,
        cache,
        prepared,
        reader_request.is_some(),
    )?;
    // 通知独立于读取定位和 IPC 应答。此时配置锁、目录记录锁已释放。
    if let Some(revision) = revision {
        notify_committed(LibraryImportsCommittedEvent {
            root: root.path.clone(),
            revision,
        });
    }
    if let Some((location, request)) = reader_location
        .zip(reader_request)
        .filter(|(_, request)| cache.is_latest_external_reader_request(*request))
    {
        report.reader_target =
            publish_reader_target(config, records_path, cache, request, &location)
                .context("导入已完成，但无法打开已入库的漫画")?;
    }
    Ok(report)
}

fn publish_reader_target(
    config: &RwLock<Config>,
    records_path: &Path,
    cache: &DownloadedLibraryCache,
    request: u64,
    location: &ExternalReaderLocation,
) -> anyhow::Result<Option<ImportedReaderTarget>> {
    verify_reader_location(config, records_path, location, |comic, chapter_paths| {
        let chapter_ids: Vec<_> = comic
            .chapter_infos
            .iter()
            .filter(|chapter| chapter.is_downloaded == Some(true))
            .map(|chapter| chapter.chapter_id)
            .collect();
        ensure!(!chapter_ids.is_empty(), "漫画没有可阅读的章节");
        let target = ImportedReaderTarget {
            token: location.token.clone(),
            comic_id: comic.id,
            comic_title: comic.name,
            chapter_ids,
        };
        let published = cache.publish_external_reader(
            request,
            ExternalReaderLocation {
                chapter_paths,
                ..location.clone()
            },
        );
        Ok(published.then_some(target))
    })
}

fn verify_reader_location<T>(
    config: &RwLock<Config>,
    records_path: &Path,
    location: &ExternalReaderLocation,
    accept: impl FnOnce(Comic, HashMap<i64, PathBuf>) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let root = ImportRoot {
        path: location.root.clone(),
        generation: location.root_generation,
    };
    root.verify(config, &write_guard())?;
    let (mut comic, mut chapter_paths) = if let Some(expected) = location.registered_fingerprint {
        let record = {
            let _guard = CATALOG_LOCK.lock();
            let catalog = LibraryCatalog::load_for_scan(records_path)?;
            registration(&catalog, location, expected)?
        };
        ensure!(
            FileFingerprint::read(&record.path)? == Some(expected),
            "已登记的漫画内容发生变化"
        );
        let comic = crate::library_catalog::registered_cbz_comic(&record)?;
        let canonical = record.path.canonicalize()?;
        let paths = comic
            .chapter_infos
            .iter()
            .map(|c| (c.chapter_id, canonical.clone()))
            .collect();
        (comic, paths)
    } else {
        read_committed_book(&root.path, &location.book)?
    };
    for chapter in &mut comic.chapter_infos {
        if !location.chapter_paths.is_empty()
            && chapter_paths.get(&chapter.chapter_id)
                != location.chapter_paths.get(&chapter.chapter_id)
        {
            chapter_paths.remove(&chapter.chapter_id);
            chapter.chapter_download_dir = None;
            chapter.is_downloaded = None;
        }
    }
    verify_live_location(config, records_path, location, || {
        accept(comic, chapter_paths)
    })
}

fn verify_live_location<T>(
    config: &RwLock<Config>,
    records_path: &Path,
    location: &ExternalReaderLocation,
    accept: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let guard = write_guard();
    ImportRoot {
        path: location.root.clone(),
        generation: location.root_generation,
    }
    .verify(config, &guard)?;
    let _catalog = CATALOG_LOCK.lock();
    let catalog = LibraryCatalog::load_for_scan(records_path).context("读取书库记录失败")?;
    ensure!(
        !catalog
            .removed_ids(&location.root)
            .contains(&location.book.comic_id),
        "漫画已从当前书库移除"
    );
    if let Some(expected) = location.registered_fingerprint {
        registration(&catalog, location, expected)?;
    }
    accept()
}

fn registration(
    catalog: &LibraryCatalog,
    location: &ExternalReaderLocation,
    expected: FileFingerprint,
) -> anyhow::Result<crate::library_catalog::RegisteredCbz> {
    catalog
        .visible_imports(&location.root)
        .into_iter()
        .find(|r| {
            r.id == location.book.comic_id
                && r.path == location.book.book_path
                && r.fingerprint.is_none_or(|value| value == expected)
        })
        .context("外部归档的书库登记已变更")
}

pub(crate) fn read_external_comic<T>(
    app: &AppHandle,
    token: &str,
    comic_id: i64,
    chapter_id: i64,
    read: impl FnOnce(Comic, i64) -> CommandResult<T>,
) -> CommandResult<T> {
    let read_error = |error| CommandError::from("读取本地漫画失败", error);
    let cache = app.state::<DownloadedLibraryCache>();
    let config = app.get_config();
    let records_path = catalog_path(app);
    let location = cache
        .external_reader(token)
        .context("外部打开的阅读位置已失效，请重新打开文件")
        .map_err(read_error)?;
    if location.book.comic_id != comic_id {
        return Err(read_error(anyhow::anyhow!("请求的漫画与导入作品不匹配")));
    }
    let (comic, chapter_path) =
        verify_reader_location(&config, &records_path, &location, |comic, mut paths| {
            let chapter_path = paths
                .remove(&chapter_id)
                .context("该章节不属于本次确认的导入文件")?;
            Ok((comic, chapter_path))
        })
        .map_err(read_error)?;
    let result = read(comic, chapter_id)?;
    verify_live_location(&config, &records_path, &location, || {
        ensure!(
            cache.external_reader(token).is_some(),
            "外部打开的阅读位置已失效，请重新打开文件"
        );
        ensure!(
            chapter_path.canonicalize()? == chapter_path,
            "已导入的章节位置已变化"
        );
        Ok(())
    })
    .map_err(read_error)?;
    Ok(result)
}

fn commit_imports(
    root: &ImportRoot,
    config: &RwLock<Config>,
    records_path: &Path,
    cache: &DownloadedLibraryCache,
    prepared: &[PreparedImport],
    for_reading: bool,
) -> anyhow::Result<CommittedImport> {
    // 配置保存/恢复与正式发布同序；CATALOG_LOCK 同时隔离导入、删除和记录写入。
    let config_guard = write_guard();
    root.verify(config, &config_guard)?;
    let _catalog_guard = CATALOG_LOCK.lock();
    let private_dir = records_path.parent().context("书库记录没有父目录")?;
    // 恢复也可能修改当前根的记录，先让旧扫描失效，再取得本批的 catalog 快照。
    cache.invalidate();
    let recovery_errors = recover_prepared(prepared, root, records_path);
    let mut catalog = LibraryCatalog::load(records_path).context("读取书库记录失败")?;
    let previous_catalog = catalog.clone();
    let removed = catalog.removed_ids(&root.path);
    let mut report = ImportReport::default();
    let mut seen_ids = HashSet::new();
    let mut completed_items = Vec::new();
    let mut published = Vec::new();
    let mut published_ids = HashSet::new();
    let mut committed_books = Vec::new();
    let mut registered_reader = None;
    for (path, outcome) in prepared {
        let result = match outcome {
            Ok(ImportOutcome::Staged(staged)) if recovery_errors.contains_key(&staged.id()) => {
                report.errors.push(format!(
                    "{}：{}",
                    path.display(),
                    recovery_errors[&staged.id()]
                ));
                continue;
            }
            Ok(ImportOutcome::Staged(staged)) if published_ids.contains(&staged.id()) => {
                Ok((false, Some(staged.id())))
            }
            Ok(ImportOutcome::Staged(staged)) => staged
                .publish(private_dir, removed.contains(&staged.id()))
                .map(|target| {
                    let added = target.is_some();
                    if let Some(publication) = target {
                        staged.record_file_ownership(&mut catalog);
                        published_ids.insert(staged.id());
                        published.push(publication);
                    }
                    committed_books.push(CommittedBookLocation {
                        comic_id: staged.id(),
                        book_path: staged.book_path(),
                        archive_path: if added { staged.archive_path() } else { None },
                    });
                    let restored = catalog.restore(&root.path, staged.id());
                    (added || restored, Some(staged.id()))
                }),
            Ok(ImportOutcome::Existing {
                id,
                path,
                book_path,
            }) => path
                .try_exists()
                .context("检查已入库文件失败")
                .and_then(|exists| {
                    ensure!(exists, "已入库文件已移除，请重新导入");
                    committed_books.push(CommittedBookLocation {
                        comic_id: *id,
                        book_path: book_path.clone(),
                        archive_path: None,
                    });
                    Ok((catalog.restore(&root.path, *id), Some(*id)))
                }),
            Ok(ImportOutcome::RegisteredCopy(record, expected)) => (|| -> anyhow::Result<_> {
                ensure!(
                    catalog
                        .visible_imports(&root.path)
                        .iter()
                        .any(|r| r.id == record.id
                            && r.path == record.path
                            && r.fingerprint.is_none_or(|fp| fp == *expected)),
                    "外部归档的书库登记已变更"
                );
                ensure!(
                    FileFingerprint::read(&record.path)? == Some(*expected),
                    "登记文件内容已变更"
                );
                registered_reader = Some((
                    CommittedBookLocation {
                        comic_id: record.id,
                        book_path: record.path.clone(),
                        archive_path: None,
                    },
                    Some(*expected),
                ));
                Ok((false, Some(record.id)))
            })(),
            Ok(ImportOutcome::MatchedArchive(matched)) => matched.verify(&root.path).map(|()| {
                committed_books.push(matched.book.clone());
                let id = matched.book.comic_id;
                (catalog.restore(&root.path, id), Some(id))
            }),
            Ok(ImportOutcome::RegisterPath(canonical, fingerprint)) => catalog
                .register_verified(&root.path, canonical, *fingerprint)
                .map(|(id, added)| (added, Some(id))),
            Ok(ImportOutcome::Skipped) => Ok((false, None)),
            Err(error) => {
                report.errors.push(format!("{}：{error:#}", path.display()));
                continue;
            }
        };
        let (imported, id) = match result {
            Ok(result) => result,
            Err(error) => {
                report.errors.push(format!("{}：{error:#}", path.display()));
                continue;
            }
        };
        completed_items.push((path, imported, id));
    }
    let mut unreleased =
        finalize_publications(records_path, &previous_catalog, &catalog, &mut published)
            .inspect_err(|_| cache.invalidate())?;
    if unreleased.keys().any(|id| removed.contains(id)) {
        for &id in unreleased.keys().filter(|id| removed.contains(id)) {
            catalog.remove(&root.path, id);
        }
        if let Err(error) = catalog.save(records_path) {
            for message in unreleased.values_mut() {
                *message = format!("{message}，恢复原有移除记录失败：{error:#}");
            }
        }
    }
    committed_books.retain(|book| !unreleased.contains_key(&book.comic_id));
    for (path, imported, id) in completed_items {
        if let Some(error) = id.and_then(|id| unreleased.get(&id)) {
            report.errors.push(format!("{}：{error}", path.display()));
            continue;
        }
        if imported {
            report.imported += 1;
        } else {
            report.skipped += 1;
        }
        if let Some(id) = id.filter(|&id| seen_ids.insert(id)) {
            report.comic_ids.push(id);
        }
    }
    let reader_location = registered_reader
        .or_else(|| committed_books.first().cloned().map(|book| (book, None)))
        .filter(|_| for_reading)
        .map(|(book, registered_fingerprint)| ExternalReaderLocation {
            token: uuid::Uuid::new_v4().to_string(),
            root: root.path.clone(),
            root_generation: root.generation,
            registered_fingerprint,
            book,
            chapter_paths: HashMap::new(),
        });
    let revision = cache.record_committed_imports(&root.path, committed_books);
    Ok(CommittedImport {
        report,
        reader_location,
        revision,
    })
}

fn recover_prepared(
    prepared: &[PreparedImport],
    root: &ImportRoot,
    records_path: &Path,
) -> HashMap<i64, String> {
    let mut checked = HashSet::new();
    let mut errors = HashMap::new();
    for (_, outcome) in prepared {
        if let Ok(ImportOutcome::Staged(staged)) = outcome {
            if checked.insert(staged.id()) {
                if let Err(error) = staged.recover_previous(&root.path, records_path) {
                    errors.insert(staged.id(), format!("{error:#}"));
                }
            }
        }
    }
    errors
}

fn finalize_publications(
    records_path: &Path,
    previous: &LibraryCatalog,
    catalog: &LibraryCatalog,
    published: &mut [source::Publication],
) -> anyhow::Result<HashMap<i64, String>> {
    let saved = catalog.save(records_path).context("保存导入记录失败");
    let mut error = match saved {
        Ok(()) => match published
            .iter_mut()
            .try_for_each(source::Publication::finish)
        {
            Ok(()) => {
                let mut errors = HashMap::new();
                for publication in published {
                    if let Err(error) = publication.retire() {
                        errors.insert(publication.id(), format!("{error:#}"));
                    }
                }
                return Ok(errors);
            }
            Err(error) => {
                if let Err(rollback) = previous.save(records_path) {
                    error.context(format!("恢复导入前的书库记录失败：{rollback:#}"))
                } else {
                    error
                }
            }
        },
        Err(error) => error,
    };
    for publication in published.iter().rev() {
        if let Err(rollback) = publication.rollback() {
            error = error.context(format!("{rollback:#}"));
        }
    }
    Err(error)
}

#[cfg(test)]
fn prepare_imports(
    paths: &[String],
    download_dir: &Path,
    copy_files: bool,
) -> anyhow::Result<Vec<PreparedImport>> {
    prepare_with_registrations(paths, download_dir, copy_files, &[])
}

fn prepare_with_registrations(
    paths: &[String],
    download_dir: &Path,
    copy_files: bool,
    registrations: &[crate::library_catalog::RegisteredCbz],
) -> anyhow::Result<Vec<PreparedImport>> {
    let known_paths = known_cbz_paths(download_dir)?;
    let root = download_dir.canonicalize().ok();
    let mut prepared = Vec::new();
    for path in paths {
        let path = Path::new(path);
        let contents = if path.is_dir() {
            find_folder_contents(path)
        } else {
            Ok((vec![path.to_path_buf()], false))
        };
        match contents {
            Ok((files, has_image_pages)) => {
                if files.is_empty() || has_image_pages {
                    let result = source::stage_image_folder(path, download_dir);
                    prepared.push((path.to_path_buf(), result));
                }
                for file in files {
                    let result = prepare_cbz(
                        &file,
                        download_dir,
                        root.as_deref(),
                        &known_paths,
                        copy_files,
                        registrations,
                    );
                    prepared.push((file, result));
                }
            }
            Err(error) => prepared.push((path.to_path_buf(), Err(error))),
        }
    }
    Ok(prepared)
}

fn prepare_cbz(
    path: &Path,
    download_dir: &Path,
    root: Option<&Path>,
    known_paths: &HashMap<PathBuf, (i64, PathBuf)>,
    copy_files: bool,
    registrations: &[crate::library_catalog::RegisteredCbz],
) -> anyhow::Result<ImportOutcome> {
    ensure!(path.is_cbz(), "请选择 CBZ 文件");
    let canonical = path.canonicalize()?;
    if let Some((id, book_path)) = known_paths.get(&canonical) {
        source::validate_archive_structure(&canonical)?;
        return Ok(ImportOutcome::Existing {
            id: *id,
            path: canonical,
            book_path: book_path.clone(),
        });
    }
    if !copy_files {
        source::validate_archive_structure(&canonical)?;
        let fingerprint = FileFingerprint::read(&canonical)?.context("登记的归档已移除")?;
        return Ok(ImportOutcome::RegisterPath(canonical, fingerprint));
    }
    if root.is_some_and(|root| canonical.starts_with(root)) {
        source::validate_archive_structure(&canonical)?;
        if root.is_some_and(|root| canonical.starts_with(root.join("本地导入"))) {
            return Ok(ImportOutcome::Skipped);
        }
        let fingerprint = FileFingerprint::read(&canonical)?.context("登记的归档已移除")?;
        return Ok(ImportOutcome::RegisterPath(canonical, fingerprint));
    }
    ensure!(
        canonical.metadata()?.len() <= source::MAX_CBZ_IMPORT_BYTES,
        "归档文件超过 2 GB"
    );
    if let Some(matched) = match_library_archive(&canonical, known_paths)? {
        source::validate_archive_structure(&canonical)?;
        return Ok(ImportOutcome::MatchedArchive(matched));
    }
    if let Some((record, fingerprint)) =
        crate::library_sources::match_registered_copy(&canonical, registrations)?
    {
        source::validate_archive_structure(&canonical)?;
        return Ok(ImportOutcome::RegisteredCopy(record, fingerprint));
    }
    source::stage_cbz(&canonical, download_dir)
}

pub(super) fn validate_batch(paths: &[String]) -> anyhow::Result<()> {
    ensure!(
        !paths.is_empty() && paths.len() <= 100,
        "每次请选择 1 至 100 个文件或文件夹"
    );
    Ok(())
}

// 与 AndroidStorageHelper.copyTree 共用十层子目录上限，文件允许在第十层内。
fn folder_entries(source: &Path) -> impl Iterator<Item = anyhow::Result<walkdir::DirEntry>> {
    walkdir::WalkDir::new(source)
        .sort_by_file_name()
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
        })
        .map(|entry| {
            let entry = entry.context("读取导入文件夹失败")?;
            ensure!(
                !entry.path_is_symlink(),
                "导入目录包含链接，请选择普通文件夹"
            );
            ensure!(
                !entry.file_type().is_dir() || entry.depth() <= 10,
                "目录层级过深：{}",
                entry.path().display()
            );
            Ok(entry)
        })
}

fn find_folder_contents(source: &Path) -> anyhow::Result<(Vec<PathBuf>, bool)> {
    let mut files = Vec::new();
    let mut has_image_pages = false;
    for entry in folder_entries(source) {
        let entry = entry?;
        has_image_pages |= entry.file_type().is_file() && entry.path().is_img();
        if entry.file_type().is_file() && entry.path().is_cbz() {
            ensure!(files.len() < MAX_PAGES, "单次最多导入 10000 个 CBZ 文件");
            files.push(entry.into_path());
        }
    }
    files.sort_by(|a, b| utils::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok((files, has_image_pages))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::commands::reader_commands::chapter_reader_data_from_comic;
    use crate::types::Comic;

    struct TestLibrary {
        root: PathBuf,
        library: PathBuf,
        records: PathBuf,
    }

    impl TestLibrary {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("jm-import-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            Self {
                library: root.join("library"),
                records: root.join("catalog.json"),
                root,
            }
        }

        fn import(&self, paths: &[&Path]) -> ImportReport {
            self.import_to(&self.library, paths)
        }

        fn config(&self, path: &Path) -> RwLock<Config> {
            let mut config = Config::default(&self.root);
            config.download_dir = path.to_path_buf();
            RwLock::new(config)
        }

        fn import_to(&self, root: &Path, paths: &[&Path]) -> ImportReport {
            let paths: Vec<_> = paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            validate_batch(&paths).unwrap();
            let config = self.config(root);
            let request = ImportRoot::accept(&config, Some(root)).unwrap();
            import_batch(
                &paths,
                &request,
                &config,
                &self.records,
                &DownloadedLibraryCache::new(),
                None,
                |_| {},
            )
            .unwrap()
        }

        fn comic(&self, id: i64) -> Comic {
            scan_downloaded_comics(&self.library)
                .unwrap()
                .comics
                .into_iter()
                .find(|comic| comic.id == id)
                .unwrap()
        }

        fn remove_record(&self, id: i64) {
            let mut catalog = LibraryCatalog::load(&self.records).unwrap();
            catalog.remove(&self.library, id);
            catalog.save(&self.records).unwrap();
        }
    }

    impl Drop for TestLibrary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn png() -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn write_cbz(path: &Path, page: &str) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file(page, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&png()).unwrap();
        zip.finish().unwrap();
    }

    fn content_id(path: &Path) -> i64 {
        let digest = format!("{:x}", md5::compute(std::fs::read(path).unwrap()));
        -i64::from_str_radix(&digest[..13], 16).unwrap().max(1)
    }

    fn num_pages(comic: Comic) -> usize {
        let chapter_id = comic.chapter_infos[0].chapter_id;
        chapter_reader_data_from_comic(comic, chapter_id)
            .unwrap()
            .total_images
    }

    #[test]
    fn legacy_copied_cbz_deletion_checks_original_bytes_and_all_directory_entries() {
        use crate::archive_finalize::ArchiveFinalizeState;
        use crate::archive_intents::ArchiveIntentStore;
        use crate::types::ChapterInfo;

        let test = TestLibrary::new();
        let source = test.root.join("book.cbz");
        write_cbz(&source, "page.png");
        let id = content_id(&source);
        // 0.3.25 只记录本地负编号与章信息。归档逐字节复制，内部没有 JM 身份。
        let directory = test.library.join("本地导入").join(format!("local-{}", -id));
        std::fs::create_dir_all(&directory).unwrap();
        let archive = directory.join("第1话 book.cbz");
        std::fs::copy(&source, &archive).unwrap();
        let metadata = Comic {
            id,
            name: "book".into(),
            chapter_infos: vec![ChapterInfo {
                chapter_id: id - 1,
                order: 1,
                chapter_title: "第1话 book".into(),
                is_downloaded: None,
                chapter_download_dir: None,
            }],
            ..Comic::default()
        };
        metadata.save_comic_metadata(Some(&directory)).unwrap();
        std::fs::write(&test.records, br#"{"version":1,"imports":[],"removed":[]}"#).unwrap();
        let comic = test.comic(id);
        let config = test.config(&test.library);
        let tasks = RwLock::default();
        let finalize = ArchiveFinalizeState::default();
        let removal = finalize
            .try_lock_comic_for_removal(&tasks, &config, &test.library, id)
            .unwrap();
        let intents = ArchiveIntentStore::load(test.root.join("intents.json")).unwrap();
        let cache = DownloadedLibraryCache::new();
        let remove = || {
            super::super::commit_comic_removal(
                &removal,
                &test.records,
                Some(&comic),
                &cache,
                &intents,
            )
        };
        let extra = directory.join("other.cbz");
        std::fs::copy(&source, &extra).unwrap();
        assert!(remove().is_err());
        assert!(extra.is_file() && archive.is_file());
        std::fs::remove_file(extra).unwrap();

        write_cbz(&archive, "replacement.png");
        let changed = std::fs::read(&archive).unwrap();
        assert!(remove().is_err());
        assert_eq!(std::fs::read(&archive).unwrap(), changed);
        std::fs::copy(&source, &archive).unwrap();
        remove().unwrap();
        assert!(!directory.exists());
        assert!(source.is_file());
        assert!(LibraryCatalog::load(&test.records)
            .unwrap()
            .removed_ids(&test.library)
            .contains(&id));
    }

    #[test]
    fn stale_frontend_root_is_rejected_before_creating_any_staging() {
        let test = TestLibrary::new();
        let root_b = test.root.join("library-b");
        let source = test.root.join("book.cbz");
        write_cbz(&source, "1.png");
        let paths = [source.to_string_lossy().into_owned()];
        let config = test.config(&test.library);
        let accepted = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        {
            let _guard = write_guard();
            config.write().download_dir = root_b.clone();
        }
        // 配置事件尚未送达：前端仍携带 A。接单及在队列里等待的旧请求都不能走到拷贝。
        assert!(ImportRoot::accept(&config, Some(&test.library)).is_err());
        assert!(import_batch(
            &paths,
            &accepted,
            &config,
            &test.records,
            &DownloadedLibraryCache::new(),
            None,
            |_| panic!("已切换根目录的请求不能发出入库通知"),
        )
        .is_err());
        assert!(!test.library.exists());
        assert!(!root_b.exists());
        assert!(!test.records.exists());

        // 缺少 expectedRoot 的旧 IPC 在命令入口固定当时的当前根。
        let legacy = ImportRoot::accept(&config, None).unwrap();
        assert_eq!(legacy.path, root_b);
    }

    #[test]
    fn switching_root_during_staging_cancels_publication_and_keeps_existing_books() {
        use std::sync::Barrier;

        let test = TestLibrary::new();
        let root_b = test.root.join("library-b");
        let existing = test.root.join("existing.cbz");
        let first = test.root.join("first.cbz");
        let next = test.root.join("next.cbz");
        write_cbz(&existing, "1.png");
        write_cbz(&first, "2.png");
        write_cbz(&next, "3.png");
        let existing_id = test.import(&[&existing]).comic_ids[0];
        assert_eq!(
            test.import_to(&root_b, &[&existing]).comic_ids,
            [existing_id]
        );
        let foreign_stage = test.library.join("本地导入/.import-other-worker");
        std::fs::create_dir(&foreign_stage).unwrap();
        let sentinel = foreign_stage.join("sample");
        std::fs::write(&sentinel, b"another import's staging").unwrap();
        test.remove_record(existing_id);
        let before = std::fs::read(&test.records).unwrap();
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let staged = Barrier::new(2);
        let switched = Barrier::new(2);
        let cache = DownloadedLibraryCache::new();
        let first_paths = [first.to_string_lossy().into_owned()];
        let remaining_paths = [
            next.to_string_lossy().into_owned(),
            existing.to_string_lossy().into_owned(),
        ];
        std::thread::scope(|scope| {
            let importing = scope.spawn(|| {
                let mut prepared = prepare_imports(&first_paths, &root.path, true).unwrap();
                staged.wait();
                switched.wait();
                prepared.extend(prepare_imports(&remaining_paths, &root.path, true).unwrap());
                commit_imports(&root, &config, &test.records, &cache, &prepared, false)
            });
            staged.wait();
            {
                // 第一份已拷贝到隐藏目录，剩余拷贝尚在同一批次中。
                let _guard = write_guard();
                config.write().download_dir = root_b.clone();
            }
            switched.wait();
            assert!(importing.join().unwrap().is_err());
        });

        assert_eq!(std::fs::read(&test.records).unwrap(), before);
        assert_eq!(
            std::fs::read(&sentinel).unwrap(),
            b"another import's staging"
        );
        for path in [&test.library, &root_b] {
            let entries: Vec<_> = std::fs::read_dir(path.join("本地导入"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .filter(|name| name != ".import-other-worker")
                .collect();
            assert_eq!(
                entries,
                [std::ffi::OsString::from(format!("local-{}", -existing_id))]
            );
            let comics = scan_downloaded_comics(path).unwrap().comics;
            assert_eq!(
                comics.iter().map(|comic| comic.id).collect::<Vec<_>>(),
                [existing_id]
            );
            assert_eq!(num_pages(comics.into_iter().next().unwrap()), 1);
        }
    }

    #[test]
    fn external_reader_uses_the_committed_book_even_when_the_scan_is_stale() {
        let test = TestLibrary::new();
        let old_source = test.root.join("old.cbz");
        let source = test.root.join("fresh.cbz");
        write_cbz(&old_source, "001.png");
        write_cbz(&source, "002.png");
        let old_id = test.import(&[&old_source]).comic_ids[0];
        let old_comic = test.comic(old_id);
        let paths = [source.to_string_lossy().into_owned()];
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let request = cache.begin_external_reader_request();
        let report = import_batch(
            &paths,
            &root,
            &config,
            &test.records,
            &cache,
            Some(request),
            |_| {},
        )
        .unwrap();
        let target = report.reader_target.unwrap();
        let id = content_id(&source);
        assert_eq!(report.comic_ids, [id]);
        assert_eq!(target.comic_id, id);
        assert_eq!(target.chapter_ids, [id - 1]);
        let ticket = cache.begin_at(&test.library);
        assert!(cache.publish_scan(&ticket, &[&old_comic], Vec::new(), None, &[]));
        assert!(cache.comic(&test.library, id).is_none());

        let mut location = cache.external_reader(&target.token).unwrap();
        let archive = location.book.archive_path.clone().unwrap();
        assert!(archive.is_file());
        let read = |comic, _| Ok(comic);
        let comic = verify_reader_location(&config, &test.records, &location, read).unwrap();
        assert_eq!(num_pages(comic), 1);
        location.book.comic_id = old_id;
        assert!(verify_reader_location(&config, &test.records, &location, read).is_err());
        location.book.comic_id = id;
        {
            let _guard = write_guard();
            config.write().download_dir = test.root.join("library-b");
        }
        assert!(verify_reader_location(&config, &test.records, &location, read).is_err());
        {
            let _guard = write_guard();
            config.write().download_dir = test.library.clone();
        }
        std::fs::rename(&archive, archive.with_file_name("另一个路径.cbz")).unwrap();
        assert!(verify_reader_location(&config, &test.records, &location, read).is_err());
        std::fs::rename(archive.with_file_name("另一个路径.cbz"), &archive).unwrap();
        test.remove_record(id);
        assert!(
            verify_reader_location(&config, &test.records, &location, read)
                .unwrap_err()
                .to_string()
                .contains("移除")
        );
    }

    #[test]
    fn opening_a_staged_legacy_registration_keeps_registered_chapter_and_revokes_after_removal() {
        let test = TestLibrary::new();
        std::fs::create_dir(&test.library).unwrap();
        let archive = test.root.join("registered.cbz");
        write_cbz(&archive, "01.png");
        let mut catalog = LibraryCatalog::default();
        let (id, _) = catalog.register(&test.library, &archive).unwrap();
        catalog.save(&test.records).unwrap();
        let staged = test.root.join("staged.cbz");
        std::fs::copy(&archive, &staged).unwrap();
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let report = import_batch(
            &[staged.to_string_lossy().into_owned()],
            &root,
            &config,
            &test.records,
            &cache,
            Some(cache.begin_external_reader_request()),
            |_| {},
        )
        .unwrap();
        let target = report.reader_target.unwrap();
        assert_eq!((target.comic_id, target.chapter_ids), (id, vec![id - 1]));
        let location = cache.external_reader(&target.token).unwrap();
        catalog.remove(&root.path, id);
        catalog.save(&test.records).unwrap();
        assert!(verify_reader_location(&config, &test.records, &location, |_, _| Ok(())).is_err());
    }

    #[test]
    fn staged_copy_reuses_download_identity_and_rechecks_its_contents() {
        let test = TestLibrary::new();
        std::fs::create_dir(&test.library).unwrap();
        let original = test.library.join("download.cbz");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&original).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        let comic = Comic {
            id: 23,
            name: "书".into(),
            chapter_infos: vec![crate::types::ChapterInfo {
                chapter_id: 101,
                chapter_title: "第一话".into(),
                order: 1,
                chapter_download_dir: None,
                is_downloaded: None,
            }],
            ..Comic::default()
        };
        zip.start_file("元数据.json", opts).unwrap();
        serde_json::to_writer(&mut zip, &comic).unwrap();
        for name in ["[01] one/001.png", "[01] one/002.png"] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(&png()).unwrap();
        }
        drop(zip.finish().unwrap());
        let staged = test.root.join("from-provider.cbz");
        std::fs::copy(&original, &staged).unwrap();
        let paths = [staged.to_string_lossy().into_owned()];
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let open = || {
            import_batch(
                &paths,
                &root,
                &config,
                &test.records,
                &cache,
                Some(cache.begin_external_reader_request()),
                |_| {},
            )
            .unwrap()
        };
        for _ in 0..2 {
            let report = open();
            assert_eq!((report.imported, report.skipped), (0, 1));
            let target = report.reader_target.unwrap();
            assert_eq!((target.comic_id, target.chapter_ids), (23, vec![101]));
        }
        assert_eq!(
            scan_downloaded_comics(&test.library).unwrap().comics.len(),
            1
        );
        let prepared = prepare_imports(&paths, &test.library, true).unwrap();
        write_cbz(&original, "1.png");
        let report = publish_imports(
            &prepared,
            &root,
            &config,
            &test.records,
            &cache,
            None,
            |_| {},
        )
        .unwrap();
        assert!(!report.errors.is_empty() && report.comic_ids.is_empty());
    }

    #[test]
    fn external_open_keeps_the_copied_archive_metadata_chapters_and_pages() {
        let test = TestLibrary::new();
        let source = test.root.join("collected.cbz");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&source).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        let embedded = Comic {
            name: "卷名来自包内元数据".into(),
            chapter_infos: ["起章", "后章"]
                .into_iter()
                .zip(1..)
                .map(|(title, order)| crate::types::ChapterInfo {
                    chapter_id: 100 + order,
                    chapter_title: title.into(),
                    order,
                    is_downloaded: None,
                    chapter_download_dir: None,
                })
                .collect(),
            ..Comic::default()
        };
        zip.start_file("元数据.json", options).unwrap();
        serde_json::to_writer(&mut zip, &embedded).unwrap();
        for path in ["[01] one/001.png", "[01] one/002.png", "[02] two/001.png"] {
            zip.start_file(path, options).unwrap();
            zip.write_all(&png()).unwrap();
        }
        drop(zip.finish().unwrap());
        let original = std::fs::read(&source).unwrap();
        let id = content_id(&source);
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let prepared =
            prepare_imports(&[source.to_string_lossy().into_owned()], &root.path, true).unwrap();
        std::fs::remove_file(&source).unwrap();
        let report = publish_imports(
            &prepared,
            &root,
            &config,
            &test.records,
            &cache,
            Some(cache.begin_external_reader_request()),
            |_| {},
        )
        .unwrap();
        assert_eq!(report.comic_ids, [id]);
        let target = report.reader_target.unwrap();
        assert_eq!(target.comic_title, embedded.name);
        assert_eq!(target.chapter_ids, [id - 1, id - 2]);
        let location = cache.external_reader(&target.token).unwrap();
        assert_eq!(
            std::fs::read(location.book.archive_path.as_ref().unwrap()).unwrap(),
            original
        );
        verify_reader_location(&config, &test.records, &location, |comic, _| {
            for ((chapter_id, title), pages) in
                target.chapter_ids.iter().zip(["起章", "后章"]).zip([2, 1])
            {
                let data = chapter_reader_data_from_comic(comic.clone(), *chapter_id).unwrap();
                assert_eq!(data.chapter_title, title);
                assert_eq!(data.total_images, pages);
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn only_the_latest_external_request_can_publish_in_either_completion_order() {
        for newer_finishes_first in [false, true] {
            for newer_succeeds in [false, true] {
                let test = TestLibrary::new();
                let current = test.root.join("current.cbz");
                let older = test.root.join("older.cbz");
                let newer = test.root.join("newer.cbz");
                write_cbz(&current, "001.png");
                write_cbz(&older, "002.png");
                if newer_succeeds {
                    write_cbz(&newer, "003.png");
                }
                let config = test.config(&test.library);
                let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
                let cache = DownloadedLibraryCache::new();
                let complete = |path: &Path, request| {
                    let paths = [path.to_string_lossy().into_owned()];
                    let result = import_batch(
                        &paths,
                        &root,
                        &config,
                        &test.records,
                        &cache,
                        Some(request),
                        |_| {},
                    )
                    .map_err(|error| CommandError::from("导入失败", error));
                    super::super::finish_external_import(&cache, Some(request), result)
                };
                let first = complete(&current, cache.begin_external_reader_request()).unwrap();
                let first_token = first.reader_target.unwrap().token;
                let old_request = cache.begin_external_reader_request();
                assert!(cache.is_latest_external_reader_request(old_request));
                let mut late_location = cache.external_reader(&first_token).unwrap();
                late_location.token = "verified-before-next-request".into();
                let new_request = cache.begin_external_reader_request();

                let (old_result, new_result) = if newer_finishes_first {
                    let latest = complete(&newer, new_request);
                    (complete(&older, old_request), latest)
                } else {
                    let previous = complete(&older, old_request);
                    assert!(cache.external_reader(&first_token).is_some());
                    (previous, complete(&newer, new_request))
                };
                // 接单可以发生在旧请求检查代次之后、发布阅读位置之前。
                assert!(!cache.publish_external_reader(old_request, late_location));
                assert_eq!(
                    old_result.err().unwrap().kind,
                    crate::errors::CommandErrorKind::Cancelled
                );
                if newer_succeeds {
                    let target = new_result.unwrap().reader_target.unwrap();
                    assert_eq!(
                        cache.external_reader(&target.token).unwrap().book.comic_id,
                        content_id(&newer)
                    );
                    assert!(cache.external_reader(&first_token).is_none());
                } else {
                    assert!(new_result.is_err());
                    assert!(cache.external_reader(&first_token).is_some());
                }
            }
        }
    }

    #[test]
    fn late_commit_notifies_the_library_when_the_old_reader_response_is_cancelled() {
        use crate::library_sources::reconcile_committed_imports;

        let test = TestLibrary::new();
        let source = test.root.join("replayed.cbz");
        let next = test.root.join("next.cbz");
        write_cbz(&source, "001.png");
        write_cbz(&next, "002.png");
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let old_request = cache.begin_external_reader_request();
        let original =
            prepare_imports(&[source.to_string_lossy().into_owned()], &root.path, true).unwrap();

        let replay_request = cache.begin_external_reader_request();
        let replay = [(
            source.clone(),
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into()),
        )];
        let failed = publish_imports(
            &replay,
            &root,
            &config,
            &test.records,
            &cache,
            Some(replay_request),
            |_| panic!("失败的重放尚未提交作品"),
        )
        .unwrap();
        assert!(failed.comic_ids.is_empty());
        assert_eq!(failed.errors.len(), 1);

        let next_request = cache.begin_external_reader_request();
        let mut next_revision = 0;
        let active_token = import_batch(
            &[next.to_string_lossy().into_owned()],
            &root,
            &config,
            &test.records,
            &cache,
            Some(next_request),
            |event| next_revision = event.revision,
        )
        .unwrap()
        .reader_target
        .unwrap()
        .token;
        let in_flight = cache.begin_at(&test.library);
        assert_eq!(in_flight.generation, next_revision);
        let mut stale_scan = scan_downloaded_comics(&test.library).unwrap();
        let late_id = content_id(&source);
        assert!(!stale_scan.comics.iter().any(|comic| comic.id == late_id));

        let mut notified = false;
        let result = publish_imports(
            &original,
            &root,
            &config,
            &test.records,
            &cache,
            Some(old_request),
            |event| {
                notified = true;
                assert_eq!(event.root, test.library);
                assert!(event.revision > next_revision);
                assert!(!cache.is_current(&in_flight));
                let ticket = cache.begin_at(&event.root);
                assert_eq!(ticket.generation, event.revision);
                let catalog = LibraryCatalog::load_for_scan(&test.records).unwrap();
                let removed = catalog.removed_ids(&event.root);
                let confirmed = reconcile_committed_imports(
                    &mut stale_scan,
                    &event.root,
                    &removed,
                    &ticket.pending_imports,
                );
                assert!(stale_scan.comics.iter().any(|comic| comic.id == late_id));
                let visible: Vec<_> = stale_scan.comics.iter().collect();
                assert!(cache.publish_scan(&ticket, &visible, Vec::new(), None, &confirmed));
            },
        )
        .map_err(|error| CommandError::from("导入失败", error));
        assert!(notified);
        let result = super::super::finish_external_import(&cache, Some(old_request), result);
        assert_eq!(
            result.err().unwrap().kind,
            crate::errors::CommandErrorKind::Cancelled
        );
        assert!(cache.external_reader(&active_token).is_some());
        assert!(cache.comic(&test.library, late_id).is_some());
        assert!(cache
            .begin_at(&test.root.join("library-b"))
            .pending_imports
            .is_empty());
    }

    #[test]
    fn late_scan_keeps_the_exact_import_path_and_normal_file_order_after_confirmation() {
        use crate::library_sources::reconcile_committed_imports;
        use std::time::{Duration, SystemTime};

        let test = TestLibrary::new();
        let old = test.root.join("old.cbz");
        let latest = test.root.join("latest.cbz");
        let middle = test.root.join("middle.cbz");
        let tied = test.root.join("tied.cbz");
        for (path, page) in [
            (&old, "001.png"),
            (&latest, "002.png"),
            (&middle, "003.png"),
            (&tied, "004.png"),
        ] {
            write_cbz(path, page);
        }
        let set_time = |id, seconds: u64| {
            let path = test
                .comic(id)
                .comic_download_dir
                .unwrap()
                .join("元数据.json");
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds))
                .unwrap();
        };
        let old_id = content_id(&old);
        let latest_id = content_id(&latest);
        test.import(&[&old, &latest]);
        set_time(old_id, 1);
        set_time(latest_id, 3);
        // 模拟后发票据枚举到的仍是提交前的目录视图。
        let mut earlier_enumeration = scan_downloaded_comics(&test.library).unwrap();

        let paths = [&middle, &tied, &middle].map(|path| path.to_string_lossy().into_owned());
        let middle_id = content_id(&middle);
        let tied_id = content_id(&tied);
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let report =
            import_batch(&paths, &root, &config, &test.records, &cache, None, |_| {}).unwrap();
        assert_eq!((report.imported, report.skipped), (2, 1));
        set_time(middle_id, 2);
        set_time(tied_id, 3);

        let incomplete = cache.begin_at(&test.library);
        let complete = cache.begin_at(&test.library);
        let late = cache.begin_at(&test.library);
        let known_archive = late
            .pending_imports
            .iter()
            .find(|book| book.comic_id == middle_id)
            .unwrap()
            .archive_path
            .as_ref()
            .unwrap();
        assert_eq!(
            std::fs::read(known_archive).unwrap(),
            std::fs::read(&middle).unwrap()
        );

        let mut authoritative = scan_downloaded_comics(&test.library).unwrap();
        let removed = HashSet::new();
        let confirmed = reconcile_committed_imports(
            &mut authoritative,
            &test.library,
            &removed,
            &complete.pending_imports,
        );
        assert_eq!(confirmed.len(), 2);
        let visible: Vec<_> = authoritative.comics.iter().collect();
        assert!(cache.publish_scan(
            &incomplete,
            &visible,
            Vec::new(),
            Some("暂时不可读".into()),
            &confirmed
        ));
        assert_eq!(cache.begin_at(&test.library).pending_imports.len(), 2);
        assert!(cache.publish_scan(&complete, &visible, Vec::new(), None, &confirmed));
        assert!(cache.begin_at(&test.library).pending_imports.is_empty());

        let confirmed = reconcile_committed_imports(
            &mut earlier_enumeration,
            &test.library,
            &removed,
            &late.pending_imports,
        );
        assert!(confirmed.is_empty());
        let ids = |scan: &crate::library_sources::LibraryScan| {
            scan.comics.iter().map(|comic| comic.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(&earlier_enumeration), ids(&authoritative));
        assert_eq!(ids(&earlier_enumeration)[2], middle_id);
        assert_eq!(ids(&earlier_enumeration).last(), Some(&old_id));
        let visible: Vec<_> = earlier_enumeration.comics.iter().collect();
        assert!(cache.publish_scan(&late, &visible, Vec::new(), None, &[]));
        assert!(cache.comic(&test.library, middle_id).is_some());
        assert!(cache.comic(&test.library, tied_id).is_some());
    }

    #[test]
    fn batch_summary_and_stale_scan_reconcile_only_verified_commits() {
        use crate::library_sources::{reconcile_committed_imports, LibraryScan};

        let test = TestLibrary::new();
        let first = test.root.join("first.cbz");
        let second = test.root.join("second.cbz");
        write_cbz(&first, "001.png");
        write_cbz(&second, "002.png");
        let ids = [content_id(&first), content_id(&second)];
        let paths = [first, second].map(|source| source.to_string_lossy().into_owned());
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        let report =
            import_batch(&paths, &root, &config, &test.records, &cache, None, |_| {}).unwrap();
        assert_eq!((report.imported, report.skipped), (2, 0));
        assert_eq!(report.comic_ids, ids);
        assert!(serde_json::to_value(report)
            .unwrap()
            .get("readerTarget")
            .is_none());
        let mut scan = LibraryScan::default();
        let removed = HashSet::new();
        let ticket = cache.begin_at(&test.library);
        assert!(reconcile_committed_imports(
            &mut scan,
            &test.library,
            &removed,
            &ticket.pending_imports
        )
        .is_empty());
        assert_eq!(
            scan.comics
                .iter()
                .map(|comic| comic.id)
                .collect::<HashSet<_>>(),
            ids.into_iter().collect()
        );

        let authoritative = scan_downloaded_comics(&test.library).unwrap();
        let mut scan = authoritative;
        let ticket = cache.begin_at(&test.library);
        let confirmed = reconcile_committed_imports(
            &mut scan,
            &test.library,
            &removed,
            &ticket.pending_imports,
        );
        assert_eq!(confirmed.len(), 2);
        let visible: Vec<_> = scan.comics.iter().collect();
        assert!(cache.publish_scan(&ticket, &visible, Vec::new(), None, &confirmed));
        assert!(cache.begin_at(&test.library).pending_imports.is_empty());

        import_batch(&paths, &root, &config, &test.records, &cache, None, |_| {}).unwrap();
        test.remove_record(ids[0]);
        let removed = LibraryCatalog::load_for_scan(&test.records)
            .unwrap()
            .removed_ids(&test.library);
        std::fs::remove_dir_all(test.comic(ids[1]).comic_download_dir.unwrap()).unwrap();
        scan.comics.clear();
        let confirmed = reconcile_committed_imports(
            &mut scan,
            &test.library,
            &removed,
            &cache.begin_at(&test.library).pending_imports,
        );
        assert_eq!(confirmed.len(), 2);
        assert!(scan.comics.is_empty());
    }

    #[test]
    fn marker_cleanup_failure_keeps_the_book_pending_without_success_or_event() {
        let test = TestLibrary::new();
        let source = test.root.join("locked-marker.cbz");
        write_cbz(&source, "001.png");
        let id = content_id(&source);
        std::fs::create_dir(&test.library).unwrap();
        test.remove_record(id);
        let paths = [source.to_string_lossy().into_owned()];
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let cache = DownloadedLibraryCache::new();
        source::force_marker_cleanup_failure(Some(id));
        let report = import_batch(
            &paths,
            &root,
            &config,
            &test.records,
            &cache,
            Some(cache.begin_external_reader_request()),
            |_| panic!("未清除标记的导入不得发事件"),
        )
        .unwrap();
        source::force_marker_cleanup_failure(None);
        assert_eq!((report.imported, report.skipped), (0, 0));
        assert!(report.comic_ids.is_empty() && report.reader_target.is_none());
        assert!(report.errors[0].contains("导入标记无法清除"));
        assert!(cache.begin_at(&test.library).pending_imports.is_empty());
        assert!(LibraryCatalog::load_for_scan(&test.records)
            .unwrap()
            .removed_ids(&test.library)
            .contains(&id));
        let book = test.library.join("本地导入").join(format!("local-{}", -id));
        assert!(book.join("元数据.json").is_file());
        assert!(crate::comic_scanner::pending_import_journal(&book)
            .unwrap()
            .is_some());
        assert!(scan_downloaded_comics(&test.library)
            .unwrap()
            .comics
            .is_empty());

        let mut notified = false;
        let report = import_batch(
            &paths,
            &root,
            &config,
            &test.records,
            &cache,
            Some(cache.begin_external_reader_request()),
            |_| notified = true,
        )
        .unwrap();
        assert!(notified);
        assert!(report.errors.is_empty());
        assert_eq!(report.comic_ids, [id]);
        assert_eq!(report.reader_target.unwrap().comic_id, id);
        assert!(!LibraryCatalog::load_for_scan(&test.records)
            .unwrap()
            .removed_ids(&test.library)
            .contains(&id));
        assert!(crate::comic_scanner::pending_import_journal(&book)
            .unwrap()
            .is_none());
        assert_eq!(num_pages(test.comic(id)), 1);
    }

    #[test]
    fn unavailable_startup_root_keeps_pending_import_hidden_until_same_root_retry() {
        let test = TestLibrary::new();
        let source = test.root.join("startup-pending.cbz");
        write_cbz(&source, "001.png");
        let id = content_id(&source);
        source::force_marker_cleanup_failure(Some(id));
        let report = test.import(&[&source]);
        source::force_marker_cleanup_failure(None);
        assert!(report.comic_ids.is_empty());
        let imports = test.library.join("本地导入");
        let book = imports.join(format!("local-{}", -id));
        let canonical_book = book.canonicalize().unwrap();
        let staged = std::fs::read_dir(&imports)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".import-")
            })
            .unwrap();
        let files: Vec<_> = std::fs::read_dir(&book)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), std::fs::read(entry.path()).unwrap())
            })
            .collect();

        // 独立测试根用暂时不存在模拟权限或挂载未就绪，保留应用私有日志。
        std::fs::remove_dir_all(&test.library).unwrap();
        crate::comic_scanner::set_pending_import_journal(&canonical_book, None);
        let error = recover_interrupted_imports(&test.library, &test.records).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );

        let other_root = test.root.join("other-library");
        assert_eq!(test.import_to(&other_root, &[&source]).comic_ids, [id]);
        assert_eq!(
            scan_downloaded_comics(&other_root).unwrap().comics[0].id,
            id
        );
        std::fs::create_dir_all(&book).unwrap();
        std::fs::create_dir(&staged).unwrap();
        for (name, bytes) in files {
            std::fs::write(book.join(name), bytes).unwrap();
        }
        assert_eq!(
            num_pages(Comic::from_metadata(&book.join("元数据.json")).unwrap()),
            1
        );
        assert!(scan_downloaded_comics(&test.library)
            .unwrap()
            .comics
            .is_empty());

        // 无需再次执行启动恢复，同根显式重试完成原事务后才可见。
        let report = test.import(&[&source]);
        assert!(report.errors.is_empty());
        assert_eq!(report.comic_ids, [id]);
        assert_eq!(num_pages(test.comic(id)), 1);
    }

    #[test]
    fn copy_import_returns_readable_id_after_single_pass_hash() {
        let test = TestLibrary::new();
        let source = test.root.join("漫画 [JM123-456].cbz");
        write_cbz(&source, "0001.png");
        let id = content_id(&source);
        let report = test.import(&[&source]);

        assert_eq!((report.imported, report.skipped), (1, 0));
        assert!(report.errors.is_empty());
        assert_eq!(report.comic_ids, [id]);
        assert_eq!(
            serde_json::to_value(report).unwrap()["comicIds"],
            serde_json::json!([id])
        );
        let comic = test.comic(id);
        let stored = comic.chapter_infos[0]
            .chapter_download_dir
            .as_ref()
            .unwrap();
        assert!(stored
            .canonicalize()
            .unwrap()
            .starts_with(test.library.canonicalize().unwrap()));
        assert_eq!(
            std::fs::read(stored).unwrap(),
            std::fs::read(source).unwrap()
        );
        assert_eq!(num_pages(comic), 1);
    }

    #[test]
    fn import_does_not_commit_if_a_published_child_cannot_be_read() {
        for missing in ["元数据.json", "第1话 fresh.cbz"] {
            let test = TestLibrary::new();
            let source = test.root.join("fresh.cbz");
            let old = test.root.join("old.cbz");
            write_cbz(&source, "001.png");
            write_cbz(&old, "002.png");
            let old_id = test.import(&[&old]).comic_ids[0];
            let records_before = std::fs::read(&test.records).unwrap();
            let expected_id = content_id(&source);
            let config = test.config(&test.library);
            let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
            let cache = DownloadedLibraryCache::new();
            let prepared =
                prepare_imports(&[source.to_string_lossy().into_owned()], &root.path, true)
                    .unwrap();
            let staged_dir = std::fs::read_dir(test.library.join("本地导入"))
                .unwrap()
                .map(|entry| entry.unwrap())
                .find(|entry| entry.file_name().to_string_lossy().starts_with(".import-"))
                .unwrap()
                .path();
            assert!(staged_dir.join(missing).is_file());
            assert_eq!(
                scan_downloaded_comics(&test.library).unwrap().comics.len(),
                1
            );
            // 模拟目录改名成功，但最终文件无法打开。必须在 catalog 和事件之前读回。
            std::fs::remove_file(staged_dir.join(missing)).unwrap();
            let request = cache.begin_external_reader_request();
            let report = publish_imports(
                &prepared,
                &root,
                &config,
                &test.records,
                &cache,
                Some(request),
                |_| panic!("无法读回的导入不能发送提交事件"),
            )
            .unwrap();
            assert_eq!((report.imported, report.skipped), (0, 0));
            assert!(report.comic_ids.is_empty() && report.reader_target.is_none());
            assert_eq!(report.errors.len(), 1);
            assert!(report.errors[0].contains(missing));
            assert_eq!(std::fs::read(&test.records).unwrap(), records_before);
            assert!(cache.begin_at(&test.library).pending_imports.is_empty());
            assert!(!test
                .library
                .join("本地导入")
                .join(format!("local-{}", -expected_id))
                .exists());
            assert!(staged_dir.is_dir());
            drop(prepared);
            assert!(!staged_dir.exists());
            assert_eq!(num_pages(test.comic(old_id)), 1);
        }
    }

    #[test]
    fn copy_import_reports_duplicate_and_restored_ids_once() {
        let test = TestLibrary::new();
        let source = test.root.join("book.cbz");
        let duplicate = test.root.join("renamed.cbz");
        write_cbz(&source, "1.png");
        std::fs::copy(&source, &duplicate).unwrap();
        let id = test.import(&[&source]).comic_ids[0];
        let stored = test.comic(id).chapter_infos[0]
            .chapter_download_dir
            .clone()
            .unwrap();

        let report = test.import(&[&duplicate, &stored]);
        assert_eq!((report.imported, report.skipped), (0, 2));
        assert!(report.errors.is_empty());
        assert_eq!(report.comic_ids, [id]);

        test.remove_record(id);
        let report = test.import(&[&stored, &source]);
        assert_eq!((report.imported, report.skipped), (1, 1));
        assert!(report.errors.is_empty());
        assert_eq!(report.comic_ids, [id]);
        assert!(!LibraryCatalog::load(&test.records)
            .unwrap()
            .removed_ids(&test.library)
            .contains(&id));
        assert_eq!(num_pages(test.comic(id)), 1);
    }

    #[test]
    fn copy_import_rejects_corrupt_unsafe_and_hidden_only_archives() {
        let test = TestLibrary::new();
        let corrupt = test.root.join("corrupt.cbz");
        let unsafe_archive = test.root.join("unsafe.cbz");
        let hidden = test.root.join("hidden.cbz");
        std::fs::write(&corrupt, b"not an archive").unwrap();
        write_cbz(&unsafe_archive, "../0001.png");
        write_cbz(&hidden, "_cover.png");

        let report = test.import(&[&corrupt, &unsafe_archive, &hidden]);
        assert_eq!((report.imported, report.skipped), (0, 0));
        assert_eq!(report.errors.len(), 3);
        assert!(report.errors[0].contains("corrupt.cbz"));
        assert!(report.errors[1].contains("压缩包包含不安全的文件路径"));
        assert!(report.errors[2].contains("压缩包没有漫画图片"));
        assert!(report.comic_ids.is_empty());
        assert_eq!(
            std::fs::read_dir(test.library.join("本地导入"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn copy_import_keeps_successes_in_natural_order_in_a_mixed_batch() {
        let test = TestLibrary::new();
        let source = test.root.join("folder");
        let nested = source.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let book_2 = nested.join("book2.CBZ");
        let book_10 = nested.join("book10.cbz");
        write_cbz(&book_2, "02.png");
        write_cbz(&book_10, "10.png");
        std::fs::write(nested.join("book3.cbz"), b"not an archive").unwrap();
        let existing = test.root.join("existing.cbz");
        write_cbz(&existing, "01.png");
        let existing_id = test.import(&[&existing]).comic_ids[0];

        let report = test.import(&[&existing, &source, &book_2]);
        assert_eq!((report.imported, report.skipped), (2, 2));
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("book3.cbz"));
        assert_eq!(
            report.comic_ids,
            [existing_id, content_id(&book_2), content_id(&book_10)]
        );
        for id in report.comic_ids {
            assert_eq!(num_pages(test.comic(id)), 1);
        }
    }

    #[test]
    fn copy_import_does_not_restore_a_damaged_library_copy() {
        let test = TestLibrary::new();
        let source = test.root.join("book.cbz");
        write_cbz(&source, "1.png");
        let id = test.import(&[&source]).comic_ids[0];
        let stored = test.comic(id).chapter_infos[0]
            .chapter_download_dir
            .clone()
            .unwrap();
        test.remove_record(id);
        std::fs::write(&stored, b"damaged copy").unwrap();

        let report = test.import(&[&source, &stored]);
        assert_eq!((report.imported, report.skipped), (0, 0));
        assert_eq!(report.errors.len(), 2);
        assert!(report.comic_ids.is_empty());
        assert!(LibraryCatalog::load(&test.records)
            .unwrap()
            .removed_ids(&test.library)
            .contains(&id));
    }

    #[test]
    fn two_image_chapters_publish_only_after_all_pages_are_readable() {
        let test = TestLibrary::new();
        let source = test.root.join("Pages");
        for name in ["Set1", "Set2"] {
            let chapter = source.join(name);
            std::fs::create_dir_all(&chapter).unwrap();
            for page in 1..=2 {
                std::fs::write(chapter.join(format!("{page}.png")), png()).unwrap();
            }
        }
        let config = test.config(&test.library);
        let root = ImportRoot::accept(&config, Some(&test.library)).unwrap();
        let prepared =
            prepare_imports(&[source.to_string_lossy().into_owned()], &root.path, true).unwrap();
        let ImportOutcome::Staged(staged) = prepared[0].1.as_ref().unwrap() else {
            panic!("图片目录未准备发布");
        };
        let cache = DownloadedLibraryCache::new();
        let earlier = cache.begin_at(&test.library);
        let target = staged.book_path();
        let private_dir = test.records.parent().unwrap();
        let _config = write_guard();
        let _catalog = CATALOG_LOCK.lock();
        cache.invalidate();
        let unpublished = staged.publish(private_dir, false).unwrap().unwrap();
        assert!(target.join("第1话 Set1/0001.png").is_file());
        assert!(target.join("第2话 Set2/0002.png").is_file());
        assert!(!target.join("元数据.json").exists());
        assert!(scan_downloaded_comics(&test.library)
            .unwrap()
            .comics
            .is_empty());
        let catalog = LibraryCatalog::load(&test.records).unwrap();
        finalize_publications(&test.records, &catalog, &catalog, &mut [unpublished]).unwrap();
        let id = staged.id();
        let location = CommittedBookLocation {
            comic_id: id,
            book_path: target,
            archive_path: None,
        };
        cache.record_committed_imports(&test.library, vec![location.clone()]);
        assert!(!cache.is_current(&earlier));
        let book = test.comic(id);
        assert_eq!(book.chapter_infos.len(), 2);
        for chapter in &book.chapter_infos {
            let data = chapter_reader_data_from_comic(book.clone(), chapter.chapter_id).unwrap();
            assert_eq!(data.total_images, 2);
            let dir = chapter.chapter_download_dir.as_ref().unwrap();
            for page in 1..=2 {
                assert_eq!(
                    std::fs::read(dir.join(format!("{page:04}.png"))).unwrap(),
                    png()
                );
            }
        }
        assert_eq!(
            read_committed_book(&test.library, &location)
                .unwrap()
                .1
                .len(),
            2
        );
    }

    #[test]
    fn folder_import_keeps_top_level_pages_nested_chapters_and_separate_archives() {
        let test = TestLibrary::new();
        let source = test.root.join("book");
        for name in ["chapter2", "chapter10"] {
            let chapter = source.join(name);
            std::fs::create_dir_all(&chapter).unwrap();
            std::fs::write(chapter.join("1.png"), png()).unwrap();
        }
        std::fs::write(source.join("cover.png"), png()).unwrap();
        // 模拟旧版本保存的仅含封面的同源作品；它的编号曾包含所有章节文件。
        let mut old_digest = md5::Context::new();
        for relative in [
            Path::new("chapter10").join("1.png"),
            Path::new("chapter2").join("1.png"),
            PathBuf::from("cover.png"),
        ] {
            old_digest.consume(relative.to_string_lossy().as_bytes());
            old_digest.consume(png());
        }
        let hex = format!("{:x}", old_digest.finalize());
        let old_id = -i64::from_str_radix(&hex[..13], 16).unwrap().max(1);
        let old_dir = test
            .library
            .join("本地导入")
            .join(format!("local-{}", -old_id));
        let old_chapter = crate::types::ChapterInfo {
            chapter_id: old_id - 1,
            chapter_title: "第1话 book".into(),
            order: 1,
            is_downloaded: None,
            chapter_download_dir: None,
        };
        std::fs::create_dir_all(old_dir.join(&old_chapter.chapter_title)).unwrap();
        std::fs::write(
            old_dir.join(&old_chapter.chapter_title).join("0001.png"),
            png(),
        )
        .unwrap();
        let old_book = Comic {
            id: old_id,
            name: "book".into(),
            chapter_infos: vec![old_chapter],
            ..Comic::default()
        };
        std::fs::write(
            old_dir.join("元数据.json"),
            serde_json::to_vec(&old_book).unwrap(),
        )
        .unwrap();
        let archive = source.join("other.cbz");
        write_cbz(&archive, "archive-page.png");
        let report = test.import(&[&source]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.imported, 2);
        let book = test.comic(report.comic_ids[0]);
        assert_ne!(book.id, old_id);
        assert_eq!(num_pages(test.comic(old_id)), 1);
        let chapters: Vec<_> = book
            .chapter_infos
            .iter()
            .map(|chapter| chapter.chapter_title.as_str())
            .collect();
        assert_eq!(
            chapters,
            ["第1话 book", "第2话 chapter2", "第3话 chapter10"]
        );
        for chapter in &book.chapter_infos {
            assert_eq!(
                chapter_reader_data_from_comic(book.clone(), chapter.chapter_id)
                    .unwrap()
                    .total_images,
                1
            );
        }
        assert_eq!(report.comic_ids[1], content_id(&archive));
        let again = test.import(&[&source]);
        assert_eq!((again.imported, again.skipped), (0, 2));
        assert_eq!(again.comic_ids, report.comic_ids);
        let path = book
            .comic_download_dir
            .as_ref()
            .unwrap()
            .canonicalize()
            .unwrap();
        let catalog = LibraryCatalog::load(&test.records).unwrap();
        let verify =
            || super::super::verify_delete_ownership(&test.library, &book, &catalog, &path, &path);
        verify().unwrap();
        std::fs::write(path.join("user-notes.txt"), b"keep me").unwrap();
        assert!(verify().is_err());
        std::fs::remove_file(path.join("user-notes.txt")).unwrap();
        let page = path.join("第2话 chapter2/0001.png");
        std::fs::write(&page, b"replacement page").unwrap();
        assert!(verify().is_err());
        std::fs::write(page, png()).unwrap();
        let config = test.config(&test.library);
        let tasks = RwLock::default();
        let finalize = crate::archive_finalize::ArchiveFinalizeState::default();
        let removal = finalize
            .try_lock_comic_for_removal(&tasks, &config, &test.library, book.id)
            .unwrap();
        let intents =
            crate::archive_intents::ArchiveIntentStore::load(test.root.join("intents.json"))
                .unwrap();
        super::super::commit_comic_removal(
            &removal,
            &test.records,
            Some(&book),
            &DownloadedLibraryCache::new(),
            &intents,
        )
        .unwrap();
        assert!(!path.exists());
        assert!(old_dir.join("元数据.json").is_file());
        assert!(source.join("chapter2/1.png").is_file());
        assert_eq!(num_pages(test.comic(content_id(&archive))), 1);
    }

    #[test]
    fn nested_images_are_readable_in_natural_order_and_reimport_is_idempotent() {
        let test = TestLibrary::new();
        let source = test.root.join("collection");
        for name in ["Book/Ch10", "Book/Ch2", "Volume/Ch2"] {
            let chapter = source.join(name);
            std::fs::create_dir_all(&chapter).unwrap();
            std::fs::write(chapter.join("page.png"), png()).unwrap();
        }
        std::fs::write(source.join("cover.png"), png()).unwrap();
        std::fs::write(source.join("Book/Ch2/page2.png"), png()).unwrap();
        let archive = source.join("Book/other.cbz");
        write_cbz(&archive, "standalone.png");
        let first = test.import(&[&source]);
        assert!(first.errors.is_empty(), "{:?}", first.errors);
        assert_eq!((first.imported, first.skipped), (2, 0));
        let book = test.comic(first.comic_ids[0]);
        let chapters: Vec<_> = book
            .chapter_infos
            .iter()
            .map(|chapter| {
                let pages = chapter_reader_data_from_comic(book.clone(), chapter.chapter_id)
                    .unwrap()
                    .total_images;
                (chapter.chapter_title.as_str(), pages)
            })
            .collect();
        assert_eq!(
            chapters,
            [
                ("第1话 collection", 1),
                ("第2话 Book · Ch2", 2),
                ("第3话 Book · Ch10", 1),
                ("第4话 Volume · Ch2", 1),
            ]
        );
        assert_eq!(num_pages(test.comic(content_id(&archive))), 1);
        let repeat = test.import(&[&source]);
        assert!(repeat.errors.is_empty(), "{:?}", repeat.errors);
        assert_eq!((repeat.imported, repeat.skipped), (0, 2));
        assert_eq!(repeat.comic_ids, first.comic_ids);
    }

    #[test]
    fn rejects_empty_text_and_truncated_pages_before_publication() {
        let test = TestLibrary::new();
        let empty = test.root.join("empty.cbz");
        let text = test.root.join("text.cbz");
        let truncated = test.root.join("truncated.cbz");
        let valid = test.root.join("valid.cbz");
        let partial = png();
        for (path, bytes) in [
            (&empty, &b""[..]),
            (&text, &b"not an image"[..]),
            (&truncated, &partial[..partial.len() - 16]),
        ] {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("001.png", options).unwrap();
            zip.write_all(&png()).unwrap();
            zip.start_file("002.png", options).unwrap();
            zip.write_all(bytes).unwrap();
            zip.finish().unwrap();
        }
        write_cbz(&valid, "page.png");
        let images = test.root.join("loose");
        std::fs::create_dir(&images).unwrap();
        std::fs::write(images.join("002.png"), b"").unwrap();
        for expected in [(1, 0), (0, 1)] {
            let report = test.import(&[&empty, &text, &truncated, &images, &valid]);
            assert_eq!(
                (report.imported, report.skipped),
                expected,
                "{:?}",
                report.errors
            );
            assert_eq!(report.errors.len(), 4);
            assert!(
                report
                    .errors
                    .iter()
                    .all(|message| message.contains("002.png")),
                "{:?}",
                report.errors
            );
            assert_eq!(report.comic_ids, [content_id(&valid)]);
            assert_eq!(num_pages(test.comic(report.comic_ids[0])), 1);
            assert_eq!(
                std::fs::read_dir(test.library.join("本地导入"))
                    .unwrap()
                    .count(),
                1
            );
        }
    }

    #[test]
    fn copy_import_supports_plain_image_folders() {
        let test = TestLibrary::new();
        let source = test.root.join("images");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("page2.png"), png()).unwrap();
        std::fs::write(source.join("page10.png"), png()).unwrap();

        let report = test.import(&[&source, &source]);
        assert_eq!((report.imported, report.skipped), (1, 1));
        assert!(report.errors.is_empty());
        assert_eq!(report.comic_ids.len(), 1);
        let id = report.comic_ids[0];
        let comic = test.comic(id);
        assert!(comic.local_cover_data.is_some());
        assert_eq!(num_pages(comic), 2);
        assert!(source.join("page2.png").exists());

        std::fs::write(source.join("page11.png"), png()).unwrap();
        let updated = test.import(&[&source]);
        assert_eq!((updated.imported, updated.skipped), (1, 0));
        assert_ne!(updated.comic_ids, [id]);
    }

    #[test]
    fn import_accepts_dot_prefixed_root_folders_and_unmanaged_cbz_inside_library() {
        let test = TestLibrary::new();
        let hidden_root = test.root.join(".manga");
        std::fs::create_dir_all(&hidden_root).unwrap();
        let cbz_in_hidden = hidden_root.join("Vol.01.5.cbz");
        write_cbz(&cbz_in_hidden, "001.png");

        let report = test.import(&[&hidden_root]);
        assert_eq!((report.imported, report.skipped), (1, 0));
        assert!(report.errors.is_empty());

        // 用户直接放在书库目录下的无元数据纯图片 CBZ 导入时原位登记入库，不静默丢弃也不重复复制
        let in_library_plain = test.library.join("plain_third_party.cbz");
        write_cbz(&in_library_plain, "002.png");
        let report_in_lib = test.import(&[&in_library_plain]);
        assert_eq!((report_in_lib.imported, report_in_lib.skipped), (1, 0));
        assert!(report_in_lib.errors.is_empty());
        assert_eq!(report_in_lib.comic_ids.len(), 1);
    }
}

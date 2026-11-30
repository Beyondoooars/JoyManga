use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use parking_lot::RwLock;

use crate::commands::library_commands::scan_downloaded_comics;
use crate::config::Config;
use crate::config_updates::{write_guard, ConfigWriteGuard};
use crate::extensions::PathIsCbz;
use crate::library_catalog::{DownloadedLibraryCache, LibraryCatalog, CATALOG_LOCK};
use crate::utils;

use super::ImportReport;

mod source;

const MAX_PAGES: usize = 10_000;

enum ImportOutcome {
    Staged(source::StagedImport),
    Existing { id: i64, path: PathBuf },
    RegisterPath(PathBuf),
    Skipped,
}

pub(super) struct ImportRoot {
    path: PathBuf,
    generation: u64,
}

impl ImportRoot {
    pub(super) fn accept(config: &RwLock<Config>, expected: Option<&Path>) -> anyhow::Result<Self> {
        let guard = write_guard();
        let path = config.read().download_dir.clone();
        ensure!(
            expected.is_none_or(|expected| expected == path),
            "书库位置已变化，请重新选择文件"
        );
        Ok(Self {
            path,
            generation: guard.library_root_generation(),
        })
    }

    fn verify(&self, config: &RwLock<Config>, guard: &ConfigWriteGuard) -> anyhow::Result<()> {
        ensure!(
            self.generation == guard.library_root_generation()
                && config.read().download_dir == self.path,
            "书库位置已变化，请重新选择文件"
        );
        Ok(())
    }
}

type PreparedImport = (PathBuf, anyhow::Result<ImportOutcome>);

pub(super) fn import_batch(
    paths: &[String],
    root: &ImportRoot,
    config: &RwLock<Config>,
    records_path: &Path,
    cache: &DownloadedLibraryCache,
) -> anyhow::Result<ImportReport> {
    root.verify(config, &write_guard())?;
    let prepared = prepare_imports(paths, &root.path, true)?;
    // prepared 在提交锁外创建并销毁；取消时只回收该批次的隐藏暂存目录。
    commit_imports(root, config, records_path, cache, &prepared)
}

fn commit_imports(
    root: &ImportRoot,
    config: &RwLock<Config>,
    records_path: &Path,
    cache: &DownloadedLibraryCache,
    prepared: &[PreparedImport],
) -> anyhow::Result<ImportReport> {
    // 配置保存/恢复与正式发布同序；CATALOG_LOCK 同时隔离导入、删除和记录写入。
    let config_guard = write_guard();
    root.verify(config, &config_guard)?;
    let _catalog_guard = CATALOG_LOCK.lock();
    let mut catalog = LibraryCatalog::load(records_path).context("读取书库记录失败")?;
    let mut report = ImportReport::default();
    let mut seen_ids = HashSet::new();
    let mut published = Vec::new();
    // 隔离已开始的扫描，并在文件和记录同时提交后开放新一代缓存。
    cache.invalidate();
    for (path, outcome) in prepared {
        let result = match outcome {
            Ok(ImportOutcome::Staged(staged)) => staged.publish().map(|target| {
                let added = target.is_some();
                if let Some(target) = target {
                    published.push((target, staged.staging_path()));
                }
                let restored = catalog.restore(&root.path, staged.id());
                (added || restored, Some(staged.id()))
            }),
            Ok(ImportOutcome::Existing { id, path }) => path
                .try_exists()
                .context("检查已入库文件失败")
                .and_then(|exists| {
                    ensure!(exists, "已入库文件已移除，请重新导入");
                    Ok((catalog.restore(&root.path, *id), Some(*id)))
                }),
            Ok(ImportOutcome::RegisterPath(canonical)) => catalog
                .register(&root.path, canonical)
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
        if imported {
            report.imported += 1;
        } else {
            report.skipped += 1;
        }
        if let Some(id) = id.filter(|&id| seen_ids.insert(id)) {
            report.comic_ids.push(id);
        }
    }
    let result = match catalog.save(records_path).context("保存导入记录失败") {
        Ok(()) => Ok(report),
        Err(mut error) => {
            for (target, staging) in published.into_iter().rev() {
                if let Err(rollback) = std::fs::rename(&target, staging) {
                    error = error.context(format!(
                        "回退导入目录 {} 失败：{rollback}",
                        target.display()
                    ));
                }
            }
            Err(error)
        }
    };
    cache.invalidate();
    result
}

fn prepare_imports(
    paths: &[String],
    download_dir: &Path,
    copy_files: bool,
) -> anyhow::Result<Vec<PreparedImport>> {
    let known_paths = known_cbz_paths(download_dir)?;
    let root = download_dir.canonicalize().ok();
    let mut prepared = Vec::new();
    for path in paths {
        let path = Path::new(path);
        let files = if path.is_dir() {
            find_cbz_files(path)
        } else {
            Ok(vec![path.to_path_buf()])
        };
        match files {
            Ok(files) if files.is_empty() => {
                let result = source::stage_image_folder(path, download_dir);
                prepared.push((path.to_path_buf(), result));
            }
            Ok(files) => {
                for file in files {
                    let result = prepare_cbz(
                        &file,
                        download_dir,
                        root.as_deref(),
                        &known_paths,
                        copy_files,
                    );
                    prepared.push((file, result));
                }
            }
            Err(error) => prepared.push((path.to_path_buf(), Err(error))),
        }
    }
    Ok(prepared)
}

fn known_cbz_paths(download_dir: &Path) -> std::io::Result<HashMap<PathBuf, i64>> {
    let scan = match scan_downloaded_comics(download_dir) {
        Ok(scan) => scan,
        // 首次导入时目标根目录可由导入流程创建。
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error),
    };
    let mut paths = HashMap::new();
    for comic in scan.comics {
        for path in comic
            .chapter_infos
            .iter()
            .filter_map(|chapter| chapter.chapter_download_dir.as_ref())
            .filter(|path| path.is_cbz())
        {
            if let Ok(canonical) = path.canonicalize() {
                paths.entry(canonical).or_insert(comic.id);
            }
        }
    }
    Ok(paths)
}

fn prepare_cbz(
    path: &Path,
    download_dir: &Path,
    root: Option<&Path>,
    known_paths: &HashMap<PathBuf, i64>,
    copy_files: bool,
) -> anyhow::Result<ImportOutcome> {
    ensure!(path.is_cbz(), "请选择 CBZ 文件");
    let canonical = path.canonicalize()?;
    if let Some(&id) = known_paths.get(&canonical) {
        source::validate_archive_structure(&canonical)?;
        return Ok(ImportOutcome::Existing {
            id,
            path: canonical,
        });
    }
    if !copy_files {
        source::validate_archive_structure(&canonical)?;
        return Ok(ImportOutcome::RegisterPath(canonical));
    }
    if root.is_some_and(|root| canonical.starts_with(root)) {
        source::validate_archive_structure(&canonical)?;
        return Ok(ImportOutcome::Skipped);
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

fn find_cbz_files(source: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
    {
        let entry = entry.context("读取导入文件夹失败")?;
        if entry.file_type().is_file() && entry.path().is_cbz() {
            ensure!(files.len() < MAX_PAGES, "单次最多导入 10000 个 CBZ 文件");
            files.push(entry.into_path());
        }
    }
    files.sort_by(|a, b| utils::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok(files)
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
                commit_imports(&root, &config, &test.records, &cache, &prepared)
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
}

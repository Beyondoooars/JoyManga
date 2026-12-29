use crate::errors::{CommandError, CommandErrorKind, CommandResult};
use crate::extensions::AppHandleExt;
use crate::library_catalog::{
    catalog_path, DownloadedLibraryCache, LibraryCatalog, LibraryScanTicket, LibraryTagsSnapshot,
    CATALOG_LOCK, LIBRARY_SCAN_ATTEMPTS,
};
#[cfg(test)]
use crate::library_sources::scan_downloaded_comics;
use crate::library_sources::{scan_and_publish, LibraryScan};
use crate::types::Comic;
use anyhow::ensure;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

impl LibraryScan {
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

fn verify_expected_library_root(app: &AppHandle, expected_root: &Path) -> anyhow::Result<PathBuf> {
    let current = app.get_config().read().download_dir.clone();
    ensure!(current == expected_root, "书库目录已变化，请刷新书库后重试");
    Ok(current)
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_library_tags(
    app: AppHandle,
    expected_root: Option<PathBuf>,
) -> CommandResult<LibraryTagsSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = CATALOG_LOCK.lock();
        let root = match expected_root {
            Some(expected) => verify_expected_library_root(&app, &expected)
                .map_err(|err| CommandError::from("读取书库标签失败", err))?,
            None => app.get_config().read().download_dir.clone(),
        };
        let path = catalog_path(&app);
        let catalog = LibraryCatalog::load(&path)
            .map_err(|err| CommandError::from("读取书库标签失败", err))?;
        Ok(catalog.tags_snapshot(&root))
    })
    .await
    .map_err(|err| CommandError::from("读取书库标签任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn create_library_tag(
    app: AppHandle,
    name: String,
    color: String,
    expected_root: PathBuf,
) -> CommandResult<LibraryTagsSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = CATALOG_LOCK.lock();
        let root = verify_expected_library_root(&app, &expected_root)
            .map_err(|err| CommandError::from("创建标签失败", err))?;
        let path = catalog_path(&app);
        let mut catalog =
            LibraryCatalog::load(&path).map_err(|err| CommandError::from("创建标签失败", err))?;
        let snapshot = catalog
            .create_tag(&root, &name, &color)
            .map_err(|err| CommandError::from("创建标签失败", err))?;
        catalog
            .save(&path)
            .map_err(|err| CommandError::from("保存标签失败", err))?;
        Ok(snapshot)
    })
    .await
    .map_err(|err| CommandError::from("创建标签任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn update_library_tag(
    app: AppHandle,
    tag_id: String,
    name: String,
    color: String,
    expected_root: PathBuf,
) -> CommandResult<LibraryTagsSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = CATALOG_LOCK.lock();
        let root = verify_expected_library_root(&app, &expected_root)
            .map_err(|err| CommandError::from("修改标签失败", err))?;
        let path = catalog_path(&app);
        let mut catalog =
            LibraryCatalog::load(&path).map_err(|err| CommandError::from("修改标签失败", err))?;
        let snapshot = catalog
            .update_tag(&root, &tag_id, &name, &color)
            .map_err(|err| CommandError::from("修改标签失败", err))?;
        catalog
            .save(&path)
            .map_err(|err| CommandError::from("保存标签失败", err))?;
        Ok(snapshot)
    })
    .await
    .map_err(|err| CommandError::from("修改标签任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn delete_library_tag(
    app: AppHandle,
    tag_id: String,
    expected_root: PathBuf,
) -> CommandResult<LibraryTagsSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = CATALOG_LOCK.lock();
        let root = verify_expected_library_root(&app, &expected_root)
            .map_err(|err| CommandError::from("删除标签失败", err))?;
        let path = catalog_path(&app);
        let mut catalog =
            LibraryCatalog::load(&path).map_err(|err| CommandError::from("删除标签失败", err))?;
        let snapshot = catalog
            .delete_tag(&root, &tag_id)
            .map_err(|err| CommandError::from("删除标签失败", err))?;
        catalog
            .save(&path)
            .map_err(|err| CommandError::from("保存标签失败", err))?;
        Ok(snapshot)
    })
    .await
    .map_err(|err| CommandError::from("删除标签任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn set_comic_tags(
    app: AppHandle,
    comic_ids: Vec<i64>,
    add_tag_ids: Vec<String>,
    remove_tag_ids: Vec<String>,
    expected_root: PathBuf,
) -> CommandResult<LibraryTagsSnapshot> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = CATALOG_LOCK.lock();
        let root = verify_expected_library_root(&app, &expected_root)
            .map_err(|err| CommandError::from("更新漫画标签失败", err))?;
        let path = catalog_path(&app);
        let mut catalog = LibraryCatalog::load(&path)
            .map_err(|err| CommandError::from("更新漫画标签失败", err))?;
        let snapshot = catalog
            .set_comic_tags(&root, &comic_ids, &add_tag_ids, &remove_tag_ids)
            .map_err(|err| CommandError::from("更新漫画标签失败", err))?;
        catalog
            .save(&path)
            .map_err(|err| CommandError::from("保存漫画标签失败", err))?;
        Ok(snapshot)
    })
    .await
    .map_err(|err| CommandError::from("更新漫画标签任务失败", err))?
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
    fn unmerged_multi_chapter_scan_uses_first_chapter_cover_even_when_later_chapter_is_newer() {
        let root = std::env::temp_dir().join(format!("jm-scan-cover-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();

        let ch1 = ChapterInfo {
            chapter_id: 1001,
            chapter_title: "第1话".into(),
            order: 1,
            is_downloaded: None,
            chapter_download_dir: None,
        };
        let ch2 = ChapterInfo {
            chapter_id: 1002,
            chapter_title: "第2话".into(),
            order: 2,
            is_downloaded: None,
            chapter_download_dir: None,
        };
        let comic = Comic {
            id: 555,
            name: "封面顺序测试".into(),
            chapter_infos: vec![ch1.clone(), ch2.clone()],
            ..Comic::default()
        };

        let make_png = |r: u8, g: u8, b: u8| {
            let mut buf = Vec::new();
            image::RgbImage::from_pixel(16, 16, image::Rgb([r, g, b]))
                .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
                .unwrap();
            buf
        };
        let write_chapter_with_image = |path: &Path, chapter: &ChapterInfo, png_bytes: &[u8]| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            let mut meta = comic.clone();
            meta.sanitized_for_archive();
            zip.start_file("元数据.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(serde_json::to_string(&meta).unwrap().as_bytes())
                .unwrap();
            zip.start_file("chapter.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(
                serde_json::to_string(&serde_json::json!({
                    "comicId": comic.id,
                    "chapterId": chapter.chapter_id,
                }))
                .unwrap()
                .as_bytes(),
            )
            .unwrap();
            zip.start_file("0001.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(png_bytes).unwrap();
            zip.finish().unwrap();
        };

        let p1 = root.join(crate::comic_scanner::storage_cbz_filename(
            &comic.name,
            555,
            1001,
        ));
        let p2 = root.join(crate::comic_scanner::storage_cbz_filename(
            &comic.name,
            555,
            1002,
        ));
        write_chapter_with_image(&p1, &ch1, &make_png(240, 20, 20));
        // 显式把第 2 话文件修改时间推后，模拟后下载完的新章节 mtime 更新
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_chapter_with_image(&p2, &ch2, &make_png(20, 20, 240));

        let expected_ch1_cover = crate::comic_scanner::load_local_cover_data(&p1);
        let ch2_cover = crate::comic_scanner::load_local_cover_data(&p2);
        assert!(expected_ch1_cover.is_some() && expected_ch1_cover != ch2_cover);

        let scanned = scan_downloaded_comics(&root).unwrap().comics;
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].local_cover_data, expected_ch1_cover);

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
        assert!(partial
            .require_archive_completeness(Path::new("library"), 7)
            .is_err());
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

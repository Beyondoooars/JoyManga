use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use tauri::{AppHandle, Manager};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use super::image_download::VerifiedPage;
use crate::atomic_fs;
use crate::library_catalog::{restore_comic_in_catalog, DownloadedLibraryCache};
use crate::types::{ChapterInfo, Comic, ComicInfo, PageSize};

#[allow(clippy::too_many_arguments)]
pub(crate) fn package_chapter_to_cbz(
    comic: &Comic,
    chapter_info: &ChapterInfo,
    app: &AppHandle,
    download_dir: &Path,
    temp_download_dir: &Path,
    pages: &[VerifiedPage],
    file_writes: &super::download_task::TaskFileWrites,
    on_committed: impl FnOnce(),
) -> anyhow::Result<()> {
    let comic_title = &comic.name;
    let chapter_title = &chapter_info.chapter_title;
    let chapter_cbz_path = chapter_info
        .chapter_download_dir
        .as_ref()
        .context("`chapter_download_dir`字段为`None`")?;

    // 先在锁外写完并刷盘临时 CBZ，仅在最后原子提交阶段持有 file_writes 锁：
    // 若用户在写 ZIP 期间点击取消，不会阻塞界面，且会在 commit_file_checked 前中止并自动清理临时文件；
    // 一旦进入 commit_file_checked 成功落盘，on_committed 会标记已提交，杜绝入库后又被标为 Cancelled。
    file_writes.run(|| Ok(()))?;
    write_chapter_archive_staged(
        comic,
        chapter_info,
        chapter_cbz_path,
        pages,
        |temp_cbz_path| {
            file_writes.run(|| {
                atomic_fs::commit_file_checked(temp_cbz_path, chapter_cbz_path, |existing| {
                    ensure_archive_identity(existing, comic, chapter_info)
                })
                .context(format!("提交CBZ文件`{}`失败", chapter_cbz_path.display()))?;
                on_committed();
                let _ = std::fs::remove_dir_all(temp_download_dir);
                restore_comic_in_catalog(app, download_dir, comic.id);
                if let Some(cache) = app.try_state::<DownloadedLibraryCache>() {
                    cache.invalidate();
                }
                Ok(())
            })
        },
    )?;

    tracing::info!(
        comic_title,
        chapter_title,
        "章节打包CBZ成功: {}",
        chapter_cbz_path.display()
    );
    Ok(())
}

#[cfg(test)]
fn write_chapter_archive(
    comic: &Comic,
    chapter_info: &ChapterInfo,
    chapter_cbz_path: &Path,
    pages: &[VerifiedPage],
) -> anyhow::Result<()> {
    write_chapter_archive_staged(
        comic,
        chapter_info,
        chapter_cbz_path,
        pages,
        |temp_cbz_path| {
            atomic_fs::commit_file_checked(temp_cbz_path, chapter_cbz_path, |existing| {
                ensure_archive_identity(existing, comic, chapter_info)
            })
            .context(format!("提交CBZ文件`{}`失败", chapter_cbz_path.display()))
        },
    )
}

fn write_chapter_archive_staged(
    comic: &Comic,
    chapter_info: &ChapterInfo,
    chapter_cbz_path: &Path,
    pages: &[VerifiedPage],
    commit: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let chapter_title = &chapter_info.chapter_title;
    if let Some(parent) = chapter_cbz_path.parent() {
        std::fs::create_dir_all(parent).context(format!("创建目录`{}`失败", parent.display()))?;
    }

    let temp_cbz_path = atomic_fs::temp_path(chapter_cbz_path)?;
    struct TempFileCleanup(PathBuf);
    impl Drop for TempFileCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = TempFileCleanup(temp_cbz_path.clone());

    let zip_file = std::fs::File::create(&temp_cbz_path).context(format!(
        "章节`{chapter_title}`创建临时CBZ`{}`失败",
        temp_cbz_path.display()
    ))?;
    let mut zip_writer = ZipWriter::new(std::io::BufWriter::with_capacity(256 * 1024, zip_file));

    anyhow::ensure!(!pages.is_empty(), "章节缺少可归档的页面");

    // 写入 ComicInfo.xml
    let mut comic_info = ComicInfo::from(comic, chapter_info);
    comic_info.page_count = i64::try_from(pages.len()).unwrap_or(0).into();
    let cfg = yaserde::ser::Config {
        perform_indent: true,
        ..Default::default()
    };
    let comic_info_xml = yaserde::ser::to_string_with_config(&comic_info, &cfg)
        .map_err(|err_msg| anyhow!("序列化`ComicInfo.xml`失败: {err_msg}"))?;
    zip_writer
        .start_file("ComicInfo.xml", SimpleFileOptions::default())
        .context("创建`ComicInfo.xml`条目失败")?;
    zip_writer
        .write_all(comic_info_xml.as_bytes())
        .context("写入`ComicInfo.xml`失败")?;

    // 写入 元数据.json
    let mut comic_clone = comic.clone();
    comic_clone.sanitized_for_archive();
    let comic_json = serde_json::to_string_pretty(&comic_clone)
        .map_err(|err| anyhow!("序列化`元数据.json`失败: {err}"))?;
    zip_writer
        .start_file("元数据.json", SimpleFileOptions::default())
        .context("创建`元数据.json`条目失败")?;
    zip_writer
        .write_all(comic_json.as_bytes())
        .context("写入`元数据.json`失败")?;

    zip_writer.start_file("chapter.json", SimpleFileOptions::default())?;
    zip_writer.write_all(
        serde_json::to_string(&serde_json::json!({
            "comicId": comic.id, "chapterId": chapter_info.chapter_id
        }))?
        .as_bytes(),
    )?;

    // 写入压缩包
    let mut page_sizes: BTreeMap<String, PageSize> = BTreeMap::new();
    for (idx, page) in pages.iter().enumerate() {
        let ext = page
            .path
            .extension()
            .and_then(|e| e.to_str())
            .context("已验证页面缺少扩展名")?
            .to_lowercase();
        let entry_name = format!("{:04}.{ext}", idx + 1);

        zip_writer
            .start_file(&entry_name, crate::zip_limits::image_entry_options())
            .context(format!("在CBZ创建条目`{entry_name}`失败"))?;
        let size = page.write_to_archive(&mut zip_writer).with_context(|| {
            format!(
                "将已验证页面 `{}` 写入 `{entry_name}` 失败",
                page.path.display()
            )
        })?;
        if let Some(size) = size {
            page_sizes.insert(entry_name, size);
        }
    }
    crate::page_size::write_pages_entry(&mut zip_writer, page_sizes)
        .context("写入`pages.json`失败")?;

    let mut buffered = zip_writer.finish().context("关闭CBZ文件失败")?;
    buffered.flush().context("刷写CBZ缓冲失败")?;
    let zip_file = buffered
        .into_inner()
        .map_err(|err| err.into_error())
        .context("提取CBZ文件句柄失败")?;
    zip_file.sync_all().context("同步CBZ到磁盘失败")?;
    // Android 公共存储（FUSE）不允许重命名仍由本进程打开写入的文件（ETXTBSY），
    // 提交前必须显式关闭；句柄留到函数结束会稳定触发 "Text file busy"。
    drop(zip_file);

    // 书正被阅读器打开时，它持有同一个 CBZ 的读句柄（FUSE 下同名替换也会被拒）。
    // 句柄由 atomic_fs 的提交钩子在替换锁内释放，这里不再提前释放。
    commit(&temp_cbz_path)?;

    Ok(())
}

pub(crate) fn ensure_archive_identity(
    path: &Path,
    comic: &Comic,
    chapter: &ChapterInfo,
) -> anyhow::Result<()> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    if let Ok(mut entry) = archive.by_name("chapter.json") {
        let size = entry.size();
        let bytes = crate::image_data::read_limited(
            &mut entry,
            size,
            crate::image_data::MAX_METADATA_BYTES,
        )?;
        let identity: serde_json::Value = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            identity["comicId"].as_i64() == Some(comic.id)
                && identity["chapterId"].as_i64() == Some(chapter.chapter_id),
            "已有归档属于其他漫画或章节，拒绝覆盖/复用"
        );
        return Ok(());
    }
    let mut entry = archive
        .by_name("元数据.json")
        .context("已有归档缺少身份信息，拒绝覆盖/复用")?;
    let size = entry.size();
    let bytes =
        crate::image_data::read_limited(&mut entry, size, crate::image_data::MAX_METADATA_BYTES)?;
    let old: Comic = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(old.id == comic.id, "已有归档属于其他漫画，拒绝覆盖/复用");
    drop(entry);
    let mut entry = archive.by_name("ComicInfo.xml")?;
    let size = entry.size();
    let bytes =
        crate::image_data::read_limited(&mut entry, size, crate::image_data::MAX_METADATA_BYTES)?;
    let info: ComicInfo = yaserde::de::from_reader(bytes.as_slice()).map_err(|e| anyhow!(e))?;
    anyhow::ensure!(
        info.number.as_deref() == Some(chapter.order.to_string().as_str())
            && info.title == chapter.chapter_title,
        "已有归档章节不匹配，拒绝覆盖/复用"
    );
    Ok(())
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    #[test]
    fn archive_uses_verified_pages_in_manifest_order_and_preserves_prior_commit_on_change() {
        use crate::download_manager::image_download::index_saved_pages;
        use std::io::{Cursor, Read};
        let root = std::env::temp_dir().join(format!("jm-verified-cbz-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut png = Cursor::new(Vec::new());
        image::RgbImage::new(2, 3)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut jpeg = Cursor::new(Vec::new());
        image::RgbImage::new(3, 2)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let good = root.join("0001.png");
        std::fs::write(&good, png.get_ref()).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&good)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86400))
            .unwrap();
        std::fs::write(root.join("0001.webp"), b"truncated").unwrap();
        let path = root.join("chapter.cbz");
        let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, bytes) in [
            ("0001.jpg", jpeg.get_ref().as_slice()),
            ("0002.jpg", jpeg.get_ref().as_slice()),
            ("chapter.json", br#"{"comicId":111,"chapterId":11}"#),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        drop(zip.finish().unwrap());
        std::fs::write(root.join("0002.jpg"), jpeg.get_ref()).unwrap();
        let pages = index_saved_pages(&root, 2)
            .unwrap()
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .unwrap();
        let comic = Comic {
            id: 111,
            ..Default::default()
        };
        let chapter = ChapterInfo {
            chapter_id: 11,
            chapter_title: String::from("test"),
            order: 1,
            is_downloaded: None,
            chapter_download_dir: Some(path.clone()),
        };
        write_chapter_archive(&comic, &chapter, &path, &pages).unwrap();
        {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            assert!(zip.by_name("0001.webp").is_err());
            for (name, expected) in [("0001.png", png.get_ref()), ("0002.jpg", jpeg.get_ref())] {
                let mut bytes = Vec::new();
                zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
                assert_eq!(&bytes, expected);
                assert!(crate::image_data::decode_image_limited(&bytes).is_ok());
            }
        }
        let previous = std::fs::read(&path).unwrap();
        let mut changed = png.into_inner();
        let last = changed.last_mut().unwrap();
        *last ^= 1;
        std::fs::write(good, changed).unwrap();
        assert!(write_chapter_archive(&comic, &chapter, &path, &pages).is_err());
        assert_eq!(std::fs::read(path).unwrap(), previous);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archive_from_another_comic_or_chapter_is_never_reused() {
        let path = std::env::temp_dir().join(format!("jm-identity-{}.cbz", uuid::Uuid::new_v4()));
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        archive
            .start_file("chapter.json", SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(br#"{"comicId":111,"chapterId":11}"#)
            .unwrap();
        archive.finish().unwrap();
        let comic = Comic {
            id: 111,
            ..Default::default()
        };
        let chapter = ChapterInfo {
            chapter_id: 11,
            chapter_title: String::new(),
            order: 1,
            is_downloaded: None,
            chapter_download_dir: None,
        };
        assert!(ensure_archive_identity(&path, &comic, &chapter).is_ok());
        assert!(ensure_archive_identity(
            &path,
            &Comic {
                id: 222,
                ..Default::default()
            },
            &chapter
        )
        .is_err());
        assert!(ensure_archive_identity(
            &path,
            &comic,
            &ChapterInfo {
                chapter_id: 12,
                ..chapter.clone()
            }
        )
        .is_err());
        std::fs::remove_file(path).unwrap();
    }
}

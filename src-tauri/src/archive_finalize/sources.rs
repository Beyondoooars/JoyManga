use std::collections::HashMap;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};
use zip::{result::ZipError, ZipArchive};

use crate::archive_intents::{ArchiveCleanupPlan, ArchiveCleanupSource};
use crate::atomic_fs;
use crate::types::{ChapterInfo, Comic};
use crate::utils;

/// 只在同根目标确实带有本次原子提交的回执时结算重放。
pub(super) fn committed_target<'a>(
    root: &Path,
    comic_id: i64,
    plan: &'a ArchiveCleanupPlan,
) -> anyhow::Result<Option<(&'a Path, Vec<ChapterInfo>)>> {
    use std::io::Read;

    let (Some(target), Some(receipt)) = (&plan.target, &plan.receipt) else {
        return Ok(None);
    };
    if target.parent() != Some(root) || !target.symlink_metadata().is_ok_and(|item| item.is_file())
    {
        return Ok(None);
    }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(target)?)?;
    let mut entry = match zip.by_name(crate::archive_merge::ARCHIVE_RECEIPT_ENTRY) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    Read::by_ref(&mut entry).take(37).read_to_end(&mut bytes)?;
    if receipt.as_bytes() != bytes || receipt.len() != 36 {
        return Ok(None);
    }
    drop(entry);
    drop(zip);
    let identity = crate::comic_scanner::read_merged_archive_identity(target)?;
    Ok(identity
        .filter(|(id, _)| *id == comic_id)
        .map(|(_, chapters)| (target.as_path(), chapters)))
}

/// 重启可能发生在整本包提交之后。扫描已选中这个包的全部来源时，无须再次写包。
pub(super) fn merged_target_covers_sources(
    target: &Path,
    comic_id: i64,
    chapters: &[&ChapterInfo],
) -> anyhow::Result<bool> {
    if !target.is_file() {
        return Ok(false);
    }
    if chapters.iter().any(|chapter| {
        chapter
            .chapter_download_dir
            .as_ref()
            .and_then(|path| path.canonicalize().ok())
            .as_deref()
            != Some(target)
    }) {
        return Ok(false);
    }
    let Some((id, contained)) = crate::comic_scanner::read_merged_archive_identity(target)? else {
        return Ok(false);
    };
    Ok(id == comic_id
        && chapters.iter().all(|chapter| {
            contained
                .iter()
                .any(|saved| saved.chapter_id == chapter.chapter_id)
        }))
}

/// 提交后崩溃可能使扫描优先选中整本包。重新验证已登记来源的身份与实际页面。
pub(super) fn cleanup_committed_sources(
    root: &Path,
    target: &Path,
    comic_id: i64,
    sources: &[ArchiveCleanupSource],
) -> anyhow::Result<()> {
    if sources.is_empty() {
        return Ok(());
    }
    let (mut merged, orders, merged_names) = (|| -> anyhow::Result<_> {
        let mut archive = ZipArchive::new(File::open(target)?)?;
        let mut entry = archive.by_name("元数据.json")?;
        let size = entry.size();
        let comic: Comic = serde_json::from_slice(&crate::image_data::read_limited(
            &mut entry,
            size,
            crate::image_data::MAX_METADATA_BYTES,
        )?)?;
        anyhow::ensure!(comic.id == comic_id, "整本归档的漫画身份已改变");
        drop(entry);
        let names = cleanup_page_names(&archive)?;
        let orders = comic
            .chapter_infos
            .into_iter()
            .map(|chapter| (chapter.chapter_id, chapter.order))
            .collect::<HashMap<_, _>>();
        Ok((archive, orders, names))
    })()
    .with_context(|| format!("无法核验整本归档 `{}` 的章节", target.display()))?;
    for item in sources {
        let source = &item.path;
        let Some(order) = orders.get(&item.chapter_id) else {
            // 兼容旧计划中未被此次整本包收录的章节。
            continue;
        };
        let merged_pages = crate::comic_scanner::select_chapter_pages(&merged_names, *order)
            .with_context(|| {
                format!(
                    "整本归档 `{}` 中无法定位章节 {} 的页面",
                    target.display(),
                    item.chapter_id
                )
            })?;
        remove_matching_source(root, target, item, comic_id, &mut merged, &merged_pages)
            .with_context(|| {
                format!(
                    "无法核验或清理来源章节 `{}`（{}）",
                    source.display(),
                    item.chapter_id
                )
            })?;
    }
    Ok(())
}

fn remove_matching_source(
    root: &Path,
    target: &Path,
    item: &ArchiveCleanupSource,
    comic_id: i64,
    merged: &mut ZipArchive<File>,
    merged_pages: &[String],
) -> anyhow::Result<()> {
    let source = &item.path;
    if source == target || !source.starts_with(root) {
        return Ok(());
    }
    // 在替换锁内检查源并删除，避免关闭检查句柄后误删刚替换的新章节。
    let _guard = atomic_fs::commit_guard(source);
    let Some(metadata) = if_present(source.symlink_metadata())? else {
        return Ok(());
    };
    if !metadata.is_file() || source.canonicalize().context("无法解析来源路径")? != *source
    {
        return Ok(());
    }
    let file = File::open(source).context("无法打开单话 CBZ")?;
    let mut loose = ZipArchive::new(file).context("无法解析单话 CBZ")?;
    let mut identity_entry = match loose.by_name("chapter.json") {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Ok(()),
        Err(error) => return Err(error).context("无法打开章节身份条目"),
    };
    let size = identity_entry.size();
    let bytes = crate::image_data::read_limited(
        &mut identity_entry,
        size,
        crate::image_data::MAX_METADATA_BYTES,
    )
    .context("无法读取章节身份条目")?;
    let identity: serde_json::Value = serde_json::from_slice(&bytes).context("无法解析章节身份")?;
    let ids = identity["comicId"]
        .as_i64()
        .zip(identity["chapterId"].as_i64())
        .context("章节身份缺少有效的漫画或章节编号")?;
    drop(identity_entry);
    if ids != (comic_id, item.chapter_id) {
        return Ok(());
    }
    let mut loose_pages = cleanup_page_names(&loose)?;
    loose_pages.sort_by(|a, b| utils::natural_cmp(a, b));
    if loose_pages.is_empty() || loose_pages.len() != merged_pages.len() {
        return Ok(());
    }
    for (old, new) in loose_pages.iter().zip(merged_pages) {
        let old = loose.by_name(old)?;
        let new = merged.by_name(new)?;
        if old.size() != new.size() || old.crc32() != new.crc32() || !archive_pages_equal(old, new)?
        {
            return Ok(());
        }
    }
    drop(loose);
    crate::commands::reader_commands::release_handle_for(source);
    if_present(std::fs::remove_file(source)).context("删除已写入整本归档的重复章节失败")?;
    Ok(())
}

fn if_present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn cleanup_page_names(archive: &ZipArchive<File>) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(
        !archive.has_duplicate_names(),
        "归档含有重复条目，无法核验页面"
    );
    let mut pages = Vec::new();
    for name in archive.file_names() {
        let name = name?;
        if crate::comic_scanner::is_page_image(&name) {
            pages.push(name.into_owned());
        }
    }
    Ok(pages)
}

fn archive_pages_equal(old: impl std::io::Read, new: impl std::io::Read) -> std::io::Result<bool> {
    use std::io::{BufRead, BufReader};
    let mut old = BufReader::with_capacity(128 * 1024, old);
    let mut new = BufReader::with_capacity(128 * 1024, new);
    loop {
        let a = old.fill_buf()?;
        let b = new.fill_buf()?;
        let len = a.len().min(b.len());
        if len == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..len] != b[..len] {
            return Ok(false);
        }
        old.consume(len);
        new.consume(len);
    }
}

/// 解析整本合并的目标路径：优先 `<本子名>.cbz`，被其他漫画占用时回退 `[JM{id}]` 后缀。
pub(super) fn resolve_merged_target(root: &Path, comic: &Comic) -> anyhow::Result<PathBuf> {
    let [plain, with_id] = crate::library_sources::merged_archive_paths(root, comic);
    if available_archive_target(&plain, comic.id)? {
        return Ok(plain);
    }
    if available_archive_target(&with_id, comic.id)? {
        return Ok(with_id);
    }
    Err(anyhow!(
        "下载目录中存在同名但属于其他漫画的 CBZ 文件，无法确定合并目标"
    ))
}

fn available_archive_target(path: &Path, comic_id: i64) -> anyhow::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => {
            crate::comic_scanner::read_merged_archive_identity(path)
                .map(|identity| identity.is_some_and(|(id, _)| id == comic_id))
                .with_context(|| format!("无法核验合并目标 `{}`，保留原文件", path.display()))
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error).with_context(|| format!("无法检查合并目标 `{}`", path.display())),
    }
}

pub(super) fn cleanup_candidates(
    root: &Path,
    target: &Path,
    chapters: &[&ChapterInfo],
) -> Vec<ArchiveCleanupSource> {
    chapters
        .iter()
        .filter_map(|chapter| {
            let path = chapter.chapter_download_dir.as_ref()?.canonicalize().ok()?;
            if path == target || !path.starts_with(root) || !path.is_file() {
                return None;
            }
            Some(ArchiveCleanupSource {
                chapter_id: chapter.chapter_id,
                path,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive_finalize::run_finalize;
    use crate::archive_intents::ArchiveIntentStore;
    use crate::types::ArchiveStage;
    use std::io::Write;

    fn make_chapter_cbz(path: &Path, comic_id: i64, chapter_id: i64) {
        make_chapter_cbz_with_page(path, comic_id, chapter_id, b"page");
    }

    fn make_chapter_cbz_with_page(path: &Path, comic_id: i64, chapter_id: i64, page: &[u8]) {
        let identity =
            serde_json::to_vec(&serde_json::json!({"comicId":comic_id,"chapterId":chapter_id}))
                .unwrap();
        write_chapter_cbz(path, &identity, page);
    }

    fn write_chapter_cbz(path: &Path, identity: &[u8], page: &[u8]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file("chapter.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(identity).unwrap();
        zip.start_file("0001.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(page).unwrap();
        zip.finish().unwrap();
    }

    fn make_merged_book(path: &Path, comic_id: i64, chapter_ids: &[i64]) {
        let chapters: Vec<ChapterInfo> = chapter_ids
            .iter()
            .enumerate()
            .map(|(index, id)| ChapterInfo {
                chapter_id: *id,
                chapter_title: format!("第{}话", index + 1),
                order: index as i64 + 1,
                is_downloaded: None,
                chapter_download_dir: None,
            })
            .collect();
        let comic = Comic {
            id: comic_id,
            name: "书".into(),
            chapter_infos: chapters,
            ..Comic::default()
        };
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file("元数据.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&serde_json::to_vec(&comic).unwrap()).unwrap();
        for chapter in &comic.chapter_infos {
            let name = if chapter_ids.len() == 1 {
                "0001.jpg".to_owned()
            } else {
                format!("[{:02}] {}/0001.jpg", chapter.order, chapter.chapter_title)
            };
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"page").unwrap();
        }
        zip.finish().unwrap();
    }

    fn chapter(id: i64, title: &str, order: i64, dir: &Path) -> ChapterInfo {
        ChapterInfo {
            chapter_id: id,
            chapter_title: title.into(),
            order,
            is_downloaded: Some(true),
            chapter_download_dir: Some(dir.to_path_buf()),
        }
    }

    #[test]
    fn incomplete_or_replaced_sources_cannot_overwrite_a_good_book() -> anyhow::Result<()> {
        use crate::commands::reader_commands::chapter_reader_data_from_comic;
        use std::io::Read;

        let temp = std::env::temp_dir().join(format!("jm-missing-page-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp)?;
        let root = temp.canonicalize()?;
        let target = root.join("书.cbz");
        let copy = root.join("副本.cbz");
        let new = root.join("3.cbz");
        let book = Comic {
            id: 101,
            name: "书".into(),
            chapter_infos: vec![
                chapter(111, "一", 1, &copy),
                chapter(112, "二", 2, &copy),
                chapter(113, "三", 3, &new),
            ],
            ..Default::default()
        };
        make_merged_book(&target, 101, &[111, 112]);
        make_chapter_cbz_with_page(&new, 101, 113, b"page-three");
        let original = std::fs::read(&target)?;
        let merge = || run_finalize(&root, &book, None, |_| Ok(()), || Ok(()), |_, _| {});
        for (owner, ids) in [(202, vec![111, 112]), (101, vec![111, 333])] {
            make_merged_book(&copy, owner, &ids);
            assert!(chapter_reader_data_from_comic(book.clone(), 112).is_err());
            assert!(merge().is_err());
            assert_eq!(std::fs::read(&target)?, original);
            assert!(new.exists());
        }
        // 整本源包被替换为仅含平铺页的旧格式时，也不能把同一页复制给两话。
        for with_metadata in [true, false] {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&copy)?);
            let opts = zip::write::SimpleFileOptions::default();
            if with_metadata {
                let mut meta = book.clone();
                meta.chapter_infos.truncate(2);
                meta.sanitized_for_archive();
                z.start_file("元数据.json", opts)?;
                serde_json::to_writer(&mut z, &meta)?;
            }
            z.start_file("0001.png", opts)?;
            z.write_all(b"flat-page")?;
            z.finish()?;
            assert!(chapter_reader_data_from_comic(book.clone(), 112).is_err());
            assert!(merge().is_err());
            assert_eq!(std::fs::read(&target)?, original);
            assert!(new.exists());
        }
        let write_copy = |count: usize| -> anyhow::Result<()> {
            let mut meta = book.clone();
            meta.chapter_infos.truncate(2);
            meta.sanitized_for_archive();
            let mut z = zip::ZipWriter::new(std::fs::File::create(&copy)?);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("元数据.json", opts)?;
            serde_json::to_writer(&mut z, &meta)?;
            for (index, content) in ["page-one", "page-two"].iter().take(count).enumerate() {
                z.start_file(format!("[{:02}] chapter/0001.png", index + 1), opts)?;
                z.write_all(content.as_bytes())?;
            }
            z.finish()?;
            Ok(())
        };
        write_copy(1)?;
        assert!(crate::comic_scanner::from_cbz_with_cover(&copy, false).is_err());
        assert!(crate::comic_scanner::read_merged_archive_identity(&copy).is_err());
        assert!(chapter_reader_data_from_comic(book.clone(), 112).is_err());
        assert!(merge().is_err());
        assert_eq!(std::fs::read(&target)?, original);
        assert!(new.exists());

        write_copy(2)?;
        let result = merge()?;
        assert_eq!(result.path, target);
        let mut z = ZipArchive::new(File::open(&target)?)?;
        for (order, title, contents) in [
            (1, "一", "page-one"),
            (2, "二", "page-two"),
            (3, "三", "page-three"),
        ] {
            let mut data = String::new();
            z.by_name(&format!("[{order:02}] {title}/0001.png"))?
                .read_to_string(&mut data)?;
            assert_eq!(data, contents);
        }
        drop(z);
        assert!(!new.exists());
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }

    #[test]
    fn merged_target_prefers_comic_name_and_avoids_other_comics_files() {
        let root = std::env::temp_dir().join(format!("jm-target-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let comic = Comic {
            id: 77,
            name: "山间旅行".into(),
            ..Comic::default()
        };
        // 初始：<本子名>.cbz 可用
        let target = resolve_merged_target(&root, &comic).unwrap();
        assert_eq!(target.file_name().unwrap(), "山间旅行.cbz");

        // 被其他漫画占用 -> 回退 ID 后缀
        make_merged_book(&root.join("山间旅行.cbz"), 999, &[1]);
        let target = resolve_merged_target(&root, &comic).unwrap();
        assert_eq!(target.file_name().unwrap(), "山间旅行 [JM77].cbz");

        // 自己占用 -> 仍然使用 <本子名>.cbz（原位更新）
        make_merged_book(&root.join("山间旅行.cbz"), 77, &[1]);
        let target = resolve_merged_target(&root, &comic).unwrap();
        assert_eq!(target.file_name().unwrap(), "山间旅行.cbz");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cleanup_only_removes_own_chapter_files() {
        let root = std::env::temp_dir().join(format!("jm-cleanup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        // 同 rename 测试：先规范化根目录，保证与函数内部的 canonicalize 比较同一形式。
        let root = std::fs::canonicalize(&root).unwrap();
        let comic = Comic {
            id: 8,
            name: "书".into(),
            ..Comic::default()
        };
        let own = root.join(crate::comic_scanner::storage_cbz_filename("书", 8, 801));
        make_chapter_cbz(&own, 8, 801);
        let foreign = root.join("other.cbz");
        make_chapter_cbz(&foreign, 42, 801);
        let target = root.join("书.cbz");
        make_merged_book(&target, 8, &[801]);

        let sources =
            [own.clone(), foreign.clone(), target.clone()].map(|path| ArchiveCleanupSource {
                chapter_id: 801,
                path,
            });
        cleanup_committed_sources(&root, &target, comic.id, &sources).unwrap();
        assert!(!own.exists(), "自己的章节文件应被清理");
        assert!(foreign.exists(), "其他漫画的文件不能被删除");
        assert!(target.exists(), "合并目标不能被删除");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn committed_auto_archive_replays_after_restart_without_history_or_rewriting() {
        let scratch = std::env::temp_dir().join(format!("jm-auto-{}", uuid::Uuid::new_v4()));
        let first = scratch.join("library-a");
        let second = scratch.join("library-b");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let first = first.canonicalize().unwrap();
        let second = second.canonicalize().unwrap();
        let path = scratch.join("archive-intents.json");
        let store = ArchiveIntentStore::load(path.clone()).unwrap();
        let comic_id = 8;
        let source = first.join("旧版文件名.cbz");
        let changed = first.join("后来变化的章节.cbz");
        let other_library_source = second.join("旧版文件名.cbz");
        make_chapter_cbz(&source, comic_id, 801);
        // 两页长度及 CRC32 相同，必须实际比较字节才能区分。
        make_chapter_cbz_with_page(&changed, comic_id, 802, b"\xcf\x8ccU\x07\rX\x19");
        make_chapter_cbz(&other_library_source, comic_id, 801);
        store.set_auto(comic_id, &first).unwrap();
        store.set_manual(comic_id, &second).unwrap();
        let comic = Comic {
            id: comic_id,
            name: "书".into(),
            chapter_infos: vec![
                chapter(801, "第1话", 1, &source),
                chapter(802, "第2话", 2, &changed),
            ],
            ..Comic::default()
        };

        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_finalize(
                &first,
                &comic,
                None,
                |plan| store.record_cleanup(comic_id, &first, plan),
                || Ok(()),
                |stage, _| {
                    assert_ne!(stage, ArchiveStage::Finalizing, "simulated restart");
                },
            )
            .unwrap();
        }));
        assert!(crashed.is_err());
        assert!(source.exists());
        let target = first.join("书.cbz");
        let target_bytes = std::fs::read(&target).unwrap();
        make_chapter_cbz_with_page(&changed, comic_id, 802, b"\xc0\xd7[q*\x84N\n");
        drop(store);

        let store = ArchiveIntentStore::load(path).unwrap();
        let plan = store.cleanup_plan(comic_id, &first).unwrap();
        assert_eq!(
            store
                .recoverable_ids(&first, std::iter::empty())
                .into_iter()
                .collect::<Vec<_>>(),
            [comic_id]
        );
        assert!(store.cleanup_plan(comic_id, &second).is_none());
        // 即使扫描仍选中单话源，也由提交回执确认已合并，无需重写整本包。
        let outcome = run_finalize(
            &first,
            &comic,
            Some(&plan),
            |_| panic!("不可重写已提交的包"),
            || Ok(()),
            |stage, _| assert_ne!(stage, ArchiveStage::Packing),
        )
        .unwrap();
        assert_eq!(outcome.path, target);
        assert!(!outcome.remaining_chapters);
        assert_eq!(std::fs::read(&target).unwrap(), target_bytes);
        assert!(!source.exists());
        assert!(changed.exists());
        assert!(other_library_source.exists());
        assert!(committed_target(&second, comic_id, &plan)
            .unwrap()
            .is_none());

        store
            .complete_for_root(comic_id, &first, false, false)
            .unwrap();
        assert!(store
            .recoverable_ids(&first, [comic_id].into_iter())
            .is_empty());
        assert!(store
            .recoverable_ids(&second, std::iter::once(comic_id))
            .contains(&comic_id));
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn cleanup_read_failures_keep_the_plan_until_the_source_can_be_verified() {
        let scratch =
            std::env::temp_dir().join(format!("jm-cleanup-retry-{}", uuid::Uuid::new_v4()));
        let root = scratch.join("library");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let intent_path = scratch.join("archive-intents.json");
        let comic_id = 8;
        let chapter_id = 801;
        let selected = root.join("selected.cbz");
        let retry_source = root.join("retry.cbz");
        let missing = root.join("missing.cbz");
        let replaced = root.join("replaced.cbz");
        make_chapter_cbz(&selected, comic_id, chapter_id);
        make_chapter_cbz(&replaced, 42, chapter_id);
        std::fs::write(&retry_source, b"temporarily unreadable as ZIP").unwrap();
        let comic = Comic {
            id: comic_id,
            name: "书".into(),
            chapter_infos: vec![chapter(chapter_id, "第1话", 1, &selected)],
            ..Comic::default()
        };
        let legacy = ArchiveCleanupPlan {
            target: None,
            receipt: None,
            sources: [&missing, &replaced, &retry_source]
                .into_iter()
                .map(|path| ArchiveCleanupSource {
                    chapter_id,
                    path: path.clone(),
                })
                .collect(),
        };
        let store = ArchiveIntentStore::load(intent_path.clone()).unwrap();
        store
            .record_cleanup(comic_id, &root, legacy.clone())
            .unwrap();
        let failure = run_finalize(
            &root,
            &comic,
            Some(&legacy),
            |plan| store.record_cleanup(comic_id, &root, plan),
            || Ok(()),
            |_, _| {},
        )
        .err()
        .expect("invalid ZIP must defer cleanup");
        assert!(format!("{failure:#}").contains("无法解析单话 CBZ"));
        assert!(format!("{failure:#}").contains("retry.cbz"));
        let target = root.join("书.cbz");
        let target_bytes = std::fs::read(&target).unwrap();
        assert!(retry_source.exists());
        drop(store);

        let store = ArchiveIntentStore::load(intent_path.clone()).unwrap();
        let plan = store.cleanup_plan(comic_id, &root).unwrap();
        assert!(plan.receipt.is_some());
        assert!(plan.sources.iter().any(|item| item.path == retry_source));
        assert!(store
            .recoverable_ids(&root, std::iter::empty())
            .contains(&comic_id));
        write_chapter_cbz(&retry_source, b"{", b"page");
        let failure = run_finalize(
            &root,
            &comic,
            Some(&plan),
            |_| panic!("重试不得覆盖已提交的整本归档"),
            || Ok(()),
            |_, _| {},
        )
        .err()
        .expect("invalid chapter identity must defer cleanup");
        assert!(format!("{failure:#}").contains("无法解析章节身份"));
        assert!(retry_source.exists());
        assert_eq!(store.cleanup_plan(comic_id, &root), Some(plan.clone()));

        make_chapter_cbz(&retry_source, comic_id, chapter_id);
        let outcome = run_finalize(
            &root,
            &comic,
            Some(&plan),
            |_| panic!("重试不得覆盖已提交的整本归档"),
            || Ok(()),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(outcome.path, target);
        assert_eq!(std::fs::read(&target).unwrap(), target_bytes);
        assert!(!retry_source.exists());
        assert!(!selected.exists());
        assert!(replaced.exists());
        store
            .complete_for_root(comic_id, &root, false, false)
            .unwrap();
        assert!(ArchiveIntentStore::load(intent_path)
            .unwrap()
            .cleanup_plan(comic_id, &root)
            .is_none());
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn archive_scan_waits_for_an_unreadable_wider_target_and_rescans_the_same_path() {
        use crate::library_sources::scan_downloaded_comics;

        let scratch =
            std::env::temp_dir().join(format!("jm-archive-scan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let root = scratch.canonicalize().unwrap();
        let target = root.join("书.cbz");
        let loose = root.join("独立第2话.cbz");
        make_merged_book(&target, 8, &[801, 802]);
        let original = std::fs::read(&target).unwrap();
        let comic = Comic {
            id: 8,
            name: "书".into(),
            chapter_infos: vec![chapter(802, "第2话", 2, &loose)],
            ..Comic::default()
        };
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&loose).unwrap());
        for (name, data) in [
            ("元数据.json", serde_json::to_vec(&comic).unwrap()),
            ("chapter.json", br#"{"comicId":8,"chapterId":802}"#.to_vec()),
            ("0001.jpg", b"updated page".to_vec()),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&data).unwrap();
        }
        zip.finish().unwrap();

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let locked = std::fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&target)
                .unwrap();
            let partial = scan_downloaded_comics(&root).unwrap();
            assert!(partial.io_gap.is_some());
            assert!(partial.require_archive_completeness(&root, 8).is_err());
            assert!(resolve_merged_target(&root, &comic).is_err());
            drop(locked);
            assert_eq!(std::fs::read(&target).unwrap(), original);
            scan_downloaded_comics(&root)
                .unwrap()
                .require_archive_completeness(&root, 8)
                .unwrap();
        }

        let unrelated = root.join("unrelated.cbz");
        std::fs::write(&unrelated, b"not a zip").unwrap();
        scan_downloaded_comics(&root)
            .unwrap()
            .require_archive_completeness(&root, 8)
            .unwrap();
        assert_eq!(std::fs::read(&unrelated).unwrap(), b"not a zip");
        std::fs::write(&target, b"unreadable during scan").unwrap();
        let partial = scan_downloaded_comics(&root).unwrap();
        assert_eq!(partial.comics[0].chapter_infos[0].chapter_id, 802);
        assert!(partial.require_archive_completeness(&root, 8).is_err());
        assert!(resolve_merged_target(&root, &comic).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"unreadable during scan");
        assert!(loose.is_file());

        std::fs::write(&target, original).unwrap();
        // 让扫描确定性地优先选独立第 2 话，同时保留整本中的第 1 话。
        std::fs::File::options()
            .write(true)
            .open(&loose)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        let scanned = scan_downloaded_comics(&root).unwrap();
        scanned.require_archive_completeness(&root, 8).unwrap();
        let comic = scanned
            .comics
            .into_iter()
            .find(|item| item.id == 8)
            .unwrap();
        assert_eq!(
            comic.chapter_infos[1].chapter_download_dir.as_deref(),
            Some(loose.as_path())
        );
        let finalized =
            run_finalize(&root, &comic, None, |_| Ok(()), || Ok(()), |_, _| {}).unwrap();
        assert_eq!(finalized.path, target);
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&target).unwrap()).unwrap();
        let read_page = |zip: &mut zip::ZipArchive<std::fs::File>, name| {
            use std::io::Read;
            let mut bytes = Vec::new();
            zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
            bytes
        };
        assert_eq!(read_page(&mut zip, "[01] 第1话/0001.jpg"), b"page");
        assert_eq!(read_page(&mut zip, "[02] 第2话/0001.jpg"), b"updated page");
        drop(zip);
        assert!(!loose.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn root_validation_fences_publication_and_source_cleanup() {
        let folder = std::env::temp_dir().join(format!("jm-archive-root-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let root = folder.canonicalize().unwrap();
        let source = root.join("chapter.cbz");
        let target = root.join("书.cbz");
        make_chapter_cbz(&source, 8, 801);
        let comic = Comic {
            id: 8,
            name: "书".into(),
            chapter_infos: vec![chapter(801, "第1话", 1, &source)],
            ..Comic::default()
        };
        let root_valid = std::cell::Cell::new(true);
        let check = || {
            anyhow::ensure!(root_valid.get(), "书库根目录已改变");
            Ok(())
        };
        // 章节数据已写入临时包，但尚未提交到目标路径。
        let before_commit = run_finalize(
            &root,
            &comic,
            None,
            |_| Ok(()),
            check,
            |stage, completed| {
                if stage == ArchiveStage::Packing && completed > 0 {
                    root_valid.set(false);
                }
            },
        );
        assert!(before_commit.is_err());
        assert!(!target.exists());
        assert!(source.exists());

        root_valid.set(true);
        let before_cleanup = run_finalize(
            &root,
            &comic,
            None,
            |_| Ok(()),
            check,
            |stage, _| {
                if stage == ArchiveStage::Cleaning {
                    root_valid.set(false);
                }
            },
        );
        assert!(before_cleanup.is_err());
        assert!(target.exists());
        assert!(source.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }
}

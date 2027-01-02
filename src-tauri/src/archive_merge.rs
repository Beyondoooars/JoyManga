use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{anyhow, ensure, Context};
use zip::{write::SimpleFileOptions, ZipWriter};

use crate::{
    atomic_fs,
    types::{ChapterInfo, Comic, ComicInfo},
    utils,
};

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn validate_merge_sources(
    comic: &Comic,
    chapters: &[&ChapterInfo],
) -> anyhow::Result<HashSet<PathBuf>> {
    let mut shared = HashSet::new();
    let mut ids = HashSet::new();
    let mut single_chapter_paths = HashSet::new();
    let mut identity_cache: std::collections::HashMap<PathBuf, Option<(i64, i64)>> =
        std::collections::HashMap::new();
    for chapter in chapters {
        ensure!(
            comic
                .chapter_infos
                .iter()
                .any(|known| known.chapter_id == chapter.chapter_id),
            "合并章节不属于这本漫画"
        );
        ensure!(ids.insert(chapter.chapter_id), "章节记录重复，不能重复合并");
        let path = chapter
            .chapter_download_dir
            .as_ref()
            .context("章节没有本地路径")?;
        let canonical = std::fs::canonicalize(path).context("章节文件不存在")?;
        if path.is_file() {
            let identity = match identity_cache.entry(canonical.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::hash_map::Entry::Vacant(vacant) => {
                    let loaded = crate::comic_scanner::read_chapter_identity(&canonical)?;
                    *vacant.insert(loaded)
                }
            };
            match identity {
                // 独立章节文件：身份必须匹配，且同一文件不能被多话共用
                Some(identity) if identity == (comic.id, chapter.chapter_id) => {
                    ensure!(
                        single_chapter_paths.insert(canonical),
                        "章节已在同一个文件中，不需要再次合并"
                    );
                }
                Some(_) => return Err(anyhow!("章节文件的漫画或话数身份不匹配")),
                // 无 chapter.json 的整本归档：允许同漫画的多个话按序切片引用同一文件
                None => {
                    if !single_chapter_paths.insert(canonical.clone()) {
                        shared.insert(canonical);
                    }
                }
            }
        } else {
            ensure!(
                single_chapter_paths.insert(canonical),
                "章节已在同一个文件中，不需要再次合并"
            );
        }
    }
    Ok(shared)
}

fn validate_merge_target(
    comic: &Comic,
    chapters: &[&ChapterInfo],
    path: &Path,
) -> anyhow::Result<()> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "合并目标不是普通文件，保留原件"
    );
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let is_standalone = match archive.by_name("chapter.json") {
        Ok(_) => true,
        Err(zip::result::ZipError::FileNotFound) => false,
        Err(error) => return Err(error).context("无法核验目标的章节身份"),
    };
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct TargetMetadata {
        id: i64,
        #[serde(default)]
        chapter_infos: Vec<ChapterInfo>,
    }
    let mut entry = archive
        .by_name("元数据.json")
        .context("目标文件没有可确认的漫画身份，保留原文件")?;
    let size = entry.size();
    let metadata: TargetMetadata = serde_json::from_slice(&crate::image_data::read_limited(
        &mut entry,
        size,
        crate::image_data::MAX_METADATA_BYTES,
    )?)
    .context("无法解析目标归档的章节清单")?;
    drop(entry);
    ensure!(metadata.id == comic.id, "目标文件属于其他漫画，保留原文件");

    if is_standalone {
        let identity = crate::comic_scanner::read_chapter_identity_from_archive(&mut archive)?;
        let target = path.canonicalize()?;
        ensure!(
            matches!(chapters, [chapter] if identity == Some((comic.id, chapter.chapter_id))
                && chapter.chapter_download_dir.as_ref().is_some_and(|source| source.canonicalize().is_ok_and(|path| path == target))),
            "合并文件不能覆盖其他独立章节"
        );
        return Ok(());
    }

    // 无论目标是否被本次扫描选为来源，都必须保护它内嵌的话清单。
    let output_ids: HashSet<_> = chapters.iter().map(|chapter| chapter.chapter_id).collect();
    ensure!(
        !metadata.chapter_infos.is_empty(),
        "目标归档缺少可核验的章节清单"
    );
    ensure!(
        metadata
            .chapter_infos
            .iter()
            .all(|chapter| output_ids.contains(&chapter.chapter_id)),
        "目标归档还包含本次未整理的话，保留原文件"
    );
    let existing_ids: HashSet<_> = metadata
        .chapter_infos
        .iter()
        .map(|chapter| chapter.chapter_id)
        .collect();
    let existing_orders: HashSet<_> = metadata
        .chapter_infos
        .iter()
        .map(|chapter| chapter.order)
        .collect();
    ensure!(
        existing_ids.len() == metadata.chapter_infos.len()
            && existing_orders.len() == metadata.chapter_infos.len(),
        "目标归档的章节身份或序号重复，保留原文件"
    );
    // 章节目录也必须与内嵌清单吻合，避免未登记的页面被覆盖。
    let mut page_orders = HashSet::new();
    let mut has_flat_pages = false;
    for name in archive.file_names() {
        let name = name?;
        if crate::comic_scanner::is_page_image(&name) {
            if let Some(order) = crate::comic_scanner::bracket_order(&name) {
                page_orders.insert(order);
            } else {
                has_flat_pages = true;
            }
        }
    }
    ensure!(
        (has_flat_pages && page_orders.is_empty() && existing_orders.len() == 1)
            || (!has_flat_pages && page_orders == existing_orders),
        "目标归档的页面布局与章节清单不符，保留原文件"
    );
    Ok(())
}

pub(crate) const ARCHIVE_RECEIPT_ENTRY: &str = ".joymanga-archive-receipt";

#[cfg(test)]
fn write_merged_cbz_archive(
    comic: &Comic,
    chapters: &[&ChapterInfo],
    target: &Path,
    on_progress: impl FnMut(u32),
) -> anyhow::Result<()> {
    write_archive(comic, chapters, target, None, || Ok(()), on_progress)
}

pub(crate) fn write_merged_cbz_archive_with_receipt(
    comic: &Comic,
    chapters: &[&ChapterInfo],
    target: &Path,
    receipt: &str,
    check_root: impl FnOnce() -> anyhow::Result<()>,
    on_progress: impl FnMut(u32),
) -> anyhow::Result<()> {
    write_archive(
        comic,
        chapters,
        target,
        Some(receipt),
        check_root,
        on_progress,
    )
}

fn write_archive(
    comic: &Comic,
    downloaded_chapter_infos: &[&ChapterInfo],
    save_path: &Path,
    receipt: Option<&str>,
    check_root: impl FnOnce() -> anyhow::Result<()>,
    mut on_progress: impl FnMut(u32),
) -> anyhow::Result<()> {
    let shared_sources = validate_merge_sources(comic, downloaded_chapter_infos)?;
    match save_path.symlink_metadata() {
        Ok(_) => validate_merge_target(comic, downloaded_chapter_infos, save_path)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("无法确认合并目标是否可读"),
    }
    ensure!(!downloaded_chapter_infos.is_empty(), "没有可合并的章节");
    let mut downloaded_chapter_infos = downloaded_chapter_infos.to_vec();
    downloaded_chapter_infos.sort_by_key(|chapter| (chapter.order, chapter.chapter_id));
    let total_chapters = downloaded_chapter_infos.len();
    // 话目录名以 order 定位（选择/切片都依赖它）；order 重复或超出 bracket_order 2~6 位非负整数范围会让话切片失效。
    for chapter in &downloaded_chapter_infos {
        ensure!(
            (0..=999_999).contains(&chapter.order),
            "章节`{}`的话序号`{}`超出合并归档可表示范围（0..=999999）",
            chapter.chapter_title,
            chapter.order
        );
    }
    let unique_orders: HashSet<i64> = downloaded_chapter_infos
        .iter()
        .map(|chapter| chapter.order)
        .collect();
    ensure!(
        unique_orders.len() == total_chapters,
        "存在话序号重复的章节，无法安全合并（请刷新章节列表后重试）"
    );
    let temp_path = atomic_fs::temp_path(save_path)?;
    let _temp_file_cleanup = TempFileCleanup(temp_path.clone());
    let zip_file = std::fs::File::create(&temp_path)
        .context(format!("创建临时合并CBZ文件`{}`失败", temp_path.display()))?;
    let mut zip_writer = ZipWriter::new(std::io::BufWriter::with_capacity(256 * 1024, zip_file));

    // 写入 元数据.json
    let mut comic_clone = comic.clone();
    comic_clone.chapter_infos = downloaded_chapter_infos
        .iter()
        .map(|chapter| (**chapter).clone())
        .collect();
    comic_clone.sanitized_for_archive();
    let comic_json = serde_json::to_string_pretty(&comic_clone)
        .map_err(|err| anyhow!("序列化`元数据.json`失败: {err}"))?;
    zip_writer
        .start_file("元数据.json", SimpleFileOptions::default())
        .context("在合并CBZ创建`元数据.json`条目失败")?;
    zip_writer
        .write_all(comic_json.as_bytes())
        .context("写入`元数据.json`失败")?;

    let pad_width = if total_chapters > 99 { 3 } else { 2 };
    // 合并包的总页数（各话页数之和），写入 ComicInfo 的 PageCount
    let mut total_pages: i64 = 0;
    // 只有整本来源可能被多话复用。单话包读完即关闭，整本来源也只缓存最近一个。
    struct CachedSourceArchive {
        archive: zip::ZipArchive<std::fs::File>,
        all_img_names: Vec<String>,
        chapters: crate::comic_scanner::ArchiveChapters,
        pages: std::collections::BTreeMap<String, crate::types::PageSize>,
    }
    let mut merged_page_sizes: std::collections::BTreeMap<String, crate::types::PageSize> =
        std::collections::BTreeMap::new();
    let mut merged_source: Option<(PathBuf, CachedSourceArchive)> = None;

    for (chapter_idx, chapter_info) in downloaded_chapter_infos.iter().enumerate() {
        let chapter_download_dir = chapter_info.chapter_download_dir.as_ref().context(format!(
            "章节`{}`的`chapter_download_dir`字段为`None`",
            chapter_info.chapter_title
        ))?;

        let chapter_dir_name = format!(
            "[{:0width$}] {}",
            chapter_info.order,
            utils::filename_filter(&chapter_info.chapter_title),
            width = pad_width
        );

        let source_type = std::fs::metadata(chapter_download_dir)
            .with_context(|| format!("无法读取章节来源 {}", chapter_download_dir.display()))?;
        if source_type.is_file() {
            let mut standalone;
            let cached = if let Some((_, cached)) = merged_source
                .as_mut()
                .filter(|(path, _)| path == chapter_download_dir)
            {
                cached
            } else {
                let file = std::fs::File::open(chapter_download_dir).context(format!(
                    "打开章节CBZ`{}`失败",
                    chapter_download_dir.display()
                ))?;
                let mut archive = zip::ZipArchive::new(file).context(format!(
                    "解析章节CBZ`{}`失败",
                    chapter_download_dir.display()
                ))?;
                let mut all_img_names = Vec::new();
                for name in archive.file_names() {
                    let name = name?;
                    if crate::comic_scanner::is_page_image(&name) {
                        all_img_names.push(name.into_owned());
                    }
                }
                let shared = !shared_sources.is_empty()
                    && shared_sources.contains(&chapter_download_dir.canonicalize()?);
                let chapters =
                    crate::comic_scanner::ArchiveChapters::inspect(&mut archive, comic.id, shared)
                        .with_context(|| {
                            format!("无法核验来源归档 {}", chapter_download_dir.display())
                        })?;
                let pages = crate::page_size::read_pages_entry(&mut archive);
                let opened = CachedSourceArchive {
                    archive,
                    all_img_names,
                    chapters,
                    pages,
                };
                if matches!(
                    opened.chapters,
                    crate::comic_scanner::ArchiveChapters::Standalone(..)
                ) {
                    standalone = opened;
                    &mut standalone
                } else {
                    &mut merged_source
                        .insert((chapter_download_dir.clone(), opened))
                        .1
                }
            };

            let img_names = cached
                .chapters
                .pages(
                    &mut cached.archive,
                    &cached.all_img_names,
                    comic.id,
                    chapter_info,
                )
                .with_context(|| {
                    format!(
                        "无法读取来源归档 {} 中的章节 {}",
                        chapter_download_dir.display(),
                        chapter_info.chapter_id
                    )
                })?;
            ensure!(
                !img_names.is_empty(),
                "章节 {} 没有可归档的页面",
                chapter_info.chapter_title
            );
            total_pages += i64::try_from(img_names.len()).unwrap_or(0);

            for (page_idx, entry_name) in img_names.iter().enumerate() {
                let ext = Path::new(entry_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("jpg")
                    .to_lowercase();
                let target_entry_name = if total_chapters == 1 {
                    format!("{:04}.{ext}", page_idx + 1)
                } else {
                    format!("{chapter_dir_name}/{:04}.{ext}", page_idx + 1)
                };
                let size = match cached.pages.get(entry_name) {
                    Some(size) => Some(*size),
                    None => crate::page_size::size_from_archive(&mut cached.archive, entry_name),
                };
                if let Some(size) = size {
                    merged_page_sizes.insert(target_entry_name.clone(), size);
                }

                let mut entry = cached
                    .archive
                    .by_name(entry_name)
                    .context(format!("读取原章节图片`{entry_name}`失败"))?;
                crate::zip_limits::ensure_archive_entry_size(&entry, entry_name)?;
                zip_writer
                    .start_file(&target_entry_name, crate::zip_limits::image_entry_options())
                    .context(format!("在合并CBZ创建条目`{target_entry_name}`失败"))?;
                std::io::copy(&mut entry, &mut zip_writer)
                    .context(format!("将图片写入合并CBZ条目`{target_entry_name}`失败"))?;
            }
        } else if source_type.is_dir() {
            let image_paths = crate::comic_scanner::collect_page_images(chapter_download_dir)?;
            ensure!(
                !image_paths.is_empty(),
                "章节 {} 没有可归档的页面",
                chapter_info.chapter_title
            );
            total_pages += i64::try_from(image_paths.len()).unwrap_or(0);

            for (page_idx, img_path) in image_paths.into_iter().enumerate() {
                let ext = img_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("jpg")
                    .to_lowercase();
                let target_entry_name = if total_chapters == 1 {
                    format!("{:04}.{ext}", page_idx + 1)
                } else {
                    format!("{chapter_dir_name}/{:04}.{ext}", page_idx + 1)
                };

                crate::zip_limits::ensure_entry_size(&img_path)?;
                let mut file = std::fs::File::open(&img_path)
                    .context(format!("打开图片`{}`失败", img_path.display()))?;
                // 同 package.rs：同一句柄先读文件头记尺寸，复位后整文件复制
                if let Some(size) = crate::page_size::size_from_opened_file(&mut file) {
                    merged_page_sizes.insert(target_entry_name.clone(), size);
                }
                zip_writer
                    .start_file(&target_entry_name, crate::zip_limits::image_entry_options())
                    .context(format!("在合并CBZ创建条目`{target_entry_name}`失败"))?;
                std::io::copy(&mut file, &mut zip_writer)
                    .context(format!("将图片写入合并CBZ条目`{target_entry_name}`失败"))?;
            }
        } else {
            return Err(anyhow!(
                "不支持的章节来源 {}",
                chapter_download_dir.display()
            ));
        }

        on_progress(u32::try_from(chapter_idx + 1).unwrap_or(u32::MAX));
    }
    // 必须先释放所有源归档读句柄，否则原位重写时 FUSE 触发 ETXTBSY。
    drop(merged_source);

    crate::page_size::write_pages_entry(&mut zip_writer, merged_page_sizes)
        .context("在合并CBZ写入`pages.json`失败")?;

    // 图片写完后才能确定总页数：在归档尾部补写 ComicInfo.xml（阅读器按名称查找，位置无关）。
    // 合并包在第三方阅读器里是"一本书一话"，PageCount 取整本页数。
    let mut merged_comic_info = ComicInfo::from(comic, downloaded_chapter_infos[0]);
    merged_comic_info.title = comic.name.clone();
    merged_comic_info.number = None;
    merged_comic_info.count = i64::try_from(total_chapters).unwrap_or(i64::MAX).into();
    merged_comic_info.page_count = total_pages.into();
    let comic_info_xml = merged_comic_info.to_xml_string();
    zip_writer
        .start_file("ComicInfo.xml", SimpleFileOptions::default())
        .context("在合并CBZ创建`ComicInfo.xml`条目失败")?;
    zip_writer
        .write_all(comic_info_xml.as_bytes())
        .context("写入`ComicInfo.xml`失败")?;

    if let Some(receipt) = receipt {
        zip_writer.start_file(ARCHIVE_RECEIPT_ENTRY, SimpleFileOptions::default())?;
        zip_writer.write_all(receipt.as_bytes())?;
    }

    let mut buffered = zip_writer
        .finish()
        .context(format!("关闭临时合并CBZ`{}`失败", temp_path.display()))?;
    buffered
        .flush()
        .context(format!("刷写临时合并CBZ缓冲`{}`失败", temp_path.display()))?;
    let zip_file = buffered
        .into_inner()
        .map_err(|err| err.into_error())
        .context(format!("提取临时合并CBZ句柄`{}`失败", temp_path.display()))?;
    zip_file
        .sync_all()
        .context(format!("同步临时合并CBZ`{}`失败", temp_path.display()))?;
    // 见 download_manager/package.rs：公共存储上打开中的文件不能改名
    drop(zip_file);

    // 阅读器读句柄由 atomic_fs 的提交钩子在替换锁内释放（见 download_manager/package.rs）
    check_root()?;
    if let Err(err) = atomic_fs::commit_file_checked(&temp_path, save_path, |existing| {
        validate_merge_target(comic, &downloaded_chapter_infos, existing)
    }) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err).context(format!("提交合并CBZ`{}`失败", save_path.display()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::write_merged_cbz_archive;
    use crate::types::{ChapterInfo, Comic};
    use std::{
        io::{Read, Write},
        path::Path,
    };
    use zip::{write::SimpleFileOptions, ZipWriter};

    /// 合并时条目会改名（`0001.png` -> `[01] 第1话/0001.png`），尺寸表必须跟着改名，
    /// 否则阅读器拿到的键一个都对不上，整本退回逐页现算。
    #[test]
    fn merged_archive_carries_page_sizes_under_renamed_entries() {
        let test_dir = std::env::temp_dir().join(format!("jm_pages_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&test_dir).unwrap();

        let png = |width: u32, height: u32| {
            let mut bytes = Vec::new();
            image::RgbImage::new(width, height)
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            bytes
        };

        // 两话才有 `[NN] 标题/` 前缀，单话平铺时改名与不改名是同一个键，测不出问题
        let write_chapter = |file_name: &str, chapter_id: i64, width: u32, height: u32| {
            let path = test_dir.join(file_name);
            let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
            let mut pages = std::collections::BTreeMap::new();
            pages.insert(
                "0001.png".to_string(),
                crate::types::PageSize { width, height },
            );
            crate::page_size::write_pages_entry(&mut zip, pages).unwrap();
            zip.start_file("0001.png", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&png(width, height)).unwrap();
            zip.finish().unwrap();
            ChapterInfo {
                chapter_id,
                chapter_title: format!("第{chapter_id}话"),
                order: chapter_id,
                is_downloaded: Some(true),
                chapter_download_dir: Some(path),
            }
        };
        let ch1 = write_chapter("ch1.cbz", 1, 600, 900);
        let ch2 = write_chapter("ch2.cbz", 2, 800, 1200);

        let comic = Comic {
            id: 999,
            name: "尺寸书".to_string(),
            chapter_infos: vec![ch1.clone(), ch2.clone()],
            ..Comic::default()
        };
        let save_path = test_dir.join("尺寸书.cbz");
        write_merged_cbz_archive(&comic, &[&ch1, &ch2], &save_path, |_| {}).unwrap();

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&save_path).unwrap()).unwrap();
        let entry_names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        assert!(
            entry_names.contains(&"[01] 第1话/0001.png".to_string()),
            "{entry_names:?}"
        );
        assert!(entry_names.contains(&crate::page_size::PAGES_ENTRY.to_string()));

        let cached = crate::page_size::read_pages_entry(&mut archive);
        // 键必须跟着改名，否则阅读器一个都命中不了
        assert_eq!(
            cached.get("[01] 第1话/0001.png").map(|size| size.width),
            Some(600)
        );
        assert_eq!(
            cached.get("[02] 第2话/0001.png").map(|size| size.height),
            Some(1200)
        );
        // 源归档里的旧键（`0001.png`）不能留在合并结果里：它不对应任何条目，
        // 还会在两张表合并时盖掉真正的键
        assert!(!cached.contains_key("0001.png"));

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn merge_cbz_combines_chapters_into_single_archive_preserving_sources() {
        let test_dir = std::env::temp_dir().join(format!("jm_merge_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&test_dir).unwrap();

        let ch1_cbz_path = test_dir.join("ch1.cbz");
        let ch2_cbz_path = test_dir.join("ch2.cbz");

        // Create mock ch1.cbz
        {
            let file = std::fs::File::create(&ch1_cbz_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("0001.jpg", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"fake image 1").unwrap();
            zip.finish().unwrap();
        }

        // Create mock ch2.cbz
        {
            let file = std::fs::File::create(&ch2_cbz_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("0001.png", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"fake image 2").unwrap();
            zip.finish().unwrap();
        }

        let ch1 = ChapterInfo {
            chapter_id: 101,
            chapter_title: "第1话".to_string(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(ch1_cbz_path.clone()),
        };
        let ch2 = ChapterInfo {
            chapter_id: 102,
            chapter_title: "第2话".to_string(),
            order: 2,
            is_downloaded: Some(true),
            chapter_download_dir: Some(ch2_cbz_path.clone()),
        };

        let comic = Comic {
            id: 1234,
            name: "测试漫画".to_string(),
            chapter_infos: vec![
                ch1.clone(),
                ch2.clone(),
                ChapterInfo {
                    chapter_id: 103,
                    chapter_title: "第3话".into(),
                    order: 3,
                    is_downloaded: Some(false),
                    chapter_download_dir: None,
                },
            ],
            ..Comic::default()
        };

        let before1 = std::fs::read(&ch1_cbz_path).unwrap();
        let before2 = std::fs::read(&ch2_cbz_path).unwrap();
        let save_path = test_dir.join("测试漫画.cbz");
        let mut progress_count = 0;
        write_merged_cbz_archive(&comic, &[&ch2, &ch1], &save_path, |p| {
            progress_count = p;
        })
        .unwrap();

        assert_eq!(progress_count, 2);
        assert!(save_path.is_file());

        // 原章节文件必须保留 (2不需要：不删除原分话文件)
        assert!(ch1_cbz_path.is_file());
        assert!(ch2_cbz_path.is_file());

        let file = std::fs::File::open(&save_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let entry_names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();

        assert!(entry_names.contains(&"ComicInfo.xml".to_string()));
        assert!(entry_names.contains(&"元数据.json".to_string()));
        assert!(entry_names.contains(&"[01] 第1话/0001.jpg".to_string()));
        assert!(entry_names.contains(&"[02] 第2话/0001.png".to_string()));
        let mut metadata = String::new();
        archive
            .by_name("元数据.json")
            .unwrap()
            .read_to_string(&mut metadata)
            .unwrap();
        let metadata: serde_json::Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(metadata["chapterInfos"].as_array().unwrap().len(), 2);
        assert_eq!(metadata["chapterInfos"][0]["chapterId"], 101);
        let mut xml = String::new();
        archive
            .by_name("ComicInfo.xml")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert!(xml.contains("<Count>2</Count>"));
        assert_eq!(std::fs::read(&ch1_cbz_path).unwrap(), before1);
        assert_eq!(std::fs::read(&ch2_cbz_path).unwrap(), before2);

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn merge_allows_single_chapter_but_rejects_cross_comic_and_source_replacement() {
        let root = std::env::temp_dir().join(format!("jm-merge-guards-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let make = |path: &Path, comic_id: i64, chapter_id: i64| {
            let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
            zip.start_file("chapter.json", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(
                serde_json::to_string(
                    &serde_json::json!({"comicId":comic_id,"chapterId":chapter_id}),
                )
                .unwrap()
                .as_bytes(),
            )
            .unwrap();
            zip.start_file("元数据.json", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(
                serde_json::to_string(&serde_json::json!({"id":comic_id}))
                    .unwrap()
                    .as_bytes(),
            )
            .unwrap();
            zip.start_file("0001.png", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"page").unwrap();
            zip.finish().unwrap();
        };
        let a = root.join("a.cbz");
        let b = root.join("b.cbz");
        make(&a, 10, 101);
        make(&b, 11, 102);
        let ch1 = ChapterInfo {
            chapter_id: 101,
            chapter_title: "one".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(a.clone()),
        };
        let mut ch2 = ChapterInfo {
            chapter_id: 102,
            chapter_title: "two".into(),
            order: 2,
            is_downloaded: Some(true),
            chapter_download_dir: Some(b.clone()),
        };
        let comic = Comic {
            id: 10,
            chapter_infos: vec![ch1.clone(), ch2.clone()],
            ..Comic::default()
        };
        let output = root.join("merged.cbz");
        // 单话写入是合法操作（单话漫画的自动整合路径）
        assert!(write_merged_cbz_archive(&comic, &[&ch1], &output, |_| {}).is_ok());
        assert!(output.exists());
        // 跨漫画来源必须拒绝（b 属于漫画 11）
        assert!(write_merged_cbz_archive(&comic, &[&ch1, &ch2], &output, |_| {}).is_err());
        // 两个话指向同一份独立章节文件必须拒绝
        make(&b, 10, 102);
        let source = std::fs::read(&a).unwrap();
        assert!(write_merged_cbz_archive(&comic, &[&ch1, &ch2], &a, |_| {}).is_err());
        assert_eq!(std::fs::read(&a).unwrap(), source);
        ch2.chapter_download_dir = Some(a.clone());
        assert!(write_merged_cbz_archive(&comic, &[&ch1, &ch2], &output, |_| {}).is_err());
        ch2.chapter_download_dir = Some(b);
        // 目标已被其他漫画占用必须拒绝
        make(&output, 99, 999);
        let unrelated = std::fs::read(&output).unwrap();
        assert!(write_merged_cbz_archive(&comic, &[&ch1, &ch2], &output, |_| {}).is_err());
        assert_eq!(std::fs::read(&output).unwrap(), unrelated);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remerge_from_merged_archive_slices_each_chapter_once() {
        let root = std::env::temp_dir().join(format!("jm-remerge-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let make = |path: &Path, comic_id: i64, chapter_id: i64, page: &str| {
            let mut zip = ZipWriter::new(std::fs::File::create(path).unwrap());
            zip.start_file("chapter.json", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(
                serde_json::to_string(
                    &serde_json::json!({"comicId":comic_id,"chapterId":chapter_id}),
                )
                .unwrap()
                .as_bytes(),
            )
            .unwrap();
            zip.start_file("0001.png", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(page.as_bytes()).unwrap();
            zip.finish().unwrap();
        };
        let ch1_path = root.join("ch1.cbz");
        let ch2_path = root.join("ch2.cbz");
        let ch3_path = root.join("ch3.cbz");
        make(&ch1_path, 10, 101, "p1");
        make(&ch2_path, 10, 102, "p2");
        make(&ch3_path, 10, 103, "p3");
        let chapter = |id: i64, title: &str, order: i64, dir: &Path| ChapterInfo {
            chapter_id: id,
            chapter_title: title.into(),
            order,
            is_downloaded: Some(true),
            chapter_download_dir: Some(dir.to_path_buf()),
        };
        let ch1 = chapter(101, "one", 1, &ch1_path);
        let ch2 = chapter(102, "two", 2, &ch2_path);
        let ch3 = chapter(103, "three", 3, &ch3_path);
        let comic = Comic {
            id: 10,
            chapter_infos: vec![ch1.clone(), ch2.clone(), ch3.clone()],
            ..Comic::default()
        };

        let merged_path = root.join("整本.cbz");
        write_merged_cbz_archive(&comic, &[&ch1, &ch2], &merged_path, |_| {}).unwrap();

        // 更新场景：ch1/ch2 的来源已变成整本归档（无 chapter.json），ch3 是新增的独立章节
        let ch1_in_book = chapter(101, "one", 1, &merged_path);
        let ch2_in_book = chapter(102, "two", 2, &merged_path);
        let final_path = root.join("整本-更新.cbz");
        write_merged_cbz_archive(
            &comic,
            &[&ch1_in_book, &ch2_in_book, &ch3],
            &final_path,
            |_| {},
        )
        .unwrap();

        let file = std::fs::File::open(&final_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let entry_names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        let count_prefix =
            |prefix: &str| entry_names.iter().filter(|n| n.starts_with(prefix)).count();
        assert_eq!(
            count_prefix("[01] "),
            1,
            "第1话页面不能重复: {entry_names:?}"
        );
        assert_eq!(
            count_prefix("[02] "),
            1,
            "第2话页面不能重复: {entry_names:?}"
        );
        assert_eq!(
            count_prefix("[03] "),
            1,
            "第3话页面不能重复: {entry_names:?}"
        );
        let metadata = {
            let mut text = String::new();
            archive
                .by_name("元数据.json")
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        let metadata: serde_json::Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(metadata["chapterInfos"].as_array().unwrap().len(), 3);
        drop(archive);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn single_chapter_comic_can_rewrite_its_own_merged_archive_in_place() {
        // 单话本子下载后会被自动整理成整本归档（无 chapter.json）。
        // 再次「整理为整本」时目标就是同一路径，此时不能因为没有章节身份而拒绝。
        let root = std::env::temp_dir().join(format!("jm-remerge-self-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("ch1.cbz");
        let mut zip = ZipWriter::new(std::fs::File::create(&source).unwrap());
        zip.start_file("chapter.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"comicId":10,"chapterId":101}"#).unwrap();
        zip.start_file("0001.png", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"page").unwrap();
        zip.finish().unwrap();
        let ch1 = ChapterInfo {
            chapter_id: 101,
            chapter_title: "one".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(source.clone()),
        };
        let comic = Comic {
            id: 10,
            name: "单话本".into(),
            chapter_infos: vec![ch1.clone()],
            ..Comic::default()
        };
        let merged = root.join("单话本.cbz");
        write_merged_cbz_archive(&comic, &[&ch1], &merged, |_| {}).unwrap();

        let before = std::fs::read(&merged).unwrap();
        let mut empty = ZipWriter::new(std::fs::File::create(&source).unwrap());
        empty
            .start_file("chapter.json", SimpleFileOptions::default())
            .unwrap();
        empty
            .write_all(br#"{"comicId":10,"chapterId":101}"#)
            .unwrap();
        drop(empty.finish().unwrap());
        assert!(write_merged_cbz_archive(&comic, &[&ch1], &merged, |_| {}).is_err());
        let empty_dir = root.join("empty");
        std::fs::create_dir(&empty_dir).unwrap();
        let empty_chapter = ChapterInfo {
            chapter_download_dir: Some(empty_dir),
            ..ch1.clone()
        };
        assert!(write_merged_cbz_archive(&comic, &[&empty_chapter], &merged, |_| {}).is_err());
        assert_eq!(std::fs::read(&merged).unwrap(), before);

        // 书库扫描后该话指向整本归档，原位再整理一次必须成功
        let in_book = ChapterInfo {
            chapter_download_dir: Some(merged.clone()),
            ..ch1.clone()
        };
        write_merged_cbz_archive(&comic, &[&in_book], &merged, |_| {}).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&merged).unwrap()).unwrap();
        assert!(archive.by_name("0001.png").is_ok());
        drop(archive);

        // 其他漫画的同名归档仍不能被覆盖
        let foreign = root.join("foreign.cbz");
        let mut zip = ZipWriter::new(std::fs::File::create(&foreign).unwrap());
        zip.start_file("元数据.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(br#"{"id":99}"#).unwrap();
        zip.finish().unwrap();
        let foreign_chapter = ChapterInfo {
            chapter_download_dir: Some(foreign.clone()),
            ..ch1.clone()
        };
        assert!(write_merged_cbz_archive(&comic, &[&foreign_chapter], &foreign, |_| {}).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn standalone_chapter_handles_are_released_as_each_chapter_finishes() {
        let root = std::env::temp_dir().join(format!("jm-fd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let mut comic = Comic {
            id: 20,
            name: "长篇".into(),
            ..Comic::default()
        };
        for order in 1..=16 {
            let path = root.join(format!("{order}.cbz"));
            let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
            zip.start_file("chapter.json", SimpleFileOptions::default())
                .unwrap();
            serde_json::to_writer(
                &mut zip,
                &serde_json::json!({"comicId":20,"chapterId":order}),
            )
            .unwrap();
            zip.start_file("1.jpg", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"page").unwrap();
            zip.finish().unwrap();
            comic.chapter_infos.push(ChapterInfo {
                chapter_id: order,
                order,
                chapter_title: order.to_string(),
                chapter_download_dir: Some(path),
                is_downloaded: Some(true),
            });
        }
        let target = root.join("book.cbz");
        let chapters: Vec<_> = comic.chapter_infos.iter().collect();
        write_merged_cbz_archive(&comic, &chapters, &target, |done| {
            let path = chapters[done as usize - 1]
                .chapter_download_dir
                .as_ref()
                .unwrap();
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(path)
                    .unwrap();
            }
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                let canonical = path.canonicalize().unwrap();
                assert!(!std::fs::read_dir("/proc/self/fd")
                    .unwrap()
                    .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
                    .any(|opened| opened == canonical));
            }
            assert!(path.is_file());
        })
        .unwrap();
        assert_eq!(
            crate::comic_scanner::read_merged_archive_identity(&target)
                .unwrap()
                .unwrap()
                .1
                .len(),
            16
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn single_chapter_rewrite_refuses_archive_that_still_holds_other_chapters() {
        // 站点下架章节后本地只剩一话，但整本归档里还留着其他话的页面：
        // 原位重写会永久丢掉那些页面，必须拒绝。
        let root = std::env::temp_dir().join(format!("jm-remerge-wide-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let merged = root.join("多话本.cbz");
        let mut zip = ZipWriter::new(std::fs::File::create(&merged).unwrap());
        zip.start_file("元数据.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            serde_json::to_string(&serde_json::json!({
                "id": 20,
                "name": "多话本",
                "chapterInfos": [
                    {"chapterId": 201, "chapterTitle": "一", "order": 1},
                    {"chapterId": 202, "chapterTitle": "二", "order": 2}
                ]
            }))
            .unwrap()
            .as_bytes(),
        )
        .unwrap();
        zip.start_file("[01] 一/0001.png", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"page1").unwrap();
        zip.start_file("[02] 二/0001.png", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"page2").unwrap();
        zip.finish().unwrap();

        let only_first = ChapterInfo {
            chapter_id: 201,
            chapter_title: "一".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(merged.clone()),
        };
        let comic = Comic {
            id: 20,
            name: "多话本".into(),
            chapter_infos: vec![only_first.clone()],
            ..Comic::default()
        };
        assert!(write_merged_cbz_archive(&comic, &[&only_first], &merged, |_| {}).is_err());
        // 归档原样保留，第二话页面还在
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&merged).unwrap()).unwrap();
        assert!(archive.by_name("[02] 二/0001.png").is_ok());
        drop(archive);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn commit_rechecks_a_wider_target_even_when_it_is_not_a_source() {
        let root = std::env::temp_dir().join(format!("jm-target-race-{}", uuid::Uuid::new_v4()));
        let source_one = root.join("chapter-one");
        let source_two = root.join("chapter-two");
        std::fs::create_dir_all(&source_one).unwrap();
        std::fs::create_dir_all(&source_two).unwrap();
        std::fs::write(source_one.join("0001.png"), b"old chapter one").unwrap();
        std::fs::write(source_two.join("0001.png"), b"independent chapter two").unwrap();
        let one = ChapterInfo {
            chapter_id: 201,
            chapter_title: "一".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(source_one),
        };
        let two = ChapterInfo {
            chapter_id: 202,
            chapter_title: "二".into(),
            order: 2,
            is_downloaded: Some(true),
            chapter_download_dir: Some(source_two),
        };
        let comic = Comic {
            id: 20,
            name: "多话本".into(),
            chapter_infos: vec![one.clone(), two.clone()],
            ..Comic::default()
        };
        let old = root.join("old.cbz");
        let target = root.join("多话本.cbz");
        write_merged_cbz_archive(&comic, &[&one, &two], &old, |_| {}).unwrap();
        let wide_bytes = std::fs::read(&old).unwrap();

        std::fs::write(&target, &wide_bytes).unwrap();
        let error = write_merged_cbz_archive(&comic, &[&two], &target, |_| {}).unwrap_err();
        assert!(format!("{error:#}").contains("本次未整理的话"));
        assert_eq!(std::fs::read(&target).unwrap(), wide_bytes);

        std::fs::remove_file(&target).unwrap();
        write_merged_cbz_archive(&comic, &[&two], &target, |_| {}).unwrap();
        let mut replaced_before_commit = false;
        let error = write_merged_cbz_archive(&comic, &[&two], &target, |_| {
            let _guard = crate::atomic_fs::commit_guard(&target);
            std::fs::write(&target, &wide_bytes).unwrap();
            replaced_before_commit = true;
        })
        .unwrap_err();
        assert!(replaced_before_commit);
        assert!(format!("{error:#}").contains("拒绝替换已有文件"));
        assert!(format!("{error:#}").contains("本次未整理的话"));
        assert_eq!(std::fs::read(&target).unwrap(), wide_bytes);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merged_cbz_reslice_uses_archived_orders_when_remote_order_shifts() {
        use std::io::Read as _;
        let root = std::env::temp_dir().join(format!("jm-remerge-order-{}", uuid::Uuid::new_v4()));
        let prequel_dir = root.join("chapter_300");
        std::fs::create_dir_all(&prequel_dir).unwrap();
        std::fs::write(prequel_dir.join("0001.png"), b"new-ch0-p1").unwrap();

        let merged = root.join("多话本.cbz");
        let old_comic = Comic {
            id: 30,
            name: "多话本".into(),
            chapter_infos: vec![
                ChapterInfo {
                    chapter_id: 301,
                    chapter_title: "一".into(),
                    order: 1,
                    is_downloaded: Some(true),
                    chapter_download_dir: None,
                },
                ChapterInfo {
                    chapter_id: 302,
                    chapter_title: "二".into(),
                    order: 2,
                    is_downloaded: Some(true),
                    chapter_download_dir: None,
                },
            ],
            ..Comic::default()
        };
        let mut zip = ZipWriter::new(std::fs::File::create(&merged).unwrap());
        zip.start_file("元数据.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&serde_json::to_vec(&old_comic).unwrap())
            .unwrap();
        zip.start_file("[01] 一/0001.png", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"old-ch1-p1").unwrap();
        zip.start_file("[02] 二/0001.png", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"old-ch2-p1").unwrap();
        zip.finish().unwrap();

        // 远端插入了序章 300，使原第 1/2 话在新列表里分别偏移到 order 2/3。
        let ch300 = ChapterInfo {
            chapter_id: 300,
            chapter_title: "零".into(),
            order: 1,
            is_downloaded: Some(true),
            chapter_download_dir: Some(prequel_dir),
        };
        let ch301 = ChapterInfo {
            chapter_id: 301,
            chapter_title: "一".into(),
            order: 2,
            is_downloaded: Some(true),
            chapter_download_dir: Some(merged.clone()),
        };
        let ch302 = ChapterInfo {
            chapter_id: 302,
            chapter_title: "二".into(),
            order: 3,
            is_downloaded: Some(true),
            chapter_download_dir: Some(merged.clone()),
        };
        let comic = Comic {
            id: 30,
            name: "多话本".into(),
            chapter_infos: vec![ch300.clone(), ch301.clone(), ch302.clone()],
            ..Comic::default()
        };

        write_merged_cbz_archive(&comic, &[&ch300, &ch301, &ch302], &merged, |_| {}).unwrap();

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&merged).unwrap()).unwrap();
        let read_entry = |arch: &mut zip::ZipArchive<std::fs::File>, name: &str| {
            let mut buf = Vec::new();
            arch.by_name(name).unwrap().read_to_end(&mut buf).unwrap();
            buf
        };
        assert_eq!(read_entry(&mut archive, "[01] 零/0001.png"), b"new-ch0-p1");
        assert_eq!(read_entry(&mut archive, "[02] 一/0001.png"), b"old-ch1-p1");
        assert_eq!(read_entry(&mut archive, "[03] 二/0001.png"), b"old-ch2-p1");
        drop(archive);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merge_rejects_negative_or_over_six_digit_chapter_orders() {
        let root = std::env::temp_dir().join(format!("jm-merge-order-{}", uuid::Uuid::new_v4()));
        let ch_dir = root.join("ch");
        std::fs::create_dir_all(&ch_dir).unwrap();
        std::fs::write(ch_dir.join("0001.png"), b"img").unwrap();
        let target = root.join("merged.cbz");

        for bad_order in [-1_i64, 1_000_000_i64] {
            let ch = ChapterInfo {
                chapter_id: 1,
                chapter_title: "异常序号".into(),
                order: bad_order,
                is_downloaded: Some(true),
                chapter_download_dir: Some(ch_dir.clone()),
            };
            let comic = Comic {
                id: 99,
                name: "越界测试".into(),
                chapter_infos: vec![ch.clone()],
                ..Comic::default()
            };
            let err = write_merged_cbz_archive(&comic, &[&ch], &target, |_| {}).unwrap_err();
            assert!(err.to_string().contains("超出合并归档可表示范围"), "{err}");
            assert!(!target.exists());
        }

        std::fs::remove_dir_all(root).unwrap();
    }
}

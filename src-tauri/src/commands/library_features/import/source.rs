use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};

use crate::comic_scanner::{collect_page_images, inspect_cbz_chapters, is_page_image};
use crate::extensions::{PathIsCbz, PathIsImg};
use crate::image_data::MAX_PAGE_BYTES;
use crate::types::{ChapterInfo, Comic, ComicInfo};
use crate::utils;

use super::{ImportOutcome, MAX_PAGES};

const MAX_CBZ_IMPORT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

struct StagingDir(PathBuf);

impl StagingDir {
    fn new(download_dir: &Path) -> anyhow::Result<Self> {
        let parent = utils::create_dir_all_beneath(download_dir, Path::new("本地导入"))?;
        let path = parent.join(format!(".import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn target(&self, id: i64) -> PathBuf {
        self.0.with_file_name(format!("local-{}", -id))
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %self.0.display(), %error, "清理导入暂存目录失败");
            }
        }
    }
}

pub(super) struct StagedImport {
    staging: StagingDir,
    id: i64,
    archive_name: Option<std::ffi::OsString>,
}

impl StagedImport {
    pub(super) fn id(&self) -> i64 {
        self.id
    }

    pub(super) fn book_path(&self) -> PathBuf {
        self.staging.target(self.id)
    }

    pub(super) fn archive_path(&self) -> Option<PathBuf> {
        self.archive_name
            .as_ref()
            .map(|name| self.book_path().join(name))
    }

    /// 调用方持有配置提交锁和 catalog 锁。只改名本次创建的隐藏目录。
    pub(super) fn publish(&self) -> anyhow::Result<Option<PathBuf>> {
        let target = self.book_path();
        if target.try_exists()? {
            existing_import(&target, self.id)?;
            return Ok(None);
        }
        std::fs::rename(&self.staging.0, &target).context("发布导入漫画失败")?;
        if let Err(error) = self.verify_published(&target) {
            let error = error.context("核对已发布的导入文件失败");
            return Err(match self.rollback(&target) {
                Ok(()) => error,
                Err(rollback) => error.context(format!("{rollback:#}")),
            });
        }
        Ok(Some(target))
    }

    fn verify_published(&self, target: &Path) -> anyhow::Result<()> {
        let metadata_path = target.join("元数据.json");
        let json = std::fs::read_to_string(&metadata_path)
            .with_context(|| format!("读取元数据`{}`失败", metadata_path.display()))?;
        let comic: Comic = serde_json::from_str(&json).context("解析已发布的导入元数据失败")?;
        ensure!(comic.id == self.id, "已发布漫画的编号与导入内容不匹配");
        if let Some(name) = &self.archive_name {
            let archive = target.join(name);
            // 完整归档已在锁外校验，此处实际读取以确认最终文件名可用。
            std::fs::File::open(&archive)
                .and_then(|mut file| file.read_exact(&mut [0]))
                .with_context(|| format!("读取归档`{}`失败", archive.display()))?;
        }
        Ok(())
    }

    pub(super) fn rollback(&self, target: &Path) -> anyhow::Result<()> {
        std::fs::rename(target, &self.staging.0)
            .with_context(|| format!("回退导入目录 `{}` 失败", target.display()))
    }
}

fn sorted_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        ensure!(
            !entry.file_type()?.is_symlink(),
            "导入目录包含链接，请选择普通文件夹"
        );
        files.push(entry.path());
    }
    files.sort_by(|a, b| utils::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok(files)
}

fn fingerprint_to_id(fingerprint: md5::Context) -> anyhow::Result<i64> {
    let key = format!("{:x}", fingerprint.finalize());
    Ok(-i64::from_str_radix(&key[..13], 16)?.max(1))
}

fn copy_file_with_md5(source: &Path, dest: &Path) -> anyhow::Result<i64> {
    let metadata = std::fs::metadata(source)?;
    ensure!(metadata.len() <= MAX_CBZ_IMPORT_BYTES, "归档文件超过 2 GB");
    let mut src = std::fs::File::open(source)?;
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    let mut fingerprint = md5::Context::new();
    let mut buffer = [0_u8; 65536];
    let mut total_written: u64 = 0;
    loop {
        let count = src.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total_written += count as u64;
        ensure!(total_written <= MAX_CBZ_IMPORT_BYTES, "归档文件超过 2 GB");
        fingerprint.consume(&buffer[..count]);
        dst.write_all(&buffer[..count])?;
    }
    dst.flush()?;
    drop(dst);
    fingerprint_to_id(fingerprint)
}

fn image_folder_id(source: &Path) -> anyhow::Result<i64> {
    let mut fingerprint = md5::Context::new();
    for entry in walkdir::WalkDir::new(source)
        .max_depth(2)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .take(MAX_PAGES + 1)
    {
        let entry = entry?;
        ensure!(!entry.file_type().is_symlink(), "源目录包含链接");
        if entry.file_type().is_file() && (entry.path().is_img() || entry.path().is_cbz()) {
            let metadata = entry.metadata()?;
            fingerprint.consume(
                entry
                    .path()
                    .strip_prefix(source)?
                    .to_string_lossy()
                    .as_bytes(),
            );
            ensure!(metadata.len() <= MAX_CBZ_IMPORT_BYTES, "导入文件过大");
            let mut file = std::fs::File::open(entry.path())?;
            let mut buffer = [0_u8; 65536];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                fingerprint.consume(&buffer[..count]);
            }
        }
    }
    fingerprint_to_id(fingerprint)
}

pub(super) fn stage_cbz(source: &Path, download_dir: &Path) -> anyhow::Result<ImportOutcome> {
    let staging = StagingDir::new(download_dir)?;
    let title = format!(
        "第1话 {}",
        source.file_stem().unwrap_or_default().to_string_lossy()
    );
    // 本地导入分配新 ID，文件名不能沿用源归档的 JM 身份标记。
    let file_title = utils::filename_filter(&title.replace("[JM", "[JM "));
    let staged_cbz = staging.0.join(format!("{file_title}.cbz"));
    // 单个 CBZ 在锁外完成拷贝与流式 MD5 计算（单遍读盘），并一次性验证结构与提取轻量元数据。
    let id = copy_file_with_md5(source, &staged_cbz)?;
    let summary = validate_cbz_and_extract_metadata(&staged_cbz)?;
    let target = staging.target(id);
    if target.try_exists()? {
        return existing_import(&target, id);
    }

    let default_name = source
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("本地漫画")
        .to_owned();
    let (name, author, tags) = match summary {
        Some((parsed_name, parsed_author, parsed_tags)) => (
            parsed_name.unwrap_or(default_name),
            parsed_author,
            parsed_tags,
        ),
        None => (default_name, vec!["本地导入".into()], Vec::new()),
    };

    let chapters = inspect_cbz_chapters(&staged_cbz)?;
    let chapter_infos = if chapters.is_empty() {
        vec![ChapterInfo {
            chapter_id: id - 1,
            chapter_title: title,
            order: 1,
            is_downloaded: None,
            chapter_download_dir: None,
        }]
    } else {
        chapters
            .into_iter()
            .enumerate()
            .map(|(idx, (order, chapter_title))| ChapterInfo {
                chapter_id: id.saturating_sub(i64::try_from(idx + 1).unwrap_or(i64::MAX)),
                chapter_title,
                order,
                is_downloaded: None,
                chapter_download_dir: None,
            })
            .collect()
    };

    let comic = Comic {
        id,
        name,
        author,
        tags,
        chapter_infos,
        ..Comic::default()
    };
    comic.save_comic_metadata(Some(&staging.0))?;
    Ok(ImportOutcome::Staged(StagedImport {
        staging,
        id,
        archive_name: staged_cbz.file_name().map(ToOwned::to_owned),
    }))
}

pub(super) fn stage_image_folder(
    source: &Path,
    download_dir: &Path,
) -> anyhow::Result<ImportOutcome> {
    let source = std::fs::canonicalize(source).context("源文件不存在或无法访问")?;
    if std::fs::canonicalize(download_dir).is_ok_and(|root| source.starts_with(root)) {
        if source.is_dir() {
            let metadata_path = source.join("元数据.json");
            if metadata_path.is_file() {
                let id = readable_comic_id(&metadata_path)?;
                return Ok(ImportOutcome::Existing {
                    id,
                    path: metadata_path,
                    book_path: source,
                });
            }
        }
        return Ok(ImportOutcome::Skipped);
    }

    let id = image_folder_id(&source)?;
    let staging = StagingDir::new(download_dir)?;
    let target = staging.target(id);
    if target.try_exists()? {
        return existing_import(&target, id);
    }
    let mut comic = Comic {
        id,
        name: source
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("本地漫画")
            .to_owned(),
        author: vec!["本地导入".into()],
        ..Comic::default()
    };
    let children = sorted_files(&source)?;
    let groups = if children.iter().any(|path| path.is_file() && path.is_img()) {
        vec![source.clone()]
    } else {
        children
            .into_iter()
            .filter(|path| path.is_dir() || path.is_cbz())
            .collect()
    };
    ensure!(
        !groups.is_empty() && groups.len() <= 1_000,
        "未找到图片、章节文件夹或 CBZ 文件"
    );
    for group in groups {
        let order = i64::try_from(comic.chapter_infos.len() + 1)?;
        let title = format!(
            "第{order}话 {}",
            group.file_stem().unwrap_or_default().to_string_lossy()
        );
        if group.is_file() {
            validate_archive_structure(&group)?;
            std::fs::copy(
                &group,
                staging
                    .0
                    .join(format!("{}.cbz", utils::filename_filter(&title))),
            )?;
        } else {
            let images: Vec<_> = sorted_files(&group)?
                .into_iter()
                .filter(|path| path.is_file() && path.is_img())
                .collect();
            if images.is_empty() {
                continue;
            }
            ensure!(images.len() <= MAX_PAGES, "单章图片过多");
            let chapter_dir = staging.0.join(utils::filename_filter(&title));
            std::fs::create_dir(&chapter_dir)?;
            for (index, image) in images.iter().enumerate() {
                ensure!(
                    std::fs::metadata(image)?.len() <= MAX_PAGE_BYTES,
                    "图片过大：{}",
                    image.display()
                );
                let extension = image.extension().unwrap().to_string_lossy();
                std::fs::copy(
                    image,
                    chapter_dir.join(format!("{:04}.{extension}", index + 1)),
                )?;
            }
        }
        comic.chapter_infos.push(ChapterInfo {
            chapter_id: id - order,
            chapter_title: title,
            order,
            is_downloaded: None,
            chapter_download_dir: None,
        });
    }
    ensure!(!comic.chapter_infos.is_empty(), "未找到可导入的漫画页面");
    comic.save_comic_metadata(Some(&staging.0))?;
    Ok(ImportOutcome::Staged(StagedImport {
        staging,
        id,
        archive_name: None,
    }))
}

fn existing_import(target: &Path, expected_id: i64) -> anyhow::Result<ImportOutcome> {
    let path = target.join("元数据.json");
    let id = readable_comic_id(&path)
        .with_context(|| format!("无法读取已入库的漫画 {}", target.display()))?;
    ensure!(id == expected_id, "已入库漫画的编号与导入内容不匹配");
    Ok(ImportOutcome::Existing {
        id,
        path,
        book_path: target.to_path_buf(),
    })
}

fn readable_comic_id(metadata_path: &Path) -> anyhow::Result<i64> {
    let comic = Comic::from_metadata(metadata_path)?;
    let readable = comic
        .chapter_infos
        .iter()
        .filter_map(|chapter| chapter.chapter_download_dir.as_ref())
        .any(|path| {
            if path.is_file() {
                validate_archive_structure(path).is_ok()
            } else {
                collect_page_images(path).is_ok_and(|pages| !pages.is_empty())
            }
        });
    ensure!(readable, "已入库漫画没有可读取的章节");
    Ok(comic.id)
}

type ImportedComicSummary = (Option<String>, Vec<String>, Vec<String>);

fn extract_comic_summary_from_zip<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
) -> Option<ImportedComicSummary> {
    for metadata_name in ["元数据.json", "metadata.json"] {
        if let Ok(mut entry) = zip.by_name(metadata_name) {
            let declared_size = entry.size();
            if let Ok(content) = crate::image_data::read_limited(
                &mut entry,
                declared_size,
                crate::image_data::MAX_METADATA_BYTES,
            ) {
                if let Ok(comic) = serde_json::from_slice::<Comic>(&content) {
                    return Some((Some(comic.name), comic.author, comic.tags));
                }
            }
        }
    }
    if let Ok(mut entry) = zip.by_name("ComicInfo.xml") {
        let declared_size = entry.size();
        if let Ok(content) = crate::image_data::read_limited(
            &mut entry,
            declared_size,
            crate::image_data::MAX_METADATA_BYTES,
        ) {
            if let Ok(info) = yaserde::de::from_reader::<_, ComicInfo>(content.as_slice()) {
                let authors = if info.writer.is_empty() {
                    Vec::new()
                } else {
                    info.writer
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .collect()
                };
                let tags = if info.tags.is_empty() {
                    Vec::new()
                } else {
                    info.tags.split(',').map(|s| s.trim().to_string()).collect()
                };
                let name = (!info.series.is_empty()).then_some(info.series);
                return Some((name, authors, tags));
            }
        }
    }
    None
}

fn validate_zip_entries<R: Read + Seek>(zip: &mut zip::ZipArchive<R>) -> anyhow::Result<()> {
    ensure!(zip.len() <= MAX_PAGES + 100, "压缩包条目过多");
    let mut pages = 0;
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        ensure!(entry.size() <= MAX_PAGE_BYTES, "压缩包中的文件过大");
        ensure!(
            entry.enclosed_name().is_some(),
            "压缩包包含不安全的文件路径"
        );
        let entry_name = entry.name()?;
        if is_page_image(entry_name.as_ref()) {
            ensure!(entry.size() <= MAX_PAGE_BYTES, "压缩包中的图片过大");
            pages += 1;
        }
    }
    ensure!(pages > 0, "压缩包没有漫画图片");
    Ok(())
}

fn validate_cbz_and_extract_metadata(path: &Path) -> anyhow::Result<Option<ImportedComicSummary>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    validate_zip_entries(&mut zip)?;
    Ok(extract_comic_summary_from_zip(&mut zip))
}

pub(super) fn validate_archive_structure(path: &Path) -> anyhow::Result<()> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    validate_zip_entries(&mut zip)
}

use std::cell::RefCell;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};

use crate::comic_scanner::{collect_page_images, inspect_cbz_chapters, is_page_image};
use crate::extensions::PathIsImg;
use crate::image_data::{self, MAX_PAGE_BYTES};
use crate::types::{ChapterInfo, Comic, ComicInfo};
use crate::utils;

use super::{ImportOutcome, MAX_PAGES};

mod publication;
#[cfg(test)]
pub(super) use publication::force_marker_cleanup_failure;
pub(crate) use publication::recover_interrupted_imports;
use publication::Fingerprint;
pub(super) use publication::Publication;

pub(super) const MAX_CBZ_IMPORT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

struct StagingDir(PathBuf, RefCell<Option<PathBuf>>);

impl StagingDir {
    fn new(download_dir: &Path) -> anyhow::Result<Self> {
        let parent = utils::create_dir_all_beneath(download_dir, Path::new("本地导入"))?;
        let path = parent.join(format!(".import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path)?;
        Ok(Self(path, RefCell::new(None)))
    }

    fn target(&self, id: i64) -> PathBuf {
        self.0.with_file_name(format!("local-{}", -id))
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if let Some(journal) = self.1.get_mut() {
            // 未解决的事务仍需要原暂存路径来区分已移入和外来同名文件。
            if !std::fs::symlink_metadata(journal)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                return;
            }
        }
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
    files: Vec<PathBuf>,
    fingerprints: Vec<Fingerprint>,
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

    pub(super) fn record_file_ownership(
        &self,
        catalog: &mut crate::library_catalog::LibraryCatalog,
    ) {
        let files = self
            .files
            .iter()
            .cloned()
            .chain([PathBuf::from("元数据.json")])
            .zip(self.fingerprints.iter().copied())
            .collect();
        catalog.record_copied_files(self.book_path(), files);
    }

    /// 调用方持有配置提交锁和 catalog 锁，且已在锁外完成文件拷贝和校验。
    pub(super) fn publish(
        &self,
        private_dir: &Path,
        was_removed: bool,
    ) -> anyhow::Result<Option<Publication>> {
        let target = self.book_path();
        if target.join("元数据.json").try_exists()? {
            existing_import(&target, self.id)?;
            return Ok(None);
        }
        let journal = publication::journal_path(&self.staging.0, private_dir)?;
        *self.staging.1.borrow_mut() = Some(journal.clone());
        let mut publication = Publication::reserve(
            &self.staging.0,
            target,
            &self.files,
            &self.fingerprints,
            journal,
            was_removed,
        )?;
        if let Err(error) = publication.move_files(&self.staging.0, self.id) {
            let error = error.context("核对已发布的导入文件失败");
            return Err(match publication.rollback() {
                Ok(()) => error,
                Err(rollback) => error.context(format!("{rollback:#}")),
            });
        }
        Ok(Some(publication))
    }

    pub(super) fn recover_previous(&self, root: &Path, records_path: &Path) -> anyhow::Result<()> {
        publication::recover_target(&self.book_path(), self.id, root, records_path)
    }

    fn has_existing_book(&self) -> anyhow::Result<bool> {
        let target = self.book_path();
        Ok(!crate::comic_scanner::import_is_pending(&target)?
            && crate::comic_scanner::pending_import_journal(&target)?.is_none()
            && target.join("元数据.json").try_exists()?)
    }

    fn seal(mut self, comic: &Comic) -> anyhow::Result<ImportOutcome> {
        comic.save_comic_metadata(Some(&self.staging.0))?;
        // 摘要在锁外读取已准备文件，恢复时用于核对最终路径的字节身份。
        self.fingerprints = publication::fingerprint_staging(&self.staging.0, &self.files)?;
        Ok(ImportOutcome::Staged(self))
    }
}

fn fingerprint_to_id(fingerprint: md5::Context) -> anyhow::Result<i64> {
    let key = format!("{:x}", fingerprint.finalize());
    Ok(-i64::from_str_radix(&key[..13], 16)?.max(1))
}

/// v0.3 复制导入使用原始 CBZ 全文件内容计算本地作品编号。
pub(in crate::commands::library_features) fn copy_archive_with_content_id(
    source: &Path,
    mut dst: impl Write,
) -> anyhow::Result<i64> {
    let metadata = std::fs::metadata(source)?;
    ensure!(metadata.len() <= MAX_CBZ_IMPORT_BYTES, "归档文件超过 2 GB");
    let mut src = std::fs::File::open(source)?;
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
    fingerprint_to_id(fingerprint)
}

struct ImageChapter {
    directory: PathBuf,
    pages: Vec<(PathBuf, Fingerprint)>,
}

fn verify_image(reader: impl Read, size: u64) -> anyhow::Result<Vec<u8>> {
    let bytes = image_data::read_limited(reader, size, MAX_PAGE_BYTES)?;
    ensure!(bytes.len() as u64 == size, "图片大小与记录不一致");
    image_data::verify_pixels(&bytes, image::guess_format(&bytes)?)?;
    Ok(bytes)
}

fn image_folder(source: &Path) -> anyhow::Result<(i64, Vec<ImageChapter>)> {
    let mut fingerprint = md5::Context::new();
    let mut groups = std::collections::BTreeMap::new();
    // 保留旧版按文件名遍历的编号算法。显示顺序另按目录和页码自然排序。
    for entry in super::folder_entries(source) {
        let entry = entry?;
        if !entry.file_type().is_file() || !entry.path().is_img() {
            continue;
        }
        let image = entry.into_path();
        let dir = image.parent().context("图片没有父目录")?;
        let group = groups
            .entry(dir.to_path_buf())
            .or_insert_with(|| ImageChapter {
                directory: dir.to_path_buf(),
                pages: Vec::new(),
            });
        ensure!(group.pages.len() < MAX_PAGES, "单章图片过多");
        let file = std::fs::File::open(&image)?;
        let bytes = verify_image(&file, file.metadata()?.len())
            .with_context(|| format!("图片无法读取：{}", image.display()))?;
        fingerprint.consume(image.strip_prefix(source)?.to_string_lossy().as_bytes());
        fingerprint.consume(&bytes);
        let expected = Fingerprint::stream(&bytes[..], std::io::sink())?;
        group.pages.push((image, expected));
        ensure!(groups.len() <= 1_000, "章节文件夹超过 1000 个");
    }
    ensure!(!groups.is_empty(), "未找到可导入的漫画页面");
    if groups.contains_key(source) && groups.len() > 1 {
        // 旧版本也哈希了子目录，却只复制顶层图片。新布局必须能与旧的不完整副本共存。
        fingerprint.consume(b"\0JoyManga/mixed-image-chapters/v1");
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| {
        utils::natural_cmp(
            &a.directory.to_string_lossy(),
            &b.directory.to_string_lossy(),
        )
    });
    for group in &mut groups {
        group
            .pages
            .sort_by(|a, b| utils::natural_cmp(&a.0.to_string_lossy(), &b.0.to_string_lossy()));
    }
    Ok((fingerprint_to_id(fingerprint)?, groups))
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
    let dst = std::fs::File::create_new(&staged_cbz)?;
    let id = copy_archive_with_content_id(source, dst)?;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&staged_cbz)?)?;
    validate_zip_entries(&mut zip)?;
    let summary = extract_comic_summary_from_zip(&mut zip);
    drop(zip);
    let archive_name = staged_cbz
        .file_name()
        .context("导入归档没有文件名")?
        .to_owned();
    let staged = StagedImport {
        staging,
        id,
        files: vec![PathBuf::from(&archive_name)],
        fingerprints: Vec::new(),
        archive_name: Some(archive_name),
    };
    if staged.has_existing_book()? {
        return existing_import(&staged.book_path(), id);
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
    staged.seal(&comic)
}

pub(super) fn stage_image_folder(
    source: &Path,
    download_dir: &Path,
) -> anyhow::Result<ImportOutcome> {
    let source = std::fs::canonicalize(source).context("源文件不存在或无法访问")?;
    if let Ok(root) = std::fs::canonicalize(download_dir) {
        if source.starts_with(&root) {
            if source.is_dir() {
                let metadata_path = source.join("元数据.json");
                if !crate::comic_scanner::import_is_pending(&source)?
                    && crate::comic_scanner::pending_import_journal(&source)?.is_none()
                    && metadata_path.is_file()
                {
                    let id = readable_comic_id(&metadata_path)?;
                    return Ok(ImportOutcome::Existing {
                        id,
                        path: metadata_path,
                        book_path: source,
                    });
                }
            }
            if source == root || source.starts_with(root.join("本地导入")) {
                return Ok(ImportOutcome::Skipped);
            }
        }
    }

    let (id, groups) = image_folder(&source)?;
    let mut staged = StagedImport {
        staging: StagingDir::new(download_dir)?,
        id,
        archive_name: None,
        files: Vec::new(),
        fingerprints: Vec::new(),
    };
    if staged.has_existing_book()? {
        return existing_import(&staged.book_path(), id);
    }
    fn folder_title(dir: &Path) -> Option<&str> {
        dir.file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.trim_start_matches('.').trim())
            .filter(|name| !name.is_empty())
    }
    let mut comic = Comic {
        id,
        name: folder_title(&source).unwrap_or("本地漫画").to_owned(),
        author: vec!["本地导入".into()],
        ..Comic::default()
    };
    for group in groups {
        let order = i64::try_from(comic.chapter_infos.len() + 1)?;
        let label = if group.directory == source {
            comic.name.clone()
        } else {
            group
                .directory
                .strip_prefix(&source)?
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let title = format!("第{order}话 {label}");
        let chapter_dir = PathBuf::from(utils::filename_filter(&title));
        std::fs::create_dir(staged.staging.0.join(&chapter_dir))?;
        for (index, (image, expected)) in group.pages.iter().enumerate() {
            let extension = image
                .extension()
                .context("图片缺少扩展名")?
                .to_string_lossy();
            let relative = chapter_dir.join(format!("{:04}.{extension}", index + 1));
            let file = std::fs::File::open(image)?;
            let dst = std::fs::File::create_new(staged.staging.0.join(&relative))?;
            ensure!(
                Fingerprint::stream(file.take(expected.bytes + 1), dst)? == *expected,
                "图片在导入过程中被修改：{}",
                image.display()
            );
            staged.files.push(relative);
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
    staged.seal(&comic)
}

fn existing_import(target: &Path, expected_id: i64) -> anyhow::Result<ImportOutcome> {
    ensure!(
        target.symlink_metadata()?.is_dir() && target.canonicalize()? == target,
        "无法确认已入库漫画的目录归属"
    );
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
        let mut entry = zip.by_index(index)?;
        ensure!(entry.size() <= MAX_PAGE_BYTES, "压缩包中的文件过大");
        ensure!(
            entry.enclosed_name().is_some(),
            "压缩包包含不安全的文件路径"
        );
        let entry_name = entry.name()?;
        if is_page_image(entry_name.as_ref()) {
            ensure!(pages < MAX_PAGES, "压缩包中的图片过多");
            let name = entry_name.into_owned();
            let size = entry.size();
            verify_image(&mut entry, size).with_context(|| format!("图片无法读取：{name}"))?;
            pages += 1;
        }
    }
    ensure!(pages > 0, "压缩包没有漫画图片");
    Ok(())
}

pub(super) fn validate_archive_structure(path: &Path) -> anyhow::Result<()> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    validate_zip_entries(&mut zip)
}

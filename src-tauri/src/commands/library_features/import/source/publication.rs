use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::comic_scanner::{import_book_id, IMPORT_PENDING_MARKER};
use crate::extensions::{PathIsCbz, PathIsImg};
use crate::library_catalog::LibraryCatalog;
use crate::types::Comic;

const METADATA: &str = "元数据.json";

/// 仅记录该次独占预留的目录和相对文件清单，不写入正式书库或漫画元数据。
#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Owner {
    target: PathBuf,
    staging_id: Uuid,
    files: Vec<PathBuf>,
    created_dir: bool,
    was_removed: bool,
}

pub(in crate::commands) struct Publication {
    owner: Owner,
    journal: PathBuf,
    moved: Vec<PathBuf>,
    created_chapters: Vec<PathBuf>,
}

pub(super) fn journal_path(staging: &Path, private_dir: &Path) -> anyhow::Result<PathBuf> {
    let id = staging_id(staging).context("导入暂存目录名称有误")?;
    Ok(journal_for(private_dir, id))
}

fn journal_for(private_dir: &Path, id: Uuid) -> PathBuf {
    private_dir.join(format!(".import-{id}.json"))
}

impl Publication {
    pub(in crate::commands) fn reserve(
        staging: &Path,
        target: PathBuf,
        files: &[PathBuf],
        journal: PathBuf,
        was_removed: bool,
    ) -> anyhow::Result<Self> {
        verify_directory(staging)?;
        let mut owner = Owner {
            target,
            staging_id: staging_id(staging).context("导入暂存目录名称有误")?,
            files: files.to_vec(),
            created_dir: false,
            was_removed,
        };
        owner.validate_manifest()?;
        let target = &owner.target;
        verify_directory(target.parent().context("导入目标没有父目录")?)?;
        owner.created_dir = match fs::create_dir(target) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                verify_directory(target)?;
                // mkdir 后、所有权文件发布前被中止只会留下空目录。复用时保留目录本身。
                ensure!(
                    fs::read_dir(target)?.next().transpose()?.is_none(),
                    "导入目标已存在，且无法确认归属：{}",
                    target.display()
                );
                false
            }
            Err(error) => return Err(error).context("预留导入目录失败"),
        };
        let pending = staging.join(IMPORT_PENDING_MARKER);
        let mut journal_recorded = false;
        let recorded = (|| -> anyhow::Result<()> {
            let bytes = serde_json::to_vec(&owner)?;
            crate::atomic_fs::write_checked(&journal, &bytes, |_| {
                anyhow::bail!("私有导入记录已存在")
            })?;
            journal_recorded = true;
            let mut file = File::create_new(&pending)?;
            std::io::Write::write_all(&mut file, &bytes)?;
            file.sync_all()?;
            drop(file);
            move_new(&pending, &target.join(IMPORT_PENDING_MARKER))?;
            Ok(())
        })();
        if let Err(error) = recorded {
            if owner.created_dir {
                // 此时没有移动任何漫画文件，仅撤销本次预留的空目录。
                cleanup_empty_dir(target)?;
            }
            if journal_recorded {
                cleanup_file(&journal)?;
            }
            return Err(error).context("记录导入目录归属失败");
        }
        Ok(Self {
            owner,
            journal,
            moved: Vec::new(),
            created_chapters: Vec::new(),
        })
    }

    pub(in crate::commands) fn move_files(
        &mut self,
        staging: &Path,
        id: i64,
    ) -> anyhow::Result<()> {
        let mut dirs = HashSet::new();
        for relative in &self.owner.files {
            if let Some(chapter) = chapter_dir(relative).filter(|chapter| dirs.insert(*chapter)) {
                fs::create_dir(self.owner.target.join(chapter)).context("创建最终章节目录失败")?;
                self.created_chapters.push(chapter.to_path_buf());
            }
            let final_path = self.owner.target.join(relative);
            move_new(&staging.join(relative), &final_path)?;
            self.moved.push(relative.clone());
            // 校验用最终路径进行真实读取。归档结构校验和图片拷贝已在锁外完成。
            read_first_byte(&final_path)?;
        }
        // 在稳定的最终目录先读回完整元数据，正式文件名留到 catalog 提交后发布。
        let hidden = self.owner.hidden_metadata();
        move_new(&staging.join(METADATA), &self.owner.target.join(&hidden))?;
        self.moved.push(hidden.clone());
        verify_metadata(&self.owner.target.join(hidden), id)?;
        Ok(())
    }

    pub(in crate::commands) fn finish(&mut self) -> anyhow::Result<()> {
        let final_path = self.owner.target.join(METADATA);
        // 只改名文件。先移动并读回全部页面，再让正常扫描能发现元数据。
        move_new(
            &self.owner.target.join(self.owner.hidden_metadata()),
            &final_path,
        )?;
        self.moved.push(PathBuf::from(METADATA));
        let id = import_book_id(&self.owner.target).context("最终导入目录的名称有误")?;
        verify_metadata(&final_path, id)
    }

    pub(in crate::commands) fn retire(&self) {
        if let Err(error) = self.owner.retire(&self.journal) {
            tracing::warn!(%error, path = %self.owner.target.display(), "清理已提交导入的归属记录失败");
        }
    }

    pub(in crate::commands) fn rollback(&self) -> anyhow::Result<()> {
        self.owner.verify_claim(&self.journal)?;
        // 逆序撤销正式元数据和实际移动的文件。拒绝覆盖时遇到的同名文件从未加入此列表。
        for relative in self.moved.iter().rev() {
            self.owner.cleanup_relative(relative)?;
        }
        for dir in &self.created_chapters {
            cleanup_empty_dir(&self.owner.target.join(dir))?;
        }
        self.owner.finish_rollback(&self.journal)
    }
}

impl Owner {
    fn load(target: &Path) -> anyhow::Result<Option<Self>> {
        let marker = target.join(IMPORT_PENDING_MARKER);
        match fs::symlink_metadata(&marker) {
            Ok(metadata) => ensure!(metadata.is_file(), "导入归属记录不是普通文件"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("检查导入归属记录失败"),
        }
        verify_directory(target)?;
        let owner: Self =
            serde_json::from_reader(File::open(&marker)?).context("解析导入归属记录失败")?;
        ensure!(owner.target == target, "导入归属记录不属于当前目录");
        owner.validate_manifest()?;
        Ok(Some(owner))
    }

    fn verify_claim(&self, journal: &Path) -> anyhow::Result<()> {
        let public = Self::load(&self.target)?.context("缺少公开导入归属标记")?;
        let private: Self =
            serde_json::from_reader(File::open(journal).context("缺少私有导入归属记录")?)?;
        ensure!(
            public == *self && private == *self,
            "导入目录的归属记录不一致"
        );
        Ok(())
    }

    fn hidden_metadata(&self) -> PathBuf {
        PathBuf::from(format!(".import-metadata-{}", self.staging_id))
    }

    fn staging(&self) -> PathBuf {
        self.target
            .with_file_name(format!(".import-{}", self.staging_id))
    }

    fn retire(&self, journal: &Path) -> anyhow::Result<()> {
        self.verify_claim(journal)?;
        cleanup_file(&self.target.join(IMPORT_PENDING_MARKER))?;
        cleanup_file(journal)
    }

    fn finish_rollback(&self, journal: &Path) -> anyhow::Result<()> {
        self.retire(journal)?;
        if self.created_dir {
            cleanup_empty_dir(&self.target)?;
        }
        Ok(())
    }

    fn cleanup_relative(&self, relative: &Path) -> anyhow::Result<()> {
        if let Some(chapter) = chapter_dir(relative) {
            let dir = self.target.join(chapter);
            if !path_exists(&dir)? {
                return Ok(());
            }
            verify_directory(&dir)?;
        }
        cleanup_file(&self.target.join(relative))
    }

    fn validate_manifest(&self) -> anyhow::Result<()> {
        let mut paths = HashSet::new();
        ensure!(
            import_book_id(&self.target).is_some() && !self.files.is_empty(),
            "导入归属记录缺少作品或文件"
        );
        for path in &self.files {
            let mut components = path.components();
            ensure!(
                matches!(components.next(), Some(Component::Normal(_))),
                "导入归属记录包含无效文件名"
            );
            match components.next() {
                None => ensure!(path.is_cbz(), "导入归属记录包含无效归档"),
                Some(Component::Normal(_)) => ensure!(
                    components.next().is_none() && path.is_img(),
                    "导入归属记录包含无效图片"
                ),
                _ => anyhow::bail!("导入归属记录包含无效章节目录"),
            }
            ensure!(paths.insert(path), "导入归属记录有重复文件");
        }
        Ok(())
    }
}

fn chapter_dir(relative: &Path) -> Option<&Path> {
    relative
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
}

fn staging_id(staging: &Path) -> Option<Uuid> {
    let name = staging.file_name()?.to_str()?.strip_prefix(".import-")?;
    Uuid::parse_str(name).ok()
}

fn verify_directory(path: &Path) -> anyhow::Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_dir() && path.canonicalize()? == path,
        "导入目录已更改：{}",
        path.display()
    );
    Ok(())
}

fn move_new(from: &Path, to: &Path) -> anyhow::Result<()> {
    ensure!(
        fs::symlink_metadata(from)
            .with_context(|| format!("检查待发布文件 `{}` 失败", from.display()))?
            .is_file(),
        "导入文件不是普通文件：{}",
        from.display()
    );
    crate::atomic_fs::move_file_no_replace(from, to)
        .with_context(|| format!("移入导入文件 `{}` 失败", to.display()))
}

fn read_metadata(path: &Path) -> anyhow::Result<Comic> {
    let bytes = fs::read(path).with_context(|| format!("读取元数据 `{}` 失败", path.display()))?;
    serde_json::from_slice(&bytes).context("解析已发布的导入元数据失败")
}

fn verify_metadata(path: &Path, id: i64) -> anyhow::Result<()> {
    ensure!(path.symlink_metadata()?.is_file(), "导入元数据不是普通文件");
    ensure!(read_metadata(path)?.id == id, "导入作品编号与元数据不符");
    Ok(())
}

fn read_first_byte(path: &Path) -> anyhow::Result<()> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "导入正文不是普通文件：{}",
        path.display()
    );
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut [0]))
        .with_context(|| format!("读回导入文件 `{}` 失败", path.display()))
}

fn cleanup_file(path: &Path) -> anyhow::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file(),
                "拒绝清理非普通导入文件：{}",
                path.display()
            );
            fs::remove_file(path).with_context(|| format!("回退导入文件 `{}` 失败", path.display()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).with_context(|| format!("检查待回滚文件 `{}` 失败", path.display()))
        }
    }
}

fn cleanup_empty_dir(path: &Path) -> anyhow::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("回退导入目录 `{}` 失败", path.display())),
    }
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn incomplete(error: &anyhow::Error) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof
        )
    })
}

/// 从进程中断恢复。完整成品保留，未完成项按归属清单回退，权限等错误留待重试。
pub(super) fn recover_target(
    target: &Path,
    id: i64,
    root: &Path,
    records_path: &Path,
) -> anyhow::Result<()> {
    let Some(owner) = Owner::load(target)? else {
        return Ok(());
    };
    let journal = journal_for(
        records_path.parent().context("书库记录没有父目录")?,
        owner.staging_id,
    );
    owner.verify_claim(&journal)?;
    let staging = owner.staging();
    verify_directory(&staging).context("无法确认原导入暂存，仅保留已有文件")?;
    let hidden = owner.hidden_metadata();
    let metadata_moved = !path_exists(&staging.join(METADATA))?;
    let has_hidden = path_exists(&target.join(&hidden))?;
    let mut transferred = Vec::new();
    for file in &owner.files {
        if let Some(dir) = chapter_dir(file) {
            let dir = staging.join(dir);
            verify_directory(&dir).context("无法确认原章节暂存")?;
        }
        if !path_exists(&staging.join(file))? {
            transferred.push(file);
        }
    }
    let final_path = target.join(METADATA);
    let has_published_metadata = metadata_moved && !has_hidden && path_exists(&final_path)?;
    if has_published_metadata && transferred.len() == owner.files.len() {
        let verified = verify_metadata(&final_path, id).and_then(|()| {
            for file in &transferred {
                if let Some(dir) = chapter_dir(file) {
                    verify_directory(&target.join(dir))?;
                }
                read_first_byte(&target.join(file))?;
            }
            Ok(())
        });
        match verified {
            Ok(()) => {
                let mut catalog = LibraryCatalog::load(records_path)?;
                if catalog.restore(root, id) {
                    catalog.save(records_path)?;
                }
                owner.retire(&journal)?;
                return fs::remove_dir_all(staging).context("清理已恢复导入的暂存失败");
            }
            Err(error) if incomplete(&error) => {}
            Err(error) => return Err(error).context("无法核对上次导入，保留原文件"),
        }
    }
    if owner.was_removed {
        let mut catalog = LibraryCatalog::load(records_path)?;
        if !catalog.removed_ids(root).contains(&id) {
            catalog.remove(root, id);
            catalog.save(records_path)?;
        }
    }
    if has_published_metadata {
        verify_metadata(&final_path, id)?;
        owner.cleanup_relative(Path::new(METADATA))?;
    }
    if metadata_moved && has_hidden {
        owner.cleanup_relative(&hidden)?;
    }
    let mut dirs = HashSet::new();
    for relative in transferred {
        owner.cleanup_relative(relative)?;
        if let Some(dir) = chapter_dir(relative) {
            dirs.insert(dir);
        }
    }
    for dir in dirs {
        cleanup_empty_dir(&target.join(dir))?;
    }
    owner.finish_rollback(&journal)?;
    fs::remove_dir_all(staging).context("清理已回退导入的暂存失败")
}

/// 仅检查当前根的应用导入目录，避免读取或修改其他根的作品。
pub(crate) fn recover_interrupted_imports(root: &Path, records_path: &Path) -> anyhow::Result<()> {
    let root = root.canonicalize()?;
    let imports = root.join("本地导入");
    let entries = match fs::read_dir(&imports) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context("读取导入目录失败"),
    };
    verify_directory(&imports)?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if let Some(id) =
            import_book_id(&path).filter(|_| entry.file_type().is_ok_and(|ty| ty.is_dir()))
        {
            if let Err(error) = recover_target(&path, id, &root, records_path) {
                tracing::warn!(%error, path = %path.display(), "核对未完成的导入失败");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        base: PathBuf,
        root: PathBuf,
        staging: PathBuf,
        target: PathBuf,
        records: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!("jm-publication-{}", Uuid::new_v4()));
            fs::create_dir(&base).unwrap();
            let base = base.canonicalize().unwrap();
            let root = base.join("library");
            let imports = root.join("本地导入");
            let staging = imports.join(format!(".import-{}", Uuid::new_v4()));
            fs::create_dir_all(&staging).unwrap();
            let target = imports.join("local-42");
            let records = base.join("private/catalog.json");
            fs::create_dir(records.parent().unwrap()).unwrap();
            fs::write(staging.join("one.cbz"), b"one").unwrap();
            fs::write(staging.join("two.cbz"), b"two").unwrap();
            let comic = Comic {
                id: -42,
                ..Comic::default()
            };
            comic.save_comic_metadata(Some(&staging)).unwrap();
            Self {
                base,
                root,
                staging,
                target,
                records,
            }
        }

        fn reserve(&self, was_removed: bool) -> Publication {
            Publication::reserve(
                &self.staging,
                self.target.clone(),
                &["one.cbz".into(), "two.cbz".into()],
                journal_path(&self.staging, self.records.parent().unwrap()).unwrap(),
                was_removed,
            )
            .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn rollback_keeps_a_foreign_archive_or_metadata_that_blocked_publication() {
        for collision in ["two.cbz", METADATA] {
            let fixture = Fixture::new();
            let mut publication = fixture.reserve(false);
            let foreign = fixture.target.join(collision);
            let error = if collision == METADATA {
                publication.move_files(&fixture.staging, -42).unwrap();
                fs::write(&foreign, b"foreign metadata").unwrap();
                publication.finish().unwrap_err()
            } else {
                fs::write(&foreign, b"foreign archive").unwrap();
                publication.move_files(&fixture.staging, -42).unwrap_err()
            };
            assert_eq!(
                error.downcast_ref::<io::Error>().unwrap().kind(),
                io::ErrorKind::AlreadyExists
            );
            publication.rollback().unwrap();
            assert_eq!(
                fs::read(&foreign).unwrap(),
                if collision == METADATA {
                    &b"foreign metadata"[..]
                } else {
                    &b"foreign archive"[..]
                }
            );
            assert!(!fixture.target.join("one.cbz").exists());
            assert!(fixture.target.is_dir());
        }
    }

    #[test]
    fn retry_recovers_only_the_owned_incomplete_import() {
        let fixture = Fixture::new();
        let publication = fixture.reserve(false);
        move_new(
            &fixture.staging.join("one.cbz"),
            &fixture.target.join("one.cbz"),
        )
        .unwrap();
        fs::write(fixture.target.join("two.cbz"), b"foreign").unwrap();
        recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap();
        assert!(!fixture.target.join("one.cbz").exists());
        assert_eq!(
            fs::read(fixture.target.join("two.cbz")).unwrap(),
            b"foreign"
        );
        assert!(!publication.journal.exists());
        assert!(!fixture.target.join(IMPORT_PENDING_MARKER).exists());
    }

    #[test]
    fn public_marker_without_private_ownership_cannot_remove_existing_pages() {
        let fixture = Fixture::new();
        let publication = fixture.reserve(false);
        move_new(
            &fixture.staging.join("one.cbz"),
            &fixture.target.join("one.cbz"),
        )
        .unwrap();
        fs::remove_file(&publication.journal).unwrap();
        let error =
            recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap_err();
        assert!(format!("{error:#}").contains("缺少私有导入归属记录"));
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
        assert!(fixture.target.join(IMPORT_PENDING_MARKER).is_file());
        assert!(fixture.staging.is_dir());
    }

    #[test]
    fn recovery_keeps_removed_catalog_consistent_on_both_sides_of_publication() {
        for (catalog_saved, metadata_published) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let fixture = Fixture::new();
            let mut catalog = LibraryCatalog::load(&fixture.records).unwrap();
            catalog.remove(&fixture.root, -42);
            catalog.save(&fixture.records).unwrap();
            let mut publication = fixture.reserve(true);
            publication.move_files(&fixture.staging, -42).unwrap();
            if catalog_saved {
                assert!(catalog.restore(&fixture.root, -42));
                catalog.save(&fixture.records).unwrap();
            }
            if metadata_published {
                publication.finish().unwrap();
            }
            recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
            let catalog = LibraryCatalog::load(&fixture.records).unwrap();
            assert_eq!(
                catalog.removed_ids(&fixture.root).contains(&-42),
                !metadata_published
            );
            assert_eq!(fixture.target.join(METADATA).is_file(), metadata_published);
            assert_eq!(fixture.target.join("one.cbz").is_file(), metadata_published);
            assert!(!publication.journal.exists());
            assert!(!fixture.staging.exists());
            recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
            assert_eq!(
                LibraryCatalog::load(&fixture.records)
                    .unwrap()
                    .removed_ids(&fixture.root)
                    .contains(&-42),
                !metadata_published
            );
        }
    }
}

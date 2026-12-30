use std::collections::HashSet;
use std::fs::{self, File};
#[cfg(test)]
use std::io::Write;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::comic_scanner::{
    clear_pending_import_journal, import_book_id, pending_import_journal,
    set_pending_import_journal, IMPORT_PENDING_MARKER,
};
use crate::extensions::{PathIsCbz, PathIsImg};
use crate::library_catalog::LibraryCatalog;
use crate::types::Comic;

const METADATA: &str = "元数据.json";
mod copy_receipt;
mod preservation;

pub(super) use crate::file_fingerprint::FileFingerprint as Fingerprint;

pub(super) fn fingerprint_staging(
    staging: &Path,
    files: &[PathBuf],
) -> anyhow::Result<Vec<Fingerprint>> {
    files
        .iter()
        .map(PathBuf::as_path)
        .chain([Path::new(METADATA)])
        .map(|file| {
            Fingerprint::read(&staging.join(file))?
                .with_context(|| format!("暂存文件已移走：{}", file.display()))
        })
        .collect()
}

/// 仅记录该次独占预留的目录和相对文件清单，不写入正式书库或漫画元数据。
#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct Owner {
    target: PathBuf,
    staging_id: Uuid,
    files: Vec<PathBuf>,
    // 旧版未完成事务缺少摘要，恢复只能保留并报告，不能用路径反推文件归属。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fingerprints: Option<Vec<Fingerprint>>,
    #[serde(default)]
    atomic_marker: bool,
    #[serde(default)]
    reserved_empty_dir: bool,
    created_dir: bool,
    was_removed: bool,
}

pub(in crate::commands) struct Publication {
    owner: Owner,
    journal: PathBuf,
    moved: Vec<(PathBuf, Fingerprint)>,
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
    pub(super) fn reserve(
        staging: &Path,
        target: PathBuf,
        files: &[PathBuf],
        fingerprints: &[Fingerprint],
        journal: PathBuf,
        was_removed: bool,
    ) -> anyhow::Result<Self> {
        verify_directory(staging)?;
        let mut owner = Owner {
            target,
            staging_id: staging_id(staging).context("导入暂存目录名称有误")?,
            files: files.to_vec(),
            fingerprints: Some(fingerprints.to_vec()),
            atomic_marker: true,
            reserved_empty_dir: true,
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
        let mut journal_recorded = false;
        let mut marker_created = false;
        let recorded = (|| -> anyhow::Result<()> {
            let bytes = serde_json::to_vec(&owner)?;
            crate::atomic_fs::write_checked(&journal, &bytes, |_| {
                anyhow::bail!("私有导入记录已存在")
            })?;
            journal_recorded = true;
            let marker = File::create_new(owner.marker())?;
            marker_created = true;
            set_pending_import_journal(target, Some(&journal));
            marker.sync_all()?;
            Ok(())
        })();
        if let Err(error) = recorded {
            if marker_created {
                return Err(error).context("导入标记写入未完成，已保留私有记录及暂存");
            }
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

    pub(super) fn move_files(&mut self, staging: &Path, id: i64) -> anyhow::Result<()> {
        let mut dirs = HashSet::new();
        let fingerprints = self.owner.fingerprints()?;
        for (relative, &fingerprint) in self.owner.files.iter().zip(fingerprints) {
            if let Some(chapter) = chapter_dir(relative).filter(|chapter| dirs.insert(*chapter)) {
                fs::create_dir(self.owner.target.join(chapter)).context("创建最终章节目录失败")?;
                self.created_chapters.push(chapter.to_path_buf());
            }
            let final_path = self.owner.target.join(relative);
            install_new(
                &staging.join(relative),
                &final_path,
                fingerprint,
                &self.journal,
                relative,
                || {
                    self.moved.push((relative.clone(), fingerprint));
                },
            )?;
            // 校验用最终路径进行真实读取。归档结构校验和图片拷贝已在锁外完成。
            read_first_byte(&final_path)?;
        }
        // 在稳定的最终目录先读回完整元数据，正式文件名留到 catalog 提交后发布。
        let hidden = self.owner.hidden_metadata();
        let fingerprint = self.owner.metadata_fingerprint()?;
        install_new(
            &staging.join(METADATA),
            &self.owner.target.join(&hidden),
            fingerprint,
            &self.journal,
            &hidden,
            || {
                self.moved.push((hidden.clone(), fingerprint));
            },
        )?;
        verify_metadata(&self.owner.target.join(hidden), id)?;
        Ok(())
    }

    pub(in crate::commands) fn finish(&mut self) -> anyhow::Result<()> {
        let final_path = self.owner.target.join(METADATA);
        // 只改名文件。先移动并读回全部页面，再让正常扫描能发现元数据。
        let fingerprint = self.owner.metadata_fingerprint()?;
        install_new(
            &self.owner.target.join(self.owner.hidden_metadata()),
            &final_path,
            fingerprint,
            &self.journal,
            Path::new(METADATA),
            || self.moved.push((PathBuf::from(METADATA), fingerprint)),
        )?;
        let id = import_book_id(&self.owner.target).context("最终导入目录的名称有误")?;
        verify_metadata(&final_path, id)
    }

    pub(in crate::commands) fn id(&self) -> i64 {
        import_book_id(&self.owner.target).expect("导入目录在预留时已验证")
    }

    pub(in crate::commands) fn retire(&self) -> anyhow::Result<()> {
        #[cfg(test)]
        if FAIL_RETIRE.get() == Some(self.id()) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied))
                .context("导入标记无法清除，请重试");
        }
        self.owner
            .retire(&self.journal)
            .context("导入尚未完成，已保留恢复记录，请重试")
    }

    pub(in crate::commands) fn rollback(&self) -> anyhow::Result<()> {
        self.owner.verify_claim(&self.journal)?;
        // 逆序撤销正式元数据和实际移动的文件。拒绝覆盖时遇到的同名文件从未加入此列表。
        for (relative, fingerprint) in &self.moved {
            let evidence = self.owner.evidence(&self.journal, relative, *fingerprint)?;
            ensure!(
                !evidence.present() || evidence.owned(),
                "无法确认导入文件归属，已保留 `{}`，请检查后重试",
                relative.display()
            );
        }
        for (relative, _) in self.moved.iter().rev() {
            self.owner.cleanup_relative(relative)?;
        }
        for dir in &self.created_chapters {
            self.owner.cleanup_empty_chapter(dir)?;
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
        let private = Self::load_private(journal)?;
        ensure!(private == *self, "导入目录的私有归属记录不一致");
        verify_directory(&self.target)?;
        if self.atomic_marker {
            let metadata = self
                .marker()
                .symlink_metadata()
                .context("缺少公开导入归属标记")?;
            ensure!(
                metadata.is_file() && metadata.len() == 0,
                "公开导入归属标记已变化"
            );
        } else {
            let public = Self::load(&self.target)?.context("缺少公开导入归属标记")?;
            ensure!(public == *self, "导入目录的公开归属记录不一致");
        }
        Ok(())
    }

    fn marker(&self) -> PathBuf {
        if self.atomic_marker {
            self.target.join(format!(".jm-import-{}", self.staging_id))
        } else {
            self.target.join(IMPORT_PENDING_MARKER)
        }
    }

    fn load_private(journal: &Path) -> anyhow::Result<Self> {
        serde_json::from_reader(File::open(journal).context("缺少私有导入归属记录")?)
            .context("解析私有导入归属记录失败")
    }

    fn fingerprints(&self) -> anyhow::Result<&[Fingerprint]> {
        self.fingerprints
            .as_deref()
            .context("旧版导入记录缺少文件摘要，已保留文件，请检查后重试")
    }

    fn metadata_fingerprint(&self) -> anyhow::Result<Fingerprint> {
        self.fingerprints()?
            .last()
            .copied()
            .context("导入记录缺少元数据摘要")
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
        cleanup_file(&self.marker())?;
        self.retire_private(journal)
    }

    fn retire_private(&self, journal: &Path) -> anyhow::Result<()> {
        copy_receipt::cleanup(journal)?;
        cleanup_file(journal)?;
        clear_pending_import_journal(&self.target, journal);
        Ok(())
    }

    fn finish_preservation(&self, journal: &Path, preserved: &Path) -> anyhow::Result<()> {
        tracing::warn!(original = %self.target.display(), preserved = %preserved.display(),
            "未能确认复制残留的归属，已保全原目录及其内容");
        (|| -> anyhow::Result<()> {
            self.retire_private(journal)?;
            let staging = self.staging();
            if path_exists(&staging)? {
                verify_directory(&staging)?;
                fs::remove_dir_all(staging)?;
            }
            preservation::cleanup_record(journal)?;
            Ok(())
        })()
        .with_context(|| {
            format!(
                "清理已保全导入的暂存失败，保全位置 `{}`",
                preserved.display()
            )
        })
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

    fn cleanup_empty_chapter(&self, relative: &Path) -> anyhow::Result<()> {
        let path = self.target.join(relative);
        if path_exists(&path)? {
            verify_directory(&path)?;
            cleanup_empty_dir(&path)?;
        }
        Ok(())
    }

    fn evidence(
        &self,
        journal: &Path,
        relative: &Path,
        expected: Fingerprint,
    ) -> anyhow::Result<Evidence> {
        if let Some(chapter) = chapter_dir(relative) {
            let dir = self.target.join(chapter);
            if !path_exists(&dir)? {
                return Ok(Evidence::Missing);
            }
            verify_directory(&dir)?;
            verify_directory(&self.staging().join(chapter))?;
        }
        let path = self.target.join(relative);
        let metadata = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Evidence::Missing),
            Err(error) => return Err(error).context("检查已导入文件失败"),
        };
        ensure!(
            metadata.is_file(),
            "导入目标不是普通文件，已保留 `{}`",
            path.display()
        );
        let complete =
            metadata.len() == expected.bytes && Fingerprint::read(&path)? == Some(expected);
        let hidden = self.hidden_metadata();
        let source = if relative == Path::new(METADATA) {
            self.target.join(&hidden)
        } else if relative == hidden {
            self.staging().join(METADATA)
        } else {
            self.staging().join(relative)
        };
        let source_present = path_exists(&source)?;
        if !source_present && complete {
            return Ok(Evidence::Owned { complete });
        }
        if source_present {
            match copy_receipt::inspect_copy(journal, relative, &path, &source, expected)? {
                copy_receipt::CopyEvidence::Owned => return Ok(Evidence::Owned { complete }),
                copy_receipt::CopyEvidence::Preserve => {
                    return Ok(Evidence::Preservable { complete })
                }
                copy_receipt::CopyEvidence::Unrelated => {}
            }
        }
        Ok(if complete {
            Evidence::SameBytes
        } else {
            Evidence::Unknown { source_present }
        })
    }

    fn validate_manifest(&self) -> anyhow::Result<()> {
        let mut paths = HashSet::new();
        ensure!(
            import_book_id(&self.target).is_some() && !self.files.is_empty(),
            "导入归属记录缺少作品或文件"
        );
        ensure!(
            self.fingerprints
                .as_ref()
                .is_none_or(|items| items.len() == self.files.len() + 1),
            "导入文件摘要与清单数量不符"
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

#[derive(Clone, Copy)]
enum Evidence {
    Missing,
    Owned { complete: bool },
    Preservable { complete: bool },
    SameBytes,
    Unknown { source_present: bool },
}

impl Evidence {
    fn present(self) -> bool {
        !matches!(self, Self::Missing)
    }

    fn owned(self) -> bool {
        matches!(self, Self::Owned { .. })
    }

    fn complete(self) -> bool {
        matches!(
            self,
            Self::Owned { complete: true } | Self::Preservable { complete: true } | Self::SameBytes
        )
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

fn install_new(
    from: &Path,
    to: &Path,
    expected: Fingerprint,
    journal: &Path,
    relative: &Path,
    created: impl FnOnce(),
) -> anyhow::Result<()> {
    ensure!(
        fs::symlink_metadata(from)
            .with_context(|| format!("检查待发布文件 `{}` 失败", from.display()))?
            .is_file(),
        "导入文件不是普通文件：{}",
        from.display()
    );
    let result = native_move(from, to);
    match result {
        Ok(()) => created(),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            // Android 7 的部分 FUSE 实现不支持安全改名。目录已隔离，旧系统才在同一提交锁内拷贝。
            let mut source = File::open(from)?;
            let mut destination = File::create_new(to)
                .with_context(|| format!("独占创建导入文件 `{}` 失败", to.display()))?;
            created();
            copy_receipt::record(journal, relative, &destination)?;
            let copied = Fingerprint::stream(
                (&mut source).take(expected.bytes.saturating_add(1)),
                &mut destination,
            )?;
            ensure!(
                copied == expected,
                "待导入文件内容已变化：{}",
                from.display()
            );
            destination.sync_all()?;
            drop(destination);
            drop(source);
            fs::remove_file(from)
                .with_context(|| format!("收回导入暂存 `{}` 失败", from.display()))?;
        }
        Err(error) => {
            return Err(error).with_context(|| format!("移入导入文件 `{}` 失败", to.display()))
        }
    }
    Ok(())
}

#[cfg(test)]
std::thread_local! {
    static FORCE_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_RETIRE: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(in crate::commands) fn force_marker_cleanup_failure(id: Option<i64>) {
    FAIL_RETIRE.set(id);
}

fn native_move(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if FORCE_COPY.get() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    crate::atomic_fs::move_file_no_replace(from, to)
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
    // Windows 上刚删除的文件有时会短暂留下 .tmp 项。仅重试删除空目录，
    // 即使同名文件一直存在也不枚举删除，以免误删其他应用写入的内容。
    const RETRY_MS: &[u64] = if cfg!(windows) {
        &[1, 2, 4, 8, 16]
    } else {
        &[]
    };
    let mut delays = RETRY_MS.iter();
    loop {
        match fs::remove_dir(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {
                let Some(&delay) = delays.next() else {
                    return Ok(());
                };
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("回退导入目录 `{}` 失败", path.display()))
            }
        }
    }
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// 从进程中断恢复。完整成品保留，未完成项按归属清单回退，权限等错误留待重试。
pub(super) fn recover_target(
    target: &Path,
    id: i64,
    root: &Path,
    records_path: &Path,
) -> anyhow::Result<()> {
    let private_dir = records_path.parent().context("书库记录没有父目录")?;
    let (owner, journal) = if let Some(journal) = pending_import_journal(target)? {
        let owner = Owner::load_private(&journal)?;
        ensure!(
            owner.target == target && journal_for(private_dir, owner.staging_id) == journal,
            "私有导入记录不属于当前目录"
        );
        owner.validate_manifest()?;
        verify_directory(target)?;
        (owner, journal)
    } else if let Some(owner) = Owner::load(target)? {
        let journal = journal_for(private_dir, owner.staging_id);
        owner.verify_claim(&journal)?;
        (owner, journal)
    } else {
        return Ok(());
    };
    if let Some(preserved) = preservation::already_preserved(&owner, &journal)? {
        return owner.finish_preservation(&journal, &preserved);
    }
    let marker_present = path_exists(&owner.marker())?;
    if marker_present {
        owner.verify_claim(&journal)?;
    }
    set_pending_import_journal(target, Some(&journal));
    let staging = owner.staging();
    verify_directory(&staging).context("无法确认原导入暂存，仅保留已有文件")?;
    let final_path = target.join(METADATA);
    let has_metadata = path_exists(&final_path)?;
    if !marker_present && !has_metadata {
        ensure!(
            fs::read_dir(target)?.next().transpose()?.is_none(),
            "缺少公开导入标记，已保留文件，请检查后重试"
        );
        owner.retire_private(&journal)?;
        return fs::remove_dir_all(staging).context("清理未发布导入的暂存失败");
    }
    let metadata_fingerprint = owner.metadata_fingerprint()?;
    let hidden = owner.hidden_metadata();
    let has_staged_metadata = path_exists(&staging.join(METADATA))?;
    let metadata = owner.evidence(&journal, Path::new(METADATA), metadata_fingerprint)?;
    let hidden_metadata = owner.evidence(&journal, &hidden, metadata_fingerprint)?;
    let data = owner
        .files
        .iter()
        .zip(owner.fingerprints()?)
        .map(|(file, &fingerprint)| {
            Ok((file.as_path(), owner.evidence(&journal, file, fingerprint)?))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if metadata.complete() && data.iter().all(|(_, entry)| entry.complete()) {
        // 复制后、删源前中断会留下两份。整个作品按私有摘要核对成功才准完成。
        verify_metadata(&final_path, id)?;
        let mut catalog = LibraryCatalog::load(records_path)?;
        if catalog.restore(root, id) {
            catalog.save(records_path)?;
        }
        if marker_present {
            owner.retire(&journal)?;
        } else {
            owner.retire_private(&journal)?;
        }
        return fs::remove_dir_all(staging).context("清理已恢复导入的暂存失败");
    }
    ensure!(marker_present, "缺少公开导入标记，已保留文件，请检查后重试");
    let entries = [
        (Path::new(METADATA), metadata),
        (hidden.as_path(), hidden_metadata),
    ]
    .into_iter()
    .chain(data);
    let mut ambiguous = false;
    let mut preserve = false;
    let mut owned = Vec::new();
    for (path, evidence) in entries {
        if let Evidence::Unknown {
            source_present: false,
        } = evidence
        {
            anyhow::bail!(
                "导入文件内容已变化或拷贝不完整，已保留 `{}`，请检查后重试",
                path.display()
            );
        }
        if evidence.owned() {
            owned.push(path);
        } else if matches!(evidence, Evidence::Preservable { .. }) {
            preserve = true;
        } else if evidence.present() {
            ambiguous = true;
        }
    }
    if preserve && !ambiguous && !metadata.complete() {
        let preserved = preservation::preserve(&owner, &journal, || {
            restore_prior_removal(&owner, root, id, records_path)
        })?;
        return owner.finish_preservation(&journal, &preserved);
    }
    let ambiguous = ambiguous || preserve;
    // 正式元数据没有撤销前，不能删除它所引用的正文。私有复制凭证可确认半截元数据。
    ensure!(
        !metadata.present() || (metadata.owned() && !has_staged_metadata && !ambiguous),
        "上次导入尚未完成且副本归属未确认，已保留文件，请检查后重试"
    );
    restore_prior_removal(&owner, root, id, records_path)?;
    for relative in owned {
        owner.cleanup_relative(relative)?;
    }
    // mkdir 成功与第一张图入库之间也可能中断，章目录应从私有清单推导。
    let dirs: HashSet<_> = owner
        .files
        .iter()
        .filter_map(|file| chapter_dir(file))
        .collect();
    for dir in dirs {
        owner.cleanup_empty_chapter(dir)?;
    }
    // 保留同时存在且归属不清的项及其凭证，方便检查后再次导入。
    ensure!(
        !ambiguous,
        "同一文件同时存在于暂存及最终目录，已保留未确认副本，请检查后重试"
    );
    owner.finish_rollback(&journal)?;
    fs::remove_dir_all(staging).context("清理已回退导入的暂存失败")
}

fn restore_prior_removal(
    owner: &Owner,
    root: &Path,
    id: i64,
    records_path: &Path,
) -> anyhow::Result<()> {
    if owner.was_removed {
        let mut catalog = LibraryCatalog::load(records_path)?;
        if !catalog.removed_ids(root).contains(&id) {
            catalog.remove(root, id);
            catalog.save(records_path)?;
        }
    }
    Ok(())
}

/// 仅检查当前根的应用导入目录，避免读取或修改其他根的作品。
pub(crate) fn recover_interrupted_imports(root: &Path, records_path: &Path) -> anyhow::Result<()> {
    let private_dir = records_path.parent().context("书库记录没有父目录")?;
    let mut interrupted = Vec::new();
    // 公共盘可能尚未挂载或获授权，先按私有日志中的规范化目标登记隔离。
    for entry in fs::read_dir(private_dir)? {
        let path = entry?.path();
        let id = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(".import-")?.strip_suffix(".json"))
            .and_then(|id| Uuid::parse_str(id).ok());
        if let Some(id) = id {
            match Owner::load_private(&path) {
                Ok(owner)
                    if owner.staging_id == id
                        && owner.target.is_absolute()
                        && owner.validate_manifest().is_ok() =>
                {
                    set_pending_import_journal(&owner.target, Some(&path));
                    interrupted.push((owner, path));
                }
                Ok(_) => tracing::warn!(path = %path.display(), "私有导入记录的归属无效"),
                Err(error) => {
                    tracing::warn!(%error, path = %path.display(), "读取私有导入记录失败")
                }
            }
        }
    }
    let root = root.canonicalize()?;
    let imports = root.join("本地导入");
    for (owner, path) in interrupted {
        if owner.target.parent() != Some(imports.as_path()) {
            continue;
        }
        match preservation::already_preserved(&owner, &path) {
            Ok(Some(preserved)) => {
                if let Err(error) = owner.finish_preservation(&path, &preserved) {
                    tracing::warn!(%error, path = %path.display(), "清理已保全的导入失败");
                }
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, path = %path.display(), "核对导入保全位置失败"),
        }
    }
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
                tracing::warn!(error = ?error, path = %path.display(), "核对未完成的导入失败");
                #[cfg(test)]
                eprintln!("恢复导入失败 {}：{error:#}", path.display());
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
            let target = imports.join("local-42");
            let records = base.join("private/catalog.json");
            fs::create_dir(records.parent().unwrap()).unwrap();
            Self::write_staging(&staging);
            Self {
                base,
                root,
                staging,
                target,
                records,
            }
        }

        fn write_staging(staging: &Path) {
            fs::create_dir_all(staging).unwrap();
            fs::write(staging.join("one.cbz"), b"one").unwrap();
            fs::write(staging.join("two.cbz"), b"two").unwrap();
            let comic = Comic {
                id: -42,
                ..Comic::default()
            };
            comic.save_comic_metadata(Some(staging)).unwrap();
        }

        fn prepare_retry(&mut self) {
            self.staging = self
                .staging
                .with_file_name(format!(".import-{}", Uuid::new_v4()));
            Self::write_staging(&self.staging);
        }

        fn snapshots(publication: &Publication) -> Vec<PathBuf> {
            fs::read_dir(preservation::wrapper(&publication.owner))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("snapshot-")
                })
                .collect()
        }

        fn reserve(&self, was_removed: bool) -> Publication {
            let files = ["one.cbz".into(), "two.cbz".into()];
            self.reserve_files(&files, was_removed).unwrap()
        }

        fn reserve_files(
            &self,
            files: &[PathBuf],
            was_removed: bool,
        ) -> anyhow::Result<Publication> {
            Publication::reserve(
                &self.staging,
                self.target.clone(),
                files,
                &fingerprint_staging(&self.staging, files).unwrap(),
                journal_path(&self.staging, self.records.parent().unwrap()).unwrap(),
                was_removed,
            )
        }

        fn install_one(&self, publication: &Publication) {
            install_new(
                &self.staging.join("one.cbz"),
                &self.target.join("one.cbz"),
                publication.owner.fingerprints().unwrap()[0],
                &publication.journal,
                Path::new("one.cbz"),
                || {},
            )
            .unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            set_pending_import_journal(&self.target, None);
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn cleanup_retries_never_remove_an_unowned_temporary_file() {
        let fixture = Fixture::new();
        let publication = fixture.reserve(false);
        let foreign = fixture.target.join("ONE.CBZ.tmp");
        fs::write(&foreign, b"foreign data").unwrap();
        publication.rollback().unwrap();
        assert_eq!(fs::read(foreign).unwrap(), b"foreign data");
        assert!(fixture.target.is_dir());
        assert!(!publication.journal.exists());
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
        fixture.install_one(&publication);
        fs::write(fixture.target.join("two.cbz"), b"foreign").unwrap();
        let error =
            recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap_err();
        assert!(format!("{error:#}").contains("同时存在"));
        assert!(!fixture.target.join("one.cbz").exists());
        assert_eq!(
            fs::read(fixture.target.join("two.cbz")).unwrap(),
            b"foreign"
        );
        assert!(publication.journal.exists());
        assert!(publication.owner.marker().exists());
    }

    #[test]
    fn public_marker_without_private_ownership_cannot_remove_existing_pages() {
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        fixture.install_one(&publication);
        fs::remove_file(publication.owner.marker()).unwrap();
        publication.owner.atomic_marker = false;
        fs::write(
            publication.owner.marker(),
            serde_json::to_vec(&publication.owner).unwrap(),
        )
        .unwrap();
        fs::remove_file(&publication.journal).unwrap();
        set_pending_import_journal(&fixture.target, None);
        let error =
            recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap_err();
        assert!(format!("{error:#}").contains("缺少私有导入归属记录"));
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
        assert!(publication.owner.marker().is_file());
        assert!(fixture.staging.is_dir());
    }

    #[test]
    fn old_filesystem_copy_installs_without_overwriting() {
        FORCE_COPY.set(true);
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        publication.move_files(&fixture.staging, -42).unwrap();
        publication.finish().unwrap();
        publication.retire().unwrap();
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
        assert!(!fixture.staging.join("one.cbz").exists());
        assert!(pending_import_journal(&fixture.target).unwrap().is_none());
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        fs::write(fixture.target.join("two.cbz"), b"external").unwrap();
        let error = publication.move_files(&fixture.staging, -42).unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::AlreadyExists
        );
        publication.rollback().unwrap();
        FORCE_COPY.set(false);
        assert_eq!(
            fs::read(fixture.target.join("two.cbz")).unwrap(),
            b"external"
        );
        assert_eq!(fs::read(fixture.staging.join("two.cbz")).unwrap(), b"two");
        assert!(!fixture.target.join("one.cbz").exists());
    }

    #[test]
    fn recovery_preserves_a_same_named_replacement_even_when_source_is_missing() {
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        publication.move_files(&fixture.staging, -42).unwrap();
        publication.finish().unwrap();
        let installed = fixture.target.join("one.cbz");
        fs::write(&installed, b"new").unwrap();
        assert!(!fixture.staging.join("one.cbz").exists());
        assert!(publication.rollback().is_err());
        let error =
            recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap_err();
        assert!(format!("{error:#}").contains("内容已变化"));
        assert_eq!(fs::read(installed).unwrap(), b"new");
        assert_eq!(fs::read(fixture.target.join("two.cbz")).unwrap(), b"two");
        assert!(fixture.target.join(METADATA).is_file());
        assert!(pending_import_journal(&fixture.target).unwrap().is_some());
    }

    #[test]
    fn both_copy_paths_with_final_metadata_require_all_content_before_recovery() {
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        publication.move_files(&fixture.staging, -42).unwrap();
        // 模拟复制或旧硬链接安装在删源之前中断，连元数据也同时有两份。
        fs::copy(
            fixture.target.join("one.cbz"),
            fixture.staging.join("one.cbz"),
        )
        .unwrap();
        fs::copy(
            fixture.target.join(publication.owner.hidden_metadata()),
            fixture.target.join(METADATA),
        )
        .unwrap();
        fs::remove_file(fixture.target.join("two.cbz")).unwrap();
        assert!(recover_target(&fixture.target, -42, &fixture.root, &fixture.records).is_err());
        assert!(fixture.target.join(METADATA).is_file());
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
        assert!(pending_import_journal(&fixture.target).unwrap().is_some());
        fs::write(fixture.target.join("two.cbz"), b"two").unwrap();
        recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap();
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
        assert_eq!(fs::read(fixture.target.join("two.cbz")).unwrap(), b"two");
        assert!(fixture.target.join(METADATA).is_file());
        assert!(pending_import_journal(&fixture.target).unwrap().is_none());
    }

    #[test]
    fn private_cleanup_retry_releases_a_verified_book_after_the_public_marker_is_gone() {
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        publication.move_files(&fixture.staging, -42).unwrap();
        publication.finish().unwrap();
        fs::remove_file(publication.owner.marker()).unwrap();
        // 模拟公开标记已清除后、私有记录清除前重启，内存中已没有待处理项。
        set_pending_import_journal(&fixture.target, None);
        recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
        assert!(!publication.journal.exists());
        assert!(!fixture.staging.exists());
        assert!(pending_import_journal(&fixture.target).unwrap().is_none());
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
    }

    #[test]
    fn empty_atomic_marker_recovers_after_restart_before_any_copy() {
        let fixture = Fixture::new();
        let publication = fixture.reserve(false);
        assert_eq!(fs::read(publication.owner.marker()).unwrap(), b"");
        set_pending_import_journal(&fixture.target, None);
        recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
        assert!(!fixture.target.exists());
        assert!(!fixture.staging.exists());
        assert!(!publication.journal.exists());
    }

    #[test]
    fn interrupted_copy_of_owned_archive_or_metadata_rolls_back_even_with_source_present() {
        for (name, copied_in_full) in [("one.cbz", false), ("one.cbz", true), (METADATA, false)] {
            let fixture = Fixture::new();
            let mut publication = fixture.reserve(false);
            let source = if name == METADATA {
                publication.move_files(&fixture.staging, -42).unwrap();
                fixture.target.join(publication.owner.hidden_metadata())
            } else {
                fixture.staging.join(name)
            };
            let original = fs::read(&source).unwrap();
            let destination = fixture.target.join(name);
            let mut file = File::create_new(&destination).unwrap();
            copy_receipt::record(&publication.journal, Path::new(name), &file).unwrap();
            file.write_all(if copied_in_full {
                &original
            } else {
                &original[..1]
            })
            .unwrap();
            file.sync_all().unwrap();
            drop(file);
            assert!(source.is_file() && destination.is_file());
            set_pending_import_journal(&fixture.target, None);
            recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
            assert!(
                !fixture.target.exists(),
                "回退 {name}（完整复制 {copied_in_full}）后目录仍在，日志存在 {}，剩余文件 {:?}",
                publication.journal.exists(),
                fs::read_dir(&fixture.target).map(|entries| entries
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .collect::<Vec<_>>())
            );
            assert!(!fixture.staging.exists());
            assert!(!publication.journal.exists());
        }
    }

    #[test]
    fn interrupted_copy_receipt_cannot_delete_a_replacement_with_matching_prefix() {
        let fixture = Fixture::new();
        let publication = fixture.reserve(false);
        let relative = Path::new("one.cbz");
        let destination = fixture.target.join(relative);
        let mut file = File::create_new(&destination).unwrap();
        copy_receipt::record(&publication.journal, relative, &file).unwrap();
        file.write_all(b"o").unwrap();
        drop(file);
        fs::rename(&destination, fixture.base.join("replaced")).unwrap();
        fs::write(&destination, b"o").unwrap();
        recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap();
        let snapshots = Fixture::snapshots(&publication);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(fs::read(snapshots[0].join(relative)).unwrap(), b"o");
        assert_eq!(fs::read(fixture.base.join("replaced")).unwrap(), b"o");
        assert!(!destination.exists());
        assert!(!fixture.staging.exists());
    }

    #[test]
    fn restart_preserves_an_empty_destination_without_receipt_and_retry_publishes() {
        let mut fixture = Fixture::new();
        let publication = fixture.reserve(false);
        // 停在旧文件系统 create_new 成功之后、私有复制凭证写入之前。
        File::create_new(fixture.target.join("one.cbz"))
            .unwrap()
            .sync_all()
            .unwrap();
        let unrelated = fixture.target.join("external.txt");
        fs::write(&unrelated, b"retain").unwrap();
        let conflict =
            recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap_err();
        assert!(format!("{conflict:#}").contains("清单外对象"));
        assert_eq!(fs::read(&unrelated).unwrap(), b"retain");
        assert!(fixture.target.join("one.cbz").is_file());
        assert!(!preservation::wrapper(&publication.owner).exists());
        fs::remove_file(unrelated).unwrap();
        set_pending_import_journal(&fixture.target, None);
        FORCE_COPY.set(true);
        recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
        let snapshots = Fixture::snapshots(&publication);
        assert_eq!(snapshots.len(), 1);
        let preserved = snapshots[0].join("one.cbz");
        assert!(preserved.is_file() && fs::read(&preserved).unwrap().is_empty());
        assert!(!fixture.target.exists());
        assert!(!publication.journal.exists());
        fixture.prepare_retry();
        let mut retry = fixture.reserve(false);
        retry.move_files(&fixture.staging, -42).unwrap();
        retry.finish().unwrap();
        retry.retire().unwrap();
        FORCE_COPY.set(false);
        assert_eq!(fs::read(fixture.target.join("one.cbz")).unwrap(), b"one");
        assert!(preserved.is_file());
    }

    #[test]
    fn restart_cleans_manifest_chapter_created_before_first_page_but_keeps_foreign_content() {
        let files = [PathBuf::from("chapter/0001.png")];
        for foreign in [false, true] {
            let mut fixture = Fixture::new();
            fs::create_dir(fixture.staging.join("chapter")).unwrap();
            fs::write(fixture.staging.join(&files[0]), b"page").unwrap();
            let publication = fixture.reserve_files(&files, false).unwrap();
            let chapter = fixture.target.join("chapter");
            fs::create_dir(&chapter).unwrap();
            if foreign {
                fs::write(chapter.join("external.png"), b"external").unwrap();
            }
            set_pending_import_journal(&fixture.target, None);
            recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
            assert!(!publication.journal.exists());
            fixture.prepare_retry();
            fs::create_dir(fixture.staging.join("chapter")).unwrap();
            fs::write(fixture.staging.join(&files[0]), b"page").unwrap();
            let retry = fixture.reserve_files(&files, false);
            if foreign {
                assert!(retry.is_err());
                assert_eq!(fs::read(chapter.join("external.png")).unwrap(), b"external");
            } else {
                let mut retry = retry.unwrap();
                retry.move_files(&fixture.staging, -42).unwrap();
                retry.finish().unwrap();
                retry.retire().unwrap();
                assert_eq!(fs::read(fixture.target.join(&files[0])).unwrap(), b"page");
            }
        }
    }

    #[test]
    fn immediate_rollback_keeps_same_bytes_when_copy_identity_is_replaced() {
        let fixture = Fixture::new();
        let mut publication = fixture.reserve(false);
        let relative = Path::new("one.cbz");
        let destination = fixture.target.join(relative);
        let mut original = File::create_new(&destination).unwrap();
        copy_receipt::record(&publication.journal, relative, &original).unwrap();
        publication.moved.push((
            relative.into(),
            publication.owner.fingerprints().unwrap()[0],
        ));
        original.write_all(b"one").unwrap();
        drop(original);
        fs::rename(&destination, fixture.base.join("original")).unwrap();
        fs::write(&destination, b"one").unwrap();
        let error = publication.rollback().unwrap_err();
        assert!(format!("{error:#}").contains("无法确认导入文件归属"));
        assert_eq!(fs::read(destination).unwrap(), b"one");
        assert_eq!(fs::read(fixture.staging.join(relative)).unwrap(), b"one");
        assert!(publication.owner.marker().is_file());
    }

    #[test]
    fn restart_after_preserving_before_private_cleanup_leaves_new_directory_and_original_bytes() {
        let fixture = Fixture::new();
        let publication = fixture.reserve(false);
        File::create_new(fixture.target.join("one.cbz")).unwrap();
        let preserved = preservation::preserve(&publication.owner, &publication.journal, || Ok(()))
            .unwrap()
            .join("one.cbz");
        assert!(publication.journal.exists());
        fs::create_dir(&fixture.target).unwrap();
        fs::write(fixture.target.join("user-file"), b"retain").unwrap();
        set_pending_import_journal(&fixture.target, None);
        recover_interrupted_imports(&fixture.root, &fixture.records).unwrap();
        assert!(!publication.journal.exists());
        assert!(!fixture.staging.exists());
        assert_eq!(
            fs::read(fixture.target.join("user-file")).unwrap(),
            b"retain"
        );
        assert!(preserved.is_file());
    }

    #[test]
    fn interrupted_preservation_retries_with_a_stable_snapshot_of_a_nonempty_nested_page() {
        let fixture = Fixture::new();
        let files = [PathBuf::from("chapter/0001.png")];
        fs::create_dir(fixture.staging.join("chapter")).unwrap();
        let mut png = io::Cursor::new(Vec::new());
        image::RgbImage::new(3, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let bytes = png.into_inner();
        fs::write(fixture.staging.join(&files[0]), &bytes).unwrap();
        let publication = fixture.reserve_files(&files, false).unwrap();
        fs::create_dir(fixture.target.join("chapter")).unwrap();
        let page = fixture.target.join(&files[0]);
        let file = File::create_new(&page).unwrap();
        copy_receipt::record(&publication.journal, &files[0], &file).unwrap();
        drop(file);
        fs::rename(&page, fixture.base.join("stale-inode")).unwrap();
        fs::write(&page, &bytes).unwrap();

        let error = preservation::preserve(&publication.owner, &publication.journal, || {
            anyhow::bail!("模拟核验快照后、移走原件前中断")
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("移走原件前中断"));
        assert_eq!(fs::read(&page).unwrap(), bytes);
        assert!(publication.journal.is_file());
        assert_eq!(Fixture::snapshots(&publication).len(), 1);

        recover_target(&fixture.target, -42, &fixture.root, &fixture.records).unwrap();
        assert!(!fixture.target.exists());
        assert!(!publication.journal.exists());
        let snapshots = Fixture::snapshots(&publication);
        assert_eq!(snapshots.len(), 2);
        for snapshot in snapshots {
            let restored = fs::read(snapshot.join(&files[0])).unwrap();
            assert_eq!(restored, bytes);
            assert_eq!(image::load_from_memory(&restored).unwrap().width(), 3);
        }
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

use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};

use super::{
    chapter_dir, native_move, path_exists, verify_directory, Fingerprint, Owner, METADATA,
};

const CLAIM: &str = ".reservation";

pub(super) fn wrapper(owner: &Owner) -> PathBuf {
    owner
        .target
        .with_file_name(format!(".import-preserved-{}", owner.staging_id))
}

fn raw_original(owner: &Owner) -> PathBuf {
    wrapper(owner).join("original")
}

fn snapshot_root(owner: &Owner, id: uuid::Uuid) -> PathBuf {
    wrapper(owner).join(format!("snapshot-{id}"))
}

fn commit_record(journal: &Path) -> PathBuf {
    journal.with_extension("preservation")
}

pub(super) fn cleanup_record(journal: &Path) -> anyhow::Result<()> {
    super::cleanup_file(&commit_record(journal))
}

fn verify_wrapper(path: &Path) -> anyhow::Result<()> {
    verify_directory(path)?;
    let marker = path
        .join(CLAIM)
        .symlink_metadata()
        .context("缺少导入保全目录的认领标记")?;
    ensure!(
        marker.is_file() && marker.len() == 0,
        "导入保全目录的认领标记无效"
    );
    Ok(())
}

/// 原件移入后、清理私有日志前中断时，沿用当时在稳定路径核验过的快照。
pub(super) fn already_preserved(owner: &Owner, journal: &Path) -> anyhow::Result<Option<PathBuf>> {
    let original = raw_original(owner);
    if path_exists(&owner.marker()).context("检查原书目录的认领标记失败")?
        || !path_exists(&original).context("检查已转移的原件失败")?
    {
        return Ok(None);
    }
    verify_wrapper(&wrapper(owner)).context("核对保全目录失败")?;
    // wrapper 已核对完整规范路径和认领标记。两个子目录的名字由本事务生成；
    // 在公共 FUSE 上，目录移交后再对深层子路径调用 realpath 偶尔会返回 ENOENT。
    // 从已核验的父目录枚举实际条目，拒绝链接和非目录。
    let children: Vec<_> = fs::read_dir(wrapper(owner))?.collect::<io::Result<_>>()?;
    let verify_child = |child: &Path| -> anyhow::Result<()> {
        let entry = children
            .iter()
            .find(|entry| Some(entry.file_name().as_os_str()) == child.file_name())
            .with_context(|| format!("保全目录缺少 {}", child.display()))?;
        ensure!(
            entry.file_type()?.is_dir() && child.symlink_metadata()?.is_dir(),
            "保全子目录已变更：{}",
            child.display()
        );
        Ok(())
    };
    verify_child(&original)?;
    let receipt = commit_record(journal);
    let file =
        File::open(&receipt).with_context(|| format!("打开保全回执 {} 失败", receipt.display()))?;
    let id: uuid::Uuid = serde_json::from_reader(file).context("读取已核验保全快照的位置失败")?;
    let snapshot = snapshot_root(owner, id);
    verify_child(&snapshot)?;
    Ok(Some(snapshot))
}

pub(super) fn preserve(
    owner: &Owner,
    journal: &Path,
    before_move: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PathBuf> {
    owner.verify_claim(journal)?;
    ensure!(
        owner.created_dir || owner.reserved_empty_dir,
        "无法证明导入事务独占目录，已保留原文件"
    );
    let tree = inspect_unfinished_tree(owner)?;
    let wrapper = wrapper(owner);
    match fs::create_dir(&wrapper) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => verify_directory(&wrapper)?,
        Err(error) => return Err(error).context("预留导入保全目录失败"),
    }
    let claim = wrapper.join(CLAIM);
    if !path_exists(&claim)? {
        ensure!(
            fs::read_dir(&wrapper)?.next().transpose()?.is_none(),
            "未认领的导入保全目录已有文件，已保留原文件"
        );
        File::create_new(&claim)?.sync_all()?;
    }
    verify_wrapper(&wrapper)?;
    let original = raw_original(owner);
    ensure!(!path_exists(&original)?, "保全原件位置已占用，已保留原文件");
    // 每次取新快照。拷贝或读回中断只留下隔离副本，原目录和私有事务都保持原样。
    let snapshot_id = uuid::Uuid::new_v4();
    let snapshot = snapshot_root(owner, snapshot_id);
    copy_snapshot(&owner.target, &snapshot, &tree)?;
    crate::atomic_fs::write(&commit_record(journal), serde_json::to_vec(&snapshot_id)?)
        .context("记录已核验的保全快照失败")?;
    before_move()?;
    owner.verify_claim(journal)?;
    ensure!(
        inspect_unfinished_tree(owner)? == tree,
        "待保全目录已有变化，已保留原件"
    );
    let moved = match native_move(&owner.target, &original) {
        // 旧 FUSE 没有 NOREPLACE。这里仅移走已核验的独占原件，用户读回走稳定快照。
        // 本事务专用的已认领目录中，普通目录改名不会覆盖文件或非空目录。
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            ensure!(
                !path_exists(&original)?,
                "保全目标已出现其他目录，已保留原文件"
            );
            fs::rename(&owner.target, &original)
        }
        result => result,
    };
    moved.with_context(|| format!("转移未完成导入原件到 `{}` 失败", original.display()))?;
    Ok(snapshot)
}

#[derive(Default, PartialEq, Eq)]
struct Tree {
    files: Vec<PathBuf>,
    chapters: Vec<PathBuf>,
}

fn inspect_unfinished_tree(owner: &Owner) -> anyhow::Result<Tree> {
    let metadata = owner.target.join(METADATA);
    if path_exists(&metadata)? {
        // 即使标记仍在，也不能移动格式有效的既有作品。
        let bytes = fs::read(&metadata).context("无法核对待保全目录的元数据")?;
        ensure!(
            serde_json::from_slice::<crate::types::Comic>(&bytes).is_err(),
            "目录已有有效元数据，已保留原文件"
        );
    }
    let mut tree = Tree::default();
    let files: HashSet<_> = owner.files.iter().map(PathBuf::as_path).collect();
    let chapters: HashSet<_> = files.iter().filter_map(|path| chapter_dir(path)).collect();
    let marker = owner.marker();
    let hidden = owner.hidden_metadata();
    for entry in fs::read_dir(&owner.target)? {
        let entry = entry?;
        let name = entry.file_name();
        let relative = Path::new(&name);
        if entry.file_type()?.is_dir() && chapters.contains(relative) {
            verify_directory(&entry.path())?;
            tree.chapters.push(relative.to_path_buf());
            for child in fs::read_dir(entry.path())? {
                let child = child?;
                let child_path = relative.join(child.file_name());
                ensure!(
                    child.file_type()?.is_file() && files.contains(child_path.as_path()),
                    "导入目录包含清单外对象，已保留原目录：{}",
                    child.path().display()
                );
                tree.files.push(child_path);
            }
        } else {
            ensure!(
                entry.file_type()?.is_file()
                    && (files.contains(relative)
                        || entry.path() == marker
                        || relative == hidden
                        || relative == Path::new(METADATA)),
                "导入目录包含清单外对象，已保留原目录：{}",
                entry.path().display()
            );
            tree.files.push(relative.to_path_buf());
        }
    }
    tree.files.sort_unstable();
    tree.chapters.sort_unstable();
    Ok(tree)
}

fn copy_snapshot(source: &Path, snapshot: &Path, tree: &Tree) -> anyhow::Result<()> {
    fs::create_dir(snapshot)?;
    for dir in &tree.chapters {
        fs::create_dir(snapshot.join(dir))?;
    }
    for relative in &tree.files {
        let original = source.join(relative);
        let destination = snapshot.join(relative);
        ensure!(
            original.symlink_metadata()?.is_file(),
            "待保全文件已变化：{}",
            original.display()
        );
        let mut output = File::create_new(&destination)?;
        let fingerprint = Fingerprint::stream(File::open(original)?, &mut output)?;
        output.sync_all()?;
        drop(output);
        ensure!(
            Fingerprint::read(&destination)? == Some(fingerprint),
            "保全文件读回不一致：{}",
            destination.display()
        );
    }
    Ok(())
}

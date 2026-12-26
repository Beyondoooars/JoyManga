use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use parking_lot::{Mutex, MutexGuard};

const LOCK_SHARDS: usize = 64;
static REPLACE_LOCKS: OnceLock<[Mutex<()>; LOCK_SHARDS]> = OnceLock::new();

fn lock_shards() -> &'static [Mutex<()>; LOCK_SHARDS] {
    REPLACE_LOCKS.get_or_init(|| std::array::from_fn(|_| Mutex::new(())))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component);
                }
            }
            Component::CurDir => {}
            other => normalized.push(other),
        }
    }
    normalized
}

fn normalized_lock_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let abs = if path.is_absolute() {
        normalize_lexical(path)
    } else if let Ok(cwd) = std::env::current_dir() {
        normalize_lexical(&cwd.join(path))
    } else {
        normalize_lexical(path)
    };
    let mut tail = Vec::new();
    let mut cursor = abs.as_path();
    while !cursor.as_os_str().is_empty() {
        if let Ok(canonical) = std::fs::canonicalize(cursor) {
            let mut key = canonical;
            for part in tail.into_iter().rev() {
                key.push(part);
            }
            return key;
        }
        let Some(name) = cursor.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    abs
}

fn lock_shard_index(path: &Path) -> usize {
    let key = normalized_lock_key(path);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for ch in key.to_string_lossy().chars() {
        for lower in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            for byte in lower.encode_utf8(&mut buf).as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    (hash as usize) % LOCK_SHARDS
}

fn replace_guard_for(path: &Path) -> MutexGuard<'static, ()> {
    lock_shards()[lock_shard_index(path)].lock()
}

/// 按规范化目标路径分片的替换事务锁。阅读器读取归档与提交方替换同一路径时先拿同一分片锁，
/// 保证「提交方释放读句柄 → 重命名」之间不会被重新打开插入（FUSE 下触发 ETXTBSY），
/// 同时允许不同漫画/不同缓存文件完全并行。
pub fn commit_guard(path: &Path) -> MutexGuard<'static, ()> {
    replace_guard_for(path)
}

/// 提交前要做的全局清理（由 lib.rs 注册为「释放阅读器归档句柄」）。
///
/// 必须在持有替换锁之后调用：否则释放与重命名之间阅读器会重新打开旧文件，
/// FUSE 依旧拒绝改名。用回调注册是为了避免 atomic_fs 反向依赖阅读器模块。
type PreCommitHook = Box<dyn Fn(&Path) + Send + Sync>;

static PRE_COMMIT_HOOK: OnceLock<PreCommitHook> = OnceLock::new();

pub fn set_pre_commit_hook(hook: impl Fn(&Path) + Send + Sync + 'static) {
    let _ = PRE_COMMIT_HOOK.set(Box::new(hook));
}

fn run_pre_commit_hook(target: &Path) {
    if let Some(hook) = PRE_COMMIT_HOOK.get() {
        hook(target);
    }
}

fn sibling_path(path: &Path, marker: &str) -> Result<PathBuf> {
    let parent = path
        .parent()
        .context(format!("`{}`没有父目录", path.display()))?;
    let file_name = path
        .file_name()
        .context(format!("`{}`没有文件名", path.display()))?
        .to_string_lossy();
    // 限制基础文件名长度，防止拼上前缀和UUID后超出系统文件名长度限制(255字节)
    let max_base_bytes = 120;
    let safe_stem = crate::utils::truncate_utf8_by_bytes(&file_name, max_base_bytes);
    let safe_stem = if safe_stem.is_empty() {
        "tmp"
    } else {
        safe_stem
    };
    Ok(parent.join(format!(".{safe_stem}.{marker}-{}", uuid::Uuid::new_v4())))
}

pub fn temp_path(path: &Path) -> Result<PathBuf> {
    sibling_path(path, "part")
}

/// 移动单个新文件，由文件系统原子拒绝已经存在的目标。
#[cfg(any(target_os = "android", target_os = "linux"))]
pub(crate) fn move_file_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let from_name = CString::new(from.as_os_str().as_bytes())?;
    let to_name = CString::new(to.as_os_str().as_bytes())?;
    // Bionic 的 renameat2 包装器在较新 API 才可用，使用内核调用保持 Android 7 兼容。
    // 两个路径都以 NUL 结束，并在系统调用返回前保持有效。
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from_name.as_ptr(),
            libc::AT_FDCWD,
            to_name.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
    ) {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, error));
    }
    Err(error)
}

#[cfg(windows)]
pub(crate) fn move_file_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let from: Vec<_> = from.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<_> = to.as_os_str().encode_wide().chain([0]).collect();
    // NUL 结尾路径在函数返回前保持有效。未设置 MOVEFILE_REPLACE_EXISTING。
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
pub(crate) fn move_file_no_replace(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    write_checked(path, contents, |_| Ok(()))
}

pub fn write_checked<F>(path: &Path, contents: impl AsRef<[u8]>, validate_existing: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let parent = path
        .parent()
        .context(format!("`{}`没有父目录", path.display()))?;
    std::fs::create_dir_all(parent).context(format!("创建目录`{}`失败", parent.display()))?;

    let temp_path = temp_path(path)?;
    let result = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .context(format!("创建临时文件`{}`失败", temp_path.display()))?;
        file.write_all(contents.as_ref())
            .context(format!("写入临时文件`{}`失败", temp_path.display()))?;
        file.sync_all()
            .context(format!("同步临时文件`{}`失败", temp_path.display()))?;
        drop(file);
        commit_file_checked(&temp_path, path, validate_existing)
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_NOT_SAME_DEVICE = 17 on Windows
        err.raw_os_error() == Some(17)
    }
    #[cfg(not(windows))]
    {
        // EXDEV = 18 on Linux/Android
        err.raw_os_error() == Some(18)
    }
}

/// 目标/来源文件仍被其他程序占用，无法直接改名。
///
/// Linux/Android 上是 ETXTBSY(26)；Windows 上占用表现为共享冲突/拒绝访问
/// （5、32、33），26 在那里是 ERROR_NOT_DOS_DISK，与占用无关。
fn is_file_busy(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(5 | 32 | 33))
    }
    #[cfg(not(windows))]
    {
        err.raw_os_error() == Some(26)
    }
}

/// 覆盖写入并落盘。目标已存在时 `std::fs::copy` 会先截断，因此调用方必须先备份。
fn copy_over(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new().write(true).open(to)?.sync_all()
}

/// 把旧文件先复制一份恢复副本；失败则原文件保持不变，操作直接报错。
///
/// 覆盖写入会先截断目标，若中途失败（空间不足、进程被杀）旧归档就没了。
/// 公共存储上覆盖写是唯一允许的提交方式，只能先备份再写。
fn backup_for_overwrite(target: &Path) -> Result<PathBuf> {
    let backup = sibling_path(target, "recover")?;
    std::fs::copy(target, &backup).context(format!(
        "备份原文件`{}`失败，为避免覆盖后无法恢复已中止",
        target.display()
    ))?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(&backup)?
        .sync_all()
        .context(format!("同步恢复副本`{}`失败", backup.display()))?;
    Ok(backup)
}

fn rename_or_copy_fallback(from: &Path, to: &Path) -> Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device_error(&err) => {
            // 跨卷也先在目标卷准备完整文件，禁止直接复制到正式目标。
            let staged = temp_path(to)?;
            let result = (|| -> Result<()> {
                std::fs::copy(from, &staged).context("准备跨卷文件失败")?;
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&staged)?
                    .sync_all()?;
                // 目标同样可能被占用：复用直接替换路径的重命名→覆盖写入回退
                rename_or_copy_fallback(&staged, to).context("提交跨卷文件失败")?;
                let _ = std::fs::remove_file(from);
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&staged);
            }
            result
        }
        Err(err) if is_file_busy(&err) => {
            // 公共存储（FUSE）拒绝重命名仍被打开的文件。系统媒体扫描、文件管理器预览
            // 都可能暂时持有正式文件；覆盖写是允许的。覆盖会先截断目标，所以目标已存在时
            // 先留一份完整恢复副本：中途失败（空间不足/进程被杀）时把副本放回去。
            let backup = if to.exists() {
                Some(backup_for_overwrite(to)?)
            } else {
                None
            };
            let copy_result = copy_over(from, to);
            match copy_result {
                Ok(()) => {
                    if let Some(backup) = &backup {
                        // 副本已经用不上；删不掉也只是多一个隐藏文件，不影响正式数据
                        if let Err(error) = std::fs::remove_file(backup) {
                            tracing::warn!(
                                backup = %backup.display(),
                                error = %error,
                                "删除恢复副本失败，该隐藏文件可手动删除"
                            );
                        }
                    }
                    let _ = std::fs::remove_file(from);
                    tracing::warn!(
                        target = %to.display(),
                        "目标文件被占用，已改用覆盖写入提交"
                    );
                    Ok(())
                }
                Err(error) => {
                    if let Some(backup) = &backup {
                        match copy_over(backup, to) {
                            Ok(()) => {
                                let _ = std::fs::remove_file(backup);
                            }
                            Err(restore_error) => {
                                tracing::error!(
                                    target = %to.display(),
                                    backup = %backup.display(),
                                    error = %restore_error,
                                    "覆盖写入失败且未能自动还原，已保留恢复副本"
                                );
                            }
                        }
                    }
                    Err(error).context(format!(
                        "目标文件`{}`被其他程序占用，改为覆盖写入也失败",
                        to.display()
                    ))
                }
            }
        }
        Err(err) => Err(err).context(format!(
            "将临时文件`{}`替换为`{}`失败",
            from.display(),
            to.display()
        )),
    }
}

#[cfg(test)]
mod busy_fallback_tests {
    use super::*;

    #[test]
    fn replacing_an_existing_file_commits_new_contents_without_leftovers() {
        // 部分平台在目标被其他程序打开时会拒绝重命名；无论走哪条路径，
        // 正式路径都必须拿到新内容且不残留临时文件。
        let dir = std::env::temp_dir().join(format!("jm-busy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("book.cbz");
        std::fs::write(&target, b"old").unwrap();
        let temp = temp_path(&target).unwrap();
        std::fs::write(&temp, b"new").unwrap();
        drop(std::fs::File::open(&target).unwrap());
        commit_file_checked(&temp, &target, |_| Ok(())).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!temp.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

pub fn commit_file_checked<F>(
    temp_path: &Path,
    target_path: &Path,
    validate_existing: F,
) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let _guard = replace_guard_for(target_path);
    match target_path.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return rename_or_copy_fallback(temp_path, target_path);
        }
        Err(error) => {
            return Err(error).context(format!("无法检查替换目标`{}`", target_path.display()))
        }
    }

    validate_existing(target_path)
        .context(format!("拒绝替换已有文件`{}`", target_path.display()))?;

    // 锁已持有：此刻释放阅读器的读句柄，到重命名之间阅读器无法再打开旧文件
    run_pre_commit_hook(target_path);
    // 同目录直接替换文件，避免先移走正式文件留下缺失窗口。
    rename_or_copy_fallback(temp_path, target_path)
}

/// 恢复旧版本在两次 rename 之间或覆盖写入中断留下的文件备份。
/// 有多个候选时保留全部文件并报错，避免猜测后覆盖用户配置。
pub fn recover_file_backup(path: &Path) -> Result<()> {
    let _guard = replace_guard_for(path);
    if path.exists() {
        return Ok(());
    }
    if let Some(backup) = find_legacy_file_backup(path)? {
        std::fs::rename(backup, path).context("恢复旧版文件备份失败")?;
        tracing::warn!(path = %path.display(), "已恢复旧版本遗留的文件备份");
        return Ok(());
    }
    if let Some(recover) = find_overwrite_recover_backup(path)? {
        std::fs::rename(recover, path).context("恢复覆盖写中断副本失败")?;
        tracing::warn!(path = %path.display(), "已恢复覆盖写入中断遗留的文件副本");
    }
    Ok(())
}

/// 查找旧版中断写入留下的备份，供只读扫描和恢复流程使用。
pub(crate) fn find_legacy_file_backup(path: &Path) -> Result<Option<PathBuf>> {
    find_named_file_backup(path, "backup")
}

/// 查找覆盖写回退（`backup_for_overwrite`）在进程异常终止后遗留的单一 `.recover-<uuid>` 副本。
pub(crate) fn find_overwrite_recover_backup(path: &Path) -> Result<Option<PathBuf>> {
    find_named_file_backup(path, "recover")
}

fn find_named_file_backup(path: &Path, tag: &str) -> Result<Option<PathBuf>> {
    let parent = path.parent().context("恢复文件没有父目录")?;
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("读取恢复文件的父目录失败"),
    };
    let name = path
        .file_name()
        .context("恢复文件没有文件名")?
        .to_string_lossy();
    let prefix = format!(".{name}.{tag}-");
    let mut backups = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name
            .strip_prefix(&prefix)
            .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok())
            && entry.file_type()?.is_file()
        {
            backups.push(entry.path());
        }
    }
    anyhow::ensure!(
        backups.len() <= 1,
        "`{}`存在多个恢复备份，请先确认需要保留的版本",
        path.display()
    );
    Ok(backups.pop())
}

/// 将文件或目录原子重命名移出到隐藏的 .trash-UUID 临时目录中，
/// 在文件系统同卷下 rename 属于毫秒级原子操作，实现瞬间与资料库解绑。
#[cfg(test)]
pub fn evict_to_trash(path: &Path) -> Result<PathBuf> {
    let _guard = replace_guard_for(path);
    if !path.exists() {
        return Ok(path.to_path_buf());
    }
    let trash_path = sibling_path(path, "trash")?;
    std::fs::rename(path, &trash_path).context(format!(
        "将`{}`原子移出到临时回收区`{}`失败",
        path.display(),
        trash_path.display()
    ))?;
    Ok(trash_path)
}

fn has_pending_removal_journal(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".library-delete-")
        })
    })
}

/// 扫描并清理指定目录下遗留的隐藏回收临时目录（命名形如 `.*.trash-{UUID}`）。
/// 用于应用启动时清理先前崩溃或未正常结束的后台异步删除任务遗留物。
#[cfg(test)]
pub fn cleanup_residual_trash(dir: &Path) -> Result<usize> {
    cleanup_residual_trash_with_journal_dir(dir, None)
}

/// 扫描并清理指定目录下遗留的隐藏回收临时目录；若传入 `journal_dir`（配置目录），
/// 同时检查该目录中是否存在未完成的 `.library-delete-*` 事务日志，防止误删待恢复文件。
pub fn cleanup_residual_trash_with_journal_dir(
    dir: &Path,
    journal_dir: Option<&Path>,
) -> Result<usize> {
    if !dir.exists() || !dir.is_dir() {
        return Ok(0);
    }
    // 书库删除事务使用同一个隔离命名（`.<name>.trash-<uuid>`），而事务日志保存在配置目录中。
    // 任一位置存在未完成的事务日志时，这些隔离文件可能还要回滚，必须交给启动恢复处理。
    if has_pending_removal_journal(dir) || journal_dir.is_some_and(has_pending_removal_journal) {
        tracing::debug!("存在未完成的删除事务，跳过本次隔离文件清理");
        return Ok(0);
    }
    let mut cleaned_count = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(error = %err, "读取目录项失败");
                continue;
            }
        };
        let file_name = entry.file_name();
        let file_name_str = file_name.to_string_lossy();
        // 注意：`.recover-` 恢复副本不在此清理。它只在「覆盖写失败且自动还原也失败」时
        // 残留，可能是用户数据的唯一副本；自动删除会让那次失败彻底不可挽回。
        let is_trash = file_name_str.starts_with('.')
            && file_name_str
                .rsplit(".trash-")
                .next()
                .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok());
        if is_trash {
            let path = entry.path();
            let _guard = replace_guard_for(&path);
            let remove_res = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            match remove_res {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "已清理残留的隔离临时目录/文件");
                    cleaned_count += 1;
                }
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "清理残留隔离文件失败");
                }
            }
        }
    }
    Ok(cleaned_count)
}

#[cfg(test)]
mod tests {
    use super::{
        cleanup_residual_trash, commit_file_checked, evict_to_trash, recover_file_backup,
        sibling_path, write, write_checked,
    };
    use anyhow::anyhow;
    use std::path::{Path, PathBuf};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("joymanga-atomic-fs-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rejected_file_replacement_preserves_existing_contents() {
        let sandbox = TestDir::new();
        let target = sandbox.path().join("metadata.json");
        write(&target, "old").unwrap();

        let result = write_checked(&target, "new", |_| Err(anyhow!("wrong identity")));

        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(target).unwrap(), "old");
    }

    #[test]
    fn replacement_failure_keeps_original_at_official_path() {
        let sandbox = TestDir::new();
        let target = sandbox.path().join("config.json");
        write(&target, "old").unwrap();
        assert!(
            commit_file_checked(&sandbox.path().join("missing.part"), &target, |_| Ok(())).is_err()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        write(&target, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(std::fs::read_dir(sandbox.path()).unwrap().count(), 1);
    }

    #[test]
    fn restores_single_backup_without_promoting_partial_file() {
        let sandbox = TestDir::new();
        let target = sandbox.path().join("config.json");
        let backup = sibling_path(&target, "backup").unwrap();
        std::fs::write(&backup, "old").unwrap();
        std::fs::write(sibling_path(&target, "part").unwrap(), "partial").unwrap();
        recover_file_backup(&target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(!backup.exists());
        // 已有正式文件时，即使存在旧备份也不能覆盖。
        std::fs::write(&backup, "stale").unwrap();
        recover_file_backup(&target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(backup.exists());
    }

    #[test]
    fn ambiguous_backups_are_preserved_instead_of_resetting_config() {
        let sandbox = TestDir::new();
        let target = sandbox.path().join("config.json");
        for contents in ["one", "two"] {
            std::fs::write(sibling_path(&target, "backup").unwrap(), contents).unwrap();
        }
        assert!(recover_file_backup(&target).is_err());
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(sandbox.path()).unwrap().count(), 2);
    }

    #[test]
    fn evict_to_trash_moves_path_out_atomically() {
        let sandbox = TestDir::new();
        let target = sandbox.path().join("sample_comic");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("01.jpg"), b"test").unwrap();
        assert!(target.exists());

        let trash = evict_to_trash(&target).expect("evict to trash should succeed");
        assert!(!target.exists());
        assert!(trash.exists());
        assert!(trash.join("01.jpg").exists());

        std::fs::remove_dir_all(&trash).unwrap();
    }

    #[test]
    fn cleanup_residual_trash_removes_trash_folders_and_keeps_normal_files() {
        let sandbox = TestDir::new();
        let normal_comic = sandbox.path().join("normal_comic");
        std::fs::create_dir_all(&normal_comic).unwrap();
        std::fs::write(normal_comic.join("01.jpg"), b"image").unwrap();

        // 模拟先前崩溃留下的 .trash 目录和文件
        let trash_id = uuid::Uuid::new_v4();
        let trash_dir = sandbox.path().join(format!(".comic.trash-{trash_id}"));
        std::fs::create_dir_all(&trash_dir).unwrap();
        std::fs::write(trash_dir.join("01.jpg"), b"trash").unwrap();

        let non_trash_hidden = sandbox.path().join(".other_hidden");
        std::fs::create_dir_all(&non_trash_hidden).unwrap();

        assert!(trash_dir.exists());
        assert!(normal_comic.exists());
        assert!(non_trash_hidden.exists());

        // 覆盖写失败留下的恢复副本不能自动删除：它可能是用户数据的唯一副本
        let recover_copy = sandbox
            .path()
            .join(format!(".book.cbz.recover-{}", uuid::Uuid::new_v4()));
        std::fs::write(&recover_copy, b"recover").unwrap();

        let cleaned = cleanup_residual_trash(sandbox.path()).expect("cleanup should succeed");
        assert_eq!(cleaned, 1);
        assert!(!trash_dir.exists());
        assert!(recover_copy.exists());
        assert!(normal_comic.exists());
        assert!(non_trash_hidden.exists());
    }

    #[test]
    fn sharded_commit_guard_matches_before_and_after_creation_and_does_not_block_other_shards() {
        let sandbox = TestDir::new();
        let path_a = sandbox.path().join("alpha.cbz");
        let shard_before_create = super::lock_shard_index(&path_a);
        std::fs::write(&path_a, b"v1").unwrap();
        let shard_after_create = super::lock_shard_index(&path_a);
        assert_eq!(shard_before_create, shard_after_create);

        let mut index = 0usize;
        let path_b = loop {
            let candidate = sandbox.path().join(format!("beta-{index}.cbz"));
            if super::lock_shard_index(&candidate) != shard_after_create {
                break candidate;
            }
            index += 1;
        };

        let _guard_a = super::commit_guard(&path_a);
        let target_b = path_b.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            write(&target_b, "parallel-ok").unwrap();
            done_tx.send(()).unwrap();
        });
        done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("writing unrelated shard must not be blocked");
        writer.join().unwrap();
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), "parallel-ok");
    }
}

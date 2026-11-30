use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};

use super::Fingerprint;

#[derive(Serialize, Deserialize)]
struct Receipt {
    path: PathBuf,
    identity: (u64, u64),
}

fn directory(journal: &Path) -> PathBuf {
    journal.with_extension("copies")
}

fn path_for(journal: &Path, relative: &Path) -> PathBuf {
    let digest = ring::digest::digest(
        &ring::digest::SHA256,
        relative.as_os_str().as_encoded_bytes(),
    );
    let filename: String = digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    directory(journal).join(filename)
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let stat = file.metadata()?;
    Ok((stat.dev(), stat.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // 文件句柄在调用期间有效，输出结构已分配。
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(not(any(unix, windows)))]
fn identity(_: &File) -> io::Result<(u64, u64)> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(super) fn record(journal: &Path, relative: &Path, file: &File) -> anyhow::Result<()> {
    let receipt = Receipt {
        path: relative.to_path_buf(),
        identity: identity(file)?,
    };
    crate::atomic_fs::write_checked(
        &path_for(journal, relative),
        serde_json::to_vec(&receipt)?,
        |_| anyhow::bail!("复制的归属凭证已存在"),
    )
    .context("保存复制文件的私有归属凭证失败")
}

pub(super) enum CopyEvidence {
    Owned,
    Preserve,
    Unrelated,
}

/// 内容前缀和凭证都成立才允许删除。没有凭证的空文件或 inode 已变的副本只能保全。
pub(super) fn inspect_copy(
    journal: &Path,
    relative: &Path,
    destination: &Path,
    source: &Path,
    expected: Fingerprint,
) -> anyhow::Result<CopyEvidence> {
    let receipt = match File::open(path_for(journal, relative)) {
        Ok(file) => {
            Some(serde_json::from_reader::<_, Receipt>(file).context("解析复制归属凭证失败")?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("读取复制归属凭证失败"),
    };
    ensure!(
        receipt
            .as_ref()
            .is_none_or(|receipt| receipt.path == relative),
        "复制归属凭证路径不匹配"
    );
    ensure!(
        destination.symlink_metadata()?.is_file(),
        "复制目标不是普通文件"
    );
    let mut destination_file = File::open(destination)?;
    let mut remaining = destination_file.metadata()?.len();
    if remaining > expected.bytes || (receipt.is_none() && (remaining != 0 || expected.bytes == 0))
    {
        return Ok(CopyEvidence::Unrelated);
    }
    if Fingerprint::read(source)? != Some(expected) {
        return Ok(CopyEvidence::Unrelated);
    }
    let mut source_file = File::open(source)?;
    let mut destination_buffer = [0; 32 * 1024];
    let mut source_buffer = [0; 32 * 1024];
    while remaining > 0 {
        let n = remaining.min(destination_buffer.len() as u64) as usize;
        destination_file.read_exact(&mut destination_buffer[..n])?;
        source_file.read_exact(&mut source_buffer[..n])?;
        if destination_buffer[..n] != source_buffer[..n] {
            return Ok(CopyEvidence::Unrelated);
        }
        remaining -= n as u64;
    }
    if let Some(receipt) = receipt {
        if identity(&destination_file)? == receipt.identity {
            return Ok(CopyEvidence::Owned);
        }
    }
    Ok(CopyEvidence::Preserve)
}

pub(super) fn cleanup(journal: &Path) -> anyhow::Result<()> {
    match fs::remove_dir_all(directory(journal)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("清除复制归属凭证失败"),
    }
}

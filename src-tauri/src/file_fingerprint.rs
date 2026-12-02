use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileFingerprint {
    pub(crate) bytes: u64,
    sha256: [u8; 32],
}

impl FileFingerprint {
    pub(crate) fn stream(mut from: impl Read, mut to: impl Write) -> io::Result<Self> {
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = [0; 64 * 1024];
        let mut bytes = 0;
        loop {
            let n = from.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            to.write_all(&buffer[..n])?;
            hash.update(&buffer[..n]);
            bytes += n as u64;
        }
        let mut sha256 = [0; 32];
        sha256.copy_from_slice(hash.finish().as_ref());
        Ok(Self { bytes, sha256 })
    }

    pub(crate) fn read(path: &Path) -> anyhow::Result<Option<Self>> {
        let metadata = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("检查文件身份失败"),
        };
        ensure!(metadata.is_file(), "文件不是普通文件：{}", path.display());
        Self::stream(File::open(path)?, io::sink())
            .map(Some)
            .with_context(|| format!("读取文件 `{}` 的摘要失败", path.display()))
    }
}

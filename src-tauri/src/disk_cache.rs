//! 通用按来源指纹命名的磁盘缓存原语（供封面缩略图与页面尺寸缓存复用）。
//!
//! 两个调用方必须保持以下差异语义：
//! - 封面缩略图缓存可走 `atomic_fs::write` 原子写入；
//! - 页面尺寸缓存由阅读器在持有替换锁期间写入，必须走普通 `std::fs::write`，
//!   避免同一分片锁重入死锁。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::RwLock;

/// 提取来源文件指纹所需的元数据 `(修改时间纳秒, 字节长度)`；取不到元数据时返回 `None`。
pub(crate) fn source_stamp(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos() as u64);
    Some((mtime, metadata.len()))
}

pub(crate) struct DiskCache {
    dir: RwLock<Option<PathBuf>>,
    write_count: AtomicU32,
    max_entries: usize,
    max_total_bytes: Option<u64>,
    prune_every: u32,
    extension: &'static str,
    atomic_write: bool,
}

impl DiskCache {
    pub(crate) const fn new(
        max_entries: usize,
        prune_every: u32,
        extension: &'static str,
        atomic_write: bool,
    ) -> Self {
        Self {
            dir: RwLock::new(None),
            write_count: AtomicU32::new(0),
            max_entries,
            max_total_bytes: None,
            prune_every,
            extension,
            atomic_write,
        }
    }

    pub(crate) const fn with_max_bytes(mut self, max_total_bytes: u64) -> Self {
        self.max_total_bytes = Some(max_total_bytes);
        self
    }

    /// 设置缓存目录；传 `None` 或空路径可关闭缓存（测试与无配置场景）。
    pub(crate) fn set_dir(&self, dir: Option<PathBuf>) {
        *self.dir.write() = dir.filter(|path| !path.as_os_str().is_empty());
    }

    pub(crate) fn dir(&self) -> Option<PathBuf> {
        self.dir.read().clone()
    }

    /// FNV-1a：只用于生成缓存文件名，不承担安全职责。
    pub(crate) fn fingerprint(path: &Path, stamp: (u64, u64), extra_salt: &[u64]) -> u64 {
        let mut hash = crate::utils::fnv1a_64(path.to_string_lossy().as_bytes());
        for value in [stamp.0, stamp.1]
            .into_iter()
            .chain(extra_salt.iter().copied())
        {
            hash = crate::utils::fnv1a_64_extend(hash, &value.to_le_bytes());
        }
        hash
    }

    fn cache_path(
        &self,
        cache_dir: &Path,
        source: &Path,
        stamp: (u64, u64),
        extra_salt: &[u64],
    ) -> PathBuf {
        cache_dir.join(format!(
            "{:016x}.{}",
            Self::fingerprint(source, stamp, extra_salt),
            self.extension
        ))
    }

    /// 读取原始缓存字节及对应路径；由调用方校验有效性后再调用 [`Self::touch`]。
    pub(crate) fn read_raw(
        &self,
        source: &Path,
        stamp: (u64, u64),
        extra_salt: &[u64],
    ) -> Option<(PathBuf, Vec<u8>)> {
        let cache_dir = self.dir()?;
        let path = self.cache_path(&cache_dir, source, stamp, extra_salt);
        let bytes = std::fs::read(&path).ok()?;
        Some((path, bytes))
    }

    pub(crate) fn write_raw(
        &self,
        source: &Path,
        stamp: (u64, u64),
        extra_salt: &[u64],
        bytes: &[u8],
    ) {
        let Some(cache_dir) = self.dir() else {
            return;
        };
        let cache_path = self.cache_path(&cache_dir, source, stamp, extra_salt);
        if std::fs::create_dir_all(&cache_dir).is_ok() {
            if self.atomic_write {
                let _ = crate::atomic_fs::write(&cache_path, bytes);
            } else {
                // 应用私有目录下的派生缓存无需触碰外层持有的 REPLACE_LOCKS（避免重入死锁），
                // 改用同目录临时文件 + rename 原子提交，防止并发读到半截 JSON/图片；
                // 写失败或 rename 失败均直接清理临时文件放弃本次缓存，绝不退回原地截断非原子写。
                let temp_path = cache_dir.join(format!(".tmp-{}", uuid::Uuid::new_v4()));
                if std::fs::write(&temp_path, bytes).is_err()
                    || std::fs::rename(&temp_path, &cache_path).is_err()
                {
                    let _ = std::fs::remove_file(&temp_path);
                }
            }
            if self
                .write_count
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(self.prune_every)
            {
                self.prune_with_byte_limit(&cache_dir, self.max_entries, self.max_total_bytes);
            }
        }
    }

    /// 用改写文件时间的方式标记“最近使用”，避免额外维护一份访问记录；
    /// 距离上次更新不足 1 小时时跳过写打开，消除高频书库扫描对数百个缓存文件的闪存 inode 写放大。
    pub(crate) fn touch(path: &Path) {
        let now = std::time::SystemTime::now();
        let recently_touched = std::fs::metadata(path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(3600));
        if recently_touched {
            return;
        }
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
            let _ = file.set_modified(now);
        }
    }

    /// 只保留最近使用的 `keep` 个缓存文件，并顺带清理超过 5 分钟的异常残留临时文件。
    #[cfg(test)]
    pub(crate) fn prune_to(&self, cache_dir: &Path, keep: usize) {
        self.prune_with_byte_limit(cache_dir, keep, None);
    }

    pub(crate) fn prune_with_byte_limit(
        &self,
        cache_dir: &Path,
        keep: usize,
        max_total_bytes: Option<u64>,
    ) {
        let Ok(entries) = std::fs::read_dir(cache_dir) else {
            return;
        };
        let now = std::time::SystemTime::now();
        let stale_temp_age = std::time::Duration::from_secs(300);
        let mut files: Vec<(PathBuf, std::time::SystemTime, u64)> = Vec::new();

        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if name.starts_with(".tmp-") || name.contains(".part-") {
                if now
                    .duration_since(modified)
                    .is_ok_and(|age| age >= stale_temp_age)
                {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case(self.extension))
            {
                files.push((path, modified, meta.len()));
            }
        }

        let mut total_bytes: u64 = files.iter().map(|(_, _, len)| *len).sum();
        let over_count = files.len() > keep;
        let over_bytes = max_total_bytes.is_some_and(|limit| total_bytes > limit);
        if !over_count && !over_bytes {
            return;
        }

        files.sort_by_key(|(_, modified, _)| *modified);
        let mut remaining = files.len();
        for (path, _, len) in files {
            let need_drop_count = remaining > keep;
            let need_drop_bytes = max_total_bytes.is_some_and(|limit| total_bytes > limit);
            if !need_drop_count && !need_drop_bytes {
                break;
            }
            let _ = std::fs::remove_file(&path);
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DiskCache;
    use std::path::Path;

    #[test]
    fn fingerprint_varies_with_extra_salt() {
        let path = Path::new("book.cbz");
        let stamp = (100, 200);
        assert_eq!(
            DiskCache::fingerprint(path, stamp, &[]),
            DiskCache::fingerprint(path, stamp, &[])
        );
        assert_ne!(
            DiskCache::fingerprint(path, stamp, &[]),
            DiskCache::fingerprint(path, stamp, &[64_000_000])
        );
        assert_ne!(
            DiskCache::fingerprint(path, stamp, &[16_000_000]),
            DiskCache::fingerprint(path, stamp, &[64_000_000])
        );
    }

    #[test]
    fn prune_with_byte_limit_evicts_oldest_entries_and_cleans_temp_files() {
        let dir = std::env::temp_dir().join(format!("jm-disk-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache = DiskCache::new(10, 100, "img", false);
        cache.set_dir(Some(dir.clone()));

        cache.write_raw(Path::new("k1"), (1, 0), &[], &[1u8; 600]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        cache.write_raw(Path::new("k2"), (2, 0), &[], &[2u8; 600]);

        let stale_tmp = dir.join(".tmp-stale");
        std::fs::write(&stale_tmp, b"leftover").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&stale_tmp)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(360))
            .unwrap();
        let active_tmp = dir.join(".tmp-active");
        std::fs::write(&active_tmp, b"writing").unwrap();

        cache.prune_with_byte_limit(&dir, 10, Some(700));

        assert!(!stale_tmp.exists());
        assert!(active_tmp.exists());
        assert!(cache.read_raw(Path::new("k1"), (1, 0), &[]).is_none());
        assert!(cache.read_raw(Path::new("k2"), (2, 0), &[]).is_some());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn periodic_prune_enforces_configured_byte_limit_only_on_interval() {
        let dir = std::env::temp_dir().join(format!("jm-disk-periodic-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cache = DiskCache::new(100, 2, "img", false).with_max_bytes(700);
        cache.set_dir(Some(dir.clone()));

        // 第 0 次写入触发周期检查（未超 700 B）
        cache.write_raw(Path::new("k1"), (1, 0), &[], &[1u8; 500]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        // 第 1 次写入不触发全目录遍历（1 % 2 != 0），两项暂存均在
        cache.write_raw(Path::new("k2"), (2, 0), &[], &[2u8; 500]);
        assert!(cache.read_raw(Path::new("k1"), (1, 0), &[]).is_some());
        assert!(cache.read_raw(Path::new("k2"), (2, 0), &[]).is_some());

        std::thread::sleep(std::time::Duration::from_millis(20));
        // 第 2 次写入到达周期（2 % 2 == 0），按字节上限淘汰最旧的 k1/k2，仅留最新 k3
        cache.write_raw(Path::new("k3"), (3, 0), &[], &[3u8; 500]);
        assert!(cache.read_raw(Path::new("k1"), (1, 0), &[]).is_none());
        assert!(cache.read_raw(Path::new("k2"), (2, 0), &[]).is_none());
        assert!(cache.read_raw(Path::new("k3"), (3, 0), &[]).is_some());
        cache.prune_to(&dir, 100);

        std::fs::remove_dir_all(dir).unwrap();
    }
}

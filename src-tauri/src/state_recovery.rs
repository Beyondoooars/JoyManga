use std::path::{Path, PathBuf};

use anyhow::Context;
use tauri_specta::Event;

pub fn background_failure(
    app: Option<&tauri::AppHandle>,
    domain: &str,
    title: &str,
    error: &anyhow::Error,
) {
    tracing::error!(error = %error, domain, "{title}");
    if let Some(app) = app {
        let _ = crate::events::BackgroundFailureEvent {
            domain: domain.into(),
            title: title.into(),
            message: format!("{error:#}"),
            dedupe_key: domain.into(),
        }
        .emit(app);
    }
}

/// 备用文件仅用于隔离上一次未能隔离的损坏原件；下次启动先回读完好的原件。
/// 若主文件在覆盖写回退（`copy_over`）中途被杀导致半截损坏，且同目录存在唯一完好的 `.recover-<uuid>` 副本，
/// 自动用完好副本还原主文件，避免误隔离为 `.corrupt-*` 丢失配置与队列。
pub fn active_path_with(path: &Path, stem: &str, valid: impl Fn(&[u8]) -> bool) -> PathBuf {
    let primary_valid = std::fs::read(path).is_ok_and(|bytes| valid(&bytes));
    if !primary_valid {
        if let Ok(Some(recover_path)) = crate::atomic_fs::find_overwrite_recover_backup(path) {
            if let Ok(bytes) = std::fs::read(&recover_path) {
                if valid(&bytes) && crate::atomic_fs::write(path, bytes).is_ok() {
                    let _ = std::fs::remove_file(&recover_path);
                    tracing::warn!(
                        path = %path.display(),
                        recover = %recover_path.display(),
                        "检测到覆盖写中断留下的完好恢复副本，已自动还原状态文件"
                    );
                    return path.to_path_buf();
                }
            }
        }
    }
    let fallback = path.with_file_name(format!(".{stem}.runtime.json"));
    if !fallback.is_file() {
        return path.to_path_buf();
    }
    // 不能只探测 File::open：旧主文件可打开但内容损坏时，仍须使用本次有效状态。
    if primary_valid || std::fs::read(path).is_ok_and(|bytes| valid(&bytes)) {
        return path.to_path_buf();
    }
    if std::fs::read(&fallback).is_ok_and(|bytes| valid(&bytes)) {
        tracing::warn!(path = %path.display(), fallback = %fallback.display(), "原状态仍不可用，继续使用独立备用文件");
        fallback
    } else {
        // 两份都不可用时交给原加载器隔离，不能用未校验内容覆盖原件。
        tracing::error!(path = %path.display(), fallback = %fallback.display(), "原状态与备用状态均无法读取，保留原路径以便隔离");
        path.to_path_buf()
    }
}

/// 原子写恢复是启动提示，不是启动失败。多个备份不做猜测，原文件仍保留。
pub fn recover_file_backup(path: &Path) -> anyhow::Result<Option<String>> {
    match crate::atomic_fs::recover_file_backup(path) {
        Ok(()) => Ok(None),
        Err(error) => {
            tracing::error!(path = %path.display(), error = %error, "恢复状态文件备份失败");
            Ok(Some(format!(
                "状态文件存在未能自动恢复的备份，原文件未删除：{}",
                path.display()
            )))
        }
    }
}

/// 内容无法安全使用时保留原件；移不走原件则切换独立运行路径，后续保存不能覆盖它。
pub fn preserve_or_use_fallback(path: &Path, stem: &str, problem: &str) -> (PathBuf, String) {
    let backup = path.with_file_name(format!("{stem}.corrupt-{}.json", uuid::Uuid::new_v4()));
    match std::fs::rename(path, &backup) {
        Ok(()) => {
            tracing::error!(path = %path.display(), backup = %backup.display(), problem, "状态文件已隔离保留");
            (
                path.to_path_buf(),
                format!("{problem}；原文件已保留在 {}", backup.display()),
            )
        }
        Err(error) => {
            let fallback = path.with_file_name(format!(".{stem}.runtime.json"));
            tracing::error!(
                path = %path.display(),
                fallback = %fallback.display(),
                error = %error,
                problem,
                "无法隔离状态文件，本次使用独立运行文件"
            );
            (
                fallback,
                format!(
                    "{problem}；原件保留在 {}，本次使用独立运行文件",
                    path.display()
                ),
            )
        }
    }
}

/// 事务恢复也遵循活动路径，不能把已隔离的旧文件重新写回固定名称。
pub fn restore_file(
    path: &Path,
    stem: &str,
    value: Option<&serde_json::Value>,
) -> anyhow::Result<()> {
    match value {
        Some(value) => crate::atomic_fs::write(path, serde_json::to_vec_pretty(value)?)
            .with_context(|| format!("恢复状态文件 {} 失败", path.display())),
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => {
                let (_, message) = preserve_or_use_fallback(path, stem, "旧状态文件无法移除");
                Err(error).context(message)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_primary_state_file_is_restored_from_valid_overwrite_recover_backup() {
        let dir = std::env::temp_dir().join(format!("jm-state-recover-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let primary = dir.join("config.json");
        let recover = dir.join(format!(".config.json.recover-{}", uuid::Uuid::new_v4()));
        std::fs::write(&primary, b"{\"truncated").unwrap();
        std::fs::write(&recover, br#"{"ok":true}"#).unwrap();

        let active = active_path_with(&primary, "config", |bytes| {
            serde_json::from_slice::<serde_json::Value>(bytes).is_ok()
        });
        assert_eq!(active, primary);
        assert_eq!(std::fs::read_to_string(&primary).unwrap(), r#"{"ok":true}"#);
        assert!(!recover.exists());

        std::fs::remove_dir_all(dir).unwrap();
    }
}

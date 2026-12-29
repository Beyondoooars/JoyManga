use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri_specta::Event;

use crate::{
    download_manager::DownloadTaskState,
    types::{ArchiveStage, FailureCount, TaskFailure, TaskStage},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct DownloadSpeedEvent {
    pub speed: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(tag = "event", content = "data")]
pub enum DownloadTaskEvent {
    Create(crate::download_queue::DownloadTaskSnapshot),

    #[serde(rename_all = "camelCase")]
    Update {
        chapter_id: i64,
        revision: u64,
        state: DownloadTaskState,
        stage: TaskStage,
        downloaded_img_count: u32,
        total_img_count: u32,
        failure: Option<TaskFailure>,
        attempts: u32,
        image_failures: Vec<FailureCount>,
        error_message: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(tag = "event", content = "data")]
pub enum DownloadAllFavoritesEvent {
    #[serde(rename_all = "camelCase")]
    GetFavoritesStart {
        #[serde(default)]
        session_epoch: Option<u64>,
    },

    #[serde(rename_all = "camelCase")]
    GetComicsProgress {
        current: i64,
        total: i64,
        #[serde(default)]
        session_epoch: Option<u64>,
    },

    #[serde(rename_all = "camelCase")]
    StartCreateDownloadTasks {
        comic_id: i64,
        comic_title: String,
        current: i64,
        total: i64,
        #[serde(default)]
        session_epoch: Option<u64>,
    },

    #[serde(rename_all = "camelCase")]
    CreatingDownloadTask {
        comic_id: i64,
        current: i64,
        #[serde(default)]
        session_epoch: Option<u64>,
    },

    #[serde(rename_all = "camelCase")]
    EndCreateDownloadTasks {
        comic_id: i64,
        #[serde(default)]
        session_epoch: Option<u64>,
    },

    #[serde(rename_all = "camelCase")]
    GetComicsEnd {
        #[serde(default)]
        session_epoch: Option<u64>,
    },
}

/// 没有命令调用方可承接的后台持久化失败。不要用通用 ERROR 日志代替该事件。
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundFailureEvent {
    pub domain: String,
    pub title: String,
    pub message: String,
    pub dedupe_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ConfigChangedEvent {
    pub config: crate::config::Config,
}

/// 已提交并登记扫描补查路径的导入，与发起导入的 WebView 生命周期无关。
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct LibraryImportsCommittedEvent {
    pub root: PathBuf,
    pub revision: u64,
}

/// 下载完成后的 CBZ 自动整合（合并为单文件 / 逐话命名）过程事件。
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
pub struct ComicArchiveEvent {
    pub root: PathBuf,
    pub revision: u64,
    pub change: ArchiveChange,
}

#[derive(Debug, Clone, Serialize, Type)]
pub struct ComicArchiveSnapshot {
    pub revision: u64,
    pub events: Vec<ComicArchiveEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "event", content = "data")]
pub enum ArchiveChange {
    #[serde(rename_all = "camelCase")]
    Start {
        comic_id: i64,
        comic_title: String,
        mode: crate::types::CbzMode,
        run_id: u64,
        total: u32,
    },
    #[serde(rename_all = "camelCase")]
    Progress {
        comic_id: i64,
        run_id: u64,
        stage: ArchiveStage,
        current: u32,
        total: u32,
    },
    #[serde(rename_all = "camelCase")]
    End {
        comic_id: i64,
        comic_title: String,
        mode: crate::types::CbzMode,
        archive_path: PathBuf,
        run_id: u64,
    },
    #[serde(rename_all = "camelCase")]
    Error {
        comic_id: i64,
        comic_title: String,
        message: String,
        run_id: u64,
        failure: TaskFailure,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct SessionChangedEvent {
    pub session_epoch: u64,
    pub profile: Option<crate::responses::GetUserProfileRespData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct FavoriteChangedEvent {
    pub comic_id: i64,
    pub is_favorite: bool,
    pub session_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[serde(rename_all = "camelCase")]
pub struct CredentialVaultChangedEvent {
    pub status: crate::credential_vault::CredentialVaultStatus,
}

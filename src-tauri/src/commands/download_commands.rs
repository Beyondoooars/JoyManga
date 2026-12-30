use anyhow::anyhow;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::config_updates::LibraryRoot;
use crate::download_manager::CreateDownloadTasksResult;
use crate::errors::{CommandError, CommandErrorKind, CommandResult};
use crate::events::DownloadAllFavoritesEvent;
use crate::extensions::{AnyhowErrorToStringChain, AppHandleExt};
use crate::jm_client::SessionIdentity;
use crate::types::{CbzMode, ChapterInfo, Comic, FavoriteSort};

static DOWNLOAD_ALL_FAVORITES_RUNNING: AtomicBool = AtomicBool::new(false);

/// 「仅 Wi-Fi 下载」的统一入口检查。
///
/// 所有**新建**下载任务的命令都必须经过这里：单章、整本、批量收藏、库存更新。
/// 计费网络下直接拒绝并给出可执行提示，而不是让任务创建后立刻失败
/// （那样用户看不懂原因）。恢复已排队的任务不在此列。
fn ensure_download_allowed(app: &AppHandle, err_title: &str) -> CommandResult<()> {
    let only_wifi = app.get_config().read().download_only_wifi;
    if let Err(reason) = crate::network_state::download_allowed(only_wifi) {
        return Err(CommandError::with_kind(
            err_title,
            anyhow!(reason),
            CommandErrorKind::Network,
        ));
    }
    Ok(())
}

pub(crate) struct SingleFlightGuard<'a>(&'a AtomicBool);

impl<'a> SingleFlightGuard<'a> {
    pub(crate) fn acquire(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for SingleFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[tauri::command(async)]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)]
pub fn get_download_tasks(app: AppHandle) -> Vec<crate::download_queue::TransferSnapshot> {
    app.get_download_manager().snapshots()
}

#[tauri::command(async)]
#[specta::specta]
#[allow(clippy::needless_pass_by_value)]
pub fn get_startup_notices(app: AppHandle) -> Vec<String> {
    app.state::<crate::download_queue::StartupNotices>()
        .messages()
}

#[tauri::command]
#[specta::specta]
pub fn get_archive_snapshot(
    state: tauri::State<'_, crate::archive_finalize::ArchiveFinalizeState>,
) -> crate::events::ComicArchiveSnapshot {
    state.snapshot()
}

/// 对已下载的漫画登记手动整本 CBZ 整理。
/// 供书库的手动「整理为整本」入口使用；下载完成后的自动整理由任务管线触发。
#[tauri::command(async)]
#[specta::specta]
pub async fn promote_comic_archive(
    app: AppHandle,
    comic_id: i64,
    cbz_mode: CbzMode,
    expected_root: std::path::PathBuf,
) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let CbzMode::Merge = cbz_mode;
        crate::archive_finalize::request_manual_finalize(&app, comic_id, &expected_root)
            .map_err(|error| CommandError::from("整本整理失败", error))
    })
    .await
    .map_err(|err| CommandError::from("整本整理任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn create_download_task(
    app: AppHandle,
    comic: Comic,
    chapter_id: i64,
    cbz_mode: Option<CbzMode>,
    expected_root: std::path::PathBuf,
) -> CommandResult<()> {
    let _ = cbz_mode;
    create_download_tasks(app, comic, vec![chapter_id], expected_root)
        .await?
        .require_one()
        .map_err(|err| CommandError::from("创建下载任务失败", err))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn create_download_tasks(
    app: AppHandle,
    mut comic: Comic,
    chapter_ids: Vec<i64>,
    expected_root: std::path::PathBuf,
) -> CommandResult<CreateDownloadTasksResult> {
    let root = LibraryRoot::accept(&app.get_config(), Some(&expected_root))
        .map_err(|err| CommandError::from("创建下载任务失败", err))?;
    tauri::async_runtime::spawn_blocking(move || {
        ensure_download_allowed(&app, "无法开始下载")?;
        if comic.is_downloaded.is_none() {
            super::jm_commands::resolve_local_download_state(&app, &mut comic)
                .map_err(|err| CommandError::from("无法核对本地下载状态", err))?;
        } else {
            super::jm_commands::ensure_complete_local_download_index(&app)
                .map_err(|err| CommandError::from("无法核对本地下载状态", err))?;
        }
        let existing: std::collections::HashSet<_> = comic
            .chapter_infos
            .iter()
            .filter(|chapter| chapter.is_downloaded == Some(true))
            .map(|chapter| chapter.chapter_id)
            .collect();
        let mut pending = chapter_ids;
        let total = pending.len();
        pending.retain(|id| !existing.contains(id));
        let mut result = app
            .get_download_manager()
            .create_download_tasks_with_intent(comic, &pending, &root, None)
            .map_err(|err| CommandError::from("创建下载任务失败", err))?;
        result.skipped += total - pending.len();
        Ok(result)
    })
    .await
    .map_err(|err| CommandError::from("创建下载任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn retry_download_task(
    app: AppHandle,
    chapter_id: i64,
    task_id: String,
) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        ensure_download_allowed(&app, "重试下载失败")?;
        super::jm_commands::ensure_complete_local_download_index(&app)
            .map_err(|err| CommandError::from("无法核对本地下载状态", err))?;
        app.get_download_manager()
            .retry_download_task(chapter_id, &task_id)
            .map_err(|err| CommandError::from("重试下载失败", err))
    })
    .await
    .map_err(|err| CommandError::from("重试下载失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn pause_download_task(
    app: AppHandle,
    chapter_id: i64,
    task_id: String,
) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let download_manager = app.get_download_manager();

        download_manager
            .pause_download_task(chapter_id, &task_id)
            .map_err(|err| {
                CommandError::from(&format!("暂停章节ID为`{chapter_id}`的下载任务失败"), err)
            })?;

        tracing::debug!("暂停章节ID为`{chapter_id}`的下载任务成功");
        Ok(())
    })
    .await
    .map_err(|err| CommandError::from("暂停下载任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn resume_download_task(
    app: AppHandle,
    chapter_id: i64,
    task_id: String,
) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let download_manager = app.get_download_manager();

        download_manager
            .resume_download_task(chapter_id, &task_id)
            .map_err(|err| {
                CommandError::from(&format!("恢复章节ID为`{chapter_id}`的下载任务失败"), err)
            })?;

        tracing::debug!("恢复章节ID为`{chapter_id}`的下载任务成功");
        Ok(())
    })
    .await
    .map_err(|err| CommandError::from("恢复下载任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn cancel_download_task(
    app: AppHandle,
    chapter_id: i64,
    task_id: String,
) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let download_manager = app.get_download_manager();

        download_manager
            .cancel_download_task(chapter_id, &task_id)
            .map_err(|err| {
                CommandError::from(&format!("取消章节ID为`{chapter_id}`的下载任务失败"), err)
            })?;

        tracing::debug!("取消章节ID为`{chapter_id}`的下载任务成功");
        Ok(())
    })
    .await
    .map_err(|err| CommandError::from("取消下载任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn download_comic(
    app: AppHandle,
    aid: i64,
    cbz_mode: Option<CbzMode>,
    expected_root: std::path::PathBuf,
) -> CommandResult<()> {
    let _ = cbz_mode;
    ensure_download_allowed(&app, "一键下载漫画失败")?;
    let root = LibraryRoot::accept(&app.get_config(), Some(&expected_root))
        .map_err(|err| CommandError::from("一键下载漫画失败", err))?;

    let comic = super::jm_commands::load_comic_for_download(app.clone(), aid, None)
        .await
        .map_err(|err| CommandError::from(&format!("获取ID为`{aid}`的漫画信息失败"), err))?;

    if app.get_config().read().download_dir != expected_root {
        return Err(CommandError::from(
            "一键下载漫画失败",
            anyhow!("书库目录已切换，请重新发起下载"),
        ));
    }

    let comic_title = comic.name.clone();

    let chapter_ids: Vec<i64> = comic
        .chapter_infos
        .iter()
        .filter(|chapter_info| chapter_info.is_downloaded == Some(false))
        .map(|chapter_info| chapter_info.chapter_id)
        .collect();
    let downloaded_count = comic
        .chapter_infos
        .iter()
        .filter(|chapter| chapter.is_downloaded == Some(true))
        .count();

    let result = tauri::async_runtime::spawn_blocking(move || {
        app.get_download_manager()
            .create_download_tasks_with_intent(comic, &chapter_ids, &root, None)
    })
    .await
    .map_err(|err| CommandError::from("一键下载漫画失败", err))?
    .map_err(|error| CommandError::from("一键下载漫画失败", error))?;
    if !result.failed.is_empty() {
        return Err(CommandError::from(
            "一键下载漫画失败",
            anyhow!(format_batch_result("漫画", &result)),
        ));
    }
    if result.created == 0 {
        return Err(CommandError::from(
            "一键下载漫画失败",
            anyhow!(
                "漫画`{comic_title}`没有需要新建的下载任务，已下载或已有任务 {} 章",
                result.skipped + downloaded_count
            ),
        ));
    }

    tracing::debug!(
        created = result.created,
        skipped = result.skipped,
        "一键下载漫画已创建任务"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_uncompleted_chapters<OnStart, OnProgress, OnEnd>(
    app: &AppHandle,
    comic: &Comic,
    batch_errors: &mut Vec<String>,
    task_context: &str,
    root: LibraryRoot,
    session: SessionIdentity,
    mut on_start: OnStart,
    mut on_progress: OnProgress,
    mut on_end: OnEnd,
) where
    OnStart: FnMut(usize),
    OnProgress: FnMut(usize),
    OnEnd: FnMut(),
{
    let chapter_infos: Vec<&ChapterInfo> = comic
        .chapter_infos
        .iter()
        .filter(|chapter_info| chapter_info.is_downloaded == Some(false))
        .collect();

    if chapter_infos.is_empty() {
        return;
    }

    let chapter_ids: Vec<i64> = chapter_infos
        .iter()
        .map(|chapter| chapter.chapter_id)
        .collect();
    let chapter_count = chapter_infos.len();
    let app_clone = app.clone();
    let comic_clone = comic.clone();
    let create_result = tauri::async_runtime::spawn_blocking(move || {
        app_clone
            .get_download_manager()
            .create_download_tasks_with_intent(comic_clone, &chapter_ids, &root, Some(&session))
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|res| res);
    let result = match create_result {
        Ok(result) => result,
        Err(error) => {
            tracing::error!(comic_id = comic.id, error = %error, "{task_context}失败");
            batch_errors.push(format!("`{}`：{error:#}", comic.name));
            return;
        }
    };
    on_start(chapter_count);
    if !result.failed.is_empty() {
        batch_errors.push(format_batch_result(&comic.name, &result));
    }
    if chapter_count > 0 {
        on_progress(chapter_count);
    }

    on_end();
}

fn format_batch_result(
    comic_title: &str,
    result: &crate::download_manager::CreateDownloadTasksResult,
) -> String {
    let examples = result
        .failed
        .iter()
        .take(3)
        .map(|(id, error)| format!("章节 `{id}`：{error}"))
        .collect::<Vec<_>>()
        .join("；");
    format!(
        "`{comic_title}`：已创建 {} 章，跳过 {} 章，失败 {} 章。{examples}",
        result.created,
        result.skipped,
        result.failed.len()
    )
}

fn format_batch_errors(action_name: &str, batch_errors: Vec<String>) -> CommandResult<()> {
    if !batch_errors.is_empty() {
        let failed_count = batch_errors.len();
        let examples = batch_errors
            .into_iter()
            .take(5)
            .collect::<Vec<_>>()
            .join("；");
        return Err(CommandError::from(
            action_name,
            anyhow!("共有{failed_count}项失败：{examples}"),
        ));
    }
    Ok(())
}

#[allow(clippy::cast_possible_wrap)]
#[tauri::command(async)]
#[specta::specta]
pub async fn download_all_favorites(
    app: AppHandle,
    folder_id: Option<i64>,
    session_epoch: u64,
    expected_root: std::path::PathBuf,
) -> CommandResult<()> {
    ensure_download_allowed(&app, "下载收藏夹失败")?;
    let _single_flight = SingleFlightGuard::acquire(&DOWNLOAD_ALL_FAVORITES_RUNNING)
        .ok_or_else(|| CommandError::from("下载整个收藏夹失败", anyhow!("已有同类任务正在运行")))?;
    let config = app.get_config();
    let jm_client = app.get_jm_client().inner().clone();
    let mut batch_errors = Vec::new();
    let root = LibraryRoot::accept(&config, Some(&expected_root))
        .map_err(|err| CommandError::from("下载收藏夹失败", err))?;

    let session = jm_client
        .require_session("下载收藏夹")
        .map_err(|err| CommandError::from("下载收藏夹失败", err))?;
    if session.epoch != session_epoch {
        return Err(CommandError::from(
            "下载收藏夹中止",
            anyhow!("账号已改变或退出，请重新确认下载收藏夹"),
        ));
    }
    let epoch_tag = Some(session.epoch);
    let ensure_session = || {
        jm_client
            .ensure_current_session(&session, "下载收藏夹")
            .map_err(|err| CommandError::from("下载收藏夹中止", err))?;
        if config.read().download_dir != expected_root {
            return Err(CommandError::from(
                "下载收藏夹中止",
                anyhow!("书库目录已切换，请重新确认下载收藏夹"),
            ));
        }
        Ok(())
    };
    let folder_id = folder_id.unwrap_or(0);
    let mut favorite_comics = Vec::new();
    let _ = DownloadAllFavoritesEvent::GetFavoritesStart {
        session_epoch: epoch_tag,
    }
    .emit(&app);
    let first_page = jm_client
        .get_favorite_folder_for(folder_id, 1, FavoriteSort::FavoriteTime, &session)
        .await
        .map_err(|err| CommandError::from("获取收藏夹失败", err))?;
    ensure_session()?;
    favorite_comics.extend(first_page.list);
    let total = first_page.total;
    if total <= 0 {
        tracing::info!("收藏夹为空，无待下载漫画");
        let _ = DownloadAllFavoritesEvent::GetComicsEnd {
            session_epoch: epoch_tag,
        }
        .emit(&app);
        return Ok(());
    }
    let count = first_page.count;
    if count <= 0 {
        return Err(CommandError::from(
            "获取收藏夹失败",
            anyhow!("接口返回了非法的分页大小`{count}`"),
        ));
    }
    let page_count = total / count + i64::from(total % count != 0);
    let sem = Arc::new(Semaphore::new(5));
    let mut join_set = JoinSet::new();
    for page in 2..=page_count {
        let jm_client = jm_client.clone();
        let sem = sem.clone();
        let session = session.clone();
        join_set.spawn(async move {
            let _permit = sem.acquire().await?;
            let page_data = jm_client
                .get_favorite_folder_for(folder_id, page, FavoriteSort::FavoriteTime, &session)
                .await?;
            Ok::<_, anyhow::Error>((page, page_data))
        });
    }
    let mut remaining_pages = Vec::new();
    while let Some(join_result) = join_set.join_next().await {
        ensure_session()?;
        let get_favorite_result = join_result
            .map_err(anyhow::Error::from)
            .map_err(|err| CommandError::from("获取收藏夹分页任务异常退出", err))?;
        let page = get_favorite_result.map_err(|err| CommandError::from("获取收藏夹失败", err))?;
        remaining_pages.push(page);
    }
    ensure_session()?;
    remaining_pages.sort_by_key(|(page, _)| *page);
    for (_, page) in remaining_pages {
        favorite_comics.extend(page.list);
    }
    let mut seen_ids = std::collections::HashSet::new();
    favorite_comics.retain(|comic| seen_ids.insert(comic.id));
    let total = favorite_comics.len() as i64;
    for (i, comic) in favorite_comics.into_iter().enumerate() {
        ensure_session()?;
        let comic_title = &comic.name;
        let comic_id = comic.id;

        let fetched_comic =
            super::jm_commands::load_comic_for_download(app.clone(), comic_id, Some(&session))
                .await;
        ensure_session()?;
        let comic = match fetched_comic {
            Ok(comic) => comic,
            Err(err) => {
                let err_title = format!("下载收藏夹过程中，获取漫画`{comic_title}`失败，已跳过");
                let err = err.context("服务端可能暂时限流，请稍后重试失败项目");
                let string_chain = err.to_string_chain();
                tracing::error!(err_title, message = string_chain);
                batch_errors.push(format!("获取漫画`{comic_title}`失败"));
                continue;
            }
        };

        let current = (i + 1) as i64;
        let _ = DownloadAllFavoritesEvent::GetComicsProgress {
            current,
            total,
            session_epoch: epoch_tag,
        }
        .emit(&app);

        dispatch_uncompleted_chapters(
            &app,
            &comic,
            &mut batch_errors,
            "批量创建收藏章节下载任务",
            root.clone(),
            session.clone(),
            |total_chapters| {
                let _ = DownloadAllFavoritesEvent::StartCreateDownloadTasks {
                    comic_id: comic.id,
                    comic_title: comic.name.clone(),
                    current: 0,
                    total: total_chapters as i64,
                    session_epoch: epoch_tag,
                }
                .emit(&app);
            },
            |cur| {
                let _ = DownloadAllFavoritesEvent::CreatingDownloadTask {
                    comic_id: comic.id,
                    current: cur as i64,
                    session_epoch: epoch_tag,
                }
                .emit(&app);
            },
            || {
                let _ = DownloadAllFavoritesEvent::EndCreateDownloadTasks {
                    comic_id: comic.id,
                    session_epoch: epoch_tag,
                }
                .emit(&app);
            },
        )
        .await;
        ensure_session()?;
    }
    let _ = DownloadAllFavoritesEvent::GetComicsEnd {
        session_epoch: epoch_tag,
    }
    .emit(&app);

    format_batch_errors("收藏夹下载任务创建不完整", batch_errors)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::SingleFlightGuard;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn single_flight_guard_rejects_overlap_and_releases_on_drop() {
        let flag = AtomicBool::new(false);
        let first = SingleFlightGuard::acquire(&flag).expect("first task should acquire guard");
        assert!(SingleFlightGuard::acquire(&flag).is_none());

        drop(first);
        assert!(SingleFlightGuard::acquire(&flag).is_some());
    }
}

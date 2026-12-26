use tauri::AppHandle;

use crate::errors::{CommandError, CommandResult};
use crate::extensions::AppHandleExt;
use crate::jm_client::SessionIdentity;
use crate::responses::{GetUserProfileRespData, GetWeeklyInfoRespData, LoginRespData, SearchResp};
use crate::types::{
    Comic, DailyCheckInOutcome, DailyCheckInState, FavoriteSort, GetFavoriteResult,
    GetWeeklyResult, SearchDualResult, SearchResultVariant, SearchSort,
};

mod local_download_state;

use local_download_state::{enrich_online_comic, online_download_map};
pub(super) use local_download_state::{
    ensure_complete_local_download_index, resolve_local_download_state,
};

pub(super) async fn load_comic_for_download(
    app: AppHandle,
    aid: i64,
    session: Option<&SessionIdentity>,
) -> anyhow::Result<Comic> {
    let response = app
        .get_jm_client()
        .get_comic_in_session(aid, session)
        .await?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut comic = Comic::from_comic_resp_data(response)?;
        resolve_local_download_state(&app, &mut comic)?;
        Ok(comic)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn login(
    app: AppHandle,
    username: String,
    password: String,
) -> CommandResult<LoginRespData> {
    let jm_client = app.get_jm_client();

    let user_profile = jm_client
        .login(&username, &password)
        .await
        .map_err(|err| CommandError::from("登录失败", err))?;

    Ok(user_profile)
}

#[tauri::command]
#[specta::specta]
pub async fn get_user_profile(app: AppHandle) -> CommandResult<GetUserProfileRespData> {
    let jm_client = app.get_jm_client();

    let user_profile = jm_client
        .get_user_profile()
        .await
        .map_err(|err| CommandError::from("获取用户信息失败", err))?;

    Ok(user_profile)
}

#[tauri::command]
#[specta::specta]
pub async fn get_daily_check_in(app: AppHandle) -> CommandResult<DailyCheckInState> {
    app.get_jm_client()
        .get_daily_check_in()
        .await
        .map_err(|err| CommandError::from("获取签到状态失败", err))
}

#[tauri::command]
#[specta::specta]
pub async fn daily_check_in(
    app: AppHandle,
    session_epoch: u64,
) -> CommandResult<DailyCheckInOutcome> {
    app.get_jm_client()
        .daily_check_in(session_epoch)
        .await
        .map_err(|err| CommandError::from("签到失败", err))
}

/// 简繁双变体取页。
///
/// 前端按“合并流”自行决定每个变体下一次要取哪一页：两个变体的游标可以不同步，
/// 所以页码由调用方分别给出，`None` 表示本轮不取该变体。转换关键词在服务端计算，
/// 前端只拿到 `converted_keyword` 用于展示和后续游标。
#[tauri::command]
#[specta::specta]
pub async fn search_dual(
    app: AppHandle,
    keyword: String,
    sort: SearchSort,
    original_page: Option<i64>,
    converted_page: Option<i64>,
) -> CommandResult<SearchDualResult> {
    let keyword = keyword.trim().to_string();
    if keyword.is_empty() {
        return Err(CommandError::from(
            "搜索失败",
            anyhow::anyhow!("关键词不能为空"),
        ));
    }

    let variants = crate::search_variants::keyword_variants(&keyword);
    let converted_keyword = variants.converted;
    let mut result = SearchDualResult::empty(converted_keyword.clone());

    if original_page.is_none() && converted_page.is_none() {
        return Ok(result);
    }

    let jm_client = app.get_jm_client();

    let original_page = original_page.map(|page| page.max(1));
    let converted_page = converted_page.map(|page| page.max(1));

    let original_future = async {
        match original_page {
            Some(page) => Some(jm_client.search(&keyword, page, sort).await),
            None => None,
        }
    };
    let converted_future = async {
        match (&converted_keyword, converted_page) {
            (Some(converted), Some(page)) => Some(jm_client.search(converted, page, sort).await),
            _ => None,
        }
    };
    let (original_resp, converted_resp) = tokio::join!(original_future, converted_future);

    tauri::async_runtime::spawn_blocking(move || {
        let has_list = [&original_resp, &converted_resp]
            .into_iter()
            .any(|resp| matches!(resp, Some(Ok(SearchResp::SearchRespData(_)))));
        let has_redirect = matches!(original_resp, Some(Ok(SearchResp::ComicRespData(_))));
        let map = (has_list || has_redirect)
            .then(|| online_download_map(&app))
            .flatten();
        let convert = |resp, page: Option<i64>, keyword| {
            SearchResultVariant::from_search_resp_with_map(
                resp,
                page.unwrap_or(1),
                keyword,
                map.as_ref(),
            )
        };
        if let Some(resp) = original_resp {
            match resp.and_then(|resp| convert(resp, original_page, &keyword)) {
                Ok(mut variant) => {
                    if let SearchResultVariant::Comic(comic) = &mut variant {
                        enrich_online_comic(&app, comic, map.as_ref());
                    }
                    result.original = Some(variant);
                }
                Err(err) => result.original_error = Some(format!("{err:#}")),
            }
        }
        if let Some(resp) = converted_resp {
            // 转换变体的漫画跳转仅用于让前端结束该流。
            match resp.and_then(|resp| {
                convert(
                    resp,
                    converted_page,
                    converted_keyword.as_deref().unwrap_or_default(),
                )
            }) {
                Ok(variant) => {
                    if matches!(variant, SearchResultVariant::Comic(_)) {
                        result
                            .warnings
                            .push("转换后的关键词被识别为漫画编号，已忽略".to_string());
                    }
                    result.converted = Some(variant);
                }
                Err(err) => result.converted_error = Some(format!("{err:#}")),
            }
        }
        result
    })
    .await
    .map_err(|err| CommandError::from("搜索失败", err))
}

#[tauri::command]
#[specta::specta]
pub async fn get_comic(app: AppHandle, aid: i64) -> CommandResult<Comic> {
    let error_title = format!("获取ID为`{aid}`的漫画信息失败");
    let response = app
        .get_jm_client()
        .get_comic(aid)
        .await
        .map_err(|err| CommandError::from(&error_title, err))?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut comic = Comic::from_comic_resp_data(response)?;
        enrich_online_comic(&app, &mut comic, online_download_map(&app).as_ref());
        Ok(comic)
    })
    .await
    .map_err(|err| CommandError::from(&error_title, err))?
    .map_err(|err: anyhow::Error| CommandError::from(&error_title, err))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_favorite_folder(
    app: AppHandle,
    folder_id: i64,
    page: i64,
    sort: FavoriteSort,
) -> CommandResult<GetFavoriteResult> {
    let jm_client = app.get_jm_client();

    let get_favorite_resp_data = jm_client
        .get_favorite_folder(folder_id, page, sort)
        .await
        .map_err(|err| CommandError::from("获取收藏夹失败", err))?;

    tauri::async_runtime::spawn_blocking(move || {
        GetFavoriteResult::from_resp_data(
            get_favorite_resp_data,
            online_download_map(&app).as_ref(),
        )
    })
    .await
    .map_err(|err| CommandError::from("获取收藏夹失败", err))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_weekly_info(app: AppHandle) -> CommandResult<GetWeeklyInfoRespData> {
    let jm_client = app.get_jm_client();

    let weekly_info = jm_client
        .get_weekly_info()
        .await
        .map_err(|err| CommandError::from("获取每周必看信息失败", err))?;

    Ok(weekly_info)
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_weekly(
    app: AppHandle,
    category_id: String,
    type_id: String,
) -> CommandResult<GetWeeklyResult> {
    let jm_client = app.get_jm_client();

    let get_weekly_resp_data = jm_client
        .get_weekly(&category_id, &type_id)
        .await
        .map_err(|err| CommandError::from("获取每周必看失败", err))?;

    tauri::async_runtime::spawn_blocking(move || {
        GetWeeklyResult::from_resp_data(get_weekly_resp_data, online_download_map(&app).as_ref())
    })
    .await
    .map_err(|err| CommandError::from("获取每周必看失败", err))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn set_favorite_comic(
    app: AppHandle,
    comic_id: i64,
    desired: bool,
    session_epoch: u64,
) -> CommandResult<crate::events::FavoriteChangedEvent> {
    app.get_jm_client()
        .set_favorite(comic_id, desired, session_epoch)
        .await
        .map_err(|err| CommandError::from("收藏操作失败", err))
}

#[tauri::command]
#[specta::specta]
pub fn get_session(app: AppHandle) -> crate::events::SessionChangedEvent {
    app.get_jm_client().session_snapshot()
}

#[tauri::command]
#[specta::specta]
pub fn cancel_login(app: AppHandle) {
    app.get_jm_client().cancel_login();
}

#[tauri::command(async)]
#[specta::specta]
pub async fn logout(app: AppHandle) -> CommandResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        app.get_jm_client()
            .logout()
            .map_err(|err| CommandError::from("退出会话已生效，保存设置失败", err))
    })
    .await
    .map_err(|err| CommandError::from("退出登录任务失败", err))?
}

#[tauri::command(async)]
#[specta::specta]
pub async fn check_network(
    app: AppHandle,
    config: crate::config::Config,
    comic_id: Option<i64>,
) -> CommandResult<crate::network_check::NetworkCheckReport> {
    let client = app.get_jm_client();
    let (domain_pool_count, domain_pool_updated_at) = client.domain_pool_status();
    // 诊断应与正常请求使用同一个（可能已被官方升级的）接口版本号
    let app_version = client.current_app_version();
    let api_candidates = client.api_domain_candidates_for(&config);
    let primary_domain = api_candidates
        .first()
        .cloned()
        .unwrap_or_else(|| config.get_api_domain());
    let domain_health = client.domain_health_status(&primary_domain);
    crate::network_check::check(
        config,
        comic_id,
        domain_pool_count,
        domain_pool_updated_at,
        &app_version,
        domain_health,
        api_candidates,
    )
    .await
    .map_err(|error| CommandError::from("连接检查失败", error))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn get_api_domain_status(
    app: AppHandle,
) -> CommandResult<crate::network_check::NetworkProbe> {
    let client = app.get_jm_client();
    let (domain_pool_count, domain_pool_updated_at) = client.domain_pool_status();
    let current_api_domain = {
        let config = app.get_config();
        let config = config.read();
        client.primary_api_domain(&config)
    };
    let (failures, cooling_down) = client.domain_health_status(&current_api_domain);
    Ok(crate::network_check::domain_probe(
        &current_api_domain,
        domain_pool_count,
        domain_pool_updated_at,
        failures,
        cooling_down,
    ))
}

#[tauri::command(async)]
#[specta::specta]
pub async fn refresh_api_domains_now(
    app: AppHandle,
) -> CommandResult<crate::network_check::NetworkProbe> {
    app.get_jm_client()
        .try_force_refresh_api_domains()
        .await
        .map_err(|err| CommandError::from("刷新动态线路失败", err))?;
    get_api_domain_status(app).await
}

#[tauri::command(async)]
#[specta::specta]
pub async fn test_image_download_speed(
    app: AppHandle,
    config: crate::config::Config,
    comic_id: Option<i64>,
) -> CommandResult<crate::network_check::ImageSpeedReport> {
    let client = app.get_jm_client();
    let api_candidates = client.api_domain_candidates_for(&config);
    let primary_domain = api_candidates
        .first()
        .cloned()
        .unwrap_or_else(|| config.get_api_domain());
    let app_version = client.current_app_version();
    let result = crate::network_check::image_speed_test(
        config,
        comic_id,
        Some(&primary_domain),
        &api_candidates,
        &app_version,
    )
    .await
    .map_err(|error| CommandError::from("图片线路测速失败", error))?;
    for item in &result.results {
        tracing::info!(
            domain = item.domain,
            bytes = item.bytes,
            elapsed_ms = item.elapsed_ms,
            bytes_per_second = item.bytes_per_second.unwrap_or(0.0),
            error = item.error.as_deref().unwrap_or(""),
            vpn = result.vpn_active,
            "image_speed_test"
        );
    }
    Ok(result)
}

/// 请求停止正在进行的图片线路测速；前端离开设置页或改动线路时调用。
#[tauri::command(async)]
#[specta::specta]
pub fn cancel_image_speed_test() {
    crate::network_check::cancel_image_speed_test();
}

#[tauri::command]
#[specta::specta]
pub fn get_image_domain_presets() -> Vec<crate::config::ImageDomainPreset> {
    crate::config::image_domain_presets()
}

use std::{collections::HashMap, path::PathBuf};

use anyhow::Context;
use tauri::AppHandle;
use tauri_specta::Event;

use crate::types::Comic;

type DownloadMap = HashMap<i64, PathBuf>;

fn local_download_map(app: &AppHandle) -> anyhow::Result<DownloadMap> {
    crate::library_catalog::create_id_to_dir_map(app).context("创建漫画ID到下载目录映射失败")
}

pub(in crate::commands) fn ensure_complete_local_download_index(
    app: &AppHandle,
) -> anyhow::Result<()> {
    local_download_map(app).map(drop)
}

fn enrich_comic(comic: &mut Comic, map: &DownloadMap) -> anyhow::Result<()> {
    if let Some(path) = map.get(&comic.id) {
        let readable = std::fs::metadata(path).and_then(|metadata| {
            if metadata.is_dir() {
                std::fs::read_dir(path).map(|_| ())
            } else {
                std::fs::File::open(path).map(|_| ())
            }
        });
        readable.with_context(|| format!("无法读取漫画的本地路径 {}", path.display()))?;
    }
    comic.update_fields(map)
}

pub(in crate::commands) fn resolve_local_download_state(
    app: &AppHandle,
    comic: &mut Comic,
) -> anyhow::Result<()> {
    enrich_comic(comic, &local_download_map(app)?)
}

fn report_unknown_local_download_state(app: &AppHandle, error: &anyhow::Error) {
    const DOMAIN: &str = "online-library-download-state";
    tracing::warn!(domain = DOMAIN, error = %format_args!("{error:#}"), "在线漫画的本地下载状态未知");
    let _ = crate::events::BackgroundFailureEvent {
        domain: DOMAIN.into(),
        dedupe_key: DOMAIN.into(),
        title: "本地下载状态未知".into(),
        message: "已显示在线结果。请检查书库目录和存储权限，再刷新书库。".into(),
    }
    .emit(app);
}

pub(super) fn online_download_map(app: &AppHandle) -> Option<DownloadMap> {
    local_download_map(app)
        .inspect_err(|error| report_unknown_local_download_state(app, error))
        .ok()
}

pub(super) fn enrich_online_comic(app: &AppHandle, comic: &mut Comic, map: Option<&DownloadMap>) {
    if let Some(map) = map {
        if let Err(error) = enrich_comic(comic, map) {
            comic.clear_local_download_state();
            report_unknown_local_download_state(app, &error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::responses::{
        ComicInFavoriteRespData, ComicInSearchRespData, ComicInWeeklyRespData, GetComicRespData,
        GetFavoriteRespData, GetWeeklyRespData, SearchResp, SearchRespData,
    };
    use crate::types::{GetFavoriteResult, GetWeeklyResult, SearchResultVariant};

    #[test]
    fn online_download_state_preserves_all_remote_results_when_local_mapping_fails() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let strict_map = std::fs::read_dir(&root).map(|_| DownloadMap::new());
        assert_eq!(
            strict_map.as_ref().unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        let unavailable = strict_map.ok();
        let empty = DownloadMap::new();
        let found = DownloadMap::from([(7, PathBuf::from("example.cbz"))]);
        for (map, expected) in [
            (unavailable.as_ref(), None),
            (Some(&empty), Some(false)),
            (Some(&found), Some(true)),
        ] {
            let search = SearchResp::SearchRespData(SearchRespData {
                total: 81,
                content: vec![ComicInSearchRespData {
                    id: "7".into(),
                    name: "测试漫画".into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            let SearchResultVariant::SearchResult(search) =
                SearchResultVariant::from_search_resp_with_map(search, 1, "测试", map).unwrap()
            else {
                panic!("预期搜索列表")
            };
            let favorite = GetFavoriteResult::from_resp_data(
                GetFavoriteRespData {
                    list: vec![ComicInFavoriteRespData {
                        id: 7,
                        name: "测试漫画".into(),
                        ..Default::default()
                    }],
                    total: 81,
                    count: 20,
                    ..Default::default()
                },
                map,
            );
            let weekly = GetWeeklyResult::from_resp_data(
                GetWeeklyRespData {
                    list: vec![ComicInWeeklyRespData {
                        id: 7,
                        name: "测试漫画".into(),
                        ..Default::default()
                    }],
                    total: 81,
                },
                map,
            );

            assert_eq!((search.total, favorite.total, weekly.total), (81, 81, 81));
            assert_eq!(favorite.count, 20);
            assert_eq!(search.content[0].name, "测试漫画");
            assert_eq!(favorite.list[0].name, "测试漫画");
            assert_eq!(weekly.list[0].name, "测试漫画");
            assert_eq!(
                (
                    search.content[0].is_downloaded,
                    favorite.list[0].is_downloaded,
                    weekly.list[0].is_downloaded
                ),
                (expected, expected, expected)
            );
            assert_eq!(
                search.content[0].comic_download_dir.as_ref(),
                map.and_then(|map| map.get(&7))
            );
        }

        let detail = Comic::from_comic_resp_data(GetComicRespData {
            id: 7,
            name: "测试漫画".into(),
            is_favorite: true,
            ..Default::default()
        })
        .unwrap();
        assert!(detail.is_favorite);
        assert_eq!(detail.name, "测试漫画");
        assert_eq!(detail.is_downloaded, None);
        assert_eq!(detail.chapter_infos[0].chapter_id, 7);
        assert_eq!(detail.chapter_infos[0].is_downloaded, None);
    }

    #[test]
    fn strict_detail_lookup_rejects_an_unreadable_cached_path() {
        let mut comic = Comic::from_comic_resp_data(GetComicRespData {
            id: 7,
            ..Default::default()
        })
        .unwrap();
        let missing = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let map = DownloadMap::from([(7, missing)]);
        assert!(enrich_comic(&mut comic, &map).is_err());
        assert_eq!(comic.is_downloaded, None);
    }
}

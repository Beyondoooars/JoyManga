use std::{collections::HashMap, path::PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::responses::{
    CategoryRespData, CategorySubRespData, ComicInFavoriteRespData, FavoriteFolderRespData,
    GetFavoriteRespData,
};

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GetFavoriteResult {
    pub list: Vec<ComicInFavorite>,
    pub folder_list: Vec<FavoriteFolderRespData>,
    pub total: i64,
    pub count: i64,
}

impl GetFavoriteResult {
    pub fn from_resp_data(
        resp_data: GetFavoriteRespData,
        id_to_dir_map: Option<&HashMap<i64, PathBuf>>,
    ) -> Self {
        Self {
            list: resp_data
                .list
                .into_iter()
                .map(|comic| ComicInFavorite::from_resp_data(comic, id_to_dir_map))
                .collect(),
            folder_list: resp_data.folder_list,
            total: resp_data.total,
            count: resp_data.count,
        }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ComicInFavorite {
    pub id: i64,
    pub author: String,
    pub description: Option<String>,
    pub name: String,
    pub latest_ep: Option<String>,
    pub latest_ep_aid: Option<String>,
    pub image: String,
    pub category: CategoryRespData,
    pub category_sub: CategorySubRespData,
    pub is_downloaded: Option<bool>,
    pub comic_download_dir: Option<PathBuf>,
}

impl ComicInFavorite {
    fn from_resp_data(
        resp_data: ComicInFavoriteRespData,
        id_to_dir_map: Option<&HashMap<i64, PathBuf>>,
    ) -> Self {
        let id = resp_data.id;
        let (is_downloaded, comic_download_dir) = super::resolve_download_status(id, id_to_dir_map);
        Self {
            id,
            author: resp_data.author,
            description: resp_data.description,
            name: resp_data.name,
            latest_ep: resp_data.latest_ep,
            latest_ep_aid: resp_data.latest_ep_aid,
            image: resp_data.image,
            category: resp_data.category,
            category_sub: resp_data.category_sub,
            is_downloaded,
            comic_download_dir,
        }
    }
}

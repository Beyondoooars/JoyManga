use std::{collections::HashMap, path::PathBuf};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    responses::{string_to_i64, ComicInWeeklyRespData, GetWeeklyRespData},
    types::{Category, CategorySub},
};

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct GetWeeklyResult {
    pub total: i64,
    pub list: Vec<ComicInWeekly>,
}

impl GetWeeklyResult {
    pub fn from_resp_data(
        resp_data: GetWeeklyRespData,
        id_to_dir_map: Option<&HashMap<i64, PathBuf>>,
    ) -> Self {
        Self {
            total: resp_data.total,
            list: resp_data
                .list
                .into_iter()
                .map(|comic| ComicInWeekly::from_resp_data(comic, id_to_dir_map))
                .collect(),
        }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct ComicInWeekly {
    #[serde(deserialize_with = "string_to_i64")]
    #[specta(type = i64)]
    pub id: i64,
    pub author: String,
    pub description: String,
    pub name: String,
    pub image: String,
    pub category: Category,
    pub category_sub: CategorySub,
    pub liked: bool,
    pub is_favorite: bool,
    pub update_at: i64,
    pub is_downloaded: Option<bool>,
    pub comic_download_dir: Option<PathBuf>,
}

impl ComicInWeekly {
    fn from_resp_data(
        resp_data: ComicInWeeklyRespData,
        id_to_dir_map: Option<&HashMap<i64, PathBuf>>,
    ) -> Self {
        let (is_downloaded, comic_download_dir) =
            super::resolve_download_status(resp_data.id, id_to_dir_map);
        Self {
            id: resp_data.id,
            author: resp_data.author,
            description: resp_data.description,
            name: resp_data.name,
            image: resp_data.image,
            category: resp_data.category,
            category_sub: resp_data.category_sub,
            liked: resp_data.liked,
            is_favorite: resp_data.is_favorite,
            update_at: resp_data.update_at,
            is_downloaded,
            comic_download_dir,
        }
    }
}

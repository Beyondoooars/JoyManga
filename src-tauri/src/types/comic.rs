use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::responses::{GetComicRespData, RelatedListRespData};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use specta::Type;

use super::ChapterInfo;

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_field_names)]
pub struct Comic {
    pub id: i64,
    pub name: String,
    pub addtime: String,
    pub description: String,
    #[serde(rename = "total_views")]
    pub total_views: String,
    pub likes: String,
    pub chapter_infos: Vec<ChapterInfo>,
    #[serde(rename = "series_id")]
    pub series_id: String,
    #[serde(rename = "comment_total")]
    pub comment_total: String,
    pub author: Vec<String>,
    pub tags: Vec<String>,
    pub works: Vec<String>,
    pub actors: Vec<String>,
    #[serde(rename = "related_list")]
    pub related_list: Vec<RelatedListRespData>,
    pub liked: bool,
    #[serde(rename = "is_favorite")]
    pub is_favorite: bool,
    #[serde(rename = "is_aids")]
    pub is_aids: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_downloaded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comic_download_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_cover_data: Option<String>,
}

impl Comic {
    /// 清理只描述本机下载位置的字段，保留收藏等漫画自身状态。
    pub(crate) fn clear_local_download_state(&mut self) {
        self.is_downloaded = None;
        self.comic_download_dir = None;
        self.local_cover_data = None;
        for chapter in &mut self.chapter_infos {
            chapter.is_downloaded = None;
            chapter.chapter_download_dir = None;
        }
    }

    /// 归档/导出时清理本机状态与登录态，避免把它们写进 CBZ。
    pub fn sanitized_for_archive(&mut self) {
        self.clear_local_download_state();
        self.is_favorite = false;
        self.liked = false;
    }

    pub fn from_comic_resp_data(comic: GetComicRespData) -> anyhow::Result<Comic> {
        let mut chapter_infos: Vec<ChapterInfo> = comic
            .series
            .into_iter()
            .enumerate()
            .map(|(index, s)| -> anyhow::Result<ChapterInfo> {
                let chapter_id = s.id.parse().context(format!(
                    "漫画`{}`的章节ID`{}`无法解析为整数",
                    comic.name, s.id
                ))?;
                #[allow(clippy::cast_possible_wrap)]
                let order = (index + 1) as i64;
                let mut chapter_title = format!("第{order}话");
                if !s.name.is_empty() {
                    #[allow(clippy::format_push_string)]
                    chapter_title.push_str(&format!(" {}", s.name));
                }
                let chapter_info = ChapterInfo {
                    chapter_id,
                    chapter_title,
                    order,
                    is_downloaded: None,
                    chapter_download_dir: None,
                };
                Ok(chapter_info)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        // 如果没有章节信息，就添加一个默认的章节信息
        if chapter_infos.is_empty() {
            chapter_infos.push(ChapterInfo {
                chapter_id: comic.id,
                chapter_title: "第1话".to_owned(),
                order: 1,
                is_downloaded: None,
                chapter_download_dir: None,
            });
        }

        Ok(Comic {
            id: comic.id,
            name: comic.name,
            addtime: comic.addtime,
            description: comic.description,
            total_views: comic.total_views,
            likes: comic.likes,
            chapter_infos,
            series_id: comic.series_id,
            comment_total: comic.comment_total,
            author: comic.author,
            tags: comic.tags,
            works: comic.works,
            actors: comic.actors,
            related_list: comic.related_list,
            liked: comic.liked,
            is_favorite: comic.is_favorite,
            is_aids: comic.is_aids,
            is_downloaded: None,
            comic_download_dir: None,
            local_cover_data: None,
        })
    }

    pub fn update_fields(&mut self, id_to_dir_map: &HashMap<i64, PathBuf>) -> anyhow::Result<()> {
        self.comic_download_dir = None;
        self.is_downloaded = Some(false);
        self.local_cover_data = None;
        for chapter in &mut self.chapter_infos {
            chapter.chapter_download_dir = None;
            chapter.is_downloaded = Some(false);
        }

        if let Some(comic_download_dir) = id_to_dir_map.get(&self.id) {
            self.comic_download_dir = Some(comic_download_dir.clone());
            self.local_cover_data = Self::load_local_cover_data(comic_download_dir);

            self.update_chapter_infos_fields()
                .context("更新章节信息字段失败")?;
            for chapter in &mut self.chapter_infos {
                chapter.is_downloaded.get_or_insert(false);
            }
            self.is_downloaded = Some(
                self.chapter_infos
                    .iter()
                    .any(|chapter| chapter.is_downloaded == Some(true)),
            );
        }

        Ok(())
    }

    #[inline]
    pub fn load_local_cover_data(comic_download_dir: &Path) -> Option<String> {
        crate::comic_scanner::load_local_cover_data(comic_download_dir)
    }

    #[inline]
    pub fn from_metadata(metadata_path: &Path) -> anyhow::Result<Comic> {
        crate::comic_scanner::from_metadata(metadata_path)
    }

    #[inline]
    pub fn from_cbz(cbz_path: &Path) -> anyhow::Result<Comic> {
        crate::comic_scanner::from_cbz(cbz_path)
    }

    #[inline]
    pub fn save_comic_metadata(&self, new_staging: Option<&Path>) -> anyhow::Result<()> {
        crate::comic_scanner::save_comic_metadata(self, new_staging)
    }

    #[inline]
    pub(crate) fn update_chapter_infos_fields(&mut self) -> anyhow::Result<()> {
        crate::comic_scanner::update_chapter_infos_fields(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose;
    use base64::Engine as _;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("joymanga-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn comic_with_local_state() -> Comic {
        Comic {
            is_favorite: true,
            liked: true,
            is_downloaded: Some(true),
            comic_download_dir: Some(PathBuf::from("downloads/comic")),
            local_cover_data: Some("data:image/jpeg;base64,cover".to_string()),
            chapter_infos: vec![ChapterInfo {
                chapter_id: 1,
                chapter_title: "第1话".to_string(),
                order: 1,
                is_downloaded: Some(true),
                chapter_download_dir: Some(PathBuf::from("downloads/comic/1.cbz")),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn ordinary_metadata_cleanup_preserves_favorite_state() {
        let mut comic = comic_with_local_state();
        comic.clear_local_download_state();
        assert!(comic.is_favorite);
        assert!(comic.liked);
        assert_eq!(comic.is_downloaded, None);
        assert_eq!(comic.comic_download_dir, None);
        assert_eq!(comic.local_cover_data, None);
        assert_eq!(comic.chapter_infos[0].is_downloaded, None);
        assert_eq!(comic.chapter_infos[0].chapter_download_dir, None);

        let json = serde_json::to_value(comic).unwrap();
        assert_eq!(json["is_favorite"], true);
        assert_eq!(json["liked"], true);
        for field in ["isDownloaded", "comicDownloadDir", "localCoverData"] {
            assert!(json.get(field).is_none());
        }
        assert!(json["chapterInfos"][0].get("isDownloaded").is_none());
        assert!(json["chapterInfos"][0].get("chapterDownloadDir").is_none());
    }

    #[test]
    fn staged_metadata_uses_public_format_and_cannot_replace_an_existing_file() {
        let test = TestDir::new();
        let staging = test.0.join("staging");
        std::fs::create_dir(&staging).unwrap();
        let public = test.0.join("public");
        let mut comic = comic_with_local_state();
        comic.comic_download_dir = Some(public.clone());

        comic.save_comic_metadata(Some(&staging)).unwrap();
        comic.save_comic_metadata(None).unwrap();
        let staged_path = staging.join("元数据.json");
        let public_path = public.join("元数据.json");
        let original = std::fs::read(&staged_path).unwrap();
        assert_eq!(std::fs::read(&public_path).unwrap(), original);

        comic.name = "更新作品名".into();
        let error = comic.save_comic_metadata(Some(&staging)).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&staged_path).unwrap(), original);
        comic.save_comic_metadata(None).unwrap();
        let updated = std::fs::read(&public_path).unwrap();
        assert_ne!(updated, original);
        comic.id += 1;
        assert!(comic.save_comic_metadata(None).is_err());
        assert_eq!(std::fs::read(&public_path).unwrap(), updated);
    }

    #[test]
    fn archive_cleanup_clears_local_and_account_state() {
        let mut comic = comic_with_local_state();
        comic.sanitized_for_archive();
        assert!(!comic.is_favorite);
        assert!(!comic.liked);
        assert_eq!(comic.comic_download_dir, None);
        assert_eq!(comic.chapter_infos[0].chapter_download_dir, None);

        let json = serde_json::to_value(comic).unwrap();
        assert_eq!(json["is_favorite"], false);
        assert_eq!(json["liked"], false);
        assert!(json.get("localCoverData").is_none());
        assert!(json["chapterInfos"][0].get("chapterDownloadDir").is_none());
    }

    #[test]
    fn load_local_cover_data_extracts_first_image_from_cbz() {
        let temp = TestDir::new();
        let cbz_path = temp.0.join("test_comic.cbz");

        let file = std::fs::File::create(&cbz_path).unwrap();
        let mut zip = ZipWriter::new(file);

        zip.start_file("ComicInfo.xml", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"<ComicInfo><Title>Test</Title></ComicInfo>")
            .unwrap();

        zip.start_file("0001.jpg", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"fake_jpeg_image_data_cover").unwrap();

        zip.start_file("0002.jpg", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"fake_jpeg_image_data_page_2").unwrap();

        zip.finish().unwrap();

        let cover_data = Comic::load_local_cover_data(&temp.0);
        assert!(cover_data.is_some());
        let cover_url = cover_data.unwrap();
        assert!(cover_url.starts_with("data:image/jpeg;base64,"));
        let b64_payload = cover_url.strip_prefix("data:image/jpeg;base64,").unwrap();
        let decoded = general_purpose::STANDARD.decode(b64_payload).unwrap();
        assert_eq!(decoded, b"fake_jpeg_image_data_cover");
    }

    #[test]
    fn update_chapter_infos_fields_matches_cbz_archive() {
        let temp = TestDir::new();
        let cbz_path = temp.0.join("测试漫画.cbz");
        std::fs::write(&cbz_path, b"dummy_cbz").unwrap();

        let mut comic = Comic {
            id: 12345,
            name: "测试漫画".to_string(),
            comic_download_dir: Some(temp.0.clone()),
            chapter_infos: vec![ChapterInfo {
                chapter_id: 101,
                chapter_title: "第1话".to_string(),
                order: 1,
                is_downloaded: None,
                chapter_download_dir: None,
            }],
            ..Default::default()
        };

        comic.update_chapter_infos_fields().unwrap();
        assert_eq!(comic.chapter_infos[0].is_downloaded, Some(true));
        assert_eq!(comic.chapter_infos[0].chapter_download_dir, Some(cbz_path));
    }

    #[test]
    fn from_cbz_reads_embedded_metadata() {
        let temp = TestDir::new();
        let cbz_path = temp.0.join("embedded_test.cbz");

        let file = std::fs::File::create(&cbz_path).unwrap();
        let mut zip = ZipWriter::new(file);

        let comic_meta = Comic {
            id: 99999,
            name: "内嵌元数据漫画".to_string(),
            author: vec!["测试作者".to_string()],
            chapter_infos: vec![ChapterInfo {
                chapter_id: 8888,
                chapter_title: "第1话".to_string(),
                order: 1,
                is_downloaded: None,
                chapter_download_dir: None,
            }],
            ..Default::default()
        };
        let json_bytes = serde_json::to_vec(&comic_meta).unwrap();
        zip.start_file("元数据.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&json_bytes).unwrap();

        zip.start_file("0001.jpg", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"fake_cover_bytes").unwrap();

        zip.finish().unwrap();

        let loaded = Comic::from_cbz(&cbz_path).unwrap();
        assert_eq!(loaded.id, 99999);
        assert_eq!(loaded.name, "内嵌元数据漫画");
        assert_eq!(loaded.is_downloaded, Some(true));
        assert_eq!(loaded.chapter_infos[0].is_downloaded, Some(true));
        assert_eq!(
            loaded.chapter_infos[0].chapter_download_dir,
            Some(cbz_path.clone())
        );
        assert!(loaded.local_cover_data.is_some());
    }

    #[test]
    fn flat_mode_chapter_matching_prevents_cross_comic_collision() {
        let temp = TestDir::new();
        // 创建两个不同漫画的第1话CBZ，位于同一个平铺目录下
        let comic_a_cbz = temp.0.join("漫画A - 0001 - 第1话.cbz");
        let comic_b_cbz = temp.0.join("漫画B - 0001 - 第1话.cbz");
        std::fs::write(&comic_a_cbz, b"a").unwrap();
        std::fs::write(&comic_b_cbz, b"b").unwrap();

        // 构造漫画B对象，comic_download_dir指向单个CBZ文件（平铺模式）
        let mut comic_b = Comic {
            id: 200,
            name: "漫画B".to_string(),
            comic_download_dir: Some(comic_b_cbz.clone()),
            chapter_infos: vec![
                ChapterInfo {
                    chapter_id: 201,
                    chapter_title: "第1话".to_string(),
                    order: 1,
                    is_downloaded: None,
                    chapter_download_dir: None,
                },
                ChapterInfo {
                    chapter_id: 202,
                    chapter_title: "第2话".to_string(),
                    order: 2,
                    is_downloaded: None,
                    chapter_download_dir: None,
                },
            ],
            ..Default::default()
        };

        comic_b.update_chapter_infos_fields().unwrap();
        // 漫画B的第1话必须精确匹配漫画B自身，绝不能误匹配漫画A
        assert_eq!(comic_b.chapter_infos[0].is_downloaded, Some(true));
        assert_eq!(
            comic_b.chapter_infos[0].chapter_download_dir,
            Some(comic_b_cbz)
        );
        // 漫画B的第2话未下载，绝不能被误判
        assert_eq!(comic_b.chapter_infos[1].is_downloaded, None);
        assert_eq!(comic_b.chapter_infos[1].chapter_download_dir, None);
    }
}

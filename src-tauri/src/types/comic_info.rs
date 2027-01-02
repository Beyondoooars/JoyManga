use anyhow::{bail, ensure, Context};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::{ChapterInfo, Comic};

/// `ComicInfo.xml` 里的整数。第三方工具生成的包可能把它写成空元素
/// （`<PageCount/>`）、非数字文本（`N/A`）或整个省略；扫描外部 CBZ 时对无法解析的值
/// 统一按 0 兜底，保留其余元数据。
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(transparent)]
pub struct LenientI64(i64);

impl LenientI64 {
    pub(crate) fn parse(text: &str) -> Self {
        Self(text.trim().parse().unwrap_or_default())
    }
}

impl From<i64> for LenientI64 {
    fn from(value: i64) -> Self {
        Self(value)
    }
}

impl std::ops::Deref for LenientI64 {
    type Target = i64;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// ComicInfo.xml 字段说明（anansi 规范）：<https://anansi-project.github.io/docs/comicinfo/documentation>
/// 兼容性参考：Kavita `ComicInfo.cs`、Komga `ComicInfoProvider.kt`
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ComicInfo {
    /// 漫画标记。`YesAndRightToLeft` 才同时表示"是漫画 + 从右往左"，
    /// Komga 只把该值映射为 RTL，`Yes` 会被当成方向未知（默认 LTR）。
    pub manga: String,
    /// 漫画名
    pub series: String,
    /// 出版社
    pub publisher: String,
    /// 作者
    pub writer: String,
    /// 漫画标签
    pub tags: String,
    /// 漫画类型（分类 / 子分类）
    pub genre: String,
    pub summary: String,
    /// 章节名
    pub title: String,
    /// 普通章节序号
    pub number: Option<String>,
    /// 该章节有多少页
    pub page_count: LenientI64,
    /// 语言（BCP 47，如 `zh`），供 Komga/Kavita 做语言筛选
    pub language_iso: String,
    /// 回源地址（JM 作品页），多个用空格分隔
    pub web: String,
    /// 章节总数
    /// - `0` => Ongoing
    /// - `非零`且与`Number`或`Volume`一致 => Completed
    /// - `其他非零值` => Ended
    pub count: LenientI64,
}

impl ComicInfo {
    /// 默认语言：JM 内容以中文（简体/繁体混排）为主。
    pub const DEFAULT_LANGUAGE: &'static str = "zh";

    #[allow(clippy::cast_possible_wrap)]
    pub fn from(comic: &Comic, chapter_info: &ChapterInfo) -> ComicInfo {
        let number = Some(chapter_info.order.to_string());
        let count = comic.chapter_infos.len() as i64;

        ComicInfo {
            manga: "YesAndRightToLeft".to_string(),
            series: comic.name.clone(),
            publisher: "JoyManga".to_string(),
            writer: comic.author.join(", "),
            tags: comic.tags.join(", "),
            genre: String::new(),
            summary: comic.description.clone(),
            title: chapter_info.chapter_title.clone(),
            number,
            page_count: LenientI64::default(),
            language_iso: Self::DEFAULT_LANGUAGE.to_string(),
            web: comic_source_url(comic.id),
            count: count.into(),
        }
    }

    /// 拆分 `ComicInfo.xml` 中的逗号分隔列表（如 `Writer` / `Tags`）。
    pub(crate) fn split_csv_list(raw: &str) -> Vec<String> {
        if raw.is_empty() {
            Vec::new()
        } else {
            raw.split(',').map(|item| item.trim().to_string()).collect()
        }
    }

    /// 序列化为带缩进与标准命名空间声明的 `ComicInfo.xml` 文本。
    ///
    /// 默认值字段（空 `Genre`/`LanguageISO`/`Web`、`None` 的 `Number`、为 `0` 的 `PageCount`/`Count`）
    /// 不写出元素，与旧版本及 Kavita/Komga 第三方阅读器兼容。
    pub fn to_xml_string(&self) -> String {
        let mut out = String::with_capacity(512);
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        out.push_str(
            "<ComicInfo xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n",
        );
        write_xml_element(&mut out, "Manga", &self.manga);
        write_xml_element(&mut out, "Series", &self.series);
        write_xml_element(&mut out, "Publisher", &self.publisher);
        write_xml_element(&mut out, "Writer", &self.writer);
        write_xml_element(&mut out, "Tags", &self.tags);
        if !self.genre.is_empty() {
            write_xml_element(&mut out, "Genre", &self.genre);
        }
        write_xml_element(&mut out, "Summary", &self.summary);
        write_xml_element(&mut out, "Title", &self.title);
        if let Some(ref number) = self.number {
            write_xml_element(&mut out, "Number", number);
        }
        if *self.page_count != 0 {
            write_xml_element(&mut out, "PageCount", &self.page_count.to_string());
        }
        if !self.language_iso.is_empty() {
            write_xml_element(&mut out, "LanguageISO", &self.language_iso);
        }
        if !self.web.is_empty() {
            write_xml_element(&mut out, "Web", &self.web);
        }
        if *self.count != 0 {
            write_xml_element(&mut out, "Count", &self.count.to_string());
        }
        out.push_str("</ComicInfo>");
        out
    }

    pub fn from_xml_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
            let decoded = decode_utf16_bytes(rest, true)?;
            return Self::from_xml_str(&decoded);
        }
        if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
            let decoded = decode_utf16_bytes(rest, false)?;
            return Self::from_xml_str(&decoded);
        }
        if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
            if bytes[1] == 0x00 && matches!(bytes[0], b'<' | b' ' | b'\t' | b'\r' | b'\n') {
                let decoded = decode_utf16_bytes(bytes, true)?;
                return Self::from_xml_str(&decoded);
            }
            if bytes[0] == 0x00 && matches!(bytes[1], b'<' | b' ' | b'\t' | b'\r' | b'\n') {
                let decoded = decode_utf16_bytes(bytes, false)?;
                return Self::from_xml_str(&decoded);
            }
        }
        let text = std::str::from_utf8(bytes).context("ComicInfo.xml 不是有效的 UTF-8 文本")?;
        Self::from_xml_str(text)
    }

    pub fn from_xml_str(xml: &str) -> anyhow::Result<Self> {
        let s = xml.strip_prefix('\u{feff}').unwrap_or(xml);
        let mut pos = 0usize;
        let mut depth = 0usize;
        let mut saw_root = false;
        let mut tag_stack: Vec<&str> = Vec::new();
        let mut current_field: Option<(&str, bool)> = None;
        let mut field_text = String::new();
        let mut info = ComicInfo::default();

        while pos < s.len() {
            let rest = &s[pos..];
            let Some(lt_rel) = rest.find('<') else {
                if depth == 0 {
                    ensure!(
                        rest.chars().all(char::is_whitespace),
                        "ComicInfo.xml 包含顶层非空白文本"
                    );
                } else if depth == 2 {
                    decode_xml_entities_into(rest, &mut field_text)?;
                }
                break;
            };

            if lt_rel > 0 {
                let text_chunk = &rest[..lt_rel];
                if depth == 0 {
                    ensure!(
                        text_chunk.chars().all(char::is_whitespace),
                        "ComicInfo.xml 包含顶层非空白文本"
                    );
                } else if depth == 2 {
                    decode_xml_entities_into(text_chunk, &mut field_text)?;
                }
                pos += lt_rel;
            }

            let tag_rest = &s[pos..];
            if let Some(after_comment) = tag_rest.strip_prefix("<!--") {
                let end = after_comment
                    .find("-->")
                    .context("ComicInfo.xml 包含未闭合的 XML 注释")?;
                pos += 4 + end + 3;
                continue;
            }
            if let Some(after_cdata) = tag_rest.strip_prefix("<![CDATA[") {
                ensure!(depth > 0, "ComicInfo.xml 根元素外不允许出现 CDATA");
                let end = after_cdata
                    .find("]]>")
                    .context("ComicInfo.xml 包含未闭合的 CDATA")?;
                if depth == 2 {
                    field_text.push_str(&after_cdata[..end]);
                }
                pos += 9 + end + 3;
                continue;
            }
            if let Some(after_pi) = tag_rest.strip_prefix("<?") {
                let end = after_pi
                    .find("?>")
                    .context("ComicInfo.xml 包含未闭合的 XML 声明或处理指令")?;
                pos += 2 + end + 2;
                continue;
            }
            if let Some(after_decl) = tag_rest.strip_prefix("<!") {
                let end =
                    find_tag_end(after_decl).context("ComicInfo.xml 包含未闭合的 XML 声明标签")?;
                pos += 2 + end + 1;
                continue;
            }
            if let Some(after_close) = tag_rest.strip_prefix("</") {
                let end = after_close
                    .find('>')
                    .context("ComicInfo.xml 包含未闭合的结束标签")?;
                let raw_name = after_close[..end].trim();
                ensure!(
                    !raw_name.is_empty() && !raw_name.chars().any(char::is_whitespace),
                    "ComicInfo.xml 结束标签名无效: `</{raw_name}>`"
                );
                let close_local = xml_local_name(raw_name);
                let expected = tag_stack
                    .pop()
                    .with_context(|| format!("ComicInfo.xml 出现多余的结束标签 `</{raw_name}>`"))?;
                ensure!(
                    expected == close_local,
                    "ComicInfo.xml 标签不匹配：期望 `</{expected}>`，实际 `</{close_local}>`"
                );
                if depth == 2 {
                    if let Some((field_name, is_nil)) = current_field.take() {
                        info.apply_xml_field(field_name, is_nil, &field_text);
                    }
                    field_text.clear();
                }
                depth -= 1;
                pos += 2 + end + 1;
                continue;
            }

            // 起始标签或自闭合标签 `<Tag ...>` / `<Tag .../>`
            let inner_after_lt = &tag_rest[1..];
            let end = find_tag_end(inner_after_lt).context("ComicInfo.xml 包含未闭合的起始标签")?;
            let raw_inside = inner_after_lt[..end].trim();
            let (inside, self_closing) = match raw_inside.strip_suffix('/') {
                Some(stripped) => (stripped.trim_end(), true),
                None => (raw_inside, false),
            };
            let name_end = inside.find(char::is_whitespace).unwrap_or(inside.len());
            let raw_name = &inside[..name_end];
            let attrs = &inside[name_end..];
            ensure!(
                is_valid_xml_tag_name(raw_name),
                "ComicInfo.xml 起始标签名无效: `<{raw_name}>`"
            );
            let local = xml_local_name(raw_name);
            let is_nil = has_xsi_nil_true(attrs);

            if depth == 0 {
                ensure!(!saw_root, "ComicInfo.xml 包含多个根元素");
                ensure!(
                    local == "ComicInfo",
                    "ComicInfo.xml 根元素必须是 `ComicInfo`，实际为 `{raw_name}`"
                );
                saw_root = true;
                if !self_closing {
                    tag_stack.push(local);
                    depth = 1;
                }
            } else if depth == 1 {
                if self_closing {
                    info.apply_xml_field(local, is_nil, "");
                } else {
                    tag_stack.push(local);
                    current_field = Some((local, is_nil));
                    field_text.clear();
                    depth = 2;
                }
            } else if !self_closing {
                tag_stack.push(local);
                depth += 1;
            }

            pos += 1 + end + 1;
        }

        ensure!(saw_root, "ComicInfo.xml 缺少 `ComicInfo` 根元素");
        ensure!(
            depth == 0 && tag_stack.is_empty(),
            "ComicInfo.xml 存在未闭合的标签"
        );
        Ok(info)
    }

    fn apply_xml_field(&mut self, name: &str, is_nil: bool, value: &str) {
        if is_nil && name == "Number" {
            self.number = None;
            return;
        }
        match name {
            "Manga" => value.clone_into(&mut self.manga),
            "Series" => value.clone_into(&mut self.series),
            "Publisher" => value.clone_into(&mut self.publisher),
            "Writer" => value.clone_into(&mut self.writer),
            "Tags" => value.clone_into(&mut self.tags),
            "Genre" => value.clone_into(&mut self.genre),
            "Summary" => value.clone_into(&mut self.summary),
            "Title" => value.clone_into(&mut self.title),
            "Number" => self.number = Some(value.to_string()),
            "PageCount" => self.page_count = LenientI64::parse(value),
            "LanguageISO" => value.clone_into(&mut self.language_iso),
            "Web" => value.clone_into(&mut self.web),
            "Count" => self.count = LenientI64::parse(value),
            _ => {}
        }
    }
}

/// JM 作品页地址。导出时只用于元数据回源，不参与任何网络请求。
pub fn comic_source_url(comic_id: i64) -> String {
    format!("https://18comic.vip/album/{comic_id}")
}

fn write_xml_element(out: &mut String, tag: &str, value: &str) {
    out.push_str("  <");
    out.push_str(tag);
    if value.is_empty() {
        out.push_str(" />\n");
        return;
    }
    out.push('>');
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c < '\u{0020}' && !matches!(c, '\t' | '\n' | '\r')) => {}
            c => out.push(c),
        }
    }
    out.push_str("</");
    out.push_str(tag);
    out.push_str(">\n");
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (idx, byte) in s.bytes().enumerate() {
        if let Some(q) = quote {
            if byte == q {
                quote = None;
            }
        } else if matches!(byte, b'"' | b'\'') {
            quote = Some(byte);
        } else if byte == b'>' {
            return Some(idx);
        }
    }
    None
}

fn xml_local_name(raw: &str) -> &str {
    raw.rsplit_once(':').map_or(raw, |(_, local)| local)
}

fn is_valid_xml_tag_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.', ':'])
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn has_xsi_nil_true(attrs: &str) -> bool {
    let compact: String = attrs.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("xsi:nil=\"true\"") || compact.contains("xsi:nil='true'")
}

fn decode_utf16_bytes(bytes: &[u8], little_endian: bool) -> anyhow::Result<String> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    ensure!(
        remainder.is_empty(),
        "ComicInfo.xml UTF-16 字节长度不是偶数"
    );
    let units = pairs.iter().map(|&pair| {
        if little_endian {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .context("ComicInfo.xml 不是有效的 UTF-16 文本")
}

fn decode_xml_entities_into(input: &str, out: &mut String) -> anyhow::Result<()> {
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let semi = after_amp
            .find(';')
            .context("ComicInfo.xml 包含未闭合的实体转义")?;
        let entity = &after_amp[..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                let code = u32::from_str_radix(&entity[2..], 16)
                    .with_context(|| format!("无效的十六进制字符实体 `&{entity};`"))?;
                let ch = char::from_u32(code)
                    .with_context(|| format!("超出范围的字符实体 `&{entity};`"))?;
                out.push(ch);
            }
            _ if entity.starts_with('#') => {
                let code = entity[1..]
                    .parse::<u32>()
                    .with_context(|| format!("无效的十进制字符实体 `&{entity};`"))?;
                let ch = char::from_u32(code)
                    .with_context(|| format!("超出范围的字符实体 `&{entity};`"))?;
                out.push(ch);
            }
            other => bail!("不支持的 XML 实体 `&{other};`"),
        }
        rest = &after_amp[semi + 1..];
    }
    out.push_str(rest);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ChapterInfo;

    fn sample_comic() -> Comic {
        Comic {
            id: 123456,
            name: "测试漫画".into(),
            addtime: String::new(),
            description: "简介".into(),
            total_views: String::new(),
            likes: String::new(),
            series_id: String::new(),
            comment_total: String::new(),
            author: vec!["作者甲".into(), "作者乙".into()],
            tags: vec!["标签一".into(), "标签二".into()],
            works: Vec::new(),
            actors: Vec::new(),
            related_list: Vec::new(),
            liked: false,
            is_favorite: false,
            is_aids: false,
            is_downloaded: None,
            comic_download_dir: None,
            local_cover_data: None,
            chapter_infos: vec![
                ChapterInfo {
                    chapter_id: 1,
                    chapter_title: "第1话".into(),
                    order: 1,
                    is_downloaded: None,
                    chapter_download_dir: None,
                },
                ChapterInfo {
                    chapter_id: 2,
                    chapter_title: "第2话".into(),
                    order: 2,
                    is_downloaded: None,
                    chapter_download_dir: None,
                },
            ],
        }
    }

    #[test]
    fn manga_flag_marks_right_to_left() {
        let comic = sample_comic();
        let info = ComicInfo::from(&comic, &comic.chapter_infos[0]);
        // Komga 仅把 YesAndRightToLeft 映射为 RTL
        assert_eq!(info.manga, "YesAndRightToLeft");
    }

    #[test]
    fn metadata_fields_are_filled_for_third_party_readers() {
        let comic = sample_comic();
        let info = ComicInfo::from(&comic, &comic.chapter_infos[1]);
        assert_eq!(info.language_iso, "zh");
        assert_eq!(info.web, "https://18comic.vip/album/123456");
        assert_eq!(*info.count, 2);
        assert_eq!(info.number.as_deref(), Some("2"));
        // 页数由调用方在打包时按实际图片数回填，默认 0 表示未知
        assert_eq!(*info.page_count, 0);
    }

    #[test]
    fn serialized_xml_contains_new_elements() {
        let comic = sample_comic();
        let mut info = ComicInfo::from(&comic, &comic.chapter_infos[0]);
        info.page_count = 12.into();
        info.genre = "同人".to_string();
        let xml = info.to_xml_string();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(xml.contains("xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\""));
        assert!(xml.contains("xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\""));
        for tag in [
            "<Manga>YesAndRightToLeft</Manga>",
            "<LanguageISO>zh</LanguageISO>",
            "<Web>https://18comic.vip/album/123456</Web>",
            "<PageCount>12</PageCount>",
            "<Genre>同人</Genre>",
        ] {
            assert!(xml.contains(tag), "缺少元素 {tag}: {xml}");
        }

        // 取默认值的字段不写出元素：旧阅读器读到空元素反而可能误判
        let info = ComicInfo::from(&comic, &comic.chapter_infos[0]);
        let xml = info.to_xml_string();
        assert!(
            !xml.contains("<PageCount"),
            "PageCount 为 0 时不应写出: {xml}"
        );
        assert!(!xml.contains("<Genre"), "Genre 为空时不应写出: {xml}");
    }

    #[test]
    fn metadata_round_trips_through_old_and_new_xml() {
        let comic = sample_comic();
        let mut info = ComicInfo::from(&comic, &comic.chapter_infos[0]);
        info.page_count = 24.into();
        info.summary = "含特殊符号 A & B <C> \"引号\" '单引' 与空串".into();
        info.writer.clear();
        let xml = info.to_xml_string();
        let parsed = ComicInfo::from_xml_str(&xml).unwrap();
        assert_eq!(parsed, info);

        // 缺少可选字段的 XML 反序列化时用默认值兜底（不能整本解析失败）
        let minimal = r#"<ComicInfo>
            <Manga>Yes</Manga><Series>示例包</Series><Publisher>JoyManga</Publisher>
            <Writer>作者</Writer><Tags>标签</Tags><Summary>简介</Summary>
            <Title>第1话</Title><Number>1</Number><Count>3</Count>
        </ComicInfo>"#;
        let parsed = ComicInfo::from_xml_str(minimal).unwrap();
        assert_eq!(parsed.manga, "Yes");
        assert_eq!(*parsed.page_count, 0);
        assert_eq!(parsed.language_iso, "");
    }

    #[test]
    fn lenient_integers_and_third_party_xml_constructs_parse_cleanly() {
        // 第三方工具常把数值字段写成空元素或非数字文本；扫描外部 CBZ 时不能因此整本失败
        let xml = r#"<ComicInfo>
            <Manga>Yes</Manga><Series>示例包</Series><Publisher>JoyManga</Publisher>
            <Writer>作者</Writer><Tags>标签</Tags><Summary>简介</Summary>
            <Title>第1话</Title><Number>1</Number>
            <PageCount></PageCount><Count>N/A</Count>
        </ComicInfo>"#;
        let parsed = ComicInfo::from_xml_str(xml).unwrap();
        assert_eq!(*parsed.page_count, 0);
        assert_eq!(*parsed.count, 0);
        assert_eq!(parsed.series, "示例包");
        assert_eq!(parsed.title, "第1话");

        // 自闭合元素、BOM、注释、CDATA、字符实体、xsi:nil 与嵌套未知元素 <Pages> 均安全兼容
        let rich = "\u{feff}<?xml version=\"1.0\"?>\n<!-- exported by ComicRack -->\n\
            <ComicInfo xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\
            <Series><![CDATA[A & B <Special>]]></Series>\
            <Title>&#20013;&#x6587; &amp; Title</Title>\
            <Number xsi:nil=\"true\" />\
            <PageCount/>\
            <Pages><Page Image=\"0\" ImageWidth=\"1200\" /><Page Image=\"1\">ignored</Page></Pages>\
            </ComicInfo>";
        let parsed = ComicInfo::from_xml_str(rich).unwrap();
        assert_eq!(parsed.series, "A & B <Special>");
        assert_eq!(parsed.title, "中文 & Title");
        assert_eq!(parsed.number, None);
        assert_eq!(*parsed.page_count, 0);
        assert_eq!(*parsed.count, 0);

        // 空自闭合根元素兼容，非 ComicInfo 根元素或损坏 XML 必须明确报错
        assert_eq!(
            ComicInfo::from_xml_bytes(b"<ComicInfo/>").unwrap(),
            ComicInfo::default()
        );
        assert!(ComicInfo::from_xml_bytes(b"<html><body>not comicinfo</body></html>").is_err());
        assert!(ComicInfo::from_xml_bytes(b"<ComicInfo><Title>unclosed</ComicInfo>").is_err());
    }

    #[test]
    fn utf16_le_and_be_comic_info_round_trips_cleanly() {
        let comic = sample_comic();
        let mut expected = ComicInfo::from(&comic, &comic.chapter_infos[0]);
        expected.page_count = 18.into();
        expected.summary = "UTF-16 繁体與 Emoji 😀 & <Tag>".into();
        let xml = expected.to_xml_string();

        let mut utf16_le_bom = vec![0xFF, 0xFE];
        let mut utf16_le_nobom = Vec::new();
        let mut utf16_be_bom = vec![0xFE, 0xFF];
        let mut utf16_be_nobom = Vec::new();
        for unit in xml.encode_utf16() {
            utf16_le_bom.extend_from_slice(&unit.to_le_bytes());
            utf16_le_nobom.extend_from_slice(&unit.to_le_bytes());
            utf16_be_bom.extend_from_slice(&unit.to_be_bytes());
            utf16_be_nobom.extend_from_slice(&unit.to_be_bytes());
        }

        for encoded in [utf16_le_bom, utf16_le_nobom, utf16_be_bom, utf16_be_nobom] {
            let parsed = ComicInfo::from_xml_bytes(&encoded).unwrap();
            assert_eq!(parsed, expected);
        }

        // 奇数长度或孤立代理项必须报错
        assert!(ComicInfo::from_xml_bytes(&[0xFF, 0xFE, b'<']).is_err());
        assert!(ComicInfo::from_xml_bytes(&[0xFF, 0xFE, 0x00, 0xD8]).is_err());
    }
}

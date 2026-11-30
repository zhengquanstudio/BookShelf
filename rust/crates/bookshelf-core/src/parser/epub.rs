//! EPUB 解析（R0 基础版）：container.xml → OPF → 元数据 + 书脊 + 资源 + 封面。
//!
//! 明确不做的事：不解析 CSS、不取正文 HTML 片段（正文按需按章节向核心索取）、
//! 不生成 CFI。`locator_scheme` 先给 `Cfi`，具体 CFI 生成放到 R2。
//!
//! 兼容取舍：EPUB3 nav 与 EPUB2 NCX 的**标题**暂不解析，章节 title 留空，
//! 记一条 warning；这样目录层级不会错，但早期版本目录显示为"第 N 节"。

use crate::model::{
    BookFormat, BookManifest, Chapter, LocatorScheme, Metadata, ResourceEntry,
};
use crate::parser::EbookParser;
use anyhow::{anyhow, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct EpubParser;

impl EbookParser for EpubParser {
    fn name(&self) -> &'static str {
        "epub"
    }

    fn supports(&self, ext: &str) -> bool {
        matches!(ext, "epub" | "kepub")
    }

    fn parse(&self, path: &Path) -> Result<BookManifest> {
        let file = File::open(path)
            .with_context(|| format!("打开 EPUB 失败: {}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).context("EPUB 不是合法 ZIP 包")?;

        // 1. container.xml → OPF 路径
        let container = read_entry(&mut zip, "META-INF/container.xml")?
            .ok_or_else(|| anyhow!("缺少 META-INF/container.xml"))?;
        let opf_path = find_rootfile(&container)
            .ok_or_else(|| anyhow!("container.xml 中找不到 rootfile full-path"))?;

        // 2. OPF → 元数据 / manifest / spine
        let opf = read_entry(&mut zip, &opf_path)?
            .ok_or_else(|| anyhow!("找不到 OPF: {opf_path}"))?;
        let opf_dir = PathBuf::from(&opf_path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        let data = parse_opf(&opf)?;

        let mut manifest = BookManifest {
            format: BookFormat::Epub,
            path: path.display().to_string(),
            metadata: data.metadata,
            locator_scheme: LocatorScheme::Cfi,
            ..Default::default()
        };

        for item in &data.items {
            let href = resolve_href(&opf_dir, &item.href);
            manifest.resources.push(ResourceEntry {
                id: item.id.clone(),
                href: href.clone(),
                media_type: item.media_type.clone(),
                size: zip
                    .by_name(&href)
                    .ok()
                    .map(|f| f.size()),
            });
        }

        // 3. 书脊 → 章节（顺序即阅读顺序）
        let mut missing: Vec<String> = Vec::new();
        for (idx, idref) in data.spine.iter().enumerate() {
            match data.items.iter().find(|i| &i.id == idref) {
                Some(item) => {
                    let href = resolve_href(&opf_dir, &item.href);
                    manifest.chapters.push(Chapter {
                        id: item.id.clone(),
                        title: None,
                        href,
                        level: 1,
                    });
                }
                None => missing.push(idref.clone()),
            }
            let _ = idx;
        }

        // 4. 封面
        let cover_id = data.cover_id.clone();
        manifest.cover_href = cover_id
            .as_ref()
            .and_then(|id| data.items.iter().find(|i| &i.id == id))
            .map(|i| resolve_href(&opf_dir, &i.href))
            .or_else(|| {
                // EPUB3 标准：properties 里带 cover-image
                data.items
                    .iter()
                    .find(|i| i.properties.contains("cover-image"))
                    .map(|i| resolve_href(&opf_dir, &i.href))
            })
            .or_else(|| {
                // 大量 EPUB2 既没有 meta cover 也没有 properties，
                // 只会把封面图命名为 cover / cover-image / cover_img。
                data.items
                    .iter()
                    .find(|i| {
                        i.media_type.starts_with("image/")
                            && i.id.to_ascii_lowercase().contains("cover")
                    })
                    .map(|i| resolve_href(&opf_dir, &i.href))
            });

        manifest.extra.insert("opf".into(), opf_path);
        manifest
            .extra
            .insert("spine_len".into(), manifest.chapters.len().to_string());

        if manifest.chapters.is_empty() {
            manifest
                .warnings
                .push("书脊为空，无法确定阅读顺序".into());
        }
        if !missing.is_empty() {
            manifest.warnings.push(format!(
                "{} 个 spine 条目在 manifest 中缺失：{}",
                missing.len(),
                missing.join(", ")
            ));
        }
        if data.toc_skipped {
            manifest
                .warnings
                .push("目录标题（NAV/NCX）尚未解析，章节标题暂为空".into());
        }
        if manifest.metadata.title.is_none() {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            manifest.metadata.title = Some(stem);
            manifest
                .warnings
                .push("OPF 缺少 dc:title，已回落到文件名".into());
        }
        Ok(manifest)
    }
}

fn read_entry(zip: &mut zip::ZipArchive<File>, name: &str) -> Result<Option<String>> {
    let mut file = match zip.by_name(name) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(Some(String::from_utf8_lossy(&buf).to_string()))
}

fn find_rootfile(container_xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(container_xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"rootfile" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"full-path" {
                            return Some(String::from_utf8_lossy(&attr.value).to_string());
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    None
}

#[derive(Debug, Default)]
struct OpfItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

#[derive(Debug, Default)]
struct OpfData {
    metadata: Metadata,
    items: Vec<OpfItem>,
    spine: Vec<String>,
    cover_id: Option<String>,
    toc_skipped: bool,
}

fn parse_opf(xml: &str) -> Result<OpfData> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut data = OpfData::default();

    // 当前正在收集的元素名（dc:title 等）
    let mut collecting: Option<String> = None;
    let mut buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                match name.as_str() {
                    "title" | "creator" | "language" | "publisher" | "date"
                    | "description" | "identifier" => {
                        collecting = Some(name);
                        buf.clear();
                    }
                    "item" => data.items.push(read_item(&e)),
                    "itemref" => {
                        for attr in e.attributes().flatten() {
                            if attr.key.local_name().as_ref() == b"idref" {
                                data.spine
                                    .push(String::from_utf8_lossy(&attr.value).to_string());
                            }
                        }
                    }
                    "meta" => {
                        let mut name_attr = String::new();
                        let mut content = String::new();
                        for attr in e.attributes().flatten() {
                            match attr.key.local_name().as_ref() {
                                b"name" => {
                                    name_attr = String::from_utf8_lossy(&attr.value).to_string()
                                }
                                b"content" => {
                                    content = String::from_utf8_lossy(&attr.value).to_string()
                                }
                                _ => {}
                            }
                        }
                        if name_attr.eq_ignore_ascii_case("cover") && !content.is_empty() {
                            data.cover_id = Some(content);
                        }
                    }
                    "nav" => data.toc_skipped = true,
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if name == "item" {
                    data.items.push(read_item(&e));
                }
                if name == "itemref" {
                    for attr in e.attributes().flatten() {
                        if attr.key.local_name().as_ref() == b"idref" {
                            data.spine
                                .push(String::from_utf8_lossy(&attr.value).to_string());
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if collecting.is_some() {
                    buf.push_str(&t.unescape().unwrap_or_default());
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if let Some(target) = collecting.take() {
                    if target == name {
                        apply_field(&mut data.metadata, &target, buf.trim());
                        buf.clear();
                    } else {
                        collecting = Some(target);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow!("OPF 解析失败: {e}")),
            _ => {}
        }
    }

    if data.metadata.meta_source.is_none() {
        data.metadata.meta_source = Some("embedded".into());
        data.metadata.confidence = 80.0;
    }
    Ok(data)
}

fn read_item(e: &quick_xml::events::BytesStart) -> OpfItem {
    let mut item = OpfItem::default();
    for attr in e.attributes().flatten() {
        let value = String::from_utf8_lossy(&attr.value).to_string();
        match attr.key.local_name().as_ref() {
            b"id" => item.id = value,
            b"href" => item.href = value,
            b"media-type" => item.media_type = value,
            b"properties" => item.properties = value,
            _ => {}
        }
    }
    item
}

fn apply_field(meta: &mut Metadata, field: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    match field {
        "title" => meta.title = Some(value.to_string()),
        "creator" => meta.author_raw = Some(value.to_string()),
        "language" => meta.language = Some(value.to_string()),
        "publisher" => meta.publisher = Some(value.to_string()),
        "date" => meta.publish_date = Some(value.to_string()),
        "description" => meta.description = Some(value.to_string()),
        "identifier" => {
            if meta.isbn.is_none() && looks_like_isbn(value) {
                meta.isbn = Some(normalize_isbn(value));
            }
        }
        _ => {}
    }
}

fn looks_like_isbn(value: &str) -> bool {
    let digits: String = value.chars().filter(|c| c.is_ascii_digit()).collect();
    value.to_ascii_lowercase().contains("isbn") || digits.len() == 10 || digits.len() == 13
}

fn normalize_isbn(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x')
        .collect::<String>()
        .to_ascii_uppercase()
}

fn resolve_href(opf_dir: &Path, href: &str) -> String {
    let decoded = href.replace("%20", " ");
    let joined = if opf_dir.as_os_str().is_empty() {
        decoded
    } else {
        format!("{}/{}", opf_dir.to_string_lossy().replace('\\', "/"), decoded)
    };
    normalize_path(&joined)
}

/// 去掉 `./` 与 `a/../`，保持包内相对路径
fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_relative_paths() {
        assert_eq!(normalize_path("./OEBPS/../Text/a.xhtml"), "Text/a.xhtml");
        assert_eq!(normalize_path("EPUB/images/c.jpg"), "EPUB/images/c.jpg");
    }

    #[test]
    fn parses_minimal_opf() {
        let opf = r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>活着</dc:title>
    <dc:creator>余华</dc:creator>
    <dc:language>zh-CN</dc:language>
    <dc:identifier>9787506365437</dc:identifier>
  </metadata>
  <manifest>
    <item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="cov" href="Images/cover.jpg" media-type="image/jpeg" properties="cover-image"/>
  </manifest>
  <spine>
    <itemref idref="c1"/>
  </spine>
</package>"#;
        let data = parse_opf(opf).unwrap();
        assert_eq!(data.metadata.title.as_deref(), Some("活着"));
        assert_eq!(data.metadata.author_raw.as_deref(), Some("余华"));
        assert_eq!(data.metadata.isbn.as_deref(), Some("9787506365437"));
        assert_eq!(data.spine, vec!["c1".to_string()]);
        assert_eq!(data.items.len(), 2);
    }
}

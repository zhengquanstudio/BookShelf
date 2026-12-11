//! EPUB 解析（R0 + R1-01）：container.xml → OPF → 元数据 + 书脊 + 资源 + 封面 + 目录。
//!
//! 明确不做的事：不解析 CSS、不取正文 HTML 片段（正文按需按章节向核心索取）、
//! 不生成 CFI。`locator_scheme` 先给 `Cfi`，具体 CFI 生成放到 R1-02。
//!
//! 目录（R1-01）：EPUB3 走 nav 文档，EPUB2 走 NCX；两者都解析成
//! 「标题 + 目标 + 层级」写进 `manifest.toc`，并用目标路径回填书脊章节标题。

use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata, ResourceEntry};
use crate::parser::epub_toc::{self, TocKind};
use crate::parser::{EbookParser, FileFormat, ParsedContent};
use crate::textutil::{percent_decode, strip_tags};
use anyhow::{anyhow, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

pub struct EpubParser;

impl EbookParser for EpubParser {
    fn name(&self) -> &'static str {
        "epub"
    }

    fn supports(&self, ext: &str) -> bool {
        matches!(ext, "epub" | "kepub")
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        vec![FileFormat::Epub]
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        let file =
            File::open(path).with_context(|| format!("打开 EPUB 失败: {}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).context("EPUB 不是合法 ZIP 包")?;
        // R8 A4：条目数上限，挡目录炸弹
        crate::limits::check_entry_count(zip.len())?;
        // 包内真实文件名表（小写 → 原名）。EPUB 里路径大小写写错非常常见：
        // container.xml 写 `ops/fb.opf`，压缩包内实为 `OPS/fb.opf`。
        let names = build_name_index(&mut zip);

        // 1. container.xml → OPF 路径
        let container = read_entry(&mut zip, "META-INF/container.xml")?
            .ok_or_else(|| anyhow!("缺少 META-INF/container.xml"))?;
        let opf_hint = find_rootfile(&container)
            .ok_or_else(|| anyhow!("container.xml 中找不到 rootfile full-path"))?;
        let opf_path = names
            .get(&opf_hint.to_ascii_lowercase())
            .cloned()
            .unwrap_or(opf_hint);

        // 2. OPF → 元数据 / manifest / spine
        let opf =
            read_entry(&mut zip, &opf_path)?.ok_or_else(|| anyhow!("找不到 OPF: {opf_path}"))?;
        let opf_dir = PathBuf::from(&opf_path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        let data = parse_opf(&opf)?;

        let mut manifest = BookManifest {
            format: BookFormat::Epub,
            path: path.display().to_string(),
            metadata: data.metadata.clone(),
            locator_scheme: LocatorScheme::Cfi,
            ..Default::default()
        };

        for item in &data.items {
            let href = resolve_href_real(&names, &opf_dir, &item.href);
            manifest.resources.push(ResourceEntry {
                id: item.id.clone(),
                href: href.clone(),
                media_type: item.media_type.clone(),
                size: zip.by_name(&href).ok().map(|f| f.size()),
            });
        }

        // 3. 书脊 → 章节（顺序即阅读顺序）
        let mut missing: Vec<String> = Vec::new();
        for idref in &data.spine {
            match data.items.iter().find(|i| &i.id == idref) {
                Some(item) => {
                    let href = resolve_href_real(&names, &opf_dir, &item.href);
                    manifest.chapters.push(Chapter {
                        id: item.id.clone(),
                        title: None,
                        href,
                        fragment: None,
                        level: 1,
                    });
                }
                None => missing.push(idref.clone()),
            }
        }

        // 4. 目录：EPUB3 nav 优先，其次 EPUB2 NCX；回填章节标题并输出层级
        if let Some((toc_path, kind)) = locate_toc(&names, &data, &opf_dir) {
            let toc_dir = PathBuf::from(&toc_path)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default();
            match epub_toc::read_toc(&mut zip, &toc_path, kind) {
                Ok(entries) if !entries.is_empty() => {
                    let titled = entries.iter().filter(|e| !e.title.is_empty()).count();
                    for (n, entry) in entries.into_iter().enumerate() {
                        let (target, fragment) = split_fragment(&entry.href);
                        let href = resolve_href_real(&names, &toc_dir, target);
                        let title = if entry.title.is_empty() {
                            None
                        } else {
                            Some(entry.title.clone())
                        };
                        // 目录目标落在书脊章节上时，把标题回填给章节
                        if let Some(t) = title.as_ref() {
                            if let Some(ch) = manifest.chapters.iter_mut().find(|c| c.href == href)
                            {
                                if ch.title.is_none() {
                                    ch.title = Some(t.clone());
                                }
                            }
                        }
                        manifest.toc.push(Chapter {
                            id: format!("toc{n}"),
                            title,
                            href,
                            fragment,
                            level: entry.level,
                        });
                    }
                    manifest.extra.insert(
                        "toc_kind".into(),
                        match kind {
                            TocKind::Nav => "nav".into(),
                            TocKind::Ncx => "ncx".into(),
                        },
                    );
                    manifest
                        .extra
                        .insert("toc_entries".into(), manifest.toc.len().to_string());
                    if titled == 0 {
                        manifest.warnings.push("目录条目全部没有标题文本".into());
                    }
                }
                Ok(_) => manifest.warnings.push(format!(
                    "目录文件 {} 存在但没有解析出条目",
                    toc_kind_name(kind)
                )),
                Err(err) => manifest.warnings.push(format!("目录解析失败：{err}")),
            }
        } else {
            manifest
                .warnings
                .push("未找到目录（NAV/NCX），章节标题留空".into());
        }

        // 5. 封面
        manifest.cover_href = pick_cover(&mut zip, &data, &names, &opf_dir);

        // 6. 章节标题兜底：目录没覆盖到的章节，读它自己文档里的 h1/h2/title
        fill_titles_from_docs(&mut zip, &mut manifest);

        manifest.extra.insert("opf".into(), opf_path);
        manifest
            .extra
            .insert("spine_len".into(), manifest.chapters.len().to_string());

        if manifest.chapters.is_empty() {
            manifest.warnings.push("书脊为空，无法确定阅读顺序".into());
        }
        if !missing.is_empty() {
            manifest.warnings.push(format!(
                "{} 个 spine 条目在 manifest 中缺失：{}",
                missing.len(),
                missing.join(", ")
            ));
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
        Ok(ParsedContent::from_manifest(manifest))
    }
}

/// 封面的四级兜底：
/// 1. `meta name=cover` 指向的条目；
/// 2. `properties=cover-image`；
/// 3. id 里带 cover 的图片项（大量 EPUB2 只用命名表达）；
/// 4. 封面页 XHTML 里 `<img src>` / SVG `<image xlink:href>` 指向的图。
///
/// 第 4 级很重要：很多 EPUB2 的图没有 cover 语义，只有一个 cover.xhtml 包一张图，
/// 前三级全落空，不顺着封面页读一层就会误判成"这本书没封面"。
pub(crate) fn pick_cover<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    data: &OpfData,
    names: &std::collections::HashMap<String, String>,
    opf_dir: &Path,
) -> Option<String> {
    let direct = data
        .cover_id
        .as_ref()
        .and_then(|id| data.items.iter().find(|i| &i.id == id))
        .map(|i| resolve_href_real(names, opf_dir, &i.href))
        .or_else(|| {
            data.items
                .iter()
                .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
                .map(|i| resolve_href_real(names, opf_dir, &i.href))
        })
        .or_else(|| {
            data.items
                .iter()
                .find(|i| {
                    i.media_type.starts_with("image/")
                        && i.id.to_ascii_lowercase().contains("cover")
                })
                .map(|i| resolve_href_real(names, opf_dir, &i.href))
        });

    if direct.is_some() {
        return direct;
    }

    // 第 4 级：顺着"封面页"（id 或 href 带 cover 的 XHTML）取里面第一张图
    let page = data.items.iter().find(|i| {
        (i.media_type.contains("xhtml") || i.media_type.contains("html"))
            && (i.id.to_ascii_lowercase().contains("cover")
                || i.href.to_ascii_lowercase().contains("cover"))
    })?;
    let page_href = resolve_href_real(names, opf_dir, &page.href);
    let html = read_entry(zip, &page_href).ok().flatten()?;
    let img_src = extract_first_image_src(&html)?;
    let page_dir = PathBuf::from(&page_href)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    Some(resolve_href_real(names, &page_dir, &img_src))
}

/// 从 HTML/SVG 里取第一个图片地址：`<img src>` 优先，其次 SVG `<image ... href/xlink:href>`。
fn extract_first_image_src(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();

    // <img ... src="...">
    if let Some(pos) = lower.find("<img") {
        let tail = &html[pos..];
        let tail_lower = &lower[pos..];
        if let Some(end) = tail_lower.find('>') {
            if let Some(src) = attr_value(&tail[..end], "src") {
                return Some(src);
            }
        }
    }
    // SVG <image ... xlink:href="..."> / href="..."
    if let Some(pos) = lower.find("<image") {
        let tail = &html[pos..];
        let tail_lower = &lower[pos..];
        if let Some(end) = tail_lower.find('>') {
            let tag = &tail[..end];
            if let Some(v) = attr_value(tag, "xlink:href") {
                return Some(v);
            }
            if let Some(v) = attr_value(tag, "href") {
                return Some(v);
            }
        }
    }
    None
}

/// 取标签内的属性值，支持单双引号。
fn attr_value(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let idx = lower.find(name)?;
    let after = &tag[idx + name.len()..];
    let after = after.trim_start();
    let after = after.strip_prefix('=')?.trim_start();
    let mut chars = after.chars();
    let quote = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &after[1..];
    let end = rest.find(quote)?;
    let value = rest[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// 目录没覆盖到的章节，用章节文档自身的 h1 / h2 / `dc:title` 兜底。
///
/// 门槛：未命名章节超过 900 个时跳过（一本 1500 篇的扫描版漫画逐篇解压会明显拖慢整库扫描）。
fn fill_titles_from_docs<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    manifest: &mut BookManifest,
) {
    let pending: Vec<usize> = manifest
        .chapters
        .iter()
        .enumerate()
        .filter(|(_, c)| c.title.is_none())
        .map(|(i, _)| i)
        .collect();

    if pending.is_empty() {
        return;
    }
    if pending.len() > 900 {
        manifest.warnings.push(format!(
            "{} 个章节不在目录中，已跳过标题兜底（数量过多）",
            pending.len()
        ));
        return;
    }

    let book_title = manifest.metadata.title.clone().unwrap_or_default();
    let mut filled = 0usize;
    for idx in pending {
        let href = manifest.chapters[idx].href.clone();
        if let Ok(Some(head)) = read_head(zip, &href, 12 * 1024) {
            if let Some(title) = extract_heading(&head, &book_title) {
                manifest.chapters[idx].title = Some(title);
                filled += 1;
            }
        }
    }
    if filled > 0 {
        manifest
            .extra
            .insert("titles_from_doc".into(), filled.to_string());
    }
}

/// 只读文件开头一段，足够拿到 `<head>` 里的标题。
fn read_head<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limit: usize,
) -> Result<Option<String>> {
    let file = match zip.by_name(name) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let mut buf = Vec::with_capacity(limit);
    file.take(limit as u64).read_to_end(&mut buf)?;
    Ok(Some(String::from_utf8_lossy(&buf).to_string()))
}

/// 从 HTML 片段里取标题：h1 → h2 → title，且排除与书名相同的值
/// （多数生成器把 `<title>` 直接写成书名，拿来当章节名是错的）。
fn extract_heading(head: &str, book_title: &str) -> Option<String> {
    let lower = head.to_ascii_lowercase();
    for tag in ["h1", "h2", "title"] {
        let open = format!("<{tag}");
        let close = format!("</{tag}");
        let Some(pos) = lower.find(&open) else {
            continue;
        };
        let Some(gt) = lower[pos..].find('>') else {
            continue;
        };
        let start = pos + gt + 1;
        let Some(end) = lower[start..].find(&close) else {
            continue;
        };
        let text = strip_tags(&head[start..start + end]);
        if text.is_empty() {
            continue;
        }
        let norm_book = book_title.trim().to_ascii_lowercase();
        if !norm_book.is_empty() && text.to_ascii_lowercase() == norm_book {
            continue;
        }
        return Some(text);
    }
    None
}

/// 去掉内联标签并压缩空白（`<span>第一章</span>` → `第一章`）。
pub(crate) fn read_entry<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<Option<String>> {
    let resolved = match find_entry_name(zip, name) {
        Some(n) => n,
        None => return Ok(None),
    };
    let mut file = match zip.by_name(&resolved) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    // R8 A4：单个条目也过上限制门，防「声明很小、实际解压到 4 GB」的炸弹
    let declared = file.size();
    let buf = crate::limits::read_entry(&mut file, &resolved, declared)?;
    Ok(Some(String::from_utf8_lossy(&buf).to_string()))
}

/// 精确命中优先；否则在包内文件名里做一次大小写不敏感匹配，返回真实名字。
fn find_entry_name<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, name: &str) -> Option<String> {
    if zip.by_name(name).is_ok() {
        return Some(name.to_string());
    }
    let target = name.to_ascii_lowercase();
    zip.file_names()
        .find(|n| n.to_ascii_lowercase() == target)
        .map(|n| n.to_string())
}

/// 包内文件名索引：小写 → 真实名字。
pub(crate) fn build_name_index<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
) -> std::collections::HashMap<String, String> {
    zip.file_names()
        .map(|n| (n.to_ascii_lowercase(), n.to_string()))
        .collect()
}

/// 解析 href 并**校正成压缩包内真实大小写**；找不到就保留声明路径。
pub(crate) fn resolve_href_real(
    names: &std::collections::HashMap<String, String>,
    dir: &Path,
    href: &str,
) -> String {
    let decoded = resolve_href(dir, href);
    if let Some(real) = names.get(&decoded.to_ascii_lowercase()) {
        return real.clone();
    }
    let raw = resolve_href(dir, &percent_decode(href));
    if let Some(real) = names.get(&raw.to_ascii_lowercase()) {
        return real.clone();
    }
    decoded
}

pub(crate) fn find_rootfile(container_xml: &str) -> Option<String> {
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
pub(crate) struct OpfItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

#[derive(Debug, Default)]
pub(crate) struct OpfData {
    metadata: Metadata,
    items: Vec<OpfItem>,
    spine: Vec<String>,
    cover_id: Option<String>,
    /// manifest 中 properties 带 `nav` 的导航文档 id（EPUB3）
    nav_id: Option<String>,
    /// `<spine toc="...">` 指向的 NCX id（EPUB2）
    spine_toc: Option<String>,
}

pub(crate) fn parse_opf(xml: &str) -> Result<OpfData> {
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
                    "title" | "creator" | "language" | "publisher" | "date" | "description"
                    | "identifier" => {
                        collecting = Some(name);
                        buf.clear();
                    }
                    "item" => {
                        let item = read_item(&e);
                        if item.properties.split_whitespace().any(|p| p == "nav") {
                            data.nav_id = Some(item.id.clone());
                        }
                        data.items.push(item);
                    }
                    "spine" => {
                        for attr in e.attributes().flatten() {
                            if attr.key.local_name().as_ref() == b"toc" {
                                data.spine_toc =
                                    Some(String::from_utf8_lossy(&attr.value).to_string());
                            }
                        }
                    }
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
                    "nav" => {}
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if name == "item" {
                    let item = read_item(&e);
                    if item.properties.split_whitespace().any(|p| p == "nav") {
                        data.nav_id = Some(item.id.clone());
                    }
                    data.items.push(item);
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
        "identifier" if meta.isbn.is_none() && looks_like_isbn(value) => {
            meta.isbn = Some(normalize_isbn(value));
        }
        "identifier" => {}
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

pub(crate) fn resolve_href(opf_dir: &Path, href: &str) -> String {
    let decoded = href.replace("%20", " ");
    let joined = if opf_dir.as_os_str().is_empty() {
        decoded
    } else {
        format!(
            "{}/{}",
            opf_dir.to_string_lossy().replace('\\', "/"),
            decoded
        )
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

/// 拆出 `#fragment`：`Text/ch2.xhtml#s1` → (`Text/ch2.xhtml`, Some("s1"))
pub(crate) fn split_fragment(href: &str) -> (&str, Option<String>) {
    match href.split_once('#') {
        Some((path, frag)) if !frag.is_empty() => (path, Some(frag.to_string())),
        Some((path, _)) => (path, None),
        None => (href, None),
    }
}

fn toc_kind_name(kind: TocKind) -> &'static str {
    match kind {
        TocKind::Nav => "nav",
        TocKind::Ncx => "ncx",
    }
}

/// 找目录文档：EPUB3 nav → spine@toc 指向的 NCX → 按 media-type/扩展名兜底。
fn locate_toc(
    names: &std::collections::HashMap<String, String>,
    data: &OpfData,
    opf_dir: &Path,
) -> Option<(String, TocKind)> {
    let mut candidates: Vec<(String, TocKind)> = Vec::new();

    let push = |candidates: &mut Vec<(String, TocKind)>, id: &Option<String>, kind: TocKind| {
        if let Some(id) = id {
            if let Some(item) = data.items.iter().find(|i| &i.id == id) {
                for path in candidate_paths(opf_dir, &item.href) {
                    candidates.push((path, kind));
                }
            }
        }
    };

    // EPUB3 nav 优先：有 nav 文档时它的结构最全（含 anchors 与层级）
    push(&mut candidates, &data.nav_id, TocKind::Nav);
    push(&mut candidates, &data.spine_toc, TocKind::Ncx);

    // 兜底：media-type 或扩展名
    for item in &data.items {
        let mt = item.media_type.to_ascii_lowercase();
        let ext = item.href.to_ascii_lowercase();
        let kind = if mt == "application/x-dtbncx+xml" || ext.ends_with(".ncx") {
            TocKind::Ncx
        } else if mt == "application/xhtml+xml" && ext.contains("nav") {
            TocKind::Nav
        } else {
            continue;
        };
        for path in candidate_paths(opf_dir, &item.href) {
            candidates.push((path, kind));
        }
    }

    candidates.into_iter().find_map(|(path, kind)| {
        names
            .get(&path.to_ascii_lowercase())
            .map(|real| (real.clone(), kind))
    })
}

/// ZIP 内部文件名可能是解码后的（含空格）也可能是原始百分号编码，两种都试。
fn candidate_paths(opf_dir: &Path, href: &str) -> Vec<String> {
    let decoded = resolve_href(opf_dir, href);
    let raw_resolved = resolve_href(opf_dir, &percent_decode(href));
    if decoded == raw_resolved {
        vec![decoded]
    } else {
        vec![decoded, raw_resolved]
    }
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

    #[test]
    fn detects_nav_and_ncx_from_opf() {
        let opf = r#"<package version="2.0">
  <metadata/>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="nav" href="Text/nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
  </manifest>
  <spine toc="ncx"><itemref idref="nav"/></spine>
</package>"#;
        let data = parse_opf(opf).unwrap();
        assert_eq!(data.nav_id.as_deref(), Some("nav"));
        assert_eq!(data.spine_toc.as_deref(), Some("ncx"));
    }

    #[test]
    fn splits_fragments() {
        assert_eq!(
            split_fragment("a/b.xhtml#s1"),
            ("a/b.xhtml", Some("s1".into()))
        );
        assert_eq!(split_fragment("a/b.xhtml#"), ("a/b.xhtml", None));
        assert_eq!(split_fragment("a/b.xhtml"), ("a/b.xhtml", None));
    }

    #[test]
    fn decodes_percent_encoded_names() {
        assert_eq!(percent_decode("Text/%E4%B8%AD.xhtml"), "Text/中.xhtml");
        assert_eq!(percent_decode("a%20b.xhtml"), "a b.xhtml");
        assert_eq!(percent_decode("plain.xhtml"), "plain.xhtml");
    }

    #[test]
    fn extracts_heading_prefers_h1_and_skips_book_title() {
        let doc = r#"<html><head><title>巨流河</title></head>
<body><h1 class="c"><span>第一章</span> 家世</h1></body></html>"#;
        assert_eq!(
            extract_heading(doc, "巨流河").as_deref(),
            Some("第一章 家世")
        );

        let plain = r#"<html><head><title>巨流河</title></head><body><p>无标题</p></body></html>"#;
        assert_eq!(extract_heading(plain, "巨流河"), None);
    }

    #[test]
    fn trait_content_matches_manifest_and_loads_resources_lazily() {
        use std::io::Write;

        let path = std::env::temp_dir().join(format!(
            "bookshelf_epub_trait_{}_{}.epub",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let file = File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            (
                "META-INF/container.xml",
                r#"<container><rootfiles><rootfile full-path="OPS/content.opf"/></rootfiles></container>"#,
            ),
            (
                "OPS/content.opf",
                r#"<package version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>测试书</dc:title><dc:creator>作者</dc:creator></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/><item id="pic" href="Images/pic.jpg" media-type="image/jpeg"/></manifest><spine toc="ncx"><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "OPS/toc.ncx",
                r#"<ncx><navMap><navPoint><navLabel><text>第一章</text></navLabel><content src="Text/ch1.xhtml"/></navPoint></navMap></ncx>"#,
            ),
            (
                "OPS/Text/ch1.xhtml",
                r#"<html><body><h1>第一章</h1><p>正文</p></body></html>"#,
            ),
            ("OPS/Images/pic.jpg", "JPEG-BYTES"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();

        let parser: Box<dyn EbookParser> = Box::new(EpubParser);
        let legacy = parser.parse(&path).unwrap();
        let content = parser.parse_content(&path).unwrap();
        assert_eq!(parser.supported_formats(), vec![FileFormat::Epub]);
        assert_eq!(content.metadata().title, legacy.metadata.title);
        assert_eq!(
            format!("{:?}", content.spine),
            format!("{:?}", legacy.chapters)
        );
        assert_eq!(format!("{:?}", content.toc), format!("{:?}", legacy.toc));
        assert_eq!(content.spine[0].title.as_deref(), Some("第一章"));
        assert_eq!(content.resources.entries().len(), 3);
        assert_eq!(
            content.resources.read("OPS/Images/pic.jpg").unwrap(),
            b"JPEG-BYTES"
        );

        std::fs::remove_file(path).unwrap();
    }
}

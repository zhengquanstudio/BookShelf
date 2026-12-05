//! R7 B4-02 OPF（Open Packaging Format）支持。
//!
//! `.opf` 不是一本平级的书，而是 EPUB 的包描述：metadata + manifest + spine。
//! 书格的处理口径（与 R7 方案 2.1 一致）：
//! 1. 解析 metadata / manifest / spine；spine 顺序就是章序。
//! 2. spine 里每个文件都在 OPF 同级目录找得到 → 直接当书读（不走 ZIP）。
//! 3. 有文件缺失 → 只入库元数据，正文里逐章标「缺文件」，并给出明确提示。
//! 4. 扫描默认不扫 `.opf`，只在「打开文件 / 双击」时导入，避免解包目录被扫成一堆书。

use crate::model::BookFormat;
use crate::textdoc::{encode_rel, extract_body, sanitize};
use crate::textutil::strip_tags;
use anyhow::{Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::path::{Path, PathBuf};

/// manifest 里一条资源。
#[derive(Debug, Clone, Default)]
pub struct OpfItem {
    pub id: String,
    pub href: String,
    pub media_type: String,
    pub properties: String,
}

/// 解析出来的包描述。
#[derive(Debug, Clone, Default)]
pub struct OpfPackage {
    pub title: Option<String>,
    pub creator: Option<String>,
    pub language: Option<String>,
    pub identifier: Option<String>,
    pub date: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub manifest: Vec<OpfItem>,
    /// spine 顺序的 href（相对 OPF 所在目录，可能带 #fragment）
    pub spine: Vec<String>,
    pub nav_href: Option<String>,
    pub ncx_href: Option<String>,
    /// meta[name=cover] 指向的图片 href
    pub cover_href: Option<String>,
    pub warnings: Vec<String>,
}

impl OpfPackage {
    pub fn item_by_id(&self, id: &str) -> Option<&OpfItem> {
        self.manifest.iter().find(|i| i.id == id)
    }

    /// 资源完整性：spine 每章、以及 manifest 里所有资源能否在盘上找到。
    pub fn missing(&self, base: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for href in &self.spine {
            if !exists(base, href) {
                out.push(href.clone());
            }
        }
        for it in &self.manifest {
            if it.href.is_empty() || out.iter().any(|h| same_file(h, &it.href)) {
                continue;
            }
            if !exists(base, &it.href) {
                out.push(it.href.clone());
            }
        }
        out
    }

    pub fn readable(&self, base: &Path) -> bool {
        !self.spine.is_empty() && self.spine.iter().all(|h| exists(base, h))
    }
}

/// 渲染出来的一章。
#[derive(Debug, Clone)]
pub struct SpineChapter {
    pub href: String,
    pub title: String,
    pub html: String,
    pub missing: bool,
}

/// 整包渲染结果。
#[derive(Debug, Clone, Default)]
pub struct OpfDoc {
    pub chapters: Vec<SpineChapter>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub warnings: Vec<String>,
    /// 缺失的文件（spine 章 + 图片 / 样式等资源）
    pub missing: Vec<String>,
}

/// 解析 OPF。
pub fn parse(path: &Path) -> Result<OpfPackage> {
    let mut reader =
        Reader::from_file(path).with_context(|| format!("打开 OPF 失败: {}", path.display()))?;
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut pkg = OpfPackage::default();
    // 正在收集文本的元素（dc:title 之类）
    let mut field: Option<String> = None;
    let mut text = String::new();
    // 当前 spine 的 toc 属性（EPUB2 的 NCX id）
    let mut spine_toc: Option<String> = None;
    let mut cover_id: Option<String> = None;
    let mut in_metadata = false;
    let mut stack: Vec<String> = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "OPF 解析失败（{} 字节处）: {e}",
                    reader.buffer_position()
                ))
            }
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let name = local_name(e.name().as_ref());
                let attrs: Vec<(String, String)> = e
                    .attributes()
                    .filter_map(|a| a.ok())
                    .map(|a| {
                        let k = local_name(a.key.as_ref());
                        let v = a
                            .decode_and_unescape_value(reader.decoder())
                            .map(|v| v.to_string())
                            .unwrap_or_default();
                        (k, v)
                    })
                    .collect();
                let get = |k: &str| {
                    attrs
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(k))
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };
                match name.as_str() {
                    "metadata" => in_metadata = true,
                    "spine" => spine_toc = Some(get("toc")).filter(|s| !s.is_empty()),
                    "itemref" => {
                        let idref = get("idref");
                        if !idref.is_empty() {
                            if let Some(item) = pkg.item_by_id(&idref) {
                                pkg.spine.push(item.href.clone());
                            }
                        }
                    }
                    "item" => {
                        let it = OpfItem {
                            id: get("id"),
                            href: get("href"),
                            media_type: get("media-type"),
                            properties: get("properties"),
                        };
                        if it.properties.split_whitespace().any(|p| p == "nav") {
                            pkg.nav_href = Some(it.href.clone());
                        }
                        if it.media_type.contains("dtbncx") {
                            pkg.ncx_href = Some(it.href.clone());
                        }
                        if !it.href.is_empty() {
                            pkg.manifest.push(it);
                        }
                    }
                    "meta" => {
                        // EPUB2: <meta name="cover" content="cover-image"/>
                        let mname = get("name").to_ascii_lowercase();
                        if mname == "cover" {
                            cover_id = Some(get("content"));
                        }
                    }
                    "title" | "creator" | "language" | "identifier" | "date" | "publisher"
                    | "description"
                        if in_metadata =>
                    {
                        field = Some(name.clone());
                        text.clear();
                    }
                    _ => {}
                }
                stack.push(name);
            }
            Ok(Event::Text(t)) => {
                if field.is_some() {
                    if let Ok(s) = t.unescape() {
                        text.push_str(&s);
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if field.is_some() {
                    text.push_str(&String::from_utf8_lossy(&t));
                }
            }
            Ok(Event::End(e)) => {
                let name = local_name(e.name().as_ref());
                if stack.last().map(|s| s.as_str()) == Some(name.as_str()) {
                    stack.pop();
                }
                if field.as_deref() == Some(name.as_str()) {
                    let v = text.trim().to_string();
                    let slot = match name.as_str() {
                        "title" => &mut pkg.title,
                        "creator" => &mut pkg.creator,
                        "language" => &mut pkg.language,
                        "identifier" => &mut pkg.identifier,
                        "date" => &mut pkg.date,
                        "publisher" => &mut pkg.publisher,
                        _ => &mut pkg.description,
                    };
                    if slot.is_none() && !v.is_empty() {
                        *slot = Some(v);
                    }
                    field = None;
                    text.clear();
                }
                if name == "metadata" {
                    in_metadata = false;
                }
            }
            _ => {}
        }
        buf.clear();
    }

    // 封面：meta[name=cover] 的 id，没有就找 properties 里标 cover-image 的
    if let Some(id) = cover_id {
        if let Some(it) = pkg.item_by_id(&id) {
            pkg.cover_href = Some(it.href.clone());
        }
    }
    if pkg.cover_href.is_none() {
        pkg.cover_href = pkg
            .manifest
            .iter()
            .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
            .map(|i| i.href.clone());
    }
    // NCX：spine 的 toc 属性优先，其次 media-type
    if pkg.ncx_href.is_none() {
        if let Some(id) = spine_toc.as_ref().and_then(|id| pkg.item_by_id(id)) {
            pkg.ncx_href = Some(id.href.clone());
        }
    }
    if pkg.spine.is_empty() {
        pkg.warnings
            .push("spine 是空的，这个 OPF 没有阅读顺序".into());
    }
    Ok(pkg)
}

/// 解析 OPF + 渲染全部章节。
pub fn render(opf_path: &Path, res_prefix: &str) -> Result<OpfDoc> {
    let pkg = parse(opf_path)?;
    let base = opf_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let toc = toc_titles(&pkg, &base);
    let mut doc = OpfDoc {
        title: pkg.title.clone(),
        author: pkg.creator.clone(),
        warnings: pkg.warnings.clone(),
        ..Default::default()
    };
    doc.missing = pkg.missing(&base);

    for (i, href) in pkg.spine.iter().enumerate() {
        let rel = href.split('#').next().unwrap_or(href).to_string();
        let file = base.join(decode_percent(&rel));
        let title = toc
            .get(href)
            .or_else(|| toc.get(&rel))
            .cloned()
            .filter(|t| !t.trim().is_empty());
        if !file.is_file() {
            doc.chapters.push(SpineChapter {
                href: rel.clone(),
                title: title.unwrap_or_else(|| format!("第 {} 节", i + 1)),
                html: format!("<p class=\"broken\">缺少正文文件：{}</p>", escape(&rel)),
                missing: true,
            });
            continue;
        }
        // R8 A4：单章上限 32 MB，一章超过就是异常包
        let raw = crate::limits::read_file(&file, crate::limits::MAX_ENTRY_BYTES)
            .with_context(|| format!("读取章节失败: {}", rel))?;
        let (text, _, _) = crate::textdoc::decode_bytes(&raw);
        let body = extract_body(&text);
        let html = resolve_refs(&sanitize(&body), res_prefix, &rel);
        let title = title
            .or_else(|| chapter_title(&text))
            .unwrap_or_else(|| format!("第 {} 节", i + 1));
        doc.chapters.push(SpineChapter {
            href: rel,
            title,
            html,
            missing: false,
        });
    }

    if doc.chapters.iter().all(|c| c.missing) && !doc.chapters.is_empty() {
        doc.warnings.push(
            "正文资源全缺：只用 OPF 里登记的元数据入库，找到同目录的解包文件或 EPUB 再读".into(),
        );
    } else if !doc.missing.is_empty() {
        doc.warnings.push(format!(
            "有 {} 个资源缺失（正文里已逐章标出）",
            doc.missing.len()
        ));
    }
    Ok(doc)
}

/// 目录标题：优先 nav.xhtml，回退 toc.ncx。返回 `href(可带 #fragment) → 标题`。
pub fn toc_titles(pkg: &OpfPackage, base: &Path) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    if let Some(nav) = pkg.nav_href.as_ref() {
        if let Ok(text) = read_rel(base, nav) {
            for (href, title) in nav_links(&text) {
                map.entry(href).or_insert(title);
            }
        }
    }
    if map.is_empty() {
        if let Some(ncx) = pkg.ncx_href.as_ref() {
            if let Ok(text) = read_rel(base, ncx) {
                for (href, title) in ncx_points(&text) {
                    map.entry(href).or_insert(title);
                }
            }
        }
    }
    map
}

fn read_rel(base: &Path, href: &str) -> Result<String> {
    let p = base.join(decode_percent(href.split('#').next().unwrap_or(href)));
    let raw = crate::limits::read_file(&p, crate::limits::MAX_ENTRY_BYTES)
        .with_context(|| format!("读取 {} 失败", p.display()))?;
    let (text, _, _) = crate::textdoc::decode_bytes(&raw);
    Ok(text)
}

/// nav.xhtml 里所有 `<a href>` 文本（nav 文件基本都是目录）。
fn nav_links(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut reader = Reader::from_str(html);
    reader.config_mut().trim_text(true);
    let mut href = String::new();
    let mut text = String::new();
    let mut in_a = false;
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                if local_name(e.name().as_ref()) == "a" {
                    in_a = true;
                    text.clear();
                    href = e
                        .attributes()
                        .filter_map(|a| a.ok())
                        .find(|a| local_name(a.key.as_ref()) == "href")
                        .and_then(|a| {
                            a.decode_and_unescape_value(reader.decoder())
                                .ok()
                                .map(|v| v.to_string())
                        })
                        .unwrap_or_default();
                }
            }
            Ok(Event::Text(t)) => {
                if in_a {
                    if let Ok(s) = t.unescape() {
                        text.push_str(&s);
                    }
                }
            }
            Ok(Event::End(e)) => {
                if local_name(e.name().as_ref()) == "a" && in_a {
                    in_a = false;
                    let t = text.trim().to_string();
                    if !href.is_empty() && !t.is_empty() {
                        out.push((href.clone(), t));
                    }
                }
            }
            Ok(Event::Eof) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// NCX 的 navLabel/text + content/src 配对。
fn ncx_points(ncx: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut reader = Reader::from_str(ncx);
    reader.config_mut().trim_text(true);
    let mut last_text = String::new();
    let mut pending_src: Option<String> = None;
    let mut in_text = false;
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                let n = local_name(e.name().as_ref());
                if n == "text" {
                    in_text = true;
                } else if n == "content" {
                    pending_src = e
                        .attributes()
                        .filter_map(|a| a.ok())
                        .find(|a| local_name(a.key.as_ref()) == "src")
                        .and_then(|a| {
                            a.decode_and_unescape_value(reader.decoder())
                                .ok()
                                .map(|v| v.to_string())
                        });
                }
            }
            Ok(Event::Text(t)) => {
                if in_text {
                    if let Ok(s) = t.unescape() {
                        last_text.push_str(&s);
                    }
                }
            }
            Ok(Event::End(e)) => {
                if local_name(e.name().as_ref()) == "text" {
                    in_text = false;
                    last_text = last_text.trim().to_string();
                } else {
                    // <content/> 常写成自闭合（Empty 事件没有 End），所以在 navPoint 收口
                    let n = local_name(e.name().as_ref());
                    if n == "content" || n == "navpoint" {
                        if let Some(src) = pending_src.take() {
                            if !src.is_empty() && !last_text.is_empty() {
                                out.push((src, last_text.clone()));
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn chapter_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    if let Some(i) = lower.find("<title") {
        if let Some(gt) = lower[i..].find('>') {
            let start = i + gt + 1;
            if let Some(end) = lower[start..].find("</title>") {
                let v = html[start..start + end].trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    for tag in ["<h1", "<h2"] {
        if let Some(i) = lower.find(tag) {
            if let Some(gt) = lower[i..].find('>') {
                let start = i + gt + 1;
                if let Some(end) = lower[start..]
                    .find("</h1")
                    .or_else(|| lower[start..].find("</h2"))
                {
                    let v = strip_tags(&html[start..start + end]);
                    if !v.trim().is_empty() {
                        return Some(v.trim().to_string());
                    }
                }
            }
        }
    }
    None
}

/// 章节 HTML 里的相对引用（图片 / 内联 SVG）按**章节自己所在目录**解析，
/// 归一化后挂到资源协议上；外链、data: 原样保留。
fn resolve_refs(html: &str, res_prefix: &str, chapter_href: &str) -> String {
    let dir = chapter_href.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() + 128);
    let mut i = 0usize;
    loop {
        let next_img = lower[i..].find("<img").map(|p| (p + i, "</img"));
        let next_svgimg = lower[i..].find("<image").map(|p| (p + i, ""));
        let next = match (next_img, next_svgimg) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some((start, _)) = next else { break };
        let Some(gt) = lower[start..].find('>') else {
            break;
        };
        let end = start + gt + 1;
        out.push_str(&html[i..start]);
        out.push_str(&rewrite_tag(&html[start..end], res_prefix, dir));
        i = end;
    }
    out.push_str(&html[i..]);
    out
}

fn rewrite_tag(tag: &str, res_prefix: &str, dir: &str) -> String {
    let lower = tag.to_ascii_lowercase();
    let Some(pos) = lower.find("src=") else {
        // SVG 的 <image xlink:href>
        return match lower.find("href=") {
            Some(p) if lower.contains("<image") => replace_attr(tag, p, res_prefix, dir),
            _ => tag.to_string(),
        };
    };
    replace_attr(tag, pos, res_prefix, dir)
}

fn replace_attr(tag: &str, pos: usize, res_prefix: &str, dir: &str) -> String {
    let vstart = pos + tag[pos..].find('=').map(|i| i + 1).unwrap_or(1);
    let (quote, body_start) = match tag[vstart..].chars().next() {
        Some(q @ ('"' | '\'')) => (q, vstart + 1),
        _ => return tag.to_string(),
    };
    let Some(vend) = tag[body_start..].find(quote).map(|i| body_start + i) else {
        return tag.to_string();
    };
    let src = &tag[body_start..vend];
    if src.starts_with("http://")
        || src.starts_with("https://")
        || src.starts_with("data:")
        || src.starts_with(res_prefix)
        || src.starts_with('#')
    {
        return tag.to_string();
    }
    let joined = if src.starts_with('/') {
        src.trim_start_matches('/').to_string()
    } else if dir.is_empty() {
        src.to_string()
    } else {
        format!("{dir}/{src}")
    };
    let clean = normalize_rel(&decode_percent(&joined));
    let url = format!("{res_prefix}{}", encode_rel(&clean));
    let mut s = String::with_capacity(tag.len() + url.len());
    s.push_str(&tag[..vstart]);
    s.push(quote);
    s.push_str(&url);
    s.push(quote);
    s.push_str(&tag[vend + 1..]);
    s
}

/// `a/../b/c.png` → `b/c.png`。
fn normalize_rel(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return p.to_string();
                }
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn decode_percent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn exists(base: &Path, href: &str) -> bool {
    let rel = href.split('#').next().unwrap_or(href);
    if rel.is_empty() {
        return false;
    }
    base.join(decode_percent(rel)).is_file()
}

fn same_file(a: &str, b: &str) -> bool {
    a.split('#').next().unwrap_or(a) == b.split('#').next().unwrap_or(b)
}

fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    s.rsplit(':').next().unwrap_or(&s).to_ascii_lowercase()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 只有 `.opf` 走这套。
pub fn is_opf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("opf"))
        .unwrap_or(false)
}

/// 供导入时统一取格式。
pub fn format_of(path: &Path) -> BookFormat {
    if is_opf(path) {
        BookFormat::Opf
    } else {
        BookFormat::from_extension(path.extension().and_then(|e| e.to_str()).unwrap_or(""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bookshelf-opf-{tag}"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    const OPF: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>山门纪</dc:title>
    <dc:creator>某某</dc:creator>
    <dc:language>zh-CN</dc:language>
    <dc:identifier id="uid">urn:uuid:1234</dc:identifier>
    <dc:publisher>手作</dc:publisher>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="cover-img" href="img/cover.png" media-type="image/png"/>
    <item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>
    <item id="css" href="style.css" media-type="text/css"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="c1"/>
    <itemref idref="c2"/>
  </spine>
</package>"#;

    const NAV: &str = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
<nav epub:type="toc"><ol>
<li><a href="text/ch1.xhtml">第一章 山门</a></li>
<li><a href="text/ch2.xhtml">第二章 试剑</a></li>
</ol></nav></body></html>"#;

    fn build(tag: &str, with_ch2: bool, with_img: bool) -> PathBuf {
        let d = tmpdir(tag);
        fs::write(d.join("content.opf"), OPF).unwrap();
        fs::write(d.join("nav.xhtml"), NAV).unwrap();
        fs::write(d.join("style.css"), "p{}").unwrap();
        fs::create_dir_all(d.join("text")).unwrap();
        fs::create_dir_all(d.join("img")).unwrap();
        fs::write(
            d.join("text/ch1.xhtml"),
            r#"<html><head><title>第一章 山门</title></head><body>
<h1>第一章 山门</h1><p>雾气未散。</p>
<img src="../img/cover.png" alt="图"/>
<script>alert(1)</script><p onclick="x()">安全段落</p></body></html>"#,
        )
        .unwrap();
        if with_ch2 {
            fs::write(
                d.join("text/ch2.xhtml"),
                "<html><body><h1>第二章 试剑</h1><p>剑是三尺青锋。</p></body></html>",
            )
            .unwrap();
        }
        if with_img {
            fs::write(d.join("img/cover.png"), b"png").unwrap();
        }
        d.join("content.opf")
    }

    #[test]
    fn parses_metadata_manifest_spine() {
        let opf = build("parse", true, true);
        let pkg = parse(&opf).unwrap();
        assert_eq!(pkg.title.as_deref(), Some("山门纪"));
        assert_eq!(pkg.creator.as_deref(), Some("某某"));
        assert_eq!(pkg.language.as_deref(), Some("zh-CN"));
        assert_eq!(pkg.spine, ["text/ch1.xhtml", "text/ch2.xhtml"]);
        assert_eq!(pkg.nav_href.as_deref(), Some("nav.xhtml"));
        assert_eq!(pkg.cover_href.as_deref(), Some("img/cover.png"));
        assert_eq!(pkg.manifest.len(), 5);
    }

    #[test]
    fn renders_chapters_with_nav_titles_and_rewritten_images() {
        let opf = build("render", true, true);
        let doc = render(&opf, "bookshelf://localhost/res/k2/").unwrap();
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.chapters[0].title, "第一章 山门");
        assert_eq!(doc.chapters[1].title, "第二章 试剑");
        let h = &doc.chapters[0].html;
        assert!(
            h.contains("bookshelf://localhost/res/k2/img/cover.png"),
            "{h}"
        );
        assert!(!h.contains("alert(1)"), "{h}");
        assert!(!h.contains("onclick"), "{h}");
        assert!(doc.missing.is_empty(), "{:?}", doc.missing);
    }

    #[test]
    fn missing_chapter_is_marked_but_package_still_opens() {
        let opf = build("missing", false, false);
        let doc = render(&opf, "bookshelf://localhost/res/k3/").unwrap();
        assert_eq!(doc.chapters.len(), 2);
        assert!(!doc.chapters[0].missing);
        assert!(doc.chapters[1].missing);
        assert!(doc.chapters[1].html.contains("缺少正文文件"));
        assert!(doc.missing.iter().any(|m| m.contains("ch2")));
        assert!(doc.missing.iter().any(|m| m.contains("cover.png")));
        assert!(!doc.warnings.is_empty());
    }

    #[test]
    fn normalization_and_percent_decoding() {
        assert_eq!(normalize_rel("text/../img/a.png"), "img/a.png");
        assert_eq!(normalize_rel("../x.png"), "../x.png");
        assert_eq!(decode_percent("img/%E5%B0%81.png"), "img/封.png");
    }

    #[test]
    fn ncx_fallback_titles() {
        let ncx = r#"<ncx><navMap>
<navPoint id="n1"><navLabel><text>楔子</text></navLabel><content src="t/a.xhtml"/></navPoint>
</navMap></ncx>"#;
        let pts = ncx_points(ncx);
        assert_eq!(pts, vec![("t/a.xhtml".to_string(), "楔子".to_string())]);
    }
}

//! R4-06：把编辑过的元数据写回 EPUB 内部的 `content.opf`。
//!
//! 原则：
//! 1. 只改必要节点，其余字节原样保留（不能重排 OPF，否则阅读器可能不认）；
//! 2. 先写临时文件再替换，原文件留 `.bak`；
//! 3. ZIP 重打包时保留每个条目的压缩方式，`mimetype` 必须第一且不压缩；
//! 4. 封面：优先替换 OPF 里已有的 cover-image 条目，没有才新增 manifest 项。

use crate::db::BookPatch;
use anyhow::{anyhow, Context, Result};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WriteOutcome {
    pub opf_path: String,
    pub cover_embedded: bool,
    pub backup_path: String,
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn value_of(patch: &Option<String>) -> Option<String> {
    patch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// 找到 `<name ...>` 或 `<name>` 的起始位置（name 精确匹配，后面必须是空白或 `>`）。
fn find_open(xml: &str, name: &str) -> Option<usize> {
    let needle = format!("<{name}");
    let mut from = 0;
    while let Some(p) = xml[from..].find(&needle) {
        let abs = from + p;
        let after = xml[abs + needle.len()..].chars().next();
        if matches!(after, Some(c) if c.is_whitespace() || c == '>' || c == '/') {
            return Some(abs);
        }
        from = abs + needle.len();
    }
    None
}

fn element_end(xml: &str, open: usize, name: &str) -> Option<usize> {
    let close = format!("</{name}>");
    let start = xml[open..].find('>')? + open + 1;
    xml[start..].find(&close).map(|p| start + p + close.len())
}

/// 开标签的结束位置（`>` 之后）与是否自闭合（`<x/>`）。
fn open_tag_bounds(xml: &str, open: usize) -> Option<(usize, bool)> {
    let end = open + xml[open..].find('>')? + 1;
    let self_closing = xml[open..end].trim_end().ends_with("/>");
    Some((end, self_closing))
}

/// 把某个已定位元素的内容换成 `v`；自闭合（`<x/>`）也能处理。返回是否成功。
fn replace_element_value(xml: &mut String, open: usize, name: &str, v: &str) -> bool {
    let Some((open_end, self_closing)) = open_tag_bounds(xml, open) else {
        return false;
    };
    if self_closing {
        // `<dc:title id="x"/>` → `<dc:title id="x">v</dc:title>`，属性保留
        let head = xml[open..open_end]
            .trim_end_matches('>')
            .trim_end_matches('/')
            .trim_end()
            .to_string();
        let new = format!("{head}>{}</{name}>", escape_xml(v));
        xml.replace_range(open..open_end, &new);
        return true;
    }
    let close = format!("</{name}>");
    match element_end(xml, open, name) {
        Some(end) => {
            xml.replace_range(open_end..end - close.len(), &escape_xml(v));
            true
        }
        None => false,
    }
}

/// 删掉某个已定位元素（含自闭合形态）。返回是否成功。
fn remove_element(xml: &mut String, open: usize, name: &str) -> bool {
    let Some((open_end, self_closing)) = open_tag_bounds(xml, open) else {
        return false;
    };
    if self_closing {
        xml.replace_range(open..open_end, "");
        return true;
    }
    match element_end(xml, open, name) {
        Some(end) => {
            xml.replace_range(open..end, "");
            true
        }
        None => false,
    }
}

/// 有就替换文本，没有就插入；`None` 表示删除该元素。
fn set_element(xml: &mut String, name: &str, value: &Option<String>) {
    if let Some(open) = find_open(xml, name) {
        let done = match value {
            Some(v) => replace_element_value(xml, open, name, v),
            None => remove_element(xml, open, name),
        };
        if done {
            return;
        }
    }
    if let Some(v) = value {
        if let Some(meta_close) = xml.find("</metadata>") {
            let frag = format!("<{name}>{}</{name}>", escape_xml(v));
            xml.insert_str(meta_close, &frag);
        }
    }
}

/// 写 ISBN：只动「本来就是 ISBN」的那条 `dc:identifier`。
/// 没有就新增一条，绝不覆盖 `unique-identifier` 指向的书号/UUID。
fn set_identifier(xml: &mut String, value: &Option<String>) {
    let Some(v) = value.as_deref() else { return };
    let mut from = 0;
    let mut insert_at: Option<usize> = None;
    while let Some(p) = xml[from..].find("<dc:identifier") {
        let abs = from + p;
        let Some((open_end, _)) = open_tag_bounds(xml, abs) else {
            return;
        };
        let tag_lower = xml[abs..open_end].to_ascii_lowercase();
        if tag_lower.contains("isbn") && replace_element_value(xml, abs, "dc:identifier", v) {
            return;
        }
        insert_at = element_end(xml, abs, "dc:identifier").or(Some(open_end));
        from = open_end;
    }
    let at = insert_at
        .filter(|e| *e <= xml.len())
        .or_else(|| xml.find("</metadata>"));
    if let Some(at) = at {
        let frag = format!("<dc:identifier>{}</dc:identifier>", escape_xml(v));
        xml.insert_str(at, &frag);
    }
}

fn remove_meta(xml: &mut String, name: &str) {
    loop {
        let Some(p) = xml.find("<meta") else { return };
        let mut from = p;
        let mut found = false;
        while let Some(q) = xml[from..].find("<meta") {
            let abs = from + q;
            let end = match xml[abs..].find('>') {
                Some(e) => abs + e + 1,
                None => break,
            };
            let tag = &xml[abs..end];
            if tag.contains(&format!("name=\"{name}\"")) || tag.contains(&format!("name='{name}'"))
            {
                xml.replace_range(abs..end, "");
                found = true;
                break;
            }
            from = end;
        }
        if !found {
            return;
        }
    }
}

fn insert_meta(xml: &mut String, name: &str, content: &str) {
    if let Some(p) = xml.find("</metadata>") {
        let frag = format!(
            "<meta name=\"{}\" content=\"{}\"/>",
            escape_xml(name),
            escape_xml(content)
        );
        xml.insert_str(p, &frag);
    }
}

fn attr(tag: &str, key: &str) -> Option<String> {
    for q in ['"', '\''] {
        let needle = format!("{key}={q}");
        if let Some(p) = tag.find(&needle) {
            let rest = &tag[p + needle.len()..];
            if let Some(end) = rest.find(q) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

struct CoverRef {
    item_id: String,
    href: String,
}

/// 找 OPF 里的封面图条目：EPUB3 `properties="cover-image"`，或 EPUB2 `<meta name="cover" content="id">`。
fn find_cover(xml: &str) -> Option<CoverRef> {
    let meta_id = (|| {
        let mut from = 0;
        while let Some(q) = xml[from..].find("<meta") {
            let abs = from + q;
            let end = abs + xml[abs..].find('>')? + 1;
            let tag = &xml[abs..end];
            if tag.contains("name=\"cover\"") || tag.contains("name='cover'") {
                if let Some(id) = attr(tag, "content") {
                    return Some(id);
                }
            }
            from = end;
        }
        None
    })();

    let mut from = 0;
    while let Some(q) = xml[from..].find("<item") {
        let abs = from + q;
        let end = abs + xml[abs..].find('>')? + 1;
        let tag = &xml[abs..end];
        let is_cover = tag.contains("cover-image")
            || meta_id
                .as_deref()
                .map(|id| attr(tag, "id").as_deref() == Some(id))
                .unwrap_or(false);
        if is_cover {
            return Some(CoverRef {
                item_id: attr(tag, "id").unwrap_or_default(),
                href: attr(tag, "href").unwrap_or_default(),
            });
        }
        from = end;
    }
    None
}

fn normalize_join(opf_dir: &Path, href: &str) -> String {
    let p = opf_dir.join(href.replace('/', std::path::MAIN_SEPARATOR_STR));
    p.to_string_lossy().replace('\\', "/")
}

fn replace_cover_media_type(xml: &mut String, item_id: &str) {
    let mut from = 0;
    while let Some(q) = xml[from..].find("<item") {
        let abs = from + q;
        let end = match xml[abs..].find('>') {
            Some(e) => abs + e + 1,
            None => return,
        };
        let tag = xml[abs..end].to_string();
        if attr(&tag, "id").as_deref() == Some(item_id) {
            if tag.contains("media-type=\"image/png\"") || tag.contains("media-type=\"image/gif\"")
            {
                let new_tag = tag
                    .replace("image/png", "image/jpeg")
                    .replace("image/gif", "image/jpeg");
                xml.replace_range(abs..end, &new_tag);
            }
            return;
        }
        from = end;
    }
}

fn add_cover_item(xml: &mut String, href: &str) -> Result<()> {
    let id = "bookshelf-cover-image";
    if let Some(p) = xml.find("</manifest>") {
        let frag = format!(
            "<item id=\"{id}\" href=\"{}\" media-type=\"image/jpeg\" properties=\"cover-image\"/>",
            escape_xml(href)
        );
        xml.insert_str(p, &frag);
    } else {
        return Err(anyhow!("OPF 缺少 manifest"));
    }
    if !xml.contains("name=\"cover\"") && !xml.contains("name='cover'") {
        insert_meta(xml, "cover", id);
    }
    Ok(())
}

fn update_modified(xml: &mut String) {
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let Some(open) = find_open(xml, "dcterms:modified") else {
        return;
    };
    if let Some(end) = element_end(xml, open, "dcterms:modified") {
        let close = "</dcterms:modified>";
        let inner_start = xml[open..].find('>').map(|p| open + p + 1).unwrap_or(end);
        xml.replace_range(inner_start..end - close.len(), &now);
    }
}

/// 把补丁写进 OPF 文本。`cover_href` 是 OPF 相对路径，仅用于新增 manifest 项。
fn patch_opf(xml: &str, patch: &BookPatch, cover_href: Option<&str>) -> Result<String> {
    if !xml.contains("<metadata") {
        return Err(anyhow!("OPF 缺少 metadata"));
    }
    let mut out = xml.to_string();
    set_element(&mut out, "dc:title", &value_of(&patch.title));
    set_element(&mut out, "dc:creator", &value_of(&patch.author));
    set_element(&mut out, "dc:publisher", &value_of(&patch.publisher));
    set_element(&mut out, "dc:date", &value_of(&patch.publish_date));
    set_element(&mut out, "dc:language", &value_of(&patch.language));
    set_element(&mut out, "dc:description", &value_of(&patch.description));
    set_identifier(&mut out, &value_of(&patch.isbn));

    // 系列 / 卷：calibre 元数据兼容性最好
    remove_meta(&mut out, "calibre:series");
    remove_meta(&mut out, "calibre:series_index");
    if let Some(s) = value_of(&patch.series) {
        insert_meta(&mut out, "calibre:series", &s);
    }
    if let Some(v) = value_of(&patch.volume) {
        remove_meta(&mut out, "belongs-to-collection");
        remove_meta(&mut out, "group-position");
        insert_meta(&mut out, "calibre:series_index", &v);
    }
    update_modified(&mut out);

    if let Some(href) = cover_href {
        if find_cover(&out).is_none() {
            add_cover_item(&mut out, href)?;
        }
    }
    Ok(out)
}

fn write_zip(
    src: &Path,
    dst: &Path,
    opf_path: &str,
    new_opf: &[u8],
    cover_entry: Option<(&str, &[u8])>,
) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(src)?)?;
    let names: Vec<String> = (0..zip.len())
        .map(|i| zip.by_index(i).map(|f| f.name().to_string()))
        .collect::<std::result::Result<_, _>>()?;
    let mut out = zip::ZipWriter::new(File::create(dst)?);
    let mimetype = names
        .iter()
        .find(|n| n.eq_ignore_ascii_case("mimetype"))
        .cloned();

    // mimetype 必须第一，且不压缩
    if let Some(mt) = &mimetype {
        let mut f = zip.by_name(mt)?;
        out.start_file(
            mt,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )?;
        std::io::copy(&mut f, &mut out)?;
    }

    for (i, name) in names.iter().enumerate() {
        if mimetype.as_deref() == Some(name.as_str()) {
            continue;
        }
        let mut f = zip.by_index(i)?;
        if f.is_dir() {
            out.add_directory(name, SimpleFileOptions::default())?;
            continue;
        }
        let method = f.compression();
        let opts = SimpleFileOptions::default().compression_method(method);
        if name == opf_path {
            out.start_file(name, opts)?;
            out.write_all(new_opf)?;
            continue;
        }
        if let Some((cover_name, cover_bytes)) = cover_entry {
            if name == cover_name {
                out.start_file(
                    name,
                    SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )?;
                out.write_all(cover_bytes)?;
                continue;
            }
        }
        // B-09：以前是 `f.read_to_end(&mut buf)` 把整条读进内存再写 —— 一本 174 MB
        // 的画册写回时要占同等内存，恶意构造的大条目也绕过了 limits 的防护。
        // 改成流式复制：内存占用与条目大小无关。
        out.start_file(name, opts)?;
        std::io::copy(&mut f, &mut out)?;
    }
    // 原本没有封面、这次新增的条目不在 names 里，补写
    if let Some((cover_name, cover_bytes)) = cover_entry {
        if !names.iter().any(|n| n == cover_name) {
            out.start_file(
                cover_name,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )?;
            out.write_all(cover_bytes)?;
        }
    }
    out.finish()?;
    Ok(())
}

/// 写回 EPUB：覆盖元数据，可选嵌入新封面（JPEG 字节）。返回 OPF 路径等信息。
pub fn write_epub_metadata(
    path: &Path,
    patch: &BookPatch,
    cover: Option<&[u8]>,
) -> Result<WriteOutcome> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        != Some("epub".to_string())
    {
        return Err(anyhow!("只有 EPUB 支持写回内嵌元数据"));
    }
    let file = File::open(path).with_context(|| format!("打开失败: {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("不是合法 EPUB（ZIP 打不开）")?;
    let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for i in 0..zip.len() {
        if let Ok(f) = zip.by_index(i) {
            names.insert(f.name().to_ascii_lowercase(), f.name().to_string());
        }
    }
    let container = {
        let mut f = zip
            .by_name("META-INF/container.xml")
            .context("缺少 META-INF/container.xml")?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        s
    };
    let hint = crate::parser::epub::find_rootfile(&container)
        .ok_or_else(|| anyhow!("container.xml 找不到 rootfile"))?;
    let opf_path = names
        .get(&hint.to_ascii_lowercase())
        .cloned()
        .unwrap_or(hint);
    let opf_dir = PathBuf::from(&opf_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let mut opf = {
        let mut f = zip
            .by_name(&opf_path)
            .with_context(|| format!("找不到 OPF: {opf_path}"))?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        s
    };

    let mut cover_entry: Option<(String, Vec<u8>)> = None;
    if let Some(bytes) = cover {
        if let Some(c) = find_cover(&opf) {
            let entry = normalize_join(&opf_dir, &c.href);
            let real = names
                .get(&entry.to_ascii_lowercase())
                .cloned()
                .unwrap_or(entry);
            replace_cover_media_type(&mut opf, &c.item_id);
            cover_entry = Some((real, bytes.to_vec()));
        } else {
            let mut href = "images/bookshelf-cover.jpg".to_string();
            let mut entry = normalize_join(&opf_dir, &href);
            while names.contains_key(&entry.to_ascii_lowercase()) {
                href = format!(
                    "images/bookshelf-cover-{}.jpg",
                    chrono::Utc::now().timestamp()
                );
                entry = normalize_join(&opf_dir, &href);
            }
            add_cover_item(&mut opf, &href)?;
            names.insert(entry.to_ascii_lowercase(), entry.clone());
            cover_entry = Some((entry, bytes.to_vec()));
        }
    }

    let cover_ref = cover_entry.as_ref().map(|(name, _)| {
        let p = Path::new(name);
        p.strip_prefix(&opf_dir)
            .map(|x| x.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| name.replace('\\', "/"))
    });

    let tmp = path.with_extension(format!("bookshelf-tmp-{}", std::process::id()));
    {
        let cover_arg = cover_entry
            .as_ref()
            .map(|(n, b)| (n.as_str(), b.as_slice()));
        let new_opf = patch_opf(&opf, patch, cover_ref.as_deref())?;
        write_zip(path, &tmp, &opf_path, new_opf.as_bytes(), cover_arg)?;
    }

    // R8 B2：备份改成带时间戳、保留最近 3 份。以前固定叫 `xxx.epub.bak`，
    // 每次覆盖：改坏两次就没有「改坏之前」的那一版了，用户想退也退不回去。
    let backup = backup_path_for(path);
    let backup_display = backup.display().to_string();
    fs::rename(path, &backup).with_context(|| "备份原文件失败（可能被占用）")?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::rename(&backup, path);
        let _ = fs::remove_file(&tmp);
        return Err(anyhow!("替换原文件失败: {e}"));
    }
    prune_backups(path, KEEP_BACKUPS);

    Ok(WriteOutcome {
        opf_path,
        cover_embedded: cover_entry.is_some(),
        backup_path: backup_display,
    })
}

/// 同目录下保留几份 `.epub.bak-*`；再多就按时间从旧往新删。
const KEEP_BACKUPS: usize = 3;

/// `书名.epub` → `书名.epub.bak-20261205-143012`，同一秒写两次就补序号。
fn backup_path_for(path: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "book".into());
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut p = dir.join(format!("{name}.bak-{stamp}"));
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("{name}.bak-{stamp}-{n}"));
        n += 1;
    }
    p
}

/// 只删本文件自己的备份，别人的书一份不碰。
fn prune_backups(path: &Path, keep: usize) {
    let Some(name) = path.file_name().map(|s| s.to_string_lossy().to_string()) else {
        return;
    };
    let Some(dir) = path.parent() else { return };
    let Ok(rd) = fs::read_dir(dir) else { return };
    let prefix = format!("{name}.bak-");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let fname = ent.file_name().to_string_lossy().to_string();
        if !fname.starts_with(&prefix) {
            continue;
        }
        let stamp = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        found.push((stamp, ent.path()));
    }
    if found.len() <= keep {
        return;
    }
    found.sort_by_key(|(t, _)| *t);
    let extra = found.len() - keep;
    for (_, p) in found.into_iter().take(extra) {
        let _ = fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;
    use std::io::Write;

    fn build_epub(opf: &str, cover_entry: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut out));
            zw.start_file(
                "mimetype",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            zw.write_all(b"application/epub+zip").unwrap();
            zw.start_file("META-INF/container.xml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            )
            .unwrap();
            zw.start_file("OEBPS/content.opf", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(opf.as_bytes()).unwrap();
            zw.start_file("OEBPS/ch1.xhtml", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"<html><body>hi</body></html>").unwrap();
            if let Some(name) = cover_entry {
                zw.start_file(name, SimpleFileOptions::default()).unwrap();
                zw.write_all(b"oldpng").unwrap();
            }
            zw.finish().unwrap();
        }
        out
    }

    fn fake_jpeg() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(1200, 1800, image::Rgb([200, 40, 40]));
        let mut buf = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85)
            .write_image(img.as_raw(), 1200, 1800, image::ExtendedColorType::Rgb8)
            .unwrap();
        buf
    }

    const OPF: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>旧书名</dc:title>
    <dc:creator>旧作者</dc:creator>
    <dc:publisher>旧社</dc:publisher>
    <dc:language>zh</dc:language>
    <dc:identifier id="isbn">OLD-ISBN</dc:identifier>
    <dcterms:modified xmlns:dcterms="http://purl.org/dc/terms/">2020-01-01T00:00:00Z</dcterms:modified>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="ch1"/></spine>
</package>"#;

    const OPF_WITH_COVER: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>旧书名</dc:title>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="cover-img" href="images/cover.png" media-type="image/png"/>
  </manifest>
  <spine/>
</package>"#;

    fn patch() -> BookPatch {
        BookPatch {
            title: Some("新书名".into()),
            author: Some("新作者 & 注".into()),
            publisher: Some("新出版社".into()),
            publish_date: Some("2026".into()),
            language: Some("en".into()),
            description: Some("简介 <b>".into()),
            isbn: Some("9780000000000".into()),
            series: Some("新系列".into()),
            volume: Some("第2卷".into()),
            ..Default::default()
        }
    }

    #[test]
    fn deletes_element_when_value_is_none() {
        let mut xml = OPF.to_string();
        set_element(&mut xml, "dc:publisher", &None);
        assert!(!xml.contains("旧社"), "{}", xml);
        assert!(xml.contains("<dc:title>旧书名</dc:title>"));
        assert!(xml.contains("</metadata>"));
    }

    /// 自闭合的 `<dc:xxx/>`：以前 element_end 找不到闭合标签，会「另插一条」留个空壳
    #[test]
    fn fills_self_closing_element_instead_of_duplicating() {
        let mut xml =
            r#"<metadata xmlns:dc="x"><dc:title/><dc:language>zh</dc:language></metadata>"#
                .to_string();
        set_element(&mut xml, "dc:title", &Some("新书名".into()));
        assert_eq!(xml.matches("<dc:title").count(), 1, "{xml}");
        assert!(xml.contains("<dc:title>新书名</dc:title>"), "{xml}");
        assert!(!xml.contains("<dc:title/>"), "{xml}");
    }

    /// 自闭合 + 带属性：属性要保留
    #[test]
    fn fills_self_closing_element_and_keeps_attributes() {
        let mut xml = r#"<metadata><dc:creator id="creator01"/></metadata>"#.to_string();
        set_element(&mut xml, "dc:creator", &Some("张三".into()));
        assert!(
            xml.contains(r#"<dc:creator id="creator01">张三</dc:creator>"#),
            "{xml}"
        );
        assert_eq!(xml.matches("<dc:creator").count(), 1, "{xml}");
    }

    /// 删除自闭合元素：以前删不掉
    #[test]
    fn removes_self_closing_element() {
        let mut xml = r#"<metadata><dc:publisher/><dc:title>t</dc:title></metadata>"#.to_string();
        set_element(&mut xml, "dc:publisher", &None);
        assert!(!xml.contains("dc:publisher"), "{xml}");
        assert!(xml.contains("<dc:title>t</dc:title>"), "{xml}");
    }

    /// 写 ISBN 不能覆盖 unique-identifier（那是书自己的 UUID）
    #[test]
    fn identifier_write_keeps_unique_id() {
        let xml = r#"<package unique-identifier="BookId"><metadata>
  <dc:identifier id="BookId">urn:uuid:1234-5678</dc:identifier>
  <dc:title>t</dc:title>
</metadata></package>"#
            .replace('\n', "");
        let mut xml = xml.to_string();
        set_identifier(&mut xml, &Some("9780000000000".into()));
        assert!(xml.contains("urn:uuid:1234-5678"), "UUID 被覆盖了：{xml}");
        assert!(
            xml.contains("<dc:identifier>9780000000000</dc:identifier>"),
            "{xml}"
        );
        assert_eq!(xml.matches("<dc:identifier").count(), 2, "{xml}");
    }

    /// 已有 ISBN 那条就替换它，不再新增
    #[test]
    fn identifier_write_replaces_isbn_entry() {
        let mut xml = r#"<metadata>
  <dc:identifier id="BookId">urn:uuid:abc</dc:identifier>
  <dc:identifier id="isbn">OLD</dc:identifier>
</metadata>"#
            .replace('\n', "");
        set_identifier(&mut xml, &Some("9780000000001".into()));
        assert!(
            xml.contains(r#"<dc:identifier id="isbn">9780000000001</dc:identifier>"#),
            "{xml}"
        );
        assert!(xml.contains("urn:uuid:abc"), "{xml}");
        assert_eq!(xml.matches("<dc:identifier").count(), 2, "{xml}");
    }

    #[test]
    fn patches_dc_fields_and_keeps_zip_readable() {
        let dir = std::env::temp_dir().join(format!("bookshelf-opf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.epub");
        fs::write(&path, build_epub(OPF, None)).unwrap();

        let out = write_epub_metadata(&path, &patch(), None).unwrap();
        assert!(Path::new(&out.backup_path).is_file());

        let mut z = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(
            z.by_name("mimetype").unwrap().compression(),
            zip::CompressionMethod::Stored
        );
        assert!(z.by_name("META-INF/container.xml").is_ok());
        let mut opf = String::new();
        z.by_name(&out.opf_path)
            .unwrap()
            .read_to_string(&mut opf)
            .unwrap();
        assert!(opf.contains("<dc:title>新书名</dc:title>"));
        assert!(opf.contains("新作者 &amp; 注"));
        assert!(opf.contains("calibre:series"));
        assert!(opf.contains("2026"));

        // 用现有解析器回读，结果一致
        use crate::parser::EbookParser;
        let manifest = crate::parser::epub::EpubParser.parse(&path).unwrap();
        assert_eq!(manifest.metadata.title.as_deref(), Some("新书名"));
        assert_eq!(manifest.metadata.author_raw.as_deref(), Some("新作者 & 注"));
        assert_eq!(manifest.metadata.language.as_deref(), Some("en"));
        assert_eq!(manifest.metadata.publisher.as_deref(), Some("新出版社"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replaces_existing_cover_entry_with_jpeg() {
        let dir = std::env::temp_dir().join(format!("bookshelf-opf-cover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("b.epub");
        fs::write(
            &path,
            build_epub(OPF_WITH_COVER, Some("OEBPS/images/cover.png")),
        )
        .unwrap();
        let img = fake_jpeg();
        let out = write_epub_metadata(&path, &patch(), Some(&img)).unwrap();
        assert!(out.cover_embedded);
        let mut z = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut cover = Vec::new();
        z.by_name("OEBPS/images/cover.png")
            .unwrap()
            .read_to_end(&mut cover)
            .unwrap();
        assert!(cover.starts_with(&[0xFF, 0xD8]), "封面字节应换成 JPEG");
        let mut opf = String::new();
        z.by_name(&out.opf_path)
            .unwrap()
            .read_to_string(&mut opf)
            .unwrap();
        assert!(opf.contains("media-type=\"image/jpeg\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn adds_cover_when_none_exists() {
        let dir = std::env::temp_dir().join(format!("bookshelf-opf-add-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.epub");
        fs::write(&path, build_epub(OPF, None)).unwrap();
        let out = write_epub_metadata(&path, &patch(), Some(&fake_jpeg())).unwrap();
        assert!(out.cover_embedded);
        let mut z = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut opf = String::new();
        z.by_name(&out.opf_path)
            .unwrap()
            .read_to_string(&mut opf)
            .unwrap();
        assert!(opf.contains("bookshelf-cover-image"));
        assert!(z.by_name("OEBPS/images/bookshelf-cover.jpg").is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backups_are_timestamped_and_keep_last_three() {
        let dir = std::env::temp_dir().join(format!("bookshelf-opf-bak-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.epub");
        fs::write(&path, build_epub(OPF, None)).unwrap();

        // 连写 5 次：每次都要新备份（以前固定 .epub.bak 会相互覆盖）
        let mut first_backup: Option<String> = None;
        for i in 0..5 {
            let out = write_epub_metadata(&path, &patch(), None).unwrap();
            assert!(Path::new(&out.backup_path).is_file(), "{}", out.backup_path);
            assert!(
                Path::new(&out.backup_path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".epub.bak-"),
                "备份名要带时间戳: {}",
                out.backup_path
            );
            if i == 0 {
                first_backup = Some(out.backup_path.clone());
            } else if i == 1 {
                // 关键：第二次写入不许把第一次的备份覆盖掉
                let first = first_backup.as_deref().unwrap();
                assert!(
                    Path::new(first).is_file(),
                    "第二份备份不能顶掉第一份: {first}"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let baks: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("d.epub.bak-"))
            .collect();
        assert_eq!(baks.len(), KEEP_BACKUPS, "只保留最近 3 份: {baks:?}");
        assert!(path.is_file(), "原文件必须还在");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_touches_only_its_own_backups() {
        let dir = std::env::temp_dir().join(format!("bookshelf-opf-bak2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mine = dir.join("e.epub");
        fs::write(&mine, build_epub(OPF, None)).unwrap();
        // 别的书的备份，不能被顺手删掉
        let other = dir.join("f.epub.bak-20260101-000000");
        fs::write(&other, b"x").unwrap();
        for i in 0..6 {
            fs::write(dir.join(format!("e.epub.bak-20260101-00000{i}")), b"x").unwrap();
        }
        prune_backups(&mine, KEEP_BACKUPS);
        let left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".bak-"))
            .collect();
        assert!(other.is_file(), "别人的备份不许动");
        assert_eq!(left.len(), KEEP_BACKUPS + 1, "{left:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}

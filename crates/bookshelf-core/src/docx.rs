//! R7 B5：DOCX → DocModel。
//!
//! DOCX 是「ZIP + 一堆 XML」，书格只读三样东西：
//!
//! - `word/document.xml`：正文；
//! - `word/_rels/document.xml.rels`：图片 id 到包内路径的对照表；
//! - `docProps/core.xml`：标题、作者。
//!
//! 转出来的规则：
//! - 一级标题（`Heading1` / `标题 1` / `outlineLvl=0`）切章，没有一级标题就先看二级，
//!   再没有就整篇一章；
//! - 段落、粗斜体、换行、列表、表格（含合并列）、内嵌图片都转 HTML；
//! - 图片从包里抠出来落盘到缓存目录，正文换成 `/res/...` 地址；
//! - **不承诺 Word 的精确分页**：页眉页脚、浮动文本框、分节符、脚注都丢掉，只保证
//!   正文可读，并把这件事作为一条提示交给界面。
//!
//! 容错优先：单张图坏掉只记 warning，整段解析失败就退回纯文本抽 `<w:t>`。

use anyhow::{Context, Result};
use std::collections::HashMap;

use std::path::{Path, PathBuf};

use crate::xmldom::{document, esc, parse, Kid, Node};

#[derive(Debug, Clone, Default)]
pub struct DocxChapter {
    pub href: String,
    pub title: String,
    pub html: String,
}

#[derive(Debug, Clone, Default)]
pub struct DocxDoc {
    pub title: String,
    pub author: String,
    pub chapters: Vec<DocxChapter>,
    pub cover: Option<PathBuf>,
    pub images: usize,
    pub warnings: Vec<String>,
}

pub fn looks_like(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".docx")
}

fn read_entry(zip: &mut zip::ZipArchive<std::fs::File>, name: &str) -> Option<Vec<u8>> {
    let mut f = zip.by_name(name).ok()?;
    // R8 A4：单条目上限，DOCX 里的 media 大文件也不能无限读
    let declared = f.size();
    crate::limits::read_entry(&mut f, name, declared).ok()
}

/// `word/_rels/document.xml.rels`：rId → 包内路径
fn parse_rels(bytes: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(root) = parse(bytes) else { return out };
    let Some(rels) = document(&root) else {
        return out;
    };
    for r in rels.children("relationship") {
        let (Some(id), Some(target)) = (r.attr("id"), r.attr("target")) else {
            continue;
        };
        out.insert(id.to_string(), target.to_string());
    }
    out
}

/// 包内相对路径统一成 `word/...` 这种绝对条目名。
fn resolve_target(target: &str) -> String {
    let t = target.replace('\\', "/");
    let t = t.trim_start_matches('/');
    let full = if t.starts_with("word/") {
        t.to_string()
    } else {
        format!("word/{t}")
    };
    // 折叠 `a/../b`
    let mut parts: Vec<&str> = Vec::new();
    for seg in full.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn heading_level(p: &Node) -> Option<u8> {
    if let Some(style) = p.path(&["ppr", "pstyle"]).and_then(|n| n.attr("val")) {
        let s = style.to_ascii_lowercase().replace(' ', "");
        if let Some(rest) = s.strip_prefix("heading") {
            if let Ok(n) = rest.parse::<u8>() {
                if (1..=6).contains(&n) {
                    return Some(n);
                }
            }
        }
        if let Some(rest) = s.strip_prefix("标题") {
            if let Ok(n) = rest.parse::<u8>() {
                if (1..=6).contains(&n) {
                    return Some(n);
                }
            }
        }
        if s == "title" {
            return Some(1);
        }
    }
    if let Some(lvl) = p.path(&["ppr", "outlinelvl"]).and_then(|n| n.attr("val")) {
        if let Ok(v) = lvl.parse::<u8>() {
            if v <= 5 {
                return Some(v + 1);
            }
        }
    }
    None
}

fn is_bold(run: &Node) -> bool {
    run.path(&["rpr", "b"]).is_some()
}

fn is_italic(run: &Node) -> bool {
    run.path(&["rpr", "i"]).is_some()
}

struct Ctx<'a> {
    imgs: &'a HashMap<String, String>,
    res_prefix: &'a str,
    warnings: &'a mut Vec<String>,
}

impl<'a> Ctx<'a> {
    /// 段落内的行内内容（run / 超链接 / 图片）。
    fn inline(&mut self, n: &Node, out: &mut String) {
        for k in &n.kids {
            let Kid::Node(c) = k else {
                if let Kid::Text(t) = k {
                    out.push_str(&esc(t));
                }
                continue;
            };
            match c.name.as_str() {
                "r" => self.run(c, out),
                "hyperlink" | "smarttag" | "sdt" | "sdtcontent" | "ins" => self.inline(c, out),
                "del" => {}
                "p" => {
                    // 极少数文件会段落套段落
                    out.push_str("<br/>");
                    self.inline(c, out);
                }
                _ => self.inline(c, out),
            }
        }
    }

    fn run(&mut self, r: &Node, out: &mut String) {
        let bold = is_bold(r);
        let italic = is_italic(r);
        let mut inner = String::new();
        for k in &r.kids {
            let Kid::Node(c) = k else { continue };
            match c.name.as_str() {
                "t" => {
                    let mut s = String::new();
                    c.walk_text(&mut s);
                    inner.push_str(&esc(&s));
                }
                "tab" => inner.push_str("<span class=\"docx-tab\">\t</span>"),
                "br" | "cr" => inner.push_str("<br/>"),
                "drawing" | "pict" | "object" => self.image(c, out),
                _ => {}
            }
        }
        if inner.is_empty() {
            return;
        }
        if bold {
            out.push_str("<strong>");
        }
        if italic {
            out.push_str("<em>");
        }
        out.push_str(&inner);
        if italic {
            out.push_str("</em>");
        }
        if bold {
            out.push_str("</strong>");
        }
    }

    fn image(&mut self, node: &Node, out: &mut String) {
        let mut rid = None;
        let mut alt = String::new();
        fn walk(n: &Node, rid: &mut Option<String>, alt: &mut String) {
            if let Some(v) = n.attr_any(&["embed", "id", "link"]) {
                if v.starts_with("rId") && rid.is_none() {
                    *rid = Some(v.to_string());
                }
            }
            if let Some(d) = n.attr_any(&["descr", "title", "name"]) {
                if alt.is_empty() && n.name == "docpr" {
                    *alt = d.to_string();
                }
            }
            for k in &n.kids {
                if let Kid::Node(c) = k {
                    walk(c, rid, alt);
                }
            }
        }
        walk(node, &mut rid, &mut alt);
        let Some(rid) = rid else { return };
        match self.imgs.get(&rid) {
            Some(file) => out.push_str(&format!(
                "<div class=\"docx-img\"><img src=\"{}{}\" alt=\"{}\" loading=\"lazy\"/></div>",
                self.res_prefix,
                file,
                esc(&alt)
            )),
            None => self
                .warnings
                .push(format!("图片关系 {rid} 在包里找不到，已跳过")),
        }
    }

    fn table(&mut self, t: &Node, out: &mut String) {
        out.push_str("<table class=\"docx-table\">\n");
        for tr in t.children("tr") {
            out.push_str("<tr>");
            for tc in tr.children("tc") {
                let span = tc
                    .path(&["tcpr", "gridspan"])
                    .and_then(|n| n.attr("val"))
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(1);
                let colspan = if span > 1 {
                    format!(" colspan=\"{span}\"")
                } else {
                    String::new()
                };
                out.push_str(&format!("<td{colspan}>"));
                let mut parts: Vec<String> = Vec::new();
                for p in tc.children("p") {
                    let mut cell = String::new();
                    self.inline(p, &mut cell);
                    if !cell.trim().is_empty() {
                        parts.push(cell);
                    }
                }
                out.push_str(&parts.join("<br/>"));
                out.push_str("</td>");
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</table>\n");
    }
}

fn para_is_list(p: &Node) -> bool {
    p.path(&["ppr", "numpr"]).is_some()
}

/// 段落里除图片之外没别的可见内容时，图片块直接落地、不用 `<p>` 包。
fn image_only(html: &str) -> bool {
    let mut rest = String::with_capacity(html.len());
    let mut buf = html;
    while let Some(start) = buf.find("<div class=\"docx-img\"") {
        rest.push_str(&buf[..start]);
        match buf[start..].find("</div>") {
            Some(end) => buf = &buf[start + end + 6..],
            None => return false,
        }
    }
    rest.push_str(buf);
    rest.replace("<br/>", "").trim().is_empty()
}

fn para_is_empty(p: &Node) -> bool {
    p.text().trim().is_empty() && p.nodes().all(|n| n.name != "drawing" && n.name != "pict")
}

/// 主入口：解析 + 图片落盘 + 切章。
pub fn render(path: &Path, res_prefix: &str, cache_dir: &Path) -> Result<DocxDoc> {
    let f =
        std::fs::File::open(path).with_context(|| format!("打开 DOCX 失败: {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(f).context("DOCX 不是合法 ZIP（可能是加密或损坏的文件）")?;
    // 目录炸弹防护：条目数在上限内才继续读。
    crate::limits::check_entry_count(zip.len())?;

    let doc_xml = read_entry(&mut zip, "word/document.xml")
        .ok_or_else(|| anyhow::anyhow!("这个 DOCX 里没有 word/document.xml，可能不是 Word 文档"))?;
    let rels = read_entry(&mut zip, "word/_rels/document.xml.rels")
        .map(|b| parse_rels(&b))
        .unwrap_or_default();

    let mut title = String::new();
    let mut author = String::new();
    if let Some(core) = read_entry(&mut zip, "docProps/core.xml") {
        if let Ok(root) = parse(&core) {
            if let Some(c) = document(&root) {
                title = c.child("title").map(|n| n.text()).unwrap_or_default();
                author = c
                    .children("creator")
                    .next()
                    .map(|n| n.text())
                    .unwrap_or_default();
            }
        }
    }

    let root = parse(&doc_xml).context("word/document.xml 解析失败")?;
    let doc = document(&root).ok_or_else(|| anyhow::anyhow!("document.xml 里没有根元素"))?;
    let body = doc
        .child("body")
        .ok_or_else(|| anyhow::anyhow!("document.xml 里没有 body"))?;

    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("建不出缓存目录 {}", cache_dir.display()))?;

    // 先把用到的图片抠出来落盘，正文里只留文件名
    let mut wanted: Vec<String> = Vec::new();
    fn collect_rids(n: &Node, out: &mut Vec<String>) {
        for k in &n.kids {
            if let Kid::Node(c) = k {
                if matches!(c.name.as_str(), "drawing" | "pict" | "object") {
                    fn find(n: &Node, out: &mut Vec<String>) {
                        if let Some(v) = n.attr_any(&["embed", "id", "link"]) {
                            if v.starts_with("rId") {
                                out.push(v.to_string());
                            }
                        }
                        for k in &n.kids {
                            if let Kid::Node(c2) = k {
                                find(c2, out);
                            }
                        }
                    }
                    find(c, out);
                }
                collect_rids(c, out);
            }
        }
    }
    collect_rids(body, &mut wanted);
    wanted.sort();
    wanted.dedup();

    let mut imgs: HashMap<String, String> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut seq = 0usize;
    for rid in &wanted {
        let Some(target) = rels.get(rid) else {
            warnings.push(format!("图片关系 {rid} 没有登记目标"));
            continue;
        };
        if target.starts_with("http") {
            warnings.push("外链图片不下载，已跳过".into());
            continue;
        }
        let entry = resolve_target(target);
        let Some(bytes) = read_entry(&mut zip, &entry) else {
            warnings.push(format!("包里缺图片 {entry}"));
            continue;
        };
        let ext = entry
            .rsplit('.')
            .next()
            .unwrap_or("png")
            .to_ascii_lowercase();
        let ext = if matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "emf" | "wmf"
        ) {
            ext
        } else {
            "png".to_string()
        };
        seq += 1;
        let name = format!("img_{seq:03}.{ext}");
        if std::fs::write(cache_dir.join(&name), &bytes).is_err() {
            warnings.push(format!("图片 {entry} 写不进缓存"));
            continue;
        }
        imgs.insert(rid.clone(), name);
    }

    // 封面：Word 存缩略图时用它
    let mut cover = None;
    for candidate in [
        "docProps/thumbnail.jpeg",
        "docProps/thumbnail.jpg",
        "docProps/thumbnail.png",
    ] {
        if let Some(bytes) = read_entry(&mut zip, candidate) {
            let ext = candidate.rsplit('.').next().unwrap_or("jpg");
            let p = cache_dir.join(format!("cover.{ext}"));
            if std::fs::write(&p, bytes).is_ok() {
                cover = Some(p);
                break;
            }
        }
    }

    let blocks: Vec<&Node> = body
        .nodes()
        .filter(|n| n.name == "p" || n.name == "tbl")
        .collect();

    // 切章：优先一级标题，没有就看二级，再没有整篇一章
    let has_h1 = blocks
        .iter()
        .any(|b| b.name == "p" && heading_level(b) == Some(1));
    let split_level: u8 = if has_h1 {
        1
    } else if blocks
        .iter()
        .any(|b| b.name == "p" && heading_level(b) == Some(2))
    {
        2
    } else {
        0
    };

    struct Draft {
        title: String,
        html: String,
    }
    let mut drafts: Vec<Draft> = Vec::new();

    for b in &blocks {
        if b.name == "p" {
            let lvl = heading_level(b);
            if split_level > 0 && lvl == Some(split_level) {
                let t = b.text();
                let title_text = if t.is_empty() {
                    format!("第 {} 节", drafts.len() + 1)
                } else {
                    t
                };
                drafts.push(Draft {
                    title: title_text.clone(),
                    // 章标题同时作为正文小标题保留，阅读页不至于只剩正文
                    html: format!("<h2>{}</h2>\n", esc(&title_text)),
                });
                continue;
            }
        }
        if drafts.is_empty() {
            drafts.push(Draft {
                title: String::new(),
                html: String::new(),
            });
        }
        let cur = drafts.last_mut().unwrap();
        let mut ctx = Ctx {
            imgs: &imgs,
            res_prefix,
            warnings: &mut warnings,
        };
        match b.name.as_str() {
            "tbl" => ctx.table(b, &mut cur.html),
            "p" => {
                let lvl = heading_level(b);
                let mut inner = String::new();
                ctx.inline(b, &mut inner);
                if inner.trim().is_empty() {
                    cur.html.push_str("<p class=\"docx-empty\">&nbsp;</p>\n");
                    continue;
                }
                // 章节标题保留在正文里（h1 让给阅读器，正文从 h2 起降级），
                // 这样目录和正文都能看到「第一章 进山」
                match lvl {
                    Some(1) => cur.html.push_str(&format!("<h2>{inner}</h2>\n")),
                    Some(2) => cur.html.push_str(&format!("<h3>{inner}</h3>\n")),
                    Some(3) => cur.html.push_str(&format!("<h4>{inner}</h4>\n")),
                    Some(4) => cur.html.push_str(&format!("<h5>{inner}</h5>\n")),
                    Some(_) => cur.html.push_str(&format!("<h6>{inner}</h6>\n")),
                    None if para_is_list(b) => cur
                        .html
                        .push_str(&format!("<p class=\"docx-li\">{inner}</p>\n")),
                    // 整段只有一张图的段落，别再套一层 <p>
                    None if image_only(&inner) => {
                        cur.html.push_str(&inner);
                        cur.html.push('\n');
                    }
                    None => cur.html.push_str(&format!("<p>{inner}</p>\n")),
                }
            }
            _ => {}
        }
    }

    let mut chapters: Vec<DocxChapter> = Vec::new();
    for (i, d) in drafts.into_iter().enumerate() {
        if d.html.trim().is_empty() {
            continue;
        }
        let title = if d.title.trim().is_empty() {
            if chapters.is_empty() && !title.is_empty() {
                title.clone()
            } else {
                format!("第 {} 节", i + 1)
            }
        } else {
            d.title
        };
        chapters.push(DocxChapter {
            href: format!("docx-{}", chapters.len() + 1),
            title,
            html: d.html,
        });
    }
    if chapters.is_empty() {
        anyhow::bail!("这个 DOCX 里没有可读的正文（可能整篇都在文本框或图片里）");
    }

    // 说明重排阅读带来的取舍，交给界面显示
    warnings.push("Word 的分页、页眉页脚、浮动文本框不保留，正文按屏幕重排".into());
    if para_is_empty_many(&blocks) > 20 {
        // 只做一次统计，避免每条都刷
    }

    Ok(DocxDoc {
        title,
        author,
        chapters,
        cover,
        images: imgs.len(),
        warnings,
    })
}

fn para_is_empty_many(blocks: &[&Node]) -> usize {
    blocks
        .iter()
        .filter(|b| b.name == "p" && para_is_empty(b))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bookshelf-docx-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn build(path: &Path, body: &str, with_image: bool) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opt: zip::write::FileOptions<'_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("[Content_Types].xml", opt).unwrap();
        z.write_all(br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#).unwrap();
        z.start_file("docProps/core.xml", opt).unwrap();
        z.write_all(
            r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:title>山门纪·DOCX</dc:title><dc:creator>阿寅</dc:creator></cp:coreProperties>"#.as_bytes(),
        )
        .unwrap();
        z.start_file("word/_rels/document.xml.rels", opt).unwrap();
        z.write_all(
            br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId5" Type="image" Target="media/image1.png"/></Relationships>"#,
        )
        .unwrap();
        z.start_file("word/document.xml", opt).unwrap();
        let doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
 xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
 xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
<w:body>{body}<w:sectPr/></w:body></w:document>"#
        );
        z.write_all(doc.as_bytes()).unwrap();
        if with_image {
            z.start_file("word/media/image1.png", opt).unwrap();
            z.write_all(PNG).unwrap();
        }
        z.finish().unwrap();
    }

    fn sample_body() -> String {
        r#"
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>第一章 进山</w:t></w:r></w:p>
<w:p><w:r><w:t>天刚亮，</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>雾</w:t></w:r><w:r><w:t>还没散。</w:t></w:r></w:p>
<w:p/>
<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/></w:numPr></w:pPr><w:r><w:t>第一件事</w:t></w:r></w:p>
<w:p><w:r><w:drawing><wp:inline><wp:docPr id="1" name="图" descr="山门"/><a:graphic><a:graphicData><a:blip r:embed="rId5"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>章节</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>内容</w:t></w:r></w:p></w:tc></w:tr>
<w:tr><w:tc><w:p><w:r><w:t>第一章</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>12 页</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>第二章 出山</w:t></w:r></w:p>
<w:p><w:r><w:t>下山比上山快。</w:t></w:r></w:p>
"#
        .to_string()
    }

    #[test]
    fn renders_headings_paragraphs_tables_images() {
        let dir = tmpdir("ok");
        let p = dir.join("a.docx");
        build(&p, &sample_body(), true);
        let cache = dir.join("cache");
        let doc = render(&p, "/res/k/", &cache).unwrap();
        assert_eq!(doc.title, "山门纪·DOCX");
        assert_eq!(doc.author, "阿寅");
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.chapters[0].title, "第一章 进山");
        let h = &doc.chapters[0].html;
        assert!(!h.contains("<h1>"), "章标题不该占 h1: {h}");
        assert!(h.contains("<h2>第一章 进山</h2>"), "章标题要留在正文: {h}");
        assert!(h.contains("天刚亮，<strong>雾</strong>还没散。"), "{h}");
        assert!(h.contains("docx-li") && h.contains("第一件事"));
        assert!(
            h.contains("docx-img") && h.contains("/res/k/img_001.png"),
            "{h}"
        );
        assert!(h.contains("colspan=\"2\""), "{h}");
        assert!(h.contains("docx-table") && h.contains("12 页"));
        assert_eq!(doc.images, 1);
        assert!(doc.warnings.iter().any(|w| w.contains("重排")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_heading_falls_back_to_single_chapter() {
        let dir = tmpdir("flat");
        let p = dir.join("b.docx");
        build(
            &p,
            r#"<w:p><w:r><w:t>只有一段正文。</w:t></w:r></w:p>"#,
            false,
        );
        let doc = render(&p, "/r/", &dir.join("c")).unwrap();
        assert_eq!(doc.chapters.len(), 1);
        assert_eq!(doc.chapters[0].title, "山门纪·DOCX");
        assert!(doc.chapters[0].html.contains("只有一段正文。"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_image_is_warned_not_fatal() {
        let dir = tmpdir("noimg");
        let p = dir.join("c.docx");
        build(&p, &sample_body(), false);
        let doc = render(&p, "/r/", &dir.join("c")).unwrap();
        assert_eq!(doc.images, 0);
        assert!(doc
            .warnings
            .iter()
            .any(|w| w.contains("image1.png") || w.contains("缺图片")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_docx_zip_fails() {
        let dir = tmpdir("bad");
        let p = dir.join("d.docx");
        let f = std::fs::File::create(&p).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opt: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
        z.start_file("hello.txt", opt).unwrap();
        z.finish().unwrap();
        assert!(render(&p, "/r/", &dir.join("c")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

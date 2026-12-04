//! R7 B5：FB2 / FB2.ZIP → DocModel。
//!
//! FictionBook 2 是单个 XML：`<description>` 放元数据，`<body>` 里是一堆
//! `<section>`，图片直接 base64 塞在 `<binary>` 里。书格的做法：
//!
//! - 顶层 `<section>` 各自成一章，嵌套子节在章内降级成小标题；
//! - 段落、副标题、诗歌（stanza/v）、引文（epigraph/cite）、表格、图片都转成
//!   HTML，交给现有的重排阅读器；
//! - `<binary>` 里的 base64 图片**落盘**到缓存目录，正文里换成
//!   `/res/...` 地址，和 EPUB 的图片走同一条路；
//! - 封面单独指出来，入库时写进 `cover_path`，书库卡片就能出图。
//!
//! 容错优先：解析不出章节就当一整章，图片坏了只记一条 warning，绝不整本失败。

use anyhow::{Context, Result};
use base64::Engine;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::textdoc;

/// FB2 正文上限，防超长 XML 把内存吃穿。
const MAX_XML: u64 = 48 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Fb2Chapter {
    pub href: String,
    pub title: String,
    pub html: String,
}

#[derive(Debug, Clone, Default)]
pub struct Fb2Doc {
    pub title: String,
    pub author: String,
    pub description: String,
    pub chapters: Vec<Fb2Chapter>,
    /// 封面图片在缓存目录里的绝对路径（ok 时才有）
    pub cover: Option<PathBuf>,
    pub images: usize,
    pub warnings: Vec<String>,
}

fn local(name: &[u8]) -> String {
    let full = String::from_utf8_lossy(name);
    full.rsplit(':').next().unwrap_or(&full).to_ascii_lowercase()
}

#[derive(Debug, Default, Clone)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    kids: Vec<Kid>,
}

#[derive(Debug, Clone)]
enum Kid {
    Node(Box<Node>),
    Text(String),
}

impl Node {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn child(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find_map(|k| match k {
            Kid::Node(n) if n.name == name => Some(n.as_ref()),
            _ => None,
        })
    }

    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.kids.iter().filter_map(move |k| match k {
            Kid::Node(n) if n.name == name => Some(n.as_ref()),
            _ => None,
        })
    }

    /// 全部纯文本（去掉多余空白）。
    fn text(&self) -> String {
        let mut s = String::new();
        self.walk_text(&mut s);
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn walk_text(&self, out: &mut String) {
        for k in &self.kids {
            match k {
                Kid::Text(t) => out.push_str(t),
                Kid::Node(n) => n.walk_text(out),
            }
        }
    }
}

/// 把 XML 拉成节点树。属性名统一小写去前缀（`l:href` → `href`）。
fn parse_xml(bytes: &[u8]) -> Result<Node> {
    let (text, _enc, _lossy) = textdoc::decode_bytes(bytes);
    let mut reader = Reader::from_str(&text);
    reader.config_mut().trim_text(false);

    let mut root = Node::default();
    root.name = "#root".into();
    let mut stack: Vec<Node> = Vec::new();
    let mut seen_root = false;

    fn node_of(e: &quick_xml::events::BytesStart<'_>) -> Node {
        Node {
            name: local(e.name().as_ref()),
            attrs: e
                .attributes()
                .flatten()
                .map(|a| {
                    (
                        local(a.key.as_ref()),
                        String::from_utf8_lossy(&a.value).to_string(),
                    )
                })
                .collect(),
            kids: Vec::new(),
        }
    }

    fn close(stack: &mut Vec<Node>, root: &mut Node) {
        if let Some(node) = stack.pop() {
            match stack.last_mut() {
                Some(parent) => parent.kids.push(Kid::Node(Box::new(node))),
                None => root.kids.push(Kid::Node(Box::new(node))),
            }
        }
    }

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                stack.push(node_of(&e));
                seen_root = true;
            }
            Ok(Event::Empty(e)) => {
                let node = node_of(&e);
                stack.push(node);
                close(&mut stack, &mut root);
                seen_root = true;
            }
            Ok(Event::End(_)) => close(&mut stack, &mut root),
            Ok(Event::Text(t)) => {
                if let Some(parent) = stack.last_mut() {
                    let s = t.unescape().map(|c| c.to_string()).unwrap_or_default();
                    if !s.trim().is_empty() {
                        parent.kids.push(Kid::Text(s));
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if let Some(parent) = stack.last_mut() {
                    let s = String::from_utf8_lossy(&t).to_string();
                    if !s.trim().is_empty() {
                        parent.kids.push(Kid::Text(s));
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("FB2 XML 解析在第 {} 字节出错: {e}", reader.buffer_position())),
            _ => {}
        }
    }
    if !seen_root {
        return Err(anyhow::anyhow!("这个文件里没有 XML 内容"));
    }
    Ok(root)
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn ext_of_type(ct: &str) -> &'static str {
    let ct = ct.to_ascii_lowercase();
    if ct.contains("jpeg") || ct.contains("jpg") {
        "jpg"
    } else if ct.contains("png") {
        "png"
    } else if ct.contains("webp") {
        "webp"
    } else if ct.contains("gif") {
        "gif"
    } else if ct.contains("svg") {
        "svg"
    } else {
        "jpg"
    }
}

/// 读 FB2（含 `.fb2.zip`），返回 XML 字节与来源说明。
pub fn load_bytes(path: &Path) -> Result<(Vec<u8>, String)> {
    let lower = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let is_zip = lower.ends_with(".fb2.zip") || lower.ends_with(".zip");
    if !is_zip {
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if len > MAX_XML {
            anyhow::bail!("这个 FB2 有 {:.1} MB，超过 {} MB 上限", len as f64 / 1048576.0, MAX_XML / 1048576);
        }
        let bytes = std::fs::read(path).with_context(|| format!("读不了 {}", path.display()))?;
        return Ok((bytes, lower));
    }
    let f = std::fs::File::open(path).with_context(|| format!("打开压缩包失败: {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(f).context("FB2.ZIP 不是合法 ZIP")?;
    let mut pick: Option<(String, u64)> = None;
    for i in 0..zip.len() {
        let e = match zip.by_index_raw(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let name = e.name().to_string();
        let nl = name.to_ascii_lowercase();
        if nl.ends_with(".fb2") {
            let is_root = !name.contains('/');
            if pick.is_none() || is_root {
                pick = Some((name, e.size()));
            }
        }
    }
    let Some((name, size)) = pick else {
        anyhow::bail!("这个压缩包里没有 .fb2 文件");
    };
    if size > MAX_XML {
        anyhow::bail!("解出来的 FB2 有 {:.1} MB，超过上限", size as f64 / 1048576.0);
    }
    let mut entry = zip.by_name(&name)?;
    let mut buf = Vec::with_capacity(size as usize);
    std::io::Read::read_to_end(&mut entry, &mut buf)?;
    Ok((buf, name))
}

/// 解析出标题、作者、简介、封面引用 id、正文 body 树。
struct Parsed {
    title: String,
    author: String,
    description: String,
    cover_id: Option<String>,
    bodies: Vec<Node>,
    binaries: HashMap<String, (String, String)>,
}

fn collect_binaries(root: &Node, out: &mut HashMap<String, (String, String)>) {
    for b in root.children("binary") {
        let Some(id) = b.attr("id") else { continue };
        let ct = b.attr("content-type").unwrap_or("image/jpeg").to_string();
        let mut text = String::new();
        b.walk_text(&mut text);
        let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        if !cleaned.is_empty() {
            out.insert(id.to_string(), (ct, cleaned));
        }
    }
}

fn parse_doc(root: &Node, warnings: &mut Vec<String>) -> Parsed {
    let desc = root.child("fictionbook").and_then(|fb| fb.child("description"));
    let title_info = desc.and_then(|d| d.child("title-info"));

    let title = title_info
        .and_then(|t| t.child("book-title"))
        .map(|n| n.text())
        .unwrap_or_default();

    let author = title_info
        .map(|t| {
            t.children("author")
                .map(|a| {
                    let mut parts = Vec::new();
                    for key in ["first-name", "middle-name", "last-name", "nickname"] {
                        if let Some(v) = a.child(key).map(|n| n.text()).filter(|s| !s.is_empty()) {
                            parts.push(v);
                        }
                    }
                    parts.join(" ")
                })
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("、")
        })
        .unwrap_or_default();

    let description = title_info
        .and_then(|t| t.child("annotation"))
        .map(|n| n.text())
        .unwrap_or_default();

    let cover_id = title_info
        .and_then(|t| t.child("coverpage"))
        .and_then(|c| c.child("image"))
        .and_then(|i| i.attr("href"))
        .map(|h| h.trim_start_matches('#').to_string());

    let mut bodies = Vec::new();
    if let Some(fb) = root.child("fictionbook") {
        for b in fb.children("body") {
            match b.attr("name") {
                Some("notes") => {
                    warnings.push("注释正文（body name=notes）暂未接入，先只读主文".into());
                }
                _ => bodies.push(b.clone()),
            }
        }
    }
    if bodies.is_empty() {
        warnings.push("这个 FB2 没有 body，可能只有元数据".into());
    }

    let mut binaries = HashMap::new();
    if let Some(fb) = root.child("fictionbook") {
        collect_binaries(fb, &mut binaries);
    } else {
        // 没有 <FictionBook> 包装的野文件也别放弃
        collect_binaries(root, &mut binaries);
    }

    Parsed {
        title,
        author,
        description,
        cover_id,
        bodies,
        binaries,
    }
}

/// 树里所有 `<image href="#id">` 的 id。
fn collect_image_ids(node: &Node, out: &mut Vec<String>) {
    for k in &node.kids {
        if let Kid::Node(n) = k {
            if n.name == "image" {
                if let Some(h) = n.attr("href") {
                    let id = h.trim_start_matches('#').to_string();
                    if !id.is_empty() {
                        out.push(id);
                    }
                }
            }
            collect_image_ids(n, out);
        }
    }
}

struct Render<'a> {
    imgs: &'a HashMap<String, String>, // binary id → 文件名
    res_prefix: &'a str,
    warnings: &'a mut Vec<String>,
}

impl<'a> Render<'a> {
    fn node(&mut self, n: &Node, out: &mut String, depth: usize) {
        match n.name.as_str() {
            "section" => {
                // 章内的子节：标题降成小标题，内容接着排
                if let Some(t) = n.child("title") {
                    let txt = t.text();
                    if !txt.is_empty() {
                        let tag = if depth <= 1 { "h3" } else { "h4" };
                        out.push_str(&format!("<{tag} class=\"sub\">{}</{tag}>\n", esc(&txt)));
                    }
                }
                for k in &n.kids {
                    if let Kid::Node(c) = k {
                        if c.name == "title" {
                            continue;
                        }
                        self.node(c, out, depth + 1);
                    } else if let Kid::Text(t) = k {
                        let s = t.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !s.is_empty() {
                            out.push_str(&format!("<p>{}</p>\n", esc(&s)));
                        }
                    }
                }
            }
            "title" => {}
            "p" => {
                out.push_str("<p>");
                self.inline(n, out);
                out.push_str("</p>\n");
            }
            "subtitle" => {
                out.push_str("<p class=\"fb2-sub\">");
                self.inline(n, out);
                out.push_str("</p>\n");
            }
            "empty-line" => out.push_str("<p class=\"fb2-empty\">&nbsp;</p>\n"),
            "poem" => {
                out.push_str("<div class=\"fb2-poem\">\n");
                if let Some(t) = n.child("title") {
                    out.push_str(&format!("<p class=\"fb2-poem-t\">{}</p>\n", esc(&t.text())));
                }
                for k in &n.kids {
                    if let Kid::Node(c) = k {
                        if c.name == "title" {
                            continue;
                        }
                        self.node(c, out, depth + 1);
                    }
                }
                out.push_str("</div>\n");
            }
            "stanza" => {
                out.push_str("<div class=\"fb2-stanza\">\n");
                for v in n.children("v") {
                    out.push_str("<p class=\"fb2-v\">");
                    self.inline(v, out);
                    out.push_str("</p>\n");
                }
                for k in &n.kids {
                    if let Kid::Node(c) = k {
                        if c.name == "v" || c.name == "title" {
                            continue;
                        }
                        self.node(c, out, depth + 1);
                    }
                }
                out.push_str("</div>\n");
            }
            "v" => {
                out.push_str("<p class=\"fb2-v\">");
                self.inline(n, out);
                out.push_str("</p>\n");
            }
            "epigraph" => {
                out.push_str("<blockquote class=\"fb2-epi\">\n");
                for k in &n.kids {
                    if let Kid::Node(c) = k {
                        self.node(c, out, depth + 1);
                    }
                }
                out.push_str("</blockquote>\n");
            }
            "cite" => {
                out.push_str("<blockquote class=\"fb2-cite\">\n");
                for k in &n.kids {
                    if let Kid::Node(c) = k {
                        self.node(c, out, depth + 1);
                    }
                }
                out.push_str("</blockquote>\n");
            }
            "text-author" => {
                out.push_str("<p class=\"fb2-ta\">");
                self.inline(n, out);
                out.push_str("</p>\n");
            }
            "image" => match n.attr("href").map(|h| h.trim_start_matches('#')) {
                Some(id) => match self.imgs.get(id) {
                    Some(file) => out.push_str(&format!(
                        "<div class=\"fb2-img\"><img src=\"{}{}\" alt=\"\" loading=\"lazy\"/></div>\n",
                        self.res_prefix, file
                    )),
                    None => {
                        self.warnings.push(format!("图片 {id} 在 <binary> 里找不到，已跳过"));
                    }
                },
                None => {}
            },
            "table" => {
                out.push_str("<table class=\"fb2-table\">\n");
                for tr in n.children("tr") {
                    out.push_str("<tr>");
                    for cell in tr.kids.iter().filter_map(|k| match k {
                        Kid::Node(c) if c.name == "td" || c.name == "th" => Some(c.as_ref()),
                        _ => None,
                    }) {
                        let tag = if cell.name == "th" { "th" } else { "td" };
                        out.push_str(&format!("<{tag}>"));
                        self.inline(cell, out);
                        out.push_str(&format!("</{tag}>"));
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</table>\n");
            }
            "annotation" => {
                out.push_str("<div class=\"fb2-note\">\n");
                for k in &n.kids {
                    if let Kid::Node(c) = k {
                        self.node(c, out, depth + 1);
                    }
                }
                out.push_str("</div>\n");
            }
            _ => {
                for k in &n.kids {
                    match k {
                        Kid::Node(c) => self.node(c, out, depth + 1),
                        Kid::Text(t) => {
                            let s = t.split_whitespace().collect::<Vec<_>>().join(" ");
                            if !s.is_empty() {
                                out.push_str(&format!("<p>{}</p>\n", esc(&s)));
                            }
                        }
                    }
                }
            }
        }
    }

    /// 行内：文本 + 强调 + 链接 + 脚注 + 内嵌图片。
    fn inline(&mut self, n: &Node, out: &mut String) {
        for k in &n.kids {
            match k {
                Kid::Text(t) => {
                    // 只压连续空白，不自己加空格：中文排版里元素之间不该凭空多出空格
                    let s: String = t
                        .split(|c: char| c.is_whitespace())
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !s.is_empty() {
                        if out.ends_with(|c: char| c.is_alphanumeric()) && t.starts_with(char::is_whitespace) {
                            out.push(' ');
                        }
                        out.push_str(&esc(&s));
                    }
                }
                Kid::Node(c) => match c.name.as_str() {
                    "strong" => {
                        out.push_str("<strong>");
                        self.inline(c, out);
                        out.push_str("</strong>");
                    }
                    "emphasis" => {
                        out.push_str("<em>");
                        self.inline(c, out);
                        out.push_str("</em>");
                    }
                    "strikethrough" => {
                        out.push_str("<s>");
                        self.inline(c, out);
                        out.push_str("</s>");
                    }
                    "sub" => {
                        out.push_str("<sub>");
                        self.inline(c, out);
                        out.push_str("</sub>");
                    }
                    "sup" => {
                        out.push_str("<sup>");
                        self.inline(c, out);
                        out.push_str("</sup>");
                    }
                    "code" => {
                        out.push_str("<code>");
                        self.inline(c, out);
                        out.push_str("</code>");
                    }
                    "style" => self.inline(c, out),
                    "a" => {
                        let href = c.attr("href").unwrap_or("");
                        let body = c.text();
                        if href.starts_with("http") {
                            out.push_str(&format!(
                                "<a href=\"{}\" target=\"_blank\" rel=\"noreferrer\">{}</a>",
                                esc(href),
                                esc(&body)
                            ));
                        } else {
                            out.push_str(&format!("<sup class=\"fb2-fn\">{}</sup>", esc(&body)));
                        }
                    }
                    "image" => {
                        if let Some(id) = c.attr("href").map(|h| h.trim_start_matches('#')) {
                            if let Some(file) = self.imgs.get(id) {
                                out.push_str(&format!(
                                    "<img class=\"fb2-inline\" src=\"{}{}\" alt=\"\"/>",
                                    self.res_prefix, file
                                ));
                            }
                        }
                    }
                    "p" => {
                        // 段落里嵌段落（少见），拆行
                        out.push_str("<br/>");
                        self.inline(c, out);
                    }
                    _ => self.inline(c, out),
                },
            }
        }
    }
}

/// 主入口：解析 + 图片落盘 + 生成章节 HTML。
pub fn render(path: &Path, res_prefix: &str, cache_dir: &Path) -> Result<Fb2Doc> {
    let (bytes, _from) = load_bytes(path)?;
    let root = parse_xml(&bytes)?;
    let mut warnings = Vec::new();
    let parsed = parse_doc(&root, &mut warnings);

    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("建不出缓存目录 {}", cache_dir.display()))?;

    // 1. 找出正文里用到的图片 + 封面，逐个落盘
    let mut ids: Vec<String> = Vec::new();
    for body in &parsed.bodies {
        collect_image_ids(body, &mut ids);
    }
    ids.sort();
    ids.dedup();
    let mut imgs: HashMap<String, String> = HashMap::new();
    let mut seq = 0usize;
    for id in &ids {
        let Some((ct, b64)) = parsed.binaries.get(id) else {
            continue;
        };
        let data = match base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
            Ok(d) => d,
            Err(_) => {
                warnings.push(format!("图片 {id} 的 base64 坏了，已跳过"));
                continue;
            }
        };
        if data.is_empty() {
            continue;
        }
        seq += 1;
        let name = format!("img_{seq:03}.{}", ext_of_type(ct));
        if std::fs::write(cache_dir.join(&name), &data).is_err() {
            warnings.push(format!("图片 {id} 写不进缓存，已跳过"));
            continue;
        }
        imgs.insert(id.clone(), name);
    }

    // 2. 封面
    let mut cover = None;
    let mut cover_extra = 0usize;
    if let Some(id) = &parsed.cover_id {
        if let Some(file) = imgs.get(id) {
            cover = Some(cache_dir.join(file));
        } else if let Some((ct, b64)) = parsed.binaries.get(id) {
            if let Ok(d) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
                let p = cache_dir.join(format!("cover.{}", ext_of_type(ct)));
                if std::fs::write(&p, d).is_ok() {
                    cover_extra = 1;
                    cover = Some(p);
                }
            }
        }
    }

    // 3. 章节
    let mut chapters: Vec<Fb2Chapter> = Vec::new();
    for body in &parsed.bodies {
        let sections: Vec<&Node> = body.children("section").collect();
        if sections.is_empty() {
            let mut html = String::new();
            let mut r = Render {
                imgs: &imgs,
                res_prefix,
                warnings: &mut warnings,
            };
            for k in &body.kids {
                match k {
                    Kid::Node(c) => r.node(c, &mut html, 1),
                    Kid::Text(t) => {
                        let s = t.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !s.is_empty() {
                            html.push_str(&format!("<p>{}</p>\n", esc(&s)));
                        }
                    }
                }
            }
            if !html.trim().is_empty() {
                let n = chapters.len() + 1;
                chapters.push(Fb2Chapter {
                    href: format!("body-{n}"),
                    title: if chapters.is_empty() && !parsed.title.is_empty() {
                        parsed.title.clone()
                    } else {
                        format!("第 {n} 节")
                    },
                    html,
                });
            }
            continue;
        }
        for sec in sections {
            let title = sec
                .child("title")
                .map(|t| t.text())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("第 {} 节", chapters.len() + 1));
            let mut html = String::new();
            html.push_str(&format!("<h2 class=\"fb2-ch\">{}</h2>\n", esc(&title)));
            let mut r = Render {
                imgs: &imgs,
                res_prefix,
                warnings: &mut warnings,
            };
            for k in &sec.kids {
                match k {
                    Kid::Node(c) if c.name == "title" => {}
                    Kid::Node(c) => r.node(c, &mut html, 1),
                    Kid::Text(t) => {
                        let s = t.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !s.is_empty() {
                            html.push_str(&format!("<p>{}</p>\n", esc(&s)));
                        }
                    }
                }
            }
            chapters.push(Fb2Chapter {
                href: format!("sec-{}", chapters.len() + 1),
                title,
                html,
            });
        }
    }

    if chapters.is_empty() {
        anyhow::bail!("这个 FB2 里没有可读的正文");
    }

    Ok(Fb2Doc {
        title: parsed.title,
        author: parsed.author,
        description: parsed.description,
        chapters,
        cover,
        images: imgs.len() + cover_extra,
        warnings,
    })
}

/// 是否为 FB2 家族（含 `.fb2.zip`）。
pub fn looks_like(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".fb2") || l.ends_with(".fb2.zip")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bookshelf-fb2-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==";

    fn sample() -> String {
        format!(
            r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
  <description>
    <title-info>
      <author><first-name>伊万</first-name><last-name>布宁</last-name></author>
      <book-title>山门纪·FB2</book-title>
      <annotation><p>一本用来测试 FB2 的书。</p></annotation>
      <coverpage><image l:href="#cover.png"/></coverpage>
    </title-info>
  </description>
  <body>
    <section>
      <title><p>第一章 进山</p></title>
      <p>天刚亮，<emphasis>雾</emphasis>还没散。</p>
      <empty-line/>
      <subtitle>一、山脚</subtitle>
      <section>
        <title><p>山脚的茶棚</p></title>
        <p>茶棚里坐着三个人。</p>
      </section>
      <poem>
        <title><p>无题</p></title>
        <stanza><v>松风吹解带</v><v>山月照弹琴</v></stanza>
        <text-author>王维</text-author>
      </poem>
      <epigraph><p>路是人走出来的。</p><text-author>某人</text-author></epigraph>
      <image l:href="#pic.png"/>
      <table><tr><th>章节</th><th>页数</th></tr><tr><td>第一章</td><td>12</td></tr></table>
    </section>
    <section>
      <title><p>第二章 出山</p></title>
      <p>下山比上山快。</p>
    </section>
  </body>
  <binary id="cover.png" content-type="image/png">{PNG}</binary>
  <binary id="pic.png" content-type="image/png">{PNG}</binary>
</FictionBook>"##
        )
    }

    #[test]
    fn renders_chapters_poem_images_and_cover() {
        let dir = tmpdir("ok");
        let p = dir.join("book.fb2");
        std::fs::write(&p, sample()).unwrap();
        let cache = dir.join("cache");
        let doc = render(&p, "/res/k/", &cache).unwrap();
        assert_eq!(doc.title, "山门纪·FB2");
        assert_eq!(doc.author, "伊万 布宁");
        assert_eq!(doc.description, "一本用来测试 FB2 的书。");
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.chapters[0].title, "第一章 进山");
        let h = &doc.chapters[0].html;
        eprintln!("WARN={:?} imgs={}", doc.warnings, doc.images);
        assert!(h.contains("天刚亮，<em>雾</em>还没散。"), "{h}");
        assert!(h.contains("fb2-sub"));
        assert!(h.contains("<h3 class=\"sub\">山脚的茶棚</h3>"), "{h}");
        assert!(h.contains("fb2-stanza") && h.contains("松风吹解带"));
        assert!(h.contains("fb2-epi") && h.contains("路是人走出来的"));
        assert!(h.contains("/res/k/img_"), "图片要换成协议地址: {h}");
        assert!(h.contains("<table") && h.contains("页数"));
        assert_eq!(doc.images, 2);
        eprintln!("WARN={:?} imgs={} has_img={}", doc.warnings, doc.images, h.contains("fb2-img"));
        let cover = doc.cover.expect("要有封面");
        assert!(cache.join("img_001.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renders_minimal_body_without_sections() {
        let dir = tmpdir("flat");
        let p = dir.join("flat.fb2");
        std::fs::write(
            &p,
            r##"<FictionBook><description><title-info><book-title>单页</book-title></title-info></description>
            <body><p>只有一段。</p></body></FictionBook>"##,
        )
        .unwrap();
        let doc = render(&p, "/r/", &dir.join("c")).unwrap();
        assert_eq!(doc.chapters.len(), 1);
        assert_eq!(doc.chapters[0].title, "单页");
        assert!(doc.chapters[0].html.contains("只有一段。"));
        assert!(doc.cover.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_fb2_zip() {
        let dir = tmpdir("zip");
        let p = dir.join("packed.fb2.zip");
        {
            let f = std::fs::File::create(&p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opt: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            z.start_file("book.fb2", opt).unwrap();
            use std::io::Write;
            z.write_all(sample().as_bytes()).unwrap();
            z.start_file("cover.png", opt).unwrap();
            z.write_all(b"png").unwrap();
            z.finish().unwrap();
        }
        let doc = render(&p, "/x/", &dir.join("c")).unwrap();
        assert_eq!(doc.chapters.len(), 2);
        assert!(looks_like("a.fb2.zip") && looks_like("A.FB2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_xml_fails_softly() {
        let dir = tmpdir("bad");
        let p = dir.join("bad.fb2");
        std::fs::write(&p, "not xml at all").unwrap();
        assert!(render(&p, "/x/", &dir.join("c")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

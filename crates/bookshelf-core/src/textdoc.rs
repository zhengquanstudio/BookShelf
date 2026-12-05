//! R7 B4-01 文本类格式的正文渲染：TXT / Markdown / HTML 统一出成章节 HTML。
//!
//! 阅读器只认 `{href,title,html}` 三段，所以这里不做 DocModel，直接把文本
//! 转成和 EPUB 一样的章节 HTML，前端与排版、进度、书签全部复用。
//!
//! 三条硬约束：
//! - 编码：BOM > UTF-8 严格 > GB18030 严格 > UTF-8 lossy，UTF-16 靠 BOM 认；
//! - 大文件：超过 24MB 只读前 24MB 并对齐到换行，manifest 里记 `truncated`；
//! - HTML 一律清脚本：`<script>/<style>/<iframe>/on*` 全部剥掉，图片改写成资源协议。

use crate::model::BookFormat;
use anyhow::{Context, Result};
use std::path::Path;

/// 单个文件最多读取的字节数：100MB 的 TXT 也只吃这么多，剩下的标记截断。
pub const MAX_BYTES: u64 = 24 * 1024 * 1024;
/// 单本章节 HTML 累计上限，防止把整本 100MB 塞进 WebView。
const MAX_HTML_CHARS: usize = 12_000_000;
/// 章节数量上限（网文几千章很常见）。
const MAX_CHAPTERS: usize = 2000;

/// 一章渲染结果，字段与前端 `FullChapter` 对齐。
#[derive(Debug, Clone)]
pub struct RenderedChapter {
    pub href: String,
    pub title: String,
    pub html: String,
}

/// 一份文本文件的完整渲染结果。
#[derive(Debug, Clone, Default)]
pub struct RenderedDoc {
    pub chapters: Vec<RenderedChapter>,
    /// frontmatter / `<title>` 里读到的书名
    pub title_hint: Option<String>,
    pub author_hint: Option<String>,
    pub encoding: String,
    pub chars: usize,
    pub truncated: bool,
    pub warnings: Vec<String>,
}

/// 按扩展名渲染；`res_prefix` 形如 `bookshelf://localhost/res/<key>/`。
pub fn render(path: &Path, res_prefix: &str) -> Result<RenderedDoc> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let (text, encoding, truncated, lossy) = read_text(path)?;
    let mut doc = match ext.as_str() {
        "md" | "markdown" => md_doc(&text, res_prefix),
        "html" | "htm" | "xhtml" => html_doc(&text, res_prefix),
        _ => txt_doc(&text),
    };
    doc.encoding = encoding.to_string();
    doc.chars = text.chars().count();
    doc.truncated = truncated;
    if truncated {
        doc.warnings.push(format!(
            "文件超过 {}MB，只加载了开头部分（已对齐到整行）",
            MAX_BYTES / 1024 / 1024
        ));
    }
    if lossy {
        doc.warnings
            .push("文本存在无法解码的字节，已替换为占位字符".into());
    }
    doc.chapters
        .retain(|c| !c.html.trim().is_empty() || !c.title.trim().is_empty());
    if doc.chapters.is_empty() {
        doc.chapters.push(RenderedChapter {
            href: "text:0".into(),
            title: "正文".into(),
            html: "<p>（空文件）</p>".into(),
        });
    }
    // 整本只有一章又没有标题时，用文件名当章名，比「第 1 节」有信息量
    if doc.chapters.len() == 1 && doc.chapters[0].title.trim().is_empty() {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if !stem.is_empty() {
            doc.chapters[0].title = stem;
        }
    }
    Ok(doc)
}

/// 格式判定：走文本渲染还是 EPUB/PDF 那条。
pub fn is_text_format(f: BookFormat) -> bool {
    matches!(f, BookFormat::Txt | BookFormat::Markdown | BookFormat::Html)
}

/// 读文件 + 嗅探编码。返回 (正文, 编码名, 是否截断, 是否有坏字节)。
pub fn read_text(path: &Path) -> Result<(String, &'static str, bool, bool)> {
    use std::io::Read;
    let mut f =
        std::fs::File::open(path).with_context(|| format!("打开文本失败: {}", path.display()))?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated = total > MAX_BYTES;
    let want = if truncated {
        MAX_BYTES as usize + 1
    } else {
        total as usize
    };
    let mut bytes = Vec::with_capacity(want.min(8 * 1024 * 1024));
    f.by_ref().take(want as u64).read_to_end(&mut bytes)?;
    if truncated {
        // 退到最后一个换行，别把半个字 / 半行切进来
        let tail = bytes.len().saturating_sub(64 * 1024);
        if let Some(pos) = bytes[tail..].iter().rposition(|b| *b == b'\n') {
            bytes.truncate(tail + pos + 1);
        }
    }
    let (text, enc, lossy) = decode_bytes(&bytes);
    Ok((text, enc, truncated, lossy))
}

/// 编码嗅探：BOM 优先，其次 UTF-8 严格、GB18030 严格，最后 UTF-8 lossy。
pub fn decode_bytes(bytes: &[u8]) -> (String, &'static str, bool) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let (s, err) = encoding_rs::UTF_8.decode_without_bom_handling(&bytes[3..]);
        return (s.into_owned(), "utf-8", err);
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (s, err) = encoding_rs::UTF_16LE.decode_without_bom_handling(&bytes[2..]);
        return (s.into_owned(), "utf-16le", err);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (s, err) = encoding_rs::UTF_16BE.decode_without_bom_handling(&bytes[2..]);
        return (s.into_owned(), "utf-16be", err);
    }
    let (s, err) = encoding_rs::UTF_8.decode_without_bom_handling(bytes);
    if !err {
        return (s.into_owned(), "utf-8", false);
    }
    let (s, gerr) = encoding_rs::GB18030.decode_without_bom_handling(bytes);
    if !gerr {
        return (s.into_owned(), "gb18030", false);
    }
    (
        String::from_utf8_lossy(bytes).into_owned(),
        "utf-8(lossy)",
        true,
    )
}

// ---------------------------------------------------------------- TXT

fn txt_doc(text: &str) -> RenderedDoc {
    let mut doc = RenderedDoc::default();
    let mut html_total = 0usize;
    for (title, body) in split_txt(text) {
        if doc.chapters.len() >= MAX_CHAPTERS {
            doc.warnings
                .push(format!("章节超过 {MAX_CHAPTERS} 个，后面的暂不加载"));
            break;
        }
        let html = txt_html(&body, &title);
        if html_total + html.len() > MAX_HTML_CHARS {
            doc.warnings.push("正文过长，已加载到上限为止".into());
            break;
        }
        html_total += html.len();
        let idx = doc.chapters.len();
        doc.chapters.push(RenderedChapter {
            href: format!("text:{idx}"),
            title,
            html,
        });
    }
    doc
}

/// TXT 切章：`第N章/回/节`、序章楔子这类行首；切不到就整本一章。
fn split_txt(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut cur_title = String::new();
    let mut cur = String::new();
    for line in text.split_inclusive('\n') {
        let head: String = line.trim_start().chars().take(28).collect();
        if looks_like_chapter(&head) && !cur.trim().is_empty() {
            out.push((cur_title.clone(), std::mem::take(&mut cur)));
            cur_title = head.trim().to_string();
            cur.push_str(line);
            continue;
        }
        if looks_like_chapter(&head) && cur_title.is_empty() {
            cur_title = head.trim().to_string();
        }
        cur.push_str(line);
    }
    if !cur.trim().is_empty() {
        out.push((cur_title, cur));
    }
    if out.is_empty() && !text.trim().is_empty() {
        out.push((String::new(), text.to_string()));
    }
    out
}

fn looks_like_chapter(head: &str) -> bool {
    if head.starts_with("第") && (head.contains('章') || head.contains('回') || head.contains('节'))
    {
        return true;
    }
    [
        "序章", "楔子", "前言", "自序", "后记", "尾声", "引子", "番外",
    ]
    .iter()
    .any(|k| head.starts_with(k))
}

/// TXT → HTML：非空行一段；首行就是章节名时提成小标题。
/// 首行缩进交给阅读器的 `text-indent`，这里不再插 `&emsp;`（否则会缩两遍）。
fn txt_html(text: &str, chapter: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut first_line = true;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let body = line.trim_start_matches([' ', '\t', '\u{3000}']);
        if body.is_empty() {
            continue;
        }
        let is_title = first_line && !chapter.trim().is_empty() && body.trim() == chapter.trim();
        first_line = false;
        if is_title {
            out.push_str("<h2 class=\"txtch\">");
            escape_into(&mut out, body.trim());
            out.push_str("</h2>\n");
            continue;
        }
        out.push_str("<p>");
        escape_into(&mut out, body);
        out.push_str("</p>\n");
    }
    if out.is_empty() {
        out.push_str("<p>（空文件）</p>");
    }
    out
}

// ---------------------------------------------------------------- Markdown

fn md_doc(text: &str, res_prefix: &str) -> RenderedDoc {
    let mut doc = RenderedDoc::default();
    let (front, body) = split_frontmatter(text);
    for (k, v) in front {
        match k.as_str() {
            "title" | "book" | "name" => doc.title_hint = Some(v),
            "author" | "authors" | "by" => doc.author_hint = Some(v),
            _ => {}
        }
    }
    // 只有出现两级以上的一级标题才切章，单篇笔记就一章
    let parts = split_md(&body);
    let mut html_total = 0usize;
    for (title, seg) in parts {
        if doc.chapters.len() >= MAX_CHAPTERS {
            doc.warnings.push("章节过多，后面的暂不加载".into());
            break;
        }
        let html = rewrite_imgs(&md_html(&seg), res_prefix);
        if html_total + html.len() > MAX_HTML_CHARS {
            doc.warnings.push("正文过长，已加载到上限为止".into());
            break;
        }
        html_total += html.len();
        let idx = doc.chapters.len();
        doc.chapters.push(RenderedChapter {
            href: format!("md:{idx}"),
            title,
            html,
        });
    }
    doc
}

/// 剥掉 `---` 包裹的 frontmatter，返回 (键值对, 正文)。
fn split_frontmatter(text: &str) -> (Vec<(String, String)>, String) {
    let t = text.trim_start_matches('\u{feff}');
    if !(t.starts_with("---\n") || t.starts_with("---\r\n")) {
        return (Vec::new(), t.to_string());
    }
    let rest = &t[t.find('\n').map(|i| i + 1).unwrap_or(t.len())..];
    let end = rest
        .find("\n---")
        .filter(|i| *i <= 8 * 1024)
        .unwrap_or(usize::MAX);
    if end == usize::MAX {
        return (Vec::new(), t.to_string());
    }
    let block = &rest[..end];
    let after = rest[end..]
        .trim_start_matches("\n---")
        .trim_start_matches(['\r', '\n'])
        .to_string();
    let mut kv = Vec::new();
    for line in block.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches(['"', '\'']).to_string();
            if !v.is_empty() {
                kv.push((k.trim().to_ascii_lowercase(), v));
            }
        }
    }
    (kv, after)
}

/// 按一级标题切；一级标题不足两个就整篇一章。代码块里的 `#` 注释不算标题。
fn split_md(text: &str) -> Vec<(String, String)> {
    let mut heads: Vec<(usize, String)> = Vec::new();
    let mut offset = 0usize;
    let mut fence = false;
    for line in text.split_inclusive('\n') {
        let l = line.trim_start();
        if l.starts_with("```") || l.starts_with("~~~") {
            fence = !fence;
        } else if !fence && l.starts_with("# ") {
            heads.push((offset, l.trim_start_matches('#').trim().to_string()));
        }
        offset += line.len();
    }
    if heads.len() < 2 {
        return vec![(String::new(), text.to_string())];
    }
    let mut out = Vec::new();
    if heads[0].0 > 0 {
        let pre = text[..heads[0].0].trim();
        if !pre.is_empty() {
            out.push((String::new(), pre.to_string()));
        }
    }
    for (i, (start, title)) in heads.iter().enumerate() {
        let end = heads.get(i + 1).map(|h| h.0).unwrap_or(text.len());
        out.push((title.clone(), text[*start..end].to_string()));
    }
    out
}

fn md_html(md: &str) -> String {
    use pulldown_cmark::{html, Options, Parser};
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_SMART_PUNCTUATION;
    let mut out = String::with_capacity(md.len() * 2);
    html::push_html(&mut out, Parser::new_ext(md, opts));
    sanitize(&out)
}

// ---------------------------------------------------------------- HTML

fn html_doc(text: &str, res_prefix: &str) -> RenderedDoc {
    let mut doc = RenderedDoc {
        title_hint: tag_text(text, "title"),
        ..Default::default()
    };
    let body = extract_body(text);
    let html = rewrite_imgs(&sanitize(&body), res_prefix);
    doc.chapters.push(RenderedChapter {
        href: "html:0".into(),
        title: doc.title_hint.clone().unwrap_or_else(|| "正文".into()),
        html,
    });
    doc
}

fn tag_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open = format!("<{tag}");
    let start = lower.find(&open)?;
    let gt = lower[start..].find('>')? + start + 1;
    let close = lower[gt..].find(&format!("</{tag}>"))? + gt;
    let v = html[gt..close].trim();
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

/// 取 `<body>` 内部；没有 body 就整篇（再剥掉 head）。
pub(crate) fn extract_body(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if let Some(b) = lower.find("<body") {
        let start = lower[b..].find('>').map(|i| b + i + 1).unwrap_or(b);
        let end = lower.rfind("</body>").unwrap_or(html.len());
        if end > start {
            return html[start..end].to_string();
        }
    }
    let mut s = html.to_string();
    if let Some(h) = lower.find("<head") {
        if let Some(close) = lower[h..].find("</head>") {
            let cut = h + close + "</head>".len();
            s.replace_range(h..cut, "");
        }
    }
    s
}

// ---------------------------------------------------------------- 公共清理

/// 清脚本 + 去事件属性 + 丢掉 javascript: 的链接。
///
/// `style` / `link` 也一并删：导入的 HTML/Markdown 里样式往往是针对原网页写的
/// （`body{...}`、固定宽度），留着会把阅读器自己的排版顶掉。
/// EPUB 章节走 `sanitize_keep_styles`，那边需要保留原书版式。
pub(crate) fn sanitize(html: &str) -> String {
    let s = strip_tag_blocks(
        html,
        &[
            "script", "style", "iframe", "object", "embed", "form", "link", "meta", "base",
            "noscript",
        ],
    );
    strip_event_attrs(&s)
}

/// 保留 `<style>` 与 `<link rel=stylesheet>` 的清理，只给 EPUB 章节渲染用。
///
/// B-10：原来 EPUB 章节也走 `sanitize`，等于把原书的版式、字体、首字下沉、
/// 背景图全部丢掉，只剩阅读器自己的 CSS。保留这两种标签后，由
/// `rewrite::rewrite_css_urls` 把里面的 `href` / `url()` 改写到 `bookshelf://res/…`
/// 再喂给 WebView；远程样式表仍被 CSP 的 `style-src 'self'` 挡住。
pub(crate) fn sanitize_keep_styles(html: &str) -> String {
    let s = strip_tag_blocks(
        html,
        &[
            "script", "iframe", "object", "embed", "form", "meta", "base", "noscript",
        ],
    );
    strip_event_attrs(&s)
}

/// 成对标签连内容一起删（含自闭合写法）。
fn strip_tag_blocks(html: &str, tags: &[&str]) -> String {
    let mut s = html.to_string();
    for tag in tags {
        loop {
            let lower = s.to_ascii_lowercase();
            let open = format!("<{tag}");
            let Some(start) = lower.find(&open) else {
                break;
            };
            // 确认是标签名边界，不是 <scriptfoo>
            let after = lower[start + open.len()..].chars().next();
            if !matches!(
                after,
                Some(' ') | Some('>') | Some('/') | Some('\n') | Some('\r') | Some('\t') | None
            ) {
                break;
            }
            let close = format!("</{tag}>");
            let end = match lower[start..].find(&close) {
                Some(i) => start + i + close.len(),
                // B-21：自闭合 / 没闭合的标签靠「标签结束的 >」收尾。以前用
                // `find('>')`，属性值里带 `>`（`title="a>b"`）会把标签截断成半截坏 HTML。
                None => match crate::rewrite::find_tag_end(&lower, start) {
                    Some(i) => i + 1,
                    None => break,
                },
            };
            s.replace_range(start..end, "");
        }
    }
    s
}

fn strip_event_attrs(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // 找标签结束（同样要跳过引号里的 `>`，见 B-21）
            if let Some(end) = crate::rewrite::find_tag_end(html, i) {
                let tag = &html[i..=end];
                out.push_str(&clean_tag(tag));
                i = end + 1;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 干掉标签里的 on* 事件属性和 srcset 里的 javascript。
fn clean_tag(tag: &str) -> String {
    if tag.starts_with("</") {
        return tag.to_string();
    }
    let inner = &tag[1..tag.len() - 1];
    let self_close = inner.trim_end().ends_with('/');
    let inner = inner.trim_end().trim_end_matches('/').trim_end();
    let (name, rest) = match inner.find(char::is_whitespace) {
        Some(i) => (&inner[..i], &inner[i..]),
        None => (inner, ""),
    };
    let mut kept = String::new();
    let mut buf = String::new();
    let mut in_quote: Option<char> = None;
    let mut attrs: Vec<String> = Vec::new();
    for ch in rest.chars() {
        match in_quote {
            Some(q) => {
                buf.push(ch);
                if ch == q {
                    in_quote = None;
                    attrs.push(std::mem::take(&mut buf));
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    in_quote = Some(ch);
                    buf.push(ch);
                } else if ch.is_whitespace() {
                    if !buf.trim().is_empty() && buf.contains('=') {
                        attrs.push(std::mem::take(&mut buf));
                    } else {
                        buf.clear();
                    }
                } else {
                    buf.push(ch);
                }
            }
        }
    }
    if buf.contains('=') {
        attrs.push(buf);
    }
    for a in attrs {
        let key = a
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if key.starts_with("on") {
            continue;
        }
        // javascript: 的 href / src 整条丢掉，光去掉前缀会留下 href="alert(1)" 这种坏链接
        if matches!(
            key.as_str(),
            "href" | "src" | "xlink:href" | "action" | "formaction"
        ) {
            let lower = a.to_ascii_lowercase();
            if lower.contains("javascript:")
                || lower.contains("vbscript:")
                || lower.contains("data:text/html")
            {
                continue;
            }
        }
        kept.push(' ');
        kept.push_str(a.trim());
    }
    if self_close {
        format!("<{name}{kept} />")
    } else {
        format!("<{name}{kept}>")
    }
}

/// 相对图片改成资源协议：`![x](a/b.png)` → `src="<prefix>a/b.png"`。
/// 外链和 `data:` 原样保留。
pub(crate) fn rewrite_imgs(html: &str, res_prefix: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() + 128);
    let mut i = 0usize;
    while let Some(rel) = lower[i..].find("<img") {
        let start = i + rel;
        let Some(gt) = lower[start..].find('>') else {
            break;
        };
        let end = start + gt + 1;
        out.push_str(&html[i..start]);
        out.push_str(&rewrite_one_img(&html[start..end], res_prefix));
        i = end;
    }
    out.push_str(&html[i..]);
    out
}

fn rewrite_one_img(tag: &str, res_prefix: &str) -> String {
    let lower = tag.to_ascii_lowercase();
    let Some(pos) = lower.find("src=") else {
        return tag.to_string();
    };
    let vstart = pos + 4;
    let (quote, body_start) = match tag[vstart..].chars().next() {
        Some(q @ ('"' | '\'')) => (q, vstart + 1),
        // 无引号的写法直接原样放过，不值得为它写分支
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
    {
        return tag.to_string();
    }
    let rel = src.trim_start_matches("./").trim_start_matches('/');
    let url = format!("{res_prefix}{}", encode_rel(rel));
    let mut s = String::with_capacity(tag.len() + url.len());
    s.push_str(&tag[..vstart]);
    s.push(quote);
    s.push_str(&url);
    s.push(quote);
    s.push_str(&tag[vend + 1..]);
    s
}

/// 相对路径逐段百分号编码（保留 `/` 与 URL 安全字符）。
pub(crate) fn encode_rel(rel: &str) -> String {
    let mut out = String::with_capacity(rel.len() + 16);
    for (i, seg) in rel.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        for b in seg.as_bytes() {
            // % 放过：pulldown 已经把中文路径编码过一次，不能再编第二遍
            let keep = b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~' | b'%');
            if keep {
                out.push(*b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

fn escape_into(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: &str = "bookshelf://localhost/res/k1/";

    #[test]
    fn decodes_utf8_gb18030_and_utf16() {
        let (s, e, _) = decode_bytes("第一章 你好".as_bytes());
        assert_eq!(e, "utf-8");
        assert_eq!(s, "第一章 你好");

        // 「第一章」的 GBK 编码
        let gbk = [0xB5, 0xDA, 0xD2, 0xBB, 0xD5, 0xC2];
        let (s, e, _) = decode_bytes(&gbk);
        assert_eq!(e, "gb18030");
        assert_eq!(s, "第一章");

        let mut u16le = vec![0xFF, 0xFE];
        for b in "第一章".encode_utf16() {
            u16le.extend_from_slice(&b.to_le_bytes());
        }
        let (s, e, _) = decode_bytes(&u16le);
        assert_eq!(e, "utf-16le");
        assert_eq!(s, "第一章");
    }

    #[test]
    fn txt_splits_chapters_and_escapes() {
        let text = "第一章 起点\n他说：<你好> & 再见\n第二章 转角\n正文二\n";
        let doc = txt_doc(text);
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.chapters[0].title, "第一章 起点");
        assert!(doc.chapters[0].html.contains("&lt;你好&gt;"));
        assert!(doc.chapters[0].html.contains("&amp; 再见"));
    }

    #[test]
    fn txt_without_heading_is_one_chapter() {
        let doc = txt_doc("随手记一行\n再一行\n");
        assert_eq!(doc.chapters.len(), 1);
        assert!(doc.chapters[0].html.contains("<p>随手记一行</p>"));
    }

    #[test]
    fn md_frontmatter_sets_title_and_is_stripped() {
        let text = "---\ntitle: \"夜航\"\nauthor: 某某\n---\n# 一\n正文\n";
        let doc = md_doc(text, P);
        assert_eq!(doc.title_hint.as_deref(), Some("夜航"));
        assert_eq!(doc.author_hint.as_deref(), Some("某某"));
        assert!(!doc.chapters[0].html.contains("title:"));
    }

    #[test]
    fn md_table_and_code_render() {
        let text = "# 表\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```rust\nfn x(){}\n```\n";
        let html = &md_doc(text, P).chapters[0].html;
        assert!(html.contains("<table>"));
        assert!(html.contains("<td>1</td>"));
        assert!(html.contains("<code"));
    }

    #[test]
    fn md_images_rewritten_to_res_protocol() {
        let text = "![图](img/封面.png)\n\n![外链](https://x.test/a.png)\n";
        let html = &md_doc(text, P).chapters[0].html;
        assert!(
            html.contains("bookshelf://localhost/res/k1/img/%E5%B0%81%E9%9D%A2.png"),
            "{html}"
        );
        assert!(html.contains("https://x.test/a.png"));
    }

    #[test]
    fn html_drops_scripts_and_events() {
        let src = "<html><head><title>文章</title><style>p{}</style></head>\
                   <body><script>alert(1)</script><p onclick=\"x()\" class=\"t\">正文</p>\
                   <iframe src=\"a\"></iframe><img src=\"pics/a.png\" onerror=\"h()\"></body></html>";
        let doc = html_doc(src, P);
        let h = &doc.chapters[0].html;
        assert_eq!(doc.title_hint.as_deref(), Some("文章"));
        assert!(!h.contains("alert"), "{h}");
        assert!(!h.contains("onclick"));
        assert!(!h.contains("onerror"));
        assert!(!h.contains("<iframe"));
        assert!(!h.contains("<style"));
        assert!(h.contains("class=\"t\""), "{h}");
        assert!(!h.contains("javascript:"), "{h}");
        assert!(h.contains(&format!("{P}pics/a.png")), "{h}");
    }

    #[test]
    fn md_fenced_code_is_not_a_heading() {
        let text = "# 一\n\n```bash\n# 注释行\necho hi\n```\n\n后记\n\n# 二\n\n结尾\n";
        let doc = md_doc(text, P);
        let titles: Vec<_> = doc.chapters.iter().map(|c| c.title.clone()).collect();
        assert_eq!(titles, ["一", "二"], "{titles:?}");
        assert!(doc.chapters[0].html.contains("注释行"));
    }

    #[test]
    fn encode_rel_keeps_slashes_and_escapes_space() {
        assert_eq!(encode_rel("a b/c.png"), "a%20b/c.png");
        assert_eq!(encode_rel("img/%E5%9B%BE.png"), "img/%E5%9B%BE.png");
        assert_eq!(encode_rel("图/1.jpg"), "%E5%9B%BE/1.jpg");
    }

    // B-21：属性值里有 `>` 时，标签不能被截断成半截
    #[test]
    fn tag_end_survives_gt_inside_attribute() {
        let html = r#"<span title="a>b" onclick="x()">正文</span>"#;
        let out = strip_event_attrs(html);
        assert_eq!(out, r#"<span title="a>b">正文</span>"#, "{out}");
        assert!(!out.contains("onclick"));
    }
}

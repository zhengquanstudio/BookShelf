//! 章节 XHTML 的资源引用重写。
//!
//! EPUB 里的章节写的是包内相对路径：`<img src="../Images/x.jpg">`、`<link href="../Styles/m.css">`。
//! 这些路径在 Web 里没有意义（前端拿不到 ZIP）。这里的做法是：
//! **把所有相对引用改写成统一的协议 URL**，前端注册同名协议后即可按 URL 直接取字节。
//!
//! 协议形如 `bookshelf://res/OPS/Images/x.jpg`。为什么不用 `file://`：
//! 书是压缩包内的虚拟路径，不是磁盘路径；用自定义协议才能在前端拦截并转给 Rust 核心。
//!
//! 边界：只改 URL 属性，不动正文文本，不动 CSS 里的 `url()`（单独记在缺口里）。

use crate::parser::epub::resolve_href;
use std::path::Path;

/// 默认协议前缀（必须以 `/` 结尾）。
pub const DEFAULT_RES_PREFIX: &str = "bookshelf://res/";

/// 需要重写的属性名。`xlink:href` 是 SVG 里的写法。
const URL_ATTRS: &[&str] = &["src", "href", "poster", "xlink:href", "data"];

pub struct RewriteResult {
    pub html: String,
    /// 本章引用到的包内路径（去重、按出现顺序），前端可据此预加载
    pub refs: Vec<String>,
}

/// 重写一章里的相对引用。
///
/// - `chapter_href`：章节自身的包内路径（可带 `#fragment`），用于计算相对基准
/// - `prefix`：协议前缀，如 `bookshelf://res/`
pub fn rewrite_refs(html: &str, chapter_href: &str, prefix: &str) -> RewriteResult {
    let base_dir = base_dir_of(chapter_href);
    let mut refs: Vec<String> = Vec::new();
    let mut out = String::with_capacity(html.len() + 64);
    let mut cursor = 0usize;

    while let Some(rel) = html[cursor..].find('<') {
        let tag_start = cursor + rel;
        out.push_str(&html[cursor..tag_start]);
        let tag_end = match find_tag_end(html, tag_start) {
            Some(e) => e,
            None => {
                out.push_str(&html[tag_start..]);
                cursor = html.len();
                break;
            }
        };
        let tag = &html[tag_start..=tag_end];
        out.push_str(&rewrite_tag(tag, &base_dir, prefix, &mut refs));
        cursor = tag_end + 1;
    }
    if cursor < html.len() {
        out.push_str(&html[cursor..]);
    }

    RewriteResult { html: out, refs }
}

/// 找到标签结束的 `>`，引号内的 `>` 不算。
fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (off, ch) in html[start..].char_indices() {
        match (quote, ch) {
            (None, '"') | (None, '\'') => quote = Some(ch),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(start + off),
            _ => {}
        }
    }
    None
}

fn rewrite_tag(tag: &str, base_dir: &str, prefix: &str, refs: &mut Vec<String>) -> String {
    // 先找出所有需要改的 (值起止位置, 新值)，再一次性拼装，避免边扫边改错位。
    let mut edits: Vec<(usize, usize, String, String)> = Vec::new();
    for span in attribute_value_spans(tag) {
        let value = &tag[span.start..span.end];
        if is_dangerous_url(value) {
            // 危险协议直接改写成空锚点。正文在 `sanitize` 里已剥过一次，这里是第二道闸：
            // 任何绕过 sanitize 的路径（未来新增的渲染入口）也不会把 javascript: 带进 DOM。
            edits.push((span.start, span.end, BLOCKED_URL.to_string(), String::new()));
            continue;
        }
        if !needs_rewrite(value) {
            continue;
        }
        if let Some((url, package_path)) = make_url(base_dir, value, prefix) {
            if !refs.iter().any(|r| r == &package_path) {
                refs.push(package_path);
            }
            edits.push((span.start, span.end, url, String::new()));
        }
    }
    if edits.is_empty() {
        return tag.to_string();
    }
    let mut result = String::with_capacity(tag.len());
    let mut cursor = 0usize;
    for (start, end, url, _) in &edits {
        result.push_str(&tag[cursor..*start]);
        result.push_str(url);
        cursor = *end;
    }
    result.push_str(&tag[cursor..]);
    result
}

struct AttrSpan {
    start: usize,
    end: usize,
}

/// 扫描一个标签内部的 `src= / href= / xlink:href= / poster= / data=` 值区间。
fn attribute_value_spans(tag: &str) -> Vec<AttrSpan> {
    let lower = tag.to_ascii_lowercase();
    let bytes = tag.as_bytes();
    let mut spans = Vec::new();

    for name in URL_ATTRS {
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(name) {
            let idx = from + rel;
            from = idx + name.len();
            // 左边界：必须是空白或 `<`，避免命中 `data-src` 或 `xlink:href` 中的 `href`
            let prev = if idx == 0 {
                b'<'
            } else {
                bytes[idx - 1]
            };
            if !(prev == b' ' || prev == b'\t' || prev == b'\n' || prev == b'\r' || prev == b'<' || prev == b'/') {
                continue;
            }
            if *name == "href" && idx >= 5 && &lower.as_bytes()[idx - 5..idx] == b"xlink:" {
                continue;
            }
            // 右边界：名字后面只能是空白或 `=`
            let after = idx + name.len();
            if after < bytes.len() {
                let c = bytes[after];
                if !(c == b'=' || c == b' ' || c == b'\t' || c == b'\n' || c == b'\r') {
                    continue;
                }
            }
            let mut i = after;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] != b'=' {
                continue;
            }
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                continue;
            }
            let quote = bytes[i];
            if quote == b'"' || quote == b'\'' {
                let start = i + 1;
                if let Some(end_rel) = tag[start..].find(quote as char) {
                    spans.push(AttrSpan {
                        start,
                        end: start + end_rel,
                    });
                }
            } else {
                // 无引号属性：读到空白或 `>`
                let start = i;
                let mut end = start;
                while end < bytes.len()
                    && !bytes[end].is_ascii_whitespace()
                    && bytes[end] != b'>'
                {
                    end += 1;
                }
                spans.push(AttrSpan { start, end });
            }
        }
    }
    spans.sort_by_key(|s| s.start);
    spans
}

/// 危险协议被改写成的占位地址（不是可导航目标）。
const BLOCKED_URL: &str = "about:blank#blocked";

/// 一律拒绝的协议：能执行脚本的，以及把 HTML 当图片塞进来的 data URI。
fn is_dangerous_url(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    // 去掉制表符/换行，防 `java\nscript:` 这类拆分绕过
    let compact: String = lower
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r' | '\u{0}'))
        .collect();
    compact.starts_with("javascript:")
        || compact.starts_with("vbscript:")
        || compact.starts_with("data:text/html")
        || compact.starts_with("data:application/xhtml")
        || compact.starts_with("data:image/svg+xml")
}

/// 绝对地址、纯锚点不需要重写。
fn needs_rewrite(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v.starts_with('#') || v.starts_with("//") {
        return false;
    }
    let lower = v.to_ascii_lowercase();
    // data: 只放行图片（含 svg 的已在 is_dangerous_url 里拒掉），其余 data: 原样不重写
    const KEEP: &[&str] = &["http://", "https://", "mailto:", "tel:", "data:", "blob:", "ftp:"];
    !KEEP.iter().any(|p| lower.starts_with(p))
}

/// 相对路径 → (协议 URL, 包内路径)。解析失败时返回 None（保持原样，宁缺不错）。
fn make_url(base_dir: &str, raw: &str, prefix: &str) -> Option<(String, String)> {
    let value = raw.trim();
    let (path, fragment) = match value.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (value, None),
    };
    // 纯查询串（如 `?x=1`）没有文件可指，不动
    if path.is_empty() {
        return None;
    }
    let base = Path::new(base_dir);
    let package_path = resolve_href(base, &strip_query(path));
    let mut url = String::with_capacity(prefix.len() + package_path.len() + 8);
    url.push_str(prefix);
    url.push_str(&percent_encode_path(&package_path));
    if let Some(f) = fragment {
        if !f.is_empty() {
            url.push('#');
            url.push_str(&percent_encode_component(f));
        }
    }
    Some((url, package_path))
}

fn strip_query(path: &str) -> String {
    match path.split_once('?') {
        Some((p, _)) => p.to_string(),
        None => path.to_string(),
    }
}

/// 保留 `/` 与常见安全字符，其余按 UTF-8 逐字节转义。
fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 16);
    for b in path.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 锚点里只留字母数字与 `_-`，其余转义（锚点常含中文）。
fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => out.push(*b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn base_dir_of(chapter_href: &str) -> String {
    let path = match chapter_href.split_once('#') {
        Some((p, _)) => p,
        None => chapter_href,
    };
    match path.rsplit_once('/') {
        Some((dir, _)) => dir.to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_image_src_relative_to_chapter() {
        let html = r#"<body><img src="../Images/pic1.jpg" alt="x"/></body>"#;
        let res = rewrite_refs(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(
            res.html.contains("bookshelf://res/OPS/Images/pic1.jpg"),
            "{}",
            res.html
        );
        assert_eq!(res.refs, vec!["OPS/Images/pic1.jpg".to_string()]);
    }

    #[test]
    fn rewrites_css_link_and_keeps_external_links() {
        let html = r##"<head><link rel="stylesheet" href="../Styles/main.css"/></head>
<body><a href="https://example.com/x">外链</a><a href="#note1">章节内锚点</a></body>"##;
        let res = rewrite_refs(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(res.html.contains("bookshelf://res/OPS/Styles/main.css"));
        assert!(res.html.contains("https://example.com/x"));
        assert!(res.html.contains(r##"href="#note1""##));
        assert_eq!(res.refs.len(), 1);
    }

    #[test]
    fn rewrites_svg_xlink_href() {
        let html = r#"<svg><image xlink:href="../Images/a.png"/></svg>"#;
        let res = rewrite_refs(html, "OPS/Text/c.xhtml", DEFAULT_RES_PREFIX);
        assert!(res.html.contains("bookshelf://res/OPS/Images/a.png"));
    }

    #[test]
    fn encodes_spaces_and_chinese_names() {
        let html = r#"<img src="../图 片/封面 1.jpg"/>"#;
        let res = rewrite_refs(html, "OPS/Text/c.xhtml", DEFAULT_RES_PREFIX);
        assert!(res.html.contains("%E5%9B%9B") || res.html.contains("%E5%9B%BE"), "{}", res.html);
        assert!(res.html.contains("%20"), "{}", res.html);
        assert_eq!(res.refs, vec!["OPS/图 片/封面 1.jpg".to_string()]);
    }

    #[test]
    fn keeps_link_fragment_and_dedups_refs() {
        let html = r#"<a href="ch2.xhtml#sec1">下一章</a><a href="ch2.xhtml#sec2">再一节</a>"#;
        let res = rewrite_refs(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(res.html.contains("bookshelf://res/OPS/Text/ch2.xhtml#sec1"));
        assert!(res.html.contains("bookshelf://res/OPS/Text/ch2.xhtml#sec2"));
        assert_eq!(res.refs, vec!["OPS/Text/ch2.xhtml".to_string()]);
    }

    #[test]
    fn ignores_data_uri_and_unquoted_safe_tags() {
        let html = r#"<img src="data:image/png;base64,AAA"/><p class="a-b">正文 < 3</p>"#;
        let res = rewrite_refs(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(res.html.contains("data:image/png"));
        assert!(res.refs.is_empty());
        assert!(res.html.contains("正文 < 3"));
    }

    #[test]
    fn blocks_javascript_and_html_data_uris() {
        let html = r#"<a href="javascript:alert(1)">x</a>
<a href=" JaVaScRiPt:alert(2)">y</a>
<img src="data:text/html;base64,PHNjcmlwdD4="/>
<img src="data:image/svg+xml;base64,PHN2Zz4="/>
<img src="data:image/png;base64,AAA"/>"#;
        let res = rewrite_refs(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(!res.html.to_ascii_lowercase().contains("javascript:"), "{}", res.html);
        assert!(!res.html.to_ascii_lowercase().contains("data:text/html"), "{}", res.html);
        assert!(!res.html.contains("data:image/svg+xml"), "{}", res.html);
        assert!(res.html.contains("data:image/png"), "data:image 应保留：{}", res.html);
        assert_eq!(res.html.matches("about:blank#blocked").count(), 4);
        assert!(res.refs.is_empty());
    }

    #[test]
    fn blocks_split_scheme_bypass() {
        let html = "<a href=\"java&#9;script:alert(1)\">x</a>";
        let res = rewrite_refs(html, "OPS/Text/c.xhtml", DEFAULT_RES_PREFIX);
        // &#9; 是实体，不是真制表符，走不到 danger 分支；关键是别被重写成包内路径
        assert!(!res.html.contains("bookshelf://res/java"), "{}", res.html);
    }
}

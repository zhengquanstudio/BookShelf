//! 章节 XHTML 的资源引用重写。
//!
//! EPUB 里的章节写的是包内相对路径：`<img src="../Images/x.jpg">`、`<link href="../Styles/m.css">`。
//! 这些路径在 Web 里没有意义（前端拿不到 ZIP）。这里的做法是：
//! **把所有相对引用改写成统一的协议 URL**，前端注册同名协议后即可按 URL 直接取字节。
//!
//! 协议形如 `bookshelf://res/OPS/Images/x.jpg`。为什么不用 `file://`：
//! 书是压缩包内的虚拟路径，不是磁盘路径；用自定义协议才能在前端拦截并转给 Rust 核心。
//!
//! 边界：只改 URL 属性与 CSS 里的 `url()`，不动正文文本。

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
/// 找标签结束的 `>`，跳过引号里的内容（`title="a>b"` 不会被截断）。
/// B-21：textdoc 的 `clean_tag` / `strip_event_attrs` 也用它——两处不能各写一套。
pub(crate) fn find_tag_end(html: &str, start: usize) -> Option<usize> {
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
    attr_value_spans(tag, URL_ATTRS)
}

/// 扫描标签里指定属性名的值区间（引号可选）。
fn attr_value_spans(tag: &str, names: &[&str]) -> Vec<AttrSpan> {
    let lower = tag.to_ascii_lowercase();
    let bytes = tag.as_bytes();
    let mut spans = Vec::new();

    for name in names {
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(name) {
            let idx = from + rel;
            from = idx + name.len();
            // 左边界：必须是空白或 `<`，避免命中 `data-src` 或 `xlink:href` 中的 `href`
            let prev = if idx == 0 { b'<' } else { bytes[idx - 1] };
            if !(prev == b' '
                || prev == b'\t'
                || prev == b'\n'
                || prev == b'\r'
                || prev == b'<'
                || prev == b'/')
            {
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
                while end < bytes.len() && !bytes[end].is_ascii_whitespace() && bytes[end] != b'>' {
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
    const KEEP: &[&str] = &[
        "http://", "https://", "mailto:", "tel:", "data:", "blob:", "ftp:",
    ];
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

/// 把 `<style>…</style>` 与内联 `style="…"` 里的相对 `url()` 改写成协议地址。
///
/// 为什么必须重写：章节 HTML 是从 `bookshelf://chapter/<key>/<href>` 给出的，
/// 里面的 `url(../Images/bg.jpg)` 会按**文档地址**解析，正好落到 `chapter` 通道上（404）；
/// 资源其实在 `bookshelf://res/<key>/…` 上。
/// 外链样式表（`<link rel=stylesheet>`）里的 `url()` 不用管：浏览器按 CSS 文件
/// 自己的地址解析，那时已经是 `res` 路径了。
pub fn rewrite_css_urls(html: &str, chapter_href: &str, prefix: &str) -> String {
    let base_dir = base_dir_of(chapter_href);
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("<style") {
        let start = cursor + rel;
        out.push_str(&html[cursor..start]);
        let Some(gt) = html[start..].find('>').map(|i| start + i) else {
            out.push_str(&html[start..]);
            return rewrite_inline_style(&out, &base_dir, prefix);
        };
        out.push_str(&html[start..=gt]);
        let end = match lower[gt..].find("</style>") {
            Some(i) => gt + i,
            None => html.len(),
        };
        out.push_str(&rewrite_css_text(&html[gt + 1..end], &base_dir, prefix));
        cursor = end;
    }
    out.push_str(&html[cursor..]);
    rewrite_inline_style(&out, &base_dir, prefix)
}

/// 逐个标签扫 `style="…"`，把里面的 `url()` 换掉。
fn rewrite_inline_style(html: &str, base_dir: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;
    while let Some(rel) = html[cursor..].find('<') {
        let start = cursor + rel;
        out.push_str(&html[cursor..start]);
        let Some(end) = find_tag_end(html, start) else {
            out.push_str(&html[start..]);
            return out;
        };
        let tag = &html[start..=end];
        let spans = attr_value_spans(tag, &["style"]);
        if spans.is_empty() {
            out.push_str(tag);
        } else {
            let mut result = String::with_capacity(tag.len());
            let mut c = 0usize;
            for sp in spans {
                result.push_str(&tag[c..sp.start]);
                result.push_str(&rewrite_css_text(&tag[sp.start..sp.end], base_dir, prefix));
                c = sp.end;
            }
            result.push_str(&tag[c..]);
            out.push_str(&result);
        }
        cursor = end + 1;
    }
    out.push_str(&html[cursor..]);
    out
}

/// CSS 文本里的相对 `url()` → 协议地址；`@import` 直接删掉（离线应用不需要外部样式表）。
fn rewrite_css_text(css: &str, base_dir: &str, prefix: &str) -> String {
    let css = strip_css_imports(css);
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("url(") {
        let start = cursor + rel;
        let mut i = start + 4;
        let bytes = css.as_bytes();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let Some(close_rel) = css[i..].find(')') else {
            break;
        };
        let close = i + close_rel;
        let raw = css[i..close].trim();
        let inner = raw.trim_matches(|c| c == '"' || c == '\'');

        out.push_str(&css[cursor..start]);
        match make_url(base_dir, inner, prefix) {
            Some((url, _)) if needs_rewrite(inner) => {
                // 不加引号：`url("…")` 写进 `style="…"` 会嵌套双引号把属性截断。
                // 路径部分已经整体百分号编码，不用引号也是合法 CSS。
                out.push_str("url(");
                out.push_str(&css_safe_url(&url));
                out.push(')');
            }
            _ => out.push_str(&css[start..=close]),
        }
        cursor = close + 1;
    }
    out.push_str(&css[cursor..]);
    out
}

/// CSS `url()` 里不加引号时要挡住的字符：空白、引号、括号、反斜杠。
/// 协议前缀里的中文/盘符不用动，原样保留即可。
fn css_safe_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len() + 8);
    for ch in url.chars() {
        match ch {
            '"' => out.push_str("%22"),
            '\'' => out.push_str("%27"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '\\' => out.push_str("%5C"),
            c if c.is_whitespace() => out.push_str("%20"),
            c => out.push(c),
        }
    }
    out
}

fn strip_css_imports(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("@import") {
        let start = cursor + rel;
        out.push_str(&css[cursor..start]);
        let mut i = start + 7;
        let mut quote: Option<char> = None;
        let mut depth = 0i32;
        let mut end = css.len();
        while i < css.len() {
            let ch = css[i..].chars().next().unwrap();
            match (quote, ch) {
                (None, '"') | (None, '\'') => quote = Some(ch),
                (Some(q), c) if c == q => quote = None,
                (None, '(') => depth += 1,
                (None, ')') => depth -= 1,
                (None, ';') if depth <= 0 => {
                    end = i + 1;
                    break;
                }
                _ => {}
            }
            i += ch.len_utf8();
        }
        cursor = end;
    }
    out.push_str(&css[cursor..]);
    out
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
        assert!(
            res.html.contains("%E5%9B%9B") || res.html.contains("%E5%9B%BE"),
            "{}",
            res.html
        );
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
        assert!(
            !res.html.to_ascii_lowercase().contains("javascript:"),
            "{}",
            res.html
        );
        assert!(
            !res.html.to_ascii_lowercase().contains("data:text/html"),
            "{}",
            res.html
        );
        assert!(!res.html.contains("data:image/svg+xml"), "{}", res.html);
        assert!(
            res.html.contains("data:image/png"),
            "data:image 应保留：{}",
            res.html
        );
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

    #[test]
    fn css_urls_in_style_block_are_rewritten() {
        let html = r#"<style>
        body { background-image: url("../Images/bg.jpg"); }
        @import url(http://x/y.css);
        h1 { font-family: "My Font"; }
        .f { background: url('Fonts/f.ttf'); }
    </style><p style="background:url(../Images/inline.png)">x</p>"#;
        let out = rewrite_css_urls(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(out.contains("bookshelf://res/OPS/Images/bg.jpg"), "{out}");
        assert!(
            out.contains("bookshelf://res/OPS/Text/Fonts/f.ttf"),
            "{out}"
        );
        assert!(
            out.contains("bookshelf://res/OPS/Images/inline.png"),
            "{out}"
        );
        assert!(!out.contains("@import"), "远程样式表要清掉：{out}");
        assert!(out.contains("font-family"), "正文 CSS 不能被删：{out}");
    }

    #[test]
    fn css_keeps_absolute_and_data_urls() {
        let html = r#"<style>a{background:url(http://x/y.png)}b{background:url(data:image/png;base64,AA)}</style>"#;
        let out = rewrite_css_urls(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(out.contains("url(http://x/y.png)"), "{out}");
        assert!(out.contains("url(data:image/png;base64,AA)"), "{out}");
    }

    /// 内联样式写在 `style="…"` 里，改写后不能再插双引号，否则属性被截断。
    #[test]
    fn inline_style_rewrite_does_not_nest_quotes() {
        let html = r#"<p style="background:url('Images/bg.png') no-repeat">x</p>"#;
        let out = rewrite_css_urls(html, "OPS/Text/ch1.xhtml", DEFAULT_RES_PREFIX);
        assert!(
            out.contains("bookshelf://res/OPS/Text/Images/bg.png"),
            "{out}"
        );
        assert!(!out.contains("url(\""), "不能出现双引号包裹：{out}");
        // 属性仍是完整一段，标签结构没被拆开
        assert!(out.starts_with("<p style=\""), "{out}");
        assert!(out.ends_with("\">x</p>"), "{out}");
    }
}

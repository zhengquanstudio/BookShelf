//! 文本小工具：HTML 反转义、去标签、百分号解码、扩展名切分。
//!
//! 这几件事以前在 `meta_fetch` / `parser::epub` / `opf` / `mobi` / `naming` 里各写一份，
//! 结果行为不一致：`&nbsp;` 只有一份处理、`%` 解码只有一份做了字符边界保护（另一份
//! 在 `&s[i+1..i+3]` 上遇到多字节字符会直接 panic）。统一到这一处。

/// 反转义常见的 HTML 实体。顺序有讲究：`&amp;` 先做会把 `&amp;lt;` 变成 `<`。
pub fn unescape_html(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

/// 去掉 HTML/XML 标签，反转义实体，把连续空白压成一个空格并 trim。
pub fn strip_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let text = unescape_html(&out);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 百分号解码。按字节处理，`%` 后面不是两位十六进制就原样保留。
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 按字节上限安全截断 UTF-8：`max_bytes` 落在多字节字符中间时回退到上一个字符边界，
/// 绝不 panic、绝不产出非法 UTF-8。字节数未超上限时原样返回。
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// `truncate_utf8` 的拥有版本。
pub fn truncate_utf8_owned(s: &str, max_bytes: usize) -> String {
    truncate_utf8(s, max_bytes).to_string()
}

/// 切扩展名：`(stem, ext)`，`ext` 含点；不像扩展名（>5 位 / 非 ASCII 字母数字 / 开头就是点）就返回 `(name, "")`。
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => {
            let ext = &name[i + 1..];
            if ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
                (&name[..i], &name[i..])
            } else {
                (name, "")
            }
        }
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_entities_in_one_pass() {
        assert_eq!(unescape_html("a &amp;lt; b"), "a &lt; b");
        assert_eq!(unescape_html("&nbsp;x&#39;y"), " x'y");
    }

    #[test]
    fn strips_tags_and_collapses_space() {
        assert_eq!(strip_tags("<b>张</b>\n 三&nbsp;李四"), "张 三 李四");
        assert_eq!(strip_tags("plain"), "plain");
        assert_eq!(strip_tags("<p></p>"), "");
    }

    #[test]
    fn percent_decode_handles_utf8_and_bad_input() {
        assert_eq!(percent_decode("Text/%E4%B8%AD.xhtml"), "Text/中.xhtml");
        assert_eq!(percent_decode("a%20b.xhtml"), "a b.xhtml");
        assert_eq!(percent_decode("plain.xhtml"), "plain.xhtml");
        // 百分号后面是多字节字符：不能 panic（旧实现按 str 切字节会炸）
        assert_eq!(percent_decode("%中文"), "%中文");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn split_ext_keeps_dotted_names_intact() {
        assert_eq!(split_ext("a.epub"), ("a", ".epub"));
        assert_eq!(split_ext("三体.VOL2.epub"), ("三体.VOL2", ".epub"));
        assert_eq!(split_ext("noext"), ("noext", ""));
        assert_eq!(split_ext(".隐藏"), (".隐藏", ""));
        assert_eq!(split_ext("bad.toolongext"), ("bad.toolongext", ""));
    }

    #[test]
    fn truncate_utf8_never_panics_on_multibyte() {
        // 中文 3 字节/字，emoji 4 字节；逐个字节位置切都不 panic 且产出合法 UTF-8
        let s = "八次危机与三农问题";
        for n in 0..=s.len() {
            let t = truncate_utf8(s, n);
            assert!(t.len() <= n);
            assert!(std::str::from_utf8(t.as_bytes()).is_ok());
            assert!(s.starts_with(t));
        }
        // 原 400 字节 panic 场景：第 400 字节落在「次」字（398..401）中间
        let long = "温铁军八次危机".repeat(40); // 8 字 × 40 = 320 字节，不够，再加
        let long = format!("{long}{}", "与三农".repeat(60)); // 补齐超 400 字节
        assert!(long.len() > 400);
        // 第 400 字节不在字符边界时回退到 399，但绝不 panic、产出合法 UTF-8
        let t = truncate_utf8(&long, 400);
        assert!(t.len() <= 400);
        assert!(long.is_char_boundary(t.len()));
        assert!(std::str::from_utf8(t.as_bytes()).is_ok());
        assert!(long.starts_with(t));
    }

    #[test]
    fn truncate_utf8_owned_and_under_limit() {
        assert_eq!(truncate_utf8("短", 100), "短");
        assert_eq!(truncate_utf8_owned("中文emoji😀", 6), "中文");
    }
}

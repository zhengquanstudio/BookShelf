//! 0.1.78：EPUB 正文版权页 / CIP 页解析（纯本地、不联网）。
//!
//! 扫描入库只读 OPF 的 `<dc:*>` metadata；书名页之后的版权页里往往还有
//! ISBN、出版方、出版年，且比 OPF 更全。这里只读 EPUB 包里**前若干个**
//! XHTML 文档，把标签去掉后抽字段，作为 `meta_source = copyright-page`
//! 的候选（置信度 85，高于 embedded 的 80）。
//!
//! 刻意不写 regex 依赖：字段形态有限，用字符扫描更可控，也方便单测。

use anyhow::{Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// 版权页抽出来的候选。所有字段都可能是空的；`matched` 表示确实命中了版权页特征。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CopyrightInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    pub translator: Option<String>,
    pub isbn: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub matched: bool,
    pub excerpt: String,
    pub scanned_files: usize,
}

/// 单章文本上限，防止一本异常大的 EPUB 把内存吃满。
const MAX_CHAPTER_BYTES: usize = 512 * 1024;
/// 最多看前 N 个 XHTML；版权页几乎总在书前部。
const MAX_FILES: usize = 12;
/// 命中片段展示长度。
const EXCERPT_CHARS: usize = 160;

/// 从一段纯文本里抽版权页字段。公开出来便于单测，不依赖 zip。
pub fn parse_copyright_text(text: &str) -> CopyrightInfo {
    let mut out = CopyrightInfo::default();
    let flat = squash_space(text);
    let lower = flat.to_ascii_lowercase();
    out.matched = [
        "图书在版编目",
        "cip",
        "版权所有",
        "copyright",
        "isbn",
        "出版社",
        "出版发行",
    ]
    .iter()
    .any(|k| lower.contains(k));
    if !out.matched {
        return out;
    }
    out.excerpt = flat.chars().take(EXCERPT_CHARS).collect();
    let (cip_title, cip_author, cip_translator) = find_cip_credits(&flat);
    out.title = cip_title.or_else(|| find_labeled(&flat, &["书名：", "书名:"], 120));
    out.author = cip_author.or_else(|| find_labeled(&flat, &["作者：", "作者:"], 80));
    out.translator = cip_translator.or_else(|| find_labeled(&flat, &["译者：", "译者:"], 80));
    out.isbn = find_isbn(&flat);
    out.publisher = find_publisher(&flat);
    out.publish_date = find_year(&flat);
    out
}

/// 从 EPUB 包里读前若干个 XHTML，拼起来抽字段。
pub fn scan_epub_copyright(path: &Path) -> Result<CopyrightInfo> {
    let file = File::open(path).with_context(|| format!("打开 EPUB 失败: {}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).with_context(|| "不是有效的 EPUB(zip) 包")?;
    let mut names: Vec<(usize, String)> = Vec::new();
    for i in 0..zip.len() {
        let name = match zip.by_index(i) {
            Ok(f) => f.name().to_string(),
            Err(_) => continue,
        };
        let l = name.to_ascii_lowercase();
        if l.ends_with(".xhtml") || l.ends_with(".html") || l.ends_with(".htm") {
            names.push((i, name));
        }
    }
    // zip 内顺序不保证是阅读顺序；按文件名排序后取前 N 个，命中率足够且不解析 OPF。
    names.sort_by(|a, b| a.1.cmp(&b.1));
    let mut buf = String::new();
    let mut scanned = 0usize;
    for (idx, _) in names.iter().take(MAX_FILES) {
        let mut f = match zip.by_index(*idx) {
            Ok(f) => f,
            Err(_) => continue,
        };
        let mut raw = Vec::new();
        let _ = f.read_to_end(&mut raw);
        // 大章节只取前一段，版权页本来就在文档开头
        raw.truncate(MAX_CHAPTER_BYTES);
        buf.push_str(&strip_tags(&String::from_utf8_lossy(&raw)));
        buf.push('\n');
        scanned += 1;
    }
    let mut info = parse_copyright_text(&buf);
    info.scanned_files = scanned;
    Ok(info)
}

/// 去标签 + 常见实体；顺手压掉 script/style 内容。
fn strip_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut skip = false;
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '<' {
            in_tag = true;
            // 判定开始标签名，script / style 整段跳过
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut name = String::new();
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '!' || chars[j] == '/')
            {
                name.push(chars[j].to_ascii_lowercase());
                j += 1;
            }
            if name.starts_with("script") || name.starts_with("style") {
                skip = true;
            } else if name.starts_with("/script") || name.starts_with("/style") {
                skip = false;
            }
            i += 1;
            continue;
        }
        if c == '>' {
            in_tag = false;
            i += 1;
            continue;
        }
        if !in_tag && !skip {
            out.push(c);
        }
        i += 1;
    }
    // 常见实体；不追求完整 HTML 实体表，够版权页用
    for (from, to) in [
        ("&nbsp;", " "),
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&mdash;", "—"),
        ("&copy;", "©"),
    ] {
        out = out.replace(from, to);
    }
    out
}

fn squash_space(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_string()
}

/// 找 "ISBN ..." 后面的号码，交给 `isbn::normalize_isbn` 校验（含校验位）。
fn find_isbn(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let chars: Vec<char> = text.chars().collect();
    let lower_chars: Vec<char> = lower.chars().collect();
    let mut start = 0usize;
    while let Some(rel) = find_from(&lower_chars, "isbn", start) {
        let mut i = rel + 4;
        // 跳过 "ISBN-13:" / "ISBN 978-" 之类分隔
        while i < chars.len() && !chars[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let mut raw = String::new();
        while i < chars.len() {
            let c = chars[i];
            if c.is_ascii_digit() || c == '-' || c == ' ' || c == 'X' || c == 'x' {
                raw.push(c);
                i += 1;
                if raw.chars().filter(|d| d.is_ascii_digit()).count() > 13 {
                    break;
                }
            } else {
                break;
            }
        }
        if let Some(v) = crate::isbn::normalize_isbn(&raw) {
            return Some(v);
        }
        start = rel + 4;
    }
    None
}

fn find_from(hay: &[char], needle: &str, from: usize) -> Option<usize> {
    let n: Vec<char> = needle.chars().collect();
    if n.is_empty() || from >= hay.len() {
        return None;
    }
    (from..=hay.len().saturating_sub(n.len())).find(|&i| hay[i..i + n.len()] == n[..])
}

/// 中文出版方：取「出版社 / 出版公司 / 书局 / 出版发行」前缀，最多 20 字。
fn find_publisher(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let suffixes = ["出版社", "出版公司", "出版发行", "书局", "出版集团"];
    for suffix in suffixes {
        let s: Vec<char> = suffix.chars().collect();
        if let Some(pos) = find_from(&chars, suffix, 0) {
            let end = pos + s.len();
            let mut begin = pos;
            let mut count = 0;
            while begin > 0 && count < 20 {
                let c = chars[begin - 1];
                if c.is_whitespace() || "，,。；;：:（）()[]【】|/\\·—-".contains(c) {
                    break;
                }
                begin -= 1;
                count += 1;
            }
            let name: String = chars[begin..end].iter().collect();
            let name = name.trim().to_string();
            if name.chars().count() >= 2 {
                return Some(name);
            }
        }
    }
    // 英文 "Published by XXX"（取到句读或 40 字符）
    let lower = text.to_ascii_lowercase();
    if let Some(p) = lower.find("published by") {
        let rest: String = text.chars().skip(p + 12).take(60).collect();
        let name = rest
            .split(['.', ',', '\n'])
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if name.len() >= 2 {
            return Some(name);
        }
    }
    None
}

/// 出版年：优先「2020年3月」→ 2020-03；否则 ©/出版 附近的 19xx/20xx → YYYY。
/// 不伪造精度：只到年份或年月，绝不补成 YYYY-MM-DD。
fn find_year(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len().saturating_sub(3) {
        if !chars[i].is_ascii_digit() {
            continue;
        }
        let y: String = chars[i..(i + 4).min(chars.len())].iter().collect();
        if y.len() != 4 || !y.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let n: i32 = y.parse().unwrap_or(0);
        if !(1900..=2099).contains(&n) {
            continue;
        }
        if i + 4 < chars.len() && chars[i + 4] == '年' {
            // 年月：2020年3月 → 2020-03
            let mut j = i + 5;
            let mut m = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() && m.len() < 2 {
                m.push(chars[j]);
                j += 1;
            }
            if j < chars.len() && chars[j] == '月' && !m.is_empty() {
                let mm = m.parse::<u32>().unwrap_or(0);
                if (1..=12).contains(&mm) {
                    return Some(format!("{y}-{mm:02}"));
                }
            }
            return Some(y);
        }
        // 前面 12 个字符里有 © / copyright / 出版 就算出版年
        let before: String = chars[i.saturating_sub(12)..i].iter().collect();
        let b = before.to_ascii_lowercase();
        if b.contains('©') || b.contains("copyright") || b.contains("出版") {
            return Some(y);
        }
    }
    None
}

fn clean_credit(value: &str, max_len: usize) -> Option<String> {
    let value = value
        .trim_matches(|c: char| c.is_whitespace() || "，,。；;：:（）()[]【】.—-·".contains(c))
        .trim();
    if value.is_empty() || value.chars().count() > max_len {
        None
    } else {
        Some(value.to_string())
    }
}

/// 「书名：某某 / 作者：某某」常见于普通版权页；到下一个字段或句读为止。
fn find_labeled(text: &str, labels: &[&str], max_len: usize) -> Option<String> {
    for label in labels {
        let Some(pos) = text.find(label) else {
            continue;
        };
        let rest = &text[pos + label.len()..];
        let end = rest
            .char_indices()
            .find(|(_, c)| matches!(c, '\n' | '\r' | '。' | '；' | ';' | '，' | ',' | '/'))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let value = rest[..end].trim();
        // 空格后的「译者 / 出版社 / ISBN」是下一字段，不是人名的一部分。
        let value = [" 译者", " 作者", " 出版社", " ISBN", " 出版"]
            .iter()
            .find_map(|mark| value.find(mark).map(|i| &value[..i]))
            .unwrap_or(value);
        if let Some(value) = clean_credit(value, max_len) {
            return Some(value);
        }
    }
    None
}

/// CIP 典型格式：「三体 / 刘慈欣著；王某某译」。只有明确命中 CIP 才采用，
/// 避免把正文里任意的「甲 / 乙」当成书名和作者。
fn find_cip_credits(text: &str) -> (Option<String>, Option<String>, Option<String>) {
    let Some(start) = text.find("图书在版编目") else {
        return (None, None, None);
    };
    let mut tail = &text[start..];
    if let Some(pos) = tail.find("数据") {
        tail = &tail[pos + "数据".len()..];
    }
    let Some(slash) = tail.find('/') else {
        return (None, None, None);
    };
    let title = clean_credit(&tail[..slash], 120);
    let credits = tail[slash + 1..]
        .split("ISBN")
        .next()
        .unwrap_or("")
        .chars()
        .take(160)
        .collect::<String>();
    let author = credits
        .split_once("著")
        .and_then(|(name, _)| clean_credit(name, 80));
    let translator = credits.split_once('译').and_then(|(before, _)| {
        let name = before
            .rsplit(|c: char| c.is_whitespace() || "，,。；;：:（）()[]【】".contains(c))
            .next()
            .unwrap_or("");
        clean_credit(name.trim_end_matches('著'), 80)
    });
    (title, author, translator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cip_page() {
        // 用真实校验位，别拿手编的号骗 normalize_isbn
        let check = crate::isbn::isbn13_check_digit("978753660000").unwrap();
        let t = format!(
            "图书在版编目（CIP）数据\n\
             三体 / 刘慈欣著；王某某译 . — 重庆：重庆出版社，2006年5月\n\
             ISBN 978-7-5366-0000-{check}\n\
             Ⅰ. 三… Ⅱ. 刘… Ⅲ. 科学幻想小说 Ⅳ. I247.55"
        );
        let i = parse_copyright_text(&t);
        assert!(i.matched);
        assert_eq!(i.title.as_deref(), Some("三体"));
        assert_eq!(i.author.as_deref(), Some("刘慈欣"));
        assert_eq!(i.translator.as_deref(), Some("王某某"));
        assert_eq!(i.publisher.as_deref(), Some("重庆出版社"));
        assert_eq!(i.publish_date.as_deref(), Some("2006-05"));
        assert_eq!(
            i.isbn.as_deref(),
            Some(format!("978753660000{check}").as_str())
        );
    }

    #[test]
    fn plain_page_is_not_matched() {
        let i = parse_copyright_text("第一章 深夜的图书馆\n他推开门，灯还亮着。");
        assert!(!i.matched);
        assert!(i.isbn.is_none());
    }

    #[test]
    fn english_copyright_year() {
        let i = parse_copyright_text("Copyright © 2019 by Someone. Published by Example Press.");
        assert!(i.matched);
        assert_eq!(i.publish_date.as_deref(), Some("2019"));
        assert_eq!(i.publisher.as_deref(), Some("Example Press"));
    }

    #[test]
    fn strip_tags_removes_markup_but_keeps_text() {
        let s = "<p>ISBN <b>978-7-5366-0000-1</b></p><script>bad()</script>";
        assert_eq!(strip_tags(s), "ISBN 978-7-5366-0000-1");
    }
}

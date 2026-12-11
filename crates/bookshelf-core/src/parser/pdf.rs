//! PDF 元数据解析（R4-03）：只读文档信息字典，不做正文渲染。
//!
//! 版式渲染（分页、缩放、文本层）是 R8-01 的事，这里只负责回答"这本书叫什么、
//! 谁写的、多少页"，让 PDF 在书架里不再是"无标题记录"。
//!
//! 实现取向：不引入 PDF 引擎，直接扫原始字节里的 `/Info` 键值。
//! 绝大多数 PDF 的 Info 字典是未压缩的明文，够用；加密/压缩的会降级为文件名。

use crate::model::{BookFormat, BookManifest, LocatorScheme, Metadata};
use crate::parser::{fallback, EbookParser, FileFormat, ParsedContent};
use anyhow::Result;
use std::path::Path;

pub struct PdfParser;

impl EbookParser for PdfParser {
    fn name(&self) -> &'static str {
        "pdf-info"
    }

    fn supports(&self, ext: &str) -> bool {
        ext == "pdf"
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        vec![FileFormat::Pdf]
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        // R8 A4：只取元数据却要整份读，先卡 1 GB，别为了个标题把内存吃光
        let bytes = crate::limits::read_file(path, crate::limits::MAX_FILE_BYTES)?;
        let title = info_value(&bytes, "/Title");
        let author = info_value(&bytes, "/Author");
        let subject = info_value(&bytes, "/Subject");
        let keywords = info_value(&bytes, "/Keywords");
        let date = info_value(&bytes, "/CreationDate").and_then(|d| pdf_date(&d));
        let producer = info_value(&bytes, "/Producer");
        let page_count = count_pages(&bytes);

        // 文件名兜底：信息字典里经常是空串（`/Title()`），别把整串文件名当书名
        let mut fallback_manifest = fallback::FallbackParser.parse(path)?;
        fallback_manifest.warnings.clear();
        let file_meta = fallback_manifest.metadata;

        let has_info = title.is_some() || author.is_some();
        let mut manifest = BookManifest {
            format: BookFormat::Pdf,
            path: path.display().to_string(),
            metadata: Metadata {
                title: title.clone().or(file_meta.title),
                author_raw: author.clone().or(file_meta.author_raw),
                publish_date: date,
                description: subject.clone().or_else(|| keywords.clone()),
                page_count,
                meta_source: Some(if has_info {
                    "pdf-info".into()
                } else {
                    "filename".into()
                }),
                confidence: if has_info { 60.0 } else { 35.0 },
                ..Default::default()
            },
            locator_scheme: LocatorScheme::Page,
            ..Default::default()
        };
        if let Some(p) = producer {
            manifest.extra.insert("producer".into(), p);
        }
        manifest
            .extra
            .insert("pages".into(), page_count.unwrap_or(0).to_string());
        if title.is_none() {
            manifest
                .warnings
                .push("PDF 信息字典里没有标题，已用文件名".into());
        }
        Ok(ParsedContent::from_manifest(manifest))
    }
}

/// 在原始字节里找 `/Key (...)` 或 `/Key <hex>`。返回已解码的字符串。
fn info_value(bytes: &[u8], key: &str) -> Option<String> {
    let mut from = 0usize;
    while let Some(pos) = find_bytes(&bytes[from..], key.as_bytes()) {
        let start = from + pos + key.len();
        let mut i = start;
        // 键后允许空白，然后必须是字符串起始
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        match bytes.get(i) {
            Some(b'(') => {
                if let Some((raw, _end)) = literal_string(bytes, i) {
                    let text = decode_pdf_string(&raw);
                    if !text.trim().is_empty() {
                        return Some(text.trim().to_string());
                    }
                }
            }
            Some(b'<') => {
                // 排除字典 `<<` 和十六进制以外的情况
                if bytes.get(i + 1) != Some(&b'<') {
                    if let Some((raw, _end)) = hex_string(bytes, i) {
                        let text = decode_pdf_string(&raw);
                        if !text.trim().is_empty() {
                            return Some(text.trim().to_string());
                        }
                    }
                }
            }
            _ => {}
        }
        from = start;
    }
    None
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 解析 `(...)`，处理 `\(` `\)` `\\` `\n` `\r` `\t` `\ooo` 与嵌套括号。
fn literal_string(bytes: &[u8], open: usize) -> Option<(Vec<u8>, usize)> {
    let mut depth = 0usize;
    let mut out = Vec::new();
    let mut i = open;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'(' => {
                depth += 1;
                if depth > 1 {
                    out.push(b);
                }
                i += 1;
            }
            b')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 {
                    return Some((out, i + 1));
                }
                out.push(b);
                i += 1;
            }
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'(' | b')' | b'\\' => out.push(esc),
                    b'0'..=b'7' => {
                        // 最多三位八进制
                        let mut value = (esc - b'0') as u32;
                        for _ in 0..2 {
                            match bytes.get(i + 1) {
                                Some(c @ b'0'..=b'7') => {
                                    value = value * 8 + (*c - b'0') as u32;
                                    i += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push(value as u8);
                    }
                    b'\r' => {
                        if bytes.get(i + 1) == Some(&b'\n') {
                            i += 1;
                        }
                    }
                    b'\n' => {}
                    other => out.push(other),
                }
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    None
}

/// 解析 `<...>` 十六进制串，忽略空白。
fn hex_string(bytes: &[u8], open: usize) -> Option<(Vec<u8>, usize)> {
    let mut hex = Vec::with_capacity(64);
    let mut i = open + 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'>' {
            if hex.len() % 2 == 1 {
                hex.push(b'0');
            }
            let mut out = Vec::with_capacity(hex.len() / 2);
            for pair in hex.chunks(2) {
                let s = std::str::from_utf8(pair).ok()?;
                out.push(u8::from_str_radix(s, 16).ok()?);
            }
            return Some((out, i + 1));
        }
        if !b.is_ascii_whitespace() {
            hex.push(b);
        }
        i += 1;
    }
    None
}

/// PDF 字符串解码：UTF-16BE（含 BOM 或奇数高位）→ UTF-8 → Latin-1。
fn decode_pdf_string(raw: &[u8]) -> String {
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let mut s = String::new();
        let mut i = 2;
        while i + 1 < raw.len() {
            let ch = u16::from_be_bytes([raw[i], raw[i + 1]]);
            s.push(char::from_u32(ch as u32).unwrap_or('\u{fffd}'));
            i += 2;
        }
        return s;
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        if !s.contains('\u{fffd}') {
            return s.to_string();
        }
    }
    raw.iter()
        .map(|&b| {
            if b.is_ascii() {
                b as char
            } else {
                char::from_u32(b as u32).unwrap_or(' ')
            }
        })
        .collect()
}

/// `D:20200102...` → `2020-01-02`。
fn pdf_date(raw: &str) -> Option<String> {
    let digits: String = raw
        .trim_start_matches("D:")
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    let d = digits.replace('-', "");
    if d.len() >= 8 {
        let (y, m, day) = (&d[0..4], &d[4..6], &d[6..8]);
        return Some(format!("{y}-{m}-{day}"));
    }
    None
}

/// 数页面对象：`/Type /Page`（但排除 `/Pages`）。
fn count_pages(bytes: &[u8]) -> Option<i64> {
    let key = b"/Type";
    let mut count = 0i64;
    let mut from = 0usize;
    while let Some(pos) = find_bytes(&bytes[from..], key) {
        let mut i = from + pos + key.len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes[i..].starts_with(b"/Page") {
            let after = bytes.get(i + 5).copied();
            if after != Some(b's') {
                count += 1;
            }
        }
        from = i;
    }
    (count > 0).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "%PDF-1.4
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [3 0 R] /Count 2 >>
endobj
3 0 obj
<< /Type /Page /Parent 2 0 R >>
endobj
5 0 obj
<< /Title (The Tempest) /Author (William Shakespeare) /CreationDate (D:16230101) >>
endobj
trailer
<< /Info 5 0 R >>
%%EOF";

    #[test]
    fn reads_info_dictionary_and_pages() {
        let dir = std::env::temp_dir().join("bookshelf-pdf-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pdf");
        std::fs::write(&path, SAMPLE).unwrap();

        let m = PdfParser.parse(&path).unwrap();
        assert_eq!(m.metadata.title.as_deref(), Some("The Tempest"));
        assert_eq!(
            m.metadata.author_raw.as_deref(),
            Some("William Shakespeare")
        );
        assert_eq!(m.metadata.publish_date.as_deref(), Some("1623-01-01"));
        assert_eq!(m.metadata.page_count, Some(1));
        assert_eq!(m.metadata.meta_source.as_deref(), Some("pdf-info"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_utf16_and_escapes() {
        assert_eq!(decode_pdf_string(&[0xFE, 0xFF, 0x4E, 0x66]), "书");
        let (raw, end) = literal_string(b"(A\\(B\\))", 0).unwrap();
        assert_eq!(decode_pdf_string(&raw), "A(B)");
        assert_eq!(end, 8);
    }
}

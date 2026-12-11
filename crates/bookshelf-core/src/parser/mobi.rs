//! MOBI / AZW3 元数据解析（R4-03）：读 PalmDOC + MOBI 头与 EXTH 块。
//!
//! 只做元数据：书名、作者、出版社、简介、ISBN、语言、出版日期。
//! 正文抽取（KF8 的 XHTML 记录）留给 R8-02；这里保证这类书在书架里
//! 不是"无标题、无作者"的记录。

use crate::model::{BookFormat, BookManifest, LocatorScheme, Metadata};
use crate::parser::{fallback, EbookParser, FileFormat, ParsedContent};
use anyhow::{bail, Result};
use std::path::Path;

pub struct MobiParser;

impl EbookParser for MobiParser {
    fn name(&self) -> &'static str {
        "mobi-exth"
    }

    fn supports(&self, ext: &str) -> bool {
        matches!(ext, "mobi" | "azw3" | "azw" | "kf8" | "prc")
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        vec![FileFormat::Mobi, FileFormat::Azw3]
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        // B-18：以前直接 `std::fs::read` —— 这是唯一绕过 limits 的解析入口，
        // 一个几百 MB 的假 mobi 就能把内存吃干。和 pdf.rs 一样走限额读取。
        let bytes = crate::limits::read_file(path, crate::limits::MAX_FILE_BYTES)?;
        let rec0 = record0(&bytes)?;
        let meta = read_meta(rec0)?;
        // 文件名兜底：`作者 - 书名` 拆分，容器里缺字段时用得上
        let mut fallback_manifest = fallback::FallbackParser.parse(path)?;
        fallback_manifest.warnings.clear();
        let file_meta = fallback_manifest.metadata;

        let has_exth = !meta.exth.is_empty();
        let mut manifest = BookManifest {
            format: if matches!(
                path.extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "azw3" | "azw" | "kf8"
            ) {
                BookFormat::Azw3
            } else {
                BookFormat::Mobi
            },
            path: path.display().to_string(),
            metadata: Metadata {
                title: meta
                    .exth
                    .get(&503)
                    .cloned()
                    .or(meta.title.clone())
                    .or(file_meta.title),
                author_raw: meta.exth.get(&100).cloned().or(file_meta.author_raw),
                publisher: meta.exth.get(&101).cloned(),
                description: meta.exth.get(&103).cloned(),
                isbn: meta.exth.get(&104).cloned(),
                publish_date: meta.exth.get(&106).cloned(),
                language: meta
                    .exth
                    .get(&524)
                    .filter(|l| l.as_str() != "und")
                    .cloned()
                    .or(meta.locale.clone()),
                meta_source: Some(if has_exth {
                    "mobi-exth".into()
                } else {
                    "filename".into()
                }),
                confidence: if has_exth { 65.0 } else { 35.0 },
                ..Default::default()
            },
            locator_scheme: LocatorScheme::Cfi,
            ..Default::default()
        };
        for (k, v) in &meta.exth {
            manifest.extra.insert(format!("exth:{k}"), v.clone());
        }
        if meta.title.is_none() {
            manifest
                .warnings
                .push("MOBI 头里没有书名，已用文件名".into());
        }
        Ok(ParsedContent::from_manifest(manifest))
    }
}

struct MobiMeta {
    title: Option<String>,
    locale: Option<String>,
    /// EXTH 记录，键是类型号（100 作者 / 101 出版社 / 103 简介 / 104 ISBN / 106 日期 / 524 语言）
    exth: std::collections::BTreeMap<u32, String>,
}

/// 取记录 0（PalmDB 头 + 记录偏移表）。
fn record0(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.len() < 86 {
        bail!("文件太小，不像 MOBI");
    }
    let magic = &bytes[60..68];
    if magic != b"BOOKMOBI" && magic != b"TEXtREAd" {
        bail!("不是 PalmDB/MOBI 容器");
    }
    let num_records = u16::from_be_bytes([bytes[76], bytes[77]]) as usize;
    if num_records == 0 {
        bail!("MOBI 记录数为 0");
    }
    let off = u32::from_be_bytes([bytes[78], bytes[79], bytes[80], bytes[81]]) as usize;
    if off >= bytes.len() {
        bail!("记录 0 偏移越界");
    }
    Ok(&bytes[off..])
}

fn u32_at(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let slice = bytes.get(off..end)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_meta(rec0: &[u8]) -> Result<MobiMeta> {
    // PalmDOC 头 16 字节，其后是 MOBI 头
    let mobi_off = 16;
    if rec0.len() < mobi_off + 8 || &rec0[mobi_off..mobi_off + 4] != b"MOBI" {
        // 老式纯 PalmDOC：没有元数据，交给文件名
        return Ok(MobiMeta {
            title: None,
            locale: None,
            exth: Default::default(),
        });
    }
    let header_len = u32_at(rec0, mobi_off + 4).unwrap_or(0) as usize;
    let encoding = u32_at(rec0, mobi_off + 0x0C).unwrap_or(1252);
    let name_off = u32_at(rec0, mobi_off + 0x44).unwrap_or(0) as usize;
    let name_len = u32_at(rec0, mobi_off + 0x48).unwrap_or(0) as usize;
    let locale_raw = u32_at(rec0, mobi_off + 0x4C).unwrap_or(0);

    let mut title = None;
    if name_len > 0 && name_off + name_len <= rec0.len() {
        let raw = &rec0[name_off..name_off + name_len];
        let decoded = decode_text(raw, encoding);
        if !decoded.trim().is_empty() {
            title = Some(decoded.trim().to_string());
        }
    }

    let mut exth = std::collections::BTreeMap::new();
    let exth_flags = u32_at(rec0, mobi_off + 0x80).unwrap_or(0);
    // 规范说 EXTH 存在时 EXTH flags 的 0x40 位应置位，但 calibre 等工具
    // 生成的 MOBI 经常带着完整 EXTH 却把 flags 写成 0，所以再按标识符兜底。
    let start = mobi_off + header_len;
    if header_len >= 0x80 {
        if let Some(block) = rec0.get(start..) {
            if exth_flags & 0x40 != 0 || block.starts_with(b"EXTH") {
                exth = parse_exth(block);
            }
        }
    }

    Ok(MobiMeta {
        title,
        locale: locale_tag(locale_raw),
        exth,
    })
}

/// EXTH 块：`EXTH` + 长度 + 条数 + 若干 (类型, 长度, 数据)。
fn parse_exth(block: &[u8]) -> std::collections::BTreeMap<u32, String> {
    let mut out = std::collections::BTreeMap::new();
    if block.len() < 12 || &block[0..4] != b"EXTH" {
        return out;
    }
    let count = u32_at(block, 8).unwrap_or(0) as usize;
    let mut i = 12usize;
    for _ in 0..count {
        let (Some(kind), Some(len)) = (u32_at(block, i), u32_at(block, i + 4)) else {
            break;
        };
        if len < 8 {
            break;
        }
        let data_start = i + 8;
        let data_end = i + len as usize;
        if data_end > block.len() {
            break;
        }
        let text = String::from_utf8_lossy(&block[data_start..data_end])
            .trim()
            .to_string();
        if !text.is_empty() && !out.contains_key(&kind) {
            out.insert(kind, text);
        }
        i = data_end;
    }
    out
}

fn decode_text(raw: &[u8], encoding: u32) -> String {
    if encoding == 65001 {
        return String::from_utf8_lossy(raw).to_string();
    }
    let (text, _, _) = encoding_rs::WINDOWS_1252.decode(raw);
    text.into_owned()
}

/// MOBI locale 是 Windows LCID，取常见语言。
fn locale_tag(lcid: u32) -> Option<String> {
    let lang = (lcid & 0xFFFF) as u16;
    let tag = match lang {
        0x0804 | 0x1004 => "zh-CN",
        0x0404 | 0x0C04 | 0x1404 => "zh-TW",
        0x0409 | 0x0809 | 0x0C09 => "en",
        0x0411 => "ja",
        0x0412 => "ko",
        0x0407 | 0x0807 => "de",
        0x040C | 0x080C => "fr",
        0x0419 => "ru",
        0x041A => "hr",
        0x0416 | 0x0816 => "pt",
        0x040A => "es",
        0x0410 | 0x0810 => "it",
        0x0413 => "nl",
        _ => return None,
    };
    Some(tag.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mobi(title: &str, author: &str) -> Vec<u8> {
        // record0：PalmDOC 16 + MOBI 头 232 + EXTH + 书名
        let header_len = 232usize;
        let exth_len = 12 + 8 + author.len();
        let name_off = 16 + header_len + exth_len + 4;
        let mut rec0 = vec![0u8; 16];
        rec0.extend_from_slice(b"MOBI");
        rec0.extend_from_slice(&(header_len as u32).to_be_bytes());
        rec0.extend_from_slice(&2u32.to_be_bytes()); // mobi type
        rec0.extend_from_slice(&65001u32.to_be_bytes()); // UTF-8
        rec0.extend_from_slice(&0u32.to_be_bytes());
        rec0.extend_from_slice(&0u32.to_be_bytes());
        while rec0.len() < 16 + 0x44 {
            rec0.push(0);
        }
        rec0.extend_from_slice(&(name_off as u32).to_be_bytes());
        rec0.extend_from_slice(&(title.len() as u32).to_be_bytes());
        rec0.extend_from_slice(&0x0804u32.to_be_bytes()); // zh-CN
        while rec0.len() < 16 + 0x80 {
            rec0.push(0);
        }
        rec0.extend_from_slice(&0x40u32.to_be_bytes()); // 有 EXTH
        while rec0.len() < 16 + header_len {
            rec0.push(0);
        }
        // EXTH
        rec0.extend_from_slice(b"EXTH");
        rec0.extend_from_slice(&(exth_len as u32).to_be_bytes());
        rec0.extend_from_slice(&1u32.to_be_bytes());
        rec0.extend_from_slice(&100u32.to_be_bytes());
        rec0.extend_from_slice(&((author.len() + 8) as u32).to_be_bytes());
        rec0.extend_from_slice(author.as_bytes());
        rec0.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(rec0.len(), name_off);
        rec0.extend_from_slice(title.as_bytes());

        // PalmDB 头 + 1 条记录
        let mut file = vec![0u8; 78];
        file[60..68].copy_from_slice(b"BOOKMOBI");
        file[76..78].copy_from_slice(&1u16.to_be_bytes());
        file.extend_from_slice(&86u32.to_be_bytes());
        file.extend_from_slice(&0u32.to_be_bytes());
        assert_eq!(file.len(), 86);
        file.extend_from_slice(&rec0);
        file
    }

    #[test]
    fn reads_title_author_language() {
        let dir = std::env::temp_dir().join("bookshelf-mobi-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mobi");
        std::fs::write(&path, build_mobi("人间失格", "太宰治")).unwrap();

        let m = MobiParser.parse(&path).unwrap();
        assert_eq!(m.metadata.title.as_deref(), Some("人间失格"));
        assert_eq!(m.metadata.author_raw.as_deref(), Some("太宰治"));
        assert_eq!(m.metadata.language.as_deref(), Some("zh-CN"));
        assert_eq!(m.metadata.meta_source.as_deref(), Some("mobi-exth"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

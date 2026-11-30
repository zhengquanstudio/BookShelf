//! TXT / Markdown 解析：按编码嗅探读取，切成章节，输出字符偏移定位。
//!
//! TXT 的中文编码很杂（GB18030 / GBK / UTF-8 / UTF-16），这里用 `encoding_rs`
//! 在三种最常见的编码间做嗅探，失败就退回 UTF-8 lossy 并记 warning。

use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata};
use crate::parser::EbookParser;
use anyhow::{Context, Result};
use std::path::Path;

pub struct TextParser;

impl EbookParser for TextParser {
    fn name(&self) -> &'static str {
        "text"
    }

    fn supports(&self, ext: &str) -> bool {
        matches!(ext, "txt" | "md" | "markdown")
    }

    fn parse(&self, path: &Path) -> Result<BookManifest> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("读取文本失败: {}", path.display()))?;
        let (text, encoding, had_errors) = decode(&bytes);
        let format = if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"))
            .unwrap_or(false)
        {
            BookFormat::Markdown
        } else {
            BookFormat::Txt
        };

        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();

        let chapters = split_chapters(&text, format);

        let mut manifest = BookManifest {
            format,
            path: path.display().to_string(),
            metadata: Metadata {
                title: Some(stem),
                meta_source: Some("embedded".into()),
                confidence: 55.0,
                ..Default::default()
            },
            chapters,
            locator_scheme: LocatorScheme::Offset,
            ..Default::default()
        };
        manifest.extra.insert("encoding".into(), encoding.to_string());
        manifest
            .extra
            .insert("chars".into(), text.chars().count().to_string());
        if had_errors {
            manifest
                .warnings
                .push("文本存在无法解码的字节，已替换为占位字符".into());
        }
        Ok(manifest)
    }
}

fn decode(bytes: &[u8]) -> (String, &'static str, bool) {
    // UTF-8 优先：BOM 或严格解码成功都认
    let utf8 = encoding_rs::UTF_8;
    let (decoded, had_errors) = utf8.decode_without_bom_handling(bytes);
    if !had_errors {
        return (decoded.into_owned(), "utf-8", false);
    }
    let gb = encoding_rs::GB18030;
    let (decoded, had_errors) = gb.decode_without_bom_handling(bytes);
    if !had_errors {
        return (decoded.into_owned(), "gb18030", false);
    }
    (
        String::from_utf8_lossy(bytes).into_owned(),
        "utf-8(lossy)",
        true,
    )
}

/// 章节切分：
/// - Markdown：按 `#` 标题切
/// - TXT：按 `第N章 / 第N回 / 序章 / 楔子` 这类行首切；识别不到就整本一章
fn split_chapters(text: &str, format: BookFormat) -> Vec<Chapter> {
    let mut chapters = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_start = 0usize;
    let mut offset = 0usize;
    let mut index = 0usize;

    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let is_heading = match format {
            BookFormat::Markdown => trimmed.starts_with('#'),
            _ => looks_like_chapter(trimmed),
        };
        if is_heading && offset > current_start {
            index += 1;
            chapters.push(Chapter {
                id: format!("ch{index}"),
                title: current_title.clone(),
                href: format!("offset:{current_start}"),
                fragment: None,
                level: 1,
            });
            current_start = offset;
        }
        if is_heading {
            current_title = Some(trimmed.trim_start_matches('#').trim().to_string());
        }
        offset += line.len();
    }
    index += 1;
    chapters.push(Chapter {
        id: format!("ch{index}"),
        title: current_title,
        href: format!("offset:{current_start}"),
        fragment: None,
        level: 1,
    });
    chapters
}

fn looks_like_chapter(line: &str) -> bool {
    let head: String = line.chars().take(24).collect();
    if head.starts_with("第") && (head.contains("章") || head.contains("回") || head.contains("节")) {
        return true;
    }
    ["序章", "楔子", "前言", "后记", "尾声", "引子"]
        .iter()
        .any(|k| head.starts_with(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_chinese_chapters() {
        let text = "第一章 起点\n正文一\n第二章 转角\n正文二\n";
        let chapters = split_chapters(text, BookFormat::Txt);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title.as_deref(), Some("第一章 起点"));
    }
}

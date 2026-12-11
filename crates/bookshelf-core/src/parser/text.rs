//! TXT / Markdown 解析：按编码嗅探读取，切成章节，输出字符偏移定位。
//!
//! TXT 的中文编码很杂（GB18030 / GBK / UTF-8 / UTF-16），这里用 `encoding_rs`
//! 在三种最常见的编码间做嗅探，失败就退回 UTF-8 lossy 并记 warning。

use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata};
use crate::parser::{EbookParser, FileFormat, ParsedContent};
use anyhow::{Context, Result};
use std::path::Path;

pub struct TxtParser;

/// 旧名称保留，避免影响已有调用方。
pub type TextParser = TxtParser;

impl EbookParser for TxtParser {
    fn name(&self) -> &'static str {
        "text"
    }

    fn supports(&self, ext: &str) -> bool {
        matches!(ext, "txt" | "md" | "markdown" | "html" | "htm" | "xhtml")
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        vec![FileFormat::Txt, FileFormat::Markdown, FileFormat::Html]
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        // 只读开头 1MB 够判编码、拿 frontmatter / <title>、切前几章；
        // 100MB 的 TXT 不必在入库时整本读一遍（正文由 textdoc 按需渲染）。
        const META_BYTES: u64 = 1024 * 1024;
        use std::io::Read;
        let mut buf = Vec::new();
        std::fs::File::open(path)
            .with_context(|| format!("读取文本失败: {}", path.display()))?
            .take(META_BYTES)
            .read_to_end(&mut buf)?;
        let (text, encoding, had_errors) = decode(&buf);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let format = match ext.as_str() {
            "md" | "markdown" => BookFormat::Markdown,
            "html" | "htm" | "xhtml" => BookFormat::Html,
            _ => BookFormat::Txt,
        };

        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();

        // Markdown 的 frontmatter、HTML 的 <title> 都比文件名靠谱
        let (hint_title, hint_author) = match format {
            BookFormat::Markdown => frontmatter(&text),
            BookFormat::Html => (html_title(&text), None),
            _ => (None, None),
        };

        let chapters = if format == BookFormat::Html {
            vec![Chapter {
                id: "ch1".into(),
                title: hint_title.clone().or_else(|| Some(stem.clone())),
                href: "html:0".into(),
                fragment: None,
                level: 1,
            }]
        } else {
            split_chapters(&text, format)
        };

        let mut manifest = BookManifest {
            format,
            path: path.display().to_string(),
            metadata: Metadata {
                title: hint_title.or(Some(stem)),
                author_raw: hint_author,
                meta_source: Some(if format == BookFormat::Txt {
                    "filename".into()
                } else {
                    "embedded".into()
                }),
                confidence: if format == BookFormat::Txt {
                    45.0
                } else {
                    60.0
                },
                ..Default::default()
            },
            chapters,
            locator_scheme: LocatorScheme::Offset,
            ..Default::default()
        };
        manifest
            .extra
            .insert("encoding".into(), encoding.to_string());
        manifest
            .extra
            .insert("chars".into(), text.chars().count().to_string());
        if had_errors {
            manifest
                .warnings
                .push("文本存在无法解码的字节，已替换为占位字符".into());
        }
        Ok(ParsedContent::from_manifest(manifest))
    }
}

/// Markdown frontmatter 里取 title / author（只认 `key: value`，不引 YAML 依赖）。
fn frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let t = text.trim_start_matches('\u{feff}');
    if !(t.starts_with("---\n") || t.starts_with("---\r\n")) {
        return (None, None);
    }
    let rest = &t[t.find('\n').map(|i| i + 1).unwrap_or(t.len())..];
    let Some(end) = rest.find("\n---").filter(|i| *i <= 8 * 1024) else {
        return (None, None);
    };
    let (mut title, mut author) = (None, None);
    for line in rest[..end].lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim().trim_matches(['"', '\'']).to_string();
        if v.is_empty() {
            continue;
        }
        match k.trim().to_ascii_lowercase().as_str() {
            "title" | "book" | "name" => title = Some(v),
            "author" | "authors" | "by" => author = Some(v),
            _ => {}
        }
    }
    (title, author)
}

/// HTML 的 `<title>`；没有就 None。
fn html_title(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let gt = lower[start..].find('>')? + start + 1;
    let close = lower[gt..].find("</title>")? + gt;
    let v = text[gt..close].trim();
    (!v.is_empty()).then(|| v.to_string())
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
    if head.starts_with("第") && (head.contains("章") || head.contains("回") || head.contains("节"))
    {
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
    fn frontmatter_reads_title_and_author() {
        let (t, a) = frontmatter("---\ntitle: \"夜航\"\nauthor: 某某\n---\n正文\n");
        assert_eq!(t.as_deref(), Some("夜航"));
        assert_eq!(a.as_deref(), Some("某某"));
        assert_eq!(frontmatter("# 没有 frontmatter"), (None, None));
    }

    #[test]
    fn html_title_picks_title_tag() {
        assert_eq!(
            html_title("<html><head><title>老文章：关于慢</title></head></html>").as_deref(),
            Some("老文章：关于慢")
        );
        assert!(html_title("<p>无标题</p>").is_none());
    }

    #[test]
    fn splits_chinese_chapters() {
        let text = "第一章 起点\n正文一\n第二章 转角\n正文二\n";
        let chapters = split_chapters(text, BookFormat::Txt);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title.as_deref(), Some("第一章 起点"));
    }
}

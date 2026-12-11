//! 降级解析器：只从文件名与文件信息产出一个可入库的记录。
//!
//! 用途有两个：
//! 1. 尚未接入的格式（PDF / MOBI / AZW3 / DOCX）先能进书架、能被整理；
//! 2. 已接入格式解析失败时兜底，避免"打不开就当没有"。

use crate::model::{BookFormat, BookManifest, LocatorScheme, Metadata};
use crate::parser::{EbookParser, FileFormat, ParsedContent};
use anyhow::Result;
use std::path::Path;

pub struct FallbackParser;

impl EbookParser for FallbackParser {
    fn name(&self) -> &'static str {
        "fallback"
    }

    fn supports(&self, _ext: &str) -> bool {
        true
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        Vec::new()
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        let format = BookFormat::from_extension(&ext);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();

        let (author, title) = split_author_title(&stem);

        let mut manifest = BookManifest {
            format,
            path: path.display().to_string(),
            metadata: Metadata {
                title: Some(title),
                author_raw: author,
                meta_source: Some("filename".into()),
                confidence: 30.0,
                ..Default::default()
            },
            locator_scheme: match format {
                BookFormat::Pdf => LocatorScheme::Page,
                BookFormat::Epub | BookFormat::Fb2 | BookFormat::Mobi | BookFormat::Azw3 => {
                    LocatorScheme::Cfi
                }
                _ => LocatorScheme::Offset,
            },
            ..Default::default()
        };
        manifest
            .warnings
            .push(format!("{} 暂无解析后端，仅记录文件与文件名元数据", ext));
        Ok(ParsedContent::from_manifest(manifest))
    }
}

/// 从 `作者 - 书名` 拆出作者与书名；没有分隔符时整串当书名。
fn split_author_title(stem: &str) -> (Option<String>, String) {
    for sep in [" - ", " — ", " – ", "-"] {
        if let Some((left, right)) = stem.split_once(sep) {
            let left = left.trim();
            let right = right.trim();
            if !left.is_empty() && !right.is_empty() {
                return (Some(left.to_string()), right.to_string());
            }
        }
    }
    (None, stem.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_author_and_title() {
        let (a, t) = split_author_title("余华 - 活着");
        assert_eq!(a.as_deref(), Some("余华"));
        assert_eq!(t, "活着");
    }

    #[test]
    fn keeps_whole_stem_without_separator() {
        let (a, t) = split_author_title("活着");
        assert!(a.is_none());
        assert_eq!(t, "活着");
    }
}

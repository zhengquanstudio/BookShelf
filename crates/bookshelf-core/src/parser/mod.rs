//! 解析层：格式无关的 `EbookParser` base API + trait 对象注册表。
//!
//! 参考 rbook 的思路：所有格式共享元数据、阅读顺序、目录与资源读取接口。
//! 核心不输出排版结果；资源只在调用方真正读取时加载。
//!
//! 0.1.87 的 `parse() -> BookManifest` 保留为兼容入口，现有导入、CLI 和
//! Tauri command 的返回形状均不变；注册表内部已经改走 `parse_content()`。

mod content;
mod docx;
pub(crate) mod epub;
mod epub_toc;
mod fallback;
mod markdown;
mod mobi;
mod pdf;
mod text;

// `storage` 的物理目录独立，但本任务不能改 lib.rs，因此挂到 parser 的公共 API 下。
#[path = "../storage/mod.rs"]
pub mod storage;

use crate::model::{BookFormat, BookManifest, Metadata};
use anyhow::Result;
use std::path::Path;

pub use content::{empty_content, ParsedContent, ResourceHandle};
pub use docx::DocxParser;
pub use epub::EpubParser;
pub use markdown::MarkdownParser;
pub use storage::{LocalStorageBackend, StorageBackend};
pub use text::{TextParser, TxtParser};

/// 格式与元数据沿用核心现有模型，避免产生第二套 Serde 结构。
pub type FileFormat = BookFormat;
pub type BookMetadata = Metadata;

/// 所有电子书解析器共享的 base API。
pub trait EbookParser: Send + Sync {
    /// 解析器名，用于日志与降级说明。
    fn name(&self) -> &'static str;

    /// 是否接这个扩展名（不含点，小写）。保留别名级判断，避免行为变化。
    fn supports(&self, ext: &str) -> bool;

    /// 解析器支持的格式集合。
    fn supported_formats(&self) -> Vec<FileFormat>;

    /// 只取元数据。默认与内容解析共享同一条原逻辑，不复制格式实现。
    fn parse_metadata(&self, path: &Path) -> Result<BookMetadata> {
        Ok(self.parse_content(path)?.into_manifest().metadata)
    }

    /// 解析书脊、目录与惰性资源句柄。
    fn parse_content(&self, path: &Path) -> Result<ParsedContent>;

    /// 0.1.87 兼容入口：返回完全相同的 `BookManifest`。
    fn parse(&self, path: &Path) -> Result<BookManifest> {
        Ok(self.parse_content(path)?.into_manifest())
    }
}

/// 按解析器能力分派的注册表；调用方持有 trait 对象，不直接 match 扩展名。
pub struct ParserRegistry {
    parsers: Vec<Box<dyn EbookParser>>,
    fallback: Box<dyn EbookParser>,
}

impl ParserRegistry {
    pub fn new(parsers: Vec<Box<dyn EbookParser>>) -> Self {
        Self {
            parsers,
            fallback: Box::new(fallback::FallbackParser),
        }
    }

    pub fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        for parser in &self.parsers {
            if parser.supports(&ext) {
                match parser.parse_content(path) {
                    Ok(content) => return Ok(content),
                    Err(err) => {
                        // 解析失败不致命：退回文件名级元数据，并记录降级原因。
                        let mut manifest = self.fallback.parse(path)?;
                        manifest.warnings.push(format!(
                            "{} 解析失败，已降级为文件记录：{err}",
                            parser.name()
                        ));
                        return Ok(ParsedContent::from_manifest(manifest));
                    }
                }
            }
        }
        self.fallback.parse_content(path)
    }

    /// 现有导入流程的兼容出口；内部统一通过 trait 对象的 `parse_content`。
    pub fn parse(&self, path: &Path) -> Result<BookManifest> {
        Ok(self.parse_content(path)?.into_manifest())
    }

    pub fn parse_metadata(&self, path: &Path) -> Result<BookMetadata> {
        Ok(self.parse_content(path)?.into_manifest().metadata)
    }

    /// 当前注册了哪些解析器（doctor 页面/日志用）。
    pub fn describe(&self) -> Vec<&'static str> {
        self.parsers.iter().map(|p| p.name()).collect()
    }
}

/// 默认注册表：TXT/MD、EPUB、PDF、MOBI/AZW3 都已接。
/// 其余格式（FB2 / CBZ / DOCX）走降级记录。
pub fn default_registry() -> ParserRegistry {
    ParserRegistry::new(vec![
        Box::new(markdown::MarkdownParser),
        Box::new(docx::DocxParser),
        Box::new(text::TxtParser),
        Box::new(epub::EpubParser),
        Box::new(pdf::PdfParser),
        Box::new(mobi::MobiParser),
    ])
}

/// 供 CLI 判断：这个扩展名目前是"真解析""元数据级"还是"只记录"。
pub fn parser_support_level(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "epub" | "kepub" => "full",
        // 0.2.5：FB2 已由 fb2::render 整本渲染（章节 + 图片 + 目录），与文本类同为一等
        "txt" | "md" | "markdown" | "html" | "htm" | "xhtml" | "docx" | "fb2" => "full",
        "pdf" => "meta",
        "mobi" | "azw3" | "azw" | "kf8" | "prc" => "full",
        "kfx" | "cbz" | "cbr" | "doc" => "stub",
        _ => "unsupported",
    }
}

/// 便于 future：由路径猜格式（不读文件头）。
pub fn guess_format(path: &Path) -> BookFormat {
    path.extension()
        .and_then(|e| e.to_str())
        .map(BookFormat::from_extension)
        .unwrap_or(BookFormat::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EmptyParser;

    impl EbookParser for EmptyParser {
        fn name(&self) -> &'static str {
            "empty-test"
        }

        fn supports(&self, ext: &str) -> bool {
            ext == "empty"
        }

        fn supported_formats(&self) -> Vec<FileFormat> {
            vec![FileFormat::Unknown]
        }

        fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
            let mut manifest = BookManifest {
                format: FileFormat::Unknown,
                path: path.display().to_string(),
                ..Default::default()
            };
            manifest.metadata.title = Some("empty parser".into());
            Ok(ParsedContent::from_manifest(manifest))
        }
    }

    #[test]
    fn empty_parser_works_through_trait_object_and_registry() {
        let path = Path::new("sample.empty");
        let parser: Box<dyn EbookParser> = Box::new(EmptyParser);
        assert_eq!(parser.supported_formats(), vec![FileFormat::Unknown]);
        assert_eq!(
            parser.parse_metadata(path).unwrap().title.as_deref(),
            Some("empty parser")
        );
        let content = parser.parse_content(path).unwrap();
        assert!(content.spine.is_empty());
        assert!(content.toc.is_empty());
        assert!(content.resources.is_empty());

        let registry = ParserRegistry::new(vec![Box::new(EmptyParser)]);
        assert_eq!(
            registry.parse(path).unwrap().metadata.title.as_deref(),
            Some("empty parser")
        );
    }

    #[test]
    fn txt_trait_api_preserves_legacy_manifest() {
        let path = std::env::temp_dir().join(format!(
            "bookshelf_parser_{}_{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, "第一章 起点\n正文\n第二章 后续\n结束\n").unwrap();

        let parser: Box<dyn EbookParser> = Box::new(TxtParser);
        let legacy = parser.parse(&path).unwrap();
        let content = parser.parse_content(&path).unwrap();
        assert_eq!(
            format!("{:?}", content.spine),
            format!("{:?}", legacy.chapters)
        );
        assert_eq!(format!("{:?}", content.toc), format!("{:?}", legacy.toc));
        assert_eq!(content.metadata().title, legacy.metadata.title);
        assert_eq!(content.manifest().extra, legacy.extra);
        assert_eq!(
            parser.supported_formats(),
            vec![FileFormat::Txt, FileFormat::Html,]
        );

        std::fs::remove_file(path).unwrap();
    }
}

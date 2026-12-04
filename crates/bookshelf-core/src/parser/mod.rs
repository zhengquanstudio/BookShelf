//! 解析层：`EbookParser` trait + 注册表。
//!
//! 约束（这是整个架构最重要的一条）：
//! **核心只输出 `BookManifest`，不输出 HTML 片段、不排版、不分页、不持有一整本书的内容。**
//! 前端拿到 manifest 后按需按章节向核心索取资源字节，排版交给 Web 阅读器。

pub(crate) mod epub;
mod epub_toc;
mod fallback;
mod mobi;
mod pdf;
mod text;

use crate::model::{BookFormat, BookManifest};
use anyhow::Result;
use std::path::Path;

pub trait EbookParser: Send + Sync {
    /// 解析器名，用于日志与降级说明
    fn name(&self) -> &'static str;
    /// 是否接这个扩展名（不含点，小写）
    fn supports(&self, ext: &str) -> bool;
    /// 解析为归一化清单；失败时调用方回落到 `FallbackParser`
    fn parse(&self, path: &Path) -> Result<BookManifest>;
}

/// 按扩展名分派的解析注册表。新增格式只在这里加一条，不动 UI。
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

    pub fn parse(&self, path: &Path) -> Result<BookManifest> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        for parser in &self.parsers {
            if parser.supports(&ext) {
                match parser.parse(path) {
                    Ok(manifest) => return Ok(manifest),
                    Err(err) => {
                        // 解析失败不致命：退回文件名级元数据，并记录降级原因
                        let mut manifest = self.fallback.parse(path)?;
                        manifest.warnings.push(format!(
                            "{} 解析失败，已降级为文件记录：{err}",
                            parser.name()
                        ));
                        return Ok(manifest);
                    }
                }
            }
        }
        self.fallback.parse(path)
    }

    /// 当前注册了哪些解析器（doctor 页面/日志用）
    pub fn describe(&self) -> Vec<&'static str> {
        self.parsers.iter().map(|p| p.name()).collect()
    }
}

/// 默认注册表：TXT/MD、EPUB、PDF、MOBI/AZW3 都已接。
/// 其余格式（FB2 / CBZ / DOCX）走降级记录。
pub fn default_registry() -> ParserRegistry {
    ParserRegistry::new(vec![
        Box::new(text::TextParser),
        Box::new(epub::EpubParser),
        Box::new(pdf::PdfParser),
        Box::new(mobi::MobiParser),
    ])
}

/// 供 CLI 判断：这个扩展名目前是"真解析""元数据级"还是"只记录"。
pub fn parser_support_level(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "epub" | "kepub" => "full",
        "txt" | "md" | "markdown" => "full",
        "pdf" => "meta",
        "mobi" | "azw3" | "azw" | "kf8" | "prc" => "full", // R7 B7-01 正文已接
        "kfx" | "fb2" | "cbz" | "docx" | "doc" => "stub",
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

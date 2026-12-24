//! 与格式无关的书籍模型。
//!
//! 前端只消费这里的结构：`BookManifest` 里没有像素、没有行高、没有分页结果，
//! 只有元数据、阅读顺序（书脊）、章节、资源映射和定位标识。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 书格当前支持的格式集合；新增格式只在这里与 parser 注册表里加分支。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BookFormat {
    Epub,
    Pdf,
    Mobi,
    Azw3,
    Txt,
    Markdown,
    Html,
    Opf,
    Fb2,
    Cbz,
    Docx,
    Doc,
    Rtf,
    Odt,
    Unknown,
}

impl BookFormat {
    /// 由扩展名推断，支持比扫描器更宽的格式。
    pub fn from_extension(ext: &str) -> Self {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "epub" | "kepub" => Self::Epub,
            "pdf" => Self::Pdf,
            "mobi" | "prc" | "pdb" => Self::Mobi,
            "azw3" | "azw" | "kf8" | "kfx" => Self::Azw3,
            "txt" => Self::Txt,
            "md" | "markdown" => Self::Markdown,
            "html" | "htm" | "xhtml" => Self::Html,
            "opf" => Self::Opf,
            "fb2" => Self::Fb2,
            "cbz" => Self::Cbz,
            "docx" => Self::Docx,
            "doc" => Self::Doc,
            "rtf" => Self::Rtf,
            "odt" => Self::Odt,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Epub => "epub",
            Self::Pdf => "pdf",
            Self::Mobi => "mobi",
            Self::Azw3 => "azw3",
            Self::Txt => "txt",
            Self::Markdown => "md",
            Self::Html => "html",
            Self::Opf => "opf",
            Self::Fb2 => "fb2",
            Self::Cbz => "cbz",
            Self::Docx => "docx",
            Self::Doc => "doc",
            Self::Rtf => "rtf",
            Self::Odt => "odt",
            Self::Unknown => "unknown",
        }
    }

    /// 是否需要重排（对照 PDF / CBZ 的固定版式；MOBI/AZW3 暂只入库）。
    pub fn is_reflowable(&self) -> bool {
        !matches!(
            self,
            Self::Pdf | Self::Cbz | Self::Mobi | Self::Azw3 | Self::Unknown
        )
    }
}

/// 元数据。字段名刻意与 `books` 表列保持一一对应，便于回写。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metadata {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author_raw: Option<String>,
    /// 0.2.10：译者（`dc:contributor` role=trl / 版权页「译」）。books 表同名列。
    pub translator: Option<String>,
    pub isbn: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub series: Option<String>,
    pub volume: Option<i64>,
    pub page_count: Option<i64>,
    /// 来源标记：embedded / filename / network / manual
    pub meta_source: Option<String>,
    pub confidence: f64,
}

/// 章节：阅读顺序的最小单元。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chapter {
    /// 资源内 id（EPUB 的 manifest id 或文件名）
    pub id: String,
    pub title: Option<String>,
    /// 包内相对路径，前端按需向核心要内容
    pub href: String,
    /// 文件内锚点（EPUB `#fragment`）；为空表示从文件开头
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fragment: Option<String>,
    /// 目录层级，1 为顶层
    pub level: u8,
}

/// 资源条目（图片 / 字体 / 样式 / 音频）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceEntry {
    pub id: String,
    pub href: String,
    pub media_type: String,
    pub size: Option<u64>,
}

/// 归一化后的书籍清单，`EbookParser` 的唯一输出。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookManifest {
    pub format: BookFormat,
    /// 原始文件路径
    pub path: String,
    pub metadata: Metadata,
    /// 阅读顺序（书脊）
    pub chapters: Vec<Chapter>,
    pub resources: Vec<ResourceEntry>,
    /// 包内封面路径（不是二进制，避免核心持有大对象）
    pub cover_href: Option<String>,
    /// 目录层级（标题 + 锚点）
    pub toc: Vec<Chapter>,
    /// 定位方案：cfi / page / offset / chapter
    pub locator_scheme: LocatorScheme,
    /// 解析过程中的降级说明，前端可展示“以简化模式打开”
    pub warnings: Vec<String>,
    /// 解析器自报的附加键值，便于后续扩展而不改结构
    pub extra: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocatorScheme {
    /// EPUB / FB2 / MOBI：章节 + CFI/锚点
    Cfi,
    /// PDF：页码 + 页内坐标可选
    Page,
    /// TXT / MD / DOCX：字符偏移
    Offset,
}

impl Default for BookManifest {
    fn default() -> Self {
        Self {
            format: BookFormat::Unknown,
            path: String::new(),
            metadata: Metadata::default(),
            chapters: Vec::new(),
            resources: Vec::new(),
            cover_href: None,
            toc: Vec::new(),
            locator_scheme: LocatorScheme::Offset,
            warnings: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

//! 书格 Rust 核心。
//!
//! 分层口径：
//! - `model`：与格式无关的书籍模型（元数据 / 书脊 / 章节 / 资源 / 定位）
//! - `hash`：quick_hash / full_md5（与历史版本逐字节一致）
//! - `scan`：目录遍历、格式过滤、增量指纹
//! - `db`：旧库访问 + 新库初始化（表结构 v5）
//! - `naming`：命名模板、非法字符、路径长度（纯规则）
//! - `parser`：`EbookParser` trait 与各格式后端
//! - `book`：按需求章节正文 / 资源字节 / 封面（不改文件）
//! - `cover`：封面字节落盘缓存
//!
//! 原则：解析归 Rust，排版归 Web。核心不产出像素、不做分页。

pub mod backup;
pub mod batch;
pub mod book;
pub mod bookmarks;
pub mod cfi;
pub mod cleanup;
pub mod comic;
pub mod copyright;
pub mod cover;
pub mod db;
pub mod docx;
pub mod dups;
pub mod fb2;
pub mod format;
pub mod fsmove;
pub mod fulltext;
pub mod guard;
pub mod hash;
pub mod isbn;
pub mod limits;
pub mod maintenance;
pub mod meta_fetch;
pub mod mobi;
pub mod model;
pub mod naming;
pub mod normalize;
pub mod notes;
pub mod opf;
pub mod opf_write;
pub mod parser;
pub mod platform;
pub mod prefs;
pub mod reading;
pub mod rewrite;
pub mod roots;
pub mod scan;
pub mod sessions;
pub mod settings;
pub mod stats;
pub mod textdoc;
pub mod textutil;
pub mod thumb;
pub mod transfer;
pub mod trashbin;
pub mod update;
pub mod xmldom;

pub use book::{ChapterSource, EpubBook, ResourceBytes, RewrittenChapter};
pub use cfi::Cfi;
pub use cover::CoverCache;
pub use format::{
    all as format_specs, detect as detect_format, spec as format_spec, FormatSpec, ReaderKind,
};
pub use fsmove::{copy_file, move_file};
pub use guard::{
    checked_dir, checked_key, ensure_within, has_parent_escape, is_within, sanitize_key,
};
pub use limits::{
    check_entry_count, check_image_bytes, check_image_size, read_entry, read_file, Budget,
    MAX_EDGE, MAX_ENTRY_BYTES, MAX_FILE_BYTES, MAX_HTTP_BODY_BYTES, MAX_PIXELS, MAX_TOTAL_BYTES,
};
pub use model::{BookFormat, BookManifest, Chapter, Metadata, ResourceEntry};
pub use parser::{default_registry, EbookParser, ParserRegistry};
pub use rewrite::DEFAULT_RES_PREFIX;
pub use thumb::{
    make_fit, make_thumb, save_cover_image, ThumbCache, DEFAULT_THUMB_H, DEFAULT_THUMB_W,
};

/// 受支持的扩展名。
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "epub", "pdf", "mobi", "azw3", "txt", "md", "markdown", "html", "htm", "fb2", "docx", "cbz",
];

/// 数据库结构版本。
pub const LEGACY_SCHEMA_VERSION: i64 = 5;

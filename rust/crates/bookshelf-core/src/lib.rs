//! 书格 Rust 核心。
//!
//! 分层口径（与 `docs/书格-Rust迁移-R0骨架.md` 一致）：
//! - `model`：与格式无关的书籍模型（元数据 / 书脊 / 章节 / 资源 / 定位）
//! - `hash`：与 Python 版逐字节一致的 quick_hash / full_md5
//! - `scan`：目录遍历、格式过滤、增量指纹
//! - `db`：只读访问旧库 + 新库初始化（表结构与 Python v5 对齐）
//! - `naming`：命名模板、非法字符、路径长度（纯规则）
//! - `parser`：`EbookParser` trait 与各格式后端
//!
//! 原则：解析归 Rust，排版归 Web。核心不产出像素、不做分页。

pub mod db;
pub mod hash;
pub mod model;
pub mod naming;
pub mod parser;
pub mod scan;

pub use model::{BookFormat, BookManifest, Chapter, Metadata, ResourceEntry};
pub use parser::{default_registry, EbookParser, ParserRegistry};

/// 与 Python 版 `app/config.py` 保持一致的受支持扩展名。
pub const SUPPORTED_EXTENSIONS: &[&str] = &["epub", "pdf", "mobi", "azw3"];

/// 旧库结构版本，Python `app/db/migrate.py::SCHEMA_VERSION`。
pub const PYTHON_SCHEMA_VERSION: i64 = 5;

//! `EbookParser` 的格式无关内容与惰性资源句柄。

use crate::model::{BookFormat, BookManifest, Chapter, ResourceEntry};
use anyhow::{anyhow, Result};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 资源读取后端。句柄只保存轻量路径，调用 `read` 时才真正读取字节。
trait ResourceLoader: Send + Sync {
    fn load(&self, href: &str) -> Result<Vec<u8>>;
}

struct EpubResourceLoader {
    path: PathBuf,
}

impl ResourceLoader for EpubResourceLoader {
    fn load(&self, href: &str) -> Result<Vec<u8>> {
        // 复用现有打开流程的 ZIP 索引、路径校正与解压限额，不复制第二套实现。
        let mut book = crate::book::EpubBook::open(&self.path)?;
        Ok(book.read_resource(href)?.bytes)
    }
}

/// 一本书的惰性资源句柄；克隆句柄不会读取或复制资源字节。
#[derive(Clone)]
pub struct ResourceHandle {
    entries: Arc<Vec<ResourceEntry>>,
    loader: Option<Arc<dyn ResourceLoader>>,
}

impl ResourceHandle {
    pub fn empty(entries: Vec<ResourceEntry>) -> Self {
        Self {
            entries: Arc::new(entries),
            loader: None,
        }
    }

    pub(crate) fn for_manifest(manifest: &BookManifest) -> Self {
        let loader: Option<Arc<dyn ResourceLoader>> = match manifest.format {
            BookFormat::Epub => Some(Arc::new(EpubResourceLoader {
                path: PathBuf::from(&manifest.path),
            })),
            _ => None,
        };
        Self {
            entries: Arc::new(manifest.resources.clone()),
            loader,
        }
    }

    /// 资源索引只含路径和类型，不包含资源内容。
    pub fn entries(&self) -> &[ResourceEntry] {
        self.entries.as_slice()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按资源 href 惰性读取；EPUB 每次调用复用现有 `EpubBook` 读取逻辑。
    pub fn read(&self, href: &str) -> Result<Vec<u8>> {
        let Some(loader) = &self.loader else {
            return Err(anyhow!("该格式没有可读取的内嵌资源: {href}"));
        };
        loader.load(href)
    }
}

impl fmt::Debug for ResourceHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResourceHandle")
            .field("entries", &self.entries.len())
            .field("lazy", &self.loader.is_some())
            .finish()
    }
}

/// 格式无关的解析结果。
///
/// `spine` 是阅读顺序，`toc` 是目录，`resources` 只保存惰性读取句柄。
/// 私有 `manifest` 保留 0.1.87 的全部字段，供旧 `parse()` 无损返回。
#[derive(Debug, Clone)]
pub struct ParsedContent {
    pub spine: Vec<Chapter>,
    pub toc: Vec<Chapter>,
    pub resources: ResourceHandle,
    manifest: BookManifest,
}

impl ParsedContent {
    pub fn from_manifest(manifest: BookManifest) -> Self {
        let resources = ResourceHandle::for_manifest(&manifest);
        Self {
            spine: manifest.chapters.clone(),
            toc: manifest.toc.clone(),
            resources,
            manifest,
        }
    }

    pub fn metadata(&self) -> &crate::parser::BookMetadata {
        &self.manifest.metadata
    }

    pub fn manifest(&self) -> &BookManifest {
        &self.manifest
    }

    pub fn into_manifest(self) -> BookManifest {
        self.manifest
    }
}

/// 供测试桩和不持有资源的格式构造空内容。
pub fn empty_content(format: BookFormat, path: &Path) -> ParsedContent {
    ParsedContent::from_manifest(BookManifest {
        format,
        path: path.display().to_string(),
        ..Default::default()
    })
}

//! 存储抽象：解析器只依赖统一的只读 base API，不关心字节来自磁盘还是远端。
//!
//! 当前只接本地文件系统；不在这一层做书库扫描、格式判断或任何写入。

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// 与后端无关的只读存储接口。
pub trait StorageBackend: Send + Sync {
    fn read(&self, path: &Path) -> Result<Vec<u8>>;
    fn list(&self, dir: &Path) -> Result<Vec<PathBuf>>;
    fn exists(&self, path: &Path) -> Result<bool>;
}

/// 现有本地文件系统访问的薄包装。
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalStorageBackend;

impl StorageBackend for LocalStorageBackend {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        std::fs::read(path).with_context(|| format!("读取文件失败: {}", path.display()))
    }

    fn list(&self, dir: &Path) -> Result<Vec<PathBuf>> {
        let entries =
            std::fs::read_dir(dir).with_context(|| format!("读取目录失败: {}", dir.display()))?;
        let mut paths = Vec::new();
        for entry in entries {
            paths.push(entry?.path());
        }
        paths.sort();
        Ok(paths)
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        path.try_exists()
            .with_context(|| format!("检查路径失败: {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_backend_reads_lists_and_checks_existence() {
        let dir = std::env::temp_dir().join(format!(
            "bookshelf_storage_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let book = dir.join("book.txt");
        std::fs::write(&book, b"chapter one").unwrap();

        let storage = LocalStorageBackend;
        assert_eq!(storage.read(&book).unwrap(), b"chapter one");
        assert!(storage.exists(&book).unwrap());
        assert!(!storage.exists(&dir.join("missing.txt")).unwrap());
        assert_eq!(storage.list(&dir).unwrap(), vec![book.clone()]);

        std::fs::remove_dir_all(dir).unwrap();
    }
}

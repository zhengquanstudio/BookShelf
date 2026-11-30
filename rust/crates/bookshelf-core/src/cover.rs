//! 封面缓存：把封图字节落到磁盘，供书架网格直接读文件。
//!
//! 为什么不在这里做缩略图：核心不处理像素（见 R0 三条硬约束）。
//! 这里只负责"取出来、按稳定键存下来、原子落盘"，缩放交给前端或 Tauri 侧的图像层。
//!
//! 键用 `quick_hash`（与 Python 版同算法），文件改名不会让缓存失效。

use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct CoverCache {
    root: PathBuf,
}

impl CoverCache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 缓存文件路径（不保证存在）。
    pub fn file_for(&self, key: &str, ext: &str) -> PathBuf {
        self.root.join(format!("{}.{}", sanitize_key(key), sanitize_ext(ext)))
    }

    pub fn has(&self, key: &str, ext: &str) -> bool {
        let path = self.file_for(key, ext);
        fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false)
    }

    /// 已存在就直接返回；否则先写临时文件再改名，避免半截文件被读到。
    /// 返回 `(路径, 是否命中已有缓存)`。
    pub fn store(&self, key: &str, ext: &str, bytes: &[u8]) -> Result<(PathBuf, bool)> {
        let target = self.file_for(key, ext);
        if self.has(key, ext) {
            return Ok((target, true));
        }
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)
                .with_context(|| format!("创建封面缓存目录失败: {}", dir.display()))?;
        }
        let tmp = target.with_extension(format!(
            "{}.tmp{}",
            sanitize_ext(ext),
            std::process::id()
        ));
        {
            let mut f = fs::File::create(&tmp)
                .with_context(|| format!("创建临时文件失败: {}", tmp.display()))?;
            f.write_all(bytes)?;
            f.flush()?;
        }
        fs::rename(&tmp, &target)
            .with_context(|| format!("落盘封面失败: {}", target.display()))?;
        Ok((target, false))
    }
}

/// 只保留字母数字与 `_-`：键都是哈希，不需要点号；点号一律过滤，
/// 顺便杜绝 `../` 穿越目录。
fn sanitize_key(key: &str) -> String {
    let cleaned: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect::<String>();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

fn sanitize_ext(ext: &str) -> String {
    let cleaned: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(5)
        .collect::<String>()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        "bin".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_in_key() {
        let cache = CoverCache::new("C:/tmp/covers");
        let p = cache.file_for("../evil", "jpg");
        assert!(p.to_string_lossy().ends_with("evil.jpg"));
        assert!(!p.to_string_lossy().contains(".."));
    }

    #[test]
    fn stores_once_and_hits_cache_after() {
        let dir = std::env::temp_dir().join(format!("bs_cover_test_{}", std::process::id()));
        let cache = CoverCache::new(&dir);
        let (path, existed) = cache.store("abc123", "jpg", b"fake-bytes").unwrap();
        assert!(!existed);
        assert!(path.exists());
        let (again, existed2) = cache.store("abc123", "jpg", b"other").unwrap();
        assert!(existed2);
        assert_eq!(fs::read(&again).unwrap(), b"fake-bytes".to_vec());
        let _ = fs::remove_dir_all(&dir);
    }
}

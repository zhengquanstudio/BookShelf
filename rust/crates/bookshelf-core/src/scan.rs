//! 目录扫描：只负责“找出文件 + 打指纹”，不读内容、不写库。
//!
//! 与 Python `app/core/scanner.py` 的默认口径对齐：
//! 递归、忽略隐藏目录、按扩展名过滤、最小体积过滤。

use crate::hash::quick_hash;
use crate::model::BookFormat;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub recursive: bool,
    pub ignore_hidden: bool,
    pub min_size_kb: u64,
    pub max_depth: usize,
    /// 只扫这些扩展名；空表示用 `SUPPORTED_EXTENSIONS`
    pub extensions: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            recursive: true,
            ignore_hidden: true,
            min_size_kb: 50,
            max_depth: 12,
            extensions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanEntry {
    pub path: String,
    pub file_name: String,
    pub format: String,
    pub size: u64,
    /// 文件修改时间，秒（浮点），与 `books.file_mtime` 语义一致
    pub mtime: f64,
    pub quick_hash: String,
    /// 跳过原因；为空表示正常入库候选
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanSummary {
    pub scanned: usize,
    pub accepted: usize,
    pub skipped: usize,
    pub entries: Vec<ScanEntry>,
}

/// 扫描一个根目录，返回候选清单。IO 错误按单个文件降级，不中断整轮。
pub fn scan_dir(root: &Path, opts: &ScanOptions) -> Result<ScanSummary> {
    let mut summary = ScanSummary::default();
    let exts: Vec<String> = if opts.extensions.is_empty() {
        crate::SUPPORTED_EXTENSIONS.iter().map(|s| s.to_string()).collect()
    } else {
        opts.extensions.iter().map(|s| s.to_ascii_lowercase()).collect()
    };

    let walker = if opts.recursive {
        WalkDir::new(root).max_depth(opts.max_depth)
    } else {
        WalkDir::new(root).max_depth(1)
    };

    for item in walker.into_iter() {
        let entry = match item {
            Ok(e) => e,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();

        if opts.ignore_hidden && is_hidden(path, root) {
            continue;
        }

        let ext = match path.extension().and_then(|e| e.to_str()) {
            Some(e) => e.to_ascii_lowercase(),
            None => continue,
        };
        if !exts.iter().any(|e| *e == ext) {
            continue;
        }

        summary.scanned += 1;
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                summary.skipped += 1;
                summary.entries.push(skipped_entry(path, &format!("读取文件信息失败: {e}")));
                continue;
            }
        };
        let size = meta.len();
        if size < opts.min_size_kb * 1024 {
            summary.skipped += 1;
            summary.entries.push(skipped_entry(
                path,
                &format!("文件过小（{} 字节 < {} KB）", size, opts.min_size_kb),
            ));
            continue;
        }

        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);

        match quick_hash(path) {
            Ok(hash) => {
                summary.accepted += 1;
                summary.entries.push(ScanEntry {
                    path: path.display().to_string(),
                    file_name: entry.file_name().to_string_lossy().to_string(),
                    format: BookFormat::from_extension(&ext).as_str().to_string(),
                    size,
                    mtime,
                    quick_hash: hash,
                    skip_reason: None,
                });
            }
            Err(e) => {
                summary.skipped += 1;
                summary.entries.push(skipped_entry(path, &format!("计算指纹失败: {e}")));
            }
        }
    }

    Ok(summary)
}

fn skipped_entry(path: &Path, reason: &str) -> ScanEntry {
    ScanEntry {
        path: path.display().to_string(),
        file_name: path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        format: path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| BookFormat::from_extension(e).as_str().to_string())
            .unwrap_or_else(|| "unknown".into()),
        size: 0,
        mtime: 0.0,
        quick_hash: String::new(),
        skip_reason: Some(reason.to_string()),
    }
}

/// 隐藏判定：Unix 以 `.` 开头；Windows 看隐藏属性或名字以 `.` 开头。
fn is_hidden(path: &Path, root: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    for part in rel.components() {
        let name = part.as_os_str().to_string_lossy();
        if name.starts_with('.') {
            return true;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata(path) {
            const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
            if meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
                return true;
            }
        }
    }
    false
}

/// 合并两轮扫描结果，判断哪些文件需要重扫。
/// 口径与增量扫描一致：路径在 + size/mtime 未变 + quick_hash 未变 → 跳过。
pub fn diff_incremental(
    previous: &[ScanEntry],
    current: &[ScanEntry],
) -> IncrementalDiff {
    use std::collections::HashMap;
    let prev: HashMap<&str, &ScanEntry> =
        previous.iter().map(|e| (e.path.as_str(), e)).collect();

    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut unchanged = Vec::new();

    for entry in current {
        match prev.get(entry.path.as_str()) {
            None => added.push(entry.clone()),
            Some(old) => {
                if old.size == entry.size
                    && (old.mtime - entry.mtime).abs() < 1.0
                    && old.quick_hash == entry.quick_hash
                {
                    unchanged.push(entry.clone());
                } else {
                    changed.push(entry.clone());
                }
            }
        }
    }

    let current_paths: Vec<&str> = current.iter().map(|e| e.path.as_str()).collect();
    let removed = previous
        .iter()
        .filter(|e| !current_paths.contains(&e.path.as_str()))
        .cloned()
        .collect();

    IncrementalDiff {
        added,
        changed,
        removed,
        unchanged,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IncrementalDiff {
    pub added: Vec<ScanEntry>,
    pub changed: Vec<ScanEntry>,
    pub removed: Vec<ScanEntry>,
    pub unchanged: Vec<ScanEntry>,
}

/// 便于 CLI/Tauri 传参的路径归一。
pub fn normalize_root(root: &str) -> PathBuf {
    PathBuf::from(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_too_small_and_wrong_extension() {
        let dir = std::env::temp_dir().join("bookshelf-scan-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("small.epub"), b"x").unwrap();
        std::fs::write(dir.join("note.txt"), b"hello").unwrap();

        let opts = ScanOptions {
            min_size_kb: 50,
            ..Default::default()
        };
        let summary = scan_dir(&dir, &opts).unwrap();
        // 只统计扩展名命中的文件（note.txt 不属于受支持格式，直接不进统计）
        assert_eq!(summary.scanned, 1);
        assert_eq!(summary.accepted, 0);
        assert_eq!(summary.skipped, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn diffs_added_and_removed() {
        let mk = |path: &str, hash: &str| ScanEntry {
            path: path.into(),
            file_name: path.into(),
            format: "epub".into(),
            size: 100,
            mtime: 1.0,
            quick_hash: hash.into(),
            skip_reason: None,
        };
        let prev = vec![mk("a.epub", "h1"), mk("b.epub", "h2")];
        let cur = vec![mk("a.epub", "h1"), mk("c.epub", "h3")];
        let diff = diff_incremental(&prev, &cur);
        assert_eq!(diff.unchanged.len(), 1);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.removed.len(), 1);
        assert!(diff.changed.is_empty());
    }
}

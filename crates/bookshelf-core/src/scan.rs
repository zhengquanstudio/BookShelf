//! 目录扫描：只负责“找出文件 + 打指纹”，不读内容、不写库。
//!
//! 默认口径：
//! 递归、忽略隐藏目录、按扩展名过滤、最小体积过滤。

use crate::hash::quick_hash;
use crate::model::BookFormat;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

/// 跳过明细的条数上限：`skip_stats` 已做全量按原因聚合，明细只用于排查，
/// 超过上限就只留样本，避免大量损坏/不支持文件把扫描结果撑爆。
pub const MAX_SKIPPED_DETAILS: usize = 500;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub recursive: bool,
    pub ignore_hidden: bool,
    pub min_size_kb: u64,
    pub max_depth: usize,
    /// 是否跳过下载中/编辑中的临时文件（`~$`、`.crdownload`、`.tmp` 等）
    pub skip_temp: bool,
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
            skip_temp: true,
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

/// 跳过原因的统计：界面/日志用它回答"到底跳过了些什么"。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SkipStats {
    pub too_small: usize,
    pub hidden: usize,
    pub temp: usize,
    pub unsupported: usize,
    pub unreadable: usize,
    pub hash_error: usize,
}

impl SkipStats {
    pub fn total(&self) -> usize {
        self.too_small
            + self.hidden
            + self.temp
            + self.unsupported
            + self.unreadable
            + self.hash_error
    }

    /// 一行可读摘要，例如「过小 2 · 隐藏 3 · 临时 1」。
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.too_small > 0 {
            parts.push(format!("过小 {}", self.too_small));
        }
        if self.hidden > 0 {
            parts.push(format!("隐藏 {}", self.hidden));
        }
        if self.temp > 0 {
            parts.push(format!("临时 {}", self.temp));
        }
        if self.unsupported > 0 {
            parts.push(format!("非书 {}", self.unsupported));
        }
        if self.unreadable > 0 {
            parts.push(format!("读不到 {}", self.unreadable));
        }
        if self.hash_error > 0 {
            parts.push(format!("指纹失败 {}", self.hash_error));
        }
        if parts.is_empty() {
            "无".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

/// 临时/半成品文件名：下载中的 `.crdownload`、`.part`，编辑中的 `~$` 临时文件等。
/// 这类文件哪怕扩展名像书也不入库，避免把下载到一半的书扫进书库。
pub fn is_temp_file(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.starts_with("~$")
        || lower.starts_with(".~")
        || lower.ends_with(".tmp")
        || lower.ends_with(".part")
        || lower.ends_with(".partial")
        || lower.ends_with(".download")
        || lower.ends_with(".crdownload")
        || lower.ends_with(".!ut")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScanSummary {
    pub scanned: usize,
    pub accepted: usize,
    pub skipped: usize,
    pub skip_stats: SkipStats,
    pub entries: Vec<ScanEntry>,
}

/// 扫描一个根目录，返回候选清单。IO 错误按单个文件降级，不中断整轮。
pub fn scan_dir(root: &Path, opts: &ScanOptions) -> Result<ScanSummary> {
    let mut summary = ScanSummary::default();
    // 已写进 entries 的 skipped 明细条数（entries 混装 accepted 与 skipped，
    // skipped 明细限流到 MAX_SKIPPED_DETAILS，accepted 不限制）
    let mut skipped_details = 0usize;
    let exts: Vec<String> = if opts.extensions.is_empty() {
        crate::SUPPORTED_EXTENSIONS
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        opts.extensions
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect()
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
        let file_name = entry.file_name().to_string_lossy().to_string();

        // 先拿元信息：隐藏属性也用它，避免同一文件 stat 两遍
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                summary.skip_stats.unreadable += 1;
                summary.skipped += 1;
                if skipped_details < MAX_SKIPPED_DETAILS {
                    summary
                        .entries
                        .push(skipped_entry(path, &format!("读取文件信息失败: {e}")));
                    skipped_details += 1;
                }
                continue;
            }
        };
        if opts.skip_temp && is_temp_file(&file_name) {
            summary.skip_stats.temp += 1;
            continue;
        }
        if opts.ignore_hidden && crate::platform::is_hidden(path, root, Some(&meta)) {
            summary.skip_stats.hidden += 1;
            continue;
        }

        let ext = match scan_ext(path) {
            Some(e) => e,
            None => {
                summary.skip_stats.unsupported += 1;
                continue;
            }
        };
        if !exts.contains(&ext) {
            summary.skip_stats.unsupported += 1;
            continue;
        }

        summary.scanned += 1;
        let size = meta.len();
        if size < opts.min_size_kb * 1024 {
            summary.skip_stats.too_small += 1;
            summary.skipped += 1;
            if skipped_details < MAX_SKIPPED_DETAILS {
                summary.entries.push(skipped_entry(
                    path,
                    &format!("文件过小（{} 字节 < {} KB）", size, opts.min_size_kb),
                ));
                skipped_details += 1;
            }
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
                    path: crate::platform::norm_key_path(path),
                    file_name: entry.file_name().to_string_lossy().to_string(),
                    format: BookFormat::from_extension(&ext).as_str().to_string(),
                    size,
                    mtime,
                    quick_hash: hash,
                    skip_reason: None,
                });
            }
            Err(e) => {
                summary.skip_stats.hash_error += 1;
                summary.skipped += 1;
                if skipped_details < MAX_SKIPPED_DETAILS {
                    summary
                        .entries
                        .push(skipped_entry(path, &format!("计算指纹失败: {e}")));
                    skipped_details += 1;
                }
            }
        }
    }

    Ok(summary)
}

// ---------------------------------------------------------------- 增量扫描

/// 库里已有的指纹（来自 `books` 表），用于判断文件是否变过。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownEntry {
    pub size: u64,
    pub mtime: f64,
    pub quick_hash: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IncrementalScan {
    /// 走到的候选文件数（扩展名命中）
    pub scanned: usize,
    /// 实际算了指纹的文件数（新增 + 变更）
    pub hashed: usize,
    pub unchanged: usize,
    pub added: Vec<ScanEntry>,
    pub changed: Vec<ScanEntry>,
    pub removed: Vec<String>,
    pub skip_stats: SkipStats,
    pub skipped: Vec<ScanEntry>,
}

/// 增量扫描：先用 `size + mtime` 比对库里的记录，**没变过的文件不读内容、不算指纹**。
///
/// - 路径不在 `known` 里 → 新增，算指纹；
/// - `size` 或 `mtime` 变了 → 算指纹，指纹不同进 `changed`，指纹相同只当"时间戳被碰过"仍算未变；
/// - `known` 里在本根目录下但本轮没走到的路径 → `removed`（调用方负责标记回收站，不删文件）。
pub fn scan_dir_incremental(
    root: &Path,
    opts: &ScanOptions,
    known: &std::collections::HashMap<String, KnownEntry>,
) -> Result<IncrementalScan> {
    let exts: Vec<String> = if opts.extensions.is_empty() {
        crate::SUPPORTED_EXTENSIONS
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        opts.extensions
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect()
    };

    let walker = if opts.recursive {
        WalkDir::new(root).max_depth(opts.max_depth)
    } else {
        WalkDir::new(root).max_depth(1)
    };

    let mut out = IncrementalScan::default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 前缀比较也走归一化：库里存的是归一化路径，`E:/x` 与 `E://x` 必须对得上
    let root_prefix = crate::platform::norm_key_path(root);

    for item in walker.into_iter() {
        let Ok(entry) = item else { continue };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().to_string();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                out.skip_stats.unreadable += 1;
                if out.skipped.len() < MAX_SKIPPED_DETAILS {
                    out.skipped
                        .push(skipped_entry(path, &format!("读取文件信息失败: {e}")));
                }
                continue;
            }
        };
        let path_str = crate::platform::norm_key_path(path);
        // 走到了就算还在：跳过原因再多，也不能把一本书判成"消失"
        seen.insert(path_str.clone());

        if opts.skip_temp && is_temp_file(&file_name) {
            out.skip_stats.temp += 1;
            continue;
        }
        if opts.ignore_hidden && crate::platform::is_hidden(path, root, Some(&meta)) {
            out.skip_stats.hidden += 1;
            continue;
        }
        let ext = match scan_ext(path) {
            Some(e) => e,
            None => {
                out.skip_stats.unsupported += 1;
                continue;
            }
        };
        if !exts.contains(&ext) {
            out.skip_stats.unsupported += 1;
            continue;
        }

        out.scanned += 1;

        let size = meta.len();
        if size < opts.min_size_kb * 1024 {
            out.skip_stats.too_small += 1;
            if out.skipped.len() < MAX_SKIPPED_DETAILS {
                out.skipped.push(skipped_entry(
                    path,
                    &format!("文件过小（{} 字节 < {} KB）", size, opts.min_size_kb),
                ));
            }
            continue;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);

        // 快速路径：大小与修改时间都对得上，直接认为没变，不碰文件内容
        if let Some(old) = known.get(&path_str) {
            if old.size == size && (old.mtime - mtime).abs() < 1.0 {
                out.unchanged += 1;
                continue;
            }
        }

        match quick_hash(path) {
            Ok(hash) => {
                out.hashed += 1;
                let entry = ScanEntry {
                    path: path_str.clone(),
                    file_name: entry.file_name().to_string_lossy().to_string(),
                    format: BookFormat::from_extension(&ext).as_str().to_string(),
                    size,
                    mtime,
                    quick_hash: hash,
                    skip_reason: None,
                };
                match known.get(&path_str) {
                    None => out.added.push(entry),
                    Some(old) if old.quick_hash == entry.quick_hash && old.size == size => {
                        // 只是 mtime 被碰过，内容没变
                        out.unchanged += 1;
                    }
                    Some(_) => out.changed.push(entry),
                }
            }
            Err(e) => {
                out.skip_stats.hash_error += 1;
                if out.skipped.len() < MAX_SKIPPED_DETAILS {
                    out.skipped
                        .push(skipped_entry(path, &format!("计算指纹失败: {e}")));
                }
            }
        }
    }

    for path in known.keys() {
        if !seen.contains(path) && (root_prefix.is_empty() || path.starts_with(&root_prefix)) {
            out.removed.push(path.clone());
        }
    }
    out.removed.sort();

    Ok(out)
}

fn skipped_entry(path: &Path, reason: &str) -> ScanEntry {
    ScanEntry {
        path: crate::platform::norm_key_path(path),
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

/// 合并两轮扫描结果，判断哪些文件需要重扫。
/// 口径与增量扫描一致：路径在 + size/mtime 未变 + quick_hash 未变 → 跳过。
pub fn diff_incremental(previous: &[ScanEntry], current: &[ScanEntry]) -> IncrementalDiff {
    use std::collections::HashMap;
    let prev: HashMap<&str, &ScanEntry> = previous.iter().map(|e| (e.path.as_str(), e)).collect();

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

/// 扫目录时认定的扩展名。`xxx.fb2.zip` 也算 fb2（B5 已支持这种打包）。
fn scan_ext(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    if name.ends_with(".fb2.zip") {
        return Some("fb2".to_string());
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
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
        // 只统计扩展名命中的文件（.txt 从 B4-01 起也算受支持格式）
        assert_eq!(summary.scanned, 2);
        assert_eq!(summary.accepted, 0);
        assert_eq!(summary.skipped, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_skips_unchanged_and_reports_removed() {
        let dir = std::env::temp_dir().join("bookshelf-incr-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.epub");
        let b = dir.join("b.epub");
        std::fs::write(&a, vec![1u8; 1024]).unwrap();
        std::fs::write(&b, vec![2u8; 1024]).unwrap();

        let opts = ScanOptions {
            min_size_kb: 0,
            ..Default::default()
        };
        let first = scan_dir(&dir, &opts).unwrap();
        assert_eq!(first.accepted, 2);
        let known: std::collections::HashMap<String, KnownEntry> = first
            .entries
            .iter()
            .map(|e| {
                (
                    e.path.clone(),
                    KnownEntry {
                        size: e.size,
                        mtime: e.mtime,
                        quick_hash: e.quick_hash.clone(),
                    },
                )
            })
            .collect();

        // 一轮什么都不动：一个指纹都不许算
        let second = scan_dir_incremental(&dir, &opts, &known).unwrap();
        assert_eq!(second.scanned, 2);
        assert_eq!(second.unchanged, 2);
        assert_eq!(second.hashed, 0);
        assert!(second.added.is_empty() && second.changed.is_empty() && second.removed.is_empty());

        // 改一个文件、删一个文件
        std::fs::write(&a, vec![9u8; 2048]).unwrap();
        std::fs::remove_file(&b).unwrap();
        let third = scan_dir_incremental(&dir, &opts, &known).unwrap();
        assert_eq!(third.changed.len(), 1);
        assert_eq!(third.removed, vec![b.display().to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn counts_skip_reasons_and_ignores_temp_files() {
        let dir = std::env::temp_dir().join("bookshelf-skipstats-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join("a.epub"), vec![7u8; 4096]).unwrap();
        std::fs::write(dir.join("~$w.epub"), vec![7u8; 4096]).unwrap();
        std::fs::write(dir.join("downloading.epub.crdownload"), vec![7u8; 4096]).unwrap();
        std::fs::write(dir.join("notes.xyz"), b"text").unwrap();
        std::fs::write(dir.join(".hidden").join("b.epub"), vec![7u8; 4096]).unwrap();

        let opts = ScanOptions {
            min_size_kb: 0,
            ..Default::default()
        };
        let s = scan_dir(&dir, &opts).unwrap();
        assert_eq!(s.accepted, 1);
        assert_eq!(s.skip_stats.temp, 2);
        assert_eq!(s.skip_stats.unsupported, 1);
        assert_eq!(s.skip_stats.hidden, 1);
        assert_eq!(s.skip_stats.too_small, 0);
        assert_eq!(s.skip_stats.total(), 4);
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

    #[test]
    fn caps_skipped_details_at_limit() {
        let dir = std::env::temp_dir().join("bookshelf-skipcap-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 造 MAX_SKIPPED_DETAILS + 20 个小文件（全部 too_small），验证明细限流、计数全量
        let total = MAX_SKIPPED_DETAILS + 20;
        for i in 0..total {
            std::fs::write(dir.join(format!("small_{i}.epub")), vec![1u8; 4]).unwrap();
        }
        let opts = ScanOptions {
            min_size_kb: 50,
            ..Default::default()
        };
        // 全量 scan_dir：skipped 总数正确，entries 里 skipped 明细不超过上限
        let summary = scan_dir(&dir, &opts).unwrap();
        assert_eq!(summary.skipped, total);
        assert_eq!(summary.skip_stats.too_small, total);
        let skipped_details = summary
            .entries
            .iter()
            .filter(|e| e.skip_reason.is_some())
            .count();
        assert_eq!(skipped_details, MAX_SKIPPED_DETAILS);

        // 增量 scan_dir_incremental：skipped 明细同样限流
        let inc = scan_dir_incremental(&dir, &opts, &std::collections::HashMap::new()).unwrap();
        assert_eq!(inc.skip_stats.too_small, total);
        assert_eq!(inc.skipped.len(), MAX_SKIPPED_DETAILS);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

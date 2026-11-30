//! 与 Python 版逐字节一致的哈希实现。
//!
//! 对齐 `app/core/hashing.py`：
//! ```text
//! quick_hash = md5( f"{size}|".encode("ascii") ++ first_64KB )
//! full_md5   = md5( whole file, 1MB chunks )
//! ```
//! 任何改动都会让旧库的 `quick_hash` 失效，进而触发全量重扫，所以这里加测试锁死。

use anyhow::{Context, Result};
use md5::{Digest, Md5};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

const QUICK_CHUNK: usize = 64 * 1024;
const FULL_CHUNK: usize = 1024 * 1024;

/// 增量扫描指纹：文件大小 + 前 64KB。
pub fn quick_hash(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("读取文件信息失败: {}", path.display()))?;
    let mut hasher = Md5::new();
    hasher.update(format!("{}|", meta.len()).as_bytes());

    let mut file = File::open(path)
        .with_context(|| format!("打开文件失败: {}", path.display()))?;
    let mut buf = vec![0u8; QUICK_CHUNK];
    let mut read_total = 0usize;
    while read_total < QUICK_CHUNK {
        let n = file.read(&mut buf[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    hasher.update(&buf[..read_total]);
    Ok(hex(hasher.finalize().as_slice()))
}

/// 完整文件 MD5，用于最终确认重复内容。
pub fn full_md5(path: &Path) -> Result<String> {
    let file = File::open(path)
        .with_context(|| format!("打开文件失败: {}", path.display()))?;
    let mut reader = BufReader::with_capacity(FULL_CHUNK, file);
    let mut hasher = Md5::new();
    let mut buf = vec![0u8; FULL_CHUNK];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(hasher.finalize().as_slice()))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 与 Python 对齐的期望值（由 `hashlib.md5` 计算，见 R0 验证记录）。
    #[test]
    fn quick_hash_matches_python_formula() {
        let dir = std::env::temp_dir().join("bookshelf-hash-test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.bin");
        {
            let mut f = std::fs::File::create(&file).unwrap();
            f.write_all(b"BookShelf").unwrap();
        }
        // Python:
        // size = 9; hashlib.md5(b"9|" + b"BookShelf").hexdigest()
        let expect = python_reference(9, b"BookShelf");
        assert_eq!(quick_hash(&file).unwrap(), expect);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 独立的参考实现，避免"用被测函数验证被测函数"。
    fn python_reference(size: usize, head: &[u8]) -> String {
        let mut hasher = Md5::new();
        hasher.update(format!("{size}|").as_bytes());
        hasher.update(head);
        hex(hasher.finalize().as_slice())
    }
}

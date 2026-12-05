//! R8 B2：搬文件。统一「同卷 rename，跨卷 copy+remove」这一件小事。
//!
//! 为什么单独一层：跨盘（C: → D:）的 `fs::rename` 一定失败（Windows 返回
//! `Access is denied`/`ERROR_NOT_SAME_DEVICE`，Unix 返回 `EXDEV`），而书格
//! 最常见的用法恰恰是「书在 D 盘、归档到 E 盘」。以前每个调用点自己 `fs::rename`
//! 失败就 `eprintln` 跳过，用户看到的是「已移动 3 本」而实际只动了 1 本。
//!
//! 语义要求（比 `fs::rename` 严一点，比 `fs::copy` 也严一点）：
//! - 目标已存在时不覆盖：直接报错，交给调用方去改名；
//! - 复制成功但删除源失败时，把副本删掉再报错，不留半套；
//! - 报错信息带两个路径，用户能看懂是哪一步。

use anyhow::{bail, Context, Result};
use std::fs;
use std::io;
use std::path::Path;

/// 搬一个文件（或目录）到 `to`。目标已存在则报错，不覆盖。
pub fn move_file(from: &Path, to: &Path) -> Result<()> {
    if !from.exists() {
        bail!("源文件不在了: {}", from.display());
    }
    if to.exists() {
        bail!("目标已存在，不覆盖: {}", to.display());
    }
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("建目标目录失败: {}", parent.display()))?;
        }
    }
    // 同一卷：rename 是原子的，一步到位
    match fs::rename(from, to) {
        Ok(()) => return Ok(()),
        Err(rename_err) => {
            if !from.is_file() {
                // 目录跨卷要递归复制，这里没这个需求，直接报原错误
                return Err(rename_err)
                    .with_context(|| format!("搬不动: {} → {}", from.display(), to.display()));
            }
            // 跨卷走 copy + remove。copy 也失败时，把 rename 的原因一起带上，
            // 否则用户只看到「复制失败」，其实是「跨盘」这个前提。
            match fs::copy(from, to) {
                Ok(_) => {}
                Err(copy_err) => {
                    let _ = fs::remove_file(to);
                    bail!(
                        "搬移失败: {} → {}（改名: {rename_err}；复制: {copy_err}）",
                        from.display(),
                        to.display()
                    );
                }
            }
        }
    }
    // 复制完了删源；删不掉就把副本撤掉，避免出现「两份一样的书」
    if let Err(e) = fs::remove_file(from) {
        let _ = fs::remove_file(to);
        return Err(e)
            .with_context(|| format!("复制成功但删不掉源文件: {}", from.display()));
    }
    Ok(())
}

/// 复制一个文件到 `to`。目标已存在则报错。
pub fn copy_file(from: &Path, to: &Path) -> Result<u64> {
    if !from.is_file() {
        bail!("源文件不在了: {}", from.display());
    }
    if to.exists() {
        bail!("目标已存在，不覆盖: {}", to.display());
    }
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("建目标目录失败: {}", parent.display()))?;
        }
    }
    fs::copy(from, to).with_context(|| format!("复制失败: {} → {}", from.display(), to.display()))
}

/// 目标路径上有没有东西（供调用方在搬之前自己算个唯一名）。
pub fn exists(p: &Path) -> bool {
    p.exists()
}

/// 判断一个 io 错误是不是「跨卷」。
///
/// 只用来生成更准的提示语；`move_file` 不依赖它做分流（一律尝试 copy），
/// 因为 Windows 的报错码在不同场景下会漂。
pub fn is_cross_device(e: &io::Error) -> bool {
    // Unix EXDEV = 17；Windows ERROR_NOT_SAME_DEVICE = 17 也是同一个值
    e.raw_os_error() == Some(17)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("bs_move_{}_{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn moves_file_and_creates_parent() {
        let d = tmp("move");
        let from = d.join("a.txt");
        fs::write(&from, b"hello").unwrap();
        let to = d.join("sub").join("b.txt");
        move_file(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read(&to).unwrap(), b"hello");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn refuses_to_overwrite() {
        let d = tmp("over");
        let from = d.join("a.txt");
        let to = d.join("b.txt");
        fs::write(&from, b"new").unwrap();
        fs::write(&to, b"old").unwrap();
        let err = move_file(&from, &to).unwrap_err();
        assert!(err.to_string().contains("不覆盖"), "{err}");
        assert_eq!(fs::read(&to).unwrap(), b"old", "目标不能被改");
        assert!(from.exists(), "源也不能被动");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_source_is_reported() {
        let d = tmp("missing");
        let err = move_file(&d.join("nope.txt"), &d.join("x.txt")).unwrap_err();
        assert!(err.to_string().contains("源文件不在了"), "{err}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn copy_file_keeps_source() {
        let d = tmp("copy");
        let from = d.join("a.txt");
        fs::write(&from, b"data").unwrap();
        let to = d.join("c.txt");
        assert_eq!(copy_file(&from, &to).unwrap(), 4);
        assert!(from.exists() && to.exists());
        assert!(copy_file(&from, &to).is_err(), "目标存在要拒绝");
        let _ = fs::remove_dir_all(&d);
    }
}

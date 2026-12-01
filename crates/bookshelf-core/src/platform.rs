//! 平台差异的唯一出口。
//!
//! 目标：让扫描、批量、桌面壳都不再直接读 `APPDATA` 或写 `#[cfg(windows)]`，
//! 以后移植 Linux / macOS / Android 只需在这里加分支。
//!
//! 约定：
//! - 数据目录用 `data_dir()`，里面放 `library.db`、`scan-log.jsonl`、`trash/`；
//! - 隐藏判定统一走 `is_hidden()`（Unix 看 `.` 前缀，Windows 还看 Hidden 属性）；
//! - 路径比较用字符串前綴（`starts_with_path`），不依赖分隔符细节。

use std::path::{Path, PathBuf};

/// 应用数据目录名（Windows 下是 `%APPDATA%\BookShelf`）。
pub const APP_DIR_NAME: &str = "BookShelf";

/// 当前平台名，写日志/诊断用。
pub fn name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

/// 每个用户的应用数据目录（不创建，只给路径）。
///
/// | 平台 | 位置 |
/// | --- | --- |
/// | Windows | `%APPDATA%\BookShelf` |
/// | macOS | `~/Library/Application Support/BookShelf` |
/// | Linux | `$XDG_DATA_HOME/BookShelf` 或 `~/.local/share/BookShelf` |
/// | Android | 由宿主传入的私有目录（`BOOKSHELF_DATA_DIR` 环境变量） |
pub fn data_dir() -> PathBuf {
    // 显式覆盖优先：测试、便携版、移动端壳都用它
    if let Ok(dir) = std::env::var("BOOKSHELF_DATA_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join(APP_DIR_NAME);
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join(APP_DIR_NAME);
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(APP_DIR_NAME);
        }
    }

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join(APP_DIR_NAME);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local").join("share").join(APP_DIR_NAME);
        }
    }

    PathBuf::from(".").join(APP_DIR_NAME)
}

/// 回收站根目录：`<数据目录>/trash`。
pub fn trash_dir() -> PathBuf {
    data_dir().join("trash")
}

/// 隐藏判定：路径任一段以 `.` 开头，或（Windows）文件带 Hidden 属性。
///
/// `meta` 由调用方传入时复用，避免整库扫描时为每本书多 stat 一次。
pub fn is_hidden(path: &Path, root: &Path, meta: Option<&std::fs::Metadata>) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    for part in rel.components() {
        let name = part.as_os_str().to_string_lossy();
        if name.starts_with('.') {
            return true;
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if let Some(m) = meta {
            if m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
                return true;
            }
        }
    }

    let _ = meta;
    false
}

/// 归一化根目录字符串，供 `LIKE '前缀%'` 之类使用（去掉结尾分隔符）。
pub fn root_prefix(root: &str) -> String {
    root.trim_end_matches(['\\', '/']).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_ends_with_app_name() {
        let d = data_dir();
        assert_eq!(d.file_name().and_then(|s| s.to_str()), Some(APP_DIR_NAME));
    }

    #[test]
    fn hidden_by_dot_and_meta_free() {
        let root = Path::new("/books");
        assert!(is_hidden(Path::new("/books/.trash/a.epub"), root, None));
        assert!(!is_hidden(Path::new("/books/a.epub"), root, None));
    }

    #[test]
    fn root_prefix_trims_separators() {
        assert_eq!(root_prefix("F:\\E-book\\"), "F:\\E-book");
        assert_eq!(root_prefix("/home/me/books/"), "/home/me/books");
    }
}

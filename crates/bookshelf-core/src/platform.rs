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
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(APP_DIR_NAME);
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

/// 把路径归一成「同一个文件只有一种写法」的字符串，入库存的就是它。
///
/// 为什么必须归一：`books.file_path` 是唯一键，但 `E:/Books/a.epub`、
/// `E:\Books\a.epub`、`e:\Books\a.epub` 在 SQLite 眼里是三个不同字符串。
/// 同一个目录换个写法扫一遍，书就翻倍（实测 34 本变 68 本），
/// 左栏的作者/系列/文件夹计数跟着翻倍，批量操作只作用于其中一行。
///
/// 规则：
/// - 剥掉 Win32 长路径前缀 `\\?\` / `\\?\UNC\`；
/// - Windows：`/` 统一成 `\`、盘符大写、连续分隔符压一个；
/// - 去掉结尾分隔符（`C:\` 这种盘根保留一个）；
/// - 非 Windows：只压 `/` 和去尾部 `/`，不动大小写（区分大小写的文件系统）。
pub fn norm_key(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return s;
    }
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }

    if cfg!(target_os = "windows") {
        s = s.replace('/', "\\");
        // UNC 开头那两个反斜杠要留住，只压缩后面出现的连续分隔符
        let unc = s.starts_with(r"\\");
        let body = if unc { &s[2..] } else { s.as_str() };
        let mut out = String::with_capacity(s.len());
        let mut prev_sep = false;
        for ch in body.chars() {
            if ch == '\\' {
                if !prev_sep {
                    out.push(ch);
                }
                prev_sep = true;
            } else {
                out.push(ch);
                prev_sep = false;
            }
        }
        s = if unc { format!(r"\\{out}") } else { out };

        // 盘符统一大写：`e:\books` 与 `E:\books` 是同一个目录
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let upper = (bytes[0] as char).to_ascii_uppercase().to_string();
            s.replace_range(0..1, &upper);
        }
        // 结尾分隔符去掉，但 `C:\` 保留
        while s.len() > 1 && s.ends_with('\\') {
            if s.len() == 3 && s.as_bytes()[1] == b':' {
                break;
            }
            s.pop();
        }
    } else {
        while s.contains("//") {
            s = s.replace("//", "/");
        }
        if s.len() > 1 {
            s = s.trim_end_matches('/').to_string();
        }
    }
    s
}

/// `Path` 版本的 `norm_key`：扫描结果、命令层拼出来的路径都用它。
pub fn norm_key_path(p: &Path) -> String {
    norm_key(&p.to_string_lossy())
}

/// 归一化根目录字符串，供 `LIKE '前缀%'` 之类使用（去掉结尾分隔符）。
pub fn root_prefix(root: &str) -> String {
    norm_key(root)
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
        if cfg!(target_os = "windows") {
            assert_eq!(root_prefix("F:\\E-book\\"), "F:\\E-book");
            assert_eq!(root_prefix("F:/E-book/"), "F:\\E-book");
        } else {
            assert_eq!(root_prefix("/home/me/books/"), "/home/me/books");
            assert_eq!(root_prefix("F:\\E-book\\"), "F:\\E-book");
        }
    }

    #[test]
    fn norm_key_unifies_path_spellings() {
        assert_eq!(norm_key(""), "");
        assert_eq!(norm_key("   "), "");
        if cfg!(target_os = "windows") {
            let want = r"E:\Books\a.epub";
            assert_eq!(norm_key(r"E:\Books\a.epub"), want);
            assert_eq!(norm_key("E:/Books/a.epub"), want);
            assert_eq!(norm_key(r"e:\Books\a.epub"), want);
            assert_eq!(norm_key(r"E:\\Books\\a.epub"), want);
            assert_eq!(norm_key(r"\\?\E:\Books\a.epub"), want);
            assert_eq!(norm_key(r"E:\Books\a.epub  "), want);
            assert_eq!(norm_key(r"E:\Books\"), r"E:\Books");
            assert_eq!(norm_key(r"E:\"), r"E:\");
            assert_eq!(norm_key(r"\\srv\share\"), r"\\srv\share");
            assert_eq!(norm_key(r"\\?\UNC\srv\share\b.epub"), r"\\srv\share\b.epub");
        } else {
            assert_eq!(norm_key("/home/me/books//a.epub"), "/home/me/books/a.epub");
            assert_eq!(norm_key("/home/me/books/a.epub/"), "/home/me/books/a.epub");
            assert_eq!(norm_key("/home/me/books/"), "/home/me/books");
            // 反斜杠在 Unix 上是文件名字符，不能被当分隔符
            assert_eq!(norm_key(r"/books/a\b.epub"), r"/books/a\b.epub");
        }
    }
}

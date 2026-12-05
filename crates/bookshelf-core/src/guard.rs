//! R8 A3：路径围栏。
//!
//! 这个模块只做两件事，都要求**纯函数、可单测**：
//!
//! 1. `sanitize_key` / `checked_key`：书籍键（`quick_hash`）一旦参与拼路径，就必须
//!    只剩 `[A-Za-z0-9_-]`。以前 `covers.join(format!("{key}.jpg"))` 是裸拼，
//!    key 里塞 `..\..\` 就能把文件写到任意位置。
//! 2. `ensure_within`：目标路径必须落在给定根目录内。用来在「按模板生成新路径」
//!    这种由用户输入参与构造的场景里，挡住 `..` 穿越和「同前缀兄弟目录」误判
//!    （`D:\lib2` 不算在 `D:\lib` 里）。
//!
//! 定位：命令层的最后一道闸，不是权限系统。真正的授权判断（哪些目录算"用户的库"）
//! 留在 `main.rs` 的 `authorized_roots`。

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// 键里允许出现的字符。写文件、拼目录一律先过这里。
const KEY_MAX_LEN: usize = 128;

/// 过滤式净化：把非法字符直接丢掉。空结果由调用方判。
///
/// 只用于「已经有了合法 key，怕个别脏字符」的场景；**命令入口请用 `checked_key`**，
/// 那里会拒绝而不是改写，避免两个不同的脏 key 净化后撞成同一个文件。
pub fn sanitize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(KEY_MAX_LEN)
        .collect()
}

/// 严格校验：键必须非空、长度合规、且只含安全字符。
///
/// 返回 `Err` 时信息是给用户看的中文，命令层可以直接往上抛。
pub fn checked_key(key: &str) -> Result<&str, String> {
    if key.is_empty() {
        return Err("书籍标识为空".to_string());
    }
    if key.len() > KEY_MAX_LEN {
        return Err(format!("书籍标识过长（{} 字符）", key.len()));
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("书籍标识含非法字符：{key}"));
    }
    Ok(key)
}

/// 路径里是否出现 `..` 段（无论后面有没有东西）。
///
/// 只看组件，不做字符串匹配——`..foo`、`a..b` 这类正常文件名不会被误判。
pub fn has_parent_escape(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .components()
        .any(|c| matches!(c, Component::ParentDir))
}

/// 用户传入的目录参数：必须是绝对路径、不能含 `..`。
pub fn checked_dir(input: &str, what: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(format!("{what}不能为空"));
    }
    let p = PathBuf::from(trimmed);
    if has_parent_escape(&p) {
        return Err(format!("{what}不能包含 ..：{trimmed}"));
    }
    if !p.is_absolute() {
        return Err(format!("{what}必须是绝对路径：{trimmed}"));
    }
    Ok(p)
}

/// 目标路径是否位于 `base` 之内（按组件比较，Windows 下忽略大小写）。
pub fn is_within(base: &Path, target: &Path) -> bool {
    let mut b = base.components();
    let mut t = target.components();
    loop {
        match (b.next(), t.next()) {
            (None, _) => return true,
            (Some(bc), Some(tc)) => {
                if !component_eq(bc, tc) {
                    return false;
                }
            }
            (Some(_), None) => return false,
        }
    }
}

fn component_eq(a: Component<'_>, b: Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

/// 规范化目标路径并确认它在 `base` 内，返回规范化后的绝对路径。
///
/// 目标文件可能还不存在（归档时要新建），所以先找到最近的已存在祖先做
/// `canonicalize`，再把剩下的名字拼回去——这样符号链接、`..`、大小写别名
/// 都会被折算成真实路径，绕不过去。
pub fn ensure_within(base: &Path, target: &Path) -> Result<PathBuf, String> {
    if has_parent_escape(target) {
        return Err(format!("目标路径含 ..：{}", target.display()));
    }
    let canon_base = base
        .canonicalize()
        .map_err(|e| format!("目录不可用（{}）：{e}", base.display()))?;

    let mut probe = target.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    while !probe.exists() {
        match (probe.file_name().map(|s| s.to_os_string()), probe.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                probe = parent.to_path_buf();
            }
            _ => return Err(format!("路径无法解析：{}", target.display())),
        }
    }
    let mut full = probe
        .canonicalize()
        .map_err(|e| format!("路径无法解析（{}）：{e}", probe.display()))?;
    for name in tail.iter().rev() {
        full.push(name);
    }
    if !is_within(&canon_base, &full) {
        return Err(format!(
            "目标路径越界：{} 不在 {} 内",
            full.display(),
            canon_base.display()
        ));
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_safe_chars_only() {
        assert_eq!(
            sanitize_key("5dc1fbd422c9016d6ae89d624260f46c"),
            "5dc1fbd422c9016d6ae89d624260f46c"
        );
        assert_eq!(sanitize_key("../../Windows/win.ini"), "Windowswinini");
        assert_eq!(sanitize_key("a b\\c/d"), "abcd");
    }

    #[test]
    fn checked_key_rejects_traversal_and_junk() {
        assert!(checked_key("5dc1fbd422c9016d6ae89d624260f46c").is_ok());
        assert!(checked_key("a-b_c9").is_ok());
        assert!(checked_key("").is_err());
        assert!(checked_key("../../x").is_err());
        assert!(checked_key("a/b").is_err());
        assert!(checked_key("a b").is_err());
        assert!(checked_key(&"a".repeat(200)).is_err());
    }

    #[test]
    fn parent_escape_detects_only_real_dotdot() {
        assert!(has_parent_escape(Path::new("../x")));
        assert!(has_parent_escape(Path::new("D:\\lib\\..\\Windows")));
        assert!(!has_parent_escape(Path::new("D:\\lib\\..foo\\a..b")));
    }

    #[test]
    fn checked_dir_requires_absolute_without_dotdot() {
        assert!(checked_dir("D:\\lib", "书库目录").is_ok());
        assert!(checked_dir("", "书库目录").is_err());
        assert!(checked_dir("lib", "书库目录").is_err());
        assert!(checked_dir("D:\\lib\\..\\Windows", "书库目录").is_err());
    }

    #[test]
    fn is_within_ignores_sibling_prefix() {
        let base = Path::new("D:\\lib");
        assert!(is_within(base, Path::new("D:\\lib\\a\\b.epub")));
        assert!(is_within(base, Path::new("D:\\lib")));
        // 字符串前缀相同但不是一个目录
        assert!(!is_within(base, Path::new("D:\\lib2\\a.epub")));
        // 回到上级
        assert!(!is_within(base, Path::new("D:\\other")));
    }

    #[test]
    fn ensure_within_accepts_new_subdir_and_rejects_escape() {
        let tmp = std::env::temp_dir().join(format!("bs_guard_{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("sub")).unwrap();
        let base = tmp.canonicalize().unwrap();

        // 还不存在的新文件、新子目录都允许
        let ok = ensure_within(&base, &base.join("sub").join("new.epub")).unwrap();
        assert!(ok.starts_with(&base));
        assert!(ensure_within(&base, &base.join("deep/er/new.epub")).is_ok());

        // .. 一律拒
        assert!(ensure_within(&base, &base.join("..").join("evil.epub")).is_err());
        // 兄弟目录拒
        let sibling = base.parent().unwrap().join("bs_guard_sibling");
        std::fs::create_dir_all(&sibling).unwrap();
        assert!(ensure_within(&base, &sibling.join("x.epub")).is_err());
        let _ = std::fs::remove_dir_all(&sibling);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

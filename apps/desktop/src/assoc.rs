//! 0.1.86：本机文件关联（Windows，按用户 HKCU，不需要管理员权限）。
//!
//! - 安装版：NSIS 已在安装时登记「打开方式」候选；这里负责把用户勾选的格式
//!   真正设成默认打开程序，并支持随时取消。
//! - 绿色版：默认不写注册表，首次启动由前端向导询问；之后可在设置里改。
//! - 只碰目录里的电子书格式，不动其它文件类型。
//!
//! 全部通过 `reg.exe` 操作，不引入额外依赖；失败信息原样返回给界面。

use serde::Serialize;
use std::path::PathBuf;
use std::process::Command;

/// 统一子进程入口：Windows 下加 CREATE_NO_WINDOW，避免 reg.exe 等控制台程序闪黑框。
#[cfg(windows)]
pub fn hidden_command(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new(program);
    cmd.creation_flags(0x0800_0000);
    cmd
}

#[cfg(not(windows))]
pub fn hidden_command(program: &str) -> Command {
    Command::new(program)
}

/// 默认关联（推荐勾选）
pub const DEFAULT_EXTS: &[(&str, &str)] = &[
    ("epub", "EPUB 电子书"),
    ("pdf", "PDF 文档"),
    ("mobi", "MOBI 电子书"),
    ("azw3", "AZW3 电子书"),
    ("txt", "纯文本"),
];

/// 可选关联
pub const OPTIONAL_EXTS: &[(&str, &str)] = &[
    ("azw", "AZW 电子书"),
    ("prc", "PRC 电子书"),
    ("fb2", "FB2 电子书"),
    ("html", "HTML 网页"),
    ("htm", "HTM 网页"),
    ("xhtml", "XHTML 网页"),
    ("rtf", "RTF 文档"),
    ("odt", "ODT 文档"),
    ("opf", "OPF 书目"),
    ("docx", "Word 文档"),
];

/// 仅关联不解析（能双击打开，但能力有限）
pub const LIMITED_EXTS: &[(&str, &str)] = &[
    ("djvu", "DjVu 扫描件"),
    ("cbr", "CBR 漫画"),
    ("cb7", "CB7 漫画"),
];

#[derive(Debug, Clone, Serialize)]
pub struct AssocItem {
    pub ext: String,
    pub label: String,
    /// default / optional / limited
    pub tier: String,
    /// 已关联 / 未关联 / 被其他程序占用
    pub status: String,
    /// 当前占用者（ProgId 或空）
    pub owner: String,
    pub prog_id: String,
}

fn catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend(DEFAULT_EXTS.iter().map(|(e, l)| (*e, *l, "default")));
    out.extend(OPTIONAL_EXTS.iter().map(|(e, l)| (*e, *l, "optional")));
    out.extend(LIMITED_EXTS.iter().map(|(e, l)| (*e, *l, "limited")));
    out
}

fn prog_id(ext: &str) -> String {
    format!("BookShelf.{ext}")
}

fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Option<String> {
    let out = hidden_command("reg").args(args).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(windows)]
fn query_default(ext: &str) -> Option<String> {
    let key = format!("HKCU\\Software\\Classes\\.{ext}");
    let text = run_reg(&["query", &key, "/ve"])?;
    for line in text.lines() {
        if let Some(pos) = line.find("REG_SZ") {
            let v = line[pos + "REG_SZ".len()..].trim();
            return Some(v.to_string());
        }
    }
    None
}

#[cfg(not(windows))]
fn query_default(_ext: &str) -> Option<String> {
    None
}

#[cfg(windows)]
fn reg_add(key: &str, value: Option<&str>, data: &str) -> Result<(), String> {
    let mut args = vec!["add", key, "/f"];
    match value {
        Some(name) => {
            args.insert(2, "/v");
            args.insert(3, name);
        }
        None => {
            args.insert(2, "/ve");
        }
    }
    args.insert(args.len() - 1, "/d");
    args.insert(args.len() - 1, data);
    let out = hidden_command("reg")
        .args(&args)
        .output()
        .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(not(windows))]
fn reg_add(_key: &str, _value: Option<&str>, _data: &str) -> Result<(), String> {
    Err("文件关联只支持 Windows".into())
}

#[cfg(windows)]
fn reg_delete_value(key: &str) -> Result<(), String> {
    let out = hidden_command("reg")
        .args(["delete", key, "/ve", "/f"])
        .output()
        .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(not(windows))]
fn reg_delete_value(_key: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn reg_delete_key(key: &str) {
    let _ = hidden_command("reg").args(["delete", key, "/f"]).output();
}

#[cfg(not(windows))]
fn reg_delete_key(_key: &str) {}

/// 拓展名 → 当前状态。只有默认值等于我们的 ProgId 才算「已关联」。
fn status_of(ext: &str) -> (String, String) {
    let pid = prog_id(ext);
    match query_default(ext).filter(|s| !s.trim().is_empty()) {
        Some(v) if v.eq_ignore_ascii_case(&pid) => ("已关联".into(), pid),
        Some(v) => ("被其他程序占用".into(), v),
        None => ("未关联".into(), String::new()),
    }
}

fn enable_one(ext: &str, label: &str) -> Result<(), String> {
    let Some(exe) = exe_path() else {
        return Err("取不到程序路径".into());
    };
    let exe = exe.display().to_string();
    let pid = prog_id(ext);
    let base = format!("HKCU\\Software\\Classes\\{pid}");
    reg_add(&base, None, &format!("书格 · {label}"))?;
    reg_add(
        &format!("{base}\\DefaultIcon"),
        None,
        &format!("\"{exe}\",0"),
    )?;
    reg_add(
        &format!("{base}\\shell\\open\\command"),
        None,
        &format!("\"{exe}\" \"%1\""),
    )?;
    // 「打开方式 → 更多应用」里能看到书格
    let _ = reg_add(
        "HKCU\\Software\\Classes\\Applications\\BookShelf.exe",
        Some("FriendlyAppName"),
        "书格",
    );
    let _ = reg_add(
        "HKCU\\Software\\Classes\\Applications\\BookShelf.exe\\shell\\open\\command",
        None,
        &format!("\"{exe}\" \"%1\""),
    );
    let _ = reg_add(
        "HKCU\\Software\\Classes\\Applications\\BookShelf.exe\\SupportedTypes",
        Some(&format!(".{ext}")),
        "",
    );
    // 最后才改默认值；前面失败就不会抢走现有打开方式
    reg_add(&format!("HKCU\\Software\\Classes\\.{ext}"), None, &pid)
}

fn disable_one(ext: &str) {
    let pid = prog_id(ext);
    if query_default(ext)
        .map(|v| v.eq_ignore_ascii_case(&pid))
        .unwrap_or(false)
    {
        let _ = reg_delete_value(&format!("HKCU\\Software\\Classes\\.{ext}"));
    }
    reg_delete_key(&format!("HKCU\\Software\\Classes\\{pid}"));
}

fn known_ext(ext: &str) -> Option<(&'static str, &'static str)> {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    catalog()
        .into_iter()
        .find(|(x, _, _)| *x == e)
        .map(|(x, l, _)| (x, l))
}

#[tauri::command]
pub fn file_assoc_list() -> Vec<AssocItem> {
    catalog()
        .into_iter()
        .map(|(ext, label, tier)| {
            let (status, owner) = status_of(ext);
            AssocItem {
                ext: ext.into(),
                label: label.into(),
                tier: tier.into(),
                status,
                owner,
                prog_id: prog_id(ext),
            }
        })
        .collect()
}

/// 返回实际修改成功的格式数；失败原因合并成一条。
#[tauri::command]
pub fn file_assoc_set(exts: Vec<String>, on: bool) -> Result<usize, String> {
    let mut ok = 0usize;
    let mut errs: Vec<String> = Vec::new();
    for raw in exts {
        let Some((ext, label)) = known_ext(&raw) else {
            continue;
        };
        if on {
            match enable_one(ext, label) {
                Ok(()) => ok += 1,
                Err(e) => errs.push(format!(".{ext}: {e}")),
            }
        } else {
            disable_one(ext);
            ok += 1;
        }
    }
    if errs.is_empty() {
        Ok(ok)
    } else {
        Err(format!("成功 {ok} 个；失败：{}", errs.join("；")))
    }
}

#[tauri::command]
pub fn file_assoc_recommended(on: bool) -> Result<usize, String> {
    let exts = DEFAULT_EXTS
        .iter()
        .map(|(e, _)| e.to_string())
        .collect::<Vec<_>>();
    file_assoc_set(exts, on)
}

/// 恢复默认：推荐格式开、其余关。
#[tauri::command]
pub fn file_assoc_reset() -> Result<usize, String> {
    let mut ok = 0usize;
    let mut errs: Vec<String> = Vec::new();
    for (ext, label, tier) in catalog() {
        if tier == "default" {
            match enable_one(ext, label) {
                Ok(()) => ok += 1,
                Err(e) => errs.push(format!(".{ext}: {e}")),
            }
        } else {
            disable_one(ext);
            ok += 1;
        }
    }
    if errs.is_empty() {
        Ok(ok)
    } else {
        Err(format!("成功 {ok} 个；失败：{}", errs.join("；")))
    }
}

/// 卸载 / 删目录前清理本程序写过的键。
#[tauri::command]
pub fn file_assoc_cleanup() -> Result<usize, String> {
    let mut ok = 0usize;
    for (ext, _, _) in catalog() {
        disable_one(ext);
        ok += 1;
    }
    reg_delete_key("HKCU\\Software\\Classes\\Applications\\BookShelf.exe");
    Ok(ok)
}

/// 绿色版（安装目录里没有 uninstall.exe）首次启动要弹关联向导。
#[tauri::command]
pub fn file_assoc_portable() -> bool {
    let Some(exe) = exe_path() else {
        return false;
    };
    let dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    !dir.join("uninstall.exe").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_three_tiers_and_unique_exts() {
        let all = catalog();
        assert!(all.iter().any(|(e, _, t)| *e == "epub" && *t == "default"));
        assert!(all.iter().any(|(e, _, t)| *e == "opf" && *t == "optional"));
        assert!(all.iter().any(|(e, _, t)| *e == "cbr" && *t == "limited"));
        let mut seen = std::collections::HashSet::new();
        for (e, _, _) in &all {
            assert!(seen.insert(*e), "重复扩展名：{e}");
        }
    }

    #[test]
    fn normalizes_and_rejects_unknown_ext() {
        assert_eq!(known_ext(".EPUB"), Some(("epub", "EPUB 电子书")));
        assert_eq!(known_ext("  PDF "), Some(("pdf", "PDF 文档")));
        assert_eq!(known_ext("exe"), None);
    }
}

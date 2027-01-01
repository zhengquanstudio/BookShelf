//! 本机文件关联（Windows，按用户 HKCU，不需要管理员权限）。
//!
//! - 安装版：NSIS 已在安装时登记「打开方式」候选；这里负责把用户勾选的格式
//!   真正设成默认打开程序，并支持随时取消。
//! - 绿色版：默认不写注册表，首次启动由前端向导询问；之后可在设置里改。
//! - 只碰目录里的电子书格式，不动其它文件类型。
//!
//! 全部通过 `reg.exe` 操作，不引入额外依赖；失败信息原样返回给界面。
//!
//! v0.2.12 分层（推荐 / 可选 / 预留）：
//! - 推荐：EPUB / KEPUB / MOBI / AZW3 / AZW / FB2，一键关联。
//! - 可选：PDF / DOCX / TXT / HTML / HTM / MD / CBZ / CBR / CB7 / RTF / ODT，
//!   由用户手动勾选；CBR / CB7 标注「能力有限」。
//! - 预留：AZW4 / CHM / DJVU / KFX 等，暂不注册、不显示为可关联。
//!   后续启用方式：把对应扩展名从 `RESERVED_FORMATS` 移到 `OPTIONAL_FORMATS`，
//!   并确认 `icons/formats/<EXT>.ico` 已生成即可。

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

/// 推荐关联（一键关联，不含 PDF/DOCX/TXT/HTML/HTM）。
pub const RECOMMENDED_FORMATS: &[(&str, &str)] = &[
    ("epub", "EPUB 电子书"),
    ("kepub", "KEPUB 电子书"),
    ("mobi", "MOBI 电子书"),
    ("azw3", "AZW3 电子书"),
    ("azw", "AZW 电子书"),
    ("fb2", "FB2 电子书"),
];

/// 可选关联（用户手动勾选）。
pub const OPTIONAL_FORMATS: &[(&str, &str)] = &[
    ("pdf", "PDF 文档"),
    ("docx", "Word 文档"),
    ("txt", "纯文本"),
    ("html", "HTML 网页"),
    ("htm", "HTM 网页"),
    ("md", "Markdown 文档"),
    ("cbz", "CBZ 漫画"),
    ("cbr", "CBR 漫画（能力有限）"),
    ("cb7", "CB7 漫画（能力有限）"),
    ("rtf", "RTF 文档"),
    ("odt", "ODT 文档"),
];

/// 预留格式：暂不注册、不显示为可关联（灰显「后续支持」）。
pub const RESERVED_FORMATS: &[(&str, &str)] = &[
    ("azw4", "AZW4 电子书"),
    ("cbc", "CBC 漫画"),
    ("cbt", "CBT 漫画"),
    ("chm", "CHM 帮助文档"),
    ("djvu", "DjVu 扫描件"),
    ("doc", "Word 97 文档"),
    ("fbz", "FBZ 电子书"),
    ("htmlz", "HTMLZ 电子书"),
    ("kfx", "KFX 电子书"),
    ("lit", "LIT 电子书"),
    ("lrf", "LRF 电子书"),
    ("pdb", "PDB 电子书"),
    ("pml", "PML 电子书"),
    ("prc", "PRC 电子书"),
    ("rb", "RB 电子书"),
    ("snb", "SNB 电子书"),
    ("tcr", "TCR 电子书"),
    ("txtz", "TXTZ 电子书"),
    ("oeb", "OEB 电子书"),
    ("opml", "OPML 书目"),
    ("xhtml", "XHTML 网页"),
];

#[derive(Debug, Clone, Serialize)]
pub struct AssocItem {
    pub ext: String,
    pub label: String,
    /// recommended / optional / reserved
    pub tier: String,
    /// 已关联 / 未关联 / 被其他程序占用
    pub status: String,
    /// 当前占用者（ProgId 或空）
    pub owner: String,
    pub prog_id: String,
}

fn catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    let mut out = Vec::new();
    out.extend(
        RECOMMENDED_FORMATS
            .iter()
            .map(|(e, l)| (*e, *l, "recommended")),
    );
    out.extend(OPTIONAL_FORMATS.iter().map(|(e, l)| (*e, *l, "optional")));
    out.extend(RESERVED_FORMATS.iter().map(|(e, l)| (*e, *l, "reserved")));
    out
}

fn prog_id(ext: &str) -> String {
    format!("BookShelf.{ext}")
}

fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// 每个格式的专属图标：安装包把 `icons/formats/` 释放到
/// `<安装目录>\icons\formats\`。绿色版没带图标时回退到 exe 内嵌图标。
fn format_icon_path(ext: &str) -> Option<PathBuf> {
    let exe = exe_path()?;
    let dir = exe.parent()?;
    let p = dir
        .join("icons")
        .join("formats")
        .join(format!("{}.ico", ext.to_ascii_uppercase()));
    p.is_file().then_some(p)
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

/// 写入 / 取消关联后刷新系统图标缓存，让资源管理器立刻重读 DefaultIcon。
#[cfg(windows)]
fn notify_assoc_changed() {
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

#[cfg(not(windows))]
fn notify_assoc_changed() {}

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
    let exe_s = exe.display().to_string();
    let pid = prog_id(ext);
    let base = format!("HKCU\\Software\\Classes\\{pid}");
    reg_add(&base, None, &format!("书格 BookShelf · {label}"))?;
    // DefaultIcon 优先用 `<安装目录>\icons\formats\<EXT>.ico`；绿色版缺文件时回退 exe 内嵌图标。
    let default_icon = match format_icon_path(ext) {
        Some(p) => format!("\"{}\"", p.display()),
        None => format!("\"{exe_s}\",0"),
    };
    reg_add(&format!("{base}\\DefaultIcon"), None, &default_icon)?;
    reg_add(
        &format!("{base}\\shell\\open\\command"),
        None,
        &format!("\"{exe_s}\" \"%1\""),
    )?;
    // 「打开方式 → 更多应用」里能看到书格
    let _ = reg_add(
        "HKCU\\Software\\Classes\\Applications\\bookshelf-desktop.exe",
        Some("FriendlyAppName"),
        "书格 BookShelf",
    );
    let _ = reg_add(
        "HKCU\\Software\\Classes\\Applications\\bookshelf-desktop.exe\\shell\\open\\command",
        None,
        &format!("\"{exe_s}\" \"%1\""),
    );
    let _ = reg_add(
        "HKCU\\Software\\Classes\\Applications\\bookshelf-desktop.exe\\SupportedTypes",
        Some(&format!(".{ext}")),
        "",
    );
    // 最后才改默认值；前面失败就不会抢走现有打开方式
    reg_add(&format!("HKCU\\Software\\Classes\\.{ext}"), None, &pid)?;
    notify_assoc_changed();
    Ok(())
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

/// 只有推荐 + 可选格式可以被关联；预留格式一律拒绝。
fn known_ext(ext: &str) -> Option<(&'static str, &'static str)> {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    RECOMMENDED_FORMATS
        .iter()
        .chain(OPTIONAL_FORMATS.iter())
        .find(|(x, _)| *x == e)
        .map(|(x, l)| (*x, *l))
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
    let exts = RECOMMENDED_FORMATS
        .iter()
        .map(|(e, _)| e.to_string())
        .collect::<Vec<_>>();
    file_assoc_set(exts, on)
}

/// 取消书格写过的全部关联（推荐 + 可选；预留格式本来就没写过）。
#[tauri::command]
pub fn file_assoc_clear_all() -> Result<usize, String> {
    let mut ok = 0usize;
    for (ext, _, _) in catalog() {
        disable_one(ext);
        ok += 1;
    }
    notify_assoc_changed();
    Ok(ok)
}

/// 清理残留 + 刷新图标缓存：删掉「默认已不是书格」却还留着的 `BookShelf.<ext>` 键，
/// 再触发 SHChangeNotify 让资源管理器重读图标。
#[tauri::command]
pub fn file_assoc_refresh_icons() -> Result<usize, String> {
    let mut cleaned = 0usize;
    for (ext, _, _) in catalog() {
        let pid = prog_id(ext);
        let still_owned = query_default(ext)
            .map(|v| v.eq_ignore_ascii_case(&pid))
            .unwrap_or(false);
        if still_owned {
            continue;
        }
        reg_delete_key(&format!("HKCU\\Software\\Classes\\{pid}"));
        cleaned += 1;
    }
    notify_assoc_changed();
    Ok(cleaned)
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
        assert!(all
            .iter()
            .any(|(e, _, t)| *e == "epub" && *t == "recommended"));
        assert!(all.iter().any(|(e, _, t)| *e == "pdf" && *t == "optional"));
        assert!(all.iter().any(|(e, _, t)| *e == "kfx" && *t == "reserved"));
        // 推荐默认不含 PDF/DOCX/TXT/HTML/HTM
        for e in ["pdf", "docx", "txt", "html", "htm"] {
            assert!(!RECOMMENDED_FORMATS.iter().any(|(x, _)| *x == e));
        }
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
        // 预留格式不参与关联
        assert_eq!(known_ext("kfx"), None);
        assert_eq!(known_ext("chm"), None);
    }
}

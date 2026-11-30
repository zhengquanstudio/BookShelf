//! 命名与归档路径规则（R0 子集）。
//!
//! 与 Python `app/core/naming.py` 对齐的部分：非法字符替换、控制符/零宽字符清理、
//! 空白压缩、长度截断、模板占位符渲染。
//! **未对齐的部分**（留到后续阶段）：NFKC 归一、噪声括号清理、国别/系列/卷号语义、
//! 冲突后缀探测、`max_path_len` 回退策略。

use crate::model::Metadata;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamingRules {
    pub root: PathBuf,
    pub author_dir_template: String,
    pub file_template: String,
    pub chinese_author_no_country: bool,
    pub illegal_char_replacement: String,
    pub volume_style: String,
    pub max_title_len: usize,
    pub max_path_len: usize,
}

impl Default for NamingRules {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            author_dir_template: "{作者} [{国家}]".into(),
            file_template: "{作者} - {书名}{卷号} ({年份}).{扩展名}".into(),
            chinese_author_no_country: true,
            illegal_char_replacement: "_".into(),
            volume_style: "第N卷".into(),
            max_title_len: 120,
            max_path_len: 250,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetPlan {
    pub target_dir: String,
    pub target_name: String,
    pub target_path: String,
    pub status: String,
    pub message: String,
}

/// 清洗单个路径片段；非法字符统一替换，末尾标点与长度按规则裁掉。
pub fn clean_segment(value: &str, max_len: usize, replacement: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        // 控制符、零宽与方向控制符
        if code < 0x20 || code == 0x7f {
            continue;
        }
        if (0x200b..=0x200f).contains(&code)
            || (0x202a..=0x202e).contains(&code)
            || code == 0x2060
            || code == 0xfeff
        {
            continue;
        }
        if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push_str(replacement);
            continue;
        }
        out.push(ch);
    }
    // 压缩连续替换符与空白
    let repl = replacement;
    let mut squeezed = String::with_capacity(out.len());
    let mut last_was_repl = false;
    for ch in out.chars() {
        let is_repl = ch.to_string() == repl;
        if is_repl && last_was_repl {
            continue;
        }
        if ch.is_whitespace() {
            if !squeezed.ends_with(' ') {
                squeezed.push(' ');
            }
            last_was_repl = false;
            continue;
        }
        squeezed.push(ch);
        last_was_repl = is_repl;
    }
    let trimmed = squeezed.trim_matches(|c: char| c.is_whitespace() || ".-_·,，。;；".contains(c));
    truncate_chars(trimmed, max_len)
}

fn truncate_chars(text: &str, max_len: usize) -> String {
    if max_len == 0 {
        return text.to_string();
    }
    if text.chars().count() <= max_len {
        return text.to_string();
    }
    let cut: String = text.chars().take(max_len).collect();
    cut.trim_end_matches(|c: char| c.is_whitespace() || ".-_·,，。".contains(c))
        .to_string()
}

/// 模板渲染：`{作者}` `{书名}` `{卷号}` `{年份}` `{国家}` `{扩展名}`。
/// 未知值渲染为空串，随后压掉空括号和多余空格（与 Python `_strip_empty_brackets` 同向）。
pub fn render_template(template: &str, vars: &TemplateVars) -> String {
    let mut out = template.to_string();
    for (key, value) in vars.pairs() {
        out = out.replace(&format!("{{{key}}}"), &value);
    }
    // 清掉空括号残留：[] 【】 ()
    for (open, close) in [("[", "]"), ("【", "】"), ("(", ")"), ("（", "）")] {
        let empty = format!("{open}{close}");
        while out.contains(&empty) {
            out = out.replace(&empty, "");
        }
        let spaced = format!("{open} {close}");
        while out.contains(&spaced) {
            out = out.replace(&spaced, "");
        }
    }
    // 压缩空格，修掉 "书名 - .epub" 这类残留
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    for bad in [" - .", "- .", " .", " - ."] {
        while out.contains(bad) {
            out = out.replace(bad, ".");
        }
    }
    out.trim().to_string()
}

#[derive(Debug, Clone, Default)]
pub struct TemplateVars {
    pub author: String,
    pub title: String,
    pub volume: String,
    pub year: String,
    pub country: String,
    pub extension: String,
}

impl TemplateVars {
    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("作者", self.author.clone()),
            ("书名", self.title.clone()),
            ("卷号", self.volume.clone()),
            ("年份", self.year.clone()),
            ("国家", self.country.clone()),
            ("扩展名", self.extension.clone()),
        ]
    }
}

/// 由元数据组装模板变量；卷号按 `volume_style`（第N卷 / VN / N）格式化。
pub fn vars_from_metadata(
    meta: &Metadata,
    extension: &str,
    rules: &NamingRules,
    country_short: &str,
) -> TemplateVars {
    let author = clean_segment(
        meta.author_raw.as_deref().unwrap_or(""),
        rules.max_title_len,
        &rules.illegal_char_replacement,
    );
    let title = clean_segment(
        meta.title.as_deref().unwrap_or(""),
        rules.max_title_len,
        &rules.illegal_char_replacement,
    );
    let volume = match meta.volume {
        Some(n) if n > 0 => match rules.volume_style.as_str() {
            "V N" | "VN" => format!(" V{n}"),
            "N" => format!(" {n}"),
            _ => format!(" 第{n}卷"),
        },
        _ => String::new(),
    };
    let year = meta
        .publish_date
        .as_deref()
        .and_then(|d| d.get(0..4))
        .filter(|y| y.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or("")
        .to_string();

    TemplateVars {
        author,
        title,
        volume,
        year,
        country: if rules.chinese_author_no_country && is_chinese_country(country_short) {
            String::new()
        } else {
            country_short.to_string()
        },
        extension: extension.trim_start_matches('.').to_string(),
    }
}

fn is_chinese_country(code: &str) -> bool {
    matches!(code, "" | "中" | "中国" | "CN" | "CHN")
}

/// 生成归档目标路径（只算路径，不落盘、不判重）。
pub fn plan_target(meta: &Metadata, extension: &str, rules: &NamingRules) -> TargetPlan {
    let vars = vars_from_metadata(meta, extension, rules, "");
    let dir_seg = clean_segment(
        &render_template(&rules.author_dir_template, &vars),
        rules.max_title_len,
        &rules.illegal_char_replacement,
    );
    let file_seg = clean_segment(
        &render_template(&rules.file_template, &vars),
        rules.max_title_len + 64,
        &rules.illegal_char_replacement,
    );

    let target_dir = if dir_seg.is_empty() {
        rules.root.clone()
    } else {
        rules.root.join(dir_seg)
    };
    let target_name = if file_seg.is_empty() {
        String::new()
    } else {
        file_seg
    };
    let target_path = if target_name.is_empty() {
        target_dir.clone()
    } else {
        target_dir.join(&target_name)
    };

    let mut message = String::new();
    let has_identity = !vars.title.is_empty() || !vars.author.is_empty();
    let status = if target_name.is_empty() || !has_identity {
        message = "缺少书名与作者，无法生成目标文件名".to_string();
        "blocked"
    } else if target_path.to_string_lossy().chars().count() > rules.max_path_len {
        message = format!("路径超过 {} 字符上限", rules.max_path_len);
        "blocked"
    } else {
        "ready"
    };

    TargetPlan {
        target_dir: target_dir.display().to_string(),
        target_name,
        target_path: target_path.display().to_string(),
        status: status.to_string(),
        message,
    }
}

/// 判断目标文件是否已存在（不覆盖）；冲突处理仍由上层决定。
pub fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn illegal_chars_and_truncation() {
        let s = clean_segment("A/B:C*?\"<>| 书名  测试", 120, "_");
        assert!(!s.contains('/'));
        assert!(!s.contains(':'));
        assert!(!s.contains('"'));
        assert!(!s.contains("  "));
    }

    #[test]
    fn renders_and_strips_empty_brackets() {
        let vars = TemplateVars {
            author: "余华".into(),
            title: "活着".into(),
            volume: String::new(),
            year: "2012".into(),
            country: String::new(),
            extension: "epub".into(),
        };
        let out = render_template("{作者} [{国家}]", &vars);
        assert_eq!(out, "余华");
        let out2 = render_template("{作者} - {书名}{卷号} ({年份}).{扩展名}", &vars);
        assert_eq!(out2, "余华 - 活着 (2012).epub");
    }

    #[test]
    fn plan_flags_missing_title() {
        let rules = NamingRules::default();
        let plan = plan_target(&Metadata::default(), "epub", &rules);
        assert_eq!(plan.status, "blocked");
    }
}

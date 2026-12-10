//! 命名与归档路径规则。
//!
//! 已实现：非法字符替换、控制符/零宽字符清理、
//! 空白压缩、长度截断、模板占位符渲染。
//! 待实现：NFKC 归一、噪声括号清理、国别/系列/卷号语义、
//! 冲突后缀探测、`max_path_len` 回退策略。

use crate::model::Metadata;
use crate::textutil::split_ext;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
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
            // 0.1.85：calibre / Koodo 事实标准 `书名.1`
            volume_style: "arabic".into(),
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
    let clean = truncate_chars(trimmed, max_len);
    if is_reserved_name(&clean) {
        format!("_{clean}")
    } else {
        clean
    }
}

/// Windows 保留设备名：即使带扩展名（`CON.epub`）也创建不了。
pub fn is_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("");
    let up = stem.trim().to_ascii_uppercase();
    if matches!(
        up.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let b = up.as_bytes();
    b.len() == 4
        && (up.starts_with("COM") || up.starts_with("LPT"))
        && b[3].is_ascii_digit()
        && b[3] != b'0'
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
/// 未知值渲染为空串，随后压掉空括号和多余空格（空括号会被压掉）。
pub fn render_template(template: &str, vars: &TemplateVars) -> String {
    let mut out = template.to_string();
    for (key, value) in vars.pairs() {
        out = out.replace(&format!("{{{key}}}"), &value);
    }
    // 1.1.7 的模板语义：未知占位符渲染成空串，不把 {xxx} 原样留在文件名里
    while let Some(start) = out.find('{') {
        if let Some(end) = out[start + 1..].find('}') {
            out.replace_range(start..start + 1 + end + 1, "");
        } else {
            break;
        }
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
        let inner_space = format!("{open}  {close}");
        while out.contains(&inner_space) {
            out = out.replace(&inner_space, "");
        }
    }
    // 压缩空格，修掉 "书名 - .epub" 这类残留
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    for bad in [" - .", "- .", " .", " - .", "_ .", "- ."] {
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
    pub subtitle: String,
    pub series: String,
    pub volume: String,
    pub year: String,
    pub country: String,
    pub publisher: String,
    pub isbn: String,
    pub all_authors: String,
    pub extension: String,
}

impl TemplateVars {
    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("作者", self.author.clone()),
            ("书名", self.title.clone()),
            ("副标题", self.subtitle.clone()),
            ("系列", self.series.clone()),
            ("丛书", self.series.clone()),
            ("卷号", self.volume.clone()),
            ("年份", self.year.clone()),
            ("国家", self.country.clone()),
            ("出版社", self.publisher.clone()),
            ("ISBN", self.isbn.clone()),
            ("作者全", self.all_authors.clone()),
            ("扩展名", self.extension.clone()),
        ]
    }
}

fn cn_number(n: i64) -> String {
    const D: [&str; 10] = [
        "零", "一", "二", "三", "四", "五", "六", "七", "八", "九",
    ];
    if n <= 0 {
        return n.to_string();
    }
    if n < 10 {
        return D[n as usize].to_string();
    }
    if n < 20 {
        return format!("十{}", if n == 10 { "" } else { D[(n % 10) as usize] });
    }
    if n < 100 {
        let tail = if n % 10 == 0 {
            String::new()
        } else {
            D[(n % 10) as usize].to_string()
        };
        return format!("{}十{tail}", D[(n / 10) as usize]);
    }
    n.to_string()
}

/// 0.1.85：卷号模板五个选项。
/// `arabic`（默认）→ `.1`；`zero` → `.01`；`cn` → `（一）`；
/// `bracket` → `[1]`；`none` → 空。保留旧值 `第N卷` / `VN` / `N` 兼容。
pub fn format_volume(n: i64, style: &str) -> String {
    if n <= 0 {
        return String::new();
    }
    match style {
        "arabic" | "" => format!(".{n}"),
        "zero" => format!(".{n:02}"),
        "cn" => format!("（{}）", cn_number(n)),
        "bracket" => format!("[{n}]"),
        "none" => String::new(),
        "VN" | "V N" => format!(" V{n}"),
        "N" => format!(" {n}"),
        _ => format!(" 第{n}卷"),
    }
}

/// 由元数据组装模板变量；卷号按 `volume_style`（.1 / .01 / （一） / [1]）格式化。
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
    let volume = meta
        .volume
        .map(|n| format_volume(n, &rules.volume_style))
        .unwrap_or_default();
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
        subtitle: clean_segment(
            meta.subtitle.as_deref().unwrap_or(""),
            rules.max_title_len,
            &rules.illegal_char_replacement,
        ),
        series: clean_segment(
            meta.series.as_deref().unwrap_or(""),
            rules.max_title_len,
            &rules.illegal_char_replacement,
        ),
        volume,
        year,
        country: if rules.chinese_author_no_country && is_chinese_country(country_short) {
            String::new()
        } else {
            country_label(country_short)
        },
        publisher: clean_segment(
            meta.publisher.as_deref().unwrap_or(""),
            60,
            &rules.illegal_char_replacement,
        ),
        isbn: meta.isbn.clone().unwrap_or_default(),
        all_authors: clean_segment(
            meta.author_raw.as_deref().unwrap_or(""),
            rules.max_title_len,
            &rules.illegal_char_replacement,
        ),
        extension: extension.trim_start_matches('.').to_string(),
    }
}

fn is_chinese_country(code: &str) -> bool {
    matches!(code, "" | "中" | "中国" | "CN" | "CHN" | "zh" | "zh-CN")
}

/// 0.1.78：国家短码 → 中文单字。用户拍板要 `[美]` 而不是 `[US]`。
/// 已经是中文单字 / 中文国名的原样返回；未知码返回空串（宁可不标，也不写英文码）。
pub fn country_label(code: &str) -> String {
    let c = code.trim();
    if c.is_empty() {
        return String::new();
    }
    // 已是中文：单字或「X国」形式取首字
    if c.chars().all(|ch| !ch.is_ascii()) {
        let first = c.chars().next().unwrap_or(' ').to_string();
        return first;
    }
    let up = c.to_ascii_uppercase();
    let label = match up.as_str() {
        "US" | "USA" | "EN" | "EN-US" | "EN-GB" => "美",
        "GB" | "UK" | "GBR" => "英",
        "JP" | "JA" | "JPN" => "日",
        "KR" | "KO" | "KOR" => "韩",
        "FR" | "FRA" => "法",
        "DE" | "DEU" | "GER" => "德",
        "ES" | "ESP" => "西",
        "RU" | "RUS" => "俄",
        "IT" | "ITA" => "意",
        "CA" | "CAN" => "加",
        "AU" | "AUS" => "澳",
        "CN" | "CHN" | "ZH" | "ZH-CN" => "",
        _ => "",
    };
    label.to_string()
}

/// 0.1.78：从作者名 + 图书语言推断国籍短码，供命名模板的 `{国家}` 使用。
/// 中文作者一律不加国籍；其余按语言前缀映射，推断不出就留空。
/// 这是启发式，不做联网查询；用户可在元数据里改语言来影响结果。
pub fn infer_country(author: &str, language: &str) -> String {
    let has_cjk = author
        .chars()
        .any(|c| matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}'));
    if has_cjk || author.trim().is_empty() {
        return String::new();
    }
    let lang = language.trim().to_ascii_lowercase();
    let code = if lang.starts_with("ja") || lang.starts_with("jp") {
        "JP"
    } else if lang.starts_with("ko") {
        "KR"
    } else if lang.starts_with("fr") {
        "FR"
    } else if lang.starts_with("de") {
        "DE"
    } else if lang.starts_with("es") {
        "ES"
    } else if lang.starts_with("ru") {
        "RU"
    } else if lang.starts_with("it") {
        "IT"
    } else if lang.starts_with("en") {
        // en 无法区分美/英，按用户示例默认「美」；UK 语言码可显式写 en-GB
        if lang.contains("gb") || lang.contains("uk") {
            "GB"
        } else {
            "US"
        }
    } else {
        ""
    };
    code.to_string()
}

/// R6-01：命名模板预览的输入（由前端从详情 / 库行组装）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewItem {
    pub key: String,
    pub path: String,
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub series: String,
    pub volume: Option<i64>,
    pub year: String,
    pub publisher: String,
    pub isbn: String,
    pub extension: String,
    /// 0.1.78：作者国籍短码（US/JP/zh…），由 `infer_country` 推断；
    /// 渲染时经 `country_label` 变成中文单字，中文作者为空串。
    pub country: String,
}

/// R6-01：一本书的预览结果；只算名字，不动文件。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewRow {
    pub key: String,
    pub original_name: String,
    pub original_path: String,
    pub proposed_name: String,
    pub proposed_path: String,
    pub status: String,
    pub message: String,
}

fn strip_title_volume(title: &str, volume: Option<i64>) -> String {
    let Some(v) = volume.filter(|n| *n > 0) else {
        return title.to_string();
    };
    let t = title.trim_end();
    for unit in ["卷", "册", "部", "集"] {
        let tail = format!("第{v}{unit}");
        if let Some(head) = t.strip_suffix(&tail) {
            return head
                .trim_end_matches(|c: char| c.is_whitespace() || "-—_·:：".contains(c))
                .to_string();
        }
    }
    let digits = v.to_string();
    if let Some(head) = t.strip_suffix(&digits) {
        let h = head.trim_end_matches(|c: char| c.is_whitespace() || "-—_·:：".contains(c));
        // 只剥“书名+卷号”的尾巴，别把以数字结尾的书名（1984）剥坏
        if !h.is_empty()
            && h.chars()
                .last()
                .map(|c| c.is_alphanumeric() || "）)】]".contains(c))
                .unwrap_or(false)
        {
            return h.to_string();
        }
    }
    title.to_string()
}

fn vars_from_item(item: &PreviewItem, rules: &NamingRules) -> TemplateVars {
    let author = clean_segment(
        &item.author,
        rules.max_title_len,
        &rules.illegal_char_replacement,
    );
    let title = clean_segment(
        &strip_title_volume(&item.title, item.volume),
        rules.max_title_len,
        &rules.illegal_char_replacement,
    );
    let volume = item
        .volume
        .map(|n| format_volume(n, &rules.volume_style))
        .unwrap_or_default();
    TemplateVars {
        author: author.clone(),
        title,
        subtitle: clean_segment(
            &item.subtitle,
            rules.max_title_len,
            &rules.illegal_char_replacement,
        ),
        series: clean_segment(
            &item.series,
            rules.max_title_len,
            &rules.illegal_char_replacement,
        ),
        volume,
        year: item.year.trim().to_string(),
        country: country_label(&item.country),
        publisher: clean_segment(&item.publisher, 60, &rules.illegal_char_replacement),
        isbn: item.isbn.trim().to_string(),
        all_authors: author,
        extension: item.extension.trim_start_matches('.').to_lowercase(),
    }
}

/// 文件名冲突时追加 ` (2)`、` (3)`…；`existing` 是完整路径的小写集合。
pub fn unique_name(name: &str, parent: &Path, existing: &HashSet<String>) -> String {
    let (stem, ext) = split_ext(name);
    let mut index = 2usize;
    let mut candidate = name.to_string();
    loop {
        let full = parent.join(&candidate).to_string_lossy().to_lowercase();
        if !existing.contains(&full) || index >= 1000 {
            return candidate;
        }
        candidate = format!("{stem} ({index}){ext}");
        index += 1;
    }
}

/// R6-01：按模板批量生成预览名。`reserved` 是已存在路径的小写集合（含本批已占用的名字），
/// 冲突自动加序号；不读盘、不写盘，盘上冲突由调用方放进 `reserved`。
pub fn preview_names(
    template: &str,
    items: &[PreviewItem],
    rules: &NamingRules,
    reserved: &HashSet<String>,
) -> Vec<PreviewRow> {
    let mut used = reserved.clone();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let vars = vars_from_item(item, rules);
        let original_name = Path::new(&item.path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut rendered = render_template(template, &vars);
        rendered = clean_segment(
            &rendered,
            rules.max_title_len + 80,
            &rules.illegal_char_replacement,
        );
        rendered = rendered
            .trim_matches(|c: char| c == '.' || c == ' ')
            .to_string();

        let mut status = "ready".to_string();
        let mut message = String::new();
        if rendered.is_empty() {
            rows.push(PreviewRow {
                key: item.key.clone(),
                original_name: original_name.clone(),
                original_path: item.path.clone(),
                proposed_name: String::new(),
                proposed_path: String::new(),
                status: "blocked".into(),
                message: "模板渲染为空，请检查书名 / 作者".into(),
            });
            continue;
        }
        if vars.title.is_empty() && vars.author.is_empty() {
            status = "blocked".into();
            message = "书名与作者都为空，无法生成文件名".into();
        }
        // 模板没写 {扩展名} 时补上原扩展名，避免生成无后缀文件名
        let (stem, ext) = split_ext(&rendered);
        if ext.is_empty() && !vars.extension.is_empty() {
            rendered = format!("{stem}.{}", vars.extension);
        }

        let parent = Path::new(&item.path).parent().unwrap_or(Path::new(""));
        let mut proposed = parent.join(&rendered).to_string_lossy().to_string();
        if status == "ready" && proposed.to_lowercase() == item.path.to_lowercase() {
            message = "文件名已符合模板".into();
        } else if status == "ready" && used.contains(&proposed.to_lowercase()) {
            let unique = unique_name(&rendered, parent, &used);
            proposed = parent.join(&unique).to_string_lossy().to_string();
            message = "目标已存在，已追加序号".into();
            status = "conflict".into();
        }
        if status != "blocked" {
            used.insert(proposed.to_lowercase());
        }
        rows.push(PreviewRow {
            key: item.key.clone(),
            original_name,
            original_path: item.path.clone(),
            proposed_name: Path::new(&proposed)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or(rendered),
            proposed_path: proposed,
            status,
            message,
        });
    }
    rows
}

/// R6-02：按模板计算归档目标。目录布局：
/// `flat` = 全放归档根；`author` = 作者 / 系列分层；`source` = 保留相对书库根的来源目录。
/// 只算路径，不读盘、不写盘；`reserved` 由调用方塞入目标目录已有文件。
pub fn archive_preview_names(
    template: &str,
    items: &[PreviewItem],
    rules: &NamingRules,
    root: &Path,
    base: &Path,
    layout: &str,
    reserved: &HashSet<String>,
) -> Vec<PreviewRow> {
    let mut used = reserved.clone();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let vars = vars_from_item(item, rules);
        let original_name = Path::new(&item.path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut rendered = render_template(template, &vars);
        rendered = clean_segment(
            &rendered,
            rules.max_title_len + 80,
            &rules.illegal_char_replacement,
        );
        rendered = rendered
            .trim_matches(|c: char| c == '.' || c == ' ')
            .to_string();

        if rendered.is_empty() || (vars.title.is_empty() && vars.author.is_empty()) {
            rows.push(PreviewRow {
                key: item.key.clone(),
                original_name,
                original_path: item.path.clone(),
                proposed_name: String::new(),
                proposed_path: String::new(),
                status: "blocked".into(),
                message: "书名与作者都为空，无法生成文件名".into(),
            });
            continue;
        }
        let (stem, ext) = split_ext(&rendered);
        if ext.is_empty() && !vars.extension.is_empty() {
            rendered = format!("{stem}.{}", vars.extension);
        }

        let mut note = String::new();
        let dir = match layout {
            "source" => match Path::new(&item.path)
                .parent()
                .and_then(|p| p.strip_prefix(base).ok())
            {
                Some(rel) if !base.as_os_str().is_empty() => root.join(rel),
                _ => {
                    note = "源文件不在书库根内，已放到归档根".into();
                    root.to_path_buf()
                }
            },
            "author" => {
                let author = clean_segment(
                    &vars.author,
                    rules.max_title_len,
                    &rules.illegal_char_replacement,
                );
                let author = if author.is_empty() {
                    "未分类".to_string()
                } else {
                    author
                };
                let mut dir = root.join(author);
                let series = clean_segment(
                    &vars.series,
                    rules.max_title_len,
                    &rules.illegal_char_replacement,
                );
                if !series.is_empty() {
                    dir = dir.join(series);
                }
                dir
            }
            _ => root.to_path_buf(),
        };

        let mut proposed = dir.join(&rendered).to_string_lossy().to_string();
        let mut status = "ready".to_string();
        let mut message = note;
        if used.contains(&proposed.to_lowercase()) {
            let unique = unique_name(&rendered, &dir, &used);
            proposed = dir.join(&unique).to_string_lossy().to_string();
            if message.is_empty() {
                message = "目标已存在，已追加序号".into();
            } else {
                message.push_str("；目标已存在，已追加序号");
            }
            status = "conflict".into();
        }
        used.insert(proposed.to_lowercase());
        rows.push(PreviewRow {
            key: item.key.clone(),
            original_name,
            original_path: item.path.clone(),
            proposed_name: Path::new(&proposed)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or(rendered),
            proposed_path: proposed,
            status,
            message,
        });
    }
    rows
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

/// 文件名推断出来的元数据（R4-08）。字段为空表示没认出来。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InferredMeta {
    pub title: Option<String>,
    pub author: Option<String>,
    pub series: Option<String>,
    pub volume: Option<i64>,
}

fn looks_like_noise(inner: &str) -> bool {
    let low = inner.to_lowercase();
    const NOISE: &[&str] = &[
        "z-library",
        "zlibrary",
        "epub",
        "mobi",
        "azw3",
        "pdf",
        "txt",
        "扫描",
        "精校",
        "全本",
        "下载",
        "电子书",
        "图书",
        "高清",
        "完整版",
        "珍藏版",
        "ocr",
        "未删节",
        "插图版",
        "双语版",
        "英文版",
        "中文版",
        "合集",
        "套装",
    ];
    NOISE.iter().any(|n| low.contains(n))
        || inner
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || "-_".contains(c))
}

/// 末尾括号里的噪声标签（`(Z-Library)`、`【epub】`），逐层剥离。
fn strip_trailing_noise(mut s: String) -> String {
    loop {
        let t = s.trim_end();
        let Some(close) = t.chars().last() else { break };
        let open = match close {
            ')' => '(',
            ']' => '[',
            '】' => '【',
            '）' => '（',
            _ => break,
        };
        let Some(pos) = t.rfind(open) else { break };
        let inner = t[pos + open.len_utf8()..t.len() - close.len_utf8()].trim();
        if !looks_like_noise(inner) {
            break;
        }
        s = t[..pos].trim_end().to_string();
    }
    s
}

fn tidy_name(s: &str) -> Option<String> {
    let cleaned = s
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let t = cleaned.trim_matches(|c: char| c.is_whitespace() || "-—·,，。;；:：".contains(c));
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

/// 末尾卷号：`第2卷` / `第 3 册` / `(第4部)`，返回（去掉卷号的文本, 卷号）。
fn take_volume(s: &str) -> (String, Option<i64>) {
    let t = s.trim_end_matches([')', '）']).trim_end();
    let chars: Vec<char> = t.chars().collect();
    for i in (0..chars.len()).rev() {
        if chars[i] != '第' {
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let ds = j;
        while j < chars.len() && chars[j].is_ascii_digit() {
            j += 1;
        }
        if j == ds {
            continue;
        }
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        if j < chars.len() && "卷册部集".contains(chars[j]) && j + 1 == chars.len() {
            let num: String = chars[ds..j].iter().filter(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = num.parse::<i64>() {
                let head: String = chars[..i].iter().collect();
                return (head.trim().to_string(), Some(v));
            }
        }
    }
    (t.to_string(), None)
}

fn plausible_author(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > 24 {
        return None;
    }
    if t.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if t.chars().any(|c| "：:，,。；;".contains(c)) {
        return None;
    }
    if ["第", "卷", "合集", "套装", "全集", "系列"]
        .iter()
        .any(|k| t.contains(k))
    {
        return None;
    }
    tidy_name(t)
}

fn is_country_tag(s: &str) -> bool {
    let t = s.trim();
    matches!(
        t,
        "美" | "英"
            | "法"
            | "德"
            | "日"
            | "俄"
            | "苏"
            | "意"
            | "加"
            | "澳"
            | "韩"
            | "印"
            | "中"
            | "台"
            | "港"
    ) || t.ends_with('国')
}

/// 从文件名推断书名/作者/系列/卷号。只做保守识别，认不出的字段留空。
pub fn infer_from_filename(file_name: &str) -> InferredMeta {
    let base =
        crate::textutil::split_ext(file_name.rsplit(['\\', '/']).next().unwrap_or(file_name)).0;
    let mut stem = strip_trailing_noise(base.replace('_', " ").to_string());
    let mut out = InferredMeta::default();

    // 结尾括号作者：`活着 (余华)` / `活着（余华）`
    let mut author: Option<String> = None;
    let t = stem.trim_end();
    if let Some(stripped) = t.strip_suffix(')').or_else(|| t.strip_suffix('）')) {
        if let Some(pos) = stripped.rfind(['(', '（']) {
            let after = stripped[pos..]
                .char_indices()
                .nth(1)
                .map(|(i, _)| pos + i)
                .unwrap_or(stripped.len());
            let inner = stripped[after..].trim();
            let title = stripped[..pos].trim();
            if let Some(a) = plausible_author(inner) {
                if !title.is_empty() {
                    author = Some(a);
                    stem = title.to_string();
                }
            }
        }
    }

    // 开头 `[作者] 书名` / `【作者】书名`
    if author.is_none() {
        let t = stem.trim_start();
        let open = t.chars().next();
        if matches!(open, Some('[') | Some('【')) {
            let close = if open == Some('[') { ']' } else { '】' };
            if let Some(pos) = t.find(close) {
                let open_len = t.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                let inner = &t[open_len..pos];
                let rest = t[pos + close.len_utf8()..].trim();
                if let Some(a) = plausible_author(inner).filter(|_| !is_country_tag(inner)) {
                    if !rest.is_empty() {
                        author = Some(a);
                        stem = rest.to_string();
                    }
                }
            }
        }
    }

    // `作者 - 书名`（左侧短、无标点、无数字）
    if author.is_none() {
        for sep in [" - ", " – ", " — ", "-"] {
            if let Some(pos) = stem.find(sep) {
                let left = stem[..pos].trim();
                let right = stem[pos + sep.len()..].trim();
                if !right.is_empty() {
                    if let Some(a) = plausible_author(left) {
                        author = Some(a);
                        stem = right.to_string();
                        break;
                    }
                }
            }
        }
    }

    // 卷号放在作者之后识别，`三体 第2卷 (刘慈欣)` 才能先剥作者
    let (head, vol) = take_volume(&stem);
    out.volume = vol;
    stem = head;

    // 书名开头的序号：`01 活着`
    let t = stem.trim();
    let stripped_num = {
        let chars: Vec<char> = t.chars().collect();
        let mut i = 0;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i > 0 && i < chars.len() && chars[i].is_whitespace() {
            let byte = t.char_indices().nth(i).map(|(b, _)| b).unwrap_or(t.len());
            t[byte..].trim()
        } else {
            t
        }
    };

    out.title = tidy_name(stripped_num);
    out.author = author;
    out.series = None;
    out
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

    /// Windows 保留设备名：CON / NUL / COM1… 即使带扩展名也创建不了
    #[test]
    fn reserved_device_names_get_prefixed() {
        assert_eq!(clean_segment("CON", 60, "_"), "_CON");
        assert_eq!(clean_segment("con.epub", 60, "_"), "_con.epub");
        assert_eq!(clean_segment("NUL", 60, "_"), "_NUL");
        assert_eq!(clean_segment("COM1", 60, "_"), "_COM1");
        assert_eq!(clean_segment("lpt9.azw3", 60, "_"), "_lpt9.azw3");
        // 不是保留名的不要乱改
        assert_eq!(clean_segment("CONAN", 60, "_"), "CONAN");
        assert_eq!(clean_segment("COM10", 60, "_"), "COM10");
        assert_eq!(clean_segment("COM0", 60, "_"), "COM0");
        assert_eq!(clean_segment("我的 CON 笔记", 60, "_"), "我的 CON 笔记");
        assert!(is_reserved_name("AUX.epub"));
        assert!(is_reserved_name("conout$"));
        assert!(!is_reserved_name("CONTEXT"));
    }

    #[test]
    fn renders_and_strips_empty_brackets() {
        let vars = TemplateVars {
            author: "余华".into(),
            title: "活着".into(),
            year: "2012".into(),
            extension: "epub".into(),
            ..Default::default()
        };
        let out = render_template("{作者} [{国家}]", &vars);
        assert_eq!(out, "余华");
        let out2 = render_template("{作者} - {书名}{卷号} ({年份}).{扩展名}", &vars);
        assert_eq!(out2, "余华 - 活着 (2012).epub");
    }

    #[test]
    fn renders_full_v17_variables_and_drops_unknown() {
        let vars = TemplateVars {
            author: "刘慈欣".into(),
            title: "三体".into(),
            subtitle: "地球往事".into(),
            series: "三体三部曲".into(),
            volume: " 第2卷".into(),
            year: "2008".into(),
            publisher: "重庆出版社".into(),
            isbn: "9787536692930".into(),
            all_authors: "刘慈欣".into(),
            extension: "epub".into(),
            ..Default::default()
        };
        let out = render_template(
            "{系列}/{作者} - {书名}{卷号}（{副标题}）({年份})_{出版社}_{ISBN}.{扩展名}",
            &vars,
        );
        assert_eq!(
            out,
            "三体三部曲/刘慈欣 - 三体 第2卷（地球往事）(2008)_重庆出版社_9787536692930.epub"
        );
        assert_eq!(
            render_template("{作者}{未知}.{扩展名}", &vars),
            "刘慈欣.epub"
        );
    }

    #[test]
    fn preview_adds_conflict_suffix_within_batch_and_on_disk() {
        let rules = NamingRules::default();
        let mk = |key: &str, path: &str| PreviewItem {
            country: String::new(),
            key: key.into(),
            path: path.into(),
            title: "活着".into(),
            author: "余华".into(),
            year: "2012".into(),
            extension: "epub".into(),
            ..Default::default()
        };
        let items = vec![
            mk("a", r"D:\books\活着.epub"),
            mk("b", r"D:\books\活着-old.epub"),
            mk("c", r"D:\books\活着-另一个.epub"),
        ];
        // 盘上已有一份「余华 - 活着 (2012).epub」
        let reserved: HashSet<String> = [r"d:\books\余华 - 活着 (2012).epub".to_string()]
            .into_iter()
            .collect();
        let rows = preview_names(
            "{作者} - {书名} ({年份}).{扩展名}",
            &items,
            &rules,
            &reserved,
        );
        assert_eq!(rows[0].status, "conflict");
        assert!(rows[0].proposed_name.contains("(2)"));
        // 同批第二本同名，再往后排 (3)
        assert!(rows[1].proposed_name.contains("(3)"));
        assert_eq!(rows[2].proposed_name, "余华 - 活着 (2012) (4).epub");
    }

    #[test]
    fn preview_blocks_empty_title_and_author() {
        let rules = NamingRules::default();
        let item = PreviewItem {
            country: String::new(),
            key: "x".into(),
            path: r"D:\books\无名.epub".into(),
            extension: "epub".into(),
            ..Default::default()
        };
        let rows = preview_names("{作者} - {书名}.{扩展名}", &[item], &rules, &HashSet::new());
        assert_eq!(rows[0].status, "blocked");
    }

    #[test]
    fn archive_layouts_are_stable() {
        let rules = NamingRules::default();
        let item = PreviewItem {
            country: String::new(),
            key: "a".into(),
            path: r"D:\books\科幻\三体\三体 (2008).epub".into(),
            title: "三体".into(),
            author: "刘慈欣".into(),
            series: "三体三部曲".into(),
            year: "2008".into(),
            extension: "epub".into(),
            ..Default::default()
        };
        let root = Path::new(r"F:\归档");
        let base = Path::new(r"D:\books");
        let tpl = "{作者} - {书名} ({年份}).{扩展名}";
        let author = archive_preview_names(
            tpl,
            std::slice::from_ref(&item),
            &rules,
            root,
            base,
            "author",
            &HashSet::new(),
        );
        assert_eq!(
            Path::new(&author[0].proposed_path),
            root.join("刘慈欣")
                .join("三体三部曲")
                .join("刘慈欣 - 三体 (2008).epub")
        );
        let source = archive_preview_names(
            tpl,
            std::slice::from_ref(&item),
            &rules,
            root,
            base,
            "source",
            &HashSet::new(),
        );
        assert_eq!(
            Path::new(&source[0].proposed_path),
            root.join(r"科幻\三体").join("刘慈欣 - 三体 (2008).epub")
        );
        let flat = archive_preview_names(tpl, &[item], &rules, root, base, "flat", &HashSet::new());
        assert_eq!(
            Path::new(&flat[0].proposed_path),
            root.join("刘慈欣 - 三体 (2008).epub")
        );
    }

    #[test]
    fn preview_keeps_name_when_already_matching_template() {
        let rules = NamingRules::default();
        let item = PreviewItem {
            country: String::new(),
            key: "a".into(),
            path: r"D:\books\余华 - 活着 (2012).epub".into(),
            title: "活着".into(),
            author: "余华".into(),
            year: "2012".into(),
            extension: "epub".into(),
            ..Default::default()
        };
        let rows = preview_names(
            "{作者} - {书名} ({年份}).{扩展名}",
            &[item],
            &rules,
            &HashSet::new(),
        );
        assert_eq!(rows[0].status, "ready", "名字本来就跟模板一致时不该加 (2)");
        assert_eq!(rows[0].proposed_name, "余华 - 活着 (2012).epub");
    }

    #[test]
    fn plan_flags_missing_title() {
        let rules = NamingRules::default();
        let plan = plan_target(&Metadata::default(), "epub", &rules);
        assert_eq!(plan.status, "blocked");
    }

    #[test]
    fn infers_author_title_and_volume() {
        let m = infer_from_filename("余华 - 活着 (2012).epub");
        assert_eq!(m.author.as_deref(), Some("余华"));
        assert_eq!(m.title.as_deref(), Some("活着"));

        let m = infer_from_filename("活着（余华）.epub");
        assert_eq!(m.title.as_deref(), Some("活着"));
        assert_eq!(m.author.as_deref(), Some("余华"));

        let m = infer_from_filename("三体 第2卷 (刘慈欣).epub");
        assert_eq!(m.author.as_deref(), Some("刘慈欣"));
        assert_eq!(m.title.as_deref(), Some("三体"));
        assert_eq!(m.volume, Some(2));

        let m = infer_from_filename("[美] 欧·亨利 - 麦琪的礼物.epub");
        assert_eq!(m.author.as_deref(), Some("[美] 欧·亨利"));
        assert_eq!(m.title.as_deref(), Some("麦琪的礼物"));

        let m = infer_from_filename("01 红楼梦.epub");
        assert_eq!(m.title.as_deref(), Some("红楼梦"));
        assert_eq!(m.author, None);
    }

    #[test]
    fn strips_noise_tags_and_keeps_real_title() {
        let m = infer_from_filename("地缘政治三部曲 (Z-Library).epub");
        assert_eq!(m.title.as_deref(), Some("地缘政治三部曲"));
        let m = infer_from_filename("《活着》【epub】.epub");
        assert!(m.title.is_some());
    }

    // ---------------------------------------------------------- 0.1.78 国籍
    #[test]
    fn country_label_uses_chinese_single_char() {
        assert_eq!(country_label("US"), "美");
        assert_eq!(country_label("jp"), "日");
        assert_eq!(country_label("UK"), "英");
        assert_eq!(country_label("美"), "美");
        assert_eq!(country_label(""), "");
        assert_eq!(country_label("XX"), "");
    }

    #[test]
    fn infer_country_skips_chinese_authors() {
        assert_eq!(infer_country("刘慈欣", "zh"), "");
        assert_eq!(infer_country("Michael Crichton", "en"), "US");
        assert_eq!(infer_country("村上春樹", "ja"), "");
        assert_eq!(infer_country("Some Author", "en-GB"), "GB");
        assert_eq!(infer_country("Some Author", ""), "");
    }

    #[test]
    fn render_template_drops_empty_country_brackets() {
        let rules = NamingRules::default();
        let item = PreviewItem {
            title: "三体".into(),
            author: "刘慈欣".into(),
            extension: "epub".into(),
            country: String::new(),
            ..Default::default()
        };
        let vars = vars_from_item(&item, &rules);
        assert_eq!(
            render_template("{作者} [{国家}] - {书名}.{扩展名}", &vars),
            "刘慈欣 - 三体.epub"
        );
        let foreign = PreviewItem {
            title: "侏罗纪公园".into(),
            author: "Michael Crichton".into(),
            extension: "epub".into(),
            country: "US".into(),
            ..Default::default()
        };
        let vars = vars_from_item(&foreign, &rules);
        assert_eq!(
            render_template("{作者} [{国家}] - {书名} ({年份}).{扩展名}", &vars),
            "Michael Crichton [美] - 侏罗纪公园.epub"
        );
    }

    #[test]
    fn volume_styles_render_five_ways() {
        assert_eq!(format_volume(1, "arabic"), ".1");
        assert_eq!(format_volume(1, "zero"), ".01");
        assert_eq!(format_volume(1, "cn"), "（一）");
        assert_eq!(format_volume(12, "cn"), "（十二）");
        assert_eq!(format_volume(1, "bracket"), "[1]");
        assert_eq!(format_volume(1, "none"), "");
        assert_eq!(format_volume(2, "第N卷"), " 第2卷");

        let rules = NamingRules {
            volume_style: "arabic".into(),
            ..Default::default()
        };
        let item = PreviewItem {
            title: "万历十五年".into(),
            author: "黄仁宇".into(),
            volume: Some(1),
            extension: "epub".into(),
            ..Default::default()
        };
        let vars = vars_from_item(&item, &rules);
        assert_eq!(render_template("{书名}{卷号}", &vars), "万历十五年.1");
    }
}

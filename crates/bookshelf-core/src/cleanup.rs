//! R4-08 / 0.1.85：批量清洗入口。
//!
//! 三条硬约束：
//! 1. **只改数据库副本**：EPUB 包内 XHTML、PDF 页面、TXT 正文一律只读，
//!    这里没有任何写文件动作。
//! 2. **清洗前留原值**：`original_title` / `original_intro` / `original_publisher`
//!    只在第一次清洗时写入，界面可「查看原始值 / 恢复原值」。
//! 3. **关键词表外置**：`assets/promo_keywords.json`，运行时可被 exe 同目录的同名
//!    文件覆盖，增补关键词不用改代码。
//!
//! 除清洗外仍保留原有「ISBN 归一 + 文件名补空字段」，默认干跑。

use crate::isbn;
use crate::naming;
use crate::textutil::truncate_utf8;
use anyhow::Result;
use chrono::Datelike;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::Path;

// ---------------------------------------------------------------- 关键词表

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PromoRules {
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub publisher_dirty_words: Vec<String>,
}

/// 内置关键词表（编译期嵌入）。运行时优先读 exe 同目录的 `promo_keywords.json`。
const EMBEDDED_RULES: &str = include_str!("../../../assets/promo_keywords.json");

impl PromoRules {
    pub fn embedded() -> Self {
        serde_json::from_str(EMBEDDED_RULES).unwrap_or_default()
    }

    pub fn from_file(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// 先看 exe 同目录，再看内置表。
    pub fn load() -> Self {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("promo_keywords.json")))
            .and_then(|p| Self::from_file(&p))
            .filter(|r| !r.keywords.is_empty())
            .unwrap_or_else(Self::embedded)
    }
}

// ---------------------------------------------------------------- 文本清洗

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = truncate_utf8(rest, 12).find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "nbsp" => Some(' '),
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "hellip" => Some('…'),
            _ => entity
                .strip_prefix('#')
                .and_then(|n| {
                    if let Some(hex) = n.strip_prefix('x').or_else(|| n.strip_prefix('X')) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        n.parse::<u32>().ok()
                    }
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 合并连续空白与空行：保留段落分隔，不保留多余空行。
fn collapse_blank_lines(input: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw in input.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// 简介剥 HTML：去掉 `<span style=...>` 这类源码，保留纯文本并压空白。
pub fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if in_tag => {}
            _ => out.push(ch),
        }
    }
    collapse_blank_lines(&decode_entities(&out))
}

fn contains_keyword(lower: &str, kw: &str) -> Option<usize> {
    let k = kw.trim().to_lowercase();
    if k.is_empty() {
        return None;
    }
    lower.find(&k)
}

/// 推广文案截断：命中关键词后从命中处截到段末；整段都是推广则整段剔除。
pub fn truncate_promo(input: &str, rules: &PromoRules) -> (String, usize) {
    let mut cut = 0usize;
    let mut kept: Vec<&str> = Vec::new();
    for line in input.split('\n') {
        let lower = line.to_lowercase();
        let hit = rules
            .keywords
            .iter()
            .filter_map(|kw| contains_keyword(&lower, kw))
            .min();
        match hit {
            None => kept.push(line),
            Some(pos) => {
                cut += 1;
                let head = line[..pos].trim_end_matches(|c: char| {
                    c.is_whitespace() || "，,。;；:：-—_、".contains(c)
                });
                if head.trim().is_empty() {
                    // 整段都是推广（关键词在段首），整段剔除
                    continue;
                }
                kept.push(head);
            }
        }
    }
    (kept.join("\n"), cut)
}

/// 出版社版权页信息：只从简介里剔除，不动书内正文。
const CONTACT_WORDS: &[&str] = &[
    "服务热线",
    "邮购热线",
    "销售热线",
    "编辑版权热线",
    "法律顾问",
    "印装错误",
    "全国新华书店",
    "本社法律顾问",
];

pub fn drop_contact_lines(input: &str) -> (String, usize) {
    let mut cut = 0usize;
    let kept: Vec<&str> = input
        .split('\n')
        .filter(|line| {
            let hit = CONTACT_WORDS.iter().any(|w| line.contains(w));
            if hit {
                cut += 1;
            }
            !hit
        })
        .collect();
    (kept.join("\n"), cut)
}

fn now_year() -> i64 {
    chrono::Local::now().year() as i64
}

/// 出版日期是否明显非法：位数不对、年份越界、月/日越界。
pub fn valid_publish_date(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    let digits: Vec<char> = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() != 4 {
        return false;
    }
    // 五位以上数字开头（10101-01-01）不是日期
    if s.chars().nth(4).is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    let year: i64 = digits.iter().collect::<String>().parse().unwrap_or(0);
    if !(1000..=now_year() + 1).contains(&year) {
        return false;
    }
    let rest: String = s.chars().skip(4).collect();
    let nums: Vec<i64> = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    if let Some(m) = nums.first() {
        if !(1..=12).contains(m) {
            return false;
        }
    }
    if let Some(d) = nums.get(1) {
        if !(1..=31).contains(d) {
            return false;
        }
    }
    true
}

/// 出版社脏值：含「群 / 分享 / 资源 / 下载」这类字样（如「大库资源分享专用群0927」）。
pub fn publisher_is_dirty(raw: &str, rules: &PromoRules) -> bool {
    let s = raw.to_lowercase();
    rules
        .publisher_dirty_words
        .iter()
        .any(|w| !w.trim().is_empty() && s.contains(&w.to_lowercase()))
}

/// 书名清洗：去掉尾部评分营销段与中间「（独家首发）」「（免费）」这类标签。
pub fn clean_title(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // 尾部【豆瓣评分8.3】/【评分8.3】这类
    loop {
        let t = s.trim_end();
        let Some(close) = t.chars().last() else { break };
        let open = match close {
            '】' => '【',
            ']' => '[',
            _ => break,
        };
        let Some(pos) = t.rfind(open) else { break };
        let inner = &t[pos + open.len_utf8()..t.len() - close.len_utf8()];
        if ["评分", "豆瓣", "推荐", "畅销"]
            .iter()
            .any(|k| inner.contains(k))
        {
            s = t[..pos].trim_end().to_string();
        } else {
            break;
        }
    }
    // 中间营销括号
    for open in ['（', '【', '('] {
        let close = match open {
            '（' => '）',
            '【' => '】',
            _ => ')',
        };
        // 两个独立提前退出点（找不到左括号 / 找不到右括号），不能写成 while let
        #[allow(clippy::while_let_loop)]
        loop {
            let Some(pos) = s.find(open) else { break };
            let Some(len) = s[pos..].find(close) else {
                break;
            };
            let inner = &s[pos + open.len_utf8()..pos + len];
            if ["独家", "首发", "免费", "限时", "特价", "新书"]
                .iter()
                .any(|k| inner.contains(k))
            {
                s.replace_range(pos..pos + len + close.len_utf8(), "");
            } else {
                break;
            }
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------- 套装册数

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetInfo {
    pub base: String,
    pub total: i64,
}

fn cn_digit(ch: char) -> Option<i64> {
    Some(match ch {
        '零' | '〇' => 0,
        '一' => 1,
        '二' | '两' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

/// 中文数字（一到九百九十九，够书名用了）。
pub fn parse_cn_number(s: &str) -> Option<i64> {
    let mut total = 0i64;
    let mut section = 0i64;
    let mut saw = false;
    for ch in s.chars() {
        if let Some(d) = cn_digit(ch) {
            section = d;
            saw = true;
        } else if ch == '十' {
            section = if section == 0 { 1 } else { section } * 10;
            total += section;
            section = 0;
            saw = true;
        } else if ch == '百' {
            section = if section == 0 { 1 } else { section } * 100;
            total += section;
            section = 0;
            saw = true;
        } else if ch.is_whitespace() {
            continue;
        } else {
            return None;
        }
    }
    if !saw {
        return None;
    }
    Some(total + section)
}

fn parse_num(s: &str) -> Option<i64> {
    let t = s.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse().ok();
    }
    parse_cn_number(t)
}

/// 识别 `套装共10册 / 全十册 / 共10卷 / 套装10册 / 第1-10册`，返回册数。
fn parse_set_phrase(s: &str) -> Option<i64> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if t.is_empty() {
        return None;
    }
    // 第1-10册 / 第1—10册 / 第1至10册
    if let Some(rest) = t.strip_prefix("第") {
        for sep in ['-', '—', '~', '～', '至'] {
            if let Some((_, right)) = rest.split_once(sep) {
                let n = parse_num(right.trim_end_matches(['册', '卷']))?;
                if n > 1 {
                    return Some(n);
                }
            }
        }
    }
    for prefix in ["套装共", "套装", "共", "全"] {
        let Some(rest) = t.strip_prefix(prefix) else {
            continue;
        };
        for suffix in ["册", "卷"] {
            if let Some(num) = rest.strip_suffix(suffix) {
                if let Some(n) = parse_num(num) {
                    if n > 0 {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

/// 书名里识别套装册数；主标题去掉册数标识。
pub fn detect_set(title: &str) -> Option<SetInfo> {
    let t = title.trim();
    if t.is_empty() {
        return None;
    }
    // 先看尾部括号：心理自救指南（套装共10册）
    if let Some(close) = t.chars().last() {
        let open = match close {
            '）' => Some('（'),
            ')' => Some('('),
            '】' => Some('【'),
            ']' => Some('['),
            _ => None,
        };
        if let Some(open) = open {
            if let Some(pos) = t.rfind(open) {
                let inner = &t[pos + open.len_utf8()..t.len() - close.len_utf8()];
                if let Some(total) = parse_set_phrase(inner) {
                    let base = t[..pos].trim().to_string();
                    if !base.is_empty() {
                        return Some(SetInfo { base, total });
                    }
                }
            }
        }
    }
    // 再看裸后缀：三体全集 全3册
    let chars: Vec<char> = t.chars().collect();
    // 从最长的尾部开始找，命中位置越靠前越好（避免只吃到「共10册」而留下「套装」）
    for cut in 1..chars.len() {
        let base: String = chars[..cut].iter().collect();
        let tail: String = chars[cut..].iter().collect();
        if let Some(total) = parse_set_phrase(&tail) {
            return Some(SetInfo {
                base: base.trim().to_string(),
                total,
            });
        }
    }
    None
}

// ---------------------------------------------------------------- 主流程

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanReport {
    pub applied: bool,
    pub isbn_checked: i64,
    pub isbn_fixed: i64,
    pub isbn_invalid: i64,
    pub isbn_cleared: i64,
    pub filename_checked: i64,
    pub title_filled: i64,
    pub author_filled: i64,
    pub volume_filled: i64,
    pub intro_checked: i64,
    pub intro_cleaned: i64,
    pub promo_cut: i64,
    pub contact_cut: i64,
    pub publisher_cleared: i64,
    pub date_cleared: i64,
    pub title_cleaned: i64,
    pub sets_detected: i64,
    pub originals_saved: i64,
}

fn blank(v: Option<&str>) -> bool {
    v.map(|s| s.trim().is_empty()).unwrap_or(true)
}

fn ensure_set_series(tx: &Connection, base: &str, total: i64) -> Result<i64> {
    let name = format!("{base}（套装共{total}册）");
    let existing: Option<i64> = tx
        .query_row(
            "SELECT id FROM series WHERE name = ?1 LIMIT 1",
            [&name],
            |r| r.get(0),
        )
        .ok();
    match existing {
        Some(id) => {
            tx.execute(
                "UPDATE series SET total_volumes = COALESCE(total_volumes, ?2),
                    updated_at = datetime('now','localtime') WHERE id = ?1",
                rusqlite::params![id, total],
            )?;
            Ok(id)
        }
        None => {
            tx.execute(
                "INSERT INTO series (name, total_volumes, created_at, updated_at)
                 VALUES (?1, ?2, datetime('now','localtime'), datetime('now','localtime'))",
                rusqlite::params![name, total],
            )?;
            Ok(tx.last_insert_rowid())
        }
    }
}

pub fn clean_library(conn: &mut Connection, apply: bool) -> Result<CleanReport> {
    let rules = PromoRules::load();
    let tx = conn.transaction()?;
    let mut rep = CleanReport {
        applied: apply,
        ..Default::default()
    };

    // ---- 元数据清洗 ----
    type MetaRow = (
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<MetaRow> = {
        let mut stmt = tx.prepare(
            "SELECT id, title, publisher, publish_date, isbn, description,
                    original_title, original_intro
               FROM books WHERE COALESCE(status,'') <> 'trash'",
        )?;
        let it = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
            ))
        })?;
        it.collect::<std::result::Result<Vec<_>, _>>()?
    };

    for (id, title, publisher, date, isbn_raw, intro, orig_title, orig_intro) in &rows {
        // 简介：剥 HTML → 剪推广 → 去版权页联系信息
        if let Some(raw) = intro.as_deref().filter(|s| !s.trim().is_empty()) {
            rep.intro_checked += 1;
            let stripped = strip_html(raw);
            let (promo, promo_cut) = truncate_promo(&stripped, &rules);
            let (contact, contact_cut) = drop_contact_lines(&promo);
            rep.promo_cut += promo_cut as i64;
            rep.contact_cut += contact_cut as i64;
            if contact != raw.trim() {
                rep.intro_cleaned += 1;
                if apply {
                    if orig_intro.is_none() {
                        rep.originals_saved += 1;
                    }
                    tx.execute(
                        "UPDATE books SET description = ?2,
                            original_intro = COALESCE(original_intro, ?3),
                            updated_at = datetime('now','localtime') WHERE id = ?1",
                        rusqlite::params![id, contact, raw],
                    )?;
                }
            }
        }

        // 出版社：脏值置空待联网补全
        if let Some(p) = publisher.as_deref().filter(|s| !s.trim().is_empty()) {
            if publisher_is_dirty(p, &rules) {
                rep.publisher_cleared += 1;
                if apply {
                    tx.execute(
                        "UPDATE books SET publisher = NULL,
                            original_publisher = COALESCE(original_publisher, ?2),
                            updated_at = datetime('now','localtime') WHERE id = ?1",
                        rusqlite::params![id, p],
                    )?;
                }
            }
        }

        // 出版日期：明显非法置空
        if let Some(d) = date.as_deref().filter(|s| !s.trim().is_empty()) {
            if !valid_publish_date(d) {
                rep.date_cleared += 1;
                if apply {
                    tx.execute(
                        "UPDATE books SET publish_date = NULL,
                            updated_at = datetime('now','localtime') WHERE id = ?1",
                        rusqlite::params![id],
                    )?;
                }
            }
        }

        // ISBN：非法置空；合法但写法不标准则归一
        if let Some(raw) = isbn_raw.as_deref().filter(|s| !s.trim().is_empty()) {
            rep.isbn_checked += 1;
            match isbn::normalize_isbn(raw) {
                Some(norm) if norm != raw.trim() => {
                    rep.isbn_fixed += 1;
                    if apply {
                        tx.execute(
                            "UPDATE books SET isbn = ?2,
                                updated_at = datetime('now','localtime') WHERE id = ?1",
                            rusqlite::params![id, norm],
                        )?;
                    }
                }
                Some(_) => {}
                None => {
                    rep.isbn_invalid += 1;
                    rep.isbn_cleared += 1;
                    if apply {
                        tx.execute(
                            "UPDATE books SET isbn = NULL,
                                updated_at = datetime('now','localtime') WHERE id = ?1",
                            rusqlite::params![id],
                        )?;
                    }
                }
            }
        }

        // 书名：套装册数识别 + 营销段清理
        if let Some(raw) = title.as_deref().filter(|s| !s.trim().is_empty()) {
            let (base, set_total) = match detect_set(raw) {
                Some(info) => (clean_title(&info.base), Some(info.total)),
                None => (clean_title(raw), None),
            };
            let mut new_title = base;
            if new_title.is_empty() {
                new_title = raw.trim().to_string();
            }
            if let Some(total) = set_total {
                rep.sets_detected += 1;
                if apply {
                    if orig_title.is_none() {
                        rep.originals_saved += 1;
                    }
                    let sid = ensure_set_series(&tx, &new_title, total)?;
                    tx.execute(
                        "UPDATE books SET title = ?2, series_id = ?3, volume = NULL,
                            volume_raw = NULL,
                            original_title = COALESCE(original_title, ?4),
                            updated_at = datetime('now','localtime') WHERE id = ?1",
                        rusqlite::params![id, new_title, sid, raw],
                    )?;
                }
            } else if new_title != raw.trim() {
                rep.title_cleaned += 1;
                if apply {
                    if orig_title.is_none() {
                        rep.originals_saved += 1;
                    }
                    tx.execute(
                        "UPDATE books SET title = ?2,
                            original_title = COALESCE(original_title, ?3),
                            updated_at = datetime('now','localtime') WHERE id = ?1",
                        rusqlite::params![id, new_title, raw],
                    )?;
                }
            }
        }
    }

    // ---- 文件名补齐空字段 ----
    type FileRow = (i64, String, Option<String>, Option<String>, Option<i64>);
    let rows: Vec<FileRow> = {
        let mut stmt = tx.prepare(
            "SELECT id, file_path, title, author_raw, volume FROM books
             WHERE COALESCE(status,'') <> 'trash'",
        )?;
        let it = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?;
        it.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (id, path, title, author, volume) in &rows {
        if !(blank(title.as_deref()) || blank(author.as_deref()) || volume.is_none()) {
            continue;
        }
        rep.filename_checked += 1;
        let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let inf = naming::infer_from_filename(name);
        let mut title_v: Option<&str> = None;
        let mut author_v: Option<&str> = None;
        let mut volume_v: Option<i64> = None;
        if blank(title.as_deref()) {
            if let Some(t) = inf.title.as_deref().filter(|t| !t.trim().is_empty()) {
                title_v = Some(t);
                rep.title_filled += 1;
            }
        }
        if blank(author.as_deref()) {
            if let Some(a) = inf.author.as_deref().filter(|a| !a.trim().is_empty()) {
                author_v = Some(a);
                rep.author_filled += 1;
            }
        }
        if volume.is_none() && inf.volume.is_some() {
            volume_v = inf.volume;
            rep.volume_filled += 1;
        }
        if apply && (title_v.is_some() || author_v.is_some()) {
            tx.execute(
                "UPDATE books SET
                    title = COALESCE(NULLIF(TRIM(title), ''), ?2),
                    author_raw = COALESCE(NULLIF(TRIM(author_raw), ''), ?3),
                    updated_at = datetime('now','localtime')
                 WHERE id = ?1",
                rusqlite::params![id, title_v, author_v],
            )?;
        }
        if apply {
            if let Some(v) = volume_v {
                tx.execute(
                    "UPDATE books SET volume = ?2, volume_raw = '第' || ?2 || '卷',
                        updated_at = datetime('now','localtime')
                     WHERE id = ?1 AND volume IS NULL",
                    rusqlite::params![id, v],
                )?;
            }
        }
    }

    if apply {
        tx.commit()?;
    }
    // 清洗只动字段，作者实体归一仍走 normalize。
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();
        conn
    }

    fn book(
        conn: &Connection,
        path: &str,
        isbn: Option<&str>,
        title: Option<&str>,
        author: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, isbn, title, author_raw)
             VALUES (?1, ?2, 'epub', ?3, ?4, ?5)",
            rusqlite::params![path, path, isbn, title, author],
        )
        .unwrap();
    }

    #[test]
    fn dry_run_counts_without_writing() {
        let mut conn = db();
        book(
            &conn,
            "F:\\books\\余华 - 活着 (2012).epub",
            Some("0-306-40615-2"),
            None,
            None,
        );
        book(
            &conn,
            "F:\\books\\x.epub",
            Some("9780306406158"),
            Some("已有"),
            Some("作者"),
        );
        let rep = clean_library(&mut conn, false).unwrap();
        assert_eq!(rep.isbn_checked, 2);
        assert_eq!(rep.isbn_fixed, 1);
        assert_eq!(rep.isbn_invalid, 1);
        assert_eq!(rep.title_filled, 1);
        assert_eq!(rep.author_filled, 1);
        let isbn: String = conn
            .query_row(
                "SELECT isbn FROM books WHERE file_path LIKE '%余华%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(isbn, "0-306-40615-2", "干跑不写");
    }

    #[test]
    fn apply_fixes_isbn_and_fills_missing_fields() {
        let mut conn = db();
        book(
            &conn,
            "F:\\books\\余华 - 活着 (2012).epub",
            Some("0-306-40615-2"),
            None,
            None,
        );
        book(
            &conn,
            "F:\\books\\三体 第2卷 (刘慈欣).epub",
            None,
            Some("三体"),
            None,
        );
        book(
            &conn,
            "F:\\books\\bad.epub",
            Some("9780306406158"),
            Some("t"),
            Some("a"),
        );
        let rep = clean_library(&mut conn, true).unwrap();
        assert_eq!(rep.isbn_fixed, 1);
        assert_eq!(rep.isbn_invalid, 1);
        let (isbn, title, author, _vol): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
        ) = conn
            .query_row(
                "SELECT isbn, title, author_raw, volume FROM books WHERE file_path LIKE '%活着%'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(isbn.as_deref(), Some("9780306406157"));
        assert_eq!(title.as_deref(), Some("活着"));
        assert_eq!(author.as_deref(), Some("余华"));

        let (title2, author2, vol2): (Option<String>, Option<String>, Option<i64>) = conn
            .query_row(
                "SELECT title, author_raw, volume FROM books WHERE file_path LIKE '%三体%'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(title2.as_deref(), Some("三体"), "已有书名不被覆盖");
        assert_eq!(author2.as_deref(), Some("刘慈欣"));
        assert_eq!(vol2, Some(2));
        let vraw: Option<String> = conn
            .query_row(
                "SELECT volume_raw FROM books WHERE file_path LIKE '%三体%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(vraw.as_deref(), Some("第2卷"));

        // 0.1.85：校验不通过（位数/字符/校验位）一律置空
        let bad: Option<String> = conn
            .query_row(
                "SELECT isbn FROM books WHERE file_path = 'F:\\books\\bad.epub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bad, None, "非法 ISBN 置空待补");
    }

    #[test]
    fn strips_html_and_collapses_blank_lines() {
        let raw =
            "<div><span style=\"color:rgb(0,0,0)\">第一段</span></div>\n\n\n&nbsp;第二段&nbsp;";
        let out = strip_html(raw);
        assert!(!out.contains('<'));
        assert!(!out.contains('&'));
        assert_eq!(out, "第一段\n第二段");
    }

    #[test]
    fn truncates_promo_but_keeps_bibliography() {
        let rules = PromoRules::embedded();
        let raw = "本书由「行行」整理\n小编微信或QQ：123456\n公众号id：abcd\nQQ群：888\nireadweek\nCIP核字号：20191234\nISBN 978-7-02-000000-0\n人民文学出版社";
        let (out, cut) = truncate_promo(raw, &rules);
        assert!(cut >= 4, "推广行应被裁：{out}");
        assert!(!out.contains("行行"), "{out}");
        assert!(!out.contains("公众号"), "{out}");
        assert!(out.contains("CIP核字号"), "{out}");
        assert!(out.contains("ISBN"), "{out}");
        assert!(out.contains("人民文学出版社"), "{out}");
    }

    #[test]
    fn drops_pure_marketing_pages() {
        let rules = PromoRules::embedded();
        let raw = "iBook.178.COM 免费电子书平台\n掌上书院 24小时自行删除\n活着\n余华";
        let (out, _) = truncate_promo(raw, &rules);
        assert!(!out.contains("iBook"), "{out}");
        assert!(!out.contains("掌上书院"), "{out}");
        assert!(out.contains("活着"), "{out}");
    }

    #[test]
    fn removes_contact_lines_from_intro_only() {
        let raw = "正文简介\n服务热线 010-12345678\n法律顾问：某某";
        let (out, cut) = drop_contact_lines(raw);
        assert_eq!(cut, 2);
        assert_eq!(out, "正文简介");
    }

    #[test]
    fn validates_publish_dates() {
        assert!(valid_publish_date("2012"));
        assert!(valid_publish_date("2012-05"));
        assert!(valid_publish_date("2012-05-01"));
        assert!(valid_publish_date("2012年5月"));
        assert!(!valid_publish_date("10101-01-01"));
        assert!(!valid_publish_date("2012-13-01"));
        assert!(!valid_publish_date("2999-01-01"));
        assert!(!valid_publish_date("20-1"));
    }

    #[test]
    fn detects_sets_and_cleans_marketing_title() {
        assert_eq!(
            detect_set("心理自救指南（套装共10册）"),
            Some(SetInfo {
                base: "心理自救指南".into(),
                total: 10
            })
        );
        assert_eq!(
            detect_set("银河帝国 全三册"),
            Some(SetInfo {
                base: "银河帝国".into(),
                total: 3
            })
        );
        assert_eq!(
            detect_set("三体 第1-3册"),
            Some(SetInfo {
                base: "三体".into(),
                total: 3
            })
        );
        assert_eq!(detect_set("活着"), None);
        assert_eq!(clean_title("活着【豆瓣评分9.1】"), "活着");
        assert_eq!(clean_title("活着（独家首发）"), "活着");
    }

    #[test]
    fn cleans_metadata_and_keeps_originals() {
        let mut conn = db();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title, publisher, publish_date,
                isbn, description)
             VALUES ('F:\\books\\set.epub', 'set', 'epub', '心理自救指南（套装共10册）',
                '大库资源分享专用群0927', '10101-01-01', 'abc',
                '<span style=\"color:red\">第一段</span>本书由「行行」整理\n服务热线 010-1')",
            [],
        )
        .unwrap();
        let rep = clean_library(&mut conn, true).unwrap();
        assert_eq!(rep.sets_detected, 1);
        assert_eq!(rep.publisher_cleared, 1);
        assert_eq!(rep.date_cleared, 1);
        assert_eq!(rep.isbn_cleared, 1);
        assert!(rep.intro_cleaned >= 1);

        type CleanedRow = (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let (title, publisher, date, isbn, intro, orig_title, orig_pub, orig_intro): CleanedRow =
            conn.query_row(
                "SELECT title, publisher, publish_date, isbn, description,
                        original_title, original_publisher, original_intro
                   FROM books WHERE quick_hash = 'set'",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(title, "心理自救指南");
        assert_eq!(publisher, None);
        assert_eq!(date, None);
        assert_eq!(isbn, None);
        let intro = intro.unwrap_or_default();
        assert!(!intro.contains("行行"));
        assert!(!intro.contains("服务热线"));
        assert!(intro.contains("第一段"));
        assert_eq!(orig_title.as_deref(), Some("心理自救指南（套装共10册）"));
        assert_eq!(orig_pub.as_deref(), Some("大库资源分享专用群0927"));
        assert!(orig_intro.unwrap().contains("<span"));

        // 套装：系列名带册数，归档文件夹就是这个名字
        let series: (String, Option<i64>) = conn
            .query_row(
                "SELECT s.name, s.total_volumes FROM books b JOIN series s ON s.id = b.series_id
                  WHERE b.quick_hash = 'set'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(series.0, "心理自救指南（套装共10册）");
        assert_eq!(series.1, Some(10));

        // 恢复原值
        let n = db::restore_original_meta(
            &conn,
            "set",
            &["title".into(), "publisher".into(), "intro".into()],
        )
        .unwrap();
        assert_eq!(n, 3);
        let (title, publisher, intro, orig_title): (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT title, publisher, description, original_title
                   FROM books WHERE quick_hash = 'set'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(title, "心理自救指南（套装共10册）");
        assert_eq!(publisher.as_deref(), Some("大库资源分享专用群0927"));
        assert!(intro.unwrap().contains("<span"));
        assert_eq!(orig_title, None, "恢复后原值字段清空，下次清洗可重记");
    }
}

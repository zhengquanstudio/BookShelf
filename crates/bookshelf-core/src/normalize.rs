//! R4-07：作者/系列归一。
//!
//! 目标：把“同一个人/同一个系列”的不同写法收成一条，维护 `author_id` /
//! `series_id` 外键，让作者页与系列页的分组不再被空格、全角符号、国籍前缀
//! 或“第 N 卷”拆散。默认只出报告，`apply=true` 才落库。

use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NormalizeReport {
    pub applied: bool,
    pub authors_before: i64,
    pub authors_after: i64,
    pub authors_merged: i64,
    pub books_linked: i64,
    pub aliases_added: i64,
    pub series_before: i64,
    pub series_after: i64,
    pub series_merged: i64,
    pub series_split: i64,
    pub books_series_linked: i64,
}

/// 常见国籍前缀，如 `[美]`、`（英）`、`【日】`，只在开头剥离。
const NATIONS: &[&str] = &[
    "中",
    "中国",
    "美",
    "英",
    "法",
    "德",
    "日",
    "俄",
    "加",
    "澳",
    "意",
    "西",
    "荷",
    "韩",
    "印",
    "巴西",
    "瑞典",
    "瑞士",
    "爱尔兰",
    "新西兰",
    "以色列",
    "土耳其",
    "波兰",
    "奥地利",
    "比利时",
    "丹麦",
    "挪威",
    "芬兰",
    "葡萄牙",
    "希腊",
    "捷克",
    "匈牙利",
    "墨西哥",
    "阿根廷",
    "智利",
    "南非",
    "埃及",
    "伊朗",
    "泰国",
    "越南",
    "新加坡",
    "马来西亚",
    "菲律宾",
    "印尼",
    "冰岛",
    "哥伦比亚",
    "秘鲁",
    "乌克兰",
    "罗马尼亚",
];

/// 作者原串里可能有多个作者，取第一个作为主作者（保留原串不动）。
fn primary_author(raw: &str) -> &str {
    let t = raw.trim();
    for sep in [" / ", "／", ";", "；"] {
        if let Some(p) = t.split(sep).next() {
            let p = p.trim();
            if !p.is_empty() && p != t {
                return p;
            }
        }
    }
    t
}

/// 展示名：全角空格/标点折半角、压缩空白、去掉开头国籍标记。
pub fn display_author(raw: &str) -> String {
    let mut s: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            '（' => '(',
            '）' => ')',
            '［' => '[',
            '］' => ']',
            '，' => ',',
            _ => c,
        })
        .collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    // 去掉开头的 [国籍] / (国籍) / 【国籍】
    loop {
        let t = s.trim_start();
        let stripped = ["[", "(", "【"].iter().find_map(|open| {
            let rest = t.strip_prefix(*open)?;
            let (idx, ch) = [']', ')', '】']
                .iter()
                .find_map(|c| rest.find(*c).map(|i| (i, *c)))?;
            let inner = rest[..idx].trim();
            if NATIONS.contains(&inner) {
                Some(rest[idx + ch.len_utf8()..].trim_start().to_string())
            } else {
                None
            }
        });
        match stripped {
            Some(v) if !v.is_empty() && v != s => s = v,
            _ => break,
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 比较键：忽略大小写、空白、常见分隔符差异。
pub fn author_key(name: &str) -> String {
    let d = display_author(name);
    d.chars()
        .filter(|c| !c.is_whitespace() && *c != '.' && *c != '·' && *c != '_')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn series_name(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| if c == '\u{3000}' { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 系列名里带卷号时拆出「基础名 + 卷号」。
/// 支持 `第2卷`、`第 2 册`、`卷3`、`Vol.2`、`(2)` 这类结尾写法。
pub fn split_series_volume(name: &str) -> (String, Option<i64>) {
    let n = series_name(name);
    // 0.1.85：套装册数（全N册 / 套装共N册）不是单卷卷号，只剥后缀、不输出卷号。
    if let Some(info) = crate::cleanup::detect_set(&n) {
        return (info.base, None);
    }
    // 手写扫描：结尾是「第 N 卷/册/部/集」
    let chars: Vec<char> = n.chars().collect();
    let mut split_at: Option<(usize, i64)> = None;
    for i in 0..chars.len() {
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
                split_at = Some((i, v));
            }
        }
    }
    // 其次 `Vol.2` / `vol 2` 结尾
    // 注意：这里的下标全部是「字符下标」，不能混用 rfind 给的字节偏移（含中文的书名上
    // 字节数 ≠ 字符数，`chars[..byte_pos]` 会 panic）。
    let hit = split_at.or_else(|| {
        let lower: Vec<char> = n.to_lowercase().chars().collect();
        if lower.len() != chars.len() {
            return None;
        }
        let mut found: Option<(usize, i64)> = None;
        for i in 0..chars.len().saturating_sub(3) {
            if !(lower[i] == 'v' && lower[i + 1] == 'o' && lower[i + 2] == 'l') {
                continue;
            }
            if lower[i + 3] != '.' && lower[i + 3] != ' ' {
                continue;
            }
            let mut j = i + 4;
            while j < chars.len() && (chars[j] == '.' || chars[j].is_whitespace()) {
                j += 1;
            }
            let ds = j;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j == ds || j != chars.len() {
                continue;
            }
            let num: String = chars[ds..j].iter().collect();
            if let Ok(v) = num.parse::<i64>() {
                found = Some((i, v));
            }
        }
        found
    });
    // 0.1.85 补充：结尾「卷3 / 册3」与「(2) / （2）」
    let hit = hit.or_else(|| {
        if let Some(close) = chars.last().copied() {
            if close == ')' || close == '）' {
                let open = if close == ')' { '(' } else { '（' };
                if let Some(pos) = n.rfind(open) {
                    let inner = n[pos + open.len_utf8()..n.len() - close.len_utf8()].trim();
                    if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) {
                        let v: i64 = inner.parse().ok()?;
                        let char_pos = n[..pos].chars().count();
                        if char_pos > 0 {
                            return Some((char_pos, v));
                        }
                    }
                }
            }
        }
        let mut j = chars.len();
        while j > 0 && chars[j - 1].is_ascii_digit() {
            j -= 1;
        }
        if j < chars.len() && j > 0 && "卷册部集".contains(chars[j - 1]) {
            let num: String = chars[j..].iter().collect();
            if let Ok(v) = num.parse::<i64>() {
                let base_len = j - 1;
                if base_len > 0 {
                    return Some((base_len, v));
                }
            }
        }
        None
    });
    match hit {
        Some((char_pos, v)) => {
            let prefix: String = chars[..char_pos].iter().collect();
            let base = prefix
                .trim()
                .trim_end_matches(['-', '—', ':'])
                .trim()
                .to_string();
            if base.is_empty() {
                (n, None)
            } else {
                (base, Some(v))
            }
        }
        None => (n, None),
    }
}

fn alias_list(text: Option<&str>) -> Vec<String> {
    text.and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
}

pub fn normalize(conn: &mut Connection, apply: bool) -> Result<NormalizeReport> {
    let tx = conn.transaction()?;
    let mut rep = NormalizeReport {
        applied: apply,
        ..Default::default()
    };

    // ---------- 作者 ----------
    let authors: Vec<(i64, String, Option<String>)> = {
        let mut stmt = tx.prepare("SELECT id, name_zh, alias_json FROM authors")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    rep.authors_before = authors.len() as i64;

    // key -> 目标 author id（先按已有行建索引，最小 id 优先）
    let mut by_key: BTreeMap<String, i64> = BTreeMap::new();
    let mut names: HashMap<i64, String> = HashMap::new();
    let mut aliases: HashMap<i64, Vec<String>> = HashMap::new();
    for (id, name, alias_json) in &authors {
        names.insert(*id, name.clone());
        aliases.insert(*id, alias_list(alias_json.as_deref()));
        let k = author_key(name);
        by_key
            .entry(k)
            .and_modify(|v| *v = (*v).min(*id))
            .or_insert(*id);
    }

    let book_authors: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, author_raw FROM books
             WHERE author_raw IS NOT NULL AND TRIM(author_raw) <> '' AND COALESCE(status,'') <> 'trash'",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };

    let mut created: HashMap<String, i64> = HashMap::new();
    let mut book_targets: Vec<(i64, i64)> = Vec::new();
    let mut next_id: i64 = tx
        .query_row("SELECT COALESCE(MAX(id), 0) + 1 FROM authors", [], |r| {
            r.get(0)
        })
        .unwrap_or(1);
    for (book_id, raw) in &book_authors {
        let primary = primary_author(raw);
        let display = display_author(primary);
        if display.is_empty() {
            continue;
        }
        let k = author_key(&display);
        let target = if let Some(id) = by_key.get(&k) {
            *id
        } else if let Some(id) = created.get(&k) {
            *id
        } else {
            let id = next_id;
            next_id += 1;
            if apply {
                tx.execute(
                    "INSERT INTO authors (name_zh, is_chinese, alias_json, created_at, updated_at)
                     VALUES (?1, ?2, '[]', datetime('now','localtime'), datetime('now','localtime'))",
                    rusqlite::params![display, (!display.is_ascii()) as i64],
                )?;
            }
            created.insert(k.clone(), id);
            by_key.insert(k.clone(), id);
            names.insert(id, display.clone());
            aliases.insert(id, Vec::new());
            id
        };
        book_targets.push((*book_id, target));
    }

    if apply {
        for (book_id, target) in &book_targets {
            tx.execute(
                "UPDATE books SET author_id = ?2, updated_at = datetime('now','localtime')
                 WHERE id = ?1 AND COALESCE(author_id, -1) <> ?2",
                rusqlite::params![book_id, target],
            )?;
        }
        rep.books_linked = book_targets.len() as i64;
    }

    // 同 key 的多行作者合并到最小 id
    let mut groups: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    for (id, name) in &names {
        groups.entry(author_key(name)).or_default().push(*id);
    }
    for (_, mut ids) in groups {
        if ids.len() < 2 {
            continue;
        }
        ids.sort_unstable();
        let keep = ids[0];
        rep.authors_merged += (ids.len() - 1) as i64;
        let mut alias_set: HashSet<String> = aliases
            .get(&keep)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        for dup in ids.iter().skip(1) {
            for a in aliases.get(dup).cloned().unwrap_or_default() {
                alias_set.insert(a);
            }
            if let Some(n) = names.get(dup) {
                if *n != names[&keep] {
                    alias_set.insert(n.clone());
                }
            }
            if apply {
                tx.execute(
                    "UPDATE books SET author_id = ?2 WHERE author_id = ?1",
                    rusqlite::params![dup, keep],
                )?;
                tx.execute(
                    "UPDATE series SET author_id = ?2 WHERE author_id = ?1",
                    rusqlite::params![dup, keep],
                )?;
                tx.execute("DELETE FROM authors WHERE id = ?1", rusqlite::params![dup])?;
            }
        }
        let keep_alias: Vec<String> = alias_set.into_iter().collect();
        rep.aliases_added += keep_alias.len() as i64;
        if apply {
            let json = serde_json::to_string(&keep_alias)?;
            tx.execute(
                "UPDATE authors SET alias_json = ?2, updated_at = datetime('now','localtime') WHERE id = ?1",
                rusqlite::params![keep, json],
            )?;
        }
    }
    rep.authors_after = if apply {
        tx.query_row("SELECT COUNT(*) FROM authors", [], |r| r.get(0))?
    } else {
        rep.authors_before - rep.authors_merged
    };

    // ---------- 系列 ----------
    let series_rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT id, name FROM series")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    rep.series_before = series_rows.len() as i64;

    let mut sgroups: BTreeMap<String, Vec<(i64, String, Option<i64>)>> = BTreeMap::new();
    for (id, name) in &series_rows {
        let (base, vol) = split_series_volume(name);
        if vol.is_some() {
            rep.series_split += 1;
        }
        let key = author_key(&base);
        sgroups.entry(key).or_default().push((*id, base, vol));
    }

    for (_, mut items) in sgroups {
        if items.is_empty() {
            continue;
        }
        // 名字不带卷号的优先当正式名，否则取最短
        items.sort_by_key(|(id, base, vol)| (vol.is_some(), base.chars().count(), *id));
        let keep = items[0].0;
        let keep_name = items[0].1.clone();
        let keep_vol = items[0].2;
        for (id, _, vol) in items.iter().skip(1) {
            rep.series_merged += 1;
            if apply {
                if let Some(v) = vol {
                    rep.books_series_linked += tx.execute(
                        "UPDATE books SET volume = COALESCE(volume, ?2),
                            volume_raw = COALESCE(volume_raw, '第' || ?2 || '卷')
                         WHERE series_id = ?1 AND volume IS NULL",
                        rusqlite::params![id, v],
                    )? as i64;
                }
                tx.execute(
                    "UPDATE books SET series_id = ?2 WHERE series_id = ?1",
                    rusqlite::params![id, keep],
                )?;
                tx.execute("DELETE FROM series WHERE id = ?1", rusqlite::params![id])?;
            }
        }
        if apply {
            tx.execute(
                "UPDATE series SET name = ?2 WHERE id = ?1 AND name <> ?2",
                rusqlite::params![keep, keep_name],
            )?;
            if let Some(v) = keep_vol {
                rep.books_series_linked += tx.execute(
                    "UPDATE books SET volume = COALESCE(volume, ?2),
                        volume_raw = COALESCE(volume_raw, '第' || ?2 || '卷')
                     WHERE series_id = ?1 AND volume IS NULL",
                    rusqlite::params![keep, v],
                )? as i64;
            }
        }
    }

    // 系列作者跟随书
    if apply {
        let mut stmt = tx.prepare(
            "SELECT series_id, author_id, COUNT(*) AS c FROM books
             WHERE series_id IS NOT NULL AND author_id IS NOT NULL
             GROUP BY series_id, author_id",
        )?;
        let rows: Vec<(i64, i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        let mut best: HashMap<i64, (i64, i64)> = HashMap::new();
        for (sid, aid, c) in rows {
            best.entry(sid)
                .and_modify(|v| {
                    if c > v.1 {
                        *v = (aid, c);
                    }
                })
                .or_insert((aid, c));
        }
        for (sid, (aid, _)) in best {
            tx.execute(
                "UPDATE series SET author_id = COALESCE(author_id, ?2) WHERE id = ?1",
                rusqlite::params![sid, aid],
            )?;
        }
    }
    rep.series_after = if apply {
        tx.query_row("SELECT COUNT(*) FROM series", [], |r| r.get(0))?
    } else {
        rep.series_before - rep.series_merged
    };

    if apply {
        tx.commit()?;
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn
    }

    fn add_author(conn: &Connection, name: &str) -> i64 {
        conn.execute(
            "INSERT INTO authors (name_zh, is_chinese, alias_json) VALUES (?1, 1, '[]')",
            [name],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn add_series(conn: &Connection, name: &str) -> i64 {
        conn.execute("INSERT INTO series (name) VALUES (?1)", [name])
            .unwrap();
        conn.last_insert_rowid()
    }

    fn add_book(
        conn: &Connection,
        path: &str,
        author: &str,
        sid: Option<i64>,
        vol: Option<i64>,
    ) -> i64 {
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title, author_raw, series_id, volume)
             VALUES (?1, ?2, 'epub', 't', ?3, ?4, ?5)",
            rusqlite::params![path, path, author, sid, vol],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn author_display_and_key() {
        assert_eq!(display_author("  [美]  欧·亨利 "), "欧·亨利");
        assert_eq!(display_author("（英）莎士比亚"), "莎士比亚");
        assert_eq!(display_author("鲁迅"), "鲁迅");
        assert_eq!(author_key("鲁迅"), author_key(" 鲁迅 "));
        assert_eq!(author_key("J. K. Rowling"), author_key("j k rowling"));
        assert_eq!(display_author("张三 / 李四"), "张三 / 李四");
    }

    #[test]
    fn series_split_detects_volume() {
        assert_eq!(split_series_volume("三体 第2卷"), ("三体".into(), Some(2)));
        assert_eq!(
            split_series_volume("银河帝国 第 3 册"),
            ("银河帝国".into(), Some(3))
        );
        assert_eq!(split_series_volume("Dune Vol.2"), ("Dune".into(), Some(2)));
        assert_eq!(split_series_volume("三体"), ("三体".into(), None));
        assert_eq!(split_series_volume("第2卷"), ("第2卷".into(), None));
        assert_eq!(split_series_volume("三体 卷3"), ("三体".into(), Some(3)));
        assert_eq!(split_series_volume("三体 (2)"), ("三体".into(), Some(2)));
        assert_eq!(split_series_volume("三体（2）"), ("三体".into(), Some(2)));
        // 套装册数不是卷号：剥后缀但不输出卷号
        assert_eq!(
            split_series_volume("心理自救指南 套装共10册"),
            ("心理自救指南".into(), None)
        );
        assert_eq!(
            split_series_volume("银河帝国 全三册"),
            ("银河帝国".into(), None)
        );
    }

    /// 中文书名带 `Vol.2`：以前拿 rfind 的字节偏移去切字符数组，必 panic
    #[test]
    fn series_split_handles_multibyte_vol_suffix() {
        assert_eq!(
            split_series_volume("银河帝国Vol.2"),
            ("银河帝国".into(), Some(2))
        );
        assert_eq!(
            split_series_volume("银河帝国 Vol. 12"),
            ("银河帝国".into(), Some(12))
        );
        assert_eq!(
            split_series_volume("基地与帝国—vol 3"),
            ("基地与帝国".into(), Some(3))
        );
        assert_eq!(split_series_volume("Vol.2"), ("Vol.2".into(), None));
        assert_eq!(
            split_series_volume("Dune Vol.2 外传"),
            ("Dune Vol.2 外传".into(), None)
        );
    }

    #[test]
    fn dry_run_reports_without_touching_rows() {
        let mut conn = db();
        let a = add_author(&conn, "鲁迅");
        add_author(&conn, "鲁迅 ");
        let s = add_series(&conn, "三体");
        add_series(&conn, "三体 第2卷");
        add_book(&conn, "a", "鲁迅", None, None);
        add_book(&conn, "b", "[中] 鲁迅", None, None);
        add_book(&conn, "c", "余华", Some(s), None);

        let rep = normalize(&mut conn, false).unwrap();
        assert_eq!(rep.authors_before, 2);
        assert_eq!(rep.authors_merged, 1);
        assert_eq!(rep.series_merged, 1);
        assert!(!rep.applied);
        let cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM authors", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 2, "dry run 不应删行");
        let nulls: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM books WHERE author_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(nulls, 3, "dry run 不应写外键");
        let _ = a;
    }

    #[test]
    fn apply_merges_authors_and_series() {
        let mut conn = db();
        let a1 = add_author(&conn, "鲁迅");
        let a2 = add_author(&conn, "鲁迅 ");
        let a3 = add_author(&conn, "(中) 鲁迅");
        let s1 = add_series(&conn, "三体");
        let s2 = add_series(&conn, "三体 第2卷");
        add_book(&conn, "a", "鲁迅", Some(s1), None);
        add_book(&conn, "b", "鲁迅 ", Some(s2), None);
        add_book(&conn, "c", "[中] 鲁迅", None, None);
        add_book(&conn, "d", "余华", None, None);

        let rep = normalize(&mut conn, true).unwrap();
        assert!(rep.applied);
        assert_eq!(rep.authors_before, 3);
        assert_eq!(rep.authors_after, 2, "鲁迅三行应合并，另建余华");
        assert_eq!(rep.authors_merged, 2);
        assert_eq!(rep.books_linked, 4);
        assert_eq!(rep.series_before, 2);
        assert_eq!(rep.series_after, 1);
        assert_eq!(rep.series_split, 1);

        let keep: i64 = conn
            .query_row("SELECT id FROM authors WHERE name_zh = '鲁迅'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let alias: String = conn
            .query_row(
                "SELECT alias_json FROM authors WHERE id = ?1",
                [keep],
                |r| r.get(0),
            )
            .unwrap();
        assert!(alias.contains("鲁迅"), "合并后别名里要有原写法：{alias}");
        let linked: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM books WHERE author_id = ?1",
                [keep],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(linked, 3);
        assert!(a1 == keep && a2 != keep && a3 != keep);

        let s_keep: i64 = conn
            .query_row("SELECT id FROM series WHERE name = '三体'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(s_keep, s1);
        assert!(s2 != s1);
        let vol: Option<i64> = conn
            .query_row("SELECT volume FROM books WHERE file_path = 'b'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(vol, Some(2), "第2卷应写回卷号");
        let series_author: Option<i64> = conn
            .query_row("SELECT author_id FROM series WHERE id = ?1", [s1], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(series_author, Some(keep), "系列作者应跟随书");

        let facets = crate::db::facets(&conn, None).unwrap();
        let lu = facets.authors.iter().find(|a| a.name == "鲁迅").unwrap();
        assert_eq!(lu.count, 3);
    }
}

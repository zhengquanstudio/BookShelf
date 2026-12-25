//! R5-06 书签。
//!
//! 书签存在 `bookmarks` 表：`locator_json` 记位置（`{"href":"...","ratio":0.42}`），
//! `chapter` 记章标题，`text` 记加书签时页面上的那句话，`note` 留给用户写备注。
//!
//! 和阅读进度一样，同一个 `quick_hash` 在库里可能有多条记录（重复文件），
//! 增删查都按 key 覆盖所有 id，免得一本书只有一行有书签。两条记录上的同一处书签
//! 在列表里合并成一条，删除时也一起删。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// 同一处的判定精度：同一章、比例差在千分之二以内算同一条书签。
const SAME_SPOT: f64 = 0.002;

/// 一条书签。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: i64,
    /// 章节文件（恢复位置用）
    pub href: String,
    /// 章内比例 0.0–1.0
    pub ratio: f64,
    /// 章标题
    pub chapter: String,
    /// 加书签时看到的那句话
    pub text: Option<String>,
    /// 用户备注
    pub note: Option<String>,
    pub color: String,
    /// `bookmark` 普通书签 / `excerpt` 摘录（R5-07 复用）
    pub kind: String,
    /// `cfi`（EPUB）/ `char_offset`（Markdown）
    #[serde(default = "default_location_type")]
    pub location_type: String,
    /// Markdown 规范化正文中的起始字符偏移；旧记录为空
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_offset: Option<usize>,
    /// 0.2.11：EPUB 加书签时所在文字点的 CFI（章节 + 元素路径 + 字符偏移），
    /// 换字号 / 单双页后仍能回到同一处；老记录为空，仍按 `href + ratio` 跳。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cfi: Option<String>,
    pub created_at: String,
}

#[derive(Serialize, Deserialize)]
struct Locator {
    href: String,
    #[serde(default)]
    ratio: f64,
    /// 定位格式版本（0.2.3 起写入）。旧记录没有这个字段，读时按 1 处理，
    /// 以后换定位算法可以据此做兼容迁移，不用猜。
    #[serde(default = "locator_version")]
    ver: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cfi: Option<String>,
}

fn locator_version() -> u8 {
    1
}

pub(crate) fn default_location_type() -> String {
    "cfi".into()
}

fn locator(href: &str, ratio: f64, cfi: Option<&str>) -> String {
    // 存进去之前先验一遍：非法 CFI 不落库，免得读回来把前端带进死路
    let cfi = cfi.filter(|c| crate::cfi::is_valid_locator(c));
    serde_json::to_string(&Locator {
        href: href.to_string(),
        ratio: ratio.clamp(0.0, 1.0),
        ver: locator_version(),
        cfi: cfi.map(str::to_string),
    })
    .unwrap_or_default()
}

fn parse_locator(json: &str) -> (String, f64) {
    match serde_json::from_str::<Locator>(json) {
        Ok(l) => (l.href, l.ratio.clamp(0.0, 1.0)),
        // 老 Python 版的 CFI 定位解析不了，只保留原文，位置退到章首
        Err(_) => (json.to_string(), 0.0),
    }
}

fn locator_cfi(json: &str) -> Option<String> {
    let cfi = serde_json::from_str::<Locator>(json).ok()?.cfi?;
    crate::cfi::is_valid_locator(&cfi).then_some(cfi)
}

fn ids_of(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM books WHERE quick_hash = ?1")?;
    let rows = stmt.query_map([quick_hash], |r| r.get(0))?;
    rows.collect()
}

/// 读取时把 Markdown / DOCX 的 `#char_offset=N` 片段拆成结构化定位字段。
pub(crate) fn split_char_offset(href: &str) -> (&str, Option<usize>) {
    let Some((base, raw)) = href.rsplit_once("#char_offset=") else {
        return (href, None);
    };
    if !(base.starts_with("md:") || base.starts_with("docx-")) {
        return (href, None);
    }
    match raw.parse::<usize>() {
        Ok(offset) => (base, Some(offset)),
        Err(_) => (href, None),
    }
}

/// 找这本书同一处已有的标记 id。
/// 普通书签只要位置相同；摘录还要文字相同，免得同一段附近的两句摘录被合并掉。
fn find_same_spot(
    conn: &Connection,
    book_id: i64,
    href: &str,
    ratio: f64,
    kind: &str,
    text: Option<&str>,
) -> rusqlite::Result<Option<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id, locator_json, COALESCE(kind, 'bookmark'), COALESCE(text, '')
         FROM bookmarks WHERE book_id = ?1",
    )?;
    let rows = stmt.query_map([book_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (id, loc, k, t) = row?;
        let (h, r) = parse_locator(&loc);
        if h != href || (r - ratio).abs() >= SAME_SPOT {
            continue;
        }
        if kind == "excerpt" && (k != "excerpt" || t != text.unwrap_or("")) {
            continue;
        }
        return Ok(Some(id));
    }
    Ok(None)
}

/// 加一条书签。同一位置重复添加时更新原记录的内容，不堆重复项。
/// 返回书签 id；书不在库里返回 `None`。
#[allow(clippy::too_many_arguments)]
pub fn add(
    conn: &Connection,
    quick_hash: &str,
    href: &str,
    ratio: f64,
    chapter: &str,
    text: Option<&str>,
    note: Option<&str>,
    color: &str,
    kind: &str,
    cfi: Option<&str>,
) -> rusqlite::Result<Option<i64>> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(None);
    }
    let ratio = ratio.clamp(0.0, 1.0);
    let now = chrono::Local::now().to_rfc3339();
    let mut first: Option<i64> = None;

    // 0.2.2：重复文件可能有多条记录，整批写入放在一个事务里，
    // 中途失败不会留下"只写了一半"的标记。
    let tx = conn.unchecked_transaction()?;
    for id in &ids {
        let out = match find_same_spot(&tx, *id, href, ratio, kind, text)? {
            Some(bid) => {
                tx.execute(
                    "UPDATE bookmarks SET chapter = ?1, text = ?2, note = ?3, color = ?4,
                       created_at = ?5 WHERE id = ?6",
                    params![chapter, text, note, color, now, bid],
                )?;
                bid
            }
            None => {
                tx.execute(
                    "INSERT INTO bookmarks
                       (book_id, locator_json, chapter, text, note, color, kind, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        *id,
                        locator(href, ratio, cfi),
                        chapter,
                        text,
                        note,
                        color,
                        kind,
                        now
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };
        if first.is_none() {
            first = Some(out);
        }
    }
    tx.commit()?;
    Ok(first)
}

/// 一本书的全部书签，新的在前；重复记录上的同一处只留一条。
pub fn list(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Vec<Bookmark>> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat("?")
        .take(ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT id, locator_json, COALESCE(chapter, ''), text, note,
                COALESCE(color, '#ffe08a'), COALESCE(kind, 'bookmark'), COALESCE(created_at, '')
         FROM bookmarks WHERE book_id IN ({placeholders})
         ORDER BY created_at DESC, id DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
        let loc: String = r.get(1)?;
        let (stored_href, ratio) = parse_locator(&loc);
        let (href, char_offset) = split_char_offset(&stored_href);
        let location_type = if char_offset.is_some() {
            "char_offset".into()
        } else {
            default_location_type()
        };
        Ok(Bookmark {
            id: r.get(0)?,
            href: href.to_string(),
            ratio,
            chapter: r.get(2)?,
            text: r.get(3)?,
            note: r.get(4)?,
            color: r.get(5)?,
            kind: r.get(6)?,
            location_type,
            char_offset,
            cfi: locator_cfi(&loc),
            created_at: r.get(7)?,
        })
    })?;
    let mut out: Vec<Bookmark> = Vec::new();
    for row in rows {
        let b = row?;
        let same_spot = out.iter().any(|x| {
            x.href == b.href
                && (x.ratio - b.ratio).abs() < SAME_SPOT
                && x.kind == b.kind
                && (b.kind != "excerpt" || x.text == b.text)
        });
        if same_spot {
            continue;
        }
        out.push(b);
    }
    Ok(out)
}

/// 删一条书签；同一位置在重复记录上的副本一起删。返回删掉的条数。
pub fn delete(conn: &Connection, quick_hash: &str, id: i64) -> rusqlite::Result<usize> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(0);
    }
    // 先把目标标记的位置与内容取出来，再按同一处删所有副本
    let target: Option<(String, String, String)> = conn
        .query_row(
            "SELECT locator_json, COALESCE(kind,'bookmark'), COALESCE(text,'') FROM bookmarks WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((loc, kind, text)) = target else {
        return Ok(0);
    };
    let (href, ratio) = parse_locator(&loc);

    let mut removed = 0;
    // 0.2.2：删同一处的所有副本，用事务保证要么全删要么全不删
    let tx = conn.unchecked_transaction()?;
    for bid in ids {
        if let Some(same) = find_same_spot(&tx, bid, &href, ratio, &kind, Some(&text))? {
            removed += tx.execute("DELETE FROM bookmarks WHERE id = ?1", [same])?;
        }
    }
    tx.commit()?;
    Ok(removed)
}

/// 改备注；只改这本书自己的记录。返回是否改到。
pub fn update_note(
    conn: &Connection,
    quick_hash: &str,
    id: i64,
    note: &str,
) -> rusqlite::Result<bool> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(false);
    }
    // 备注要写到同一本书所有记录上的同一处，不能只改当前那条 id
    let target: Option<(String, String, String)> = conn
        .query_row(
            "SELECT locator_json, COALESCE(kind,'bookmark'), COALESCE(text,'') FROM bookmarks WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((loc, kind, text)) = target else {
        return Ok(false);
    };
    let (href, ratio) = parse_locator(&loc);
    let mut changed = 0;
    let tx = conn.unchecked_transaction()?;
    for bid in ids {
        if let Some(same) = find_same_spot(&tx, bid, &href, ratio, &kind, Some(&text))? {
            changed += tx.execute(
                "UPDATE bookmarks SET note = ?1 WHERE id = ?2",
                params![note, same],
            )?;
        }
    }
    tx.commit()?;
    Ok(changed > 0)
}

/// 导出为 Markdown 文本；`title` 是书名。按章顺序排，章内按位置。
pub fn export_markdown(
    conn: &Connection,
    quick_hash: &str,
    title: &str,
) -> rusqlite::Result<String> {
    let mut items = list(conn, quick_hash)?;
    items.sort_by(|a, b| {
        a.href.cmp(&b.href).then(
            (a.ratio - b.ratio)
                .partial_cmp(&0.0f64)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M");
    let mut out = String::new();
    out.push_str(&format!(
        "# 《{}》笔记与摘录\n\n> 导出于 {}\n\n",
        title, now
    ));
    if items.is_empty() {
        out.push_str("（这本书还没有书签或摘录）\n");
        return Ok(out);
    }
    let mut last_chapter = String::new();
    for it in &items {
        if it.chapter != last_chapter {
            out.push_str(&format!("## {}\n\n", it.chapter));
            last_chapter = it.chapter.clone();
        }
        let tag = if it.kind == "excerpt" {
            "摘录"
        } else {
            "书签"
        };
        if let Some(t) = it.text.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            out.push_str(&format!("- **【{}】** {}\n", tag, t));
        } else {
            out.push_str(&format!(
                "- **【{}】**（第 {}% 处）\n",
                tag,
                (it.ratio * 100.0).round() as i64
            ));
        }
        if let Some(n) = it.note.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            out.push_str(&format!("  - 备注：{}\n", n.replace('\n', " ")));
        }
        out.push_str(&format!(
            "  - 位置：{} @ {:.0}%\n\n",
            it.href,
            it.ratio * 100.0
        ));
    }
    Ok(out)
}

/// 每本书的书签数（同一处只算一条），书架卡片上显示角标用。
pub fn counts(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT b.quick_hash, bm.locator_json FROM bookmarks bm JOIN books b ON b.id = bm.book_id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut seen: std::collections::HashMap<String, Vec<(String, f64)>> = Default::default();
    for row in rows {
        let (hash, loc) = row?;
        let (href, ratio) = parse_locator(&loc);
        let spots = seen.entry(hash).or_default();
        if spots
            .iter()
            .any(|(h, r)| h == &href && (r - ratio).abs() < SAME_SPOT)
        {
            continue;
        }
        spots.push((href, ratio));
    }
    Ok(seen
        .into_iter()
        .map(|(hash, spots)| (hash, spots.len() as i64))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with_book() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title) VALUES ('C:/a.epub', 'aaa', 'epub', 'A')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title) VALUES ('D:/a2.epub', 'aaa', 'epub', 'A 副本')",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn add_then_list_roundtrip() {
        let conn = db_with_book();
        let id = add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            Some("一句话"),
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap()
        .unwrap();
        assert!(id > 0);
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].href, "c1.xhtml");
        assert!((got[0].ratio - 0.3).abs() < 1e-9);
        assert_eq!(got[0].chapter, "第一章");
        assert_eq!(got[0].text.as_deref(), Some("一句话"));
        assert_eq!(got[0].location_type, "cfi");
        assert_eq!(got[0].char_offset, None);
        assert_eq!(got[0].cfi, None);
    }

    /// 0.2.11：书签带 CFI 时原样存回；非法 CFI 不落库，老记录（无字段）读出 None。
    #[test]
    fn cfi_in_locator_roundtrip_and_rejects_invalid() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            Some("epubcfi(/6/4!/4/2/10/2/1:7)"),
        )
        .unwrap()
        .unwrap();
        add(
            &conn,
            "aaa",
            "c2.xhtml",
            0.5,
            "第二章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            Some("epubcfi(/6/4"),
        )
        .unwrap()
        .unwrap();
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got.iter().filter(|b| b.cfi.is_some()).count(), 1);
        let with = got.iter().find(|b| b.href == "c1.xhtml").unwrap();
        assert_eq!(with.cfi.as_deref(), Some("epubcfi(/6/4!/4/2/10/2/1:7)"));
        assert!(got
            .iter()
            .find(|b| b.href == "c2.xhtml")
            .unwrap()
            .cfi
            .is_none());
        // 老记录：locator_json 里没有 cfi 字段
        conn.execute(
            "INSERT INTO bookmarks(book_id, locator_json, text) VALUES (1, '{\"href\":\"c3.xhtml\",\"ratio\":0.1}', '老')",
            [],
        )
        .unwrap();
        assert!(list(&conn, "aaa")
            .unwrap()
            .iter()
            .any(|b| b.text.as_deref() == Some("老") && b.cfi.is_none()));
    }

    #[test]
    fn markdown_char_offset_survives_locator_roundtrip() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "md:0#char_offset=17",
            0.25,
            "第一章",
            Some("需要划线的句子"),
            None,
            "#ffe08a",
            "excerpt",
            None,
        )
        .unwrap();
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got[0].href, "md:0");
        assert_eq!(got[0].location_type, "char_offset");
        assert_eq!(got[0].char_offset, Some(17));
        let raw: String = conn
            .query_row("SELECT locator_json FROM bookmarks LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(raw.contains("md:0#char_offset=17"));
    }

    #[test]
    fn docx_char_offset_uses_same_persistent_locator() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "docx-1#char_offset=28",
            0.4,
            "第一章",
            Some("DOCX 划线"),
            Some("重开仍定位"),
            "#a0e7a0",
            "excerpt",
            None,
        )
        .unwrap();
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got[0].href, "docx-1");
        assert_eq!(got[0].location_type, "char_offset");
        assert_eq!(got[0].char_offset, Some(28));
        let raw: String = conn
            .query_row("SELECT locator_json FROM bookmarks LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(raw.contains("docx-1#char_offset=28"));
    }

    #[test]
    fn duplicate_book_rows_write_both_and_merge_in_list() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM bookmarks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        // 列表里同一处只出现一次
        assert_eq!(list(&conn, "aaa").unwrap().len(), 1);
    }

    #[test]
    fn adding_same_place_updates_instead_of_piling_up() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3005,
            "第一章",
            None,
            Some("备注"),
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].note.as_deref(), Some("备注"));
    }

    #[test]
    fn nearby_places_stay_separate() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.30,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.60,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        assert_eq!(list(&conn, "aaa").unwrap().len(), 2);
    }

    #[test]
    fn delete_removes_both_rows_and_ignores_other_book() {
        let conn = db_with_book();
        let id = add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap()
        .unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title) VALUES ('E:/c.epub', 'bbb', 'epub', 'C')",
            [],
        )
        .unwrap();
        assert_eq!(delete(&conn, "bbb", id).unwrap(), 0);
        assert_eq!(delete(&conn, "aaa", id).unwrap(), 2);
        assert!(list(&conn, "aaa").unwrap().is_empty());
    }

    #[test]
    fn counts_group_by_book() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        let c = counts(&conn).unwrap();
        assert_eq!(c.len(), 1);
        // 两条重复记录上的同一处书签只算一条
        assert_eq!(c[0].1, 1);
    }

    #[test]
    fn unknown_book_returns_none() {
        let conn = db_with_book();
        assert_eq!(
            add(&conn, "zzz", "c1", 0.1, "章", None, None, "#ffe08a", "bookmark", None).unwrap(),
            None
        );
    }

    #[test]
    fn different_excerpts_at_nearby_spots_stay_separate() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.30,
            "第一章",
            Some("第一句"),
            None,
            "#ffe08a",
            "excerpt",
            None,
        )
        .unwrap();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3005,
            "第一章",
            Some("第二句"),
            None,
            "#ffe08a",
            "excerpt",
            None,
        )
        .unwrap();
        // 普通书签仍按位置去重
        add(
            &conn,
            "aaa",
            "c2.xhtml",
            0.5,
            "第二章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        add(
            &conn,
            "aaa",
            "c2.xhtml",
            0.5005,
            "第二章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got.iter().filter(|b| b.kind == "excerpt").count(), 2);
    }

    #[test]
    fn update_note_edits_only_this_book() {
        let conn = db_with_book();
        let id = add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap()
        .unwrap();
        assert!(update_note(&conn, "aaa", id, "想法").unwrap());
        assert_eq!(list(&conn, "aaa").unwrap()[0].note.as_deref(), Some("想法"));
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title) VALUES ('E:/c.epub', 'bbb', 'epub', 'C')",
            [],
        )
        .unwrap();
        assert!(!update_note(&conn, "bbb", id, "不该改").unwrap());
        assert_eq!(list(&conn, "aaa").unwrap()[0].note.as_deref(), Some("想法"));
    }

    #[test]
    fn export_markdown_groups_chapters_and_includes_notes() {
        let conn = db_with_book();
        add(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一章",
            Some("一句话"),
            Some("批注"),
            "#ffe08a",
            "excerpt",
            None,
        )
        .unwrap();
        add(
            &conn,
            "aaa",
            "c2.xhtml",
            0.6,
            "第二章",
            None,
            None,
            "#ffe08a",
            "bookmark",
            None,
        )
        .unwrap();
        let md = export_markdown(&conn, "aaa", "测试书").unwrap();
        assert!(md.contains("# 《测试书》笔记与摘录"));
        assert!(md.contains("## 第一章"));
        assert!(md.contains("## 第二章"));
        assert!(md.contains("【摘录】"));
        assert!(md.contains("备注：批注"));
        assert!(md.contains("【书签】"));
    }

    #[test]
    fn export_empty_book_says_so() {
        let conn = db_with_book();
        let md = export_markdown(&conn, "aaa", "空书").unwrap();
        assert!(md.contains("还没有书签或摘录"));
    }
}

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
    pub created_at: String,
}

#[derive(Serialize, Deserialize)]
struct Locator {
    href: String,
    #[serde(default)]
    ratio: f64,
}

fn locator(href: &str, ratio: f64) -> String {
    serde_json::to_string(&Locator {
        href: href.to_string(),
        ratio: ratio.clamp(0.0, 1.0),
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

fn ids_of(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM books WHERE quick_hash = ?1")?;
    let rows = stmt.query_map([quick_hash], |r| r.get(0))?;
    rows.collect()
}

/// 找这本书同一位置已有的书签 id。
fn find_same_spot(
    conn: &Connection,
    book_id: i64,
    href: &str,
    ratio: f64,
) -> rusqlite::Result<Option<i64>> {
    let mut stmt = conn.prepare("SELECT id, locator_json FROM bookmarks WHERE book_id = ?1")?;
    let rows = stmt.query_map([book_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, loc) = row?;
        let (h, r) = parse_locator(&loc);
        if h == href && (r - ratio).abs() < SAME_SPOT {
            return Ok(Some(id));
        }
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
) -> rusqlite::Result<Option<i64>> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(None);
    }
    let ratio = ratio.clamp(0.0, 1.0);
    let now = chrono::Local::now().to_rfc3339();
    let mut first: Option<i64> = None;

    for id in &ids {
        let out = match find_same_spot(conn, *id, href, ratio)? {
            Some(bid) => {
                conn.execute(
                    "UPDATE bookmarks SET chapter = ?1, text = ?2, note = ?3, color = ?4,
                       created_at = ?5 WHERE id = ?6",
                    params![chapter, text, note, color, now, bid],
                )?;
                bid
            }
            None => {
                conn.execute(
                    "INSERT INTO bookmarks
                       (book_id, locator_json, chapter, text, note, color, kind, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        *id,
                        locator(href, ratio),
                        chapter,
                        text,
                        note,
                        color,
                        kind,
                        now
                    ],
                )?;
                conn.last_insert_rowid()
            }
        };
        if first.is_none() {
            first = Some(out);
        }
    }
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
        let (href, ratio) = parse_locator(&loc);
        Ok(Bookmark {
            id: r.get(0)?,
            href,
            ratio,
            chapter: r.get(2)?,
            text: r.get(3)?,
            note: r.get(4)?,
            color: r.get(5)?,
            kind: r.get(6)?,
            created_at: r.get(7)?,
        })
    })?;
    let mut out: Vec<Bookmark> = Vec::new();
    for row in rows {
        let b = row?;
        if out
            .iter()
            .any(|x| x.href == b.href && (x.ratio - b.ratio).abs() < SAME_SPOT)
        {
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
    // 先把目标书签的位置取出来，再按位置删所有副本
    let loc: Option<String> = conn
        .query_row("SELECT locator_json FROM bookmarks WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(loc) = loc else {
        return Ok(0);
    };
    let (href, ratio) = parse_locator(&loc);

    let mut removed = 0;
    for bid in ids {
        if let Some(same) = find_same_spot(conn, bid, &href, ratio)? {
            removed += conn.execute("DELETE FROM bookmarks WHERE id = ?1", [same])?;
        }
    }
    Ok(removed)
}

/// 每本书的书签数（同一处只算一条），书架卡片上显示角标用。
pub fn counts(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT b.quick_hash, bm.locator_json FROM bookmarks bm JOIN books b ON b.id = bm.book_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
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
            &conn, "aaa", "c1.xhtml", 0.3, "第一章", Some("一句话"), None, "#ffe08a", "bookmark",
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
    }

    #[test]
    fn duplicate_book_rows_write_both_and_merge_in_list() {
        let conn = db_with_book();
        add(&conn, "aaa", "c1.xhtml", 0.3, "第一章", None, None, "#ffe08a", "bookmark").unwrap();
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
        add(&conn, "aaa", "c1.xhtml", 0.3, "第一章", None, None, "#ffe08a", "bookmark").unwrap();
        add(
            &conn, "aaa", "c1.xhtml", 0.3005, "第一章", None, Some("备注"), "#ffe08a", "bookmark",
        )
        .unwrap();
        let got = list(&conn, "aaa").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].note.as_deref(), Some("备注"));
    }

    #[test]
    fn nearby_places_stay_separate() {
        let conn = db_with_book();
        add(&conn, "aaa", "c1.xhtml", 0.30, "第一章", None, None, "#ffe08a", "bookmark").unwrap();
        add(&conn, "aaa", "c1.xhtml", 0.60, "第一章", None, None, "#ffe08a", "bookmark").unwrap();
        assert_eq!(list(&conn, "aaa").unwrap().len(), 2);
    }

    #[test]
    fn delete_removes_both_rows_and_ignores_other_book() {
        let conn = db_with_book();
        let id = add(
            &conn, "aaa", "c1.xhtml", 0.3, "第一章", None, None, "#ffe08a", "bookmark",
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
        add(&conn, "aaa", "c1.xhtml", 0.3, "第一章", None, None, "#ffe08a", "bookmark").unwrap();
        let c = counts(&conn).unwrap();
        assert_eq!(c.len(), 1);
        // 两条重复记录上的同一处书签只算一条
        assert_eq!(c[0].1, 1);
    }

    #[test]
    fn unknown_book_returns_none() {
        let conn = db_with_book();
        assert_eq!(
            add(&conn, "zzz", "c1", 0.1, "章", None, None, "#ffe08a", "bookmark").unwrap(),
            None
        );
    }
}

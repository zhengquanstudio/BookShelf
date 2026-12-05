//! R4-08：批量清洗入口——ISBN 归一 + 空字段从文件名补齐。
//!
//! 只补空字段，不覆盖已有元数据；默认干跑。

use crate::isbn;
use crate::naming;
use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanReport {
    pub applied: bool,
    pub isbn_checked: i64,
    pub isbn_fixed: i64,
    pub isbn_invalid: i64,
    pub filename_checked: i64,
    pub title_filled: i64,
    pub author_filled: i64,
    pub volume_filled: i64,
}

fn blank(v: Option<&str>) -> bool {
    v.map(|s| s.trim().is_empty()).unwrap_or(true)
}

pub fn clean_library(conn: &mut Connection, apply: bool) -> Result<CleanReport> {
    let tx = conn.transaction()?;
    let mut rep = CleanReport {
        applied: apply,
        ..Default::default()
    };

    // ---- ISBN ----
    let rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, isbn FROM books
             WHERE isbn IS NOT NULL AND TRIM(isbn) <> '' AND COALESCE(status,'') <> 'trash'",
        )?;
        let it = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        it.collect::<std::result::Result<Vec<_>, _>>()?
    };
    rep.isbn_checked = rows.len() as i64;
    for (id, raw) in &rows {
        match isbn::normalize_isbn(raw) {
            Some(norm) => {
                if norm != raw.trim() {
                    rep.isbn_fixed += 1;
                    if apply {
                        tx.execute(
                            "UPDATE books SET isbn = ?2, updated_at = datetime('now','localtime') WHERE id = ?1",
                            rusqlite::params![id, norm],
                        )?;
                    }
                }
            }
            None => rep.isbn_invalid += 1,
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

        let bad: String = conn
            .query_row(
                "SELECT isbn FROM books WHERE file_path = 'F:\\books\\bad.epub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bad, "9780306406158", "非法 ISBN 不猜、不清空");
    }
}

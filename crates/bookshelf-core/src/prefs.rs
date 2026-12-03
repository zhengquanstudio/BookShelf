//! R7 B3-04 每本书独立阅读设置。
//!
//! 全局设置存在前端 localStorage（`bookshelf.reader.settings`），这本书单独调过的项
//! 存在 `book_prefs`：一行一本书，`prefs_json` 就是完整的 `rset` 对象。打开书时
//! 先取全局，再用这里的值整份覆盖；「恢复全局」就是删掉这行。
//!
//! 只存前端给的 JSON 字符串，不做结构校验——字段以后还要加，后端不该卡住。

use rusqlite::{params, Connection, OptionalExtension};

/// 取一本书的独立设置；没设过返回 `None`。
pub fn get(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT prefs_json FROM book_prefs WHERE quick_hash = ?1",
        [quick_hash],
        |r| r.get::<_, String>(0),
    )
    .optional()
}

/// 写入（覆盖）一本书的独立设置。
pub fn set(conn: &Connection, quick_hash: &str, prefs_json: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO book_prefs (quick_hash, prefs_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(quick_hash) DO UPDATE SET prefs_json = excluded.prefs_json,
                                               updated_at = excluded.updated_at",
        params![quick_hash, prefs_json, chrono::Local::now().to_rfc3339()],
    )
}

/// 删掉一本书的独立设置（恢复全局）。返回删掉的条数。
pub fn clear(conn: &Connection, quick_hash: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM book_prefs WHERE quick_hash = ?1", [quick_hash])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn
    }

    #[test]
    fn set_get_roundtrip_and_overwrite() {
        let conn = db();
        assert!(get(&conn, "aaa").unwrap().is_none());
        set(&conn, "aaa", r#"{"fs":20}"#).unwrap();
        assert_eq!(get(&conn, "aaa").unwrap().as_deref(), Some(r#"{"fs":20}"#));
        set(&conn, "aaa", r#"{"fs":22,"paper":"night"}"#).unwrap();
        let got = get(&conn, "aaa").unwrap().unwrap();
        assert!(got.contains("22"));
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_prefs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "同一本书只留一行");
    }

    #[test]
    fn clear_only_touches_target_book() {
        let conn = db();
        set(&conn, "aaa", r#"{"fs":20}"#).unwrap();
        set(&conn, "bbb", r#"{"fs":18}"#).unwrap();
        assert_eq!(clear(&conn, "aaa").unwrap(), 1);
        assert!(get(&conn, "aaa").unwrap().is_none());
        assert!(get(&conn, "bbb").unwrap().is_some());
        assert_eq!(clear(&conn, "zzz").unwrap(), 0);
    }

    #[test]
    fn migrate_creates_book_prefs_on_legacy_db() {
        let conn = Connection::open_in_memory().unwrap();
        // 模拟老库：只有 app_settings，没有 book_prefs
        conn.execute_batch("CREATE TABLE app_settings (k TEXT PRIMARY KEY, v TEXT NOT NULL);")
            .unwrap();
        crate::db::migrate(&conn).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='book_prefs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}

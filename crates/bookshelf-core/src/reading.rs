//! R5-05 阅读进度与阅读状态。
//!
//! 位置不再落在 `rust-positions.json`，改存库里的 `reading_state`：
//! - `locator_json` 存 `{"href":"...","ratio":0.42}`，和前端恢复位置的口径一致；
//! - `percent` 存整本进度 0–1；
//! - `last_read_at` / `total_seconds` 记录最近阅读时间与累计阅读秒数。
//!
//! 同时把 `books.read_state` 自动推进：读到 99% 以上记 `finished`，其余读过就记 `reading`。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// 一本书的阅读状态快照。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReadingState {
    /// 位置 JSON，前端直接解析成 `{href, ratio}`
    pub locator: Option<String>,
    /// 整本进度 0.0–1.0
    pub percent: f64,
    /// 最近阅读时间（Unix 秒），0 表示没读过
    pub last_read: i64,
    /// 累计阅读秒数
    pub total_seconds: i64,
}

/// 读完的判定线。留 1% 余量，免得末页比例算不准永远到不了 100%。
pub const FINISHED_AT: f64 = 0.99;

/// 同一个 quick_hash 可能在库里有多条记录（重复文件），进度要一起写，否则两边显示会打架。
fn ids_of(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM books WHERE quick_hash = ?1")?;
    let rows = stmt.query_map([quick_hash], |r| r.get(0))?;
    rows.collect()
}

/// 读一本书的阅读状态；没记录返回 `None`。
pub fn load(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Option<ReadingState>> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(None);
    }
    // 重复记录取最近读的那条
    let placeholders = std::iter::repeat("?")
        .take(ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT locator_json, COALESCE(percent, 0), COALESCE(last_read_at, ''), COALESCE(total_seconds, 0)
         FROM reading_state WHERE book_id IN ({placeholders})
         ORDER BY COALESCE(last_read_at, '') DESC LIMIT 1"
    );
    let row = conn
        .query_row(&sql, rusqlite::params_from_iter(ids.iter()), |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .optional()?;
    Ok(row.map(|(locator, percent, at, secs)| ReadingState {
        locator,
        percent: percent.clamp(0.0, 1.0),
        last_read: crate::db::ts_seconds(&at),
        total_seconds: secs,
    }))
}

/// 存一次阅读位置。`seconds_delta` 是这次上报新增的阅读秒数（前端会话累计）。
/// 返回书籍的新 `read_state`，库打不开时返回 `None`。
pub fn save(
    conn: &mut Connection,
    quick_hash: &str,
    locator: &str,
    percent: f64,
    seconds_delta: i64,
) -> rusqlite::Result<Option<String>> {
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(None);
    }
    let percent = percent.clamp(0.0, 1.0);
    let now = chrono::Local::now().to_rfc3339();
    let delta = seconds_delta.clamp(0, 86_400);
    for id in &ids {
        conn.execute(
            "INSERT INTO reading_state (book_id, locator_json, percent, last_read_at, total_seconds)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(book_id) DO UPDATE SET
               locator_json = excluded.locator_json,
               percent      = MAX(COALESCE(reading_state.percent, 0), excluded.percent),
               last_read_at = excluded.last_read_at,
               total_seconds = COALESCE(reading_state.total_seconds, 0) + ?5",
            params![id, locator, percent, now, delta],
        )?;
    }

    // 状态只前进不后退：已读完的不因为回头看第 1 章掉回「在读」
    let mut next = "reading";
    for id in &ids {
        let old: String = conn.query_row(
            "SELECT COALESCE(read_state, 'unread') FROM books WHERE id = ?1",
            [id],
            |r| r.get(0),
        )?;
        let n = if percent >= FINISHED_AT || old == "finished" {
            "finished"
        } else {
            "reading"
        };
        if n != old {
            conn.execute(
                "UPDATE books SET read_state = ?1, updated_at = ?2 WHERE id = ?3",
                params![n, now, id],
            )?;
        }
        next = n;
    }
    Ok(Some(next.to_string()))
}

/// 把所有阅读位置按 key 铺平，供桌面端启动时灌进内存缓存。
pub fn all_positions(conn: &Connection) -> rusqlite::Result<Vec<(String, ReadingState)>> {
    let mut stmt = conn.prepare(
        "SELECT b.quick_hash, rs.locator_json, COALESCE(rs.percent, 0),
                COALESCE(rs.last_read_at, ''), COALESCE(rs.total_seconds, 0)
         FROM reading_state rs JOIN books b ON b.id = rs.book_id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            ReadingState {
                locator: r.get(1)?,
                percent: r.get::<_, f64>(2)?.clamp(0.0, 1.0),
                last_read: crate::db::ts_seconds(&r.get::<_, String>(3)?),
                total_seconds: r.get(4)?,
            },
        ))
    })?;
    rows.collect()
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
        conn
    }

    #[test]
    fn save_creates_state_and_marks_reading() {
        let mut conn = db_with_book();
        let state = save(
            &mut conn,
            "aaa",
            r#"{"href":"c1.xhtml","ratio":0.3}"#,
            0.3,
            60,
        )
        .unwrap()
        .unwrap();
        assert_eq!(state, "reading");
        let got = load(&conn, "aaa").unwrap().unwrap();
        assert_eq!(got.percent, 0.3);
        assert_eq!(got.total_seconds, 60);
        assert!(got.locator.unwrap().contains("c1.xhtml"));
    }

    #[test]
    fn saving_twice_accumulates_time_and_overwrites_locator() {
        let mut conn = db_with_book();
        save(&mut conn, "aaa", "L1", 0.2, 30).unwrap();
        save(&mut conn, "aaa", "L2", 0.5, 45).unwrap();
        let got = load(&conn, "aaa").unwrap().unwrap();
        assert_eq!(got.total_seconds, 75);
        assert_eq!(got.locator.as_deref(), Some("L2"));
    }

    #[test]
    fn near_end_marks_finished_and_never_regresses() {
        let mut conn = db_with_book();
        assert_eq!(
            save(&mut conn, "aaa", "L", 0.995, 0).unwrap().unwrap(),
            "finished"
        );
        assert_eq!(
            save(&mut conn, "aaa", "L", 0.1, 0).unwrap().unwrap(),
            "finished"
        );
        let st: String = conn
            .query_row(
                "SELECT read_state FROM books WHERE quick_hash='aaa'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(st, "finished");
    }

    #[test]
    fn clamp_and_unknown_book() {
        let mut conn = db_with_book();
        assert_eq!(save(&mut conn, "nope", "L", 0.5, 1).unwrap(), None);
        let got = load(&conn, "nope").unwrap();
        assert!(got.is_none());
        save(&mut conn, "aaa", "L", 2.0, 0).unwrap();
        assert_eq!(load(&conn, "aaa").unwrap().unwrap().percent, 1.0);
    }

    #[test]
    fn percent_keeps_the_furthest_point() {
        let mut conn = db_with_book();
        save(&mut conn, "aaa", "L1", 0.6, 0).unwrap();
        save(&mut conn, "aaa", "L2", 0.2, 0).unwrap();
        let got = load(&conn, "aaa").unwrap().unwrap();
        assert_eq!(got.percent, 0.6);
        // 位置仍然跟着最新读的那次走
        assert_eq!(got.locator.as_deref(), Some("L2"));
    }

    #[test]
    fn all_positions_returns_keyed_rows() {
        let mut conn = db_with_book();
        save(&mut conn, "aaa", "L", 0.4, 0).unwrap();
        let rows = all_positions(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "aaa");
    }
}

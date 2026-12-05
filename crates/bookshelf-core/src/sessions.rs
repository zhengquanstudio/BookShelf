//! R7 B3-01 阅读场次（`reading_sessions`）。
//!
//! 一条记录 = 一段连续阅读：`started_at` / `ended_at` 是本地时间戳（Unix 秒），
//! `seconds` 是这段里真正算阅读的秒数，`pages` 是翻页数，`auto=1` 表示这段基本是自动翻页
//! （期间没有人工操作），统计时可以单独看或排除。
//!
//! 口径（由前端采集、这里只负责落库与拆分）：
//! - 5 分钟没有人工操作即认为这一段阅读结束（空闲截断）；
//! - 离开阅读器时，最后一段最多补到「最后操作 + 2 分钟」；
//! - 一段跨过本地 0 点则在 0 点切开，秒数按时间占比分摊，保证「今日/本周」不串日。

use chrono::{Datelike, Local, TimeZone, Timelike};
use rusqlite::{params, Connection};

/// 空闲多久算这一段结束（秒）。
pub const IDLE_LIMIT_SECS: i64 = 300;
/// 离开阅读器时，最后一段最多补多久（秒）。
pub const LEAVE_GRACE_SECS: i64 = 120;
/// 单段上限，防止时钟错乱写出离谱数据（秒）。
const MAX_SESSION_SECS: i64 = 6 * 3600;

/// 当天 0 点（本地时区）对应的 Unix 秒。
fn midnight_of(ts: i64) -> i64 {
    let dt = Local
        .timestamp_opt(ts, 0)
        .earliest()
        .or_else(|| Local.timestamp_opt(ts, 0).latest())
        .unwrap_or_else(|| Local.timestamp_opt(ts, 0).unwrap());
    let date = dt.date_naive();
    Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .or_else(|| {
            Local
                .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
                .latest()
        })
        .map(|d| d.timestamp())
        .unwrap_or(ts - (dt.num_seconds_from_midnight() as i64))
}

/// 下一个本地 0 点。
fn next_midnight(ts: i64) -> i64 {
    let dt = Local
        .timestamp_opt(ts, 0)
        .earliest()
        .or_else(|| Local.timestamp_opt(ts, 0).latest())
        .unwrap_or_else(|| Local.timestamp_opt(ts, 0).unwrap());
    let next = dt.date_naive().succ_opt().unwrap_or(dt.date_naive());
    Local
        .from_local_datetime(&next.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .or_else(|| {
            Local
                .from_local_datetime(&next.and_hms_opt(0, 0, 0).unwrap())
                .latest()
        })
        .map(|d| d.timestamp())
        .unwrap_or(ts + 86_400)
}

/// 把 `[start, end)` 按本地 0 点切成若干段，`seconds` 按时间占比分摊。
/// 秒数取整后余数补给最后一段，保证各段之和等于入参（不会凭空多几秒）。
pub fn split_at_midnight(start: i64, end: i64, seconds: i64) -> Vec<(i64, i64, i64)> {
    if end <= start || seconds <= 0 {
        return Vec::new();
    }
    let seconds = seconds.clamp(0, (end - start).min(MAX_SESSION_SECS));
    let total = end - start;
    let mut out = Vec::new();
    let mut cursor = start;
    let mut left = seconds;
    while cursor < end {
        let boundary = midnight_of(cursor).max(cursor);
        let cut = if boundary > cursor {
            boundary.min(end)
        } else {
            next_midnight(cursor).min(end)
        };
        let span = cut - cursor;
        let is_last = cut >= end;
        let seg_secs = if is_last {
            left
        } else {
            (seconds as f64 * span as f64 / total as f64).round() as i64
        };
        let seg_secs = seg_secs.clamp(0, left);
        out.push((cursor, cut, seg_secs));
        left -= seg_secs;
        cursor = cut;
        if out.len() > 8 {
            break;
        }
    }
    if left > 0 {
        if let Some(last) = out.last_mut() {
            last.2 += left;
        }
    }
    out
}

/// 本地日期字符串（`YYYY-MM-DD`），只用于测试与后续统计查询。
pub fn day_of(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .earliest()
        .map(|d| format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
        .unwrap_or_default()
}

fn ids_of(conn: &Connection, quick_hash: &str) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM books WHERE quick_hash = ?1")?;
    let rows = stmt.query_map([quick_hash], |r| r.get(0))?;
    rows.collect()
}

/// 写一段阅读。跨午夜会自动拆成多条，返回写入的条数。
/// 重复文件（同一 quick_hash 多行）一起记，跟阅读进度保持同一口径。
pub fn add(
    conn: &mut Connection,
    quick_hash: &str,
    start: i64,
    end: i64,
    seconds: i64,
    pages: i64,
    auto: bool,
) -> rusqlite::Result<usize> {
    let segs = split_at_midnight(start, end, seconds);
    if segs.is_empty() {
        return Ok(0);
    }
    let ids = ids_of(conn, quick_hash)?;
    if ids.is_empty() {
        return Ok(0);
    }
    let pages = pages.max(0);
    let mut written = 0;
    for id in &ids {
        for (i, (s, e, secs)) in segs.iter().enumerate() {
            // 翻页数只记在第一段，避免跨午夜时凭空翻倍
            let pg = if i == 0 { pages } else { 0 };
            conn.execute(
                "INSERT INTO reading_sessions (book_id, started_at, ended_at, seconds, pages, auto)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, ts_text(*s), ts_text(*e), secs, pg, auto as i64],
            )?;
            written += 1;
        }
    }
    Ok(written)
}

fn ts_text(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .earliest()
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| ts.to_string())
}

/// 某天的阅读秒数（本地日期 `YYYY-MM-DD`）。统计页与测试共用。
pub fn day_seconds(conn: &Connection, day: &str, include_auto: bool) -> rusqlite::Result<i64> {
    let sql = if include_auto {
        "SELECT COALESCE(SUM(seconds), 0) FROM reading_sessions WHERE substr(started_at, 1, 10) = ?1"
    } else {
        "SELECT COALESCE(SUM(seconds), 0) FROM reading_sessions WHERE substr(started_at, 1, 10) = ?1 AND COALESCE(auto, 0) = 0"
    };
    conn.query_row(sql, [day], |r| r.get(0))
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

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .earliest()
            .or_else(|| Local.with_ymd_and_hms(y, mo, d, h, mi, 0).latest())
            .unwrap()
            .timestamp()
    }

    #[test]
    fn single_day_session_writes_one_row() {
        let mut conn = db_with_book();
        let start = at(2026, 12, 3, 20, 0);
        let n = add(&mut conn, "aaa", start, start + 1800, 1800, 12, false).unwrap();
        assert_eq!(n, 1);
        let (secs, pages, auto): (i64, i64, i64) = conn
            .query_row(
                "SELECT seconds, pages, auto FROM reading_sessions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((secs, pages, auto), (1800, 12, 0));
    }

    #[test]
    fn session_across_midnight_splits_into_two_days() {
        let mut conn = db_with_book();
        let start = at(2026, 12, 3, 23, 40);
        let end = at(2026, 12, 4, 0, 20);
        let n = add(&mut conn, "aaa", start, end, 2400, 9, false).unwrap();
        assert_eq!(n, 2, "跨午夜要拆两条");
        let d3 = day_seconds(&conn, "2026-12-03", true).unwrap();
        let d4 = day_seconds(&conn, "2026-12-04", true).unwrap();
        assert_eq!(d3 + d4, 2400, "总秒数不丢");
        assert!(d3 > 0 && d4 > 0, "两天都要有量");
        assert_eq!(d3, 1200, "23:40→24:00 正好一半");
        let pages: i64 = conn
            .query_row(
                "SELECT COALESCE(SUM(pages), 0) FROM reading_sessions",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pages, 9, "翻页数不能因为拆分翻倍");
    }

    #[test]
    fn auto_flag_is_stored_and_filterable() {
        let mut conn = db_with_book();
        let start = at(2026, 12, 3, 21, 0);
        add(&mut conn, "aaa", start, start + 600, 600, 3, true).unwrap();
        add(&mut conn, "aaa", start + 3600, start + 3900, 300, 2, false).unwrap();
        assert_eq!(day_seconds(&conn, "2026-12-03", true).unwrap(), 900);
        assert_eq!(day_seconds(&conn, "2026-12-03", false).unwrap(), 300);
    }

    #[test]
    fn zero_or_backwards_span_writes_nothing() {
        let mut conn = db_with_book();
        let start = at(2026, 12, 3, 21, 0);
        assert_eq!(
            add(&mut conn, "aaa", start, start, 100, 1, false).unwrap(),
            0
        );
        assert_eq!(
            add(&mut conn, "aaa", start + 10, start, 100, 1, false).unwrap(),
            0
        );
        assert_eq!(
            add(&mut conn, "aaa", start, start + 60, 0, 0, false).unwrap(),
            0
        );
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM reading_sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn unknown_book_is_a_noop() {
        let mut conn = db_with_book();
        let start = at(2026, 12, 3, 21, 0);
        assert_eq!(
            add(&mut conn, "nope", start, start + 60, 60, 1, false).unwrap(),
            0
        );
    }

    #[test]
    fn split_math_keeps_total_and_clamps() {
        let start = at(2026, 12, 3, 23, 50);
        let segs = split_at_midnight(start, start + 600, 605);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].2, 600, "秒数不超过墙钟跨度");
        let long = split_at_midnight(start, start + 100_000, 999);
        assert_eq!(long.len(), 3, "跨两个午夜拆三段");
        let sum: i64 = long.iter().map(|s| s.2).sum();
        assert_eq!(sum, 999, "拆分不丢秒");
        assert_eq!(
            split_at_midnight(start, start + 7200, 999_999)
                .iter()
                .map(|s| s.2)
                .sum::<i64>(),
            7200,
            "秒数不超过墙钟跨度"
        );
    }
}

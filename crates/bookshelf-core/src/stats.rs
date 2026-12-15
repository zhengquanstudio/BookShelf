//! R7 B3-02 统计汇总。
//!
//! 口径：
//! - 「今日 / 本周 / 近 6 月」全部按 `reading_sessions.started_at` 的本地日期聚合；
//! - 一周从周一开始，未来几天填 0（不画假柱子，前端据此显示占位）；
//! - 连续天数：从今天往前数连续有阅读记录的天数；今天还没读就从昨天开始数（不算断）；
//! - 里程碑只做「累计时长 / 连续天数 / 读完本数」三类，阈值写死在 `MILESTONES`。

use chrono::{Datelike, Local, NaiveDate};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DayStat {
    pub day: String,
    pub seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MonthStat {
    /// `YYYY-MM`
    pub month: String,
    pub seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Milestone {
    pub id: String,
    pub label: String,
    /// 达成阈值（秒 / 天 / 本）
    pub target: i64,
    pub current: i64,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FormatStat {
    pub format: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StatsOverview {
    pub today: i64,
    pub today_auto: i64,
    pub today_pages: i64,
    pub goal_seconds: i64,
    /// 近 7 天（周一起），最后一位可能在未来，值为 0
    pub week: Vec<DayStat>,
    /// 近 6 个自然月，最后一位是本月
    pub months: Vec<MonthStat>,
    pub streak: i64,
    pub total_seconds: i64,
    pub total_days: i64,
    pub total_sessions: i64,
    pub total_pages: i64,
    pub books_finished: i64,
    pub best_day: DayStat,
    pub milestones: Vec<Milestone>,
    /// 藏书指标与上面的阅读行为指标分开，避免把“翻页数”混成“藏书页数”。
    pub library_books: i64,
    pub library_pages: i64,
    pub books_with_pages: i64,
    pub notes_total: i64,
    pub notes_with_note: i64,
    /// 已由完整内容哈希确认的精确重复组；缺失哈希不猜。
    pub duplicate_groups: i64,
    pub formats: Vec<FormatStat>,
}

/// 里程碑阈值：(id, 标签, 目标, 单位)。
const MILESTONES: &[(&str, &str, i64, &str)] = &[
    ("time-1h", "读满 1 小时", 3600, "sec"),
    ("time-10h", "读满 10 小时", 36000, "sec"),
    ("time-50h", "读满 50 小时", 180000, "sec"),
    ("time-100h", "读满 100 小时", 360000, "sec"),
    ("streak-3", "连续 3 天", 3, "day"),
    ("streak-7", "连续 7 天", 7, "day"),
    ("streak-30", "连续 30 天", 30, "day"),
    ("books-1", "读完第 1 本", 1, "book"),
    ("books-10", "读完 10 本", 10, "book"),
    ("books-50", "读完 50 本", 50, "book"),
];

fn day_key(d: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

/// 单日秒数（含自动翻页那段，统计口径统一按「在看就算」）。
fn seconds_of_day(conn: &Connection, day: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(seconds), 0) FROM reading_sessions
          WHERE substr(started_at, 1, 10) = ?1",
        [day],
        |r| r.get(0),
    )
}

/// 按 `YYYY-MM` 取整月秒数。
fn seconds_of_month(conn: &Connection, month: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(seconds), 0) FROM reading_sessions
          WHERE substr(started_at, 1, 7) = ?1",
        [month],
        |r| r.get(0),
    )
}

/// 生成统计总览。`today` 由调用方传入，方便测试固定日期。
/// `root` 限定当前书库：藏书 / 页数 / 笔记 / 格式 / 重复组 / 已读完都按 root 前缀过滤，
/// 与 `query_books` 同一口径；`root` 为空读全库。阅读时长类指标保持跨库累计。
pub fn overview(
    conn: &Connection,
    root: Option<&str>,
    today: NaiveDate,
    goal_minutes: i64,
) -> rusqlite::Result<StatsOverview> {
    let prefix = crate::db::norm_prefix(root.unwrap_or(""));
    let goal_seconds = goal_minutes.clamp(1, 24 * 60) * 60;
    let today_key = day_key(today);

    let today_secs: i64 = seconds_of_day(conn, &today_key)?;
    let (today_auto, today_pages): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN COALESCE(auto,0)=1 THEN seconds ELSE 0 END), 0),
                COALESCE(SUM(pages), 0)
           FROM reading_sessions WHERE substr(started_at, 1, 10) = ?1",
        [&today_key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    // 本周：周一起 7 天
    let monday = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
    let mut week = Vec::with_capacity(7);
    for i in 0..7 {
        let d = monday + chrono::Duration::days(i);
        let seconds = if d > today {
            0
        } else {
            seconds_of_day(conn, &day_key(d))?
        };
        week.push(DayStat {
            day: day_key(d),
            seconds,
        });
    }

    // 近 6 个月：本月往前数 5 个
    let mut months = Vec::with_capacity(6);
    let (mut y, mut m) = (today.year(), today.month() as i32);
    let mut keys = Vec::new();
    for _ in 0..6 {
        keys.push(format!("{y:04}-{m:02}"));
        m -= 1;
        if m == 0 {
            m = 12;
            y -= 1;
        }
    }
    keys.reverse();
    for key in keys {
        months.push(MonthStat {
            month: key.clone(),
            seconds: seconds_of_month(conn, &key)?,
        });
    }

    // 连续天数
    let mut streak = 0i64;
    let mut cursor = if today_secs > 0 {
        today
    } else {
        today - chrono::Duration::days(1)
    };
    loop {
        let s = seconds_of_day(conn, &day_key(cursor))?;
        if s <= 0 {
            break;
        }
        streak += 1;
        if streak > 4000 {
            break;
        }
        cursor -= chrono::Duration::days(1);
    }

    let (total_seconds, total_sessions, total_pages): (i64, i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(seconds),0), COUNT(*), COALESCE(SUM(pages),0) FROM reading_sessions",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let total_days: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT substr(started_at, 1, 10)) FROM reading_sessions",
        [],
        |r| r.get(0),
    )?;
    let best: Option<(String, i64)> = conn
        .query_row(
            "SELECT COALESCE(substr(started_at,1,10), ''), COALESCE(SUM(seconds),0)
               FROM reading_sessions GROUP BY substr(started_at,1,10)
               ORDER BY SUM(seconds) DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (best_day, best_seconds) = best.unwrap_or_default();
    let books_finished: i64 = conn.query_row(
        "SELECT COUNT(*) FROM books WHERE COALESCE(read_state,'') = 'finished'
           AND COALESCE(status,'') NOT IN ('trash','archived')
           AND (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\')",
        [&prefix],
        |r| r.get(0),
    )?;
    let (library_books, library_pages, books_with_pages): (i64, i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN page_count > 0 THEN page_count ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN page_count > 0 THEN 1 ELSE 0 END), 0)
           FROM books
          WHERE COALESCE(status,'') NOT IN ('trash','archived')
            AND (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\')",
        [&prefix],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let (notes_total, notes_with_note): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN TRIM(COALESCE(bm.note,'')) <> '' THEN 1 ELSE 0 END), 0)
           FROM bookmarks bm JOIN books b ON b.id = bm.book_id
          WHERE COALESCE(b.status,'') NOT IN ('trash','archived')
            AND (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\')",
        [&prefix],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let duplicate_groups: i64 = conn.query_row(
        "SELECT COUNT(*) FROM (
             SELECT full_hash FROM books
              WHERE COALESCE(status,'') NOT IN ('trash','archived')
                AND TRIM(COALESCE(full_hash,'')) <> ''
                AND (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\')
              GROUP BY full_hash HAVING COUNT(*) > 1
         )",
        [&prefix],
        |r| r.get(0),
    )?;
    let mut format_stmt = conn.prepare(
        "SELECT LOWER(TRIM(COALESCE(NULLIF(format,''), 'unknown'))) AS fmt, COUNT(*)
           FROM books
          WHERE COALESCE(status,'') NOT IN ('trash','archived')
            AND (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\')
          GROUP BY fmt ORDER BY COUNT(*) DESC, fmt",
    )?;
    let formats = format_stmt
        .query_map([&prefix], |r| {
            Ok(FormatStat {
                format: r.get(0)?,
                count: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let milestones = MILESTONES
        .iter()
        .map(|(id, label, target, unit)| {
            let current = match *unit {
                "day" => streak,
                "book" => books_finished,
                _ => total_seconds,
            };
            Milestone {
                id: (*id).to_string(),
                label: (*label).to_string(),
                target: *target,
                current,
                done: current >= *target,
            }
        })
        .collect();

    Ok(StatsOverview {
        today: today_secs,
        today_auto,
        today_pages,
        goal_seconds,
        week,
        months,
        streak,
        total_seconds,
        total_days,
        total_sessions,
        total_pages,
        books_finished,
        best_day: DayStat {
            day: best_day,
            seconds: best_seconds,
        },
        milestones,
        library_books,
        library_pages,
        books_with_pages,
        notes_total,
        notes_with_note,
        duplicate_groups,
        formats,
    })
}

/// 命令行用的「今天」，本地时区。
pub fn local_today() -> NaiveDate {
    Local::now().date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title, read_state)
             VALUES ('C:/a.epub','aaa','epub','A','finished')",
            [],
        )
        .unwrap();
        conn
    }

    fn add(conn: &Connection, day: &str, seconds: i64, auto: bool, pages: i64) {
        conn.execute(
            "INSERT INTO reading_sessions (book_id, started_at, ended_at, seconds, pages, auto)
             VALUES (1, ?1, ?1, ?2, ?3, ?4)",
            rusqlite::params![format!("{day} 20:00:00"), seconds, pages, auto as i64],
        )
        .unwrap();
    }

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn empty_library_reports_zeros_not_fake_bars() {
        let conn = db();
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.today, 0);
        assert_eq!(o.week.len(), 7);
        assert!(o.week.iter().all(|x| x.seconds == 0));
        assert_eq!(o.months.len(), 6);
        assert!(o.months.iter().all(|x| x.seconds == 0));
        assert_eq!(o.streak, 0);
        assert_eq!(o.total_seconds, 0);
        assert_eq!(o.milestones.len(), MILESTONES.len());
        assert!(
            o.milestones
                .iter()
                .filter(|m| m.id != "books-1")
                .all(|m| !m.done),
            "没读过书，时长与连续天数的里程碑都不该点亮"
        );
    }

    #[test]
    fn week_starts_monday_and_future_days_are_zero() {
        let conn = db();
        // 2026-12-04 是周五
        add(&conn, "2026-12-04", 600, false, 3);
        add(&conn, "2026-11-30", 1200, false, 5); // 本周一
        add(&conn, "2026-11-29", 999, false, 1); // 上周日，不算本周
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.week[0].day, "2026-11-30");
        assert_eq!(o.week[0].seconds, 1200);
        assert_eq!(o.week[4].day, "2026-12-04");
        assert_eq!(o.week[4].seconds, 600);
        assert_eq!(o.week[5].seconds, 0, "周六还没到，是 0");
        assert_eq!(o.week.iter().map(|x| x.seconds).sum::<i64>(), 1800);
    }

    #[test]
    fn streak_counts_consecutive_days_and_survives_empty_today() {
        let conn = db();
        add(&conn, "2026-12-02", 60, false, 1);
        add(&conn, "2026-12-03", 60, false, 1);
        // 今天(12-04)还没读 → 从昨天开始算，连续 2 天
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.streak, 2);
        add(&conn, "2026-12-04", 120, false, 1);
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.streak, 3);
        // 中间断一天
        let conn2 = db();
        add(&conn2, "2026-12-04", 60, false, 1);
        add(&conn2, "2026-12-02", 60, false, 1);
        let o = overview(&conn2, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.streak, 1);
    }

    #[test]
    fn months_cover_last_six_and_exclude_older() {
        let conn = db();
        add(&conn, "2026-12-01", 100, false, 1);
        add(&conn, "2026-07-01", 200, false, 1); // 6 个月前，不含
        add(&conn, "2026-06-30", 300, false, 1); // 7 个月前，不含
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        let keys: Vec<&str> = o.months.iter().map(|m| m.month.as_str()).collect();
        assert_eq!(
            keys,
            ["2026-07", "2026-08", "2026-09", "2026-10", "2026-11", "2026-12"]
        );
        assert_eq!(o.months[0].seconds, 200);
        assert_eq!(o.months[5].seconds, 100);
        assert_eq!(o.months.iter().map(|m| m.seconds).sum::<i64>(), 300);
    }

    #[test]
    fn auto_time_is_tracked_separately_but_still_counted() {
        let conn = db();
        add(&conn, "2026-12-04", 600, false, 4);
        add(&conn, "2026-12-04", 300, true, 2);
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.today, 900);
        assert_eq!(o.today_auto, 300);
        assert_eq!(o.today_pages, 6);
        assert_eq!(o.goal_seconds, 1800);
    }

    #[test]
    fn milestones_flip_when_targets_hit() {
        let conn = db();
        add(&conn, "2026-12-04", 3600, false, 10);
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        let first = o.milestones.iter().find(|m| m.id == "time-1h").unwrap();
        assert!(first.done);
        let ten = o.milestones.iter().find(|m| m.id == "time-10h").unwrap();
        assert!(!ten.done);
        let one_book = o.milestones.iter().find(|m| m.id == "books-1").unwrap();
        assert!(one_book.done, "库里有一本 finished");
    }

    #[test]
    fn best_day_picks_the_busiest() {
        let conn = db();
        add(&conn, "2026-12-01", 100, false, 1);
        add(&conn, "2026-12-02", 500, false, 1);
        add(&conn, "2026-12-03", 300, false, 1);
        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.best_day.day, "2026-12-02");
        assert_eq!(o.best_day.seconds, 500);
        assert_eq!(o.total_days, 3);
        assert_eq!(o.total_sessions, 3);
    }

    #[test]
    fn goal_is_clamped_to_sane_range() {
        let conn = db();
        assert_eq!(
            overview(&conn, None, d("2026-12-04"), 0)
                .unwrap()
                .goal_seconds,
            60
        );
        assert_eq!(
            overview(&conn, None, d("2026-12-04"), 9999)
                .unwrap()
                .goal_seconds,
            86_400
        );
        assert_eq!(
            overview(&conn, None, d("2026-12-04"), 45)
                .unwrap()
                .goal_seconds,
            2700
        );
    }

    #[test]
    fn library_dimensions_are_aggregated_without_guessing_duplicates() {
        let conn = db();
        conn.execute(
            "UPDATE books SET full_hash='same', page_count=120, format='EPUB' WHERE id=1",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO books (file_path,quick_hash,full_hash,format,title,page_count)
             VALUES ('C:/b.epub','bbb','same','epub','B',200),
                    ('C:/c.pdf','ccc',NULL,'pdf','C',NULL),
                    ('C:/trash.epub','ddd','same','epub','Trash',999)",
            [],
        )
        .unwrap();
        conn.execute("UPDATE books SET status='trash' WHERE quick_hash='ddd'", [])
            .unwrap();
        conn.execute(
            "INSERT INTO bookmarks (book_id,locator_json,chapter,text,note,kind)
             VALUES (1,'{}','一章','摘录','读后感','excerpt'),
                    (1,'{}','二章',NULL,NULL,'bookmark'),
                    (4,'{}','废章','不计',NULL,'excerpt')",
            [],
        )
        .unwrap();
        // 只有 quick_hash 的 PDF 不构成精确重复组。
        conn.execute(
            "INSERT INTO books (file_path,quick_hash,format,title) VALUES ('C:/c2.pdf','ccc','pdf','C2')",
            [],
        )
        .unwrap();

        let o = overview(&conn, None, d("2026-12-04"), 30).unwrap();
        assert_eq!(o.library_books, 4);
        assert_eq!(o.library_pages, 320);
        assert_eq!(o.books_with_pages, 2);
        assert_eq!(o.notes_total, 2);
        assert_eq!(o.notes_with_note, 1);
        assert_eq!(o.duplicate_groups, 1);
        assert_eq!(o.formats.iter().map(|f| f.count).sum::<i64>(), 4);
        assert_eq!(
            o.formats.iter().find(|f| f.format == "epub").unwrap().count,
            2
        );
        assert_eq!(
            o.formats.iter().find(|f| f.format == "pdf").unwrap().count,
            2
        );
    }
}

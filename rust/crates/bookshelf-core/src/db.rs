//! SQLite 访问层。
//!
//! 两件事必须成立，否则新客户端会毁掉老用户的数据：
//! 1. **只读打开旧库**：迁移期 Rust 端不允许写 `%APPDATA%\BookShelf\library.db`，
//!    只有 Python 端是主写方（见文档里的主写方约定）。
//! 2. **表结构与 Python v5 一致**：字段名、默认值、索引全部对齐
//!    `app/db/schema.sql` + `app/db/migrate.py` 的 v2–v5 变更。

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 与 Python `SCHEMA_VERSION = 5` 对齐。
pub const SCHEMA_VERSION: i64 = 5;

/// 迁移期默认：只读打开。
pub fn open_readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("只读打开数据库失败: {}", path.display()))?;
    Ok(conn)
}

/// 新客户端自有库用可写打开；迁移期只在临时目录/测试里使用。
pub fn open_readwrite(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)
        .with_context(|| format!("打开数据库失败: {}", path.display()))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(conn)
}

pub fn schema_version(conn: &Connection) -> Result<i64> {
    let ver: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(ver), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    Ok(ver)
}

pub fn integrity_ok(conn: &Connection) -> bool {
    matches!(
        conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)),
        Ok(v) if v == "ok"
    )
}

pub fn book_count(conn: &Connection) -> Result<i64> {
    let n = conn
        .query_row("SELECT COUNT(*) FROM books", [], |row| row.get(0))
        .unwrap_or(0);
    Ok(n)
}

/// 书架列表读取用的最小行，后续再补详情查询。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookRow {
    pub id: i64,
    pub title: Option<String>,
    pub author_raw: Option<String>,
    pub format: String,
    pub read_state: String,
    pub favorite: bool,
    pub file_path: String,
}

pub fn list_books(conn: &Connection, limit: i64) -> Result<Vec<BookRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, author_raw, format, read_state, favorite, file_path
         FROM books ORDER BY COALESCE(updated_at, added_at) DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| {
        Ok(BookRow {
            id: row.get(0)?,
            title: row.get(1)?,
            author_raw: row.get(2)?,
            format: row.get(3)?,
            read_state: row.get(4)?,
            favorite: row.get::<_, i64>(5)? != 0,
            file_path: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 数据库概况，给 `db-check` 与后续 doctor 页面用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbReport {
    pub path: String,
    pub exists: bool,
    pub schema_version: i64,
    pub integrity: bool,
    pub books: i64,
    pub expected_version: i64,
}

pub fn inspect(path: &Path) -> Result<DbReport> {
    let exists = path.exists();
    if !exists {
        return Ok(DbReport {
            path: path.display().to_string(),
            exists,
            schema_version: 0,
            integrity: false,
            books: 0,
            expected_version: SCHEMA_VERSION,
        });
    }
    let conn = open_readonly(path)?;
    Ok(DbReport {
        path: path.display().to_string(),
        exists,
        schema_version: schema_version(&conn)?,
        integrity: integrity_ok(&conn),
        books: book_count(&conn)?,
        expected_version: SCHEMA_VERSION,
    })
}

/// 新库初始化：完整 DDL（schema.sql + v2–v5 增量）。
/// 迁移期这套建表只在新客户端自己的数据目录生效，不写旧库。
pub fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(DDL)?;
    conn.execute(
        "INSERT OR REPLACE INTO schema_version(ver, applied_at) VALUES (?1, ?2)",
        (SCHEMA_VERSION, chrono::Utc::now().to_rfc3339()),
    )?;
    Ok(())
}

const DDL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_version (ver INTEGER PRIMARY KEY, applied_at TEXT);

CREATE TABLE IF NOT EXISTS authors (
  id            INTEGER PRIMARY KEY,
  name_zh       TEXT NOT NULL,
  name_orig     TEXT,
  country       TEXT,
  country_code  TEXT,
  is_chinese    INTEGER NOT NULL DEFAULT 0,
  alias_json    TEXT DEFAULT '[]',
  locked        INTEGER NOT NULL DEFAULT 0,
  created_at    TEXT,
  updated_at    TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_author_key
  ON authors(name_zh, IFNULL(name_orig, ''), IFNULL(country, ''));

CREATE TABLE IF NOT EXISTS series (
  id            INTEGER PRIMARY KEY,
  name          TEXT NOT NULL,
  author_id     INTEGER REFERENCES authors(id) ON DELETE SET NULL,
  total_volumes INTEGER,
  locked        INTEGER NOT NULL DEFAULT 0,
  created_at    TEXT,
  updated_at    TEXT
);

CREATE TABLE IF NOT EXISTS books (
  id             INTEGER PRIMARY KEY,
  file_path      TEXT NOT NULL UNIQUE,
  quick_hash     TEXT NOT NULL,
  full_hash      TEXT,
  file_size      INTEGER,
  file_mtime     REAL,
  format         TEXT NOT NULL,
  title          TEXT,
  subtitle       TEXT,
  author_id      INTEGER REFERENCES authors(id) ON DELETE SET NULL,
  author_raw     TEXT,
  isbn           TEXT,
  publisher      TEXT,
  publish_date   TEXT,
  language       TEXT,
  series_id      INTEGER REFERENCES series(id) ON DELETE SET NULL,
  volume         INTEGER,
  volume_raw     TEXT,
  description    TEXT,
  cover_path     TEXT,
  page_count     INTEGER,
  meta_source    TEXT,
  confidence     REAL DEFAULT 0,
  status         TEXT NOT NULL DEFAULT 'pending',
  favorite       INTEGER NOT NULL DEFAULT 0,
  read_state     TEXT NOT NULL DEFAULT 'unread',
  drm_protected  INTEGER NOT NULL DEFAULT 0,
  dup_group_id   INTEGER,
  dup_of         INTEGER REFERENCES books(id) ON DELETE SET NULL,
  added_at       TEXT,
  updated_at     TEXT
);
CREATE INDEX IF NOT EXISTS ix_books_status ON books(status);
CREATE INDEX IF NOT EXISTS ix_books_author ON books(author_id);
CREATE INDEX IF NOT EXISTS ix_books_series ON books(series_id, volume);
CREATE INDEX IF NOT EXISTS ix_books_isbn ON books(isbn);

CREATE TABLE IF NOT EXISTS library_items (
  id            INTEGER PRIMARY KEY,
  book_id       INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
  source_path   TEXT,
  target_dir    TEXT NOT NULL,
  target_name   TEXT NOT NULL,
  target_path   TEXT NOT NULL,
  action        TEXT NOT NULL,
  result        TEXT NOT NULL,
  message       TEXT,
  batch_id      TEXT,
  created_at    TEXT
);
CREATE INDEX IF NOT EXISTS ix_items_batch ON library_items(batch_id);

CREATE TABLE IF NOT EXISTS search_cache (
  key           TEXT PRIMARY KEY,
  source        TEXT NOT NULL,
  payload_json  TEXT NOT NULL,
  hit_count     INTEGER DEFAULT 1,
  fetched_at    TEXT NOT NULL,
  expires_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tags (
  id INTEGER PRIMARY KEY,
  name TEXT UNIQUE,
  color TEXT DEFAULT '#4f8cf7'
);

CREATE TABLE IF NOT EXISTS book_tags (
  book_id INTEGER,
  tag_id INTEGER,
  PRIMARY KEY (book_id, tag_id)
);

CREATE TABLE IF NOT EXISTS reading_state (
  book_id      INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,
  locator_json TEXT,
  percent      REAL DEFAULT 0,
  last_read_at TEXT,
  total_seconds INTEGER DEFAULT 0
);

CREATE TABLE IF NOT EXISTS reading_sessions (
  id INTEGER PRIMARY KEY,
  book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
  started_at TEXT NOT NULL,
  ended_at TEXT,
  seconds INTEGER DEFAULT 0,
  pages INTEGER DEFAULT 0,
  device TEXT DEFAULT 'desktop'
);
CREATE INDEX IF NOT EXISTS ix_rs_day ON reading_sessions(substr(started_at,1,10));
CREATE INDEX IF NOT EXISTS ix_rs_book ON reading_sessions(book_id);

CREATE TABLE IF NOT EXISTS bookmarks (
  id INTEGER PRIMARY KEY,
  book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
  locator_json TEXT NOT NULL,
  chapter TEXT,
  text TEXT,
  note TEXT,
  color TEXT DEFAULT '#ffe08a',
  kind TEXT DEFAULT 'bookmark',
  created_at TEXT
);
CREATE INDEX IF NOT EXISTS ix_bm_book ON bookmarks(book_id);

CREATE TABLE IF NOT EXISTS task_log (
  id INTEGER PRIMARY KEY,
  ts TEXT NOT NULL,
  level TEXT NOT NULL,
  action TEXT,
  book_id INTEGER,
  message TEXT
);

CREATE TABLE IF NOT EXISTS app_settings (
  k TEXT PRIMARY KEY,
  v TEXT NOT NULL,
  updated_at TEXT
);
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_db_reaches_version_5_with_full_schema() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);

        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for expect in [
            "books",
            "authors",
            "series",
            "library_items",
            "reading_state",
            "reading_sessions",
            "bookmarks",
            "app_settings",
        ] {
            assert!(tables.contains(&expect.to_string()), "缺表 {expect}");
        }
        assert_eq!(book_count(&conn).unwrap(), 0);
    }
}

//! SQLite 访问层。
//!
//! 两条硬约束：
//! 1. **默认只读**：未显式指定 `--db` 时绝不写用户库。
//!    写入必须由用户显式发起。
//! 2. **表结构 v5**：字段名、默认值、索引全部与 v5 基准一致，
//!    保证历史数据可读。

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 数据库结构版本 v5。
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
    /// 封面与协议地址用的稳定键
    pub quick_hash: String,
    pub file_size: Option<i64>,
}

pub fn list_books(conn: &Connection, limit: i64) -> Result<Vec<BookRow>> {
    list_books_in_root(conn, None, limit)
}

/// 按目录前缀读书架；`root` 为空读全库。
pub fn list_books_in_root(conn: &Connection, root: Option<&str>, limit: i64) -> Result<Vec<BookRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, title, author_raw, format, read_state, favorite, file_path, quick_hash, file_size
         FROM books
         WHERE (?1 = '' OR file_path LIKE ?1 || '%')
         ORDER BY COALESCE(updated_at, added_at) DESC LIMIT ?2",
    )?;
    let prefix = root.unwrap_or("").trim_end_matches(['\\', '/']).to_string();
    let rows = stmt.query_map(rusqlite::params![prefix, limit], |row| {
        Ok(BookRow {
            id: row.get(0)?,
            title: row.get(1)?,
            author_raw: row.get(2)?,
            format: row.get(3)?,
            read_state: row.get(4)?,
            favorite: row.get::<_, i64>(5)? != 0,
            file_path: row.get(6)?,
            quick_hash: row.get(7)?,
            file_size: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

// ---------------------------------------------------------------- 写入（书架落库）

/// 一本书要写进 `books` 表的全部字段。`file_path` 是唯一键，其余都可缺。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BookInput {
    pub file_path: String,
    pub quick_hash: String,
    pub full_hash: Option<String>,
    pub file_size: i64,
    pub file_mtime: Option<f64>,
    pub format: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author_raw: Option<String>,
    pub isbn: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub cover_path: Option<String>,
    pub page_count: Option<i64>,
    pub meta_source: Option<String>,
    pub confidence: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpsertStats {
    pub inserted: usize,
    pub updated: usize,
    pub failed: usize,
}

/// 写入规则：**新书全量插，老书只补不改。**
/// 已经存在的行只更新指纹 / 大小 / 时间 / 格式，元数据一律 `COALESCE(旧值, 新值)`——
/// 用户在老客户端里手工改过的书名、作者、封面，绝不能被一次重扫覆盖掉。
pub fn upsert_books(conn: &mut Connection, books: &[BookInput]) -> Result<UpsertStats> {
    let now = chrono::Local::now().to_rfc3339();
    let tx = conn.transaction()?;
    let mut stats = UpsertStats::default();

    for b in books {
        let exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM books WHERE file_path = ?1",
                [&b.file_path],
                |r| r.get(0),
            )
            .ok();

        let res = match exists {
            Some(_) => tx.execute(
                "UPDATE books SET
                    quick_hash  = ?2,
                    full_hash   = COALESCE(full_hash, ?3),
                    file_size   = ?4,
                    file_mtime  = ?5,
                    format      = ?6,
                    title       = COALESCE(title, ?7),
                    subtitle    = COALESCE(subtitle, ?8),
                    author_raw  = COALESCE(author_raw, ?9),
                    isbn        = COALESCE(isbn, ?10),
                    publisher   = COALESCE(publisher, ?11),
                    publish_date= COALESCE(publish_date, ?12),
                    language    = COALESCE(language, ?13),
                    description = COALESCE(description, ?14),
                    cover_path  = COALESCE(cover_path, ?15),
                    page_count  = COALESCE(page_count, ?16),
                    meta_source = COALESCE(meta_source, ?17),
                    confidence  = MAX(COALESCE(confidence, 0), ?18),
                    updated_at  = ?19
                 WHERE file_path = ?1",
                rusqlite::params![
                    b.file_path,
                    b.quick_hash,
                    b.full_hash,
                    b.file_size,
                    b.file_mtime,
                    b.format,
                    b.title,
                    b.subtitle,
                    b.author_raw,
                    b.isbn,
                    b.publisher,
                    b.publish_date,
                    b.language,
                    b.description,
                    b.cover_path,
                    b.page_count,
                    b.meta_source,
                    b.confidence,
                    now,
                ],
            ),
            None => tx.execute(
                "INSERT INTO books (
                    file_path, quick_hash, full_hash, file_size, file_mtime, format,
                    title, subtitle, author_raw, isbn, publisher, publish_date, language,
                    description, cover_path, page_count, meta_source, confidence,
                    status, favorite, read_state, added_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16, ?17, ?18,
                    'pending', 0, 'unread', ?19, ?19
                 )",
                rusqlite::params![
                    b.file_path,
                    b.quick_hash,
                    b.full_hash,
                    b.file_size,
                    b.file_mtime,
                    b.format,
                    b.title,
                    b.subtitle,
                    b.author_raw,
                    b.isbn,
                    b.publisher,
                    b.publish_date,
                    b.language,
                    b.description,
                    b.cover_path,
                    b.page_count,
                    b.meta_source,
                    b.confidence,
                    now,
                ],
            ),
        };

        match res {
            Ok(_) if exists.is_some() => stats.updated += 1,
            Ok(_) => stats.inserted += 1,
            Err(_) => stats.failed += 1,
        }
    }

    tx.commit()?;
    Ok(stats)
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

    #[test]
    fn list_books_filters_by_root_and_orders() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let mk = |path: &str, title: &str| BookInput {
            file_path: path.to_string(),
            quick_hash: "h".to_string(),
            file_size: 1,
            format: "epub".to_string(),
            title: Some(title.to_string()),
            meta_source: Some("embedded".to_string()),
            ..Default::default()
        };
        upsert_books(
            &mut conn,
            &[
                mk(r"D:\lib\a.epub", "A"),
                mk(r"D:\lib\sub\b.epub", "B"),
                mk(r"D:\other\c.epub", "C"),
            ],
        )
        .unwrap();

        let all = list_books(&conn, -1).unwrap();
        assert_eq!(all.len(), 3);

        let lib = list_books_in_root(&conn, Some(r"D:\lib\"), -1).unwrap();
        assert_eq!(lib.len(), 2, "只取该目录下的");
        assert!(lib.iter().all(|b| b.file_path.starts_with(r"D:\lib")));

        let limited = list_books(&conn, 1).unwrap();
        assert_eq!(limited.len(), 1);
    }

    #[test]
    fn upsert_insert_then_update_keeps_manual_metadata() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();

        let first = BookInput {
            file_path: r"D:\books\a.epub".to_string(),
            quick_hash: "h1".to_string(),
            file_size: 100,
            file_mtime: Some(1.0),
            format: "epub".to_string(),
            title: Some("解析出的书名".to_string()),
            author_raw: Some("解析作者".to_string()),
            meta_source: Some("embedded".to_string()),
            confidence: 0.4,
            ..Default::default()
        };
        let st = upsert_books(&mut conn, &[first.clone()]).unwrap();
        assert_eq!(st.inserted, 1);
        assert_eq!(st.updated, 0);

        // 模拟用户在老客户端手工改了书名
        conn.execute(
            "UPDATE books SET title = '我改过的书名', meta_source = 'manual' WHERE file_path = ?1",
            [&first.file_path],
        )
        .unwrap();

        // 重扫：指纹变了，元数据也"变了"
        let second = BookInput {
            quick_hash: "h2".to_string(),
            file_size: 200,
            file_mtime: Some(2.0),
            title: Some("新解析书名".to_string()),
            author_raw: Some("新解析作者".to_string()),
            meta_source: Some("embedded".to_string()),
            ..first
        };
        let st = upsert_books(&mut conn, &[second]).unwrap();
        assert_eq!(st.updated, 1);

        let (title, author, hash, size, source): (String, String, String, i64, String) = conn
            .query_row(
                "SELECT title, author_raw, quick_hash, file_size, meta_source FROM books",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(title, "我改过的书名", "手工书名不能被重扫覆盖");
        assert_eq!(author, "解析作者", "已有作者也不覆盖");
        assert_eq!(hash, "h2", "指纹必须更新");
        assert_eq!(size, 200, "大小必须更新");
        assert_eq!(source, "manual", "元数据来源保持 manual");
        assert_eq!(book_count(&conn).unwrap(), 1, "同一 file_path 不该插两条");
    }
}

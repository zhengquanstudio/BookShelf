//! P1 / 0.1.74 书库目录：把「多个书库根目录」从 localStorage 搬进 SQLite。
//!
//! 0.1.71 起「浏览…」可以一次选多个目录，但这份清单只存在
//! `localStorage["bookshelf.roots"]`，换机器 / 重装 / 恢复备份就丢；
//! 0.1.73 虽然把它镜像进了 `app_settings`，仍然只是一个 JSON 字符串，
//! 没法给每个目录命名、计数、单独成一个书架。
//!
//! 本模块落成 `library_roots` 表：
//! - path 走 `platform::norm_key` 归一，与 `books.file_path` 同一口径，
//!   避免 B-02 那种「同一个目录两种写法变成两行」；
//! - 移除父目录时连带清掉子目录登记（TidePage 踩过的坑）；
//! - 书本数按 `books.file_path` 的**字符串前缀**算，不用 LIKE，
//!   路径里的 `%` / `_` 不用转义，也不会把 `E:\Books2` 误算进 `E:\Books`。
//!
//! 前端仍保留 localStorage 作同步工作副本（沿用 0.1.73 的双副本策略），
//! SQLite 是持久权威副本：启动时 hydrate 覆盖本地，改动时先写表。

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::platform;

/// 建表 DDL。单一来源：`m_v1_base_schema`（全新库）与 `m_v9_library_roots`
/// （老库升级）都调 `ensure_table`，不在两个地方各抄一份。
pub const DDL: &str = "
CREATE TABLE IF NOT EXISTS library_roots (
  id       INTEGER PRIMARY KEY AUTOINCREMENT,
  path     TEXT NOT NULL UNIQUE,
  name       TEXT NOT NULL DEFAULT '',
  added_at   TEXT NOT NULL,
  is_default INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_roots_path ON library_roots(path);
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRoot {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub added_at: String,
    /// 该目录下（含子目录）的书本数
    pub book_count: i64,
    /// 导入默认落点；列表始终只会有一个默认根。
    #[serde(default)]
    pub is_default: bool,
    /// 外接磁盘 / 网络目录离线时仍保留登记和缓存列表，不在 UI 崩溃。
    #[serde(default)]
    pub online: bool,
}

pub fn ensure_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(DDL)?;
    let has_default = conn
        .prepare("PRAGMA table_info(library_roots)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .flatten()
        .any(|name| name == "is_default");
    if !has_default {
        conn.execute(
            "ALTER TABLE library_roots ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

fn table_exists(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_roots'",
        [],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn norm(raw: &str) -> String {
    platform::root_prefix(raw)
}

/// 没命名时用目录最后一段做显示名（前端可以直接渲染，不必再截一次）。
fn fallback_name(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn count_books(conn: &Connection, path: &str) -> i64 {
    // 按「root + 分隔符」做边界比较：纯 `substr(1, length(root))` 会把
    // `E:\Books2\c.epub` 也算进 `E:\Books`（前 8 个字符恰好相同）。
    // 两种分隔符都认，兼容历史库里没归一干净的行。
    // books 表还不存在（全新空库）时给 0，别让整个 list 挂掉。
    let sql = "SELECT COUNT(*) FROM books
               WHERE substr(file_path, 1, length(?1) + 1) = ?1 || ?2 COLLATE NOCASE
                  OR substr(file_path, 1, length(?1) + 1) = ?1 || ?3 COLLATE NOCASE";
    match conn.prepare(sql) {
        Ok(mut st) => st
            .query_row(params![path, "\\", "/"], |r| r.get(0))
            .unwrap_or(0),
        Err(_) => 0,
    }
}

/// 列出全部书库目录（按加入时间）。`name` 为空时回落到目录名。
pub fn list(conn: &Connection) -> Result<Vec<LibraryRoot>> {
    if !table_exists(conn) {
        return Ok(Vec::new());
    }
    ensure_table(conn)?;
    let mut st = conn.prepare(
        "SELECT id, path, name, added_at, is_default FROM library_roots ORDER BY added_at, id",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, path, name, added_at, is_default) = row;
        out.push(LibraryRoot {
            id,
            name: if name.is_empty() {
                fallback_name(&path)
            } else {
                name
            },
            book_count: count_books(conn, &path),
            online: std::path::Path::new(&path).is_dir(),
            path,
            added_at,
            is_default: is_default != 0,
        });
    }
    // 0.1.80 及更早版本没有默认根字段：升级后把最早登记的目录设为默认。
    if !out.is_empty() && !out.iter().any(|r| r.is_default) {
        conn.execute(
            "UPDATE library_roots SET is_default = 1 WHERE id = ?1",
            [out[0].id],
        )?;
        out[0].is_default = true;
    }
    Ok(out)
}

/// 登记一个目录。重复登记是幂等的：不新增行，也不覆盖已有的自定义名字
/// （除非这次显式传了非空 name）。
pub fn add(conn: &Connection, raw_path: &str, name: &str) -> Result<LibraryRoot> {
    ensure_table(conn)?;
    let path = norm(raw_path);
    if path.is_empty() {
        anyhow::bail!("书库目录不能为空");
    }
    let now = chrono::Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO library_roots (path, name, added_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(path) DO UPDATE SET
           name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE library_roots.name END",
        params![path, name.trim(), now],
    )?;
    conn.execute(
        "UPDATE library_roots SET is_default = 1 WHERE path = ?1
           AND NOT EXISTS (SELECT 1 FROM library_roots WHERE is_default = 1)",
        params![path],
    )?;
    let row = conn.query_row(
        "SELECT id, path, name, added_at, is_default FROM library_roots WHERE path = ?1",
        params![path],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        },
    )?;
    Ok(LibraryRoot {
        id: row.0,
        name: if row.2.is_empty() {
            fallback_name(&row.1)
        } else {
            row.2
        },
        book_count: count_books(conn, &row.1),
        online: std::path::Path::new(&row.1).is_dir(),
        path: row.1,
        added_at: row.3,
        is_default: row.4 != 0,
    })
}

/// 批量登记，返回**新增**条数（已存在的不重复计入）。
pub fn add_many(conn: &Connection, raw_paths: &[String]) -> Result<usize> {
    ensure_table(conn)?;
    let mut added = 0usize;
    for p in raw_paths {
        let path = norm(p);
        if path.is_empty() {
            continue;
        }
        let exists = conn
            .query_row(
                "SELECT 1 FROM library_roots WHERE path = ?1",
                params![path],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            added += 1;
        }
        add(conn, p, "")?;
    }
    Ok(added)
}

/// 设置唯一默认根。单条 UPDATE 保证切换原子，不会短暂出现两个默认根。
pub fn set_default(conn: &Connection, raw_path: &str) -> Result<bool> {
    ensure_table(conn)?;
    let path = norm(raw_path);
    let exists = conn
        .query_row(
            "SELECT 1 FROM library_roots WHERE path = ?1",
            params![path],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        return Ok(false);
    }
    conn.execute(
        "UPDATE library_roots SET is_default = CASE WHEN path = ?1 THEN 1 ELSE 0 END",
        params![path],
    )?;
    Ok(true)
}

/// 导入使用的默认主库；旧库缺标记时取最早登记项。
pub fn default_path(conn: &Connection) -> Result<Option<String>> {
    if !table_exists(conn) {
        return Ok(None);
    }
    ensure_table(conn)?;
    conn.query_row(
        "SELECT path FROM library_roots
         ORDER BY is_default DESC, added_at, id LIMIT 1",
        [],
        |r| r.get(0),
    )
    .optional()
    .map_err(Into::into)
}

pub fn rename(conn: &Connection, raw_path: &str, name: &str) -> Result<bool> {
    if !table_exists(conn) {
        return Ok(false);
    }
    let n = conn.execute(
        "UPDATE library_roots SET name = ?2 WHERE path = ?1",
        params![norm(raw_path), name.trim()],
    )?;
    Ok(n > 0)
}

/// 移除一个目录，并连带清掉它的所有子目录登记。
/// 只按路径边界判断（`root + 分隔符` 前缀），不会误删 `E:\Books2`。
pub fn remove(conn: &Connection, raw_path: &str) -> Result<usize> {
    if !table_exists(conn) {
        return Ok(0);
    }
    let path = norm(raw_path);
    let with_sep = format!("{path}{}", std::path::MAIN_SEPARATOR);
    let with_slash = format!("{path}/");
    let with_backslash = format!("{path}\\");
    let mut st = conn.prepare("SELECT id, path FROM library_roots")?;
    let rows: Vec<(i64, String)> = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .flatten()
        .collect();
    drop(st);
    let ids: Vec<i64> = rows
        .into_iter()
        .filter(|(_, p)| {
            p == &path
                || p.starts_with(&with_sep)
                || p.starts_with(&with_slash)
                || p.starts_with(&with_backslash)
        })
        .map(|(id, _)| id)
        .collect();
    let mut n = 0usize;
    for id in ids {
        n += conn.execute("DELETE FROM library_roots WHERE id = ?1", params![id])?;
    }
    conn.execute(
        "UPDATE library_roots SET is_default = 1
         WHERE NOT EXISTS (SELECT 1 FROM library_roots WHERE is_default = 1)
           AND id = (SELECT id FROM library_roots ORDER BY added_at, id LIMIT 1)",
        [],
    )?;
    Ok(n)
}

/// 老用户迁移：只在表为空时把 `last-root.txt` / `bookshelf.roots` 里的目录灌进来。
/// 表非空说明用户已经在新版里管理过目录，别拿旧快照覆盖掉他的命名。
pub fn import_legacy(conn: &Connection, raw_paths: &[String]) -> Result<usize> {
    ensure_table(conn)?;
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM library_roots", [], |r| r.get(0))?;
    if n > 0 {
        return Ok(0);
    }
    let added = add_many(conn, raw_paths)?;
    // 调用方把旧的当前目录放在最后（bookshelf.root / last-root / --root）。
    // 有多个旧根时优先沿用这个当前目录，不能误取 roots 数组第一项。
    if let Some(current) = raw_paths.last() {
        set_default(conn, current)?;
    }
    Ok(added)
}

/// 从 `app_settings` 读 0.1.73 镜像进去的 `bookshelf.roots` / `bookshelf.root`。
/// 表不存在或值不是 JSON 都静默跳过——这是迁移兜底，不该让启动失败。
pub fn legacy_paths_from_settings(conn: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["bookshelf.roots", "bookshelf.root"] {
        let val: Option<String> = conn
            .query_row(
                "SELECT v FROM app_settings WHERE k = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let Some(v) = val else { continue };
        if key == "bookshelf.roots" {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&v) {
                out.extend(list);
            }
        } else if !v.trim().is_empty() {
            out.push(v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        Connection::open_in_memory().unwrap()
    }

    fn with_books(c: &Connection, paths: &[&str]) {
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS books (id INTEGER PRIMARY KEY, file_path TEXT);",
        )
        .unwrap();
        for p in paths {
            c.execute("INSERT INTO books(file_path) VALUES (?1)", params![p])
                .unwrap();
        }
    }

    #[test]
    fn ensure_table_is_idempotent() {
        let c = conn();
        ensure_table(&c).unwrap();
        ensure_table(&c).unwrap();
        assert!(table_exists(&c));
        assert_eq!(list(&c).unwrap().len(), 0);
    }

    #[test]
    fn list_without_table_returns_empty() {
        let c = conn();
        assert!(list(&c).unwrap().is_empty());
    }

    #[test]
    fn add_normalizes_paths_and_is_idempotent() {
        let c = conn();
        // Windows 上 `/` 与 `\`、大小写盘符归一到同一行；非 Windows 也可以用
        // 同一字符串重复登记验证幂等。
        add(&c, "E:/Books/科幻/", "科幻").unwrap();
        add(&c, r"E:\Books\科幻", "").unwrap();
        let all = list(&c).unwrap();
        assert_eq!(all.len(), 1, "同一目录不能出现两行");
        assert_eq!(all[0].name, "科幻", "空 name 不该覆盖已有命名");
        assert!(!all[0].path.ends_with('\\') && !all[0].path.ends_with('/'));
    }

    #[test]
    fn add_many_counts_only_new_rows() {
        let c = conn();
        let p: Vec<String> = vec!["E:/A".into(), "E:/B".into()];
        assert_eq!(add_many(&c, &p).unwrap(), 2);
        assert_eq!(add_many(&c, &p).unwrap(), 0);
        let p2: Vec<String> = vec!["E:/B".into(), "E:/C".into()];
        assert_eq!(add_many(&c, &p2).unwrap(), 1);
        assert_eq!(list(&c).unwrap().len(), 3);
    }

    #[test]
    fn list_counts_books_by_path_boundary() {
        let c = conn();
        ensure_table(&c).unwrap();
        with_books(
            &c,
            &[
                r"E:\Books\a.epub",
                r"E:\Books\sub\b.epub",
                r"E:\Books2\c.epub", // 不该算进 E:\Books
            ],
        );
        add(&c, r"E:\Books", "主库").unwrap();
        let all = list(&c).unwrap();
        assert_eq!(all[0].name, "主库");
        assert_eq!(all[0].book_count, 2);
    }

    #[test]
    fn rename_and_remove_cascade_children() {
        let c = conn();
        ensure_table(&c).unwrap();
        add(&c, r"E:\Books", "书库").unwrap();
        add(&c, r"E:\Books\科幻", "").unwrap();
        add(&c, r"E:\Books\历史", "").unwrap();
        add(&c, r"E:\Books2", "另一个库").unwrap();
        assert_eq!(list(&c).unwrap().len(), 4);

        assert!(rename(&c, r"E:\Books", "主书库").unwrap());
        let all = list(&c).unwrap();
        assert_eq!(
            all.iter().find(|r| r.path == r"E:\Books").unwrap().name,
            "主书库"
        );
        assert!(!rename(&c, r"Z:\不存在", "x").unwrap());

        let n = remove(&c, r"E:\Books").unwrap();
        assert_eq!(n, 3, "父目录 + 两个子目录一起删");
        let left = list(&c).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].path, r"E:\Books2", "兄弟目录不能被误删");
    }

    #[test]
    fn default_root_switch_and_remove_stay_consistent() {
        let c = conn();
        add(&c, r"E:\Main", "").unwrap();
        add(&c, r"E:\External", "").unwrap();
        let all = list(&c).unwrap();
        assert!(all[0].is_default);
        assert!(!all[1].is_default);
        assert_eq!(default_path(&c).unwrap().as_deref(), Some(r"E:\Main"));
        assert!(set_default(&c, r"E:\External").unwrap());
        let all = list(&c).unwrap();
        assert_eq!(all.iter().filter(|r| r.is_default).count(), 1);
        assert_eq!(default_path(&c).unwrap().as_deref(), Some(r"E:\External"));
        remove(&c, r"E:\External").unwrap();
        assert_eq!(default_path(&c).unwrap().as_deref(), Some(r"E:\Main"));
        assert!(!set_default(&c, r"Z:\Missing").unwrap());
    }

    #[test]
    fn import_legacy_only_when_table_empty() {
        let c = conn();
        ensure_table(&c).unwrap();
        let p: Vec<String> = vec!["E:/A".into(), "E:/B".into()];
        assert_eq!(import_legacy(&c, &p).unwrap(), 2);
        // 用户已经在表里管理过目录后，旧快照不再覆盖
        assert_eq!(import_legacy(&c, &["E:/C".into()]).unwrap(), 0);
        assert_eq!(list(&c).unwrap().len(), 2);
    }

    #[test]
    fn offline_root_stays_registered() {
        let c = conn();
        let dir = std::env::temp_dir().join(format!("bs-root-offline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        add(&c, &dir.to_string_lossy(), "移动硬盘").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let all = list(&c).unwrap();
        assert_eq!(all.len(), 1);
        assert!(!all[0].online);
        assert!(all[0].is_default);
        assert_eq!(default_path(&c).unwrap(), Some(all[0].path.clone()));
    }

    #[test]
    fn legacy_table_is_upgraded_with_one_default() {
        let c = conn();
        c.execute_batch(
            "CREATE TABLE library_roots (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               path TEXT NOT NULL UNIQUE,
               name TEXT NOT NULL DEFAULT '',
               added_at TEXT NOT NULL
             );
             INSERT INTO library_roots(path, added_at) VALUES ('E:/Legacy', '2026-01-01');",
        )
        .unwrap();
        let all = list(&c).unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].is_default);
        assert_eq!(default_path(&c).unwrap().as_deref(), Some("E:/Legacy"));
    }

    #[test]
    fn legacy_paths_from_settings_parses_json_and_single_root() {
        let c = conn();
        c.execute_batch(
            "CREATE TABLE app_settings (k TEXT PRIMARY KEY, v TEXT NOT NULL);
             INSERT INTO app_settings VALUES
               ('bookshelf.roots', '[\"E:/A\",\"E:/B\"]'),
               ('bookshelf.root', 'E:/C');",
        )
        .unwrap();
        let p = legacy_paths_from_settings(&c);
        assert_eq!(p, vec!["E:/A", "E:/B", "E:/C"]);
        import_legacy(&c, &p).unwrap();
        assert_eq!(default_path(&c).unwrap().as_deref(), Some(r"E:\C"));
    }
}

//! 批量操作：多选加标签 / 改阅读状态 / 收藏 / 移入回收站，并支持一步撤销。
//!
//! 设计口径：
//! - 一律按**行 id**改库。`quick_hash` 在库里并不唯一（同指纹的重复本会共用一个 hash），
//!   按 hash 改会把"一本"的勾选连带改到它的重复本上，计数也会虚高；
//! - 所有改动走单条事务，失败整体回滚；
//! - 动手前先拍快照（`BookSnapshot`，带 id），撤销就是按快照写回；
//! - 回收站是「真的搬文件」：移到 `<trash_root>/<批次>/`，库里只把 `status` 标成 `trash`
//!   （原路径保留，撤销时按原路径搬回）。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// 一行书在批量操作前的可回滚状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookSnapshot {
    /// 行 id；老版本撤销记录里没有这个字段时按 key 兜底查一次
    #[serde(default)]
    pub id: i64,
    pub key: String,
    pub read_state: String,
    pub favorite: bool,
    pub tags: Vec<String>,
    pub file_path: String,
    /// R7 B2：批量操作前的 status，撤销归档时写回；老记录没有就当空
    #[serde(default)]
    pub status: String,
}

/// 一次回收站搬运记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashItem {
    #[serde(default)]
    pub id: i64,
    pub key: String,
    pub from: String,
    pub to: String,
    /// 进回收站前的 status，撤销时原样写回
    #[serde(default)]
    pub status: String,
}

/// 批量动作的返回值：影响了几本 + 给界面看的提示。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BatchOutcome {
    pub affected: usize,
    pub message: String,
}

fn keys_of(keys: &[String]) -> Vec<&str> {
    keys.iter()
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把前端给的 key 解析成行 id：每个 key 只取一行（同指纹的重复本视为同一本书，
/// 界面上也只显示一张卡片，避免"选 200 本改了 277 本"的虚高计数）。
fn rows_of(conn: &Connection, keys: &[String]) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare("SELECT id, quick_hash FROM books WHERE quick_hash = ?1 ORDER BY id LIMIT 1")?;
    let mut out = Vec::new();
    for key in keys_of(keys) {
        if let Some(row) = stmt
            .query_row(rusqlite::params![key], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
        {
            out.push(row);
        }
    }
    Ok(out)
}

fn tags_of_id(conn: &Connection, id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT tg.name FROM book_tags bt JOIN tags tg ON tg.id = bt.tag_id
         WHERE bt.book_id = ?1 ORDER BY tg.name",
    )?;
    let rows = stmt.query_map(rusqlite::params![id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 按 key 批量拍快照（每个 row 一条），只取库里真有的书。
pub fn snapshot(conn: &Connection, keys: &[String]) -> Result<Vec<BookSnapshot>> {
    let rows = rows_of(conn, keys)?;
    let mut out = Vec::new();
    for (id, key) in rows {
        let detail = conn.query_row(
            "SELECT COALESCE(read_state, 'unread'), COALESCE(favorite, 0), file_path, COALESCE(status, '')
             FROM books WHERE id = ?1",
            rusqlite::params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )?;
        out.push(BookSnapshot {
            id,
            key,
            read_state: detail.0,
            favorite: detail.1,
            tags: tags_of_id(conn, id)?,
            file_path: detail.2,
            status: detail.3,
        });
    }
    Ok(out)
}

/// 批量改阅读状态（unread / reading / finished）。
pub fn set_read_state(conn: &mut Connection, keys: &[String], state: &str) -> Result<BatchOutcome> {
    let ids = rows_of(conn, keys)?;
    if ids.is_empty() {
        return Ok(BatchOutcome::default());
    }
    let tx = conn.transaction()?;
    let mut affected = 0usize;
    {
        let mut stmt =
            tx.prepare("UPDATE books SET read_state = ?1, updated_at = ?2 WHERE id = ?3")?;
        let now = chrono::Local::now().to_rfc3339();
        for (id, _) in &ids {
            affected += stmt.execute(rusqlite::params![state, now, id])?;
        }
    }
    tx.commit()?;
    Ok(BatchOutcome {
        affected,
        message: format!("已把 {affected} 本设为「{}」", state_label(state)),
    })
}

/// 批量收藏 / 取消收藏。
pub fn set_favorite(conn: &mut Connection, keys: &[String], value: bool) -> Result<BatchOutcome> {
    let ids = rows_of(conn, keys)?;
    if ids.is_empty() {
        return Ok(BatchOutcome::default());
    }
    let tx = conn.transaction()?;
    let mut affected = 0usize;
    {
        let mut stmt = tx.prepare("UPDATE books SET favorite = ?1, updated_at = ?2 WHERE id = ?3")?;
        let now = chrono::Local::now().to_rfc3339();
        let v = if value { 1 } else { 0 };
        for (id, _) in &ids {
            affected += stmt.execute(rusqlite::params![v, now, id])?;
        }
    }
    tx.commit()?;
    Ok(BatchOutcome {
        affected,
        message: format!("已{} {affected} 本", if value { "收藏" } else { "取消收藏" }),
    })
}

/// R7 B2：批量归档 / 取消归档。归档 = status 设成 `archived`，文件不动，书从书架主视图里下来。
/// 取消归档时按元数据是否齐回落到 ok / pending，尽量不把「待整理」抹掉。
pub fn set_archived(conn: &mut Connection, keys: &[String], value: bool) -> Result<BatchOutcome> {
    let ids = rows_of(conn, keys)?;
    if ids.is_empty() {
        return Ok(BatchOutcome::default());
    }
    let tx = conn.transaction()?;
    let mut affected = 0usize;
    {
        let mut stmt = tx.prepare(
            "UPDATE books SET status = CASE
                    WHEN ?1 = 1 THEN 'archived'
                    WHEN TRIM(COALESCE(meta_source, '')) = '' AND COALESCE(confidence, 0) <= 0.01 THEN 'pending'
                    ELSE 'ok'
                 END,
                 updated_at = ?2
             WHERE id = ?3",
        )?;
        let now = chrono::Local::now().to_rfc3339();
        let v = if value { 1 } else { 0 };
        for (id, _) in &ids {
            affected += stmt.execute(rusqlite::params![v, now, id])?;
        }
    }
    tx.commit()?;
    Ok(BatchOutcome {
        affected,
        message: format!("已{} {affected} 本", if value { "归档" } else { "取消归档" }),
    })
}

/// 批量加标签，多个标签用中英文逗号/分号分隔。返回新增的「书-标签」关系数。
pub fn add_tags(conn: &mut Connection, keys: &[String], raw_tags: &str) -> Result<BatchOutcome> {
    let tags: Vec<String> = raw_tags
        .split([',', '，', ';', '；'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let ids = rows_of(conn, keys)?;
    if tags.is_empty() || ids.is_empty() {
        return Ok(BatchOutcome::default());
    }

    let tx = conn.transaction()?;
    let mut links = 0usize;
    {
        // tags.name 有 UNIQUE 约束：先查后插，插完再按 name 取一次 id
        let mut find = tx.prepare("SELECT id FROM tags WHERE name = ?1 LIMIT 1")?;
        let mut insert_tag = tx.prepare("INSERT INTO tags (name) VALUES (?1)")?;
        let mut insert_link =
            tx.prepare("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?1, ?2)")?;

        for tag in &tags {
            let tag_id: i64 = match find.query_row(rusqlite::params![tag], |r| r.get(0)).optional()? {
                Some(id) => id,
                None => {
                    insert_tag.execute(rusqlite::params![tag])?;
                    find.query_row(rusqlite::params![tag], |r| r.get(0))?
                }
            };
            for (book_id, _) in &ids {
                links += insert_link.execute(rusqlite::params![book_id, tag_id])?;
            }
        }
    }
    tx.commit()?;
    Ok(BatchOutcome {
        affected: links,
        message: format!("已给 {} 个书-标签关系加上「{}」", links, tags.join("、")),
    })
}

/// 移入回收站：真搬文件到 `trash_root/<批次>/`，库里只把 status 标成 trash。
pub fn trash(
    conn: &mut Connection,
    keys: &[String],
    trash_root: &Path,
) -> Result<(BatchOutcome, Vec<TrashItem>)> {
    let ids: Vec<i64> = rows_of(conn, keys)?.into_iter().map(|(id, _)| id).collect();
    trash_ids(conn, &ids, trash_root)
}

/// 按**行 id** 移入回收站。重复书面板用这个：同指纹的多行共用一个 key，
/// 按 key 只会动到第一行，按 id 才能精确搬走指定那一本。
pub fn trash_ids(
    conn: &mut Connection,
    ids: &[i64],
    trash_root: &Path,
) -> Result<(BatchOutcome, Vec<TrashItem>)> {
    if ids.is_empty() {
        return Ok((BatchOutcome::default(), Vec::new()));
    }
    let batch = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let dir = trash_root.join(&batch);
    fs::create_dir_all(&dir).context("回收站目录建不出来")?;

    let mut items: Vec<TrashItem> = Vec::new();
    let mut failed = 0usize;
    for &id in ids {
        let (from, status, key) = conn.query_row(
            "SELECT file_path, COALESCE(status, 'active'), quick_hash FROM books WHERE id = ?1",
            rusqlite::params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )?;
        let src = PathBuf::from(&from);
        if !src.exists() {
            failed += 1;
            continue;
        }
        let name = src
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| key.clone());
        // 同名不同路径的文件加 id 前缀，避免批次目录里撞名
        let to = dir.join(format!("{id}_{name}"));
        match fs::rename(&src, &to) {
            Ok(()) => items.push(TrashItem {
                id,
                key,
                from,
                to: to.to_string_lossy().to_string(),
                status,
            }),
            Err(e) => {
                eprintln!("搬运失败 {src:?}: {e}");
                failed += 1;
            }
        }
    }

    if !items.is_empty() {
        let tx = conn.transaction()?;
        {
            let mut stmt =
                tx.prepare("UPDATE books SET status = 'trash', updated_at = ?1 WHERE id = ?2")?;
            let now = chrono::Local::now().to_rfc3339();
            for it in &items {
                stmt.execute(rusqlite::params![now, it.id])?;
            }
        }
        tx.commit()?;
    }

    let affected = items.len();
    let mut message = format!("已移入回收站 {affected} 本");
    if failed > 0 {
        message.push_str(&format!("，{failed} 本文件找不到跳过"));
    }
    Ok((BatchOutcome { affected, message }, items))
}

/// 回收站撤销：文件搬回原位置，库里复原 status。
pub fn untrash(conn: &mut Connection, items: &[TrashItem]) -> Result<BatchOutcome> {
    let mut back = 0usize;
    let mut failed = 0usize;

    let mut restored: Vec<&TrashItem> = Vec::new();
    for it in items {
        let src = PathBuf::from(&it.to);
        let dst = PathBuf::from(&it.from);
        if !src.exists() {
            failed += 1;
            continue;
        }
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        match fs::rename(&src, &dst) {
            Ok(()) => {
                restored.push(it);
                back += 1;
            }
            Err(e) => {
                eprintln!("搬回失败 {src:?}: {e}");
                failed += 1;
            }
        }
    }

    if !restored.is_empty() {
        let tx = conn.transaction()?;
        {
            let mut stmt =
                tx.prepare("UPDATE books SET status = ?1, updated_at = ?2 WHERE id = ?3")?;
            let now = chrono::Local::now().to_rfc3339();
            for it in &restored {
                let status = if it.status.is_empty() {
                    "active"
                } else {
                    it.status.as_str()
                };
                let id = if it.id > 0 {
                    it.id
                } else {
                    locate_id(&tx, &it.key)?
                };
                stmt.execute(rusqlite::params![status, now, id])?;
            }
        }
        tx.commit()?;
    }

    let mut message = format!("已从回收站恢复 {back} 本");
    if failed > 0 {
        message.push_str(&format!("，{failed} 本文件已不在回收站"));
    }
    Ok(BatchOutcome {
        affected: back,
        message,
    })
}

fn locate_id(conn: &Connection, key: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT id FROM books WHERE quick_hash = ?1 ORDER BY id LIMIT 1",
        rusqlite::params![key],
        |r| r.get(0),
    )?)
}

/// 按快照写回阅读状态 / 收藏 / 标签（用于撤销）。
pub fn restore(conn: &mut Connection, snaps: &[BookSnapshot]) -> Result<BatchOutcome> {
    if snaps.is_empty() {
        return Ok(BatchOutcome::default());
    }
    let tx = conn.transaction()?;
    let mut affected = 0usize;
    {
        let mut upd = tx.prepare(
            "UPDATE books SET read_state = ?1, favorite = ?2, updated_at = ?3,
                    status = CASE WHEN ?5 = '' THEN status ELSE ?5 END
              WHERE id = ?4",
        )?;
        let mut clear = tx.prepare("DELETE FROM book_tags WHERE book_id = ?1")?;
        let mut find_tag = tx.prepare("SELECT id FROM tags WHERE name = ?1 LIMIT 1")?;
        let mut insert_tag = tx.prepare("INSERT INTO tags (name) VALUES (?1)")?;
        let mut link =
            tx.prepare("INSERT OR IGNORE INTO book_tags (book_id, tag_id) VALUES (?1, ?2)")?;

        let now = chrono::Local::now().to_rfc3339();
        for s in snaps {
            let id = if s.id > 0 {
                s.id
            } else {
                locate_id(&tx, &s.key)?
            };
            affected += upd.execute(rusqlite::params![
                s.read_state,
                if s.favorite { 1 } else { 0 },
                now,
                id,
                s.status
            ])?;

            clear.execute(rusqlite::params![id])?;
            for tag in &s.tags {
                let tag_id: i64 =
                    match find_tag.query_row(rusqlite::params![tag], |r| r.get(0)).optional()? {
                        Some(tid) => tid,
                        None => {
                            insert_tag.execute(rusqlite::params![tag])?;
                            find_tag.query_row(rusqlite::params![tag], |r| r.get(0))?
                        }
                    };
                link.execute(rusqlite::params![id, tag_id])?;
            }
        }
    }
    tx.commit()?;
    Ok(BatchOutcome {
        affected,
        message: format!("已撤销，复原 {affected} 本"),
    })
}

fn state_label(s: &str) -> &str {
    match s {
        "reading" => "在读",
        "finished" => "已读",
        "unread" => "未读",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn
    }

    fn seed(conn: &mut Connection) {
        let tx = conn.transaction().unwrap();
        for (key, title) in [("k1", "甲"), ("k2", "乙")] {
            tx.execute(
                "INSERT INTO books (file_path, quick_hash, file_size, format, title, read_state, favorite,
                                    status, added_at, updated_at)
                 VALUES (?1, ?2, 100, 'epub', ?3, 'unread', 0, 'active', '2026-01-01', '2026-01-01')",
                rusqlite::params![format!("C:/{key}.epub"), key, title],
            )
            .unwrap();
        }
        // 同一本的两个重复行（共用 quick_hash）——按 key 只取一行，计数才对得上界面
        tx.execute(
            "INSERT INTO books (file_path, quick_hash, file_size, format, title, read_state, favorite,
                                status, added_at, updated_at)
             VALUES ('C:/dup.epub', 'k1', 100, 'epub', '甲-副本', 'unread', 0, 'active', '2026-01-01', '2026-01-01')",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn batch_state_and_undo() {
        let mut conn = mem_db();
        seed(&mut conn);
        let keys = vec!["k1".to_string(), "k2".to_string()];
        let snaps = snapshot(&conn, &keys).unwrap();
        assert_eq!(snaps.len(), 2, "同 key 的重复本只算一本");
        assert_eq!(snaps.len(), rows_of(&conn, &keys).unwrap().len());

        let out = set_read_state(&mut conn, &keys, "finished").unwrap();
        assert_eq!(out.affected, 2);
        let rows = crate::db::query_books(&conn, &crate::db::BookFilter::default(), -1).unwrap();
        assert_eq!(rows.iter().filter(|r| r.read_state == "finished").count(), 2);
        let dup_state: String = conn
            .query_row("SELECT read_state FROM books WHERE file_path = 'C:/dup.epub'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(dup_state, "unread", "没被选中的重复本不该被连带改");

        let undo = restore(&mut conn, &snaps).unwrap();
        assert_eq!(undo.affected, 2);
        let rows = crate::db::query_books(&conn, &crate::db::BookFilter::default(), -1).unwrap();
        assert!(rows.iter().all(|r| r.read_state == "unread"));
    }

    #[test]
    fn batch_tags_dedup_and_restore() {
        let mut conn = mem_db();
        seed(&mut conn);
        let keys = vec!["k1".to_string()];
        let snaps = snapshot(&conn, &keys).unwrap();

        let out = add_tags(&mut conn, &keys, "古典, 小说").unwrap();
        assert_eq!(out.affected, 2, "2 个标签 × 1 本");
        // 重复加同一个标签不应重复计数
        let again = add_tags(&mut conn, &keys, "古典").unwrap();
        assert_eq!(again.affected, 0);

        let id = locate_id(&conn, "k1").unwrap();
        assert_eq!(tags_of_id(&conn, id).unwrap(), vec!["古典".to_string(), "小说".to_string()]);

        restore(&mut conn, &snaps).unwrap();
        assert!(tags_of_id(&conn, id).unwrap().is_empty());
    }

    #[test]
    fn trash_marks_rows_and_untrash_restores() {
        let mut conn = mem_db();
        seed(&mut conn);
        let dir = std::env::temp_dir().join(format!("bookshelf-trash-{}", std::process::id()));
        let file = std::env::temp_dir().join(format!("bookshelf-trash-{}-a.epub", std::process::id()));
        std::fs::write(&file, b"x").unwrap();

        // 把 k1 首行的路径指到临时文件上
        let id = locate_id(&conn, "k1").unwrap();
        conn.execute(
            "UPDATE books SET file_path = ?1 WHERE id = ?2",
            rusqlite::params![file.to_string_lossy().to_string(), id],
        )
        .unwrap();

        let (out, items) = trash(&mut conn, &["k1".to_string()], &dir).unwrap();
        assert_eq!(out.affected, 1);
        assert!(!file.exists(), "文件应已搬走");
        assert!(Path::new(&items[0].to).exists());

        let back = untrash(&mut conn, &items).unwrap();
        assert_eq!(back.affected, 1);
        assert!(file.exists(), "文件应已搬回");

        let status: String = conn
            .query_row("SELECT status FROM books WHERE id = ?1", rusqlite::params![id], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "active");

        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

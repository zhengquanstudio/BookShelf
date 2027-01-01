//! R6-03 回收站：列表、恢复、彻底删除。
//!
//! 删除时文件已经搬到 `trash_dir/<批次>/<id>_<原名>`，库里 `status='trash'`、
//! `file_path` 仍保留原位置。这样恢复只要按 id 找回文件搬回去，不需要额外清单表。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::naming::unique_name;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashEntry {
    pub key: String,
    pub id: i64,
    pub title: String,
    pub author: String,
    pub format: String,
    pub original_path: String,
    pub trash_path: String,
    pub size: i64,
    pub deleted_at: String,
    /// 回收站里的文件还在不在（外部删掉、或只是扫描发现源文件消失，都会是 false）
    pub exists: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrashOutcome {
    pub restored: usize,
    pub purged: usize,
    pub failed: usize,
    pub messages: Vec<String>,
}

fn index_trash(root: &Path) -> HashMap<i64, PathBuf> {
    let mut out = HashMap::new();
    let Ok(batches) = fs::read_dir(root) else {
        return out;
    };
    for batch in batches.flatten() {
        let dir = batch.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        for f in files.flatten() {
            let name = f.file_name().to_string_lossy().to_string();
            let Some((id, _)) = name.split_once('_') else {
                continue;
            };
            if let Ok(id) = id.parse::<i64>() {
                out.entry(id).or_insert_with(|| f.path());
            }
        }
    }
    out
}

/// 当前回收站列表；只读，不扫文件内容。
pub fn list(conn: &Connection, root: &Path) -> Result<Vec<TrashEntry>> {
    let index = index_trash(root);
    let mut stmt = conn.prepare(
        "SELECT id, quick_hash, COALESCE(title, ''), COALESCE(author_raw, ''),
                COALESCE(format, ''), file_path, COALESCE(file_size, 0),
                COALESCE(updated_at, '')
         FROM books
         WHERE COALESCE(status, '') = 'trash'
         ORDER BY COALESCE(updated_at, '') DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, String>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, key, title, author, format, original_path, size, deleted_at) = row;
        let trash_path = index.get(&id).cloned();
        out.push(TrashEntry {
            key,
            id,
            title: if title.trim().is_empty() {
                Path::new(&original_path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "未命名".into())
            } else {
                title
            },
            author,
            format,
            original_path,
            exists: trash_path.as_ref().map(|p| p.is_file()).unwrap_or(false),
            trash_path: trash_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            size,
            deleted_at,
        });
    }
    // 文件实际大小优先用回收站里的文件
    for e in &mut out {
        if e.exists {
            if let Ok(meta) = fs::metadata(&e.trash_path) {
                e.size = meta.len() as i64;
            }
        }
    }
    Ok(out)
}

pub fn count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM books WHERE COALESCE(status, '') = 'trash'",
        [],
        |r| r.get(0),
    )?)
}

fn restore_one(conn: &Connection, entry: &TrashEntry) -> Result<(bool, Option<String>)> {
    let src = PathBuf::from(&entry.trash_path);
    let mut dst = PathBuf::from(&entry.original_path);
    let src_ok = !entry.trash_path.is_empty() && src.is_file();
    if !src_ok {
        if dst.is_file() {
            return Ok((true, Some("文件已在原位置，直接恢复记录".into())));
        }
        return Ok((false, Some("回收站里找不到文件".into())));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut renamed = None;
    if dst.exists() {
        let parent = dst.parent().unwrap_or(Path::new(""));
        let mut reserved = HashSet::new();
        if let Ok(items) = fs::read_dir(parent) {
            for it in items.flatten() {
                reserved.insert(it.path().to_string_lossy().to_lowercase());
            }
        }
        let name = dst
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("{}.epub", entry.id));
        let unique = unique_name(&name, parent, &reserved);
        dst = parent.join(&unique);
        renamed = Some(format!("原位置已有同名文件，恢复为 {}", unique));
    }
    match fs::rename(&src, &dst) {
        Ok(()) => {}
        Err(_) => {
            fs::copy(&src, &dst).with_context(|| format!("复制恢复失败: {}", dst.display()))?;
            fs::remove_file(&src).ok();
        }
    }
    conn.execute(
        "UPDATE books SET file_path = ?2, status = 'ok', updated_at = datetime('now', 'localtime')
         WHERE id = ?1",
        rusqlite::params![entry.id, dst.to_string_lossy()],
    )?;
    Ok((true, renamed))
}

/// 恢复选中书籍：文件搬回原位置；原位置被占时自动改名，不覆盖。
pub fn restore(conn: &mut Connection, root: &Path, keys: &[String]) -> Result<TrashOutcome> {
    let all = list(conn, root)?;
    let wanted: HashSet<&str> = keys.iter().map(|s| s.as_str()).collect();
    let mut out = TrashOutcome::default();
    for e in all.iter().filter(|e| wanted.contains(e.key.as_str())) {
        match restore_one(conn, e) {
            Ok((true, note)) => {
                out.restored += 1;
                if let Some(m) = note {
                    out.messages.push(format!("{}：{}", e.title, m));
                }
            }
            Ok((false, note)) => {
                out.failed += 1;
                out.messages.push(format!(
                    "{}：{}",
                    e.title,
                    note.unwrap_or_else(|| "恢复失败".into())
                ));
            }
            Err(err) => {
                out.failed += 1;
                out.messages.push(format!("{}：{err}", e.title));
            }
        }
    }
    cleanup_empty_dirs(root);
    Ok(out)
}

fn purge_one(conn: &mut Connection, entry: &TrashEntry) -> Result<bool> {
    if entry.exists {
        if let Err(e) = fs::remove_file(&entry.trash_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(anyhow::anyhow!("删除文件失败: {e}"));
            }
        }
    }
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM book_tags WHERE book_id = ?1",
        rusqlite::params![entry.id],
    )?;
    // 0.2.12：彻底删除时正文与全文索引同步清理
    crate::fulltext::drop_book(&tx, &entry.key)?;
    tx.execute(
        "DELETE FROM books WHERE id = ?1",
        rusqlite::params![entry.id],
    )?;
    tx.commit()?;
    Ok(true)
}

/// 彻底删除：文件从回收站删掉，书籍记录一并移除。
pub fn purge(conn: &mut Connection, root: &Path, keys: &[String]) -> Result<TrashOutcome> {
    let all = list(conn, root)?;
    let wanted: HashSet<&str> = keys.iter().map(|s| s.as_str()).collect();
    let mut out = TrashOutcome::default();
    for e in all.iter().filter(|e| wanted.contains(e.key.as_str())) {
        match purge_one(conn, e) {
            Ok(true) => out.purged += 1,
            Ok(false) => {}
            Err(err) => {
                out.failed += 1;
                out.messages.push(format!("{}：{err}", e.title));
            }
        }
    }
    cleanup_empty_dirs(root);
    Ok(out)
}

/// 清空回收站：回收站里所有记录（包括文件已丢失的）全部清掉。
pub fn empty(conn: &mut Connection, root: &Path) -> Result<TrashOutcome> {
    let all = list(conn, root)?;
    let keys: Vec<String> = all.into_iter().map(|e| e.key).collect();
    purge(conn, root, &keys)
}

fn cleanup_empty_dirs(root: &Path) {
    let Ok(batches) = fs::read_dir(root) else {
        return;
    };
    for batch in batches.flatten() {
        let dir = batch.path();
        if dir.is_dir() {
            let _ = fs::remove_dir(&dir);
        }
    }
    let _ = fs::remove_dir(root);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch;
    use crate::db;

    fn mem_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();
        conn
    }

    #[test]
    fn trash_list_restore_and_purge() {
        let mut conn = mem_db();
        let dir = std::env::temp_dir().join(format!("bookshelf-trashbin-{}", std::process::id()));
        let src_dir = dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let file = src_dir.join("活着.epub");
        fs::write(&file, b"book").unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, title, author_raw, status, file_size, format)
             VALUES (?1, 'k1', '活着', '余华', 'ok', 4, 'epub')",
            rusqlite::params![file.to_string_lossy()],
        )
        .unwrap();

        let root = dir.join("trash");
        let (_, items) = batch::trash(&mut conn, &["k1".to_string()], &root).unwrap();
        assert_eq!(items.len(), 1);
        let rows = list(&conn, &root).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].exists, "回收站里应该有文件");
        assert!(!file.exists());

        let back = restore(&mut conn, &root, &["k1".to_string()]).unwrap();
        assert_eq!(back.restored, 1);
        assert!(file.exists(), "文件应恢复原位");
        assert!(list(&conn, &root).unwrap().is_empty());

        let (_, items) = batch::trash(&mut conn, &["k1".to_string()], &root).unwrap();
        assert_eq!(items.len(), 1);
        let gone = purge(&mut conn, &root, &["k1".to_string()]).unwrap();
        assert_eq!(gone.purged, 1);
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM books WHERE quick_hash='k1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total, 0, "彻底删除后记录应移除");
    }
}

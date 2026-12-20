//! R6-05 维护：数据库完整性检查、索引重建、缓存对账清理。
//!
//! 缓存目录约定：
//! - `cache/covers`：封面缓存，文件名是 `quick_hash.jpg` 或老版本的 `1.jpg`，
//!   库里的 `cover_path` 指向的文件必须保留。
//! - `cache/converted`：格式转换临时缓存，可整目录清空，下一次用到会重新生成。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbCheck {
    pub ok: bool,
    pub integrity: String,
    pub foreign_key_errors: usize,
    pub schema_version: i64,
    pub books: i64,
    pub active: i64,
    pub trashed: i64,
    pub missing_files: i64,
    pub indexes: usize,
    pub db_bytes: i64,
    pub wal_bytes: i64,
    pub elapsed_ms: u128,
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
}

/// 完整性检查：SQLite 自检 + 外键检查 + 文件缺失统计。只读，不改库。
pub fn check(db_path: &Path) -> Result<DbCheck> {
    let t0 = std::time::Instant::now();
    if !db_path.is_file() {
        anyhow::bail!("书库还没建好");
    }
    let conn = Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )?;
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap_or_else(|e| format!("检查失败: {e}"));
    let foreign_key_errors = conn
        .prepare("PRAGMA foreign_key_check")?
        .query_map([], |_| Ok(()))?
        .count();
    let schema_version = count(&conn, "SELECT COALESCE(MAX(ver), 0) FROM schema_version");
    let books = count(&conn, "SELECT COUNT(*) FROM books");
    let active = count(
        &conn,
        "SELECT COUNT(*) FROM books WHERE COALESCE(status,'') <> 'trash'",
    );
    let trashed = count(
        &conn,
        "SELECT COUNT(*) FROM books WHERE COALESCE(status,'') = 'trash'",
    );
    let indexes = count(
        &conn,
        "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND sql IS NOT NULL",
    );
    let mut missing = 0i64;
    let mut stmt = conn.prepare("SELECT file_path FROM books")?;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))?.flatten() {
        if !Path::new(&row).is_file() {
            missing += 1;
        }
    }
    let db_bytes = fs::metadata(db_path).map(|m| m.len() as i64).unwrap_or(0);
    let wal = PathBuf::from(format!("{}-wal", db_path.to_string_lossy()));
    let wal_bytes = fs::metadata(&wal).map(|m| m.len() as i64).unwrap_or(0);
    Ok(DbCheck {
        ok: integrity == "ok" && foreign_key_errors == 0,
        integrity,
        foreign_key_errors,
        schema_version,
        books,
        active,
        trashed,
        missing_files: missing,
        indexes: indexes as usize,
        db_bytes,
        wal_bytes,
        elapsed_ms: t0.elapsed().as_millis(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReindexReport {
    pub ok: bool,
    pub added_index: bool,
    pub indexes: usize,
    pub db_bytes_before: i64,
    pub db_bytes_after: i64,
    pub elapsed_ms: u128,
}

/// 重建索引：补 `quick_hash` 索引，再 `REINDEX` + `ANALYZE`。
pub fn reindex(db_path: &Path) -> Result<ReindexReport> {
    let t0 = std::time::Instant::now();
    if !db_path.is_file() {
        anyhow::bail!("书库还没建好");
    }
    let before = fs::metadata(db_path).map(|m| m.len() as i64).unwrap_or(0);
    let conn = Connection::open(db_path).context("打开书库失败")?;
    let had: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='ix_books_quick_hash'",
            [],
            |r| Ok(r.get::<_, i64>(0)? > 0),
        )
        .unwrap_or(false);
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS ix_books_quick_hash ON books(quick_hash);
         CREATE INDEX IF NOT EXISTS ix_books_updated ON books(updated_at);
         REINDEX;
         ANALYZE;",
    )
    .context("重建索引失败")?;
    let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
    let indexes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND sql IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    drop(conn);
    let after = fs::metadata(db_path).map(|m| m.len() as i64).unwrap_or(0);
    Ok(ReindexReport {
        ok: true,
        added_index: !had,
        indexes: indexes as usize,
        db_bytes_before: before,
        db_bytes_after: after,
        elapsed_ms: t0.elapsed().as_millis(),
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheKind {
    pub files: usize,
    pub bytes: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheStats {
    pub covers: CacheKind,
    pub covers_orphan: CacheKind,
    pub converted: CacheKind,
    pub backup_temp: CacheKind,
    /// R7 B5：FB2 / DOCX 解析时落盘的内嵌图片（cache/book/<quick_hash>/）
    #[serde(default)]
    pub parsed: CacheKind,
    #[serde(default)]
    pub parsed_orphan: CacheKind,
    /// 0.1.74：`<数据目录>/thumbs/` + `thumbs-fit/` 的磁盘缩略图（完全可再生）
    #[serde(default)]
    pub thumbs: CacheKind,
    /// 0.2.9：备份目录全部文件（含正式备份与临时文件）
    #[serde(default)]
    pub backups: CacheKind,
    /// 0.2.9：回收站目录占用
    #[serde(default)]
    pub trash: CacheKind,
    /// 0.2.9：library.db 文件大小
    #[serde(default)]
    pub db_bytes: i64,
    pub referenced: usize,
    pub hashes: usize,
}

fn file_size(p: &Path) -> i64 {
    fs::metadata(p).map(|m| m.len() as i64).unwrap_or(0)
}

fn cache_root(data_dir: &Path) -> PathBuf {
    data_dir.join("cache")
}

fn backup_root(data_dir: &Path) -> PathBuf {
    data_dir.join("backups")
}

fn referenced(db_path: &Path) -> Result<(HashSet<String>, HashSet<String>)> {
    let mut hashes = HashSet::new();
    let mut names = HashSet::new();
    if !db_path.is_file() {
        return Ok((hashes, names));
    }
    let conn = crate::db::open_readonly(db_path)?;
    let mut stmt = conn.prepare("SELECT quick_hash, COALESCE(cover_path, '') FROM books")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (h, cp) = row?;
        if !h.trim().is_empty() {
            hashes.insert(h.to_lowercase());
        }
        if !cp.trim().is_empty() {
            if let Some(name) = Path::new(&cp).file_name() {
                names.insert(name.to_string_lossy().to_lowercase());
            }
        }
    }
    Ok((hashes, names))
}

fn cover_is_referenced(path: &Path, hashes: &HashSet<String>, names: &HashSet<String>) -> bool {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if names.contains(&name) {
        return true;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    hashes.contains(&stem)
}

fn scan_dir(dir: &Path) -> CacheKind {
    let mut kind = CacheKind::default();
    let Ok(items) = fs::read_dir(dir) else {
        return kind;
    };
    for it in items.flatten() {
        let p = it.path();
        if p.is_file() {
            kind.files += 1;
            kind.bytes += file_size(&p);
        }
    }
    kind
}

/// 统计缓存：封面总数/孤儿、转换缓存、备份临时文件。只读。
pub fn cache_stats(data_dir: &Path, db_path: &Path) -> Result<CacheStats> {
    let (hashes, names) = referenced(db_path)?;
    let covers_dir = cache_root(data_dir).join("covers");
    let mut covers = CacheKind::default();
    let mut orphan = CacheKind::default();
    if let Ok(items) = fs::read_dir(&covers_dir) {
        for it in items.flatten() {
            let p = it.path();
            if !p.is_file() {
                continue;
            }
            covers.files += 1;
            covers.bytes += file_size(&p);
            if !cover_is_referenced(&p, &hashes, &names) {
                orphan.files += 1;
                orphan.bytes += file_size(&p);
            }
        }
    }
    let converted_dir = cache_root(data_dir).join("converted");
    let backup_temp = scan_backup_temp(&backup_root(data_dir));
    // 0.1.74：磁盘缩略图不在 cache/ 下，单独统计（两个尺寸目录合并展示）
    let mut thumbs = CacheKind::default();
    for sub in ["thumbs", "thumbs-fit"] {
        let k = scan_dir(&data_dir.join(sub));
        thumbs.files += k.files;
        thumbs.bytes += k.bytes;
    }
    // R7 B5：解析缓存按 quick_hash 分目录，库里有这本书就留着，没有就是孤儿
    let mut parsed = CacheKind::default();
    let mut parsed_orphan = CacheKind::default();
    if let Ok(items) = fs::read_dir(cache_root(data_dir).join("book")) {
        for it in items.flatten() {
            let p = it.path();
            if !p.is_dir() {
                continue;
            }
            let key = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let kind = scan_dir(&p);
            parsed.files += kind.files;
            parsed.bytes += kind.bytes;
            if !hashes.contains(&key) {
                parsed_orphan.files += kind.files;
                parsed_orphan.bytes += kind.bytes;
            }
        }
    }
    Ok(CacheStats {
        covers,
        covers_orphan: orphan,
        converted: scan_dir(&converted_dir),
        backup_temp,
        parsed,
        parsed_orphan,
        thumbs,
        backups: scan_dir(&backup_root(data_dir)),
        trash: scan_dir(&data_dir.join("trash")),
        db_bytes: fs::metadata(db_path).map(|m| m.len() as i64).unwrap_or(0),
        referenced: names.len(),
        hashes: hashes.len(),
    })
}

fn scan_backup_temp(dir: &Path) -> CacheKind {
    let mut kind = CacheKind::default();
    let Ok(items) = fs::read_dir(dir) else {
        return kind;
    };
    for it in items.flatten() {
        let p = it.path();
        if p.is_file() {
            let n = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if n.starts_with(".tmp-") || n.starts_with(".restore-") {
                kind.files += 1;
                kind.bytes += file_size(&p);
            }
        }
    }
    kind
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanReport {
    pub removed_covers: usize,
    pub freed_cover_bytes: i64,
    pub removed_converted: usize,
    pub freed_converted_bytes: i64,
    pub removed_temp: usize,
    pub freed_temp_bytes: i64,
    /// R7 B5：孤儿解析缓存（书已从库里删掉的 key 目录）
    #[serde(default)]
    pub removed_parsed: usize,
    #[serde(default)]
    pub freed_parsed_bytes: i64,
    /// 0.1.74：清掉的磁盘缩略图（可再生成，不算数据丢失）
    #[serde(default)]
    pub removed_thumbs: usize,
    #[serde(default)]
    pub freed_thumb_bytes: i64,
    pub kept_covers: usize,
    pub errors: Vec<String>,
}

/// 0.2.9：只清磁盘缩略图（thumbs + thumbs-fit），不动封面、转换缓存与书籍文件。
pub fn clean_thumbs(data_dir: &Path) -> CleanReport {
    let mut rep = CleanReport::default();
    for sub in ["thumbs", "thumbs-fit"] {
        let dir = data_dir.join(sub);
        if let Ok(items) = fs::read_dir(&dir) {
            for it in items.flatten() {
                let p = it.path();
                if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("jpg") {
                    continue;
                }
                let size = file_size(&p);
                match fs::remove_file(&p) {
                    Ok(()) => {
                        rep.removed_thumbs += 1;
                        rep.freed_thumb_bytes += size;
                    }
                    Err(e) => rep.errors.push(format!("{}: {e}", p.display())),
                }
            }
        }
    }
    rep
}

/// 清理缓存：删除未被库引用的封面、转换缓存、备份残留临时文件。
/// `include_converted=false` 时只对账封面与临时文件。
pub fn cache_clean(
    data_dir: &Path,
    db_path: &Path,
    include_converted: bool,
) -> Result<CleanReport> {
    let (hashes, names) = referenced(db_path)?;
    let mut rep = CleanReport::default();
    let covers_dir = cache_root(data_dir).join("covers");
    if let Ok(items) = fs::read_dir(&covers_dir) {
        for it in items.flatten() {
            let p = it.path();
            if !p.is_file() {
                continue;
            }
            if cover_is_referenced(&p, &hashes, &names) {
                rep.kept_covers += 1;
                continue;
            }
            let size = file_size(&p);
            match fs::remove_file(&p) {
                Ok(()) => {
                    rep.removed_covers += 1;
                    rep.freed_cover_bytes += size;
                }
                Err(e) => rep.errors.push(format!("{}: {e}", p.display())),
            }
        }
    }
    if include_converted {
        // 0.1.74：磁盘缩略图完全可再生，和转换缓存一起清。桌面端随后会清
        // 内存缓存，下次 /thumb 会按新的 covers 大图重新落盘。
        for sub in ["thumbs", "thumbs-fit"] {
            let dir = data_dir.join(sub);
            if let Ok(items) = fs::read_dir(&dir) {
                for it in items.flatten() {
                    let p = it.path();
                    if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("jpg") {
                        continue;
                    }
                    let size = file_size(&p);
                    match fs::remove_file(&p) {
                        Ok(()) => {
                            rep.removed_thumbs += 1;
                            rep.freed_thumb_bytes += size;
                        }
                        Err(e) => rep.errors.push(format!("{}: {e}", p.display())),
                    }
                }
            }
        }
        let dir = cache_root(data_dir).join("converted");
        if let Ok(items) = fs::read_dir(&dir) {
            for it in items.flatten() {
                let p = it.path();
                if !p.is_file() {
                    continue;
                }
                let size = file_size(&p);
                match fs::remove_file(&p) {
                    Ok(()) => {
                        rep.removed_converted += 1;
                        rep.freed_converted_bytes += size;
                    }
                    Err(e) => rep.errors.push(format!("{}: {e}", p.display())),
                }
            }
        }
    }
    // R7 B5：书已经不在库里的 key 目录整份删掉
    if include_converted {
        let dir = cache_root(data_dir).join("book");
        if let Ok(items) = fs::read_dir(&dir) {
            for it in items.flatten() {
                let p = it.path();
                if !p.is_dir() {
                    continue;
                }
                let key = p
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if hashes.contains(&key) {
                    continue;
                }
                let size = scan_dir(&p).bytes;
                match fs::remove_dir_all(&p) {
                    Ok(()) => {
                        rep.removed_parsed += 1;
                        rep.freed_parsed_bytes += size;
                    }
                    Err(e) => rep.errors.push(format!("{}: {e}", p.display())),
                }
            }
        }
    }
    let bdir = backup_root(data_dir);
    if let Ok(items) = fs::read_dir(&bdir) {
        for it in items.flatten() {
            let p = it.path();
            if !p.is_file() {
                continue;
            }
            let n = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if n.starts_with(".tmp-") || n.starts_with(".restore-") {
                let size = file_size(&p);
                match fs::remove_file(&p) {
                    Ok(()) => {
                        rep.removed_temp += 1;
                        rep.freed_temp_bytes += size;
                    }
                    Err(e) => rep.errors.push(format!("{}: {e}", p.display())),
                }
            }
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("bookshelf-maint-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn cache_reconciles_and_keeps_referenced() {
        let dir = tmp("cache");
        let db = dir.join("library.db");
        let conn = Connection::open(&db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        let covers = dir.join("cache/covers");
        let converted = dir.join("cache/converted");
        fs::create_dir_all(&covers).unwrap();
        fs::create_dir_all(&converted).unwrap();
        let keep_hash = covers.join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.jpg");
        let keep_legacy = covers.join("7.jpg");
        let orphan = covers.join("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.jpg");
        fs::write(&keep_hash, b"a").unwrap();
        fs::write(&keep_legacy, b"b").unwrap();
        fs::write(&orphan, b"c").unwrap();
        fs::write(converted.join("x.epub"), b"d").unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, title, format, cover_path)
             VALUES ('/x.epub','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','x','epub',?1)",
            rusqlite::params![keep_legacy.to_string_lossy()],
        )
        .unwrap();
        drop(conn);

        let stats = cache_stats(&dir, &db).unwrap();
        assert_eq!(stats.covers.files, 3);
        assert_eq!(stats.covers_orphan.files, 1);
        let rep = cache_clean(&dir, &db, true).unwrap();
        assert_eq!(rep.removed_covers, 1);
        assert_eq!(rep.kept_covers, 2);
        assert_eq!(rep.removed_converted, 1);
        assert!(keep_hash.exists());
        assert!(keep_legacy.exists());
        assert!(!orphan.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reindex_adds_quick_hash_index() {
        let dir = tmp("index");
        let db = dir.join("library.db");
        let conn = Connection::open(&db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        // 0.1.66 起 quick_hash 索引进了建库 DDL，这里模拟老库：先删掉
        conn.execute_batch("DROP INDEX IF EXISTS ix_books_quick_hash")
            .unwrap();
        drop(conn);
        let rep = reindex(&db).unwrap();
        assert!(rep.added_index);
        let conn = Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='ix_books_quick_hash'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
        drop(conn);
        // 再跑一次：索引已在，不该重复报"补了索引"
        let again = reindex(&db).unwrap();
        assert!(!again.added_index);
        let _ = fs::remove_dir_all(&dir);
    }
}

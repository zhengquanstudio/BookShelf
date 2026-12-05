//! R6-04 备份与恢复：把 `library.db` 与前端设置打成一个 zip，支持手动/定时备份，
//! 恢复前自动留一份当前库，恢复后校验完整性。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMeta {
    pub file: String,
    pub path: String,
    pub created_at: String,
    pub created_at_ts: i64,
    pub size: i64,
    pub note: String,
    pub books: i64,
    pub schema_version: i64,
    pub has_config: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReport {
    pub from_file: String,
    pub books: i64,
    pub schema_version: i64,
    pub safety_backup: Option<BackupMeta>,
    pub config_json: Option<String>,
}

fn now_text() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn unique_zip(dir: &Path, stamp: &str) -> PathBuf {
    let mut p = dir.join(format!("bookshelf-backup-{stamp}.zip"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("bookshelf-backup-{stamp}-{n}.zip"));
        n += 1;
    }
    p
}

fn ensure_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("备份目录建不出来: {}", dir.display()))
}

/// 用 SQLite 的 `VACUUM INTO` 拿一份一致的库快照（比直接复制安全，自动压缩碎片）。
fn snapshot_db(db_path: &Path, target: &Path) -> Result<()> {
    let conn = Connection::open(db_path).with_context(|| "打开书库失败")?;
    let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
    let sql_target = target.to_string_lossy().to_string();
    if target.exists() {
        fs::remove_file(target).ok();
    }
    match conn.execute("VACUUM INTO ?1", rusqlite::params![sql_target]) {
        Ok(_) => {}
        Err(e) => {
            // 极老版本 SQLite 不支持 VACUUM INTO 时退回文件复制
            drop(conn);
            fs::copy(db_path, target)
                .with_context(|| format!("复制书库失败，VACUUM 也失败: {e}"))?;
        }
    }
    Ok(())
}

/// 创建备份。`settings_json` 有内容就作为 `config.json` 一起打包。
pub fn create(
    db_path: &Path,
    backup_dir: &Path,
    note: &str,
    settings_json: Option<&str>,
) -> Result<BackupMeta> {
    if !db_path.is_file() {
        anyhow::bail!("书库还没建好，没有可备份的数据库");
    }
    ensure_dir(backup_dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let zip_path = unique_zip(backup_dir, &stamp);
    let tmp_db = backup_dir.join(format!(".tmp-{stamp}-{}.db", std::process::id()));
    let result = (|| -> Result<BackupMeta> {
        snapshot_db(db_path, &tmp_db)?;
        let conn = Connection::open(&tmp_db)?;
        let books: i64 = conn
            .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
            .unwrap_or(0);
        let schema_version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(ver), 0) FROM schema_version",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        drop(conn);

        let created_at = now_text();
        let manifest = serde_json::json!({
            "app": "BookShelf",
            "created_at": created_at,
            "created_at_ts": chrono::Local::now().timestamp(),
            "note": note,
            "books": books,
            "schema_version": schema_version,
            "has_config": settings_json.is_some(),
        });
        let file = File::create(&zip_path)
            .with_context(|| format!("备份文件建不出来: {}", zip_path.display()))?;
        let mut zw = ZipWriter::new(file);
        let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file("manifest.json", opt)?;
        zw.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        zw.start_file("library.db", opt)?;
        // R8 A4：备份时 library.db 整份读进内存，超过 1 GB 直接拒
        let bytes = crate::limits::read_file(&tmp_db, crate::limits::MAX_FILE_BYTES)?;
        zw.write_all(&bytes)?;
        if let Some(cfg) = settings_json {
            zw.start_file("config.json", opt)?;
            zw.write_all(cfg.as_bytes())?;
        }
        zw.finish()?;

        let size = fs::metadata(&zip_path).map(|m| m.len() as i64).unwrap_or(0);
        Ok(BackupMeta {
            file: zip_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default(),
            path: zip_path.to_string_lossy().to_string(),
            created_at,
            created_at_ts: manifest["created_at_ts"].as_i64().unwrap_or(0),
            size,
            note: note.to_string(),
            books,
            schema_version,
            has_config: settings_json.is_some(),
        })
    })();
    fs::remove_file(&tmp_db).ok();
    if result.is_err() {
        fs::remove_file(&zip_path).ok();
    }
    result
}

fn read_manifest(zip_path: &Path) -> Result<serde_json::Value> {
    let file = File::open(zip_path)?;
    let mut zip = ZipArchive::new(file)?;
    let mut m = zip
        .by_name("manifest.json")
        .context("备份里没有 manifest.json")?;
    let mut s = String::new();
    m.read_to_string(&mut s)?;
    Ok(serde_json::from_str(&s)?)
}

pub fn read_meta(zip_path: &Path) -> Result<BackupMeta> {
    let manifest = read_manifest(zip_path)?;
    let size = fs::metadata(zip_path).map(|m| m.len() as i64).unwrap_or(0);
    Ok(BackupMeta {
        file: zip_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        path: zip_path.to_string_lossy().to_string(),
        created_at: manifest["created_at"].as_str().unwrap_or("").to_string(),
        created_at_ts: manifest["created_at_ts"].as_i64().unwrap_or(0),
        size,
        note: manifest["note"].as_str().unwrap_or("").to_string(),
        books: manifest["books"].as_i64().unwrap_or(0),
        schema_version: manifest["schema_version"].as_i64().unwrap_or(0),
        has_config: manifest["has_config"].as_bool().unwrap_or(false),
    })
}

pub fn list(backup_dir: &Path) -> Result<Vec<BackupMeta>> {
    let mut out = Vec::new();
    let Ok(items) = fs::read_dir(backup_dir) else {
        return Ok(out);
    };
    for it in items.flatten() {
        let p = it.path();
        if p.extension()
            .map(|e| e.eq_ignore_ascii_case("zip"))
            .unwrap_or(false)
        {
            if let Ok(meta) = read_meta(&p) {
                out.push(meta);
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.created_at_ts));
    Ok(out)
}

pub fn delete(backup_dir: &Path, file: &str) -> Result<bool> {
    let name = Path::new(file)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        anyhow::bail!("备份文件名不合法");
    }
    let p = backup_dir.join(name);
    if p.is_file() {
        fs::remove_file(&p)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

fn extract_to(zip_path: &Path, name: &str, target: &Path) -> Result<bool> {
    let file = File::open(zip_path)?;
    let mut zip = ZipArchive::new(file)?;
    let mut entry = match zip.by_name(name) {
        Ok(e) => e,
        Err(_) => return Ok(false),
    };
    let mut out = File::create(target)?;
    std::io::copy(&mut entry, &mut out)?;
    Ok(true)
}

fn validate_db(path: &Path) -> Result<(i64, i64)> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )?;
    let ok: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if ok != "ok" {
        anyhow::bail!("备份数据库完整性检查失败: {ok}");
    }
    let books: i64 = conn.query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))?;
    let ver: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(ver), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Ok((books, ver))
}

/// 恢复：先自动备份当前库，再用备份里的 `library.db` 覆盖；返回备份里的设置 JSON。
pub fn restore(db_path: &Path, backup_dir: &Path, file: &str) -> Result<RestoreReport> {
    let name = Path::new(file)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if name.is_empty() {
        anyhow::bail!("备份文件名不合法");
    }
    let zip_path = backup_dir.join(&name);
    if !zip_path.is_file() {
        anyhow::bail!("备份不存在: {name}");
    }
    let meta = read_meta(&zip_path)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let tmp_db = backup_dir.join(format!(".restore-{stamp}-{}.db", std::process::id()));
    let tmp_cfg = backup_dir.join(format!(".restore-{stamp}-{}.json", std::process::id()));
    let result = (|| -> Result<RestoreReport> {
        if !extract_to(&zip_path, "library.db", &tmp_db)? {
            anyhow::bail!("备份里没有 library.db");
        }
        let (books, schema_version) = validate_db(&tmp_db)?;

        let safety = if db_path.is_file() {
            Some(create(db_path, backup_dir, "恢复前自动备份", None)?)
        } else {
            None
        };

        // 先把现有库的 WAL 收干净，再覆盖；中途不保留半截状态
        if db_path.is_file() {
            if let Ok(conn) = Connection::open(db_path) {
                let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
                drop(conn);
            }
        }
        for suffix in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{}", db_path.to_string_lossy(), suffix));
            let _ = fs::remove_file(side);
        }
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&tmp_db, db_path).with_context(|| "覆盖当前书库失败，原库仍在")?;

        let config_json = if extract_to(&zip_path, "config.json", &tmp_cfg)? {
            fs::read_to_string(&tmp_cfg).ok()
        } else {
            None
        };
        Ok(RestoreReport {
            from_file: name.clone(),
            books,
            schema_version,
            safety_backup: safety,
            config_json,
        })
    })();
    let _ = fs::remove_file(&tmp_db);
    let _ = fs::remove_file(&tmp_cfg);
    let _ = meta; // 元信息已校验可读
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("bookshelf-backup-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn create_list_restore() {
        let dir = tmp_dir("roundtrip");
        let db = dir.join("library.db");
        let conn = Connection::open(&db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, title, format) VALUES ('/a.epub','k1','甲','epub')",
            [],
        )
        .unwrap();
        drop(conn);
        let backups = dir.join("backups");

        let meta = create(&db, &backups, "手动", Some("{\"x\":1}")).unwrap();
        assert_eq!(meta.books, 1);
        let all = list(&backups).unwrap();
        assert_eq!(all.len(), 1);

        let conn = Connection::open(&db).unwrap();
        conn.execute("INSERT INTO books (file_path, quick_hash, title, format) VALUES ('/b.epub','k2','乙','epub')", []).unwrap();
        drop(conn);

        let rep = restore(&db, &backups, &meta.file).unwrap();
        assert_eq!(rep.books, 1, "恢复后应回到 1 本");
        assert_eq!(rep.config_json.as_deref(), Some("{\"x\":1}"));
        assert!(rep.safety_backup.is_some(), "恢复前应自动留底");
        let conn = Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}

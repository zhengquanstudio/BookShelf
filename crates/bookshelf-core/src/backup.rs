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
    /// 书库结构版本（db::SCHEMA_VERSION，v8 = 设置可同步化）
    pub schema_version: i64,
    /// 0.1.73 新增：备份包结构版本，决定 settings.json 的解析策略。
    /// 老包没有这个字段，反序列化时给 0。
    #[serde(default)]
    pub settings_version: i64,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub exported_at: String,
    /// 旧格式：`config.json`（前端 collectSettings 传进来的扁平 map）
    pub has_config: bool,
    /// 新格式：`settings.json`（后端从库快照自生成，不依赖前端在线）
    #[serde(default)]
    pub has_settings: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReport {
    pub from_file: String,
    pub books: i64,
    pub schema_version: i64,
    pub safety_backup: Option<BackupMeta>,
    /// 扁平 `{k: v}`，给前端 `applySettings` 用（新旧备份包都填）
    pub config_json: Option<String>,
    /// 0.1.73 新增：完整 settings bundle 原文，供 P2 按 last_write_wins 合并
    #[serde(default)]
    pub settings_json: Option<String>,
    #[serde(default)]
    pub settings_version: i64,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub exported_at: String,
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
pub fn snapshot_db(db_path: &Path, target: &Path) -> Result<()> {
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
        // 0.1.73：settings.json 由后端从**库快照**自己生成，不依赖备份那一刻
        // 前端窗口还开着、也不依赖调用方记得传参。定时备份 / 将来 Web 版都覆盖。
        crate::settings::ensure_table(&conn)?;
        let bundle = crate::settings::export_bundle(&conn)?;
        let bundle_text = serde_json::to_string_pretty(&bundle)?;
        drop(conn);

        let created_at = now_text();
        let manifest = serde_json::json!({
            "app": "BookShelf",
            "created_at": created_at,
            "created_at_ts": chrono::Local::now().timestamp(),
            "note": note,
            "books": books,
            "schema_version": schema_version,
            "settings_version": bundle.settings_version,
            "device_id": bundle.device_id,
            "exported_at": bundle.exported_at,
            "has_config": settings_json.is_some(),
            "has_settings": true,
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
        // 0.1.73 新格式：结构化设置包（含 device_id / exported_at / 版本号）
        zw.start_file("settings.json", opt)?;
        zw.write_all(bundle_text.as_bytes())?;
        // 旧格式保留，供 0.1.72 及更早版本读取，也让前端 collectSettings 的
        // 即时快照不至于被丢掉（有些键可能还没 flush 进库）。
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
            settings_version: bundle.settings_version,
            device_id: bundle.device_id,
            exported_at: bundle.exported_at,
            has_config: settings_json.is_some(),
            has_settings: true,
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
        // 0.1.72 及更早的备份包没有这四个字段，给 0 / 空串，不影响列出与恢复
        settings_version: manifest["settings_version"].as_i64().unwrap_or(0),
        device_id: manifest["device_id"].as_str().unwrap_or("").to_string(),
        exported_at: manifest["exported_at"].as_str().unwrap_or("").to_string(),
        has_config: manifest["has_config"].as_bool().unwrap_or(false),
        has_settings: manifest["has_settings"].as_bool().unwrap_or(false),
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
    // 0.2.12：这里校验的是刚解压出来的临时副本（用完即删），必须用读写方式打开——
    // v15 起库里有 FTS5 表，`PRAGMA integrity_check` 验证倒排索引需要建临时结构，
    // 只读连接会报 "attempt to write a readonly database"。不 CREATE：文件缺失照常报错。
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_URI,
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
    let tmp_set = backup_dir.join(format!(
        ".restore-{stamp}-{}-settings.json",
        std::process::id()
    ));
    // 本机身份不能被整库覆盖带走：恢复前先记下，恢复后写回去。
    // device_id 是「这台设备」的标识，不是「这份数据」的属性。
    let local_device: Option<String> = Connection::open(db_path).ok().and_then(|c| {
        crate::settings::ensure_table(&c).ok()?;
        c.query_row(
            "SELECT v FROM app_settings WHERE k = 'sys.device_id'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
    });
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

        // ---- 0.1.73：读设置，并把它们写回恢复后的库 ----
        // 新包有 settings.json（结构化，含 device_id / exported_at），老包只有
        // config.json（扁平 map）。两条路都填出扁平 config_json，前端 applySettings 不改。
        let has_settings = extract_to(&zip_path, "settings.json", &tmp_set)?;
        let (settings_json, settings_version, exported_at, source_device, flat): (
            Option<String>,
            i64,
            String,
            String,
            Option<String>,
        ) = if has_settings {
            let text = fs::read_to_string(&tmp_set).ok();
            match text
                .as_deref()
                .and_then(|s| serde_json::from_str::<crate::settings::SettingsBundle>(s).ok())
            {
                Some(b) => (
                    text.clone(),
                    b.settings_version,
                    b.exported_at.clone(),
                    b.device_id.clone(),
                    serde_json::to_string(&b.settings).ok(),
                ),
                None => (None, 0, String::new(), String::new(), None),
            }
        } else {
            (None, 0, String::new(), String::new(), None)
        };
        let legacy_cfg = if extract_to(&zip_path, "config.json", &tmp_cfg)? {
            fs::read_to_string(&tmp_cfg).ok()
        } else {
            None
        };
        // 前端即时快照可能比库快照新（防抖还没 flush），合并时它优先。
        let config_json = match (&flat, &legacy_cfg) {
            (Some(f), Some(l)) => merge_flat_json(f, l),
            (Some(f), None) => Some(f.clone()),
            (None, Some(l)) => Some(l.clone()),
            (None, None) => None,
        };

        // 把合并结果落进恢复后的库；同时把本机 device_id 写回去。
        if let Ok(conn) = Connection::open(db_path) {
            let _ = crate::settings::ensure_table(&conn);
            if let Some(ref cfg) = config_json {
                let _ = crate::settings::import_legacy_flat(&conn, cfg);
            }
            if let Some(ref id) = local_device {
                let _ = conn.execute(
                    "INSERT INTO app_settings (k, v, updated_at) VALUES
                       ('sys.device_id', ?1, ?2)
                     ON CONFLICT(k) DO UPDATE SET v = excluded.v",
                    rusqlite::params![id, chrono::Utc::now().to_rfc3339()],
                );
            } else {
                // 没记下来（首次安装就恢复）就生成一个新的本机身份
                let _ = crate::settings::device_id(&conn);
            }
        }

        Ok(RestoreReport {
            from_file: name.clone(),
            books,
            schema_version,
            safety_backup: safety,
            config_json,
            settings_json,
            settings_version,
            device_id: source_device,
            exported_at,
        })
    })();
    let _ = fs::remove_file(&tmp_db);
    let _ = fs::remove_file(&tmp_cfg);
    let _ = fs::remove_file(&tmp_set);
    let _ = meta; // 元信息已校验可读
    result
}

/// 合并两份扁平 `{k: v}`：`override` 里同名的键胜出（前端即时快照更可信）。
/// 这里**不做前缀过滤** —— config_json 是给前端 `applySettings` 的原样快照，
/// 前端自己会挑 `bookshelf.*`；落库时 `import_legacy_flat` 才过滤。
fn merge_flat_json(base: &str, over: &str) -> Option<String> {
    let mut m: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(base).unwrap_or_default();
    if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(over) {
        for (k, v) in o {
            m.insert(k, v);
        }
    }
    Some(serde_json::Value::Object(m).to_string())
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
        assert_eq!(meta.schema_version, crate::db::SCHEMA_VERSION);
        assert!(meta.has_settings, "新备份包必须自带 settings.json");
        assert_eq!(meta.settings_version, 1);
        assert!(!meta.device_id.is_empty());
        assert!(!meta.exported_at.is_empty());
        let all = list(&backups).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].device_id, meta.device_id);

        let conn = Connection::open(&db).unwrap();
        conn.execute("INSERT INTO books (file_path, quick_hash, title, format) VALUES ('/b.epub','k2','乙','epub')", []).unwrap();
        drop(conn);

        let rep = restore(&db, &backups, &meta.file).unwrap();
        assert_eq!(rep.books, 1, "恢复后应回到 1 本");
        assert_eq!(rep.config_json.as_deref(), Some("{\"x\":1}"));
        assert!(rep.safety_backup.is_some(), "恢复前应自动留底");
        assert!(
            rep.settings_json.is_some(),
            "新包应返回结构化 settings.json"
        );
        assert_eq!(rep.settings_version, 1);
        assert_eq!(rep.device_id, meta.device_id, "来源设备要能追溯");
        let conn = Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 0.1.73：写进 SQLite 的 `bookshelf.*` 设置必须随备份走，并在恢复后回到库里。
    #[test]
    fn settings_survive_backup_restore() {
        let dir = tmp_dir("settings");
        let db = dir.join("library.db");
        let conn = Connection::open(&db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, title, format) VALUES ('/a.epub','k1','甲','epub')",
            [],
        )
        .unwrap();
        drop(conn);

        let conn = crate::db::open_readwrite(&db).unwrap();
        crate::settings::set_many(
            &conn,
            &[
                ("bookshelf.uiTheme".into(), "night".into()),
                ("bookshelf.reader.settings".into(), r#"{"fs":22}"#.into()),
            ],
        )
        .unwrap();
        let local_id = crate::settings::device_id(&conn).unwrap();
        drop(conn);

        let backups = dir.join("backups");
        // 故意不传 settings_json：真实场景下定时备份 / Web 版没有前端窗口
        let meta = create(&db, &backups, "无前端快照", None).unwrap();
        assert!(meta.has_settings);
        assert!(!meta.has_config);

        // 模拟「换一台设备」：库里设置被清空，device_id 换成一个确定值
        let conn = crate::db::open_readwrite(&db).unwrap();
        conn.execute("DELETE FROM app_settings", []).unwrap();
        conn.execute(
            "INSERT INTO app_settings (k, v) VALUES ('sys.device_id', 'other-device')",
            [],
        )
        .unwrap();
        drop(conn);
        let other_id = "other-device".to_string();
        assert_ne!(local_id, other_id);

        let rep = restore(&db, &backups, &meta.file).unwrap();
        assert_eq!(rep.settings_version, 1);
        assert_eq!(rep.device_id, local_id, "报告里的来源是导出方设备");
        let cfg: serde_json::Value = serde_json::from_str(&rep.config_json.unwrap()).unwrap();
        assert_eq!(cfg["bookshelf.uiTheme"], "night");
        assert_eq!(cfg["bookshelf.reader.settings"], r#"{"fs":22}"#);

        let conn = Connection::open(&db).unwrap();
        let got = crate::settings::get_all(&conn).unwrap();
        assert_eq!(got["bookshelf.uiTheme"], "night", "恢复后设置要回到库里");
        let now_id = crate::settings::device_id(&conn).unwrap();
        assert_eq!(now_id, other_id, "本机身份不能被备份覆盖");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 0.1.72 及更早的老备份包（只有 config.json，没有 settings.json）仍能恢复。
    #[test]
    fn legacy_backup_without_settings_json() {
        let dir = tmp_dir("legacy");
        let db = dir.join("library.db");
        let conn = Connection::open(&db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        drop(conn);
        let backups = dir.join("backups");

        // 手搓一个老格式 zip：manifest + library.db + config.json
        let stamp = "20261201-000000";
        let zip_path = backups.join(format!("bookshelf-backup-{stamp}.zip"));
        fs::create_dir_all(&backups).unwrap();
        let snap = dir.join("snap.db");
        snapshot_db(&db, &snap).unwrap();
        let file = File::create(&zip_path).unwrap();
        let mut zw = ZipWriter::new(file);
        let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let manifest = serde_json::json!({
            "app": "BookShelf", "created_at": "2026-12-01 00:00:00",
            "created_at_ts": 1764518400i64, "note": "老包", "books": 0,
            "schema_version": 7, "has_config": true
        });
        zw.start_file("manifest.json", opt).unwrap();
        zw.write_all(serde_json::to_string(&manifest).unwrap().as_bytes())
            .unwrap();
        zw.start_file("library.db", opt).unwrap();
        zw.write_all(&fs::read(&snap).unwrap()).unwrap();
        zw.start_file("config.json", opt).unwrap();
        zw.write_all(br#"{"bookshelf.view":"grid"}"#).unwrap();
        zw.finish().unwrap();

        let m = read_meta(&zip_path).unwrap();
        assert_eq!(m.settings_version, 0, "老包没有包结构版本");
        assert!(!m.has_settings);
        let rep = restore(
            &db,
            &backups,
            &zip_path.file_name().unwrap().to_string_lossy(),
        )
        .unwrap();
        assert_eq!(rep.settings_version, 0);
        assert_eq!(
            rep.config_json.as_deref(),
            Some(r#"{"bookshelf.view":"grid"}"#)
        );
        let conn = Connection::open(&db).unwrap();
        assert_eq!(
            crate::settings::get_all(&conn).unwrap()["bookshelf.view"],
            "grid",
            "老包的设置也要补进库"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

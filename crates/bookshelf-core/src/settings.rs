//! P1 / 0.1.73 数据可同步化：把前端偏好从 localStorage 镜像进 SQLite。
//!
//! 规约 §4.2 写死的「唯一必须先补的坑」：阅读进度/书签/笔记本来就在库里，
//! 备份和将来的网盘同步会带走；但 `rset` 和 18 个 `bookshelf.*` 偏好只在
//! localStorage，换设备或恢复后字体会全回默认。
//!
//! 这里不推翻前端：localStorage 仍是**同步工作副本**（前端 30+ 处同步读取），
//! SQLite 是**持久权威副本**。启动时 hydrate 回灌，运行时 setItem 防抖镜像。
//! 备份包里的 `settings.json` 直接由本模块从库快照生成，不再靠前端那一刻
//! 主动传参 —— 定时备份 / Web 版 / 网盘同步都不依赖某个窗口还开着。
//!
//! 键空间约定：
//! - `bookshelf.*`：前端偏好，可导出、可同步
//! - `sys.device_id`：本机稳定标识，导出但**不随恢复覆盖**（设备身份不搬家）

use anyhow::Result;
use md5::{Digest, Md5};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 备份包结构版本。1 = 首个带 `settings.json` / `device_id` 的版本。
pub const SETTINGS_FORMAT_VERSION: i64 = 1;
const DEVICE_KEY: &str = "sys.device_id";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsBundle {
    /// 固定字符串，便于将来按格式分流
    pub format: String,
    pub settings_version: i64,
    pub schema_version: i64,
    pub exported_at: String,
    pub device_id: String,
    pub settings: BTreeMap<String, String>,
}

/// 建表兜底。`app_settings` 在 DDL 里已有，但 Python 时代的老库可能只有 (k, v)。
pub fn ensure_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_settings (
           k TEXT PRIMARY KEY, v TEXT NOT NULL, updated_at TEXT
         );",
    )?;
    Ok(())
}

/// 读全部可同步设置（`bookshelf.*`），不含内部键。
pub fn get_all(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let mut stmt =
        conn.prepare("SELECT k, v FROM app_settings WHERE k LIKE 'bookshelf.%' ORDER BY k")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = BTreeMap::new();
    for row in rows.flatten() {
        out.insert(row.0, row.1);
    }
    Ok(out)
}

/// 批量 upsert。只收 `bookshelf.*`，其它键直接忽略，避免前端误写内部键。
pub fn set_many(conn: &Connection, items: &[(String, String)]) -> Result<usize> {
    let now = chrono::Utc::now().to_rfc3339();
    let mut n = 0usize;
    for (k, v) in items {
        if !k.starts_with("bookshelf.") || k.len() > 256 {
            continue;
        }
        conn.execute(
            "INSERT INTO app_settings (k, v, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(k) DO UPDATE SET v = excluded.v, updated_at = excluded.updated_at",
            params![k, v, now],
        )?;
        n += 1;
    }
    Ok(n)
}

/// 本机稳定 ID：首次生成后写进 `app_settings`，之后永远读同一个。
///
/// 没有 uuid / rand 依赖，用「纳秒时间 + 进程号 + 数据目录 + 机器名」做熵，
/// md5 后格式化成 UUID 形状。稳定不等于随机强度，够用来标识同步来源。
fn generate_device_id() -> String {
    let machine = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();
    let seed = format!(
        "{}|{}|{}|{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        std::process::id(),
        crate::platform::data_dir().display(),
        machine,
    );
    let digest = Md5::digest(seed.as_bytes());
    let h = format!("{digest:x}");
    format!(
        "{}-{}-4{}-8{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    )
}

pub fn device_id(conn: &Connection) -> Result<String> {
    let got: Option<String> = conn
        .query_row(
            "SELECT v FROM app_settings WHERE k = ?1",
            [DEVICE_KEY],
            |r| r.get(0),
        )
        .ok();
    if let Some(v) = got {
        if !v.is_empty() {
            return Ok(v);
        }
    }
    let id = generate_device_id();
    conn.execute(
        "INSERT INTO app_settings (k, v, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(k) DO UPDATE SET v = excluded.v",
        params![DEVICE_KEY, id, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(id)
}

fn current_schema_version(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COALESCE(MAX(ver), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// 生成备份包里的 `settings.json`。`device_id` 由本机库里取，不重新生成。
pub fn export_bundle(conn: &Connection) -> Result<SettingsBundle> {
    Ok(SettingsBundle {
        format: "bookshelf-settings/1".into(),
        settings_version: SETTINGS_FORMAT_VERSION,
        schema_version: current_schema_version(conn),
        exported_at: chrono::Utc::now().to_rfc3339(),
        device_id: device_id(conn)?,
        settings: get_all(conn)?,
    })
}

/// 从备份包恢复设置。`last_write_wins`：按整包覆盖本地同名键。
/// 本机 `device_id` **不覆盖**（设备身份不随备份搬家），只作为来源信息返回。
pub fn import_bundle(conn: &Connection, bundle: &SettingsBundle) -> Result<usize> {
    let items: Vec<(String, String)> = bundle
        .settings
        .iter()
        .filter(|(k, _)| k.starts_with("bookshelf."))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    set_many(conn, &items)
}

/// 兼容老备份：老包没有 settings.json，只有扁平的 `{k: v}` config.json。
pub fn import_legacy_flat(conn: &Connection, json: &str) -> Result<usize> {
    let map: BTreeMap<String, String> = serde_json::from_str(json)?;
    let items: Vec<(String, String)> = map
        .into_iter()
        .filter(|(k, _)| k.starts_with("bookshelf."))
        .collect();
    set_many(conn, &items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn
    }

    #[test]
    fn set_many_only_accepts_bookshelf_keys() {
        let conn = db();
        let items = vec![
            ("bookshelf.uiTheme".into(), "night".into()),
            ("bookshelf.reader.settings".into(), r#"{"fs":20}"#.into()),
            ("sys.device_id".into(), "hack".into()),
            ("other.key".into(), "x".into()),
        ];
        assert_eq!(set_many(&conn, &items).unwrap(), 2);
        let all = get_all(&conn).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all["bookshelf.uiTheme"], "night");
        assert!(!all.contains_key("sys.device_id"));
    }

    #[test]
    fn upsert_keeps_one_row_per_key() {
        let conn = db();
        set_many(&conn, &[("bookshelf.view".into(), "grid".into())]).unwrap();
        set_many(&conn, &[("bookshelf.view".into(), "list".into())]).unwrap();
        let all = get_all(&conn).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all["bookshelf.view"], "list");
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM app_settings WHERE k='bookshelf.view'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn device_id_is_stable_and_not_exported_as_pref() {
        let conn = db();
        let a = device_id(&conn).unwrap();
        let b = device_id(&conn).unwrap();
        assert_eq!(a, b, "同一台设备多次读取必须是同一个 ID");
        assert_eq!(a.len(), 36);
        let bundle = export_bundle(&conn).unwrap();
        assert_eq!(bundle.device_id, a);
        assert!(!bundle.settings.contains_key("sys.device_id"));
    }

    #[test]
    fn bundle_roundtrip_keeps_prefs_and_local_device() {
        let src = db();
        set_many(
            &src,
            &[
                ("bookshelf.uiTheme".into(), "eye".into()),
                ("bookshelf.view".into(), "grid".into()),
            ],
        )
        .unwrap();
        let bundle = export_bundle(&src).unwrap();
        assert_eq!(bundle.settings_version, SETTINGS_FORMAT_VERSION);
        assert_eq!(bundle.settings.len(), 2);
        assert!(!bundle.exported_at.is_empty());

        let dst = db();
        let local = device_id(&dst).unwrap();
        assert_eq!(import_bundle(&dst, &bundle).unwrap(), 2);
        assert_eq!(get_all(&dst).unwrap()["bookshelf.uiTheme"], "eye");
        assert_eq!(device_id(&dst).unwrap(), local, "恢复不能改本机身份");
    }

    #[test]
    fn legacy_flat_config_still_imports() {
        let conn = db();
        let n = import_legacy_flat(
            &conn,
            r#"{"bookshelf.view":"grid","evil":"x","bookshelf.cols":"[1,2]"}"#,
        )
        .unwrap();
        assert_eq!(n, 2);
        assert_eq!(get_all(&conn).unwrap().len(), 2);
    }
}

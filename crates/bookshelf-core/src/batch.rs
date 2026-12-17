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

use crate::db;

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
/// key → 库里所有同内容的行。
///
/// B-03：这里原来带 `LIMIT 1`，于是「同一本书存了两行」时批量操作只改到第一行，
/// 另一行的状态/收藏/标签纹丝不动 —— 界面看着改成功了，实际只改了一半。
/// 阅读进度、书签、统计三处本来就是「按 key 覆盖所有 id」，批量现在与它们对齐。
fn rows_of(conn: &Connection, keys: &[String]) -> Result<Vec<(i64, String)>> {
    let mut stmt =
        conn.prepare("SELECT id, quick_hash FROM books WHERE quick_hash = ?1 ORDER BY id")?;
    let mut out = Vec::new();
    for key in keys_of(keys) {
        let rows = stmt.query_map(rusqlite::params![key], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            out.push(row?);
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
        let mut stmt =
            tx.prepare("UPDATE books SET favorite = ?1, updated_at = ?2 WHERE id = ?3")?;
        let now = chrono::Local::now().to_rfc3339();
        let v = if value { 1 } else { 0 };
        for (id, _) in &ids {
            affected += stmt.execute(rusqlite::params![v, now, id])?;
        }
    }
    tx.commit()?;
    Ok(BatchOutcome {
        affected,
        message: format!(
            "已{} {affected} 本",
            if value { "收藏" } else { "取消收藏" }
        ),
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
        message: format!(
            "已{} {affected} 本",
            if value { "归档" } else { "取消归档" }
        ),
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
            let tag_id: i64 = match find
                .query_row(rusqlite::params![tag], |r| r.get(0))
                .optional()?
            {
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
    trash_guarded(conn, keys, trash_root, |_| Ok(()))
}

/// 在第一条数据库或文件写入前，把完整搬运计划交给调用方落盘。
/// 撤销日志写失败会中止操作，不会出现“书已搬走但没有恢复信息”的窗口。
pub fn trash_guarded<F>(
    conn: &mut Connection,
    keys: &[String],
    trash_root: &Path,
    before_write: F,
) -> Result<(BatchOutcome, Vec<TrashItem>)>
where
    F: FnOnce(&[TrashItem]) -> Result<()>,
{
    let ids: Vec<i64> = rows_of(conn, keys)?.into_iter().map(|(id, _)| id).collect();
    trash_ids_guarded(conn, &ids, trash_root, before_write)
}

/// 按**行 id** 移入回收站。重复书面板用这个：同指纹的多行共用一个 key，
/// 按 key 只会动到第一行，按 id 才能精确搬走指定那一本。
/// 按**行 id** 移入回收站。重复书面板用这个：同指纹的多行共用一个 key，
/// 按 key 只会动到第一行，按 id 才能精确搬走指定那一本。
///
/// R8 B2：顺序改成**先登记、后搬文件**。以前是先 `fs::rename` 再开事务，
/// 中途出错会留下「文件已经在回收站、库里还是 active」——用户看不到这本书，
/// 也没有任何记录能找回。现在先在一个事务里把 status 改成 trash、写一条
/// `pending` 的操作记录；搬失败的再回滚那一行，记录里标 `failed` 并带上原因。
/// 最差情况是「库里标了 trash、文件还在原地」，这是看得见、也能再搬一次的。
pub fn trash_ids(
    conn: &mut Connection,
    ids: &[i64],
    trash_root: &Path,
) -> Result<(BatchOutcome, Vec<TrashItem>)> {
    trash_ids_guarded(conn, ids, trash_root, |_| Ok(()))
}

pub fn trash_ids_guarded<F>(
    conn: &mut Connection,
    ids: &[i64],
    trash_root: &Path,
    before_write: F,
) -> Result<(BatchOutcome, Vec<TrashItem>)>
where
    F: FnOnce(&[TrashItem]) -> Result<()>,
{
    if ids.is_empty() {
        return Ok((BatchOutcome::default(), Vec::new()));
    }
    let batch = db::new_batch_id();
    let dir = trash_root.join(&batch);

    // 先只读生成完整恢复清单；回调成功前不建目录、不改数据库、不搬文件。
    let mut undo_items = Vec::with_capacity(ids.len());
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
        let name = Path::new(&from)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| key.clone());
        let to = dir
            .join(format!("{id}_{name}"))
            .to_string_lossy()
            .to_string();
        undo_items.push(TrashItem {
            id,
            key,
            from,
            to,
            status,
        });
    }
    before_write(&undo_items)?;
    fs::create_dir_all(&dir).context("回收站目录建不出来")?;

    // 再按 id 取行，算好每本的目标路径（同名不同路径的加 id 前缀，避免批次目录撞名）
    struct Plan {
        id: i64,
        key: String,
        from: String,
        to: String,
        status: String,
        item_id: i64,
    }
    let now = chrono::Local::now().to_rfc3339();
    let mut plans: Vec<Plan> = Vec::new();
    {
        let tx = conn.transaction()?;
        for &id in ids {
            let (from, status, key) = tx.query_row(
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
            let name = Path::new(&from)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| key.clone());
            let to = dir
                .join(format!("{id}_{name}"))
                .to_string_lossy()
                .to_string();
            let tdir = dir.to_string_lossy().to_string();
            let tname = format!("{id}_{name}");
            tx.execute(
                "UPDATE books SET status = 'trash', updated_at = ?1 WHERE id = ?2",
                rusqlite::params![now, id],
            )?;
            let item_id = db::log_item(
                &tx,
                &db::ItemLog {
                    book_id: id,
                    source_path: &from,
                    target_dir: &tdir,
                    target_name: &tname,
                    target_path: &to,
                    action: "trash",
                    result: "pending",
                    message: None,
                    batch_id: &batch,
                },
            )?;
            plans.push(Plan {
                id,
                key,
                from,
                to,
                status,
                item_id,
            });
        }
        tx.commit()?;
    }

    // 再搬文件。失败的把那行改回去，并在操作记录里写原因。
    let mut items: Vec<TrashItem> = Vec::new();
    let mut failed = 0usize;
    for p in plans {
        match crate::fsmove::move_file(Path::new(&p.from), Path::new(&p.to)) {
            Ok(()) => {
                db::set_item_result(conn, p.item_id, "ok", None)?;
                items.push(TrashItem {
                    id: p.id,
                    key: p.key,
                    from: p.from,
                    to: p.to,
                    status: p.status,
                });
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let _ = db::set_item_result(conn, p.item_id, "failed", Some(&msg));
                let _ = conn.execute(
                    "UPDATE books SET status = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![
                        if p.status.is_empty() {
                            "active"
                        } else {
                            p.status.as_str()
                        },
                        now,
                        p.id
                    ],
                );
                failed += 1;
            }
        }
    }

    let _ = db::log_task(
        conn,
        if failed > 0 { "warn" } else { "info" },
        "trash",
        None,
        &format!(
            "移入回收站 {} 本，失败 {} 本（批次 {batch}）",
            items.len(),
            failed
        ),
    );

    let affected = items.len();
    let mut message = format!("已移入回收站 {affected} 本");
    if failed > 0 {
        message.push_str(&format!("，{failed} 本搬不动（已在库里复原）"));
    }
    Ok((BatchOutcome { affected, message }, items))
}

/// 回收站撤销：文件搬回原位置，库里复原 status。
///
/// R8 B2：搬回同样走 `fsmove::move_file`（跨盘也能搬），成功/失败都写一条
/// `untrash` 操作记录；失败会带原因回到界面上，不再只 `eprintln`。
pub fn untrash(conn: &mut Connection, items: &[TrashItem]) -> Result<BatchOutcome> {
    untrash_with_remaining(conn, items).map(|(out, _)| out)
}

/// 返回尚未恢复的项目，调用方可把它们留在撤销日志里，重启后继续。
pub fn untrash_with_remaining(
    conn: &mut Connection,
    items: &[TrashItem],
) -> Result<(BatchOutcome, Vec<TrashItem>)> {
    let mut back = 0usize;
    let mut failed = 0usize;
    let mut remaining = Vec::new();
    let batch = db::new_batch_id();
    let mut notes: Vec<String> = Vec::new();

    let mut restored: Vec<&TrashItem> = Vec::new();
    for it in items {
        let src = PathBuf::from(&it.to);
        let dst = PathBuf::from(&it.from);
        let id = if it.id > 0 {
            it.id
        } else {
            locate_id(conn, &it.key)?
        };
        let log = |result: &str, msg: Option<&str>| {
            let _ = db::log_item(
                conn,
                &db::ItemLog {
                    book_id: id,
                    source_path: &it.to,
                    target_dir: dst
                        .parent()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default()
                        .as_str(),
                    target_name: dst
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default()
                        .as_str(),
                    target_path: &it.from,
                    action: "untrash",
                    result,
                    message: msg,
                    batch_id: &batch,
                },
            );
        };
        if !src.exists() {
            if dst.is_file() {
                // 上次已经搬回、但数据库提交前中断：本次只补数据库状态。
                restored.push(it);
                back += 1;
                log("ok", Some("文件已在原位置，补写数据库状态"));
                continue;
            }
            log("failed", Some("回收站里已经找不到这个文件"));
            notes.push(format!("{}：回收站里没有这个文件", it.key));
            remaining.push(it.clone());
            failed += 1;
            continue;
        }
        match crate::fsmove::move_file(&src, &dst) {
            Ok(()) => {
                log("ok", None);
                restored.push(it);
                back += 1;
            }
            Err(e) => {
                let msg = format!("{e:#}");
                log("failed", Some(&msg));
                notes.push(format!("{}：{msg}", it.key));
                remaining.push(it.clone());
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
                // 3.5：老撤销记录没有 id 时，按 key 覆盖全部同内容副本，不只首行
                let ids = if it.id > 0 {
                    vec![it.id]
                } else {
                    locate_ids(&tx, &it.key)?
                };
                for id in ids {
                    stmt.execute(rusqlite::params![status, now, id])?;
                }
            }
        }
        tx.commit()?;
    }

    let mut message = format!("已从回收站恢复 {back} 本");
    if failed > 0 {
        message.push_str(&format!("，{failed} 本没搬回来"));
        if let Some(first) = notes.first() {
            message.push_str(&format!("（例：{first}）"));
        }
    }
    let _ = db::log_task(
        conn,
        if failed > 0 { "warn" } else { "info" },
        "untrash",
        None,
        &format!("从回收站恢复 {back} 本，失败 {failed} 本（批次 {batch}）"),
    );
    Ok((
        BatchOutcome {
            affected: back,
            message,
        },
        remaining,
    ))
}

fn locate_id(conn: &Connection, key: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT id FROM books WHERE quick_hash = ?1 ORDER BY id LIMIT 1",
        rusqlite::params![key],
        |r| r.get(0),
    )?)
}

/// 3.5：老撤销记录（id<=0）按 key 兜底时，必须覆盖**全部**同内容副本，
/// 不能只取首行——否则「两行分别导入的同内容书」撤销时只恢复一行。
/// 新记录的 snapshot 每条都带真实 id，走不到这里；判同 / 批量主路径仍由 rows_of 覆盖全部。
fn locate_ids(conn: &Connection, key: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM books WHERE quick_hash = ?1 ORDER BY id")?;
    let ids = stmt
        .query_map(rusqlite::params![key], |r| r.get::<_, i64>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(ids)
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
                    file_path = ?4,
                    status = CASE WHEN ?6 = '' THEN status ELSE ?6 END
              WHERE id = ?5",
        )?;
        // 3.5：老快照展开到多副本时只恢复状态类字段，保留每行各自的 file_path
        // （老记录只有一个 file_path，写全部行会触发 UNIQUE 约束）
        let mut upd_legacy = tx.prepare(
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
            // 3.5：老撤销快照没有 id 时，按 key 覆盖全部同内容副本，不只首行
            if s.id > 0 {
                affected += upd.execute(rusqlite::params![
                    s.read_state,
                    if s.favorite { 1 } else { 0 },
                    now,
                    s.file_path,
                    s.id,
                    s.status
                ])?;
                clear.execute(rusqlite::params![s.id])?;
                let id = s.id;
                for tag in &s.tags {
                    let tag_id: i64 = match find_tag
                        .query_row(rusqlite::params![tag], |r| r.get(0))
                        .optional()?
                    {
                        Some(tid) => tid,
                        None => {
                            insert_tag.execute(rusqlite::params![tag])?;
                            find_tag.query_row(rusqlite::params![tag], |r| r.get(0))?
                        }
                    };
                    link.execute(rusqlite::params![id, tag_id])?;
                }
                continue;
            }
            let ids = locate_ids(&tx, &s.key)?;
            for id in ids {
                affected += upd_legacy.execute(rusqlite::params![
                    s.read_state,
                    if s.favorite { 1 } else { 0 },
                    now,
                    id,
                    s.status
                ])?;

                clear.execute(rusqlite::params![id])?;
                for tag in &s.tags {
                    let tag_id: i64 = match find_tag
                        .query_row(rusqlite::params![tag], |r| r.get(0))
                        .optional()?
                    {
                        Some(tid) => tid,
                        None => {
                            insert_tag.execute(rusqlite::params![tag])?;
                            find_tag.query_row(rusqlite::params![tag], |r| r.get(0))?
                        }
                    };
                    link.execute(rusqlite::params![id, tag_id])?;
                }
            } // 3.5：闭合 for id in ids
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
        // 同一本的两个重复行（共用 quick_hash）：批量要一起改（B-03）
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
        assert_eq!(snaps.len(), 3, "同 key 的两行都要进快照，撤销才彻底");
        assert_eq!(snaps.len(), rows_of(&conn, &keys).unwrap().len());

        let out = set_read_state(&mut conn, &keys, "finished").unwrap();
        assert_eq!(out.affected, 3);
        let rows = crate::db::query_books(&conn, &crate::db::BookFilter::default(), -1).unwrap();
        assert_eq!(
            rows.iter().filter(|r| r.read_state == "finished").count(),
            3,
            "同一本的副本一起改"
        );
        let dup_state: String = conn
            .query_row(
                "SELECT read_state FROM books WHERE file_path = 'C:/dup.epub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            dup_state, "finished",
            "同内容副本要跟着改，否则界面只改一半"
        );

        let id = locate_id(&conn, "k1").unwrap();
        conn.execute(
            "UPDATE books SET file_path = 'C:/moved.epub' WHERE id = ?1",
            [id],
        )
        .unwrap();
        let undo = restore(&mut conn, &snaps).unwrap();
        assert_eq!(undo.affected, 3);
        let restored_path: String = conn
            .query_row("SELECT file_path FROM books WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(restored_path, "C:/k1.epub", "撤销必须同时恢复文件路径");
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
        assert_eq!(out.affected, 4, "2 个标签 × 2 行（同本副本一起打）");
        // 重复加同一个标签不应重复计数
        let again = add_tags(&mut conn, &keys, "古典").unwrap();
        assert_eq!(again.affected, 0);

        let id = locate_id(&conn, "k1").unwrap();
        assert_eq!(
            tags_of_id(&conn, id).unwrap(),
            vec!["古典".to_string(), "小说".to_string()]
        );

        restore(&mut conn, &snaps).unwrap();
        assert!(tags_of_id(&conn, id).unwrap().is_empty());
    }

    #[test]
    fn trash_marks_rows_and_untrash_restores() {
        let mut conn = mem_db();
        seed(&mut conn);
        let dir = std::env::temp_dir().join(format!("bookshelf-trash-{}", std::process::id()));
        let file =
            std::env::temp_dir().join(format!("bookshelf-trash-{}-a.epub", std::process::id()));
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
            .query_row(
                "SELECT status FROM books WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "active");

        // R8 B2：两次搬运都要落操作日志，且能按批次读回来做撤销
        let trash_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_items WHERE action = 'trash' AND result = 'ok'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(trash_rows, 1, "进回收站要记一行 ok");
        let untrash_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_items WHERE action = 'untrash' AND result = 'ok'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(untrash_rows, 1, "搬回来也要记一行");
        let tasks: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_log", [], |r| r.get(0))
            .unwrap();
        assert!(tasks >= 2, "任务日志要写下 trash/untrash，实际 {tasks}");

        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trash_failure_rolls_status_back_and_logs_reason() {
        let mut conn = mem_db();
        seed(&mut conn);
        let dir = std::env::temp_dir().join(format!("bookshelf-trash-miss-{}", std::process::id()));
        let id = locate_id(&conn, "k1").unwrap();
        // 库里指向一个不存在的文件：以前会静静跳过，库里还留着 active，什么都没记
        conn.execute(
            "UPDATE books SET file_path = 'C:/definitely-missing.epub' WHERE id = ?1",
            rusqlite::params![id],
        )
        .unwrap();
        let (out, items) = trash(&mut conn, &["k1".to_string()], &dir).unwrap();
        assert_eq!(out.affected, 0);
        assert!(items.is_empty());
        assert!(out.message.contains("搬不动"), "{}", out.message);

        let status: String = conn
            .query_row(
                "SELECT status FROM books WHERE id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "active", "搬失败必须把库里改回去");

        let (result, msg): (String, Option<String>) = conn
            .query_row(
                "SELECT result, message FROM library_items WHERE action = 'trash'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(result, "failed");
        assert!(msg.unwrap().contains("missing"), "失败原因要留在表里");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_log_failure_has_zero_side_effects() {
        let mut conn = mem_db();
        seed(&mut conn);
        let dir =
            std::env::temp_dir().join(format!("bookshelf-trash-guard-{}", std::process::id()));
        let file =
            std::env::temp_dir().join(format!("bookshelf-trash-guard-{}.epub", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::write(&file, b"original").unwrap();
        let id = locate_id(&conn, "k1").unwrap();
        conn.execute(
            "UPDATE books SET file_path = ?1 WHERE id = ?2",
            rusqlite::params![file.to_string_lossy().to_string(), id],
        )
        .unwrap();

        let err = trash_guarded(&mut conn, &["k1".to_string()], &dir, |_| {
            Err(anyhow::anyhow!("undo disk full"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("undo disk full"));
        assert_eq!(std::fs::read(&file).unwrap(), b"original");
        assert!(!dir.exists(), "日志失败前连回收站目录都不应创建");
        let status: String = conn
            .query_row("SELECT status FROM books WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(status, "active");
        let logs: i64 = conn
            .query_row("SELECT COUNT(*) FROM library_items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(logs, 0, "日志失败不能留下数据库操作记录");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn locate_ids_and_legacy_restore_cover_all_copies() {
        let mut conn = mem_db();
        seed(&mut conn);
        // 老撤销快照：id=0，同 key 两行都应被 locate_ids 命中
        let ids = locate_ids(&conn, "k1").unwrap();
        assert_eq!(ids.len(), 2, "同内容两副本 id 都要定位到");
        // 先把两行都改成 finished
        super::set_read_state(&mut conn, &["k1".to_string()], "finished").unwrap();
        let legacy = BookSnapshot {
            id: 0, // 老记录没 id
            key: "k1".into(),
            read_state: "unread".into(),
            favorite: false,
            tags: vec![],
            file_path: "C:/k1.epub".into(),
            status: "active".into(),
        };
        let out = restore(&mut conn, &[legacy]).unwrap();
        assert!(out.affected >= 2, "老快照撤销要覆盖全部副本，不只首行");
        let unread: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM books WHERE quick_hash='k1' AND read_state='unread'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(unread, 2, "两行副本都要恢复成 unread");
    }
}

//! SQLite 访问层。
//!
//! 两条硬约束：
//! 1. **默认只读**：未显式指定 `--db` 时绝不写用户库。
//!    写入必须由用户显式发起。
//! 2. **表结构 v5**：字段名、默认值、索引全部与 v5 基准一致，
//!    保证历史数据可读。

use anyhow::{Context, Result};
use pinyin::ToPinyin;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 数据库结构版本。v15 = 书库级全文搜索：`book_text`（纯文本真源）+ `book_fts`（FTS5 trigram）（0.2.12）；
/// v14 = 阅读位置 / 书签 / 笔记的 `locator_json` 列幂等兜底（0.2.11）；
/// v12 = 老库 `bookmarks` 补 `color` / `kind`（0.2.7 书签闭环）；
/// v11 = 书库视图模块：books 增 `category`（分类）与 `toread`（待读标记）；
/// v10 = 元数据清洗留原值 `original_*`（0.1.85）；
/// v9 = 书库目录落库 `library_roots`（0.1.74）；
/// v8 = 设置可同步化：`app_settings` 补 `updated_at` 并播种 device_id（0.1.73）。
pub const SCHEMA_VERSION: i64 = 17;

/// 打开后立刻要设的连接参数。读写库与只读库都要一致——
/// 只读库以前不设 `busy_timeout`，另一个进程正在写时直接 `database is locked` 报错。
///
/// 0.2.10：等待上限从 5000ms 调到 2000ms。等锁发生在主线程时，5 秒正好撞上 Windows 的
/// 「未响应」判定（启动后 5 秒卡死就是这么被记录下来的）；本地 SQLite 的正常写入
/// 远用不到 2 秒，超过就直接报“数据库被占用”，不再让界面干等。
fn apply_pragmas(conn: &Connection, writable: bool) -> Result<()> {
    conn.pragma_update(None, "busy_timeout", 2000_i64)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    if writable {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(friendly)?;
        // 崩溃时最多丢最后一个事务，换来每次写少一次磁盘同步
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    Ok(())
}

/// 迁移期默认：只读打开。
pub fn open_readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("只读打开数据库失败: {}", path.display()))?;
    apply_pragmas(&conn, false)?;
    Ok(conn)
}

/// 把 SQLite 的常见英文错误翻成人话（R8 B1）。其余错误原样带上。
///
/// 为什么要翻译：`attempt to write a readonly database` 出现在界面提示里，
/// 用户第一反应是「程序坏了」，而实际原因多半是文件属性或权限。
pub fn friendly(e: rusqlite::Error) -> anyhow::Error {
    let s = e.to_string();
    if s.contains("readonly") {
        return anyhow::anyhow!(
            "数据库是只读的（检查 library.db 的文件属性，或它所在磁盘/目录的权限）"
        );
    }
    if s.contains("database is locked") || s.contains("database table is locked") {
        return anyhow::anyhow!("数据库被别的进程占着（先关掉另一个书格窗口再试）");
    }
    if s.contains("disk I/O error") {
        return anyhow::anyhow!("磁盘读写失败（可能是磁盘满、掉盘或权限不足）");
    }
    if s.contains("no such column") {
        return anyhow::anyhow!("数据库文件可能来自旧版本，请重新扫描书库或恢复备份");
    }
    e.into()
}

/// 新客户端自有库用可写打开；迁移期只在临时目录/测试里使用。
///
/// 0.2.10：不再静默新建空库——文件不存在即报错，由上层决定是首次安装建库还是旧目录切换，
/// 避免在漂移后的错误路径上静默生成一个"全新的空书库"。
pub fn open_readwrite(path: &Path) -> Result<Connection> {
    if !path.exists() {
        return Err(anyhow::anyhow!("库文件不存在: {}", path.display()));
    }
    open_readwrite_create(path)
}

/// 明确允许创建的可写打开：仅首次安装建库 / 结构迁移 / 测试使用。
/// 正常业务命令请用 [`open_readwrite`]，不要在错误路径上静默生成空库。
pub fn open_readwrite_create(path: &Path) -> Result<Connection> {
    let conn =
        Connection::open(path).with_context(|| format!("打开数据库失败: {}", path.display()))?;
    apply_pragmas(&conn, true)?;
    // 老库不会因为 CREATE TABLE IF NOT EXISTS 长出新列，每次可写打开顺手补一次（幂等、开销可忽略）。
    // R8 B1：以前是 `let _ =`，迁移失败被吞掉，后续命令就在半新半旧的表结构上跑。
    // R8 B3：改走 MIGRATIONS 版本链，升级前先备份一份库文件。
    migrate(&conn).with_context(|| format!("数据库结构迁移失败: {}", path.display()))?;
    Ok(conn)
}

/// 一次结构迁移：版本号 + 该版本的升级动作。
///
/// 以前只有「`SCHEMA_VERSION` 常量 + `INSERT OR REPLACE`」，等于没有版本概念：
/// 老库打开时无法知道它是从哪一版升上来的，只能靠一堆 `ensure_column` 硬补；
/// 升到一半失败也没有回退点。
///
/// 现在的约定：
/// - 每一步**必须幂等**（`CREATE ... IF NOT EXISTS` / `ensure_column`），重跑不会出错；
/// - 每步包在 `SAVEPOINT` 里，失败回滚该步并报出「升级到结构 vN 失败」；
/// - 版本只增不降，`schema_version` 记下走过的每一版。
type MigrationStep = (i64, fn(&Connection) -> Result<()>);

/// 从 v1 到 v6 的升级链。历史 v2–v5 的实际差异只有 `reading_sessions.auto` 一列，
/// 其余靠 v1 的全量 DDL 幂等补齐，所以中间几版是空步骤（占位，保持版本号连续）。
pub const MIGRATIONS: &[MigrationStep] = &[
    (1, m_v1_base_schema),
    (2, m_v2_reading_session_auto),
    (3, m_v3_noop),
    (4, m_v4_noop),
    (5, m_v5_noop),
    (6, m_v6_indexes),
    (7, m_v7_norm_paths),
    (8, m_v8_settings),
    (9, m_v9_library_roots),
    (10, m_v10_original_meta),
    (11, m_v11_book_category_toread),
    (12, m_v12_bookmark_kind_color),
    (13, m_v13_book_translator),
    (14, m_v14_locator_columns),
    (15, m_v15_fulltext),
    (16, m_v16_dictionaries),
    (17, m_v17_dict_kind_builtin),
];

/// v17（0.2.12 功能4）：词典注册表加 `kind`（pronunciation/definition/translation）与
/// `builtin`（内置词典标记，默认可禁用不可删）。幂等补列，老库重跑无副作用。
fn m_v17_dict_kind_builtin(conn: &Connection) -> Result<()> {
    ensure_column(
        conn,
        "dictionaries",
        "kind",
        "TEXT NOT NULL DEFAULT 'definition'",
    )?;
    ensure_column(
        conn,
        "dictionaries",
        "builtin",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    Ok(())
}

/// v16（0.2.12）：离线词典注册表。每本导入的词典一行，文件本体落在
/// `data_dir/dicts/<name>/`，这里只存元数据（格式 / 路径 / 词条数 / 启用）。
/// `IF NOT EXISTS`，重跑无副作用；新建库的 `init_schema` 也建一次。
fn m_v16_dictionaries(conn: &Connection) -> Result<()> {
    ensure_dictionaries_table(conn)
}

/// 幂等建词典注册表（迁移与新建库共用）。
pub fn ensure_dictionaries_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS dictionaries(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            format TEXT NOT NULL,
            dir_path TEXT NOT NULL,
            entry_count INTEGER NOT NULL DEFAULT 0,
            enabled INTEGER NOT NULL DEFAULT 1,
            kind TEXT NOT NULL DEFAULT 'definition',
            builtin INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );",
    )?;
    Ok(())
}

/// v15（0.2.12）：书库级全文搜索的两张表。`book_text` 是纯文本真源，`book_fts` 是 FTS5 trigram 派生索引；
/// 都 `IF NOT EXISTS`，重跑无副作用。DDL 本体在 `fulltext::ensure_tables`，新建库的 `init_schema` 也调它。
fn m_v15_fulltext(conn: &Connection) -> Result<()> {
    crate::fulltext::ensure_tables(conn)
}

/// v14（0.2.11）：阅读位置 / 书签 / 笔记的 CFI 都存在 `locator_json` 里。
/// v5 基准的两张表本来就有这一列，这里只是幂等兜底：极老的库（Python 1.1.x 直转）
/// 或被手工改过结构的库缺列时补上；`ensure_column` 先查 `PRAGMA table_info`，
/// 已存在就什么都不做，失败直接报错由 `migrate` 回滚。
fn m_v14_locator_columns(conn: &Connection) -> Result<()> {
    ensure_column(conn, "reading_state", "locator_json", "TEXT")?;
    ensure_column(
        conn,
        "bookmarks",
        "locator_json",
        "TEXT NOT NULL DEFAULT '{}'",
    )?;
    Ok(())
}

/// v13（0.2.10）：books 加 `translator` 列，版权页/扉页「译」单独存，老库补空。
fn m_v13_book_translator(conn: &Connection) -> Result<()> {
    ensure_column(conn, "books", "translator", "TEXT")?;
    // v14（0.2.11）：CFI 定位列幂等兜底（与 m_v14_locator_columns 同一组）
    m_v14_locator_columns(conn)?;
    Ok(())
}

/// v12：v5 基准的 `bookmarks` 表没有 `color` / `kind` 两列，
/// 而书签列表查询用 `COALESCE(color, ...)` / `COALESCE(kind, ...)`，缺列会直接报
/// `no such column: kind`。按幂等补列模式补齐，老库打开即可读写。
fn m_v12_bookmark_kind_color(conn: &Connection) -> Result<()> {
    ensure_column(conn, "bookmarks", "color", "TEXT DEFAULT '#ffe08a'")?;
    ensure_column(conn, "bookmarks", "kind", "TEXT DEFAULT 'bookmark'")?;
    Ok(())
}

/// v11：书库视图模块（0.2.1）—— 分类与待读清单都落到 books 自己的列上，
/// 不再用「标签第一项」「未读且无进度」这类推导口径。
fn m_v11_book_category_toread(conn: &Connection) -> Result<()> {
    ensure_column(conn, "books", "category", "TEXT NOT NULL DEFAULT '未分类'")?;
    ensure_column(conn, "books", "toread", "INTEGER NOT NULL DEFAULT 0")?;
    conn.execute_batch("CREATE INDEX IF NOT EXISTS ix_books_category ON books(category);")?;
    Ok(())
}

fn m_v1_base_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(DDL).map_err(friendly)?;
    // 0.1.74：书库目录表的 DDL 只在 roots::DDL 里写一份，全新库顺手建好，
    // 老库由 m_v9_library_roots 补。两处共用同一个 ensure_table，不会漂移。
    crate::roots::ensure_table(conn)
}

fn m_v2_reading_session_auto(conn: &Connection) -> Result<()> {
    ensure_column(
        conn,
        "reading_sessions",
        "auto",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    Ok(())
}

fn m_v3_noop(_conn: &Connection) -> Result<()> {
    Ok(())
}

fn m_v4_noop(_conn: &Connection) -> Result<()> {
    Ok(())
}

fn m_v5_noop(_conn: &Connection) -> Result<()> {
    Ok(())
}

/// v6：补索引。`quick_hash` 是几乎所有单本查询的入口却一直没索引；
/// 首页固定的 `ORDER BY COALESCE(updated_at, added_at) DESC` 也没法用普通索引。
fn m_v6_indexes(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS ix_books_quick_hash ON books(quick_hash);
         CREATE INDEX IF NOT EXISTS ix_books_sort
           ON books(COALESCE(updated_at, added_at) DESC);
         CREATE INDEX IF NOT EXISTS ix_books_favorite ON books(favorite);",
    )?;
    Ok(())
}

/// v7：路径归一 + 合并「同一个文件被存成两行」的历史重复。
///
/// 老库里同一个目录的两种写法（`E:/书库` 与 `E:\书库`、`e:` 与 `E:`、
/// 带 `\\?\` 前缀与不带）会各占一行。归一之后这些行会撞上 `file_path` 的
/// UNIQUE 约束，所以顺序必须是：先把子表挂到留下的那一行上 → 删掉多余行 →
/// 最后改留下的那行的路径。
///
/// 留哪一行：置信度高 > 文件大小非零 > id 小（先入库的）。子表按「有就合、没有就搬」处理，
/// 阅读进度取较大值（只进不退）。
fn m_v7_norm_paths(conn: &Connection) -> Result<()> {
    // Python 时代的老库和测试里手搓的库不一定有 `confidence` / `file_size`，
    // 先问表里有什么列，再拼 SELECT —— 不能假设列齐全。
    let mut cols: Vec<String> = Vec::new();
    {
        let mut st = conn.prepare("PRAGMA table_info(books)")?;
        for c in st.query_map([], |r| r.get::<_, String>(1))?.flatten() {
            cols.push(c);
        }
    }
    let has_col = |name: &str| cols.iter().any(|c| c == name);
    let (conf, size) = (
        if has_col("confidence") {
            "COALESCE(confidence, 0)"
        } else {
            "0"
        },
        if has_col("file_size") {
            "COALESCE(file_size, 0)"
        } else {
            "0"
        },
    );

    let mut stmt = conn.prepare(&format!(
        "SELECT id, file_path, {conf}, {size} FROM books ORDER BY id"
    ))?;
    let rows: Vec<(i64, String, f64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<std::result::Result<_, _>>()?;
    drop(stmt);

    let mut groups: std::collections::BTreeMap<String, Vec<(i64, f64, i64)>> = Default::default();
    for (id, path, conf, size) in rows {
        groups
            .entry(crate::platform::norm_key(&path))
            .or_default()
            .push((id, conf, size));
    }

    let has_table = |name: &str| -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
            > 0
    };

    for (path, mut group) in groups {
        group.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| (b.2 > 0).cmp(&(a.2 > 0)))
                .then_with(|| a.0.cmp(&b.0))
        });
        let keep = group[0].0;

        for dup in group.iter().skip(1).map(|r| r.0) {
            // 阅读进度：保留两条里更靠后的那一份
            if has_table("reading_state") {
                let has_keep: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM reading_state WHERE book_id = ?1",
                    [keep],
                    |r| r.get(0),
                )?;
                if has_keep > 0 {
                    conn.execute(
                        "UPDATE reading_state SET
                             percent       = MAX(COALESCE(percent, 0),
                                                COALESCE((SELECT percent FROM reading_state WHERE book_id = ?2), 0)),
                             total_seconds = MAX(COALESCE(total_seconds, 0),
                                                COALESCE((SELECT total_seconds FROM reading_state WHERE book_id = ?2), 0)),
                             locator_json  = COALESCE(locator_json,
                                                (SELECT locator_json FROM reading_state WHERE book_id = ?2)),
                             last_read_at  = COALESCE(last_read_at,
                                                (SELECT last_read_at FROM reading_state WHERE book_id = ?2))
                           WHERE book_id = ?1",
                        [keep, dup],
                    )?;
                    conn.execute("DELETE FROM reading_state WHERE book_id = ?1", [dup])?;
                } else {
                    conn.execute(
                        "UPDATE reading_state SET book_id = ?1 WHERE book_id = ?2",
                        [keep, dup],
                    )?;
                }
            }
            for table in ["reading_sessions", "bookmarks", "library_items"] {
                if has_table(table) {
                    conn.execute(
                        &format!("UPDATE {table} SET book_id = ?1 WHERE book_id = ?2"),
                        [keep, dup],
                    )?;
                }
            }
            if has_table("book_tags") {
                conn.execute(
                    "INSERT OR IGNORE INTO book_tags(book_id, tag_id)
                     SELECT ?1, tag_id FROM book_tags WHERE book_id = ?2",
                    [keep, dup],
                )?;
                conn.execute("DELETE FROM book_tags WHERE book_id = ?1", [dup])?;
            }
            if has_table("task_log") {
                conn.execute(
                    "UPDATE task_log SET book_id = ?1 WHERE book_id = ?2",
                    [keep, dup],
                )?;
            }
            // 0.2.12：合并重复书时正文与全文索引一并清掉。v7 阶段老库可能还没建
            // 这两张表（v15 才建），先查存在再清，避免迁移链在老库上报错。
            if has_col("quick_hash") && has_table("book_text") && has_table("book_fts") {
                let dup_key: Option<String> = conn
                    .query_row("SELECT quick_hash FROM books WHERE id = ?1", [dup], |r| {
                        r.get(0)
                    })
                    .optional()?;
                if let Some(k) = dup_key {
                    crate::fulltext::drop_book(conn, &k)?;
                }
            }
            conn.execute("DELETE FROM books WHERE id = ?1", [dup])?;
        }

        conn.execute(
            "UPDATE books SET file_path = ?1 WHERE id = ?2",
            (&path, keep),
        )?;
    }

    // 最近打开表自带路径列，顺手统一写法
    if has_table("recent_opens") {
        let mut stmt = conn.prepare("SELECT quick_hash, file_path FROM recent_opens")?;
        let pairs: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        drop(stmt);
        for (key, p) in pairs {
            let n = crate::platform::norm_key(&p);
            if n != p {
                conn.execute(
                    "UPDATE recent_opens SET file_path = ?1 WHERE quick_hash = ?2",
                    (&n, &key),
                )?;
            }
        }
    }

    Ok(())
}

/// v8（0.1.73 / P1 数据可同步化）：让 `app_settings` 成为可持久的设置表。
///
/// DDL 早就有这张表，但 Python 时代的老库可能只有 `(k, v)` 两列；`set_many`
/// 写 `updated_at`，缺列会直接报错。顺手播种 `device_id`，这样每个备份包
/// 从第一次打开起就有稳定来源标识，不用等用户手动备份一次才生成。
fn m_v8_settings(conn: &Connection) -> Result<()> {
    crate::settings::ensure_table(conn)?;
    ensure_column(conn, "app_settings", "updated_at", "TEXT")?;
    let _ = crate::settings::device_id(conn)?;
    Ok(())
}

/// v9（0.1.74）：书库目录落库。新库在 m_v1 已经建表，这里补老库；
/// 顺手把 0.1.73 镜像进 `app_settings` 的 `bookshelf.roots` / `bookshelf.root`
/// 一次性灌进来——只在表为空时灌，不覆盖用户后来做的命名。
fn m_v9_library_roots(conn: &Connection) -> Result<()> {
    crate::roots::ensure_table(conn)?;
    let paths = crate::roots::legacy_paths_from_settings(conn);
    if !paths.is_empty() {
        let _ = crate::roots::import_legacy(conn, &paths)?;
    }
    Ok(())
}

/// v10（0.1.85）：元数据清洗前留一份原值，界面可查看 / 一键恢复。
/// 清洗只改数据库副本，绝不回写电子书文件。
fn m_v10_original_meta(conn: &Connection) -> Result<()> {
    ensure_column(conn, "books", "original_title", "TEXT")?;
    ensure_column(conn, "books", "original_intro", "TEXT")?;
    ensure_column(conn, "books", "original_publisher", "TEXT")?;
    Ok(())
}

/// 增量结构迁移：按版本链把库补到 `SCHEMA_VERSION`，真升级前先备份。
pub fn migrate(conn: &Connection) -> Result<()> {
    let cur = schema_version(conn)?;
    if cur >= SCHEMA_VERSION {
        return Ok(());
    }
    // cur == 0 表示这张库连 schema_version 都没有（Python 时代的库）：
    // 没有「原来那一版」可回退，备份也没意义，直接按链补。
    if cur > 0 {
        backup_before_migrate(conn, cur)?;
    }
    for (ver, step) in MIGRATIONS {
        if *ver <= cur {
            continue;
        }
        conn.execute_batch("SAVEPOINT bs_migrate")?;
        let done = step(conn).and_then(|()| {
            conn.execute(
                "INSERT OR REPLACE INTO schema_version(ver, applied_at) VALUES (?1, ?2)",
                (*ver, chrono::Utc::now().to_rfc3339()),
            )?;
            Ok(())
        });
        match done {
            Ok(()) => conn.execute_batch("RELEASE bs_migrate")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK TO bs_migrate; RELEASE bs_migrate");
                return Err(e).with_context(|| format!("升级到结构 v{ver} 失败"));
            }
        }
    }
    Ok(())
}

/// 升级前把库文件复制一份：`library.db.bak-v5-20261205-231500`，只留最近 3 份。
///
/// 为什么必须先 checkpoint：WAL 模式下最近的写入还在 `-wal` 文件里，
/// 只复制主库会拿到一个「数据停在半小时前」的备份。
fn backup_before_migrate(conn: &Connection, from_ver: i64) -> Result<()> {
    let Some(raw) = conn.path() else {
        return Ok(());
    };
    // 内存库（测试）没有文件可备份
    if raw.trim().is_empty() {
        return Ok(());
    }
    let path = Path::new(raw);
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let Some(name) = path.file_name().map(|s| s.to_string_lossy().to_string()) else {
        return Ok(());
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = dir.join(format!("{name}.bak-v{from_ver}-{stamp}"));
    std::fs::copy(path, &dest)
        .with_context(|| format!("升级前备份数据库失败（{}）", dest.display()))?;
    prune_migration_backups(dir, &name, 3);
    Ok(())
}

fn prune_migration_backups(dir: &Path, base_name: &str, keep: usize) {
    let prefix = format!("{base_name}.bak-v");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut found: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let fname = ent.file_name().to_string_lossy().to_string();
        if !fname.starts_with(&prefix) {
            continue;
        }
        let t = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        found.push((t, ent.path()));
    }
    if found.len() <= keep {
        return;
    }
    found.sort_by_key(|(t, _)| *t);
    let extra = found.len() - keep;
    for (_, p) in found.into_iter().take(extra) {
        let _ = std::fs::remove_file(p);
    }
}

/// R7 B4-03：一条「最近打开」记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentOpen {
    pub quick_hash: String,
    pub file_path: String,
    pub title: String,
    pub author: String,
    pub format: String,
    pub opened_at: String,
    pub opens: i64,
}

/// 打开一本书时记一笔：同 key 只更新时间与次数，把位置顶上去。
pub fn recent_touch(
    conn: &Connection,
    quick_hash: &str,
    file_path: &str,
    title: &str,
    author: &str,
    format: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO recent_opens (quick_hash, file_path, title, author, format, opened_at, opens)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)
         ON CONFLICT(quick_hash) DO UPDATE SET
           file_path = excluded.file_path,
           title     = CASE WHEN excluded.title  <> '' THEN excluded.title  ELSE recent_opens.title  END,
           author    = CASE WHEN excluded.author <> '' THEN excluded.author ELSE recent_opens.author END,
           format    = excluded.format,
           opened_at = excluded.opened_at,
           opens     = recent_opens.opens + 1",
        (
            quick_hash,
            file_path,
            title,
            author,
            format,
            chrono::Utc::now().to_rfc3339(),
        ),
    )?;
    // 只留最近 60 条，别让这张表无限长
    conn.execute(
        "DELETE FROM recent_opens WHERE quick_hash NOT IN (
           SELECT quick_hash FROM recent_opens ORDER BY opened_at DESC LIMIT 60
         )",
        [],
    )?;
    Ok(())
}

/// 最近打开列表，时间倒序。
pub fn recent_list(conn: &Connection, limit: usize) -> Result<Vec<RecentOpen>> {
    let mut stmt = conn.prepare(
        "SELECT quick_hash, file_path, COALESCE(title,''), COALESCE(author,''),
                COALESCE(format,''), COALESCE(opened_at,''), opens
           FROM recent_opens ORDER BY opened_at DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], |r| {
            Ok(RecentOpen {
                quick_hash: r.get(0)?,
                file_path: r.get(1)?,
                title: r.get(2)?,
                author: r.get(3)?,
                format: r.get(4)?,
                opened_at: r.get(5)?,
                opens: r.get(6)?,
            })
        })?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

/// 清空最近打开。
pub fn recent_clear(conn: &Connection) -> Result<usize> {
    Ok(conn.execute("DELETE FROM recent_opens", [])?)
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
    /// COALESCE(updated_at, added_at, 0)，默认列表排序用
    pub updated: i64,
    /// 加入书库时间（Unix 秒），前端“加入时间”排序用
    pub added: i64,
    /// 库里记的封面路径；为空表示没有封面记录
    pub cover_path: Option<String>,
    /// R5-05：整本阅读进度 0–1（reading_state.percent）
    pub percent: f64,
    /// R5-05：最近阅读时间（Unix 秒），0 表示没读过
    pub last_read: i64,
    /// R7 B2：书籍状态 pending / ok / archived / trash
    pub status: String,
    /// R7 B2：元数据置信度 0–1
    pub confidence: f64,
    /// R7 B2：元数据来源，空表示没识别出元数据
    pub meta_source: Option<String>,
    /// R7 B2-04：系列卷号（series_index），没记就是 0
    pub volume: f64,
    /// 0.1.77：列表列扩充（出版方 / 出版日期 / 页数 / 语言），都是可空的现有列
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub page_count: Option<i64>,
    pub language: Option<String>,
    /// 0.2.1：书籍分类，默认「未分类」
    pub category: String,
    /// 0.2.1：是否在待读清单里
    pub toread: bool,
}

/// 库里的时间戳是文本（RFC3339 或 `YYYY-MM-DD HH:MM:SS`），统一折成秒给前端排序。
pub(crate) fn ts_seconds(s: &str) -> i64 {
    let s = s.trim();
    if s.is_empty() {
        return 0;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return dt.timestamp();
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            return ndt.and_utc().timestamp();
        }
    }
    0
}

pub fn list_books(conn: &Connection, limit: i64) -> Result<Vec<BookRow>> {
    list_books_in_root(conn, None, limit)
}

/// 按目录前缀读书架；`root` 为空读全库。
pub fn list_books_in_root(
    conn: &Connection,
    root: Option<&str>,
    limit: i64,
) -> Result<Vec<BookRow>> {
    let mut stmt = conn.prepare(
        "SELECT b.id, b.title, b.author_raw, b.format, b.read_state, b.favorite, b.file_path,
                b.quick_hash, b.file_size, COALESCE(b.updated_at, b.added_at, ''), COALESCE(b.added_at, ''), b.cover_path,
                COALESCE(rs.percent, 0), COALESCE(rs.last_read_at, ''),
                COALESCE(b.status, ''), COALESCE(b.confidence, 0), b.meta_source,
                COALESCE(b.volume, 0),
                b.publisher, b.publish_date, b.page_count, b.language,
                COALESCE(b.category, '未分类'), COALESCE(b.toread, 0)
         FROM books b
         LEFT JOIN reading_state rs ON rs.book_id = b.id
         WHERE (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\')
           AND COALESCE(b.status, '') NOT IN ('trash', 'archived')
         ORDER BY COALESCE(b.updated_at, b.added_at) DESC LIMIT ?2",
    )?;
    let prefix = norm_prefix(root.unwrap_or(""));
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
            updated: ts_seconds(&row.get::<_, String>(9)?),
            added: ts_seconds(&row.get::<_, String>(10)?),
            cover_path: row.get(11)?,
            percent: row.get::<_, f64>(12)?.clamp(0.0, 1.0),
            last_read: ts_seconds(&row.get::<_, String>(13)?),
            status: row.get(14)?,
            confidence: row.get::<_, f64>(15).unwrap_or(0.0),
            meta_source: row.get(16)?,
            volume: row.get::<_, f64>(17).unwrap_or(0.0),
            publisher: row.get(18)?,
            publish_date: row.get(19)?,
            page_count: row.get(20)?,
            language: row.get(21)?,
            category: row.get(22)?,
            toread: row.get::<_, i64>(23).unwrap_or(0) != 0,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

// ---------------------------------------------------------------- 分类导航（筛选 + 聚合）

/// 书库筛选条件，全部可选，同时满足才算命中。
#[derive(Debug, Clone, Default)]
pub struct BookFilter {
    /// 书库根目录，按路径前缀匹配
    pub root: Option<String>,
    /// 作者（精确匹配 `author_raw`）
    pub author: Option<String>,
    /// 子目录（绝对路径，按前缀匹配）
    pub folder: Option<String>,
    /// 系列名
    pub series: Option<String>,
    /// 标签名
    pub tag: Option<String>,
    /// 搜索词：书名 / 作者 / 文件路径任一命中即可（大小写不敏感）
    pub q: Option<String>,
    /// 是否把已进回收站的书也算进来（默认 false，回收站里的不出现在书架）
    pub include_trash: bool,
    /// R7 B2：只看收藏 / 只看未收藏
    pub favorite: Option<bool>,
    /// R7 B2：精确状态过滤（pending / ok / archived）
    pub status: Option<String>,
    /// R7 B2：只看元数据没识别出来的书
    pub failed_only: bool,
    /// 0.1.83：只看「在读」（进度 > 0 且未读完）
    pub reading_only: bool,
    /// R7 B2：是否把已归档的书也算进来（默认 false）
    pub include_archived: bool,
    /// 0.1.77：分类段新分面的筛选条件（全部对齐现有列，零迁移）
    pub language: Option<String>,
    pub format: Option<String>,
    pub publisher: Option<String>,
    /// 区间分面：档位名 → query_books 里映射成数值范围
    pub size_range: Option<String>,
    pub page_range: Option<String>,
    /// 0.2.1：分类精确匹配
    pub category: Option<String>,
    /// 0.2.1：只看待读清单
    pub toread: Option<bool>,
}

/// 大小档位名 → SQL 数值范围片段（常量，非用户输入，无注入风险）。
fn size_bucket_cond(bucket: &str) -> Option<&'static str> {
    match bucket {
        "< 1 MB" => Some("COALESCE(file_size, 0) >= 1 AND file_size < 1048576"),
        "1–10 MB" => Some("file_size >= 1048576 AND file_size < 10485760"),
        "10–50 MB" => Some("file_size >= 10485760 AND file_size < 52428800"),
        "≥ 50 MB" => Some("file_size >= 52428800"),
        "未知大小" => Some("COALESCE(file_size, 0) <= 0"),
        _ => None,
    }
}

/// 页数档位名 → SQL 数值范围片段。
fn page_bucket_cond(bucket: &str) -> Option<&'static str> {
    match bucket {
        "< 100 页" => Some("page_count >= 1 AND page_count < 100"),
        "100–299 页" => Some("page_count >= 100 AND page_count < 300"),
        "300–599 页" => Some("page_count >= 300 AND page_count < 600"),
        "≥ 600 页" => Some("page_count >= 600"),
        "未知页数" => Some("COALESCE(page_count, 0) <= 0"),
        _ => None,
    }
}

/// 把用户输入里的 `%` `_` `\` 转义成字面量。
///
/// 以前直接拼进 `LIKE ?1 || '%'`：书名里带下划线的（`银河帝国_基地`）会被 `_` 当通配符匹配到
/// 一堆无关的书，带 `%` 的更容易把整库拉出来。SQL 侧统一配 `ESCAPE '\'`。
pub fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// 按筛选条件读书架。`limit < 0` 表示不限。
pub fn query_books(conn: &Connection, f: &BookFilter, limit: i64) -> Result<Vec<BookRow>> {
    let mut conds: Vec<String> = Vec::new();
    let mut vals: Vec<String> = Vec::new();

    let push = |conds: &mut Vec<String>, vals: &mut Vec<String>, sql: &str, v: String| {
        vals.push(v);
        conds.push(sql.replace("{}", &vals.len().to_string()));
    };

    if let Some(root) = f
        .root
        .as_deref()
        .map(|r| r.trim())
        .filter(|r| !r.is_empty())
    {
        push(
            &mut conds,
            &mut vals,
            "file_path LIKE ?{} || '%' ESCAPE '\\'",
            norm_prefix(root),
        );
    }
    if let Some(a) = f
        .author
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        vals.push(a.to_string());
        let n1 = vals.len();
        vals.push(a.to_string());
        let n2 = vals.len();
        conds.push(format!(
            "(author_raw = ?{n1} OR author_id IN (SELECT id FROM authors WHERE name_zh = ?{n2}))"
        ));
    }
    if let Some(fd) = f
        .folder
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        push(
            &mut conds,
            &mut vals,
            "file_path LIKE ?{} || '%' ESCAPE '\\'",
            norm_prefix(fd),
        );
    }
    if let Some(s) = f
        .series
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        push(
            &mut conds,
            &mut vals,
            "id IN (SELECT b2.id FROM books b2 JOIN series se ON se.id = b2.series_id WHERE se.name = ?{})",
            s.to_string(),
        );
    }
    if let Some(t) = f.tag.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        push(
            &mut conds,
            &mut vals,
            "id IN (SELECT bt.book_id FROM book_tags bt JOIN tags tg ON tg.id = bt.tag_id WHERE tg.name = ?{})",
            t.to_string(),
        );
    }
    if let Some(q) = f.q.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let like = format!("%{}%", like_escape(q));
        let n1 = vals.len() + 1;
        let n2 = n1 + 1;
        let n3 = n1 + 2;
        conds.push(format!(
            "(COALESCE(title, '') LIKE ?{n1} ESCAPE '\\' OR COALESCE(author_raw, '') LIKE ?{n2} ESCAPE '\\' OR file_path LIKE ?{n3} ESCAPE '\\')"
        ));
        vals.push(like.clone());
        vals.push(like.clone());
        vals.push(like);
    }

    if !f.include_trash {
        conds.push("COALESCE(status, '') <> 'trash'".to_string());
    }
    if let Some(fav) = f.favorite {
        conds.push(if fav {
            "COALESCE(favorite, 0) <> 0".to_string()
        } else {
            "COALESCE(favorite, 0) = 0".to_string()
        });
    }
    if let Some(st) = f
        .status
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        push(
            &mut conds,
            &mut vals,
            "COALESCE(status, '') = ?{}",
            st.to_string(),
        );
    } else if !f.include_archived {
        conds.push("COALESCE(status, '') <> 'archived'".to_string());
    }
    if f.failed_only {
        // 没读到任何元数据：既没有来源，置信度也是 0
        conds.push(
            "(TRIM(COALESCE(meta_source, '')) = '' AND COALESCE(confidence, 0) <= 0.01)"
                .to_string(),
        );
    }
    if f.reading_only {
        // 0.1.83：在读 = 有阅读进度但还没到 100%
        conds.push("(COALESCE(rs.percent, 0) > 0 AND COALESCE(rs.percent, 0) < 1)".to_string());
    }

    // 0.1.77：分类段新分面的筛选
    if let Some(v) = f.language.as_deref().filter(|s| !s.trim().is_empty()) {
        push(&mut conds, &mut vals, "language = ?{}", v.to_string());
    }
    if let Some(v) = f.format.as_deref().filter(|s| !s.trim().is_empty()) {
        push(
            &mut conds,
            &mut vals,
            "LOWER(format) = ?{}",
            v.to_lowercase(),
        );
    }
    if let Some(v) = f.publisher.as_deref().filter(|s| !s.trim().is_empty()) {
        push(&mut conds, &mut vals, "publisher = ?{}", v.to_string());
    }
    if let Some(v) = f.size_range.as_deref() {
        if let Some(cond) = size_bucket_cond(v) {
            conds.push(cond.to_string());
        }
    }
    if let Some(v) = f.page_range.as_deref() {
        if let Some(cond) = page_bucket_cond(v) {
            conds.push(cond.to_string());
        }
    }
    // 0.2.1：分类 / 待读清单
    if let Some(v) = f
        .category
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        push(
            &mut conds,
            &mut vals,
            // 与 `categories()` 的分组表达式保持一致：空串 / 纯空白也归「未分类」，
            // 否则左栏计数有它、点进去列表却少几本。
            "COALESCE(NULLIF(TRIM(category), ''), '未分类') = ?{}",
            v.to_string(),
        );
    }
    if let Some(v) = f.toread {
        conds.push(if v {
            "COALESCE(toread, 0) <> 0".to_string()
        } else {
            "COALESCE(toread, 0) = 0".to_string()
        });
    }

    let where_sql = if conds.is_empty() {
        "1=1".to_string()
    } else {
        conds.join(" AND ")
    };
    let limit_sql = if limit < 0 {
        String::new()
    } else {
        format!(" LIMIT {limit}")
    };
    let sql = format!(
        "SELECT b.id, b.title, b.author_raw, b.format, b.read_state, b.favorite, b.file_path,
                b.quick_hash, b.file_size, COALESCE(b.updated_at, b.added_at, ''), COALESCE(b.added_at, ''), b.cover_path,
                COALESCE(rs.percent, 0), COALESCE(rs.last_read_at, ''),
                COALESCE(b.status, ''), COALESCE(b.confidence, 0), b.meta_source,
                COALESCE(b.volume, 0),
                b.publisher, b.publish_date, b.page_count, b.language,
                COALESCE(b.category, '未分类'), COALESCE(b.toread, 0)
         FROM books b
         LEFT JOIN reading_state rs ON rs.book_id = b.id
         WHERE {where_sql}
         ORDER BY COALESCE(b.updated_at, b.added_at) DESC{limit_sql}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals.iter()), |row| {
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
            updated: ts_seconds(&row.get::<_, String>(9)?),
            added: ts_seconds(&row.get::<_, String>(10)?),
            cover_path: row.get(11)?,
            percent: row.get::<_, f64>(12)?.clamp(0.0, 1.0),
            last_read: ts_seconds(&row.get::<_, String>(13)?),
            status: row.get(14)?,
            confidence: row.get::<_, f64>(15).unwrap_or(0.0),
            meta_source: row.get(16)?,
            volume: row.get::<_, f64>(17).unwrap_or(0.0),
            publisher: row.get(18)?,
            publish_date: row.get(19)?,
            page_count: row.get(20)?,
            language: row.get(21)?,
            category: row.get(22)?,
            toread: row.get::<_, i64>(23).unwrap_or(0) != 0,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 左栏一项：名字 + 书数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Facet {
    pub name: String,
    pub count: i64,
    /// R7 B2-04：作者索引用的首字母 A–Z，汉字取拼音首字母，数字/符号/其它归到 "#"
    #[serde(default)]
    pub letter: String,
}

/// R7 B2-04：名字的索引首字母。汉字走拼音，英文取大写首字母，其余归 "#"。
pub fn index_letter(name: &str) -> String {
    let t = name.trim();
    let Some(first) = t.chars().next() else {
        return "#".to_string();
    };
    if first.is_ascii_alphabetic() {
        return first.to_ascii_uppercase().to_string();
    }
    if first.is_ascii() {
        return "#".to_string();
    }
    // 汉字：取首字拼音的第一个字母
    if let Some(py) = first.to_pinyin() {
        if let Some(c) = py.plain().chars().next() {
            if c.is_ascii_alphabetic() {
                return c.to_ascii_uppercase().to_string();
            }
        }
    }
    "#".to_string()
}

/// 排序键：整串拼音小写，非汉字原样（小写）跟在里面，纯符号也有个交代
fn sort_key(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().chars() {
        if let Some(py) = c.to_pinyin() {
            s.push_str(py.plain());
        } else {
            s.push(c.to_ascii_lowercase());
        }
    }
    s.to_lowercase()
}

/// 左栏分类导航用的全部聚合结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Facets {
    pub total: i64,
    pub authors: Vec<Facet>,
    pub series: Vec<Facet>,
    pub tags: Vec<Facet>,
    /// 根目录下的一级子目录
    pub folders: Vec<Facet>,
    /// R7 B2：左侧导航的四个专用视图计数
    pub favorite: i64,
    pub pending: i64,
    pub archived: i64,
    pub failed: i64,
    /// 0.1.83：在读（已开始但未读完）计数
    pub reading: i64,
    /// 0.2.1：待读清单计数
    pub toread: i64,
    /// 0.1.77 分类段新增的 6 个分面（全部从现有列聚合，零 DB 迁移）。
    /// 丛书 = 含 ≥2 本的系列（成套书），与「系列」（全部）区分开。
    pub series_sets: Vec<Facet>,
    pub languages: Vec<Facet>,
    pub formats: Vec<Facet>,
    pub publishers: Vec<Facet>,
    /// 大小 / 页数用区间分档（Booklore 思路），不穷举每个值。
    pub size_ranges: Vec<Facet>,
    pub page_ranges: Vec<Facet>,
}

fn prefix_of(root: Option<&str>) -> String {
    // 用户给的根目录要转义：路径里带 `_`（`E:\电子书_备份`）不转义会被当通配符
    norm_prefix(root.unwrap_or(""))
}

/// 根目录 / 文件夹前缀的唯一口径：先按 `norm_key` 统一写法，再转义通配符，
/// **最后补一个分隔符**。
///
/// 三步缺一不可：
/// - 库里存的是归一化路径（`E:\书库\a.epub`），用户输入可能是 `E:/书库`（正斜杠、
///   小写盘符、带尾斜杠），不先归一，`LIKE` 一条都匹配不上；
/// - 路径里带 `_`（`E:\电子书_备份`）不转义会被当通配符；
/// - **不补分隔符会把同级目录吃进来**：前缀 `…\local-books` 能匹配
///   `…\local-books2\a.epub`，于是扫 `local-books` 时把 `local-books2` 的书全判成
///   「文件已不在」标进回收站（0.1.70 实机验证时踩到的真 bug）。
pub fn norm_prefix(p: &str) -> String {
    let key = crate::platform::norm_key(p);
    if key.is_empty() {
        return String::new();
    }
    let key = if key.ends_with('\\') {
        key
    } else {
        format!("{key}\\")
    };
    like_escape(&key)
}

fn top_list(conn: &Connection, sql: &str, prefix: &str) -> Result<Vec<Facet>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(rusqlite::params![prefix], |row| {
        Ok(Facet {
            name: row.get(0)?,
            count: row.get(1)?,
            letter: String::new(),
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 详情面板用的整行元数据。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BookDetail {
    pub id: i64,
    pub quick_hash: String,
    pub file_path: String,
    pub format: String,
    pub file_size: i64,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    pub isbn: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub language: Option<String>,
    pub series: Option<String>,
    pub volume: Option<String>,
    pub description: Option<String>,
    /// 0.1.85：清洗前的原值，用于「查看原始值 / 恢复原值」。
    pub original_title: Option<String>,
    pub original_intro: Option<String>,
    pub original_publisher: Option<String>,
    pub page_count: Option<i64>,
    pub cover_path: Option<String>,
    pub meta_source: Option<String>,
    pub confidence: Option<f64>,
    pub status: Option<String>,
    pub drm_protected: bool,
    pub favorite: bool,
    pub read_state: String,
    pub added_at: Option<String>,
    pub updated_at: Option<String>,
    pub tags: Vec<String>,
}

/// 按 quick_hash（也就是前端的 key）取一本书的完整元数据。
pub fn book_detail(conn: &Connection, quick_hash: &str) -> Result<Option<BookDetail>> {
    let mut stmt = conn.prepare(
        "SELECT b.id, b.quick_hash, b.file_path, b.format, b.file_size,
                b.title, b.subtitle, b.author_raw, b.isbn, b.publisher, b.publish_date, b.language,
                se.name, COALESCE(b.volume_raw, CAST(b.volume AS TEXT)), b.description,
                b.original_title, b.original_intro, b.original_publisher,
                b.page_count, b.cover_path,
                b.meta_source, b.confidence, b.status, b.drm_protected, b.favorite, b.read_state,
                b.added_at, b.updated_at
         FROM books b
         LEFT JOIN series se ON se.id = b.series_id
         WHERE b.quick_hash = ?1
         LIMIT 1",
    )?;

    let detail = stmt
        .query_row(rusqlite::params![quick_hash], |row| {
            Ok(BookDetail {
                id: row.get(0)?,
                quick_hash: row.get(1)?,
                file_path: row.get(2)?,
                format: row.get(3)?,
                file_size: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                title: row.get(5)?,
                subtitle: row.get(6)?,
                author: row.get(7)?,
                isbn: row.get(8)?,
                publisher: row.get(9)?,
                publish_date: row.get(10)?,
                language: row.get(11)?,
                series: row.get(12)?,
                volume: row.get(13)?,
                description: row.get(14)?,
                original_title: row.get(15)?,
                original_intro: row.get(16)?,
                original_publisher: row.get(17)?,
                page_count: row.get(18)?,
                cover_path: row.get(19)?,
                meta_source: row.get(20)?,
                confidence: row.get(21)?,
                status: row.get(22)?,
                drm_protected: row.get::<_, i64>(23)? != 0,
                favorite: row.get::<_, i64>(24)? != 0,
                read_state: row.get(25)?,
                added_at: row.get(26)?,
                updated_at: row.get(27)?,
                tags: Vec::new(),
            })
        })
        .optional()?;

    let mut detail = match detail {
        Some(d) => d,
        None => return Ok(None),
    };

    // 标签表可能不存在，查失败就当没有
    detail.tags = conn
        .prepare(
            "SELECT tg.name FROM book_tags bt JOIN tags tg ON tg.id = bt.tag_id
             WHERE bt.book_id = ?1 ORDER BY tg.name",
        )
        .and_then(|mut s| {
            let rows = s.query_map(rusqlite::params![detail.id], |row| row.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
        })
        .unwrap_or_default();

    Ok(Some(detail))
}

/// 聚合左栏用到的作者 / 系列 / 标签 / 文件夹；`root` 为空则统计全库。
pub fn facets(conn: &Connection, root: Option<&str>) -> Result<Facets> {
    let prefix = prefix_of(root);
    let mut out = Facets {
        total: conn
            .query_row(
                "SELECT COUNT(*) FROM books WHERE (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\') AND COALESCE(status, '') NOT IN ('trash','archived')",
                rusqlite::params![prefix],
                |row| row.get(0),
            )
            .unwrap_or(0),
        ..Default::default()
    };

    // R7 B2：收藏 / 待整理 / 已归档 / 识别失败 四个专用视图的计数
    let view_count = |extra: &str| -> i64 {
        conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM books
                  WHERE (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\') AND COALESCE(status, '') <> 'trash' {extra}"
            ),
            rusqlite::params![prefix],
            |row| row.get(0),
        )
        .unwrap_or(0)
    };
    out.favorite =
        view_count("AND COALESCE(favorite, 0) <> 0 AND COALESCE(status, '') <> 'archived'");
    out.pending = view_count("AND COALESCE(status, '') = 'pending'");
    out.archived = view_count("AND COALESCE(status, '') = 'archived'");
    // 0.2.1：待读清单计数（归档里的不算，避免两处重复）
    out.toread = view_count("AND COALESCE(toread, 0) <> 0 AND COALESCE(status, '') <> 'archived'");
    out.failed = view_count(
        "AND COALESCE(status, '') <> 'archived'
         AND TRIM(COALESCE(meta_source, '')) = '' AND COALESCE(confidence, 0) <= 0.01",
    );
    // 0.1.83：在读计数（需要 reading_state，单独查一次）
    out.reading = conn
        .query_row(
            "SELECT COUNT(*) FROM books b
               LEFT JOIN reading_state rs ON rs.book_id = b.id
              WHERE (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\')
                AND COALESCE(b.status, '') NOT IN ('trash','archived')
                AND COALESCE(rs.percent, 0) > 0 AND COALESCE(rs.percent, 0) < 1",
            rusqlite::params![prefix],
            |row| row.get(0),
        )
        .unwrap_or(0);

    // R7 B2-04：作者带拼音首字母，整体按 A–Z 排（# 放最后），组内按拼音
    let raw_authors = top_list(
        conn,
        "SELECT COALESCE(a.name_zh, b.author_raw) AS name, COUNT(*) AS c
         FROM books b LEFT JOIN authors a ON a.id = b.author_id
         WHERE (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\') AND COALESCE(b.status, '') NOT IN ('trash','archived')
           AND COALESCE(a.name_zh, b.author_raw) IS NOT NULL
           AND TRIM(COALESCE(a.name_zh, b.author_raw)) <> ''
         GROUP BY COALESCE(a.name_zh, b.author_raw) ORDER BY c DESC, name ASC LIMIT 800",
        &prefix,
    )?;
    let mut keyed: Vec<(String, Facet)> = raw_authors
        .into_iter()
        .map(|mut f| {
            f.letter = index_letter(&f.name);
            let k = sort_key(&f.name);
            (k, f)
        })
        .collect();
    keyed.sort_by(|(ka, a), (kb, b)| {
        let ra = u8::from(a.letter == "#");
        let rb = u8::from(b.letter == "#");
        ra.cmp(&rb)
            .then_with(|| a.letter.cmp(&b.letter))
            .then_with(|| ka.cmp(kb))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut authors: Vec<Facet> = keyed.into_iter().map(|(_, f)| f).collect();
    authors.truncate(300);
    out.authors = authors;

    // 系列 / 标签表在旧库里可能没有，查失败就当没有
    out.series = top_list(
        conn,
        "SELECT se.name AS name, COUNT(*) AS c FROM books b JOIN series se ON se.id = b.series_id
         WHERE (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\') AND COALESCE(b.status, '') NOT IN ('trash','archived')
         GROUP BY se.name ORDER BY c DESC, name ASC LIMIT 300",
        &prefix,
    )
    .unwrap_or_default();

    out.tags = top_list(
        conn,
        "SELECT tg.name AS name, COUNT(*) AS c FROM book_tags bt
         JOIN tags tg ON tg.id = bt.tag_id JOIN books b ON b.id = bt.book_id
         WHERE (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\') AND COALESCE(b.status, '') NOT IN ('trash','archived')
         GROUP BY tg.name ORDER BY c DESC, name ASC LIMIT 300",
        &prefix,
    )
    .unwrap_or_default();

    // 文件夹：按根目录后的第一段路径聚类
    let mut stmt = conn.prepare(
        "SELECT file_path FROM books WHERE (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\') AND COALESCE(status, '') NOT IN ('trash','archived')",
    )?;
    let paths: Vec<String> = stmt
        .query_map(rusqlite::params![prefix], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // 切路径要用**没转义**的原前缀，否则带 `_` 的根目录会从中间切断
    let raw_prefix = root.map(crate::platform::norm_key).unwrap_or_default();
    let mut counts: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for p in paths {
        let rest = if raw_prefix.is_empty() {
            p.as_str()
        } else {
            p.get(raw_prefix.len()..).unwrap_or("")
        };
        let rest = rest.trim_start_matches(['\\', '/']);
        let seg = rest.split(['\\', '/']).next().unwrap_or("");
        if seg.is_empty() || !rest.contains(['\\', '/']) {
            continue; // 直接躺在根目录里的书不算一个文件夹
        }
        *counts.entry(seg.to_string()).or_insert(0) += 1;
    }
    out.folders = counts
        .into_iter()
        .map(|(name, count)| Facet {
            name,
            count,
            letter: String::new(),
        })
        .collect();

    // ---- 0.1.77：分类段 6 个新分面，全部从现有列聚合，零 DB 迁移 ----
    let base_where = "(?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\') \
                      AND COALESCE(status, '') NOT IN ('trash','archived')";

    // 丛书：含 ≥2 本的系列（成套书），与「系列」（全部）区分
    out.series_sets = top_list(
        conn,
        "SELECT se.name AS name, COUNT(*) AS c FROM books b \
         JOIN series se ON se.id = b.series_id \
         WHERE (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\') \
           AND COALESCE(b.status, '') NOT IN ('trash','archived') \
         GROUP BY se.name HAVING COUNT(*) >= 2 \
         ORDER BY c DESC, name ASC LIMIT 300",
        &prefix,
    )
    .unwrap_or_default();

    out.languages = top_list(
        conn,
        &format!(
            "SELECT language AS name, COUNT(*) AS c FROM books \
             WHERE {base_where} AND TRIM(COALESCE(language, '')) <> '' \
             GROUP BY language ORDER BY c DESC, name ASC LIMIT 60"
        ),
        &prefix,
    )
    .unwrap_or_default();

    out.formats = top_list(
        conn,
        &format!(
            "SELECT LOWER(format) AS name, COUNT(*) AS c FROM books \
             WHERE {base_where} AND TRIM(COALESCE(format, '')) <> '' \
             GROUP BY LOWER(format) ORDER BY c DESC, name ASC LIMIT 60"
        ),
        &prefix,
    )
    .unwrap_or_default();

    out.publishers = top_list(
        conn,
        &format!(
            "SELECT publisher AS name, COUNT(*) AS c FROM books \
             WHERE {base_where} AND TRIM(COALESCE(publisher, '')) <> '' \
             GROUP BY publisher ORDER BY c DESC, name ASC LIMIT 300"
        ),
        &prefix,
    )
    .unwrap_or_default();

    // 大小 / 页数用区间分档，档位固定顺序（不按计数排，否则档位会乱跳）
    out.size_ranges = top_list(
        conn,
        &format!(
            "SELECT bucket AS name, COUNT(*) AS c FROM ( \
               SELECT CASE \
                 WHEN COALESCE(file_size, 0) <= 0 THEN '未知大小' \
                 WHEN file_size < 1048576 THEN '< 1 MB' \
                 WHEN file_size < 10485760 THEN '1–10 MB' \
                 WHEN file_size < 52428800 THEN '10–50 MB' \
                 ELSE '≥ 50 MB' END AS bucket \
               FROM books WHERE {base_where}) \
             GROUP BY bucket \
             ORDER BY CASE bucket WHEN '< 1 MB' THEN 1 WHEN '1–10 MB' THEN 2 \
               WHEN '10–50 MB' THEN 3 WHEN '≥ 50 MB' THEN 4 ELSE 5 END"
        ),
        &prefix,
    )
    .unwrap_or_default();

    out.page_ranges = top_list(
        conn,
        &format!(
            "SELECT bucket AS name, COUNT(*) AS c FROM ( \
               SELECT CASE \
                 WHEN COALESCE(page_count, 0) <= 0 THEN '未知页数' \
                 WHEN page_count < 100 THEN '< 100 页' \
                 WHEN page_count < 300 THEN '100–299 页' \
                 WHEN page_count < 600 THEN '300–599 页' \
                 ELSE '≥ 600 页' END AS bucket \
               FROM books WHERE {base_where}) \
             GROUP BY bucket \
             ORDER BY CASE bucket WHEN '< 100 页' THEN 1 WHEN '100–299 页' THEN 2 \
               WHEN '300–599 页' THEN 3 WHEN '≥ 600 页' THEN 4 ELSE 5 END"
        ),
        &prefix,
    )
    .unwrap_or_default();

    Ok(out)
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
    pub translator: Option<String>,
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

// ---------------------------------------------------------------- 增量扫描用的索引

/// 库里已有的一本书的指纹，供增量扫描比对。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownBook {
    pub file_path: String,
    pub file_size: i64,
    pub file_mtime: f64,
    pub quick_hash: String,
}

/// 取某根目录下未在回收站里的所有书指纹。`root` 为空表示全库。
pub fn known_books(conn: &Connection, root: Option<&str>) -> Result<Vec<KnownBook>> {
    // 和 `norm_prefix` 同一口径：非空前缀一定要带尾分隔符，否则
    // `…\local-books` 会匹配到同级的 `…\local-books2\…`，扫一个目录把另一个目录的书
    // 判成"文件不在"（0.1.70 实机踩到的真 bug）。
    let prefix = crate::platform::norm_key(root.unwrap_or(""));
    let like = if prefix.is_empty() {
        None
    } else {
        let prefix = if prefix.ends_with('\\') {
            prefix
        } else {
            format!("{prefix}\\")
        };
        Some(format!("{}%", like_escape(&prefix)))
    };
    let mut stmt = conn.prepare(
        "SELECT file_path, file_size, COALESCE(file_mtime, 0), quick_hash
           FROM books
          WHERE COALESCE(status, '') <> 'trash'
            AND (?1 IS NULL OR file_path LIKE ?1 ESCAPE '\\')",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![like], |r| {
            Ok(KnownBook {
                file_path: r.get(0)?,
                file_size: r.get(1)?,
                file_mtime: r.get(2)?,
                quick_hash: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 增量扫描发现"文件已经不在了"：只把状态改成 trash，行保留，方便还原和统计。
pub fn mark_missing(conn: &mut Connection, paths: &[String]) -> Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let now = chrono::Local::now().to_rfc3339();
    let tx = conn.transaction()?;
    let mut n = 0;
    for p in paths {
        n += tx
            .execute(
                "UPDATE books
                    SET status = 'trash', updated_at = ?2
                  WHERE file_path = ?1 AND COALESCE(status, '') <> 'trash'",
                rusqlite::params![p, now],
            )
            .map_err(friendly)?;
    }
    tx.commit()?;
    Ok(n)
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
/// 路径相等的比较口径：Windows 文件系统不区分大小写，
/// 同一本书写成 `C://Books//a.epub` 与 `c://books//a.epub` 必须算同一行。
#[cfg(target_os = "windows")]
const PATH_EQ: &str = "file_path = ?1 COLLATE NOCASE";
#[cfg(not(target_os = "windows"))]
const PATH_EQ: &str = "file_path = ?1";

pub fn upsert_books(conn: &mut Connection, books: &[BookInput]) -> Result<UpsertStats> {
    let now = chrono::Local::now().to_rfc3339();
    let tx = conn.transaction()?;
    let mut stats = UpsertStats::default();

    for b in books {
        // 唯一键写库前归一：调用方给 `E:/Books/x.epub` 还是 `E:\Books\x.epub`
        // 都落到同一行（见 `platform::norm_key`）。
        let file_path = crate::platform::norm_key(&b.file_path);
        // 0.1.76：出版日期只留年月日，避免详情里露出 `2020-01-01T00:00:00Z`。
        let publish_date = normalize_publish_date(b.publish_date.clone());
        let exists: Option<i64> = tx
            .query_row(
                &format!("SELECT id FROM books WHERE {PATH_EQ}"),
                [&file_path],
                |r| r.get(0),
            )
            .ok();

        let res = match exists {
            Some(_) => tx.execute(
                &format!(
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
                    translator  = COALESCE(translator, ?20),
                    updated_at  = ?19
                 WHERE {PATH_EQ}"
                ),
                rusqlite::params![
                    file_path.as_str(),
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
                    publish_date,
                    b.language,
                    b.description,
                    b.cover_path,
                    b.page_count,
                    b.meta_source,
                    b.confidence,
                    now,
                    b.translator,
                ],
            ),
            None => tx.execute(
                "INSERT INTO books (
                    file_path, quick_hash, full_hash, file_size, file_mtime, format,
                    title, subtitle, author_raw, isbn, publisher, publish_date, language,
                    description, cover_path, page_count, meta_source, confidence,
                    status, favorite, read_state, added_at, updated_at, translator
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16, ?17, ?18,
                    'pending', 0, 'unread', ?19, ?19, ?20
                 )",
                rusqlite::params![
                    file_path.as_str(),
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
                    publish_date,
                    b.language,
                    b.description,
                    b.cover_path,
                    b.page_count,
                    b.meta_source,
                    b.confidence,
                    now,
                    b.translator,
                ],
            ),
        };

        // R8 B1：单行写失败就是真失败（表结构不对、库只读、磁盘满），
        // 以前只 `stats.failed += 1` 然后照旧 commit，调用方看到的是「成功导入」。
        res.map_err(friendly)
            .with_context(|| format!("写入书目失败: {file_path}"))?;
        if exists.is_some() {
            stats.updated += 1;
        } else {
            stats.inserted += 1;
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

/// 把一条在线候选写回库（R4-04）。只覆盖候选里有的字段，空值保留原样。
/// 0.1.78：已有非空字段就返回 None（让 SQL 的 COALESCE 保留原值），否则返回候选值。
fn fill_only(existing: Option<String>, incoming: &Option<String>) -> Option<String> {
    if existing
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        None
    } else {
        incoming.clone()
    }
}

pub fn apply_metadata(
    conn: &Connection,
    quick_hash: &str,
    cand: &crate::meta_fetch::Candidate,
) -> Result<usize> {
    // 0.1.78 §1.4：书内（OPF / 版权页）或手填的高置信元数据不被在线候选静默覆盖。
    // 注意这里原来是 `COALESCE(候选, 原值)` —— 候选优先，也就是**覆盖**语义。
    // 现在先按 protected 把「已有非空字段」的候选抹成 None，只补空缺；
    // 同时保住 meta_source / confidence，详情面板的「元数据来源」才可信。
    let protected: bool = conn
        .query_row(
            "SELECT COALESCE(meta_source, ''), COALESCE(confidence, 0)
               FROM books WHERE quick_hash = ?1",
            [quick_hash],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )
        .map(|(src, conf)| {
            matches!(src.as_str(), "embedded" | "copyright-page" | "manual") && conf >= 80.0
        })
        .unwrap_or(false);
    type MetaCols = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let existing: MetaCols = conn
        .query_row(
            "SELECT title, author_raw, publisher, publish_date, isbn, language, description
               FROM books WHERE quick_hash = ?1",
            [quick_hash],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .unwrap_or((None, None, None, None, None, None, None));
    let date_cand = normalize_publish_date(cand.publish_date.clone());
    let (title, author, publisher, publish_date, isbn, language, description) = if protected {
        (
            fill_only(existing.0, &cand.title),
            fill_only(existing.1, &cand.author),
            fill_only(existing.2, &cand.publisher),
            fill_only(existing.3, &date_cand),
            fill_only(existing.4, &cand.isbn),
            fill_only(existing.5, &cand.language),
            fill_only(existing.6, &cand.description),
        )
    } else {
        (
            cand.title.clone(),
            cand.author.clone(),
            cand.publisher.clone(),
            date_cand,
            cand.isbn.clone(),
            cand.language.clone(),
            cand.description.clone(),
        )
    };
    let mut stmt = conn.prepare(
        "UPDATE books SET
            title = COALESCE(?2, title),
            author_raw = COALESCE(?3, author_raw),
            author_id = COALESCE(?10, author_id),
            publisher = COALESCE(?4, publisher),
            publish_date = COALESCE(?5, publish_date),
            isbn = COALESCE(?6, isbn),
            language = COALESCE(?7, language),
            description = COALESCE(?8, description),
            meta_source = CASE WHEN ?11 THEN meta_source ELSE 'network' END,
            confidence = CASE WHEN ?11 THEN confidence ELSE ?9 END,
            updated_at = datetime('now', 'localtime')
         WHERE quick_hash = ?1",
    )?;
    // B-04：写回作者的同时把 `author_id` 一起换掉，否则左栏还是旧作者
    let author_id = match author.as_deref() {
        Some(n) => resolve_author(conn, n)?,
        None => None,
    };
    let n = stmt.execute(rusqlite::params![
        quick_hash,
        title,
        author,
        publisher,
        publish_date,
        isbn,
        language,
        description,
        cand.score,
        author_id,
        protected,
    ])?;
    Ok(n)
}

/// 0.1.78：把正文版权页 / CIP 页抽到的字段写回库。
/// 只补空缺（含空串），不覆盖任何已有值；来源升级为 `copyright-page`（85）。
/// 手填（manual）或已经是 network 的书不改来源标签，避免把用户改过的数据洗掉。
pub fn apply_copyright_metadata(
    conn: &Connection,
    quick_hash: &str,
    info: &crate::copyright::CopyrightInfo,
) -> Result<usize> {
    apply_copyright_metadata_impl(conn, quick_hash, None, info)
}

/// 统一导入只写回当前文件，避免 quick_hash 碰撞时把另一本书一起改掉。
pub fn apply_copyright_metadata_at(
    conn: &Connection,
    quick_hash: &str,
    file_path: &str,
    info: &crate::copyright::CopyrightInfo,
) -> Result<usize> {
    apply_copyright_metadata_impl(conn, quick_hash, Some(file_path), info)
}

fn apply_copyright_metadata_impl(
    conn: &Connection,
    quick_hash: &str,
    file_path: Option<&str>,
    info: &crate::copyright::CopyrightInfo,
) -> Result<usize> {
    let n = conn.execute(
        "UPDATE books SET
            title = CASE
                WHEN TRIM(COALESCE(meta_source, '')) IN ('', 'filename') AND ?2 IS NOT NULL THEN ?2
                ELSE COALESCE(NULLIF(TRIM(title), ''), ?2) END,
            author_raw = CASE
                WHEN TRIM(COALESCE(meta_source, '')) IN ('', 'filename') AND ?3 IS NOT NULL THEN ?3
                ELSE COALESCE(NULLIF(TRIM(author_raw), ''), ?3) END,
            isbn = COALESCE(NULLIF(TRIM(isbn), ''), ?4),
            publisher = COALESCE(NULLIF(TRIM(publisher), ''), ?5),
            publish_date = COALESCE(NULLIF(TRIM(publish_date), ''), ?6),
            translator = COALESCE(NULLIF(TRIM(translator), ''), ?8),
            meta_source = CASE
                WHEN TRIM(COALESCE(meta_source, '')) IN ('', 'embedded', 'filename')
                THEN 'copyright-page' ELSE meta_source END,
            confidence = MAX(COALESCE(confidence, 0), 85.0),
            updated_at = datetime('now', 'localtime')
         WHERE quick_hash = ?1 AND (?7 IS NULL OR file_path = ?7)",
        rusqlite::params![
            quick_hash,
            info.title,
            info.author,
            info.isbn,
            info.publisher,
            normalize_publish_date(info.publish_date.clone()),
            file_path,
            info.translator,
        ],
    )?;
    Ok(n)
}

/// 0.1.78「从书库移除」：只删库里的行，**绝对不碰磁盘文件**。
/// 文件留在原处，下次扫描会重新入库，UI 必须把这一点写清楚。
/// 与回收站语义隔离：不写撤销栈、不写 trash 表。
pub fn remove_books(conn: &mut Connection, keys: &[String]) -> Result<usize> {
    let tx = conn.transaction()?;
    let mut n = 0usize;
    for key in keys {
        let id: Option<i64> = tx
            .query_row("SELECT id FROM books WHERE quick_hash = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(id) = id else { continue };
        tx.execute("DELETE FROM book_tags WHERE book_id = ?1", [id])?;
        // 0.2.12：正文与全文索引一并清掉，不留孤儿行
        crate::fulltext::drop_book(&tx, key)?;
        n += tx.execute("DELETE FROM books WHERE id = ?1", [id])?;
    }
    tx.commit()?;
    Ok(n)
}

/// 按名字找作者，没有就建一条 —— 返回 `author_id`。
///
/// B-04：手工改作者 / 网络写回只改了 `author_raw`，`author_id` 一直指向旧作者。
/// 而左栏作者列表、作者筛选、点作者进筛选走的都是
/// `COALESCE(authors.name_zh, books.author_raw)`，所以界面永远显示改之前的名字。
pub fn resolve_author(conn: &Connection, name: &str) -> Result<Option<i64>> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    let hit = conn
        .query_row(
            "SELECT id FROM authors
              WHERE name_zh = ?1 OR name_orig = ?1
                 OR alias_json LIKE '%\"' || ?1 || '\"%'
              LIMIT 1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    if let Some(id) = hit {
        return Ok(Some(id));
    }
    conn.execute(
        "INSERT OR IGNORE INTO authors (name_zh, created_at, updated_at)
         VALUES (?1, datetime('now', 'localtime'), datetime('now', 'localtime'))",
        [name],
    )?;
    let id = conn
        .query_row(
            "SELECT id FROM authors WHERE name_zh = ?1 LIMIT 1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    Ok(id)
}

/// 0.1.77：左栏分面项「重命名 / 合并」。把一个分面值全库同步成新值。
///
/// - `author` / `tag` / `series`：目标名可能已存在，走**合并**（把旧的关联搬到
///   目标行，再删旧行），避免撞 UNIQUE 约束；`author` 还要同步 `author_id`
///   （B-04：左栏与筛选走 `COALESCE(authors.name_zh, books.author_raw)`）。
/// - `publisher` / `language`：直接 `UPDATE books` 对应列。
///
/// 返回受影响的书数。全程一个事务，任一步失败整体回滚。
pub fn rename_facet(conn: &mut Connection, kind: &str, old: &str, new: &str) -> Result<usize> {
    let old = old.trim();
    let new = new.trim();
    if old.is_empty() || new.is_empty() {
        anyhow::bail!("旧名 / 新名都不能为空");
    }
    if old == new {
        anyhow::bail!("新名与旧名相同");
    }
    let tx = conn.transaction()?;
    let touched: usize = match kind {
        "author" => {
            // 目标作者若已存在，把旧作者的 author_id 全部并过去，避免重复作者项
            let target_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM authors WHERE name_zh = ?1 LIMIT 1",
                    [new],
                    |r| r.get(0),
                )
                .optional()?;
            let old_ids: Vec<i64> = tx
                .prepare("SELECT id FROM authors WHERE name_zh = ?1")?
                .query_map([old], |r| r.get::<_, i64>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let n = tx.execute(
                "UPDATE books SET author_raw = ?1, updated_at = datetime('now','localtime')
                 WHERE author_raw = ?2",
                rusqlite::params![new, old],
            )?;
            match (target_id, old_ids.as_slice()) {
                (Some(tid), ids) if !ids.is_empty() => {
                    for oid in ids {
                        if *oid != tid {
                            tx.execute(
                                "UPDATE books SET author_id = ?1 WHERE author_id = ?2",
                                rusqlite::params![tid, oid],
                            )?;
                            tx.execute("DELETE FROM authors WHERE id = ?1", [oid])?;
                        }
                    }
                }
                (None, [oid, ..]) => {
                    tx.execute(
                        "UPDATE authors SET name_zh = ?1, updated_at = datetime('now','localtime') WHERE id = ?2",
                        rusqlite::params![new, oid],
                    )?;
                }
                _ => {}
            }
            n
        }
        "tag" => {
            let target_id: Option<i64> = tx
                .query_row("SELECT id FROM tags WHERE name = ?1", [new], |r| r.get(0))
                .optional()?;
            let old_id: Option<i64> = tx
                .query_row("SELECT id FROM tags WHERE name = ?1", [old], |r| r.get(0))
                .optional()?;
            match old_id {
                None => 0,
                Some(oid) => {
                    let cnt: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM book_tags WHERE tag_id = ?1",
                        [oid],
                        |r| r.get(0),
                    )?;
                    match target_id {
                        Some(tid) if tid != oid => {
                            // 合并：同书已有目标标签就忽略，否则搬过去
                            tx.execute(
                                "INSERT OR IGNORE INTO book_tags (book_id, tag_id)
                                 SELECT book_id, ?1 FROM book_tags WHERE tag_id = ?2",
                                rusqlite::params![tid, oid],
                            )?;
                            tx.execute("DELETE FROM book_tags WHERE tag_id = ?1", [oid])?;
                            tx.execute("DELETE FROM tags WHERE id = ?1", [oid])?;
                        }
                        _ => {
                            tx.execute("UPDATE tags SET name = ?1 WHERE id = ?2", rusqlite::params![new, oid])?;
                        }
                    }
                    cnt as usize
                }
            }
        }
        "series" => {
            let target_id: Option<i64> = tx
                .query_row("SELECT id FROM series WHERE name = ?1", [new], |r| r.get(0))
                .optional()?;
            let old_id: Option<i64> = tx
                .query_row("SELECT id FROM series WHERE name = ?1", [old], |r| r.get(0))
                .optional()?;
            match old_id {
                None => 0,
                Some(oid) => {
                    let cnt: i64 = tx
                        .query_row("SELECT COUNT(*) FROM books WHERE series_id = ?1", [oid], |r| r.get(0))?;
                    match target_id {
                        Some(tid) if tid != oid => {
                            tx.execute("UPDATE books SET series_id = ?1 WHERE series_id = ?2", rusqlite::params![tid, oid])?;
                            tx.execute("DELETE FROM series WHERE id = ?1", [oid])?;
                        }
                        _ => {
                            tx.execute("UPDATE series SET name = ?1 WHERE id = ?2", rusqlite::params![new, oid])?;
                        }
                    }
                    cnt as usize
                }
            }
        }
        "publisher" => tx.execute(
            "UPDATE books SET publisher = ?1, updated_at = datetime('now','localtime') WHERE publisher = ?2",
            rusqlite::params![new, old],
        )?,
        "language" => tx.execute(
            "UPDATE books SET language = ?1, updated_at = datetime('now','localtime') WHERE language = ?2",
            rusqlite::params![new, old],
        )?,
        _ => anyhow::bail!("不支持的分面类型: {kind}"),
    };
    tx.commit()?;
    Ok(touched)
}

/// 0.1.77 批量编辑：对选中的一批书只改**一个**字段。
///
/// 不能复用 `update_book_metadata`——那是「整行覆盖、空值即清空」，只传一个字段
/// 会把它余元数据全清掉。这里用白名单列名，且作者 / 系列同步外键
/// （author_id / series_id），保持与单本编辑一致。
pub fn set_field_for_keys(
    conn: &mut Connection,
    keys: &[String],
    field: &str,
    value: &str,
) -> Result<usize> {
    let value = value.trim();
    if value.is_empty() {
        anyhow::bail!("新值不能为空");
    }
    // 列名来自白名单，杜绝注入
    let simple_col = match field {
        "publisher" => "publisher",
        "language" => "language",
        "publish_date" => "publish_date",
        "category" => "category",
        _ => "",
    };
    if simple_col.is_empty() && !matches!(field, "author" | "series") {
        anyhow::bail!("不支持批量编辑该字段: {field}");
    }
    let tx = conn.transaction()?;
    let mut n = 0usize;
    if !simple_col.is_empty() {
        let v: Option<String> = if field == "publish_date" {
            normalize_publish_date(Some(value.to_string()))
        } else {
            clean(Some(value.to_string()))
        };
        let sql = format!(
            "UPDATE books SET {simple_col} = ?1, updated_at = datetime('now','localtime')
             WHERE quick_hash = ?2"
        );
        for k in keys {
            n += tx.execute(&sql, rusqlite::params![v, k])?;
        }
    } else if field == "author" {
        let aid = resolve_author(&tx, value)?;
        let sql = "UPDATE books SET author_raw = ?1, author_id = ?2, \
                   updated_at = datetime('now','localtime') WHERE quick_hash = ?3";
        for k in keys {
            n += tx.execute(sql, rusqlite::params![value, aid, k])?;
        }
    } else {
        // series：名字 → id（没有就建），再统一改 series_id
        let sid: Option<i64> = tx
            .query_row(
                "SELECT id FROM series WHERE name = ?1 LIMIT 1",
                [value],
                |r| r.get(0),
            )
            .optional()?;
        let sid = match sid {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO series (name, created_at, updated_at)
                     VALUES (?1, datetime('now','localtime'), datetime('now','localtime'))",
                    [value],
                )?;
                tx.query_row("SELECT id FROM series WHERE name = ?1", [value], |r| {
                    r.get(0)
                })?
            }
        };
        let sql = "UPDATE books SET series_id = ?1, updated_at = datetime('now','localtime') \
                   WHERE quick_hash = ?2";
        for k in keys {
            n += tx.execute(sql, rusqlite::params![sid, k])?;
        }
    }
    tx.commit()?;
    Ok(n)
}

// ---------------------------------------------------------------- 0.2.1 分类 / 待读清单

/// 分类名归一：去空白，空值一律落「未分类」。
pub fn norm_category(name: &str) -> String {
    let t = name.trim();
    if t.is_empty() {
        "未分类".to_string()
    } else {
        t.to_string()
    }
}

/// 当前书库（root 前缀）下的分类及各自书数（含「未分类」）。
/// root 为空读全库；与 `query_books` / `list_books_in_root` 同一过滤口径，
/// 否则左栏「未分类」会把其它根目录 / 回收站外的书全算进来，出现虚高计数。
pub fn categories(conn: &Connection, root: Option<&str>) -> Result<Vec<(String, i64)>> {
    let prefix = norm_prefix(root.unwrap_or(""));
    let mut stmt = conn.prepare(
        "SELECT COALESCE(NULLIF(TRIM(category), ''), '未分类') AS c, COUNT(*)
           FROM books
          WHERE (?1 = '' OR file_path LIKE ?1 || '%' ESCAPE '\\')
            AND COALESCE(status, '') NOT IN ('trash', 'archived')
          GROUP BY c
          ORDER BY (c = '未分类') ASC, COUNT(*) DESC, c ASC",
    )?;
    let rows = stmt.query_map([prefix], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 把一批书归入指定分类，返回受影响行数。
pub fn set_category(conn: &mut Connection, keys: &[String], category: &str) -> Result<usize> {
    let cat = norm_category(category);
    let tx = conn.transaction()?;
    let mut n = 0usize;
    {
        let mut stmt = tx.prepare(
            "UPDATE books SET category = ?1, updated_at = datetime('now','localtime')
             WHERE quick_hash = ?2",
        )?;
        for k in keys {
            n += stmt.execute(rusqlite::params![cat, k])?;
        }
    }
    tx.commit()?;
    Ok(n)
}

/// 分类改名：新名字已存在时等价于合并。
pub fn rename_category(conn: &mut Connection, old: &str, new: &str) -> Result<usize> {
    let old = norm_category(old);
    let new = norm_category(new);
    if old == new {
        return Ok(0);
    }
    let n = conn.execute(
        "UPDATE books SET category = ?1, updated_at = datetime('now','localtime')
         WHERE COALESCE(NULLIF(TRIM(category), ''), '未分类') = ?2",
        rusqlite::params![new, old],
    )?;
    Ok(n)
}

/// 删除分类：该分类下的书统一回到「未分类」。
pub fn delete_category(conn: &mut Connection, name: &str) -> Result<usize> {
    let name = norm_category(name);
    if name == "未分类" {
        anyhow::bail!("「未分类」不能删除");
    }
    let n = conn.execute(
        "UPDATE books SET category = '未分类', updated_at = datetime('now','localtime')
         WHERE COALESCE(NULLIF(TRIM(category), ''), '未分类') = ?1",
        [name],
    )?;
    Ok(n)
}

/// 加入 / 移出待读清单，返回受影响行数。
pub fn set_toread(conn: &mut Connection, keys: &[String], value: bool) -> Result<usize> {
    let tx = conn.transaction()?;
    let mut n = 0usize;
    {
        let mut stmt = tx.prepare(
            "UPDATE books SET toread = ?1, updated_at = datetime('now','localtime')
             WHERE quick_hash = ?2",
        )?;
        let v = if value { 1 } else { 0 };
        for k in keys {
            n += stmt.execute(rusqlite::params![v, k])?;
        }
    }
    tx.commit()?;
    Ok(n)
}

/// R6-02 整理后同步磁盘路径。按旧路径精确匹配，避免误改同内容的副本。
/// 按 key 取行 id（操作日志要 book_id，前端手里只有 key）。
pub fn id_by_key(conn: &Connection, quick_hash: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM books WHERE quick_hash = ?1 ORDER BY id LIMIT 1",
        [quick_hash],
        |r| r.get(0),
    )
    .ok()
}

pub fn update_file_path(conn: &Connection, old_path: &str, new_path: &str) -> Result<usize> {
    let n = conn.execute(
        "UPDATE books SET file_path = ?2, updated_at = datetime('now', 'localtime')
         WHERE file_path = ?1",
        rusqlite::params![old_path, new_path],
    )?;
    Ok(n)
}

/// 元数据编辑对话框提交的内容（R4-05）。空字符串按“清空”处理。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BookPatch {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    pub isbn: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub language: Option<String>,
    pub series: Option<String>,
    pub volume: Option<String>,
    pub description: Option<String>,
}

fn clean(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// 0.1.76：出版日期只保留 ISO 时间戳的日期部分（`2020-01-01T00:00:00Z` → `2020-01-01`）。
/// 只截 `T` / 空格前的部分，并且必须是 `YYYY-MM-DD` 才改；`2020`、`2020年3月` 这类
/// 本身就是合法的不完整日期原样保留，不伪造精度。
pub fn normalize_publish_date(v: Option<String>) -> Option<String> {
    let s = clean(v)?;
    let head = s.split(['T', 't', ' ']).next().unwrap_or("").trim();
    if head.len() == 10
        && head.as_bytes()[4] == b'-'
        && head.as_bytes()[7] == b'-'
        && head
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        Some(head.to_string())
    } else {
        Some(s)
    }
}

#[cfg(test)]
mod publish_date_tests {
    use super::normalize_publish_date as n;

    #[test]
    fn strips_iso_timestamp() {
        assert_eq!(
            n(Some("2020-01-01T00:00:00Z".into())).as_deref(),
            Some("2020-01-01")
        );
        assert_eq!(
            n(Some("2020-01-01 08:30:00".into())).as_deref(),
            Some("2020-01-01")
        );
    }

    #[test]
    fn keeps_incomplete_and_invalid_dates() {
        assert_eq!(n(Some("2020".into())).as_deref(), Some("2020"));
        assert_eq!(n(Some("2020-03".into())).as_deref(), Some("2020-03"));
        assert_eq!(n(Some("2020年3月".into())).as_deref(), Some("2020年3月"));
        assert_eq!(n(None), None);
        assert_eq!(n(Some("  ".into())), None);
    }
}

fn volume_number(raw: &str) -> Option<i64> {
    let bytes = raw.trim().as_bytes();
    let start = bytes.iter().position(|b| b.is_ascii_digit())?;
    let digits: String = bytes[start..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .map(|b| *b as char)
        .collect();
    digits.parse::<i64>().ok()
}

/// 元数据写回前的快照（B-06）。
///
/// 批量识别会把候选的 `title/author/publisher/isbn/language/description` 直接覆盖上去，
/// 却没有留退路：一次误识别只能靠「备份恢复」回到从前。
/// 这里把整行元数据在写回前存一份，撤销时原样写回。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaSnapshot {
    pub key: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author_raw: Option<String>,
    pub author_id: Option<i64>,
    pub isbn: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub series_id: Option<i64>,
    pub volume: Option<i64>,
    pub volume_raw: Option<String>,
    pub cover_path: Option<String>,
    pub meta_source: Option<String>,
    pub confidence: Option<f64>,
    pub status: Option<String>,
}

/// 取一本书写回之前的元数据快照；书不存在返回 `None`。
pub fn snapshot_meta(conn: &Connection, quick_hash: &str) -> Result<Option<MetaSnapshot>> {
    let snap = conn
        .query_row(
            "SELECT title, subtitle, author_raw, author_id, isbn, publisher, publish_date,
                    language, description, series_id, volume, volume_raw, cover_path,
                    meta_source, confidence, status
               FROM books WHERE quick_hash = ?1 ORDER BY id LIMIT 1",
            [quick_hash],
            |r| {
                Ok(MetaSnapshot {
                    key: quick_hash.to_string(),
                    title: r.get(0)?,
                    subtitle: r.get(1)?,
                    author_raw: r.get(2)?,
                    author_id: r.get(3)?,
                    isbn: r.get(4)?,
                    publisher: r.get(5)?,
                    publish_date: r.get(6)?,
                    language: r.get(7)?,
                    description: r.get(8)?,
                    series_id: r.get(9)?,
                    volume: r.get(10)?,
                    volume_raw: r.get(11)?,
                    cover_path: r.get(12)?,
                    meta_source: r.get(13)?,
                    confidence: r.get(14)?,
                    status: r.get(15)?,
                })
            },
        )
        .optional()?;
    Ok(snap)
}

/// 撤销：把快照里的元数据写回（按 key 覆盖所有同内容行）。
pub fn restore_meta(conn: &mut Connection, snaps: &[MetaSnapshot]) -> Result<usize> {
    if snaps.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction()?;
    let mut n = 0usize;
    {
        let mut stmt = tx.prepare(
            "UPDATE books SET
                title = ?2, subtitle = ?3, author_raw = ?4, author_id = ?5, isbn = ?6,
                publisher = ?7, publish_date = ?8, language = ?9, description = ?10,
                series_id = ?11, volume = ?12, volume_raw = ?13, cover_path = ?14,
                meta_source = ?15, confidence = ?16, status = COALESCE(?17, status),
                updated_at = datetime('now', 'localtime')
              WHERE quick_hash = ?1",
        )?;
        for s in snaps {
            n += stmt.execute(rusqlite::params![
                s.key,
                s.title,
                s.subtitle,
                s.author_raw,
                s.author_id,
                s.isbn,
                s.publisher,
                s.publish_date,
                s.language,
                s.description,
                s.series_id,
                s.volume,
                s.volume_raw,
                s.cover_path,
                s.meta_source,
                s.confidence,
                s.status,
            ])?;
        }
    }
    tx.commit()?;
    Ok(n)
}

/// 手动编辑后整行覆盖元数据（R4-05）。与 `apply_metadata` 不同：
/// 这里以表单为准，空值就是清空，并标记 `meta_source='manual'`。
pub fn update_book_metadata(
    conn: &Connection,
    quick_hash: &str,
    patch: &BookPatch,
) -> Result<usize> {
    let title = clean(patch.title.clone());
    let subtitle = clean(patch.subtitle.clone());
    let author = clean(patch.author.clone());
    let isbn = clean(patch.isbn.clone());
    let publisher = clean(patch.publisher.clone());
    let publish_date = normalize_publish_date(patch.publish_date.clone());
    let language = clean(patch.language.clone());
    let description = clean(patch.description.clone());
    let volume_raw = clean(patch.volume.clone());

    let series_id: Option<i64> = match clean(patch.series.clone()) {
        None => None,
        Some(name) => {
            if let Some(id) = conn
                .query_row(
                    "SELECT id FROM series WHERE name = ?1 LIMIT 1",
                    [&name],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
            {
                Some(id)
            } else {
                conn.execute(
                    "INSERT INTO series (name, created_at, updated_at)
                     VALUES (?1, datetime('now', 'localtime'), datetime('now', 'localtime'))",
                    [&name],
                )?;
                Some(conn.last_insert_rowid())
            }
        }
    };
    let volume = volume_raw.as_deref().and_then(volume_number);
    // B-04：作者改名要把 `author_id` 一起换（左栏走的是 authors.name_zh）
    let author_id = match author.as_deref() {
        Some(n) => resolve_author(conn, n)?,
        None => None,
    };

    let mut stmt = conn.prepare(
        "UPDATE books SET
            title = ?2,
            subtitle = ?3,
            author_raw = ?4,
            author_id = COALESCE(?13, author_id),
            isbn = ?5,
            publisher = ?6,
            publish_date = ?7,
            language = ?8,
            description = ?9,
            series_id = ?10,
            volume = ?11,
            volume_raw = ?12,
            meta_source = 'manual',
            confidence = 100,
            -- R7 B2：手工确认过元数据的书不再算「待整理」
            status = CASE WHEN COALESCE(status, '') IN ('pending', '') THEN 'ok' ELSE status END,
            updated_at = datetime('now', 'localtime')
         WHERE quick_hash = ?1",
    )?;
    let n = stmt.execute(rusqlite::params![
        quick_hash,
        title,
        subtitle,
        author,
        isbn,
        publisher,
        publish_date,
        language,
        description,
        series_id,
        volume,
        volume_raw,
        author_id,
    ])?;
    Ok(n)
}

/// 0.1.85：清洗前留的原值一键恢复。
/// `fields` 取 `title` / `intro` / `publisher`；恢复后把对应 `original_*` 清空，
/// 这样下次清洗还能重新记一份原值。只改数据库副本，不碰电子书文件。
pub fn restore_original_meta(
    conn: &Connection,
    quick_hash: &str,
    fields: &[String],
) -> Result<usize> {
    let mut changed = 0usize;
    for f in fields {
        let (col, orig) = match f.as_str() {
            "title" => ("title", "original_title"),
            "intro" | "description" => ("description", "original_intro"),
            "publisher" => ("publisher", "original_publisher"),
            _ => continue,
        };
        changed += conn.execute(
            &format!(
                "UPDATE books SET
                    {col} = COALESCE({orig}, {col}),
                    {orig} = NULL,
                    updated_at = datetime('now', 'localtime')
                  WHERE quick_hash = ?1 AND {orig} IS NOT NULL"
            ),
            [quick_hash],
        )?;
    }
    Ok(changed)
}

/// 封面替换后只改封面路径（R4-05）。
pub fn set_cover_path(conn: &Connection, quick_hash: &str, path: &str) -> Result<usize> {
    let n = conn.execute(
        "UPDATE books SET cover_path = ?2,
            meta_source = 'manual',
            updated_at = datetime('now', 'localtime')
         WHERE quick_hash = ?1",
        rusqlite::params![quick_hash, path],
    )?;
    Ok(n)
}

/// 写回 EPUB 后文件指纹变了：把行里的 key/大小/mtime 一起换掉（R4-06）。
pub fn rekey_book(
    conn: &Connection,
    old_key: &str,
    new_key: &str,
    file_size: i64,
    file_mtime: f64,
) -> Result<usize> {
    let n = conn.execute(
        "UPDATE books SET quick_hash = ?2, file_size = ?3, file_mtime = ?4,
            updated_at = datetime('now', 'localtime')
         WHERE quick_hash = ?1",
        rusqlite::params![old_key, new_key, file_size, file_mtime],
    )?;
    Ok(n)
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
    // 0.1.74：本函数直接把 schema_version 写成 SCHEMA_VERSION，不走 MIGRATIONS，
    // 所以 library_roots 必须在这里也建一次，否则 CLI 新建的库会永久缺表
    //（之后 open_readwrite 见 cur >= 9 会直接跳过迁移，补不回来）。
    crate::roots::ensure_table(conn)?;
    // v5 之前建的老库不会因为 CREATE TABLE IF NOT EXISTS 长出新列，这里逐列补齐。
    ensure_column(
        conn,
        "reading_sessions",
        "auto",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    // v11 的两列：新库由 DDL 建好，这里兜住「DDL 之后又被老代码建过」的库
    ensure_column(conn, "books", "category", "TEXT NOT NULL DEFAULT '未分类'")?;
    ensure_column(conn, "books", "toread", "INTEGER NOT NULL DEFAULT 0")?;
    // v12：书签颜色 / 类型列，老库 bookmarks 表可能没有
    ensure_column(conn, "bookmarks", "color", "TEXT DEFAULT '#ffe08a'")?;
    ensure_column(conn, "bookmarks", "kind", "TEXT DEFAULT 'bookmark'")?;
    // v12+（0.2.10）：译者列，版权页/扉页「译」抽出来单独存，老库补空
    ensure_column(conn, "books", "translator", "TEXT")?;
    // v15（0.2.12）：全文搜索表，新建库也要有
    crate::fulltext::ensure_tables(conn)?;
    // v16（0.2.12）：离线词典注册表，新建库也要有
    ensure_dictionaries_table(conn)?;
    conn.execute(
        "INSERT OR REPLACE INTO schema_version(ver, applied_at) VALUES (?1, ?2)",
        (SCHEMA_VERSION, chrono::Utc::now().to_rfc3339()),
    )?;
    Ok(())
}

/// 幂等补列：`table` 里没有 `col` 才 `ALTER TABLE ADD COLUMN`。
fn ensure_column(conn: &Connection, table: &str, col: &str, decl: &str) -> Result<()> {
    let table_exists: bool = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |r| r.get::<_, i64>(0),
    )? > 0;
    if !table_exists {
        return Ok(());
    }
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let exists = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .any(|name| name.eq_ignore_ascii_case(col));
    drop(stmt);
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}"))?;
    }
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
  translator     TEXT,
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
  original_title     TEXT,
  original_intro     TEXT,
  original_publisher TEXT,
  category       TEXT NOT NULL DEFAULT '未分类',
  toread         INTEGER NOT NULL DEFAULT 0,
  added_at       TEXT,
  updated_at     TEXT
);
CREATE INDEX IF NOT EXISTS ix_books_status ON books(status);
CREATE INDEX IF NOT EXISTS ix_books_author ON books(author_id);
CREATE INDEX IF NOT EXISTS ix_books_series ON books(series_id, volume);
CREATE INDEX IF NOT EXISTS ix_books_isbn ON books(isbn);
CREATE INDEX IF NOT EXISTS ix_books_quick_hash ON books(quick_hash);
CREATE INDEX IF NOT EXISTS ix_books_sort ON books(COALESCE(updated_at, added_at) DESC);
CREATE INDEX IF NOT EXISTS ix_books_favorite ON books(favorite);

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
  auto INTEGER NOT NULL DEFAULT 0,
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

CREATE TABLE IF NOT EXISTS book_prefs (
  quick_hash TEXT PRIMARY KEY,
  prefs_json TEXT NOT NULL,
  updated_at TEXT
);

CREATE TABLE IF NOT EXISTS recent_opens (
  quick_hash TEXT PRIMARY KEY,
  file_path  TEXT NOT NULL,
  title      TEXT,
  author     TEXT,
  format     TEXT,
  opened_at  TEXT,
  opens      INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS ix_recent_opened ON recent_opens(opened_at DESC);
"#;

// ---------------------------------------------------------------- 操作日志（R8 B2）

/// `task_log` 保留条数。再多也没人看，只留最近的。
pub const MAX_TASK_LOG: i64 = 2000;

/// 一条整理/搬运记录（写进 `library_items`）。
///
/// 这张表从建库起就在，但一直到 0.1.65 都没有任何写入——整理完的书
/// 「谁在什么时候搬去了哪」全靠用户自己记。现在每次搬运都落一行，
/// 成功失败都记，出问题时能按 batch_id 回溯整批。
pub struct ItemLog<'a> {
    pub book_id: i64,
    pub source_path: &'a str,
    pub target_dir: &'a str,
    pub target_name: &'a str,
    pub target_path: &'a str,
    /// `rename` / `move` / `copy` / `trash` / `untrash`
    pub action: &'a str,
    /// `ok` / `failed` / `skipped` / `pending`
    pub result: &'a str,
    pub message: Option<&'a str>,
    pub batch_id: &'a str,
}

pub fn log_item(conn: &Connection, e: &ItemLog<'_>) -> Result<i64> {
    conn.execute(
        "INSERT INTO library_items
           (book_id, source_path, target_dir, target_name, target_path,
            action, result, message, batch_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        rusqlite::params![
            e.book_id,
            e.source_path,
            e.target_dir,
            e.target_name,
            e.target_path,
            e.action,
            e.result,
            e.message,
            e.batch_id,
            chrono::Local::now().to_rfc3339(),
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// 搬运结束后回填结果（先登记 pending，落地后改 ok/failed）。
pub fn set_item_result(
    conn: &Connection,
    item_id: i64,
    result: &str,
    message: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE library_items SET result = ?2, message = COALESCE(?3, message) WHERE id = ?1",
        rusqlite::params![item_id, result, message],
    )?;
    Ok(())
}

/// 记一条任务日志。超过 `MAX_TASK_LOG` 条时裁掉最老的。
pub fn log_task(
    conn: &Connection,
    level: &str,
    action: &str,
    book_id: Option<i64>,
    message: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO task_log (ts, level, action, book_id, message) VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            chrono::Local::now().to_rfc3339(),
            level,
            action,
            book_id,
            message
        ],
    )?;
    conn.execute(
        "DELETE FROM task_log WHERE id <= (SELECT MAX(id) FROM task_log) - ?1",
        [MAX_TASK_LOG],
    )?;
    Ok(())
}

/// 一条任务日志行（给「活动记录」面板用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskLogRow {
    pub id: i64,
    pub ts: String,
    pub level: String,
    pub action: String,
    pub book_id: Option<i64>,
    pub message: String,
}

pub fn recent_tasks(conn: &Connection, limit: usize) -> Result<Vec<TaskLogRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, ts, level, COALESCE(action, ''), book_id, COALESCE(message, '')
           FROM task_log ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], |r| {
            Ok(TaskLogRow {
                id: r.get(0)?,
                ts: r.get(1)?,
                level: r.get(2)?,
                action: r.get(3)?,
                book_id: r.get(4)?,
                message: r.get(5)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 一次整理/搬运的批次号（时间戳，前端与日志共用）。
pub fn new_batch_id() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// `library_items` 的一行（撤销时要从表里把整批读回来）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemLogRow {
    pub id: i64,
    pub book_id: i64,
    pub source_path: String,
    pub target_dir: String,
    pub target_name: String,
    pub target_path: String,
    pub action: String,
    pub result: String,
    pub message: Option<String>,
}

/// 找最近一个「还能撤销」的搬运批次：只认真的搬成了（result='ok'）的
/// rename / move / trash，撤销过的批次会被标成 'undone' 自动排除。
pub fn latest_undo_batch(conn: &Connection) -> Result<Option<(String, Vec<ItemLogRow>)>> {
    let batch: Option<String> = conn
        .query_row(
            "SELECT batch_id FROM library_items
              WHERE action IN ('rename','move','trash') AND result = 'ok'
                AND batch_id IS NOT NULL AND batch_id <> ''
              ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(batch) = batch else { return Ok(None) };
    let mut stmt = conn.prepare(
        "SELECT id, book_id, COALESCE(source_path,''), COALESCE(target_dir,''),
                COALESCE(target_name,''), target_path, action, result, message
           FROM library_items WHERE batch_id = ?1 AND result = 'ok' ORDER BY id",
    )?;
    let rows = stmt
        .query_map([&batch], |r| {
            Ok(ItemLogRow {
                id: r.get(0)?,
                book_id: r.get(1)?,
                source_path: r.get(2)?,
                target_dir: r.get(3)?,
                target_name: r.get(4)?,
                target_path: r.get(5)?,
                action: r.get(6)?,
                result: r.get(7)?,
                message: r.get(8)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if rows.is_empty() {
        return Ok(None);
    }
    Ok(Some((batch, rows)))
}

/// 撤销完把整批标掉，避免同一批被撤销两次（文件已经搬回去了，再搬一次会报错）。
pub fn mark_batch_undone(conn: &Connection, batch: &str) -> Result<usize> {
    Ok(conn.execute(
        "UPDATE library_items SET result = 'undone' WHERE batch_id = ?1 AND result = 'ok'",
        [batch],
    )?)
}

/// 按 id 取指纹（撤销要从行 id 还原出前端认的 key）。
pub fn quick_hash_of(conn: &Connection, id: i64) -> Option<String> {
    conn.query_row("SELECT quick_hash FROM books WHERE id = ?1", [id], |r| {
        r.get(0)
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_log_records_pending_then_result() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (quick_hash, title, file_path, format) VALUES ('k1','书','E:\\a.epub','epub')",
            [],
        )
        .unwrap();
        let log = ItemLog {
            book_id: 1,
            source_path: r"E:\lib\a.epub",
            target_dir: r"E:\lib\归档",
            target_name: "三国演义.epub",
            target_path: r"E:\lib\归档\三国演义.epub",
            action: "move",
            result: "pending",
            message: None,
            batch_id: "20261205-120000",
        };
        let id = log_item(&conn, &log).unwrap();
        let (result, msg): (String, Option<String>) = conn
            .query_row(
                "SELECT result, message FROM library_items WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(result, "pending");
        assert!(msg.is_none());

        // 搬失败回填原因，整批能按 batch_id 捞回来
        set_item_result(&conn, id, "failed", Some("目标已存在")).unwrap();
        let (result, msg): (String, Option<String>) = conn
            .query_row(
                "SELECT result, message FROM library_items WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(result, "failed");
        assert_eq!(msg.as_deref(), Some("目标已存在"));
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM library_items WHERE batch_id = '20261205-120000'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn task_log_trims_old_rows() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        for i in 0..(MAX_TASK_LOG + 5) {
            log_task(&conn, "info", "scan", None, &format!("第 {i} 次扫描")).unwrap();
        }
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM task_log", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, MAX_TASK_LOG, "只留最近 {MAX_TASK_LOG} 条");
        let last = recent_tasks(&conn, 2).unwrap();
        assert_eq!(last[0].message, format!("第 {} 次扫描", MAX_TASK_LOG + 4));
        assert_eq!(last[0].action, "scan");
        assert!(last[0].book_id.is_none());
    }

    #[test]
    fn id_by_key_finds_first_row() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (quick_hash, title, file_path, format) VALUES ('k1','书','E:\\a.epub','epub')",
            [],
        )
        .unwrap();
        assert_eq!(id_by_key(&conn, "k1"), Some(1));
        assert_eq!(id_by_key(&conn, "没有这个"), None);
    }

    #[test]
    fn latest_undo_batch_skips_undone_batches() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (quick_hash, title, file_path, format) VALUES ('k1','书','E:\\a.epub','epub')",
            [],
        )
        .unwrap();
        let mk = |batch: &str, action: &str, result: &str| {
            log_item(
                &conn,
                &ItemLog {
                    book_id: 1,
                    source_path: "E:\\a.epub",
                    target_dir: "E:\\归档",
                    target_name: "a.epub",
                    target_path: "E:\\归档\\a.epub",
                    action,
                    result,
                    message: None,
                    batch_id: batch,
                },
            )
            .unwrap();
        };
        mk("b1", "move", "ok");
        mk("b2", "trash", "ok");

        let (batch, rows) = latest_undo_batch(&conn).unwrap().unwrap();
        assert_eq!(batch, "b2");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, "trash");
        assert_eq!(rows[0].source_path, "E:\\a.epub");

        // 撤销过的批次不许再被捞出来
        assert_eq!(mark_batch_undone(&conn, "b2").unwrap(), 1);
        let (batch, _) = latest_undo_batch(&conn).unwrap().unwrap();
        assert_eq!(batch, "b1");
        assert_eq!(quick_hash_of(&conn, 1).as_deref(), Some("k1"));

        mark_batch_undone(&conn, "b1").unwrap();
        assert!(latest_undo_batch(&conn).unwrap().is_none());
    }

    #[test]
    fn recent_opens_touch_list_clear() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        recent_touch(&conn, "k1", r"E:\a.txt", "书一", "作者甲", "txt").unwrap();
        recent_touch(&conn, "k2", r"E:\b.md", "书二", "", "md").unwrap();
        // 同 key 再开一次：次数加一，标题不被空值覆盖
        recent_touch(&conn, "k1", r"E:\a.txt", "", "", "txt").unwrap();
        let list = recent_list(&conn, 10).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].quick_hash, "k1", "后打开的排前面");
        assert_eq!(list[0].opens, 2);
        assert_eq!(list[0].title, "书一");
        assert_eq!(list[1].author, "");
        assert_eq!(recent_clear(&conn).unwrap(), 2);
        assert!(recent_list(&conn, 10).unwrap().is_empty());
    }

    #[test]
    fn migrate_creates_recent_opens_on_old_db() {
        let conn = Connection::open_in_memory().unwrap();
        // Python 时代的老库：books 表在，但没有 schema_version、没有 recent_opens
        conn.execute_batch(
            "CREATE TABLE books (id INTEGER PRIMARY KEY, file_path TEXT, quick_hash TEXT,
                                 format TEXT, status TEXT, author_id INTEGER, series_id INTEGER,
                                 volume INTEGER, isbn TEXT, favorite INTEGER,
                                 added_at TEXT, updated_at TEXT);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='recent_opens'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            schema_version(&conn).unwrap(),
            SCHEMA_VERSION,
            "补完要记到最新版本"
        );
    }

    #[test]
    fn migrate_chain_records_every_step() {
        let conn = Connection::open_in_memory().unwrap();
        // 没有 schema_version 表 = Python 时代的老库
        conn.execute_batch(
            "CREATE TABLE books (id INTEGER PRIMARY KEY, file_path TEXT, quick_hash TEXT,
                                 format TEXT, status TEXT, author_id INTEGER, series_id INTEGER,
                                 volume INTEGER, isbn TEXT, favorite INTEGER,
                                 added_at TEXT, updated_at TEXT);",
        )
        .unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 0);
        migrate(&conn).unwrap();

        let vers: Vec<i64> = conn
            .prepare("SELECT ver FROM schema_version ORDER BY ver")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let want: Vec<i64> = MIGRATIONS.iter().map(|(v, _)| *v).collect();
        assert_eq!(vers, want, "每一步都要落一行版本记录");
        // 幂等：再跑一次什么都不做
        migrate(&conn).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, MIGRATIONS.len() as i64);
    }

    #[test]
    fn migrate_adds_v6_indexes_on_v5_db() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        // 假装是 v5 库：删掉新索引、版本退回 5
        conn.execute_batch(
            "DROP INDEX IF EXISTS ix_books_quick_hash;
             DROP INDEX IF EXISTS ix_books_sort;
             DROP INDEX IF EXISTS ix_books_favorite;
             DELETE FROM schema_version;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO schema_version(ver, applied_at) VALUES (5, '2026-12-01')",
            [],
        )
        .unwrap();
        migrate(&conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
        let names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='index' AND tbl_name='books'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for want in ["ix_books_quick_hash", "ix_books_sort", "ix_books_favorite"] {
            assert!(names.iter().any(|n| n == want), "缺索引 {want}：{names:?}");
        }
        // 数据不受影响
        conn.execute(
            "INSERT INTO books (quick_hash, title, file_path, format) VALUES ('k1','书','E:\\a.epub','epub')",
            [],
        )
        .unwrap();
        assert_eq!(book_count(&conn).unwrap(), 1);
    }

    #[test]
    fn migrate_backs_up_the_file_before_upgrading() {
        let dir = std::env::temp_dir().join(format!("bookshelf-migbak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("library.db");

        // 造一个 v5 库：有数据、有版本记录、缺 v6 索引
        {
            let conn = Connection::open(&path).unwrap();
            init_schema(&conn).unwrap();
            conn.execute(
                "INSERT INTO books (quick_hash, title, file_path, format) VALUES ('k1','老书','E:\\a.epub','epub')",
                [],
            )
            .unwrap();
            conn.execute_batch(
                "DROP INDEX IF EXISTS ix_books_quick_hash; DELETE FROM schema_version;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO schema_version(ver, applied_at) VALUES (5, '2026-12-01')",
                [],
            )
            .unwrap();
        }

        let conn = open_readwrite(&path).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
        drop(conn);
        let books: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("library.db.bak-v5-"))
            .collect();
        assert_eq!(books.len(), 1, "升级前要留一份 v5 备份：{books:?}");
        assert!(path.is_file());
        // v14（0.2.11）：老库缺 locator_json 的两张表被幂等补列；再跑一次也不报错
        let conn = open_readwrite(&path).unwrap();
        conn.execute_batch(
            "ALTER TABLE reading_state DROP COLUMN locator_json;
             ALTER TABLE bookmarks DROP COLUMN locator_json;",
        )
        .unwrap();
        m_v14_locator_columns(&conn).unwrap();
        m_v14_locator_columns(&conn).unwrap();
        let cols = |t: &str| {
            let mut st = conn.prepare(&format!("PRAGMA table_info({t})")).unwrap();
            st.query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .map(|r| r.unwrap())
                .collect::<Vec<_>>()
        };
        assert!(cols("reading_state").iter().any(|c| c == "locator_json"));
        assert!(cols("bookmarks").iter().any(|c| c == "locator_json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn like_escape_trims_wildcards() {
        assert_eq!(like_escape("a%b"), "a\\%b");
        assert_eq!(like_escape("a_b"), "a\\_b");
        assert_eq!(like_escape(r"E:\书_库"), "E:\\\\书\\_库");
        assert_eq!(like_escape("正常书名"), "正常书名");
    }

    #[test]
    fn search_treats_percent_and_underscore_literally() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        for (k, title) in [
            ("k1", "银河帝国_基地"),
            ("k2", "银河帝国X基地"),
            ("k3", "一百%满意"),
        ] {
            conn.execute(
                "INSERT INTO books (quick_hash, title, file_path, format, status)
                 VALUES (?1, ?2, ?3, 'epub', 'active')",
                rusqlite::params![k, title, format!("E:\\{k}.epub")],
            )
            .unwrap();
        }
        let q = |s: &str| {
            let f = BookFilter {
                q: Some(s.to_string()),
                ..Default::default()
            };
            query_books(&conn, &f, -1).unwrap().len()
        };
        assert_eq!(q("银河帝国_基地"), 1, "下划线要当字面量");
        assert_eq!(q("一百%"), 1, "% 要当字面量");
        assert_eq!(q("银河帝国"), 2);
    }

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
    fn migrate_adds_auto_without_touching_other_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE reading_sessions (id INTEGER PRIMARY KEY, book_id INTEGER NOT NULL,
               started_at TEXT NOT NULL, ended_at TEXT, seconds INTEGER DEFAULT 0,
               pages INTEGER DEFAULT 0, device TEXT DEFAULT 'desktop');",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let cols: Vec<String> = conn
            .prepare("PRAGMA table_info(reading_sessions)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert!(cols.contains(&"auto".to_string()));
        assert!(cols.contains(&"device".to_string()), "原有列不能动");
        // 表都不存在时也不能报错（新库在建表前先打开）
        let empty = Connection::open_in_memory().unwrap();
        migrate(&empty).unwrap();
    }

    #[test]
    fn legacy_db_gains_auto_column_on_reading_sessions() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE reading_sessions (
               id INTEGER PRIMARY KEY, book_id INTEGER NOT NULL, started_at TEXT NOT NULL,
               ended_at TEXT, seconds INTEGER DEFAULT 0, pages INTEGER DEFAULT 0,
               device TEXT DEFAULT 'desktop');",
        )
        .unwrap();
        init_schema(&conn).unwrap();
        let has_auto: bool = conn
            .prepare("PRAGMA table_info(reading_sessions)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|r| r.ok())
            .any(|c| c == "auto");
        assert!(has_auto, "老库要补上 auto 列");
        // 再跑一次不能报错（幂等）
        init_schema(&conn).unwrap();
    }

    #[test]
    fn upsert_surfaces_write_failure_instead_of_counting_it() {
        // R8 B1：库变成只读后，写入必须冒泡成 Err。
        // 以前是 `Err(_) => stats.failed += 1` 然后照旧 commit，调用方拿到的是
        // 「成功 0 本」，用户以为书已经导进去了。
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.pragma_update(None, "query_only", "ON").unwrap();
        let input = BookInput {
            file_path: r"D:\lib\ro.epub".to_string(),
            quick_hash: "ro".to_string(),
            file_size: 1,
            format: "epub".to_string(),
            title: Some("只读".to_string()),
            ..Default::default()
        };
        let err = upsert_books(&mut conn, &[input]).unwrap_err();
        assert!(format!("{err:#}").contains("写入书目失败"), "{err:#}");
    }

    #[test]
    fn mark_missing_surfaces_write_failure() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        conn.pragma_update(None, "query_only", "ON").unwrap();
        assert!(mark_missing(&mut conn, &[r"D:\lib\gone.epub".to_string()]).is_err());
    }

    #[test]
    fn open_readwrite_fails_loudly_on_readonly_file() {
        // 验收口径：库文件设只读 → 打开可写时明确报错，而不是静默拿到一个只读连接
        let dir = std::env::temp_dir().join(format!("bs_ro_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("library.db");
        {
            let conn = Connection::open(&p).unwrap();
            init_schema(&conn).unwrap();
        }
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&p, perms).unwrap();

        let res = open_readwrite(&p);
        let mut perms = std::fs::metadata(&p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&p, perms).unwrap();
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(res.is_err(), "只读库打开可写连接必须报错");
    }

    #[test]
    fn open_readwrite_refuses_to_create_missing_db() {
        let dir = std::env::temp_dir().join(format!("bs_nocreate_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("library.db");
        // 文件不存在：open_readwrite 必须报错，不能静默新建空库
        assert!(!p.exists());
        let res = open_readwrite(&p);
        assert!(res.is_err(), "缺失库文件必须报错，而不是静默创建空库");
        assert!(!p.exists(), "报错后不得留下库文件");
        // open_readwrite_create 才允许创建（首次安装建库路径）
        let created = open_readwrite_create(&p);
        assert!(created.is_ok(), "显式建库必须成功");
        assert!(p.exists());
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir_all(&dir);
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
    fn query_books_filters_by_author_and_folder_and_facets_counts() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let mk = |path: &str, title: &str, author: &str| BookInput {
            file_path: path.to_string(),
            quick_hash: path.to_string(),
            file_size: 1,
            format: "epub".to_string(),
            title: Some(title.to_string()),
            author_raw: Some(author.to_string()),
            meta_source: Some("embedded".to_string()),
            ..Default::default()
        };
        upsert_books(
            &mut conn,
            &[
                mk(r"D:\lib\a.epub", "A1", "龙炎"),
                mk(r"D:\lib\a2.epub", "A2", "龙炎"),
                mk(r"D:\lib\sub\b.epub", "B", "王小波"),
                mk(r"D:\other\c.epub", "C", "王小波"),
            ],
        )
        .unwrap();

        // 作者筛选：只命中该作者、且在本目录下
        let f = BookFilter {
            root: Some(r"D:\lib".to_string()),
            author: Some("龙炎".to_string()),
            ..Default::default()
        };
        let got = query_books(&conn, &f, -1).unwrap();
        assert_eq!(got.len(), 2, "龙炎只有两本");
        assert!(got.iter().all(|b| b.author_raw.as_deref() == Some("龙炎")));

        // 文件夹筛选：只取 sub 子目录
        let f = BookFilter {
            root: Some(r"D:\lib".to_string()),
            folder: Some(r"D:\lib\sub".to_string()),
            ..Default::default()
        };
        assert_eq!(query_books(&conn, &f, -1).unwrap().len(), 1);

        // 空条件等价于全库
        assert_eq!(
            query_books(&conn, &BookFilter::default(), -1)
                .unwrap()
                .len(),
            4
        );

        // 搜索：书名 / 作者 / 路径任一命中，且能和其它条件叠加
        let f = BookFilter {
            q: Some("A1".to_string()),
            ..Default::default()
        };
        assert_eq!(query_books(&conn, &f, -1).unwrap().len(), 1);
        let f = BookFilter {
            root: Some(r"D:\lib".to_string()),
            q: Some("龙炎".to_string()),
            ..Default::default()
        };
        assert_eq!(query_books(&conn, &f, -1).unwrap().len(), 2, "按作者命中");
        let f = BookFilter {
            q: Some("a2.epub".to_string()),
            ..Default::default()
        };
        assert_eq!(query_books(&conn, &f, -1).unwrap().len(), 1, "按文件名命中");

        // 聚合：作者计数与一级子目录
        let fs = facets(&conn, Some(r"D:\lib")).unwrap();
        assert_eq!(fs.total, 3);
        let longyan = fs.authors.iter().find(|a| a.name == "龙炎").unwrap();
        assert_eq!(longyan.count, 2);
        let sub = fs.folders.iter().find(|d| d.name == "sub").unwrap();
        assert_eq!(sub.count, 1, "lib 根下的书不算文件夹");
        assert!(fs.series.is_empty() && fs.tags.is_empty(), "没数据时为空");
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
        let st = upsert_books(&mut conn, std::slice::from_ref(&first)).unwrap();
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

    #[test]
    fn update_book_metadata_sets_fields_series_and_clears_empty() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D:\books\b.epub".into(),
                quick_hash: "hk".into(),
                file_size: 10,
                format: "epub".into(),
                title: Some("旧书名".into()),
                author_raw: Some("旧作者".into()),
                publisher: Some("旧出版社".into()),
                ..Default::default()
            }],
        )
        .unwrap();

        let patch = BookPatch {
            title: Some("  新书名  ".into()),
            subtitle: Some("副标题".into()),
            author: Some("新作者".into()),
            publisher: Some("".into()),
            series: Some("某系列".into()),
            volume: Some("第3卷".into()),
            ..Default::default()
        };
        assert_eq!(update_book_metadata(&conn, "hk", &patch).unwrap(), 1);

        let d = book_detail(&conn, "hk").unwrap().unwrap();
        assert_eq!(d.title.as_deref(), Some("新书名"));
        assert_eq!(d.author.as_deref(), Some("新作者"));
        assert_eq!(d.publisher, None, "空字符串应清空字段");
        assert_eq!(d.series.as_deref(), Some("某系列"));
        assert_eq!(d.volume.as_deref(), Some("第3卷"));
        assert_eq!(d.meta_source.as_deref(), Some("manual"));
        assert_eq!(d.confidence, Some(100.0));

        let (num, sid): (Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT volume, series_id FROM books WHERE quick_hash='hk'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(num, Some(3), "卷号要从文本里抽数字");
        assert!(sid.is_some());

        assert!(set_cover_path(&conn, "hk", r"D:\covers\hk.jpg").unwrap() >= 1);
        assert_eq!(
            book_detail(&conn, "hk")
                .unwrap()
                .unwrap()
                .cover_path
                .as_deref(),
            Some(r"D:\covers\hk.jpg")
        );
    }

    #[test]
    fn index_letter_buckets_names_by_pinyin() {
        assert_eq!(index_letter("阿来"), "A");
        assert_eq!(index_letter("张爱玲"), "Z");
        assert_eq!(index_letter("沈从文"), "S");
        assert_eq!(index_letter("Alice Munro"), "A");
        assert_eq!(index_letter("bob"), "B");
        assert_eq!(index_letter("007 编著"), "#");
        assert_eq!(index_letter("《读者》编辑部"), "#");
        assert_eq!(index_letter("   "), "#");
        // 排序键：汉字走拼音，英文原样
        assert!(sort_key("阿来") < sort_key("巴金"));
        assert!(sort_key("Alice") < sort_key("Bob"));
    }

    /// B-02 回归：同一本书的两种写法只能落一行。
    #[test]
    fn upsert_same_file_two_spellings_keeps_one_row() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let (a, b) = if cfg!(target_os = "windows") {
            (r"E:/书库/a.epub", r"E:\书库\a.epub")
        } else {
            ("/books//a.epub", "/books/a.epub")
        };
        let mk = |path: &str| BookInput {
            file_path: path.to_string(),
            quick_hash: "h1".to_string(),
            file_size: 1,
            format: "epub".to_string(),
            ..Default::default()
        };
        upsert_books(&mut conn, &[mk(a)]).unwrap();
        upsert_books(&mut conn, &[mk(b)]).unwrap();
        assert_eq!(book_count(&conn).unwrap(), 1, "同一个文件不该变成两本");
        let rows = list_books(&conn, -1).unwrap();
        assert_eq!(rows[0].file_path, crate::platform::norm_key(b));
    }

    /// 0.1.70 回归：同级目录名互为前缀（`local-books` / `local-books2`）时，
    /// 扫其中一个不能把另一个的书当成"文件不在了"。
    ///
    /// 根因是 LIKE 前缀少了分隔符：`…\local-books%` 会命中 `…\local-books2\a.epub`。
    /// 实机表现是：扫描书库后，另一个目录里的书全被标进回收站。
    #[test]
    fn sibling_dirs_with_shared_prefix_do_not_leak() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let mk = |path: &str, hash: &str| BookInput {
            file_path: path.to_string(),
            quick_hash: hash.to_string(),
            file_size: 1,
            format: "epub".to_string(),
            ..Default::default()
        };
        let (root_a, root_b, book_a, book_b) = if cfg!(target_os = "windows") {
            (
                r"E:\书库\books",
                r"E:\书库\books2",
                r"E:\书库\books\a.epub",
                r"E:\书库\books2\b.epub",
            )
        } else {
            (
                "/books/a",
                "/books/a2",
                "/books/a/1.epub",
                "/books/a2/2.epub",
            )
        };
        upsert_books(&mut conn, &[mk(book_a, "ha"), mk(book_b, "hb")]).unwrap();

        let known_a = known_books(&conn, Some(root_a)).unwrap();
        assert_eq!(known_a.len(), 1, "根目录 A 只该看到自己的书：{known_a:?}");
        assert_eq!(known_a[0].file_path, crate::platform::norm_key(book_a));

        let rows_a = list_books_in_root(&conn, Some(root_a), -1).unwrap();
        assert_eq!(rows_a.len(), 1, "列表也不该混进 books2 的书");

        // 前缀本身（不带分隔符）不能当根目录用，否则会把兄弟目录吃进来
        let known_b = known_books(&conn, Some(root_b)).unwrap();
        assert_eq!(known_b.len(), 1, "根目录 B 也只该看到自己的书");
    }

    /// B-02 回归：v7 迁移要把历史重复行合掉，并把子表挂到留下的那一行上。
    #[test]
    fn v7_merges_duplicate_rows_and_keeps_progress() {
        let conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let (raw, canon) = if cfg!(target_os = "windows") {
            (r"E:/书库/a.epub", r"E:\书库\a.epub")
        } else {
            ("/books//a.epub", "/books/a.epub")
        };
        // 造一个 v6 库：两行同文件、置信度不同，各自带进度和标签
        conn.execute_batch("DELETE FROM schema_version;").unwrap();
        conn.execute(
            "INSERT INTO schema_version(ver, applied_at) VALUES (6, '2026-12-05')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO books(id, file_path, quick_hash, format, confidence, file_size)
             VALUES (11, ?1, 'h1', 'epub', 0.2, 100), (12, ?2, 'h1', 'epub', 0.9, 100)",
            rusqlite::params![raw, canon],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO reading_state(book_id, percent, total_seconds) VALUES (11, 0.7, 600), (12, 0.3, 60)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO tags(id, name) VALUES (1, '科幻')", [])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO book_tags(book_id, tag_id) VALUES (11, 1), (12, 1);
             INSERT INTO bookmarks(book_id, locator_json, text) VALUES (11, '{}', '笔记');",
        )
        .unwrap();

        migrate(&conn).unwrap();

        assert_eq!(book_count(&conn).unwrap(), 1, "重复行要合掉");
        let (id, path): (i64, String) = conn
            .query_row("SELECT id, file_path FROM books", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(id, 12, "留置信度高的那行");
        assert_eq!(path, crate::platform::norm_key(canon));
        let (pct, secs): (f64, i64) = conn
            .query_row(
                "SELECT percent, total_seconds FROM reading_state",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!((pct - 0.7).abs() < 1e-9, "进度取更靠后的一份");
        assert_eq!(secs, 600);
        let bm: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bookmarks WHERE book_id = 12",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bm, 1, "书签要搬到留下的那本书上");
        let tags: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_tags WHERE book_id = 12",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tags, 1, "标签合并后不该重复");
        // 幂等：再跑一次不动数据
        migrate(&conn).unwrap();
        assert_eq!(book_count(&conn).unwrap(), 1);
    }

    /// 0.2.7 回归：v5 基准的 bookmarks 表没有 color / kind，v12 迁移要补齐，
    /// 否则书签列表查询会报 `no such column: kind`。
    #[test]
    fn v12_adds_bookmark_kind_and_color_on_old_db() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE books (id INTEGER PRIMARY KEY, file_path TEXT, quick_hash TEXT,
                                 format TEXT, status TEXT, author_id INTEGER, series_id INTEGER,
                                 volume INTEGER, isbn TEXT, favorite INTEGER,
                                 added_at TEXT, updated_at TEXT);
             CREATE TABLE bookmarks (id INTEGER PRIMARY KEY, book_id INTEGER NOT NULL,
                                     locator_json TEXT NOT NULL, chapter TEXT, text TEXT,
                                     note TEXT, created_at TEXT);
             INSERT INTO books(id, file_path, quick_hash, format)
               VALUES (1, 'C:/a.epub', 'aaa', 'epub');
             INSERT INTO bookmarks(book_id, locator_json, text)
               VALUES (1, '{\"href\":\"c1.xhtml\",\"ratio\":0.2}', '旧书签');",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let mut st = conn.prepare("PRAGMA table_info(bookmarks)").unwrap();
        let cols: Vec<String> = st
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .flatten()
            .collect();
        assert!(cols.iter().any(|c| c == "kind"));
        assert!(cols.iter().any(|c| c == "color"));
        let got = crate::bookmarks::list(&conn, "aaa").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, "bookmark");
        assert_eq!(got[0].color, "#ffe08a");
    }

    /// B-04：改作者要把 `author_id` 一起换，否则左栏还是旧名字。
    #[test]
    fn update_metadata_repoints_author_id() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D://lib//a.epub".to_string(),
                quick_hash: "h9".to_string(),
                file_size: 1,
                format: "epub".to_string(),
                title: Some("三体".to_string()),
                author_raw: Some("刘慈欣".to_string()),
                ..Default::default()
            }],
        )
        .unwrap();
        let old = resolve_author(&conn, "刘慈欣").unwrap().unwrap();
        conn.execute("UPDATE books SET author_id = ?1", [old])
            .unwrap();

        update_book_metadata(
            &conn,
            "h9",
            &BookPatch {
                author: Some("刘宇昆".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

        let (raw, aid): (String, i64) = conn
            .query_row(
                "SELECT author_raw, author_id FROM books WHERE quick_hash = 'h9'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(raw, "刘宇昆");
        assert_ne!(aid, old, "作者换了，author_id 不能还是旧的");
        let f = facets(&conn, None).unwrap();
        assert!(
            f.authors.iter().any(|a| a.name == "刘宇昆"),
            "左栏要出现新作者"
        );
        assert!(
            !f.authors.iter().any(|a| a.name == "刘慈欣"),
            "旧作者不该还在"
        );
    }

    /// B-06：元数据写回前的快照能原样恢复。
    #[test]
    fn meta_snapshot_roundtrip() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D://lib//b.epub".to_string(),
                quick_hash: "hm".to_string(),
                file_size: 1,
                format: "epub".to_string(),
                title: Some("原名".to_string()),
                author_raw: Some("原作家".to_string()),
                publisher: Some("原出版社".to_string()),
                ..Default::default()
            }],
        )
        .unwrap();
        let snap = snapshot_meta(&conn, "hm").unwrap().unwrap();

        conn.execute(
            "UPDATE books SET title = '网络名', author_raw = '他人', publisher = '别家',
                    meta_source = 'network', confidence = 88 WHERE quick_hash = 'hm'",
            [],
        )
        .unwrap();

        assert_eq!(restore_meta(&mut conn, &[snap]).unwrap(), 1);
        let (t, a, p, src): (String, String, String, Option<String>) = conn
            .query_row(
                "SELECT title, author_raw, publisher, meta_source FROM books WHERE quick_hash = 'hm'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (t.as_str(), a.as_str(), p.as_str()),
            ("原名", "原作家", "原出版社")
        );
        assert_ne!(src.as_deref(), Some("network"), "来源标记也要退回原样");
    }

    // ---------------------------------------------------------- 0.1.77 新分面
    fn seed_facets(conn: &mut Connection) {
        init_schema(conn).unwrap();
        let mk = |path: &str, fmt: &str, size: i64, pages: i64, pub_: &str, lang: &str| BookInput {
            file_path: path.to_string(),
            quick_hash: path.to_string(),
            file_size: size,
            format: fmt.to_string(),
            title: Some(path.to_string()),
            author_raw: Some("作者甲".to_string()),
            publisher: Some(pub_.to_string()),
            language: Some(lang.to_string()),
            page_count: Some(pages),
            meta_source: Some("embedded".to_string()),
            ..Default::default()
        };
        upsert_books(
            conn,
            &[
                mk(r"D:\lib\a.epub", "epub", 500_000, 80, "甲社", "zh"),
                mk(r"D:\lib\b.epub", "epub", 2_000_000, 220, "甲社", "zh"),
                mk(r"D:\lib\c.pdf", "PDF", 60_000_000, 700, "乙社", "en"),
                mk(r"D:\lib\d.txt", "txt", 0, 0, "乙社", "ja"),
            ],
        )
        .unwrap();
        // BookInput 不带 series：丛书分面靠 series 表 + books.series_id，手动关联
        conn.execute_batch(
            "INSERT INTO series (id, name) VALUES (1, '丛书A'), (2, '丛书B'), (3, '丛书C');
             UPDATE books SET series_id = 1 WHERE file_path LIKE '%a.epub' OR file_path LIKE '%b.epub';
             UPDATE books SET series_id = 2 WHERE file_path LIKE '%c.pdf';
             UPDATE books SET series_id = 3 WHERE file_path LIKE '%d.txt';",
        )
        .unwrap();
    }

    #[test]
    fn facets_new_groups_aggregate_from_existing_columns() {
        let mut conn = Connection::open_in_memory().unwrap();
        seed_facets(&mut conn);
        let f = facets(&conn, Some(r"D:\lib")).unwrap();
        assert_eq!(f.total, 4);
        // 语言 / 格式 / 出版方
        assert_eq!(f.languages.iter().map(|x| x.count).sum::<i64>(), 4);
        assert_eq!(f.formats.iter().map(|x| x.count).sum::<i64>(), 4);
        assert!(
            f.formats.iter().any(|x| x.name == "pdf"),
            "PDF 大小写要归一"
        );
        assert_eq!(f.publishers.iter().map(|x| x.count).sum::<i64>(), 4);
        // 丛书只收 ≥2 本的系列：只有「丛书A」符合
        assert_eq!(f.series_sets.len(), 1, "只有含 2 本的系列算丛书");
        assert_eq!(f.series_sets[0].name, "丛书A");
        assert_eq!(f.series_sets[0].count, 2);
        // 区间分档
        assert!(f.size_ranges.iter().any(|x| x.name == "< 1 MB"));
        assert!(f.size_ranges.iter().any(|x| x.name == "≥ 50 MB"));
        assert!(f.page_ranges.iter().any(|x| x.name == "≥ 600 页"));
        assert_eq!(f.size_ranges.iter().map(|x| x.count).sum::<i64>(), 4);
        assert_eq!(f.page_ranges.iter().map(|x| x.count).sum::<i64>(), 4);
    }

    #[test]
    fn query_books_filters_new_facets_and_buckets() {
        let mut conn = Connection::open_in_memory().unwrap();
        seed_facets(&mut conn);
        let n = |f: &BookFilter| query_books(&conn, f, -1).unwrap().len();
        assert_eq!(
            n(&BookFilter {
                language: Some("zh".into()),
                ..Default::default()
            }),
            2
        );
        assert_eq!(
            n(&BookFilter {
                format: Some("pdf".into()),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            n(&BookFilter {
                publisher: Some("乙社".into()),
                ..Default::default()
            }),
            2
        );
        assert_eq!(
            n(&BookFilter {
                size_range: Some("< 1 MB".into()),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            n(&BookFilter {
                size_range: Some("≥ 50 MB".into()),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            n(&BookFilter {
                page_range: Some("≥ 600 页".into()),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            n(&BookFilter {
                page_range: Some("未知页数".into()),
                ..Default::default()
            }),
            1
        );
        // 未知档位不能误伤：当成没有这个条件
        assert_eq!(
            n(&BookFilter {
                size_range: Some("乱填".into()),
                ..Default::default()
            }),
            4
        );
    }

    #[test]
    fn rename_facet_merges_and_updates_all_books() {
        let mut conn = Connection::open_in_memory().unwrap();
        seed_facets(&mut conn);
        // 出版方改名：全库 2 本「甲社」→「丙社」
        let n = rename_facet(&mut conn, "publisher", "甲社", "丙社").unwrap();
        assert_eq!(n, 2);
        let f = facets(&conn, Some(r"D:\lib")).unwrap();
        assert!(f
            .publishers
            .iter()
            .any(|x| x.name == "丙社" && x.count == 2));
        assert!(!f.publishers.iter().any(|x| x.name == "甲社"));
        // 语言改名
        rename_facet(&mut conn, "language", "en", "fr").unwrap();
        let f = facets(&conn, Some(r"D:\lib")).unwrap();
        assert!(f.languages.iter().any(|x| x.name == "fr" && x.count == 1));
        // 作者改名为已存在的目标 → 合并，不产生重复作者项
        conn.execute(
            "UPDATE books SET author_raw = '作者乙' WHERE file_path LIKE '%d.txt'",
            [],
        )
        .unwrap();
        let n = rename_facet(&mut conn, "author", "作者乙", "作者甲").unwrap();
        assert_eq!(n, 1);
        let f = facets(&conn, Some(r"D:\lib")).unwrap();
        let jia = f.authors.iter().filter(|x| x.name == "作者甲").count();
        assert_eq!(jia, 1, "合并后作者甲只应出现一次");
    }

    #[test]
    fn rename_facet_rejects_empty_or_same() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        assert!(rename_facet(&mut conn, "publisher", "", "X").is_err());
        assert!(rename_facet(&mut conn, "publisher", "X", "X").is_err());
        assert!(rename_facet(&mut conn, "bogus", "A", "B").is_err());
    }

    #[test]
    fn set_field_for_keys_only_touches_one_column() {
        let mut conn = Connection::open_in_memory().unwrap();
        seed_facets(&mut conn);
        let keys = vec![r"D:\lib\a.epub".to_string(), r"D:\lib\b.epub".to_string()];
        // 只改出版方，语言 / 页数 / 大小不能被清掉
        let n = set_field_for_keys(&mut conn, &keys, "publisher", "丙社").unwrap();
        assert_eq!(n, 2);
        let (pub_, lang, pages, size): (Option<String>, Option<String>, Option<i64>, Option<i64>) =
            conn.query_row(
                "SELECT publisher, language, page_count, file_size FROM books WHERE quick_hash = ?1",
                [r"D:\lib\a.epub"],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(pub_.as_deref(), Some("丙社"));
        assert_eq!(lang.as_deref(), Some("zh"), "语言不能被清空");
        assert_eq!(pages, Some(80), "页数不能被清空");
        assert_eq!(size, Some(500_000), "大小不能被清空");
        // 作者改值要同步 author_id（左栏走 authors.name_zh）
        set_field_for_keys(&mut conn, &keys, "author", "新作者").unwrap();
        let aid: Option<i64> = conn
            .query_row(
                "SELECT author_id FROM books WHERE quick_hash = ?1",
                [r"D:\lib\a.epub"],
                |r| r.get(0),
            )
            .unwrap();
        assert!(aid.is_some(), "批量改作者要重绑 author_id");
        assert!(set_field_for_keys(&mut conn, &keys, "bogus", "x").is_err());
        assert!(set_field_for_keys(&mut conn, &keys, "publisher", "  ").is_err());
    }

    // ---------------------------------------------------------- 0.1.78 元数据优先 / 删除
    fn cand(title: &str, publisher: &str, score: f64) -> crate::meta_fetch::Candidate {
        crate::meta_fetch::Candidate {
            source: "test".into(),
            source_label: "测试源".into(),
            title: Some(title.into()),
            author: None,
            publisher: Some(publisher.into()),
            publish_date: None,
            isbn: None,
            language: None,
            description: None,
            cover_url: None,
            detail_url: None,
            score,
            why: Vec::new(),
        }
    }

    #[test]
    fn apply_metadata_does_not_hijack_embedded_high_confidence() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D:\lib\a.epub".into(),
                quick_hash: "a".into(),
                format: "epub".into(),
                title: Some("书内书名".into()),
                publisher: Some("书内社".into()),
                meta_source: Some("embedded".into()),
                confidence: 80.0,
                ..Default::default()
            }],
        )
        .unwrap();
        apply_metadata(&conn, "a", &cand("网络书名", "网络社", 99.0)).unwrap();
        let (t, p, src, conf): (Option<String>, Option<String>, Option<String>, Option<f64>) = conn
            .query_row(
                "SELECT title, publisher, meta_source, confidence FROM books WHERE quick_hash='a'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(t.as_deref(), Some("书内书名"), "书内字段不能被在线候选覆盖");
        assert_eq!(p.as_deref(), Some("书内社"));
        assert_eq!(
            src.as_deref(),
            Some("embedded"),
            "来源标签不能被洗成 network"
        );
        assert_eq!(conf, Some(80.0), "置信度不能被在线分数顶掉");
    }

    #[test]
    fn apply_metadata_still_updates_low_confidence_books() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D:\lib\b.epub".into(),
                quick_hash: "b".into(),
                format: "epub".into(),
                title: Some("猜出来的书名".into()),
                meta_source: Some("filename".into()),
                confidence: 30.0,
                ..Default::default()
            }],
        )
        .unwrap();
        apply_metadata(&conn, "b", &cand("网络书名", "网络社", 90.0)).unwrap();
        let src: Option<String> = conn
            .query_row(
                "SELECT meta_source FROM books WHERE quick_hash='b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(src.as_deref(), Some("network"));
    }

    #[test]
    fn apply_copyright_metadata_only_fills_blanks() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D:\lib\c.epub".into(),
                quick_hash: "c".into(),
                format: "epub".into(),
                publisher: Some("手填社".into()),
                meta_source: Some("embedded".into()),
                confidence: 80.0,
                ..Default::default()
            }],
        )
        .unwrap();
        let info = crate::copyright::CopyrightInfo {
            isbn: Some("9787536600001".into()),
            publisher: Some("版权页社".into()),
            publish_date: Some("2006-05".into()),
            matched: true,
            excerpt: String::new(),
            scanned_files: 3,
            ..Default::default()
        };
        apply_copyright_metadata(&conn, "c", &info).unwrap();
        type FiveCols = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<f64>,
        );
        let (pub_, isbn, date, src, conf): FiveCols = conn
            .query_row(
                "SELECT publisher, isbn, publish_date, meta_source, confidence
                   FROM books WHERE quick_hash='c'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(
            pub_.as_deref(),
            Some("手填社"),
            "已有出版方不能被版权页覆盖"
        );
        assert_eq!(isbn.as_deref(), Some("9787536600001"));
        assert_eq!(date.as_deref(), Some("2006-05"));
        assert_eq!(src.as_deref(), Some("copyright-page"));
        assert_eq!(conf, Some(85.0));
    }

    #[test]
    fn copyright_write_at_path_does_not_touch_quick_hash_collision() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let books = [
            BookInput {
                file_path: r"D:\lib\one.epub".into(),
                quick_hash: "shared".into(),
                format: "epub".into(),
                title: Some("第一本".into()),
                ..Default::default()
            },
            BookInput {
                file_path: r"D:\lib\two.epub".into(),
                quick_hash: "shared".into(),
                format: "epub".into(),
                title: Some("第二本".into()),
                ..Default::default()
            },
        ];
        upsert_books(&mut conn, &books).unwrap();
        let info = crate::copyright::CopyrightInfo {
            title: Some("版权页书名".into()),
            isbn: Some("9787536600001".into()),
            matched: true,
            ..Default::default()
        };
        apply_copyright_metadata_at(&conn, "shared", r"D:\lib\one.epub", &info).unwrap();
        let mut stmt = conn
            .prepare("SELECT title, isbn FROM books ORDER BY file_path")
            .unwrap();
        let rows: Vec<(String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows[0].0, "版权页书名");
        assert_eq!(rows[0].1.as_deref(), Some("9787536600001"));
        assert_eq!(rows[1].0, "第二本");
        assert_eq!(rows[1].1, None);
    }

    #[test]
    fn remove_books_deletes_rows_and_tags_only() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        upsert_books(
            &mut conn,
            &[BookInput {
                file_path: r"D:\lib\d.epub".into(),
                quick_hash: "d".into(),
                format: "epub".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        let id: i64 = conn
            .query_row("SELECT id FROM books WHERE quick_hash='d'", [], |r| {
                r.get(0)
            })
            .unwrap();
        conn.execute(
            "INSERT INTO book_tags (book_id, tag_id) VALUES (?1, 1)",
            [id],
        )
        .unwrap_or_default();
        let n = remove_books(&mut conn, &["d".to_string()]).unwrap();
        assert_eq!(n, 1);
        let cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 0);
        // 磁盘文件不在这个函数的职责里；这里只保证没留下孤儿标签
        let tags: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_tags WHERE book_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tags, 0);
    }
}

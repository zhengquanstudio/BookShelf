//! 书格桌面端 —— Tauri v2 壳（R2 第一步）。
//!
//! 目标只有一个：把 R1 已经验证过的能力接到界面上，看它在真实 WebView 里长什么样。
//!
//! 三条自制协议（都走 `bookshelf://localhost/...`，路径第一段区分用途，
//! 这样 Windows 上被 WebView2 改写成 `http://bookshelf.localhost/...` 也不会串）：
//!
//! ```text
//! bookshelf://localhost/thumb/<key>              封面缩略图（JPEG）
//! bookshelf://localhost/res/<key>/<包内路径>      书内资源（图片 / CSS / 字体）
//! bookshelf://localhost/chapter/<key>/<href>     渲染后的章节 HTML
//! ```
//!
//! 前端只做两件事：`scan_books` 拉列表、`open_book` 拉目录，其余全靠协议。

// 发布版不要黑框：把入口切到 windows 子系统（debug 版保留控制台方便看日志）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

mod assoc;
mod translate;
mod tts;

use bookshelf_core::naming::{
    archive_preview_names, preview_names, NamingRules, PreviewItem, PreviewRow,
};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use bookshelf_core::parser;
use bookshelf_core::{batch, db, format as book_format, platform, scan};
use bookshelf_core::{
    book::EpubBook, hash, make_fit, make_thumb, save_cover_image, ThumbCache, DEFAULT_THUMB_H,
    DEFAULT_THUMB_W,
};
use serde::{Deserialize, Serialize};
use tauri::http::Response;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

/// R8 A4：壳层读文件的统一上限，与 core 的 `MAX_ENTRY_BYTES` 对齐。
/// 协议、封面、元数据回填都走 `read_limited`，别再用裸 `fs::read`。
const MAX_READ_BYTES: u64 = bookshelf_core::limits::MAX_ENTRY_BYTES;

fn read_limited(path: &std::path::Path) -> Option<Vec<u8>> {
    bookshelf_core::limits::read_file(path, MAX_READ_BYTES).ok()
}

/// 一本已登记的书的运行期信息。协议回调只能拿到 key，
/// 所以必须有个全局表把 key 映回磁盘路径。
#[derive(Clone)]
struct Entry {
    path: PathBuf,
}

fn books() -> &'static Mutex<HashMap<String, Entry>> {
    static BOOKS: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    BOOKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn thumbs() -> &'static Mutex<HashMap<String, Vec<u8>>> {
    static T: OnceLock<Mutex<HashMap<String, Vec<u8>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------- 0.1.74 封面磁盘缓存
//
// core 的 ThumbCache 早就有（原子写 + 尺寸写进文件名 + 7 个单测），但桌面端
// 一直只用进程内 HashMap：每次启动都要重新解析 EPUB 封面，书库一大首屏就卡。
// 这里把它接进 /thumb、/fit 两条协议：
//   内存命中 → 磁盘命中（不碰源文件，拔盘也显示）→ 解析封面 → 落盘 + 进内存
// 数据目录不可写时 ThumbCache::new 返回 None，自动降级成原来的纯内存路径。

fn thumb_cache() -> Option<&'static ThumbCache> {
    static C: OnceLock<Option<ThumbCache>> = OnceLock::new();
    C.get_or_init(|| {
        ThumbCache::new(
            platform::data_dir().join("thumbs"),
            DEFAULT_THUMB_W,
            DEFAULT_THUMB_H,
        )
        .ok()
    })
    .as_ref()
}

fn fit_cache() -> Option<&'static ThumbCache> {
    static C: OnceLock<Option<ThumbCache>> = OnceLock::new();
    C.get_or_init(|| ThumbCache::new(platform::data_dir().join("thumbs-fit"), 512, 768).ok())
        .as_ref()
}

fn cached_bytes(cache: Option<&ThumbCache>, key: &str) -> Option<Vec<u8>> {
    let c = cache?;
    let p = c.file_for(key);
    if !p.is_file() {
        return None;
    }
    bookshelf_core::limits::read_file(&p, MAX_READ_BYTES).ok()
}

fn store_cached(cache: Option<&ThumbCache>, key: &str, jpeg: &[u8]) {
    if let Some(c) = cache {
        let _ = c.store(key, jpeg);
    }
}

/// 封面变了（替换 / 补抽 / 写回换 key）就让这一个 key 的两种缓存一起失效。
/// 0.2.10 批次2：先删磁盘、再删内存 —— 若内存先删、磁盘删除失败，后续 thumb_for
/// 会从残留的旧磁盘文件回填进内存，把新封面又覆盖成旧的。
fn invalidate_thumb(key: &str) {
    for c in [thumb_cache(), fit_cache()].into_iter().flatten() {
        let _ = std::fs::remove_file(c.file_for(key));
    }
    if let Ok(mut m) = thumbs().lock() {
        m.remove(key);
        m.remove(&format!("fit:{key}"));
    }
}

/// 恢复备份 / 清理缓存后，磁盘上的缩略图可能属于另一份库，整目录清掉重生成。
fn clear_thumb_disk() {
    for c in [thumb_cache(), fit_cache()].into_iter().flatten() {
        if let Ok(items) = std::fs::read_dir(c.root()) {
            for e in items.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("jpg") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
}

/// 阅读位置表：key → 上次读到的章节与滚动比例。
/// R5-05 起以 `library.db` 的 `reading_state` 为准，这里的 map 只是启动时的一次快照 +
/// 运行期缓存，真正的落盘由 `reading::save` 负责。
fn positions() -> &'static Mutex<HashMap<String, Position>> {
    static P: OnceLock<Mutex<HashMap<String, Position>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(load_positions()))
}

/// 老的 `rust-positions.json`（R5-01～R5-04 期间的存储）。第一次读到就整批搬进库，再改名留档。
fn positions_file() -> PathBuf {
    platform::data_dir().join("rust-positions.json")
}

fn load_positions() -> HashMap<String, Position> {
    let mut map = HashMap::new();
    let db_path = library_db();
    if db_path.exists() {
        if let Ok(conn) = db::open_readonly(&db_path) {
            if let Ok(rows) = bookshelf_core::reading::all_positions(&conn) {
                for (key, st) in rows {
                    if let Some(loc) = st.locator {
                        if let Ok(p) = serde_json::from_str::<Position>(&loc) {
                            let p = sanitized_position(p);
                            map.insert(
                                key,
                                Position {
                                    href: p.href,
                                    ratio: p.ratio,
                                    updated: st.last_read,
                                    cfi: p.cfi,
                                    quote: p.quote,
                                },
                            );
                        }
                    }
                }
            }
        }
    }
    // 老文件还有内容 → 迁进库（按旧数据的 updated 记最近阅读时间）
    let legacy = std::fs::read_to_string(positions_file())
        .ok()
        .and_then(|s| serde_json::from_str::<HashMap<String, Position>>(&s).ok())
        .unwrap_or_default();
    if !legacy.is_empty() {
        if let Ok(mut conn) = db::open_readwrite(&db_path) {
            for (key, p) in &legacy {
                let loc = serde_json::to_string(p).unwrap_or_default();
                // 老数据没有章号，进度先记 0，下次进阅读器会补上
                let _ = bookshelf_core::reading::save(&mut conn, key, &loc, 0.0, 0);
            }
        }
        let _ = std::fs::rename(
            positions_file(),
            positions_file().with_extension("json.migrated"),
        );
    }
    // 库里可能留着老版本写的进度（CFI 定位、状态还是 unread）：按百分比把状态对齐一次
    if let Ok(conn) = db::open_readwrite(&db_path) {
        let _ = conn.execute_batch(
            "UPDATE books SET read_state = 'finished'
               WHERE read_state <> 'finished'
                 AND id IN (SELECT book_id FROM reading_state WHERE percent >= 0.99);
             UPDATE books SET read_state = 'reading'
               WHERE read_state = 'unread'
                 AND id IN (SELECT book_id FROM reading_state WHERE percent > 0);",
        );
    }
    map
}

#[derive(Serialize)]
struct LibraryView {
    /// 数据来源：`db` 表示从 library.db 读的，`scan` 表示现场扫描的
    source: String,
    total: usize,
    books: Vec<BookCard>,
}

/// 0.1.71 多目录扫描的结果：扫了多少、哪些目录失败、全库卡片
#[derive(Serialize)]
struct ScanRootsOut {
    scanned: usize,
    errors: Vec<String>,
    books: Vec<BookCard>,
}

#[derive(Serialize)]
struct BookCard {
    key: String,
    title: String,
    author: String,
    /// 0.2.1：作者国籍中文单字（美 / 日 / …），中文作者为空，前端拼「作者 [国籍]」
    nationality: String,
    cover: bool,
    /// 格式，列表视图用（epub / pdf …）
    fmt: String,
    /// 文件大小（字节），库里没记就是 0
    size: i64,
    /// 阅读状态：unread / reading / finished
    state: String,
    /// 盘上绝对路径，列表视图用
    path: String,
    /// 最近更新时间（秒），默认列表排序用
    updated: i64,
    /// 加入书库时间（秒），“加入时间”排序用
    added: i64,
    /// 库里是否记了封面（详情/筛选用）
    cover_meta: bool,
    /// R5-05：整本阅读进度 0–1，没读过是 0
    percent: f64,
    /// R5-05：最近阅读时间（Unix 秒），0 表示没读过
    last_read: i64,
    /// R7 B2：是否收藏，卡片角标用
    favorite: bool,
    /// R7 B2：书籍状态 pending / ok / archived
    status: String,
    /// R7 B2：元数据置信度，0 表示没识别出来
    confidence: f64,
    /// R7 B2-02：标签，筛选 chips 用
    tags: Vec<String>,
    /// R7 B2-04：系列卷号，0 表示没记
    volume: f64,
    /// 0.1.77：列表列扩充
    publisher: Option<String>,
    publish_date: Option<String>,
    page_count: Option<i64>,
    language: Option<String>,
    /// 0.2.1：分类与待读标记
    category: String,
    toread: bool,
}

#[derive(Serialize)]
struct BookView {
    /// 建议的起始章节下标：跳过封面 / 版权这类没正文的页
    start: usize,
    /// 上次读到的位置（有就恢复）
    position: Option<Position>,
    chapters: Vec<ChapterItem>,
    /// R7 B5：阅读器类型。`flow` 重排正文，`comic` 图片逐页
    #[serde(default)]
    kind: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Position {
    href: String,
    /// 0.0–1.0 的滚动比例
    ratio: f64,
    updated: i64,
    /// 0.2.11：章内文字点的 EPUB CFI（`epubcfi(/6/N!/4/2/.../1:off)`），与排版无关，
    /// 换字号 / 单双页后仍回到同一句话；老记录没有这个字段，按 `href + ratio` 恢复。
    #[serde(default)]
    cfi: Option<String>,
    /// CFI 指向的那句话前几十个字，CFI 路径在 DOM 里找不到时按原文搜一遍再降级
    #[serde(default)]
    quote: Option<String>,
}

/// 0.2.11：外部传来的 CFI 先过 `cfi.rs` 校验，非法 / 超长一律当 `None`。
fn checked_cfi(raw: Option<String>) -> Option<String> {
    let s = raw?;
    let s = s.trim();
    if s.is_empty() || s.len() > 512 {
        return None;
    }
    bookshelf_core::cfi::is_valid_locator(s).then(|| s.to_string())
}

/// 库里读回的位置：CFI 非法就丢掉，只留 `href + ratio`，前端走降级。
fn sanitized_position(mut p: Position) -> Position {
    p.cfi = checked_cfi(p.cfi);
    p.quote = p.quote.take().filter(|q| !q.trim().is_empty());
    p
}

#[derive(Serialize)]
struct ChapterItem {
    index: usize,
    title: String,
    href: String,
    url: String,
    /// 是否是封面 / 版权 / 目录这类没有正文的壳页
    shell: bool,
}

/// R5-01：整书正文，一次性交给前端拼成单篇文档。
#[derive(Serialize)]
struct FullChapter {
    href: String,
    title: String,
    html: String,
    /// 是否壳页（封面/版权/目录），前端可折叠显示
    shell: bool,
    /// 目录层级，1 为顶层（来自 EPUB 目录，缺省按 1 处理）
    level: u8,
}

#[derive(Serialize)]
struct FullBook {
    chapters: Vec<FullChapter>,
    /// 因超长被截断的章节数（正常书为 0）
    truncated: usize,
}

// ---------------------------------------------------------------- commands

/// 书库数据库位置：跟着平台数据目录走，不碰别的程序的库。
fn library_db() -> PathBuf {
    platform::data_dir().join("library.db")
}

// ---------------------------------------------------------------- 0.2.9 数据目录解析与迁移

/// 旧默认数据目录（`%APPDATA%\BookShelf`），与解析后的数据目录无关，是引导锚点。
fn legacy_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("APPDATA") {
        if !d.trim().is_empty() {
            return PathBuf::from(d).join("BookShelf");
        }
    }
    if let Ok(p) = std::env::var("USERPROFILE") {
        return PathBuf::from(p)
            .join("AppData")
            .join("Roaming")
            .join("BookShelf");
    }
    PathBuf::from(".").join("BookShelf")
}

/// 引导配置指针文件，固定放在旧 AppData 位置（防鸡生蛋）。
fn pointer_file() -> PathBuf {
    legacy_data_dir().join("data_dir.txt")
}

fn skipped_marker() -> PathBuf {
    legacy_data_dir().join("migration-skipped.txt")
}

/// 数据目录解析优先级（纯函数，便于单测）：
/// 1) BOOKSHELF_DATA_DIR 环境变量；2) 指针文件（5B 切换写入，优先于跳过标记）；
/// 3) 跳过标记存在且旧目录仍有 library.db → 继续使用旧目录；
/// 4) 默认 Documents\BookShelf。
fn resolve_data_dir_choice(
    env_value: Option<&str>,
    pointer_value: Option<&str>,
    skipped: bool,
    legacy_has_db: bool,
    docs: Option<&Path>,
    legacy: &Path,
) -> Option<PathBuf> {
    if let Some(d) = env_value {
        if !d.trim().is_empty() {
            return Some(PathBuf::from(d));
        }
    }
    if let Some(content) = pointer_value {
        let p = content.trim();
        if !p.is_empty() && Path::new(p).is_absolute() {
            return Some(PathBuf::from(p));
        }
    }
    if skipped && legacy_has_db {
        return Some(legacy.to_path_buf());
    }
    docs.map(|d| d.join("BookShelf"))
}

/// 在 main() 最顶部、任何 data_dir() 调用之前解析一次数据目录并写入环境变量。
fn resolve_data_dir() {
    let env_value = std::env::var("BOOKSHELF_DATA_DIR").ok();
    let pointer_value = std::fs::read_to_string(pointer_file()).ok();
    let skipped = skipped_marker().exists();
    let legacy = legacy_data_dir();
    let legacy_has_db = legacy.join("library.db").is_file();
    let docs = dirs_documents();
    if let Some(target) = resolve_data_dir_choice(
        env_value.as_deref(),
        pointer_value.as_deref(),
        skipped,
        legacy_has_db,
        docs.as_deref(),
        &legacy,
    ) {
        std::env::set_var("BOOKSHELF_DATA_DIR", target);
    }
}

/// 启动时只解析一次的数据目录契约：app_info 直接读这里，前端刷新后不再重新解析路径。
#[derive(Clone, serde::Serialize)]
struct ResolvedPaths {
    data_dir: String,
    library_db: String,
    is_first_run: bool,
    needs_migration_check: bool,
}

static RESOLVED_PATHS: std::sync::OnceLock<ResolvedPaths> = std::sync::OnceLock::new();

/// 是否需要弹旧数据迁移提示（只读判断，不迁移、不计数）。逻辑与 migration_status 一致。
fn migration_pending() -> bool {
    let legacy = legacy_data_dir();
    let target = platform::data_dir();
    legacy.join("library.db").is_file()
        && !target.join("library.db").is_file()
        && !skipped_marker().exists()
        && legacy != target
        && !pointer_file().exists()
}

/// 在 resolve_data_dir() 之后调用一次，把最终 data_dir / library_db 固化下来。
fn init_resolved_paths() -> Result<(), String> {
    let data_dir = platform::data_dir();
    let library_db = data_dir.join("library.db").display().to_string();
    let is_first_run = !data_dir.join("library.db").is_file();
    let needs_migration_check = migration_pending();
    RESOLVED_PATHS
        .set(ResolvedPaths {
            data_dir: data_dir.display().to_string(),
            library_db,
            is_first_run,
            needs_migration_check,
        })
        .map_err(|_| "resolved paths already initialized".to_string())
}

/// 原子写指针：先写 tmp 再 rename，避免半写导致启动读不到。
fn write_pointer(dir: &str) -> Result<(), String> {
    let pointer = pointer_file();
    if let Some(parent) = pointer.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建指针目录失败: {e:#}"))?;
    }
    let tmp = pointer.with_extension("txt.tmp");
    std::fs::write(&tmp, dir).map_err(|e| format!("写指针失败: {e:#}"))?;
    std::fs::rename(&tmp, &pointer).map_err(|e| format!("落盘指针失败: {e:#}"))?;
    Ok(())
}

/// 递归复制整个数据目录到 dest：排除 data_dir.txt；library.db 走 VACUUM INTO 快照，
/// -wal/-shm 已合进快照故跳过；其余文件原样复制。
fn copy_data_dir(src: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("创建目录失败 {}: {e:#}", dest.display()))?;
    let entries =
        std::fs::read_dir(src).map_err(|e| format!("读取目录失败 {}: {e:#}", src.display()))?;
    for ent in entries {
        let ent = ent.map_err(|e| format!("遍历目录失败: {e:#}"))?;
        let name = ent.file_name().to_string_lossy().to_string();
        if name == "data_dir.txt" {
            continue;
        }
        let sp = ent.path();
        let dp = dest.join(&name);
        if sp.is_dir() {
            copy_data_dir(&sp, &dp)?;
        } else if name == "library.db" {
            bookshelf_core::backup::snapshot_db(&sp, &dp)
                .map_err(|e| format!("快照书库失败: {e:#}"))?;
        } else if name == "library.db-wal" || name == "library.db-shm" {
            continue;
        } else {
            std::fs::copy(&sp, &dp).map_err(|e| format!("复制失败 {}: {e:#}", sp.display()))?;
        }
    }
    Ok(())
}

/// 清空旧数据目录，仅保留指针文件（防止下次启动重复提示）。
fn clean_legacy_keep_pointer() -> Result<(), String> {
    let legacy = legacy_data_dir();
    let pointer = pointer_file();
    let entries = std::fs::read_dir(&legacy).map_err(|e| format!("读取旧目录失败: {e:#}"))?;
    for ent in entries {
        let ent = ent.map_err(|e| format!("遍历旧目录失败: {e:#}"))?;
        let p = ent.path();
        if p == pointer {
            continue;
        }
        if p.is_dir() {
            std::fs::remove_dir_all(&p)
                .map_err(|e| format!("删除旧目录失败 {}: {e:#}", p.display()))?;
        } else {
            std::fs::remove_file(&p)
                .map_err(|e| format!("删除旧文件失败 {}: {e:#}", p.display()))?;
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct MigrationStatus {
    legacy_dir: String,
    legacy_has_db: bool,
    legacy_books: i64,
    target_dir: String,
    target_has_db: bool,
    skipped: bool,
    pending: bool,
}

/// 旧数据迁移检测（只读，不迁移）。
#[tauri::command(async)]
fn migration_status() -> MigrationStatus {
    let legacy = legacy_data_dir();
    let target = platform::data_dir();
    let legacy_has_db = legacy.join("library.db").is_file();
    let legacy_books = if legacy_has_db {
        db::open_readonly(&legacy.join("library.db"))
            .ok()
            .and_then(|c| db::book_count(&c).ok())
            .unwrap_or(0)
    } else {
        0
    };
    let target_has_db = target.join("library.db").is_file();
    let skipped = skipped_marker().exists();
    let pending = migration_pending();
    MigrationStatus {
        legacy_dir: legacy.display().to_string(),
        legacy_has_db,
        legacy_books,
        target_dir: target.display().to_string(),
        target_has_db,
        skipped,
        pending,
    }
}

/// 取消迁移：写跳过标记，重启以继续使用旧数据目录（启动解析会命中跳过标记 + 旧库），
/// 本次与后续启动都不再提示迁移。
#[tauri::command]
fn migration_skip(app: tauri::AppHandle) -> Result<(), String> {
    std::fs::write(skipped_marker(), "1").map_err(|e| format!("写跳过标记失败: {e:#}"))?;
    app.restart();
}

/// 旧数据迁移：备份 → 复制 → 清空旧目录（仅留指针）。
#[tauri::command]
async fn migrate_data_dir() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(migrate_data_dir_blocking)
        .await
        .map_err(|e| format!("迁移失败: {e:#}"))?
}

fn migrate_data_dir_blocking() -> Result<String, String> {
    let legacy = legacy_data_dir();
    let target = platform::data_dir();
    if legacy == target {
        return Err("当前已在使用该数据目录".into());
    }
    if !legacy.join("library.db").is_file() {
        return Err("旧数据目录没有 library.db".into());
    }
    // 1) 迁移前备份旧库到旧目录 backups/（快照）
    let backup_dir = legacy.join("backups");
    std::fs::create_dir_all(&backup_dir).map_err(|e| format!("建备份目录失败: {e:#}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let backup_target = backup_dir.join(format!("pre-migration-{stamp}.db"));
    bookshelf_core::backup::snapshot_db(&legacy.join("library.db"), &backup_target)
        .map_err(|e| format!("迁移前备份失败: {e:#}"))?;
    // 2) 复制旧目录全部内容到当前数据目录
    copy_data_dir(&legacy, &target).map_err(|e| format!("复制数据失败，旧数据原样保留：{e:#}"))?;
    // 3) 成功后才清空旧目录
    clean_legacy_keep_pointer().map_err(|e| format!("清理旧目录失败（迁移已基本完成）：{e:#}"))?;
    Ok(target.display().to_string())
}

#[derive(Serialize)]
struct DataDirRecognition {
    path: String,
    has_db: bool,
    books: i64,
}

/// 识别目标数据目录是否已含 library.db（5B）。
#[tauri::command]
fn data_dir_recognize(path: String) -> DataDirRecognition {
    let p = PathBuf::from(path.trim());
    let db = p.join("library.db");
    let has_db = db.is_file();
    let books = if has_db {
        db::open_readonly(&db)
            .ok()
            .and_then(|c| db::book_count(&c).ok())
            .unwrap_or(0)
    } else {
        0
    };
    DataDirRecognition {
        path: p.display().to_string(),
        has_db,
        books,
    }
}

/// 5B：切换数据目录。copy_current=true 时把当前数据复制过去再切；否则直接写指针。
/// 均为「写指针 + 重启生效」，不做动态切换。
#[tauri::command]
async fn data_dir_switch(path: String, copy_current: bool) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || data_dir_switch_blocking(path, copy_current))
        .await
        .map_err(|e| format!("切换失败: {e:#}"))?
}

fn data_dir_switch_blocking(path: String, copy_current: bool) -> Result<String, String> {
    let dest_raw = PathBuf::from(path.trim());
    if dest_raw.as_os_str().is_empty() {
        return Err("目录为空".into());
    }
    std::fs::create_dir_all(&dest_raw).map_err(|e| format!("建目录失败: {e:#}"))?;
    let dest = dest_raw
        .canonicalize()
        .map_err(|e| format!("目录不可用: {e:#}"))?;
    let current = platform::data_dir();
    if dest == current {
        return Err("目标就是当前数据目录".into());
    }
    let dest_has_db = dest.join("library.db").is_file();
    if copy_current {
        if dest_has_db {
            return Err("目标目录已有数据，不能选择「复制当前数据过去」".into());
        }
        if !current.join("library.db").is_file() {
            return Err("当前数据目录没有 library.db".into());
        }
        copy_data_dir(&current, &dest).map_err(|e| format!("复制当前数据失败: {e:#}"))?;
    }
    let norm = bookshelf_core::platform::norm_key_path(&dest);
    write_pointer(&norm)?;
    Ok(norm)
}

/// 打开当前数据目录（资源管理器）。
#[tauri::command]
fn data_dir_open_dir() -> Result<String, String> {
    let dir = platform::data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("建目录失败: {e:#}"))?;
    #[cfg(windows)]
    {
        assoc::hidden_command("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("打开目录失败: {e:#}"))?;
    }
    Ok(dir.display().to_string())
}

#[derive(Serialize)]
struct DataDirUsage {
    path: String,
    bytes: u64,
    files: u64,
    capped: bool,
}

/// 只读统计当前数据目录占用：递归累加文件大小与数量，限制最大深度/条目数防极端卡顿。
/// 不统计书库根目录（那是用户书籍目录，不属于数据目录）。
#[tauri::command]
async fn data_dir_usage() -> Result<DataDirUsage, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<DataDirUsage, String> {
        let dir = platform::data_dir();
        let (bytes, files, capped) = dir_usage_scan(&dir);
        Ok(DataDirUsage {
            path: dir.display().to_string(),
            bytes,
            files,
            capped,
        })
    })
    .await
    .map_err(|e| format!("统计失败: {e:#}"))?
}

const DIR_USAGE_MAX_ENTRIES: usize = 50_000;
const DIR_USAGE_MAX_DEPTH: usize = 12;

fn dir_usage_scan(root: &Path) -> (u64, u64, bool) {
    let mut bytes: u64 = 0;
    let mut files: u64 = 0;
    let mut capped = false;
    let mut visited: usize = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > DIR_USAGE_MAX_DEPTH {
            capped = true;
            break;
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for ent in rd.flatten() {
            visited += 1;
            if visited > DIR_USAGE_MAX_ENTRIES {
                capped = true;
                break;
            }
            let meta = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                stack.push((ent.path(), depth + 1));
            } else if meta.is_file() {
                bytes += meta.len();
                files += 1;
            }
        }
    }
    (bytes, files, capped)
}

// ---------------------------------------------------------------- P1 / 0.1.73 设置可同步化

/// 从库里读全部 `bookshelf.*` 偏好。写打开以顺手跑一次 v8 迁移（幂等）。
fn settings_prefs() -> BTreeMap<String, String> {
    let p = library_db();
    if !p.is_file() {
        return BTreeMap::new();
    }
    match db::open_readwrite(&p) {
        Ok(c) => bookshelf_core::settings::get_all(&c).unwrap_or_default(),
        Err(_) => BTreeMap::new(),
    }
}

/// 页面任何脚本（含 boot.js）之前执行的同步注入脚本：把库里的偏好补进
/// localStorage。只在**本机没有该键**时补，避免升级时库里的旧值把用户
/// 当前设置清空；运行时改动由 app.js 的 setItem 拦截防抖写回库。
///
/// 注意：这是 main() 启动时生成的一次性**静态快照**，恢复备份 / 同进程
/// reload 之后不会自动刷新。动态补齐由前端 settings.js::hydrateSettings()
/// 负责（它每次启动都从库里现拉），Web 版没有 Tauri 注入脚本也靠那一步。
fn settings_init_script() -> String {
    let json = serde_json::to_string(&settings_prefs()).unwrap_or_else(|_| "{}".into());
    // 再包一层字符串字面量，JSON 里的引号/换行/U+2028 都不会破坏 JS 语法
    let lit = serde_json::to_string(&json).unwrap_or_else(|_| "\"{}\"".into());
    format!(
        r#"(function(){{try{{var s=JSON.parse({lit});for(var k in s){{if(Object.prototype.hasOwnProperty.call(s,k)&&k.indexOf('bookshelf.')===0&&localStorage.getItem(k)===null)localStorage.setItem(k,String(s[k]));}}}}catch(e){{}}}})();"#
    )
}

/// 前端启动 / 验收用：读全部偏好。
#[tauri::command]
fn settings_get_all() -> Result<BTreeMap<String, String>, String> {
    Ok(settings_prefs())
}

/// 前端 setItem 拦截后的防抖批量落库。只收 `bookshelf.*`，其余忽略。
#[tauri::command]
fn settings_set_many(items: HashMap<String, String>) -> Result<usize, String> {
    let p = library_db();
    if !p.is_file() {
        return Ok(0);
    }
    let conn = db::open_readwrite(&p).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::settings::ensure_table(&conn).map_err(|e| format!("建设置表失败: {e:#}"))?;
    let pairs: Vec<(String, String)> = items.into_iter().collect();
    bookshelf_core::settings::set_many(&conn, &pairs).map_err(|e| format!("写设置失败: {e:#}"))
}

/// 设备标识 / 结构版本，供诊断与 CDP 验收。
#[tauri::command]
fn settings_sync_info() -> Result<serde_json::Value, String> {
    let p = library_db();
    if !p.is_file() {
        return Ok(serde_json::json!({"ready": false}));
    }
    let conn = db::open_readwrite(&p).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::settings::ensure_table(&conn).map_err(|e| format!("建设置表失败: {e:#}"))?;
    let id =
        bookshelf_core::settings::device_id(&conn).map_err(|e| format!("读设备标识失败: {e:#}"))?;
    let n = bookshelf_core::settings::get_all(&conn)
        .map(|m| m.len())
        .unwrap_or(0);
    Ok(serde_json::json!({
        "ready": true,
        "device_id": id,
        "schema_version": db::schema_version(&conn).unwrap_or(0),
        "settings_version": bookshelf_core::settings::SETTINGS_FORMAT_VERSION,
        "pref_count": n,
    }))
}

// ---------------------------------------------------------------- R6-04 备份
/// 默认备份目录（数据目录下），自定义路径为空时使用。
fn default_backup_dir() -> PathBuf {
    platform::data_dir().join("backups")
}

fn resolve_backup_dir(s: &BackupSettings) -> PathBuf {
    let custom = s.path.trim();
    if custom.is_empty() {
        default_backup_dir()
    } else {
        PathBuf::from(custom)
    }
}

fn backup_dir() -> PathBuf {
    resolve_backup_dir(&load_backup_settings())
}

fn backup_config_file() -> PathBuf {
    platform::data_dir().join("backup-config.json")
}

#[derive(Serialize, Deserialize, Clone)]
struct BackupSettings {
    enabled: bool,
    interval_days: u32,
    keep_last: usize,
    last_backup_at: i64,
    /// 0.1.81：自定义备份目录；空串 = 数据目录下的 backups
    #[serde(default)]
    path: String,
}

impl Default for BackupSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_days: 7,
            keep_last: 10,
            last_backup_at: 0,
            path: String::new(),
        }
    }
}

#[derive(Serialize)]
struct BackupConfigView {
    enabled: bool,
    interval_days: u32,
    keep_last: usize,
    last_backup_at: i64,
    path: String,
    /// 实际生效目录（自定义路径为空时是默认目录）
    dir: String,
}

fn backup_view(s: BackupSettings) -> BackupConfigView {
    BackupConfigView {
        enabled: s.enabled,
        interval_days: s.interval_days,
        keep_last: s.keep_last,
        last_backup_at: s.last_backup_at,
        dir: resolve_backup_dir(&s).display().to_string(),
        path: s.path,
    }
}

fn load_backup_settings() -> BackupSettings {
    let path = backup_config_file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return BackupSettings::default();
    };
    let mut s: BackupSettings = serde_json::from_str(&text).unwrap_or_default();
    s.interval_days = s.interval_days.clamp(1, 365);
    s.keep_last = s.keep_last.clamp(1, 100);
    s
}

fn save_backup_settings(s: &BackupSettings) -> Result<(), String> {
    let path = backup_config_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("备份设置写不进去: {e:#}"))
}

fn prune_backups(keep: usize) -> usize {
    let keep = keep.clamp(1, 100);
    let Ok(all) = bookshelf_core::backup::list(&backup_dir()) else {
        return 0;
    };
    let mut removed = 0usize;
    for meta in all.into_iter().skip(keep) {
        if bookshelf_core::backup::delete(&backup_dir(), &meta.file).unwrap_or(false) {
            removed += 1;
        }
    }
    removed
}

#[tauri::command]
fn backup_config_get() -> BackupConfigView {
    backup_view(load_backup_settings())
}

#[tauri::command]
fn backup_config_set(
    enabled: bool,
    interval_days: u32,
    keep_last: usize,
    path: Option<String>,
) -> Result<BackupConfigView, String> {
    let mut s = load_backup_settings();
    s.enabled = enabled;
    s.interval_days = interval_days.clamp(1, 365);
    s.keep_last = keep_last.clamp(1, 100);
    if let Some(p) = path {
        let p = p.trim().to_string();
        if !p.is_empty() {
            let candidate = PathBuf::from(&p);
            if !candidate.is_absolute() {
                return Err("备份目录要填绝对路径（例如 D:\\BookShelf-Backup）".into());
            }
            std::fs::create_dir_all(&candidate)
                .map_err(|e| format!("备份目录不可用（外接盘离线或没有权限？）: {e:#}"))?;
        }
        s.path = p;
    }
    save_backup_settings(&s)?;
    Ok(backup_view(s))
}

/// 打开备份目录（不存在就先建出来）。
#[tauri::command]
fn backup_open_dir() -> Result<String, String> {
    let dir = backup_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("备份目录不可用: {e:#}"))?;
    #[cfg(windows)]
    {
        assoc::hidden_command("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("打开备份目录失败: {e:#}"))?;
    }
    Ok(dir.display().to_string())
}

#[tauri::command]
async fn backup_list() -> Vec<bookshelf_core::backup::BackupMeta> {
    tauri::async_runtime::spawn_blocking(|| {
        bookshelf_core::backup::list(&backup_dir()).unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

fn backup_create_blocking(
    note: Option<String>,
    settings_json: Option<String>,
) -> Result<bookshelf_core::backup::BackupMeta, String> {
    // 0.1.73：前端快照先落库，再打快照。否则防抖还没 flush 的最后一次
    // 设置改动会漏在备份包外（后端自己也从库生成 settings.json，但库要最新）。
    if let Some(cfg) = settings_json.as_deref() {
        if let Ok(conn) = db::open_readwrite(&library_db()) {
            if bookshelf_core::settings::ensure_table(&conn).is_ok() {
                let _ = bookshelf_core::settings::import_legacy_flat(&conn, cfg);
            }
        }
    }
    let meta = bookshelf_core::backup::create(
        &library_db(),
        &backup_dir(),
        note.as_deref().unwrap_or("手动备份").trim(),
        settings_json.as_deref(),
    )
    .map_err(|e| format!("备份失败: {e:#}"))?;
    let mut s = load_backup_settings();
    s.last_backup_at = meta.created_at_ts;
    let _ = save_backup_settings(&s);
    let removed = prune_backups(s.keep_last);
    if removed > 0 {
        append_scan_log(serde_json::json!({"kind":"backup_prune","removed":removed}));
    }
    Ok(meta)
}

#[tauri::command]
async fn backup_create(
    note: Option<String>,
    settings_json: Option<String>,
) -> Result<bookshelf_core::backup::BackupMeta, String> {
    tauri::async_runtime::spawn_blocking(move || backup_create_blocking(note, settings_json))
        .await
        .map_err(|e| format!("备份失败: {e:#}"))?
}

#[tauri::command]
async fn backup_delete(file: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        bookshelf_core::backup::delete(&backup_dir(), &file)
            .map_err(|e| format!("删除备份失败: {e:#}"))
    })
    .await
    .map_err(|e| format!("删除备份失败: {e:#}"))?
}

#[derive(Serialize)]
struct PruneBackupsReport {
    kept: usize,
    removed: usize,
    freed_bytes: i64,
    errors: Vec<String>,
}

/// 0.2.9：清理旧备份，仅保留最新 `keep` 个（按 created_at_ts 倒序）。
#[tauri::command]
async fn backup_prune_old(keep: usize) -> Result<PruneBackupsReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let keep = keep.max(1);
        let dir = backup_dir();
        let mut metas = bookshelf_core::backup::list(&dir).unwrap_or_default();
        metas.sort_by_key(|a| std::cmp::Reverse(a.created_at_ts));
        let total = metas.len();
        if total <= keep {
            return Ok(PruneBackupsReport {
                kept: total,
                removed: 0,
                freed_bytes: 0,
                errors: Vec::new(),
            });
        }
        let mut removed = 0usize;
        let mut freed = 0i64;
        let mut errors = Vec::new();
        for m in metas.into_iter().skip(keep) {
            match bookshelf_core::backup::delete(&dir, &m.file) {
                Ok(true) => {
                    removed += 1;
                    freed += m.size;
                }
                Ok(false) => {}
                Err(e) => errors.push(format!("{}: {e:#}", m.file)),
            }
        }
        Ok(PruneBackupsReport {
            kept: total - removed,
            removed,
            freed_bytes: freed,
            errors,
        })
    })
    .await
    .map_err(|e| format!("清理旧备份失败: {e:#}"))?
}

#[derive(Serialize)]
struct AutoBackupResult {
    created: bool,
    reason: String,
    meta: Option<bookshelf_core::backup::BackupMeta>,
}

fn backup_auto_check_blocking(settings_json: Option<String>) -> AutoBackupResult {
    let s = load_backup_settings();
    if !s.enabled {
        return AutoBackupResult {
            created: false,
            reason: "自动备份已关闭".into(),
            meta: None,
        };
    }
    let db_path = library_db();
    if !db_path.is_file() {
        return AutoBackupResult {
            created: false,
            reason: "书库还没建好".into(),
            meta: None,
        };
    }
    let empty = db::open_readonly(&db_path)
        .ok()
        .and_then(|c| db::book_count(&c).ok())
        .unwrap_or(0)
        == 0;
    if empty {
        return AutoBackupResult {
            created: false,
            reason: "书库为空，先扫描再备份".into(),
            meta: None,
        };
    }
    let now = chrono::Local::now().timestamp();
    if s.last_backup_at > 0 && now - s.last_backup_at < (s.interval_days as i64) * 86400 {
        return AutoBackupResult {
            created: false,
            reason: "还没到备份时间".into(),
            meta: None,
        };
    }
    match backup_create_blocking(Some("定时自动备份".into()), settings_json) {
        Ok(meta) => AutoBackupResult {
            created: true,
            reason: "已创建定时备份".into(),
            meta: Some(meta),
        },
        Err(e) => AutoBackupResult {
            created: false,
            reason: e,
            meta: None,
        },
    }
}

#[tauri::command]
async fn backup_auto_check(settings_json: Option<String>) -> AutoBackupResult {
    tauri::async_runtime::spawn_blocking(move || backup_auto_check_blocking(settings_json))
        .await
        .unwrap_or(AutoBackupResult {
            created: false,
            reason: "自动备份任务失败".into(),
            meta: None,
        })
}

fn backup_restore_blocking(file: String) -> Result<bookshelf_core::backup::RestoreReport, String> {
    let report = bookshelf_core::backup::restore(&library_db(), &backup_dir(), &file)
        .map_err(|e| format!("恢复失败: {e:#}"))?;
    if let Ok(mut map) = books().lock() {
        map.clear();
    }
    if let Ok(mut t) = thumbs().lock() {
        t.clear();
    }
    // 0.1.74：恢复的是另一份库，磁盘缩略图按旧 quick_hash 存的，整目录清掉
    clear_thumb_disk();
    *positions().lock().unwrap_or_else(|e| e.into_inner()) = load_positions();
    Ok(report)
}

#[tauri::command]
async fn backup_restore(file: String) -> Result<bookshelf_core::backup::RestoreReport, String> {
    tauri::async_runtime::spawn_blocking(move || backup_restore_blocking(file))
        .await
        .map_err(|e| format!("恢复失败: {e:#}"))?
}

// ---------------------------------------------------------------- R6-05 维护

#[tauri::command]
async fn maintenance_check() -> Result<bookshelf_core::maintenance::DbCheck, String> {
    tauri::async_runtime::spawn_blocking(|| {
        bookshelf_core::maintenance::check(&library_db())
            .map_err(|e| format!("完整性检查失败: {e:#}"))
    })
    .await
    .map_err(|e| format!("完整性检查失败: {e:#}"))?
}

#[tauri::command]
async fn maintenance_reindex() -> Result<bookshelf_core::maintenance::ReindexReport, String> {
    tauri::async_runtime::spawn_blocking(|| {
        bookshelf_core::maintenance::reindex(&library_db())
            .map_err(|e| format!("重建索引失败: {e:#}"))
    })
    .await
    .map_err(|e| format!("重建索引失败: {e:#}"))?
}

#[tauri::command]
async fn maintenance_cache_stats() -> Result<bookshelf_core::maintenance::CacheStats, String> {
    tauri::async_runtime::spawn_blocking(|| {
        bookshelf_core::maintenance::cache_stats(&platform::data_dir(), &library_db())
            .map_err(|e| format!("读取缓存失败: {e:#}"))
    })
    .await
    .map_err(|e| format!("读取缓存失败: {e:#}"))?
}

#[tauri::command]
async fn maintenance_cache_clean(
    include_converted: bool,
) -> Result<bookshelf_core::maintenance::CleanReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let rep = bookshelf_core::maintenance::cache_clean(
            &platform::data_dir(),
            &library_db(),
            include_converted,
        )
        .map_err(|e| format!("清理缓存失败: {e:#}"))?;
        if let Ok(mut t) = thumbs().lock() {
            t.clear();
        }
        // 0.1.74：可再生的磁盘缩略图一起清，下次访问重新生成
        clear_thumb_disk();
        Ok(rep)
    })
    .await
    .map_err(|e| format!("清理缓存失败: {e:#}"))?
}

/// 0.2.9：只清磁盘缩略图缓存（thumbs + thumbs-fit），不动封面与书籍文件。
#[tauri::command]
async fn maintenance_clean_thumbs() -> Result<bookshelf_core::maintenance::CleanReport, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let rep = bookshelf_core::maintenance::clean_thumbs(&platform::data_dir());
        if let Ok(mut t) = thumbs().lock() {
            t.clear();
        }
        clear_thumb_disk();
        Ok(rep)
    })
    .await
    .map_err(|e| format!("清理缩略图失败: {e:#}"))?
}

/// 先从库里读书架。库里没有这个目录的书时返回空列表，前端再决定要不要扫。
#[tauri::command(async)]
fn open_library(root: String) -> Result<LibraryView, String> {
    // R8 A3：这里只是"看某个目录里有什么"，不写盘，所以不强制存在——
    // 但目录一旦合法就登记成授权根，后续整理/归档才有依据。
    if let Ok(dir) = bookshelf_core::checked_dir(&root, "书库目录") {
        if dir.is_dir() {
            register_root(&dir);
            remember_root(&root);
            // 0.1.74：按单目录读书库时也登记进表（多目录走 scan_roots 那条）
            if let Ok(rconn) = db::open_readwrite(&library_db()) {
                let _ = bookshelf_core::roots::add(&rconn, &root, "");
            }
        }
    }
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(LibraryView {
            source: "none".into(),
            total: 0,
            books: Vec::new(),
        });
    }
    let conn = match db::open_readonly(&db_path) {
        Ok(c) => c,
        Err(e) => return Err(format!("库打不开: {e}")),
    };
    // 只读打开，库里没有 books 表也不算错（可能是别的库）
    // -1 = 不设上限：万册以上书库也要一次读全，否则界面只显示前 4000 本
    // B-23：查询失败以前 `.unwrap_or_default()` 吞成"空库"，前端还会因此触发重扫；
    // 现在如实报错，界面能显示"查书库失败"而不是把库当空的。
    let rows: Vec<db::BookRow> = match db::list_books_in_root(&conn, Some(&root), -1) {
        Ok(r) => r,
        // 这不是"空库"，但也不是用户能处理的错误：库文件是别的程序 / 半成品，
        // 当空库处理，让前端走"扫描入库"那条正常路径。
        Err(e) if format!("{e:#}").contains("no such table") => Vec::new(),
        Err(e) => return Err(format!("查书库失败: {e:#}")),
    };
    if rows.is_empty() {
        return Ok(LibraryView {
            source: "none".into(),
            total: 0,
            books: Vec::new(),
        });
    }
    let cards = cards_from_rows(rows, &load_tag_map(&db_path));
    Ok(LibraryView {
        source: "db".into(),
        total: cards.len(),
        books: cards,
    })
}

/// 一次把整库的「书 key → 标签」读出来，卡片顺手带上，免得每本查一次。
fn load_tag_map(db_path: &std::path::Path) -> std::collections::HashMap<String, Vec<String>> {
    let mut map: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let Ok(conn) = db::open_readonly(db_path) else {
        return map;
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT b.quick_hash, tg.name FROM book_tags bt
           JOIN tags tg ON tg.id = bt.tag_id
           JOIN books b ON b.id = bt.book_id
          ORDER BY tg.name",
    ) else {
        return map;
    };
    if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
        for (key, name) in rows.flatten() {
            map.entry(key).or_default().push(name);
        }
    }
    map
}

/// 库里的一行转成前端卡片，同时把 key → 磁盘路径登记进内存表（打开书要用）。
fn cards_from_rows(
    rows: Vec<db::BookRow>,
    tag_map: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<BookCard> {
    let mut cards = Vec::with_capacity(rows.len());
    let mut map = books().lock().unwrap_or_else(|e| e.into_inner());
    for row in rows {
        let path = PathBuf::from(&row.file_path);
        let key = row.quick_hash.clone();
        let tag_list = tag_map.get(&key).cloned().unwrap_or_default();
        let author = row.author_raw.clone().unwrap_or_default();
        // 0.2.1：卡片也带国籍，列表 / 卡片 / 右侧详情显示同一格式
        let nationality = bookshelf_core::naming::country_label(
            &bookshelf_core::naming::infer_country(&author, row.language.as_deref().unwrap_or("")),
        );
        map.insert(key.clone(), Entry { path: path.clone() });
        cards.push(BookCard {
            key,
            title: row
                .title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| {
                    path.file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "(无标题)".to_string())
                }),
            author,
            nationality,
            // 库里不记有没有封面，一律先当真，前端图片 404 时退化成占位块
            cover: true,
            fmt: if row.format.trim().is_empty() {
                "epub".to_string()
            } else {
                row.format.clone()
            },
            size: row.file_size.unwrap_or(0),
            state: row.read_state.clone(),
            path: row.file_path.clone(),
            updated: row.updated,
            added: row.added,
            cover_meta: row.cover_path.is_some(),
            percent: row.percent,
            last_read: row.last_read,
            favorite: row.favorite,
            status: row.status,
            confidence: row.confidence,
            tags: tag_list,
            volume: row.volume,
            publisher: row.publisher,
            publish_date: row.publish_date,
            page_count: row.page_count,
            language: row.language,
            category: row.category,
            toread: row.toread,
        });
    }
    cards
}

// ---------------------------------------------------------------- 批量操作

fn appdata_base() -> PathBuf {
    platform::data_dir()
}

/// 0.2.10 启动耗时日志：追加到 `%APPDATA%\BookShelf\startup.log`，每行“时间戳 累计毫秒 步骤”。
///
/// 用途：偶发白屏卡死发生在建窗口之前，没有控制台可看。卡住时日志会停在某一步之前，
/// 据此能知道卡在哪个步骤。写日志失败不影响启动。
/// 0.2.11：主窗口初始尺寸。按主显示器的「逻辑尺寸」（物理像素 ÷ 缩放比例）取比例值，
/// 再钳到 900–1360 × 560–840；优先用去掉任务栏后的工作区，取不到时退回整块屏幕。
/// 取不到显示器（极少数无头 / 远程会话）就用默认值。只钳初始值，不改其它窗口逻辑。
/// 注意：`monitor.size()` / `work_area()` 是物理像素，125% 缩放时不先除以缩放比例会偏大。
fn clamped_initial_size(app: &tauri::App) -> (f64, f64) {
    const WANT: (f64, f64) = (1360.0, 840.0);
    let Some(monitor) = app.primary_monitor().ok().flatten() else {
        return WANT;
    };
    let scale = monitor.scale_factor();
    if !(scale.is_finite() && scale > 0.0) {
        return WANT;
    }
    let area = monitor.work_area();
    let (phys_w, phys_h) = if area.size.width > 0 && area.size.height > 0 {
        (area.size.width, area.size.height)
    } else {
        let size = monitor.size();
        (size.width, size.height)
    };
    let monitor_w = phys_w as f64 / scale;
    let monitor_h = phys_h as f64 / scale;
    if !(monitor_w.is_finite() && monitor_h.is_finite() && monitor_w > 0.0 && monitor_h > 0.0) {
        return WANT;
    }
    (
        (monitor_w * 0.92).clamp(900.0, 1360.0).round(),
        (monitor_h * 0.88).clamp(560.0, 840.0).round(),
    )
}

/// 0.2.11：窗口背景色。无边框窗口在拖拽缩放时，窗口边界先变、网页内容还没重绘，
/// 露出来的是 WebView 的默认底色（Windows 10 上表现为黑边 / 黑底）。
/// 把原生背景设成与页面底色一致，露出的就是同色而不是黑色。
#[cfg(target_os = "windows")]
fn apply_opaque_background(window: &tauri::WebviewWindow, color: tauri::window::Color) {
    let _ = window.set_background_color(Some(color));
}

#[cfg(not(target_os = "windows"))]
fn apply_opaque_background(_window: &tauri::WebviewWindow, _color: tauri::window::Color) {}

fn startup_log(step: &str) {
    use std::io::Write as _;
    let path = appdata_base().join("startup.log");
    // 超过 256KB 就清掉重来，避免无限增长
    if std::fs::metadata(&path)
        .map(|m| m.len() > 256 * 1024)
        .unwrap_or(false)
    {
        let _ = std::fs::remove_file(&path);
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let _ = writeln!(f, "{ts}\t{step}");
}

fn undo_file() -> PathBuf {
    appdata_base().join("batch-undo.json")
}

fn trash_root() -> PathBuf {
    platform::trash_dir()
}

/// S0-3：一次 OPF 写回的文件级回滚记录。
///
/// 写回前先把原文件复制到应用数据目录；撤销恢复文件、书号和封面缓存。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpfUndoItem {
    #[serde(default)]
    book_id: i64,
    old_key: String,
    new_key: String,
    path: String,
    backup: String,
}

/// 一次 rename/move/copy 的反向操作。copy 只有在目标仍保持原内容时才删除。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileUndoItem {
    key: String,
    from: String,
    to: String,
    action: String,
    #[serde(default)]
    full_hash: Option<String>,
}

/// 回滚记录保留旧版 Db/Trash/Meta/Opf 格式；Composite 按相反顺序恢复复合操作。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
enum UndoAction {
    Db(Vec<batch::BookSnapshot>),
    Trash(Vec<batch::TrashItem>),
    Meta(Vec<db::MetaSnapshot>),
    Opf(Vec<OpfUndoItem>),
    Files(Vec<FileUndoItem>),
    Composite(Vec<UndoAction>),
    /// 数据库操作日志回退产生的续作记录；全部完成后才标记原批次 undone。
    Logged {
        batch_id: String,
        action: Box<UndoAction>,
    },
}

fn save_undo_at(path: &Path, action: &UndoAction) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "撤销记录没有父目录".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| format!("撤销目录建不出来: {e:#}"))?;
    let json = serde_json::to_vec(action).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut file =
            std::fs::File::create(&tmp).map_err(|e| format!("撤销临时文件建不出来: {e:#}"))?;
        file.write_all(&json)
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("撤销记录写不进去: {e:#}"))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("撤销记录替换失败: {e:#}")
    })
}

fn save_undo(action: &UndoAction) -> Result<(), String> {
    save_undo_at(&undo_file(), action)
}

fn load_undo_at(path: &Path) -> Result<Option<UndoAction>, String> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("撤销记录读不出来: {e:#}")),
    };
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|e| format!("撤销记录损坏，未执行任何还原: {e:#}"))
}

fn load_undo() -> Result<Option<UndoAction>, String> {
    load_undo_at(&undo_file())
}

fn clear_undo_at(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("撤销已完成，但记录清理失败: {e:#}")),
    }
}

fn rw_conn() -> Result<rusqlite::Connection, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("还没有书库，先扫描".into());
    }
    db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))
}

/// 批量改阅读状态：unread / reading / finished。
#[tauri::command]
fn batch_state(keys: Vec<String>, state: String) -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    let snaps = batch::snapshot(&conn, &keys).map_err(|e| e.to_string())?;
    if !snaps.is_empty() {
        save_undo(&UndoAction::Db(snaps))?;
    }
    batch::set_read_state(&mut conn, &keys, &state).map_err(|e| e.to_string())
}

/// 批量收藏 / 取消收藏。
#[tauri::command]
fn batch_favorite(keys: Vec<String>, value: bool) -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    let snaps = batch::snapshot(&conn, &keys).map_err(|e| e.to_string())?;
    if !snaps.is_empty() {
        save_undo(&UndoAction::Db(snaps))?;
    }
    batch::set_favorite(&mut conn, &keys, value).map_err(|e| e.to_string())
}

/// R7 B2：批量归档 / 取消归档（只改库里的 status，文件不动）。
#[tauri::command]
fn batch_archive(keys: Vec<String>, value: bool) -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    let snaps = batch::snapshot(&conn, &keys).map_err(|e| e.to_string())?;
    if !snaps.is_empty() {
        save_undo(&UndoAction::Db(snaps))?;
    }
    batch::set_archived(&mut conn, &keys, value).map_err(|e| e.to_string())
}

/// 批量加标签，`tags` 用逗号分隔多个。
#[tauri::command]
fn batch_tags(keys: Vec<String>, tags: String) -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    let snaps = batch::snapshot(&conn, &keys).map_err(|e| e.to_string())?;
    if !snaps.is_empty() {
        save_undo(&UndoAction::Db(snaps))?;
    }
    batch::add_tags(&mut conn, &keys, &tags).map_err(|e| e.to_string())
}

/// 批量移入回收站：文件真搬到 APPDATA\BookShelf\trash\<批次>\。
#[tauri::command]
fn batch_trash(keys: Vec<String>) -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    let mut armed = false;
    let (out, items) = batch::trash_guarded(&mut conn, &keys, &trash_root(), |planned| {
        armed = true;
        save_undo(&UndoAction::Trash(planned.to_vec())).map_err(|e| anyhow::anyhow!(e))
    })
    .map_err(|e| format!("移入回收站失败: {e:#}"))?;
    // 只有本次真的写过计划才更新记录；空/无效 keys 不得吃掉上一份撤销。
    if armed {
        if items.is_empty() {
            let _ = clear_undo_at(&undo_file());
        } else {
            let _ = save_undo(&UndoAction::Trash(items));
        }
    }
    Ok(out)
}

/// 3.4：查重取消标志。scan 开始前清 false，取消命令置 true；
/// dups::scan_with_cancel 在最耗时的循环里检查它。
static DUP_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 3.4：请求取消正在进行的查重。下次检查点会中止扫描，不产生半成品结果。
#[tauri::command]
fn dup_scan_cancel() {
    DUP_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// R7 B2-06：重复书扫描（只读），返回「文件相同 / 同名同作者」两类分组。
/// 3.4：整段扫描放进 spawn_blocking，UI 线程不再阻塞；进度经 dup-scan-progress 事件推送；
/// 判同算法仍由 dups::scan_with_cancel 执行，未改任何判定逻辑。
#[tauri::command]
async fn dup_scan(app: tauri::AppHandle) -> Result<Vec<bookshelf_core::dups::DupGroup>, String> {
    use tauri::Emitter;
    DUP_CANCEL.store(false, std::sync::atomic::Ordering::SeqCst);
    let _ = app.emit(
        "dup-scan-progress",
        serde_json::json!({ "stage": "start", "pct": 5 }),
    );
    let out = tauri::async_runtime::spawn_blocking(move || {
        let db_path = library_db();
        if !db_path.exists() {
            return Ok(Vec::new());
        }
        let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
        bookshelf_core::dups::scan_with_cancel(&conn, &DUP_CANCEL)
            .map_err(|e| format!("扫描重复书失败: {e:#}"))
    })
    .await
    .map_err(|e| format!("查重线程失败: {e:#}"))?;
    match out {
        Ok(groups) => {
            let _ = app.emit(
                "dup-scan-progress",
                serde_json::json!({ "stage": "done", "pct": 100 }),
            );
            Ok(groups)
        }
        Err(e) => {
            let cancelled = DUP_CANCEL.load(std::sync::atomic::Ordering::SeqCst);
            let _ = app.emit(
                "dup-scan-progress",
                serde_json::json!({ "stage": if cancelled { "cancelled" } else { "error" }, "pct": 0 }),
            );
            if cancelled {
                Ok(Vec::new()) // 取消不是错误：前端据 cancelled 事件给提示，结果当空处理
            } else {
                Err(e)
            }
        }
    }
}

/// R7 B2-06：按行 id 把重复书移入回收站，并写一条撤销记录。
#[tauri::command]
fn dup_trash(ids: Vec<i64>) -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    bookshelf_core::dups::ensure_exact_cleanup(&conn, &ids)
        .map_err(|e| format!("拒绝清理：{e:#}"))?;
    let (out, items) = batch::trash_ids_guarded(&mut conn, &ids, &trash_root(), |planned| {
        save_undo(&UndoAction::Trash(planned.to_vec())).map_err(|e| anyhow::anyhow!(e))
    })
    .map_err(|e| format!("移入回收站失败: {e:#}"))?;
    if items.is_empty() {
        let _ = clear_undo_at(&undo_file());
    } else {
        let _ = save_undo(&UndoAction::Trash(items));
    }
    Ok(out)
}

/// R6-03 回收站列表。
#[tauri::command]
fn trash_list() -> Result<Vec<bookshelf_core::trashbin::TrashEntry>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::trashbin::list(&conn, &trash_root()).map_err(|e| format!("读回收站失败: {e:#}"))
}

#[tauri::command(async)]
fn trash_count() -> i64 {
    let db_path = library_db();
    if !db_path.exists() {
        return 0;
    }
    let Ok(conn) = db::open_readonly(&db_path) else {
        return 0;
    };
    bookshelf_core::trashbin::count(&conn).unwrap_or(0)
}

/// R6-03 从回收站恢复：文件搬回原位置，原位置被占自动改名，不覆盖。
#[tauri::command]
fn trash_restore(keys: Vec<String>) -> Result<bookshelf_core::trashbin::TrashOutcome, String> {
    let mut conn = rw_conn()?;
    let out = bookshelf_core::trashbin::restore(&mut conn, &trash_root(), &keys)
        .map_err(|e| format!("恢复失败: {e:#}"))?;
    if let Ok(mut map) = books().lock() {
        for k in &keys {
            map.remove(k);
        }
    }
    Ok(out)
}

/// R6-03 彻底删除：删文件 + 删书籍记录。
#[tauri::command]
fn trash_purge(keys: Vec<String>) -> Result<bookshelf_core::trashbin::TrashOutcome, String> {
    let mut conn = rw_conn()?;
    let out = bookshelf_core::trashbin::purge(&mut conn, &trash_root(), &keys)
        .map_err(|e| format!("彻底删除失败: {e:#}"))?;
    if let Ok(mut map) = books().lock() {
        for k in &keys {
            map.remove(k);
        }
    }
    Ok(out)
}

/// R6-03 清空回收站。
#[tauri::command]
async fn trash_empty() -> Result<bookshelf_core::trashbin::TrashOutcome, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut conn = rw_conn()?;
        let keys: Vec<String> = bookshelf_core::trashbin::list(&conn, &trash_root())
            .map_err(|e| format!("读回收站失败: {e:#}"))?
            .into_iter()
            .map(|e| e.key)
            .collect();
        let out = bookshelf_core::trashbin::empty(&mut conn, &trash_root())
            .map_err(|e| format!("清空回收站失败: {e:#}"))?;
        if let Ok(mut map) = books().lock() {
            for k in keys {
                map.remove(&k);
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("清空回收站失败: {e:#}"))?
}

struct UndoProgress {
    outcome: batch::BatchOutcome,
    remaining: Option<UndoAction>,
}

fn undo_files(
    conn: &mut rusqlite::Connection,
    items: &[FileUndoItem],
) -> Result<(batch::BatchOutcome, Vec<FileUndoItem>), String> {
    let mut restored = 0usize;
    let mut remaining = Vec::new();
    let mut errors = Vec::new();
    for item in items.iter().rev() {
        let from = Path::new(&item.from);
        let to = Path::new(&item.to);
        let result: Result<(), String> = (|| {
            if item.action == "copy" {
                if !to.exists() {
                    return Ok(());
                }
                let expected = item
                    .full_hash
                    .as_deref()
                    .ok_or_else(|| "复制记录缺少内容哈希，拒绝删除目标".to_string())?;
                let actual = hash::full_md5(to).map_err(|e| format!("目标校验失败: {e:#}"))?;
                if actual != expected {
                    return Err("目标内容已被修改，拒绝删除".into());
                }
                std::fs::remove_file(to).map_err(|e| format!("删除本批副本失败: {e:#}"))?;
                return Ok(());
            }

            if to.exists() {
                bookshelf_core::move_file(to, from).map_err(|e| format!("搬回失败: {e:#}"))?;
            } else if !from.exists() {
                return Err("原位置和目标位置都找不到文件".into());
            }
            db::update_file_path(conn, &item.to, &item.from)
                .map_err(|e| format!("恢复数据库路径失败: {e:#}"))?;
            if let Ok(mut map) = books().lock() {
                if let Some(entry) = map.get_mut(&item.key) {
                    entry.path = from.to_path_buf();
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => restored += 1,
            Err(e) => {
                errors.push(format!("{}：{e}", item.to));
                remaining.push(item.clone());
            }
        }
    }
    remaining.reverse();
    let mut message = format!("已还原 {restored} 个文件操作");
    if !errors.is_empty() {
        message.push_str(&format!("，{} 项待重试（{}）", errors.len(), errors[0]));
    }
    Ok((
        batch::BatchOutcome {
            affected: restored,
            message,
        },
        remaining,
    ))
}

fn undo_action(
    conn: &mut rusqlite::Connection,
    action: UndoAction,
) -> Result<UndoProgress, String> {
    match action {
        UndoAction::Db(snaps) => Ok(UndoProgress {
            outcome: batch::restore(conn, &snaps).map_err(|e| e.to_string())?,
            remaining: None,
        }),
        UndoAction::Trash(items) => {
            let (outcome, left) =
                batch::untrash_with_remaining(conn, &items).map_err(|e| e.to_string())?;
            Ok(UndoProgress {
                outcome,
                remaining: (!left.is_empty()).then_some(UndoAction::Trash(left)),
            })
        }
        UndoAction::Meta(snaps) => {
            let n = db::restore_meta(conn, &snaps).map_err(|e| format!("撤销失败: {e:#}"))?;
            Ok(UndoProgress {
                outcome: batch::BatchOutcome {
                    affected: n,
                    message: format!("已撤销 {n} 本的元数据写回"),
                },
                remaining: None,
            })
        }
        UndoAction::Opf(items) => {
            let (outcome, left) = undo_opf_writeback(conn, &items)?;
            Ok(UndoProgress {
                outcome,
                remaining: (!left.is_empty()).then_some(UndoAction::Opf(left)),
            })
        }
        UndoAction::Files(items) => {
            let (outcome, left) = undo_files(conn, &items)?;
            Ok(UndoProgress {
                outcome,
                remaining: (!left.is_empty()).then_some(UndoAction::Files(left)),
            })
        }
        UndoAction::Logged { batch_id, action } => {
            let progress = undo_action(conn, *action)?;
            let remaining = match progress.remaining {
                Some(left) => Some(UndoAction::Logged {
                    batch_id,
                    action: Box::new(left),
                }),
                None => {
                    db::mark_batch_undone(conn, &batch_id)
                        .map_err(|e| format!("标记日志批次撤销失败: {e:#}"))?;
                    None
                }
            };
            Ok(UndoProgress {
                outcome: progress.outcome,
                remaining,
            })
        }
        UndoAction::Composite(steps) => {
            let mut total = batch::BatchOutcome::default();
            let mut messages = Vec::new();
            let mut remaining = Vec::new();
            let mut blocked = false;
            for step in steps.into_iter().rev() {
                if blocked {
                    remaining.push(step);
                    continue;
                }
                match undo_action(conn, step.clone()) {
                    Ok(progress) => {
                        total.affected += progress.outcome.affected;
                        if !progress.outcome.message.is_empty() {
                            messages.push(progress.outcome.message);
                        }
                        if let Some(left) = progress.remaining {
                            remaining.push(left);
                            blocked = true;
                        }
                    }
                    Err(e) => {
                        // 保留出错步骤及之前步骤，已成功恢复的后续步骤从日志消费。
                        messages.push(format!("一步撤销失败：{e}"));
                        remaining.push(step);
                        blocked = true;
                    }
                }
            }
            remaining.reverse();
            total.message = messages.join("；");
            Ok(UndoProgress {
                outcome: total,
                remaining: (!remaining.is_empty()).then_some(UndoAction::Composite(remaining)),
            })
        }
    }
}

/// 撤销上一次批量动作。只有全部成功才消费记录，部分失败保留剩余步骤。
#[tauri::command]
fn batch_undo() -> Result<batch::BatchOutcome, String> {
    let mut conn = rw_conn()?;
    if let Some(action) = load_undo()? {
        let progress = undo_action(&mut conn, action)?;
        if let Some(remaining) = progress.remaining {
            save_undo(&remaining)?;
        } else {
            clear_undo_at(&undo_file())?;
        }
        return Ok(progress.outcome);
    }
    undo_from_db(&mut conn)
}

/// 从操作日志回放上一批；部分失败写成 Logged 续作记录，不提前消费原批次。
fn undo_from_db(conn: &mut rusqlite::Connection) -> Result<batch::BatchOutcome, String> {
    let Some((batch_id, rows)) = db::latest_undo_batch(conn).map_err(|e| format!("{e:#}"))? else {
        return Err("没有可撤销的批量操作".into());
    };
    if rows.iter().any(|r| r.action == "copy") {
        return Err("复制批次的旧日志没有内容哈希，为避免误删请按路径人工处理".into());
    }
    let is_trash = rows.iter().any(|r| r.action == "trash");
    let (mut out, remaining) = if is_trash {
        let items: Vec<batch::TrashItem> = rows
            .iter()
            .map(|r| batch::TrashItem {
                id: r.book_id,
                key: db::quick_hash_of(conn, r.book_id).unwrap_or_default(),
                from: r.source_path.clone(),
                to: r.target_path.clone(),
                status: "active".into(),
            })
            .collect();
        let (out, left) = batch::untrash_with_remaining(conn, &items).map_err(|e| e.to_string())?;
        (out, (!left.is_empty()).then_some(UndoAction::Trash(left)))
    } else {
        let items: Vec<FileUndoItem> = rows
            .iter()
            .map(|r| FileUndoItem {
                key: db::quick_hash_of(conn, r.book_id).unwrap_or_default(),
                from: r.source_path.clone(),
                to: r.target_path.clone(),
                action: "move".into(),
                full_hash: None,
            })
            .collect();
        let (out, left) = undo_files(conn, &items)?;
        (out, (!left.is_empty()).then_some(UndoAction::Files(left)))
    };
    if let Some(action) = remaining {
        save_undo(&UndoAction::Logged {
            batch_id: batch_id.clone(),
            action: Box::new(action),
        })?;
    } else {
        db::mark_batch_undone(conn, &batch_id).map_err(|e| format!("{e:#}"))?;
    }
    let _ = db::log_task(
        conn,
        "info",
        "undo",
        None,
        &format!("撤销批次 {batch_id}：{}", out.message),
    );
    if out.message.is_empty() {
        out.message = format!("已撤销批次 {batch_id}");
    }
    Ok(out)
}

/// S0-3：把 OPF 写回前的文件备份复制回原路径，并把书号/封面缓存还原。
fn undo_opf_writeback(
    conn: &mut rusqlite::Connection,
    items: &[OpfUndoItem],
) -> Result<(batch::BatchOutcome, Vec<OpfUndoItem>), String> {
    use rusqlite::OptionalExtension;

    let mut back = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut remaining = Vec::new();
    for it in items.iter().rev() {
        let result = (|| -> Result<(), String> {
            let path = Path::new(&it.path);
            let backup = Path::new(&it.backup);
            if !backup.is_file() {
                return Err(format!("{}：备份不存在", path.display()));
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("恢复原目录失败: {e:#}"))?;
            }
            std::fs::copy(backup, path).map_err(|e| format!("{}：{e}", path.display()))?;
            let meta = std::fs::metadata(path).map_err(|e| format!("读文件属性失败: {e:#}"))?;
            let size = meta.len() as i64;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            // book_id 能覆盖“写回成功但 new_key 尚未来得及更新进日志”的中断场景。
            let current_key = if it.book_id > 0 {
                conn.query_row(
                    "SELECT quick_hash FROM books WHERE id = ?1",
                    [it.book_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| format!("读取当前书号失败: {e:#}"))?
                .unwrap_or_else(|| it.new_key.clone())
            } else {
                it.new_key.clone()
            };
            db::rekey_book(conn, &current_key, &it.old_key, size, mtime)
                .map_err(|e| format!("还原书号失败: {e:#}"))?;
            let covers = platform::data_dir().join("covers");
            let from = covers.join(format!("{current_key}.jpg"));
            let to = covers.join(format!("{}.jpg", it.old_key));
            if from.is_file() && from != to {
                let _ = std::fs::rename(&from, &to);
            }
            if to.is_file() {
                let _ = db::set_cover_path(conn, &it.old_key, &to.display().to_string());
            }
            rekey_position(&current_key, &it.old_key);
            if let Ok(mut map) = books().lock() {
                if let Some(mut ent) = map.remove(&current_key) {
                    ent.path = path.to_path_buf();
                    map.insert(it.old_key.clone(), ent);
                }
            }
            invalidate_thumb(&current_key);
            invalidate_thumb(&it.old_key);
            // 备份保留到后续维护清理：若剩余撤销日志落盘失败，重启仍可幂等续作。
            Ok(())
        })();
        match result {
            Ok(()) => back += 1,
            Err(e) => {
                failed.push(e);
                remaining.push(it.clone());
            }
        }
    }
    remaining.reverse();
    let mut msg = format!("已撤销上一次写回，还原 {back} 本");
    if !failed.is_empty() {
        msg.push_str(&format!("，{} 本失败（{}）", failed.len(), failed[0]));
    }
    Ok((
        batch::BatchOutcome {
            affected: back,
            message: msg,
        },
        remaining,
    ))
}

/// 元数据与 OPF 写回共享一个复合批次，不再互相覆盖；其它旧操作会被新批次替换。
fn append_writeback_undo(step: UndoAction) -> Result<(), String> {
    let mut steps = match load_undo()? {
        Some(UndoAction::Composite(steps))
            if steps
                .iter()
                .any(|s| matches!(s, UndoAction::Meta(_) | UndoAction::Opf(_))) =>
        {
            steps
        }
        Some(old) if matches!(&old, UndoAction::Meta(_) | UndoAction::Opf(_)) => vec![old],
        _ => Vec::new(),
    };
    steps.push(step);
    save_undo(&UndoAction::Composite(steps))
}

fn append_opf_undo(item: OpfUndoItem) -> Result<(), String> {
    append_writeback_undo(UndoAction::Opf(vec![item]))
}

fn update_opf_undo(backup: &str, new_key: &str) -> Result<(), String> {
    fn update(action: &mut UndoAction, backup: &str, new_key: &str) -> bool {
        match action {
            UndoAction::Opf(items) => {
                if let Some(item) = items.iter_mut().rev().find(|it| it.backup == backup) {
                    item.new_key = new_key.to_string();
                    true
                } else {
                    false
                }
            }
            UndoAction::Composite(steps) => steps
                .iter_mut()
                .rev()
                .any(|step| update(step, backup, new_key)),
            _ => false,
        }
    }

    let Some(mut action) = load_undo()? else {
        return Err("OPF 写回前的撤销记录丢失".into());
    };
    if !update(&mut action, backup, new_key) {
        return Err("找不到 OPF 写回前的撤销步骤".into());
    }
    save_undo(&action)
}

#[tauri::command(async)]
fn batch_undo_available() -> bool {
    if undo_file().exists() {
        return true;
    }
    // 文件没了也可能还有表里的批次可以撤销
    let db_path = library_db();
    if !db_path.exists() {
        return false;
    }
    match db::open_readonly(&db_path) {
        Ok(conn) => db::latest_undo_batch(&conn).ok().flatten().is_some(),
        Err(_) => false,
    }
}

/// 详情面板：按 key 取一本书的完整元数据。
#[tauri::command(async)]
fn book_detail(key: String) -> Result<Option<db::BookDetail>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(None);
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    db::book_detail(&conn, &key).map_err(|e| format!("详情查询失败: {e:#}"))
}

/// R4-04：按 key 在线检索元数据。网络请求放 spawn_blocking，别卡 UI 线程。
#[tauri::command]
async fn fetch_metadata(
    key: String,
    sources: Vec<String>,
) -> Result<bookshelf_core::meta_fetch::FetchReport, String> {
    use bookshelf_core::meta_fetch::{self, FetchQuery, SourceId};

    let db_path = library_db();
    if !db_path.exists() {
        return Err("库不存在".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let detail = db::book_detail(&conn, &key)
        .map_err(|e| format!("详情查询失败: {e:#}"))?
        .ok_or_else(|| "库里没有这本书".to_string())?;

    let fallback_title = Path::new(&detail.file_path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let query = FetchQuery {
        title: detail
            .title
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_title),
        author: detail.author.clone().filter(|s| !s.trim().is_empty()),
        isbn: detail.isbn.clone().filter(|s| !s.trim().is_empty()),
    };
    let ids: Vec<SourceId> = if sources.is_empty() {
        SourceId::all().to_vec()
    } else {
        sources.iter().filter_map(|s| SourceId::parse(s)).collect()
    };
    if query.is_empty() {
        return Err("标题和 ISBN 都为空，无法检索".into());
    }

    tauri::async_runtime::spawn_blocking(move || meta_fetch::fetch_all(&query, &ids))
        .await
        .map_err(|e| format!("检索线程失败: {e:#}"))
}

/// R4-05：把用户选中的候选写回库。
#[tauri::command]
fn apply_fetched_metadata(
    key: String,
    candidate: bookshelf_core::meta_fetch::Candidate,
) -> Result<usize, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    // B-06：先把写回之前的元数据存一份，界面上的「撤销」能退回原样。
    // 批量识别是逐本调这个命令的，快照会累积在同一个撤销记录里。
    if let Some(snap) = db::snapshot_meta(&conn, &key).map_err(|e| format!("快照失败: {e:#}"))?
    {
        append_meta_undo(snap)?;
    }
    db::apply_metadata(&conn, &key, &candidate).map_err(|e| format!("写回失败: {e:#}"))
}

/// 把一条元数据快照追加进撤销记录（保留同一轮批量里已有的那些）。
fn append_meta_undo(snap: db::MetaSnapshot) -> Result<(), String> {
    append_writeback_undo(UndoAction::Meta(vec![snap]))
}

/// R4-05：元数据编辑对话框保存（整行覆盖，空值即清空）。
#[tauri::command]
fn save_metadata(key: String, patch: db::BookPatch) -> Result<usize, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    db::update_book_metadata(&conn, &key, &patch).map_err(|e| format!("保存失败: {e:#}"))
}

/// R4-05：替换封面。前端传 `data:` URL 或纯 base64，落盘为 JPEG 并写回 cover_path。
#[tauri::command]
fn save_cover(key: String, data: String) -> Result<String, String> {
    let raw = data.split(',').next_back().unwrap_or(&data);
    let bytes = B64
        .decode(raw.trim())
        .map_err(|e| format!("图片数据解码失败: {e:#}"))?;
    let dir = platform::data_dir();
    let path = save_cover_image(&dir, &key, &bytes).map_err(|e| format!("封面保存失败: {e:#}"))?;
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    db::set_cover_path(&conn, &key, &path.display().to_string())
        .map_err(|e| format!("写回封面路径失败: {e:#}"))?;
    // 0.1.74：内存 + 两份磁盘缩略图一起失效，否则替换封面后下次启动还是旧图
    invalidate_thumb(&key);
    Ok(path.display().to_string())
}

/// R4-06：把编辑结果写回 EPUB 内部 OPF（可选嵌入新封面），并重建文件指纹。
#[derive(Serialize)]
struct OpfWriteResult {
    key: String,
    old_key: String,
    size: i64,
    backup: String,
    cover_embedded: bool,
}

#[tauri::command]
fn write_epub_metadata(key: String, patch: db::BookPatch) -> Result<OpfWriteResult, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        write_epub_metadata_inner(key, patch)
    }))
    .map_err(|e| {
        let msg = e
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "未知错误".into());
        format!("写回时内部错误: {msg}")
    })?
}

fn write_epub_metadata_inner(key: String, patch: db::BookPatch) -> Result<OpfWriteResult, String> {
    let db_path = library_db();
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let detail = db::book_detail(&conn, &key)
        .map_err(|e| format!("详情读取失败: {e:#}"))?
        .ok_or_else(|| "库里没有这本书".to_string())?;
    if !detail.format.eq_ignore_ascii_case("epub") {
        return Err("只有 EPUB 支持写回内嵌元数据".into());
    }
    let path = PathBuf::from(&detail.file_path);
    if !path.is_file() {
        return Err("原文件不存在".into());
    }
    let cover_bytes = detail.cover_path.as_deref().and_then(|p| {
        bookshelf_core::limits::read_file(std::path::Path::new(p), MAX_READ_BYTES).ok()
    });
    // 先建立自己的持久备份并落盘撤销步骤；这一步失败就绝不改原 EPUB。
    let undo_dir = appdata_base().join("undo-files");
    std::fs::create_dir_all(&undo_dir).map_err(|e| format!("建撤销备份目录失败: {e:#}"))?;
    let backup = undo_dir.join(format!(
        "opf-{}-{}.epub",
        chrono::Local::now()
            .timestamp_nanos_opt()
            .unwrap_or_default(),
        std::process::id()
    ));
    std::fs::copy(&path, &backup).map_err(|e| format!("写回前备份失败: {e:#}"))?;
    if let Err(e) = append_opf_undo(OpfUndoItem {
        book_id: detail.id,
        old_key: key.clone(),
        // 中断恢复时按 book_id 找当前 key；成功后下面会更新为真实 new_key。
        new_key: key.clone(),
        path: path.display().to_string(),
        backup: backup.display().to_string(),
    }) {
        let _ = std::fs::remove_file(&backup);
        return Err(e);
    }
    let out = bookshelf_core::opf_write::write_epub_metadata(&path, &patch, cover_bytes.as_deref())
        .map_err(|e| format!("写回失败: {e:#}"))?;

    let new_key = hash::quick_hash(&path).map_err(|e| format!("重算指纹失败: {e:#}"))?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("读文件属性失败: {e:#}"))?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    db::rekey_book(&conn, &key, &new_key, size, mtime)
        .map_err(|e| format!("更新指纹失败: {e:#}"))?;

    // 封面缓存文件跟着换名，并把 cover_path 指到新 key
    if let Some(old_cover) = detail.cover_path.as_deref() {
        let p = Path::new(old_cover);
        if p.is_file() {
            let covers = platform::data_dir().join("covers");
            let _ = std::fs::create_dir_all(&covers);
            let new_cover = covers.join(format!("{new_key}.jpg"));
            if old_cover != new_cover.display().to_string() {
                let _ = std::fs::rename(p, &new_cover);
                let _ = db::set_cover_path(&conn, &new_key, &new_cover.display().to_string());
            }
        }
    }
    // 0.1.74：写回后 quick_hash 变了，旧 key 的内存/磁盘缩略图都作废；
    // 新 key 等下次 /thumb 时按新内容重新生成（可能还换了嵌入封面）。
    invalidate_thumb(&key);
    rekey_position(&key, &new_key);

    // 写回前已记录备份；这里只补真实新书号。失败时撤销仍可按 book_id 定位。
    if let Err(e) = update_opf_undo(&backup.display().to_string(), &new_key) {
        eprintln!("更新写回撤销书号失败: {e}");
    }

    Ok(OpfWriteResult {
        key: new_key,
        old_key: key,
        size,
        backup: out.backup_path,
        cover_embedded: out.cover_embedded,
    })
}

/// R4-08：ISBN 归一 + 文件名补空字段。默认只预览，`apply=true` 才落库。
#[tauri::command]
fn clean_library(apply: bool) -> Result<bookshelf_core::cleanup::CleanReport, String> {
    let mut conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::cleanup::clean_library(&mut conn, apply).map_err(|e| format!("清洗失败: {e:#}"))
}

/// 0.1.85：查看 / 恢复清洗前原值。只改数据库副本，不动电子书文件。
#[tauri::command]
fn restore_original_meta(key: String, fields: Vec<String>) -> Result<usize, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    db::restore_original_meta(&conn, &key, &fields).map_err(|e| format!("恢复原值失败: {e:#}"))
}

/// 0.1.85：卷号模板。未传时用默认 `arabic`（书名.1）。
fn naming_rules(volume_style: Option<String>) -> NamingRules {
    let mut rules = NamingRules::default();
    if let Some(v) = volume_style.filter(|s| !s.trim().is_empty()) {
        rules.volume_style = v;
    }
    rules
}

/// R4-07：作者/系列归一。默认只预览，`apply=true` 才落库。
#[tauri::command]
fn normalize_library(apply: bool) -> Result<bookshelf_core::normalize::NormalizeReport, String> {
    let mut conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::normalize::normalize(&mut conn, apply).map_err(|e| format!("归一失败: {e:#}"))
}

fn rekey_position(old: &str, new: &str) {
    let p = positions_file();
    let Ok(text) = std::fs::read_to_string(&p) else {
        return;
    };
    let Ok(mut map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&text)
    else {
        return;
    };
    if let Some(v) = map.remove(old) {
        map.insert(new.to_string(), v);
        if let Ok(s) = serde_json::to_string(&map) {
            let _ = std::fs::write(&p, s);
        }
    }
}

/// 左栏分类导航：作者 / 系列 / 标签 / 文件夹，各自带书数。
#[tauri::command(async)]
fn library_facets(root: String) -> Result<db::Facets, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(db::Facets::default());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let root = if root.trim().is_empty() {
        None
    } else {
        Some(root.clone())
    };
    db::facets(&conn, root.as_deref()).map_err(|e| format!("聚合失败: {e:#}"))
}

/// 按左栏选中的分类筛书；`kind` 取 author / series / tag / folder，`value` 是名字。
/// N-9：读库是重 IO，放阻塞线程池，避免大库时卡住 IPC 线程。
#[tauri::command]
async fn library_books(
    root: String,
    kind: Option<String>,
    value: Option<String>,
    limit: Option<i64>,
) -> Result<LibraryView, String> {
    tauri::async_runtime::spawn_blocking(move || library_books_impl(root, kind, value, limit))
        .await
        .map_err(|e| format!("任务执行失败: {e}"))?
}

fn library_books_impl(
    root: String,
    kind: Option<String>,
    value: Option<String>,
    limit: Option<i64>,
) -> Result<LibraryView, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(LibraryView {
            source: "none".into(),
            total: 0,
            books: Vec::new(),
        });
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut f = db::BookFilter {
        root: Some(root.clone()),
        ..Default::default()
    };
    match kind.as_deref() {
        Some("author") => f.author = value.clone(),
        Some("series") | Some("series_set") => f.series = value.clone(),
        Some("tag") => f.tag = value.clone(),
        // 0.1.77：分类段 6 个新分面的筛选（丛书复用 series）
        Some("language") => f.language = value.clone(),
        Some("format") => f.format = value.clone(),
        Some("publisher") => f.publisher = value.clone(),
        Some("category") => f.category = value.clone(),
        Some("toread") => f.toread = Some(true),
        Some("size") => f.size_range = value.clone(),
        Some("pages") => f.page_range = value.clone(),
        Some("folder") => {
            // 文件夹用绝对路径前缀：root\子目录（走 PathBuf::join，不再手拼反斜杠）
            // 拼完也要归一化，否则 `E:/书库` 与库里存的 `E:\书库` 前缀匹配不上
            f.folder = value.map(|v| {
                let base = root.trim_end_matches(['\\', '/']);
                bookshelf_core::platform::norm_key_path(
                    &Path::new(base).join(v.trim_start_matches(['\\', '/'])),
                )
            });
        }
        // R7 B2：左侧导航的四个专用视图
        Some("view") => match value.as_deref() {
            Some("favorite") => f.favorite = Some(true),
            Some("pending") => f.status = Some("pending".into()),
            Some("archived") => {
                f.status = Some("archived".into());
                f.include_archived = true;
            }
            Some("failed") => f.failed_only = true,
            // 0.1.83：在读（进度 > 0 且未读完）
            Some("reading") => f.reading_only = true,
            // 0.2.1：待读清单（books.toread）
            Some("wish") | Some("toread") => f.toread = Some(true),
            _ => {}
        },
        _ => {}
    }
    let rows =
        db::query_books(&conn, &f, limit.unwrap_or(-1)).map_err(|e| format!("查询失败: {e:#}"))?;
    let cards = cards_from_rows(rows, &load_tag_map(&db_path));
    Ok(LibraryView {
        source: "db".into(),
        total: cards.len(),
        books: cards,
    })
}

/// 增量扫描结果，直接给前端做 toast / 统计。
#[derive(Debug, Clone, Default, Serialize)]
struct RescanReport {
    scanned: usize,
    added: usize,
    changed: usize,
    /// S0：扫描新增的文件里，与库里已有文件全文一致而被跳过的数量
    duplicates: usize,
    removed: usize,
    unchanged: usize,
    hashed: usize,
    skip_total: usize,
    skip_detail: String,
    ms: u128,
    total: i64,
}

/// 扫描日志：一行一次扫描，追加到 `%APPDATA%\BookShelf\scan-log.jsonl`。
fn scan_log_file() -> PathBuf {
    appdata_base().join("scan-log.jsonl")
}

fn append_scan_log(line: serde_json::Value) {
    use std::io::Write;
    let path = scan_log_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{}", line);
    }
}

/// 增量重扫书库：库里已有的书只比 `mtime + size`，没变的不读文件；
/// 消失的文件标记成回收站，不删行。
#[tauri::command]
async fn rescan_library(root: String) -> Result<RescanReport, String> {
    let r = tauri::async_runtime::spawn_blocking(move || rescan_library_blocking(root))
        .await
        .map_err(|e| format!("扫描线程失败: {e:#}"))??;
    // 0.2.12：有新书入库就在后台把全文索引补上，不等它、不阻塞首屏
    if r.added > 0 || r.changed > 0 {
        tauri::async_runtime::spawn_blocking(fulltext_index_all_quietly);
    }
    Ok(r)
}

fn rescan_library_blocking(root: String) -> Result<RescanReport, String> {
    rescan_library_at(root, &library_db())
}

/// 增量扫描 + 写库。`db_path` 由调用方给，测试与首次建库都走这一条。
fn rescan_library_at(root: String, db_path: &std::path::Path) -> Result<RescanReport, String> {
    let t0 = std::time::Instant::now();
    // R8 A3：扫描会往库里写记录、也会读全目录，目录必须是真实存在的绝对路径
    // B-02：归一化后再当「库里的前缀」用，`E:/书库` 与 `E:\书库` 必须指向同一批书
    let root_path = accept_root(&root, "书库目录")?;
    let root = bookshelf_core::platform::norm_key_path(&root_path);
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("数据目录建不出来: {e:#}"))?;
    }
    // B-01：库文件不存在就建 —— 首次打开一个空目录也要能直接入库，
    // 不再要求用户「先扫描一次把库建出来」。这是显式建库，用 create 变体。
    let mut conn = db::open_readwrite_create(db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let known_rows = db::known_books(&conn, Some(&root)).map_err(|e| e.to_string())?;
    let known: HashMap<String, scan::KnownEntry> = known_rows
        .into_iter()
        .map(|k| {
            (
                k.file_path,
                scan::KnownEntry {
                    size: k.file_size as u64,
                    mtime: k.file_mtime,
                    quick_hash: k.quick_hash,
                },
            )
        })
        .collect();

    let opts = scan::ScanOptions {
        min_size_kb: 0,
        ..Default::default()
    };
    let inc = scan::scan_dir_incremental(Path::new(&root), &opts, &known)
        .map_err(|e| format!("扫描失败: {e:#}"))?;

    let mut inputs = Vec::with_capacity(inc.added.len() + inc.changed.len());
    let mut duplicates = 0usize;
    let added_n = inc.added.len();
    // 本轮扫描已接收的 quick_hash → (路径, 全文哈希)；用于抓同一批里的重复文件
    let mut seen: HashMap<String, (String, Option<String>)> = HashMap::new();
    for (n, entry) in inc.added.iter().chain(inc.changed.iter()).enumerate() {
        let path = Path::new(&entry.path);
        // S0：新增路径先查重——与库里已有文件全文一致就跳过，不再插一条。
        // changed 是同路径内容变更，不参与查重。
        if n < added_n {
            if find_same_content_conn(&conn, path, &entry.quick_hash).is_some() {
                duplicates += 1;
                continue;
            }
            if let Some((prev_path, prev_full)) = seen.get(&entry.quick_hash) {
                let new_full = hash::full_md5(path).ok();
                let old_full = match prev_full {
                    Some(f) => Some(f.clone()),
                    None => hash::full_md5(Path::new(prev_path)).ok(),
                };
                if new_full.is_some() && new_full == old_full {
                    duplicates += 1;
                    continue;
                }
            }
            seen.entry(entry.quick_hash.clone())
                .or_insert_with(|| (entry.path.clone(), None));
        }
        let meta = parser::default_registry()
            .parse(path)
            .map(|m| m.metadata)
            .unwrap_or_default();
        inputs.push(db::BookInput {
            file_path: entry.path.clone(),
            quick_hash: entry.quick_hash.clone(),
            full_hash: None,
            file_size: entry.size as i64,
            file_mtime: Some(entry.mtime),
            format: entry.format.clone(),
            title: meta.title.clone(),
            subtitle: meta.subtitle.clone(),
            author_raw: meta.author_raw.clone(),
            translator: meta.translator.clone(),
            isbn: meta.isbn.clone(),
            publisher: meta.publisher.clone(),
            publish_date: meta.publish_date.clone(),
            language: meta.language.clone(),
            description: meta.description.clone(),
            cover_path: None,
            page_count: meta.page_count,
            meta_source: Some(
                meta.meta_source
                    .clone()
                    .unwrap_or_else(|| "embedded".to_string()),
            ),
            confidence: meta.confidence,
        });
    }
    let _ = db::upsert_books(&mut conn, &inputs).map_err(|e| format!("写入失败: {e:#}"))?;
    let trashed = db::mark_missing(&mut conn, &inc.removed).map_err(|e| e.to_string())?;
    let total = db::book_count(&conn).unwrap_or(0);
    let elapsed = t0.elapsed().as_millis();

    let report = RescanReport {
        scanned: inc.scanned,
        added: inc.added.len().saturating_sub(duplicates),
        duplicates,
        changed: inc.changed.len(),
        removed: trashed,
        unchanged: inc.unchanged,
        hashed: inc.hashed,
        skip_total: inc.skip_stats.total(),
        skip_detail: inc.skip_stats.summary(),
        ms: elapsed,
        total,
    };
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "root": root,
        "mode": "incremental",
        "scanned": report.scanned,
        "added": report.added,
        "duplicates": report.duplicates,
        "changed": report.changed,
        "removed": report.removed,
        "unchanged": report.unchanged,
        "hashed": report.hashed,
        "skipped": report.skip_total,
        "skip_detail": report.skip_detail,
        "ms": report.ms,
    }));
    Ok(report)
}

// ---------------------------------------------------------------- R7 B4-03 导入与最近打开

/// 导入结果：前端拿到 key 直接开书，顺手把提示贴到状态条。
#[derive(Clone, Serialize)]
struct ImportedBook {
    key: String,
    title: String,
    author: String,
    format: String,
    readable: bool,
    missing: Vec<String>,
    message: String,
}

// ---------- 0.2.10 导入暂存区：轻量扫描 → 分批元数据解析 → 按行入库 ----------
/// 轻量扫描一行：只做递归枚举 + stat 大小 + 扩展名 + 文件名推断，不读 OPF、不取封面，
/// 保证弹窗能毫秒级弹出；内嵌元数据交给后续分批补齐。
#[derive(Clone, Serialize)]
struct LightFileInfo {
    path: String,
    file_name: String,
    format: String,
    size: u64,
    title: String,
    author: String,
    source: String,  // "文件名推断" | "待解析"
    confidence: f64, // 0–100
}

/// 分批元数据解析一行：内嵌元数据（书名/作者/来源/置信度）+ 版权页补全的
/// 译者/出版社/ISBN/出版日期/简介。封面不在此返回，
/// 前端用格式渐变占位（真实封面缩略图属后续「视觉细节」批）。
#[derive(Clone, Serialize)]
struct ParsedMeta {
    path: String,
    title: Option<String>,
    author: Option<String>,
    source: String,  // embedded / filename / copyright-page / 未识别
    confidence: f64, // 0–100
    format: Option<String>,
    /// 0.2.10：版权页/扉页补全的扩展字段（OPF 缺失时才有值）。
    translator: Option<String>,
    publisher: Option<String>,
    publish_date: Option<String>,
    isbn: Option<String>,
    description: Option<String>,
}

/// 按行入库结果：以源路径对齐，供前端逐行回填状态与进度。
#[derive(Clone, Serialize)]
struct ImportBatchResult {
    path: String,
    status: String, // "imported" | "skipped" | "failed"
    error: Option<String>,
}

/// commit 的一行处置：action = copy / move / skip；title/author 是行内编辑后的值。
#[derive(Clone, Deserialize)]
struct StageCommitItem {
    id: String,
    path: String,
    action: String,
    title: String,
    author: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct ImportOptions {
    root: Option<String>,
    mode: String,
    unknown: String,
    conflict: String,
    template: String,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            root: None,
            mode: "copy".into(),
            unknown: "pending".into(),
            conflict: "rename".into(),
            template: "{作者} [{国家}] - {书名}{卷号} ({年份}).{扩展名}".into(),
        }
    }
}

fn import_failure(path: &Path, message: impl Into<String>) -> ImportedBook {
    ImportedBook {
        key: String::new(),
        title: path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("未知文件")
            .to_string(),
        author: String::new(),
        format: path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string(),
        readable: false,
        missing: Vec::new(),
        message: message.into(),
    }
}

/// 按路径导入一个文件（`--open=` / 双击关联 / 以后的「导入文件」都走这里）。
#[tauri::command]
fn import_file(path: String) -> Result<ImportedBook, String> {
    import_file_inner(Path::new(&path))
}

/// 0.1.81：文件选择后直接进入统一导入管线，不再先登记原路径、再让用户归档一次。
#[tauri::command]
async fn pick_files(
    app: tauri::AppHandle,
    options: Option<ImportOptions>,
) -> Result<Vec<ImportedBook>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_files())
            .await
            .map_err(|e| format!("打开文件选择器失败: {e:#}"))?;
    let paths: Vec<PathBuf> = picked
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .collect();
    if paths.is_empty() {
        return Err("没有选择文件".into());
    }
    // 导入要复制、解析 EPUB / 算指纹，放阻塞线程批量做，不卡 UI。
    tauri::async_runtime::spawn_blocking(move || {
        Ok(import_paths(paths, options.unwrap_or_default()))
    })
    .await
    .map_err(|e| format!("导入线程失败: {e:#}"))?
}

/// 0.2.6：只弹文件选择器返回路径，不入库——供暂存区先预览再决定。
#[tauri::command]
async fn pick_files_paths(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_files())
            .await
            .map_err(|e| format!("打开文件选择器失败: {e:#}"))?;
    Ok(picked
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}

/// 0.2.6：把粘贴文本落盘为 UTF-8 .txt，只返回路径——供暂存区预览。
#[tauri::command]
fn import_stage_paste(title: String, text: String) -> Result<String, String> {
    let name = {
        let n: String = title
            .chars()
            .map(|c| match c {
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                _ => c,
            })
            .collect();
        let n = n.trim().trim_matches('.').to_string();
        if n.is_empty() {
            "粘贴文本".to_string()
        } else {
            n
        }
    };
    let dir = platform::data_dir().join("imports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建导入目录失败: {e:#}"))?;
    let mut path = dir.join(format!("{name}.txt"));
    let mut i = 2;
    while path.exists() {
        path = dir.join(format!("{name} ({i}).txt"));
        i += 1;
    }
    std::fs::write(&path, text.as_bytes()).map_err(|e| format!("写文本文件失败: {e:#}"))?;
    Ok(path.to_string_lossy().to_string())
}

/// 0.1.76：「添加书籍▾ → 从粘贴文本导入」。把文本落盘成 UTF-8 .txt 再走 `import_text_inner`，
/// 复用同一条入库路径（指纹 / 章节 / 预扫），不在 JS 里另写一套。
#[tauri::command]
fn import_pasted_text(title: String, text: String) -> Result<ImportedBook, String> {
    let name = {
        let n: String = title
            .chars()
            .map(|c| match c {
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                _ => c,
            })
            .collect();
        let n = n.trim().trim_matches('.').to_string();
        if n.is_empty() {
            "粘贴文本".to_string()
        } else {
            n
        }
    };
    let dir = platform::data_dir().join("imports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建导入目录失败: {e:#}"))?;
    let mut path = dir.join(format!("{name}.txt"));
    let mut i = 2;
    while path.exists() {
        path = dir.join(format!("{name} ({i}).txt"));
        i += 1;
    }
    std::fs::write(&path, text.as_bytes()).map_err(|e| format!("写文本文件失败: {e:#}"))?;
    import_text_inner(&path)
}

/// 0.2.10：轻量扫描（所有导入入口统一前置）。只枚举路径 + stat 大小 + 文件名推断，
/// 不读 OPF、不取封面、不解析正文；弹窗据此立即渲染，元数据由后续分批补齐。
#[tauri::command]
async fn scan_import_paths(paths: Vec<String>) -> Result<Vec<LightFileInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut files: Vec<String> = Vec::new();
        for raw in &paths {
            collect_import_files(Path::new(raw), &mut files, 0);
        }
        if files.len() > 10_000 {
            return Err(format!(
                "文件数量过多（{}），请选择更小的目录分批导入",
                files.len()
            ));
        }
        let mut out = Vec::with_capacity(files.len());
        for raw in files {
            let path = Path::new(&raw);
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let format = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名")
                .to_string();
            let inferred = bookshelf_core::naming::infer_from_filename(&file_name);
            let title = inferred.title.clone().unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("未命名")
                    .to_string()
            });
            let author = inferred.author.clone().unwrap_or_default();
            let has_hint = !author.is_empty() || inferred.title.is_some();
            out.push(LightFileInfo {
                path: raw,
                file_name,
                format,
                size,
                title,
                author,
                source: if has_hint {
                    "文件名推断".into()
                } else {
                    "待解析".into()
                },
                confidence: if has_hint { 45.0 } else { 0.0 },
            });
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("扫描线程失败: {e:#}"))?
}

/// 递归枚举（跳过 `.` 开头内部目录，只收受支持扩展名），深度上限防死循环。
fn collect_import_files(path: &Path, out: &mut Vec<String>, depth: usize) {
    if depth > 12 {
        return;
    }
    if path.is_file() {
        if is_supported_ext(path) {
            out.push(path.to_string_lossy().to_string());
        }
        return;
    }
    if !path.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(path) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            collect_import_files(&p, out, depth + 1);
        } else if p.is_file() && is_supported_ext(&p) {
            out.push(p.to_string_lossy().to_string());
        }
    }
}

/// 扩展名（不含点、小写）是否在受支持列表内。
fn is_supported_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    bookshelf_core::SUPPORTED_EXTENSIONS.contains(&ext.as_str())
}

/// 0.2.10：分批补齐内嵌元数据（书名/作者/来源/置信度）。单文件失败只回退文件名，
/// 不阻塞整批；封面不在此返回（前端用格式渐变占位）。
#[tauri::command]
async fn extract_import_metadata_batch(paths: Vec<String>) -> Result<Vec<ParsedMeta>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut out = Vec::with_capacity(paths.len());
        for raw in paths {
            out.push(parse_one_import_meta(Path::new(&raw)));
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("元数据线程失败: {e:#}"))?
}

/// 解析单个文件的元数据；失败时退回文件名推断，保证行内至少有个可编辑的书名/作者。
fn parse_one_import_meta(path: &Path) -> ParsedMeta {
    let raw = path.to_string_lossy().to_string();
    let format = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut out = ParsedMeta {
        path: raw,
        title: None,
        author: None,
        source: "待解析".into(),
        confidence: 0.0,
        format: Some(format.clone()),
        translator: None,
        publisher: None,
        publish_date: None,
        isbn: None,
        description: None,
    };
    if !path.is_file() {
        return out;
    }

    // 第 1 层：OPF / 内嵌元数据（EPUB/AZW3/MOBI/PDF/TXT 各解析器）
    let meta = parser::default_registry()
        .parse(path)
        .ok()
        .map(|m| m.metadata);
    let mut opf_complete = false;
    if let Some(m) = meta {
        out.title = m.title;
        out.author = m.author_raw;
        out.translator = m.translator;
        out.publisher = m.publisher;
        out.publish_date = m.publish_date;
        out.isbn = m.isbn;
        // 简介先过营销过滤再入库（第 4 层）
        out.description = m
            .description
            .as_deref()
            .and_then(bookshelf_core::copyright::filter_marketing_description);
        out.source = m.meta_source.unwrap_or_else(|| "未识别".into());
        out.confidence = m.confidence;
        opf_complete = !out.title.as_deref().map_or(true, is_placeholder)
            && !out.author.as_deref().map_or(true, is_placeholder)
            && out.isbn.is_some()
            && out.publisher.is_some();
    }

    // 第 2 层：EPUB 正文前若干个 XHTML 的扉页 / CIP 版权页扫描（只补 OPF 缺失的字段）
    if format == "epub" && !opf_complete {
        if let Ok(info) = bookshelf_core::copyright::scan_epub_copyright(path) {
            if info.matched {
                let upgraded = out.title.as_deref().map_or(true, is_placeholder)
                    || out.author.as_deref().map_or(true, is_placeholder)
                    || out.isbn.is_none()
                    || out.publisher.is_none();
                if upgraded {
                    // OPF 已有字段优先，不被版权页覆盖；只有缺失/占位才用版权页补
                    if out.title.as_deref().map_or(true, is_placeholder) {
                        out.title = info.title;
                    }
                    if out.author.as_deref().map_or(true, is_placeholder) {
                        out.author = info.author;
                    }
                    if out.translator.as_deref().map_or(true, is_placeholder) {
                        out.translator = info.translator;
                    }
                    if out.publisher.as_deref().map_or(true, is_placeholder) {
                        out.publisher = info.publisher;
                    }
                    if out.publish_date.as_deref().map_or(true, is_placeholder) {
                        out.publish_date = info.publish_date;
                    }
                    if out.isbn.as_deref().map_or(true, is_placeholder) {
                        out.isbn = info.isbn;
                    }
                    // 来源按优先级合并：内嵌元数据 > 版权页提取
                    if out.source.is_empty()
                        || matches!(
                            out.source.as_str(),
                            "待解析" | "未识别" | "文件名推断" | "filename"
                        )
                    {
                        out.source = "copyright-page".into();
                    }
                    out.confidence = out.confidence.max(78.0);
                }
            }
        }
    }

    // 第 3 层：仍缺 title/author 时，文件名结构化拆分兜底
    if out.title.as_deref().map_or(true, is_placeholder)
        || out.author.as_deref().map_or(true, is_placeholder)
    {
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名");
        let inferred = bookshelf_core::naming::infer_from_filename(file_name);
        if out.title.as_deref().map_or(true, is_placeholder) {
            out.title = inferred.title.or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
            });
        }
        if out.author.as_deref().map_or(true, is_placeholder) {
            out.author = inferred.author;
        }
        if out.source.is_empty() || out.confidence <= 0.0 {
            out.source = "文件名推断".into();
            out.confidence = out.confidence.max(30.0);
        }
    }

    out
}

/// 0.2.10：字段值是否为空占位（空串 / Unknown / 未知 / 佚名 / 无）。
/// 入参是 `Option<&str>` 的展开值；`None` 由调用方用 `map_or(true, is_placeholder)` 判空。
fn is_placeholder(s: &str) -> bool {
    let v = s.trim();
    v.is_empty()
        || matches!(
            v.to_ascii_lowercase().as_str(),
            "unknown" | "anonymous" | "n/a" | "none"
        )
        || matches!(v, "未知" | "佚名" | "无")
}

/// 行内编辑写回：入库成功后用既有 update_book_metadata 把书名/作者覆盖到库与回执。
fn apply_stage_edit(book: &mut ImportedBook, title: &str, author: &str) {
    let edited = !title.trim().is_empty() || !author.trim().is_empty();
    if book.key.is_empty() || !edited {
        return;
    }
    let patch = db::BookPatch {
        title: if title.trim().is_empty() {
            None
        } else {
            Some(title.trim().to_string())
        },
        author: if author.trim().is_empty() {
            None
        } else {
            Some(author.trim().to_string())
        },
        ..Default::default()
    };
    if let Ok(conn) = db::open_readwrite(&library_db()) {
        if let Err(e) = db::update_book_metadata(&conn, &book.key, &patch) {
            eprintln!("暂存行元数据写回失败 {}: {e}", book.key);
        } else {
            book.title = title.trim().to_string();
            book.author = author.trim().to_string();
        }
    }
}

/// 0.2.10：按行处置入库（前端分批调用）。
/// - skip：不动源文件、不写书库；
/// - copy：走完整入库管线，把源文件复制归档到默认主库（原文件保留）；
/// - move：走同一条管线，落盘后做全文 MD5 复核再删源（同卷 rename / 跨卷 copy+remove，
///   失败回滚、源文件保留），成功记一条操作日志。
///
/// copy/move 都复用现有 `import_paths`（→ `import_one_staged`），不在暂存区另写第二套
/// 管线。结果以源路径对齐返回，供前端逐行回填状态与进度。
#[tauri::command]
async fn import_staging_items(
    items: Vec<StageCommitItem>,
) -> Result<Vec<ImportBatchResult>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[derive(Default)]
        struct Group {
            copy: Vec<(PathBuf, String, String)>, // (源, 行内标题, 行内作者)
            move_: Vec<(PathBuf, String, String)>,
            paste: Vec<(PathBuf, String, String)>, // data_dir 内粘贴文本，守卫不允许走归档管线
        }
        let mut group = Group::default();
        let mut out: Vec<ImportBatchResult> = Vec::with_capacity(items.len());
        for it in &items {
            let _ = &it.id; // 前端行标识，消费掉避免 dead_code
            let path = PathBuf::from(&it.path);
            let row = (path.clone(), it.title.clone(), it.author.clone());
            match it.action.as_str() {
                "skip" => out.push(ImportBatchResult {
                    path: it.path.clone(),
                    status: "skipped".into(),
                    error: None,
                }),
                "move" | "move_trash" => {
                    if bookshelf_core::is_within(&platform::data_dir(), &path) {
                        group.paste.push(row); // 粘贴文本无「用户源文件」，按 copy 就地登记
                    } else {
                        group.move_.push(row);
                    }
                }
                _ => {
                    if bookshelf_core::is_within(&platform::data_dir(), &path) {
                        group.paste.push(row);
                    } else {
                        group.copy.push(row);
                    }
                }
            }
        }

        // 粘贴文本：落盘位置在应用数据目录，复用 import_text_inner 直接登记（copy 语义）。
        for (path, title, author) in &group.paste {
            let mut book = match import_text_inner(path) {
                Ok(b) => b,
                Err(e) => {
                    out.push(ImportBatchResult {
                        path: path.to_string_lossy().to_string(),
                        status: "failed".into(),
                        error: Some(e),
                    });
                    continue;
                }
            };
            if book.message.len() < 200 {
                book.message.push_str("；粘贴文本按复制入库");
            }
            apply_stage_edit(&mut book, title, author);
            out.push(ImportBatchResult {
                path: path.to_string_lossy().to_string(),
                status: if book.key.is_empty() {
                    "failed".into()
                } else {
                    "imported".into()
                },
                error: if book.key.is_empty() {
                    Some(book.message)
                } else {
                    None
                },
            });
        }

        // copy / move：复用完整归档管线。import_paths 返回顺序与输入 paths 一致，
        // 据此把行内编辑精确写回对应书，并按源路径对齐输出结果。
        let run = |rows: &[(PathBuf, String, String)],
                   action: &str,
                   out: &mut Vec<ImportBatchResult>| {
            if rows.is_empty() {
                return;
            }
            let paths: Vec<PathBuf> = rows.iter().map(|r| r.0.clone()).collect();
            let opts = ImportOptions {
                mode: action.to_string(),
                ..Default::default()
            };
            let results = import_paths(paths, opts);
            for ((src, title, author), mut book) in rows.iter().zip(results) {
                apply_stage_edit(&mut book, title, author);
                if action == "move" && !book.key.is_empty() && !book.message.contains("保留源文件")
                {
                    append_scan_log(serde_json::json!({
                        "at": chrono::Local::now().to_rfc3339(),
                        "kind": "import-stage-move",
                        "from": src.to_string_lossy(),
                        "key": book.key,
                        "message": book.message,
                    }));
                }
                let failed = book.key.is_empty();
                out.push(ImportBatchResult {
                    path: src.to_string_lossy().to_string(),
                    status: if failed {
                        "failed".into()
                    } else {
                        "imported".into()
                    },
                    error: if failed { Some(book.message) } else { None },
                });
            }
        };
        run(&group.copy, "copy", &mut out);
        run(&group.move_, "move", &mut out);
        Ok(out)
    })
    .await
    .map_err(|e| format!("入库线程失败: {e:#}"))?
}

/// `canonicalize()` 在 Windows 会给 `\\?\` 前缀，而扫描目录拿到的路径没有。
/// 两边写法不一样，书库就会把同一个文件当成两本，所以统一剥掉。
fn norm_path(p: &Path) -> PathBuf {
    // B-02：路径归一化的唯一实现在 core（`platform::norm_key`）。
    // 除了剥 `\\?\` 前缀，还统一分隔符、盘符大小写、结尾分隔符，
    // 否则同一个文件会被当成两本写进库。
    PathBuf::from(bookshelf_core::platform::norm_key_path(p))
}

fn import_file_inner(path: &Path) -> Result<ImportedBook, String> {
    let path = norm_path(
        &path
            .canonicalize()
            .map_err(|e| format!("路径打不开: {e:#}"))?,
    );
    if !path.is_file() {
        return Err("文件不存在".into());
    }
    // R8 A3：应用数据目录里的东西（封面缓存、解析缓存、库文件本身）不许当书导进来，
    // 否则会自我复制、也会让 reports/日志 这类内部文件出现在书架上。
    if bookshelf_core::is_within(&platform::data_dir(), &path) {
        return Err("不能导入应用数据目录里的文件".into());
    }
    ensure_library_schema();
    // S0：导入查重——同一份文件（full MD5 一致）已在库里的其他路径，直接跳过，不再入一条。
    // 只看 quick_hash 可能误伤（前 64KB 相同、后文不同），所以必须拿到全文哈希才算数。
    let quick = hash::quick_hash(&path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    if let Some((dup_title, dup_path)) = find_same_content(&path, &quick) {
        let name = if dup_title.trim().is_empty() {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名")
                .to_string()
        } else {
            dup_title
        };
        return Ok(ImportedBook {
            key: String::new(),
            title: name.clone(),
            author: String::new(),
            format: path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string(),
            readable: true,
            missing: Vec::new(),
            message: format!("书库里已有同一文件《{name}》（{dup_path}），已跳过"),
        });
    }
    if is_opf_book(&path) {
        return import_opf_inner(&path);
    }
    if is_epub_book(&path) {
        return import_epub_inner(&path);
    }
    if is_fb2_book(&path) {
        return import_fb2_inner(&path);
    }
    if is_cbz_book(&path) {
        return import_cbz_inner(&path);
    }
    if is_docx_book(&path) {
        return import_docx_inner(&path);
    }
    // R7 B7：MOBI / AZW3 自带正文，入库即抽章抽图
    if is_mobi_book(&path) {
        return import_mobi_inner(&path);
    }
    // R7 B6：PDF 只登记，页数 / 目录 / 封面等前端用 pdf.js 解开后再回填
    if is_pdf_book(&path) {
        return import_pdf_inner(&path);
    }
    import_text_inner(&path)
}

/// S0：在库里找与 `path` 内容完全相同的另一份文件（全文 MD5 一致）。
///
/// 只按 quick_hash（大小 + 前 64KB）会误判，所以桶内还要比全文哈希；
/// 同一路径属于「重新导入 / 覆盖更新」，不算重复。返回 `(书名, 路径)`。
fn find_same_content(path: &Path, quick: &str) -> Option<(String, String)> {
    let db_path = library_db();
    if !db_path.exists() {
        return None;
    }
    let conn = db::open_readonly(&db_path).ok()?;
    find_same_content_conn(&conn, path, quick)
}

/// quick_hash 不是唯一键。全文不同却共用这个 key 时，自动导入会覆盖内存路径，
/// 所以宁可拦下，也不能让两本书串成一本。
fn quick_hash_conflict(path: &Path, quick: &str) -> bool {
    let db_path = library_db();
    if !db_path.exists() {
        return false;
    }
    let Ok(conn) = db::open_readonly(&db_path) else {
        return false;
    };
    quick_hash_conflict_conn(&conn, path, quick)
}

fn quick_hash_conflict_conn(conn: &rusqlite::Connection, path: &Path, quick: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(
        "SELECT file_path FROM books
         WHERE quick_hash = ?1 AND COALESCE(status, 'active') <> 'trash'",
    ) else {
        return false;
    };
    let rows = match stmt.query_map([quick], |r| r.get::<_, String>(0)) {
        Ok(rows) => rows,
        Err(_) => return false,
    };
    let conflict = rows
        .flatten()
        .any(|p| norm_path(Path::new(&p)).as_path() != path);
    conflict
}

/// `find_same_content` 的连接版：扫描时复用已打开的写库连接。
fn find_same_content_conn(
    conn: &rusqlite::Connection,
    path: &Path,
    quick: &str,
) -> Option<(String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT COALESCE(file_path, ''), COALESCE(full_hash, ''), COALESCE(title, '')
               FROM books
              WHERE quick_hash = ?1 AND COALESCE(status, 'active') <> 'trash'",
        )
        .ok()?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([quick], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok()?
        .flatten()
        .collect();
    let others: Vec<(String, String, String)> = rows
        .into_iter()
        .filter(|(p, _, _)| norm_path(Path::new(p)).as_path() != path)
        .collect();
    if others.is_empty() {
        return None;
    }
    // 全文哈希算不出来（文件超大 / 读失败）就不拦，避免误伤
    let new_full = hash::full_md5(path).ok()?;
    for (p, full, title) in others {
        let other_full = if full.is_empty() {
            hash::full_md5(Path::new(&p)).ok()
        } else {
            Some(full)
        };
        if other_full.as_deref() == Some(new_full.as_str()) {
            return Some((title, p));
        }
    }
    None
}

fn fill_meta_blank(target: &mut Option<String>, value: Option<String>) {
    if target.as_deref().map(str::trim).unwrap_or("").is_empty() {
        *target = value.filter(|v| !v.trim().is_empty());
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    norm_path(a).to_string_lossy().to_lowercase() == norm_path(b).to_string_lossy().to_lowercase()
}

/// 源文件先复制到主库同卷暂存目录；`.part` 校验完整后才能改成书文件。
fn stage_import_source(source: &Path, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("建暂存目录失败: {e:#}"))?;
    let name = source
        .file_name()
        .ok_or_else(|| "源文件没有文件名".to_string())?;
    let staged = dir.join(name);
    let partial = dir.join("upload.part");
    std::fs::copy(source, &partial).map_err(|e| format!("复制到暂存目录失败: {e:#}"))?;
    let source_len = std::fs::metadata(source)
        .map_err(|e| format!("读源文件失败: {e:#}"))?
        .len();
    let staged_len = std::fs::metadata(&partial)
        .map_err(|e| format!("校验暂存文件失败: {e:#}"))?
        .len();
    if source_len != staged_len {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("暂存校验失败（{source_len} → {staged_len}）"));
    }
    std::fs::rename(&partial, &staged).map_err(|e| format!("暂存提交失败: {e:#}"))?;
    Ok(staged)
}

/// 原子落位且绝不覆盖：Windows 的 `MoveFileExW` 不带替换标志；Unix 用
/// hard_link 的 create-if-absent 语义补上同一保证，再移除暂存链接。
fn commit_staged_import(staged: &Path, target: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

        let from: Vec<u16> = staged.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        // 路径缓冲区以 NUL 结尾，调用期间保持存活；flags=0 禁止覆盖且只允许同卷移动。
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            Err(format!("原子提交失败: {e:#}"))
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::hard_link(staged, target).map_err(|e| format!("原子提交失败: {e:#}"))?;
        if let Err(e) = std::fs::remove_file(staged) {
            let rollback = std::fs::remove_file(target);
            return Err(match rollback {
                Ok(()) => format!("暂存链接清理失败，已回滚目标：{e:#}"),
                Err(re) => format!("暂存链接清理失败：{e:#}；目标回滚也失败：{re:#}"),
            });
        }
        Ok(())
    }
}

fn import_staging_batch() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{}-{seq}", db::new_batch_id(), std::process::id())
}

fn import_preview_item(
    source: &Path,
    staged: &Path,
    meta: &bookshelf_core::Metadata,
    quick: &str,
) -> PreviewItem {
    let language = meta.language.clone().unwrap_or_default();
    let author = meta.author_raw.clone().unwrap_or_default();
    PreviewItem {
        key: quick.into(),
        path: staged.to_string_lossy().to_string(),
        title: meta.title.clone().unwrap_or_default(),
        subtitle: meta.subtitle.clone().unwrap_or_default(),
        country: bookshelf_core::naming::infer_country(&author, &language),
        author,
        series: meta.series.clone().unwrap_or_default(),
        volume: meta.volume,
        year: meta
            .publish_date
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(4)
            .filter(|c| c.is_ascii_digit())
            .collect(),
        publisher: meta.publisher.clone().unwrap_or_default(),
        isbn: meta.isbn.clone().unwrap_or_default(),
        extension: source
            .extension()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
    }
}

enum ImportTarget {
    Ready(PathBuf),
    Skip(String),
}

fn import_target(
    source: &Path,
    staged: &Path,
    meta: &bookshelf_core::Metadata,
    quick: &str,
    root: &Path,
    options: &ImportOptions,
    used: &HashSet<String>,
) -> Result<ImportTarget, String> {
    let rules = NamingRules::default();
    let recognized = meta.confidence >= 60.0
        && !meta
            .title
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        && !meta
            .author_raw
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty();
    let item = import_preview_item(source, staged, meta, quick);
    let desired = if recognized {
        let rows = archive_preview_names(
            &options.template,
            std::slice::from_ref(&item),
            &rules,
            root,
            Path::new(""),
            "author",
            &HashSet::new(),
        );
        let row = rows.first().ok_or_else(|| "无法计算目标路径".to_string())?;
        if row.status == "blocked" || row.proposed_path.is_empty() {
            return Err(row.message.clone());
        }
        PathBuf::from(&row.proposed_path)
    } else {
        let dir = if options.unknown == "pending" {
            root.join("待整理")
        } else {
            root.to_path_buf()
        };
        let raw_name = source
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名".into());
        let name = bookshelf_core::naming::clean_segment(
            &raw_name,
            rules.max_title_len + 80,
            &rules.illegal_char_replacement,
        );
        dir.join(if name.is_empty() { raw_name } else { name })
    };
    if same_path(source, &desired) {
        return Ok(ImportTarget::Ready(desired));
    }
    let collision = desired.exists() || used.contains(&desired.to_string_lossy().to_lowercase());
    if collision && options.conflict == "skip" {
        return Ok(ImportTarget::Skip(format!(
            "目标已存在，已跳过：{}",
            desired.display()
        )));
    }
    if !collision {
        return Ok(ImportTarget::Ready(desired));
    }
    let parent = desired
        .parent()
        .ok_or_else(|| "目标没有父目录".to_string())?
        .to_path_buf();
    let mut reserved = disk_names([parent.clone()]);
    reserved.extend(used.iter().cloned());
    if recognized {
        let rows = archive_preview_names(
            &options.template,
            &[item],
            &rules,
            root,
            Path::new(""),
            "author",
            &reserved,
        );
        return rows
            .first()
            .filter(|r| r.status != "blocked" && !r.proposed_path.is_empty())
            .map(|r| ImportTarget::Ready(PathBuf::from(&r.proposed_path)))
            .ok_or_else(|| "同名冲突后仍无法生成目标名".into());
    }
    let name = desired
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| "目标没有文件名".to_string())?;
    Ok(ImportTarget::Ready(parent.join(
        bookshelf_core::naming::unique_name(&name, &parent, &reserved),
    )))
}

#[allow(clippy::too_many_arguments)]
fn import_one_staged(
    raw_source: &Path,
    index: usize,
    root: &Path,
    staging_root: &Path,
    options: &ImportOptions,
    used: &mut HashSet<String>,
) -> ImportedBook {
    let result = (|| -> Result<ImportedBook, String> {
        let source = norm_path(
            &raw_source
                .canonicalize()
                .map_err(|e| format!("路径打不开: {e:#}"))?,
        );
        if !source.is_file() {
            return Err("文件不存在".into());
        }
        if bookshelf_core::is_within(&platform::data_dir(), &source) {
            return Err("不能导入应用数据目录里的文件".into());
        }
        if is_opf_book(&source) {
            return Err("OPF 依赖同目录资源，请用「添加文件夹」导入完整目录".into());
        }
        let quick = hash::quick_hash(&source).map_err(|e| format!("算指纹失败: {e:#}"))?;
        if let Some((title, path)) = find_same_content(&source, &quick) {
            return Ok(import_failure(
                &source,
                format!("书库里已有同一文件《{title}》（{path}），已跳过"),
            ));
        }
        if quick_hash_conflict(&source, &quick) {
            return Ok(import_failure(
                &source,
                "与库中书籍的快速指纹相同、但全文未确认一致；为避免串书，已跳过自动导入",
            ));
        }
        let item_dir = staging_root.join(format!("{index:04}"));
        let staged = stage_import_source(&source, &item_dir)?;
        let mut meta = match parser::default_registry().parse(&staged) {
            Ok(manifest) => manifest.metadata,
            Err(_) => {
                let inferred = bookshelf_core::naming::infer_from_filename(
                    &source.file_name().unwrap_or_default().to_string_lossy(),
                );
                bookshelf_core::Metadata {
                    title: inferred.title,
                    author_raw: inferred.author,
                    volume: inferred.volume,
                    meta_source: Some("filename".into()),
                    confidence: 30.0,
                    ..Default::default()
                }
            }
        };
        let needs_copyright = meta.confidence < 60.0
            || meta
                .title
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            || meta
                .author_raw
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty();
        let copyright = if is_epub_book(&staged) && needs_copyright {
            bookshelf_core::copyright::scan_epub_copyright(&staged)
                .ok()
                .filter(|info| info.matched)
        } else {
            None
        };
        if let Some(info) = &copyright {
            if meta.meta_source.as_deref() == Some("filename") {
                if info.title.is_some() {
                    meta.title = info.title.clone();
                }
                if info.author.is_some() {
                    meta.author_raw = info.author.clone();
                }
            }
            fill_meta_blank(&mut meta.title, info.title.clone());
            fill_meta_blank(&mut meta.author_raw, info.author.clone());
            fill_meta_blank(&mut meta.isbn, info.isbn.clone());
            fill_meta_blank(&mut meta.publisher, info.publisher.clone());
            fill_meta_blank(&mut meta.publish_date, info.publish_date.clone());
            meta.meta_source = Some("copyright-page".into());
            meta.confidence = meta.confidence.max(85.0);
        }
        let target = match import_target(&source, &staged, &meta, &quick, root, options, used)? {
            ImportTarget::Ready(path) => path,
            ImportTarget::Skip(message) => {
                let _ = std::fs::remove_dir_all(&item_dir);
                return Ok(import_failure(&source, message));
            }
        };
        let target = bookshelf_core::ensure_within(root, &target)
            .map_err(|e| format!("目标越出主库: {e:#}"))?;
        if same_path(&source, &target) {
            let _ = std::fs::remove_dir_all(&item_dir);
            let mut book = import_file_inner(&source)?;
            if let Some(info) = &copyright {
                let conn =
                    db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
                db::apply_copyright_metadata_at(&conn, &book.key, &source.to_string_lossy(), info)
                    .map_err(|e| format!("版权页写回失败: {e:#}"))?;
            }
            book.message.push_str("；文件已在默认主库，未复制");
            return Ok(book);
        }
        if target.exists() {
            let _ = std::fs::remove_dir_all(&item_dir);
            return Err(format!("目标已存在，未覆盖：{}", target.display()));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("建作者目录失败: {e:#}"))?;
        }
        // 暂存与目标同卷；提交本身拒绝已存在目标，关闭 exists 检查后的竞态窗口。
        commit_staged_import(&staged, &target)?;
        let expected = std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
        let actual = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        if expected != actual {
            let rollback = std::fs::rename(&target, &staged);
            let _ = std::fs::remove_dir_all(&item_dir);
            return Err(match rollback {
                Ok(()) => "提交后大小不一致，已回滚".to_string(),
                Err(e) => format!("提交后大小不一致，且回滚失败：{}：{e:#}", target.display()),
            });
        }
        let mut book = match import_file_inner(&target) {
            Ok(book) if !book.key.is_empty() => book,
            Ok(book) => {
                let _ = std::fs::rename(&target, &staged);
                let _ = std::fs::remove_dir_all(&item_dir);
                return Ok(import_failure(&source, book.message));
            }
            Err(e) => {
                let rollback = std::fs::rename(&target, &staged);
                let _ = std::fs::remove_dir_all(&item_dir);
                return Err(match rollback {
                    Ok(()) => format!("入库失败，已回滚目标文件：{e}"),
                    Err(re) => format!(
                        "入库失败：{e}；目标回滚也失败：{}：{re:#}",
                        target.display()
                    ),
                });
            }
        };
        if let Some(info) = &copyright {
            match db::open_readwrite(&library_db())
                .map_err(|e| format!("库打不开: {e:#}"))
                .and_then(|conn| {
                    db::apply_copyright_metadata_at(
                        &conn,
                        &book.key,
                        &target.to_string_lossy(),
                        info,
                    )
                    .map_err(|e| format!("版权页写回失败: {e:#}"))
                }) {
                Ok(_) => {
                    book.title = meta.title.clone().unwrap_or(book.title);
                    book.author = meta.author_raw.clone().unwrap_or(book.author);
                }
                Err(e) => book.message.push_str(&format!("；{e}")),
            }
        }
        used.insert(target.to_string_lossy().to_lowercase());
        // 0.1.84：移动模式必须先确认全文一致再删源；跨盘时暂存与目标同卷，
        // 提交已完成，这里只做「源 vs 目标」的 full MD5 复核。
        // move + 回收站：删除进系统回收站，保留可恢复性。
        if matches!(options.mode.as_str(), "move" | "move_trash") {
            let verified = match (hash::full_md5(&source), hash::full_md5(&target)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
            if !verified {
                book.message.push_str("；全文校验未通过，已保留源文件");
            } else {
                let removed = if options.mode == "move_trash" {
                    recycle_to_system_trash(&source)
                } else {
                    std::fs::remove_file(&source).map_err(|e| format!("删除源文件失败: {e:#}"))
                };
                if let Err(e) = removed {
                    book.message
                        .push_str(&format!("；新文件已入库，但清理源文件失败，已保留：{e}"));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&item_dir);
        book.message = format!("已导入《{}》到 {}", book.title, target.display()) + &book.message;
        Ok(book)
    })();
    result.unwrap_or_else(|e| import_failure(raw_source, format!("导入失败：{e}")))
}

fn import_paths(paths: Vec<PathBuf>, options: ImportOptions) -> Vec<ImportedBook> {
    if !matches!(options.mode.as_str(), "copy" | "move" | "move_trash")
        || !matches!(options.unknown.as_str(), "pending" | "original")
        || !matches!(options.conflict.as_str(), "rename" | "skip")
    {
        return paths
            .iter()
            .map(|p| import_failure(p, "导入设置无效"))
            .collect();
    }
    let root = match options
        .root
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        Some(path) => accept_root(path, "默认主库"),
        None => default_import_root(),
    };
    let root = match root {
        Ok(root) => root,
        Err(e) => {
            return paths
                .iter()
                .map(|p| import_failure(p, format!("导入失败：{e}")))
                .collect()
        }
    };
    let staging_root = root.join(".bookshelf-import").join(import_staging_batch());
    if let Err(e) = std::fs::create_dir_all(&staging_root) {
        return paths
            .iter()
            .map(|p| import_failure(p, format!("建导入暂存目录失败：{e:#}")))
            .collect();
    }
    let mut used = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        out.push(import_one_staged(
            path,
            index,
            &root,
            &staging_root,
            &options,
            &mut used,
        ));
    }
    let _ = std::fs::remove_dir_all(&staging_root);
    out
}

/// EPUB 直接导入与目录扫描共用默认解析器；内嵌 OPF 优先，文件名只作回退。
fn import_epub_inner(path: &Path) -> Result<ImportedBook, String> {
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let manifest = parser::default_registry()
        .parse(path)
        .map_err(|e| format!("EPUB 元数据解析失败: {e:#}"))?;
    let chapters = manifest.chapters.len();
    let format = manifest.format.as_str().to_string();
    let mut info = manifest.metadata;
    // 0.2.10：OPF 缺作者/译者/出版社/ISBN 时，扫描正文前若干 XHTML 的版权页/CIP 补全，
    // 让导入入库就带上这些字段（不必等用户手动点「扫描版权页」）。
    let opf_incomplete = info.title.as_deref().map_or(true, is_placeholder)
        || info.author_raw.as_deref().map_or(true, is_placeholder)
        || info.isbn.is_none()
        || info.publisher.is_none();
    if format == "epub" && opf_incomplete {
        if let Ok(cp) = bookshelf_core::copyright::scan_epub_copyright(path) {
            if cp.matched {
                if info.title.as_deref().map_or(true, is_placeholder) {
                    info.title = cp.title;
                }
                if info.author_raw.as_deref().map_or(true, is_placeholder) {
                    info.author_raw = cp.author;
                }
                if info.translator.as_deref().map_or(true, is_placeholder) {
                    info.translator = cp.translator;
                }
                if info.publisher.as_deref().map_or(true, is_placeholder) {
                    info.publisher = cp.publisher;
                }
                if info.publish_date.as_deref().map_or(true, is_placeholder) {
                    info.publish_date = cp.publish_date;
                }
                if info.isbn.as_deref().map_or(true, is_placeholder) {
                    info.isbn = cp.isbn;
                }
                if info.meta_source.as_deref().map_or(true, is_placeholder) {
                    info.meta_source = Some("copyright-page".into());
                }
                info.confidence = info.confidence.max(78.0);
            }
        }
    }
    // 简介统一过营销过滤，避免「读客…出品 / 破解一切…」混入详情
    info.description = info
        .description
        .as_deref()
        .and_then(bookshelf_core::copyright::filter_marketing_description);
    let title = info.title.clone().unwrap_or_else(|| "未命名".into());
    let author = info.author_raw.clone().unwrap_or_default();
    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format,
        title: info.title,
        subtitle: info.subtitle,
        author_raw: info.author_raw,
        translator: info.translator,
        isbn: info.isbn,
        publisher: info.publisher,
        publish_date: info.publish_date,
        language: info.language,
        description: info.description,
        cover_path: None,
        page_count: info.page_count.or(Some(chapters as i64)),
        meta_source: info.meta_source,
        confidence: info.confidence,
    };
    store_import(&input, &key, path)?;
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": "epub",
        "bytes": input.file_size,
        "meta_source": input.meta_source,
    }));
    Ok(ImportedBook {
        key,
        title: title.clone(),
        author,
        format: "epub".into(),
        readable: chapters > 0,
        missing: Vec::new(),
        message: format!("已把《{title}》加进书库，{chapters} 个章节"),
    })
}

/// R7 B6：PDF 入库。优先读取内嵌 `/Info`，页数与封面仍可由前端 pdf.js 补全。
fn pdf_book_input(path: &Path, key: String) -> Result<db::BookInput, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let manifest = parser::default_registry()
        .parse(path)
        .map_err(|e| format!("PDF 元数据解析失败: {e:#}"))?;
    let info = manifest.metadata;
    Ok(db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key,
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: "pdf".to_string(),
        title: info.title,
        subtitle: info.subtitle,
        author_raw: info.author_raw,
        translator: None,
        isbn: info.isbn,
        publisher: info.publisher,
        publish_date: info.publish_date,
        language: info.language,
        description: info.description,
        cover_path: None,
        page_count: info.page_count,
        meta_source: info.meta_source,
        confidence: info.confidence,
    })
}

fn import_pdf_inner(path: &Path) -> Result<ImportedBook, String> {
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let input = pdf_book_input(path, key.clone())?;
    let title = input.title.clone().unwrap_or_else(|| "未命名".into());
    let author = input.author_raw.clone().unwrap_or_default();
    store_import(&input, &key, path)?;
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": "pdf",
        "bytes": input.file_size,
        "meta_source": input.meta_source,
    }));
    Ok(ImportedBook {
        key,
        title: title.clone(),
        author,
        format: "pdf".to_string(),
        readable: true,
        missing: Vec::new(),
        message: format!("已把《{title}》加进书库，固定版式按页显示"),
    })
}

/// 0.2.6：封面抽取失败计数（key -> 连续失败次数）。
/// 旧版用 HashSet「本次只试一次」，导致一次失败（文件被占用、磁盘忙）就再也不补；
/// 现在限次重试：小于 COVER_MAX_RETRY 的下一批还会再试，达到上限才停，不阻塞队列。
const COVER_MAX_RETRY: u8 = 3;
fn cover_tried() -> &'static Mutex<HashMap<String, u8>> {
    static C: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}
fn cover_mark_fail(key: &str) {
    let mut m = cover_tried().lock().unwrap_or_else(|e| e.into_inner());
    let n = m.entry(key.to_string()).or_insert(0);
    *n = n.saturating_add(1);
}
fn cover_should_skip(key: &str) -> bool {
    cover_tried()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .copied()
        .unwrap_or(0)
        >= COVER_MAX_RETRY
}

/// 封面生成闸门：同一时刻只解析一本。首屏几十个 /thumb /fit 请求会排队，
/// 避免几十个大 EPUB 被同时解压（内存和磁盘都扛不住），也让界面不被拖死。
fn cover_gen_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

#[derive(Serialize)]
struct CoverFill {
    filled: Vec<String>,
    remaining: i64,
    skipped: i64,
}

/// 从一本书里取封面原始字节（不落盘）。
fn cover_bytes_of(path: &Path, format: &str) -> Option<Vec<u8>> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let ms = format.to_ascii_lowercase();
    // 先按扩展名；`.fb2.zip` 这种压缩包的扩展名是 zip，按库里的 format 走
    let kind = if ext == "zip" && !ms.is_empty() {
        ms
    } else if !ext.is_empty() {
        ext
    } else {
        ms
    };
    match kind.as_str() {
        "epub" | "kepub" => {
            let mut book = EpubBook::open(path).ok()?;
            let c = book.read_cover().ok().flatten()?;
            Some(c.bytes)
        }
        "fb2" => {
            let key = hash::quick_hash(path).ok()?;
            let doc = bookshelf_core::fb2::render(path, "", &parse_cache_dir(&key)).ok()?;
            read_limited(&doc.cover?)
        }
        "docx" => {
            let key = hash::quick_hash(path).ok()?;
            let doc = parser::DocxParser
                .render(path, "", &parse_cache_dir(&key))
                .ok()?;
            read_limited(&doc.cover?)
        }
        "cbz" => bookshelf_core::comic::first_page(path).ok().flatten(),
        "mobi" | "azw3" | "azw" | "prc" | "pdb" | "kf8" => {
            let key = hash::quick_hash(path).ok()?;
            let doc = bookshelf_core::mobi::render(path, "", &parse_cache_dir(&key)).ok()?;
            read_limited(&doc.cover?)
        }
        // PDF 的首页要 pdf.js 画，留给前端打开时回填（set_pdf_cover）
        _ => None,
    }
}

/// R8 B1：以前是同步 fn，前端一轮 200 次循环调，每次都阻塞 IPC 线程（解码 512×768 封面）。
/// 现在丢到 blocking 线程池，前端可以并发发、不会再卡住界面。
#[tauri::command]
async fn fill_covers(limit: usize) -> Result<CoverFill, String> {
    tauri::async_runtime::spawn_blocking(move || fill_covers_blocking(limit, None))
        .await
        .map_err(|e| format!("补封面线程失败: {e:#}"))?
}

/// 0.2.6：封面后台队列。一次性把缺封面的书分批补完，每批小量（4 本）后台处理，
/// 每批完成 emit `covers-batch` 通知前端换图；同一时刻只允许一个队列在跑。
/// 与前端的 fillMissingCovers 200 轮紧凑轮询相比：不阻塞首屏、批间主动让出、失败限次重试。
static COVER_QUEUE_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
async fn cover_queue_start(
    app: tauri::AppHandle,
    priority: Option<Vec<String>>,
) -> Result<usize, String> {
    use std::sync::atomic::Ordering;
    use tauri::Emitter;
    if COVER_QUEUE_RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(0); // 已在跑，不重复起队列
    }
    // 1.5.3：视口内 / 用户刚请求的书优先补。priority 只在队首生效一次，
    // 之后仍按 added_at DESC 补全其余；失败限次规则不变。
    tauri::async_runtime::spawn(async move {
        let mut total = 0usize;
        let mut first = true;
        loop {
            let is_priority = first && priority.as_ref().map(|v| !v.is_empty()).unwrap_or(false);
            first = false;
            let keys = if is_priority { priority.clone() } else { None };
            let batch =
                tauri::async_runtime::spawn_blocking(move || fill_covers_blocking(4, keys)).await;
            let r = match batch {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    eprintln!("封面队列批次失败: {e}");
                    break;
                }
                Err(e) => {
                    eprintln!("封面队列线程失败: {e}");
                    break;
                }
            };
            if r.filled.is_empty() {
                // 优先级批次没补到（都已生成 / 达重试上限），继续走常规队列，
                // 不能在这里 break，否则视口优先请求会挡住其余书的补全。
                if is_priority {
                    continue;
                }
                break;
            }
            total += r.filled.len();
            let _ = app.emit("covers-batch", serde_json::json!({ "keys": r.filled }));
            // 每批都是一次 spawn_blocking().await，await 处已把控制权交回 executor，
            // 事件循环有机会处理 UI 与取消；不需要 tokio::yield_now（本壳未直接依赖 tokio）。
        }
        COVER_QUEUE_RUNNING.store(false, Ordering::SeqCst);
        let _ = app.emit("covers-batch-done", serde_json::json!({ "total": total }));
    });
    Ok(0)
}

/// 1.5.3：用户刚滚到 / 刚请求的书，立刻优先补封面（与后台队列并行，互不占用闸门）。
/// 复用 fill_one_cover 同一套生成逻辑与失败限次；返回这次真正补到的 key 列表。
#[tauri::command]
async fn cover_ensure(app: tauri::AppHandle, keys: Vec<String>) -> Result<Vec<String>, String> {
    use tauri::Emitter;
    let filled = tauri::async_runtime::spawn_blocking(move || {
        let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
        let covers = platform::data_dir().join("covers");
        std::fs::create_dir_all(&covers).map_err(|e| format!("建封面目录失败: {e:#}"))?;
        let mut filled = Vec::new();
        for key in &keys {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT file_path, format FROM books WHERE quick_hash = ?1
                     AND (cover_path IS NULL OR cover_path = '')",
                    [key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            if let Some((file, fmt)) = row {
                if fill_one_cover(&conn, &covers, key, &file, &fmt) {
                    filled.push(key.clone());
                }
            }
        }
        Ok::<Vec<String>, String>(filled)
    })
    .await
    .map_err(|e| format!("优先补封面失败: {e:#}"))??;
    if !filled.is_empty() {
        let _ = app.emit(
            "covers-batch",
            serde_json::json!({ "keys": filled.clone() }),
        );
    }
    Ok(filled)
}

/// 给一本书现抽并落盘封面大图。返回 true 表示这次真补到了（供队列统计/filled）。
/// 所有失败路径都 cover_mark_fail(key)，配合 COVER_MAX_RETRY=3 限次，不阻塞队列。
fn fill_one_cover(
    conn: &rusqlite::Connection,
    covers: &Path,
    key: &str,
    file: &str,
    fmt: &str,
) -> bool {
    if cover_should_skip(key) {
        return false;
    }
    let path = Path::new(file);
    if !path.is_file() {
        cover_mark_fail(key);
        return false;
    }
    let Some(raw) = cover_bytes_of(path, fmt) else {
        cover_mark_fail(key);
        return false;
    };
    let Ok(jpeg) = make_thumb(&raw, 512, 768) else {
        cover_mark_fail(key);
        return false;
    };
    // R8 A3：key 参与拼路径，先净化再落盘
    let out = covers.join(format!("{}.jpg", bookshelf_core::sanitize_key(key)));
    if std::fs::write(&out, &jpeg).is_err() {
        cover_mark_fail(key);
        return false;
    }
    // R8 B1：库写不进去时别留一个「有封面文件、库里没记录」的孤儿
    if let Err(e) = db::set_cover_path(conn, key, &out.display().to_string()) {
        let _ = std::fs::remove_file(&out);
        cover_mark_fail(key);
        eprintln!("补封面写库失败 {key}: {e}");
        return false;
    }
    // 0.1.74：cover_path 刚写进库，按旧封面生成的缩略图已过期。
    // 关键：这里**不要**再把 512×768 的 jpeg 塞进 thumbs() 内存 ——
    // /thumb 用的是 256×384，塞进去会让 thumb_for 永远内存命中、磁盘缓存永不生成。
    // 让 swapCoverImg 的 /thumb 请求自己走一遍，顺便按正确尺寸落盘。
    invalidate_thumb(key);
    true
}

fn fill_covers_blocking(limit: usize, priority: Option<Vec<String>>) -> Result<CoverFill, String> {
    let limit = limit.clamp(1, 32);
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut stmt = conn
        .prepare(
            // 不设 LIMIT：原来写死 4000，超过 4000 本之后靠后的书永远补不到封面。
            // 这里只取三列（约 160 字节/行），十万行也就十几 MB，且新书排在前面。
            "SELECT quick_hash, file_path, format FROM books
             WHERE cover_path IS NULL OR cover_path = ''
             ORDER BY added_at DESC",
        )
        .map_err(|e| format!("查封面失败: {e:#}"))?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| format!("读封面行失败: {e:#}"))?
        .filter_map(|r| r.ok())
        .collect();
    drop(stmt);

    let covers = platform::data_dir().join("covers");
    // R8 B1：建目录失败就别往下走了，后面每本都会写失败
    std::fs::create_dir_all(&covers).map_err(|e| format!("建封面目录失败: {e:#}"))?;

    // 1.5.3：视口优先——把 priority 里的 key 按给定顺序排到队首（同一本书只补一次），
    // 其余仍按 added_at DESC。priority 只影响本批顺序，不改变失败限次。
    let ordered = if let Some(prio) = priority {
        if !prio.is_empty() {
            let mut front: Vec<(String, String, String)> = Vec::new();
            for key in &prio {
                if let Some(row) = rows.iter().find(|(k, _, _)| k == key) {
                    front.push(row.clone());
                }
            }
            let front_keys: std::collections::HashSet<String> =
                front.iter().map(|r| r.0.clone()).collect();
            front.extend(rows.into_iter().filter(|(k, _, _)| !front_keys.contains(k)));
            front
        } else {
            rows
        }
    } else {
        rows
    };

    let mut filled = Vec::new();
    let mut skipped = 0i64;
    for (key, file, fmt) in &ordered {
        if filled.len() >= limit {
            break;
        }
        if cover_should_skip(key) {
            skipped += 1;
            continue;
        }
        // 0.2.10 批次1：单本书解析（如 MOBI 字符边界）panic 时只跳过这一本，
        // 不让整个封面队列线程展开崩溃。Err 归入 skipped，日志记录 key/文件路径。
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            fill_one_cover(&conn, &covers, key, file, fmt)
        }));
        match ok {
            Ok(true) => filled.push(key.clone()),
            Ok(false) => skipped += 1,
            Err(payload) => {
                skipped += 1;
                let msg = payload
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic".to_string());
                eprintln!("补封面 panic（已跳过）{key}（{}）: {msg}", file);
            }
        }
    }

    let mut left_stmt = conn
        .prepare("SELECT COUNT(*) FROM books WHERE cover_path IS NULL OR cover_path = ''")
        .map_err(|e| format!("统计剩余失败: {e:#}"))?;
    let remaining: i64 = left_stmt.query_row([], |r| r.get(0)).unwrap_or(0);
    Ok(CoverFill {
        filled,
        remaining,
        skipped,
    })
}

/// 0.2.4：把整本 PDF 的原始字节交给前端 pdf.js（`getDocument({ data })`）。
/// 这样不再依赖 `blob:` URL / 自定义协议 fetch，避免打包后协议地址取不到而回退成 HTML。
#[tauri::command]
fn read_book_bytes(key: String) -> Result<Vec<u8>, String> {
    bookshelf_core::checked_key(&key)?;
    let entry = entry_of(&key).ok_or_else(|| "找不到这本书".to_string())?;
    if !is_pdf_book(&entry.path) {
        return Err("只有 PDF 支持字节直读".into());
    }
    std::fs::read(&entry.path).map_err(|e| format!("读取 PDF 失败: {e}"))
}

/// 0.2.11：PDF 字节改走二进制 IPC —— `tauri::ipc::Response` 原样返回 `Vec<u8>`，
/// 前端 `invoke` 直接拿到 ArrayBuffer 喂 pdf.js，不再把几十 MB 拆成 JSON 数字数组
/// （旧 `read_book_bytes` 一本 50MB 的书要序列化上千万个数字，首屏卡好几秒）。
/// 读盘放到阻塞线程池，不占主线程；大文件把耗时记进启动日志便于排查。
#[tauri::command]
async fn read_book_bytes_binary(key: String) -> Result<tauri::ipc::Response, String> {
    bookshelf_core::checked_key(&key)?;
    let entry = entry_of(&key).ok_or_else(|| "找不到这本书".to_string())?;
    if !is_pdf_book(&entry.path) {
        return Err("只有 PDF 支持字节直读".into());
    }
    let path = entry.path.clone();
    let t0 = std::time::Instant::now();
    let data = tauri::async_runtime::spawn_blocking(move || std::fs::read(&path))
        .await
        .map_err(|e| format!("读取 PDF 任务失败: {e}"))?
        .map_err(|e| format!("读取 PDF 失败: {e}"))?;
    if data.len() >= 8 * 1024 * 1024 {
        startup_log(&format!(
            "pdf_bytes {} {:.1}MB {}ms",
            key,
            data.len() as f64 / 1048576.0,
            t0.elapsed().as_millis()
        ));
    }
    Ok(tauri::ipc::Response::new(data))
}

/// R7 B6：pdf.js 解出页数后回填，书库卡片、统计、进度条都靠它。
#[tauri::command]
fn save_pdf_pages(key: String, pages: i64) -> Result<(), String> {
    if pages <= 0 || pages > 100_000 {
        return Err("页数不合理".into());
    }
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    conn.execute(
        "UPDATE books SET page_count = ?1 WHERE quick_hash = ?2",
        rusqlite::params![pages, key],
    )
    .map_err(|e| format!("写页数失败: {e:#}"))?;
    Ok(())
}

/// R7 B6：拿 PDF 首页当封面。前端给 base64 的 JPEG/PNG，这里统一压成 jpg 落 covers/。
#[tauri::command]
fn set_pdf_cover(key: String, data: String) -> Result<(), String> {
    bookshelf_core::checked_key(&key)?;
    use base64::Engine as _;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|e| format!("封面解码失败: {e:#}"))?;
    let jpeg = make_thumb(&raw, 512, 768).map_err(|e| format!("封面转换失败: {e:#}"))?;
    let covers = platform::data_dir().join("covers");
    std::fs::create_dir_all(&covers).map_err(|e| format!("建封面目录失败: {e:#}"))?;
    let out = covers.join(format!("{}.jpg", bookshelf_core::sanitize_key(&key)));
    std::fs::write(&out, &jpeg).map_err(|e| format!("写封面失败: {e:#}"))?;
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    db::set_cover_path(&conn, &key, &out.display().to_string())
        .map_err(|e| format!("记录封面失败: {e:#}"))?;
    let mut cache = thumbs().lock().unwrap_or_else(|e| e.into_inner());
    cache.remove(&key);
    cache.insert(key.clone(), jpeg.clone());
    cache.insert(format!("fit:{key}"), jpeg);
    Ok(())
}

/// R7 B5：DOCX 入库。标题作者取 docProps，正文按标题切章，提示里说明重排。
fn import_docx_inner(path: &Path) -> Result<ImportedBook, String> {
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let cache = parse_cache_dir(&key);
    let doc = parser::DocxParser
        .render(path, "", &cache)
        .map_err(|e| format!("DOCX 解析失败: {e:#}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let title = if doc.title.trim().is_empty() {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_string()
    } else {
        doc.title.clone()
    };
    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: "docx".to_string(),
        title: Some(title.clone()),
        subtitle: None,
        author_raw: if doc.author.trim().is_empty() {
            None
        } else {
            Some(doc.author.clone())
        },
        translator: None,
        isbn: None,
        publisher: None,
        publish_date: None,
        language: None,
        description: None,
        cover_path: doc.cover.as_ref().map(|p| p.to_string_lossy().to_string()),
        page_count: Some(doc.chapters.len() as i64),
        meta_source: Some("file".to_string()),
        confidence: 0.85,
    };
    store_import(&input, &key, path)?;
    let mut message = format!("已把《{title}》加进书库，{} 章可读", doc.chapters.len());
    if doc.images > 0 {
        message.push_str(&format!("，{} 张图", doc.images));
    }
    message.push_str("；Word 分页按重排显示");
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": "docx",
        "chapters": doc.chapters.len(),
        "images": doc.images,
    }));
    Ok(ImportedBook {
        key,
        title,
        author: doc.author,
        format: "docx".to_string(),
        readable: true,
        missing: doc.warnings,
        message,
    })
}

/// R7 B5：FB2 / FB2.ZIP 入库。标题作者取自 description，封面顺手落一张。
fn import_fb2_inner(path: &Path) -> Result<ImportedBook, String> {
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let cache = parse_cache_dir(&key);
    let doc = bookshelf_core::fb2::render(path, "", &cache)
        .map_err(|e| format!("FB2 解析失败: {e:#}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let title = if doc.title.trim().is_empty() {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_string()
    } else {
        doc.title.clone()
    };
    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: "fb2".to_string(),
        title: Some(title.clone()),
        subtitle: None,
        author_raw: if doc.author.trim().is_empty() {
            None
        } else {
            Some(doc.author.clone())
        },
        translator: None,
        isbn: None,
        publisher: None,
        publish_date: None,
        language: None,
        description: if doc.description.is_empty() {
            None
        } else {
            Some(doc.description.clone())
        },
        cover_path: doc.cover.as_ref().map(|p| p.to_string_lossy().to_string()),
        page_count: Some(doc.chapters.len() as i64),
        meta_source: Some("file".to_string()),
        confidence: 0.9,
    };
    store_import(&input, &key, path)?;
    let mut message = format!("已把《{title}》加进书库，{} 章可读", doc.chapters.len());
    if doc.images > 0 {
        message.push_str(&format!("，{} 张图", doc.images));
    }
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": "fb2",
        "chapters": doc.chapters.len(),
        "images": doc.images,
    }));
    Ok(ImportedBook {
        key,
        title,
        author: doc.author,
        format: "fb2".to_string(),
        readable: true,
        missing: doc.warnings,
        message,
    })
}

/// R7 B7：MOBI / AZW3 入库。PalmDOC 解压出正文，图片落缓存，顺手取封面。
fn import_mobi_inner(path: &Path) -> Result<ImportedBook, String> {
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let cache = parse_cache_dir(&key);
    let doc = bookshelf_core::mobi::render(path, "", &cache)
        .map_err(|e| format!("MOBI 解析失败: {e:#}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let title = if doc.title.trim().is_empty() {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_string()
    } else {
        doc.title.clone()
    };
    let fmt = if doc.kf8 { "azw3" } else { "mobi" };
    let cover_path = doc.cover.as_ref().map(|p| p.to_string_lossy().to_string());
    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: fmt.to_string(),
        title: Some(title.clone()),
        subtitle: None,
        author_raw: if doc.author.trim().is_empty() {
            None
        } else {
            Some(doc.author.clone())
        },
        translator: None,
        isbn: None,
        publisher: None,
        publish_date: None,
        language: None,
        description: if doc.description.is_empty() {
            None
        } else {
            Some(doc.description.clone())
        },
        cover_path,
        page_count: Some(doc.chapters.len() as i64),
        meta_source: Some("file".to_string()),
        confidence: 0.85,
    };
    store_import(&input, &key, path)?;
    let mut message = format!("已把《{title}》加进书库，{} 章可读", doc.chapters.len());
    if doc.images > 0 {
        message.push_str(&format!("，{} 张图", doc.images));
    }
    message.push_str(if doc.kf8 {
        "；KF8 版式按重排显示"
    } else {
        "；MOBI 版式按重排显示"
    });
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": fmt,
        "chapters": doc.chapters.len(),
        "images": doc.images,
    }));
    Ok(ImportedBook {
        key,
        title,
        author: doc.author,
        format: fmt.to_string(),
        readable: true,
        missing: doc.warnings,
        message,
    })
}

/// R7 B5：CBZ 入库。页数就是图片数，第一页当封面。
fn import_cbz_inner(path: &Path) -> Result<ImportedBook, String> {
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let pages =
        bookshelf_core::comic::list_pages(path).map_err(|e| format!("CBZ 解析失败: {e:#}"))?;
    if pages.is_empty() {
        return Err("这个 CBZ 里没有图片页".into());
    }
    let cache = parse_cache_dir(&key);
    std::fs::create_dir_all(&cache).map_err(|e| format!("建缓存目录失败: {e:#}"))?;
    let mut cover_path = None;
    if let Ok(Some(bytes)) = bookshelf_core::comic::first_page(path) {
        let ext = pages[0]
            .rsplit('.')
            .next()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "jpg".into());
        let p = cache.join(format!("cover.{ext}"));
        if std::fs::write(&p, bytes).is_ok() {
            cover_path = Some(p.to_string_lossy().to_string());
        }
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("未命名")
        .to_string();
    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: "cbz".to_string(),
        title: Some(title.clone()),
        subtitle: None,
        author_raw: None,
        translator: None,
        isbn: None,
        publisher: None,
        publish_date: None,
        language: None,
        description: None,
        cover_path,
        page_count: Some(pages.len() as i64),
        meta_source: Some("file".to_string()),
        confidence: 0.9,
    };
    store_import(&input, &key, path)?;
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": "cbz",
        "pages": pages.len(),
    }));
    Ok(ImportedBook {
        key,
        title: title.clone(),
        author: String::new(),
        format: "cbz".to_string(),
        readable: true,
        missing: Vec::new(),
        message: format!("已把《{title}》加进书库，共 {} 页漫画", pages.len()),
    })
}

/// TXT / MD / HTML：拿文本渲染的标题与作者入库，章节数就是可读篇数。
fn import_text_inner(path: &Path) -> Result<ImportedBook, String> {
    if !is_text_book(path) {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("?")
            .to_ascii_lowercase();
        return Err(format!("暂不支持直接打开 .{ext}，先把文件放进书库扫描"));
    }
    let doc = bookshelf_core::textdoc::render(path, "").map_err(|e| format!("解析失败: {e:#}"))?;
    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let fmt = match ext.as_str() {
        "md" | "markdown" => "md",
        "html" | "htm" | "xhtml" => "html",
        _ => "txt",
    };
    let title = doc
        .title_hint
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名")
                .to_string()
        });
    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: fmt.to_string(),
        title: Some(title.clone()),
        subtitle: None,
        author_raw: doc.author_hint.clone(),
        translator: None,
        isbn: None,
        publisher: None,
        publish_date: None,
        language: None,
        description: None,
        cover_path: None,
        page_count: Some(doc.chapters.len() as i64),
        meta_source: Some("file".to_string()),
        confidence: 0.9,
    };
    store_import(&input, &key, path)?;

    let mut message = format!("已把《{title}》加进书库，{} 章可读", doc.chapters.len());
    if doc.truncated {
        message.push_str("（文件太大，只读了前 24MB）");
    }
    if !doc.encoding.to_ascii_lowercase().starts_with("utf-8") {
        message.push_str(&format!("，编码按 {} 识别的", doc.encoding));
    }
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-file",
        "path": path.to_string_lossy(),
        "format": fmt,
        "chapters": doc.chapters.len(),
        "truncated": doc.truncated,
    }));
    Ok(ImportedBook {
        key,
        title,
        author: doc.author_hint.unwrap_or_default(),
        format: fmt.to_string(),
        readable: !doc.chapters.is_empty(),
        missing: Vec::new(),
        message,
    })
}

/// OPF 不是独立书：解析 metadata / manifest / spine，按同一张 books 表入库。
/// 完整包直接可读；缺资源仍旧入库，只在提示里说清楚缺什么。
fn import_opf_inner(path: &Path) -> Result<ImportedBook, String> {
    if !is_opf_book(path) {
        return Err("不是 .opf 文件".into());
    }
    let pkg = bookshelf_core::opf::parse(path).map_err(|e| format!("OPF 解析失败: {e:#}"))?;
    let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let missing = pkg.missing(&base);
    let readable = pkg.readable(&base);

    let key = hash::quick_hash(path).map_err(|e| format!("算指纹失败: {e:#}"))?;
    let meta = std::fs::metadata(path).map_err(|e| format!("读文件信息失败: {e:#}"))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let title = pkg
        .title
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名包")
                .to_string()
        });

    let input = db::BookInput {
        file_path: path.to_string_lossy().to_string(),
        quick_hash: key.clone(),
        full_hash: None,
        file_size: meta.len() as i64,
        file_mtime: Some(mtime),
        format: "opf".to_string(),
        title: Some(title.clone()),
        subtitle: None,
        author_raw: pkg.creator.clone(),
        translator: None,
        isbn: None,
        publisher: pkg.publisher.clone(),
        publish_date: pkg.date.clone(),
        language: pkg.language.clone(),
        description: pkg.description.clone(),
        cover_path: None,
        page_count: Some(pkg.spine.len() as i64),
        meta_source: Some("opf".to_string()),
        confidence: 1.0,
    };
    store_import(&input, &key, path)?;

    let message = if readable {
        format!("已把《{title}》加进书库，{} 章可直接阅读", pkg.spine.len())
    } else if pkg.spine.is_empty() {
        format!("《{title}》已入库，但这个包没有 spine（没有阅读顺序），读不了正文")
    } else {
        let first = missing.first().cloned().unwrap_or_default();
        format!(
            "《{title}》已入库，但缺少 {} 个正文资源（如 {first}）：找到同目录的 EPUB 或补全解包文件后再读",
            missing.len()
        )
    };
    append_scan_log(serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(),
        "mode": "import-opf",
        "path": path.to_string_lossy(),
        "readable": readable,
        "missing": missing.len(),
        "spine": pkg.spine.len(),
    }));
    Ok(ImportedBook {
        key,
        title,
        author: pkg.creator.unwrap_or_default(),
        format: "opf".to_string(),
        readable,
        missing,
        message,
    })
}

/// 入库 + 塞进内存表 + 记一笔「最近打开」。
fn store_import(input: &db::BookInput, key: &str, path: &Path) -> Result<(), String> {
    let db_path = library_db();
    let mut conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    // 0.1.84：导入时立即算 full_md5 并落库，不等查重扫描时才补算。
    let mut owned = input.clone();
    if owned
        .full_hash
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        owned.full_hash = hash::full_md5(path).ok();
    }
    db::upsert_books(&mut conn, std::slice::from_ref(&owned))
        .map_err(|e| format!("写入失败: {e:#}"))?;
    books().lock().unwrap_or_else(|e| e.into_inner()).insert(
        key.to_string(),
        Entry {
            path: path.to_path_buf(),
        },
    );
    let _ = db::recent_touch(
        &conn,
        key,
        &path.to_string_lossy(),
        input.title.as_deref().unwrap_or(""),
        input.author_raw.as_deref().unwrap_or(""),
        &input.format,
    );
    Ok(())
}

/// 0.1.84：把源文件放进 Windows 系统回收站（可恢复）。
/// 只在「移动 + 回收站」模式使用；普通移动仍用 remove_file。
#[cfg(windows)]
fn recycle_to_system_trash(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.push(0);
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 {
        return Err(format!("移入系统回收站失败（代码 {rc}）"));
    }
    if op.fAnyOperationsAborted != 0 {
        return Err("移入系统回收站被取消".into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn recycle_to_system_trash(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| format!("删除源文件失败: {e:#}"))
}

/// 打开一本书时记一笔最近打开（标题 / 作者 / 格式按库里最新的来）。
fn record_recent(key: &str, path: &Path) {
    let db_path = library_db();
    let Ok(conn) = db::open_readwrite(&db_path) else {
        return;
    };
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT COALESCE(title,''), COALESCE(author_raw,''), COALESCE(format,'')
               FROM books WHERE quick_hash = ?1 LIMIT 1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let (title, author, fmt) = row.unwrap_or_else(|| {
        (
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string(),
            String::new(),
            path.extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase(),
        )
    });
    let _ = db::recent_touch(&conn, key, &path.to_string_lossy(), &title, &author, &fmt);
}

/// 最近打开列表（时间倒序）。
#[tauri::command]
fn recent_opens(limit: Option<usize>) -> Result<Vec<db::RecentOpen>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    db::recent_list(&conn, limit.unwrap_or(12).clamp(1, 60))
        .map_err(|e| format!("读最近打开失败: {e:#}"))
}

/// 清空最近打开。
#[tauri::command]
fn recent_clear() -> Result<usize, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(0);
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    db::recent_clear(&conn).map_err(|e| format!("清空失败: {e:#}"))
}

/// 启动命令行里带的文件：`--open=<文件>`，或者文件关联直接把路径当第一个参数。
fn open_from_args() -> Option<String> {
    std::env::args().skip(1).find_map(|a| {
        if let Some(p) = a.strip_prefix("--open=") {
            return Some(p.to_string());
        }
        if a.starts_with('-') || a.is_empty() {
            return None;
        }
        Path::new(&a).is_file().then_some(a)
    })
}

/// 启动参数 / 第二个实例带进来的书，等前端取走。
fn pending_open_slot() -> &'static Mutex<Option<ImportedBook>> {
    static SLOT: OnceLock<Mutex<Option<ImportedBook>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 前端启动时取一次：有就等着直接打开，取完清空。
#[tauri::command(async)]
fn pending_open() -> Option<ImportedBook> {
    pending_open_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// 冷启动带进来的文件导入失败（如不支持格式）时的错误，前端启动时取一次并提示。
fn pending_open_error_slot() -> &'static Mutex<Option<String>> {
    static SLOT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// 前端启动时取一次：有错误就提示，取完清空。
#[tauri::command(async)]
fn pending_open_error() -> Option<String> {
    pending_open_error_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// 扫目录（异步）：重活丢到阻塞线程池，窗口不卡。
#[tauri::command]
async fn scan_books(root: String) -> Result<Vec<BookCard>, String> {
    tauri::async_runtime::spawn_blocking(move || scan_books_blocking(root))
        .await
        .map_err(|e| format!("扫描线程失败: {e:#}"))?
}

/// 0.1.71：一次扫描多个目录（各盘各文件夹），全部入库后返回「全库」卡片。
///
/// 以前只能粘贴一个路径，书散在 D 盘和移动硬盘上就得来回改输入框、每次只看得见
/// 一个目录。现在从「浏览…」多选若干目录，逐个走同一条 `scan_books_at` 写库路径，
/// 最后按 `root = None` 读回整个库。单个目录失败不影响其它目录，失败项单独报。
#[tauri::command]
async fn scan_roots(roots: Vec<String>) -> Result<ScanRootsOut, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<ScanRootsOut, String> {
        if roots.is_empty() {
            return Err("没有选择目录".into());
        }
        let db_path = library_db();
        let mut out = ScanRootsOut {
            scanned: 0,
            errors: Vec::new(),
            books: Vec::new(),
        };
        for root in &roots {
            match scan_books_at(root.clone(), &db_path) {
                Ok(cards) => out.scanned += cards.len(),
                Err(e) => out.errors.push(format!("{root}：{e}")),
            }
        }
        // 0.1.74：扫过的目录登记进 library_roots，左栏「书库」分组才有内容。
        // 单独开可写连接，失败不影响扫描结果本身。
        if let Ok(wconn) = db::open_readwrite(&db_path) {
            let _ = bookshelf_core::roots::add_many(&wconn, &roots);
        }
        let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
        let rows =
            db::list_books_in_root(&conn, None, -1).map_err(|e| format!("读取书库失败: {e:#}"))?;
        out.books = cards_from_rows(rows, &load_tag_map(&db_path));
        Ok(out)
    })
    .await
    .map_err(|e| format!("扫描线程失败: {e:#}"))?
}

/// 0.1.71：选目录。给「扫描」旁边的「浏览…」用，支持一次多选（可以跨盘）。
///
/// 走 `tauri-plugin-dialog` 的阻塞版，但必须放在阻塞线程里调用——
/// 直接在主线程弹系统对话框会和事件循环互相等。
#[tauri::command]
async fn pick_folders(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folders())
            .await
            .map_err(|e| format!("打开目录选择器失败: {e:#}"))?;
    let list: Vec<String> = picked
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .map(|p| {
            let real = p.canonicalize().unwrap_or(p);
            bookshelf_core::platform::norm_key_path(&real)
        })
        .collect();
    if list.is_empty() {
        return Err("没有选择目录".into());
    }
    Ok(list)
}

// ---------------------------------------------------------------- 0.1.74 书库目录（library_roots）
//
// localStorage 仍是前端的同步工作副本；SQLite 这张表是持久权威副本。
// 所有写命令都返回**最新列表**，前端一次往返就能重绘左栏，不用再调一次 list。

#[tauri::command]
fn roots_list() -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

#[tauri::command]
fn roots_add(
    path: String,
    name: String,
) -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::add(&conn, &path, &name)
        .map_err(|e| format!("添加书库目录失败: {e:#}"))?;
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

#[tauri::command]
fn roots_add_many(paths: Vec<String>) -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::add_many(&conn, &paths)
        .map_err(|e| format!("批量添加书库目录失败: {e:#}"))?;
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

#[tauri::command]
fn roots_rename(
    path: String,
    name: String,
) -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::rename(&conn, &path, &name)
        .map_err(|e| format!("重命名书库目录失败: {e:#}"))?;
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

#[tauri::command]
fn roots_remove(path: String) -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::remove(&conn, &path).map_err(|e| format!("移除书库目录失败: {e:#}"))?;
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

/// 显式设置默认主库。只有首次引导 / 设置页确认时才创建目录，启动本身绝不隐式建目录。
#[tauri::command]
fn roots_set_default(path: String) -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let dir = bookshelf_core::checked_dir(path.trim(), "电子书主目录")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("主目录创建失败: {e:#}"))?;
    let dir = norm_path(&dir.canonicalize().unwrap_or(dir));
    register_root(&dir);
    let raw = dir.to_string_lossy().to_string();
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::add(&conn, &raw, "").map_err(|e| format!("登记主目录失败: {e:#}"))?;
    bookshelf_core::roots::set_default(&conn, &raw)
        .map_err(|e| format!("设置默认主库失败: {e:#}"))?;
    remember_root(&raw);
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

fn default_import_root() -> Result<PathBuf, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let path = bookshelf_core::roots::default_path(&conn)
        .map_err(|e| format!("读默认主库失败: {e:#}"))?
        .ok_or_else(|| "请先设置电子书主目录".to_string())?;
    accept_root(&path, "默认主库")
}

/// 0.1.77「＋新建书库」：在父目录下建一个独立文件夹，并登记为一个书库根。
/// 只是建空目录 + 登记，不含扫描 / 归档（归档向导属 0.1.78）。
#[tauri::command]
fn create_library_root(
    parent: String,
    name: String,
) -> Result<Vec<bookshelf_core::roots::LibraryRoot>, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("书库名不能为空".into());
    }
    if name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return Err("书库名不能包含路径分隔符".into());
    }
    let dir = Path::new(parent.trim()).join(name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建文件夹失败: {e:#}"))?;
    let real = dir.canonicalize().unwrap_or(dir);
    let normalized = bookshelf_core::platform::norm_key_path(&real);
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::roots::add(&conn, &normalized, name)
        .map_err(|e| format!("登记书库失败: {e:#}"))?;
    bookshelf_core::roots::list(&conn).map_err(|e| format!("读书库目录失败: {e:#}"))
}

/// 3A：书库根目录「更换并迁移」结果。
#[derive(Serialize)]
struct MigrateRootReport {
    backup: String,
    total: usize,
    moved: usize,
    skipped: usize,
    failed: usize,
    errors: Vec<String>,
    old_root: String,
    new_root: String,
}

/// 3A：把旧根下所有已入库的书搬到新根（同卷 rename / 跨卷 copy+校验+删源）。
/// 先自动备份数据库；逐本迁移，每本成功后立刻更新 file_path，磁盘与库保持一致；
/// 失败不丢源文件（move_file 原子）；只有全部成功才移除旧根，否则新旧根都保留。
#[tauri::command]
async fn migrate_library_root(
    old_root: String,
    new_root: String,
) -> Result<MigrateRootReport, String> {
    tauri::async_runtime::spawn_blocking(move || migrate_library_root_blocking(old_root, new_root))
        .await
        .map_err(|e| format!("换根迁移失败: {e:#}"))?
}

fn migrate_library_root_blocking(
    old_root: String,
    new_root: String,
) -> Result<MigrateRootReport, String> {
    let old_dir = norm_path(
        &PathBuf::from(old_root.trim())
            .canonicalize()
            .map_err(|e| format!("旧书库目录打不开: {e:#}"))?,
    );
    if !old_dir.is_dir() {
        return Err("旧书库目录不存在".into());
    }
    let new_dir_raw = PathBuf::from(new_root.trim());
    std::fs::create_dir_all(&new_dir_raw).map_err(|e| format!("新目录创建失败: {e:#}"))?;
    let new_dir = norm_path(
        &new_dir_raw
            .canonicalize()
            .map_err(|e| format!("新目录打不开: {e:#}"))?,
    );
    let old_key = bookshelf_core::platform::norm_key_path(&old_dir);
    let new_key = bookshelf_core::platform::norm_key_path(&new_dir);
    if old_key.eq_ignore_ascii_case(&new_key) {
        return Err("新旧目录是同一个目录，无需迁移".into());
    }

    // 1) 先备份数据库；失败直接中止，一个源文件都不动。
    let backup = match backup_create_blocking(Some("换根迁移前自动备份".into()), None) {
        Ok(m) => m.file,
        Err(e) => return Err(format!("迁移前备份失败，已中止：{e:#}")),
    };

    // 2) 取旧根下的所有 book 行（前缀边界匹配，与 roots::count_books 同口径）。
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let rows: Vec<(i64, String)> = {
        let mut st = conn
            .prepare(
                "SELECT id, file_path FROM books WHERE file_path IS NOT NULL
                 AND (file_path = ?1 OR substr(file_path, 1, length(?1) + 1) = ?1 || ?2)",
            )
            .map_err(|e| format!("查询书籍失败: {e:#}"))?;
        let mapped = st
            .query_map(rusqlite::params![old_key, "\\"], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(|e| format!("读书籍行失败: {e:#}"))?;
        let mut out = Vec::new();
        for v in mapped.flatten() {
            out.push(v);
        }
        out
    };
    let total = rows.len();

    // 3) 逐本迁移；每本成功后立刻更新 file_path，保证磁盘与库一致。
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut errors: Vec<String> = Vec::new();
    for (_id, fp) in rows {
        let old_path = PathBuf::from(&fp);
        let rel = match old_path.strip_prefix(&old_dir) {
            Ok(r) => r.to_path_buf(),
            Err(_) => PathBuf::from(
                fp.strip_prefix(&old_key)
                    .unwrap_or(fp.as_str())
                    .trim_start_matches('\\'),
            ),
        };
        let new_path = new_dir.join(&rel);
        let new_fp = bookshelf_core::platform::norm_key_path(&new_path);
        if new_path.exists() {
            skipped += 1;
            errors.push(format!("{}：目标已存在，已跳过", new_fp));
            continue;
        }
        match bookshelf_core::move_file(&old_path, &new_path) {
            Ok(()) => {
                if let Err(e) = db::update_file_path(&conn, &fp, &new_fp) {
                    // DB 更新失败：把文件搬回去，避免库与磁盘脱节
                    let _ = bookshelf_core::move_file(&new_path, &old_path);
                    failed += 1;
                    errors.push(format!("{}：更新库失败已回滚（{e:#}）", new_fp));
                    continue;
                }
                moved += 1;
            }
            Err(e) => {
                failed += 1;
                errors.push(format!("{}：{e:#}", fp));
            }
        }
    }

    // 4) 更新书库根：全部成功才移除旧根；否则新旧根都保留，保证都能扫到。
    if moved > 0 || skipped > 0 {
        let _ = bookshelf_core::roots::add(&conn, &new_key, "");
    }
    if failed == 0 && total > 0 {
        let _ = bookshelf_core::roots::remove(&conn, &old_key);
        let _ = bookshelf_core::roots::set_default(&conn, &new_key);
        register_root(&new_dir);
        remember_root(&new_key);
    }

    if let Ok(mut map) = books().lock() {
        map.clear();
    }

    Ok(MigrateRootReport {
        backup,
        total,
        moved,
        skipped,
        failed,
        errors,
        old_root: old_key,
        new_root: new_key,
    })
}

/// 0.1.77 左栏分面「重命名 / 合并」：全库同步，返回受影响书数。
#[tauri::command]
fn facet_rename(kind: String, old: String, new: String) -> Result<usize, String> {
    let mut conn = rw_conn()?;
    db::rename_facet(&mut conn, &kind, &old, &new).map_err(|e| format!("重命名失败: {e:#}"))
}

// ---------------------------------------------------------------- 0.2.1 分类 / 待读清单

#[derive(Serialize)]
struct CategoryCount {
    name: String,
    count: i64,
}

/// 左栏「分类」段：每个分类及其书数（含「未分类」）。
/// `root` 限定当前书库，与书库列表同一过滤口径，避免虚高计数。
#[tauri::command(async)]
fn category_list(root: Option<String>) -> Result<Vec<CategoryCount>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let rows = db::categories(&conn, root.as_deref()).map_err(|e| format!("读分类失败: {e:#}"))?;
    Ok(rows
        .into_iter()
        .map(|(name, count)| CategoryCount { name, count })
        .collect())
}

/// 把选中的书归入某个分类；分类名为空按「未分类」处理。
#[tauri::command]
fn set_category(keys: Vec<String>, category: String) -> Result<usize, String> {
    let mut conn = rw_conn()?;
    db::set_category(&mut conn, &keys, &category).map_err(|e| format!("设置分类失败: {e:#}"))
}

/// 分类重命名（新名字已存在即合并）。
#[tauri::command]
fn rename_category(old: String, new: String) -> Result<usize, String> {
    let mut conn = rw_conn()?;
    db::rename_category(&mut conn, &old, &new).map_err(|e| format!("重命名分类失败: {e:#}"))
}

/// 删除分类：该分类下的书自动回到「未分类」。
#[tauri::command]
fn delete_category(name: String) -> Result<usize, String> {
    let mut conn = rw_conn()?;
    db::delete_category(&mut conn, &name).map_err(|e| format!("删除分类失败: {e:#}"))
}

/// 加入 / 移出待读清单。
#[tauri::command]
fn batch_toread(keys: Vec<String>, value: bool) -> Result<usize, String> {
    let mut conn = rw_conn()?;
    db::set_toread(&mut conn, &keys, value).map_err(|e| format!("更新待读清单失败: {e:#}"))
}

/// 在系统文件管理器中定位这本书。
#[tauri::command]
fn reveal_in_folder(path: String) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("这本书没有可定位的文件路径".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        assoc::hidden_command("explorer")
            .raw_arg(format!("/select,\"{path}\""))
            .spawn()
            .map_err(|e| format!("打开文件夹失败: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("当前平台暂不支持定位文件".into())
    }
}

/// 0.1.77 批量编辑：对选中的书只改一个字段（白名单），返回受影响书数。
#[tauri::command]
fn batch_set_field(keys: Vec<String>, field: String, value: String) -> Result<usize, String> {
    let mut conn = rw_conn()?;
    db::set_field_for_keys(&mut conn, &keys, &field, &value)
        .map_err(|e| format!("批量编辑失败: {e:#}"))
}

/// 启动预热：只给首屏前 60 张卡片生成磁盘缩略图，命中就跳过。
/// 前端 fire-and-forget 调用，不阻塞书库首屏；二次启动这 60 次全是读小文件。
#[tauri::command]
async fn warm_thumbs(keys: Vec<String>) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut n = 0usize;
        for key in keys.iter().take(60) {
            if thumb_for(key).is_some() {
                // 预热只把**磁盘**缓存备好，不留内存副本：之后（尤其二次
                // 启动）的首屏 /thumb 会真的走磁盘命中；也让验收能用
                //「拔掉源书仍出图」证明是磁盘缓存生效，而非进程内 HashMap。
                if let Ok(mut m) = thumbs().lock() {
                    m.remove(key);
                    m.remove(&format!("fit:{key}"));
                }
                n += 1;
            }
        }
        n
    })
    .await
    .map_err(|e| format!("预热线程失败: {e:#}"))
}

/// 启动兜底：v9 迁移已从 `app_settings` 灌过一次（0.1.73 的镜像），这里再补
/// `last-root.txt`（0.1.72 之前的老用户只有这个文件）与 `--root=` 显式指定的目录。
/// `import_legacy` 只在表为空时生效，不会覆盖用户后来做的命名。
fn bootstrap_roots(root: &str) {
    let Ok(conn) = db::open_readwrite(&library_db()) else {
        return;
    };
    let mut paths: Vec<String> = Vec::new();
    if let Ok(s) = std::fs::read_to_string(platform::data_dir().join("last-root.txt")) {
        let s = s.trim().to_string();
        if !s.is_empty() && Path::new(&s).is_dir() {
            paths.push(s);
        }
    }
    if std::env::args().any(|a| a.starts_with("--root=")) && Path::new(root).is_dir() {
        paths.push(root.to_string());
    }
    let _ = bookshelf_core::roots::import_legacy(&conn, &paths);
}

/// 「扫描」= 入库扫描，和「重新扫描」共用同一条写库路径。
///
/// B-01：以前这里是另写的一遍内存扫描——只认 EPUB、最多 400 本、结果只放在内存里
/// 不进 `library.db`。后果是新用户第一次打开能看到书、关掉重开就是空库；
/// PDF/MOBI/TXT 这些格式第一次根本看不到，得自己找到「重新扫描」才出现。
/// 现在：走 `rescan_library_blocking`（同一套增量扫描 + 写库 + 缺失标记），
/// 再从库里按根目录读回卡片，前端拿到的就是「已经入库的那批书」。
fn scan_books_blocking(root: String) -> Result<Vec<BookCard>, String> {
    scan_books_at(root, &library_db())
}

/// 同上，但库路径由调用方给 —— 测试不去碰用户真实的数据目录。
fn scan_books_at(root: String, db_path: &std::path::Path) -> Result<Vec<BookCard>, String> {
    let root_path = accept_root(&root, "扫描目录")?;
    let root_key = bookshelf_core::platform::norm_key_path(&root_path);
    rescan_library_at(root_key.clone(), db_path)?;

    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = db::open_readonly(db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let rows = db::list_books_in_root(&conn, Some(&root_key), -1)
        .map_err(|e| format!("读取书库失败: {e:#}"))?;
    Ok(cards_from_rows(rows, &load_tag_map(db_path)))
}

/// 已登记优先；归档移动到书库根以外后，从库里按路径把书重新登记回来。
fn resolve_entry(key: &str) -> Option<Entry> {
    if let Some(ent) = books()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned()
    {
        return Some(ent);
    }
    let db_path = library_db();
    let conn = db::open_readonly(&db_path).ok()?;
    let mut stmt = conn
        .prepare("SELECT file_path FROM books WHERE quick_hash = ?1")
        .ok()?;
    let paths: Vec<String> = stmt
        .query_map([key], |r| r.get(0))
        .ok()?
        .flatten()
        .collect();
    let path = paths.into_iter().map(PathBuf::from).find(|p| p.is_file())?;
    let ent = Entry { path };
    books()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_string(), ent.clone());
    Some(ent)
}

/// 打开一本书，返回目录。`url` 直接给 iframe 用。
/// N-9：解析可能要读整个包，放阻塞线程池，避免卡住 IPC 线程。
#[tauri::command]
async fn open_book(key: String) -> Result<BookView, String> {
    tauri::async_runtime::spawn_blocking(move || open_book_impl(key))
        .await
        .map_err(|e| format!("任务执行失败: {e}"))?
}

fn open_book_impl(key: String) -> Result<BookView, String> {
    let entry = resolve_entry(&key).ok_or_else(|| format!("未登记的书: {key}"))?;
    // R7 B4-03：每开一次就记一笔最近打开
    record_recent(&key, &entry.path);
    // R7 B4-01：TXT / MD / HTML 走文本渲染，目录直接取渲染出来的章节，
    // 和 `book_body` 口径一致，位置恢复才对得上。
    if is_text_book(&entry.path) {
        let doc = render_text_document(&entry.path, &key)?;
        let chapters: Vec<ChapterItem> = doc
            .chapters
            .iter()
            .enumerate()
            .map(|(i, c)| ChapterItem {
                index: i,
                href: c.href.clone(),
                url: format!("{}/chapter/{key}/{}", base_url(), encode_path(&c.href)),
                shell: false,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title.clone()
                },
            })
            .collect();
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters,
            kind: "flow".into(),
        });
    }
    // R7 B5：DOCX 也是整本渲染，图片同样落缓存
    if is_docx_book(&entry.path) {
        let doc = parser::DocxParser
            .render(&entry.path, &res_prefix(&key), &parse_cache_dir(&key))
            .map_err(|e| format!("DOCX 解析失败: {e:#}"))?;
        let chapters: Vec<ChapterItem> = doc
            .chapters
            .iter()
            .enumerate()
            .map(|(i, c)| ChapterItem {
                index: i,
                href: c.href.clone(),
                url: format!("{}/chapter/{key}/{}", base_url(), encode_path(&c.href)),
                shell: false,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title.clone()
                },
            })
            .collect();
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters,
            kind: "flow".into(),
        });
    }
    // R7 B5：CBZ 是图片漫画，目录就是页，交给前端的漫画视图逐页取
    if is_cbz_book(&entry.path) {
        let pages = bookshelf_core::comic::list_pages(&entry.path)
            .map_err(|e| format!("CBZ 解析失败: {e:#}"))?;
        if pages.is_empty() {
            return Err("这个 CBZ 里没有图片页".into());
        }
        let prefix = res_prefix(&key);
        let chapters: Vec<ChapterItem> = pages
            .iter()
            .enumerate()
            .map(|(i, name)| ChapterItem {
                index: i,
                href: format!("page:{i}"),
                url: format!("{prefix}{}", encode_path(&format!("pages/{name}"))),
                shell: false,
                title: format!("第 {} 页", i + 1),
            })
            .collect();
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters,
            kind: "comic".into(),
        });
    }
    // R7 B7：MOBI / AZW3 也是「整本渲染 + 切章」
    if is_mobi_book(&entry.path) {
        let doc =
            bookshelf_core::mobi::render(&entry.path, &res_prefix(&key), &parse_cache_dir(&key))
                .map_err(|e| format!("MOBI 解析失败: {e:#}"))?;
        let chapters: Vec<ChapterItem> = doc
            .chapters
            .iter()
            .enumerate()
            .map(|(i, c)| ChapterItem {
                index: i,
                href: c.href.clone(),
                url: format!("{}/chapter/{key}/{}", base_url(), encode_path(&c.href)),
                shell: false,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title.clone()
                },
            })
            .collect();
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters,
            kind: "flow".into(),
        });
    }
    // R7 B5：FB2 单文件 XML，章节与图片都现成渲染
    if is_fb2_book(&entry.path) {
        let doc =
            bookshelf_core::fb2::render(&entry.path, &res_prefix(&key), &parse_cache_dir(&key))
                .map_err(|e| format!("FB2 解析失败: {e:#}"))?;
        let chapters: Vec<ChapterItem> = doc
            .chapters
            .iter()
            .enumerate()
            .map(|(i, c)| ChapterItem {
                index: i,
                href: c.href.clone(),
                url: format!("{}/chapter/{key}/{}", base_url(), encode_path(&c.href)),
                shell: false,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title.clone()
                },
            })
            .collect();
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters,
            kind: "flow".into(),
        });
    }
    // R7 B4-02：OPF 包描述直接按 spine 出目录，章节 url 仍走统一协议
    if is_opf_book(&entry.path) {
        let doc = bookshelf_core::opf::render(&entry.path, &res_prefix(&key))
            .map_err(|e| format!("OPF 解析失败: {e:#}"))?;
        let chapters: Vec<ChapterItem> = doc
            .chapters
            .iter()
            .enumerate()
            .map(|(i, c)| ChapterItem {
                index: i,
                href: c.href.clone(),
                url: format!("{}/chapter/{key}/{}", base_url(), encode_path(&c.href)),
                shell: false,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title.clone()
                },
            })
            .collect();
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters,
            kind: "flow".into(),
        });
    }
    // R7 B6：PDF 交给前端 pdf.js 渲染，Rust 只给字节地址。
    // 页数 / 目录 / 加密标记都由 pdf.js 解出来再回传，这里先给个空目录和上次位置。
    if is_pdf_book(&entry.path) {
        let position = positions()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned();
        return Ok(BookView {
            start: 0,
            position,
            chapters: Vec::new(),
            kind: "pdf".into(),
        });
    }
    let manifest = parser::default_registry()
        .parse(&entry.path)
        .map_err(|e| format!("解析失败: {e:#}"))?;

    let mut chapters: Vec<ChapterItem> = Vec::with_capacity(manifest.chapters.len());
    for (i, ch) in manifest.chapters.iter().enumerate() {
        let title = ch
            .title
            .clone()
            .unwrap_or_else(|| format!("第 {} 节", i + 1));
        chapters.push(ChapterItem {
            index: i,
            href: ch.href.clone(),
            url: format!("{}/chapter/{key}/{}", base_url(), encode_path(&ch.href)),
            shell: is_shell_page(&title, &ch.href),
            title,
        });
    }
    // 起始页 = 第一个不像壳页的章节；全书都是壳页才退回第一篇。
    let start = chapters.iter().position(|c| !c.shell).unwrap_or(0);
    let position = positions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    Ok(BookView {
        start,
        position,
        chapters,
        kind: "flow".into(),
    })
}

/// R5-01：一次取回整书正文（已改写资源引用），前端拼单篇文档 + content-visibility 虚拟滚动。
/// N-9：整本解析是重 IO，放阻塞线程池。
#[tauri::command]
async fn book_body(key: String) -> Result<FullBook, String> {
    tauri::async_runtime::spawn_blocking(move || book_body_impl(key))
        .await
        .map_err(|e| format!("任务执行失败: {e}"))?
}

fn book_body_impl(key: String) -> Result<FullBook, String> {
    let entry = resolve_entry(&key).ok_or_else(|| format!("未登记的书: {key}"))?;
    let ext = entry
        .path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // R7 B4-01：文本类格式直接给渲染好的章节 HTML
    if is_text_book(&entry.path) {
        let doc = render_text_document(&entry.path, &key)?;
        let chapters: Vec<FullChapter> = doc
            .chapters
            .into_iter()
            .enumerate()
            .map(|(i, c)| FullChapter {
                href: c.href,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title
                },
                html: c.html,
                shell: false,
                level: 1,
            })
            .collect();
        return Ok(FullBook {
            chapters,
            // 文本类的 truncated 是布尔（文件太大只读了一截），按 1 章计
            truncated: usize::from(doc.truncated),
        });
    }
    // R7 B5：DOCX 整本渲染（Word 分页按重排处理）
    if is_docx_book(&entry.path) {
        let doc = parser::DocxParser
            .render(&entry.path, &res_prefix(&key), &parse_cache_dir(&key))
            .map_err(|e| format!("DOCX 解析失败: {e:#}"))?;
        let chapters: Vec<FullChapter> = doc
            .chapters
            .into_iter()
            .enumerate()
            .map(|(i, c)| FullChapter {
                href: c.href,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title
                },
                html: c.html,
                shell: false,
                level: 1,
            })
            .collect();
        if chapters.is_empty() {
            return Err("这个 DOCX 里没有正文".into());
        }
        return Ok(FullBook {
            chapters,
            truncated: 0,
        });
    }
    // R7 B5：CBZ 逐页看图，不走重排正文
    if is_cbz_book(&entry.path) {
        return Err("这是图片漫画，请用漫画视图打开".into());
    }
    // R7 B6：PDF 固定版式，一律走 pdf.js 视图
    if is_pdf_book(&entry.path) {
        return Err("这是固定版式的 PDF，请用 PDF 视图打开".into());
    }
    // R7 B7：MOBI / AZW3 整本渲染
    if is_mobi_book(&entry.path) {
        let doc =
            bookshelf_core::mobi::render(&entry.path, &res_prefix(&key), &parse_cache_dir(&key))
                .map_err(|e| format!("MOBI 解析失败: {e:#}"))?;
        let chapters: Vec<FullChapter> = doc
            .chapters
            .into_iter()
            .enumerate()
            .map(|(i, c)| FullChapter {
                href: c.href,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title
                },
                html: c.html,
                shell: false,
                level: 1,
            })
            .collect();
        if chapters.is_empty() {
            return Err("这个 MOBI 里没有正文".into());
        }
        return Ok(FullBook {
            chapters,
            truncated: 0,
        });
    }
    // R7 B5：FB2 整本渲染
    if is_fb2_book(&entry.path) {
        let doc =
            bookshelf_core::fb2::render(&entry.path, &res_prefix(&key), &parse_cache_dir(&key))
                .map_err(|e| format!("FB2 解析失败: {e:#}"))?;
        let chapters: Vec<FullChapter> = doc
            .chapters
            .into_iter()
            .enumerate()
            .map(|(i, c)| FullChapter {
                href: c.href,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title
                },
                html: c.html,
                shell: false,
                level: 1,
            })
            .collect();
        if chapters.is_empty() {
            return Err("这个 FB2 里没有正文".into());
        }
        return Ok(FullBook {
            chapters,
            truncated: 0,
        });
    }
    // R7 B4-02：OPF 整包渲染；缺资源不报错，逐章标出来
    if is_opf_book(&entry.path) {
        let doc = bookshelf_core::opf::render(&entry.path, &res_prefix(&key))
            .map_err(|e| format!("OPF 解析失败: {e:#}"))?;
        let chapters: Vec<FullChapter> = doc
            .chapters
            .into_iter()
            .enumerate()
            .map(|(i, c)| FullChapter {
                href: c.href,
                title: if c.title.trim().is_empty() {
                    format!("第 {} 节", i + 1)
                } else {
                    c.title
                },
                html: c.html,
                shell: false,
                level: 1,
            })
            .collect();
        if chapters.is_empty() {
            return Err("这个 OPF 里没有 spine，读不到正文".into());
        }
        return Ok(FullBook {
            chapters,
            truncated: 0,
        });
    }
    if ext != "epub" {
        return Err(format!(
            "阅读器暂只支持 EPUB / OPF / TXT / MD / HTML，当前是 {ext}"
        ));
    }
    let manifest = parser::default_registry()
        .parse(&entry.path)
        .map_err(|e| format!("解析失败: {e:#}"))?;
    let mut book = EpubBook::open(&entry.path).map_err(|e| format!("打开 EPUB 失败: {e:#}"))?;
    let prefix = format!("{}/res/{}/", base_url(), key);

    // R5-04：目录层级按 href 对回书脊，没有目录条目的按第 1 层
    let toc_level: std::collections::HashMap<String, u8> = manifest
        .toc
        .iter()
        .map(|t| (t.href.split('#').next().unwrap_or("").to_string(), t.level))
        .collect();
    let level_of = |href: &str| -> u8 {
        toc_level
            .get(href)
            .or_else(|| toc_level.get(href.split('#').next().unwrap_or("")))
            .copied()
            .unwrap_or(1)
    };

    let max_chapters = 1500usize;
    let mut chapters = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut truncated = 0usize;
    for (i, ch) in manifest.chapters.iter().enumerate() {
        if !seen.insert(ch.href.clone()) {
            continue;
        }
        if chapters.len() >= max_chapters {
            truncated += 1;
            continue;
        }
        let title = ch
            .title
            .clone()
            .unwrap_or_else(|| format!("第 {} 节", i + 1));
        match book.read_chapter_for_render(&ch.href, &prefix) {
            Ok(r) => chapters.push(FullChapter {
                href: r.href,
                title: title.clone(),
                html: r.html,
                shell: is_shell_page(&title, &ch.href),
                level: level_of(&ch.href),
            }),
            Err(e) => chapters.push(FullChapter {
                // 坏章节不阻断整本，插入占位说明
                href: ch.href.clone(),
                title: title.clone(),
                html: format!(
                    "<p class=\"broken\">本章读取失败：{}</p>",
                    e.to_string().replace('<', "&lt;")
                ),
                shell: false,
                level: level_of(&ch.href),
            }),
        }
    }
    Ok(FullBook {
        chapters,
        truncated,
    })
}

/// 记录阅读位置。前端在滚动时防抖调用，浏览器关闭前还会再补一次。
/// R5-05：位置和进度一起落到 `reading_state`，`index` 是当前章下标（0 起），
/// `total` 是总章数，用 `(index + ratio) / total` 算整本进度；`seconds` 是本次新增阅读秒数。
/// 0.2.11：多带 `cfi`（章内文字点）与 `quote`（那句话），存进同一个 `locator_json`；
/// 非法 CFI 在这里就被丢掉，`href + ratio` 始终保留作降级。
// 参数由前端 invoke 的 payload 平铺决定（拆 struct 会改 IPC 协议），与 add_bookmark 同样放行
#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn save_position(
    app: tauri::AppHandle,
    key: String,
    href: String,
    ratio: f64,
    index: Option<usize>,
    total: Option<usize>,
    seconds: Option<i64>,
    cfi: Option<String>,
    quote: Option<String>,
) -> Result<(), String> {
    let ratio = ratio.clamp(0.0, 1.0);
    let now = chrono::Local::now().timestamp();
    let position = sanitized_position(Position {
        href: href.clone(),
        ratio,
        updated: now,
        cfi,
        quote: quote.map(|q| q.chars().take(64).collect()),
    });

    let pct = match (index, total) {
        (Some(i), Some(t)) if t > 0 => (i as f64 + ratio) / t as f64,
        _ => 0.0,
    };
    let loc = serde_json::to_string(&position).unwrap_or_default();
    let db_path = library_db();
    // 0.2.10 批次2：先写库成功、再更新内存 map —— 库写失败时内存不倒退，
    // 避免"库还在旧进度、内存已被污染"的强杀后进度回退。
    if db_path.exists() {
        // B-15：以前是 `if let Ok(...)`，打不开库就静默丢进度；现在把错误抛回前端，
        // 由前端提示 / 记日志，至少不再无声无息。
        let mut conn = db::open_readwrite(&db_path)
            .map_err(|e| format!("打开书库失败，进度没能保存: {e:#}"))?;
        bookshelf_core::reading::save(&mut conn, &key, &loc, pct, seconds.unwrap_or(0))
            .map_err(|e| format!("写进度失败: {e:#}"))?;
    }
    // 库写成功后才落到运行期缓存
    positions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone(), position.clone());
    // 0.1.72 补全：独立阅读窗口写完进度就广播，书库那边的卡片进度条
    // 不用等刷新/重启就能跟着走（前端 listen("reader-progress")）。
    {
        use tauri::Emitter;
        let _ = app.emit(
            "reader-progress",
            serde_json::json!({ "key": key, "percent": pct, "last_read": now }),
        );
    }
    Ok(())
}

/// R7 B3-02：统计总览。`goal_minutes` 由前端传（今日目标分钟），后端算出环与里程碑。
#[tauri::command]
fn stats_overview(
    root: Option<String>,
    goal_minutes: Option<i64>,
) -> Result<bookshelf_core::stats::StatsOverview, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("书库还没建好".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::stats::overview(
        &conn,
        root.as_deref(),
        bookshelf_core::stats::local_today(),
        goal_minutes.unwrap_or(30),
    )
    .map_err(|e| format!("统计查询失败: {e:#}"))
}

/// R7 B3-01：落一段阅读场次。前端按「活跃秒数」自己计时，这里只管拆分与写库。
/// `auto` 为 true 表示这段基本是自动翻页（期间没有人工操作），统计时可单独排除。
#[tauri::command]
fn log_reading_session(
    key: String,
    start: i64,
    end: i64,
    seconds: i64,
    pages: Option<i64>,
    auto: Option<bool>,
) -> Result<usize, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(0);
    }
    let mut conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::sessions::add(
        &mut conn,
        &key,
        start,
        end,
        seconds,
        pages.unwrap_or(0),
        auto.unwrap_or(false),
    )
    .map_err(|e| format!("写阅读场次失败: {e:#}"))
}

/// R5-06：加书签。`chapter` 是章标题，`text` 是加的时候看到的那句话。
// 参数由前端 invoke 的 payload 决定（8 个），拆成 struct 会改 IPC 协议，这里保持平铺。
#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn add_bookmark(
    key: String,
    href: String,
    ratio: f64,
    chapter: Option<String>,
    text: Option<String>,
    note: Option<String>,
    color: Option<String>,
    kind: Option<String>,
    cfi: Option<String>,
) -> Result<Option<i64>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("书库还没建好".into());
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::bookmarks::add(
        &conn,
        &key,
        &href,
        ratio,
        chapter.as_deref().unwrap_or(""),
        text.as_deref(),
        note.as_deref(),
        color.as_deref().unwrap_or("#ffe08a"),
        kind.as_deref().unwrap_or("bookmark"),
        checked_cfi(cfi).as_deref(),
    )
    .map_err(|e| format!("写书签失败: {e:#}"))
}

/// R5-06：一本书的全部书签。
#[tauri::command]
fn list_bookmarks(key: String) -> Result<Vec<bookshelf_core::bookmarks::Bookmark>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::bookmarks::list(&conn, &key).map_err(|e| format!("读书签失败: {e:#}"))
}

/// R5-06：删书签（同一本书的重复记录一起删）。
#[tauri::command]
fn delete_bookmark(key: String, id: i64) -> Result<usize, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(0);
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::bookmarks::delete(&conn, &key, id).map_err(|e| format!("删书签失败: {e:#}"))
}

/// R5-06：每本书的书签数，书架卡片角标用。
#[tauri::command]
fn bookmark_counts() -> Vec<(String, i64)> {
    let db_path = library_db();
    if !db_path.exists() {
        return Vec::new();
    }
    match db::open_readonly(&db_path) {
        Ok(conn) => bookshelf_core::bookmarks::counts(&conn).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// R5-07：写 / 改备注。同一本书的重复记录一起改。
#[tauri::command]
fn update_bookmark_note(key: String, id: i64, note: String) -> Result<bool, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(false);
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::bookmarks::update_note(&conn, &key, id, &note)
        .map_err(|e| format!("写备注失败: {e:#}"))
}

/// R5-07：把书签与摘录导出成 Markdown，返回文件路径。
#[tauri::command]
fn export_notes(key: String) -> Result<String, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("书库还没建好".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let title: String = conn
        .query_row(
            "SELECT COALESCE(title, '') FROM books WHERE quick_hash = ?1 LIMIT 1",
            [&key],
            |r| r.get(0),
        )
        .unwrap_or_default();
    let title = if title.trim().is_empty() {
        "未命名".to_string()
    } else {
        title
    };
    let md = bookshelf_core::bookmarks::export_markdown(&conn, &key, &title)
        .map_err(|e| format!("导出失败: {e:#}"))?;

    let dir = platform::data_dir().join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建目录失败: {e:#}"))?;
    let safe: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(80)
        .collect();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let path = dir.join(format!("{}-笔记-{}.md", safe, stamp));
    std::fs::write(&path, md).map_err(|e| format!("写文件失败: {e:#}"))?;
    Ok(path.display().to_string())
}

/// R7 B3-03：跨书聚合的笔记与高亮（只读）。
#[tauri::command]
fn notes_overview(
    root: Option<String>,
    kind: Option<String>,
    only_note: Option<bool>,
    query: Option<String>,
    keys: Option<Vec<String>>,
) -> Result<bookshelf_core::notes::NotesOverview, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("书库还没建好".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let filter = bookshelf_core::notes::Filter {
        root,
        kind,
        only_note: only_note.unwrap_or(false),
        query: query.unwrap_or_default(),
        keys: keys.unwrap_or_default(),
    };
    bookshelf_core::notes::overview(&conn, &filter).map_err(|e| format!("读笔记失败: {e:#}"))
}

fn write_note_export(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    let tmp = path.with_extension(format!(
        "{}.tmp-{}-{}",
        ext,
        std::process::id(),
        chrono::Local::now()
            .timestamp_nanos_opt()
            .unwrap_or_default()
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("写临时文件失败: {e:#}"))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("提交导出文件失败: {e:#}"));
    }
    Ok(())
}

/// R7 B3-03：把当前筛选或选中书籍的笔记导出成 MD / DOCX / JSON，返回文件路径。
#[tauri::command]
fn export_notes_all(
    root: Option<String>,
    format: Option<String>,
    kind: Option<String>,
    only_note: Option<bool>,
    query: Option<String>,
    keys: Option<Vec<String>>,
) -> Result<String, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("书库还没建好".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let filter = bookshelf_core::notes::Filter {
        root,
        kind,
        only_note: only_note.unwrap_or(false),
        query: query.unwrap_or_default(),
        keys: keys.unwrap_or_default(),
    };
    let (bytes, ext) = match format.as_deref().unwrap_or("md") {
        "md" => (
            bookshelf_core::notes::export_markdown(&conn, &filter)
                .map_err(|e| format!("导出失败: {e:#}"))?
                .into_bytes(),
            "md",
        ),
        "json" => (
            bookshelf_core::notes::export_json(&conn, &filter)
                .map_err(|e| format!("导出失败: {e:#}"))?
                .into_bytes(),
            "json",
        ),
        "txt" => (
            bookshelf_core::notes::export_txt(&conn, &filter)
                .map_err(|e| format!("导出失败: {e:#}"))?
                .into_bytes(),
            "txt",
        ),
        "csv" => (
            bookshelf_core::notes::export_csv(&conn, &filter)
                .map_err(|e| format!("导出失败: {e:#}"))?,
            "csv",
        ),
        "docx" | "office" => (
            bookshelf_core::notes::export_docx(&conn, &filter)
                .map_err(|e| format!("导出失败: {e:#}"))?,
            "docx",
        ),
        other => return Err(format!("不支持的笔记导出格式：{other}")),
    };

    let dir = platform::data_dir().join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("建目录失败: {e:#}"))?;
    let now = chrono::Local::now();
    let stamp = format!(
        "{}-{:03}",
        now.format("%Y%m%d-%H%M%S"),
        now.timestamp_subsec_millis()
    );
    let path = dir.join(format!("书格-笔记-{stamp}.{ext}"));
    write_note_export(&path, &bytes)?;
    Ok(path.display().to_string())
}

/// R7 B3-04：取一本书的独立阅读设置（没设过返回 null）。
#[tauri::command]
fn book_prefs_get(key: String) -> Result<Option<String>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(None);
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::prefs::get(&conn, &key).map_err(|e| format!("读设置失败: {e:#}"))
}

/// R7 B3-04：写一本书的独立阅读设置。
#[tauri::command]
fn book_prefs_set(key: String, prefs: String) -> Result<usize, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("书库还没建好".into());
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::prefs::set(&conn, &key, &prefs).map_err(|e| format!("写设置失败: {e:#}"))
}

/// R7 B3-04：删掉一本书的独立设置，恢复全局。
#[tauri::command]
fn book_prefs_clear(key: String) -> Result<usize, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(0);
    }
    let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::prefs::clear(&conn, &key).map_err(|e| format!("清设置失败: {e:#}"))
}

/// 只靠标题和文件名认「壳页」，判不准就当成正文，宁可少跳也不越过正文。
fn is_shell_page(title: &str, href: &str) -> bool {
    let t = title.trim();
    let lower = t.to_ascii_lowercase();
    let h = href.to_ascii_lowercase();
    lower.starts_with("封面")
        || lower == "cover"
        || lower.starts_with("版权")
        || lower.starts_with("书名")
        || t.contains("内容简介")
        || t.contains("作者简介")
        || t.contains("总目录")
        || t == "目录"
        || (t.ends_with('卷') && t.chars().count() <= 6)
        || h.contains("cover")
        || h.contains("titlepage")
        || h.contains("copyright")
        || h.contains("contents")
}

/// 前端格式筛选 / 阅读器分派使用的格式清单。
#[derive(Serialize)]
struct FormatSpecDto {
    id: &'static str,
    label: &'static str,
    extensions: Vec<&'static str>,
    reader: bookshelf_core::ReaderKind,
    scanner: bool,
    needs_convert: bool,
}

/// B0-02：14 种格式注册表。前端不再写死格式列表。
#[tauri::command(async)]
fn format_specs() -> Vec<FormatSpecDto> {
    book_format::all()
        .iter()
        .map(|s| FormatSpecDto {
            id: s.format.as_str(),
            label: s.label,
            extensions: s.ext.to_vec(),
            reader: s.reader,
            scanner: s.scanner,
            needs_convert: s.needs_convert,
        })
        .collect()
}

/// 调试用：确认协议栈和文件系统是通的，顺便把启动目录和协议 base 交给前端。
#[tauri::command(async)]
fn app_info(root: tauri::State<'_, String>) -> serde_json::Value {
    let paths = RESOLVED_PATHS.get();
    let data_dir = paths
        .map(|p| p.data_dir.clone())
        .unwrap_or_else(|| platform::data_dir().display().to_string());
    let library_db = paths
        .map(|p| p.library_db.clone())
        .unwrap_or_else(|| crate::library_db().display().to_string());
    let is_first_run = paths.map(|p| p.is_first_run).unwrap_or(false);
    let needs_migration_check = paths.map(|p| p.needs_migration_check).unwrap_or(false);
    serde_json::json!({
        "name": "书格",
        "stage": "0.2.1 全部图书页重构与分页",
        "base": base_url(),
        "root": root.inner().clone(),
        // 启动时可用 --search 预填搜索框、--sort 指定排序（也方便自动化核对）
        "search": std::env::args()
            .find_map(|a| a.strip_prefix("--search=").map(|s| s.to_string()))
            .unwrap_or_default(),
        "sort": std::env::args()
            .find_map(|a| a.strip_prefix("--sort=").map(|s| s.to_string()))
            .unwrap_or_default(),
        // 启动时自动打开第一本书的详情（自动化核对用）
        "detail": std::env::args().any(|a| a == "--detail"),
        // 启动时进入批量模式并预选前 N 本（自动化核对用）
        "selmode": std::env::args().any(|a| a == "--selmode" || a.starts_with("--select=")),
        "select": std::env::args()
            .find_map(|a| a.strip_prefix("--select=").map(|s| s.parse::<usize>().unwrap_or(0)))
            .unwrap_or(0),
        "books": books().lock().unwrap_or_else(|e| e.into_inner()).len(),
        "thumbs": thumbs().lock().unwrap_or_else(|e| e.into_inner()).len(),
        // 0.1.83：安装目录遗留 Library 只提示，不自动搬移 / 删除
        "legacy_library": legacy_install_library(),
        "data_dir": data_dir,
        "library_db": library_db,
        "is_first_run": is_first_run,
        "needs_migration_check": needs_migration_check,
        "default_library": default_library_path().map(|p| p.display().to_string()),
    })
}

// ---------------------------------------------------------------- 内部工具

/// 自定义协议在不同平台上的写法不一样：Windows 上会被 WebView2 改写成
/// `http://<scheme>.localhost`，Linux/macOS 则保持原样。前端必须用这里给出的
/// base 拼 URL，否则 Windows 上的请求根本到不了 Rust。
fn base_url() -> &'static str {
    if cfg!(windows) {
        "http://bookshelf.localhost"
    } else {
        "bookshelf://localhost"
    }
}

fn entry_of(key: &str) -> Option<Entry> {
    books()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)
        .cloned()
}

// ------------------------------------------------------------ R8 A3 路径围栏

/// 授权根：用户显式指定过的书库目录（已规范化）。
///
/// 只在进程内维护，重启后由用户重新选目录时补回——不做持久化，避免「上次授权的
/// 目录在你不知情时继续有效」这种更糟的情况。
fn authorized_roots() -> &'static std::sync::Mutex<Vec<PathBuf>> {
    static R: std::sync::OnceLock<std::sync::Mutex<Vec<PathBuf>>> = std::sync::OnceLock::new();
    R.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn register_root(dir: &Path) {
    let canon = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut roots = authorized_roots().lock().unwrap_or_else(|e| e.into_inner());
    if !roots.iter().any(|r| r == &canon) {
        roots.push(canon);
    }
}

/// 用户传进来的目录参数：绝对路径、无 `..`，然后登记成授权根。
fn accept_root(input: &str, what: &str) -> Result<PathBuf, String> {
    let dir = bookshelf_core::checked_dir(input, what)?;
    if !dir.is_dir() {
        return Err(format!("{what}不存在或不是目录：{}", dir.display()));
    }
    // B-02：拿到磁盘上的真实写法（大小写、短名、链接都按实际来）。
    // 用户把小写盘符或正斜杠的路径粘进来时，扫描结果才不会和库里已有的行对不上。
    let dir = norm_path(&dir.canonicalize().unwrap_or(dir));
    register_root(&dir);
    Ok(dir)
}

/// 目标路径必须落在某个授权根（或应用数据目录）里。
///
/// 用在「路径由用户输入参与构造」的写操作上：归档目标、按模板生成的新文件名。
fn fence_target(target: &Path) -> Result<PathBuf, String> {
    let mut bases: Vec<PathBuf> = authorized_roots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    bases.push(platform::data_dir());
    let mut last = String::new();
    for base in &bases {
        match bookshelf_core::ensure_within(base, target) {
            Ok(p) => return Ok(p),
            Err(e) => last = e,
        }
    }
    Err(if last.is_empty() {
        format!("目标路径不在授权目录内：{}", target.display())
    } else {
        last
    })
}

/// 新库兜底：库文件不存在、或存在但没有 `books` 表时补一次完整建表。
/// 老库（有 books 表）什么都不做，只靠 `open_readwrite` 里的增量 migrate。
fn ensure_library_schema() {
    let db_path = library_db();
    // 0.2.10：目标库不存在但旧目录还有库 → 判定为路径漂移，不在这里新建空库，
    // 交给前端的迁移/切换提示处理，避免用户看到一个"全新的空书库"。
    if !db_path.exists() && legacy_data_dir().join("library.db").is_file() {
        eprintln!(
            "[init] {} 不存在，但旧目录 {} 还有 library.db，跳过新建空库",
            db_path.display(),
            legacy_data_dir().display()
        );
        return;
    }
    let has_books = db::open_readonly(&db_path)
        .ok()
        .and_then(|c| {
            c.query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='books'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .ok()
        })
        .is_some();
    if has_books {
        return;
    }
    if let Some(dir) = db_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 首次安装：明确允许建库（open_readwrite 现在不会再静默新建空库）。
    let Ok(conn) = db::open_readwrite_create(&db_path) else {
        return;
    };
    let _ = db::init_schema(&conn);
    let _ = conn.execute(
        "INSERT OR IGNORE INTO schema_version (ver, applied_at) VALUES (?1, ?2)",
        rusqlite::params![6, chrono::Local::now().to_rfc3339()],
    );
}

/// 书内资源协议前缀，EPUB 和文本类共用。
fn res_prefix(key: &str) -> String {
    format!("{}/res/{key}/", base_url())
}

/// R7 B4-01：这三种格式走文本渲染，其余格式仍走各自解析器。
fn is_text_book(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "txt" | "md" | "markdown" | "html" | "htm" | "xhtml"
    )
}

fn is_markdown_book(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "md" | "markdown"
    )
}

/// Markdown 经 comrak，其余文本仍走原渲染；所有 Tauri command 形状不变。
fn render_text_document(
    path: &std::path::Path,
    key: &str,
) -> Result<bookshelf_core::textdoc::RenderedDoc, String> {
    if is_markdown_book(path) {
        parser::MarkdownParser
            .render(path, &res_prefix(key))
            .map_err(|e| format!("Markdown 解析失败: {e:#}"))
    } else {
        bookshelf_core::textdoc::render(path, &res_prefix(key))
            .map_err(|e| format!("解析失败: {e:#}"))
    }
}

/// EPUB 与 OPF 分开：EPUB 是单文件包，OPF 还依赖同目录资源。
fn is_epub_book(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("epub") || e.eq_ignore_ascii_case("kepub"))
        .unwrap_or(false)
}

/// R7 B4-02：`.opf` 是 EPUB 的包描述，不是独立书，只在导入/打开时识别。
fn is_opf_book(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("opf"))
        .unwrap_or(false)
}

/// R7 B5：FB2 / DOCX 这类「包里套 base64 或媒体文件」的格式，解析时落一份到缓存。
/// 按 quick_hash 分目录，删库重扫也不会串。
fn parse_cache_dir(key: &str) -> PathBuf {
    // R8 A3：key 参与拼路径，净化后再拼，防止 `..\..` 穿出 cache 目录
    platform::data_dir()
        .join("cache")
        .join("book")
        .join(bookshelf_core::sanitize_key(key))
}

/// R7 B5：FB2（含 `.fb2.zip`）
fn is_fb2_book(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(bookshelf_core::fb2::looks_like)
        .unwrap_or(false)
}

/// R7 B5：DOCX（Word 2007+ 的 zip 包）
fn is_docx_book(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(bookshelf_core::docx::looks_like)
        .unwrap_or(false)
}

/// R7 B5：CBZ 图片漫画
fn is_cbz_book(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("cbz"))
        .unwrap_or(false)
}

/// R7 B7：MOBI / AZW3（PalmDB 容器，`.prc` / `.pdb` 也算）
fn is_mobi_book(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(bookshelf_core::mobi::looks_like)
        .unwrap_or(false)
}

/// R7 B6：PDF 固定版式，交给前端的 pdf.js 渲染
fn is_pdf_book(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

/// 按扩展名猜 MIME。WebView 全靠这个决定是显示还是下载。
fn mime_of(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    match lower.rsplit('.').next().unwrap_or("") {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "jxl" => "image/jxl",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "css" => "text/css",
        "js" => "text/javascript",
        "html" | "htm" | "xhtml" => "text/html; charset=utf-8",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttc" => "font/collection",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "xml" | "opf" | "ncx" => "application/xml",
        _ => "application/octet-stream",
    }
}

fn decode_path(s: &str) -> String {
    let src = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%' && i + 2 < src.len() {
            let hi = (src[i + 1] as char).to_digit(16);
            let lo = (src[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(src[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 路径百分号编码：保留 `/`、字母数字与常见安全符号，其余全部编码。
fn encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '/' | '-' | '_' | '.' | '~' => out.push(ch),
            c if c.is_ascii_alphanumeric() => out.push(c),
            c => {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).as_bytes() {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
        }
    }
    out
}

/// R8 A2：只放行本应用自己的页面来源，不再用 `*`。
/// 页面在 Windows 上是 `http://tauri.localhost`，Linux/macOS 是 `tauri://localhost`。
/// 图片/CSS 这类不进 CORS 检查的请求不受影响；@font-face 跨源则需要这条头。
fn allow_origin() -> &'static str {
    if cfg!(windows) {
        "http://tauri.localhost"
    } else {
        "tauri://localhost"
    }
}

fn reply(status: u16, mime: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", allow_origin())
        .header("Cache-Control", "no-store")
        .body(body)
        .unwrap()
}

fn not_found(what: &str) -> Response<Vec<u8>> {
    reply(
        404,
        "text/plain; charset=utf-8",
        format!("404 {what}").into_bytes(),
    )
}

/// R7 B6：PDF 按字节区间喂给 pdf.js。
/// 支持 `Range: bytes=a-b`（含 `a-` 开后界、`-N` 要尾巴），不支持就整份给。
/// 500 页 / 100MB 也不整个读进内存。
fn serve_pdf(path: &std::path::Path, range: Option<&str>) -> Response<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return not_found("pdf"),
    };
    let total = meta.len();
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return not_found("pdf"),
    };
    let mut start: u64 = 0;
    let mut end: u64 = total.saturating_sub(1);
    let mut partial = false;
    if let Some(h) = range {
        if let Some(spec) = h.trim().strip_prefix("bytes=") {
            let first = spec.split(',').next().unwrap_or("").trim();
            let mut it = first.splitn(2, '-');
            let a = it.next().unwrap_or("").trim();
            let b = it.next().unwrap_or("").trim();
            if !a.is_empty() {
                if let Ok(v) = a.parse::<u64>() {
                    start = v.min(total.saturating_sub(1));
                }
            }
            if !b.is_empty() {
                if let Ok(v) = b.parse::<u64>() {
                    end = v.min(total.saturating_sub(1));
                }
            } else if a.is_empty() {
                // `bytes=-N`：最后 N 字节
                if let Ok(n) = b.parse::<u64>() {
                    start = total.saturating_sub(n);
                }
            }
            if end < start {
                end = total.saturating_sub(1);
            }
            partial = true;
        }
    }
    let len = end.saturating_sub(start) + 1;
    let mut buf = vec![0u8; len as usize];
    if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut buf).is_err() {
        return not_found("pdf read");
    }
    let mut b = Response::builder()
        .status(if partial { 206 } else { 200 })
        .header("Content-Type", "application/pdf")
        .header("Accept-Ranges", "bytes")
        .header("Access-Control-Allow-Origin", allow_origin())
        .header("Cache-Control", "no-store");
    if partial {
        b = b.header("Content-Range", format!("bytes {start}-{end}/{total}"));
    }
    b.body(buf).unwrap()
}

fn thumb_for(key: &str) -> Option<Vec<u8>> {
    // ① 进程内内存缓存（本次会话最快）
    if let Some(v) = thumbs().lock().unwrap_or_else(|e| e.into_inner()).get(key) {
        return Some(v.clone());
    }
    // ② 磁盘缓存：二次启动直接读 8–30 KB 的 jpg，不解析 EPUB；
    //    源文件所在盘拔掉了也能显示，这是本版最要紧的一条。
    let disk = thumb_cache();
    if let Some(bytes) = cached_bytes(disk, key) {
        thumbs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string(), bytes.clone());
        return Some(bytes);
    }
    // ③ 手动替换过的封面优先，解不出来（坏图）再回书里取。
    // 生成过程串行化；排队期间可能已被别的请求生成好，进锁后再查一次缓存。
    let _gate = cover_gen_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bytes) = cached_bytes(disk, key) {
        thumbs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string(), bytes.clone());
        return Some(bytes);
    }
    let mut jpeg = None;
    if let Some(bytes) = stored_cover(key) {
        jpeg = make_thumb(&bytes, DEFAULT_THUMB_W, DEFAULT_THUMB_H).ok();
    }
    let jpeg = match jpeg {
        Some(j) => j,
        None => {
            let entry = entry_of(key)?;
            let mut book = EpubBook::open(&entry.path).ok()?;
            let cover = book.read_cover().ok().flatten()?;
            make_thumb(&cover.bytes, DEFAULT_THUMB_W, DEFAULT_THUMB_H).ok()?
        }
    };
    store_cached(disk, key, &jpeg);
    thumbs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.to_string(), jpeg.clone());
    Some(jpeg)
}

/// 「完整显示」模式用：等比缩放到 512×768 以内、不裁切，保留原图比例。
/// 手动替换的封面优先，解不出来（坏图 / 占位小文件）再回书里取。
fn fit_for(key: &str) -> Option<Vec<u8>> {
    let ck = format!("fit:{key}");
    if let Some(v) = thumbs().lock().unwrap_or_else(|e| e.into_inner()).get(&ck) {
        return Some(v.clone());
    }
    let disk = fit_cache();
    if let Some(bytes) = cached_bytes(disk, key) {
        thumbs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ck, bytes.clone());
        return Some(bytes);
    }
    // 同样串行生成，进锁后重查一次（排队期间可能已经生成好）
    let _gate = cover_gen_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bytes) = cached_bytes(disk, key) {
        thumbs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ck, bytes.clone());
        return Some(bytes);
    }
    let mut candidates: Vec<Vec<u8>> = Vec::new();
    if let Some(b) = stored_cover(key) {
        candidates.push(b);
    }
    if let Some(entry) = entry_of(key) {
        if let Ok(mut book) = EpubBook::open(&entry.path) {
            if let Ok(Some(cover)) = book.read_cover() {
                candidates.push(cover.bytes);
            }
        }
    }
    for bytes in candidates {
        if let Ok(jpeg) = make_fit(&bytes, 512, 768) {
            store_cached(disk, key, &jpeg);
            thumbs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(ck, jpeg.clone());
            return Some(jpeg);
        }
    }
    None
}

fn stored_cover(key: &str) -> Option<Vec<u8>> {
    let db_path = library_db();
    if !db_path.exists() {
        return None;
    }
    let conn = db::open_readonly(&db_path).ok()?;
    let path: Option<String> = conn
        .query_row(
            "SELECT cover_path FROM books WHERE quick_hash = ?1 LIMIT 1",
            [key],
            |r| r.get(0),
        )
        .ok()?;
    let path = path?;
    read_limited(std::path::Path::new(&path))
}

// ---------------------------------------------------------------- 协议分发

/// `bookshelf://localhost/{kind}/{key}/{...rest}`
fn handle_protocol(request: &tauri::http::Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path();
    if std::env::var("BOOKSHELF_DEBUG").is_ok() {
        eprintln!("[proto] {} {}", request.uri(), path);
    }
    let trimmed = path.trim_start_matches('/');
    let mut parts = trimmed.splitn(3, '/');
    let kind = parts.next().unwrap_or("");
    let key = match parts.next() {
        Some(k) if !k.is_empty() => k,
        _ => return not_found("缺 book key"),
    };
    let rest = parts.next().unwrap_or("");
    let rest = decode_path(rest);

    match kind {
        "thumb" => match thumb_for(key) {
            Some(bytes) => reply(200, "image/jpeg", bytes),
            None => not_found("thumb"),
        },
        "fit" => match fit_for(key) {
            Some(bytes) => reply(200, "image/jpeg", bytes),
            None => not_found("fit"),
        },
        // R7 B6：PDF 原始字节，前端 pdf.js 直接 fetch 这个地址
        "pdf" => {
            let entry = match entry_of(key) {
                Some(e) => e,
                None => return not_found("book"),
            };
            if !is_pdf_book(&entry.path) {
                return not_found("pdf");
            }
            let range = request.headers().get("range").and_then(|v| v.to_str().ok());
            if std::env::var("BOOKSHELF_DEBUG").is_ok() {
                eprintln!("[pdf] {key} range={range:?}");
            }
            serve_pdf(&entry.path, range)
        }
        "res" => {
            let entry = match entry_of(key) {
                Some(e) => e,
                None => return not_found("book"),
            };
            // R7 B4-01：TXT / MD / HTML 的图片是书旁边的真实文件，按相对路径取；
            // 路径必须落在书的父目录里，挡住 ../ 越界。
            if is_text_book(&entry.path) || is_opf_book(&entry.path) {
                let base = match entry.path.parent() {
                    Some(p) => p.to_path_buf(),
                    None => return not_found("parent"),
                };
                let target = base.join(&rest);
                let (canon_base, canon) = match (base.canonicalize(), target.canonicalize()) {
                    (Ok(b), Ok(t)) => (b, t),
                    _ => return not_found(&format!("res {rest}")),
                };
                if !canon.starts_with(&canon_base) || !canon.is_file() {
                    return not_found(&format!("res {rest}"));
                }
                return match bookshelf_core::limits::read_file(&canon, MAX_READ_BYTES) {
                    Ok(bytes) => reply(200, mime_of(&rest), bytes),
                    Err(_) => not_found(&format!("res {rest}")),
                };
            }
            // R7 B5：FB2 / DOCX 的图片落在这个 key 的解析缓存目录里（B7 起 MOBI 同路）
            if is_fb2_book(&entry.path) || is_docx_book(&entry.path) || is_mobi_book(&entry.path) {
                let cache = parse_cache_dir(key);
                let target = cache.join(&rest);
                let (canon_base, canon) = match (cache.canonicalize(), target.canonicalize()) {
                    (Ok(b), Ok(t)) => (b, t),
                    _ => return not_found(&format!("fb2 res {rest}")),
                };
                if !canon.starts_with(&canon_base) || !canon.is_file() {
                    return not_found(&format!("fb2 res {rest}"));
                }
                return match bookshelf_core::limits::read_file(&canon, MAX_READ_BYTES) {
                    Ok(bytes) => reply(200, mime_of(&rest), bytes),
                    Err(_) => not_found(&format!("fb2 res {rest}")),
                };
            }
            // R7 B5：CBZ 每页按 ZIP 条目名现取，不解包到磁盘
            if is_cbz_book(&entry.path) {
                let name = match rest.strip_prefix("pages/") {
                    Some(n) if !n.is_empty() => n.to_string(),
                    _ => return not_found(&format!("cbz res {rest}")),
                };
                return match bookshelf_core::comic::read_page(&entry.path, &name) {
                    Ok(bytes) => reply(200, mime_of(&name), bytes),
                    Err(_) => not_found(&format!("cbz page {name}")),
                };
            }
            let mut book = match EpubBook::open(&entry.path) {
                Ok(b) => b,
                Err(_) => return not_found("open"),
            };
            match book.read_resource(&rest) {
                Ok(res) => reply(200, mime_of(&rest), res.bytes),
                Err(_) => not_found(&format!("res {rest}")),
            }
        }
        "chapter" => {
            let entry = match entry_of(key) {
                Some(e) => e,
                None => return not_found("book"),
            };
            let mut book = match EpubBook::open(&entry.path) {
                Ok(b) => b,
                Err(_) => return not_found("open"),
            };
            let prefix = format!("{}/res/{key}/", base_url());
            match book.read_chapter_for_render(&rest, &prefix) {
                Ok(r) => {
                    if !r.missing.is_empty() {
                        eprintln!("[chapter] {} 缺 {} 个引用", rest, r.missing.len());
                    }
                    reply(200, "text/html; charset=utf-8", r.html.into_bytes())
                }
                Err(e) => reply(
                    404,
                    "text/plain; charset=utf-8",
                    format!("章读取失败: {e}").into_bytes(),
                ),
            }
        }
        _ => not_found(kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_skipped_uses_legacy_when_db_exists() {
        let legacy = PathBuf::from(r"C:\Users\me\AppData\Roaming\BookShelf");
        let docs = PathBuf::from(r"C:\Users\me\Documents");
        let got = resolve_data_dir_choice(None, None, true, true, Some(&docs), &legacy);
        assert_eq!(got, Some(legacy));
    }

    #[test]
    fn data_dir_skipped_without_legacy_db_falls_back_to_docs() {
        let legacy = PathBuf::from(r"C:\Users\me\AppData\Roaming\BookShelf");
        let docs = PathBuf::from(r"C:\Users\me\Documents");
        let got = resolve_data_dir_choice(None, None, true, false, Some(&docs), &legacy);
        assert_eq!(got, Some(docs.join("BookShelf")));
    }

    #[test]
    fn data_dir_pointer_wins_over_skipped_and_env_wins_over_all() {
        let legacy = PathBuf::from(r"C:\Users\me\AppData\Roaming\BookShelf");
        let docs = PathBuf::from(r"C:\Users\me\Documents");
        let ptr = r"C:\CustomData\BookShelf";
        let got = resolve_data_dir_choice(None, Some(ptr), true, true, Some(&docs), &legacy);
        assert_eq!(got, Some(PathBuf::from(ptr)));
        let got2 = resolve_data_dir_choice(
            Some(r"D:\EnvData"),
            Some(ptr),
            true,
            true,
            Some(&docs),
            &legacy,
        );
        assert_eq!(got2, Some(PathBuf::from(r"D:\EnvData")));
    }

    #[test]
    fn shell_pages_are_recognised() {
        assert!(is_shell_page("封面", "OEBPS/Text/cover.xhtml"));
        assert!(is_shell_page("版权", "OEBPS/Text/x.html"));
        assert!(is_shell_page("总目录", "OEBPS/Text/toc.xhtml"));
        assert!(is_shell_page("第一卷", "OEBPS/Text/v1.xhtml"));
        assert!(!is_shell_page(
            "七星鲁王 第一章 血尸",
            "OEBPS/Text/part0001.xhtml"
        ));
        assert!(!is_shell_page("序言", "OEBPS/Text/preface.xhtml"));
    }

    // R8 A3：路径围栏在命令层的表现
    #[test]
    fn cache_dir_never_escapes_on_junk_key() {
        let dir = parse_cache_dir("../../Windows/System32");
        let cache_root = platform::data_dir().join("cache").join("book");
        assert!(
            dir.starts_with(&cache_root),
            "净化后仍应落在缓存根内：{}",
            dir.display()
        );
        assert!(!dir.to_string_lossy().contains(".."), "{}", dir.display());
    }

    #[test]
    fn fence_target_rejects_parent_escape() {
        // 含 `..` 的路径无论登记过哪些根都必须被拒
        let evil = platform::data_dir().join("..").join("evil.epub");
        assert!(fence_target(&evil).is_err());
        assert!(fence_target(Path::new("relative/x.epub")).is_err());
    }

    #[test]
    fn accept_root_requires_existing_absolute_dir() {
        assert!(accept_root("", "书库目录").is_err());
        assert!(accept_root("somewhere/relative", "书库目录").is_err());
        let tmp = std::env::temp_dir();
        assert!(accept_root(&tmp.to_string_lossy(), "书库目录").is_ok());
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bs-081-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn undo_log_supports_legacy_records_and_atomic_overwrite() {
        let dir = test_dir("undo-log");
        let path = dir.join("batch-undo.json");
        std::fs::write(&path, r#"{"kind":"Meta","data":[]}"#).unwrap();
        assert!(matches!(load_undo_at(&path).unwrap(), Some(UndoAction::Meta(v)) if v.is_empty()));

        let action = UndoAction::Composite(vec![
            UndoAction::Meta(Vec::new()),
            UndoAction::Files(Vec::new()),
        ]);
        save_undo_at(&path, &action).unwrap();
        assert!(matches!(
            load_undo_at(&path).unwrap(),
            Some(UndoAction::Composite(v)) if v.len() == 2
        ));
        assert!(!path
            .with_extension(format!("json.tmp-{}", std::process::id()))
            .exists());
        clear_undo_at(&path).unwrap();
        assert!(load_undo_at(&path).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_undo_restores_move_and_refuses_modified_copy() {
        let dir = test_dir("file-undo");
        let old = dir.join("old.epub");
        let new = dir.join("new.epub");
        std::fs::write(&old, b"original").unwrap();
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();
        let input = db::BookInput {
            file_path: old.to_string_lossy().to_string(),
            quick_hash: "undo-key".into(),
            file_size: 8,
            format: "epub".into(),
            title: Some("原书".into()),
            ..Default::default()
        };
        db::upsert_books(&mut conn, std::slice::from_ref(&input)).unwrap();
        bookshelf_core::move_file(&old, &new).unwrap();
        db::update_file_path(&conn, &old.to_string_lossy(), &new.to_string_lossy()).unwrap();
        let move_item = FileUndoItem {
            key: "undo-key".into(),
            from: old.to_string_lossy().to_string(),
            to: new.to_string_lossy().to_string(),
            action: "move".into(),
            full_hash: None,
        };
        let (_, left) = undo_files(&mut conn, &[move_item]).unwrap();
        assert!(left.is_empty());
        assert_eq!(std::fs::read(&old).unwrap(), b"original");
        assert!(!new.exists());
        let stored: String = conn
            .query_row(
                "SELECT file_path FROM books WHERE quick_hash = 'undo-key'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(Path::new(&stored), old);

        let copy = dir.join("copy.epub");
        std::fs::copy(&old, &copy).unwrap();
        let copy_item = FileUndoItem {
            key: "undo-key".into(),
            from: old.to_string_lossy().to_string(),
            to: copy.to_string_lossy().to_string(),
            action: "copy".into(),
            full_hash: Some(hash::full_md5(&old).unwrap()),
        };
        std::fs::write(&copy, b"user edit").unwrap();
        let (_, left) = undo_files(&mut conn, std::slice::from_ref(&copy_item)).unwrap();
        assert_eq!(left.len(), 1, "修改过的副本必须留在待撤销记录里");
        assert_eq!(std::fs::read(&copy).unwrap(), b"user edit");
        std::fs::copy(&old, &copy).unwrap();
        let (_, left) = undo_files(&mut conn, &[copy_item]).unwrap();
        assert!(left.is_empty());
        assert!(!copy.exists());
        assert_eq!(std::fs::read(&old).unwrap(), b"original");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn staged_import_preserves_source_and_can_roll_back_target() {
        let dir = test_dir("import-stage");
        let source = dir.join("source.epub");
        let staging = dir.join("root/.bookshelf-import/batch/0000");
        let target = dir.join("root/作者/书名.epub");
        std::fs::write(&source, b"complete-book").unwrap();
        let staged = stage_import_source(&source, &staging).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), b"complete-book");
        assert_eq!(std::fs::read(&staged).unwrap(), b"complete-book");
        assert!(!staging.join("upload.part").exists());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        assert_ne!(import_staging_batch(), import_staging_batch());
        commit_staged_import(&staged, &target).unwrap();
        // 模拟入库失败：目标逆序退回暂存，源文件从头到尾不变。
        std::fs::rename(&target, &staged).unwrap();
        assert!(!target.exists());
        assert_eq!(std::fs::read(&source).unwrap(), b"complete-book");
        assert_eq!(std::fs::read(&staged).unwrap(), b"complete-book");
        std::fs::write(&target, b"user-owned").unwrap();
        assert!(commit_staged_import(&staged, &target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"user-owned");
        assert!(staged.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_target_handles_batch_conflicts_and_unknown_books() {
        let dir = test_dir("import-plan");
        let source = dir.join("incoming.epub");
        let staged = dir.join("stage.epub");
        std::fs::write(&source, b"x").unwrap();
        std::fs::write(&staged, b"x").unwrap();
        let meta = bookshelf_core::Metadata {
            title: Some("书名".into()),
            author_raw: Some("作者".into()),
            confidence: 90.0,
            ..Default::default()
        };
        let options = ImportOptions::default();
        let first = import_target(
            &source,
            &staged,
            &meta,
            "k1",
            &dir,
            &options,
            &HashSet::new(),
        )
        .unwrap();
        let ImportTarget::Ready(first) = first else {
            panic!("expected target")
        };
        let used: HashSet<String> = [first.to_string_lossy().to_lowercase()]
            .into_iter()
            .collect();
        let second = import_target(&source, &staged, &meta, "k2", &dir, &options, &used).unwrap();
        let ImportTarget::Ready(second) = second else {
            panic!("expected conflict target")
        };
        assert_ne!(first, second);
        assert!(second.to_string_lossy().contains("(2)"));

        let skip_options = ImportOptions {
            conflict: "skip".into(),
            ..Default::default()
        };
        assert!(matches!(
            import_target(&source, &staged, &meta, "k3", &dir, &skip_options, &used).unwrap(),
            ImportTarget::Skip(_)
        ));
        let unknown = bookshelf_core::Metadata {
            confidence: 30.0,
            ..Default::default()
        };
        let pending = import_target(
            &source,
            &staged,
            &unknown,
            "k4",
            &dir,
            &options,
            &HashSet::new(),
        )
        .unwrap();
        let ImportTarget::Ready(pending) = pending else {
            panic!("expected pending target")
        };
        assert_eq!(pending, dir.join("待整理").join("incoming.epub"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_batch_content_duplicate_uses_full_hash() {
        let dir = test_dir("import-dup");
        let a = dir.join("a.epub");
        let b = dir.join("b.epub");
        std::fs::write(&a, b"same-content").unwrap();
        std::fs::write(&b, b"same-content").unwrap();
        let quick = hash::quick_hash(&a).unwrap();
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();
        let input = db::BookInput {
            file_path: a.to_string_lossy().to_string(),
            quick_hash: quick.clone(),
            full_hash: Some(hash::full_md5(&a).unwrap()),
            file_size: 12,
            format: "epub".into(),
            title: Some("已有书".into()),
            ..Default::default()
        };
        db::upsert_books(&mut conn, &[input]).unwrap();
        assert!(find_same_content_conn(&conn, &b, &quick).is_some());
        assert!(find_same_content_conn(&conn, &a, &quick).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_hash_collision_is_blocked_when_full_content_differs() {
        let dir = test_dir("quick-collision");
        let a = dir.join("a.epub");
        let b = dir.join("b.epub");
        let file_size = 64 * 1024 + 128;
        let first = vec![b'a'; file_size];
        let mut second = first.clone();
        second[64 * 1024] = b'b';
        std::fs::write(&a, &first).unwrap();
        std::fs::write(&b, &second).unwrap();
        let quick = hash::quick_hash(&a).unwrap();
        assert_eq!(quick, hash::quick_hash(&b).unwrap());
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();
        db::upsert_books(
            &mut conn,
            &[db::BookInput {
                file_path: a.to_string_lossy().to_string(),
                quick_hash: quick.clone(),
                full_hash: Some(hash::full_md5(&a).unwrap()),
                file_size: file_size as i64,
                format: "epub".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        assert!(find_same_content_conn(&conn, &b, &quick).is_none());
        assert!(quick_hash_conflict_conn(&conn, &b, &quick));
        assert!(!quick_hash_conflict_conn(&conn, &a, &quick));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_import_input_prefers_embedded_metadata() {
        let dir = test_dir("pdf-meta");
        let path = dir.join("fallback.pdf");
        std::fs::write(
            &path,
            "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
             2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
             3 0 obj\n<< /Type /Page /Parent 2 0 R >>\nendobj\n\
             5 0 obj\n<< /Title (The Tempest) /Author (William Shakespeare) >>\nendobj\n\
             trailer\n<< /Info 5 0 R >>\n%%EOF",
        )
        .unwrap();
        let input = pdf_book_input(&path, "pdf-key".into()).unwrap();
        assert_eq!(input.title.as_deref(), Some("The Tempest"));
        assert_eq!(input.author_raw.as_deref(), Some("William Shakespeare"));
        assert_eq!(input.meta_source.as_deref(), Some("pdf-info"));
        assert_eq!(input.page_count, Some(1));
        assert_eq!(input.confidence, 60.0);
        std::fs::write(&path, "%PDF-1.4\n%%EOF").unwrap();
        let fallback = pdf_book_input(&path, "pdf-key-2".into()).unwrap();
        assert_eq!(fallback.title.as_deref(), Some("fallback"));
        assert_eq!(fallback.meta_source.as_deref(), Some("filename"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn default_root() -> String {
    // 优先级：--root= 参数 → 上次打开过的库 → 库表默认根 → 老库反推 → 文档\BookShelf Library → 文档\书格(旧)。
    // 全新安装返回空串，由前端显示主目录引导；启动流程不再擅自创建目录。
    if let Some(arg) =
        std::env::args().find_map(|a| a.strip_prefix("--root=").map(|s| s.to_string()))
    {
        return arg;
    }
    let last = platform::data_dir().join("last-root.txt");
    if let Ok(saved) = std::fs::read_to_string(&last) {
        let saved = saved.trim();
        if !saved.is_empty() && Path::new(saved).is_dir() {
            return saved.to_string();
        }
    }
    // 0.2.10：只读读默认根，避免首次安装时在这里静默新建空库。
    if let Ok(conn) = db::open_readonly(&library_db()) {
        if let Ok(Some(path)) = bookshelf_core::roots::default_path(&conn) {
            return path;
        }
    }
    // 老用户升级上来：没有 last-root，但从库里反推（书的父目录出现最多的那个）
    if let Some(from_db) = root_from_library_db() {
        return from_db;
    }
    // 0.2.12：默认书库根目录固定为 %USERPROFILE%\Documents\BookShelf Library
    if let Some(docs) = default_library_path() {
        if docs.is_dir() {
            return docs.display().to_string();
        }
    }
    // 老用户升级：0.1.82 及以前用的是 Documents\书格，仍认这个目录
    if let Some(docs) = dirs_documents().map(|d| d.join("书格")) {
        if docs.is_dir() {
            return docs.display().to_string();
        }
    }
    String::new()
}

/// 0.2.12：默认书库根目录 `%USERPROFILE%\Documents\BookShelf Library`（与数据目录
/// `Documents\BookShelf` 平级，避免把书库建进数据目录）。仅无 root 配置时兜底。
fn default_library_path() -> Option<std::path::PathBuf> {
    dirs_documents().map(|d| d.join("BookShelf Library"))
}

/// 安装目录下遗留的旧 `Library`（只用于提示，不自动搬移、不自动删除）。
fn legacy_install_library() -> Option<String> {
    let dir = std::env::current_exe().ok()?.parent()?.join("Library");
    if dir.is_dir() {
        Some(dir.display().to_string())
    } else {
        None
    }
}

/// 0.1.83：把书库配置镜像到 `%APPDATA%\BookShelf\config.json`。
/// SQLite 仍是权威副本，这里只做可读的明文快照，方便迁移与排查。
fn write_app_config(default_root_value: &str) {
    let dir = platform::data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut roots = Vec::new();
    if let Ok(conn) = db::open_readonly(&library_db()) {
        if let Ok(list) = bookshelf_core::roots::list(&conn) {
            for r in list {
                roots.push(serde_json::json!({
                    "path": r.path,
                    "name": r.name,
                    "is_default": r.is_default,
                }));
            }
        }
    }
    let cfg = serde_json::json!({
        "app": "BookShelf",
        "schema": 1,
        "updated_at": chrono::Utc::now().to_rfc3339(),
        "default_root": default_root_value,
        "roots": roots,
    });
    let _ = std::fs::write(
        dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).unwrap_or_default(),
    );
}

/// `%USERPROFILE%\Documents`（找不到就用 `%USERPROFILE%`）。
fn dirs_documents() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)?;
    let docs = home.join("Documents");
    Some(if docs.is_dir() { docs } else { home })
}

/// 记住上次打开的库目录，下次启动直接落在那儿（写失败不影响打开）。
fn remember_root(root: &str) {
    let dir = platform::data_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = std::fs::write(dir.join("last-root.txt"), root);
}

/// 从库里反推书库目录：取书所在父目录里出现次数最多的那个。
/// 给「升级上来、没有 last-root」的老用户兜底，避免默认目录一变就显示空库。
fn root_from_library_db() -> Option<String> {
    let db = library_db();
    if !db.exists() {
        return None;
    }
    let conn = db::open_readonly(&db).ok()?;
    let mut st = conn
        .prepare("SELECT file_path FROM books WHERE file_path IS NOT NULL LIMIT 2000")
        .ok()?;
    let rows = st.query_map([], |r| r.get::<_, String>(0)).ok()?;
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for path in rows.flatten() {
        if let Some(parent) = Path::new(&path).parent() {
            let key = parent.display().to_string();
            if !key.is_empty() {
                *counts.entry(key).or_default() += 1;
            }
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(p, _)| p)
        .filter(|p| Path::new(p).is_dir())
}

/// 进入全屏前的窗口状态快照（按窗口 label 记录），用于退出全屏时原样恢复。
#[derive(Clone, Copy)]
struct FullscreenSnap {
    decorations: bool,
    maximized: bool,
    size: Option<(u32, u32)>,
    pos: Option<(i32, i32)>,
}

fn fullscreen_snaps() -> &'static std::sync::Mutex<std::collections::HashMap<String, FullscreenSnap>>
{
    static SNAPS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, FullscreenSnap>>,
    > = std::sync::OnceLock::new();
    SNAPS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// R5-12 沉浸阅读：去掉标题栏并切全屏；0.2.8 退出时按进入前快照恢复
/// 装饰 / 最大化 / 窗口尺寸位置（阅读窗口保持无边框，主窗口恢复标题栏）。
#[tauri::command]
fn set_immersive(window: tauri::WebviewWindow, on: bool) -> Result<(), String> {
    let label = window.label().to_string();
    if on {
        if !window.is_fullscreen().unwrap_or(false) {
            let snap = FullscreenSnap {
                decorations: window.is_decorated().unwrap_or(label == "main"),
                maximized: window.is_maximized().unwrap_or(false),
                size: window.inner_size().ok().map(|s| (s.width, s.height)),
                pos: window.outer_position().ok().map(|p| (p.x, p.y)),
            };
            if let Ok(mut map) = fullscreen_snaps().lock() {
                map.insert(label.clone(), snap);
            }
        }
        // 先去掉标题栏再全屏，避免系统标题栏在全屏切换瞬间闪出
        window.set_decorations(false).map_err(|e| e.to_string())?;
        window.set_fullscreen(true).map_err(|e| e.to_string())?;
    } else {
        let snap = fullscreen_snaps()
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&label))
            .unwrap_or(FullscreenSnap {
                decorations: label == "main",
                maximized: false,
                size: None,
                pos: None,
            });
        window.set_fullscreen(false).map_err(|e| e.to_string())?;
        // 恢复进入前的装饰状态：无边框阅读窗口不会重新冒出系统标题栏按钮
        window
            .set_decorations(snap.decorations)
            .map_err(|e| e.to_string())?;
        if snap.maximized {
            let _ = window.maximize();
        } else {
            if window.is_maximized().unwrap_or(false) {
                let _ = window.unmaximize();
            }
            if let Some((w, h)) = snap.size {
                if w > 0 && h > 0 {
                    let _ = window.set_size(tauri::PhysicalSize::new(w, h));
                }
            }
            if let Some((x, y)) = snap.pos {
                let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
            }
        }
    }
    Ok(())
}

/// R5-12 单独切全屏（保留标题栏），给快捷键 / 以后菜单用
#[tauri::command]
fn set_fullscreen(window: tauri::WebviewWindow, on: bool) -> Result<(), String> {
    window.set_fullscreen(on).map_err(|e| e.to_string())
}

/// 自绘窗口控件：最小化（无边框 / 沉浸态下系统标题栏不可用时的兜底）
#[tauri::command]
fn minimize_window(window: tauri::WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

/// 自绘窗口控件：最大化 / 还原切换
#[tauri::command]
fn toggle_maximize_window(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.is_maximized().unwrap_or(false) {
        window.unmaximize().map_err(|e| e.to_string())
    } else {
        window.maximize().map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------- 0.1.72 独立阅读窗口
//
// 一本书一个窗口（label = `reader-<key 前 8 位>`），窗口之间共用同一个
// AppHandle 与 SQLite 库，所以阅读进度、书签、笔记天然同步。
// 样式对标 Readest：无标题栏 + 全屏，控件靠鼠标移到上/下边缘才滑出。

/// 阅读窗口 label：key 是十六进制串，前 8 位足够区分，也保证 label 合法
fn reader_label(key: &str) -> String {
    let head: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if head.is_empty() {
        "reader".to_string()
    } else {
        format!("reader-{head}")
    }
}

/// 调试钩子：从环境变量读取额外的 WebView2 浏览器参数（如 CDP 远程调试端口）。
///
/// wry 0.58 起不再读取 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` 环境变量，这里自己接上，
/// 保持「本地 CDP 验收」能力。未设置时返回 `None`，不影响生产行为。
/// 注意：`additional_browser_args` 会覆盖 wry 默认的 `--disable-features`，
/// 所以这里必须把默认的 mini menu / smart screen 禁用项一起带上。
fn debug_webview_args() -> Option<String> {
    let raw = std::env::var("BOOKSHELF_WEBVIEW2_ARGS")
        .or_else(|_| std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"))
        .ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    Some(format!(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection {raw}"
    ))
}

/// 打开（或聚焦）某本书的独立阅读窗口。
/// 已经开着就只做 `set_focus`，不会把正在读的那本顶掉 —— 多本可并行开。
#[tauri::command]
async fn open_reader_window(
    app: tauri::AppHandle,
    key: String,
    title: Option<String>,
    href: Option<String>,
    ratio: Option<f64>,
    find: Option<String>,
    autott: Option<bool>,
) -> Result<String, String> {
    let label = reader_label(&key);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.unminimize();
        let _ = w.set_focus();
        // 0.2.2：窗口已开着时，把「定位」目标作为事件发过去，让阅读页自己跳转
        if let Some(h) = href.filter(|h| !h.trim().is_empty()) {
            use tauri::Emitter;
            let _ = w.emit(
                "reader-seek",
                serde_json::json!({ "href": h, "ratio": ratio.unwrap_or(0.0) }),
            );
        }
        // 0.2.12：书库全文搜索点进来时，让阅读页打开书内搜索并跳到第一个命中
        if let Some(q) = find.filter(|q| !q.trim().is_empty()) {
            use tauri::Emitter;
            let _ = w.emit("reader-find", serde_json::json!({ "q": q }));
        }
        // 0.2.12：详情页「语音朗读」点进来时，让已开着的阅读页直接开始朗读
        if autott == Some(true) {
            use tauri::Emitter;
            let _ = w.emit("reader-tts", serde_json::json!({}));
        }
        return Ok(label);
    }
    // 0.1.72 第三轮（用户指令）：默认不再是全屏无边框，而是「带标题栏的普通窗口」，
    // 尺寸与位置取上次关闭时记录（reader-window.json）。F11 仍可临时切真全屏，
    // 但下次开书一定回到窗口化。windowed=1 恒传给前端，让 F11 初始态一致。
    let geom = load_geom();
    let w = if geom.w > 300.0 { geom.w } else { 1180.0 };
    let h = if geom.h > 200.0 { geom.h } else { 820.0 };
    let restore_pos = geom.w > 300.0;
    // 0.2.2：从笔记/书签页「定位」打开时携带目标位置。href 走 base64url，
    // 避免章节地址里的空格 / 中文 / 特殊符号在 query 里被截断或误解码。
    let mut url = format!("index.html?mode=reader&key={key}&windowed=1");
    if let Some(h) = href.filter(|h| !h.trim().is_empty()) {
        use base64::Engine as _;
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(h.as_bytes());
        url.push_str("&href=");
        url.push_str(&enc);
        if let Some(r) = ratio {
            url.push_str(&format!("&ratio={r}"));
        }
    }
    // 0.2.12：全文搜索的查询词同样走 base64url，阅读页加载后自动开书内搜索
    if let Some(q) = find.filter(|q| !q.trim().is_empty()) {
        use base64::Engine as _;
        let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(q.as_bytes());
        url.push_str("&find=");
        url.push_str(&enc);
    }
    // 0.2.12：详情页「语音朗读」打开时自动开始朗读
    if autott == Some(true) {
        url.push_str("&autott=1");
    }
    let url = WebviewUrl::App(url.into());
    let name = title.unwrap_or_default();
    let mut builder = WebviewWindowBuilder::new(&app, &label, url)
        .title(if name.trim().is_empty() {
            "书格 · 阅读"
        } else {
            &name
        })
        .inner_size(w, h)
        .min_inner_size(680.0, 460.0)
        // 0.1.79：阅读窗口改成无边框（Readest 风格），系统白标题栏不再出现；
        // 顶部悬浮条就是标题栏，跟纸面同色，失败/关闭用 Ctrl+W。
        .decorations(false)
        .fullscreen(false)
        .resizable(true);
    // 0.2.10：阅读窗口同样禁用 WebView2 加速键（F5 / Ctrl+R 不重载），
    // 与主窗口行为一致，避免 F5 后阅读页单独重跑初始化。
    #[cfg(target_os = "windows")]
    {
        builder = builder.browser_accelerator_keys(false);
        // 调试钩子：环境变量设置的额外 WebView2 参数（CDP 远程调试等）
        if let Some(args) = debug_webview_args() {
            builder = builder.additional_browser_args(&args);
        }
    }
    if restore_pos {
        builder = builder.position(geom.x, geom.y);
    }
    let win = builder
        .build()
        .map_err(|e| format!("阅读窗口打不开: {e}"))?;
    // 0.2.11：阅读窗口是无边框窗口，同样把原生背景设为默认纸色，拖拽缩放时不露黑底；
    // 页面自己的主题底色（含深色主题）会盖在它上面。
    apply_opaque_background(&win, tauri::window::Color(0xfb, 0xf8, 0xf1, 0xff));
    let _ = win.set_focus();
    Ok(label)
}

/// 关掉当前窗口（阅读窗口自己的 ✕ / Ctrl+W 走这里）
#[tauri::command]
fn close_window(window: tauri::WebviewWindow, app: tauri::AppHandle) -> Result<(), String> {
    let label = window.label().to_string();
    window.close().map_err(|e| e.to_string())?;
    // 0.1.72：关掉最后一本书时，把之前被隐藏的书库窗口提回来，
    // 否则会剩一个「没有可见窗口但进程还在」的僵尸状态。
    let others = app
        .webview_windows()
        .keys()
        .any(|k| k != &label && (k == "reader" || k.starts_with("reader-")));
    if !others {
        if let Some(m) = app.get_webview_window("main") {
            let _ = m.show();
            let _ = m.set_focus();
        }
    }
    Ok(())
}

/// 从阅读窗口切回书库：只把书库窗口提上来，不关阅读窗口
#[tauri::command]
fn focus_main(app: tauri::AppHandle) -> Result<(), String> {
    let w = app
        .get_webview_window("main")
        .ok_or_else(|| "书库窗口已经关了".to_string())?;
    let _ = w.unminimize();
    w.show().map_err(|e| e.to_string())?;
    w.set_focus().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 阅读窗口几何 / 阅读节奏（0.1.72 补全）

#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
struct WinGeom {
    w: f64,
    h: f64,
    x: f64,
    y: f64,
    /// 上次退出时是不是「带标题栏的窗口」；true 才恢复，否则仍默认全屏。
    windowed: bool,
}

fn geom_file() -> std::path::PathBuf {
    platform::data_dir().join("reader-window.json")
}

fn load_geom() -> WinGeom {
    std::fs::read_to_string(geom_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 关窗前由前端把当前窗口尺寸位置存下来（用 JS 的 innerWidth / screenX，
/// 不必给 WebView 开窗口管理权限）。全屏 / 最大化时沿用历史窗口几何，
/// 避免下次开书把屏幕尺寸记成「窗口尺寸」。
#[tauri::command]
fn save_window_geom(
    window: tauri::WebviewWindow,
    w: f64,
    h: f64,
    x: f64,
    y: f64,
    windowed: bool,
) -> Result<(), String> {
    let dir = platform::data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("建数据目录失败: {e:#}"))?;
    let old = load_geom();
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    let maximized = window.is_maximized().unwrap_or(false);
    let keep = windowed && !fullscreen && !maximized;
    let g = WinGeom {
        // 全屏 / 最大化时只保留历史窗口化的 w/h/x/y，不写入当前屏幕尺寸。
        w: if keep && w > 300.0 { w } else { old.w },
        h: if keep && h > 200.0 { h } else { old.h },
        x: if keep { x } else { old.x },
        y: if keep { y } else { old.y },
        windowed: windowed && !fullscreen,
    };
    std::fs::write(geom_file(), serde_json::to_string(&g).unwrap_or_default())
        .map_err(|e| format!("保存窗口位置失败: {e:#}"))
}

#[derive(serde::Serialize)]
struct PaceOut {
    sec_per_page: f64,
    samples: usize,
}

/// 这本书最近的阅读节奏：每页耗时中位数（秒）。样本太少就借全库的，
/// 没有任何样本时返回 0，前端降级成只显示页数不显示分钟。
#[tauri::command]
fn reading_pace(key: String) -> Result<PaceOut, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(PaceOut {
            sec_per_page: 0.0,
            samples: 0,
        });
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut vals: Vec<f64> = Vec::new();
    if let Ok(mut st) = conn.prepare(
        "SELECT CAST(seconds AS REAL) / pages FROM reading_sessions
          WHERE pages > 0 AND seconds > 0
            AND book_id IN (SELECT id FROM books WHERE quick_hash = ?1)
          ORDER BY id DESC LIMIT 40",
    ) {
        if let Ok(rows) = st.query_map([&key], |r| r.get::<_, f64>(0)) {
            vals.extend(rows.flatten());
        }
    }
    if vals.len() < 3 {
        if let Ok(mut st) = conn.prepare(
            "SELECT CAST(seconds AS REAL) / pages FROM reading_sessions
              WHERE pages > 0 AND seconds > 0 ORDER BY id DESC LIMIT 60",
        ) {
            if let Ok(rows) = st.query_map([], |r| r.get::<_, f64>(0)) {
                vals.extend(rows.flatten());
            }
        }
    }
    vals.retain(|v| v.is_finite() && (1.0..=300.0).contains(v));
    if vals.is_empty() {
        return Ok(PaceOut {
            sec_per_page: 0.0,
            samples: 0,
        });
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = vals.len() / 2;
    let sec = if vals.len() % 2 == 0 {
        (vals[mid - 1] + vals[mid]) / 2.0
    } else {
        vals[mid]
    };
    Ok(PaceOut {
        sec_per_page: sec,
        samples: vals.len(),
    })
}

#[derive(serde::Serialize)]
struct BookReadingStats {
    total_seconds: i64,
    total_pages: i64,
    sessions: i64,
    last_read_at: Option<String>,
}

/// 0.1.72 第三轮：阅读器「ⓘ 书籍详情」里的阅读时长 / 阅读页数。
/// 直接从 reading_sessions 聚合，不新增表、不改备份格式。
#[tauri::command]
fn book_reading_stats(key: String) -> Result<BookReadingStats, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(BookReadingStats {
            total_seconds: 0,
            total_pages: 0,
            sessions: 0,
            last_read_at: None,
        });
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let row = conn
        .query_row(
            "SELECT COALESCE(SUM(seconds), 0), COALESCE(SUM(pages), 0), COUNT(*), MAX(ended_at)
               FROM reading_sessions
              WHERE book_id IN (SELECT id FROM books WHERE quick_hash = ?1)",
            [&key],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .unwrap_or((0, 0, 0, None));
    Ok(BookReadingStats {
        total_seconds: row.0,
        total_pages: row.1,
        sessions: row.2,
        last_read_at: row.3,
    })
}

/// R6-01/R6-02 共用：按 key 从库读预览输入。
fn naming_items(keys: Vec<String>, limit: usize) -> Result<Vec<PreviewItem>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("库不存在".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut items = Vec::new();
    for key in keys.into_iter().take(limit) {
        let Some(d) = db::book_detail(&conn, &key).map_err(|e| format!("详情查询失败: {e:#}"))?
        else {
            continue;
        };
        let ext = if d.format.trim().is_empty() {
            Path::new(&d.file_path)
                .extension()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            d.format.to_lowercase()
        };
        let volume = d.volume.as_deref().and_then(|v| {
            let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
            digits.parse::<i64>().ok()
        });
        let year = d
            .publish_date
            .as_deref()
            .and_then(|s| {
                s.char_indices()
                    .find(|(_, c)| c.is_ascii_digit())
                    .map(|(i, _)| i)
            })
            .map(|i| {
                d.publish_date.as_deref().unwrap_or("")[i..]
                    .chars()
                    .take(4)
                    .collect::<String>()
            })
            .filter(|y| y.len() == 4 && y.chars().all(|c| c.is_ascii_digit()))
            .unwrap_or_default();
        let author = d.author.unwrap_or_default();
        let language = d.language.unwrap_or_default();
        // 0.1.78：外国作者给中文单字国籍 `[美]`，中文作者留空（模板里空 [] 会被压掉）
        let country = bookshelf_core::naming::infer_country(&author, &language);
        items.push(PreviewItem {
            key: d.quick_hash.clone(),
            path: d.file_path.clone(),
            title: d.title.unwrap_or_default(),
            subtitle: d.subtitle.unwrap_or_default(),
            author,
            country,
            series: d.series.unwrap_or_default(),
            volume,
            year,
            publisher: d.publisher.unwrap_or_default(),
            isbn: d.isbn.unwrap_or_default(),
            extension: ext,
        });
    }
    Ok(items)
}

/// 把一批目录下已有文件读成小写全路径集合（同一目录只扫一次）。
fn disk_names(dirs: impl IntoIterator<Item = PathBuf>) -> HashSet<String> {
    let mut reserved = HashSet::new();
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                reserved.insert(e.path().to_string_lossy().to_lowercase());
            }
        }
    }
    reserved
}

/// R6-02 归档预览：按目录布局算目标路径，盘上已有文件参与冲突检测。
#[tauri::command]
fn naming_archive_preview(
    template: String,
    keys: Vec<String>,
    root: String,
    base: String,
    layout: String,
    limit: Option<usize>,
    volume_style: Option<String>,
) -> Result<Vec<PreviewRow>, String> {
    let root = root.trim();
    if root.is_empty() {
        return Err("请先填写归档根目录".into());
    }
    let rules = naming_rules(volume_style);
    let items = naming_items(keys, limit.unwrap_or(30).min(200))?;
    let root = Path::new(root);
    let base = Path::new(base.trim());
    let first = archive_preview_names(
        &template,
        &items,
        &rules,
        root,
        base,
        &layout,
        &HashSet::new(),
    );
    let dirs: HashSet<PathBuf> = first
        .iter()
        .filter(|r| !r.proposed_path.is_empty())
        .filter_map(|r| {
            Path::new(&r.proposed_path)
                .parent()
                .map(|p| p.to_path_buf())
        })
        .collect();
    let reserved = disk_names(dirs);
    Ok(archive_preview_names(
        &template, &items, &rules, root, base, &layout, &reserved,
    ))
}

#[derive(Debug, Serialize)]
struct NamingApplyResult {
    action: String,
    done: usize,
    skipped: usize,
    failed: usize,
    errors: Vec<String>,
    batch: bool,
}

/// 移动失败常见于跨盘：rename 不行就复制后删源。
/// R8 B2：搬/复制统一走 core 的 `fsmove`——跨卷自动 copy+remove，
/// 目标已存在就报错不覆盖（以前 `fs::copy` 会静默覆盖同名书）。
fn move_or_copy(src: &Path, dst: &Path, action: &str) -> Result<(), String> {
    if action == "copy" {
        bookshelf_core::copy_file(src, dst)
            .map(|_| ())
            .map_err(|e| format!("{e:#}"))
    } else {
        bookshelf_core::move_file(src, dst).map_err(|e| format!("{e:#}"))
    }
}

// B-07：整批回滚的结果。旧实现 `let _ = fs::rename(to, from)` 把错误全丢掉，
// 然后无条件告诉用户"已回滚"——文件被占用 / 只读 / 跨卷时实际只退回一部分。
#[derive(Debug)]
struct RollbackReport {
    /// 成功退回原名的路径
    done: Vec<String>,
    /// (想退回的路径, 失败原因)
    failed: Vec<(String, String)>,
}

impl RollbackReport {
    /// 拼给用户看的一句话。失败项要列出来，不能只说"已回滚"。
    fn describe(&self, cause: &str) -> String {
        if self.failed.is_empty() {
            return format!("重命名失败，已整批回滚 {} 本：{cause}", self.done.len());
        }
        let mut s = format!(
            "重命名失败；已退回 {} 本，**{} 本没退回去**（这些文件仍是改名后的名字，需手动处理）：{cause}",
            self.done.len(),
            self.failed.len()
        );
        for (p, why) in self.failed.iter().take(5) {
            s.push_str(&format!("\n· {p}：{why}"));
        }
        if self.failed.len() > 5 {
            s.push_str(&format!("\n· 其余 {} 本见操作日志", self.failed.len() - 5));
        }
        s
    }
}

fn rollback_renames(
    conn: &rusqlite::Connection,
    batch: &str,
    done: &[(String, PathBuf, PathBuf)],
) -> RollbackReport {
    let mut report = RollbackReport {
        done: Vec::new(),
        failed: Vec::new(),
    };
    // 逆序退：同名互换这类场景只有反过来走才不会互相覆盖
    for (key, from, to) in done.iter().rev() {
        match bookshelf_core::move_file(to, from) {
            Ok(()) => {
                report.done.push(from.display().to_string());
                if let Ok(mut map) = books().lock() {
                    if let Some(ent) = map.get_mut(key) {
                        ent.path = from.clone();
                    }
                }
            }
            Err(e) => report
                .failed
                .push((to.display().to_string(), format!("{e:#}"))),
        }
    }
    let level = if report.failed.is_empty() {
        "warn"
    } else {
        "error"
    };
    let _ = db::log_task(
        conn,
        level,
        "naming",
        None,
        &format!(
            "回滚（批次 {batch}）：退回 {} 本、没退回 {} 本",
            report.done.len(),
            report.failed.len()
        ),
    );
    report
}

// R8 B2：整理（改名/移动/复制）逐本记一条操作日志，失败也记，消息里带原因。
fn log_naming(
    conn: &rusqlite::Connection,
    batch: &str,
    row: &PreviewRow,
    action: &str,
    target: &Path,
    result: &str,
    message: Option<&str>,
) {
    // book_id 是外键，查不到这条书就不记（复制副本本来也不一定在库里）
    let Some(book_id) = db::id_by_key(conn, &row.key) else {
        return;
    };
    let tdir = target
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let tname = target
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let _ = db::log_item(
        conn,
        &db::ItemLog {
            book_id,
            source_path: &row.original_path,
            target_dir: &tdir,
            target_name: &tname,
            target_path: &target.to_string_lossy(),
            action,
            result,
            message,
            batch_id: batch,
        },
    );
}

fn file_undo_item(row: &PreviewRow, action: &str) -> Result<Option<FileUndoItem>, String> {
    if row.status == "blocked" || row.proposed_path.is_empty() {
        return Ok(None);
    }
    if action == "rename" && row.proposed_path.eq_ignore_ascii_case(&row.original_path) {
        return Ok(None);
    }
    let old = Path::new(&row.original_path);
    let new = match action {
        "rename" => old
            .parent()
            .ok_or_else(|| "源文件没有父目录".to_string())
            .and_then(|p| bookshelf_core::ensure_within(p, Path::new(&row.proposed_path)))?,
        _ => fence_target(Path::new(&row.proposed_path))?,
    };
    let full_hash = if action == "copy" {
        Some(
            hash::full_md5(old)
                .map_err(|e| format!("复制前校验源文件失败（{}）：{e:#}", old.display()))?,
        )
    } else {
        None
    };
    Ok(Some(FileUndoItem {
        key: row.key.clone(),
        from: row.original_path.clone(),
        to: new.to_string_lossy().to_string(),
        action: action.to_string(),
        full_hash,
    }))
}

fn save_file_undo(
    conn: &rusqlite::Connection,
    keys: &[String],
    items: &[FileUndoItem],
) -> Result<Vec<batch::BookSnapshot>, String> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let snaps = batch::snapshot(conn, keys).map_err(|e| format!("批次快照失败: {e:#}"))?;
    save_undo(&UndoAction::Composite(vec![
        UndoAction::Db(snaps.clone()),
        UndoAction::Files(items.to_vec()),
    ]))?;
    Ok(snaps)
}

/// 操作结束后只保留真实成功的文件步骤，继续使用操作前的数据库快照。
fn rewrite_completed_file_undo(
    snaps: Vec<batch::BookSnapshot>,
    items: Vec<FileUndoItem>,
) -> Result<(), String> {
    if items.is_empty() {
        return clear_undo_at(&undo_file());
    }
    save_undo(&UndoAction::Composite(vec![
        UndoAction::Db(snaps),
        UndoAction::Files(items),
    ]))
}

/// R6-02 执行整理：rename 原地改、move 归档、copy 归档。
/// 先动文件再写库；rename 整批失败会回滚已改的文件。
#[tauri::command]
fn naming_apply(
    template: String,
    keys: Vec<String>,
    action: String,
    root: String,
    base: String,
    layout: String,
    volume_style: Option<String>,
) -> Result<NamingApplyResult, String> {
    let action = action.as_str();
    if !matches!(action, "rename" | "move" | "copy") {
        return Err("未知操作".into());
    }
    let rules = naming_rules(volume_style);
    let items = naming_items(keys.clone(), 200)?;
    if items.is_empty() {
        return Err("没有可处理的书籍".into());
    }
    // R8 A3：归档根是用户手输的路径——先规范化成一棵明确的目录树，再登记为授权根。
    // 不存在就建出来（用户既然输入了就是想要这个目录）。
    let archive_root: Option<PathBuf> = if action == "rename" {
        None
    } else {
        let r = bookshelf_core::checked_dir(&root, "归档根目录")?;
        std::fs::create_dir_all(&r)
            .map_err(|e| format!("归档根目录建不出来（{}）：{e:#}", r.display()))?;
        register_root(&r);
        Some(r)
    };
    // 基准目录只参与算相对结构，同样是用户输入，必须绝对且在授权范围内
    let base_path: PathBuf = if base.trim().is_empty() {
        PathBuf::new()
    } else {
        bookshelf_core::checked_dir(&base, "基准目录")?
    };
    let base_path = base_path.as_path();
    let reserved = if action == "rename" {
        disk_names(
            items
                .iter()
                .filter_map(|it| Path::new(&it.path).parent().map(|p| p.to_path_buf()))
                .collect::<HashSet<_>>(),
        )
    } else {
        let root_path = archive_root.as_deref().unwrap_or(Path::new(""));
        let first = archive_preview_names(
            &template,
            &items,
            &rules,
            root_path,
            base_path,
            &layout,
            &HashSet::new(),
        );
        let dirs: HashSet<PathBuf> = first
            .iter()
            .filter(|r| !r.proposed_path.is_empty())
            .filter_map(|r| {
                Path::new(&r.proposed_path)
                    .parent()
                    .map(|p| p.to_path_buf())
            })
            .collect();
        disk_names(dirs)
    };

    // 原地重命名要排除本批自己的源文件，否则“名字没变”也会被判冲突
    let rows = if action == "rename" {
        let mut cleaned = reserved.clone();
        for it in &items {
            cleaned.remove(&it.path.to_lowercase());
        }
        preview_names(&template, &items, &rules, &cleaned)
    } else {
        let root_path = archive_root.as_deref().unwrap_or(Path::new(""));
        archive_preview_names(
            &template, &items, &rules, root_path, base_path, &layout, &reserved,
        )
    };

    let target_db = library_db();
    if !target_db.exists() {
        return Err("库不存在".into());
    }
    let conn = db::open_readwrite(&target_db).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut undo_items = Vec::new();
    for row in &rows {
        if let Some(item) = file_undo_item(row, action)? {
            undo_items.push(item);
        }
    }
    let undo_snaps = save_file_undo(&conn, &keys, &undo_items)?;

    let mut result = NamingApplyResult {
        action: action.to_string(),
        done: 0,
        skipped: 0,
        failed: 0,
        errors: Vec::new(),
        batch: action == "rename",
    };
    let mut done_ops: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let batch_id = db::new_batch_id();
    for row in &rows {
        let old = Path::new(&row.original_path);
        if row.status == "blocked" || row.proposed_path.is_empty() {
            result.failed += 1;
            let msg = format!("{}：{}", row.original_name, row.message);
            log_naming(
                &conn,
                &batch_id,
                row,
                action,
                old,
                "failed",
                Some(&row.message),
            );
            result.errors.push(msg);
            continue;
        }
        if action == "rename" && row.proposed_path.eq_ignore_ascii_case(&row.original_path) {
            result.skipped += 1;
            log_naming(
                &conn,
                &batch_id,
                row,
                action,
                old,
                "skipped",
                Some("名字没变"),
            );
            continue;
        }
        // R8 A3：新路径由模板 + 用户输入的根目录拼出来，落地前必须确认没跑出授权目录。
        // 改名只允许在同一目录内；移动/复制允许跑到归档根。
        let fenced = match action {
            "rename" => old
                .parent()
                .ok_or_else(|| "源文件没有父目录".to_string())
                .and_then(|p| bookshelf_core::ensure_within(p, Path::new(&row.proposed_path))),
            _ => fence_target(Path::new(&row.proposed_path)),
        };
        let new = match fenced {
            Ok(p) => p,
            Err(e) => {
                result.failed += 1;
                log_naming(&conn, &batch_id, row, action, old, "failed", Some(&e));
                result.errors.push(format!("{}：{e}", row.original_name));
                continue;
            }
        };
        let new = new.as_path();
        if let Err(e) = move_or_copy(old, new, action) {
            result.failed += 1;
            log_naming(&conn, &batch_id, row, action, new, "failed", Some(&e));
            result.errors.push(format!("{}：{e}", row.original_name));
            if action == "rename" {
                // 原地改名按 1.1.7 语义整批回滚。
                // B-07：回滚本身也会失败（文件被占用 / 只读 / 被别处挪走），以前用
                // `let _ = fs::rename(..)` 丢掉错误再无条件说"已回滚"，用户以为全回去了。
                // 现在逐条收错误、走跨卷可用的 move_file，并把结果如实报出来。
                let rb = rollback_renames(&conn, &batch_id, &done_ops);
                return Err(rb.describe(&e));
            }
            continue;
        }
        done_ops.push((row.key.clone(), old.to_path_buf(), new.to_path_buf()));
        result.done += 1;
        log_naming(&conn, &batch_id, row, action, new, "ok", None);
    }

    for (key, old, new) in &done_ops {
        // 复制只是导出副本，书库仍指向原文件；只有改名 / 移动才需要同步路径
        if action == "copy" {
            continue;
        }
        if let Err(e) = db::update_file_path(&conn, &old.to_string_lossy(), &new.to_string_lossy())
        {
            result.failed += 1;
            result
                .errors
                .push(format!("{}：写库失败 {e}", new.display()));
            continue;
        }
        if let Ok(mut map) = books().lock() {
            if let Some(ent) = map.get_mut(key) {
                ent.path = new.clone();
            }
        }
    }
    let succeeded: HashSet<(String, String)> = done_ops
        .iter()
        .map(|(_, old, new)| {
            (
                old.to_string_lossy().to_string(),
                new.to_string_lossy().to_string(),
            )
        })
        .collect();
    let completed: Vec<FileUndoItem> = undo_items
        .iter()
        .filter(|item| succeeded.contains(&(item.from.clone(), item.to.clone())))
        .cloned()
        .collect();
    if !undo_items.is_empty() {
        let _ = rewrite_completed_file_undo(undo_snaps, completed);
    }
    let _ = db::log_task(
        &conn,
        if result.failed > 0 { "warn" } else { "info" },
        "naming",
        None,
        &format!(
            "{}：成功 {}、跳过 {}、失败 {}（批次 {batch_id}）",
            match action {
                "rename" => "原地改名",
                "move" => "移动到归档",
                _ => "复制到归档",
            },
            result.done,
            result.skipped,
            result.failed
        ),
    );
    Ok(result)
}

/// R6-01 命名模板预览：按 key 取详情，按模板渲染新文件名，遇到盘上/本批重名自动加序号。
#[tauri::command]
fn naming_preview(
    template: String,
    keys: Vec<String>,
    limit: Option<usize>,
    volume_style: Option<String>,
) -> Result<Vec<PreviewRow>, String> {
    let rules = naming_rules(volume_style);
    let items = naming_items(keys, limit.unwrap_or(30).min(200))?;
    let reserved = disk_names(
        items
            .iter()
            .filter_map(|it| Path::new(&it.path).parent().map(|p| p.to_path_buf()))
            .collect::<HashSet<_>>(),
    );
    Ok(preview_names(&template, &items, &rules, &reserved))
}

fn main() {
    // 0.2.10：启动耗时计时；每一步做完记一行（累计毫秒），卡住时日志停在卡住的那一步之前。
    let boot_t0 = std::time::Instant::now();
    macro_rules! boot_step {
        ($name:expr) => {
            startup_log(&format!("{} {}ms", $name, boot_t0.elapsed().as_millis()));
        };
    }
    // 0.2.9：最早解析数据目录并写环境变量，先于任何 data_dir() 调用（default_root 就用了）。
    resolve_data_dir();
    boot_step!("resolve_data_dir");
    // 0.2.10：解析结果固化进 OnceLock，app_info 直接读；刷新后前端不再重新解析。
    let _ = init_resolved_paths();
    boot_step!("init_resolved_paths");
    let root = default_root();
    // 全新安装（数据目录里还没有库）时先把表建好，否则第一次扫描会撞 no such table: books
    ensure_library_schema();
    boot_step!("ensure_library_schema");
    // 0.1.74：v9 迁移已把 app_settings 里的旧目录灌进 library_roots，
    // 这里再补 last-root.txt / --root= 的兜底（表非空时不覆盖用户命名）。
    bootstrap_roots(&root);
    boot_step!("bootstrap_roots");
    // 0.1.83：书库配置镜像到 %APPDATA%\BookShelf\config.json（不随安装包走）
    write_app_config(&root);
    boot_step!("write_app_config");
    // 0.1.73：v8 迁移在这里就跑掉（补 app_settings.updated_at + 播种 device_id），
    // 保证注入脚本与随后所有命令都看到同一版结构。
    let init_script = settings_init_script();
    boot_step!("settings_init_script");
    // R7 B4-03：`--open=<文件>` 或文件关联直接传来的路径，先入库并暂存，前端取走后直接打开
    if let Some(p) = open_from_args() {
        match import_file_inner(Path::new(&p)) {
            Ok(r) => {
                *pending_open_slot()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(r)
            }
            Err(e) => {
                eprintln!("[open] {p} 导入失败: {e}");
                *pending_open_error_slot()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
        }
    }
    // 启动就把阅读位置从库 / 老的 JSON 载进来，顺带对齐库里的阅读状态
    positions();
    boot_step!("positions");
    startup_log("BOOT");
    tauri::Builder::default()
        // 0.1.73：设置 hydrate 必须在 boot.js 之前跑完，否则 app.js 顶层那些
        // 同步 localStorage.getItem 拿到的还是旧值。plugin 的 js_init_script
        // 会注入到**所有**窗口（含阅读窗口），且先于页面任何脚本执行。
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("bookshelf-settings-hydrate")
                .js_init_script(init_script)
                .build(),
        )
        // 已经在跑的时候双击第二个文件：不再开新窗口，转给已有窗口打开
        // 0.1.71：选目录用（原生目录选择框，支持多选 / 跨盘）
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // 0.2.10：主窗口改为代码显式创建（conf 里 windows 置空），
            // 以便调试钩子（BOOKSHELF_WEBVIEW2_ARGS）能给主窗口也注入 WebView2 参数（CDP 远程调试）。
            // 0.2.11：最小尺寸 1100×750 → 960×600 → 900×560，1366×768（125% 缩放下逻辑宽约 1093）
            // 的笔记本也能完整显示底部；初始尺寸按主显示器逻辑尺寸钳制（见 clamped_initial_size）。
            let (init_w, init_h) = clamped_initial_size(app);
            let mut main_builder =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("书格 BookShelf")
                    .inner_size(init_w, init_h)
                    .min_inner_size(900.0, 560.0)
                    .resizable(true)
                    .maximizable(true)
                    .minimizable(true)
                    .closable(true)
                    .fullscreen(false)
                    .center();
            #[cfg(target_os = "windows")]
            {
                main_builder = main_builder.browser_accelerator_keys(false);
                if let Some(args) = debug_webview_args() {
                    main_builder = main_builder.additional_browser_args(&args);
                }
            }
            // 0.2.10：主窗口 WebView2 创建与首页加载完成的时间点（见 startup_log）
            main_builder = main_builder.on_page_load(|_url, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    startup_log("page_loaded");
                }
            });
            let window_t0 = std::time::Instant::now();
            let main = main_builder.build()?;
            startup_log(&format!(
                "window_built {}ms",
                window_t0.elapsed().as_millis()
            ));
            // 0.2.11：主窗口原生背景与页面底色一致（#f6f4ef），拖拽缩放时不露黑底
            apply_opaque_background(&main, tauri::window::Color(0xf6, 0xf4, 0xef, 0xff));

            // 0.1.72：书库窗口的 ✕ 不再连带关掉正在读的书。
            // 只要还有阅读窗口，就把书库 hide() 掉；阅读窗口的「← 书库」
            // 会 focus_main 把它 show 回来。
            let handle = app.handle().clone();
            let label = main.label().to_string();
            main.on_window_event(move |ev| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
                    let has_reader = handle
                        .webview_windows()
                        .keys()
                        .any(|k| k == "reader" || k.starts_with("reader-"));
                    if has_reader {
                        api.prevent_close();
                        if let Some(w) = handle.get_webview_window(&label) {
                            let _ = w.hide();
                        }
                    }
                }
            });
            Ok(())
        })
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            use tauri::{Emitter, Manager};
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
            let Some(p) = argv
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-') && Path::new(a).is_file())
                .cloned()
            else {
                return;
            };
            match import_file_inner(Path::new(&p)) {
                Ok(r) => {
                    if app.emit("open-file", &r).is_err() {
                        eprintln!("[open] 事件发不出去，前端可能还没就绪");
                    }
                }
                Err(e) => {
                    eprintln!("[open] {p} 导入失败: {e}");
                    if app.emit("open-file-error", &e).is_err() {
                        eprintln!("[open] 错误事件发不出去");
                    }
                }
            }
        }))
        .manage(root.clone())
        // 0.1.79：封面/PDF 这些协议请求会去解析几十 MB 的大书。以前用同步注册，
        // 处理器跑在主线程，导入一整个多格式大文件夹后首屏几十张封面同时取，
        // 主线程被串行解析堵死（Windows 显示「未响应」）。这里改成异步注册，
        // 处理全丢到阻塞线程池，界面始终能响应。
        .register_asynchronous_uri_scheme_protocol("bookshelf", |_ctx, request, responder| {
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(handle_protocol(&request));
            });
        })
        .invoke_handler(tauri::generate_handler![
            open_library,
            fill_covers,
            cover_queue_start,
            cover_ensure,
            read_book_bytes,
            read_book_bytes_binary,
            save_pdf_pages,
            set_pdf_cover,
            library_facets,
            library_books,
            format_specs,
            book_detail,
            fetch_metadata,
            apply_fetched_metadata,
            save_metadata,
            save_cover,
            write_epub_metadata,
            normalize_library,
            clean_library,
            restore_original_meta,
            assoc::file_assoc_list,
            assoc::file_assoc_set,
            assoc::file_assoc_recommended,
            assoc::file_assoc_clear_all,
            assoc::file_assoc_refresh_icons,
            assoc::file_assoc_portable,
            batch_state,
            batch_favorite,
            batch_archive,
            batch_toread,
            batch_tags,
            batch_trash,
            category_list,
            set_category,
            rename_category,
            delete_category,
            reveal_in_folder,
            dup_scan,
            dup_scan_cancel,
            dup_trash,
            trash_list,
            trash_count,
            trash_restore,
            trash_purge,
            trash_empty,
            backup_config_get,
            backup_config_set,
            backup_list,
            backup_create,
            backup_delete,
            backup_prune_old,
            backup_auto_check,
            backup_restore,
            settings_get_all,
            settings_set_many,
            settings_sync_info,
            maintenance_check,
            maintenance_reindex,
            maintenance_cache_stats,
            maintenance_cache_clean,
            maintenance_clean_thumbs,
            batch_undo,
            batch_undo_available,
            scan_books,
            scan_roots,
            pick_folders,
            roots_list,
            roots_add,
            roots_add_many,
            roots_rename,
            roots_remove,
            roots_set_default,
            create_library_root,
            migrate_library_root,
            facet_rename,
            batch_set_field,
            remove_from_library,
            search_index_status,
            search_index_batch,
            search_index_book,
            search_rebuild_index,
            search_index_cancel,
            search_library_fulltext,
            tts::tts_synthesize,
            translate::translate_text,
            translate::dict_list,
            translate::dict_import,
            translate::dict_pick_file,
            translate::dict_delete,
            translate::dict_toggle,
            translate::dict_lookup,
            translate::dict_seed_builtin,
            translate::dict_reset_builtin,
            translate::dict_catalog,
            translate::dict_download,
            translate::dict_download_cancel,
            purge_local_files,
            pick_backup_file,
            backup_restore_external,
            backup_open_dir,
            app_version,
            check_update,
            open_external_url,
            migration_status,
            migration_skip,
            migrate_data_dir,
            data_dir_recognize,
            data_dir_switch,
            data_dir_open_dir,
            data_dir_usage,
            export_selective_package,
            import_selective_package,
            scan_copyright,
            apply_copyright,
            archive_import_preview,
            archive_import_apply,
            warm_thumbs,
            rescan_library,
            import_file,
            pick_files,
            import_pasted_text,
            scan_import_paths,
            extract_import_metadata_batch,
            import_staging_items,
            pick_files_paths,
            import_stage_paste,
            recent_opens,
            recent_clear,
            pending_open,
            pending_open_error,
            open_book,
            book_body,
            save_position,
            log_reading_session,
            stats_overview,
            add_bookmark,
            list_bookmarks,
            delete_bookmark,
            bookmark_counts,
            update_bookmark_note,
            export_notes,
            notes_overview,
            export_notes_all,
            book_prefs_get,
            book_prefs_set,
            book_prefs_clear,
            app_info,
            naming_preview,
            naming_archive_preview,
            naming_apply,
            set_immersive,
            set_fullscreen,
            minimize_window,
            toggle_maximize_window,
            open_reader_window,
            close_window,
            focus_main,
            save_window_geom,
            reading_pace,
            book_reading_stats
        ])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 失败");
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    // B-01：首次扫描必须落库，且覆盖所有支持格式（以前只认 epub、结果只放内存）
    #[test]
    fn first_scan_persists_all_formats() {
        let base = std::env::temp_dir().join(format!("bs-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = base.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("a.epub"), vec![0x50u8; 4096]).unwrap();
        std::fs::write(lib.join("b.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
        std::fs::write(lib.join("c.txt"), "正文".as_bytes()).unwrap();
        let db_path = base.join("library.db");

        let cards = scan_books_at(lib.display().to_string(), &db_path).unwrap();
        assert_eq!(cards.len(), 3, "epub / pdf / txt 三种格式都要入库");
        assert!(db_path.exists(), "扫描必须把库建出来");
        let conn = db::open_readonly(&db_path).unwrap();
        assert_eq!(
            db::book_count(&conn).unwrap(),
            3,
            "首次扫描要写进 library.db"
        );

        // 再扫一次：没变的书不该被重复插入
        let again = scan_books_at(lib.display().to_string(), &db_path).unwrap();
        assert_eq!(again.len(), 3, "重复扫描不该让书翻倍");

        // 换一种写法（正斜杠 + 小写盘符）再扫：还是 3 本（B-02）
        let alt = bookshelf_core::platform::norm_key(&lib.display().to_string())
            .to_lowercase()
            .replace('\\', "/");
        let third = scan_books_at(alt, &db_path).unwrap();
        assert_eq!(third.len(), 3, "换个路径写法不该变成 6 本");

        let _ = std::fs::remove_dir_all(&base);
    }

    // B-07：回滚失败必须报出来，不能只回退一部分却说"已回滚"
    #[test]
    fn rollback_reports_failed_items() {
        let base = std::env::temp_dir().join(format!("bs-rb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let conn = db::open_readwrite_create(&base.join("test.db")).unwrap();
        // 两本已经"改好名"的文件：旧名1 → 新名1、旧名2 → 新名2
        // （注意 Windows 文件名不区分大小写，A.epub 与 a.epub 是同一个文件，不能用）
        let ok_a = base.join("新名1.epub");
        let ok_b = base.join("新名2.epub");
        std::fs::write(&ok_a, b"a").unwrap();
        std::fs::write(&ok_b, b"b").unwrap();
        let done = vec![
            ("k1".to_string(), base.join("旧名1.epub"), ok_a.clone()),
            ("k2".to_string(), base.join("旧名2.epub"), ok_b.clone()),
        ];
        // 制造一次注定失败的回滚：第二本的目标文件被人删掉了
        std::fs::remove_file(&ok_b).unwrap();

        let rb = rollback_renames(&conn, "test-batch", &done);
        assert_eq!(
            rb.done.len(),
            1,
            "成功退回 1 本：{:?} 失败：{:?}",
            rb.done,
            rb.failed
        );
        assert_eq!(rb.failed.len(), 1, "失败 1 本必须记下来");
        assert!(
            std::fs::read(base.join("旧名1.epub")).is_ok(),
            "旧名1.epub 应已退回原名"
        );
        let msg = rb.describe("改名失败");
        assert!(msg.contains("1 本没退回去"), "文案要说明没退回去：{msg}");

        let _ = std::fs::remove_dir_all(&base);
    }
}

// ---------------------------------------------------------------- 0.1.78 元数据优先 / 删除 / 归档导入
//
// 方案 v2 第 3 步。三条原则：
//  * 「从书库移除」只删 DB 行，磁盘文件一根手指都不碰；
//  * 「彻底删除」不进撤销栈，逐条列真实路径，删文件失败的行保留在库里；
//  * 「导入即归档」预览 / 复制或移动 / 校验 / 可选删源 / 更新 file_path 全在后端，
//    复用 R6-02 的命名预览与 fsmove，不另写一套文件操作。

fn book_paths(keys: &[String]) -> Result<Vec<(String, String)>, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Err("库不存在".into());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut out = Vec::new();
    for key in keys {
        let p: Option<String> = conn
            .query_row(
                "SELECT file_path FROM books WHERE quick_hash = ?1",
                [key],
                |r| r.get(0),
            )
            .ok();
        if let Some(p) = p {
            out.push((key.clone(), p));
        }
    }
    Ok(out)
}

fn forget_books(keys: &[String]) {
    for key in keys {
        invalidate_thumb(key);
        if let Ok(mut map) = books().lock() {
            map.remove(key);
        }
    }
}

#[derive(Debug, Serialize)]
struct RemoveReport {
    count: usize,
    paths: Vec<String>,
}

/// 从书库移除：只删记录，文件留在盘上，下次扫描会重新入库。不写撤销栈。
#[tauri::command]
fn remove_from_library(keys: Vec<String>) -> Result<RemoveReport, String> {
    let pairs = book_paths(&keys)?;
    let mut conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let count = db::remove_books(&mut conn, &keys).map_err(|e| format!("移除失败: {e:#}"))?;
    let _ = db::log_task(
        &conn,
        "info",
        "remove_from_library",
        None,
        &format!("从书库移除 {count} 本（磁盘文件保留）"),
    );
    let paths = pairs.into_iter().map(|(_, p)| p).collect();
    forget_books(&keys);
    Ok(RemoveReport { count, paths })
}

// ---------------------------------------------------------------- 0.2.12 书库级全文搜索
//
// `book_text` 存纯文本真源，`book_fts` 是 FTS5 trigram 派生索引（core::fulltext）。
// 建索引一律放 `spawn_blocking`，按批（默认 24 本）跑，不占主线程；搜索只读打开。

/// 一本书的建索引结果（给前端「正在索引《xx》」用）。
#[derive(Debug, Clone, Serialize)]
struct FullTextIndexItem {
    key: String,
    title: String,
    chars: i64,
    /// 抽不出正文时的原因（PDF / 漫画不进待建列表，这里一般是文件损坏、编码异常）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
}

#[derive(Debug, Default, Serialize)]
struct FullTextIndexReport {
    indexed: usize,
    /// 入库了但正文为空
    empty: usize,
    failed: usize,
    /// 本轮结束后还剩多少本没建
    remaining: i64,
    ms: u128,
    items: Vec<FullTextIndexItem>,
}

/// 给一本书抽正文并写索引；返回 (字符数, 失败原因)。
fn fulltext_index_one(
    conn: &rusqlite::Connection,
    bt: &mut bookshelf_core::fulltext::BookText,
) -> (i64, String) {
    let Some(entry) = resolve_entry(&bt.book_key) else {
        return (0, "找不到书籍文件路径".into());
    };
    let cache = parse_cache_dir(&bt.book_key);
    // 解析器对坏书可能 panic（越界 / 解码断言）：接住它，记原因跳过，别让整条后台队列死掉
    let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bookshelf_core::fulltext::extract_text(&entry.path, &cache)
    }));
    match extracted {
        Ok(Ok(text)) => {
            let chars = text.chars().count() as i64;
            bt.text = text;
            if let Err(e) = bookshelf_core::fulltext::index_book(conn, bt) {
                return (0, format!("写入索引失败: {e:#}"));
            }
            (chars, String::new())
        }
        Ok(Err(e)) => {
            // 解析失败也落一行空正文，避免每批都重试同一本坏书；原因随报告返回
            bt.text = String::new();
            if let Err(e2) = bookshelf_core::fulltext::index_book(conn, bt) {
                return (0, format!("写入索引失败: {e2:#}"));
            }
            (0, format!("{e:#}"))
        }
        Err(_) => {
            bt.text = String::new();
            if let Err(e2) = bookshelf_core::fulltext::index_book(conn, bt) {
                return (0, format!("写入索引失败: {e2:#}"));
            }
            (0, "解析器崩溃（panic），已跳过".into())
        }
    }
}

fn fulltext_index_batch_at(
    db_path: &std::path::Path,
    limit: usize,
) -> Result<FullTextIndexReport, String> {
    let t0 = std::time::Instant::now();
    let mut report = FullTextIndexReport::default();
    if !db_path.exists() {
        return Ok(report);
    }
    let conn = db::open_readwrite(db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut batch = bookshelf_core::fulltext::pending(&conn, limit)
        .map_err(|e| format!("读待建索引失败: {e:#}"))?;
    for bt in batch.iter_mut() {
        let (chars, note) = fulltext_index_one(&conn, bt);
        if !note.is_empty() {
            report.failed += 1;
        } else if chars == 0 {
            report.empty += 1;
        } else {
            report.indexed += 1;
        }
        report.items.push(FullTextIndexItem {
            key: bt.book_key.clone(),
            title: bt.title.clone(),
            chars,
            note,
        });
    }
    report.remaining = bookshelf_core::fulltext::status(&conn)
        .map_err(|e| format!("读索引状态失败: {e:#}"))?
        .pending;
    report.ms = t0.elapsed().as_millis();
    let _ = db::log_task(
        &conn,
        "info",
        "search_index_batch",
        None,
        &format!(
            "全文索引：成功 {} / 空 {} / 失败 {} / 剩余 {}（{} ms）",
            report.indexed, report.empty, report.failed, report.remaining, report.ms
        ),
    );
    Ok(report)
}

/// 后台把剩下的书全部建完：扫描 / 导入新书后 fire-and-forget 调用，一批 24 本，批间让出线程。
fn fulltext_index_all_quietly() {
    let db_path = library_db();
    let mut errors = 0u32;
    for _ in 0..500 {
        let r = match fulltext_index_batch_at(&db_path, 24) {
            Ok(r) => r,
            Err(_) => {
                // 多半是「数据库被占用」：等一下再试，连续 3 次才放弃
                errors += 1;
                if errors >= 3 {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(600));
                continue;
            }
        };
        errors = 0;
        if r.remaining <= 0 || r.items.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
}

#[tauri::command]
fn search_index_status() -> Result<bookshelf_core::fulltext::IndexStatus, String> {
    let db_path = library_db();
    if !db_path.exists() {
        return Ok(Default::default());
    }
    let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
    bookshelf_core::fulltext::status(&conn).map_err(|e| format!("读索引状态失败: {e:#}"))
}

#[tauri::command]
async fn search_index_batch(limit: Option<usize>) -> Result<FullTextIndexReport, String> {
    let db_path = library_db();
    let limit = limit.unwrap_or(24).clamp(1, 64);
    tauri::async_runtime::spawn_blocking(move || fulltext_index_batch_at(&db_path, limit))
        .await
        .map_err(|e| format!("索引线程失败: {e:#}"))?
}

/// 给指定的一本书（重新）建索引，不走待建列表。
#[tauri::command]
async fn search_index_book(key: String) -> Result<FullTextIndexReport, String> {
    let db_path = library_db();
    tauri::async_runtime::spawn_blocking(move || {
        use rusqlite::OptionalExtension;
        let mut report = FullTextIndexReport::default();
        if !db_path.exists() {
            return Ok(report);
        }
        let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
        let mut bt = conn
            .query_row(
                "SELECT quick_hash, COALESCE(title, ''), COALESCE(author_raw, '') FROM books WHERE quick_hash = ?1",
                [&key],
                |r| {
                    Ok(bookshelf_core::fulltext::BookText {
                        book_key: r.get(0)?,
                        title: r.get(1)?,
                        author: r.get(2)?,
                        text: String::new(),
                    })
                },
            )
            .optional()
            .map_err(|e| format!("查书失败: {e:#}"))?
            .ok_or_else(|| format!("未登记的书: {key}"))?;
        let (chars, note) = fulltext_index_one(&conn, &mut bt);
        if !note.is_empty() {
            report.failed = 1;
        } else if chars == 0 {
            report.empty = 1;
        } else {
            report.indexed = 1;
        }
        report.items.push(FullTextIndexItem { key: bt.book_key.clone(), title: bt.title.clone(), chars, note });
        report.remaining = bookshelf_core::fulltext::status(&conn).map_err(|e| format!("读索引状态失败: {e:#}"))?.pending;
        Ok(report)
    })
    .await
    .map_err(|e| format!("索引线程失败: {e:#}"))?
}

/// 全文索引后台任务状态：当前是否有重建/建索引任务在跑，及其 job_id。
static FT_INDEX_CANCEL: AtomicBool = AtomicBool::new(false);
static FT_INDEX_JOB: Mutex<Option<u64>> = Mutex::new(None);
static FT_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

fn ft_job_id() -> u64 {
    FT_JOB_SEQ.fetch_add(1, Ordering::SeqCst)
}

/// 请求取消正在进行的后台建索引 / 重建。worker 每批检查一次，取消后保留已完成部分。
#[tauri::command]
fn search_index_cancel() {
    FT_INDEX_CANCEL.store(true, Ordering::SeqCst);
}

/// 重建：立即返回 job_id，真正的清空 + 逐批重建放到后台 worker 里跑，
/// 进度经 `search-index-progress` 事件推给前端（`{ job_id, done, total, current, stage }`）。
///
/// 0.2.13：原来这里是「清空后同步循环到建完才 resolve」，前端 `await` 一直挂到结束，
/// 期间没有任何进度反馈、也无法取消；改为后台任务后前端立即拿到 job_id，可继续操作界面。
/// 清空重建才全表 DELETE（`clear_all` 内部先 `wal_checkpoint(PASSIVE)`），
/// 之后仍按 `book_key` 逐本短事务写入，不把整库锁住。
#[tauri::command]
async fn search_rebuild_index(app: tauri::AppHandle) -> Result<u64, String> {
    use tauri::Emitter;
    let job_id = ft_job_id();
    FT_INDEX_CANCEL.store(false, Ordering::SeqCst);
    *FT_INDEX_JOB
        .lock()
        .map_err(|_| "索引任务锁中毒".to_string())? = Some(job_id);

    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let t0 = std::time::Instant::now();
        // 清空 + 后台重建整段放 spawn_blocking，不占异步线程
        let emit_app = app2.clone();
        let outcome = tauri::async_runtime::spawn_blocking(move || {
            let db_path = library_db();
            if !db_path.exists() {
                return Ok((0, 0, 0, 0));
            }
            {
                let conn = db::open_readwrite(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
                bookshelf_core::fulltext::clear_all(&conn)
                    .map_err(|e| format!("清空索引失败: {e:#}"))?;
            }
            let mut indexed = 0usize;
            let mut empty = 0usize;
            let mut failed = 0usize;
            for batch_no in 0..2000u32 {
                if FT_INDEX_CANCEL.load(Ordering::SeqCst) {
                    break;
                }
                let r = fulltext_index_batch_at(&db_path, 24)?;
                indexed += r.indexed;
                empty += r.empty;
                failed += r.failed;
                let done = r.remaining <= 0 || r.items.is_empty();
                // 每批后把进度推给前端（done/total 用剩余量估算）
                let _ = emit_app.emit(
                    "search-index-progress",
                    serde_json::json!({
                        "job_id": job_id,
                        "stage": "running",
                        "done": indexed,
                        "total": indexed + r.remaining as usize,
                        "current": r.items.last().map(|i| i.title.clone()).unwrap_or_default(),
                        "batch": batch_no,
                    }),
                );
                if done {
                    break;
                }
                // 批间让出线程，也给取消留窗口
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Ok((indexed, empty, failed, 0))
        })
        .await;
        let outcome: Result<(usize, usize, usize, usize), String> = match outcome {
            Ok(o) => o,
            Err(e) => {
                let _ = app2.emit(
                    "search-index-progress",
                    serde_json::json!({
                        "job_id": job_id,
                        "stage": "error",
                        "error": format!("重建线程失败: {e:#}"),
                    }),
                );
                if let Ok(mut g) = FT_INDEX_JOB.lock() {
                    if *g == Some(job_id) {
                        *g = None;
                    }
                }
                return;
            }
        };

        match outcome {
            Ok((indexed, empty, failed, _)) => {
                let cancelled = FT_INDEX_CANCEL.load(Ordering::SeqCst);
                let _ = app2.emit(
                    "search-index-progress",
                    serde_json::json!({
                        "job_id": job_id,
                        "stage": if cancelled { "cancelled" } else { "done" },
                        "done": indexed,
                        "total": indexed,
                        "ms": t0.elapsed().as_millis(),
                        "indexed": indexed,
                        "empty": empty,
                        "failed": failed,
                    }),
                );
            }
            Err(e) => {
                let _ = app2.emit(
                    "search-index-progress",
                    serde_json::json!({
                        "job_id": job_id,
                        "stage": "error",
                        "error": e,
                    }),
                );
            }
        }
        if let Ok(mut g) = FT_INDEX_JOB.lock() {
            if *g == Some(job_id) {
                *g = None;
            }
        }
    });

    Ok(job_id)
}

/// 书库级全文搜索：≥3 字走 FTS5 trigram，2 字走 LIKE 回退；最多 200 条。
#[tauri::command]
async fn search_library_fulltext(
    query: String,
    limit: Option<i64>,
) -> Result<bookshelf_core::fulltext::SearchResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db_path = library_db();
        if !db_path.exists() {
            return Ok(bookshelf_core::fulltext::SearchResult {
                hits: Vec::new(),
                total: 0,
                has_more: false,
                mode: "none".into(),
                indexed: 0,
            });
        }
        let conn = db::open_readonly(&db_path).map_err(|e| format!("库打不开: {e:#}"))?;
        bookshelf_core::fulltext::search(&conn, &query, limit)
            .map_err(|e| format!("搜索失败: {e:#}"))
    })
    .await
    .map_err(|e| format!("搜索线程失败: {e:#}"))?
}

#[derive(Debug, Serialize)]
struct PurgeReport {
    removed_files: usize,
    removed_rows: usize,
    paths: Vec<String>,
    errors: Vec<String>,
}

/// 彻底删除本地文件：删盘上文件 + 删 DB 行。二次确认由前端弹窗负责；
/// 这里再做一层授权目录围栏，防止库里被写进奇怪路径时误删系统文件。
/// **不进撤销栈**（与回收站语义隔离），只往 task_log 留痕。
#[tauri::command]
fn purge_local_files(keys: Vec<String>) -> Result<PurgeReport, String> {
    let pairs = book_paths(&keys)?;
    let mut errors = Vec::new();
    let mut ok_keys = Vec::new();
    let mut paths = Vec::new();
    for (key, raw) in &pairs {
        let p = PathBuf::from(raw);
        if fence_target(&p).is_err() {
            errors.push(format!("路径不在授权书库目录内，已跳过：{raw}"));
            continue;
        }
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                errors.push(format!("删除失败（书仍留在库里）：{raw} · {e}"));
                continue;
            }
        }
        ok_keys.push(key.clone());
        paths.push(raw.clone());
    }
    let mut conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let removed_rows =
        db::remove_books(&mut conn, &ok_keys).map_err(|e| format!("删除记录失败: {e:#}"))?;
    let _ = db::log_task(
        &conn,
        "warn",
        "purge_local_files",
        None,
        &format!(
            "彻底删除 {} 个文件 / {} 条记录（不可撤销）",
            paths.len(),
            removed_rows
        ),
    );
    forget_books(&ok_keys);
    Ok(PurgeReport {
        removed_files: paths.len(),
        removed_rows,
        paths,
        errors,
    })
}

/// 选一个**外部**备份 zip（换机 / 迁移用），不走备份目录列表。
#[tauri::command]
async fn pick_backup_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("书格备份包", &["zip"])
            .blocking_pick_file()
    })
    .await
    .map_err(|e| format!("打开文件选择器失败: {e:#}"))?;
    Ok(picked
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string()))
}

/// 从外部 zip 恢复：先校验 manifest，复制进备份目录留一份，再走既有 restore
/// （它会自动给当前库做「恢复前备份」，并保住本机 device_id 不被覆盖）。
fn backup_restore_external_blocking(
    path: String,
) -> Result<bookshelf_core::backup::RestoreReport, String> {
    let zip = PathBuf::from(path.trim());
    if !zip.is_file() {
        return Err("备份文件不存在".into());
    }
    let meta = bookshelf_core::backup::read_meta(&zip)
        .map_err(|e| format!("不是有效的书格备份包：{e:#}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let orig = zip
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "backup.zip".into());
    let name = format!("external-{}-{}-{}", stamp, std::process::id(), orig);
    let dir = backup_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("备份目录建不出来: {e:#}"))?;
    let dest = dir.join(&name);
    std::fs::copy(&zip, &dest).map_err(|e| format!("备份包复制失败: {e:#}"))?;
    let report = bookshelf_core::backup::restore(&library_db(), &dir, &name)
        .map_err(|e| format!("恢复失败: {e:#}"))?;
    if let Ok(mut map) = books().lock() {
        map.clear();
    }
    if let Ok(mut t) = thumbs().lock() {
        t.clear();
    }
    clear_thumb_disk();
    *positions().lock().unwrap_or_else(|e| e.into_inner()) = load_positions();
    append_scan_log(serde_json::json!({
        "kind": "restore_external",
        "from": meta.file,
        "as": name,
        "books": report.books
    }));
    Ok(report)
}

#[tauri::command]
async fn backup_restore_external(
    path: String,
) -> Result<bookshelf_core::backup::RestoreReport, String> {
    tauri::async_runtime::spawn_blocking(move || backup_restore_external_blocking(path))
        .await
        .map_err(|e| format!("恢复失败: {e:#}"))?
}

// ---------------------------------------------------------------- 0.1.81 S3 更新与选择性同步

/// 运行时版本号：唯一来源为 Cargo 包版本（tauri.conf.json 不再写 version）。
#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// 请求 GitHub 最新正式 Release；当前版本取 Cargo 包版本，与 app_version 同源。
#[tauri::command]
async fn check_update() -> Result<bookshelf_core::update::UpdateStatus, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    tauri::async_runtime::spawn_blocking(move || {
        bookshelf_core::update::check(&current, bookshelf_core::update::REPO, 10)
    })
    .await
    .map_err(|e| format!("检查更新失败: {e:#}"))?
    .map_err(|e| format!("{e:#}"))
}

/// 只允许打开本项目 GitHub 仓库 / Issues / Releases 链接；不自动下载、不自动安装。
#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let u = url.trim();
    let repo = "https://github.com/zhengquanstudio/BookShelf";
    let releases = format!("{repo}/releases");
    let issues = format!("{repo}/issues");
    let allowed = u == repo
        || u == format!("{repo}/")
        || u == format!("{releases}/latest")
        || u.starts_with(&format!("{releases}/"))
        || u == issues
        || u.starts_with(&format!("{issues}/"));
    if !allowed {
        return Err("只允许打开书格 GitHub 仓库 / Issues / 发布页".into());
    }
    if u.chars().any(|c| c.is_control() || c == '"' || c == ' ') {
        return Err("链接不合法".into());
    }
    #[cfg(windows)]
    {
        // 走 url.dll，不经过 cmd，避免链接里的字符被当成命令分隔符
        assoc::hidden_command("rundll32")
            .args(["url.dll,FileProtocolHandler", u])
            .spawn()
            .map_err(|e| format!("打开链接失败: {e:#}"))?;
    }
    Ok(())
}

/// 选择性导出：用户选保存位置，再按三类数据打包。
#[tauri::command]
async fn export_selective_package(
    app: tauri::AppHandle,
    files: bool,
    progress: bool,
    notes: bool,
) -> Result<Option<bookshelf_core::transfer::TransferSummary>, String> {
    let parts = bookshelf_core::transfer::Parts {
        files,
        progress,
        notes,
    };
    if !parts.any() {
        return Err("至少要选择一类数据".into());
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let default_name = format!("书格-选择性导出-{stamp}.zip");
    let picked = tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        app.dialog()
            .file()
            .set_file_name(&default_name)
            .add_filter("书格选择性导出", &["zip"])
            .blocking_save_file()
    })
    .await
    .map_err(|e| format!("打开保存对话框失败: {e:#}"))?;
    let Some(out) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    let db = library_db();
    let device_id = db::open_readwrite(&db)
        .ok()
        .and_then(|c| bookshelf_core::settings::device_id(&c).ok())
        .unwrap_or_default();
    let summary = tauri::async_runtime::spawn_blocking(move || {
        bookshelf_core::transfer::export_selective(&db, &out, parts, &device_id)
    })
    .await
    .map_err(|e| format!("导出失败: {e:#}"))?
    .map_err(|e| format!("导出失败: {e:#}"))?;
    append_scan_log(serde_json::json!({
        "kind": "selective_export",
        "progress": summary.progress,
        "notes": summary.notes,
        "files": summary.files
    }));
    Ok(Some(summary))
}

/// 选择性导入：只应用勾选的部分；冲突双留并返回报告。
#[tauri::command]
async fn import_selective_package(
    path: String,
    files: bool,
    progress: bool,
    notes: bool,
) -> Result<bookshelf_core::transfer::ImportReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let zip = PathBuf::from(path.trim());
        if !zip.is_file() {
            return Err("备份文件不存在".into());
        }
        let report = bookshelf_core::transfer::import_selective(
            &library_db(),
            &zip,
            bookshelf_core::transfer::Parts {
                files,
                progress,
                notes,
            },
        )
        .map_err(|e| format!("导入失败: {e:#}"))?;
        if let Ok(mut map) = books().lock() {
            map.clear();
        }
        if let Ok(mut t) = thumbs().lock() {
            t.clear();
        }
        clear_thumb_disk();
        *positions().lock().unwrap_or_else(|e| e.into_inner()) = load_positions();
        append_scan_log(serde_json::json!({
            "kind": "selective_import",
            "progress": report.imported_progress,
            "notes": report.imported_notes,
            "files": report.imported_files,
            "conflicts": report.conflicts.len(),
            "unmatched": report.unmatched.len()
        }));
        Ok(report)
    })
    .await
    .map_err(|e| format!("导入失败: {e:#}"))?
}

/// 纯本地解析 EPUB 正文版权页 / CIP 页（不联网）。
#[tauri::command]
fn scan_copyright(key: String) -> Result<bookshelf_core::copyright::CopyrightInfo, String> {
    let (_, raw) = book_paths(std::slice::from_ref(&key))?
        .into_iter()
        .next()
        .ok_or_else(|| "库里没有这本书".to_string())?;
    let path = PathBuf::from(&raw);
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("epub") {
        return Err("只有 EPUB 能解析正文版权页".into());
    }
    bookshelf_core::copyright::scan_epub_copyright(&path).map_err(|e| format!("{e:#}"))
}

/// 把版权页抽到的字段写回库：只补空缺，来源升级为 copyright-page。
#[tauri::command]
fn apply_copyright(
    key: String,
    info: bookshelf_core::copyright::CopyrightInfo,
) -> Result<usize, String> {
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    db::apply_copyright_metadata(&conn, &key, &info).map_err(|e| format!("写回版权页失败: {e:#}"))
}

#[derive(Debug, Serialize)]
struct ArchiveImportRow {
    #[serde(flatten)]
    row: PreviewRow,
    confidence: f64,
    meta_source: Option<String>,
}

/// 归档预览：复用 R6-02 的目标命名，额外标出识别置信度。
/// 低置信度（< 60，通常是文件名兜底）一律 blocked，不许自动搬。
fn archive_import_rows(
    root: &Path,
    template: &str,
    keys: &[String],
    layout: &str,
) -> Result<Vec<(PreviewRow, f64, Option<String>)>, String> {
    let rules = NamingRules::default();
    let items = naming_items(keys.to_vec(), 200)?;
    let first = archive_preview_names(
        template,
        &items,
        &rules,
        root,
        Path::new(""),
        layout,
        &HashSet::new(),
    );
    let dirs: HashSet<PathBuf> = first
        .iter()
        .filter(|r| !r.proposed_path.is_empty())
        .filter_map(|r| {
            Path::new(&r.proposed_path)
                .parent()
                .map(|p| p.to_path_buf())
        })
        .collect();
    let reserved = disk_names(dirs);
    let rows = archive_preview_names(
        template,
        &items,
        &rules,
        root,
        Path::new(""),
        layout,
        &reserved,
    );
    let conn = db::open_readonly(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let mut out = Vec::new();
    for mut row in rows {
        let (conf, src): (f64, Option<String>) = conn
            .query_row(
                "SELECT COALESCE(confidence, 0), meta_source FROM books WHERE quick_hash = ?1",
                [&row.key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0.0, None));
        if conf < 60.0 && row.status != "blocked" {
            row.status = "blocked".into();
            row.message = format!(
                "识别置信度低（{conf:.0}），请先在元数据里补全书名/作者再归档；{}",
                row.message
            );
        }
        out.push((row, conf, src));
    }
    Ok(out)
}

#[tauri::command]
fn archive_import_preview(
    root: String,
    template: String,
    keys: Vec<String>,
    layout: Option<String>,
) -> Result<Vec<ArchiveImportRow>, String> {
    let root = root.trim();
    if root.is_empty() {
        return Err("请先填归档目录".into());
    }
    let layout = layout.unwrap_or_else(|| "flat".into());
    let rows = archive_import_rows(Path::new(root), &template, &keys, &layout)?;
    Ok(rows
        .into_iter()
        .map(|(row, confidence, meta_source)| ArchiveImportRow {
            row,
            confidence,
            meta_source,
        })
        .collect())
}

#[derive(Debug, Serialize)]
struct ArchiveImportResult {
    done: usize,
    skipped: usize,
    failed: usize,
    paths: Vec<String>,
    errors: Vec<String>,
}

/// 执行「导入即归档」：复制或移动 → 校验新文件 → 可选删源 → 同步 file_path。
/// 删源默认关闭，且只有 copy 模式 + 校验成功后才允许；move 天然删源。
#[tauri::command]
fn archive_import_apply(
    root: String,
    template: String,
    keys: Vec<String>,
    layout: Option<String>,
    mode: String,
    delete_source: bool,
) -> Result<ArchiveImportResult, String> {
    if !matches!(mode.as_str(), "copy" | "move") {
        return Err("未知归档方式".into());
    }
    let archive_root = bookshelf_core::checked_dir(root.trim(), "归档目录")?;
    std::fs::create_dir_all(&archive_root).map_err(|e| format!("归档目录建不出来：{e:#}"))?;
    register_root(&archive_root);
    let layout = layout.unwrap_or_else(|| "flat".into());
    let rows = archive_import_rows(&archive_root, &template, &keys, &layout)?;
    let conn = db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))?;
    let undo_action = if mode == "move" || delete_source {
        "move"
    } else {
        "copy"
    };
    let mut undo_items = Vec::new();
    for (row, _, _) in &rows {
        if fence_target(Path::new(&row.original_path)).is_ok() {
            if let Some(item) = file_undo_item(row, undo_action)? {
                undo_items.push(item);
            }
        }
    }
    let undo_snaps = save_file_undo(&conn, &keys, &undo_items)?;
    let batch_id = db::new_batch_id();
    let mut result = ArchiveImportResult {
        done: 0,
        skipped: 0,
        failed: 0,
        paths: Vec::new(),
        errors: Vec::new(),
    };
    let mut completed_undo: Vec<FileUndoItem> = Vec::new();
    for (row, _, _) in &rows {
        if row.status == "blocked" || row.proposed_path.is_empty() {
            result.failed += 1;
            let msg = format!("{}：{}", row.original_name, row.message);
            log_naming(
                &conn,
                &batch_id,
                row,
                &mode,
                Path::new(&row.original_path),
                "failed",
                Some(&row.message),
            );
            result.errors.push(msg);
            continue;
        }
        let old = Path::new(&row.original_path);
        // 源文件必须在授权根内，避免库里被写进任意路径后搬到别处
        if fence_target(old).is_err() {
            result.failed += 1;
            result
                .errors
                .push(format!("{}：源文件不在授权目录内", row.original_name));
            continue;
        }
        let new = match fence_target(Path::new(&row.proposed_path)) {
            Ok(p) => p,
            Err(e) => {
                result.failed += 1;
                result.errors.push(format!("{}：{e}", row.original_name));
                continue;
            }
        };
        if new.exists() {
            result.failed += 1;
            result
                .errors
                .push(format!("{}：目标已存在，未覆盖", new.display()));
            continue;
        }
        if let Some(parent) = new.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let old_len = std::fs::metadata(old).map(|m| m.len()).unwrap_or(0);
        if let Err(e) = move_or_copy(old, &new, &mode) {
            result.failed += 1;
            result.errors.push(format!("{}：{e}", row.original_name));
            continue;
        }
        // 校验：新文件存在、非空、字节数与操作前源文件一致；失败就回滚，不写库
        let new_len = std::fs::metadata(&new).map(|m| m.len()).unwrap_or(0);
        if old_len > 0 && new_len != old_len {
            let rollback = if mode == "move" {
                bookshelf_core::move_file(&new, old).map_err(|e| format!("{e:#}"))
            } else {
                std::fs::remove_file(&new).map_err(|e| format!("{e:#}"))
            };
            result.failed += 1;
            let rollback_msg = match rollback {
                Ok(()) => "已回滚".to_string(),
                Err(e) => format!("回滚失败，请按路径手工检查：{e}"),
            };
            result.errors.push(format!(
                "{}：归档后大小不一致（{old_len} → {new_len}），{rollback_msg}",
                row.original_name
            ));
            continue;
        }
        let mut source_gone = mode == "move";
        if mode == "copy" && delete_source {
            match std::fs::remove_file(old) {
                Ok(()) => source_gone = true,
                Err(e) => result.errors.push(format!(
                    "{}：归档成功，但源文件删除失败（已保留）：{e}",
                    row.original_name
                )),
            }
        }
        if source_gone {
            if let Err(e) =
                db::update_file_path(&conn, &old.to_string_lossy(), &new.to_string_lossy())
            {
                result
                    .errors
                    .push(format!("{}：写库失败 {e}", new.display()));
            } else if let Ok(mut map) = books().lock() {
                if let Some(ent) = map.get_mut(&row.key) {
                    ent.path = new.clone();
                }
            }
        }
        log_naming(&conn, &batch_id, row, &mode, &new, "ok", None);
        result.done += 1;
        result.paths.push(new.to_string_lossy().to_string());
        if let Some(mut item) = undo_items
            .iter()
            .find(|item| item.from == row.original_path && Path::new(&item.to) == new.as_path())
            .cloned()
        {
            if !source_gone && item.action == "move" {
                // 删源失败时双方保留，撤销只能删校验一致的副本，不能把副本搬回覆盖源。
                item.action = "copy".into();
                item.full_hash = hash::full_md5(old).ok();
            }
            completed_undo.push(item);
        }
    }
    if !undo_items.is_empty() {
        let _ = rewrite_completed_file_undo(undo_snaps, completed_undo);
    }
    let _ = db::log_task(
        &conn,
        if result.failed > 0 { "warn" } else { "info" },
        "archive_import",
        None,
        &format!(
            "导入即归档（{mode}）：成功 {}、失败 {}（批次 {batch_id}）",
            result.done, result.failed
        ),
    );
    Ok(result)
}

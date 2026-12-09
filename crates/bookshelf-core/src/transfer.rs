//! 0.1.81 S3：选择性导出 / 导入。
//!
//! 与完整备份（`backup.rs`，整库替换）不同，这里只搬三类数据：
//! 电子书文件、阅读进度、笔记 / 书签，并允许分别选择。
//!
//! 导入规则：
//! - 匹配只认内容：优先 `full_hash`，其次 `quick_hash`，**不按标题强行挂接**；
//! - 相同内容幂等跳过；同一条笔记 ID 内容不同则新增一条（双留）；
//! - 阅读位置冲突保留本地，并把导入位置写进冲突报告；
//! - 文件冲突不覆盖：目标已存在且内容不同时写到同目录的 `-imported` 副本；
//! - zip 条目必须相对路径、只允许四类前缀，并对每个文件做 MD5 校验。

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const FORMAT_VERSION: i64 = 1;
const MANIFEST: &str = "manifest.json";
const PROGRESS: &str = "progress.json";
const NOTES: &str = "notes.json";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
pub struct Parts {
    pub files: bool,
    pub progress: bool,
    pub notes: bool,
}

impl Parts {
    pub fn all() -> Self {
        Self {
            files: true,
            progress: true,
            notes: true,
        }
    }
    pub fn any(&self) -> bool {
        self.files || self.progress || self.notes
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectiveManifest {
    pub format: i64,
    pub app: String,
    pub exported_at: String,
    pub device_id: String,
    pub parts: Parts,
    pub books: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProgressEntry {
    pub key: String,
    pub full_hash: Option<String>,
    pub title: String,
    pub author: String,
    pub locator: Option<String>,
    pub percent: f64,
    pub last_read_at: String,
    pub total_seconds: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NoteEntry {
    pub book_key: String,
    pub full_hash: Option<String>,
    pub book_title: String,
    pub id: i64,
    pub locator: String,
    pub chapter: String,
    pub text: Option<String>,
    pub note: Option<String>,
    pub color: Option<String>,
    pub kind: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FileEntry {
    pub book_key: String,
    pub full_hash: Option<String>,
    pub book_title: String,
    pub entry: String,
    pub file_name: String,
    pub size: i64,
    pub md5: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TransferSummary {
    pub path: String,
    pub books: i64,
    pub progress: i64,
    pub notes: i64,
    pub files: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ImportConflict {
    pub book_key: String,
    pub title: String,
    pub kind: String,
    pub message: String,
    pub imported_percent: Option<f64>,
    pub imported_locator: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ImportReport {
    pub books: i64,
    pub exported_at: String,
    pub device_id: String,
    pub imported_progress: i64,
    pub skipped_progress: i64,
    pub imported_notes: i64,
    pub skipped_notes: i64,
    pub imported_files: i64,
    pub skipped_files: i64,
    pub conflicts: Vec<ImportConflict>,
    /// 库里没有对应书籍的条目，只报告，不按标题挂接
    pub unmatched: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug)]
struct BookRow {
    id: i64,
    quick_hash: String,
    full_hash: String,
    file_path: String,
    title: String,
}

fn opt_hash(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn load_books(conn: &Connection) -> Result<Vec<BookRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, quick_hash, COALESCE(full_hash,''), COALESCE(file_path,''), COALESCE(title,'')
           FROM books WHERE COALESCE(status,'') <> 'trash'
          ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(BookRow {
                id: r.get(0)?,
                quick_hash: r.get(1)?,
                full_hash: r.get(2)?,
                file_path: r.get(3)?,
                title: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn collect_progress(conn: &Connection) -> Result<Vec<ProgressEntry>> {
    let mut stmt = conn.prepare(
        "SELECT b.quick_hash, COALESCE(b.full_hash,''), COALESCE(b.title,''), COALESCE(b.author_raw,''),
                rs.locator_json, COALESCE(rs.percent, 0), COALESCE(rs.last_read_at,''),
                COALESCE(rs.total_seconds, 0)
           FROM reading_state rs JOIN books b ON b.id = rs.book_id
          WHERE COALESCE(b.status,'') <> 'trash'
          ORDER BY b.id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ProgressEntry {
                key: r.get(0)?,
                full_hash: opt_hash(r.get::<_, String>(1)?),
                title: r.get(2)?,
                author: r.get(3)?,
                locator: r.get::<_, Option<String>>(4)?,
                percent: r.get::<_, f64>(5)?.clamp(0.0, 1.0),
                last_read_at: r.get(6)?,
                total_seconds: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn collect_notes(conn: &Connection) -> Result<Vec<NoteEntry>> {
    let mut stmt = conn.prepare(
        "SELECT b.quick_hash, COALESCE(b.full_hash,''), COALESCE(b.title,''), bm.id,
                bm.locator_json, COALESCE(bm.chapter,''), bm.text, bm.note,
                bm.color, COALESCE(bm.kind,'bookmark'), COALESCE(bm.created_at,'')
           FROM bookmarks bm JOIN books b ON b.id = bm.book_id
          WHERE COALESCE(b.status,'') <> 'trash'
          ORDER BY bm.book_id, bm.id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(NoteEntry {
                book_key: r.get(0)?,
                full_hash: opt_hash(r.get::<_, String>(1)?),
                book_title: r.get(2)?,
                id: r.get(3)?,
                locator: r.get(4)?,
                chapter: r.get(5)?,
                text: r.get(6)?,
                note: r.get(7)?,
                color: r.get(8)?,
                kind: r.get(9)?,
                created_at: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn safe_file_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "book.bin".into());
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    if cleaned.trim().is_empty() {
        "book.bin".into()
    } else {
        cleaned
    }
}

/// 导出选中部分到 zip。
pub fn export_selective(
    db_path: &Path,
    out: &Path,
    parts: Parts,
    device_id: &str,
) -> Result<TransferSummary> {
    if !parts.any() {
        bail!("至少要选择一类数据");
    }
    if !db_path.is_file() {
        bail!("书库还没建好");
    }
    let conn = Connection::open(db_path).context("打开书库失败")?;
    let books = load_books(&conn)?;
    let progress = if parts.progress {
        collect_progress(&conn)?
    } else {
        Vec::new()
    };
    let notes = if parts.notes {
        collect_notes(&conn)?
    } else {
        Vec::new()
    };

    // 文件条目先算好，manifest 里带 MD5 供导入校验
    let mut files: Vec<FileEntry> = Vec::new();
    let mut sources: Vec<PathBuf> = Vec::new();
    if parts.files {
        for b in &books {
            let p = PathBuf::from(&b.file_path);
            if b.file_path.trim().is_empty() || !p.is_file() {
                continue;
            }
            let md5 = crate::hash::full_md5(&p).unwrap_or_default();
            let size = fs::metadata(&p).map(|m| m.len() as i64).unwrap_or(0);
            let name = safe_file_name(&b.file_path);
            let idx = files.len();
            files.push(FileEntry {
                book_key: b.quick_hash.clone(),
                full_hash: opt_hash(b.full_hash.clone()),
                book_title: b.title.clone(),
                entry: format!("files/{idx:04}-{name}"),
                file_name: name,
                size,
                md5,
            });
            sources.push(p);
        }
    }

    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).ok();
    }
    let tmp = out.with_extension(format!(
        "zip.tmp-{}-{}",
        std::process::id(),
        chrono::Local::now()
            .timestamp_nanos_opt()
            .unwrap_or_default()
    ));
    let result = (|| -> Result<TransferSummary> {
        let manifest = SelectiveManifest {
            format: FORMAT_VERSION,
            app: "BookShelf".into(),
            exported_at: chrono::Local::now().to_rfc3339(),
            device_id: device_id.to_string(),
            parts,
            books: books.len() as i64,
        };
        let file = File::create(&tmp).with_context(|| format!("建不了 {}", tmp.display()))?;
        let mut zw = ZipWriter::new(file);
        let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file(MANIFEST, opt)?;
        zw.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        if parts.progress {
            zw.start_file(PROGRESS, opt)?;
            zw.write_all(serde_json::to_string_pretty(&progress)?.as_bytes())?;
        }
        if parts.notes {
            zw.start_file(NOTES, opt)?;
            zw.write_all(serde_json::to_string_pretty(&notes)?.as_bytes())?;
        }
        if parts.files {
            zw.start_file("files.json", opt)?;
            zw.write_all(serde_json::to_string_pretty(&files)?.as_bytes())?;
        }
        let mut bytes = 0i64;
        for (i, f) in files.iter().enumerate() {
            zw.start_file(&f.entry, opt)?;
            let mut input = File::open(&sources[i])
                .with_context(|| format!("读不了源文件 {}", sources[i].display()))?;
            bytes += std::io::copy(&mut input, &mut zw)? as i64;
        }
        zw.finish()?;
        fs::rename(&tmp, out).with_context(|| format!("提交 {} 失败", out.display()))?;
        Ok(TransferSummary {
            path: out.to_string_lossy().to_string(),
            books: books.len() as i64,
            progress: progress.len() as i64,
            notes: notes.len() as i64,
            files: files.len() as i64,
            bytes,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn safe_entry(name: &str) -> Result<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() {
        bail!("zip 里出现绝对路径：{name}");
    }
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => bail!("zip 里出现不安全路径：{name}"),
        }
    }
    if out.as_os_str().is_empty() {
        bail!("zip 条目名为空");
    }
    Ok(out)
}

fn read_entry(zip: &mut ZipArchive<File>, name: &str) -> Result<Option<Vec<u8>>> {
    let mut entry = match zip.by_name(name) {
        Ok(e) => e,
        Err(_) => return Ok(None),
    };
    let declared = entry.size();
    if declared > crate::limits::MAX_ENTRY_BYTES {
        bail!("{name} 解压后 {declared} 字节，超过单条上限");
    }
    let max = crate::limits::MAX_ENTRY_BYTES;
    let mut buf = Vec::new();
    entry
        .by_ref()
        .take(max + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("读 {name} 失败"))?;
    if buf.len() as u64 > max {
        bail!("{name} 解压后超过单条上限");
    }
    Ok(Some(buf))
}

fn alt_path(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "book".into());
    let ext = dest
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for n in 2..1000 {
        let p = parent.join(format!("{stem}-imported{n}{ext}"));
        if !p.exists() {
            return p;
        }
    }
    parent.join(format!("{stem}-imported-{}{ext}", std::process::id()))
}

struct BookIndex {
    by_full: HashMap<String, i64>,
    by_key: HashMap<String, i64>,
    books: HashMap<i64, BookRow>,
}

impl BookIndex {
    fn build(rows: Vec<BookRow>) -> Self {
        let mut by_full = HashMap::new();
        let mut by_key = HashMap::new();
        let mut books = HashMap::new();
        for b in rows {
            let id = b.id;
            if !b.full_hash.is_empty() {
                by_full.entry(b.full_hash.clone()).or_insert(id);
            }
            by_key.entry(b.quick_hash.clone()).or_insert(id);
            books.insert(id, b);
        }
        Self {
            by_full,
            by_key,
            books,
        }
    }
    fn find(&self, full: &Option<String>, key: &str) -> Option<&BookRow> {
        if let Some(f) = full.as_deref().filter(|s| !s.is_empty()) {
            if let Some(id) = self.by_full.get(f) {
                return self.books.get(id);
            }
        }
        self.by_key.get(key).and_then(|id| self.books.get(id))
    }
}

fn import_progress(
    conn: &Connection,
    index: &BookIndex,
    entries: &[ProgressEntry],
    report: &mut ImportReport,
) -> Result<()> {
    for p in entries {
        let Some(book) = index.find(&p.full_hash, &p.key) else {
            report.unmatched.push(format!("{} · {}", p.title, p.key));
            continue;
        };
        let existing: Option<(Option<String>, f64, String, i64)> = conn
            .query_row(
                "SELECT locator_json, COALESCE(percent,0), COALESCE(last_read_at,''),
                        COALESCE(total_seconds,0)
                   FROM reading_state WHERE book_id = ?1",
                [book.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        match existing {
            None => {
                conn.execute(
                    "INSERT INTO reading_state
                       (book_id, locator_json, percent, last_read_at, total_seconds)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        book.id,
                        p.locator,
                        p.percent,
                        p.last_read_at,
                        p.total_seconds
                    ],
                )?;
                advance_read_state(conn, book.id, p.percent)?;
                report.imported_progress += 1;
            }
            Some((loc, pct, at, secs)) => {
                let local_empty = at.is_empty() && loc.as_deref().unwrap_or("").is_empty();
                let same = (pct - p.percent).abs() < 0.001
                    && loc.as_deref().unwrap_or("") == p.locator.as_deref().unwrap_or("");
                if same {
                    report.skipped_progress += 1;
                } else if local_empty {
                    conn.execute(
                        "UPDATE reading_state
                            SET locator_json = ?2, percent = ?3, last_read_at = ?4, total_seconds = ?5
                          WHERE book_id = ?1",
                        params![
                            book.id,
                            p.locator,
                            p.percent,
                            p.last_read_at,
                            p.total_seconds.max(secs)
                        ],
                    )?;
                    advance_read_state(conn, book.id, p.percent)?;
                    report.imported_progress += 1;
                } else {
                    // 冲突双留：本地位置保留，导入位置写进报告
                    report.conflicts.push(ImportConflict {
                        book_key: book.quick_hash.clone(),
                        title: book.title.clone(),
                        kind: "progress".into(),
                        message: format!(
                            "本地已读到 {:.0}%，导入包为 {:.0}%；已保留本地位置",
                            pct * 100.0,
                            p.percent * 100.0
                        ),
                        imported_percent: Some(p.percent),
                        imported_locator: p.locator.clone(),
                    });
                }
            }
        }
    }
    Ok(())
}

fn advance_read_state(conn: &Connection, book_id: i64, percent: f64) -> Result<()> {
    let next = if percent >= crate::reading::FINISHED_AT {
        "finished"
    } else if percent > 0.0 {
        "reading"
    } else {
        "unread"
    };
    conn.execute(
        "UPDATE books SET read_state = CASE
             WHEN ?2 = 'finished' THEN 'finished'
             WHEN COALESCE(read_state,'unread') = 'finished' THEN 'finished'
             WHEN ?2 = 'reading' THEN 'reading'
             ELSE read_state END,
           updated_at = ?3
         WHERE id = ?1",
        params![book_id, next, chrono::Local::now().to_rfc3339()],
    )?;
    Ok(())
}

fn import_notes(
    conn: &Connection,
    index: &BookIndex,
    entries: &[NoteEntry],
    report: &mut ImportReport,
) -> Result<()> {
    for n in entries {
        let Some(book) = index.find(&n.full_hash, &n.book_key) else {
            report
                .unmatched
                .push(format!("{} · {}", n.book_title, n.book_key));
            continue;
        };
        let exists: Option<i64> = conn
            .query_row(
                "SELECT id FROM bookmarks
                  WHERE book_id = ?1 AND locator_json = ?2
                    AND COALESCE(kind,'bookmark') = ?3
                    AND COALESCE(text,'') = COALESCE(?4,'')
                    AND COALESCE(note,'') = COALESCE(?5,'')
                  LIMIT 1",
                params![book.id, n.locator, n.kind, n.text, n.note],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            report.skipped_notes += 1;
            continue;
        }
        conn.execute(
            "INSERT INTO bookmarks
               (book_id, locator_json, chapter, text, note, color, kind, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                book.id,
                n.locator,
                n.chapter,
                n.text,
                n.note,
                n.color,
                n.kind,
                n.created_at
            ],
        )?;
        report.imported_notes += 1;
    }
    Ok(())
}

fn import_files(
    zip: &mut ZipArchive<File>,
    index: &BookIndex,
    entries: &[FileEntry],
    report: &mut ImportReport,
) -> Result<()> {
    for f in entries {
        let Some(book) = index.find(&f.full_hash, &f.book_key) else {
            report
                .unmatched
                .push(format!("{} · {}", f.book_title, f.book_key));
            continue;
        };
        if book.file_path.trim().is_empty() {
            report
                .errors
                .push(format!("{} 没有可用的文件路径", book.title));
            continue;
        }
        let dest = PathBuf::from(&book.file_path);
        let mut entry = match zip.by_name(&f.entry) {
            Ok(e) => e,
            Err(_) => {
                report.errors.push(format!("备份里缺少文件：{}", f.entry));
                continue;
            }
        };
        if entry.size() > crate::limits::MAX_FILE_BYTES {
            report
                .errors
                .push(format!("{} 解压后过大，已跳过", f.file_name));
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).ok();
        }
        // 先在目标同目录写临时文件，校验 MD5 后再落位
        let tmp = dest.with_extension(format!(
            "importing-{}-{}",
            std::process::id(),
            chrono::Local::now()
                .timestamp_nanos_opt()
                .unwrap_or_default()
        ));
        let mut out = File::create(&tmp).with_context(|| format!("写不了 {}", tmp.display()))?;
        use md5::{Digest, Md5};
        let mut hasher = Md5::new();
        let copied = (|| -> Result<u64> {
            let mut buf = vec![0u8; 256 * 1024];
            let mut total = 0u64;
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > crate::limits::MAX_FILE_BYTES {
                    bail!("文件超过上限");
                }
                hasher.update(&buf[..n]);
                out.write_all(&buf[..n])?;
            }
            out.flush()?;
            Ok(total)
        })();
        drop(out);
        if let Err(e) = copied {
            let _ = fs::remove_file(&tmp);
            report
                .errors
                .push(format!("{} 解压失败：{e:#}", f.file_name));
            continue;
        }
        let got = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if !f.md5.is_empty() && got != f.md5 {
            let _ = fs::remove_file(&tmp);
            report.errors.push(format!(
                "{} 校验失败（MD5 不一致），已拒绝导入",
                f.file_name
            ));
            continue;
        }
        if dest.exists() {
            let local_md5 = crate::hash::full_md5(&dest).ok();
            if local_md5.as_deref() == Some(got.as_str()) {
                let _ = fs::remove_file(&tmp);
                report.skipped_files += 1;
                continue;
            }
            let alt = alt_path(&dest);
            match fs::rename(&tmp, &alt) {
                Ok(_) => {
                    report.imported_files += 1;
                    report.conflicts.push(ImportConflict {
                        book_key: book.quick_hash.clone(),
                        title: book.title.clone(),
                        kind: "file".into(),
                        message: format!(
                            "目标已有同名但内容不同的文件，导入副本另存为：{}",
                            alt.file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default()
                        ),
                        imported_percent: None,
                        imported_locator: None,
                    });
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    report
                        .errors
                        .push(format!("{} 保存副本失败：{e:#}", f.file_name));
                }
            }
            continue;
        }
        match fs::rename(&tmp, &dest) {
            Ok(_) => {
                report.imported_files += 1;
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                report
                    .errors
                    .push(format!("{} 落位失败：{e:#}", f.file_name));
            }
        }
    }
    Ok(())
}

/// 导入选择性导出包。`parts` 由调用方（界面勾选）决定应用哪些部分。
pub fn import_selective(db_path: &Path, zip_path: &Path, parts: Parts) -> Result<ImportReport> {
    if !db_path.is_file() {
        bail!("书库还没建好");
    }
    if !zip_path.is_file() {
        bail!("备份文件不存在");
    }
    let file = File::open(zip_path).context("打开 zip 失败")?;
    let mut zip = ZipArchive::new(file).context("不是有效的 zip")?;
    crate::limits::check_entry_count(zip.len())?;
    let names: Vec<String> = zip.file_names().map(|s| s.to_string()).collect();
    for name in &names {
        if name.ends_with('/') {
            continue;
        }
        let rel = safe_entry(name)?;
        let first = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        if !matches!(
            first.as_str(),
            "manifest.json" | "progress.json" | "notes.json" | "files.json" | "files"
        ) {
            bail!("备份包含未知条目：{name}");
        }
    }

    let man_bytes = read_entry(&mut zip, MANIFEST)?.context("备份里没有 manifest.json")?;
    let manifest: SelectiveManifest =
        serde_json::from_slice(&man_bytes).context("manifest.json 格式不认识")?;
    if manifest.format > FORMAT_VERSION {
        bail!(
            "备份格式版本 {} 比当前程序新（支持到 {FORMAT_VERSION}），请先升级书格",
            manifest.format
        );
    }
    let mut report = ImportReport {
        books: manifest.books,
        exported_at: manifest.exported_at.clone(),
        device_id: manifest.device_id.clone(),
        ..Default::default()
    };

    let conn = Connection::open(db_path).context("打开书库失败")?;
    let index = BookIndex::build(load_books(&conn)?);

    if parts.progress {
        if let Some(bytes) = read_entry(&mut zip, PROGRESS)? {
            let entries: Vec<ProgressEntry> =
                serde_json::from_slice(&bytes).context("progress.json 格式不认识")?;
            import_progress(&conn, &index, &entries, &mut report)?;
        }
    }
    if parts.notes {
        if let Some(bytes) = read_entry(&mut zip, NOTES)? {
            let entries: Vec<NoteEntry> =
                serde_json::from_slice(&bytes).context("notes.json 格式不认识")?;
            import_notes(&conn, &index, &entries, &mut report)?;
        }
    }
    if parts.files {
        if names.iter().any(|n| n.starts_with("files/")) {
            let list: Vec<FileEntry> = match read_entry(&mut zip, "files.json")? {
                Some(bytes) => serde_json::from_slice(&bytes).context("files.json 格式不认识")?,
                None => bail!("备份缺少文件清单（files.json），已拒绝导入书文件"),
            };
            import_files(&mut zip, &index, &list, &mut report)?;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use zip::ZipWriter;

    fn tmp_dir(tag: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("bookshelf-transfer-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn seed_db(path: &Path, title: &str, hash: &str) -> Connection {
        let conn = Connection::open(path).unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, full_hash, format, title, author_raw)
             VALUES (?, ?, ?, 'epub', ?, '某作者')",
            params![
                format!("{}", path.with_file_name(format!("{title}.epub")).display()),
                format!("q-{hash}"),
                hash,
                title
            ],
        )
        .unwrap();
        conn
    }

    #[test]
    fn progress_conflict_keeps_local_and_notes_are_idempotent() {
        let dir = tmp_dir("conflict");
        let src_db = dir.join("src.db");
        let conn = seed_db(&src_db, "甲书", "H1");
        conn.execute(
            "INSERT INTO reading_state (book_id, locator_json, percent, last_read_at, total_seconds)
             VALUES (1, 'L-import', 0.4, '2026-12-01T10:00:00+08:00', 120)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bookmarks (book_id, locator_json, chapter, text, note, kind, created_at)
             VALUES (1, 'L-import', '第一章', '摘录', '想法', 'excerpt', '2026-12-01T10:00:00+08:00')",
            [],
        )
        .unwrap();
        drop(conn);

        let zip = dir.join("sel.zip");
        let summary = export_selective(
            &src_db,
            &zip,
            Parts {
                files: false,
                progress: true,
                notes: true,
            },
            "dev-a",
        )
        .unwrap();
        assert_eq!(summary.progress, 1);
        assert_eq!(summary.notes, 1);

        // 目标库：同一本书，本地进度更靠后
        let dst_db = dir.join("dst.db");
        let conn = seed_db(&dst_db, "甲书", "H1");
        conn.execute(
            "INSERT INTO reading_state (book_id, locator_json, percent, last_read_at, total_seconds)
             VALUES (1, 'L-local', 0.7, '2026-12-02T10:00:00+08:00', 300)",
            [],
        )
        .unwrap();
        drop(conn);

        let rep = import_selective(
            &dst_db,
            &zip,
            Parts {
                files: false,
                progress: true,
                notes: true,
            },
        )
        .unwrap();
        assert_eq!(rep.imported_progress, 0);
        assert_eq!(rep.conflicts.len(), 1);
        assert_eq!(rep.conflicts[0].kind, "progress");
        assert_eq!(rep.imported_notes, 1);

        let conn = Connection::open(&dst_db).unwrap();
        let loc: String = conn
            .query_row(
                "SELECT locator_json FROM reading_state WHERE book_id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(loc, "L-local", "冲突时保留本地位置");
        let notes: i64 = conn
            .query_row("SELECT COUNT(*) FROM bookmarks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes, 1);
        drop(conn);

        // 再导一次：相同内容幂等跳过
        let again = import_selective(
            &dst_db,
            &zip,
            Parts {
                files: false,
                progress: true,
                notes: true,
            },
        )
        .unwrap();
        assert_eq!(again.imported_notes, 0);
        assert_eq!(again.skipped_notes, 1);
    }

    #[test]
    fn unmatched_books_are_reported_not_attached() {
        let dir = tmp_dir("unmatched");
        let src_db = dir.join("src.db");
        let conn = seed_db(&src_db, "乙书", "H2");
        conn.execute(
            "INSERT INTO bookmarks (book_id, locator_json, text, kind)
             VALUES (1, 'L1', '摘录', 'excerpt')",
            [],
        )
        .unwrap();
        drop(conn);
        let zip = dir.join("sel.zip");
        export_selective(
            &src_db,
            &zip,
            Parts {
                files: false,
                progress: false,
                notes: true,
            },
            "dev-a",
        )
        .unwrap();

        let dst_db = dir.join("dst.db");
        let conn = Connection::open(&dst_db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        drop(conn);
        let rep = import_selective(
            &dst_db,
            &zip,
            Parts {
                files: false,
                progress: false,
                notes: true,
            },
        )
        .unwrap();
        assert_eq!(rep.imported_notes, 0);
        assert_eq!(rep.unmatched.len(), 1);
        let conn = Connection::open(&dst_db).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM bookmarks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn zip_path_traversal_is_rejected() {
        let dir = tmp_dir("traversal");
        let zip = dir.join("evil.zip");
        let f = File::create(&zip).unwrap();
        let mut zw = ZipWriter::new(f);
        let opt = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zw.start_file("manifest.json", opt).unwrap();
        zw.write_all(br#"{"format":1,"app":"BookShelf","exported_at":"","device_id":"","parts":{"files":false,"progress":false,"notes":true},"books":0}"#).unwrap();
        zw.start_file("files/../evil.epub", opt).unwrap();
        zw.write_all(b"x").unwrap();
        zw.finish().unwrap();

        let db = dir.join("db.db");
        let conn = Connection::open(&db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        drop(conn);
        let err = import_selective(
            &db,
            &zip,
            Parts {
                files: false,
                progress: false,
                notes: true,
            },
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("不安全路径"));
    }

    #[test]
    fn file_conflict_writes_imported_copy_without_overwrite() {
        let dir = tmp_dir("file");
        let src_dir = dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let book_file = src_dir.join("book.epub");
        fs::write(&book_file, b"NEW-CONTENT").unwrap();

        let src_db = dir.join("src.db");
        let conn = Connection::open(&src_db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, full_hash, format, title)
             VALUES (?, 'q', 'HF', 'epub', '丙书')",
            params![book_file.to_string_lossy().to_string()],
        )
        .unwrap();
        drop(conn);

        let zip = dir.join("sel.zip");
        export_selective(&src_db, &zip, Parts::all(), "dev-a").unwrap();

        // 目标库指向同路径，但本地文件内容不同
        fs::write(&book_file, b"LOCAL").unwrap();
        let dst_db = dir.join("dst.db");
        let conn = Connection::open(&dst_db).unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, full_hash, format, title)
             VALUES (?, 'q', 'HF', 'epub', '丙书')",
            params![book_file.to_string_lossy().to_string()],
        )
        .unwrap();
        drop(conn);

        let rep = import_selective(&dst_db, &zip, Parts::all()).unwrap();
        assert_eq!(fs::read(&book_file).unwrap(), b"LOCAL", "绝不覆盖原文件");
        assert_eq!(rep.conflicts.len(), 1);
        assert_eq!(rep.conflicts[0].kind, "file");
        let alts: Vec<_> = fs::read_dir(&src_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("-imported"))
            .collect();
        assert_eq!(alts.len(), 1, "冲突副本要另存");
        assert_eq!(fs::read(alts[0].path()).unwrap(), b"NEW-CONTENT");
    }
}

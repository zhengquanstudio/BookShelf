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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use bookshelf_core::parser;
use bookshelf_core::{book::EpubBook, hash, make_thumb, DEFAULT_THUMB_H, DEFAULT_THUMB_W};
use serde::Serialize;
use tauri::http::Response;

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

#[derive(Serialize)]
struct BookCard {
    key: String,
    title: String,
    author: String,
    cover: bool,
}

#[derive(Serialize)]
struct BookView {
    /// 建议的起始章节下标：跳过封面 / 版权这类没正文的页
    start: usize,
    chapters: Vec<ChapterItem>,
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

// ---------------------------------------------------------------- commands

/// 扫目录，登记前 `limit` 本。前端拿到的只是卡片数据，图靠协议取。
#[tauri::command]
fn scan_books(root: String, limit: usize) -> Result<Vec<BookCard>, String> {
    let root = PathBuf::from(root);
    if !root.exists() {
        return Err(format!("目录不存在: {}", root.display()));
    }
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(&root).into_iter().filter_map(|e| e.ok()) {
        if out.len() >= limit {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_epub = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("epub"))
            .unwrap_or(false);
        if !is_epub {
            continue;
        }
        let key = match hash::quick_hash(path) {
            Ok(k) => k,
            Err(_) => continue,
        };
        let manifest = parser::default_registry().parse(path).ok();
        let title = manifest
            .as_ref()
            .and_then(|m| m.metadata.title.clone())
            .unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let author = manifest
            .as_ref()
            .and_then(|m| m.metadata.author_raw.clone())
            .unwrap_or_default();

        let cover = match EpubBook::open(path) {
            Ok(b) => b.cover_href().is_some(),
            Err(_) => false,
        };

        books().lock().unwrap().insert(
            key.clone(),
            Entry {
                path: path.to_path_buf(),
            },
        );
        out.push(BookCard {
            key,
            title,
            author,
            cover,
        });
    }
    Ok(out)
}

/// 打开一本书，返回目录。`url` 直接给 iframe 用。
#[tauri::command]
fn open_book(key: String) -> Result<BookView, String> {
    let entry = books()
        .lock()
        .unwrap()
        .get(&key)
        .cloned()
        .ok_or_else(|| format!("未登记的书: {key}"))?;
    let manifest = parser::default_registry()
        .parse(&entry.path)
        .map_err(|e| format!("解析失败: {e:#}"))?;

    let mut chapters: Vec<ChapterItem> = Vec::with_capacity(manifest.chapters.len());
    for (i, ch) in manifest.chapters.iter().enumerate() {
        let title = ch.title.clone().unwrap_or_else(|| format!("第 {} 节", i + 1));
        chapters.push(ChapterItem {
            index: i,
            href: ch.href.clone(),
            url: format!(
                "{}/chapter/{key}/{}",
                base_url(),
                encode_path(&ch.href)
            ),
            shell: is_shell_page(&title, &ch.href),
            title,
        });
    }
    // 起始页 = 第一个不像壳页的章节；全书都是壳页才退回第一篇。
    let start = chapters.iter().position(|c| !c.shell).unwrap_or(0);
    Ok(BookView { start, chapters })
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

/// 调试用：确认协议栈和文件系统是通的。
#[tauri::command]
fn app_info() -> serde_json::Value {
    serde_json::json!({
        "name": "书格",
        "stage": "R2-01 Tauri 壳",
        "base": base_url(),
        "books": books().lock().unwrap().len(),
        "thumbs": thumbs().lock().unwrap().len(),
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
    books().lock().unwrap().get(key).cloned()
}

/// 按扩展名猜 MIME。WebView 全靠这个决定是显示还是下载。
fn mime_of(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    match lower.rsplit('.').next().unwrap_or("") {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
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

fn reply(status: u16, mime: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "no-store")
        .body(body)
        .unwrap()
}

fn not_found(what: &str) -> Response<Vec<u8>> {
    reply(404, "text/plain; charset=utf-8", format!("404 {what}").into_bytes())
}

fn thumb_for(key: &str) -> Option<Vec<u8>> {
    if let Some(v) = thumbs().lock().unwrap().get(key) {
        return Some(v.clone());
    }
    let entry = entry_of(key)?;
    let mut book = EpubBook::open(&entry.path).ok()?;
    let cover = book.read_cover().ok().flatten()?;
    let jpeg = make_thumb(&cover.bytes, DEFAULT_THUMB_W, DEFAULT_THUMB_H).ok()?;
    thumbs()
        .lock()
        .unwrap()
        .insert(key.to_string(), jpeg.clone());
    Some(jpeg)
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
        "res" => {
            let entry = match entry_of(key) {
                Some(e) => e,
                None => return not_found("book"),
            };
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

fn default_root() -> String {
    // 先看命令行传入的 --root，否则落到 F:\E-book，没有就退回当前目录。
    if let Some(arg) = std::env::args().find_map(|a| a.strip_prefix("--root=").map(|s| s.to_string())) {
        return arg;
    }
    let f = Path::new(r"F:\E-book");
    if f.exists() {
        return f.display().to_string();
    }
    std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| ".".to_string())
}

fn main() {
    let root = default_root();
    tauri::Builder::default()
        .manage(root.clone())
        .register_uri_scheme_protocol("bookshelf", |_ctx, request| handle_protocol(&request))
        .invoke_handler(tauri::generate_handler![scan_books, open_book, app_info])
        .run(tauri::generate_context!())
        .expect("启动 Tauri 失败");
}



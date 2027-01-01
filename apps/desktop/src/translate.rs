// 书格 BookShelf · 0.2.12 功能3：翻译 + 离线词典后端
//
// 翻译 translate_text：free=MyMemory 免费接口，openai=兼容 /chat/completions；
//   源语言 auto 含中文判 zh-CN 否则 en，目标 auto 反向；sha256 缓存 200 条。
// 词典 dict_*：注册表落 library.db 的 dictionaries 表（schema v16），文件本体在
//   data_dir/dicts/<name>/。支持 TSV（词\t释义）与 StarDict（.ifo+.idx+.dict/.dict.dz）。
//   dict_lookup 精确优先 + 前缀≤5；本地无命中且为英文短词时回退 dictionaryapi.dev。
//   .dict.dz 是 dictzip（gzip 兼容），用 flate2 整体解压后内存缓存。API Key 不落日志。

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_TRANSLATE_CHARS: usize = 5000;
const TRANSLATE_CACHE_MAX: usize = 200;
const PREFIX_LIMIT: usize = 5;

// ---------------------------------------------------------------- 公共小工具

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let mut s = String::with_capacity(64);
    for b in h.finalize() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .user_agent("BookShelf/0.2.12")
        .build()
}

fn data_dir() -> PathBuf {
    bookshelf_core::platform::data_dir()
}

fn library_db() -> PathBuf {
    data_dir().join("library.db")
}

fn dicts_root() -> PathBuf {
    data_dir().join("dicts")
}

fn open_conn() -> Result<rusqlite::Connection, String> {
    bookshelf_core::db::open_readwrite(&library_db()).map_err(|e| format!("库打不开: {e:#}"))
}

/// 是否含中日韩统一表意文字（判中文源语言）。
fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

// ---------------------------------------------------------------- 翻译

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateRequest {
    pub text: String,
    #[serde(default = "default_engine")]
    pub engine: String,
    #[serde(default = "default_auto")]
    pub src: String,
    #[serde(default = "default_auto")]
    pub dst: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
}

fn default_engine() -> String {
    "free".into()
}
fn default_auto() -> String {
    "auto".into()
}

fn translate_cache_dir() -> PathBuf {
    data_dir().join("translate_cache")
}

/// 解析源/目标语言：auto 源按是否含中文判定，auto 目标取反向。
fn resolve_langs(src: &str, dst: &str, text: &str) -> (String, String) {
    let s = if src == "auto" {
        if has_cjk(text) {
            "zh-CN"
        } else {
            "en"
        }
    } else {
        src
    };
    let d = if dst == "auto" {
        if s.starts_with("zh") {
            "en"
        } else {
            "zh-CN"
        }
    } else {
        dst
    };
    (s.to_string(), d.to_string())
}

fn translate_cache_get(key: &str) -> Option<String> {
    let p = translate_cache_dir().join(format!("{key}.json"));
    let raw = std::fs::read_to_string(p).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("translated")?.as_str().map(|s| s.to_string())
}

fn translate_cache_put(key: &str, engine: &str, src: &str, dst: &str, translated: &str) {
    let dir = translate_cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let body = serde_json::json!({
        "engine": engine, "src": src, "dst": dst, "translated": translated,
    });
    let _ = std::fs::write(dir.join(format!("{key}.json")), body.to_string());
    prune_translate_cache(&dir);
}

fn prune_translate_cache(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let t = e
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((p, t));
    }
    if files.len() <= TRANSLATE_CACHE_MAX {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    let remove = files.len() - TRANSLATE_CACHE_MAX;
    for (p, _) in files.into_iter().take(remove) {
        let _ = std::fs::remove_file(p);
    }
}

fn mymemory_translate(text: &str, src: &str, dst: &str) -> Result<String, String> {
    // MyMemory langpair 用 ISO 码，zh-CN 映射为 zh-CN（接口接受 zh-CN / en）。
    let url = format!(
        "https://api.mymemory.translated.net/get?q={}&langpair={}|{}",
        urlencode(text),
        urlencode(src),
        urlencode(dst)
    );
    let resp = agent()
        .get(&url)
        .call()
        .map_err(|e| format!("翻译请求失败: {e}"))?;
    let v: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("翻译响应解析失败: {e}"))?;
    let out = v
        .get("responseData")
        .and_then(|d| d.get("translatedText"))
        .and_then(|t| t.as_str())
        .ok_or_else(|| "翻译接口未返回译文".to_string())?;
    Ok(out.to_string())
}

fn openai_translate(req: &TranslateRequest, src: &str, dst: &str) -> Result<String, String> {
    let base = req
        .base_url
        .as_deref()
        .unwrap_or("https://api.openai.com/v1")
        .trim_end_matches('/');
    let key = req
        .api_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "自定义翻译引擎需要填写 API Key".to_string())?;
    let model = req.model.as_deref().unwrap_or("gpt-4o-mini");
    let url = format!("{base}/chat/completions");
    let body = serde_json::json!({
        "model": model,
        "temperature": 0.2,
        "messages": [
            {"role": "system", "content": format!(
                "你是专业翻译。把用户文本从 {src} 翻译成 {dst}，只输出译文，不要解释、不要加引号。")},
            {"role": "user", "content": req.text}
        ]
    });
    let resp = agent()
        .post(&url)
        .set("Authorization", &format!("Bearer {key}"))
        .set("Content-Type", "application/json")
        .send_json(body)
        .map_err(|e| format!("翻译请求失败: {e}"))?;
    let v: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("翻译响应解析失败: {e}"))?;
    let out = v
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .ok_or_else(|| "翻译接口未返回译文".to_string())?;
    Ok(out.trim().to_string())
}

/// 极简百分号编码（保留 unreserved，其余按 UTF-8 字节编码）。
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn translate_blocking(req: TranslateRequest) -> Result<String, String> {
    let text = req.text.trim();
    if text.is_empty() {
        return Err("没有可翻译的文本".into());
    }
    if text.chars().count() > MAX_TRANSLATE_CHARS {
        return Err(format!("单次翻译不超过 {MAX_TRANSLATE_CHARS} 字"));
    }
    let (src, dst) = resolve_langs(&req.src, &req.dst, text);
    if src == dst {
        return Ok(text.to_string());
    }
    let key = sha256_hex(format!("{}|{src}|{dst}|{text}", req.engine).as_bytes());
    if let Some(hit) = translate_cache_get(&key) {
        return Ok(hit);
    }
    let out = match req.engine.as_str() {
        "openai" => openai_translate(&req, &src, &dst)?,
        _ => mymemory_translate(text, &src, &dst)?,
    };
    translate_cache_put(&key, &req.engine, &src, &dst, &out);
    Ok(out)
}

#[tauri::command]
pub async fn translate_text(req: TranslateRequest) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || translate_blocking(req))
        .await
        .map_err(|e| format!("翻译任务失败: {e}"))?
}

// ---------------------------------------------------------------- 词典注册表

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictInfo {
    pub id: i64,
    pub name: String,
    pub format: String,
    pub dir_path: String,
    pub entry_count: i64,
    pub enabled: bool,
    pub kind: String,
    pub builtin: bool,
    pub created_at: String,
}

fn row_to_info(r: &rusqlite::Row) -> rusqlite::Result<DictInfo> {
    Ok(DictInfo {
        id: r.get(0)?,
        name: r.get(1)?,
        format: r.get(2)?,
        dir_path: r.get(3)?,
        entry_count: r.get(4)?,
        enabled: r.get::<_, i64>(5)? != 0,
        kind: r.get(6)?,
        builtin: r.get::<_, i64>(7)? != 0,
        created_at: r.get(8)?,
    })
}

const DICT_COLS: &str = "id,name,format,dir_path,entry_count,enabled,kind,builtin,created_at";

#[tauri::command]
pub fn dict_list() -> Result<Vec<DictInfo>, String> {
    let conn = open_conn()?;
    let mut stmt = conn
        .prepare(&format!("SELECT {DICT_COLS} FROM dictionaries ORDER BY id"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], row_to_info)
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();
    Ok(rows)
}

#[tauri::command]
pub fn dict_toggle(id: i64, enabled: bool) -> Result<(), String> {
    let conn = open_conn()?;
    conn.execute(
        "UPDATE dictionaries SET enabled=?1 WHERE id=?2",
        rusqlite::params![enabled as i64, id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn dict_delete(id: i64) -> Result<(), String> {
    let conn = open_conn()?;
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT dir_path, builtin FROM dictionaries WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((dir, builtin)) = row else {
        return Err("词典不存在".into());
    };
    if builtin != 0 {
        return Err("内置词典不可删除，可禁用；如需重置请用「恢复默认」".into());
    }
    conn.execute("DELETE FROM dictionaries WHERE id=?1", [id])
        .map_err(|e| e.to_string())?;
    // 只删 dicts/ 下的目录，绝不碰其它路径。
    let p = PathBuf::from(&dir);
    if p.starts_with(dicts_root()) && p.is_dir() {
        let _ = std::fs::remove_dir_all(&p);
    }
    invalidate_dict_cache();
    Ok(())
}

/// 文件选择器：挑 .ifo / .tsv / .txt，返回路径供 dict_import。
#[tauri::command]
pub async fn dict_pick_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("词典文件", &["ifo", "tsv", "txt"])
            .blocking_pick_file()
    })
    .await
    .map_err(|e| format!("打开文件选择器失败: {e:#}"))?;
    Ok(picked
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().to_string()))
}

/// 导入词典：path 指向 .ifo（StarDict）或 .tsv/.txt（TSV），也可指向含这些文件的目录。
/// 同名重复导入提示「已存在」；用户导入 builtin=0。
#[tauri::command]
pub fn dict_import(
    path: String,
    name: Option<String>,
    kind: Option<String>,
) -> Result<DictInfo, String> {
    let src = PathBuf::from(&path);
    if !src.exists() {
        return Err("路径不存在".into());
    }
    let (format, files, base_name, book_name) = detect_dict_source(&src)?;
    // 显示名优先 bookname（.ifo 里的中文名），用户显式给的 name 优先。
    let name = name.filter(|s| !s.trim().is_empty()).unwrap_or({
        if book_name.is_empty() {
            base_name
        } else {
            book_name
        }
    });
    let kind = kind
        .filter(|k| ["pronunciation", "definition", "translation"].contains(&k.as_str()))
        .unwrap_or_else(|| detect_kind(&format, &files));
    let conn = open_conn()?;
    let dup: Option<i64> = conn
        .query_row("SELECT id FROM dictionaries WHERE name=?1", [&name], |r| {
            r.get(0)
        })
        .ok();
    if dup.is_some() {
        return Err(format!("词典「{name}」已存在"));
    }
    let safe = sanitize_name(&name);
    let dest = dicts_root().join(&safe);
    std::fs::create_dir_all(&dest).map_err(|e| format!("建词典目录失败: {e}"))?;
    for f in &files {
        let target = dest.join(f.file_name().unwrap_or_default());
        std::fs::copy(f, &target).map_err(|e| format!("复制词典文件失败: {e}"))?;
    }
    let count = count_entries(&dest, &format)?;
    let info = insert_dict_row(&conn, &name, &format, &dest, count, &kind, false)?;
    invalidate_dict_cache();
    Ok(info)
}

/// 写一行词典注册（导入 / 内置 / 下载共用）。
fn insert_dict_row(
    conn: &rusqlite::Connection,
    name: &str,
    format: &str,
    dest: &Path,
    count: i64,
    kind: &str,
    builtin: bool,
) -> Result<DictInfo, String> {
    let now = chrono::Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO dictionaries(name,format,dir_path,entry_count,enabled,kind,builtin,created_at)
         VALUES(?1,?2,?3,?4,1,?5,?6,?7)",
        rusqlite::params![
            name,
            format,
            dest.to_string_lossy(),
            count,
            kind,
            builtin as i64,
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    let id = conn.last_insert_rowid();
    Ok(DictInfo {
        id,
        name: name.to_string(),
        format: format.to_string(),
        dir_path: dest.to_string_lossy().into_owned(),
        entry_count: count,
        enabled: true,
        kind: kind.to_string(),
        builtin,
        created_at: now,
    })
}

fn sanitize_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        format!("dict_{}", chrono::Utc::now().timestamp())
    } else {
        trimmed.to_string()
    }
}

/// 返回 (format, 需复制的文件列表, 文件名主干, .ifo 里的 bookname)。
/// bookname 是面向用户的词典名（如「简明英汉字典增强版」「朗道汉英字典5.0」），
/// 比文件主干名（stardict-ecdict-2.4.2）可读得多。
fn detect_dict_source(src: &Path) -> Result<(String, Vec<PathBuf>, String, String), String> {
    let dir = if src.is_dir() {
        src.to_path_buf()
    } else {
        src.parent().unwrap_or(Path::new(".")).to_path_buf()
    };
    // StarDict：找 .ifo
    let ifo = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("ifo"));
    if let Some(ifo) = ifo {
        let stem = ifo
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let book_name = read_ifo_bookname(&ifo).unwrap_or_else(|| stem.clone());
        let mut files = vec![ifo.clone()];
        for ext in ["idx", "dict", "dict.dz", "syn"] {
            let p = dir.join(format!("{stem}.{ext}"));
            if p.exists() {
                files.push(p);
            }
        }
        let has_idx = files
            .iter()
            .any(|p| p.extension().and_then(|s| s.to_str()) == Some("idx"));
        let has_dict = files.iter().any(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.ends_with(".dict") || n.ends_with(".dict.dz")
        });
        if !has_idx || !has_dict {
            return Err("StarDict 词典缺少 .idx 或 .dict(.dz) 文件".into());
        }
        return Ok(("stardict".into(), files, stem, book_name));
    }
    // TSV：单文件 .tsv/.txt
    if src.is_file() {
        let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("");
        if ext == "tsv" || ext == "txt" {
            let stem = src
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            return Ok(("tsv".into(), vec![src.to_path_buf()], stem.clone(), stem));
        }
    }
    Err("未识别的词典格式：需要 StarDict .ifo 或 TSV .tsv/.txt".into())
}

/// 读 .ifo 的 bookname 行（面向用户的词典名）。
fn read_ifo_bookname(ifo: &Path) -> Option<String> {
    let text = std::fs::read_to_string(ifo).ok()?;
    text.lines().find_map(|l| {
        l.strip_prefix("bookname=")
            .map(|v| v.trim().to_string())
            .filter(|s| !s.is_empty())
    })
}

/// 按词头自动判定词典类型：以汉字为主 → translation（双语，汉→外），
/// 以拉丁字母为主 → definition（释义，外→汉）。读音类（Unihan）由内置 seeding 定，不经过这里。
fn detect_kind(format: &str, files: &[PathBuf]) -> String {
    if format != "stardict" {
        return "definition".into();
    }
    let Some(idx) = files
        .iter()
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("idx"))
    else {
        return "definition".into();
    };
    let Ok(bytes) = std::fs::read(idx) else {
        return "definition".into();
    };
    let mut cjk = 0usize;
    let mut latin = 0usize;
    let mut i = 0usize;
    let mut seen = 0usize;
    while i < bytes.len() && seen < 12 {
        let Some(rel) = bytes[i..].iter().position(|&b| b == 0) else {
            break;
        };
        let nul = i + rel;
        let w = std::str::from_utf8(&bytes[i..nul]).unwrap_or("");
        if w.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
            cjk += 1;
        } else {
            latin += 1;
        }
        let mut p = nul + 1;
        if p + 8 > bytes.len() {
            break;
        }
        p += 8; // 32 位偏移 + 32 位长度（朗道 / ECDICT 均为 32 位）
        i = p;
        seen += 1;
    }
    if cjk > 0 && cjk >= latin {
        "translation".into()
    } else {
        "definition".into()
    }
}

fn count_entries(dir: &Path, format: &str) -> Result<i64, String> {
    match format {
        "tsv" => {
            let f = find_tsv(dir)?;
            let raw = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
            Ok(raw.lines().filter(|l| l.contains('\t')).count() as i64)
        }
        "jsonl" => {
            let f = find_jsonl(dir)?;
            let raw = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
            Ok(raw.lines().filter(|l| !l.trim().is_empty()).count() as i64)
        }
        _ => {
            // 优先读 .ifo 的 wordcount，避免为数十万条只为数个数把整本 idx 读进内存。
            if let Some(n) = stardict_wordcount(dir) {
                return Ok(n);
            }
            let sd = load_stardict(dir)?;
            Ok(sd.idx.len() as i64)
        }
    }
}

/// 读 StarDict .ifo 里的 wordcount（朗道 / ECDICT 都有）。读不到返回 None，交回计数回退。
fn stardict_wordcount(dir: &Path) -> Option<i64> {
    let ifo = find_file_ext(dir, "ifo")?;
    let text = std::fs::read_to_string(ifo).ok()?;
    text.lines().find_map(|l| {
        l.strip_prefix("wordcount=")
            .and_then(|v| v.trim().parse::<i64>().ok())
    })
}

fn find_jsonl(dir: &Path) -> Result<PathBuf, String> {
    std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .ok_or_else(|| "词典目录里没有 JSONL 文件".into())
}

fn find_tsv(dir: &Path) -> Result<PathBuf, String> {
    std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
            ext == "tsv" || ext == "txt"
        })
        .ok_or_else(|| "词典目录里没有 TSV 文件".into())
}

// ---------------------------------------------------------------- StarDict 解析

/// StarDict 词条：词不落 String，只在 `idx_bytes` 里按偏移按需解码，
/// 避免 340 万词条各建一个 String 把内存撑爆。
struct IdxEntry {
    word_off: usize,
    word_len: usize,
    data_off: u64,
    data_size: u32,
}

/// 词典字节：明文 .dict 用 mmap（不进进程堆），压缩 .dict.dz 解压后留在内存（体积小）。
enum StarBytes {
    Mmap(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl StarBytes {
    fn as_slice(&self) -> &[u8] {
        match self {
            StarBytes::Mmap(m) => m.as_ref(),
            StarBytes::Owned(v) => v.as_slice(),
        }
    }
    fn map(path: &Path) -> Result<StarBytes, String> {
        let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let m = unsafe { memmap2::Mmap::map(&f) }.map_err(|e| e.to_string())?;
        Ok(StarBytes::Mmap(m))
    }
}

struct StarDict {
    idx: Vec<IdxEntry>,
    idx_bytes: StarBytes,
    data: StarBytes,
    same_type: String,
}

impl StarDict {
    fn word_of_entry(&self, e: &IdxEntry) -> &str {
        std::str::from_utf8(&self.idx_bytes.as_slice()[e.word_off..e.word_off + e.word_len])
            .unwrap_or("")
    }
    fn word_at(&self, i: usize) -> &str {
        self.word_of_entry(&self.idx[i])
    }
}

enum LoadedDict {
    Star(StarDict),
    Tsv(Vec<(String, String)>),
    Jsonl(Vec<JsonlEntry>),
}

/// 内置词典 JSONL 一行：词 / 音标 / 释义 / 词性。拼音词典释义为空、音标位放读音。
struct JsonlEntry {
    word: String,
    phonetic: String,
    definition: String,
}

static DICT_CACHE: OnceLock<Mutex<HashMap<String, Arc<LoadedDict>>>> = OnceLock::new();

fn dict_cache() -> &'static Mutex<HashMap<String, Arc<LoadedDict>>> {
    DICT_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn invalidate_dict_cache() {
    if let Ok(mut m) = dict_cache().lock() {
        m.clear();
    }
}

fn load_dict(dir: &Path, format: &str) -> Result<Arc<LoadedDict>, String> {
    let key = dir.to_string_lossy().into_owned();
    if let Ok(m) = dict_cache().lock() {
        if let Some(d) = m.get(&key) {
            return Ok(d.clone());
        }
    }
    let loaded = match format {
        "tsv" => {
            let f = find_tsv(dir)?;
            let raw = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
            let mut v = Vec::new();
            for line in raw.lines() {
                if let Some((w, d)) = line.split_once('\t') {
                    let w = w.trim();
                    if !w.is_empty() {
                        v.push((w.to_string(), d.trim().to_string()));
                    }
                }
            }
            LoadedDict::Tsv(v)
        }
        "jsonl" => {
            let f = find_jsonl(dir)?;
            let raw = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
            let mut v = Vec::new();
            for line in raw.lines() {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(j) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                let w = j.get("w").and_then(|x| x.as_str()).unwrap_or("").trim();
                if w.is_empty() {
                    continue;
                }
                v.push(JsonlEntry {
                    word: w.to_string(),
                    phonetic: j
                        .get("p")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                    definition: j
                        .get("d")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
            LoadedDict::Jsonl(v)
        }
        _ => LoadedDict::Star(load_stardict(dir)?),
    };
    let arc = Arc::new(loaded);
    if let Ok(mut m) = dict_cache().lock() {
        m.insert(key, arc.clone());
    }
    Ok(arc)
}

fn load_stardict(dir: &Path) -> Result<StarDict, String> {
    // 下载的 zip/tar 常带一层外层目录，.ifo 可能不在 dir 顶层 —— 递归找，再以它所在目录为基准。
    let ifo = find_file_ext(dir, "ifo").ok_or_else(|| "缺少 .ifo".to_string())?;
    let base = ifo.parent().unwrap_or(dir);
    let stem = ifo
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ifo_text = std::fs::read_to_string(&ifo).map_err(|e| e.to_string())?;
    let mut same_type = String::new();
    let mut offset_bits = 32u32;
    for line in ifo_text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "sametypesequence" => same_type = v.trim().to_string(),
                "idxoffsetbits" => offset_bits = v.trim().parse().unwrap_or(32),
                _ => {}
            }
        }
    }
    let idx_path = base.join(format!("{stem}.idx"));
    let idx_bytes = StarBytes::map(&idx_path).map_err(|e| format!("读 .idx 失败: {e}"))?;
    let idx = parse_idx(idx_bytes.as_slice(), offset_bits)?;
    // .dict.dz 优先（dictzip/gzip），否则 .dict
    let dz = base.join(format!("{stem}.dict.dz"));
    let plain = base.join(format!("{stem}.dict"));
    let data = if dz.exists() {
        let raw = std::fs::read(&dz).map_err(|e| format!("读 .dict.dz 失败: {e}"))?;
        let mut dec = flate2::read::GzDecoder::new(&raw[..]);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)
            .map_err(|e| format!("解压 .dict.dz 失败: {e}"))?;
        StarBytes::Owned(out)
    } else if plain.exists() {
        StarBytes::map(&plain).map_err(|e| format!("读 .dict 失败: {e}"))?
    } else {
        return Err("缺少 .dict / .dict.dz".into());
    };
    Ok(StarDict {
        idx,
        idx_bytes,
        data,
        same_type,
    })
}

fn parse_idx(bytes: &[u8], offset_bits: u32) -> Result<Vec<IdxEntry>, String> {
    let off_len = if offset_bits == 64 { 8 } else { 4 };
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        // 词：到 \0
        let nul = match bytes[i..].iter().position(|&b| b == 0) {
            Some(p) => i + p,
            None => break,
        };
        let word_len = nul - i;
        let mut p = nul + 1;
        if p + off_len + 4 > bytes.len() {
            break;
        }
        let offset = if off_len == 8 {
            u64::from_be_bytes(bytes[p..p + 8].try_into().unwrap())
        } else {
            u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap()) as u64
        };
        p += off_len;
        let size = u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap());
        out.push(IdxEntry {
            word_off: i,
            word_len,
            data_off: offset,
            data_size: size,
        });
        i = p + 4;
    }
    Ok(out)
}

/// 按 sametypesequence 从数据段提取纯文本释义。
fn extract_definition(sd: &StarDict, offset: u64, size: u32) -> String {
    let buf = sd.data.as_slice();
    let start = offset as usize;
    let end = start.saturating_add(size as usize).min(buf.len());
    if start >= buf.len() {
        return String::new();
    }
    let seg = &buf[start..end];
    let types = if sd.same_type.is_empty() {
        // 无 sametypesequence：每条数据首字节是类型，其余到 \0（简化处理单类型）
        if seg.is_empty() {
            return String::new();
        }
        vec![seg[0] as char]
    } else {
        sd.same_type.chars().collect()
    };
    let mut pos = if sd.same_type.is_empty() { 1 } else { 0 };
    let mut parts: Vec<String> = Vec::new();
    let n = types.len();
    for (i, t) in types.iter().enumerate() {
        if pos >= seg.len() {
            break;
        }
        let is_last = i == n - 1;
        let chunk: &[u8] = if is_last {
            &seg[pos..]
        } else {
            let nul = seg[pos..].iter().position(|&b| b == 0).map(|p| pos + p);
            match nul {
                Some(np) => {
                    let c = &seg[pos..np];
                    pos = np + 1;
                    c
                }
                None => &seg[pos..],
            }
        };
        match t {
            'm' | 't' | 'y' | 'g' | 'x' => {
                parts.push(String::from_utf8_lossy(chunk).trim().to_string());
            }
            'h' => parts.push(strip_html(&String::from_utf8_lossy(chunk))),
            'w' | 'P' => {
                // 音频/图片：跳过（二进制），不纳入文本
            }
            _ => {
                let s = String::from_utf8_lossy(chunk).trim().to_string();
                if !s.is_empty() {
                    parts.push(s);
                }
            }
        }
        if is_last {
            break;
        }
    }
    parts.join("\n").trim().to_string()
}

fn strip_html(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

// ---------------------------------------------------------------- 查词

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictHit {
    pub dict: String,
    pub word: String,
    pub definition: String,
    pub kind: String,
    pub phonetic: String,
    pub pinyin: Vec<String>,
    pub license: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictLookupResult {
    pub word: String,
    pub exact: Vec<DictHit>,
    pub prefix: Vec<DictHit>,
    pub online: Option<String>,
    /// 单汉字读音兜底（Unihan 缺失时用 pinyin crate）。
    pub pinyin: Vec<String>,
    /// 当前启用的词典本数：前端据此区分「无该词条」与「未导入/启用词典」。
    pub enabled_count: usize,
}

/// 拼音清洗：去空、按出现顺序去重；轻声（无声调符号）与同底带调读音并存时只留带调的
/// （Unihan 的 kHanyuPinlu 常把「个」记成 gè 与 ge 两条，展示上不应重复）。
fn clean_pinyin(vals: Vec<String>) -> Vec<String> {
    fn base(s: &str) -> String {
        s.chars()
            .map(|c| match c {
                'ā' | 'á' | 'ǎ' | 'à' => 'a',
                'ē' | 'é' | 'ě' | 'è' => 'e',
                'ī' | 'í' | 'ǐ' | 'ì' => 'i',
                'ō' | 'ó' | 'ǒ' | 'ò' => 'o',
                'ū' | 'ú' | 'ǔ' | 'ù' => 'u',
                'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' => 'ü',
                _ => c,
            })
            .collect()
    }
    let mut out: Vec<String> = Vec::new();
    for v in vals {
        let v = v.trim().to_string();
        if v.is_empty() || out.iter().any(|x| x == &v) {
            continue;
        }
        out.push(v);
    }
    let toned: Vec<String> = out
        .iter()
        .filter(|s| base(s) != **s)
        .map(|s| base(s))
        .collect();
    out.retain(|s| base(s) != *s || !toned.iter().any(|b| b == &base(s)));
    out
}

fn mk_hit(
    name: &str,
    kind: &str,
    license: &str,
    word: &str,
    definition: &str,
    phonetic: &str,
    pinyin: Vec<String>,
) -> DictHit {
    DictHit {
        dict: name.into(),
        word: word.into(),
        definition: definition.into(),
        kind: kind.into(),
        phonetic: phonetic.into(),
        pinyin,
        license: license.into(),
    }
}

fn lookup_one(
    loaded: &LoadedDict,
    name: &str,
    kind: &str,
    license: &str,
    word: &str,
) -> (Vec<DictHit>, Vec<DictHit>) {
    let wl = word.to_lowercase();
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    match loaded {
        LoadedDict::Tsv(v) => {
            for (w, d) in v {
                let lw = w.to_lowercase();
                if lw == wl {
                    exact.push(mk_hit(name, kind, license, w, d, "", Vec::new()));
                } else if lw.starts_with(&wl) && prefix.len() < PREFIX_LIMIT {
                    prefix.push(mk_hit(name, kind, license, w, d, "", Vec::new()));
                }
            }
        }
        LoadedDict::Jsonl(v) => {
            for e in v {
                let lw = e.word.to_lowercase();
                let py = if kind == "pronunciation" {
                    clean_pinyin(
                        e.phonetic
                            .split_whitespace()
                            .map(|s| s.to_string())
                            .collect(),
                    )
                } else {
                    Vec::new()
                };
                if lw == wl {
                    exact.push(mk_hit(
                        name,
                        kind,
                        license,
                        &e.word,
                        &e.definition,
                        &e.phonetic,
                        py,
                    ));
                } else if lw.starts_with(&wl) && prefix.len() < PREFIX_LIMIT {
                    prefix.push(mk_hit(
                        name,
                        kind,
                        license,
                        &e.word,
                        &e.definition,
                        &e.phonetic,
                        Vec::new(),
                    ));
                }
            }
        }
        LoadedDict::Star(sd) => {
            // idx 按词排序，二分找精确；词在 idx_bytes 里按偏移解码，不整本建 String。
            let pos = sd
                .idx
                .binary_search_by(|e| sd.word_of_entry(e).to_lowercase().cmp(&wl));
            match pos {
                Ok(i) => {
                    let e = &sd.idx[i];
                    let w = sd.word_at(i).to_string();
                    exact.push(mk_hit(
                        name,
                        kind,
                        license,
                        &w,
                        &extract_definition(sd, e.data_off, e.data_size),
                        "",
                        Vec::new(),
                    ));
                }
                Err(i) => {
                    // 朗道这类含全角词的 idx 按字节序偶有小写非单调，二分落点之后
                    // 可能漏掉真正命中项：向后取前缀，同时向前回探几格兜底。
                    for j in i..sd.idx.len() {
                        if prefix.len() >= PREFIX_LIMIT {
                            break;
                        }
                        let w = sd.word_at(j);
                        if !w.to_lowercase().starts_with(&wl) {
                            break;
                        }
                        let e = &sd.idx[j];
                        prefix.push(mk_hit(
                            name,
                            kind,
                            license,
                            w,
                            &extract_definition(sd, e.data_off, e.data_size),
                            "",
                            Vec::new(),
                        ));
                    }
                }
            }
        }
    }
    (exact, prefix)
}

fn online_dictionary(word: &str) -> Option<String> {
    let url = format!(
        "https://api.dictionaryapi.dev/api/v2/entries/en/{}",
        urlencode(word)
    );
    let resp = agent().get(&url).call().ok()?;
    let v: serde_json::Value = resp.into_json().ok()?;
    let arr = v.as_array()?;
    let mut out = String::new();
    for entry in arr.iter().take(2) {
        if let Some(ph) = entry.get("phonetic").and_then(|p| p.as_str()) {
            if !ph.is_empty() {
                out.push_str(&format!("{ph}\n"));
            }
        }
        if let Some(meanings) = entry.get("meanings").and_then(|m| m.as_array()) {
            for m in meanings.iter().take(4) {
                let pos = m.get("partOfSpeech").and_then(|p| p.as_str()).unwrap_or("");
                if let Some(defs) = m.get("definitions").and_then(|d| d.as_array()) {
                    for d in defs.iter().take(3) {
                        if let Some(def) = d.get("definition").and_then(|x| x.as_str()) {
                            out.push_str(&format!("[{pos}] {def}\n"));
                        }
                    }
                }
            }
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn license_for(name: &str, builtin: bool) -> String {
    if !builtin {
        return String::new();
    }
    match name {
        "unihan-pinyin" => "Unicode License".into(),
        "ecdict-mini" => "MIT (ECDICT)".into(),
        "cc-cedict-mini" => "CC BY-SA 4.0 (CC-CEDICT, MDBG)".into(),
        _ => String::new(),
    }
}

/// 单汉字读音兜底：Unihan 之外用 pinyin crate 取带调拼音（多音字以 Unihan 为准）。
fn pinyin_fallback(word: &str) -> Vec<String> {
    use pinyin::ToPinyin;
    let mut chars = word.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Vec::new();
    };
    if !('\u{4e00}'..='\u{9fff}').contains(&c) {
        return Vec::new();
    }
    match c.to_pinyin() {
        Some(py) => vec![py.with_tone().to_string()],
        None => Vec::new(),
    }
}

fn dict_lookup_blocking(word: String) -> Result<DictLookupResult, String> {
    let word = word.trim().to_string();
    if word.is_empty() {
        return Err("没有可查的词".into());
    }
    let conn = open_conn()?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {DICT_COLS} FROM dictionaries WHERE enabled=1 ORDER BY builtin DESC, id"
        ))
        .map_err(|e| e.to_string())?;
    let dicts: Vec<DictInfo> = stmt
        .query_map([], row_to_info)
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    for d in &dicts {
        let dir = PathBuf::from(&d.dir_path);
        if !dir.is_dir() {
            continue;
        }
        let Ok(loaded) = load_dict(&dir, &d.format) else {
            continue;
        };
        let license = license_for(&d.name, d.builtin);
        let (e, p) = lookup_one(&loaded, &d.name, &d.kind, &license, &word);
        exact.extend(e);
        for h in p {
            if prefix.len() < PREFIX_LIMIT {
                prefix.push(h);
            }
        }
    }
    // 单汉字：本地无读音命中时用 pinyin crate 兜底。
    let has_pron = exact
        .iter()
        .any(|h| h.kind == "pronunciation" && !h.pinyin.is_empty());
    let pinyin = if !has_pron {
        pinyin_fallback(&word)
    } else {
        Vec::new()
    };
    // 在线回退：本地无精确命中、且是纯英文短词时查 dictionaryapi.dev。
    let online = if exact.is_empty() && is_english_word(&word) {
        online_dictionary(&word)
    } else {
        None
    };
    Ok(DictLookupResult {
        word,
        exact,
        prefix,
        online,
        pinyin,
        enabled_count: dicts.len(),
    })
}

fn is_english_word(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 40
        && !has_cjk(s)
        && s.chars()
            .all(|c| c.is_ascii_alphabetic() || c == '-' || c == ' ')
}

#[tauri::command]
pub async fn dict_lookup(word: String) -> Result<DictLookupResult, String> {
    tauri::async_runtime::spawn_blocking(move || dict_lookup_blocking(word))
        .await
        .map_err(|e| format!("查词任务失败: {e}"))?
}

// ---------------------------------------------------------------- 内置词典 seeding / 下载

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager};

/// 内置词典资源目录：优先环境变量（测试覆盖），其次 Tauri resource_dir/dicts/builtin。
fn builtin_src(app: &AppHandle) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BOOKSHELF_BUILTIN_DIR") {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            return Some(pb);
        }
    }
    let rd = app.path().resource_dir().ok()?;
    let p = rd.join("dicts").join("builtin");
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

fn builtin_kind(name: &str) -> &'static str {
    if name.contains("pinyin") || name.contains("unihan") {
        "pronunciation"
    } else if name.contains("cedict") {
        "translation"
    } else {
        "definition"
    }
}

/// 在 dir 下（含子目录，深度 ≤4）找第一个扩展名匹配的文件。
/// 下载解压的 StarDict 常带一层外层目录，不能用 read_dir 只扫顶层。
fn find_file_ext(dir: &Path, ext: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    let mut depth = 0;
    while !stack.is_empty() && depth <= 4 {
        let mut next = Vec::new();
        for d in stack {
            let Ok(rd) = std::fs::read_dir(d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some(ext) {
                    return Some(p);
                }
                if p.is_dir() {
                    next.push(p);
                }
            }
        }
        stack = next;
        depth += 1;
    }
    None
}

fn dir_has_ext(dir: &Path, ext: &str) -> bool {
    find_file_ext(dir, ext).is_some()
}

/// 首启把随包内置词典复制到数据目录并登记（builtin=1）；幂等，已存在则跳过。
#[tauri::command]
pub fn dict_seed_builtin(app: AppHandle) -> Result<i64, String> {
    let Some(src) = builtin_src(&app) else {
        return Ok(0);
    };
    let conn = open_conn()?;
    let mut seeded = 0i64;
    let entries = std::fs::read_dir(&src).map_err(|e| e.to_string())?;
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let exists: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM dictionaries WHERE name=?1",
                rusqlite::params![name],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?
            > 0;
        let dest_dir = dicts_root().join("builtin").join(&name);
        std::fs::create_dir_all(&dest_dir).map_err(|e| format!("创建内置词典目录失败: {e}"))?;
        let dest_file = dest_dir.join(format!("{name}.jsonl"));
        // 文件缺失或大小变化时重新复制（升级覆盖）。
        let need_copy = !dest_file.exists()
            || std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0)
                != std::fs::metadata(&dest_file)
                    .map(|m| m.len())
                    .unwrap_or(u64::MAX);
        if need_copy {
            std::fs::copy(&p, &dest_file).map_err(|e| format!("复制内置词典失败: {e}"))?;
            invalidate_dict_cache();
        }
        let count = count_entries(&dest_dir, "jsonl").unwrap_or(0);
        if exists {
            // 0.2.12：内置词典已登记时，每次启动对齐真实词条数与 kind（修复历史 seed 计数不准）
            conn.execute(
                "UPDATE dictionaries SET entry_count=?1, dir_path=?2, format='jsonl', kind=?3 WHERE name=?4",
                rusqlite::params![
                    count,
                    dest_dir.to_string_lossy(),
                    builtin_kind(&name),
                    name
                ],
            )
            .map_err(|e| format!("更新内置词典登记失败: {e}"))?;
            continue;
        }
        insert_dict_row(
            &conn,
            &name,
            "jsonl",
            &dest_dir,
            count,
            builtin_kind(&name),
            true,
        )?;
        seeded += 1;
    }
    Ok(seeded)
}

/// 恢复内置词典：删除 builtin 登记与目录后重新 seeding。
#[tauri::command]
pub fn dict_reset_builtin(app: AppHandle) -> Result<i64, String> {
    {
        let conn = open_conn()?;
        let dirs: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT dir_path FROM dictionaries WHERE builtin=1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.filter_map(|r| r.ok()).collect()
        };
        conn.execute("DELETE FROM dictionaries WHERE builtin=1", [])
            .map_err(|e| e.to_string())?;
        for d in dirs {
            let _ = std::fs::remove_dir_all(d);
        }
        invalidate_dict_cache();
    }
    dict_seed_builtin(app)
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub format: String,
    pub download_url: String,
    /// 主地址失败时按序重试的镜像（内容与主地址一致，SHA256 相同）。
    #[serde(default)]
    pub mirrors: Vec<String>,
    pub size_bytes: i64,
    pub sha256: String,
    pub license: String,
    pub source_url: String,
    pub verified: bool,
}

fn catalog_path(app: &AppHandle) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("BOOKSHELF_DICT_CATALOG") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let rd = app.path().resource_dir().ok()?;
    let p = rd.join("dicts").join("catalog.json");
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

#[tauri::command]
pub fn dict_catalog(app: AppHandle) -> Result<Vec<CatalogEntry>, String> {
    let Some(p) = catalog_path(&app) else {
        return Ok(Vec::new());
    };
    let raw = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    serde_json::from_str(&raw).map_err(|e| format!("catalog 解析失败: {e}"))
}

static DL_CANCEL: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub fn dict_download_cancel() {
    DL_CANCEL.store(true, Ordering::SeqCst);
}

/// 下载大词典：流式下载 → 大小/SHA256 校验 → 路径守卫 → 解压安装 → 登记。
/// 进度经 "dict-download-progress" 事件推送；可经 dict_download_cancel 取消。
#[tauri::command]
pub async fn dict_download(app: AppHandle, id: String) -> Result<DictInfo, String> {
    DL_CANCEL.store(false, Ordering::SeqCst);
    let cat = dict_catalog(app.clone())?;
    let entry = cat
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| "catalog 里没有该词典".to_string())?;
    if entry.download_url.is_empty() || !entry.verified {
        return Err("该词典下载地址尚未核实，暂不可下载".into());
    }
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || download_blocking(app2, entry))
        .await
        .map_err(|e| format!("下载任务失败: {e}"))?
}

/// 解压上限：防止恶意/损坏的压缩包把磁盘撑爆（正常大词典解压后 < 300MB）。
const MAX_DECOMPRESSED: u64 = 512 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 4096;

/// CC-CEDICT 行 `漢字 汉字 [pin1 yin1] /释义1/释义2/` → 项目 JSONL。
/// 同简体词的多条（多音字/多义）合并：拼音去重并列、释义合并；繁体与简体不同时另出一条。
fn cedict_to_jsonl(text: &str) -> (String, usize) {
    use std::collections::BTreeMap;
    #[derive(Default)]
    struct Agg {
        py: Vec<String>,
        defs: Vec<String>,
    }
    let mut map: BTreeMap<String, Agg> = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(ob) = line.find(" [") else { continue };
        let Some(cb) = line[ob..].find(']') else {
            continue;
        };
        let cb = ob + cb;
        let head = &line[..ob];
        let pinyin = line[ob + 2..cb].trim().to_string();
        let mut it = head.split_whitespace();
        let (Some(trad), Some(simp)) = (it.next(), it.next()) else {
            continue;
        };
        let defs: Vec<String> = line[cb + 1..]
            .split('/')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if defs.is_empty() {
            continue;
        }
        for w in [simp, trad] {
            let e = map.entry(w.to_string()).or_default();
            if !pinyin.is_empty() && !e.py.contains(&pinyin) {
                e.py.push(pinyin.clone());
            }
            for d in &defs {
                if !e.defs.contains(d) {
                    e.defs.push(d.clone());
                }
            }
        }
    }
    let mut out = String::new();
    let mut n = 0usize;
    for (w, agg) in &map {
        let rec = serde_json::json!({"w": w, "p": agg.py.join(" ; "), "d": agg.defs.join("\n")});
        out.push_str(&rec.to_string());
        out.push('\n');
        n += 1;
    }
    (out, n)
}

/// ECDICT 官方 CSV → 项目 JSONL（全量，剔除空释义）。translation 里的字面 `\n` 还原为换行。
fn ecdict_csv_to_jsonl(bytes: &[u8]) -> Result<(String, usize), String> {
    let mut rdr = csv::ReaderBuilder::new().flexible(true).from_reader(bytes);
    let headers = rdr
        .headers()
        .map_err(|e| format!("CSV 表头解析失败: {e}"))?
        .clone();
    let idx = |name: &str| headers.iter().position(|h| h == name);
    let (Some(iw), Some(it)) = (idx("word"), idx("translation")) else {
        return Err("CSV 缺少 word/translation 列，不是 ECDICT 格式".into());
    };
    let ip = idx("phonetic");
    let ips = idx("pos");
    let mut out = String::new();
    let mut n = 0usize;
    for rec in rdr.records() {
        let rec = rec.map_err(|e| format!("CSV 行解析失败: {e}"))?;
        let w = rec.get(iw).unwrap_or("").trim();
        let tr = rec
            .get(it)
            .unwrap_or("")
            .replace("\\n", "\n")
            .trim()
            .to_string();
        if w.is_empty() || tr.is_empty() {
            continue;
        }
        let ph = ip.and_then(|i| rec.get(i)).unwrap_or("").trim();
        let pos = ips.and_then(|i| rec.get(i)).unwrap_or("").trim();
        let j = serde_json::json!({"w": w, "p": ph, "d": tr, "pos": pos});
        out.push_str(&j.to_string());
        out.push('\n');
        n += 1;
    }
    Ok((out, n))
}

/// gzip 魔数开头则解压（带解压上限），否则原样返回。
fn maybe_gunzip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 2 || bytes[0] != 0x1f || bytes[1] != 0x8b {
        return Ok(bytes.to_vec());
    }
    use std::io::Read;
    let mut dec = flate2::read::GzDecoder::new(bytes);
    let mut out = Vec::new();
    dec.by_ref()
        .take(MAX_DECOMPRESSED + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("gz 解压失败: {e}"))?;
    if out.len() as u64 > MAX_DECOMPRESSED {
        return Err("解压后超过 512MB 上限，已拒绝".into());
    }
    Ok(out)
}

/// 依次尝试主地址与镜像，流式下载到临时文件；返回字节。任何一步失败都清理临时文件。
fn fetch_with_mirrors(
    app: &AppHandle,
    entry: &CatalogEntry,
    tmp: &Path,
) -> Result<Vec<u8>, String> {
    let urls: Vec<&str> = std::iter::once(entry.download_url.as_str())
        .chain(entry.mirrors.iter().map(|s| s.as_str()))
        .collect();
    let mut last_err = String::from("没有可用下载地址");
    for url in urls {
        if url.is_empty() {
            continue;
        }
        match fetch_one(app, entry, tmp, url) {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                last_err = format!("{url} → {e}");
                let _ = std::fs::remove_file(tmp);
                if DL_CANCEL.load(Ordering::SeqCst) {
                    return Err("已取消下载".into());
                }
            }
        }
    }
    Err(format!("下载失败（已尝试主地址与镜像）：{last_err}"))
}

fn fetch_one(
    app: &AppHandle,
    entry: &CatalogEntry,
    tmp: &Path,
    url: &str,
) -> Result<Vec<u8>, String> {
    let resp = agent()
        .get(url)
        .timeout(std::time::Duration::from_secs(600))
        .call()
        .map_err(|e| format!("连接失败: {e}"))?;
    let total = entry.size_bytes.max(0);
    let mut file = std::fs::File::create(tmp).map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut received = 0i64;
    use std::io::{Read, Write};
    loop {
        if DL_CANCEL.load(Ordering::SeqCst) {
            drop(file);
            let _ = std::fs::remove_file(tmp);
            return Err("已取消下载".into());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("读取失败: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        received += n as i64;
        let _ = app.emit(
            "dict-download-progress",
            serde_json::json!({"id": entry.id, "received": received, "total": total}),
        );
    }
    drop(file);
    let bytes = std::fs::read(tmp).map_err(|e| e.to_string())?;
    if total > 0 && bytes.len() as i64 != total {
        return Err(format!("大小不符：期望 {total}，实际 {}", bytes.len()));
    }
    let sha = sha256_hex(&bytes);
    if !entry.sha256.is_empty() && !sha.eq_ignore_ascii_case(&entry.sha256) {
        return Err("SHA256 校验失败，文件可能损坏或被篡改".into());
    }
    Ok(bytes)
}

fn download_blocking(app: AppHandle, entry: CatalogEntry) -> Result<DictInfo, String> {
    let dl_dir = dicts_root().join("downloads");
    std::fs::create_dir_all(&dl_dir).map_err(|e| e.to_string())?;
    let tmp = dl_dir.join(format!("{}.part", entry.id));
    let bytes = fetch_with_mirrors(&app, &entry, &tmp)?;
    // 安装目录路径守卫：必须落在 dicts_root 内，禁止穿越。
    let dest = dicts_root().join(&entry.id);
    let root = dicts_root();
    if !dest.starts_with(&root)
        || entry.id.contains("..")
        || entry.id.contains('/')
        || entry.id.contains('\\')
    {
        let _ = std::fs::remove_file(&tmp);
        return Err("非法安装路径".into());
    }
    // 不覆盖已有词典：同名已登记时拒绝，提示先删除。
    {
        let conn = open_conn()?;
        let exists: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM dictionaries WHERE name=?1",
                rusqlite::params![entry.name],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?
            > 0;
        if exists {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "已存在同名词典「{}」，请先在词典列表删除后再下载",
                entry.name
            ));
        }
    }
    let install = install_payload(&entry, &bytes, &dest);
    let _ = std::fs::remove_file(&tmp);
    let (fmt, count) = match install {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(e);
        }
    };
    invalidate_dict_cache();
    let conn = open_conn()?;
    let info = insert_dict_row(&conn, &entry.name, &fmt, &dest, count, &entry.kind, false)?;
    Ok(info)
}

/// 把校验过的字节安装到 dest：gz 解压 / CEDICT、CSV 转 JSONL / zip 安全解压 / 裸文件。
/// 返回 (登记格式, 词条数)。失败由调用方清理目录。
fn install_payload(
    entry: &CatalogEntry,
    bytes: &[u8],
    dest: &Path,
) -> Result<(String, i64), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let payload = maybe_gunzip(bytes)?;
    match entry.format.as_str() {
        "cedict" => {
            let text =
                String::from_utf8(payload).map_err(|_| "CEDICT 内容不是 UTF-8".to_string())?;
            let (jsonl, n) = cedict_to_jsonl(&text);
            if n == 0 {
                return Err("CEDICT 解析结果为空，文件可能不对".into());
            }
            std::fs::write(dest.join(format!("{}.jsonl", entry.id)), jsonl)
                .map_err(|e| e.to_string())?;
            Ok(("jsonl".into(), n as i64))
        }
        "csv" => {
            let (jsonl, n) = ecdict_csv_to_jsonl(&payload)?;
            if n == 0 {
                return Err("ECDICT CSV 解析结果为空".into());
            }
            std::fs::write(dest.join(format!("{}.jsonl", entry.id)), jsonl)
                .map_err(|e| e.to_string())?;
            Ok(("jsonl".into(), n as i64))
        }
        "zip" => {
            let cursor = std::io::Cursor::new(bytes);
            let mut zip = zip::ZipArchive::new(cursor).map_err(|e| format!("解压失败: {e}"))?;
            if zip.len() > MAX_ZIP_ENTRIES {
                return Err(format!("压缩包条目超过 {} 上限", MAX_ZIP_ENTRIES));
            }
            let mut written: u64 = 0;
            for i in 0..zip.len() {
                let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
                let Some(rel) = f.enclosed_name() else {
                    continue; // 跳过含 .. 的恶意条目
                };
                let out = dest.join(rel);
                if !out.starts_with(dest) {
                    continue;
                }
                if f.is_dir() {
                    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                } else {
                    written += f.size();
                    if written > MAX_DECOMPRESSED {
                        return Err("解压后超过 512MB 上限，已拒绝".into());
                    }
                    if let Some(parent) = out.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut o = std::fs::File::create(&out).map_err(|e| e.to_string())?;
                    std::io::copy(&mut f, &mut o).map_err(|e| e.to_string())?;
                }
            }
            let fmt = if dir_has_ext(dest, "jsonl") {
                "jsonl"
            } else if dir_has_ext(dest, "ifo") {
                "stardict"
            } else {
                "tsv"
            };
            let count = count_entries(dest, fmt).unwrap_or(0);
            Ok((fmt.into(), count))
        }
        "tarbz2" => {
            // 星際譯王官方的 .tar.bz2（如朗道）：bzip2 解压 → tar 展开，再按目录探测格式。
            let dec = bzip2::read::BzDecoder::new(bytes);
            let mut ar = tar::Archive::new(dec);
            let mut written: u64 = 0;
            let mut count_files = 0usize;
            for entry in ar.entries().map_err(|e| format!("tar 读取失败: {e}"))? {
                let mut f = entry.map_err(|e| format!("tar 条目失败: {e}"))?;
                let Ok(p) = f.path() else {
                    continue;
                };
                // 路径穿越守卫：剥掉开头 ./ 与根，必须仍落在 dest 内。
                let rel: PathBuf = p
                    .components()
                    .skip_while(|c| {
                        matches!(
                            c,
                            std::path::Component::CurDir | std::path::Component::RootDir
                        )
                    })
                    .collect();
                if rel.as_os_str().is_empty() {
                    continue;
                }
                let out = dest.join(&rel);
                if !out.starts_with(dest) {
                    continue;
                }
                if f.header().entry_type().is_dir() {
                    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                } else if f.header().entry_type().is_file() {
                    count_files += 1;
                    if count_files > MAX_ZIP_ENTRIES {
                        return Err(format!("压缩包条目超过 {MAX_ZIP_ENTRIES} 上限"));
                    }
                    written += f.size();
                    if written > MAX_DECOMPRESSED {
                        return Err("解压后超过 512MB 上限，已拒绝".into());
                    }
                    if let Some(parent) = out.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    let mut o = std::fs::File::create(&out).map_err(|e| e.to_string())?;
                    std::io::copy(&mut f, &mut o).map_err(|e| e.to_string())?;
                }
            }
            let fmt = if dir_has_ext(dest, "jsonl") {
                "jsonl"
            } else if dir_has_ext(dest, "ifo") {
                "stardict"
            } else {
                "tsv"
            };
            let count = count_entries(dest, fmt).unwrap_or(0);
            Ok((fmt.into(), count))
        }
        _ => {
            // 裸文件（jsonl/tsv）直接落盘。
            let fname = entry
                .download_url
                .rsplit('/')
                .next()
                .unwrap_or("dict.dat")
                .trim_end_matches(".gz")
                .to_string();
            std::fs::write(dest.join(fname), &payload).map_err(|e| e.to_string())?;
            let fmt = if dir_has_ext(dest, "jsonl") {
                "jsonl"
            } else if dir_has_ext(dest, "ifo") {
                "stardict"
            } else {
                "tsv"
            };
            let count = count_entries(dest, fmt).unwrap_or(0);
            Ok((fmt.into(), count))
        }
    }
}

// ---------------------------------------------------------------- 单测

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn langs_auto_detect() {
        assert_eq!(
            resolve_langs("auto", "auto", "你好世界"),
            ("zh-CN".into(), "en".into())
        );
        assert_eq!(
            resolve_langs("auto", "auto", "hello world"),
            ("en".into(), "zh-CN".into())
        );
        assert_eq!(
            resolve_langs("en", "auto", "hello"),
            ("en".into(), "zh-CN".into())
        );
        assert_eq!(
            resolve_langs("auto", "en", "你好"),
            ("zh-CN".into(), "en".into())
        );
    }

    #[test]
    fn url_encode_basic() {
        assert_eq!(urlencode("hello world"), "hello%20world");
        assert_eq!(urlencode("a&b=c"), "a%26b%3Dc");
        assert_eq!(urlencode("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn english_word_gate() {
        assert!(is_english_word("hello"));
        assert!(is_english_word("well-being"));
        assert!(!is_english_word("你好"));
        assert!(!is_english_word(
            "hello world this is a very long sentence over forty chars"
        ));
        assert!(!is_english_word("abc123"));
    }

    #[test]
    fn idx_parse_32bit() {
        // word "ab"\0 + offset(4)=0 + size(4)=3
        let mut b = Vec::new();
        b.extend_from_slice(b"ab\0");
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&3u32.to_be_bytes());
        let idx = parse_idx(&b, 32).unwrap();
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].word_off, 0);
        assert_eq!(idx[0].word_len, 2);
        assert_eq!(idx[0].data_off, 0);
        assert_eq!(idx[0].data_size, 3);
    }

    #[test]
    fn idx_parse_64bit() {
        let mut b = Vec::new();
        b.extend_from_slice(b"cd\0");
        b.extend_from_slice(&5u64.to_be_bytes());
        b.extend_from_slice(&2u32.to_be_bytes());
        let idx = parse_idx(&b, 64).unwrap();
        assert_eq!(idx.len(), 1);
        assert_eq!(idx[0].word_off, 0);
        assert_eq!(idx[0].word_len, 2);
        assert_eq!(idx[0].data_off, 5);
        assert_eq!(idx[0].data_size, 2);
    }

    #[test]
    fn definition_sametypesequence() {
        let sd = StarDict {
            idx: vec![],
            idx_bytes: StarBytes::Owned(vec![]),
            data: StarBytes::Owned(b"hello\x00world".to_vec()),
            same_type: "mm".into(),
        };
        assert_eq!(extract_definition(&sd, 0, 11), "hello\nworld");
        let sd_h = StarDict {
            idx: vec![],
            idx_bytes: StarBytes::Owned(vec![]),
            data: StarBytes::Owned(b"<b>hi</b> there".to_vec()),
            same_type: "h".into(),
        };
        assert_eq!(extract_definition(&sd_h, 0, 15), "hi there");
    }

    #[test]
    fn tsv_lookup_exact_prefix() {
        let loaded = LoadedDict::Tsv(vec![
            ("apple".into(), "苹果".into()),
            ("application".into(), "应用".into()),
            ("apply".into(), "申请".into()),
        ]);
        let (e, p) = lookup_one(&loaded, "测试", "definition", "", "app");
        assert!(e.is_empty());
        assert_eq!(p.len(), 3);
        let (e2, _) = lookup_one(&loaded, "测试", "definition", "", "apple");
        assert_eq!(e2.len(), 1);
        assert_eq!(e2[0].definition, "苹果");
        assert_eq!(e2[0].kind, "definition");
    }

    #[test]
    fn jsonl_lookup_pronunciation_and_definition() {
        let loaded = LoadedDict::Jsonl(vec![
            JsonlEntry {
                word: "好".into(),
                phonetic: "hǎo hào".into(),
                definition: String::new(),
            },
            JsonlEntry {
                word: "apple".into(),
                phonetic: "ˈæpl".into(),
                definition: "苹果".into(),
            },
        ]);
        let (e, _) = lookup_one(
            &loaded,
            "unihan-pinyin",
            "pronunciation",
            "Unicode License",
            "好",
        );
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].pinyin, vec!["hǎo".to_string(), "hào".to_string()]);
        assert_eq!(e[0].license, "Unicode License");
        let (e2, _) = lookup_one(&loaded, "ecdict-mini", "definition", "MIT", "apple");
        assert_eq!(e2.len(), 1);
        assert_eq!(e2[0].phonetic, "ˈæpl");
        assert!(e2[0].pinyin.is_empty());
    }

    #[test]
    fn pinyin_fallback_single_char() {
        assert!(!pinyin_fallback("好").is_empty());
        assert!(pinyin_fallback("apple").is_empty()); // 非单汉字
        assert!(pinyin_fallback("你好").is_empty()); // 多字不兜底
    }

    #[test]
    fn builtin_kind_and_license() {
        assert_eq!(builtin_kind("unihan-pinyin"), "pronunciation");
        assert_eq!(builtin_kind("ecdict-mini"), "definition");
        assert_eq!(license_for("unihan-pinyin", true), "Unicode License");
        assert_eq!(license_for("ecdict-mini", true), "MIT (ECDICT)");
        assert_eq!(license_for("my-dict", false), "");
    }

    #[test]
    fn sanitize_name_safe() {
        assert_eq!(sanitize_name("我的词典 v1"), "我的词典_v1");
        assert!(!sanitize_name("").is_empty());
        assert_eq!(sanitize_name("oxford-dict"), "oxford-dict");
        assert!(sanitize_name("..").starts_with("dict_"));
    }

    #[test]
    fn clean_pinyin_dedup_and_neutral_merge() {
        // 「个」：gè 与轻声 ge 并存只留 gè；完全重复去掉；顺序保留。
        assert_eq!(
            clean_pinyin(vec![
                "gè".into(),
                "ge".into(),
                "gè".into(),
                "gě".into(),
                "gàn".into()
            ]),
            vec!["gè".to_string(), "gě".to_string(), "gàn".to_string()]
        );
        // 「好」：合法多音字保留。
        assert_eq!(
            clean_pinyin(vec!["hǎo".into(), "hào".into(), "hǎo".into()]),
            vec!["hǎo".to_string(), "hào".to_string()]
        );
        // 只有轻声读音时不丢。
        assert_eq!(
            clean_pinyin(vec!["de".into(), "de".into()]),
            vec!["de".to_string()]
        );
        // 空串剔除。
        assert_eq!(
            clean_pinyin(vec!["".into(), "  ".into(), "ma".into()]),
            vec!["ma".to_string()]
        );
    }

    #[test]
    fn cedict_parse_merge_and_traditional() {
        let src = "# comment\n中國 中国 [Zhong1 guo2] /China/Chinese/\n中國 中国 [Zhong1 guo2] /PRC/\n个 個 [ge4] /individual/\n";
        let (jsonl, n) = cedict_to_jsonl(src);
        // 中国/中國/个/個 四条；「中国」两条释义合并、拼音不重复。
        assert_eq!(n, 4);
        let zh: serde_json::Value = jsonl
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .find(|v: &serde_json::Value| v["w"] == "中国")
            .unwrap();
        assert_eq!(zh["p"], "Zhong1 guo2");
        assert!(zh["d"].as_str().unwrap().contains("China"));
        assert!(zh["d"].as_str().unwrap().contains("PRC"));
        assert!(jsonl.lines().any(|l| l.contains("\"w\":\"個\"")));
    }

    #[test]
    fn ecdict_csv_convert_skips_empty_translation() {
        let csv = "word,phonetic,definition,translation,pos,collins,oxford,tag,bnc,frq,exchange,detail,audio\napple,ˈæpl,,苹果,n.,3,1,,,,,,\nzzz,,,,,0,0,,,,,,\n";
        let (jsonl, n) = ecdict_csv_to_jsonl(csv.as_bytes()).unwrap();
        assert_eq!(n, 1);
        assert!(jsonl.contains("\"w\":\"apple\""));
        assert!(jsonl.contains("苹果"));
        assert!(ecdict_csv_to_jsonl(b"foo,bar\n1,2\n").is_err());
    }

    #[test]
    fn gunzip_roundtrip_and_passthrough() {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all("你好 hello".as_bytes()).unwrap();
        let gz = enc.finish().unwrap();
        assert_eq!(maybe_gunzip(&gz).unwrap(), "你好 hello".as_bytes());
        assert_eq!(maybe_gunzip(b"plain").unwrap(), b"plain");
        // 损坏的 gz 报错而不是 panic。
        assert!(maybe_gunzip(&[0x1f, 0x8b, 0x00, 0xff]).is_err());
    }

    /// 手工验证：仓库根目录已解压的 StarDict 词典（mmap 加载 + 二分 + 释义提取）。
    /// 只在本机有词典目录时才有意义，CI 无此目录自动跳过。
    #[test]
    #[ignore = "需要仓库根目录已解压的 StarDict 词典，本地验证用"]
    fn local_stardict_load_and_lookup() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let langdao = root.join("stardict-langdao-ce-gb-2.4.2");
        let ecdict = root.join("stardict-ecdict-2.4.2");
        if !langdao.is_dir() && !ecdict.is_dir() {
            eprintln!("跳过：未找到本地词典目录");
            return;
        }
        if langdao.is_dir() {
            let sd = load_stardict(&langdao).unwrap();
            assert_eq!(sd.idx.len(), 405719, "朗道词条数应对上 .ifo 的 wordcount");
            let loaded = LoadedDict::Star(sd);
            let (exact, _) = lookup_one(&loaded, "朗道汉英字典5.0", "translation", "", "一");
            assert!(!exact.is_empty(), "朗道查「一」应有命中");
            assert!(!exact[0].definition.is_empty());
        }
        if ecdict.is_dir() {
            let sd = load_stardict(&ecdict).unwrap();
            assert_eq!(
                sd.idx.len(),
                3_402_564,
                "ECDICT 词条数应对上 .ifo 的 wordcount"
            );
            let loaded = LoadedDict::Star(sd);
            let (exact, _) = lookup_one(&loaded, "简明英汉字典增强版", "definition", "", "hello");
            assert!(!exact.is_empty(), "ECDICT 查「hello」应有命中");
            assert!(!exact[0].definition.is_empty());
        }
    }

    #[test]
    fn detect_kind_cjk_vs_latin() {
        let dir = std::env::temp_dir().join("bs_kind_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 造一个只含一条词条的 .idx：词头 \0 + offset(4) + size(4)
        let mk = |name: &str, head: &[u8]| {
            let p = dir.join(name);
            let mut b = head.to_vec();
            b.push(0);
            b.extend_from_slice(&0u32.to_be_bytes());
            b.extend_from_slice(&1u32.to_be_bytes());
            std::fs::write(&p, &b).unwrap();
            p
        };
        let cjk = mk("cjk.idx", "一".as_bytes());
        let latin = mk("latin.idx", b"a");
        assert_eq!(
            detect_kind("stardict", std::slice::from_ref(&cjk)),
            "translation"
        );
        assert_eq!(
            detect_kind("stardict", std::slice::from_ref(&latin)),
            "definition"
        );
        assert_eq!(detect_kind("tsv", std::slice::from_ref(&cjk)), "definition");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_ifo_bookname_parses() {
        let dir = std::env::temp_dir().join("bs_ifo_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.ifo");
        std::fs::write(&p, "bookname=简明英汉字典增强版\nwordcount=1\n").unwrap();
        assert_eq!(read_ifo_bookname(&p).as_deref(), Some("简明英汉字典增强版"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tarbz2_install_and_wordcount() {
        use bzip2::write::BzEncoder;
        // 内存造一个 .tar.bz2：外层目录 test-dict/ 里放 .ifo/.idx/.dict
        let mut enc = BzEncoder::new(Vec::new(), bzip2::Compression::default());
        {
            let mut b = tar::Builder::new(&mut enc);
            let ifo = b"bookname=Test\nwordcount=3\nsametypesequence=m\n";
            let append =
                |b: &mut tar::Builder<&mut BzEncoder<Vec<u8>>>, name: &str, data: &[u8]| {
                    let mut h = tar::Header::new_gnu();
                    h.set_size(data.len() as u64);
                    h.set_mode(0o644);
                    h.set_cksum();
                    b.append_data(&mut h, name, data).unwrap();
                };
            append(&mut b, "test-dict/test.ifo", ifo);
            append(
                &mut b,
                "test-dict/test.idx",
                b"\x00\x00\x00\x00\x00\x00\x00\x01",
            );
            append(&mut b, "test-dict/test.dict", b"dummy");
            b.finish().unwrap();
        }
        let bytes = enc.finish().unwrap();
        let entry = CatalogEntry {
            id: "test".into(),
            name: "测试词典".into(),
            kind: "definition".into(),
            format: "tarbz2".into(),
            download_url: "x".into(),
            mirrors: vec![],
            size_bytes: 0,
            sha256: "".into(),
            license: "".into(),
            source_url: "".into(),
            verified: false,
        };
        let dest = std::env::temp_dir().join("bs_tarbz2_test");
        let _ = std::fs::remove_dir_all(&dest);
        let (fmt, count) = install_payload(&entry, &bytes, &dest).unwrap();
        assert_eq!(fmt, "stardict");
        assert_eq!(count, 3, "wordcount 应直接来自 .ifo，不用整本加载");
        assert!(
            find_file_ext(&dest, "ifo").is_some(),
            "外层目录也能递归找到 .ifo"
        );
        let _ = std::fs::remove_dir_all(&dest);
    }
}

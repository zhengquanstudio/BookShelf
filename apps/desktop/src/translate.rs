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
        created_at: r.get(6)?,
    })
}

const DICT_COLS: &str = "id,name,format,dir_path,entry_count,enabled,created_at";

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
    let dir: Option<String> = conn
        .query_row("SELECT dir_path FROM dictionaries WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .ok();
    conn.execute("DELETE FROM dictionaries WHERE id=?1", [id])
        .map_err(|e| e.to_string())?;
    // 只删 dicts/ 下的目录，绝不碰其它路径。
    if let Some(d) = dir {
        let p = PathBuf::from(&d);
        if p.starts_with(dicts_root()) && p.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        }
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
#[tauri::command]
pub fn dict_import(path: String, name: Option<String>) -> Result<DictInfo, String> {
    let src = PathBuf::from(&path);
    if !src.exists() {
        return Err("路径不存在".into());
    }
    let (format, files, base_name) = detect_dict_source(&src)?;
    let name = name.filter(|s| !s.trim().is_empty()).unwrap_or(base_name);
    let safe = sanitize_name(&name);
    let dest = dicts_root().join(&safe);
    std::fs::create_dir_all(&dest).map_err(|e| format!("建词典目录失败: {e}"))?;
    for f in &files {
        let target = dest.join(f.file_name().unwrap_or_default());
        std::fs::copy(f, &target).map_err(|e| format!("复制词典文件失败: {e}"))?;
    }
    let count = count_entries(&dest, &format)?;
    let conn = open_conn()?;
    let now = chrono::Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO dictionaries(name,format,dir_path,entry_count,enabled,created_at)
         VALUES(?1,?2,?3,?4,1,?5)",
        rusqlite::params![name, format, dest.to_string_lossy(), count, now],
    )
    .map_err(|e| e.to_string())?;
    let id = conn.last_insert_rowid();
    invalidate_dict_cache();
    Ok(DictInfo {
        id,
        name,
        format,
        dir_path: dest.to_string_lossy().into_owned(),
        entry_count: count,
        enabled: true,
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

/// 返回 (format, 需复制的文件列表, 默认名)。
fn detect_dict_source(src: &Path) -> Result<(String, Vec<PathBuf>, String), String> {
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
        return Ok(("stardict".into(), files, stem));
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
            return Ok(("tsv".into(), vec![src.to_path_buf()], stem));
        }
    }
    Err("未识别的词典格式：需要 StarDict .ifo 或 TSV .tsv/.txt".into())
}

fn count_entries(dir: &Path, format: &str) -> Result<i64, String> {
    match format {
        "tsv" => {
            let f = find_tsv(dir)?;
            let raw = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
            Ok(raw.lines().filter(|l| l.contains('\t')).count() as i64)
        }
        _ => {
            let sd = load_stardict(dir)?;
            Ok(sd.idx.len() as i64)
        }
    }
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

struct StarDict {
    /// (词, 数据偏移, 数据长度)
    idx: Vec<(String, u64, u32)>,
    data: Vec<u8>,
    same_type: String,
}

enum LoadedDict {
    Star(StarDict),
    Tsv(Vec<(String, String)>),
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
        _ => LoadedDict::Star(load_stardict(dir)?),
    };
    let arc = Arc::new(loaded);
    if let Ok(mut m) = dict_cache().lock() {
        m.insert(key, arc.clone());
    }
    Ok(arc)
}

fn load_stardict(dir: &Path) -> Result<StarDict, String> {
    let ifo = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|s| s.to_str()) == Some("ifo"))
        .ok_or_else(|| "缺少 .ifo".to_string())?;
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
    let idx_path = dir.join(format!("{stem}.idx"));
    let idx_bytes = std::fs::read(&idx_path).map_err(|e| format!("读 .idx 失败: {e}"))?;
    let idx = parse_idx(&idx_bytes, offset_bits)?;
    // .dict.dz 优先（dictzip/gzip），否则 .dict
    let dz = dir.join(format!("{stem}.dict.dz"));
    let plain = dir.join(format!("{stem}.dict"));
    let data = if dz.exists() {
        let raw = std::fs::read(&dz).map_err(|e| format!("读 .dict.dz 失败: {e}"))?;
        let mut dec = flate2::read::GzDecoder::new(&raw[..]);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)
            .map_err(|e| format!("解压 .dict.dz 失败: {e}"))?;
        out
    } else if plain.exists() {
        std::fs::read(&plain).map_err(|e| format!("读 .dict 失败: {e}"))?
    } else {
        return Err("缺少 .dict / .dict.dz".into());
    };
    Ok(StarDict {
        idx,
        data,
        same_type,
    })
}

fn parse_idx(bytes: &[u8], offset_bits: u32) -> Result<Vec<(String, u64, u32)>, String> {
    let off_len = if offset_bits == 64 { 8 } else { 4 };
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        // 词：到 \0
        let nul = match bytes[i..].iter().position(|&b| b == 0) {
            Some(p) => i + p,
            None => break,
        };
        let word = String::from_utf8_lossy(&bytes[i..nul]).into_owned();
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
        out.push((word, offset, size));
        i = p + 4;
    }
    Ok(out)
}

/// 按 sametypesequence 从数据段提取纯文本释义。
fn extract_definition(sd: &StarDict, offset: u64, size: u32) -> String {
    let start = offset as usize;
    let end = start.saturating_add(size as usize).min(sd.data.len());
    if start >= sd.data.len() {
        return String::new();
    }
    let seg = &sd.data[start..end];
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
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictLookupResult {
    pub word: String,
    pub exact: Vec<DictHit>,
    pub prefix: Vec<DictHit>,
    pub online: Option<String>,
}

fn lookup_one(loaded: &LoadedDict, name: &str, word: &str) -> (Vec<DictHit>, Vec<DictHit>) {
    let wl = word.to_lowercase();
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    match loaded {
        LoadedDict::Tsv(v) => {
            for (w, d) in v {
                let lw = w.to_lowercase();
                if lw == wl {
                    exact.push(DictHit {
                        dict: name.into(),
                        word: w.clone(),
                        definition: d.clone(),
                    });
                } else if lw.starts_with(&wl) && prefix.len() < PREFIX_LIMIT {
                    prefix.push(DictHit {
                        dict: name.into(),
                        word: w.clone(),
                        definition: d.clone(),
                    });
                }
            }
        }
        LoadedDict::Star(sd) => {
            // idx 按词排序，二分找精确；前缀从插入点向后取。
            let pos = sd
                .idx
                .binary_search_by(|(w, _, _)| w.to_lowercase().cmp(&wl));
            match pos {
                Ok(i) => {
                    let (w, off, sz) = &sd.idx[i];
                    exact.push(DictHit {
                        dict: name.into(),
                        word: w.clone(),
                        definition: extract_definition(sd, *off, *sz),
                    });
                }
                Err(i) => {
                    for (w, off, sz) in sd.idx.iter().skip(i) {
                        if prefix.len() >= PREFIX_LIMIT {
                            break;
                        }
                        if !w.to_lowercase().starts_with(&wl) {
                            break;
                        }
                        prefix.push(DictHit {
                            dict: name.into(),
                            word: w.clone(),
                            definition: extract_definition(sd, *off, *sz),
                        });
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

fn dict_lookup_blocking(word: String) -> Result<DictLookupResult, String> {
    let word = word.trim().to_string();
    if word.is_empty() {
        return Err("没有可查的词".into());
    }
    let conn = open_conn()?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {DICT_COLS} FROM dictionaries WHERE enabled=1 ORDER BY id"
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
        let (e, p) = lookup_one(&loaded, &d.name, &word);
        exact.extend(e);
        for h in p {
            if prefix.len() < PREFIX_LIMIT {
                prefix.push(h);
            }
        }
    }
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
        assert_eq!(idx[0], ("ab".to_string(), 0, 3));
    }

    #[test]
    fn idx_parse_64bit() {
        let mut b = Vec::new();
        b.extend_from_slice(b"cd\0");
        b.extend_from_slice(&5u64.to_be_bytes());
        b.extend_from_slice(&2u32.to_be_bytes());
        let idx = parse_idx(&b, 64).unwrap();
        assert_eq!(idx[0], ("cd".to_string(), 5, 2));
    }

    #[test]
    fn definition_sametypesequence() {
        let sd = StarDict {
            idx: vec![],
            data: b"hello\x00world".to_vec(),
            same_type: "mm".into(),
        };
        assert_eq!(extract_definition(&sd, 0, 11), "hello\nworld");
        let sd_h = StarDict {
            idx: vec![],
            data: b"<b>hi</b> there".to_vec(),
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
        let (e, p) = lookup_one(&loaded, "测试", "app");
        assert!(e.is_empty());
        assert_eq!(p.len(), 3);
        let (e2, _) = lookup_one(&loaded, "测试", "apple");
        assert_eq!(e2.len(), 1);
        assert_eq!(e2[0].definition, "苹果");
    }

    #[test]
    fn sanitize_name_safe() {
        assert_eq!(sanitize_name("我的词典 v1"), "我的词典_v1");
        assert!(!sanitize_name("").is_empty());
        assert_eq!(sanitize_name("oxford-dict"), "oxford-dict");
        assert!(sanitize_name("..").starts_with("dict_"));
    }
}

// 书格 BookShelf · 0.2.12 朗读 TTS 后端
//
// 三引擎里只有 edge / custom 需要后端合成（system 走前端 speechSynthesis，离线）：
// - custom：OpenAI 兼容 `/audio/speech`，复用项目已有的 ureq（阻塞 HTTP），放到
//   阻塞线程池跑，不占 Tauri 异步运行时；返回 mp3 二进制。
// - edge：免费在线 Edge TTS，最小 WebSocket 客户端（tungstenite + rustls）。
//   协议/签名若失败一律返回明确错误，前端据此提示切系统/自定义，绝不静默崩溃。
// 缓存：sha256(engine|voice|rate|pitch|text) → data_dir/tts_cache/<hash>.mp3，
// 命中直接返回；写后按 200 条 / 200MB 上限淘汰最旧。API Key 不落日志。

use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// 单次合成文本上限（超出由前端切句）；空文本报错。
const MAX_TEXT_CHARS: usize = 2000;
/// 网络超时。
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
/// 缓存上限：条数与总字节，先到先淘。
const CACHE_MAX_FILES: usize = 200;
const CACHE_MAX_BYTES: u64 = 200 * 1024 * 1024;
/// 单段音频上限，防坏接口灌爆内存（24kHz 48kbps mp3，2000 字约几分钟，10MB 足够）。
const MAX_AUDIO_BYTES: u64 = 10 * 1024 * 1024;

const EDGE_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
const EDGE_WSS: &str =
    "wss://speech.platform.bing.com/consumer/speech/synthesize/readaloud/edge/v1";
const EDGE_ORIGIN: &str = "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold";
const EDGE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsRequest {
    pub engine: String,
    pub text: String,
    pub voice: Option<String>,
    pub rate: Option<f32>,
    pub pitch: Option<f32>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn cache_dir() -> PathBuf {
    bookshelf_core::platform::data_dir().join("tts_cache")
}

fn cache_key(req: &TtsRequest) -> String {
    let raw = format!(
        "{}|{}|{}|{}|{}",
        req.engine,
        req.voice.as_deref().unwrap_or(""),
        req.rate.unwrap_or(1.0),
        req.pitch.unwrap_or(1.0),
        req.text
    );
    sha256_hex(raw.as_bytes())
}

/// 命中缓存返回字节；否则 None。
fn cache_get(key: &str) -> Option<Vec<u8>> {
    let p = cache_dir().join(format!("{key}.mp3"));
    std::fs::read(p).ok()
}

/// 写缓存并按上限淘汰最旧（按修改时间）。失败不影响本次播放。
fn cache_put(key: &str, data: &[u8]) {
    let dir = cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = std::fs::write(dir.join(format!("{key}.mp3")), data);
    prune_cache(&dir);
}

fn prune_cache(dir: &std::path::Path) {
    let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("mp3") {
            continue;
        }
        if let Ok(md) = e.metadata() {
            let mtime = md.modified().unwrap_or(UNIX_EPOCH);
            entries.push((p, md.len(), mtime));
        }
    }
    let mut total: u64 = entries.iter().map(|e| e.1).sum();
    if entries.len() <= CACHE_MAX_FILES && total <= CACHE_MAX_BYTES {
        return;
    }
    entries.sort_by_key(|e| e.2); // 最旧在前
    for (p, len, _) in entries {
        if entries_count_ok(dir) && total <= CACHE_MAX_BYTES {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

fn entries_count_ok(dir: &std::path::Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd.flatten().count() <= CACHE_MAX_FILES,
        Err(_) => true,
    }
}

/// custom：OpenAI 兼容接口。返回 mp3 字节。
fn custom_synthesize(req: &TtsRequest) -> Result<Vec<u8>, String> {
    let base = req
        .base_url
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "自定义引擎未配置 Base URL".to_string())?;
    let key = req
        .api_key
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "自定义引擎未配置 API Key".to_string())?;
    let url = format!("{}/audio/speech", base.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": req.model.clone().unwrap_or_else(|| "tts-1".into()),
        "input": req.text,
        "voice": req.voice.clone().unwrap_or_else(|| "alloy".into()),
        "response_format": "mp3",
        "speed": req.rate.unwrap_or(1.0).clamp(0.25, 4.0),
    });
    let agent = ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .user_agent("BookShelf/0.2.12")
        .build();
    let resp = agent
        .post(&url)
        .set("Authorization", &format!("Bearer {key}"))
        .set("Content-Type", "application/json")
        .send_json(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("TTS 请求失败: HTTP {code}"),
            other => format!("TTS 网络错误: {other}"),
        })?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take(MAX_AUDIO_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取 TTS 音频失败: {e}"))?;
    if buf.is_empty() {
        return Err("TTS 接口返回空音频".into());
    }
    if buf.len() as u64 > MAX_AUDIO_BYTES {
        return Err("TTS 音频超过上限".into());
    }
    Ok(buf)
}

/// Edge 的 Sec-MS-GEC 令牌：Windows ticks（5 分钟取整）+ 信任令牌 的 SHA256 大写。
fn edge_gec_token() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ticks = (secs + 11_644_473_600) * 10_000_000;
    let ticks = ticks - (ticks % 3_000_000_000);
    sha256_hex(format!("{ticks}{EDGE_TOKEN}").as_bytes()).to_uppercase()
}

fn edge_pct(v: f32) -> String {
    let p = ((v - 1.0) * 100.0).round() as i32;
    if p >= 0 {
        format!("+{p}%")
    } else {
        format!("{p}%")
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn edge_now() -> String {
    // Edge 要求 JavaScript 风格的日期串；用 chrono 拼一个等价格式即可。
    chrono::Utc::now()
        .format("%a %b %d %Y %H:%M:%S GMT+0000 (Coordinated Universal Time)")
        .to_string()
}

/// edge：最小 WebSocket 客户端。任何失败都返回明确错误，前端可回退。
fn edge_synthesize(req: &TtsRequest) -> Result<Vec<u8>, String> {
    use tungstenite::Message;

    let voice = req
        .voice
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "zh-CN-XiaoxiaoNeural".into());
    let gec = edge_gec_token();
    let url = format!(
        "{EDGE_WSS}?TrustedClientToken={EDGE_TOKEN}&Sec-MS-GEC={gec}&Sec-MS-GEC-Version=1-130.0.2849.68"
    );
    let request = tungstenite::http::Request::builder()
        .uri(&url)
        .header("Origin", EDGE_ORIGIN)
        .header("User-Agent", EDGE_UA)
        .header("Pragma", "no-cache")
        .header("Cache-Control", "no-cache")
        .body(())
        .map_err(|e| format!("Edge 请求构造失败: {e}"))?;

    let (mut socket, _resp) = tungstenite::connect(request)
        .map_err(|e| format!("Edge 连接失败（可切系统/自定义）: {e}"))?;

    // 给底层 TCP 设读超时，避免对端不回包时无限阻塞。
    set_socket_timeout(&mut socket, HTTP_TIMEOUT);

    let rid = uuid_hex();
    let ts = edge_now();
    let config = format!(
        "X-Timestamp:{ts}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{{\"context\":{{\"synthesis\":{{\"audio\":{{\"metadataoptions\":{{\"sentenceBoundaryEnabled\":\"false\",\"wordBoundaryEnabled\":\"false\"}},\"outputFormat\":\"audio-24khz-48kbitrate-mono-mp3\"}}}}}}}}"
    );
    socket
        .send(Message::Text(config))
        .map_err(|e| format!("Edge 发送配置失败: {e}"))?;

    let ssml = format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='zh-CN'><voice name='{}'><prosody pitch='{}' rate='{}' volume='+0%'>{}</prosody></voice></speak>",
        xml_escape(&voice),
        edge_pct(req.pitch.unwrap_or(1.0)),
        edge_pct(req.rate.unwrap_or(1.0)),
        xml_escape(&req.text)
    );
    let ssml_msg = format!(
        "X-RequestId:{rid}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{ts}\r\nPath:ssml\r\n\r\n{ssml}"
    );
    socket
        .send(Message::Text(ssml_msg))
        .map_err(|e| format!("Edge 发送文本失败: {e}"))?;

    let deadline = std::time::Instant::now() + HTTP_TIMEOUT;
    let mut audio: Vec<u8> = Vec::new();
    loop {
        if std::time::Instant::now() > deadline {
            return Err("Edge 合成超时（可切系统/自定义）".into());
        }
        let msg = match socket.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err("Edge 读取超时（可切系统/自定义）".into());
            }
            Err(e) => return Err(format!("Edge 读取失败（可切系统/自定义）: {e}")),
        };
        match msg {
            Message::Binary(data) => {
                if data.len() >= 2 {
                    let hlen = u16::from_be_bytes([data[0], data[1]]) as usize;
                    if data.len() >= 2 + hlen {
                        let header = String::from_utf8_lossy(&data[2..2 + hlen]);
                        if header.contains("Path:audio") {
                            audio.extend_from_slice(&data[2 + hlen..]);
                            if audio.len() as u64 > MAX_AUDIO_BYTES {
                                return Err("Edge 音频超过上限".into());
                            }
                        }
                    }
                }
            }
            Message::Text(t) => {
                if t.contains("Path:turn.end") {
                    break;
                }
            }
            Message::Close(_) => break,
            Message::Ping(p) => {
                let _ = socket.send(Message::Pong(p));
            }
            _ => {}
        }
    }
    let _ = socket.close(None);
    if audio.is_empty() {
        return Err("Edge 未返回音频（语音名可能无效，可切系统/自定义）".into());
    }
    Ok(audio)
}

fn set_socket_timeout(
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    dur: Duration,
) {
    use tungstenite::stream::MaybeTlsStream;
    match socket.get_ref() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(dur));
        }
        MaybeTlsStream::Rustls(s) => {
            let _ = s.sock.set_read_timeout(Some(dur));
        }
        _ => {}
    }
}

fn uuid_hex() -> String {
    // 无需真 UUID：32 位 hex 随机串作 X-RequestId 足够。
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    sha256_hex(nanos.to_le_bytes().as_ref())[..32].to_string()
}

/// 合成入口：校验 → 查缓存 → 分引擎合成（阻塞线程池）→ 写缓存 → 二进制返回。
#[tauri::command]
pub async fn tts_synthesize(req: TtsRequest) -> Result<tauri::ipc::Response, String> {
    let text = req.text.trim().to_string();
    if text.is_empty() {
        return Err("朗读文本为空".into());
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("单次朗读不超过 {MAX_TEXT_CHARS} 字，请切句"));
    }
    let engine = req.engine.as_str();
    if engine != "edge" && engine != "custom" {
        return Err("system 引擎由前端离线合成，无需后端".into());
    }
    let mut req = req;
    req.text = text;

    let key = cache_key(&req);
    if let Some(data) = cache_get(&key) {
        return Ok(tauri::ipc::Response::new(data));
    }

    let data = tauri::async_runtime::spawn_blocking(move || match req.engine.as_str() {
        "custom" => custom_synthesize(&req),
        "edge" => edge_synthesize(&req),
        _ => Err("未知引擎".into()),
    })
    .await
    .map_err(|e| format!("TTS 任务失败: {e}"))??;

    cache_put(&key, &data);
    Ok(tauri::ipc::Response::new(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(engine: &str, text: &str) -> TtsRequest {
        TtsRequest {
            engine: engine.into(),
            text: text.into(),
            voice: None,
            rate: None,
            pitch: None,
            base_url: None,
            api_key: None,
            model: None,
        }
    }

    #[test]
    fn cache_key_stable_and_sensitive() {
        let a = cache_key(&req("edge", "你好"));
        let b = cache_key(&req("edge", "你好"));
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert_ne!(a, cache_key(&req("custom", "你好")));
        assert_ne!(a, cache_key(&req("edge", "你好世界")));
        let mut r = req("edge", "你好");
        r.rate = Some(1.5);
        assert_ne!(a, cache_key(&r));
    }

    #[test]
    fn edge_pct_format() {
        assert_eq!(edge_pct(1.0), "+0%");
        assert_eq!(edge_pct(1.5), "+50%");
        assert_eq!(edge_pct(0.5), "-50%");
        assert_eq!(edge_pct(2.0), "+100%");
    }

    #[test]
    fn xml_escape_specials() {
        assert_eq!(xml_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&apos;");
    }

    #[test]
    fn gec_token_upper_hex() {
        let t = edge_gec_token();
        assert_eq!(t.len(), 64);
        assert!(t
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
    }

    #[test]
    fn uuid_hex_len() {
        assert_eq!(uuid_hex().len(), 32);
    }
}

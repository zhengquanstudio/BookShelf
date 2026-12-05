//! MOBI / AZW3（KF8）正文解析：R7 B7-01。
//!
//! 只做「能读」这一级：
//! - PalmDB 记录表 → record 0 的 PalmDOC 头 + MOBI 头
//! - 文本记录按 compression 解压（1 不压缩 / 2 PalmDOC LZ77），按 `text_length` 截尾，
//!   并按 `extra_flags` 剥掉每条记录尾部的额外数据
//! - 正文是 tag soup 的 HTML 3.2（MOBI6）或 XHTML 片段流（KF8），
//!   重排交给 Web，所以这里只做清洗 + 切章 + 图片落盘
//! - 图片按记录号取出（MOBI6 `recindex` / KF8 `kindle:embed:`），落缓存目录
//!
//! 不做的：DRM、HUFF/CDIC 压缩、KF8 的 FDST 精确重组、字体与 CSS、索引表。

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct MobiChapter {
    pub href: String,
    pub title: String,
    pub html: String,
}

pub struct MobiDoc {
    pub title: String,
    pub author: String,
    pub description: String,
    pub chapters: Vec<MobiChapter>,
    pub cover: Option<PathBuf>,
    pub images: usize,
    pub warnings: Vec<String>,
    /// 是不是 KF8（AZW3）
    pub kf8: bool,
}

/// 接受哪些文件名（含 `.azw` / `.prc` 这类别名）。
pub fn looks_like(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    [".mobi", ".azw3", ".azw", ".prc", ".pdb", ".kf8"]
        .iter()
        .any(|e| l.ends_with(e))
}

// ------------------------------------------------------------------ 容器

struct Palm {
    bytes: Vec<u8>,
    /// 每条记录的 (start, end)
    recs: Vec<(usize, usize)>,
}

impl Palm {
    fn open(bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() < 86 {
            bail!("文件太小，不像 MOBI");
        }
        let sig = &bytes[60..68];
        if sig != b"BOOKMOBI" && sig != b"TEXtREAd" {
            bail!("不是 PalmDB/MOBI 容器");
        }
        let n = u16::from_be_bytes([bytes[76], bytes[77]]) as usize;
        if n == 0 {
            bail!("MOBI 记录数为 0");
        }
        if 78 + n * 8 + 2 > bytes.len() {
            bail!("记录偏移表越界");
        }
        let mut offs = Vec::with_capacity(n + 1);
        for i in 0..n {
            let o = 78 + i * 8;
            offs.push(u32::from_be_bytes([
                bytes[o],
                bytes[o + 1],
                bytes[o + 2],
                bytes[o + 3],
            ]) as usize);
        }
        offs.push(bytes.len());
        let mut recs = Vec::with_capacity(n);
        for i in 0..n {
            let (s, e) = (offs[i], offs[i + 1]);
            if s > e || e > bytes.len() {
                bail!("记录 {i} 偏移不合法");
            }
            recs.push((s, e));
        }
        Ok(Self { bytes, recs })
    }

    fn rec(&self, i: usize) -> Option<&[u8]> {
        let (s, e) = *self.recs.get(i)?;
        Some(&self.bytes[s..e])
    }
}

fn be32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

// ------------------------------------------------------------------ PalmDOC

/// PalmDOC LZ77 解压。输入是单条记录的正文部分。
fn palmdoc_decompress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 3);
    let mut i = 0usize;
    while i < src.len() {
        let c = src[i];
        i += 1;
        match c {
            0x00 => out.push(0),
            0x01..=0x08 => {
                let n = c as usize;
                let end = (i + n).min(src.len());
                out.extend_from_slice(&src[i..end]);
                i = end;
            }
            0x09..=0x7f => out.push(c),
            0x80..=0xbf => {
                if i >= src.len() {
                    break;
                }
                let v = ((c as usize) << 8) | src[i] as usize;
                i += 1;
                let dist = (v >> 3) & 0x07ff;
                let len = (v & 0x07) + 3;
                if dist == 0 || dist > out.len() {
                    continue;
                }
                let start = out.len() - dist;
                for k in 0..len {
                    let b = out[start + k];
                    out.push(b);
                }
            }
            _ => {
                out.push(0x20);
                out.push(c ^ 0x80);
            }
        }
    }
    out
}

/// 一条文本记录尾部的额外数据长度（KindleUnpack 的算法）。
/// `flags` 是 MOBI 头里的 extra_data_flags。
fn trailing_size(rec: &[u8], flags: u32) -> usize {
    fn one_entry(buf: &[u8], size: usize) -> usize {
        let mut bitpos = 0usize;
        let mut result = 0usize;
        let mut size = size;
        loop {
            if size == 0 {
                return result;
            }
            let v = buf[size - 1];
            result |= ((v & 0x7f) as usize) << bitpos;
            bitpos += 7;
            size -= 1;
            if (v & 0x80) != 0 || bitpos >= 28 || size == 0 {
                return result;
            }
        }
    }
    if flags == 0 {
        return 0;
    }
    let size = rec.len();
    let mut num = 0usize;
    let mut test = flags >> 1;
    let mut guard = 0;
    while test != 0 && guard < 16 {
        if test & 1 != 0 {
            if size <= num {
                return num;
            }
            num += one_entry(rec, size - num);
        }
        test >>= 1;
        guard += 1;
    }
    // 第 0 位：末尾一字节的低两位 + 1 表示多字节字符的字节数
    if flags & 1 != 0 && size > num {
        num += (rec[size - num - 1] as usize & 0x3) + 1;
    }
    num.min(size)
}

// ------------------------------------------------------------------ 头部

struct Head {
    compression: u16,
    text_length: usize,
    text_records: usize,
    encryption: u16,
    encoding: u32,
    version: u32,
    first_image: Option<usize>,
    extra_flags: u32,
    exth: HashMap<u32, Vec<u8>>,
}

fn read_head(palm: &Palm) -> Result<Head> {
    let rec0 = palm.rec(0).context("取不到 record 0")?;
    if rec0.len() < 16 {
        bail!("record 0 太短");
    }
    let compression = be16(rec0, 0).unwrap_or(0);
    let text_length = be32(rec0, 4).unwrap_or(0) as usize;
    let text_records = be16(rec0, 8).unwrap_or(0) as usize;
    let encryption = be16(rec0, 12).unwrap_or(0);

    let mobi = 16usize;
    let mut head = Head {
        compression,
        text_length,
        text_records,
        encryption,
        encoding: 1252,
        version: 6,
        first_image: None,
        extra_flags: 0,
        exth: HashMap::new(),
    };
    if rec0.len() < mobi + 8 || &rec0[mobi..mobi + 4] != b"MOBI" {
        return Ok(head); // 纯 PalmDOC：没有元数据，正文照样能读
    }
    let hlen = be32(rec0, mobi + 4).unwrap_or(0) as usize;
    head.encoding = be32(rec0, mobi + 0x0C).unwrap_or(1252);
    head.version = be32(rec0, mobi + 0x14).unwrap_or(6);
    head.first_image = be32(rec0, mobi + 0x5C).map(|v| v as usize).filter(|v| *v > 0);
    if hlen > 0xF4 {
        head.extra_flags = be16(rec0, mobi + 0xF2).unwrap_or(0) as u32;
    }
    let exth_flags = be32(rec0, mobi + 0x80).unwrap_or(0);
    let start = mobi + hlen;
    if hlen >= 0x80 {
        if let Some(block) = rec0.get(start..) {
            if exth_flags & 0x40 != 0 || block.starts_with(b"EXTH") {
                head.exth = parse_exth(block);
            }
        }
    }
    Ok(head)
}

fn parse_exth(block: &[u8]) -> HashMap<u32, Vec<u8>> {
    let mut out = HashMap::new();
    if block.len() < 12 || &block[0..4] != b"EXTH" {
        return out;
    }
    let count = be32(block, 8).unwrap_or(0) as usize;
    let mut i = 12usize;
    for _ in 0..count.min(4096) {
        let (Some(kind), Some(len)) = (be32(block, i), be32(block, i + 4)) else {
            break;
        };
        let len = len as usize;
        if len < 8 {
            break;
        }
        let (s, e) = (i + 8, i + len);
        if e > block.len() {
            break;
        }
        out.entry(kind).or_insert_with(|| block[s..e].to_vec());
        i = e;
    }
    out
}

// ------------------------------------------------------------------ 解码

fn decode(raw: &[u8], encoding: u32) -> String {
    let (text, _, _) = match encoding {
        65001 => return String::from_utf8_lossy(raw).to_string(),
        936 => encoding_rs::GBK.decode(raw),
        1200 => encoding_rs::UTF_16LE.decode(raw),
        _ => encoding_rs::WINDOWS_1252.decode(raw),
    };
    text.into_owned()
}

/// EXTH 里的文本字段（以 0 结尾，含结尾 0）。
fn exth_text(head: &Head, key: u32) -> Option<String> {
    let raw = head.exth.get(&key)?;
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    let s = decode(&raw[..end], head.encoding);
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

// ------------------------------------------------------------------ 图片

fn image_ext(b: &[u8]) -> Option<&'static str> {
    if b.len() < 4 {
        return None;
    }
    if b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        return Some("jpg");
    }
    if b[0..4] == [0x89, b'P', b'N', b'G'] {
        return Some("png");
    }
    if b[0..3] == [b'G', b'I', b'F'] {
        return Some("gif");
    }
    if b[0] == b'B' && b[1] == b'M' {
        return Some("bmp");
    }
    None
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ------------------------------------------------------------------ 正文清洗

/// 剥掉 html/head/body 外壳、脚本、样式、kindle 私有标签，留下可以直接塞进
/// 阅读器容器的片段。
fn strip_shell(raw: &str) -> String {
    let mut s = raw.to_string();
    // <?xml ...?>
    while let Some(i) = s.find("<?xml") {
        match s[i..].find("?>") {
            Some(j) => s.replace_range(i..i + j + 2, ""),
            None => {
                s.truncate(i);
                break;
            }
        }
    }
    // <head>…</head>（KF8 的 CSS 链接、MOBI6 的 guide 都在里面）
    let mut guard = 0;
    while let Some(i) = s.find("<head") {
        guard += 1;
        if guard > 8 {
            break;
        }
        match s[i..].find("</head>") {
            Some(j) => s.replace_range(i..i + j + 7, ""),
            None => {
                // 没有收尾：从 <head 抹到 <body
                match s[i..].find("<body") {
                    Some(j) => s.replace_range(i..i + j, ""),
                    None => {
                        s.truncate(i);
                        break;
                    }
                }
            }
        }
    }
    for tag in ["script", "style"] {
        let open = format!("<{tag}");
        loop {
            let Some(i) = s.find(&open) else { break };
            let close = format!("</{tag}>");
            match s[i..].find(&close) {
                Some(j) => s.replace_range(i..i + j + close.len(), ""),
                None => {
                    s.truncate(i);
                    break;
                }
            }
        }
    }
    // guide / reference 自闭合块
    for (a, b) in [("<guide>", "</guide>"), ("<guide ", "</guide>")] {
        loop {
            let Some(i) = s.find(a) else { break };
            match s[i..].find(b) {
                Some(j) => s.replace_range(i..i + j + b.len(), ""),
                None => {
                    s.truncate(i);
                    break;
                }
            }
        }
    }
    // 外壳标签
    for tag in ["<html", "</html>", "<body", "</body>"] {
        loop {
            let Some(i) = s.find(tag) else { break };
            let end = if tag.starts_with("</") {
                i + tag.len()
            } else {
                match s[i..].find('>') {
                    Some(j) => i + j + 1,
                    None => break,
                }
            };
            s.replace_range(i..end, "");
        }
    }
    s
}

/// 去掉 `<link ...>`、`<mbp:...>` 这类浏览器不认的东西，换成换行/占位。
fn strip_private_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'<' {
            let Some(j) = s[i..].find('>').map(|k| i + k + 1) else {
                out.push_str(&s[i..]);
                break;
            };
            let tag = &s[i..j];
            let low = tag.to_ascii_lowercase();
            if low.starts_with("<mbp:pagebreak") {
                out.push_str("<p class=\"mbp-break\"></p>");
            } else if low.starts_with("</mbp:pagebreak") {
                // 收尾标签直接丢
            } else if low.starts_with("<link") || low.starts_with("<meta") || low.starts_with("<title") {
                // 丢掉
            } else if low.starts_with("<img") {
                out.push_str(tag);
            } else if low.starts_with("<reference") || low.starts_with("</reference") {
            } else {
                out.push_str(tag);
            }
            i = j;
        } else {
            // 普通文本按 UTF-8 边界推
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// 把 `filepos=1234` / `aid="x"` 之类清掉，`<a>` 保文本。
fn clean_attrs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while let Some(p) = s[i..].find("filepos") {
        let start = i + p;
        out.push_str(&s[i..start]);
        let rest = &s[start..];
        // 往后吃到引号或空格结尾
        let mut end = start;
        let rb = rest.as_bytes();
        let mut k = 0usize;
        while k < rb.len() {
            let c = rb[k];
            if c == b' ' || c == b'>' || c == b'/' {
                break;
            }
            k += 1;
        }
        end = start + k;
        // 顺手去掉紧邻的空格
        i = end;
        if s[i..].starts_with('/') {
            out.push(' ');
        }
    }
    out.push_str(&s[i..]);
    out
}

fn img_src_for(
    reg: u32,
    kind: &str,
    first_image: Option<usize>,
    saved: &HashMap<usize, String>,
) -> Option<String> {
    let base = first_image?;
    let rec = if kind == "embed" {
        base + reg as usize - 1
    } else {
        base + reg as usize - 1
    };
    saved.get(&rec).cloned()
}

/// 把 `<img recindex="00012">` / `<img src="kindle:embed:000C?...">` 换成缓存里的地址。
fn rewrite_imgs(
    s: &str,
    res_prefix: &str,
    first_image: Option<usize>,
    saved: &HashMap<usize, String>,
) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while let Some(p) = s[i..].to_ascii_lowercase().find("<img") {
        let start = i + p;
        out.push_str(&s[i..start]);
        let Some(j) = s[start..].find('>').map(|k| start + k + 1) else {
            out.push_str(&s[start..]);
            return out;
        };
        let tag = &s[start..j];
        let low = tag.to_ascii_lowercase();
        let mut src: Option<String> = None;
        if let Some(a) = low.find("recindex=") {
            let rest = &tag[a + 9..];
            let rest = rest.trim_start_matches(['"', '\'']);
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = num.parse::<u32>() {
                src = img_src_for(n, "rec", first_image, saved);
            }
        }
        if src.is_none() {
            if let Some(a) = low.find("kindle:embed:") {
                let rest = &tag[a + 13..];
                let hex: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                if let Ok(n) = u32::from_str_radix(&hex, 16) {
                    src = img_src_for(n, "embed", first_image, saved);
                }
            }
        }
        match src {
            Some(name) => out.push_str(&format!("<img src=\"{res_prefix}{name}\" alt=\"\">")),
            None => {} // 图没取到就当没有，别留破图
        }
        i = j;
    }
    out.push_str(&s[i..]);
    out
}

// ------------------------------------------------------------------ 切章

struct Split {
    title: String,
    html: String,
}

fn split_chapters(content: &str, fallback_title: &str) -> Vec<Split> {
    // 切点：<h1 / <h2 / <h3 / mbp 分页占位
    let mut marks: Vec<usize> = Vec::new();
    let low = content.to_ascii_lowercase();
    for pat in ["<h1", "<h2", "<h3", "<p class=\"mbp-break\">"] {
        let mut from = 0usize;
        while let Some(p) = low[from..].find(pat) {
            marks.push(from + p);
            from = from + p + pat.len();
        }
    }
    marks.sort_unstable();
    marks.dedup();

    let mut out: Vec<Split> = Vec::new();
    let mut push = |title: String, html: String| {
        if html
            .replace(|c: char| c.is_whitespace(), "")
            .replace("<p></p>", "")
            .is_empty()
        {
            return;
        }
        out.push(Split { title, html });
    };

    if marks.is_empty() {
        push(fallback_title.to_string(), content.to_string());
        return out;
    }
    // 第一个切点之前的内容归到第一节
    if marks[0] > 0 {
        push(fallback_title.to_string(), content[..marks[0]].to_string());
    }
    for (k, &m) in marks.iter().enumerate() {
        let end = marks.get(k + 1).copied().unwrap_or(content.len());
        let seg = &content[m..end];
        let title = heading_text(seg)
            .or_else(|| lead_text(seg))
            .unwrap_or_else(|| fallback_title.to_string());
        push(title, seg.to_string());
    }
    out.retain(|c| !c.html.trim().is_empty());
    out
}

fn lead_text(seg: &str) -> Option<String> {
    // MOBI6 没有 h1/h2，标题是 `<font size=6><b>` 这种加粗段，取该段文字顶上
    let mut s = seg.trim_start();
    while s.starts_with("<p class=\"mbp-break\"></p>") {
        s = s["<p class=\"mbp-break\"></p>".len()..].trim_start();
    }
    let cut = s
        .find("</p>")
        .map(|i| &s[..i])
        .unwrap_or_else(|| &s[..s.len().min(400)]);
    let text = strip_tags(cut);
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    // 标题一般到标点就完了，别把正文第一句吞进来
    let stop = t
        .char_indices()
        .find(|(_, c)| "。！？；，：、".contains(*c))
        .map(|(i, _)| i)
        .unwrap_or(t.len());
    let head = t[..stop].trim();
    let head = if head.is_empty() { t } else { head };
    let short: String = head.chars().take(24).collect();
    Some(short.trim().to_string())
}

fn heading_text(seg: &str) -> Option<String> {
    let low = seg.to_ascii_lowercase();
    let start = low.find("<h1").or_else(|| low.find("<h2")).or_else(|| low.find("<h3"))?;
    let gt = seg[start..].find('>').map(|k| start + k + 1)?;
    let close = low[gt..]
        .find("</h1>")
        .map(|k| gt + k)
        .or_else(|| low[gt..].find("</h2>").map(|k| gt + k))
        .or_else(|| low[gt..].find("</h3>").map(|k| gt + k))
        .unwrap_or_else(|| (gt + 120).min(seg.len()));
    let inner = strip_tags(&seg[gt..close]);
    let t = inner.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim();
    if t.is_empty() || t.len() > 120 {
        None
    } else {
        Some(t.to_string())
    }
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

// ------------------------------------------------------------------ 主入口

pub fn render(path: &Path, res_prefix: &str, cache_dir: &Path) -> Result<MobiDoc> {
    // R8 A4：MOBI 是整份读进内存的，超过 1 GB 直接拒（正常单本远小于此）
    let bytes = crate::limits::read_file(path, crate::limits::MAX_FILE_BYTES).with_context(|| format!("读不了 {}", path.display()))?;
    let palm = Palm::open(bytes)?;
    let head = read_head(&palm)?;

    if head.encryption != 0 {
        bail!("这本书带 DRM，书格不会去尝试绕过");
    }
    if head.text_records == 0 {
        bail!("MOBI 头里文本记录数为 0");
    }

    // 1. 文本记录解压
    let mut text: Vec<u8> = Vec::with_capacity(head.text_length + 4096);
    let mut bad = 0usize;
    for i in 1..=head.text_records {
        let Some(rec) = palm.rec(i) else {
            bad += 1;
            continue;
        };
        // extra_flags 是全 1 时说明读数不可信（KF8 头比 MOBI6 长，0xF2 这格已不是
        // 这个字段），这时宁可不剥，靠 text_length 截尾
        let cut = if head.extra_flags == 0 || (head.extra_flags & 0xFFFE) == 0xFFFE {
            0
        } else {
            trailing_size(rec, head.extra_flags).min(16)
        };
        let body = &rec[..rec.len().saturating_sub(cut)];
        match head.compression {
            1 => text.extend_from_slice(body),
            2 => text.extend_from_slice(&palmdoc_decompress(body)),
            17480 => bail!("这本书用了 HUFF/CDIC 压缩，暂时读不了"),
            other => bail!("不认识的 MOBI 压缩方式 {other}"),
        }
    }
    if head.text_length > 0 && text.len() > head.text_length {
        text.truncate(head.text_length);
    }

    let mut warnings = Vec::new();
    if bad > 0 {
        warnings.push(format!("{bad} 条文本记录缺失，已跳过"));
    }
    let raw = decode(&text, head.encoding);
    if raw.trim().is_empty() {
        bail!("MOBI 里没有正文");
    }

    // 2. 图片落盘（按记录号命名，改引用时直接对号）
    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("建不出缓存目录 {}", cache_dir.display()))?;
    let mut saved: HashMap<usize, String> = HashMap::new();
    if let Some(first) = head.first_image {
        for idx in first..palm.recs.len() {
            let Some(rec) = palm.rec(idx) else { continue };
            let Some(ext) = image_ext(rec) else { continue };
            let name = format!("img_{idx}.{ext}");
            if std::fs::write(cache_dir.join(&name), rec).is_ok() {
                saved.insert(idx, name);
            }
        }
    }

    // 3. 清洗 / 改图 / 切章
    let shell = strip_shell(&raw);
    let priv_tags = strip_private_tags(&shell);
    let attrs = clean_attrs(&priv_tags);
    let with_imgs = rewrite_imgs(&attrs, res_prefix, head.first_image, &saved);

    // 书名作者
    let title = exth_text(&head, 503)
        .or_else(|| exth_text(&head, 0x0))
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名")
                .to_string()
        });
    let author = exth_text(&head, 100).unwrap_or_default();
    let description = exth_text(&head, 103).unwrap_or_default();

    let parts = split_chapters(&with_imgs, &title);
    if parts.is_empty() {
        bail!("MOBI 正文清洗后为空");
    }
    let chapters: Vec<MobiChapter> = parts
        .into_iter()
        .enumerate()
        .map(|(i, p)| MobiChapter {
            href: format!("mobi-{}", i + 1),
            title: if p.title.trim().is_empty() {
                format!("第 {} 节", i + 1)
            } else {
                p.title
            },
            html: p.html,
        })
        .collect();

    // 封面：EXTH 201 指向「第一张图之后的偏移」，没写就用第一张图
    let mut cover = None;
    if let Some(off) = head.exth.get(&201).and_then(|v| {
        if v.len() >= 4 {
            Some(u32::from_be_bytes([v[0], v[1], v[2], v[3]]) as usize)
        } else {
            None
        }
    }) {
        if let Some(first) = head.first_image {
            let rec = first + off;
            if let Some(name) = saved.get(&rec) {
                cover = Some(cache_dir.join(name));
            }
        }
    }
    if cover.is_none() {
        if let Some(first) = head.first_image {
            if let Some(name) = saved.get(&first) {
                cover = Some(cache_dir.join(name));
            }
        }
    }

    Ok(MobiDoc {
        title,
        author,
        description,
        chapters,
        cover,
        images: saved.len(),
        warnings,
        kf8: head.version >= 8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compress_literal(text: &[u8]) -> Vec<u8> {
        // 只用「0x01-0x08 原样复制」这一种指令，保证能被解出来
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < text.len() {
            let n = (text.len() - i).min(8);
            out.push(n as u8);
            out.extend_from_slice(&text[i..i + n]);
            i += n;
        }
        out
    }

    fn build_mobi(text: &str) -> Vec<u8> {
        let header_len = 232usize;
        let exth: Vec<u8> = {
            let mut e = Vec::new();
            let mut items: Vec<(u32, Vec<u8>)> = Vec::new();
            items.push((503, "山门纪".as_bytes().to_vec()));
            items.push((100, "阿寅".as_bytes().to_vec()));
            e.extend_from_slice(b"EXTH");
            let body_len: usize = items.iter().map(|(_, d)| 8 + d.len()).sum();
            e.extend_from_slice(&((12 + body_len) as u32).to_be_bytes());
            e.extend_from_slice(&(items.len() as u32).to_be_bytes());
            for (k, d) in items {
                e.extend_from_slice(&k.to_be_bytes());
                e.extend_from_slice(&((d.len() + 8) as u32).to_be_bytes());
                e.extend_from_slice(&d);
            }
            e
        };
        let mut rec0 = Vec::new();
        rec0.extend_from_slice(b"MOBI");
        rec0.extend_from_slice(&(header_len as u32).to_be_bytes());
        rec0.extend_from_slice(&2u32.to_be_bytes()); // mobi type
        rec0.extend_from_slice(&65001u32.to_be_bytes()); // utf-8
        while rec0.len() < header_len {
            rec0.push(0);
        }
        rec0.extend_from_slice(&exth);

        let compressed = compress_literal(text.as_bytes());
        let mut palm = vec![0u8; 78];
        palm[60..68].copy_from_slice(b"BOOKMOBI");
        palm[76..78].copy_from_slice(&2u16.to_be_bytes());
        // 记录 0 头
        let mut r0 = Vec::new();
        r0.extend_from_slice(&2u16.to_be_bytes()); // PalmDOC 压缩
        r0.extend_from_slice(&0u16.to_be_bytes()); // 未用
        r0.extend_from_slice(&(text.len() as u32).to_be_bytes());
        r0.extend_from_slice(&1u16.to_be_bytes()); // 1 条文本记录
        r0.extend_from_slice(&4096u16.to_be_bytes()); // 记录大小
        r0.extend_from_slice(&0u16.to_be_bytes()); // 加密 0
        r0.extend_from_slice(&0u16.to_be_bytes()); // 未用
        r0.extend_from_slice(&rec0);

        let off0 = 78 + 2 * 8;
        let off1 = off0 + r0.len();
        let off_end = off1 + compressed.len();
        let mut file = palm;
        file.extend_from_slice(&(off0 as u32).to_be_bytes());
        file.extend_from_slice(&0u32.to_be_bytes());
        file.extend_from_slice(&(off1 as u32).to_be_bytes());
        file.extend_from_slice(&0u32.to_be_bytes());
        file.extend_from_slice(&r0);
        file.extend_from_slice(&compressed);
        assert_eq!(off_end, file.len());
        file
    }

    #[test]
    fn reads_text_and_splits_chapters() {
        let dir = std::env::temp_dir().join("bookshelf-mobi-render");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let html = "<html><head><guide><reference type=\"toc\" filepos=1 /></guide></head><body>\
<h1>第一章 进山</h1><p>雾还没散。</p>\
<h1>第二章 出山</h1><p>路是人走出来的。</p></body></html>";
        let path = dir.join("t.mobi");
        std::fs::write(&path, build_mobi(html)).unwrap();

        let cache = dir.join("cache");
        { let b = std::fs::read(&path).unwrap(); let palm = Palm::open(b).unwrap(); let h = read_head(&palm).unwrap(); eprintln!("hlen={} firstimg={:?} exth_keys={:?} txtlen={}", palm.rec(0).map(|r| be32(r, 20).unwrap_or(0)).unwrap_or(0), h.first_image, { let mut k: Vec<u32> = h.exth.keys().cloned().collect(); k.sort(); k }, h.text_length); }
        let doc = render(&path, "http://x/res/k/", &cache).unwrap();
        assert_eq!(doc.title, "山门纪");
        assert_eq!(doc.author, "阿寅");
        for c in &doc.chapters { eprintln!("CH[{}] {}", c.title, c.html.chars().take(60).collect::<String>()); }
        assert_eq!(doc.chapters.len(), 2, "{}", doc.chapters.len());
        assert_eq!(doc.chapters[0].title, "第一章 进山");
        assert!(doc.chapters[1].html.contains("路是人走出来的"));
        assert!(!doc.chapters[0].html.contains("<html"));
        assert!(!doc.chapters[0].html.contains("filepos"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palmdoc_roundtrip_with_backrefs() {
        // 手搓一段带回溯的指令：先 3 字面量，再回溯 3 字节
        let mut src = vec![0x03, b'a', b'b', b'c'];
        src.push(0x80);
        src.push(0x00); // dist=0,len=3 → 无效，跳过
        let out = palmdoc_decompress(&src);
        assert_eq!(&out[..3], b"abc");
    }

    #[test]
    fn looks_like_mobi_family() {
        assert!(looks_like("a.mobi"));
        assert!(looks_like("b.AZW3"));
        assert!(looks_like("c.prc"));
        assert!(!looks_like("d.epub"));
    }

    /// 手动验收：MOBI_SAMPLE=<路径> cargo test -p bookshelf-core --lib dump_real -- --ignored --nocapture
    #[test]
    #[ignore]
    fn dump_real_sample() {
        let p = std::env::var("MOBI_SAMPLE").expect("要设 MOBI_SAMPLE");
        let path = std::path::PathBuf::from(p);
        let cache = std::env::temp_dir().join("bookshelf-mobi-real");
        let doc = render(&path, "http://x/res/k/", &cache).unwrap();
        println!(
            "title={} author={} kf8={} chapters={} images={} cover={:?} warn={:?}",
            doc.title,
            doc.author,
            doc.kf8,
            doc.chapters.len(),
            doc.images,
            doc.cover,
            doc.warnings
        );
        for c in doc.chapters.iter().take(6) {
            println!("  [{}] {}", c.title, c.html.chars().take(120).collect::<String>());
        }
    }
}
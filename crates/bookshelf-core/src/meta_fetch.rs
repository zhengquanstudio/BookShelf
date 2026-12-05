//! R4-04 在线元数据抓取：多源检索 + 打分合并。
//!
//! 设计原则：
//! - 每个源独立失败，失败只进 `errors`，绝不影响本地已有元数据（验收口径）；
//! - 不做"自动覆盖"，只产出候选列表，由用户选择后再写库；
//! - 网络请求统一 15 秒超时，中文检索走豆瓣，ISBN/学术图书走 Crossref。

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::time::Duration;

/// 可选的元数据源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceId {
    Douban,
    Crossref,
    GoogleBooks,
    OpenLibrary,
}

impl SourceId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Douban => "douban",
            Self::Crossref => "crossref",
            Self::GoogleBooks => "google-books",
            Self::OpenLibrary => "openlibrary",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Douban => "豆瓣读书",
            Self::Crossref => "Crossref",
            Self::GoogleBooks => "Google Books",
            Self::OpenLibrary => "OpenLibrary",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "douban" | "豆瓣" => Some(Self::Douban),
            "crossref" => Some(Self::Crossref),
            "google" | "google-books" | "googlebooks" => Some(Self::GoogleBooks),
            "openlibrary" | "ol" => Some(Self::OpenLibrary),
            _ => None,
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::Douban, Self::Crossref, Self::GoogleBooks, Self::OpenLibrary]
    }
}

/// 检索条件：标题/作者/ISBN 至少一个。
#[derive(Debug, Clone, Default)]
pub struct FetchQuery {
    pub title: String,
    pub author: Option<String>,
    pub isbn: Option<String>,
}

impl FetchQuery {
    pub fn keyword(&self) -> String {
        match (&self.author, self.title.trim()) {
            (Some(a), t) if !a.trim().is_empty() && !t.is_empty() => format!("{t} {a}"),
            (_, t) => t.to_string(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.isbn.as_deref().unwrap_or("").trim().is_empty()
    }
}

/// 一条候选元数据。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Candidate {
    pub source: String,
    pub source_label: String,
    pub title: Option<String>,
    pub author: Option<String>,
    pub publisher: Option<String>,
    pub publish_date: Option<String>,
    pub isbn: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    pub cover_url: Option<String>,
    pub detail_url: Option<String>,
    /// 与本地记录的匹配度，0–100
    pub score: f64,
}

impl Candidate {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.author.is_none() && self.isbn.is_none()
    }

    /// 用别的候选补全自己的空字段（同一条书的多源合并）。
    fn fill_from(&mut self, other: &Candidate) {
        if self.title.is_none() {
            self.title = other.title.clone();
        }
        if self.author.is_none() {
            self.author = other.author.clone();
        }
        if self.publisher.is_none() {
            self.publisher = other.publisher.clone();
        }
        if self.publish_date.is_none() {
            self.publish_date = other.publish_date.clone();
        }
        if self.isbn.is_none() {
            self.isbn = other.isbn.clone();
        }
        if self.language.is_none() {
            self.language = other.language.clone();
        }
        if self.description.is_none() {
            self.description = other.description.clone();
        }
        if self.cover_url.is_none() {
            self.cover_url = other.cover_url.clone();
        }
        if self.detail_url.is_none() {
            self.detail_url = other.detail_url.clone();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceError {
    pub source: String,
    pub source_label: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FetchReport {
    pub query: String,
    pub candidates: Vec<Candidate>,
    pub errors: Vec<SourceError>,
}

/// 并发不必了：源只有 4 个，串行 + 15 秒超时最坏 60 秒，实际大多 <5 秒。
pub fn fetch_all(query: &FetchQuery, sources: &[SourceId]) -> FetchReport {
    let mut report = FetchReport {
        query: query.keyword(),
        ..Default::default()
    };
    if query.is_empty() {
        report.errors.push(SourceError {
            source: "query".into(),
            source_label: "检索条件".into(),
            message: "标题与 ISBN 都为空".into(),
        });
        return report;
    }

    let mut all = Vec::new();
    for &source in sources {
        match fetch_one(source, query) {
            Ok(list) => all.extend(list),
            Err(err) => report.errors.push(SourceError {
                source: source.as_str().into(),
                source_label: source.label().into(),
                message: err.to_string(),
            }),
        }
    }
    report.candidates = rank_and_merge(all, query);
    report
}

fn fetch_one(source: SourceId, q: &FetchQuery) -> anyhow::Result<Vec<Candidate>> {
    match source {
        SourceId::Douban => douban(q),
        SourceId::Crossref => crossref(q),
        SourceId::GoogleBooks => google_books(q),
        SourceId::OpenLibrary => openlibrary(q),
    }
}

// ---------------------------------------------------------------- HTTP

fn get(url: &str) -> anyhow::Result<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .user_agent("BookShelf/0.1.10 (+https://github.com/zhengquanstudio/BookShelf)")
        .build();
    let resp = agent.get(url).call()?;
    // R8 A4：以前 `into_string()` 无上限，一个坏接口就能把响应体全灌进内存。
    // 先看 Content-Length 早退，再用 take 兜底（分块编码时没有长度）。
    let max = crate::limits::MAX_HTTP_BODY_BYTES;
    if let Some(len) = resp.header("content-length").and_then(|v| v.parse::<u64>().ok()) {
        if len > max {
            anyhow::bail!("响应体 {len} 字节，超过上限 {max}");
        }
    }
    let mut buf = Vec::new();
    resp.into_reader()
        .take(max + 1)
        .read_to_end(&mut buf)
        .context("读响应体失败")?;
    if buf.len() as u64 > max {
        anyhow::bail!("响应体超过上限 {max} 字节");
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn unescape_html(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 截取两个标记之间的文本（找不到返回空串），不重叠、索引严格前进。
fn between<'a>(hay: &'a str, start_mark: &str, end_mark: &str) -> Option<&'a str> {
    let s = hay.find(start_mark)? + start_mark.len();
    let rest = &hay[s..];
    let e = rest.find(end_mark)?;
    Some(&rest[..e])
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    unescape_html(&out).trim().to_string()
}

// ---------------------------------------------------------------- 豆瓣

fn douban(q: &FetchQuery) -> anyhow::Result<Vec<Candidate>> {
    // cat=1001 限定"书籍"，否则会混进电影/音乐
    let url = format!(
        "https://www.douban.com/search?cat=1001&q={}",
        enc(&q.keyword())
    );
    let html = get(&url)?;
    Ok(parse_douban(&html))
}

fn looks_year(s: &str) -> bool {
    let digits: String = s.chars().take(4).collect();
    digits.len() == 4
        && digits.chars().all(|c| c.is_ascii_digit())
        && matches!(digits.parse::<u16>(), Ok(y) if (1900..=2030).contains(&y))
}

fn looks_publisher(s: &str) -> bool {
    const KEYS: [&str; 8] = [
        "出版社", "出版", "书局", "书店", "印书馆", "三联", "Press", "Press,",
    ];
    KEYS.iter().any(|k| s.contains(k))
}

fn parse_douban(html: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut rest = html;
    // 每个结果块以 `<div class="result">` 开头；用 find 逐段推进，保证不死循环
    while let Some(pos) = rest.find("<div class=\"result\">") {
        let block_start = pos + "<div class=\"result\">".len();
        rest = &rest[block_start..];
        let end = rest.find("<div class=\"result\">").unwrap_or(rest.len());
        let block = &rest[..end];

        let title = block
            .find("class=\"nbg\"")
            .and_then(|p| block[p..].find("title=\"").map(|x| p + x))
            .and_then(|p| {
                let s = p + "title=\"".len();
                between(&block[s..], "", "\"")
            })
            .map(unescape_html);
        let Some(title) = title.filter(|t| !t.trim().is_empty()) else {
            continue;
        };

        let cast = between(block, "class=\"subject-cast\">", "</span>")
            .map(strip_tags)
            .unwrap_or_default();
        // cast 形如 `作者 / 译者 / 出版社 / 出版年 / 价格`，字段数量不固定，
        // 不能按下标硬取：出版社/年份按特征识别，剩下的第一段当作者。
        let parts: Vec<String> = cast
            .split('/')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut author = None;
        let mut publisher = None;
        let mut publish_date = None;
        for (i, p) in parts.iter().enumerate() {
            if publish_date.is_none() && looks_year(p) {
                publish_date = Some(p.clone());
            } else if publisher.is_none() && looks_publisher(p) {
                publisher = Some(p.clone());
            } else if author.is_none() && i == 0 {
                author = Some(p.clone());
            }
        }
        if author.is_none() {
            author = parts.first().cloned();
        }

        let description = between(block, "<p>", "</p>")
            .map(strip_tags)
            .filter(|s| !s.is_empty());

        let detail_url = block.find("url=").and_then(|p| {
            let raw = &block[p + "url=".len()..];
            let end = raw.find(|c| c == '&' || c == '"' || c == '>').unwrap_or(raw.len());
            let decoded = percent_decode(&raw[..end]);
            decoded.contains("book.douban.com").then_some(decoded)
        });

        out.push(Candidate {
            source: SourceId::Douban.as_str().into(),
            source_label: SourceId::Douban.label().into(),
            title: Some(title),
            author,
            publisher,
            publish_date,
            description,
            detail_url,
            ..Default::default()
        });
        if out.len() >= 8 {
            break;
        }
        if rest.is_empty() {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------- Google Books

#[derive(Deserialize)]
struct GVolume {
    #[serde(default)]
    volume_info: GInfo,
}

#[derive(Deserialize, Default)]
struct GInfo {
    title: Option<String>,
    subtitle: Option<String>,
    #[serde(default)]
    authors: Vec<String>,
    publisher: Option<String>,
    #[serde(rename = "publishedDate")]
    published_date: Option<String>,
    #[serde(default)]
    industry_identifiers: Vec<GId>,
    language: Option<String>,
    description: Option<String>,
    #[serde(rename = "imageLinks")]
    image_links: Option<GImage>,
    #[serde(rename = "infoLink")]
    info_link: Option<String>,
}

#[derive(Deserialize)]
struct GId {
    #[serde(rename = "type")]
    kind: String,
    identifier: String,
}

#[derive(Deserialize)]
struct GImage {
    #[serde(default)]
    thumbnail: Option<String>,
}

#[derive(Deserialize)]
struct GResp {
    #[serde(default)]
    items: Vec<GVolume>,
}

fn google_books(q: &FetchQuery) -> anyhow::Result<Vec<Candidate>> {
    let url = format!(
        "https://www.googleapis.com/books/v1/volumes?q={}&maxResults=6",
        enc(&q.keyword())
    );
    let body = get(&url)?;
    let resp: GResp = serde_json::from_str(&body)?;
    Ok(resp
        .items
        .into_iter()
        .filter_map(|item| {
            let vi = item.volume_info;
            let title = vi.title.clone().or_else(|| vi.subtitle.clone())?;
            let isbn = vi
                .industry_identifiers
                .iter()
                .find(|i| i.kind == "ISBN_13")
                .or_else(|| vi.industry_identifiers.iter().find(|i| i.kind == "ISBN_10"))
                .map(|i| i.identifier.clone());
            Some(Candidate {
                source: SourceId::GoogleBooks.as_str().into(),
                source_label: SourceId::GoogleBooks.label().into(),
                title: Some(title),
                author: (!vi.authors.is_empty()).then(|| vi.authors.join(" / ")),
                publisher: vi.publisher,
                publish_date: vi.published_date,
                isbn,
                language: vi.language,
                description: vi.description,
                cover_url: vi.image_links.and_then(|i| i.thumbnail),
                detail_url: vi.info_link,
                ..Default::default()
            })
        })
        .collect())
}

// ---------------------------------------------------------------- OpenLibrary

#[derive(Deserialize)]
struct OlDoc {
    title: Option<String>,
    #[serde(default)]
    author_name: Vec<String>,
    #[serde(default)]
    publisher: Vec<String>,
    first_publish_year: Option<i64>,
    #[serde(default)]
    isbn: Vec<String>,
    #[serde(default)]
    language: Vec<String>,
    cover_i: Option<i64>,
    key: Option<String>,
}

#[derive(Deserialize)]
struct OlResp {
    #[serde(default)]
    docs: Vec<OlDoc>,
}

fn openlibrary(q: &FetchQuery) -> anyhow::Result<Vec<Candidate>> {
    let url = format!(
        "https://openlibrary.org/search.json?q={}&limit=6&fields=title,author_name,publisher,first_publish_year,isbn,language,cover_i,key",
        enc(&q.keyword())
    );
    let body = get(&url)?;
    let resp: OlResp = serde_json::from_str(&body)?;
    Ok(resp
        .docs
        .into_iter()
        .filter_map(|d| {
            let title = d.title?;
            let cover_url = d
                .cover_i
                .map(|id| format!("https://covers.openlibrary.org/b/id/{id}-M.jpg"));
            Some(Candidate {
                source: SourceId::OpenLibrary.as_str().into(),
                source_label: SourceId::OpenLibrary.label().into(),
                title: Some(title),
                author: (!d.author_name.is_empty()).then(|| d.author_name.join(" / ")),
                publisher: d.publisher.first().cloned(),
                publish_date: d.first_publish_year.map(|y| y.to_string()),
                isbn: d.isbn.first().cloned(),
                language: d.language.first().map(|l| {
                    let code = l.rsplit('/').next().unwrap_or(l);
                    match code {
                        "eng" => "en".to_string(),
                        "chi" => "zh".to_string(),
                        "fre" | "fra" => "fr".to_string(),
                        "ger" | "deu" => "de".to_string(),
                        "jpn" => "ja".to_string(),
                        other => other.to_string(),
                    }
                }),
                cover_url,
                detail_url: d.key.map(|k| format!("https://openlibrary.org{k}")),
                ..Default::default()
            })
        })
        .collect())
}

// ---------------------------------------------------------------- Crossref

#[derive(Deserialize)]
struct CrResp {
    message: CrMessage,
}

#[derive(Deserialize)]
struct CrMessage {
    #[serde(default)]
    items: Vec<CrItem>,
}

#[derive(Deserialize)]
struct CrItem {
    #[serde(default)]
    title: Vec<String>,
    #[serde(default)]
    author: Vec<CrAuthor>,
    publisher: Option<String>,
    #[serde(rename = "published-print", default)]
    published_print: Option<CrDate>,
    #[serde(rename = "published-online", default)]
    published_online: Option<CrDate>,
    #[serde(rename = "ISBN", default)]
    isbn: Vec<String>,
    language: Option<String>,
    #[serde(rename = "abstract")]
    abstract_text: Option<String>,
    #[serde(rename = "URL")]
    url: Option<String>,
}

#[derive(Deserialize)]
struct CrAuthor {
    given: Option<String>,
    family: Option<String>,
}

#[derive(Deserialize)]
struct CrDate {
    #[serde(rename = "date-parts", default)]
    date_parts: Vec<Vec<i64>>,
}

fn crossref(q: &FetchQuery) -> anyhow::Result<Vec<Candidate>> {
    // 不加 `select`：Crossref 对 select 字段组合很挑剔，直接拿完整条目再本地挑字段
    let term = q
        .isbn
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| q.keyword());
    let url = format!(
        "https://api.crossref.org/works?query.bibliographic={}&rows=6",
        enc(&term)
    );
    let body = get(&url)?;
    let resp: CrResp = serde_json::from_str(&body)?;
    Ok(resp
        .message
        .items
        .into_iter()
        .filter_map(|item| {
            let title = item.title.first().cloned()?;
            let author = if item.author.is_empty() {
                None
            } else {
                Some(
                    item.author
                        .iter()
                        .map(|a| {
                            let g = a.given.clone().unwrap_or_default();
                            let f = a.family.clone().unwrap_or_default();
                            format!("{g} {f}").trim().to_string()
                        })
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" / "),
                )
            };
            let date = item
                .published_print
                .or(item.published_online)
                .and_then(|d| d.date_parts.first().cloned())
                .and_then(|p| {
                    let y = p.first()?;
                    Some(match p.get(1) {
                        Some(m) => format!("{y}-{m:02}"),
                        None => y.to_string(),
                    })
                });
            Some(Candidate {
                source: SourceId::Crossref.as_str().into(),
                source_label: SourceId::Crossref.label().into(),
                title: Some(title),
                author,
                publisher: item.publisher,
                publish_date: date,
                isbn: item.isbn.first().cloned(),
                language: item.language,
                description: item.abstract_text.map(|a| strip_tags(&a)),
                detail_url: item.url,
                ..Default::default()
            })
        })
        .collect())
}

// ---------------------------------------------------------------- 打分与合并

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn author_overlap(a: &str, b: &str) -> f64 {
    let a = norm(a);
    let b = norm(b);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let hits = a_chars.iter().filter(|c| b_chars.contains(c)).count();
    (hits as f64 / a_chars.len().max(1) as f64).min(1.0)
}

fn score_candidate(c: &Candidate, q: &FetchQuery) -> f64 {
    let mut score = 5.0;
    if let (Some(local), Some(remote)) = (
        q.isbn.as_deref().map(digits_only),
        c.isbn.as_deref().map(digits_only),
    ) {
        if !local.is_empty() && local == remote {
            score += 60.0;
        }
    }

    if !q.title.trim().is_empty() {
        if let Some(t) = c.title.as_deref() {
            let a = norm(&q.title);
            let b = norm(t);
            if a == b {
                score += 30.0;
            } else if b.contains(&a) || a.contains(&b) {
                score += 22.0;
            } else {
                let hit = a.chars().filter(|ch| b.contains(*ch)).count();
                score += 15.0 * (hit as f64 / a.chars().count().max(1) as f64).min(1.0);
            }
        }
    }
    if let (Some(qa), Some(ca)) = (q.author.as_deref(), c.author.as_deref()) {
        score += 15.0 * author_overlap(qa, ca);
    }
    // 有简介/封面的略加权，方便前端排序
    if c.description.is_some() {
        score += 2.0;
    }
    if c.cover_url.is_some() {
        score += 1.0;
    }
    score.min(100.0)
}

fn digits_only(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x').collect()
}

/// 打分 + 按标题合并同一条书的多源结果，最高分在前。
pub fn rank_and_merge(list: Vec<Candidate>, q: &FetchQuery) -> Vec<Candidate> {
    let mut scored: Vec<Candidate> = list
        .into_iter()
        .filter(|c| !c.is_empty())
        .map(|mut c| {
            c.score = score_candidate(&c, q);
            c
        })
        .collect();
    scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));

    let mut merged: Vec<Candidate> = Vec::new();
    for cand in scored {
        let key = cand.title.as_deref().map(norm).unwrap_or_default();
        let existing = if key.is_empty() {
            None
        } else {
            merged.iter().position(|m| {
                m.title.as_deref().map(norm).unwrap_or_default() == key
            })
        };
        match existing {
            Some(i) => {
                // 只补空字段，不覆盖高分源
                let (title, author, isbn) = (merged[i].title.clone(), merged[i].author.clone(), merged[i].isbn.clone());
                merged[i].fill_from(&cand);
                merged[i].title = title;
                merged[i].author = author;
                merged[i].isbn = isbn;
                if cand.score > merged[i].score {
                    merged[i].score = cand.score;
                }
            }
            None => merged.push(cand),
        }
        if merged.len() >= 12 {
            break;
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn douban_block_parsing() {
        let html = r##"
        <div class="result">
          <div class="pic"><a class="nbg" href="https://www.douban.com/link2/?url=https%3A%2F%2Fbook.douban.com%2Fsubject%2F4913064%2F" title="活着"></a></div>
          <div class="content"><div class="title"><h3><span>[书籍]</span><a href="#">活着</a></h3></div>
          <span class="subject-cast">余华 / 作家出版社 / 2012</span>
          <p>讲述了福贵的一生。</p></div>
        </div>
        "##;
        let list = parse_douban(html);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title.as_deref(), Some("活着"));
        assert_eq!(list[0].author.as_deref(), Some("余华"));
        assert_eq!(list[0].publisher.as_deref(), Some("作家出版社"));
        assert_eq!(list[0].publish_date.as_deref(), Some("2012"));
        assert_eq!(
            list[0].detail_url.as_deref(),
            Some("https://book.douban.com/subject/4913064/")
        );
    }

    #[test]
    fn douban_cast_with_translator() {
        let html = r##"
        <div class="result">
          <div class="pic"><a class="nbg" href="https://www.douban.com/link2/?url=https%3A%2F%2Fbook.douban.com%2Fsubject%2F25714390%2F" title="红书（彩图版）"></a></div>
          <div class="content"><div class="title"><h3><span>[书籍]</span><a href="#">红书（彩图版）</a></h3></div>
          <span class="subject-cast">(瑞士)荣格(JungC. G. ) / 林子钧 / 中央编译出版社 / 2012 / 198.00元</span>
          <p>荣格手稿。</p></div>
        </div>
        "##;
        let list = parse_douban(html);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].author.as_deref(), Some("(瑞士)荣格(JungC. G. )"));
        assert_eq!(list[0].publisher.as_deref(), Some("中央编译出版社"));
        assert_eq!(list[0].publish_date.as_deref(), Some("2012"));
    }

    #[test]
    fn scores_isbn_and_title() {
        let q = FetchQuery {
            title: "活着".into(),
            author: Some("余华".into()),
            isbn: Some("9787530215593".into()),
        };
        let c = Candidate {
            title: Some("活着".into()),
            author: Some("余华".into()),
            isbn: Some("978-7-5302-1559-3".into()),
            ..Default::default()
        };
        let s = score_candidate(&c, &q);
        assert!(s >= 90.0, "score={s}");
    }

    #[test]
    fn merge_keeps_high_score_fields() {
        let q = FetchQuery { title: "活着".into(), ..Default::default() };
        let a = Candidate {
            source: "douban".into(),
            title: Some("活着".into()),
            author: Some("余华".into()),
            score: 0.0,
            ..Default::default()
        };
        let mut b = Candidate {
            source: "crossref".into(),
            title: Some("活着".into()),
            publisher: Some("作家出版社".into()),
            score: 0.0,
            ..Default::default()
        };
        b.author = Some("余华".into());
        let merged = rank_and_merge(vec![a, b], &q);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].publisher.as_deref(), Some("作家出版社"));
    }
}

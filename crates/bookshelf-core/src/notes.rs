//! R7 B3-03 笔记与高亮一级页。
//!
//! 数据源是 R5-06 建的 `bookmarks` 表（书签 / 摘录共用），这里只做**跨书只读聚合**：
//! 按 `quick_hash` 归到一本书下，重复文件（同一 quick_hash 多条 books 记录）上的同一处
//! 标记只留一条，判重口径跟 `bookmarks::list` 一致（同章、比例差 < 0.002）。
//!
//! 只读，不写库；导出 MD / JSON / DOCX 由调用方把返回内容落盘。

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Write};

/// 同一处的判定精度，与 `bookmarks.rs` 保持一致。
const SAME_SPOT: f64 = 0.002;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteItem {
    pub id: i64,
    pub href: String,
    pub ratio: f64,
    pub chapter: String,
    pub text: Option<String>,
    pub note: Option<String>,
    pub color: String,
    /// `excerpt` 摘录 / `bookmark` 书签
    pub kind: String,
    #[serde(default = "crate::bookmarks::default_location_type")]
    pub location_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_offset: Option<usize>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteBook {
    pub key: String,
    pub title: String,
    pub author: String,
    pub excerpt: i64,
    pub bookmark: i64,
    pub with_note: i64,
    /// 这本书最新一条标记的时间，列表按它倒序（RFC3339）
    pub last_at: String,
    pub items: Vec<NoteItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotesOverview {
    pub total: i64,
    pub excerpt: i64,
    pub bookmark: i64,
    pub with_note: i64,
    pub books: Vec<NoteBook>,
}

/// 筛选条件；`keys` 为空表示全部书，非空时只导出选中的书。
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// `excerpt` / `bookmark` / 其它=不过滤
    pub kind: Option<String>,
    /// 只看写了备注的
    pub only_note: bool,
    /// 正文 / 备注 / 章名 / 书名 / 作者 里找这段话
    pub query: String,
    /// 选中的书籍 quick_hash；不影响同书重复副本的去重口径
    pub keys: Vec<String>,
    /// 0.2.2：限定当前书库（路径前缀），空=全库，与书库列表同一口径
    pub root: Option<String>,
}

/// 展示用备注文本：PDF 摘录把定位元数据（JSON）存在 note 里，
/// 真正的用户笔记在 `userNote` 字段；其余格式 note 就是纯文本。
/// 返回 None 表示这条没有用户可见的备注。
pub(crate) fn display_note(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
            if v.get("locatorType").and_then(|x| x.as_str()) == Some("pdf") {
                return v
                    .get("userNote")
                    .and_then(|x| x.as_str())
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty());
            }
        }
    }
    Some(s.to_string())
}

impl Filter {
    fn matches(&self, it: &NoteItem, title: &str, author: &str) -> bool {
        if let Some(k) = self.kind.as_deref() {
            if !k.is_empty() && k != it.kind {
                return false;
            }
        }
        let note = display_note(it.note.as_deref());
        if self.only_note && note.is_none() {
            return false;
        }
        let q = self.query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        let hay = [
            it.text.as_deref().unwrap_or(""),
            note.as_deref().unwrap_or(""),
            it.chapter.as_str(),
            title,
            author,
        ]
        .join(" ")
        .to_lowercase();
        hay.contains(&q)
    }
}

#[derive(Serialize, Deserialize)]
struct Locator {
    href: String,
    #[serde(default)]
    ratio: f64,
}

fn parse_locator(json: &str) -> (String, f64) {
    match serde_json::from_str::<Locator>(json) {
        Ok(l) => (l.href, l.ratio.clamp(0.0, 1.0)),
        // 老 Python 版的 CFI 定位解析不了，只保留原文，位置退到章首
        Err(_) => (json.to_string(), 0.0),
    }
}

/// 跨书聚合，新的在前。
pub fn overview(conn: &Connection, filter: &Filter) -> rusqlite::Result<NotesOverview> {
    let prefix = crate::db::norm_prefix(filter.root.as_deref().unwrap_or(""));
    let mut stmt = conn.prepare(
        "SELECT bm.id, b.quick_hash, bm.locator_json, COALESCE(bm.chapter, ''),
                bm.text, bm.note, COALESCE(bm.color, '#ffe08a'),
                COALESCE(bm.kind, 'bookmark'), COALESCE(bm.created_at, ''),
                COALESCE(b.title, ''), COALESCE(a.name_zh, b.author_raw, '')
         FROM bookmarks bm
         JOIN books b ON b.id = bm.book_id
         LEFT JOIN authors a ON a.id = b.author_id
         WHERE COALESCE(b.status,'') NOT IN ('trash','archived')
           AND (?1 = '' OR b.file_path LIKE ?1 || '%' ESCAPE '\\')
         ORDER BY bm.created_at DESC, bm.id DESC",
    )?;
    let rows = stmt.query_map([&prefix], |r| {
        let loc: String = r.get(2)?;
        let (stored_href, ratio) = parse_locator(&loc);
        let (href, char_offset) = crate::bookmarks::split_char_offset(&stored_href);
        let location_type = if char_offset.is_some() {
            "char_offset".into()
        } else {
            crate::bookmarks::default_location_type()
        };
        Ok((
            NoteItem {
                id: r.get(0)?,
                href: href.to_string(),
                ratio,
                chapter: r.get(3)?,
                text: r.get(4)?,
                note: r.get(5)?,
                color: r.get(6)?,
                kind: r.get(7)?,
                location_type,
                char_offset,
                created_at: r.get(8)?,
            },
            r.get::<_, String>(1)?,
            r.get::<_, String>(9)?,
            r.get::<_, String>(10)?,
        ))
    })?;

    // key → 书（保持首次出现的顺序，也就是最新时间在前）
    let selected: std::collections::HashSet<&str> =
        filter.keys.iter().map(String::as_str).collect();
    let mut order: Vec<String> = Vec::new();
    let mut books: std::collections::HashMap<String, NoteBook> = Default::default();
    for row in rows {
        let (it, key, title, author) = row?;
        if !selected.is_empty() && !selected.contains(key.as_str()) {
            continue;
        }
        if !filter.matches(&it, &title, &author) {
            continue;
        }
        let entry = books.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            NoteBook {
                key: key.clone(),
                title: String::new(),
                author: String::new(),
                excerpt: 0,
                bookmark: 0,
                with_note: 0,
                last_at: String::new(),
                items: Vec::new(),
            }
        });
        // 重复文件的标题可能只有一个填了，取第一个非空的
        if entry.title.trim().is_empty() && !title.trim().is_empty() {
            entry.title = title.trim().to_string();
        }
        if entry.author.trim().is_empty() && !author.trim().is_empty() {
            entry.author = author.trim().to_string();
        }
        // 同一 quick_hash 的重复记录：同一处只算一条
        let dup = entry.items.iter().any(|x| {
            x.href == it.href
                && (x.ratio - it.ratio).abs() < SAME_SPOT
                && x.kind == it.kind
                && (it.kind != "excerpt" || x.text == it.text)
        });
        if dup {
            continue;
        }
        if entry.last_at.is_empty() {
            entry.last_at = it.created_at.clone();
        }
        if it.kind == "excerpt" {
            entry.excerpt += 1;
        } else {
            entry.bookmark += 1;
        }
        if display_note(it.note.as_deref()).is_some() {
            entry.with_note += 1;
        }
        entry.items.push(it);
    }

    let mut out: Vec<NoteBook> = order
        .into_iter()
        .filter_map(|k| books.remove(&k))
        .map(|mut b| {
            if b.title.trim().is_empty() {
                b.title = "未命名".to_string();
            }
            b
        })
        .collect();
    out.sort_by(|a, b| b.last_at.cmp(&a.last_at));
    for b in out.iter_mut() {
        // 书内按「章节 → 章内比例」排，读起来跟书里顺序一致；时间放在 meta 里
        b.items.sort_by(|x, y| {
            x.href.cmp(&y.href).then(
                x.ratio
                    .partial_cmp(&y.ratio)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
        });
    }

    let total: i64 = out.iter().map(|b| b.excerpt + b.bookmark).sum();
    let excerpt: i64 = out.iter().map(|b| b.excerpt).sum();
    let bookmark: i64 = out.iter().map(|b| b.bookmark).sum();
    let with_note: i64 = out.iter().map(|b| b.with_note).sum();
    Ok(NotesOverview {
        total,
        excerpt,
        bookmark,
        with_note,
        books: out,
    })
}

fn kind_tag(kind: &str) -> &'static str {
    if kind == "excerpt" {
        "摘录"
    } else {
        "书签"
    }
}

/// 导出为一份 Markdown：按书 → 按章，章内按时间倒序。
pub fn export_markdown(conn: &Connection, filter: &Filter) -> rusqlite::Result<String> {
    let o = overview(conn, filter)?;
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M");
    let mut out = String::new();
    out.push_str("# 书格 笔记与高亮\n\n");
    out.push_str(&format!(
        "> 共 {} 条 · 摘录 {} · 书签 {} · 带备注 {} · 导出于 {}\n\n",
        o.total, o.excerpt, o.bookmark, o.with_note, now
    ));
    if o.books.is_empty() {
        out.push_str("（当前筛选下没有笔记）\n");
        return Ok(out);
    }
    for b in &o.books {
        out.push_str(&format!("## 《{}》", b.title));
        if !b.author.trim().is_empty() {
            out.push_str(&format!(" — {}", b.author));
        }
        out.push_str(&format!(
            "\n\n> 摘录 {} · 书签 {} · 带备注 {}\n\n",
            b.excerpt, b.bookmark, b.with_note
        ));
        let mut last_chapter = String::from("\u{0}");
        for it in &b.items {
            if it.chapter != last_chapter {
                out.push_str(&format!(
                    "### {}\n\n",
                    if it.chapter.trim().is_empty() {
                        "（未分章）"
                    } else {
                        it.chapter.trim()
                    }
                ));
                last_chapter = it.chapter.clone();
            }
            let text = it
                .text
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            match text {
                Some(t) => out.push_str(&format!("- **【{}】** {}\n", kind_tag(&it.kind), t)),
                None => out.push_str(&format!(
                    "- **【{}】**（第 {}% 处）\n",
                    kind_tag(&it.kind),
                    (it.ratio * 100.0).round() as i64
                )),
            }
            if let Some(n) = display_note(it.note.as_deref()) {
                out.push_str(&format!("  - 备注：{}\n", n.replace('\n', " ")));
            }
            out.push_str(&format!(
                "  - 位置：{} @ {:.0}%{}\n\n",
                it.href,
                it.ratio * 100.0,
                if it.created_at.len() >= 10 {
                    format!(" · {}", &it.created_at[..10])
                } else {
                    String::new()
                }
            ));
        }
    }
    Ok(out)
}

/// 导出为 JSON（结构与 `overview` 一致，方便别的工具吃）。
pub fn export_json(conn: &Connection, filter: &Filter) -> rusqlite::Result<String> {
    let o = overview(conn, filter)?;
    let mut v = serde_json::to_value(&o).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "exported_at".into(),
            serde_json::Value::String(chrono::Local::now().to_rfc3339()),
        );
    }
    Ok(serde_json::to_string_pretty(&v).unwrap_or_else(|_| "{}".to_string()))
}

/// 导出为纯文本：按书 → 按章，不带 Markdown 符号，方便贴到笔记应用。
pub fn export_txt(conn: &Connection, filter: &Filter) -> rusqlite::Result<String> {
    let o = overview(conn, filter)?;
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M");
    let mut out = String::new();
    out.push_str("书格 笔记与高亮\n");
    out.push_str(&format!(
        "共 {} 条 · 摘录 {} · 书签 {} · 带备注 {} · 导出于 {}\n\n",
        o.total, o.excerpt, o.bookmark, o.with_note, now
    ));
    if o.books.is_empty() {
        out.push_str("（当前筛选下没有笔记）\n");
        return Ok(out);
    }
    for b in &o.books {
        let head = if b.author.trim().is_empty() {
            format!("《{}》", b.title)
        } else {
            format!("《{}》 — {}", b.title, b.author)
        };
        out.push_str(&format!("{head}\n"));
        out.push_str(&format!(
            "摘录 {} · 书签 {} · 带备注 {}\n\n",
            b.excerpt, b.bookmark, b.with_note
        ));
        let mut last_chapter = String::from("\u{0}");
        for it in &b.items {
            if it.chapter != last_chapter {
                out.push_str(&format!(
                    "[{}]\n",
                    if it.chapter.trim().is_empty() {
                        "（未分章）"
                    } else {
                        it.chapter.trim()
                    }
                ));
                last_chapter = it.chapter.clone();
            }
            let text = it.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
            match text {
                Some(t) => out.push_str(&format!("【{}】{}\n", kind_tag(&it.kind), t)),
                None => out.push_str(&format!(
                    "【{}】（第 {}% 处）\n",
                    kind_tag(&it.kind),
                    (it.ratio * 100.0).round() as i64
                )),
            }
            if let Some(n) = display_note(it.note.as_deref()) {
                out.push_str(&format!("  备注：{}\n", n.replace('\n', " ")));
            }
            out.push_str(&format!(
                "  位置：{} @ {:.0}%{}\n\n",
                it.href,
                it.ratio * 100.0,
                if it.created_at.len() >= 10 {
                    format!(" · {}", &it.created_at[..10])
                } else {
                    String::new()
                }
            ));
        }
    }
    Ok(out)
}

fn csv_field(s: &str) -> String {
    let needs_quote = s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r');
    let escaped = s.replace('"', "\"\"");
    if needs_quote {
        format!("\"{escaped}\"")
    } else {
        escaped
    }
}

/// 导出为 CSV（UTF-8 带 BOM，Excel 可直接识别中文）：一行一条标记。
pub fn export_csv(conn: &Connection, filter: &Filter) -> rusqlite::Result<Vec<u8>> {
    let o = overview(conn, filter)?;
    let mut rows: Vec<String> = Vec::new();
    rows.push(
        [
            "书名",
            "作者",
            "章节",
            "类型",
            "位置",
            "百分比",
            "正文",
            "备注",
            "创建时间",
        ]
        .iter()
        .map(|s| csv_field(s))
        .collect::<Vec<_>>()
        .join(","),
    );
    for b in &o.books {
        for it in &b.items {
            let text = it.text.as_deref().unwrap_or("").replace('\n', " ");
            let note = display_note(it.note.as_deref())
                .unwrap_or_default()
                .replace('\n', " ");
            let row = [
                b.title.as_str(),
                b.author.as_str(),
                it.chapter.as_str(),
                kind_tag(&it.kind),
                it.href.as_str(),
                &format!("{:.0}%", it.ratio * 100.0),
                text.as_str(),
                note.as_str(),
                it.created_at.as_str(),
            ]
            .iter()
            .map(|s| csv_field(s))
            .collect::<Vec<_>>()
            .join(",");
            rows.push(row);
        }
    }
    let body = rows.join("\r\n");
    let mut out = Vec::with_capacity(body.len() + 3);
    out.extend_from_slice(b"\xEF\xBB\xBF");
    out.extend_from_slice(body.as_bytes());
    Ok(out)
}

/// XML 1.0 文本转义，同时去掉笔记里可能混入的非法控制字符。
fn xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) >= 0x20 => out.push(c),
            _ => {}
        }
    }
    out
}

/// 最小 WordprocessingML 段落。只承诺文字、标题与换行，不冒充复杂排版。
fn docx_paragraph(text: &str, bold: bool, size: u32) -> String {
    let mut value = String::new();
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            value.push_str("<w:br/>");
        }
        value.push_str(&xml_text(line));
    }
    format!(
        "<w:p><w:r><w:rPr>{}<w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr><w:t xml:space=\"preserve\">{value}</w:t></w:r></w:p>",
        if bold { "<w:b/>" } else { "" }
    )
}

/// 生成最小合法 DOCX（OOXML ZIP），与 MD / JSON 共用 `overview()` 的筛选与排序。
pub fn export_docx(conn: &Connection, filter: &Filter) -> anyhow::Result<Vec<u8>> {
    let o = overview(conn, filter)?;
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M");
    let mut body = String::new();
    body.push_str(&docx_paragraph("书格 笔记与高亮", true, 36));
    body.push_str(&docx_paragraph(
        &format!(
            "共 {} 条 · 摘录 {} · 书签 {} · 带备注 {} · 导出于 {}",
            o.total, o.excerpt, o.bookmark, o.with_note, now
        ),
        false,
        20,
    ));
    if o.books.is_empty() {
        body.push_str(&docx_paragraph("（当前筛选下没有笔记）", false, 22));
    }
    for b in &o.books {
        let title = if b.author.trim().is_empty() {
            format!("《{}》", b.title)
        } else {
            format!("《{}》 — {}", b.title, b.author)
        };
        body.push_str(&docx_paragraph(&title, true, 30));
        body.push_str(&docx_paragraph(
            &format!(
                "摘录 {} · 书签 {} · 带备注 {}",
                b.excerpt, b.bookmark, b.with_note
            ),
            false,
            19,
        ));
        let mut last_chapter = "\u{0}";
        for it in &b.items {
            if it.chapter != last_chapter {
                let chapter = if it.chapter.trim().is_empty() {
                    "（未分章）"
                } else {
                    it.chapter.trim()
                };
                body.push_str(&docx_paragraph(chapter, true, 25));
                last_chapter = &it.chapter;
            }
            let text = it
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("（第 {}% 处）", (it.ratio * 100.0).round() as i64));
            body.push_str(&docx_paragraph(
                &format!("【{}】{}", kind_tag(&it.kind), text),
                false,
                22,
            ));
            if let Some(note) = display_note(it.note.as_deref()) {
                body.push_str(&docx_paragraph(&format!("备注：{note}"), false, 21));
            }
            body.push_str(&docx_paragraph(
                &format!(
                    "位置：{} @ {:.0}%{}",
                    it.href,
                    it.ratio * 100.0,
                    if it.created_at.len() >= 10 {
                        format!(" · {}", &it.created_at[..10])
                    } else {
                        String::new()
                    }
                ),
                false,
                18,
            ));
        }
    }
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\"/></w:sectPr></w:body></w:document>"
    );
    let entries = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        ("word/document.xml", document.as_str()),
    ];
    let cursor = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in entries {
        zip.start_file(name, options)?;
        zip.write_all(text.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title, author_raw) VALUES ('C:/a.epub','aaa','epub','甲书','作者甲')",
            [],
        )
        .unwrap();
        // 重复文件：同一个 quick_hash
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title) VALUES ('D:/a2.epub','aaa','epub','')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO books (file_path, quick_hash, format, title, author_raw) VALUES ('C:/b.epub','bbb','epub','乙书','作者乙')",
            [],
        )
        .unwrap();
        conn
    }

    /// 测试用插入助手：参数就是 notes 表那一行，拆成结构体反而更啰嗦。
    #[allow(clippy::too_many_arguments)]
    fn ins(
        conn: &Connection,
        book: &str,
        href: &str,
        ratio: f64,
        text: &str,
        note: &str,
        kind: &str,
        at: &str,
    ) {
        let loc = serde_json::json!({"href": href, "ratio": ratio}).to_string();
        conn.execute(
            "INSERT INTO bookmarks (book_id, locator_json, chapter, text, note, color, kind, created_at)
             SELECT id, ?2, '第一章', ?3, ?4, '#ffe08a', ?5, ?6 FROM books WHERE quick_hash = ?1",
            rusqlite::params![book, loc, text, if note.is_empty() { None } else { Some(note) }, kind, at],
        )
        .unwrap();
    }

    #[test]
    fn groups_by_book_and_keeps_duplicate_copies_single() {
        let conn = db();
        ins(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "第一句",
            "",
            "excerpt",
            "2026-12-01T10:00:00+08:00",
        );
        ins(
            &conn,
            "aaa",
            "c2.xhtml",
            0.5,
            "",
            "",
            "bookmark",
            "2026-12-02T10:00:00+08:00",
        );
        ins(
            &conn,
            "bbb",
            "c1.xhtml",
            0.1,
            "另一句",
            "想法",
            "excerpt",
            "2026-12-03T10:00:00+08:00",
        );
        let o = overview(&conn, &Filter::default()).unwrap();
        assert_eq!(o.books.len(), 2);
        assert_eq!(o.total, 3);
        assert_eq!(o.excerpt, 2);
        assert_eq!(o.bookmark, 1);
        assert_eq!(o.with_note, 1);
        // 最新一条在最前面
        assert_eq!(o.books[0].key, "bbb");
        // 甲书在两行 books 记录上各写了一份，列表里只算一条
        let jia = o.books.iter().find(|b| b.key == "aaa").unwrap();
        assert_eq!(jia.items.len(), 2);
        assert_eq!(jia.title, "甲书");
        assert_eq!(jia.author, "作者甲");
    }

    #[test]
    fn markdown_overview_exposes_char_offset_location() {
        let conn = db();
        ins(
            &conn,
            "aaa",
            "md:0#char_offset=42",
            0.4,
            "Markdown 摘录",
            "",
            "excerpt",
            "2026-12-01T10:00:00+08:00",
        );
        let o = overview(&conn, &Filter::default()).unwrap();
        let item = &o.books[0].items[0];
        assert_eq!(item.href, "md:0");
        assert_eq!(item.location_type, "char_offset");
        assert_eq!(item.char_offset, Some(42));
    }

    #[test]
    fn pdf_meta_note_displays_only_user_note() {
        let conn = db();
        ins(
            &conn,
            "aaa",
            "pdf:page=0",
            0.0,
            "PDF 摘录",
            r#"{"locatorType":"pdf","pageIndex":0,"rects":[],"userNote":"想法"}"#,
            "excerpt",
            "2026-12-01T10:00:00+08:00",
        );
        ins(
            &conn,
            "aaa",
            "pdf:page=1",
            0.5,
            "没有备注的摘录",
            r#"{"locatorType":"pdf","pageIndex":1,"rects":[]}"#,
            "excerpt",
            "2026-12-02T10:00:00+08:00",
        );
        let o = overview(&conn, &Filter::default()).unwrap();
        assert_eq!(o.excerpt, 2);
        assert_eq!(o.with_note, 1, "只有带 userNote 的 PDF 摘录才算有备注");
        let md = export_markdown(&conn, &Filter::default()).unwrap();
        assert!(md.contains("备注：想法"));
        assert!(!md.contains("locatorType"), "导出不应泄漏定位元数据 JSON");
        let only = overview(
            &conn,
            &Filter {
                only_note: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(only.total, 1);
        let q = overview(
            &conn,
            &Filter {
                query: "想法".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(q.total, 1);
    }

    #[test]
    fn filters_by_kind_note_and_query() {
        let conn = db();
        ins(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "关于创业的判断",
            "",
            "excerpt",
            "2026-12-01T10:00:00+08:00",
        );
        ins(
            &conn,
            "aaa",
            "c2.xhtml",
            0.5,
            "一句话",
            "这里要回看",
            "bookmark",
            "2026-12-02T10:00:00+08:00",
        );
        ins(
            &conn,
            "bbb",
            "c1.xhtml",
            0.1,
            "心理学的边界",
            "",
            "excerpt",
            "2026-12-03T10:00:00+08:00",
        );

        let only_ex = Filter {
            kind: Some("excerpt".into()),
            ..Default::default()
        };
        let o = overview(&conn, &only_ex).unwrap();
        assert_eq!(o.total, 2);
        assert!(o.books.iter().all(|b| b.bookmark == 0));

        let notes = Filter {
            only_note: true,
            ..Default::default()
        };
        let o = overview(&conn, &notes).unwrap();
        assert_eq!(o.total, 1);
        assert_eq!(o.books[0].key, "aaa");

        let q = Filter {
            query: "心理学".into(),
            ..Default::default()
        };
        let o = overview(&conn, &q).unwrap();
        assert_eq!(o.total, 1);
        assert_eq!(o.books[0].key, "bbb");

        // 备注也能被搜到；书名同样能命中
        let q = Filter {
            query: "回看".into(),
            ..Default::default()
        };
        assert_eq!(overview(&conn, &q).unwrap().total, 1);
        let q = Filter {
            query: "乙书".into(),
            ..Default::default()
        };
        assert_eq!(overview(&conn, &q).unwrap().total, 1);
    }

    #[test]
    fn empty_library_is_empty_not_error() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        let o = overview(&conn, &Filter::default()).unwrap();
        assert_eq!(o.total, 0);
        assert!(o.books.is_empty());
        let md = export_markdown(&conn, &Filter::default()).unwrap();
        assert!(md.contains("当前筛选下没有笔记"));
        let js = export_json(&conn, &Filter::default()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&js).unwrap();
        assert_eq!(v["total"], 0);
        assert!(v["exported_at"].is_string());
    }

    #[test]
    fn export_markdown_has_books_chapters_and_notes() {
        let conn = db();
        ins(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "一句话",
            "批注",
            "excerpt",
            "2026-12-01T10:00:00+08:00",
        );
        ins(
            &conn,
            "aaa",
            "c2.xhtml",
            0.6,
            "",
            "",
            "bookmark",
            "2026-12-02T10:00:00+08:00",
        );
        let md = export_markdown(&conn, &Filter::default()).unwrap();
        assert!(md.contains("# 书格 笔记与高亮"));
        assert!(md.contains("## 《甲书》 — 作者甲"));
        assert!(md.contains("### 第一章"));
        assert!(md.contains("【摘录】"));
        assert!(md.contains("备注：批注"));
        assert!(md.contains("【书签】"));
        assert!(md.contains("2026-12-01"));
    }

    #[test]
    fn selected_books_are_shared_by_md_json_and_real_docx() {
        let conn = db();
        ins(
            &conn,
            "aaa",
            "c1.xhtml",
            0.3,
            "甲书摘录",
            "",
            "excerpt",
            "2026-12-01T10:00:00+08:00",
        );
        ins(
            &conn,
            "bbb",
            "c1.xhtml",
            0.1,
            "心理 <边界> & 判断",
            "备注 & 想法",
            "excerpt",
            "2026-12-03T10:00:00+08:00",
        );
        let filter = Filter {
            keys: vec!["bbb".into()],
            ..Default::default()
        };
        assert_eq!(overview(&conn, &filter).unwrap().total, 1);
        let md = export_markdown(&conn, &filter).unwrap();
        assert!(md.contains("乙书"));
        assert!(!md.contains("甲书摘录"));
        let json = export_json(&conn, &filter).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["books"].as_array().unwrap().len(), 1);
        assert_eq!(value["books"][0]["key"], "bbb");

        let bytes = export_docx(&conn, &filter).unwrap();
        assert!(bytes.starts_with(b"PK"), "DOCX 必须是真 OOXML ZIP");
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        for name in ["[Content_Types].xml", "_rels/.rels", "word/document.xml"] {
            assert!(archive.by_name(name).is_ok(), "缺少 {name}");
        }
        let mut document = String::new();
        use std::io::Read as _;
        archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut document)
            .unwrap();
        assert!(document.contains("乙书"));
        assert!(document.contains("心理 &lt;边界&gt; &amp; 判断"));
        assert!(document.contains("备注 &amp; 想法"));
        assert!(!document.contains("甲书摘录"));
    }
}

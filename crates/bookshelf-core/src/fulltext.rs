//! 0.2.12 书库级全文搜索：`book_text`（纯文本真源）+ `book_fts`（FTS5 trigram 派生索引）。
//!
//! 约定：
//! - `book_text` 是从解析器抽出来的纯文本，一本书一行；`book_fts` 只是它的派生索引，可随时清空重建。
//! - 不引入分词依赖：FTS5 用内置 `trigram`，中文 / 英文 / 数字统一按 3 字符切片；不足 3 个字符的查询走 `LIKE` 回退。
//! - 删书（移出书库 / 回收站彻底删除 / 查重合并）必须调用 [`drop_book`]，否则索引里会留下孤儿行。
//! - 用户输入永远作为绑定参数：FTS5 里把每个词包成 `"…"` phrase（内部 `"` 加倍），LIKE 里转义 `%` `_`，不拼 SQL。

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 单本正文最多入库的字符数：再大的书只保留开头，索引体积可控（trigram 索引约为正文的 2–3 倍）。
pub const MAX_TEXT_CHARS: usize = 3_000_000;
/// 搜索最多返回条数。
pub const MAX_HITS: i64 = 200;
/// 不建正文索引的格式（PDF 内置解析器只取元数据；CBZ 是图片漫画）：`pending` / `status` 里的 `('pdf', 'cbz')` 与这里对应。
const SKIP_FORMATS: &[&str] = &["pdf", "cbz"];

/// 建表（幂等）：迁移链 v15 与新建库的 `init_schema` 都调这一份。
pub fn ensure_tables(conn: &Connection) -> Result<()> {
    let _ = SKIP_FORMATS;
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS book_text (
  book_key    TEXT PRIMARY KEY,
  text        TEXT NOT NULL,
  text_len    INTEGER NOT NULL DEFAULT 0,
  indexed_at  INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS book_fts USING fts5(
  book_key UNINDEXED,
  title,
  author,
  content,
  tokenize = 'trigram'
);
CREATE INDEX IF NOT EXISTS ix_book_text_len ON book_text(text_len);
"#,
    )
    .context("建全文索引表失败")?;
    Ok(())
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 一本书的正文与元数据（来自 `books` 表）。
#[derive(Debug, Clone)]
pub struct BookText {
    pub book_key: String,
    pub title: String,
    pub author: String,
    pub text: String,
}

/// 写入 / 更新一本书的正文与索引（同一事务）。
pub fn index_book(conn: &Connection, bt: &BookText) -> Result<()> {
    let text: String = bt.text.chars().take(MAX_TEXT_CHARS).collect();
    let len = text.chars().count() as i64;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO book_text(book_key, text, text_len, indexed_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(book_key) DO UPDATE SET text = excluded.text, text_len = excluded.text_len, indexed_at = excluded.indexed_at",
        params![bt.book_key, text, len, now_secs()],
    )?;
    tx.execute("DELETE FROM book_fts WHERE book_key = ?1", [&bt.book_key])?;
    tx.execute(
        "INSERT INTO book_fts(book_key, title, author, content) VALUES (?1, ?2, ?3, ?4)",
        params![bt.book_key, bt.title, bt.author, text],
    )?;
    tx.commit()?;
    Ok(())
}

/// 删书时同步清理正文与索引。找不到行就什么都不做。
pub fn drop_book(conn: &Connection, book_key: &str) -> Result<()> {
    conn.execute("DELETE FROM book_fts WHERE book_key = ?1", [book_key])?;
    conn.execute("DELETE FROM book_text WHERE book_key = ?1", [book_key])?;
    Ok(())
}

/// 清空整张索引（重建第一步）。
///
/// 0.2.13：先做一次 `wal_checkpoint(PASSIVE)`，把之前批次留在 `-wal` 里的写入落盘，
/// 再全表清空。WAL 模式下反复 DELETE 全表会不断追加到 wal 文件，索引越建越大、
/// 盘上越占地方；重建前 checkpoint 一次能显著压小中间产物。PASSIVE 不阻塞并发读写。
pub fn clear_all(conn: &Connection) -> Result<usize> {
    let _ = conn.pragma_update(None, "wal_checkpoint", "PASSIVE");
    let n = conn.execute("DELETE FROM book_fts", [])?;
    conn.execute("DELETE FROM book_text", [])?;
    Ok(n)
}

/// 待建索引的书：`books` 里有、`book_text` 里没有、且不是跳过格式。
/// 同内容多路径的重复书共享一个 `quick_hash`，按 key 去重，一份正文只抽一次。
pub fn pending(conn: &Connection, limit: usize) -> Result<Vec<BookText>> {
    let mut stmt = conn.prepare(
        "SELECT b.quick_hash, COALESCE(b.title, ''), COALESCE(b.author_raw, '')
           FROM books b
           LEFT JOIN book_text t ON t.book_key = b.quick_hash
          WHERE t.book_key IS NULL
            AND LOWER(COALESCE(b.format, '')) NOT IN ('pdf', 'cbz')
            AND COALESCE(b.status, 'active') <> 'trash'
          GROUP BY b.quick_hash
          ORDER BY MIN(b.id)
          LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit as i64], |r| {
        Ok(BookText {
            book_key: r.get::<_, String>(0)?,
            title: r.get::<_, String>(1)?,
            author: r.get::<_, String>(2)?,
            text: String::new(),
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .context("读待建索引列表失败")
}

/// 索引状态：给前端的「已建索引 N 本 / 待建 M 本」用。
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexStatus {
    /// 书库总数
    pub total: i64,
    /// 应建索引的书数（总数 - PDF / CBZ）
    pub eligible: i64,
    /// 已建索引（含正文为空的）
    pub indexed: i64,
    /// 正文为空的书（抽不出文本：扫描版、空文件、解析失败）
    pub empty: i64,
    /// 待建
    pub pending: i64,
    /// 正文总字符数
    pub chars: i64,
}

pub fn status(conn: &Connection) -> Result<IndexStatus> {
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))?;
    // 应建 / 已建都按唯一 quick_hash 数：同内容多路径的重复书共享一份索引，
    // 按行数算会把 eligible 算多，pending 永远清不完（真实库里就有 4 对重复书）。
    let eligible: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT quick_hash) FROM books
          WHERE LOWER(COALESCE(format, '')) NOT IN ('pdf', 'cbz')
            AND COALESCE(status, 'active') <> 'trash'",
        [],
        |r| r.get(0),
    )?;
    let (indexed, empty, chars): (i64, i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(text_len = 0), 0), COALESCE(SUM(text_len), 0)
           FROM book_text
          WHERE book_key IN (
                SELECT DISTINCT quick_hash FROM books
                 WHERE LOWER(COALESCE(format, '')) NOT IN ('pdf', 'cbz')
                   AND COALESCE(status, 'active') <> 'trash')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let pending = (eligible - indexed).max(0);
    Ok(IndexStatus {
        total,
        eligible,
        indexed,
        empty,
        pending,
        chars,
    })
}

/// 一条搜索命中。
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub book_key: String,
    pub title: String,
    pub author: String,
    /// 已带 `<mark>` 高亮的片段（前端先转义再放行 `<mark>`）
    pub snippet: String,
    /// 越大越靠前（FTS 取 `-bm25`，LIKE 按 title > author > content 给固定分）
    pub score: f64,
    /// 命中来源：标题 / 作者 / 正文
    pub source: String,
    /// 命中所在的大致位置（正文第几个字符），前端可用来打开书后定位
    pub offset: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// 命中总数（受 `MAX_HITS` 截断前）
    pub total: i64,
    pub has_more: bool,
    /// `fts` / `like`
    pub mode: String,
    pub indexed: i64,
}

/// 把用户输入包成 FTS5 MATCH 表达式：按空白切词，每词一个 phrase，`"` 加倍。
/// 空白切分后任一词不足 3 个字符就返回 `None`，调用方改走 LIKE。
pub fn fts_query(query: &str) -> Option<String> {
    let mut parts = Vec::new();
    for tok in query.split_whitespace() {
        let n = tok.chars().count();
        if n < 3 {
            return None;
        }
        parts.push(format!("\"{}\"", tok.replace('"', "\"\"")));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// LIKE 通配转义：`%` `_` `\` 前加 `\`，配合 `ESCAPE '\'`。
fn like_pattern(query: &str) -> String {
    let mut s = String::with_capacity(query.len() + 2);
    for ch in query.chars() {
        if ch == '%' || ch == '_' || ch == '\\' {
            s.push('\\');
        }
        s.push(ch);
    }
    format!("%{s}%")
}

/// 书库级全文搜索。`query` 为空直接返回空；`limit` 默认 / 上限 [`MAX_HITS`]。
pub fn search(conn: &Connection, query: &str, limit: Option<i64>) -> Result<SearchResult> {
    let q = query.trim();
    let limit = limit.unwrap_or(MAX_HITS).clamp(1, MAX_HITS);
    let indexed: i64 = conn.query_row("SELECT COUNT(*) FROM book_text", [], |r| r.get(0))?;
    let empty = |mode: &str| SearchResult {
        hits: Vec::new(),
        total: 0,
        has_more: false,
        mode: mode.to_string(),
        indexed,
    };
    if q.is_empty() || q.chars().count() < 2 {
        return Ok(empty("none"));
    }
    if let Some(match_expr) = fts_query(q) {
        return fts_search(conn, q, &match_expr, limit, indexed);
    }
    like_search(conn, q, limit, indexed)
}

fn fts_search(
    conn: &Connection,
    raw: &str,
    match_expr: &str,
    limit: i64,
    indexed: i64,
) -> Result<SearchResult> {
    // bm25 越小越相关，取负让「越大越靠前」
    let sql = "SELECT f.book_key,
                      COALESCE(b.title, f.title, ''),
                      COALESCE(b.author_raw, f.author, ''),
                      snippet(book_fts, 3, '<mark>', '</mark>', '…', 12),
                      -bm25(book_fts),
                      (f.title LIKE ?2 ESCAPE '\\') OR (f.author LIKE ?2 ESCAPE '\\'),
                      f.title LIKE ?2 ESCAPE '\\',
                      f.author LIKE ?2 ESCAPE '\\'
                 FROM book_fts f
                 LEFT JOIN books b ON b.quick_hash = f.book_key
                WHERE book_fts MATCH ?1
                  AND COALESCE(b.status, 'active') <> 'trash'
                ORDER BY bm25(book_fts)
                LIMIT ?3";
    let pat = like_pattern(raw);
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM book_fts f LEFT JOIN books b ON b.quick_hash = f.book_key
          WHERE book_fts MATCH ?1 AND COALESCE(b.status, 'active') <> 'trash'",
        params![match_expr],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![match_expr, pat, limit + 1], |r| {
        let snippet: String = r.get(3)?;
        let score: f64 = r.get(4)?;
        let meta_hit: bool = r.get(5)?;
        let title_hit: bool = r.get(6)?;
        let author_hit: bool = r.get(7)?;
        let title: String = r.get(1)?;
        let author: String = r.get(2)?;
        let (snippet, source, score) = if !snippet.trim().is_empty() && snippet.contains("<mark>") {
            (snippet, "正文", score)
        } else if title_hit {
            (wrap_hits(&title, raw), "标题", score + 10.0)
        } else if author_hit {
            (wrap_hits(&author, raw), "作者", score + 5.0)
        } else if meta_hit {
            (wrap_hits(&format!("{title} {author}"), raw), "标题", score)
        } else {
            (snippet, "正文", score)
        };
        Ok(Hit {
            book_key: r.get(0)?,
            title,
            author,
            snippet,
            score,
            source: source.to_string(),
            offset: 0,
        })
    })?;
    let mut hits: Vec<Hit> = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let has_more = hits.len() as i64 > limit;
    hits.truncate(limit as usize);
    Ok(SearchResult {
        hits,
        total,
        has_more,
        mode: "fts".into(),
        indexed,
    })
}

/// 标题 / 作者命中时自己包一层 `<mark>`（大小写不敏感找子串）。
fn wrap_hits(text: &str, raw: &str) -> String {
    let hay = text.to_lowercase();
    let needle = raw.trim().to_lowercase();
    if needle.is_empty() {
        return text.to_string();
    }
    match hay.find(&needle) {
        Some(pos) => {
            // to_lowercase 可能改变字节长度（极少数字符），按字符数重新对位
            let chars_before = hay[..pos].chars().count();
            let n = needle.chars().count();
            let mut out = String::new();
            for (i, ch) in text.chars().enumerate() {
                if i == chars_before {
                    out.push_str("<mark>");
                }
                if i == chars_before + n {
                    out.push_str("</mark>");
                }
                out.push(ch);
            }
            if chars_before + n >= text.chars().count() {
                out.push_str("</mark>");
            }
            out
        }
        None => text.to_string(),
    }
}

fn like_search(conn: &Connection, raw: &str, limit: i64, indexed: i64) -> Result<SearchResult> {
    let pat = like_pattern(raw);
    let sql = "SELECT b.quick_key, b.title, b.author, b.text, b.off, b.sc FROM (
        SELECT t.book_key AS quick_key,
               COALESCE(bk.title, '') AS title,
               COALESCE(bk.author_raw, '') AS author,
               t.text AS text,
               instr(t.text, ?1) AS off,
               (CASE WHEN instr(COALESCE(bk.title, ''), ?1) > 0 THEN 30.0 ELSE 0 END
                  + CASE WHEN instr(COALESCE(bk.author_raw, ''), ?1) > 0 THEN 20.0 ELSE 0 END
                  + CASE WHEN instr(t.text, ?1) > 0 THEN 10.0 ELSE 0 END
                  - t.text_len / 1000000.0) AS sc
          FROM book_text t
          LEFT JOIN books bk ON bk.quick_hash = t.book_key
         WHERE COALESCE(bk.status, 'active') <> 'trash'
           AND (t.text LIKE ?2 ESCAPE '\\'
                OR COALESCE(bk.title, '') LIKE ?2 ESCAPE '\\'
                OR COALESCE(bk.author_raw, '') LIKE ?2 ESCAPE '\\')
    ) b
    ORDER BY b.sc DESC, b.quick_key
    LIMIT ?3";
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM book_text t LEFT JOIN books bk ON bk.quick_hash = t.book_key
          WHERE COALESCE(bk.status, 'active') <> 'trash'
            AND (t.text LIKE ?1 ESCAPE '\\'
                 OR COALESCE(bk.title, '') LIKE ?1 ESCAPE '\\'
                 OR COALESCE(bk.author_raw, '') LIKE ?1 ESCAPE '\\')",
        params![pat],
        |r| r.get(0),
    )?;
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![raw, pat, limit + 1], |r| {
        let key: String = r.get(0)?;
        let title: String = r.get(1)?;
        let author: String = r.get(2)?;
        let text: String = r.get(3)?;
        let off: i64 = r.get(4)?;
        let score: f64 = r.get(5)?;
        let (snippet, source, offset) = if title.contains(raw) {
            (wrap_hits(&title, raw), "标题", 0)
        } else if author.contains(raw) {
            (wrap_hits(&author, raw), "作者", 0)
        } else {
            (
                make_snippet(&text, raw, off.max(1) as usize - 1),
                "正文",
                off.max(1) - 1,
            )
        };
        Ok(Hit {
            book_key: key,
            title,
            author,
            snippet,
            score,
            source: source.to_string(),
            offset,
        })
    })?;
    let mut hits: Vec<Hit> = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let has_more = hits.len() as i64 > limit;
    hits.truncate(limit as usize);
    Ok(SearchResult {
        hits,
        total,
        has_more,
        mode: "like".into(),
        indexed,
    })
}

/// 从正文里以命中点为中心截一段（前后各约 60 字），命中处包 `<mark>`。
fn make_snippet(text: &str, raw: &str, char_pos: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = raw.chars().count();
    let start = char_pos.saturating_sub(60);
    let end = (char_pos + n + 60).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..char_pos]);
    out.push_str("<mark>");
    out.extend(&chars[char_pos..(char_pos + n).min(chars.len())]);
    out.push_str("</mark>");
    out.extend(&chars[(char_pos + n).min(chars.len())..end]);
    if end < chars.len() {
        out.push('…');
    }
    let collapsed: String = out
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    collapsed.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------- 正文抽取

/// 去掉 `<script>` / `<style>` 块，再剥标签、压空白。章节 HTML → 可索引的纯文本。
pub fn html_to_text(html: &str) -> String {
    let lower = html.to_lowercase();
    let mut cleaned = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < html.len() {
        let rest = &lower[i..];
        let close = if rest.starts_with("<script") {
            "</script>"
        } else if rest.starts_with("<style") {
            "</style>"
        } else {
            ""
        };
        if !close.is_empty() {
            // 整块跳到闭合标签之后；没有闭合就跳到结尾
            i = lower[i..]
                .find(close)
                .map(|p| i + p + close.len())
                .unwrap_or(html.len());
            continue;
        }
        let next = match rest.find('<') {
            // 当前就是 '<'：跳过整个标签到 '>'
            Some(0) => lower[i..]
                .find('>')
                .map(|p| i + p + 1)
                .unwrap_or(html.len()),
            Some(p) => {
                cleaned.push_str(&html[i..i + p]);
                i + p
            }
            None => {
                cleaned.push_str(&html[i..]);
                html.len()
            }
        };
        i = next;
    }
    let text = crate::cleanup::strip_html(&cleaned);
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 从书文件抽纯文本（复用现有解析器，不引入新依赖）。
///
/// - EPUB / KEPUB：注册表取 spine，`EpubBook` 逐章读源文件再剥 HTML；
/// - MOBI / AZW3 / FB2 / DOCX：走各自 `render`，章节 HTML 剥标签；
/// - TXT / MD / HTML：`textdoc::render`；
/// - PDF / CBZ：返回 `Err`（调用方记录原因并跳过）。
pub fn extract_text(path: &Path, cache_dir: &Path) -> Result<String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut out = String::new();
    let push = |html: &str, out: &mut String| {
        if out.chars().count() >= MAX_TEXT_CHARS {
            return;
        }
        let t = html_to_text(html);
        if t.is_empty() {
            return;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&t);
    };
    match ext.as_str() {
        "epub" | "kepub" => {
            let content = crate::parser::default_registry().parse_content(path)?;
            let mut book = crate::book::EpubBook::open(path)?;
            for ch in &content.spine {
                if out.chars().count() >= MAX_TEXT_CHARS {
                    break;
                }
                if let Ok(src) = book.read_chapter(&ch.href) {
                    push(&src.text, &mut out);
                }
            }
        }
        "mobi" | "azw3" | "azw" | "kf8" | "prc" => {
            let doc = crate::mobi::render(path, "", cache_dir)?;
            for c in &doc.chapters {
                push(&c.html, &mut out);
            }
        }
        "fb2" => {
            let doc = crate::fb2::render(path, "", cache_dir)?;
            for c in &doc.chapters {
                push(&c.html, &mut out);
            }
        }
        "docx" => {
            let doc = crate::docx::render(path, "", cache_dir)?;
            for c in &doc.chapters {
                push(&c.html, &mut out);
            }
        }
        "txt" | "md" | "markdown" | "html" | "htm" | "xhtml" => {
            let doc = crate::textdoc::render(path, "")?;
            for c in &doc.chapters {
                push(&c.html, &mut out);
            }
        }
        "pdf" => {
            return Err(anyhow!(
                "PDF 暂不提取正文（内置解析器只取元数据，扫描版无文本层）"
            ))
        }
        "cbz" => return Err(anyhow!("漫画 / CBZ 不建正文索引")),
        other => return Err(anyhow!("格式 .{other} 不支持正文索引")),
    }
    Ok(out.chars().take(MAX_TEXT_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        ensure_tables(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE books (id INTEGER PRIMARY KEY, quick_hash TEXT NOT NULL, file_path TEXT NOT NULL UNIQUE,
               format TEXT NOT NULL, title TEXT, author_raw TEXT, status TEXT);
             INSERT INTO books(quick_hash, file_path, format, title, author_raw, status) VALUES
               ('k1', 'a.epub', 'epub', '每周复盘', '张三', 'active'),
               ('k2', 'b.epub', 'epub', '机器学习入门', '李四', NULL),
               ('k3', 'c.pdf', 'pdf', '扫描书', NULL, 'active'),
               ('k4', 'd.cbz', 'cbz', '漫画', NULL, 'active'),
               ('k5', 'e.epub', 'epub', '未索引的书', NULL, 'active'),
               ('k6', 'f.epub', 'epub', '回收站里的机器学习', NULL, 'trash');",
        )
        .unwrap();
        conn
    }

    fn seed(conn: &Connection) {
        for (k, t, a, body) in [
            (
                "k1",
                "每周复盘",
                "张三",
                "第一周：做了每周复盘，发现流程问题。\n第二周继续。",
            ),
            (
                "k2",
                "机器学习入门",
                "李四",
                "Machine learning is fun. 机器学习需要数据。",
            ),
        ] {
            index_book(
                conn,
                &BookText {
                    book_key: k.into(),
                    title: t.into(),
                    author: a.into(),
                    text: body.into(),
                },
            )
            .unwrap();
        }
    }

    #[test]
    fn duplicate_quick_hash_counts_once() {
        // 真实库里同内容多路径的重复书共享一个 quick_hash：
        // eligible / pending 按唯一 key 算，不能按行数算（否则 pending 永远清不完）
        let conn = mem();
        conn.execute(
            "INSERT INTO books(quick_hash, file_path, format, title, author_raw, status)
             VALUES ('k1', 'dup.epub', 'epub', '每周复盘（另一份）', NULL, 'active')",
            [],
        )
        .unwrap();
        let st = status(&conn).unwrap();
        assert_eq!(
            (st.total, st.eligible, st.indexed, st.pending),
            (7, 3, 0, 3)
        );
        seed(&conn);
        let st = status(&conn).unwrap();
        assert_eq!((st.eligible, st.indexed, st.pending), (3, 2, 1));
        // 待建列表里重复 key 只出现一次
        let p = pending(&conn, 10).unwrap();
        assert_eq!(
            p.iter().map(|b| b.book_key.as_str()).collect::<Vec<_>>(),
            ["k5"]
        );
    }

    #[test]
    fn fts5_trigram_is_available() {
        let conn = mem();
        let v: String = conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))
            .unwrap();
        assert!(v.as_str() >= "3.34", "sqlite {v} 太旧，不支持 trigram");
        seed(&conn);
        let k: String = conn
            .query_row(
                "SELECT book_key FROM book_fts WHERE book_fts MATCH '\"机器学习\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(k, "k2");
    }

    #[test]
    fn pending_excludes_pdf_cbz_and_indexed() {
        let conn = mem();
        let p = pending(&conn, 10).unwrap();
        assert_eq!(
            p.iter().map(|b| b.book_key.as_str()).collect::<Vec<_>>(),
            ["k1", "k2", "k5"]
        );
        seed(&conn);
        let p = pending(&conn, 10).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].book_key, "k5");
        let st = status(&conn).unwrap();
        assert_eq!(
            (st.total, st.eligible, st.indexed, st.pending),
            (6, 3, 2, 1)
        );
    }

    #[test]
    fn trashed_books_are_neither_pending_nor_searchable() {
        let conn = mem();
        seed(&conn);
        index_book(
            &conn,
            &BookText {
                book_key: "k6".into(),
                title: "回收站里的机器学习".into(),
                author: String::new(),
                text: "机器学习".into(),
            },
        )
        .unwrap();
        let r = search(&conn, "机器学习", None).unwrap();
        assert!(r.hits.iter().all(|h| h.book_key != "k6"));
        assert_eq!(r.total, 1);
        conn.execute(
            "UPDATE books SET status = 'trash' WHERE quick_hash = 'k5'",
            [],
        )
        .unwrap();
        assert!(pending(&conn, 10)
            .unwrap()
            .iter()
            .all(|b| b.book_key != "k5"));
    }

    #[test]
    fn fts_hits_chinese_and_english_with_snippet() {
        let conn = mem();
        seed(&conn);
        let r = search(&conn, "机器学习", None).unwrap();
        assert_eq!(r.mode, "fts");
        assert_eq!(r.total, 1);
        assert_eq!(r.hits[0].book_key, "k2");
        assert!(
            r.hits[0].snippet.contains("<mark>机器学习</mark>"),
            "{}",
            r.hits[0].snippet
        );
        assert_eq!(r.hits[0].source, "正文");
        let r = search(&conn, "learning", None).unwrap();
        assert_eq!(r.hits[0].book_key, "k2");
    }

    #[test]
    fn title_hit_reports_source_title() {
        let conn = mem();
        seed(&conn);
        let r = search(&conn, "机器学习入门", None).unwrap();
        assert_eq!(r.hits[0].source, "标题");
        assert!(r.hits[0].snippet.contains("<mark>"));
    }

    #[test]
    fn two_char_query_falls_back_to_like() {
        let conn = mem();
        seed(&conn);
        let r = search(&conn, "复盘", None).unwrap();
        assert_eq!(r.mode, "like");
        assert_eq!(r.total, 1);
        assert_eq!(r.hits[0].book_key, "k1");
        assert_eq!(r.hits[0].source, "标题");
        assert!(
            r.hits[0].snippet.contains("<mark>复盘</mark>"),
            "{}",
            r.hits[0].snippet
        );
        // 只在正文里出现的 2 字词：片段从正文截、带正文偏移
        let r = search(&conn, "第二", None).unwrap();
        assert_eq!(r.hits[0].source, "正文");
        assert!(
            r.hits[0].snippet.contains("<mark>第二</mark>"),
            "{}",
            r.hits[0].snippet
        );
        assert!(r.hits[0].offset > 0);
    }

    #[test]
    fn special_characters_do_not_error() {
        let conn = mem();
        seed(&conn);
        for q in ["\"机器", "机器*", "AND OR", "a'b", "%_", "\\"] {
            let r = search(&conn, q, None);
            assert!(r.is_ok(), "query {q:?} 不应报错: {:?}", r.err());
        }
        let r = search(&conn, "%_", None).unwrap();
        assert_eq!(r.total, 0, "%_ 必须按字面匹配");
        let r = search(&conn, "机器学习", Some(1)).unwrap();
        assert_eq!(r.hits.len(), 1);
        assert!(!r.has_more);
    }

    #[test]
    fn drop_book_removes_text_and_index() {
        let conn = mem();
        seed(&conn);
        drop_book(&conn, "k2").unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_fts WHERE book_key = 'k2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
        assert_eq!(search(&conn, "机器学习", None).unwrap().total, 0);
        assert_eq!(pending(&conn, 10).unwrap().len(), 2);
    }

    #[test]
    fn rebuild_clears_then_reindexes_identically() {
        let conn = mem();
        seed(&conn);
        let before = search(&conn, "复盘", None).unwrap().hits[0].snippet.clone();
        clear_all(&conn).unwrap();
        assert_eq!(status(&conn).unwrap().indexed, 0);
        seed(&conn);
        assert_eq!(search(&conn, "复盘", None).unwrap().hits[0].snippet, before);
    }

    #[test]
    fn html_to_text_strips_scripts_styles_and_tags() {
        let t = html_to_text("<p>你好 <b>世界</b></p><script>var x = 1;</script><style>p{color:red}</style><!-- c -->");
        assert_eq!(t, "你好 世界");
        assert_eq!(html_to_text("A &amp; B"), "A & B");
    }
}

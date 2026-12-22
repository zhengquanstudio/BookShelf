//! 重复书扫描：把"同一本书在库里出现多次"的情况分组列出来。
//!
//! S0-2：五档判定，只有「精确」允许一键清理：
//! 1. **精确**（`exact`）：完整内容哈希一致；
//! 2. **高置信**（`high`）：同名同作者且有元数据佐证，或同书多格式；
//! 3. **疑似**（`similar`）：只有 quick_hash，或标题相似；
//! 4. **版本**（`version`）：ISBN、出版方、日期或卷次存在差异；
//! 5. **不可判定**（`unknown`）：文件不可读，或证据不足。
//!
//! 口径：
//! - 已进回收站的书不参与，`archived` 参与（归档不等于删掉）；
//! - 先进"文件相同"分组，剩下的书再做"同名同作者"分组，避免一本书在两个组里各出现一次；
//! - 每组给一个建议保留项：体积最大的那本（同体积取更新更晚，再取路径更短）。
//!
//! 只读扫描：这里不改库，真正动手由 `batch::trash_ids` 按行 id 搬走。

use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// 组内一本书的展示信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DupBook {
    pub id: i64,
    pub key: String,
    pub title: String,
    pub author: String,
    pub format: String,
    pub size: i64,
    pub path: String,
    pub updated: String,
    pub percent: f64,
    pub read_state: String,
    /// 界面默认勾选保留的那本
    pub suggested: bool,
}

/// 一组重复书。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DupGroup {
    /// `exact` / `high` / `similar` / `version` / `unknown` 五档。
    pub kind: String,
    pub label: String,
    pub books: Vec<DupBook>,
    /// B-08：这一组是不是「字节级确认相同」。
    ///
    /// 只有 `exact = true` 才能走「全部按建议处理」这类一键清理；`false` 表示只是
    /// 「看起来像同一本」（quick_hash 相同但缺 full_hash，或者只是同名同作者），
    /// 必须人工逐本确认——否则会把内容其实不同的书删掉。
    #[serde(default)]
    pub exact: bool,
}

/// 书名 / 作者归一化：去空白、去标点、转小写，全角括号书名号一并去掉。
pub fn norm_text(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !c.is_ascii_punctuation()
                && !matches!(
                    c,
                    '《' | '》'
                        | '〈'
                        | '〉'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '·'
                        | '—'
                        | '－'
                        | '…'
                        | '、'
                        | '，'
                        | '。'
                        | '：'
                        | '；'
                        | '！'
                        | '？'
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// S0-2：标题相似度（字符二元组 Dice），只用于「疑似重复」提示。
fn title_sim(a: &str, b: &str) -> f64 {
    let (na, nb) = (norm_text(a), norm_text(b));
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let grams = |s: &str| -> HashMap<(char, char), usize> {
        let cs: Vec<char> = s.chars().collect();
        let mut m: HashMap<(char, char), usize> = HashMap::new();
        if cs.len() < 2 {
            m.insert((cs[0], cs[0]), 1);
            return m;
        }
        for w in cs.windows(2) {
            *m.entry((w[0], w[1])).or_insert(0) += 1;
        }
        m
    };
    let (ga, gb) = (grams(&na), grams(&nb));
    let inter: usize = ga.iter().map(|(k, v)| v.min(gb.get(k).unwrap_or(&0))).sum();
    let total: usize = ga.values().sum::<usize>() + gb.values().sum::<usize>();
    if total == 0 {
        return 0.0;
    }
    (2.0 * inter as f64 / total as f64).min(1.0)
}

/// 同书不同版本：ISBN / 出版方 / 出版日期 / 卷次任一不同。
fn same_version(a: &Raw, b: &Raw) -> bool {
    norm_text(&a.isbn) == norm_text(&b.isbn)
        && norm_text(&a.publisher) == norm_text(&b.publisher)
        && norm_text(&a.publish_date) == norm_text(&b.publish_date)
        && (a.volume - b.volume).abs() < 0.001
}

fn clone_raw(all: &[Raw], idxs: &[usize]) -> Vec<Raw> {
    idxs.iter()
        .map(|&i| Raw {
            id: all[i].id,
            key: all[i].key.clone(),
            full_hash: all[i].full_hash.clone(),
            title: all[i].title.clone(),
            author: all[i].author.clone(),
            format: all[i].format.clone(),
            size: all[i].size,
            path: all[i].path.clone(),
            updated: all[i].updated.clone(),
            percent: all[i].percent,
            read_state: all[i].read_state.clone(),
            isbn: all[i].isbn.clone(),
            publisher: all[i].publisher.clone(),
            publish_date: all[i].publish_date.clone(),
            volume: all[i].volume,
            description: all[i].description.clone(),
            page_count: all[i].page_count,
        })
        .collect()
}

struct Raw {
    id: i64,
    key: String,
    full_hash: String,
    title: String,
    author: String,
    format: String,
    size: i64,
    path: String,
    updated: String,
    percent: f64,
    read_state: String,
    /// S0-2：区分「同书多格式 / 不同版本」用的元数据
    isbn: String,
    publisher: String,
    publish_date: String,
    volume: f64,
    /// 0.1.84：六级评分所需的简介与页数
    description: String,
    page_count: i64,
}

fn load(conn: &Connection) -> Result<Vec<Raw>> {
    let mut stmt = conn.prepare(
        "SELECT b.id, b.quick_hash, COALESCE(b.full_hash, ''), COALESCE(b.title, ''),
                COALESCE(b.author_raw, ''), COALESCE(b.format, ''), COALESCE(b.file_size, 0),
                b.file_path, COALESCE(b.updated_at, b.added_at, ''),
                COALESCE(rs.percent, 0), COALESCE(b.read_state, 'unread'),
                COALESCE(b.isbn, ''), COALESCE(b.publisher, ''),
                COALESCE(b.publish_date, ''), COALESCE(b.volume, 0),
                COALESCE(b.description, ''), COALESCE(b.page_count, 0)
           FROM books b
           LEFT JOIN reading_state rs ON rs.book_id = b.id
          WHERE COALESCE(b.status, 'active') <> 'trash'
          ORDER BY b.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Raw {
            id: r.get(0)?,
            key: r.get(1)?,
            full_hash: r.get(2)?,
            title: r.get(3)?,
            author: r.get(4)?,
            format: r.get(5)?,
            size: r.get(6)?,
            path: r.get(7)?,
            updated: r.get(8)?,
            percent: r.get(9)?,
            read_state: r.get(10)?,
            isbn: r.get(11)?,
            publisher: r.get(12)?,
            publish_date: r.get(13)?,
            volume: r.get(14)?,
            description: r.get(15)?,
            page_count: r.get(16)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 0.1.84 六级评分：ISBN 40 / 出版社 25 / 出版日期 15 / 简介 10 / 作者 10 / 页数 5。
fn meta_score(b: &Raw) -> i32 {
    let mut s = 0;
    if !b.isbn.trim().is_empty() {
        s += 40;
    }
    if !b.publisher.trim().is_empty() {
        s += 25;
    }
    if !b.publish_date.trim().is_empty() {
        s += 15;
    }
    if !b.description.trim().is_empty() {
        s += 10;
    }
    if !b.author.trim().is_empty() {
        s += 10;
    }
    if b.page_count > 0 {
        s += 5;
    }
    s
}

fn is_epub_format(b: &Raw) -> bool {
    matches!(b.format.to_ascii_lowercase().as_str(), "epub" | "kepub")
}

/// 建议保留的序号：EPUB 优先 → 元数据评分高 → 体积大 → 更新晚 → 路径短。
///
/// 0.1.84 明确禁止「单纯按体积最大选优」：同一套书的 PDF 可能 62MB 但出版方
/// 被污染，EPUB 只有 2.7MB 却带完整 ISBN / 出版社。体积只作最后的次要依据。
fn pick_keep(list: &[Raw]) -> usize {
    fn better(a: &Raw, b: &Raw) -> bool {
        if is_epub_format(a) != is_epub_format(b) {
            return is_epub_format(a);
        }
        let (sa, sb) = (meta_score(a), meta_score(b));
        if sa != sb {
            return sa > sb;
        }
        if a.size != b.size {
            return a.size > b.size;
        }
        if a.updated != b.updated {
            return a.updated > b.updated;
        }
        a.path.len() < b.path.len()
    }
    let mut best = 0usize;
    for (i, b) in list.iter().enumerate() {
        if better(b, &list[best]) {
            best = i;
        }
    }
    best
}

fn to_group(kind: &str, label: String, list: Vec<Raw>, exact: bool) -> DupGroup {
    let keep = pick_keep(&list);
    let books = list
        .into_iter()
        .enumerate()
        .map(|(i, b)| DupBook {
            id: b.id,
            key: b.key,
            title: if b.title.is_empty() {
                b.path.rsplit(['\\', '/']).next().unwrap_or("").to_string()
            } else {
                b.title
            },
            author: b.author,
            format: b.format,
            size: b.size,
            path: b.path,
            updated: b.updated,
            percent: b.percent,
            read_state: b.read_state,
            suggested: i == keep,
        })
        .collect();
    DupGroup {
        kind: kind.to_string(),
        label,
        books,
        exact,
    }
}

/// 扫描全库重复书。返回按「本数多 → 标签」排序的组。
/// 3.4：包装 `scan_with_cancel`，无取消标志（向后兼容既有调用 / CLI）。
pub fn scan(conn: &Connection) -> Result<Vec<DupGroup>> {
    scan_with_cancel(conn, &std::sync::atomic::AtomicBool::new(false))
}

/// 3.4：可取消版扫描。判同算法与 `scan` 完全一致——只在最耗时的 full_md5
/// 循环里检查取消标志；取消时返回 Err("cancelled")，不产生半成品分组。
pub fn scan_with_cancel(
    conn: &Connection,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<DupGroup>> {
    use std::sync::atomic::Ordering;
    let mut all = load(conn)?;
    let mut groups: Vec<DupGroup> = Vec::new();
    let mut used: HashMap<i64, bool> = HashMap::new();

    // ① 文件相同：先按 quick_hash（大小 + 前 64KB）分桶。
    //
    // B-08：桶内缺 full_hash 时以前直接当"文件相同"，一扫入库的书 full_hash 普遍是
    // NULL，于是「前 64KB 一样、后面不同」的两本书会被建议保留体积大的那本 —— 一键
    // 清理就把内容其实不同的书删了。现在缺 full_hash 的**现算一次**，算不出来（文件
    // 读不到或超过单本上限）就整桶降级成「可能相同」，不允许一键处理。
    let mut by_quick: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, b) in all.iter().enumerate() {
        if !b.key.is_empty() {
            by_quick.entry(b.key.clone()).or_default().push(i);
        }
    }
    // (桶成员, 是否字节级确认, 是否有不可读成员)
    let mut hash_groups: Vec<(Vec<usize>, bool, bool)> = Vec::new();
    for bucket in by_quick.into_values().filter(|v| v.len() > 1) {
        // 3.4：每处理一个候选桶检查一次取消；此处是整段扫描最耗时（读整文件算 MD5）的地方。
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("cancelled");
        }
        let mut exact = true;
        let mut unreadable = false;
        for &i in &bucket {
            if !all[i].full_hash.is_empty() {
                continue;
            }
            if all[i].size > 0 && all[i].size as u64 > crate::limits::MAX_FILE_BYTES {
                exact = false;
                continue;
            }
            match crate::hash::full_md5(Path::new(&all[i].path)) {
                Ok(h) => all[i].full_hash = h,
                Err(_) => {
                    exact = false;
                    unreadable = true;
                }
            }
        }
        if exact {
            // 全都有 full_hash：按 full_hash 拆开，避免"前 64KB 相同、后面不同"误判
            let mut sub: HashMap<String, Vec<usize>> = HashMap::new();
            for i in bucket {
                sub.entry(all[i].full_hash.clone()).or_default().push(i);
            }
            hash_groups.extend(
                sub.into_values()
                    .filter(|v| v.len() > 1)
                    .map(|v| (v, true, false)),
            );
        } else {
            // 完整哈希缺失只能标疑似；文件不可读则明确标为不可判定。
            hash_groups.push((bucket, false, unreadable));
        }
    }
    hash_groups.sort_by_key(|(v, _, _)| std::cmp::Reverse(v.len()));
    for (idxs, exact, unreadable) in hash_groups {
        let list: Vec<Raw> = idxs
            .iter()
            .map(|&i| Raw {
                id: all[i].id,
                key: all[i].key.clone(),
                full_hash: all[i].full_hash.clone(),
                title: all[i].title.clone(),
                author: all[i].author.clone(),
                format: all[i].format.clone(),
                size: all[i].size,
                path: all[i].path.clone(),
                updated: all[i].updated.clone(),
                percent: all[i].percent,
                read_state: all[i].read_state.clone(),
                isbn: all[i].isbn.clone(),
                publisher: all[i].publisher.clone(),
                publish_date: all[i].publish_date.clone(),
                volume: all[i].volume,
                description: all[i].description.clone(),
                page_count: all[i].page_count,
            })
            .collect();
        for &i in &idxs {
            used.insert(all[i].id, true);
        }
        let title = list[0].title.clone();
        let label = if title.is_empty() {
            "同一文件的多份拷贝".to_string()
        } else {
            title
        };
        let kind = if exact {
            "exact"
        } else if unreadable {
            "unknown"
        } else {
            "similar"
        };
        groups.push(to_group(kind, label, list, exact));
    }

    // ② 同名同作者：再细分「同书多格式 / 不同版本 / 只是同名」
    let mut by_meta: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (i, b) in all.iter().enumerate() {
        if used.contains_key(&b.id) {
            continue;
        }
        let t = norm_text(&b.title);
        if t.is_empty() || b.author.trim().is_empty() {
            continue;
        }
        let a = norm_text(&b.author);
        by_meta.entry((t, a)).or_default().push(i);
    }
    let mut meta_groups: Vec<((String, String), Vec<usize>)> =
        by_meta.into_iter().filter(|(_, v)| v.len() > 1).collect();
    meta_groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    for ((_, _), idxs) in meta_groups {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("cancelled");
        }
        let list = clone_raw(&all, &idxs);
        let formats: std::collections::HashSet<String> =
            list.iter().map(|b| b.format.to_lowercase()).collect();
        // 版本差异优先；同书多格式或另有共同元数据佐证的同名书列为高置信。
        // 只有同名同作者、其余证据全空时不可判定，不能给清理入口。
        let corroborated = !list[0].isbn.trim().is_empty()
            || !list[0].publisher.trim().is_empty()
            || !list[0].publish_date.trim().is_empty()
            || list[0].volume.abs() > 0.001;
        let kind = if list.iter().any(|b| !same_version(&list[0], b)) {
            "version"
        } else if formats.len() > 1 || corroborated {
            "high"
        } else {
            "unknown"
        };
        for &i in &idxs {
            used.insert(all[i].id, true);
        }
        let label = format!("{} · {}", list[0].title, list[0].author);
        groups.push(to_group(kind, label, list, false));
    }

    // ③ 疑似：同一作者下标题相似度 ≥ 0.9（去掉完全相同的情况），只提示不清理。
    let mut by_author: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (i, b) in all.iter().enumerate() {
        if used.contains_key(&b.id) {
            continue;
        }
        let t = norm_text(&b.title);
        let a = norm_text(&b.author);
        if t.is_empty() || a.is_empty() {
            continue;
        }
        // 用「作者 + 标题前两字」分桶，避免大作者下 O(n²) 全量比较
        let prefix: String = t.chars().take(2).collect();
        by_author.entry((a, prefix)).or_default().push(i);
    }
    let mut sim_groups: Vec<Vec<usize>> = Vec::new();
    for bucket in by_author.into_values().filter(|v| v.len() > 1) {
        let mut taken = vec![false; bucket.len()];
        for i in 0..bucket.len() {
            if taken[i] {
                continue;
            }
            let mut g = vec![i];
            taken[i] = true;
            for j in (i + 1)..bucket.len() {
                if taken[j] {
                    continue;
                }
                let (ta, tb) = (&all[bucket[i]].title, &all[bucket[j]].title);
                if norm_text(ta) != norm_text(tb) && title_sim(ta, tb) >= 0.9 {
                    g.push(j);
                    taken[j] = true;
                }
            }
            if g.len() > 1 {
                sim_groups.push(g.into_iter().map(|k| bucket[k]).collect());
            }
        }
    }
    sim_groups.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for idxs in sim_groups {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!("cancelled");
        }
        let list = clone_raw(&all, &idxs);
        for &i in &idxs {
            used.insert(all[i].id, true);
        }
        let label = format!("{} · {}", list[0].title, list[0].author);
        groups.push(to_group("similar", label, list, false));
    }

    groups.sort_by(|a, b| {
        b.books
            .len()
            .cmp(&a.books.len())
            .then(a.kind.cmp(&b.kind))
            .then(a.label.cmp(&b.label))
    });
    Ok(groups)
}

/// 清理前的后端硬门禁：不信任前端传来的 exact 标志或扫描结果。
/// 所选行必须仍属于同一完整哈希组，并且组外至少保留一份。
pub fn ensure_exact_cleanup(conn: &Connection, ids: &[i64]) -> Result<()> {
    use anyhow::{anyhow, bail};

    if ids.is_empty() {
        bail!("没有选择要清理的重复书");
    }
    let unique: std::collections::HashSet<i64> = ids.iter().copied().collect();
    if unique.len() != ids.len() {
        bail!("选择里有重复行，请重新扫描");
    }

    struct CleanupRow {
        path: String,
        quick: String,
        full: String,
        size: i64,
        mtime: f64,
    }

    let mut group_key: Option<String> = None;
    for id in &unique {
        let (quick,): (String,) = conn
            .query_row(
                "SELECT quick_hash FROM books
                  WHERE id = ?1 AND COALESCE(status, 'active') <> 'trash'",
                [id],
                |r| Ok((r.get::<_, String>(0)?,)),
            )
            .map_err(|_| anyhow!("所选书籍不存在或已在回收站，请重新扫描"))?;
        if let Some(expected) = &group_key {
            if expected != &quick {
                bail!("所选书籍不属于同一精确组，已拒绝清理");
            }
        } else {
            group_key = Some(quick);
        }
    }
    let quick = group_key.ok_or_else(|| anyhow!("没有可校验的指纹"))?;
    let mut stmt = conn.prepare(
        "SELECT file_path, quick_hash, COALESCE(full_hash, ''),
                COALESCE(file_size, 0), COALESCE(file_mtime, 0)
           FROM books
          WHERE quick_hash = ?1 AND COALESCE(status, 'active') <> 'trash'",
    )?;
    let rows: Vec<CleanupRow> = stmt
        .query_map([&quick], |r| {
            Ok(CleanupRow {
                path: r.get(0)?,
                quick: r.get(1)?,
                full: r.get(2)?,
                size: r.get(3)?,
                mtime: r.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if rows.len() < 2 {
        bail!("已经不是重复组，请重新扫描");
    }
    if unique.len() >= rows.len() {
        bail!("必须至少保留一份文件，不能把整组都清理掉");
    }

    let mut full_hashes = std::collections::HashSet::new();
    for row in rows {
        let path = Path::new(&row.path);
        let meta = std::fs::metadata(path)
            .map_err(|e| anyhow!("文件不可读（{}）：{e}", path.display()))?;
        if meta.len() as i64 != row.size {
            bail!("文件大小在扫描后发生变化（{}），请重新扫描", path.display());
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        if row.mtime > 0.0 && (mtime - row.mtime).abs() > 0.01 {
            bail!("文件在扫描后发生变化（{}），请重新扫描", path.display());
        }
        let current_quick = crate::hash::quick_hash(path)
            .map_err(|e| anyhow!("quick hash 校验失败（{}）：{e:#}", path.display()))?;
        if current_quick != row.quick {
            bail!("文件内容在扫描后发生变化（{}），请重新扫描", path.display());
        }
        let current_full = crate::hash::full_md5(path)
            .map_err(|e| anyhow!("完整哈希校验失败（{}）：{e:#}", path.display()))?;
        if !row.full.is_empty() && current_full != row.full {
            bail!("完整哈希在扫描后发生变化（{}），请重新扫描", path.display());
        }
        full_hashes.insert(current_full);
    }
    if full_hashes.len() != 1 {
        bail!("完整内容哈希不一致，只能人工确认，禁止一键清理");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{init_schema, upsert_books, BookInput};

    fn add(
        conn: &mut Connection,
        path: &str,
        key: &str,
        full: &str,
        title: &str,
        author: &str,
        size: i64,
    ) -> i64 {
        let input = BookInput {
            file_path: path.to_string(),
            quick_hash: key.to_string(),
            full_hash: Some(full.to_string()),
            file_size: size,
            file_mtime: Some(0.0),
            format: "epub".to_string(),
            title: Some(title.to_string()),
            subtitle: None,
            author_raw: Some(author.to_string()),
            translator: None,
            isbn: None,
            publisher: None,
            publish_date: None,
            language: None,
            description: None,
            cover_path: None,
            page_count: None,
            meta_source: Some("embedded".to_string()),
            confidence: 0.9,
        };
        upsert_books(conn, std::slice::from_ref(&input)).unwrap();
        conn.query_row(
            "SELECT id FROM books WHERE file_path = ?1",
            rusqlite::params![path],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    }

    /// 只给 quick_hash、不给 full_hash —— 正是扫描入库的真实状态。
    fn add_no_full(conn: &mut Connection, path: &Path, key: &str, size: i64) -> i64 {
        let input = BookInput {
            file_path: path.to_string_lossy().to_string(),
            quick_hash: key.to_string(),
            full_hash: None,
            file_size: size,
            file_mtime: Some(0.0),
            format: "epub".to_string(),
            title: Some("同名书".to_string()),
            subtitle: None,
            author_raw: Some("同一作者".to_string()),
            translator: None,
            isbn: None,
            publisher: None,
            publish_date: None,
            language: None,
            description: None,
            cover_path: None,
            page_count: None,
            meta_source: Some("embedded".to_string()),
            confidence: 0.9,
        };
        upsert_books(conn, std::slice::from_ref(&input)).unwrap();
        conn.query_row(
            "SELECT id FROM books WHERE file_path = ?1",
            rusqlite::params![input.file_path],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    }

    #[test]
    fn norm_text_strips_punct_and_case() {
        assert_eq!(norm_text("《三体》"), "三体");
        assert_eq!(norm_text("Deep   Work"), "deepwork");
        assert_eq!(norm_text("活着（余华）"), "活着余华");
        assert_eq!(norm_text("AT&T"), "att");
    }

    #[test]
    fn groups_same_file_and_same_meta_separately() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        // 同一份文件两处放着（指纹同一个 key）
        let a = add(&mut conn, r"D:\b\1.epub", "k1", "F1", "三体", "刘慈欣", 500);
        let b = add(
            &mut conn,
            r"D:\b\1 - 副本.epub",
            "k1",
            "F1",
            "三体",
            "刘慈欣",
            500,
        );
        // 不同文件但同名同作者
        let c = add(
            &mut conn,
            r"D:\b\tt.epub",
            "k3",
            "F2",
            "三体",
            "刘慈欣",
            900,
        );
        let d = add(
            &mut conn,
            r"D:\b\tt.mobi",
            "k4",
            "F3",
            "《三体》",
            "刘慈欣",
            300,
        );
        // 无关书
        add(&mut conn, r"D:\b\x.epub", "k5", "F4", "活着", "余华", 200);

        let groups = scan(&conn).unwrap();
        assert_eq!(groups.len(), 2, "一组文件指纹相同 + 一组同名同作者");
        let file = groups.iter().find(|g| g.kind == "exact").expect("缺文件组");
        let fids: Vec<i64> = file.books.iter().map(|x| x.id).collect();
        assert!(fids.contains(&a) && fids.contains(&b));

        let g = groups
            .iter()
            .find(|g| g.kind == "unknown")
            .expect("缺不可判定组");
        let ids: Vec<i64> = g.books.iter().map(|x| x.id).collect();
        assert!(ids.contains(&c) && ids.contains(&d));
        assert!(
            !ids.contains(&a) && !ids.contains(&b),
            "文件组里的书不再进同名组"
        );
        // 建议保留体积大的那本
        let keep = g.books.iter().find(|x| x.suggested).unwrap();
        assert_eq!(keep.id, c);
        assert_eq!(keep.size, 900);
    }

    #[test]
    fn prefers_epub_metadata_over_large_polluted_pdf() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let mk =
            |path: &str, fmt: &str, size: i64, isbn: Option<&str>, publisher: &str| BookInput {
                file_path: path.to_string(),
                quick_hash: format!("k-{fmt}"),
                full_hash: Some(format!("f-{fmt}")),
                file_size: size,
                file_mtime: Some(0.0),
                format: fmt.to_string(),
                title: Some("三体".to_string()),
                subtitle: None,
                author_raw: Some("刘慈欣".to_string()),
                translator: None,
                isbn: isbn.map(str::to_string),
                publisher: Some(publisher.to_string()),
                publish_date: isbn.map(|_| "2008-01-01".to_string()),
                language: Some("zh".to_string()),
                description: isbn.map(|_| "简介".to_string()),
                cover_path: None,
                page_count: Some(300),
                meta_source: Some("embedded".to_string()),
                confidence: 0.9,
            };
        upsert_books(
            &mut conn,
            &[
                mk(
                    r"D:\b\三体.pdf",
                    "pdf",
                    62 * 1024 * 1024,
                    None,
                    "大库资源分享专用群0927",
                ),
                mk(
                    r"D:\b\三体.epub",
                    "epub",
                    3 * 1024 * 1024,
                    Some("9787536692930"),
                    "重庆出版社",
                ),
            ],
        )
        .unwrap();
        let groups = scan(&conn).unwrap();
        let g = groups
            .iter()
            .find(|g| g.books.iter().any(|b| b.path.ends_with("三体.pdf")))
            .expect("应归入同书名同作者组");
        let keep = g
            .books
            .iter()
            .find(|b| b.suggested)
            .expect("应有一本建议保留");
        assert_eq!(keep.format, "epub", "EPUB 元数据完整，不能按 62MB PDF 选优");
    }

    #[test]
    fn same_file_group_flags_one_keep() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        add(&mut conn, r"D:\b\1.epub", "K9", "F9", "三体", "刘慈欣", 700);
        add(
            &mut conn,
            r"D:\b\copy\1.epub",
            "K9",
            "F9",
            "三体",
            "刘慈欣",
            700,
        );
        let groups = scan(&conn).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind, "exact");
        assert_eq!(groups[0].books.len(), 2);
        assert_eq!(groups[0].books.iter().filter(|b| b.suggested).count(), 1);
        assert!(groups[0].exact, "两边都有 full_hash，应判定为字节级相同");
    }

    // ---- B-08：缺 full_hash 时不能再按 quick_hash 直接判同 ----

    /// 造两个「体积相同、前 64KB 相同、尾不同」的文件：quick_hash 会一样，
    /// 但内容其实不同。这就是旧实现会误删书的场景。
    fn two_same_head_files(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("bs-dups-{tag}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (a, b) = (dir.join("a.epub"), dir.join("b.epub"));
        let head = vec![b'A'; 70 * 1024];
        std::fs::write(&a, [&head[..], b"TAIL-A"].concat()).unwrap();
        std::fs::write(&b, [&head[..], b"TAIL-B"].concat()).unwrap();
        (a, b)
    }

    #[test]
    fn missing_full_hash_is_computed_so_different_files_are_not_grouped() {
        let (a, b) = two_same_head_files("diff");
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        // 同 quick_hash，但没有 full_hash（扫描入库就是这个状态）
        add_no_full(&mut conn, &a, "KSAME", 70 * 1024 + 6);
        add_no_full(&mut conn, &b, "KSAME", 70 * 1024 + 6);
        let groups = scan(&conn).unwrap();
        assert!(
            !groups.iter().any(|g| g.kind == "exact"),
            "前 64KB 相同但整体不同，不该出现在「文件相同」组里：{groups:?}"
        );
        let _ = std::fs::remove_dir_all(a.parent().unwrap());
    }

    #[test]
    fn missing_full_hash_still_groups_true_copies_and_marks_exact() {
        let (a, b) = two_same_head_files("same");
        std::fs::copy(&a, &b).unwrap();
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        add_no_full(&mut conn, &a, "KSAME", 70 * 1024 + 6);
        add_no_full(&mut conn, &b, "KSAME", 70 * 1024 + 6);
        let groups = scan(&conn).unwrap();
        assert_eq!(groups.len(), 1);
        assert!(groups[0].exact, "现算 full_hash 一致，应升级为字节级相同");
        let _ = std::fs::remove_dir_all(a.parent().unwrap());
    }

    /// S0-2：同一本书的不同格式 → `format`；同格式但版本字段不同 → `version`。
    #[test]
    fn classifies_multi_format_and_versions() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let mut add_meta =
            |path: &str, key: &str, full: &str, title: &str, fmt: &str, isbn: &str| {
                let input = BookInput {
                    file_path: path.to_string(),
                    quick_hash: key.to_string(),
                    full_hash: Some(full.to_string()),
                    file_size: 1000,
                    file_mtime: Some(0.0),
                    format: fmt.to_string(),
                    title: Some(title.to_string()),
                    subtitle: None,
                    author_raw: Some("刘慈欣".to_string()),
                    translator: None,
                    isbn: Some(isbn.to_string()),
                    publisher: Some("重庆出版社".to_string()),
                    publish_date: Some("2008".to_string()),
                    language: None,
                    description: None,
                    cover_path: None,
                    page_count: None,
                    meta_source: Some("embedded".to_string()),
                    confidence: 0.9,
                };
                upsert_books(&mut conn, std::slice::from_ref(&input)).unwrap();
            };
        // 同书多格式
        add_meta(r"D:\b\a.epub", "KA", "FA", "三体", "epub", "9787536692930");
        add_meta(r"D:\b\a.pdf", "KB", "FB", "三体", "pdf", "9787536692930");
        // 同格式不同版本（ISBN 不同）
        add_meta(
            r"D:\b\v1.epub",
            "KC",
            "FC",
            "三体2",
            "epub",
            "9787536692947",
        );
        add_meta(
            r"D:\b\v2.epub",
            "KD",
            "FD",
            "三体2",
            "epub",
            "9787536692948",
        );

        let groups = scan(&conn).unwrap();
        assert!(
            groups
                .iter()
                .any(|g| g.kind == "high" && g.books.len() == 2),
            "EPUB + PDF 应归为同书多格式：{groups:?}"
        );
        assert!(
            groups
                .iter()
                .any(|g| g.kind == "version" && g.books.len() == 2),
            "同格式但 ISBN 不同应归为不同版本：{groups:?}"
        );
        assert!(
            groups.iter().all(|g| !g.exact),
            "多格式和版本组都不能标记为可一键清理"
        );
    }

    #[test]
    fn unreadable_members_degrade_to_inexact() {
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        // 文件不在盘上（外置盘没插、被手动挪走）→ 算不出指纹，只能标「可能相同」
        add_no_full(&mut conn, Path::new(r"D:\gone\1.epub"), "KMISS", 500);
        add_no_full(&mut conn, Path::new(r"D:\gone\2.epub"), "KMISS", 500);
        let groups = scan(&conn).unwrap();
        assert_eq!(groups.len(), 1);
        assert!(!groups[0].exact, "算不出指纹的组不能给「一键按建议处理」");
        assert_eq!(groups[0].kind, "unknown");
    }

    #[test]
    fn cleanup_gate_rechecks_exact_group_and_requires_a_keep() {
        let (a, b) = two_same_head_files("gate");
        std::fs::copy(&a, &b).unwrap();
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let key = crate::hash::quick_hash(&a).unwrap();
        let ida = add_no_full(&mut conn, &a, &key, 70 * 1024 + 6);
        let idb = add_no_full(&mut conn, &b, &key, 70 * 1024 + 6);
        ensure_exact_cleanup(&conn, &[idb]).unwrap();
        assert!(
            ensure_exact_cleanup(&conn, &[ida, idb]).is_err(),
            "整组全删必须被后端拒绝"
        );
        std::fs::write(&a, b"changed after scan").unwrap();
        assert!(
            ensure_exact_cleanup(&conn, &[idb]).is_err(),
            "扫描后修改文件必须使旧选择失效"
        );
        let _ = std::fs::remove_dir_all(a.parent().unwrap());
    }

    #[test]
    fn cleanup_gate_rejects_non_exact_hashes_even_when_ui_bypassed() {
        let (a, b) = two_same_head_files("gate-diff");
        let mut conn = Connection::open_in_memory().unwrap();
        init_schema(&conn).unwrap();
        let key = crate::hash::quick_hash(&a).unwrap();
        add_no_full(&mut conn, &a, &key, 70 * 1024 + 6);
        let idb = add_no_full(&mut conn, &b, &key, 70 * 1024 + 6);
        let err = ensure_exact_cleanup(&conn, &[idb]).unwrap_err();
        assert!(err.to_string().contains("完整内容哈希"), "{err:#}");
        let _ = std::fs::remove_dir_all(a.parent().unwrap());
    }
}

//! 重复书扫描：把"同一本书在库里出现多次"的情况分组列出来。
//!
//! 两档判定，分开呈现：
//! 1. **文件相同**（`full_hash` 一致）：字节级同一份文件，通常是复制粘贴或重复导入；
//! 2. **同名同作者**（书名 + 作者归一化后一致）：不同版本 / 不同格式，未必该删，但要让人看见。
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
    /// `file` = 文件相同；`meta` = 同名同作者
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
}

fn load(conn: &Connection) -> Result<Vec<Raw>> {
    let mut stmt = conn.prepare(
        "SELECT b.id, b.quick_hash, COALESCE(b.full_hash, ''), COALESCE(b.title, ''),
                COALESCE(b.author_raw, ''), COALESCE(b.format, ''), COALESCE(b.file_size, 0),
                b.file_path, COALESCE(b.updated_at, b.added_at, ''),
                COALESCE(rs.percent, 0), COALESCE(b.read_state, 'unread')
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
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// 建议保留的序号：体积大 → 更新晚 → 路径短。
fn pick_keep(list: &[Raw]) -> usize {
    let mut best = 0usize;
    for (i, b) in list.iter().enumerate() {
        let cur = &list[best];
        let better = b.size > cur.size
            || (b.size == cur.size && b.updated > cur.updated)
            || (b.size == cur.size && b.updated == cur.updated && b.path.len() < cur.path.len());
        if better {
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
pub fn scan(conn: &Connection) -> Result<Vec<DupGroup>> {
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
    // (桶成员, 是否字节级确认)
    let mut hash_groups: Vec<(Vec<usize>, bool)> = Vec::new();
    for bucket in by_quick.into_values().filter(|v| v.len() > 1) {
        let mut exact = true;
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
                Err(_) => exact = false,
            }
        }
        if exact {
            // 全都有 full_hash：按 full_hash 拆开，避免"前 64KB 相同、后面不同"误判
            let mut sub: HashMap<String, Vec<usize>> = HashMap::new();
            for i in bucket {
                sub.entry(all[i].full_hash.clone()).or_default().push(i);
            }
            hash_groups.extend(sub.into_values().filter(|v| v.len() > 1).map(|v| (v, true)));
        } else {
            // 有算不出指纹的成员：这桶只能算「可能相同」，交给人工判断
            hash_groups.push((bucket, false));
        }
    }
    hash_groups.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
    for (idxs, exact) in hash_groups {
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
        groups.push(to_group("file", label, list, exact));
    }

    // ② 同名同作者：标题和作者都非空，归一化后相同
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
            })
            .collect();
        let label = format!("{} · {}", list[0].title, list[0].author);
        // 同名同作者只是「看起来是同书的不同版本/格式」，不是字节级同一份，
        // 永远不给一键处理（exact = false）
        groups.push(to_group("meta", label, list, false));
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
        let file = groups.iter().find(|g| g.kind == "file").expect("缺文件组");
        let fids: Vec<i64> = file.books.iter().map(|x| x.id).collect();
        assert!(fids.contains(&a) && fids.contains(&b));

        let g = groups.iter().find(|g| g.kind == "meta").expect("缺同名组");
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
        assert_eq!(groups[0].kind, "file");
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
            !groups.iter().any(|g| g.kind == "file"),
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
    }
}

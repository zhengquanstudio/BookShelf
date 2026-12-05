//! R7 B5：CBZ（图片漫画）页模型。
//!
//! CBZ 就是改了后缀的 ZIP，里面按顺序放一页一张图。书格只做三件事：
//! 1. 把条目按**自然顺序**排好（`p2.jpg` 在 `p10.jpg` 前面）；
//! 2. 按需读某一页的字节，交给 `/res` 协议喂给前端；
//! 3. 第一页顺手当封面。
//!
//! 不在导入时解包，避免几百页漫画在磁盘上留一份重复副本。

use anyhow::{Context, Result};
use std::cmp::Ordering;
use std::path::Path;

/// 一册漫画最多认这么多页，防止有人拿几百 GB 的压缩包把界面拖死。
pub const MAX_PAGES: usize = 4000;

/// 认哪些后缀算一页。avif 只在协议层透传，image crate 这边不解码。
pub fn is_image_name(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" | "bmp" | "jxl"
    )
}

/// 自然排序：连续数字按数值比，其余逐字符比（忽略大小写）。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        let (ca, cb) = (ab[i], bb[j]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let si = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let na = a[si..i].trim_start_matches('0');
            let nb = b[sj..j].trim_start_matches('0');
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let (la, lb) = (ca.to_ascii_lowercase(), cb.to_ascii_lowercase());
            if la != lb {
                return la.cmp(&lb);
            }
            i += 1;
            j += 1;
        }
    }
    (ab.len() - i).cmp(&(bb.len() - j))
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::fs::File>> {
    let f =
        std::fs::File::open(path).with_context(|| format!("打开 CBZ 失败: {}", path.display()))?;
    let zip =
        zip::ZipArchive::new(f).with_context(|| format!("CBZ 不是合法 ZIP: {}", path.display()))?;
    // R8 A4：条目数上限，挡目录炸弹
    crate::limits::check_entry_count(zip.len())?;
    Ok(zip)
}

/// 页列表（自然顺序的 ZIP 条目名）。
pub fn list_pages(path: &Path) -> Result<Vec<String>> {
    let mut zip = open_zip(path)?;
    let mut names = Vec::new();
    for i in 0..zip.len() {
        let entry = match zip.by_index_raw(i) {
            Ok(e) => e,
            Err(_) => continue,
        };
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if name.starts_with("__MACOSX/") || name.rsplit('/').next().unwrap_or("").starts_with('.') {
            continue;
        }
        if is_image_name(&name) {
            names.push(name);
        }
    }
    names.sort_by(|a, b| natural_cmp(a, b));
    names.truncate(MAX_PAGES);
    Ok(names)
}

/// 读一页的原始字节。
pub fn read_page(path: &Path, name: &str) -> Result<Vec<u8>> {
    let mut zip = open_zip(path)?;
    let mut entry = zip
        .by_name(name)
        .with_context(|| format!("CBZ 里没有这一页: {name}"))?;
    let declared = entry.size();
    let buf = crate::limits::read_entry(&mut entry, name, declared)?;
    Ok(buf)
}

/// 第一页当封面。
pub fn first_page(path: &Path) -> Result<Option<Vec<u8>>> {
    let pages = list_pages(path)?;
    let Some(first) = pages.first() else {
        return Ok(None);
    };
    Ok(Some(read_page(path, first)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("bookshelf-cbz-{name}-{}.cbz", std::process::id()))
    }

    #[test]
    fn natural_order_puts_2_before_10() {
        let mut names = vec!["p10.jpg", "p2.jpg", "p1.jpg", "p20.jpg"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["p1.jpg", "p2.jpg", "p10.jpg", "p20.jpg"]);
        assert_eq!(natural_cmp("a/第1页.png", "a/第10页.png"), Ordering::Less);
        assert_eq!(natural_cmp("001.jpg", "1.jpg"), Ordering::Equal);
    }

    #[test]
    fn lists_and_reads_pages_skipping_junk() {
        let p = tmp("read");
        {
            let f = std::fs::File::create(&p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opt: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, body) in [
                ("ch1/02.jpg", &b"two"[..]),
                ("ch1/1.jpg", b"one"),
                ("ch1/10.jpg", b"ten"),
                ("ch1/readme.txt", b"not an image"),
                ("__MACOSX/ch1/._1.jpg", b"junk"),
            ] {
                z.start_file(name, opt).unwrap();
                z.write_all(body).unwrap();
            }
            z.finish().unwrap();
        }
        let pages = list_pages(&p).unwrap();
        assert_eq!(pages, ["ch1/1.jpg", "ch1/02.jpg", "ch1/10.jpg"]);
        assert_eq!(read_page(&p, "ch1/10.jpg").unwrap(), b"ten");
        assert_eq!(first_page(&p).unwrap().unwrap(), b"one");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn empty_zip_has_no_pages() {
        let p = tmp("empty");
        {
            let f = std::fs::File::create(&p).unwrap();
            let z = zip::ZipWriter::new(f);
            z.finish().unwrap();
        }
        assert!(list_pages(&p).unwrap().is_empty());
        assert!(first_page(&p).unwrap().is_none());
        let _ = std::fs::remove_file(&p);
    }
}

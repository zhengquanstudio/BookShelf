//! EPUB 目录解析：EPUB3 NAV（XHTML 导航文档）与 EPUB2 NCX。
//!
//! 只做一件事：把目录树读成「标题 + 目标 + 层级」的扁平列表（按阅读顺序）。
//! 不做 CFI、不读正文、不猜分页。
//!
//! 两条兼容经验（来自 40 本真实样本）：
//! 1. 很多 EPUB3 的 nav 文档里同时有 `toc` / `landmarks` / `page-list` 多个 `<nav>`，
//!    必须只取 `epub:type="toc"` 那一个，否则目录里会混进"封面""版权"这类地标项。
//! 2. NCX 的 `<navPoint>` 是嵌套闭合的，父节点的 `</navPoint>` 在子节点之后才出现，
//!    所以不能简单地在 `End(navPoint)` 时输出，否则父子顺序会倒过来。

use anyhow::{anyhow, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::io::{Read, Seek};

/// 目录项。`href` 是相对**目录文档自身**的原始路径，可能带 `#fragment`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    pub title: String,
    pub href: String,
    pub level: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TocKind {
    /// EPUB3 导航文档（.xhtml / .html）
    Nav,
    /// EPUB2 NCX
    Ncx,
}

/// 从 ZIP 里读目录文档并解析。`toc_path` 是包内绝对路径。
pub fn read_toc<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    toc_path: &str,
    kind: TocKind,
) -> Result<Vec<TocEntry>> {
    let mut file = zip
        .by_name(toc_path)
        .map_err(|e| anyhow!("打开目录文件失败 {toc_path}: {e}"))?;
    // R8 A4：目录文档也带上限（NCX 见过被塞进几 MB 的）
    let declared = file.size();
    let bytes = crate::limits::read_entry(&mut file, toc_path, declared)?;
    drop(file);
    let xml = String::from_utf8_lossy(&bytes).to_string();
    match kind {
        TocKind::Nav => parse_nav(&xml),
        TocKind::Ncx => parse_ncx(&xml),
    }
}

/// 解析 EPUB3 nav 文档。优先取 `epub:type="toc"` 的 nav；没有就退回第一个 nav。
pub fn parse_nav(xml: &str) -> Result<Vec<TocEntry>> {
    let strict = collect_nav(xml, true)?;
    if strict.is_empty() {
        collect_nav(xml, false)
    } else {
        Ok(strict)
    }
}

fn collect_nav(xml: &str, toc_only: bool) -> Result<Vec<TocEntry>> {
    let mut reader = Reader::from_str(xml);
    // 不能 trim：第二章 <span>转角</span> 的尾随空格被吃掉会粘成「第二章转角」
    reader.config_mut().trim_text(false);

    let mut out: Vec<TocEntry> = Vec::new();
    let mut nav_seen = 0usize;
    let mut active = false;
    let mut ol_depth: i32 = 0;
    let mut base_depth: i32 = 0;
    let mut in_link: i32 = 0;
    let mut cur_href = String::new();
    let mut cur_text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                let local = local.as_ref();
                if local == b"nav" {
                    nav_seen += 1;
                    let mut is_toc = false;
                    for attr in e.attributes().flatten() {
                        let raw_key = attr.key.as_ref();
                        let v = String::from_utf8_lossy(&attr.value).to_string();
                        let name = attr.key.local_name();
                        let name = name.as_ref();
                        // epub:type 带命名空间前缀，local_name 只剩 type，需要看冒号
                        if name == b"type" && raw_key.contains(&b':') {
                            if v.split_whitespace().any(|t| t == "toc") {
                                is_toc = true;
                            }
                        }
                        if name == b"role" && v.contains("doc-toc") {
                            is_toc = true;
                        }
                    }
                    active = if toc_only { is_toc } else { nav_seen == 1 };
                    if active {
                        base_depth = ol_depth;
                    }
                } else if active {
                    match local {
                        b"ol" => ol_depth += 1,
                        b"a" => {
                            in_link += 1;
                            if in_link == 1 {
                                cur_text.clear();
                                cur_href.clear();
                                for attr in e.attributes().flatten() {
                                    if attr.key.local_name().as_ref() == b"href" {
                                        cur_href =
                                            String::from_utf8_lossy(&attr.value).to_string();
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if active && in_link > 0 {
                    if let Ok(s) = t.unescape() {
                        cur_text.push_str(&s);
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if active && in_link > 0 {
                    cur_text.push_str(&String::from_utf8_lossy(&t));
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name();
                let local = local.as_ref();
                if local == b"nav" {
                    active = false;
                } else if active {
                    match local {
                        b"a" => {
                            in_link -= 1;
                            if in_link <= 0 {
                                in_link = 0;
                                push_entry(&mut out, &cur_text, &cur_href, ol_depth - base_depth);
                                cur_text.clear();
                                cur_href.clear();
                            }
                        }
                        b"ol" => {
                            ol_depth -= 1;
                            if ol_depth < 0 {
                                ol_depth = 0;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow!("目录文档解析失败: {e}")),
            _ => {}
        }
    }
    Ok(out)
}

fn push_entry(out: &mut Vec<TocEntry>, title: &str, href: &str, raw_level: i32) {
    let title = collapse_ws(title);
    if title.is_empty() && href.is_empty() {
        return;
    }
    let level = raw_level.clamp(1, 6) as u8;
    out.push(TocEntry {
        title,
        href: href.to_string(),
        level,
    });
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 解析 NCX。按文档顺序输出，父节点先于子节点。
struct NcxFrame {
    title: String,
    href: String,
    level: u8,
    in_label: bool,
    emitted: bool,
}

fn flush_frame(frame: &mut NcxFrame, out: &mut Vec<TocEntry>) {
    if frame.emitted {
        return;
    }
    let title = collapse_ws(&frame.title);
    if title.is_empty() && frame.href.is_empty() {
        return;
    }
    out.push(TocEntry {
        title,
        href: frame.href.clone(),
        level: frame.level,
    });
    frame.emitted = true;
}

pub fn parse_ncx(xml: &str) -> Result<Vec<TocEntry>> {
    let mut reader = Reader::from_str(xml);
    // 不能 trim：第二章 <span>转角</span> 的尾随空格被吃掉会粘成「第二章转角」
    reader.config_mut().trim_text(false);

    let mut out: Vec<TocEntry> = Vec::new();
    let mut stack: Vec<NcxFrame> = Vec::new();
    let mut in_nav_map = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name();
                let local = local.as_ref();
                match local {
                    b"navMap" => in_nav_map = true,
                    b"navPoint" if in_nav_map => {
                        // 父节点在打开子节点时就先落盘，保证文档顺序
                        if let Some(top) = stack.last_mut() {
                            flush_frame(top, &mut out);
                        }
                        let level = (stack.len() + 1).min(6) as u8;
                        stack.push(NcxFrame {
                            title: String::new(),
                            href: String::new(),
                            level,
                            in_label: false,
                            emitted: false,
                        });
                    }
                    b"navLabel" if in_nav_map => {
                        if let Some(top) = stack.last_mut() {
                            top.in_label = true;
                        }
                    }
                    b"content" if in_nav_map => {
                        if let Some(top) = stack.last_mut() {
                            if top.href.is_empty() {
                                for attr in e.attributes().flatten() {
                                    if attr.key.local_name().as_ref() == b"src" {
                                        top.href =
                                            String::from_utf8_lossy(&attr.value).to_string();
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if in_nav_map && e.local_name().as_ref() == b"content" {
                    if let Some(top) = stack.last_mut() {
                        if top.href.is_empty() {
                            for attr in e.attributes().flatten() {
                                if attr.key.local_name().as_ref() == b"src" {
                                    top.href = String::from_utf8_lossy(&attr.value).to_string();
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if in_nav_map {
                    if let Some(top) = stack.last_mut() {
                        if top.in_label {
                            if let Ok(s) = t.unescape() {
                                top.title.push_str(&s);
                            }
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name();
                let local = local.as_ref();
                match local {
                    b"navMap" => in_nav_map = false,
                    b"navLabel" => {
                        if let Some(top) = stack.last_mut() {
                            top.in_label = false;
                        }
                    }
                    b"navPoint" if in_nav_map => {
                        if let Some(mut top) = stack.pop() {
                            flush_frame(&mut top, &mut out);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow!("NCX 解析失败: {e}")),
            _ => {}
        }
    }

    // 收尾：XML 残缺但仍有未闭合节点时也不丢内容
    while let Some(mut top) = stack.pop() {
        flush_frame(&mut top, &mut out);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_epub3_nav_with_levels() {
        let nav = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
<nav epub:type="landmarks"><h2>地标</h2><ol><li><a href="cover.xhtml">封面</a></li></ol></nav>
<nav epub:type="toc" id="toc"><h1>目录</h1>
  <ol>
    <li><a href="Text/ch1.xhtml">第一章 起点</a></li>
    <li><a href="Text/ch2.xhtml">第二章 <span>转角</span></a>
      <ol>
        <li><a href="Text/ch2.xhtml#s1">2.1 小节</a></li>
      </ol>
    </li>
  </ol>
</nav>
</body></html>"#;
        let entries = parse_nav(nav).unwrap();
        assert_eq!(entries.len(), 3, "landmarks 不应混入: {entries:?}");
        assert_eq!(entries[0].title, "第一章 起点");
        assert_eq!(entries[0].level, 1);
        assert_eq!(entries[0].href, "Text/ch1.xhtml");
        assert_eq!(entries[1].title, "第二章 转角");
        assert_eq!(entries[1].level, 1);
        assert_eq!(entries[2].title, "2.1 小节");
        assert_eq!(entries[2].level, 2);
        assert_eq!(entries[2].href, "Text/ch2.xhtml#s1");
    }

    #[test]
    fn falls_back_to_first_nav_without_toc_type() {
        let nav = r#"<html><body><nav>
<ol><li><a href="a.xhtml">序</a></li><li><a href="b.xhtml">正文</a></li></ol>
</nav></body></html>"#;
        let entries = parse_nav(nav).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "序");
    }

    #[test]
    fn parses_ncx_in_document_order() {
        let ncx = r#"<?xml version="1.0"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/">
 <navMap>
  <navPoint id="p1"><navLabel><text>第一章</text></navLabel><content src="ch1.xhtml"/>
    <navPoint id="p2"><navLabel><text>1.1 小节</text></navLabel><content src="ch1.xhtml#s1"/></navPoint>
  </navPoint>
  <navPoint id="p3"><navLabel><text>第二章</text></navLabel><content src="ch2.xhtml"/></navPoint>
 </navMap>
</ncx>"#;
        let entries = parse_ncx(ncx).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].title, "第一章");
        assert_eq!(entries[0].level, 1);
        assert_eq!(entries[0].href, "ch1.xhtml");
        assert_eq!(entries[1].title, "1.1 小节");
        assert_eq!(entries[1].level, 2);
        assert_eq!(entries[2].title, "第二章");
        assert_eq!(entries[2].level, 1);
    }

    #[test]
    fn skips_nav_without_href() {
        let nav = r#"<nav epub:type="toc"><ol><li><span>空标题</span></li>
<li><a href="x.xhtml">有链接</a></li></ol></nav>"#;
        let entries = parse_nav(nav).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "有链接");
    }
}

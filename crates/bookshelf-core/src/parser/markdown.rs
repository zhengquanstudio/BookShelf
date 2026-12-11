//! Markdown 一等格式：comrak GFM → 与 EPUB 共用的章节 HTML。

use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata};
use crate::parser::{EbookParser, FileFormat, ParsedContent};
use crate::textdoc::{self, RenderedChapter, RenderedDoc};
use anyhow::{Context, Result};
use comrak::nodes::{AstNode, NodeValue};
use comrak::{format_html, parse_document, Arena, ComrakOptions};
use std::path::Path;

#[derive(Debug, Clone, Copy, Default)]
pub struct MarkdownParser;

fn options() -> ComrakOptions {
    let mut options = ComrakOptions::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.tasklist = true;
    options.extension.autolink = true;
    options.extension.footnotes = true;
    options.extension.header_ids = Some("md-".into());
    options.render.unsafe_ = false;
    options.render.github_pre_lang = true;
    options
}

#[derive(Debug)]
struct RenderedMarkdown {
    doc: RenderedDoc,
    toc: Vec<Chapter>,
}

impl MarkdownParser {
    /// 桌面端内部阅读出口；不是新的 Tauri command。
    pub fn render(&self, path: &Path, res_prefix: &str) -> Result<RenderedDoc> {
        Ok(self.render_with_toc(path, res_prefix)?.doc)
    }

    fn render_with_toc(&self, path: &Path, res_prefix: &str) -> Result<RenderedMarkdown> {
        let (text, encoding, truncated, lossy) = textdoc::read_text(path)?;
        let (title_hint, author_hint, body) = frontmatter(&text);
        let mut doc = RenderedDoc {
            title_hint,
            author_hint,
            encoding: encoding.into(),
            chars: text.chars().count(),
            truncated,
            ..Default::default()
        };
        if truncated {
            doc.warnings.push(format!(
                "文件超过 {}MB，只加载了开头部分（已对齐到整行）",
                textdoc::MAX_BYTES / 1024 / 1024
            ));
        }
        if lossy {
            doc.warnings
                .push("文本存在无法解码的字节，已替换为占位字符".into());
        }

        let mut toc = Vec::new();
        let mut html_chars = 0usize;
        for (chapter_title, markdown) in split_chapters(&body) {
            if doc.chapters.len() >= 2000 {
                doc.warnings.push("章节过多，后面的暂不加载".into());
                break;
            }
            let index = doc.chapters.len();
            let (html, headings) = render_html(&markdown, res_prefix)?;
            if html_chars + html.len() > 12_000_000 {
                doc.warnings.push("正文过长，已加载到上限为止".into());
                break;
            }
            html_chars += html.len();
            let href = format!("md:{index}");
            let title = chapter_title
                .or_else(|| {
                    headings
                        .iter()
                        .find(|(level, _)| *level == 1)
                        .map(|(_, title)| title.clone())
                })
                .unwrap_or_default();
            for (level, heading) in headings {
                if level <= 3 && !heading.is_empty() {
                    toc.push(Chapter {
                        id: format!("md-{index}-{}", toc.len()),
                        title: Some(heading),
                        href: href.clone(),
                        fragment: None,
                        level,
                    });
                }
            }
            doc.chapters.push(RenderedChapter { href, title, html });
        }
        if doc.chapters.is_empty() {
            doc.chapters.push(RenderedChapter {
                href: "md:0".into(),
                title: path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "正文".into()),
                html: "<p>（空文件）</p>".into(),
            });
        } else if doc.chapters.len() == 1 && doc.chapters[0].title.trim().is_empty() {
            doc.chapters[0].title = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "正文".into());
        }
        Ok(RenderedMarkdown { doc, toc })
    }
}

/// comrak AST 同时负责 HTML 和标题层级，避免用正则猜 GFM 结构。
fn render_html(markdown: &str, res_prefix: &str) -> Result<(String, Vec<(u8, String)>)> {
    let arena = Arena::new();
    let options = options();
    let root = parse_document(&arena, markdown, &options);
    let mut headings = Vec::new();
    for node in root.descendants() {
        let level = {
            let data = node.data.borrow();
            match data.value {
                NodeValue::Heading(ref heading) => Some(heading.level),
                _ => None,
            }
        };
        if let Some(level) = level {
            let title = inline_text(node);
            if !title.is_empty() {
                headings.push((level, title));
            }
        }
    }
    let mut bytes = Vec::with_capacity(markdown.len() * 2);
    format_html(root, &options, &mut bytes).context("渲染 Markdown HTML 失败")?;
    let html = String::from_utf8(bytes).context("Markdown HTML 不是 UTF-8")?;
    let html = textdoc::rewrite_imgs(&textdoc::sanitize(&html), res_prefix);
    Ok((html, headings))
}

fn inline_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut out = String::new();
    for child in node.descendants() {
        let data = child.data.borrow();
        match &data.value {
            NodeValue::Text(text) => out.push_str(text),
            NodeValue::Code(code) => out.push_str(&code.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl EbookParser for MarkdownParser {
    fn name(&self) -> &'static str {
        "markdown-comrak"
    }

    fn supports(&self, ext: &str) -> bool {
        matches!(ext, "md" | "markdown")
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        vec![FileFormat::Markdown]
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        let rendered = self.render_with_toc(path, "")?;
        let doc = rendered.doc;
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名".into());
        let mut manifest = BookManifest {
            format: BookFormat::Markdown,
            path: path.display().to_string(),
            metadata: Metadata {
                title: doc.title_hint.clone().or(Some(stem)),
                author_raw: doc.author_hint.clone(),
                meta_source: Some("embedded".into()),
                confidence: 60.0,
                ..Default::default()
            },
            chapters: doc
                .chapters
                .iter()
                .enumerate()
                .map(|(index, chapter)| Chapter {
                    id: format!("markdown-chapter-{index}"),
                    title: Some(chapter.title.clone()),
                    href: chapter.href.clone(),
                    fragment: None,
                    level: 1,
                })
                .collect(),
            toc: rendered.toc,
            locator_scheme: LocatorScheme::Offset,
            warnings: doc.warnings,
            ..Default::default()
        };
        manifest
            .extra
            .insert("content_type".into(), "markdown-html".into());
        manifest.extra.insert("encoding".into(), doc.encoding);
        Ok(ParsedContent::from_manifest(manifest))
    }
}

/// H1 切章，fenced code block 里的 `#` 不算标题；H2/H3 留在本章形成层级。
fn split_chapters(text: &str) -> Vec<(Option<String>, String)> {
    let mut heads: Vec<(usize, String)> = Vec::new();
    let mut offset = 0usize;
    let mut fence: Option<char> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next();
        let is_fence = matches!(marker, Some('`' | '~'))
            && trimmed.starts_with(&marker.unwrap().to_string().repeat(3));
        if is_fence {
            if fence == marker {
                fence = None;
            } else if fence.is_none() {
                fence = marker;
            }
        } else if fence.is_none() && trimmed.starts_with("# ") {
            heads.push((offset, trimmed[2..].trim().to_string()));
        }
        offset += line.len();
    }
    if heads.is_empty() {
        return vec![(None, text.to_string())];
    }
    let mut out = Vec::new();
    if heads[0].0 > 0 && !text[..heads[0].0].trim().is_empty() {
        out.push((None, text[..heads[0].0].to_string()));
    }
    for (index, (start, title)) in heads.iter().enumerate() {
        let end = heads.get(index + 1).map(|h| h.0).unwrap_or(text.len());
        out.push((Some(title.clone()), text[*start..end].to_string()));
    }
    out
}

fn frontmatter(text: &str) -> (Option<String>, Option<String>, String) {
    let text = text.trim_start_matches('\u{feff}');
    if !(text.starts_with("---\n") || text.starts_with("---\r\n")) {
        return (None, None, text.to_string());
    }
    let rest = &text[text.find('\n').map(|i| i + 1).unwrap_or(text.len())..];
    let Some(end) = rest.find("\n---").filter(|i| *i <= 8 * 1024) else {
        return (None, None, text.to_string());
    };
    let mut title = None;
    let mut author = None;
    for line in rest[..end].lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches(['"', '\'']);
        if value.is_empty() {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "title" | "book" | "name" => title = Some(value.to_string()),
            "author" | "authors" | "by" => author = Some(value.to_string()),
            _ => {}
        }
    }
    let body = rest[end..]
        .trim_start_matches("\n---")
        .trim_start_matches(['\r', '\n'])
        .to_string();
    (title, author, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"---
title: 示例书
author: 作者
---
# 第一章

正文 **加粗** 与 ~~删除线~~。

## 第一节

- [x] 已完成任务
- [ ] 待办任务

| 名称 | 数量 |
| --- | ---: |
| 苹果 | 2 |

![封面](images/cover.png)

### 小节

https://example.com

# 第二章

第二章正文。

```text
# 代码里的井号不是章
```
"#;

    #[test]
    fn comrak_gfm_toc_and_images_are_preserved() {
        let parser = MarkdownParser;
        let dir = std::env::temp_dir().join(format!(
            "bookshelf_markdown_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("images")).unwrap();
        let path = dir.join("sample.md");
        std::fs::write(&path, SAMPLE).unwrap();
        std::fs::write(dir.join("images/cover.png"), b"PNG").unwrap();

        let parsed = parser.parse_content(&path).unwrap();
        assert_eq!(parsed.spine.len(), 2);
        assert_eq!(parsed.spine[0].title.as_deref(), Some("第一章"));
        assert_eq!(parsed.spine[1].title.as_deref(), Some("第二章"));
        assert!(parsed
            .toc
            .iter()
            .any(|c| c.level == 2 && c.title.as_deref() == Some("第一节")));
        assert!(parsed
            .toc
            .iter()
            .any(|c| c.level == 3 && c.title.as_deref() == Some("小节")));

        let doc = parser
            .render(&path, "http://bookshelf.localhost/res/test/")
            .unwrap();
        assert_eq!(doc.title_hint.as_deref(), Some("示例书"));
        assert_eq!(doc.author_hint.as_deref(), Some("作者"));
        assert_eq!(doc.chapters.len(), 2);
        let html = &doc.chapters[0].html;
        assert!(html.contains("<table>"));
        assert!(html.contains("<del>删除线</del>"));
        assert!(html.contains("type=\"checkbox\" checked=\"\""), "{html}");
        assert!(html.contains("<h2>"));
        assert!(html.contains("<h3>"));
        assert!(html.contains("id=\"md-"));
        assert!(html.contains("src=\"http://bookshelf.localhost/res/test/images/cover.png\""));
        assert!(html.contains("<a href=\"https://example.com\">"));
        assert!(!doc.chapters[1].html.contains("<h1>代码里的井号"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn raw_html_is_not_injected() {
        let (html, _) = render_html("# 安全\n\n<script>alert(1)</script>\n", "").unwrap();
        assert!(!html.contains("<script"));
        assert!(!html.contains("alert(1)"));
    }
}

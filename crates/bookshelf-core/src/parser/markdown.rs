//! Markdown 一等格式：comrak GFM → 与 EPUB 共用的章节 HTML。

use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata};
use crate::parser::{BookMetadata, EbookParser, FileFormat, ParsedContent};
use crate::textdoc::{self, RenderedChapter, RenderedDoc};
use anyhow::{Context, Result};
use comrak::nodes::{AstNode, NodeValue};
use comrak::{format_html, parse_document, Arena, ComrakOptions};
use std::fs;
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
        // Front Matter 没给书名时，正文第一个 H1 就是书名；再没有才由调用方退回文件名。
        if doc.title_hint.is_none() {
            doc.title_hint = doc
                .chapters
                .iter()
                .map(|chapter| chapter.title.trim())
                .find(|title| !title.is_empty())
                .map(|title| title.to_string());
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

    fn parse_metadata(&self, path: &Path) -> Result<BookMetadata> {
        let content = fs::read_to_string(path).unwrap_or_default();
        let mut title = String::new();
        let mut author = String::new();

        // 1. 尝试 YAML Front Matter
        if let Some(frontmatter) = content.strip_prefix("---") {
            if let Some(end) = frontmatter.find("---") {
                let yaml_str = &frontmatter[..end];
                if let Ok(val) = serde_yaml::from_str::<serde_yaml::Value>(yaml_str) {
                    title = val
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    author = val
                        .get("author")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                }
            }
        }

        // 2. 回退：提取第一个 H1 作为标题
        if title.is_empty() {
            for line in content.lines() {
                if let Some(heading) = line.strip_prefix("# ") {
                    title = heading.trim().to_string();
                    break;
                }
            }
        }

        // 3. 最终回退：文件名
        if title.is_empty() {
            title = path.file_stem().unwrap().to_string_lossy().to_string();
        }
        if author.is_empty() {
            author = "未知作者".to_string();
        }

        Ok(BookMetadata {
            title: Some(title),
            author_raw: Some(author),
            meta_source: Some("embedded".into()),
            confidence: 60.0,
            ..Default::default()
        })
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

/// Front Matter 用 YAML 解析；只认书名与作者，坏掉的 YAML 不影响正文。
fn frontmatter(text: &str) -> (Option<String>, Option<String>, String) {
    let text = text.trim_start_matches('\u{feff}');
    let Some((yaml, body)) = split_frontmatter(text) else {
        return (None, None, text.to_string());
    };
    let (title, author) = parse_frontmatter_yaml(yaml);
    (title, author, body)
}

/// 返回 `---` 包裹的 YAML 块与去掉该块后的正文；没有或没闭合时返回 None。
fn split_frontmatter(text: &str) -> Option<(&str, String)> {
    if !(text.starts_with("---\n") || text.starts_with("---\r\n")) {
        return None;
    }
    let rest = &text[text.find('\n')? + 1..];
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" || trimmed == "..." {
            let body = rest[offset + line.len()..]
                .trim_start_matches(['\r', '\n'])
                .to_string();
            return Some((&rest[..offset], body));
        }
        offset += line.len();
        if offset > 8 * 1024 {
            break;
        }
    }
    None
}

fn parse_frontmatter_yaml(yaml: &str) -> (Option<String>, Option<String>) {
    let Ok(serde_yaml::Value::Mapping(map)) = serde_yaml::from_str(yaml) else {
        return (None, None);
    };
    let mut title = None;
    let mut author = None;
    for (key, value) in &map {
        let Some(key) = key.as_str().map(|k| k.trim().to_ascii_lowercase()) else {
            continue;
        };
        let text = yaml_text(value);
        let Some(text) = text else { continue };
        match key.as_str() {
            "title" | "book" | "name" if title.is_none() => title = Some(text),
            "author" | "authors" | "by" if author.is_none() => author = Some(text),
            _ => {}
        }
    }
    (title, author)
}

/// YAML 标量直接取值，序列（多位作者）用顿号连接。
fn yaml_text(value: &serde_yaml::Value) -> Option<String> {
    match value {
        serde_yaml::Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        serde_yaml::Value::Number(number) => Some(number.to_string()),
        serde_yaml::Value::Sequence(items) => {
            let names: Vec<String> = items.iter().filter_map(yaml_text).collect();
            (!names.is_empty()).then(|| names.join("、"))
        }
        _ => None,
    }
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

        // Windows Defender may briefly lock newly-written image files; retry removal.
        let mut removed = false;
        for _ in 0..10 {
            if std::fs::remove_dir_all(&dir).is_ok() {
                removed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(removed, "failed to remove temp dir {dir:?}");
    }

    #[test]
    fn raw_html_is_not_injected() {
        let (html, _) = render_html("# 安全\n\n<script>alert(1)</script>\n", "").unwrap();
        assert!(!html.contains("<script"));
        assert!(!html.contains("alert(1)"));
    }

    #[test]
    fn yaml_frontmatter_reads_title_and_author_list() {
        let (title, author, body) = frontmatter(
            "---\ntitle: \"山门纪\"\nauthor:\n  - 阿寅\n  - 李四\ntags: [小说]\n---\n# 第一章\n正文\n",
        );
        assert_eq!(title.as_deref(), Some("山门纪"));
        assert_eq!(author.as_deref(), Some("阿寅、李四"));
        assert!(body.starts_with("# 第一章"));

        // 坏掉的 YAML 不阻塞正文，交给后面的回退链
        let (title, author, body) = frontmatter("---\ntitle: [未闭合\n---\n# 回退\n");
        assert!(title.is_none() && author.is_none());
        assert!(body.starts_with("# 回退"));
    }

    #[test]
    fn title_falls_back_to_first_heading_then_file_name() {
        let dir = std::env::temp_dir().join(format!(
            "bookshelf_markdown_title_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let with_heading = dir.join("heading.md");
        std::fs::write(&with_heading, "# 正文里的书名\n\n段落\n").unwrap();
        let parsed = MarkdownParser.parse_content(&with_heading).unwrap();
        assert_eq!(parsed.metadata().title.as_deref(), Some("正文里的书名"));
        assert!(parsed.metadata().author_raw.is_none());

        let no_heading = dir.join("只有文件名.md");
        std::fs::write(&no_heading, "没有标题的正文\n").unwrap();
        let parsed = MarkdownParser.parse_content(&no_heading).unwrap();
        assert_eq!(parsed.metadata().title.as_deref(), Some("只有文件名"));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parse_metadata_uses_yaml_heading_and_filename_fallbacks() {
        let dir = std::env::temp_dir().join(format!(
            "bookshelf_markdown_metadata_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let yaml = dir.join("yaml.md");
        std::fs::write(&yaml, "---\ntitle: 山门纪\nauthor: 阿寅\n---\n正文\n").unwrap();
        let metadata = MarkdownParser.parse_metadata(&yaml).unwrap();
        assert_eq!(metadata.title.as_deref(), Some("山门纪"));
        assert_eq!(metadata.author_raw.as_deref(), Some("阿寅"));

        let heading = dir.join("heading.md");
        std::fs::write(&heading, "# 正文里的书名\n\n段落\n").unwrap();
        let metadata = MarkdownParser.parse_metadata(&heading).unwrap();
        assert_eq!(metadata.title.as_deref(), Some("正文里的书名"));
        assert_eq!(metadata.author_raw.as_deref(), Some("未知作者"));

        let filename = dir.join("只有文件名.md");
        std::fs::write(&filename, "没有标题的正文\n").unwrap();
        let metadata = MarkdownParser.parse_metadata(&filename).unwrap();
        assert_eq!(metadata.title.as_deref(), Some("只有文件名"));
        assert_eq!(metadata.author_raw.as_deref(), Some("未知作者"));

        std::fs::remove_dir_all(dir).unwrap();
    }
}

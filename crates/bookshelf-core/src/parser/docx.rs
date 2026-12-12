//! DOCX 一等格式：docboss 文档模型 → 语义 HTML5。

use crate::docx::{DocxChapter, DocxDoc};
use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata, ResourceEntry};
use crate::parser::{EbookParser, FileFormat, ParsedContent};
use anyhow::{Context, Result};
use docboss_model::{Block, Document};
use docboss_output::{HtmlOptions, ImageMode, Part};
use html5ever::tendril::TendrilSink;
use html5ever::{parse_document, serialize};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default)]
pub struct DocxParser;

#[derive(Debug)]
struct RenderedDocx {
    doc: DocxDoc,
    toc: Vec<Chapter>,
    resources: Vec<ResourceEntry>,
}

/// 已在临时探针对真实 DOCX 验证：范围输出会正确延续列表状态并按章收脚注。
fn chapter_ranges(document: &Document) -> Vec<(Range<usize>, String)> {
    let blocks: Vec<&Block> = document.blocks().collect();
    let mut starts = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let Block::Paragraph(paragraph) = block else {
            continue;
        };
        if document
            .styles
            .heading_level(paragraph, &document.numbering)
            == Some(0)
        {
            starts.push((index, paragraph.text()));
        }
    }
    if starts.is_empty() {
        return vec![(
            0..blocks.len(),
            document
                .metadata
                .title
                .clone()
                .unwrap_or_else(|| "正文".into()),
        )];
    }
    let mut ranges = Vec::new();
    if starts[0].0 > 0 {
        ranges.push((0..starts[0].0, "前言".into()));
    }
    for (position, (start, title)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map(|item| item.0)
            .unwrap_or(blocks.len());
        ranges.push((*start..end, title.clone()));
    }
    ranges
}

/// 直接从 ZIP 里读 `docProps/core.xml`；docboss 没解析出来时用它兜底书名 / 作者。
fn core_properties(bytes: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
        return (None, None);
    };
    let Ok(mut entry) = zip.by_name("docProps/core.xml") else {
        return (None, None);
    };
    let mut xml = String::new();
    if std::io::Read::read_to_string(&mut entry, &mut xml).is_err() {
        return (None, None);
    }
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);
    let mut reading: Option<bool> = None;
    let mut title = String::new();
    let mut creator = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => match xml_local_name(start.name().as_ref()).as_str() {
                "title" => reading = Some(true),
                "creator" => reading = Some(false),
                _ => {}
            },
            Ok(Event::Text(text)) => {
                if let Some(is_title) = reading {
                    let value = text.unescape().map(|c| c.to_string()).unwrap_or_default();
                    if is_title {
                        title.push_str(&value);
                    } else {
                        creator.push_str(&value);
                    }
                }
            }
            Ok(Event::End(_)) => reading = None,
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    let title = title.trim();
    let creator = creator.trim();
    (
        (!title.is_empty()).then(|| title.to_string()),
        (!creator.is_empty()).then(|| creator.to_string()),
    )
}

fn xml_local_name(name: &[u8]) -> String {
    String::from_utf8_lossy(name)
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// html5ever 按 HTML5 规则修复残缺表格，并序列化回干净的 HTML。
fn clean_html(input: &str) -> String {
    let dom = parse_document(RcDom::default(), Default::default())
        .from_utf8()
        .read_from(&mut input.as_bytes())
        .unwrap();

    fn traverse(handle: &Handle) {
        match handle.data {
            NodeData::Element { ref name, .. } => {
                let tag = name.local.as_ref();
                if tag == "table" {
                    // html5ever 在构建 DOM 时已强制确保 table 内部有 tbody / tr 结构。
                } else if tag == "tr" {
                    // html5ever 在构建 DOM 时已强制确保 tr 内部有 td / th。
                }
            }
            NodeData::Document => {}
            _ => {}
        }
        for child in handle.children.borrow().iter() {
            traverse(child);
        }
    }

    traverse(&dom.document);
    let mut out = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    serialize(&mut out, &document, Default::default()).unwrap();
    String::from_utf8(out).unwrap()
}

type ExtractedImages = (Vec<ResourceEntry>, Option<PathBuf>, usize, Vec<String>);

fn extract_images(document: &Document, cache_dir: Option<&Path>) -> Result<ExtractedImages> {
    let mut resources = Vec::new();
    let mut cover = None;
    let mut warnings = Vec::new();
    let mut count = 0usize;
    if let Some(dir) = cache_dir {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("建不出 DOCX 图片缓存 {}", dir.display()))?;
    }
    for media in &document.media {
        if !media.content_type.starts_with("image/") {
            continue;
        }
        count += 1;
        let name = docboss_output::media_file_name(&media.name).to_string();
        resources.push(ResourceEntry {
            id: format!("docx-image-{count}"),
            href: name.clone(),
            media_type: media.content_type.clone(),
            size: Some(media.data.len() as u64),
        });
        if let Some(dir) = cache_dir {
            let out = dir.join(&name);
            if let Err(error) = std::fs::write(&out, &media.data) {
                warnings.push(format!("图片 {name} 写不进缓存: {error}"));
            } else if cover.is_none() {
                cover = Some(out);
            }
        }
    }
    Ok((resources, cover, count, warnings))
}

impl DocxParser {
    /// 桌面端现有 DOCX 出口，保留导入和 `book_body` 的返回形状。
    pub fn render(&self, path: &Path, res_prefix: &str, cache_dir: &Path) -> Result<DocxDoc> {
        Ok(self.render_with(path, res_prefix, Some(cache_dir))?.doc)
    }

    fn render_with(
        &self,
        path: &Path,
        res_prefix: &str,
        cache_dir: Option<&Path>,
    ) -> Result<RenderedDocx> {
        let bytes =
            std::fs::read(path).with_context(|| format!("打开 DOCX 失败: {}", path.display()))?;
        let (core_title, core_author) = core_properties(&bytes);
        let document = docboss_docx::read(&bytes).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let (resources, cover, images, mut warnings) = extract_images(&document, cache_dir)?;
        warnings.extend(
            document
                .diagnostics
                .iter()
                .map(|d| format!("{}: {}", d.location, d.message)),
        );
        warnings.push("Word 的分页、页眉页脚、浮动文本框不保留，正文按屏幕重排".into());
        let ranges = chapter_ranges(&document);
        let parts: Vec<Part> = ranges
            .iter()
            .map(|(range, _)| Part {
                blocks: range.clone(),
                ..Default::default()
            })
            .collect();
        let html_parts = docboss_output::to_html_parts(
            &document,
            &HtmlOptions {
                standalone: false,
                images: if cache_dir.is_some() {
                    ImageMode::Reference {
                        prefix: res_prefix.into(),
                    }
                } else {
                    ImageMode::Omit
                },
                notes: true,
                ..Default::default()
            },
            &parts,
        );
        let blocks: Vec<&Block> = document.blocks().collect();
        let mut chapters = Vec::new();
        let mut toc = Vec::new();
        for ((range, title), html) in ranges.into_iter().zip(html_parts) {
            if html.trim().is_empty() {
                continue;
            }
            let href = format!("docx-{}", chapters.len() + 1);
            for block in &blocks[range.clone()] {
                let Block::Paragraph(paragraph) = block else {
                    continue;
                };
                let Some(level) = document
                    .styles
                    .heading_level(paragraph, &document.numbering)
                else {
                    continue;
                };
                if level <= 2 {
                    toc.push(Chapter {
                        id: format!("docx-heading-{}", toc.len()),
                        title: Some(paragraph.text()),
                        href: href.clone(),
                        fragment: None,
                        level: level + 1,
                    });
                }
            }
            chapters.push(DocxChapter {
                href,
                title,
                html: crate::textdoc::sanitize(&clean_html(&html)),
            });
        }
        if chapters.is_empty() {
            anyhow::bail!("这个 DOCX 里没有可读的正文");
        }
        let doc = DocxDoc {
            title: core_title
                .or_else(|| document.metadata.title.clone())
                .unwrap_or_default(),
            author: core_author
                .or_else(|| document.metadata.creator.clone())
                .unwrap_or_default(),
            chapters,
            cover,
            images,
            warnings,
        };
        Ok(RenderedDocx {
            doc,
            toc,
            resources,
        })
    }
}

impl EbookParser for DocxParser {
    fn name(&self) -> &'static str {
        "docx-docboss"
    }

    fn supports(&self, ext: &str) -> bool {
        ext == "docx"
    }

    fn supported_formats(&self) -> Vec<FileFormat> {
        vec![FileFormat::Docx]
    }

    fn parse_content(&self, path: &Path) -> Result<ParsedContent> {
        let rendered = self.render_with(path, "", None)?;
        let doc = rendered.doc;
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string());
        let mut manifest = BookManifest {
            format: BookFormat::Docx,
            path: path.display().to_string(),
            metadata: Metadata {
                title: if doc.title.is_empty() {
                    stem
                } else {
                    Some(doc.title.clone())
                },
                author_raw: (!doc.author.is_empty()).then(|| doc.author.clone()),
                meta_source: Some("embedded".into()),
                confidence: 90.0,
                ..Default::default()
            },
            chapters: doc
                .chapters
                .iter()
                .enumerate()
                .map(|(index, chapter)| Chapter {
                    id: format!("docx-chapter-{index}"),
                    title: Some(chapter.title.clone()),
                    href: chapter.href.clone(),
                    fragment: None,
                    level: 1,
                })
                .collect(),
            toc: rendered.toc,
            resources: rendered.resources,
            locator_scheme: LocatorScheme::Offset,
            warnings: doc.warnings,
            ..Default::default()
        };
        manifest
            .extra
            .insert("content_type".into(), "docx-html".into());
        Ok(ParsedContent::from_manifest(manifest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docboss_testkit::Docx;

    fn sample_docx() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bookshelf_docboss_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.docx");
        let body = r#"
<w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:r><w:t>第一章</w:t></w:r></w:p>
<w:p><w:r><w:t>正文</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p>
<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>有序项</w:t></w:r></w:p>
<w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>无序子项</w:t></w:r></w:p>
<w:p><w:r><w:drawing><wp:inline><wp:docPr id="1" descr="封面"/><a:graphic><a:graphicData><a:blip r:embed="rIdImg"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>单元格</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:pPr><w:outlineLvl w:val="1"/></w:pPr><w:r><w:t>第一节</w:t></w:r></w:p>
<w:p><w:pPr><w:outlineLvl w:val="2"/></w:pPr><w:r><w:t>小节</w:t></w:r></w:p>
<w:p><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:r><w:t>第二章</w:t></w:r></w:p>
<w:p><w:r><w:t>第二章正文</w:t></w:r></w:p>"#;
        let bytes = Docx::new(body)
            .raw("docProps/core.xml", r#"<cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:title>测试书</dc:title><dc:creator>作者</dc:creator></cp:coreProperties>"#.as_bytes())
            .numbering(r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl><w:lvl w:ilvl="1"><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#)
            .footnotes(r#"<w:footnote w:id="1"><w:p><w:r><w:footnoteRef/></w:r><w:r><w:t>脚注正文</w:t></w:r></w:p></w:footnote>"#)
            .image("rIdImg", "media/image1.png", b"\x89PNG\r\n\x1a\nfixture")
            .build();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn docboss_preserves_structure_toc_images_and_notes() {
        let path = sample_docx();
        let cache = path.parent().unwrap().join("cache");
        let doc = DocxParser
            .render(&path, "http://bookshelf.localhost/res/test/", &cache)
            .unwrap();
        assert_eq!(doc.title, "测试书");
        assert_eq!(doc.author, "作者");
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.images, 1);
        assert!(cache.join("image1.png").exists());
        let html = &doc.chapters[0].html;
        assert!(html.contains("<h1>第一章</h1>"), "{html}");
        assert!(html.contains("<table>"));
        assert!(html.contains("<ol>") && html.contains("<ul>"));
        assert!(html.contains("有序项") && html.contains("无序子项"));
        assert!(html.contains("class=\"footnotes\"") && html.contains("脚注正文"));
        assert!(html.contains("src=\"http://bookshelf.localhost/res/test/image1.png\""));

        let manifest = DocxParser.parse_content(&path).unwrap();
        assert_eq!(manifest.spine.len(), 2);
        assert!(manifest
            .toc
            .iter()
            .any(|c| c.level == 2 && c.title.as_deref() == Some("第一节")));
        assert!(manifest
            .toc
            .iter()
            .any(|c| c.level == 3 && c.title.as_deref() == Some("小节")));
        assert_eq!(manifest.resources.entries()[0].href, "image1.png");
        assert_eq!(manifest.manifest().locator_scheme, LocatorScheme::Offset);
        // Windows Defender may briefly lock extracted image files; retry removal.
        let parent = path.parent().unwrap();
        let mut removed = false;
        for _ in 0..10 {
            if std::fs::remove_dir_all(parent).is_ok() {
                removed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(removed, "failed to remove temp dir {parent:?}");
    }

    #[test]
    fn clean_html_closes_missing_cells_and_rows() {
        let cleaned = clean_html("<table><tr><td>甲<td>乙<tr><td>丙</table>");
        assert!(
            cleaned.contains(
                "<table><tbody><tr><td>甲</td><td>乙</td></tr><tr><td>丙</td></tr></tbody></table>"
            ),
            "{cleaned}"
        );
        let ok = clean_html("<table><tr><td>甲</td></tr></table>");
        assert!(
            ok.contains("<table><tbody><tr><td>甲</td></tr></tbody></table>"),
            "{ok}"
        );
    }

    #[test]
    fn core_properties_reads_title_and_creator() {
        let bytes = Docx::new(r#"<w:p><w:r><w:t>正文</w:t></w:r></w:p>"#)
            .raw(
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:cp="x" xmlns:dc="y"><dc:title>直接读元数据</dc:title><dc:creator>作者乙</dc:creator></cp:coreProperties>"#
                    .as_bytes(),
            )
            .build();
        let (title, author) = core_properties(&bytes);
        assert_eq!(title.as_deref(), Some("直接读元数据"));
        assert_eq!(author.as_deref(), Some("作者乙"));
    }
}

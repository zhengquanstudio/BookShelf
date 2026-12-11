//! DOCX 一等格式：docboss 文档模型 → 语义 HTML5。

use crate::docx::{DocxChapter, DocxDoc};
use crate::model::{BookFormat, BookManifest, Chapter, LocatorScheme, Metadata, ResourceEntry};
use crate::parser::{EbookParser, FileFormat, ParsedContent};
use anyhow::{Context, Result};
use docboss_model::{Block, Document};
use docboss_output::{HtmlOptions, ImageMode, Part};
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

fn extract_images(
    document: &Document,
    cache_dir: Option<&Path>,
) -> Result<(Vec<ResourceEntry>, Option<PathBuf>, usize, Vec<String>)> {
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
                html: crate::textdoc::sanitize(&html),
            });
        }
        if chapters.is_empty() {
            anyhow::bail!("这个 DOCX 里没有可读的正文");
        }
        let doc = DocxDoc {
            title: document.metadata.title.clone().unwrap_or_default(),
            author: document.metadata.creator.clone().unwrap_or_default(),
            chapters,
            cover,
            images,
            warnings,
            ..Default::default()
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
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}

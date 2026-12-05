//! 按需读取：一次打开压缩包，按需求章节正文 / 资源字节 / 封面。
//!
//! 存在的意义：解析产出 `BookManifest` 只回答"有什么"，阅读器真正要的是
//! "给我这一章的 XHTML"、"给我这张图"。这条接口保持**不排版**：
//! 返回原样字节或原文，字体、分页、翻页动画归前端。
//!
//! 设计约束：
//! 1. 一次 `open` 保留 ZIP 句柄，避免每翻一页重新解压整个目录。
//! 2. 只读，绝不改写书籍文件。
//! 3. 路径全部走包内索引校正（真实库里大小写写错的书不少）。

use crate::parser::epub::{
    build_name_index, find_rootfile, parse_opf, pick_cover, read_entry, resolve_href,
    resolve_href_real, split_fragment,
};
use crate::textutil::percent_decode;
use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

/// 读到的二进制资源。
#[derive(Debug, Clone)]
pub struct ResourceBytes {
    /// 包内真实路径
    pub href: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

/// 章节正文：原样 XHTML，前端负责渲染。
#[derive(Debug, Clone)]
pub struct ChapterSource {
    pub href: String,
    /// 章节内的锚点（`#fragment`），前端定位用
    pub fragment: Option<String>,
    pub media_type: String,
    pub text: String,
}

/// 已把相对引用改写成协议 URL 的章节，可直接塞进 WebView。
#[derive(Debug, Clone)]
pub struct RewrittenChapter {
    pub href: String,
    pub fragment: Option<String>,
    pub html: String,
    /// 本章引用到的包内路径（去重），用于预加载或自检
    pub refs: Vec<String>,
    /// 包里其实不存在的引用（坏书常见：改了图名没改正文）
    pub missing: Vec<String>,
}

pub struct EpubBook {
    zip: zip::ZipArchive<File>,
    names: HashMap<String, String>,
    opf_dir: PathBuf,
    #[allow(dead_code)]
    opf_path: String,
    cover_href: Option<String>,
}

impl EpubBook {
    pub fn open(path: &Path) -> Result<Self> {
        let file =
            File::open(path).with_context(|| format!("打开 EPUB 失败: {}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).context("EPUB 不是合法 ZIP 包")?;
        // R8 A4：先卡条目数，再建索引（几百万条目的目录炸弹撑死在遍历阶段）
        crate::limits::check_entry_count(zip.len())?;
        let names = build_name_index(&mut zip);

        let container = read_entry(&mut zip, "META-INF/container.xml")?
            .ok_or_else(|| anyhow!("缺少 META-INF/container.xml"))?;
        let opf_hint = find_rootfile(&container)
            .ok_or_else(|| anyhow!("container.xml 中找不到 rootfile full-path"))?;
        let opf_path = names
            .get(&opf_hint.to_ascii_lowercase())
            .cloned()
            .unwrap_or(opf_hint);
        let opf =
            read_entry(&mut zip, &opf_path)?.ok_or_else(|| anyhow!("找不到 OPF: {opf_path}"))?;
        let data = parse_opf(&opf)?;
        let opf_dir = PathBuf::from(&opf_path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        let cover_href = pick_cover(&mut zip, &data, &names, &opf_dir);

        Ok(Self {
            zip,
            names,
            opf_dir,
            opf_path,
            cover_href,
        })
    }

    /// 包内封面路径（可能为空；真实库里有不少书确实没有封面图）
    pub fn cover_href(&self) -> Option<&str> {
        self.cover_href.as_deref()
    }

    /// 取封面原始字节；没有封面返回 `Ok(None)`，读不到时也给 `None` 而不报错。
    pub fn read_cover(&mut self) -> Result<Option<ResourceBytes>> {
        let Some(href) = self.cover_href.clone() else {
            return Ok(None);
        };
        match self.read_resource(&href) {
            Ok(res) if !res.bytes.is_empty() => Ok(Some(res)),
            _ => Ok(None),
        }
    }

    /// 按包内路径取任意资源（图片 / 字体 / CSS / 章节）。
    pub fn read_resource(&mut self, href: &str) -> Result<ResourceBytes> {
        let (path, _) = split_fragment(href);
        // 调用方可能给的是「包内绝对路径」「百分号编码后的 URL 路径」或「相对 OPF 目录的路径」，
        // 四种写法都归一后再查真实名（大小写也要校正）。
        let mut real: Option<String> = None;
        for cand in self.resource_candidates(path) {
            if let Some(hit) = self.names.get(&cand.to_ascii_lowercase()) {
                real = Some(hit.clone());
                break;
            }
        }
        let real = real
            .or_else(|| {
                let abs = resolve_href_real(&self.names, &self.opf_dir, path);
                self.names.get(&abs.to_ascii_lowercase()).cloned()
            })
            .ok_or_else(|| anyhow!("包内找不到资源: {path}"))?;

        let mut file = self
            .zip
            .by_name(&real)
            .map_err(|e| anyhow!("读取资源失败 {real}: {e}"))?;
        // R8 A4：声明尺寸先查一遍，实际再用 take 兜底，谎报也撑不爆
        let declared = file.size();
        let bytes = crate::limits::read_entry(&mut file, &real, declared)?;
        Ok(ResourceBytes {
            media_type: guess_media_type(&real).to_string(),
            href: real,
            bytes,
        })
    }

    /// 包里是否真有这个资源（不做解压，只查索引）。
    pub fn has_resource(&self, href: &str) -> bool {
        let (path, _) = split_fragment(href);
        self.resource_candidates(path)
            .iter()
            .any(|c| self.names.contains_key(&c.to_ascii_lowercase()))
    }

    /// 资源路径的候选写法：原样、百分号解码后、按 OPF 目录归一。
    fn resource_candidates(&self, href: &str) -> Vec<String> {
        let decoded = percent_decode(href);
        let root_norm = resolve_href(Path::new(""), href);
        let root_norm_decoded = resolve_href(Path::new(""), &decoded);
        let mut seen = Vec::new();
        for c in [
            href.to_string(),
            decoded,
            root_norm,
            root_norm_decoded,
            resolve_href(&self.opf_dir, href),
            resolve_href(&self.opf_dir, &percent_decode(href)),
        ] {
            if !seen.contains(&c) {
                seen.push(c);
            }
        }
        seen
    }

    /// 取一章正文。`href` 可带 `#anchor`，锚点单独返回，路径用于取文件。
    pub fn read_chapter(&mut self, href: &str) -> Result<ChapterSource> {
        let (path, fragment) = split_fragment(href);
        let res = self.read_resource(path)?;
        let text = String::from_utf8_lossy(&res.bytes).to_string();
        Ok(ChapterSource {
            href: res.href,
            fragment,
            media_type: res.media_type,
            text,
        })
    }

    /// 取一章**可直接渲染**的正文：先净化（剥 script/iframe/表单、去 `on*` 事件属性、
    /// 丢弃 `javascript:` 链接），再把 `../Images/x.jpg` 这类相对引用改写成
    /// `bookshelf://res/OPS/Images/x.jpg`。WebView 注册同名协议后即可按 URL 取字节。
    ///
    /// 净化必须在这里做：`opf::render` 那条路自带 `textdoc::sanitize`，而这里是
    /// 打开整本（`main.rs::open_book`）与 `bookshelf://chapter/` 协议的唯一入口。
    pub fn read_chapter_for_render(
        &mut self,
        href: &str,
        prefix: &str,
    ) -> Result<RewrittenChapter> {
        let source = self.read_chapter(href)?;
        let clean = crate::textdoc::sanitize_keep_styles(&source.text);
        // B-10：`<style>` 与内联 `style="…"` 里的相对 `url()` 必须改写到 res 通道，
        // 否则会按 `bookshelf://chapter/…` 解析成 404（背景图、字体全丢）
        let clean = crate::rewrite::rewrite_css_urls(&clean, &source.href, prefix);
        let rewritten = crate::rewrite::rewrite_refs(&clean, &source.href, prefix);
        let missing = rewritten
            .refs
            .iter()
            .filter(|r| !self.has_resource(r))
            .cloned()
            .collect();
        Ok(RewrittenChapter {
            href: source.href,
            fragment: source.fragment,
            html: rewritten.html,
            refs: rewritten.refs,
            missing,
        })
    }
}

/// 由扩展名猜 MIME。够用即可：走不到的类型前端按 octet-stream 处理。
pub fn guess_media_type(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "xhtml" | "html" | "htm" => "application/xhtml+xml",
        "xml" | "ncx" | "opf" => "application/xml",
        "css" => "text/css",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "txt" => "text/plain",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

/// 图片扩展名（用于落盘时决定文件后缀）。
pub fn image_ext(media_type: &str, href: &str) -> String {
    let ext = href
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !ext.is_empty() && ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return ext;
    }
    match media_type {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "bin",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 造一本最小可读 EPUB：OPF + NCX + 一章正文 + 一个"封面页包图"的封面。
    /// 刻意不用 `properties=cover-image`，验证第 4 级兜底能顺藤摸到图。
    fn build_sample_epub(path: &Path) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opt = zip::write::SimpleFileOptions::default();

        fn put_text(zip: &mut zip::ZipWriter<File>, name: &str, body: &str) {
            let opt = zip::write::SimpleFileOptions::default();
            zip.start_file(name, opt).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        fn put_raw(zip: &mut zip::ZipWriter<File>, name: &str, body: &[u8]) {
            let opt = zip::write::SimpleFileOptions::default();
            zip.start_file(name, opt).unwrap();
            zip.write_all(body).unwrap();
        }
        let _ = opt;

        put_text(
            &mut zip,
            "META-INF/container.xml",
            r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
 <rootfiles><rootfile full-path="OPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
        );
        put_text(
            &mut zip,
            "OPS/content.opf",
            r#"<?xml version="1.0"?>
<package version="2.0" xmlns="http://www.idpf.org/2007/opf">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>测试书</dc:title><dc:creator>某人</dc:creator><dc:language>zh-CN</dc:language>
 </metadata>
 <manifest>
  <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
  <item id="coverpage" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
  <item id="pic1" href="Images/pic1.jpg" media-type="image/jpeg"/>
  <item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
 </manifest>
 <spine toc="ncx">
  <itemref idref="coverpage"/>
  <itemref idref="c1"/>
 </spine>
</package>"#,
        );
        put_text(
            &mut zip,
            "OPS/toc.ncx",
            r#"<?xml version="1.0"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap>
 <navPoint id="p1"><navLabel><text>封面</text></navLabel><content src="Text/cover.xhtml"/></navPoint>
 <navPoint id="p2"><navLabel><text>第一章</text></navLabel><content src="Text/ch1.xhtml#top"/></navPoint>
</navMap></ncx>"#,
        );
        put_text(
            &mut zip,
            "OPS/Text/cover.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><img src="../Images/pic1.jpg" alt="cover"/></body></html>"#,
        );
        put_text(
            &mut zip,
            "OPS/Text/ch1.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>第一章</h1><p>正文内容 MARKER</p><p><img src="../Images/封面 1.jpg"/></p></body></html>"#,
        );
        put_raw(&mut zip, "OPS/Images/pic1.jpg", b"\xFF\xD8\xFF\xE0JPEGDATA");
        put_raw(&mut zip, "OPS/Images/封面 1.jpg", b"\xFF\xD8\xFF\xE0CNJPEG");
        zip.finish().unwrap();
    }

    fn temp_epub(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("bs_book_{}_{}.epub", tag, std::process::id()));
        build_sample_epub(&path);
        path
    }

    #[test]
    fn opens_and_finds_cover_through_cover_page() {
        let path = temp_epub("cover");
        let book = EpubBook::open(&path).unwrap();
        assert_eq!(book.cover_href(), Some("OPS/Images/pic1.jpg"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reads_chapter_text_and_fragment() {
        let path = temp_epub("chapter");
        let mut book = EpubBook::open(&path).unwrap();
        let src = book.read_chapter("OPS/Text/ch1.xhtml#top").unwrap();
        assert_eq!(src.href, "OPS/Text/ch1.xhtml");
        assert_eq!(src.fragment.as_deref(), Some("top"));
        assert_eq!(src.media_type, "application/xhtml+xml");
        assert!(src.text.contains("MARKER"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reads_cover_bytes() {
        let path = temp_epub("bytes");
        let mut book = EpubBook::open(&path).unwrap();
        let res = book.read_cover().unwrap().unwrap();
        assert_eq!(res.media_type, "image/jpeg");
        assert_eq!(res.bytes.len(), 12);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn renders_chapter_with_protocol_urls() {
        let path = temp_epub("render");
        let mut book = EpubBook::open(&path).unwrap();
        let ch = book
            .read_chapter_for_render("OPS/Text/ch1.xhtml", crate::DEFAULT_RES_PREFIX)
            .unwrap();
        assert_eq!(ch.href, "OPS/Text/ch1.xhtml");
        assert_eq!(ch.refs, vec!["OPS/Images/封面 1.jpg".to_string()]);
        assert!(ch.missing.is_empty());
        assert!(!book.has_resource("OPS/Images/nope.png"));
        assert!(
            ch.html
                .contains("bookshelf://res/OPS/Images/%E5%B0%81%E9%9D%A2%201.jpg"),
            "{}",
            ch.html
        );
        // 协议 URL 里的百分号编码要能被反查回真实文件
        let res = book
            .read_resource("OPS/Images/%E5%B0%81%E9%9D%A2%201.jpg")
            .unwrap();
        assert_eq!(res.bytes.len(), 10);
        let _ = std::fs::remove_file(&path);
    }

    /// 造一本正文带“脏内容”的 EPUB：`on*` 事件、`<script>`、`javascript:` 链接、`<iframe>`。
    fn build_dirty_epub(path: &Path) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opt = zip::write::SimpleFileOptions::default();
        let put = |zip: &mut zip::ZipWriter<File>, name: &str, body: &str| {
            zip.start_file(name, opt).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        };
        put(
            &mut zip,
            "META-INF/container.xml",
            r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
 <rootfiles><rootfile full-path="OPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
        );
        put(
            &mut zip,
            "OPS/content.opf",
            r#"<?xml version="1.0"?>
<package version="2.0" xmlns="http://www.idpf.org/2007/opf">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>脏书</dc:title></metadata>
 <manifest><item id="c1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
  <item id="pic" href="Images/pic1.jpg" media-type="image/jpeg"/></manifest>
 <spine><itemref idref="c1"/></spine>
</package>"#,
        );
        put(
            &mut zip,
            "OPS/Text/ch1.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
<h1>第一章</h1><p>正文 MARKER</p>
<img src="../Images/pic1.jpg" onerror="alert(1)" onload="alert(2)"/>
<p onclick="alert(3)">点我</p>
<a href="javascript:alert(4)">危险</a>
<a href="https://example.com/ok">外链</a>
<script>alert(5)</script>
<iframe src="https://evil.example/x"></iframe>
</body></html>"#,
        );
        put(&mut zip, "OPS/Images/pic1.jpg", "JPEG");
        zip.finish().unwrap();
    }

    #[test]
    fn render_sanitizes_chapter_html() {
        let path = std::env::temp_dir().join(format!("bs_book_dirty_{}.epub", std::process::id()));
        build_dirty_epub(&path);
        let mut book = EpubBook::open(&path).unwrap();
        let ch = book
            .read_chapter_for_render("OPS/Text/ch1.xhtml", crate::DEFAULT_RES_PREFIX)
            .unwrap();
        let lower = ch.html.to_ascii_lowercase();
        assert!(ch.html.contains("MARKER"), "正文不能丢：{}", ch.html);
        assert!(!lower.contains("onerror"), "{}", ch.html);
        assert!(!lower.contains("onload"), "{}", ch.html);
        assert!(!lower.contains("onclick"), "{}", ch.html);
        assert!(!lower.contains("<script"), "{}", ch.html);
        assert!(!lower.contains("<iframe"), "{}", ch.html);
        assert!(!lower.contains("javascript:"), "{}", ch.html);
        assert!(!lower.contains("evil.example"), "{}", ch.html);
        // 正常内容照旧：图片改成协议 URL，外链保留
        assert!(
            ch.html.contains("bookshelf://res/OPS/Images/pic1.jpg"),
            "{}",
            ch.html
        );
        assert!(ch.html.contains("https://example.com/ok"), "{}", ch.html);
        assert_eq!(ch.refs, vec!["OPS/Images/pic1.jpg".to_string()]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reports_missing_resource() {
        let path = temp_epub("missing");
        let mut book = EpubBook::open(&path).unwrap();
        assert!(book.read_resource("OPS/nope.png").is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn guesses_media_types() {
        assert_eq!(guess_media_type("a/b.CSS"), "text/css");
        assert_eq!(guess_media_type("x.jpeg"), "image/jpeg");
        assert_eq!(guess_media_type("x.bin"), "application/octet-stream");
        assert_eq!(image_ext("image/jpeg", "no-ext"), "jpg");
    }
}

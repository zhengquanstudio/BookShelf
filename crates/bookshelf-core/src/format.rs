//! 格式注册表：书库与阅读器共用的唯一格式清单。
//!
//! B0-02 只建立“格式是什么、怎么读、扫不扫”的注册表，不接新的解析器。
//! 扫描默认仍只扫 EPUB / PDF / MOBI / AZW3，保证既有书库行为不变；
//! 其余格式先登记，等对应阅读批次落地后再把 `scanner` 打开。

use crate::model::BookFormat;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 阅读器处理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderKind {
    /// 可重排正文，走统一 DocModel。
    Reflow,
    /// 固定版式，走 PDF / CBZ 渲染器。
    Fixed,
    /// 只入库元数据，暂不提供正文阅读。
    MetadataOnly,
}

/// 单个格式的静态说明。
#[derive(Debug, Clone, Copy)]
pub struct FormatSpec {
    pub format: BookFormat,
    /// 主扩展名 + 别名，全部小写、不带点。
    pub ext: &'static [&'static str],
    pub reader: ReaderKind,
    /// 是否参与目录扫描。false 时不进书库，避免解包目录重复入库。
    pub scanner: bool,
    /// 是否需要外部转换（如 DOC 走 LibreOffice）。
    pub needs_convert: bool,
    /// 前端展示名。
    pub label: &'static str,
}

/// 14 种登记格式；顺序即前端筛选下拉的展示顺序。
pub static FORMAT_SPECS: [FormatSpec; 14] = [
    FormatSpec {
        format: BookFormat::Epub,
        ext: &["epub", "kepub"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "EPUB",
    },
    FormatSpec {
        format: BookFormat::Txt,
        ext: &["txt"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "TXT",
    },
    FormatSpec {
        format: BookFormat::Markdown,
        ext: &["md", "markdown"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "MD",
    },
    FormatSpec {
        format: BookFormat::Html,
        ext: &["html", "htm", "xhtml"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "HTML",
    },
    FormatSpec {
        format: BookFormat::Opf,
        ext: &["opf"],
        reader: ReaderKind::Reflow,
        scanner: false,
        needs_convert: false,
        label: "OPF",
    },
    FormatSpec {
        format: BookFormat::Fb2,
        ext: &["fb2"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "FB2",
    },
    FormatSpec {
        format: BookFormat::Docx,
        ext: &["docx"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "DOCX",
    },
    FormatSpec {
        format: BookFormat::Doc,
        ext: &["doc"],
        reader: ReaderKind::Reflow,
        scanner: false,
        needs_convert: true,
        label: "DOC",
    },
    FormatSpec {
        format: BookFormat::Rtf,
        ext: &["rtf"],
        reader: ReaderKind::Reflow,
        scanner: false,
        needs_convert: false,
        label: "RTF",
    },
    FormatSpec {
        format: BookFormat::Odt,
        ext: &["odt"],
        reader: ReaderKind::Reflow,
        scanner: false,
        needs_convert: false,
        label: "ODT",
    },
    FormatSpec {
        format: BookFormat::Cbz,
        ext: &["cbz"],
        reader: ReaderKind::Fixed,
        scanner: true,
        needs_convert: false,
        label: "CBZ",
    },
    FormatSpec {
        format: BookFormat::Pdf,
        ext: &["pdf"],
        reader: ReaderKind::Fixed,
        scanner: true,
        needs_convert: false,
        label: "PDF",
    },
    FormatSpec {
        format: BookFormat::Mobi,
        ext: &["mobi", "prc", "pdb"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "MOBI",
    },
    FormatSpec {
        format: BookFormat::Azw3,
        // B-17：`kfx` 摘掉了。KF8 与 AZW3 是同一个容器，但 KFX 是另一种格式
        // （`CONT` 容器 + 自有分片结构），`parser/mobi.rs::supports` 不收它，扫进库
        // 只会变成「看得见、点开报解析失败」。等真接 KFX 解析器再登记回来。
        ext: &["azw3", "azw", "kf8"],
        reader: ReaderKind::Reflow,
        scanner: true,
        needs_convert: false,
        label: "AZW3",
    },
];

const UNKNOWN_SPEC: FormatSpec = FormatSpec {
    format: BookFormat::Unknown,
    ext: &[],
    reader: ReaderKind::MetadataOnly,
    scanner: false,
    needs_convert: false,
    label: "未知",
};

/// 供前端和扫描器遍历的完整格式清单。
pub fn all() -> &'static [FormatSpec] {
    &FORMAT_SPECS
}

/// 由扩展名识别格式；未登记返回 `None`。
pub fn detect(path: &Path) -> Option<BookFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    FORMAT_SPECS
        .iter()
        .find(|s| s.ext.iter().any(|e| *e == ext))
        .map(|s| s.format)
}

/// 取格式说明；未登记格式返回兜底说明。
pub fn spec(f: BookFormat) -> &'static FormatSpec {
    FORMAT_SPECS
        .iter()
        .find(|s| s.format == f)
        .unwrap_or(&UNKNOWN_SPEC)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn registers_fourteen_formats() {
        assert_eq!(all().len(), 14);
        for f in [
            BookFormat::Epub,
            BookFormat::Txt,
            BookFormat::Markdown,
            BookFormat::Html,
            BookFormat::Opf,
            BookFormat::Fb2,
            BookFormat::Docx,
            BookFormat::Doc,
            BookFormat::Rtf,
            BookFormat::Odt,
            BookFormat::Cbz,
            BookFormat::Pdf,
            BookFormat::Mobi,
            BookFormat::Azw3,
        ] {
            assert_eq!(spec(f).format, f);
        }
    }

    #[test]
    fn detects_aliases_and_unknown() {
        for (name, want) in [
            ("a.kepub", BookFormat::Epub),
            ("a.markdown", BookFormat::Markdown),
            ("a.htm", BookFormat::Html),
            ("a.opf", BookFormat::Opf),
            ("a.doc", BookFormat::Doc),
            ("a.rtf", BookFormat::Rtf),
            ("a.odt", BookFormat::Odt),
            ("a.cbz", BookFormat::Cbz),
            ("a.kf8", BookFormat::Azw3),
        ] {
            assert_eq!(detect(&PathBuf::from(name)), Some(want), "{name}");
        }
        assert_eq!(detect(&PathBuf::from("a.xyz")), None);
        assert_eq!(detect(&PathBuf::from("noext")), None);
    }

    #[test]
    fn scanner_flags_keep_current_scan_set() {
        let scanned: Vec<_> = all()
            .iter()
            .filter(|s| s.scanner)
            .map(|s| s.format.as_str())
            .collect();
        // R7 B6-01：FB2 / DOCX / CBZ 也进扫描，避免「双击才入库」的割裂
        assert_eq!(
            scanned,
            ["epub", "txt", "md", "html", "fb2", "docx", "cbz", "pdf", "mobi", "azw3"]
        );
        assert!(!spec(BookFormat::Opf).scanner);
        // 还没接解析器的先别收，免得扫进来一堆打不开的
        assert!(!spec(BookFormat::Doc).scanner);
        assert!(!spec(BookFormat::Rtf).scanner);
        assert!(!spec(BookFormat::Odt).scanner);
    }

    #[test]
    fn reader_kind_matches_format() {
        assert_eq!(spec(BookFormat::Pdf).reader, ReaderKind::Fixed);
        assert_eq!(spec(BookFormat::Cbz).reader, ReaderKind::Fixed);
        // R7 B7-01：MOBI / AZW3 接上正文，走重排
        assert_eq!(spec(BookFormat::Mobi).reader, ReaderKind::Reflow);
        assert_eq!(spec(BookFormat::Azw3).reader, ReaderKind::Reflow);
        assert_eq!(spec(BookFormat::Docx).reader, ReaderKind::Reflow);
        assert!(spec(BookFormat::Doc).needs_convert);
    }
}

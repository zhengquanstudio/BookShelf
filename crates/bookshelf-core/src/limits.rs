//! R8 A4：资源上限。
//!
//! 一本书是**普通用户从网上下来的文件**，不能假设它是善意的。这里定死几条上限，
//! 全仓读文件、读 zip 条目、解码图片都必须过这一层。
//!
//! 设计取舍：
//! - 上限按「正常人一辈子也碰不到」的量级定，宁可宽一点也不要让正常的大 PDF、
//!   大画册被误杀；
//! - 声明尺寸不可信（zip 头是可以伪造的），所以 `with_capacity` 一律取
//!   `min(声明值, 上限)`，真正的长度校验靠 `Read::take` 读出来之后量；
//! - 只做上限，不做配额（一次扫描里累计读了多少不看），配额留给以后需要时再加。

use anyhow::{bail, Context, Result};
use std::fs;
use std::io::Read;
use std::path::Path;

/// 单个 zip 条目解压后的上限：32 MB。正文 XHTML、单张插图都远小于它。
pub const MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
/// 一次解析里所有条目累计读出的上限：512 MB。
pub const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// 一次解析里最多看多少个条目：2 万。防「几百万个空条目」的目录炸弹。
pub const MAX_ENTRIES: usize = 20_000;
/// 整份读进内存的文件上限：1 GB（备份、PDF 元数据这类）。
pub const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;
/// 网络响应体上限：8 MB。元数据接口返回几十 KB，8 MB 已经极宽。
pub const MAX_HTTP_BODY_BYTES: u64 = 8 * 1024 * 1024;
/// 解码图片的上限：总像素 1600 万、单边 4096。
pub const MAX_PIXELS: u64 = 16_000_000;
pub const MAX_EDGE: u32 = 4096;

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// 一次解析的累计预算。解析入口建一个，往下传。
#[derive(Debug, Clone)]
pub struct Budget {
    entries_left: usize,
    bytes_left: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

impl Budget {
    pub fn new() -> Self {
        Self {
            entries_left: MAX_ENTRIES,
            bytes_left: MAX_TOTAL_BYTES,
        }
    }

    /// 先记账再看内容：条目数和累计字节都不许超。
    pub fn take(&mut self, len: u64) -> Result<()> {
        if self.entries_left == 0 {
            bail!("这本书的条目数超过上限（{MAX_ENTRIES}）");
        }
        if len > self.bytes_left {
            bail!(
                "这本书解压后体积超过上限（累计 {}），已停止解析",
                mb(MAX_TOTAL_BYTES)
            );
        }
        self.entries_left -= 1;
        self.bytes_left -= len;
        Ok(())
    }

    pub fn bytes_left(&self) -> u64 {
        self.bytes_left
    }
}

/// 打开 zip 时先看条目数：几百万个空条目的「目录炸弹」在遍历阶段就能拖死进程。
pub fn check_entry_count(n: usize) -> Result<()> {
    if n > MAX_ENTRIES {
        bail!("这本书压缩包里有 {n} 个条目，超过上限 {MAX_ENTRIES}");
    }
    Ok(())
}

/// 读一个 zip 条目，声明尺寸不可信。
///
/// `declared` 只是用来预分配和早退，真实长度以读出来为准——`take(上限+1)`
/// 读到上限还满，就说明这是个谎报尺寸的炸弹，直接报错。
pub fn read_entry<R: Read>(reader: R, name: &str, declared: u64) -> Result<Vec<u8>> {
    if declared > MAX_ENTRY_BYTES {
        bail!(
            "{} 解压后 {}，超过单条上限 {}",
            name,
            mb(declared),
            mb(MAX_ENTRY_BYTES)
        );
    }
    let mut buf = Vec::with_capacity(declared.min(MAX_ENTRY_BYTES) as usize);
    let read = reader
        .take(MAX_ENTRY_BYTES + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("读取 {name} 失败"))?;
    if read as u64 > MAX_ENTRY_BYTES {
        bail!("{} 实际解压超过单条上限 {}", name, mb(MAX_ENTRY_BYTES));
    }
    Ok(buf)
}

/// 整份读文件，先看 metadata 再读，避免先吃进内存才发现太大。
pub fn read_file(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = fs::metadata(path)
        .with_context(|| format!("读文件信息失败: {}", path.display()))?;
    if meta.len() > max {
        bail!(
            "{} 有 {}，超过上限 {}",
            path.display(),
            mb(meta.len()),
            mb(max)
        );
    }
    let file = fs::File::open(path)
        .with_context(|| format!("打开失败: {}", path.display()))?;
    read_entry(file, &path.display().to_string(), meta.len())
}

/// 图片解码前的尺寸闸门：单边和总像素都要过。
///
/// 在**解码前**问尺寸（`ImageReader::into_dimensions` 只读文件头），
/// 免得一张 20000×20000 的 PNG 先把内存吃干净才发现太大。
pub fn check_image_bytes(bytes: &[u8]) -> Result<(u32, u32)> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .context("图片格式认不出来")?;
    let (w, h) = reader.into_dimensions().context("图片尺寸读不出来")?;
    check_image_size(w, h)?;
    Ok((w, h))
}

pub fn check_image_size(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 {
        bail!("图片尺寸为 0");
    }
    if w > MAX_EDGE || h > MAX_EDGE {
        bail!("图片太大：{w}×{h}，单边上限 {MAX_EDGE}");
    }
    if (w as u64) * (h as u64) > MAX_PIXELS {
        bail!("图片太大：{w}×{h}，总像素上限 {MAX_PIXELS}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn entry_over_limit_is_rejected_by_declared_size() {
        let data = vec![7u8; 64];
        let err = read_entry(Cursor::new(data), "big.bin", MAX_ENTRY_BYTES + 1).unwrap_err();
        assert!(err.to_string().contains("超过单条上限"), "{err}");
    }

    #[test]
    fn entry_lying_about_size_is_caught_while_reading() {
        // 声明 4 字节，实际给 (上限+8) 字节：读的阶段必须拦下来
        let data = vec![7u8; (MAX_ENTRY_BYTES + 8) as usize];
        let err = read_entry(Cursor::new(data), "liar.bin", 4).unwrap_err();
        assert!(err.to_string().contains("实际解压超过单条上限"), "{err}");
    }

    #[test]
    fn small_entry_passes() {
        let out = read_entry(Cursor::new(b"hello".to_vec()), "a.txt", 5).unwrap();
        assert_eq!(out, b"hello");
    }

    #[test]
    fn budget_counts_entries_and_bytes() {
        let mut b = Budget::new();
        b.take(1024).unwrap();
        assert_eq!(b.bytes_left(), MAX_TOTAL_BYTES - 1024);
        assert!(b.take(MAX_TOTAL_BYTES).is_err());
    }

    #[test]
    fn budget_stops_on_entry_flood() {
        let mut b = Budget::new();
        for _ in 0..MAX_ENTRIES {
            b.take(1).unwrap();
        }
        assert!(b.take(1).is_err());
    }

    #[test]
    fn image_gate_rejects_absurd_dimensions() {
        assert!(check_image_size(800, 1200).is_ok());
        assert!(check_image_size(5000, 100).is_err());
        assert!(check_image_size(4000, 4001).is_err()); // 超 1600 万像素
        assert!(check_image_size(0, 10).is_err());
    }

    #[test]
    fn zip_bomb_entry_is_rejected() {
        // 64 MB 全零压成几十 KB —— 就是「小包解出大文件」的经典形态。
        // 声明尺寸是真的，所以在元件数检查这一步就该被拦下，根本不解压。
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let dir = std::env::temp_dir().join(format!("bs_bomb_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bomb.zip");
        {
            let f = fs::File::create(&p).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("big.txt", opt).unwrap();
            let chunk = vec![0u8; 1 << 20];
            for _ in 0..64 {
                zw.write_all(&chunk).unwrap();
            }
            zw.finish().unwrap();
        }
        let on_disk = fs::metadata(&p).unwrap().len();
        assert!(on_disk < 512 * 1024, "压缩包应只有几百 KB，实际 {on_disk}");

        let mut zip = zip::ZipArchive::new(fs::File::open(&p).unwrap()).unwrap();
        let mut entry = zip.by_name("big.txt").unwrap();
        let declared = entry.size();
        let err = read_entry(&mut entry, "big.txt", declared).unwrap_err();
        assert!(err.to_string().contains("超过单条上限"), "{err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_file_respects_limit() {
        let dir = std::env::temp_dir().join(format!("bs_limits_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.bin");
        fs::write(&p, vec![1u8; 1024]).unwrap();
        assert!(read_file(&p, 2048).is_ok());
        assert!(read_file(&p, 512).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

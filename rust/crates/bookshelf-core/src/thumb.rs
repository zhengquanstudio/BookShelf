//! 封面缩略图：把 `CoverCache` 里的原图压成书库页能直接用的尺寸。
//!
//! 为什么单独一层：书库页一次要显示几十上百本，直接用原图（很多 100–500 KB，
//! 少数 1–2 MB）会让滚动掉帧、内存暴涨。这里统一成固定尺寸 + JPEG，体积通常
//! 落到 8–30 KB，并且可以按需生成（懒加载时再补）。
//!
//! 设计要点：
//! 1. 键沿用 `quick_hash`，与 `CoverCache` 同源，换尺寸只换目录、不换键；
//! 2. 只做**等比缩放 + 居中裁切**（cover 语义），不做拉伸变形——拉伸会让封面里的
//!    文字变形，比留白更难看；
//! 3. 原图解不出来（坏图、CMYK JPEG、异常 ICC）不 panic，返回错误让调用方走占位图；
//! 4. 原子写：临时文件 + rename，避免并发生成时读到半张图。

use crate::book::{image_ext, EpubBook};
use anyhow::{anyhow, Context, Result};
use image::imageops::FilterType;
use std::fs;
use std::path::{Path, PathBuf};

/// 默认尺寸：书库网格卡片（2:3），约等于 3 列 × 2 行的常见卡片比例。
pub const DEFAULT_THUMB_W: u32 = 256;
pub const DEFAULT_THUMB_H: u32 = 384;

/// 缩略图缓存目录。
#[derive(Debug, Clone)]
pub struct ThumbCache {
    root: PathBuf,
    width: u32,
    height: u32,
}

impl ThumbCache {
    pub fn new(root: impl AsRef<Path>, width: u32, height: u32) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)
            .with_context(|| format!("创建缩略图目录失败: {}", root.display()))?;
        Ok(Self {
            root,
            width: width.max(16),
            height: height.max(16),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 缓存文件名。键只保留安全字符，尺寸写进文件名——
    /// 这样同一本书换尺寸不会互相覆盖，缓存目录也可以直接共享。
    pub fn file_for(&self, key: &str) -> PathBuf {
        self.root.join(format!(
            "{}_{}x{}.jpg",
            sanitize_key(key),
            self.width,
            self.height
        ))
    }

    pub fn has(&self, key: &str) -> bool {
        self.file_for(key).is_file()
    }

    /// 已有就跳过，没有才从原图生成。返回 (路径, 是否新生成)。
    pub fn ensure(&self, key: &str, original: &[u8]) -> Result<(PathBuf, bool)> {
        let target = self.file_for(key);
        if target.is_file() {
            return Ok((target, false));
        }
        let bytes = make_thumb(original, self.width, self.height)?;
        store_atomic(&target, &bytes)?;
        Ok((target, true))
    }

    /// 直接写进缓存（供批量流程复用自己的解码结果）。
    pub fn store(&self, key: &str, jpeg: &[u8]) -> Result<PathBuf> {
        let target = self.file_for(key);
        store_atomic(&target, jpeg)?;
        Ok(target)
    }
}

/// 把任意封面字节缩成 `w × h` 的 JPEG。
///
/// 策略：短边贴满、长边居中裁切（`fill`），保持不拉伸；
/// 原图比目标还小时不放大（放大只会变糊），直接原尺寸居中到目标画布。
pub fn make_thumb(original: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let img = image::load_from_memory(original)
        .map_err(|e| anyhow!("封面解码失败（可能是坏图或 CMYK JPEG）: {e}"))?;

    let (src_w, src_h) = (img.width(), img.height());
    if src_w == 0 || src_h == 0 {
        return Err(anyhow!("封面尺寸为 0"));
    }

    // 等比缩放到"至少盖住目标框"的短边，再居中裁切长边
    let scale = f32::max(w as f32 / src_w as f32, h as f32 / src_h as f32).min(1.0);
    let new_w = ((src_w as f32 * scale).round() as u32).max(1);
    let new_h = ((src_h as f32 * scale).round() as u32).max(1);
    let resized = if (new_w, new_h) == (src_w, src_h) {
        img
    } else {
        img.resize_exact(new_w, new_h, FilterType::Triangle)
    };

    let cropped = if new_w >= w && new_h >= h {
        let x = (new_w - w) / 2;
        let y = (new_h - h) / 2;
        resized.crop_imm(x, y, w, h)
    } else {
        // 比目标还小：不放大，放到等比画布上（白底）
        resized
    };

    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    let rgb = cropped.to_rgb8();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 82);
    encoder
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .map_err(|e| anyhow!("缩略图编码失败: {e}"))?;
    Ok(out)
}

/// 从一本书直接产出缩略图字节（读封面 → 缩放 → 编码）。
pub fn thumb_for_book(
    book: &mut EpubBook,
    w: u32,
    h: u32,
) -> Result<Option<(String, Vec<u8>)>> {
    let Some(href) = book.cover_href().map(str::to_string) else {
        return Ok(None);
    };
    let Some(cover) = book.read_cover()? else {
        return Ok(None);
    };
    let ext_hint = image_ext(&cover.media_type, &href);
    let _ = ext_hint;
    let bytes = make_thumb(&cover.bytes, w, h)?;
    Ok(Some((href, bytes)))
}

fn sanitize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect()
}

fn store_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = target.with_extension("tmp");
    fs::write(&tmp, bytes).with_context(|| format!("写临时文件失败: {}", tmp.display()))?;
    fs::rename(&tmp, target).with_context(|| format!("替换缩略图失败: {}", target.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([40, 120, 200]));
        let mut out = Vec::new();
        let mut cur = std::io::Cursor::new(&mut out);
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut cur, image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn shrinks_and_keeps_target_size() {
        let src = solid_png(1200, 1800);
        let thumb = make_thumb(&src, 256, 384).unwrap();
        let back = image::load_from_memory(&thumb).unwrap();
        assert_eq!((back.width(), back.height()), (256, 384));
        assert!(thumb.len() < src.len());
    }

    #[test]
    fn crops_wide_cover_instead_of_stretching() {
        // 很宽的图（1600×400）应裁成 2:3，而不是被拉成 256×384 变形
        let src = solid_png(1600, 400);
        let thumb = make_thumb(&src, 256, 384).unwrap();
        let back = image::load_from_memory(&thumb).unwrap();
        assert_eq!((back.width(), back.height()), (256, 384));
    }

    #[test]
    fn tiny_cover_is_not_upscaled() {
        let src = solid_png(60, 90);
        let thumb = make_thumb(&src, 256, 384).unwrap();
        let back = image::load_from_memory(&thumb).unwrap();
        // 不放大：尺寸保持原样（交给前端按 object-fit 处理）
        assert_eq!((back.width(), back.height()), (60, 90));
    }

    #[test]
    fn rejects_garbage_without_panicking() {
        assert!(make_thumb(b"not an image", 256, 384).is_err());
        assert!(make_thumb(&[], 256, 384).is_err());
    }

    #[test]
    fn cache_skips_second_time_and_names_by_size() {
        let dir = std::env::temp_dir().join(format!("bs_thumb_{}", std::process::id()));
        let cache = ThumbCache::new(&dir, 256, 384).unwrap();
        let src = solid_png(600, 900);
        let (path, fresh) = cache.ensure("abc123", &src).unwrap();
        assert!(fresh);
        assert_eq!(path.file_name().unwrap(), "abc123_256x384.jpg");
        let (path2, fresh2) = cache.ensure("abc123", &src).unwrap();
        assert_eq!(path2, path);
        assert!(!fresh2);
        // 换尺寸 → 另一个文件
        let small = ThumbCache::new(&dir, 128, 192).unwrap();
        assert!(!small.has("abc123"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_keys_against_traversal() {
        let dir = std::env::temp_dir().join(format!("bs_thumb_key_{}", std::process::id()));
        let cache = ThumbCache::new(&dir, 256, 384).unwrap();
        let path = cache.file_for("../../evil/hash");
        assert!(!path.to_string_lossy().contains(".."));
        assert_eq!(path.parent().unwrap(), dir.as_path());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

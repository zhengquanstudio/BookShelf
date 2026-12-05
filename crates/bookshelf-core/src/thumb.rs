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
use image::ImageEncoder;
use std::fs;
use std::path::{Path, PathBuf};

/// 默认尺寸：书库网格卡片（2:3），约等于 3 列 × 2 行的常见卡片比例。
pub const DEFAULT_THUMB_W: u32 = 256;
pub const DEFAULT_THUMB_H: u32 = 384;

/// 存封面时的尺寸上限（R8 A4）：以前只限宽，竖长图能存成 1400×100000。
pub const MAX_COVER_WIDTH: u32 = 1400;
pub const MAX_COVER_HEIGHT: u32 = 2400;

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

/// R4-05：把用户挑选的图片存成这本书的封面。
///
/// 不直接存原图：统一转 JPEG，最长边压到 1400，既保证详情页清晰，
/// 也不会因为用户选了 10 MB 大图把数据目录撑爆。
pub fn save_cover_image(dir: &Path, key: &str, bytes: &[u8]) -> Result<PathBuf> {
    // R8 A4：先只读文件头问尺寸，超限不解码（一张 20000×20000 的 PNG 解出来是 1.6 GB）
    crate::limits::check_image_bytes(bytes)?;
    let img = image::load_from_memory(bytes)
        .map_err(|e| anyhow!("封面解码失败（可能是坏图或 CMYK JPEG）: {e}"))?;
    // 以前只限宽，竖长图（1400×100000）照样存进来；现在长边也压到 2400
    let img = if img.width() > MAX_COVER_WIDTH || img.height() > MAX_COVER_HEIGHT {
        let scale = (MAX_COVER_WIDTH as f32 / img.width() as f32)
            .min(MAX_COVER_HEIGHT as f32 / img.height() as f32);
        let w = ((img.width() as f32 * scale).round() as u32).max(1);
        let h = ((img.height() as f32 * scale).round() as u32).max(1);
        img.resize_exact(w, h, FilterType::Lanczos3)
    } else {
        img
    };
    let covers = dir.join("covers");
    fs::create_dir_all(&covers).with_context(|| format!("建封面目录失败: {}", covers.display()))?;
    // R8 A3：key 参与拼路径，必须净化，否则 `..\..\x` 能写穿 covers 目录
    let target = covers.join(format!("{}.jpg", sanitize_key(key)));
    let rgb = img.to_rgb8();
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 88)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| anyhow!("封面编码失败: {e}"))?;
    store_atomic(&target, &buf)?;
    Ok(target)
}

/// 把任意封面字节缩成 `w × h` 的 JPEG。
///
/// 策略：短边贴满、长边居中裁切（`fill`），保持不拉伸；
/// 原图比目标还小时不放大（放大只会变糊），直接原尺寸居中到目标画布。
pub fn make_thumb(original: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    crate::limits::check_image_bytes(original)?;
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
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| anyhow!("缩略图编码失败: {e}"))?;
    Ok(out)
}

/// 把任意封面字节缩成"整张图都在"的 JPEG（不裁切），用于「完整显示」模式。
///
/// 策略：等比缩放到不超过 `max_w × max_h`，原图更小就不放大；输出尺寸随原图比例变化。
pub fn make_fit(original: &[u8], max_w: u32, max_h: u32) -> Result<Vec<u8>> {
    crate::limits::check_image_bytes(original)?;
    let img = image::load_from_memory(original)
        .map_err(|e| anyhow!("封面解码失败（可能是坏图或 CMYK JPEG）: {e}"))?;
    let (src_w, src_h) = (img.width(), img.height());
    if src_w == 0 || src_h == 0 {
        return Err(anyhow!("封面尺寸为 0"));
    }
    let scale = f32::min(max_w as f32 / src_w as f32, max_h as f32 / src_h as f32).min(1.0);
    let new_w = ((src_w as f32 * scale).round() as u32).max(1);
    let new_h = ((src_h as f32 * scale).round() as u32).max(1);
    let resized = if (new_w, new_h) == (src_w, src_h) {
        img
    } else {
        img.resize_exact(new_w, new_h, FilterType::Triangle)
    };
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    let rgb = resized.to_rgb8();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, 82);
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| anyhow!("封面编码失败: {e}"))?;
    Ok(out)
}

/// 从一本书直接产出缩略图字节（读封面 → 缩放 → 编码）。
pub fn thumb_for_book(book: &mut EpubBook, w: u32, h: u32) -> Result<Option<(String, Vec<u8>)>> {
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

/// 键的净化统一走 `guard::sanitize_key`，避免这里和命令层各写一份、规则漂移。
use crate::guard::sanitize_key;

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
    fn save_cover_image_writes_jpeg_and_downscales() {
        let dir = std::env::temp_dir().join(format!("bookshelf-cover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = solid_png(1600, 2400);
        let path = save_cover_image(&dir, "key1", &src).unwrap();
        assert!(path.is_file());
        assert!(path.to_string_lossy().ends_with("key1.jpg"));
        let back = image::load_from_memory(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.width(), 1400, "最长边应压到 1400");
        assert_eq!(back.height(), 2100);
        let _ = fs::remove_dir_all(&dir);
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

    #[test]
    fn make_fit_keeps_aspect_without_cropping() {
        // 宽幅封面：长边压到 512，高度按比例缩
        let wide = solid_png(900, 420);
        let out = make_fit(&wide, 512, 768).unwrap();
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (512, 239));
        // 方图：滚到 512 以内，仍是正方形
        let sq = solid_png(640, 640);
        let out = make_fit(&sq, 512, 768).unwrap();
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (512, 512));
        // 竖版：高度撑满 768
        let tall = solid_png(300, 900);
        let out = make_fit(&tall, 512, 768).unwrap();
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (256, 768));
        // 小图不放大
        let tiny = solid_png(100, 150);
        let out = make_fit(&tiny, 512, 768).unwrap();
        let img = image::load_from_memory(&out).unwrap();
        assert_eq!((img.width(), img.height()), (100, 150));
    }
}

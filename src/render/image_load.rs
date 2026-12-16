//! 图片加载与缩放：对齐 Python 版 `_load_image`（MSU2_MINI_V2.py:758-773）
//! 与 `convertImageFileToRGB` / `convertImageToRGB`（:1800-1840）。
//!
//! Python 用 PIL 打开任意格式并 `convert("RGBA")`，本版用 `image` crate。
//! 支持的格式与 `IMAGE_FILE_TYPES` 一致：png / jpg / jpeg / bmp / gif / webp / ico。
//!
//! ## 缓存策略
//!
//! Python 有 `_image_cache`（按路径缓存 RGBA 图像）与 `_gif_cache`（缓存动图）。
//! 本版同样按「路径 + 修改时间」缓存解码结果——这样用户替换了同名图片能自动生效，
//! 而 Python 版要重启程序才认新图片（这是个轻微改进，不是行为倒退）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use image::{ImageReader, RgbaImage};

use super::canvas::Canvas;
use crate::config::color::Rgb;

/// 缓存键：(资源相对路径, 文件修改时间)。
type CacheKey = (String, Option<SystemTime>);

/// 静态图片缓存。
static IMAGE_CACHE: OnceLock<Mutex<HashMap<CacheKey, Option<Arc<RgbaImage>>>>> = OnceLock::new();
/// 动图缓存（解析后的全部帧）。
static GIF_CACHE: OnceLock<Mutex<HashMap<CacheKey, Option<Arc<Animation>>>>> = OnceLock::new();

fn img_cache() -> &'static Mutex<HashMap<CacheKey, Option<Arc<RgbaImage>>>> {
    IMAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gif_cache() -> &'static Mutex<HashMap<CacheKey, Option<Arc<Animation>>>> {
    GIF_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 一张已解码的动图。
pub struct Animation {
    /// 每一帧（RGBA，统一缩放到第一帧尺寸）。
    pub frames: Vec<RgbaImage>,
    /// 每帧延时（毫秒），长度与 `frames` 相同。
    pub delays_ms: Vec<u32>,
    pub width: u32,
    pub height: u32,
}

impl Animation {
    /// 按时间取帧，语义对齐 Python 的 `int(frame_time * 10) % n`（默认 10 帧/秒）。
    pub fn frame_at_time(&self, seconds: f64) -> Option<&RgbaImage> {
        if self.frames.is_empty() {
            return None;
        }
        let idx = ((seconds.max(0.0) * 10.0) as usize) % self.frames.len();
        Some(&self.frames[idx])
    }

    /// 按真实延时取帧（尊重 GIF 自带时间轴）。
    pub fn frame_by_delay(&self, seconds: f64) -> Option<&RgbaImage> {
        if self.frames.is_empty() {
            return None;
        }
        let total: u32 = self.delays_ms.iter().sum();
        if total == 0 {
            return self.frame_at_time(seconds);
        }
        let mut t = ((seconds.max(0.0) * 1000.0) as u64) % total as u64;
        for (i, d) in self.delays_ms.iter().enumerate() {
            if t < *d as u64 {
                return self.frames.get(i);
            }
            t -= *d as u64;
        }
        self.frames.last()
    }
}

/// 取文件修改时间（用于缓存失效）。
fn mtime_of(path: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

/// 加载静态图片（RGBA），失败返回 None。`rel` 是资源相对名。
pub fn load_image(rel: &str) -> Option<Arc<RgbaImage>> {
    let path = crate::util::paths::resource(rel);
    let Some(path) = path else {
        crate::util::log::throttled(
            &format!("img-missing-{rel}"),
            &format!("图片资源不存在：{rel}"),
            600.0,
        );
        return None;
    };
    let key = (rel.to_string(), mtime_of(&path));
    {
        let guard = img_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(&key) {
            return hit.clone();
        }
    }
    let decoded = ImageReader::open(&path)
        .ok()
        .and_then(|r| r.with_guessed_format().ok())
        .and_then(|r| r.decode().ok())
        .map(|d| Arc::new(d.to_rgba8()));
    if decoded.is_none() {
        crate::util::log::warn(&format!("图片解码失败：{:?}", path.display()));
    }
    img_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, decoded.clone());
    decoded
}

/// 加载动图（全部帧），失败返回 None。
pub fn load_animation(rel: &str) -> Option<Arc<Animation>> {
    let path = crate::util::paths::resource(rel)?;
    let key = (rel.to_string(), mtime_of(&path));
    {
        let guard = gif_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = guard.get(&key) {
            return hit.clone();
        }
    }
    let anim = decode_gif(&path).map(Arc::new);
    gif_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, anim.clone());
    anim
}

/// 解码 GIF 的所有帧与延时。
fn decode_gif(path: &std::path::Path) -> Option<Animation> {
    use image::AnimationDecoder;
    let bytes = std::fs::read(path).ok()?;
    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&bytes)).ok()?;
    let raw = decoder.into_frames().collect_frames().ok()?;
    if raw.is_empty() {
        return None;
    }
    let w = raw[0].buffer().width();
    let h = raw[0].buffer().height();
    let mut frames = Vec::with_capacity(raw.len());
    let mut delays = Vec::with_capacity(raw.len());
    for f in raw {
        let (num, den) = f.delay().numer_denom_ms();
        // GIF 延时的原始单位是 1/100 秒；numer_denom_ms 已换算成毫秒。
        let ms = if den == 0 { 100 } else { num / den.max(1) };
        delays.push(ms.max(10));
        let buf = f.into_buffer();
        // 帧尺寸不一致时（极少数 GIF）统一缩放到首帧尺寸。
        if buf.width() == w && buf.height() == h {
            frames.push(buf);
        } else {
            frames.push(image::imageops::resize(
                &buf,
                w,
                h,
                image::imageops::FilterType::Nearest,
            ));
        }
    }
    Some(Animation {
        frames,
        delays_ms: delays,
        width: w,
        height: h,
    })
}

/// 不透明度的判断阈值：alpha > 8 视为不透明像素（PIL paste 的 mask 语义）。
const ALPHA_THRESHOLD: u8 = 8;

/// 把 RGBA 图片贴到画布上（带 alpha 遮罩，等价 PIL 的 `img.paste(im, pos, im)`）。
pub fn paste_rgba(canvas: &mut Canvas, img: &RgbaImage, dx: i32, dy: i32) {
    for (x, y, px) in img.enumerate_pixels() {
        if px[3] < ALPHA_THRESHOLD {
            continue;
        }
        let tx = dx + x as i32;
        let ty = dy + y as i32;
        if !canvas.inside(tx, ty) {
            continue;
        }
        let src = (px[0], px[1], px[2]);
        if px[3] >= 250 {
            canvas.set_pixel(tx, ty, src);
        } else {
            let a = px[3] as u32;
            let old = canvas.get_pixel(tx, ty);
            let mix = |o: u8, n: u8| -> u8 {
                (((o as u32) * (255 - a) + (n as u32) * a) / 255) as u8
            };
            canvas.set_pixel(
                tx,
                ty,
                (mix(old.0, src.0), mix(old.1, src.1), mix(old.2, src.2)),
            );
        }
    }
}

/// 缩放方式（对应 Python 的 `shrink_type`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    /// 拉伸铺满（忽略宽高比）——Python `shrink_type == 1`
    Stretch,
    /// 等比缩放后居中留黑边 —— Python `shrink_type == 0`
    Fit,
    /// 等比缩放后裁切铺满 —— Python `shrink_type == 2`
    Fill,
}

impl ScaleMode {
    /// 0=留边、1=拉伸、2=裁切；其它值按拉伸处理（Python 默认 1）。
    pub fn from_config(v: i32) -> Self {
        match v {
            0 => ScaleMode::Fit,
            2 => ScaleMode::Fill,
            _ => ScaleMode::Stretch,
        }
    }
}

/// 把图片缩放绘制到整块画布。
pub fn draw_image_to_canvas(canvas: &mut Canvas, img: &RgbaImage, mode: ScaleMode) {
    let (cw, ch) = (canvas.width, canvas.height);
    let (iw, ih) = (img.width(), img.height());
    if iw == 0 || ih == 0 {
        return;
    }
    match mode {
        ScaleMode::Stretch => {
            let scaled = image::imageops::resize(img, cw, ch, image::imageops::FilterType::Triangle);
            paste_rgba(canvas, &scaled, 0, 0);
        }
        ScaleMode::Fit => {
            let ratio = (cw as f64 / iw as f64).min(ch as f64 / ih as f64);
            let nw = ((iw as f64 * ratio).round() as u32).max(1);
            let nh = ((ih as f64 * ratio).round() as u32).max(1);
            let scaled = image::imageops::resize(img, nw, nh, image::imageops::FilterType::Triangle);
            let dx = (cw as i32 - nw as i32) / 2;
            let dy = (ch as i32 - nh as i32) / 2;
            paste_rgba(canvas, &scaled, dx, dy);
        }
        ScaleMode::Fill => {
            let ratio = (cw as f64 / iw as f64).max(ch as f64 / ih as f64);
            let nw = ((iw as f64 * ratio).round() as u32).max(1);
            let nh = ((ih as f64 * ratio).round() as u32).max(1);
            let scaled = image::imageops::resize(img, nw, nh, image::imageops::FilterType::Triangle);
            let dx = (nw as i32 - cw as i32) / 2;
            let dy = (nh as i32 - ch as i32) / 2;
            // 裁切：只贴中间可见区域。
            for (x, y, px) in scaled.enumerate_pixels() {
                let tx = x as i32 - dx;
                let ty = y as i32 - dy;
                if !canvas.inside(tx, ty) || px[3] < ALPHA_THRESHOLD {
                    continue;
                }
                canvas.set_pixel(tx, ty, (px[0], px[1], px[2]));
            }
        }
    }
}

/// 图片缺失时铺一个纯色占位（可见的「这里没图」，而不是静默空白）。
pub fn draw_missing_placeholder(canvas: &mut Canvas, color: Rgb) {
    canvas.fill(color);
}

/// RGB565 原始字节 → RGBA 图片（API 投屏时可能收到裸 565 数据）。
pub fn rgba_from_rgb565_bytes(width: u32, height: u32, data: &[u8]) -> Option<RgbaImage> {
    let need = (width as usize) * (height as usize) * 2;
    if data.len() < need {
        return None;
    }
    let mut out = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let i = ((y as usize * width as usize) + x as usize) * 2;
            let v = (data[i] as u16) | ((data[i + 1] as u16) << 8);
            let c = super::canvas::rgb565_to_rgb(v);
            out.put_pixel(x, y, image::Rgba([c.0, c.1, c.2, 255]));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_mode_from_config() {
        assert_eq!(ScaleMode::from_config(0), ScaleMode::Fit);
        assert_eq!(ScaleMode::from_config(1), ScaleMode::Stretch);
        assert_eq!(ScaleMode::from_config(2), ScaleMode::Fill);
        assert_eq!(ScaleMode::from_config(99), ScaleMode::Stretch);
    }

    #[test]
    fn missing_image_returns_none() {
        assert!(load_image("绝对不存在的图片.png").is_none());
        assert!(load_animation("绝对不存在的动图.gif").is_none());
    }

    #[test]
    fn stretch_fills_whole_canvas() {
        let img = RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut c = Canvas::filled(16, 8, (0, 0, 0));
        draw_image_to_canvas(&mut c, &img, ScaleMode::Stretch);
        assert_eq!(c.get_pixel(0, 0), (255, 0, 0));
        assert_eq!(c.get_pixel(15, 7), (255, 0, 0));
    }

    #[test]
    fn fit_keeps_aspect_and_leaves_bars() {
        // 1x2 的竖图贴到 16x8 画布：等比缩放后宽 4、高 8，左右留黑。
        let img = RgbaImage::from_pixel(1, 2, image::Rgba([0, 255, 0, 255]));
        let mut c = Canvas::filled(16, 8, (0, 0, 0));
        draw_image_to_canvas(&mut c, &img, ScaleMode::Fit);
        assert_eq!(c.get_pixel(0, 4), (0, 0, 0), "左边缘应留黑");
        assert_eq!(c.get_pixel(8, 4), (0, 255, 0), "中间应有内容");
    }

    #[test]
    fn transparent_pixels_are_skipped() {
        let img = RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 0]));
        let mut c = Canvas::filled(4, 4, (0, 0, 0));
        paste_rgba(&mut c, &img, 0, 0);
        assert_eq!(c.get_pixel(0, 0), (0, 0, 0), "全透明像素不该覆盖底色");
    }

    #[test]
    fn rgb565_bytes_decode() {
        // 纯红 0xF800，小端字节 [0x00, 0xF8]。
        let data = [0x00u8, 0xF8];
        let img = rgba_from_rgb565_bytes(1, 1, &data).expect("数据够长");
        let px = img.get_pixel(0, 0);
        assert_eq!(px[0], 255);
        assert_eq!(px[1], 0);
        assert_eq!(px[2], 0);
        assert!(
            rgba_from_rgb565_bytes(2, 2, &data).is_none(),
            "数据不足应返回 None"
        );
    }
}

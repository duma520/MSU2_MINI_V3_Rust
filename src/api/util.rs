//! API 层的小工具：base64、图片解码/缩放、PNG 编码。
//!
//! Python 版直接用 numpy + PIL；Rust 这边用 `image` crate + `base64`。

use base64::Engine;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 单个请求正文上限（8MB）：整帧 RGB888 只有 38.4KB，base64 图片也远小于此。
/// 防止恶意/失控客户端用超大 Content-Length 把本进程内存撑爆。
pub const MAX_BODY: usize = 8 * 1024 * 1024;

/// 请求头总大小上限（64KB）。
pub const MAX_HEAD: usize = 64 * 1024;

/// TCP 命令行单行上限（4MB）。
pub const MAX_TCP_LINE: usize = 4 * 1024 * 1024;

/// 同时处理的 API 连接数上限（HTTP/TCP/Webhook 各自独立计数）。
pub const MAX_CONCURRENT_CONNS: usize = 64;

/// 简单的计数信号量：限制同时存活的连接线程数，避免被连接风暴拖垮。
pub struct Slots {
    in_use: Mutex<usize>,
    cv: Condvar,
}

/// 持有期内的连接名额，drop 时归还。
pub struct SlotPermit<'a> {
    slots: &'a Slots,
}

impl Drop for SlotPermit<'_> {
    fn drop(&mut self) {
        let mut n = self
            .slots
            .in_use
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *n = n.saturating_sub(1);
        self.slots.cv.notify_one();
    }
}

impl Slots {
    pub fn new() -> Self {
        Self {
            in_use: Mutex::new(0),
            cv: Condvar::new(),
        }
    }

    /// 在 `timeout` 内拿一个名额；拿不到返回 None（调用方直接关掉连接）。
    pub fn acquire_timeout(&'static self, timeout: Duration) -> Option<SlotPermit<'static>> {
        let deadline = Instant::now() + timeout;
        let mut n = self.in_use.lock().unwrap_or_else(|p| p.into_inner());
        while *n >= MAX_CONCURRENT_CONNS {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (g, res) = self
                .cv
                .wait_timeout(n, deadline - now)
                .unwrap_or_else(|p| p.into_inner());
            n = g;
            if res.timed_out() && *n >= MAX_CONCURRENT_CONNS {
                return None;
            }
        }
        *n += 1;
        Some(SlotPermit { slots: self })
    }
}

static HTTP_SLOTS: OnceLock<Slots> = OnceLock::new();
static TCP_SLOTS: OnceLock<Slots> = OnceLock::new();
static WEBHOOK_SLOTS: OnceLock<Slots> = OnceLock::new();

/// HTTP 连接名额池。
pub fn http_slots() -> &'static Slots {
    HTTP_SLOTS.get_or_init(Slots::new)
}

/// TCP 命令口连接名额池。
pub fn tcp_slots() -> &'static Slots {
    TCP_SLOTS.get_or_init(Slots::new)
}

/// Webhook 接收端连接名额池。
pub fn webhook_slots() -> &'static Slots {
    WEBHOOK_SLOTS.get_or_init(Slots::new)
}

/// 标准 base64 编码（无换行）。
pub fn b64_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// 标准 base64 解码。宽松模式：允许缺 padding、允许 URL-safe 字母表。
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    // 先按标准表试，失败再试 URL-safe（外部程序有时传 -_ 版本）。
    if let Ok(v) = base64::engine::general_purpose::STANDARD.decode(&cleaned) {
        return Some(v);
    }
    // 去掉 padding 后用 NO_PAD 引擎解：外部程序给的 URL-safe 串常常省略 `=`，
    // 而带 padding 要求的标准引擎会因此直接报错。
    let unpadded = cleaned.trim_end_matches('=');
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(unpadded)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(unpadded))
        .ok()
}

/// 从图片字节读出宽高（不解码整图，省内存）。
pub fn image_size(raw: &[u8]) -> Option<(u32, u32)> {
    let r = image::ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    r.into_dimensions().ok()
}

/// 图片字节 → RGB888 原始字节（行优先，每像素 3 字节）。
pub fn image_to_rgb888(raw: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(raw).ok()?.to_rgb8();
    Some(img.into_raw())
}

/// RGB888 原始字节 → PNG 的 base64（`/api/screenshot` 用）。
pub fn rgb888_to_png_base64(rgb: &[u8]) -> Result<String, String> {
    rgb888_to_png_base64_ex(rgb, crate::config::SHOW_WIDTH, crate::config::SHOW_HEIGHT)
}

/// 指定宽高的 RGB888 原始字节 → PNG 的 base64（竖屏预览 80×160 时用）。
pub fn rgb888_to_png_base64_ex(rgb: &[u8], w: u32, h: u32) -> Result<String, String> {
    if w == 0 || h == 0 {
        return Err("图像尺寸无效".to_string());
    }
    let need = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| "图像尺寸过大".to_string())?;
    if rgb.len() < need {
        return Err("帧数据长度不足".to_string());
    }
    let buf = image::RgbImage::from_raw(
        w,
        h,
        rgb[..need].to_vec(),
    )
    .ok_or_else(|| "帧数据无法组装成图像".to_string())?;

    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    image::DynamicImage::ImageRgb8(buf)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败：{e}"))?;
    Ok(b64_encode(&out))
}

/// 十六进制颜色解析，容错：`#rgb` / `#rrggbb` / 无 # / 非法值回退白色。
pub fn parse_color(s: &str) -> (u8, u8, u8) {
    let t = s.trim().trim_start_matches('#');
    if t.len() == 3 {
        let mut it = t.chars();
        let r = it.next().and_then(|c| c.to_digit(16)).unwrap_or(15) as u8;
        let g = it.next().and_then(|c| c.to_digit(16)).unwrap_or(15) as u8;
        let b = it.next().and_then(|c| c.to_digit(16)).unwrap_or(15) as u8;
        return (r * 17, g * 17, b * 17);
    }
    if t.len() >= 6 {
        let r = u8::from_str_radix(&t[0..2], 16).unwrap_or(255);
        let g = u8::from_str_radix(&t[2..4], 16).unwrap_or(255);
        let b = u8::from_str_radix(&t[4..6], 16).unwrap_or(255);
        return (r, g, b);
    }
    (255, 255, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        let data = b"hello MSU2";
        let enc = b64_encode(data);
        assert_eq!(b64_decode(&enc).unwrap(), data);
    }

    #[test]
    fn base64_decode_tolerates_whitespace_and_url_safe() {
        assert!(b64_decode("aGVs\nbG8=").is_some());
        // URL-safe 变体（+ / 换成 - _）
        let url_safe = base64::engine::general_purpose::URL_SAFE.encode([0xfb, 0xff]);
        assert!(b64_decode(&url_safe).is_some());
    }

    #[test]
    fn parse_color_variants() {
        assert_eq!(parse_color("#ff0000"), (255, 0, 0));
        assert_eq!(parse_color("00ff00"), (0, 255, 0));
        assert_eq!(parse_color("#f00"), (255, 0, 0));
        assert_eq!(parse_color("nonsense"), (255, 255, 255));
    }

    #[test]
    fn png_encode_rejects_short_frame() {
        assert!(rgb888_to_png_base64(&[0u8; 10]).is_err());
    }

    #[test]
    fn png_encode_accepts_full_frame() {
        let rgb = vec![128u8; (crate::config::SHOW_WIDTH * crate::config::SHOW_HEIGHT * 3) as usize];
        let s = rgb888_to_png_base64(&rgb).unwrap();
        assert!(!s.is_empty());
        // PNG 魔数 base64 前缀固定是 iVBORw0KGgo
        assert!(s.starts_with("iVBORw0KGgo"));
    }

    #[test]
    fn png_encode_portrait_dims() {
        // 80×160 = 横屏一倍的像素数，但形状是竖的；编码器必须按传入宽高组图。
        let rgb = vec![64u8; (crate::config::SHOW_HEIGHT * crate::config::SHOW_WIDTH * 3) as usize];
        let s = rgb888_to_png_base64_ex(&rgb, crate::config::SHOW_HEIGHT, crate::config::SHOW_WIDTH)
            .unwrap();
        let raw = b64_decode(&s).unwrap();
        assert_eq!(image_size(&raw), Some((80, 160)));
    }

    #[test]
    fn png_encode_ex_rejects_bad_dims() {
        assert!(rgb888_to_png_base64_ex(&[0u8; 10], 0, 10).is_err());
        assert!(rgb888_to_png_base64_ex(&[0u8; 10], 4, 4).is_err());
    }
}

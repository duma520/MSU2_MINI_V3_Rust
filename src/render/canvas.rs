//! RGB565 画布：软件渲染的目标缓冲 + 基本图元。
//!
//! 为什么用 RGB565 而不是 RGBA8888：设备原生就是 RGB565，最终要按
//! `x_size * y_size * 2` 字节发给 LCD。全程用 565 直接省掉最后一步转换，
//! 而且 160x80 的画布只有 25600 字节，随便克隆都不心疼。
//!
//! 坐标系：左上角 (0,0)，x 向右、y 向下，与设备一致。

use crate::config::color::Rgb;

/// 画布：`w * h` 个 RGB565 像素，按**小端**字节序存（`LCD_Set_Size` 期望的顺序）。
#[derive(Clone, Debug)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    /// 每个像素 2 字节，小端：`[lo, hi]`。
    pub data: Vec<u8>,
}

impl Canvas {
    /// 新建全黑画布。
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0u8; (width * height * 2) as usize],
        }
    }

    /// 新建并填满指定颜色。
    pub fn filled(width: u32, height: u32, color: Rgb) -> Self {
        let mut c = Self::new(width, height);
        c.fill(color);
        c
    }

    /// 颜色 → 小端 565 字节对。
    #[inline]
    pub fn color_bytes(color: Rgb) -> [u8; 2] {
        let v = crate::config::color::rgb_to_565(color);
        [(v & 0xFF) as u8, (v >> 8) as u8]
    }

    /// 是否在画布内。
    #[inline]
    pub fn inside(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && (x as u32) < self.width && (y as u32) < self.height
    }

    /// 写单个像素（越界安全，自动裁剪）。
    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, color: Rgb) {
        if !self.inside(x, y) {
            return;
        }
        let idx = ((y as u32 * self.width + x as u32) * 2) as usize;
        let b = Self::color_bytes(color);
        self.data[idx] = b[0];
        self.data[idx + 1] = b[1];
    }

    /// 读单个像素（越界返回黑色）。
    #[inline]
    pub fn get_pixel(&self, x: i32, y: i32) -> Rgb {
        if !self.inside(x, y) {
            return (0, 0, 0);
        }
        let idx = ((y as u32 * self.width + x as u32) * 2) as usize;
        let v = (self.data[idx] as u16) | ((self.data[idx + 1] as u16) << 8);
        rgb565_to_rgb(v)
    }

    /// 整屏填色（直接覆写字节，比逐像素快得多）。
    pub fn fill(&mut self, color: Rgb) {
        let b = Self::color_bytes(color);
        for px in self.data.chunks_exact_mut(2) {
            px[0] = b[0];
            px[1] = b[1];
        }
    }

    /// 填充矩形（含边界裁剪）。
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
        if w <= 0 || h <= 0 {
            return;
        }
        // 参数是「宽/高」不是「右下角坐标」：矩形覆盖 x..=x+w-1、y..=y+h-1。
        // （早期这里写成 x+w，导致每个矩形右侧/下侧都多出一列一行；PIL 的
        // `draw.rectangle([x0,y0,x1,y1])` 是闭区间，所以调用方传 w=x1-x0+1。）
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w - 1).min(self.width as i32 - 1);
        let y1 = (y + h - 1).min(self.height as i32 - 1);
        if x1 < x0 || y1 < y0 {
            return;
        }
        let b = Self::color_bytes(color);
        for yy in y0..=y1 {
            let row_start = ((yy as u32 * self.width) as usize) * 2;
            for xx in x0..=x1 {
                let idx = row_start + xx as usize * 2;
                self.data[idx] = b[0];
                self.data[idx + 1] = b[1];
            }
        }
    }

    /// 画 1 像素宽的矩形边框。
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.fill_rect(x, y, w, 1, color);
        self.fill_rect(x, y + h - 1, w, 1, color);
        self.fill_rect(x, y, 1, h, color);
        self.fill_rect(x + w - 1, y, 1, h, color);
    }

    /// Bresenham 直线。
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgb) {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let (mut x, mut y) = (x0, y0);
        loop {
            self.set_pixel(x, y, color);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    /// 实心圆。
    pub fn filled_circle(&mut self, cx: i32, cy: i32, r: i32, color: Rgb) {
        if r <= 0 {
            return;
        }
        for dy in -r..=r {
            // 半宽 = sqrt(r^2 - dy^2)，用整数近似避免浮点。
            let rem = r * r - dy * dy;
            if rem < 0 {
                continue;
            }
            let half = (rem as f64).sqrt() as i32;
            self.fill_rect(cx - half, cy + dy, half * 2 + 1, 1, color);
        }
    }

    /// 圆环（进度环/表盘用）。
    pub fn ring(&mut self, cx: i32, cy: i32, r: i32, thickness: i32, color: Rgb) {
        let t = thickness.max(1);
        let inner = (r - t).max(0);
        for dy in -r..=r {
            let rem = r * r - dy * dy;
            if rem < 0 {
                continue;
            }
            let half = (rem as f64).sqrt() as i32;
            // 环带：外半径 half、内半径 inner_half 之间。
            let rem_in = inner * inner - dy * dy;
            let half_in = if rem_in > 0 {
                (rem_in as f64).sqrt() as i32
            } else {
                -1
            };
            if half_in < 0 {
                self.fill_rect(cx - half, cy + dy, half * 2 + 1, 1, color);
            } else {
                self.fill_rect(cx - half, cy + dy, half - half_in, 1, color);
                self.fill_rect(cx + half_in + 1, cy + dy, half - half_in, 1, color);
            }
        }
    }

    /// 圆弧进度（从 12 点方向顺时针画 `ratio` 比例，0.0~1.0）。
    pub fn arc(&mut self, cx: i32, cy: i32, r: i32, thickness: i32, ratio: f64, color: Rgb) {
        let ratio = ratio.clamp(0.0, 1.0);
        if ratio <= 0.0 {
            return;
        }
        let steps = ((std::f64::consts::TAU * r as f64) as i32).max(24);
        let total = (steps as f64 * ratio) as i32;
        for i in 0..=total {
            let ang = -std::f64::consts::FRAC_PI_2 + (i as f64 / steps as f64) * std::f64::consts::TAU;
            let x = cx as f64 + ang.cos() * r as f64;
            let y = cy as f64 + ang.sin() * r as f64;
            self.filled_circle(x.round() as i32, y.round() as i32, thickness.max(1) / 2 + 1, color);
        }
    }

    /// 垂直渐变填充（背景装饰用）。
    pub fn vertical_gradient(&mut self, x: i32, y: i32, w: i32, h: i32, top: Rgb, bottom: Rgb) {
        if h <= 0 || w <= 0 {
            return;
        }
        for i in 0..h {
            let t = i as f64 / (h - 1).max(1) as f64;
            let c = (
                (top.0 as f64 + (bottom.0 as f64 - top.0 as f64) * t).round() as u8,
                (top.1 as f64 + (bottom.1 as f64 - top.1 as f64) * t).round() as u8,
                (top.2 as f64 + (bottom.2 as f64 - top.2 as f64) * t).round() as u8,
            );
            self.fill_rect(x, y + i, w, 1, c);
        }
    }

    /// 把另一张画布贴到这个画布的 (dx, dy) 处，`alpha_blend=false` 时直接覆盖。
    pub fn blit(&mut self, src: &Canvas, dx: i32, dy: i32) {
        for sy in 0..src.height as i32 {
            let ty = dy + sy;
            if ty < 0 || ty >= self.height as i32 {
                continue;
            }
            for sx in 0..src.width as i32 {
                let tx = dx + sx;
                if tx < 0 || tx >= self.width as i32 {
                    continue;
                }
                let sidx = ((sy as u32 * src.width + sx as u32) * 2) as usize;
                let tidx = ((ty as u32 * self.width + tx as u32) * 2) as usize;
                self.data[tidx] = src.data[sidx];
                self.data[tidx + 1] = src.data[sidx + 1];
            }
        }
    }

    /// 水平线（快捷方式，条形图/分隔线高频使用）。
    #[inline]
    pub fn hline(&mut self, x: i32, y: i32, w: i32, color: Rgb) {
        self.fill_rect(x, y, w, 1, color);
    }

    /// 垂直线。
    #[inline]
    pub fn vline(&mut self, x: i32, y: i32, h: i32, color: Rgb) {
        self.fill_rect(x, y, 1, h, color);
    }

    /// 原始字节视图（直接交给 `lcd_screen_fast_payload`）。
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }
}

/// RGB565 → RGB888（读回像素/截图用）。
pub fn rgb565_to_rgb(v: u16) -> Rgb {
    let r = ((v >> 11) & 0x1F) as u32;
    let g = ((v >> 5) & 0x3F) as u32;
    let b = (v & 0x1F) as u32;
    (
        ((r * 255 + 15) / 31) as u8,
        ((g * 255 + 31) / 63) as u8,
        ((b * 255 + 15) / 31) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_size_and_fill() {
        let c = Canvas::filled(160, 80, (255, 0, 0));
        assert_eq!(c.data.len(), 160 * 80 * 2);
        assert_eq!(c.get_pixel(0, 0), (255, 0, 0));
        assert_eq!(c.get_pixel(159, 79), (255, 0, 0));
    }

    #[test]
    fn pixel_out_of_bounds_is_safe() {
        let mut c = Canvas::new(10, 10);
        c.set_pixel(-5, -5, (255, 255, 255));
        c.set_pixel(100, 100, (255, 255, 255));
        assert_eq!(c.get_pixel(-1, -1), (0, 0, 0));
        assert_eq!(c.get_pixel(999, 999), (0, 0, 0));
    }

    #[test]
    fn rect_clipped_at_edges() {
        let mut c = Canvas::new(10, 10);
        c.fill_rect(-5, -5, 10, 10, (255, 255, 255));
        // 只有右下 5x5 被画到。
        assert_eq!(c.get_pixel(0, 0), (255, 255, 255));
        assert_eq!(c.get_pixel(4, 4), (255, 255, 255));
        assert_eq!(c.get_pixel(5, 5), (0, 0, 0));
    }

    #[test]
    fn line_draws_endpoints() {
        let mut c = Canvas::new(20, 20);
        c.line(0, 0, 19, 19, (255, 255, 255));
        assert_eq!(c.get_pixel(0, 0), (255, 255, 255));
        assert_eq!(c.get_pixel(19, 19), (255, 255, 255));
        assert_eq!(c.get_pixel(10, 10), (255, 255, 255));
    }

    #[test]
    fn circle_and_ring_are_symmetric() {
        let mut c = Canvas::new(40, 40);
        c.filled_circle(20, 20, 8, (255, 255, 255));
        // 圆心与左右对称点。
        assert_eq!(c.get_pixel(20, 20), (255, 255, 255));
        assert_eq!(c.get_pixel(12, 20), (255, 255, 255));
        assert_eq!(c.get_pixel(28, 20), (255, 255, 255));
        assert_eq!(c.get_pixel(20, 12), (255, 255, 255));
        // 圆外。
        assert_eq!(c.get_pixel(20, 5), (0, 0, 0));
    }

    #[test]
    fn rgb565_roundtrip_is_close() {
        for c in [(255u8, 0u8, 0u8), (0, 255, 0), (0, 0, 255), (255, 255, 255), (0, 0, 0)] {
            let back = rgb565_to_rgb(crate::config::color::rgb_to_565(c));
            // 565 精度丢失：每通道误差不应超过 8。
            assert!(
                (back.0 as i32 - c.0 as i32).abs() <= 8
                    && (back.1 as i32 - c.1 as i32).abs() <= 4
                    && (back.2 as i32 - c.2 as i32).abs() <= 8,
                "{c:?} -> {back:?}"
            );
        }
    }

    #[test]
    fn blit_clips_correctly() {
        let mut dst = Canvas::new(10, 10);
        let src = Canvas::filled(4, 4, (0, 255, 0));
        dst.blit(&src, 8, 8);
        // 只有 2x2 落在目标内。
        assert_eq!(dst.get_pixel(8, 8), (0, 255, 0));
        assert_eq!(dst.get_pixel(9, 9), (0, 255, 0));
        assert_eq!(dst.get_pixel(7, 7), (0, 0, 0));
    }

    #[test]
    fn ring_leaves_center_empty() {
        let mut c = Canvas::new(40, 40);
        c.ring(20, 20, 10, 2, (255, 255, 255));
        assert_eq!(c.get_pixel(20, 20), (0, 0, 0), "圆环中心应为空");
        assert_eq!(c.get_pixel(20, 10), (255, 255, 255), "环上应有色");
    }
}

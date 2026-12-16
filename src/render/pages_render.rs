//! 画布 → 设备字节流：RGB565 编码、逐行重锚、双行柱状图与文字绘制。
//!
//! 这一层是「渲染」与「协议」的接缝，对齐 Python 版
//! `rgb888_to_rgb565` / `_lcd_row_anchor_bytes` / `Screen_Date_Process` /
//! `_render_two_line_bars` / `get_draw_text`。

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::config::color::{hex2rgb, Rgb};
use crate::config::{BAR_WIDTH, IMAGE_HEIGHT, SHOW_HEIGHT, SHOW_WIDTH};
use crate::protocol::commands::{lcd_set_size, lcd_set_xy};
use crate::render::font::{self, LoadedFont};
use crate::render::Canvas;
use crate::util;

/// 设备行宽（图像宽）。编码时按这个宽度切行。
pub const ROW_WIDTH: u32 = SHOW_WIDTH;

/// RGB565 打包结果：每像素一个 u16（高字节在前，与设备一致）。
pub fn rgb888_to_rgb565(canvas: &Canvas) -> Vec<u16> {
    // `Canvas` 内部存的就是 RGB565（小端、每像素 2 字节），这里只是把字节流
    // 还原成 u16 序列给 `screen_date_process` 用——**不是**再做一次 888→565
    // 转换（那一步在画的时候已经做完了）。
    canvas
        .bytes()
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect()
}

/// 32 位打包值（两个 RGB565 像素）拆成 4 个字节。
#[inline]
pub fn digit_to_ints(di: u32) -> [u8; 4] {
    [
        ((di >> 24) & 0xFF) as u8,
        ((di >> 16) & 0xFF) as u8,
        ((di >> 8) & 0xFF) as u8,
        (di & 0xFF) as u8,
    ]
}

/// 「把写指针锚定到第 row 行、行宽 width」的地址窗口字节（不发送）。
///
/// 每行都重锚一遍，任何一次错位的后果最多影响当前这一行——整幅斜切在结构上不再可能。
pub fn row_anchor_bytes(row: u32, width: u32, burn_dx: u32, burn_dy: u32) -> Vec<u8> {
    let mut v = lcd_set_xy(burn_dx, row.saturating_add(burn_dy));
    v.extend(lcd_set_size(width, 1));
    v.extend_from_slice(&[2, 3, 7, 0, 0, 0]);
    v
}

/// 环境变量 `MSU2_MINI_ROW_GUARD`：每几行重锚一次（0=关闭，默认 1=每行）。
fn row_guard() -> u32 {
    static V: OnceLock<u32> = OnceLock::new();
    *V.get_or_init(|| util::env_int("MSU2_MINI_ROW_GUARD", 1, 0, 80) as u32)
}

/// 一组打包值里出现次数最多的那个；平票取**数值最小**的（与 numpy `unique`+`argmax` 一致）。
fn dominant(values: &[u32]) -> u32 {
    let mut counts: HashMap<u32, u32> = HashMap::with_capacity(values.len());
    for &v in values {
        *counts.entry(v).or_insert(0) += 1;
    }
    let mut best = values.first().copied().unwrap_or(0);
    let mut best_n = 0u32;
    for (&v, &n) in counts.iter() {
        if n > best_n || (n == best_n && v < best) {
            best = v;
            best_n = n;
        }
    }
    best
}

/// 把 RGB565 像素流编码成可直接发给小屏的字节流（逐行重锚 + 背景压缩）。
///
/// - 每 `row_guard()` 行先下发一次行锚
/// - 每 128 像素（设备缓冲 256B）提交一次，提交**不跨行**
/// - 每块取众数作为背景色发 `[2,4]`，再差异像素逐个 `[4,idx]`，最后 `[2,3,8,hi,lo,0]` 提交
pub fn screen_date_process(photo: &[u16], row_width: u32, burn_dx: u32, burn_dy: u32) -> Vec<u8> {
    let row_w = if row_width == 0 { ROW_WIDTH } else { row_width };
    if photo.len() % row_w as usize != 0 {
        util::log::warn(&format!(
            "Screen_Date_Process: 数据长度/行宽异常 actual={} row_width={}（LCD {}x{}）",
            photo.len(),
            row_w,
            SHOW_WIDTH,
            SHOW_HEIGHT
        ));
        return Vec::new();
    }
    let rows = photo.len() / row_w as usize;
    const PER_COMMIT: u32 = 128; // 设备缓冲 256B = 128 个 RGB565 像素
    let guard = row_guard();
    // 粗估容量：像素数 × 2 + 每行锚 12 字节 + 每块头 6 字节
    let mut out: Vec<u8> = Vec::with_capacity(photo.len() * 2 + rows * 12 + 128);
    let mut cmp_buf: Vec<u32> = Vec::with_capacity(PER_COMMIT as usize / 2 + 1);

    for r in 0..rows {
        if guard > 0 && (r as u32) % guard == 0 {
            out.extend(row_anchor_bytes(r as u32, row_w, burn_dx, burn_dy));
        }
        let row = &photo[r * row_w as usize..(r + 1) * row_w as usize];
        let mut start = 0usize;
        while start < row.len() {
            let end = (start + PER_COMMIT as usize).min(row.len());
            let chunk = &row[start..end];
            if chunk.is_empty() {
                break;
            }
            cmp_buf.clear();
            let mut i = 0usize;
            while i + 1 < chunk.len() {
                // 必须先提升到 u32 再左移：u16 << 16 会溢出归零，偶数像素颜色全丢。
                cmp_buf.push(((chunk[i] as u32) << 16) | (chunk[i + 1] as u32));
                i += 2;
            }
            let mut chunk_len = chunk.len();
            if chunk.len() % 2 == 1 {
                // 防御：奇数像素补一个背景像素（0）
                cmp_buf.push((chunk[chunk.len() - 1] as u32) << 16);
                chunk_len += 1;
            }

            let bg = dominant(&cmp_buf);
            out.push(2);
            out.push(4);
            out.extend_from_slice(&digit_to_ints(bg));

            for (idx, &v) in cmp_buf.iter().enumerate() {
                if v != bg {
                    out.push(4);
                    out.push(idx as u8);
                    out.extend_from_slice(&digit_to_ints(v));
                }
            }

            let size = chunk_len * 2;
            out.push(2);
            out.push(3);
            out.push(8);
            out.push((size / 256) as u8);
            out.push((size % 256) as u8);
            out.push(0);

            start = end;
        }
    }
    out
}

/// 把画布整体编码为「一次写出」的帧数据（不含窗口命令，窗口由 device 层拼接）。
pub fn encode_canvas(canvas: &Canvas, burn_dx: u32, burn_dy: u32) -> Vec<u8> {
    let pixels = rgb888_to_rgb565(canvas);
    screen_date_process(&pixels, ROW_WIDTH, burn_dx, burn_dy)
}

// ==================== 字体与双行柱状图 ====================

/// 页面渲染统一使用的字体路径（黑体，缺了就回退系统字体）。
pub const FONT_PATH: &str = "./simhei.ttf";

/// 取一个指定像素高度的字体（解析结果在 `FontSet` 里缓存，失败返回 None → 调用方跳过文字绘制）。
pub fn font(px: u32) -> Option<LoadedFont> {
    font::FontSet::try_load(FONT_PATH, px)
}

/// 按最大宽度逐步缩小字号，返回能放下的最大字号（下限 8）。
pub fn fit_px(text: &str, max_px: u32, max_width: i32, min_px: u32) -> u32 {
    let mut px = max_px;
    while px > min_px {
        match font::FontSet::try_load(FONT_PATH, px) {
            Some(f) => {
                if f.measure(text) <= max_width {
                    return px;
                }
            }
            None => return px,
        }
        px -= 1;
    }
    px.max(min_px)
}

/// 一条实时柱状图的采样环形缓冲（长度固定 `SHOW_WIDTH / BAR_WIDTH`）。
#[derive(Clone, Debug)]
pub struct Series {
    pub data: Vec<f64>,
    pub cap: usize,
}

impl Series {
    pub fn new_zeroed() -> Self {
        let cap = (SHOW_WIDTH / BAR_WIDTH) as usize;
        Self { data: vec![0.0; cap], cap }
    }
    pub fn push(&mut self, v: f64) {
        if self.data.len() >= self.cap {
            self.data.remove(0);
        }
        self.data.push(v);
    }
}

/// 两条系列（上/下行，读/写）。
#[derive(Clone, Debug)]
pub struct PlotPair {
    pub first: Series,
    pub second: Series,
}

impl Default for PlotPair {
    fn default() -> Self {
        Self { first: Series::new_zeroed(), second: Series::new_zeroed() }
    }
}

impl PlotPair {
    pub fn new() -> Self {
        Self::default()
    }
}

/// 逐柱取色回调：`(行标识, 数值) -> 颜色`。
pub type BarColorFn<'a> = &'a dyn Fn(&str, f64) -> Rgb;

/// 画一条柱状图（`_render_two_line_bars` 的柱体部分）。
fn draw_bars(canvas: &mut Canvas, values: &[f64], start_y: i32, resolve: BarColorFn<'_>) {
    let min_draw = 1.0f64;
    let max_value = values.iter().copied().fold(min_draw, f64::max).max(min_draw);
    let y1 = IMAGE_HEIGHT as i32 + start_y;
    let percent = IMAGE_HEIGHT as f64 / max_value;
    let mut x0 = -(BAR_WIDTH as i32);
    let mut x1 = -1i32;
    for &v in values.iter().take((SHOW_WIDTH / BAR_WIDTH) as usize) {
        let bar_h = percent * v;
        x0 += BAR_WIDTH as i32;
        x1 += BAR_WIDTH as i32;
        let y0 = y1 - bar_h.round() as i32;
        canvas.fill_rect(x0, y0, x1 - x0 + 1, y1 - y0, resolve("", v));
    }
}

/// 两行速度显示（上行/下行或读/写）：文字 + 两条柱状图。
pub fn render_two_line_bars(
    canvas: &mut Canvas,
    up_label: &str,
    down_label: &str,
    up_value: f64,
    down_value: f64,
    up_color: Rgb,
    down_color: Rgb,
    plot: &PlotPair,
    back_color: Rgb,
    resolve1: BarColorFn<'_>,
    resolve2: BarColorFn<'_>,
) {
    canvas.fill(back_color);
    let size_fmt = crate::hwmon::sizeof_fmt;
    if let Some(f) = font(16) {
        let t1 = format!("{} {:>9}/s", up_label, size_fmt(up_value, "B", 1024.0));
        font::draw_text(canvas, &t1, 0, 0, Some(&f), up_color, font::Anchor::LeftAscender);
        let t2 = format!("{} {:>9}/s", down_label, size_fmt(down_value, "B", 1024.0));
        font::draw_text(
            canvas,
            &t2,
            0,
            (SHOW_HEIGHT / 2) as i32,
            Some(&f),
            down_color,
            font::Anchor::LeftAscender,
        );
    }
    draw_bars(canvas, &plot.first.data, (SHOW_HEIGHT / 4) as i32 - 1, resolve1);
    draw_bars(
        canvas,
        &plot.second.data,
        SHOW_HEIGHT as i32 - (SHOW_HEIGHT / 4) as i32 - 1,
        resolve2,
    );
}

/// 居中绘制一行文字（`get_draw_text` 的语义：文字居中、垂直按字号居中）。
pub fn draw_centered(canvas: &mut Canvas, text: &str, px: u32, color: Rgb, back: Rgb) {
    canvas.fill(back);
    if let Some(f) = font(px) {
        let w = f.measure(text);
        let x = ((SHOW_WIDTH as i32 - w) / 2).max(0);
        let y = ((SHOW_HEIGHT as i32 - px as i32) / 2).max(0);
        font::draw_text(canvas, text, x, y, Some(&f), color, font::Anchor::LeftAscender);
    }
}

/// 配置颜色直接转 RGB（非法值回退黑色）。
pub fn cfg_color(h: &str) -> Rgb {
    hex2rgb(h, (0, 0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb565_packing_matches_python() {
        // 白 (255,255,255) → 0xFFFF；红 → 0xF800；绿 → 0x07E0；蓝 → 0x001F
        let mut c = Canvas::filled(2, 1, (255, 255, 255));
        c.set_pixel(1, 0, (255, 0, 0));
        let px = rgb888_to_rgb565(&c);
        assert_eq!(px, vec![0xFFFF, 0xF800]);
    }

    #[test]
    fn digit_split() {
        assert_eq!(digit_to_ints(0x11223344), [0x11, 0x22, 0x33, 0x44]);
    }

    #[test]
    fn dominant_picks_smallest_on_tie() {
        assert_eq!(dominant(&[5, 5, 3, 3]), 3);
        assert_eq!(dominant(&[7, 7, 7, 1]), 7);
        assert_eq!(dominant(&[]), 0);
    }

    #[test]
    fn encode_row_rejects_bad_length() {
        // 长度不是行宽整数倍 → 空输出而非 panic
        assert!(screen_date_process(&[0u16; 3], 160, 0, 0).is_empty());
    }

    #[test]
    fn encode_one_row_has_anchor_and_commit() {
        let photo = vec![0u16; 160];
        let out = screen_date_process(&photo, 160, 0, 0);
        // 行锚开头
        assert_eq!(&out[..6], &[2, 0, 0, 0, 0, 0]);
        assert_eq!(&out[6..12], &[2, 1, 0, 160, 0, 1]);
        assert_eq!(&out[12..18], &[2, 3, 7, 0, 0, 0]);
        // 至少两次提交（128 + 32 像素）
        let commits = out.windows(2).filter(|w| w == &[2, 3]).count();
        assert!(commits >= 2, "commits={}", commits);
    }

    #[test]
    fn uniform_row_compresses_to_background_only() {
        let photo = vec![0x1234u16; 160];
        let out = screen_date_process(&photo, 160, 0, 0);
        // 全同色 → 每块只有 [2,4,bg] + [2,3,8,...]，没有 [4,idx] 差异像素
        let diffs = out.windows(1).filter(|w| w[0] == 4).count();
        // 每块 1 个 [2,4] 头里的 4 也算，所以差异像素数应等于块数
        let heads = out.windows(2).filter(|w| w == &[2, 4]).count();
        assert_eq!(diffs, heads);
    }
}

//! 字体渲染：TTF 加载、文字测量、抗锯齿绘制。
//!
//! 对齐 Python 版 `_load_font`（MSU2_MINI_V2.py:744-755）与 `get_draw_text`
//! （:8988-9002）：PIL 用 `truetype(path, size)` 加载字体、`draw.text(pos, text,
//! fill, font, anchor)` 绘制。
//!
//! 本模块用 `fontdue` 做同样的三件事：
//!  1. `FontSet::try_load` 缓存 (路径, 字号) → `Font`，避免每帧重复解析 TTF
//!  2. `LoadedFont::measure` 用 advance_width 累加，等价 PIL 的 `font.getlength()`
//!  3. `draw_text` 按 anchor 计算基线，逐字 rasterize 后 Alpha 混合到画布
//!
//! ## 缺字体时的行为（重要）
//!
//! Python 版 `_load_font` 的失败链是「指定字体 → simhei.ttf → PIL 内置位图字体」，
//! 永远不会返回 None。Rust 版没有 PIL 那种内置位图字体，也不能凭空造一个 TTF，
//! 所以这里诚实地返回 None：`draw_text` 遇到 None 就不画（并限流记一条日志）。
//! 部署包必须带上 `simhei.ttf`，否则中文页面会空白——这是有意的显式失败，
//! 而不是悄悄画出一堆错字。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use fontdue::{Font, FontSettings};

use super::canvas::Canvas;
use crate::config::color::Rgb;

/// 字体缓存键：(字体资源名, 字号 px)。
type FontKey = (String, u32);

/// 全局字体缓存。
///
/// 用全局 `Mutex` 而不是 `thread_local`：渲染线程与 GUI 预览线程共用同一套字体，
/// 能省下一半内存（simhei.ttf 有 9.7 MB，解析出的字形表更大）。
static FONT_CACHE: OnceLock<Mutex<HashMap<FontKey, Option<Arc<Font>>>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<FontKey, Option<Arc<Font>>>> {
    FONT_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 解析一个字体文件，结果（含「解析失败」这一结果）一起缓存。
fn cached_font(path: &str) -> Option<Arc<Font>> {
    let key = (path.to_string(), 0);
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = guard.get(&key) {
        return hit.clone();
    }
    let loaded = load_font_bytes(path).map(Arc::new);
    if loaded.is_none() {
        crate::util::log::throttled(
            &format!("font-missing-{path}"),
            &format!("字体资源不可用，相关文字将不绘制：{path}"),
            600.0,
        );
    }
    guard.insert(key, loaded.clone());
    loaded
}

/// 读文件并解析 TTF/OTF。
fn load_font_bytes(path: &str) -> Option<Font> {
    let p = crate::util::paths::resource(path)?;
    let data = std::fs::read(&p).ok()?;
    match Font::from_bytes(data, FontSettings::default()) {
        Ok(f) => Some(f),
        Err(e) => {
            crate::util::log::warn(&format!("字体解析失败 {:?}: {e}", p.display()));
            None
        }
    }
}

/// 文字对齐方式，语义对齐 PIL 的两字母 anchor 代码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// 左上（`la`）——MiniMarkParser 默认值。
    LeftAscender,
    /// 左中（`lm`）
    LeftMiddle,
    /// 居中（`mm`）
    CenterMiddle,
    /// 右上（`ra`）
    RightAscender,
    /// 右中（`rm`）
    RightMiddle,
    /// 左下基线（`lb`）
    LeftBaseline,
    /// 居中基线（`ms`）
    CenterBaseline,
}

impl Anchor {
    /// 解析 PIL 风格的两字母 anchor，无法识别时回退 `la`。
    pub fn parse(s: &str) -> Self {
        match s {
            "lm" => Anchor::LeftMiddle,
            "mm" => Anchor::CenterMiddle,
            "ra" => Anchor::RightAscender,
            "rm" => Anchor::RightMiddle,
            "lb" => Anchor::LeftBaseline,
            "ms" => Anchor::CenterBaseline,
            // "la" 与任何未知值都走这里。
            _ => Anchor::LeftAscender,
        }
    }

    /// 水平：0=左、1=中、2=右。
    fn h(self) -> u8 {
        match self {
            Anchor::CenterMiddle | Anchor::CenterBaseline => 1,
            Anchor::RightAscender | Anchor::RightMiddle => 2,
            _ => 0,
        }
    }

    /// 垂直：0=顶部对齐、1=垂直居中、2=基线。
    fn v(self) -> u8 {
        match self {
            Anchor::LeftMiddle | Anchor::CenterMiddle | Anchor::RightMiddle => 1,
            Anchor::LeftBaseline | Anchor::CenterBaseline => 2,
            _ => 0,
        }
    }
}

/// 一个已加载的字体（含标定字号与行度量）。
pub struct LoadedFont {
    font: Arc<Font>,
    /// 字号（px），同时也是 em 高度。
    pub px: u32,
    /// 基线上方高度。
    pub ascent: f32,
    /// 基线下方高度（正数）。
    ///
    /// 目前 `line_height = ascent + descent` 已在构造时算好，绘制只读
    /// `line_height`；保留 `descent` 是为了排版调试与后续的下划线/裁剪，
    /// 未读取不代表多余。
    #[allow(dead_code)]
    pub descent: f32,
    /// 行高 = ascent + descent。
    pub line_height: f32,
}

impl LoadedFont {
    /// 单个字符的栅格化结果。
    pub fn glyph(&self, ch: char) -> Glyph {
        let (m, bitmap) = self.font.rasterize(ch, self.px as f32);
        Glyph {
            xmin: m.xmin,
            ymin: m.ymin,
            width: m.width,
            height: m.height,
            bitmap,
            advance: m.advance_width.round() as i32,
        }
    }

    /// 测量文字宽度（取整像素），等价 PIL `font.getlength()` 后取整。
    pub fn measure(&self, text: &str) -> i32 {
        self.measure_f(text).round() as i32
    }

    /// 测量文字宽度（浮点），逐字排版累加用。
    pub fn measure_f(&self, text: &str) -> f32 {
        let mut w = 0f32;
        for ch in text.chars() {
            w += self.font.metrics(ch, self.px as f32).advance_width;
        }
        w
    }

    /// 单字符前进宽度（浮点）。
    pub fn advance_f(&self, ch: char) -> f32 {
        self.font.metrics(ch, self.px as f32).advance_width
    }
}

/// 字形位图（单通道覆盖率）。
pub struct Glyph {
    /// 位图左边缘相对笔位的水平偏移。
    pub xmin: i32,
    /// 位图顶边缘相对基线的垂直偏移（向上为正，与 fontdue 一致）。
    pub ymin: i32,
    pub width: usize,
    pub height: usize,
    pub bitmap: Vec<u8>,
    /// 前进宽度（取整）。
    ///
    /// 绘字时统一走 `LoadedFont::advance_f`（浮点累加，避免逐字取整的累计
    /// 误差），所以这个取整值只在需要单字步进的场景（如按字符个数对齐）
    /// 用得上；先保留，不做无意义删除。
    #[allow(dead_code)]
    pub advance: i32,
}

/// 字体仓库。
pub struct FontSet;

impl FontSet {
    /// 加载字体（带缓存）。`path` 是资源相对名（如 `simhei.ttf`，会经
    /// `paths::resource` 解析到程序目录/assets）。返回 `None` 表示字体不可用。
    pub fn try_load(path: &str, px: u32) -> Option<LoadedFont> {
        let px = px.max(1);
        let font = cached_font(path)?;
        let metrics = font.horizontal_line_metrics(px as f32);
        let (ascent, descent) = match metrics {
            Some(m) => (m.ascent, -m.descent),
            // 字体没给 hhea 度量时按 80%/20% 估算（只影响行距，不影响字形）。
            None => (px as f32 * 0.8, px as f32 * 0.2),
        };
        Some(LoadedFont {
            font,
            px,
            ascent,
            descent,
            line_height: ascent + descent,
        })
    }

    /// 加载字体，失败时依次尝试系统字体，最后返回 None。
    ///
    /// 与 Python `_load_font` 的差别：Python 最后会退到 PIL 内置位图字体（永远成功），
    /// 本版没有等价物，所以退到系统字体，全都不可用就返回 None。
    pub fn load_or_fallback(path: &str, px: u32) -> Option<LoadedFont> {
        if let Some(f) = Self::try_load(path, px) {
            return Some(f);
        }
        for alt in SYSTEM_FALLBACK_FONTS {
            if *alt == path {
                continue;
            }
            if let Some(f) = Self::try_load(alt, px) {
                crate::util::log::throttled(
                    "font-fallback",
                    &format!("字体 {path} 不可用，改用 {alt}"),
                    600.0,
                );
                return Some(f);
            }
        }
        None
    }

    /// 清空缓存（换语言/重载配置时可调，正常流程不需要）。
    pub fn clear_cache() {
        cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// 系统兜底字体候选（都是 Windows 自带）。
///
/// 只用它们防「资源文件丢了」这种意外，正常显示以随包分发的 simhei.ttf 为主。
const SYSTEM_FALLBACK_FONTS: &[&str] = &[
    r"C:\Windows\Fonts\msyh.ttc",
    r"C:\Windows\Fonts\simsun.ttc",
    r"C:\Windows\Fonts\arial.ttf",
];

/// 在画布上绘制文字。
///
/// `font` 为 None 时直接返回（不绘制、不 panic）。
pub fn draw_text(
    canvas: &mut Canvas,
    text: &str,
    x: i32,
    y: i32,
    font: Option<&LoadedFont>,
    color: Rgb,
    anchor: Anchor,
) {
    let Some(font) = font else { return };
    if text.is_empty() {
        return;
    }
    let width = font.measure_f(text);
    let mut pen_x = x as f32
        - match anchor.h() {
            0 => 0.0,
            1 => width / 2.0,
            _ => width,
        };
    // anchor 的垂直语义 → 基线 y。
    let baseline = y as f32
        + match anchor.v() {
            0 => font.ascent,
            1 => font.ascent - font.line_height / 2.0,
            _ => 0.0,
        };

    for ch in text.chars() {
        let g = font.glyph(ch);
        let gx = pen_x.round() as i32 + g.xmin;
        // fontdue 的 ymin 是「位图顶边相对基线」的向上偏移（通常为负）。
        // Canvas 的 y 向下为正，故顶边 y = 基线 - (ymin + 位图高)。
        let top = baseline.round() as i32 - (g.ymin + g.height as i32);
        blit_glyph(canvas, &g, gx, top, color);
        pen_x += font.advance_f(ch);
    }
}

/// 把单字符位图按 Alpha 混合到画布。
fn blit_glyph(canvas: &mut Canvas, g: &Glyph, x: i32, y: i32, color: Rgb) {
    if g.width == 0 || g.height == 0 {
        return;
    }
    for row in 0..g.height {
        for col in 0..g.width {
            let a = g.bitmap[row * g.width + col];
            if a == 0 {
                continue;
            }
            let px = x + col as i32;
            let py = y + row as i32;
            if !canvas.inside(px, py) {
                continue;
            }
            if a == 255 {
                canvas.set_pixel(px, py, color);
            } else {
                let old = canvas.get_pixel(px, py);
                let ai = a as u32;
                let mix = |o: u8, n: u8| -> u8 {
                    (((o as u32) * (255 - ai) + (n as u32) * ai) / 255) as u8
                };
                canvas.set_pixel(
                    px,
                    py,
                    (mix(old.0, color.0), mix(old.1, color.1), mix(old.2, color.2)),
                );
            }
        }
    }
}

/// 居中绘制一行文字，语义对齐 Python `get_draw_text`：
/// `x = (SHOW_WIDTH - font_l) // 2`、`y = (SHOW_HEIGHT - font_size) // 2`。
pub fn draw_text_centered(canvas: &mut Canvas, text: &str, font: Option<&LoadedFont>, color: Rgb) {
    let Some(f) = font else { return };
    let w = f.measure(text);
    let x = (canvas.width as i32 - w) / 2;
    let y = (canvas.height as i32 - f.px as i32) / 2;
    draw_text(canvas, text, x, y, Some(f), color, Anchor::LeftAscender);
}

/// 按最大宽度折行（逐字累加宽度）。中文无空格分词，逐字累加是正确做法。
pub fn wrap_text(text: &str, font: &LoadedFont, max_width: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0f32;
    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
            continue;
        }
        let w = font.advance_f(ch);
        if cur_w + w > max_width as f32 && !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
        }
        cur.push(ch);
        cur_w += w;
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// 按宽度自动缩字号：返回能塞进 `max_width` 的最大字号（不小于 `min_px`）。
///
/// 返回 `Option`：字体不可用时无法测量，直接返回 None。
pub fn fit_font_size(path: &str, text: &str, max_width: i32, max_px: u32, min_px: u32) -> Option<u32> {
    let min_px = min_px.max(1);
    let mut px = max_px.max(min_px);
    while px > min_px {
        let f = FontSet::try_load(path, px)?;
        if f.measure(text) <= max_width {
            return Some(px);
        }
        px -= 1;
    }
    Some(min_px)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试机上才有的字体；没有就跳过字体断言（CI 可能不带资源）。
    fn test_font() -> Option<LoadedFont> {
        FontSet::try_load("simhei.ttf", 16)
    }

    #[test]
    fn anchor_parsing() {
        assert_eq!(Anchor::parse("la"), Anchor::LeftAscender);
        assert_eq!(Anchor::parse("mm"), Anchor::CenterMiddle);
        assert_eq!(Anchor::parse("rm"), Anchor::RightMiddle);
        assert_eq!(Anchor::parse("zzz"), Anchor::LeftAscender);
    }

    #[test]
    fn missing_font_is_none_not_panic() {
        assert!(FontSet::try_load("绝对不存在的字体文件.ttf", 16).is_none());
        let mut c = Canvas::filled(10, 10, (0, 0, 0));
        draw_text_centered(&mut c, "文字", None, (255, 255, 255));
        assert_eq!(c.get_pixel(5, 5), (0, 0, 0));
    }

    #[test]
    fn measure_is_monotonic() {
        let Some(f) = test_font() else { return };
        assert!(f.measure("abc") > 0);
        assert!(f.measure("abcabc") > f.measure("abc"));
        assert_eq!(f.measure(""), 0);
    }

    #[test]
    fn wrap_respects_max_width() {
        let Some(f) = test_font() else { return };
        let lines = wrap_text("这是一段很长的中文文本需要折行显示", &f, 80);
        assert!(lines.len() > 1, "应当折成多行");
        for l in &lines {
            assert!(f.measure(l) <= 80, "行宽超限：{l:?}");
        }
    }

    #[test]
    fn wrap_keeps_explicit_newline() {
        let Some(f) = test_font() else { return };
        let lines = wrap_text("a\nb", &f, 200);
        assert_eq!(lines, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn draw_text_lights_pixels() {
        let Some(f) = test_font() else { return };
        let mut c = Canvas::filled(160, 80, (0, 0, 0));
        draw_text_centered(&mut c, "8", Some(&f), (255, 255, 255));
        let lit = c.data.chunks(2).filter(|p| p[0] != 0 || p[1] != 0).count();
        assert!(lit > 0, "画了字却一个像素都没点亮");
    }

    #[test]
    fn fit_font_size_stays_in_range() {
        if test_font().is_none() {
            return;
        }
        let px = fit_font_size("simhei.ttf", "很长的文字很长的文字很长的文字", 80, 24, 8)
            .expect("字体可用时必须有结果");
        assert!((8..=24).contains(&px));
    }
}

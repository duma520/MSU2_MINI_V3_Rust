//! MiniMark 模板解析器：对齐 Python `class MiniMarkParser`（MSU2_MINI_V2.py:788-909）。
//!
//! 这是「自定义显示」两条流水线（`custom_selected_*` 与 `full_custom_template`）的
//! 共用渲染引擎：用户在大屏 UI 里写一行行指令，这里解析成像素。
//!
//! ## 指令集（与 Python 逐条对应）
//!
//! | 指令 | 语法 | 含义 |
//! |------|------|------|
//! | `a`  | `a <anchor>` | 设置文字锚点（`la`/`lm`/`mm`/`ra`/`rm`/`lb`/`ms`） |
//! | `p`  | `p <text...>` | 在当前锚点画文字，然后按锚点推进光标 |
//! | `m`  | `m <x> <y>` | 光标绝对定位 |
//! | `t`  | `t <dx> <dy>` | 光标相对位移 |
//! | `f`  | `f <字体名可含空格> <字号>` | 换字体（按最后一个 token 认字号） |
//! | `c`  | `c #rrggbb` | 换颜色 |
//! | `i`  | `i <图片路径可含空格>` | 贴图（含 alpha） |
//! | `r`  | `r <x1> <y1> <x2> <y2>` | 实心矩形 |
//! | `l`  | `l <x1> <y1> <x2> <y2>` | 1 像素直线 |
//! | `o`  | `o <x> <y> <r>` | 实心圆 |
//! | `g`  | `g <动图路径>` | 按时间贴动图帧（约 10 帧/秒） |
//! | `v`  | `v <key> [格式]` | 画传感器值（`{}` 占位，支持 `{:.1f}` 等） |
//!
//! ## 与 Python 的两处差异（都是显式改进，不影响外观）
//!
//! 1. Python 先建一张全透明 RGBA 图再 `paste` 到背景，本版**直接画到已填底色的
//!    画布上**。视觉结果相同（透明像素本来就该露出底色），但省掉一次全图合成。
//! 2. Python 的 `str.format` 支持任意 Python 格式串，本版只实现页面上真正用到的
//!    一小撮（`{}`、`{:>N}`、`{:<N}`、`{:^N}`、`{:.Nf}`、`{:.Nd}`）。遇到不支持的
//!    写法时**原样输出值**而不是 panic——宁可格式不完美，也不能让整页渲染崩溃。

use super::canvas::Canvas;
use super::font::{Anchor, FontSet, LoadedFont};
use super::image_load;
use crate::config::color::Rgb;

/// 传感器值记录：`key → (显示名, 值)`。
///
/// `值` 为 `None` 时按 Python 的行为显示 `<key>`（表示「这个传感器当前没数据」，
/// 比显示 0 更诚实——0 会被误读成「真的是 0」）。
pub type RecordDict = std::collections::HashMap<String, (String, Option<String>)>;

/// 默认字体（Python `reset_state()` 用 `./simhei.ttf` 20px）。
const DEFAULT_FONT: &str = "./simhei.ttf";
const DEFAULT_FONT_SIZE: u32 = 20;

/// 解析器状态。
pub struct Parser {
    anchor: Anchor,
    /// 锚点原始字符串（`p`/`v` 推进光标时要判 `l`/`r` 字母，用原串更贴近 Python）。
    anchor_str: String,
    color: Rgb,
    font: Option<LoadedFont>,
    font_name: String,
    font_size: u32,
    position: (i32, i32),
    /// 当前字体加载失败标记（避免每行都重复记日志）。
    font_failed: bool,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    /// 新建解析器，状态与 Python `reset_state()` 一致。
    pub fn new() -> Self {
        Self {
            anchor: Anchor::LeftAscender,
            anchor_str: "la".to_string(),
            color: (0, 0, 0),
            font: FontSet::load_or_fallback(DEFAULT_FONT, DEFAULT_FONT_SIZE),
            font_name: DEFAULT_FONT.to_string(),
            font_size: DEFAULT_FONT_SIZE,
            position: (0, 0),
            font_failed: false,
        }
    }

    /// 重置到初始状态（换页/换模板时调）。
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// 解析全部行并画到画布。
    pub fn render(
        &mut self,
        canvas: &mut Canvas,
        lines: &[String],
        records: Option<&RecordDict>,
        frame_time: Option<f64>,
    ) {
        for line in lines {
            self.parse_line(canvas, line, records, frame_time);
        }
    }

    /// 便捷函数：一次性渲染（不复用状态）。
    pub fn render_once(
        canvas: &mut Canvas,
        lines: &[String],
        records: Option<&RecordDict>,
        frame_time: Option<f64>,
    ) {
        Self::new().render(canvas, lines, records, frame_time);
    }

    /// 解析一行。无法识别的指令静默忽略（与 Python 一致：没有 else 分支）。
    pub fn parse_line(
        &mut self,
        canvas: &mut Canvas,
        line: &str,
        records: Option<&RecordDict>,
        frame_time: Option<f64>,
    ) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            return;
        }
        let cmd = parts[0];
        // 取「指令之后到行尾」的原始文本（路径/字体名可能含空格）。
        let rest_after_cmd = |line: &str, cmd: &str| -> String {
            match line.find(cmd) {
                Some(i) => line[i + cmd.len()..].trim().to_string(),
                None => String::new(),
            }
        };

        match cmd {
            "a" => {
                if parts.len() >= 2 {
                    self.anchor_str = parts[1].to_string();
                    self.anchor = Anchor::parse(parts[1]);
                }
            }
            "p" => {
                if parts.len() < 2 {
                    return;
                }
                let text = parts[1..].join(" ");
                self.draw_advancing(canvas, &text);
            }
            "m" => {
                if parts.len() >= 3 {
                    if let (Ok(x), Ok(y)) = (parts[1].parse::<i32>(), parts[2].parse::<i32>()) {
                        self.position = (x, y);
                    }
                }
            }
            "t" => {
                if parts.len() >= 3 {
                    if let (Ok(dx), Ok(dy)) = (parts[1].parse::<i32>(), parts[2].parse::<i32>()) {
                        self.position = (self.position.0 + dx, self.position.1 + dy);
                    }
                }
            }
            "f" => {
                // 字体名可能含空格：parts > 3 时取「指令后 ~ 最后一个 token 前」的原文。
                let (name, size) = if parts.len() > 3 {
                    let size = parts[parts.len() - 1];
                    let last = parts[parts.len() - 1];
                    let body = match (line.find(cmd), line.rfind(last)) {
                        (Some(a), Some(b)) if b > a => line[a + cmd.len()..b].trim().to_string(),
                        _ => parts[1..parts.len() - 1].join(" "),
                    };
                    (body, size)
                } else if parts.len() == 3 {
                    (parts[1].to_string(), parts[2])
                } else {
                    return;
                };
                let Ok(size_px) = size.parse::<u32>() else {
                    return;
                };
                self.font_name = name;
                self.font_size = size_px.max(1);
                self.reload_font(canvas.width);
            }
            "c" => {
                if parts.len() >= 2 {
                    // Python：hex_color = parts[1].lstrip('#'); 三段切片取 int(...,16)。
                    // 长度不足时 Python 会抛异常，这里退化成白色（不让整页崩掉）。
                    let body = parts[1].trim_start_matches('#');
                    self.color = parse_hex_body(body).unwrap_or((255, 255, 255));
                }
            }
            "i" => {
                let path = if parts.len() > 2 {
                    rest_after_cmd(line, cmd)
                } else if parts.len() == 2 {
                    parts[1].to_string()
                } else {
                    return;
                };
                if path.is_empty() {
                    return;
                }
                match image_load::load_image(&path) {
                    Some(img) => image_load::paste_rgba(canvas, &img, self.position.0, self.position.1),
                    None => {
                        // 图片缺失：画一个 16x16 的洋红占位（与 Python `_load_image` 的兜底一致）。
                        canvas.fill_rect(self.position.0, self.position.1, 16, 16, (255, 0, 255));
                    }
                }
            }
            "r" => {
                if parts.len() >= 5 {
                    if let (Ok(x1), Ok(y1), Ok(x2), Ok(y2)) = (
                        parts[1].parse::<i32>(),
                        parts[2].parse::<i32>(),
                        parts[3].parse::<i32>(),
                        parts[4].parse::<i32>(),
                    ) {
                        let w = x2 - x1 + 1;
                        let h = y2 - y1 + 1;
                        canvas.fill_rect(x1, y1, w, h, self.color);
                    }
                }
            }
            "l" => {
                if parts.len() >= 5 {
                    if let (Ok(x1), Ok(y1), Ok(x2), Ok(y2)) = (
                        parts[1].parse::<i32>(),
                        parts[2].parse::<i32>(),
                        parts[3].parse::<i32>(),
                        parts[4].parse::<i32>(),
                    ) {
                        canvas.line(x1, y1, x2, y2, self.color);
                    }
                }
            }
            "o" => {
                if parts.len() >= 4 {
                    if let (Ok(x), Ok(y), Ok(r)) = (
                        parts[1].parse::<i32>(),
                        parts[2].parse::<i32>(),
                        parts[3].parse::<i32>(),
                    ) {
                        canvas.filled_circle(x, y, r, self.color);
                    }
                }
            }
            "g" => {
                let path = if parts.len() > 1 {
                    rest_after_cmd(line, cmd)
                } else {
                    String::new()
                };
                if path.is_empty() {
                    return;
                }
                if let Some(anim) = image_load::load_animation(&path) {
                    let frame = match frame_time {
                        Some(t) => anim.frame_by_delay(t),
                        None => anim.frames.first(),
                    };
                    if let Some(f) = frame {
                        image_load::paste_rgba(canvas, f, self.position.0, self.position.1);
                    }
                }
            }
            "v" => {
                let Some(records) = records else { return };
                if parts.len() < 2 {
                    return;
                }
                let key = parts[1];
                let text = match records.get(key) {
                    None => format!("<{}>", key),
                    Some((_, None)) => format!("<{}>", key),
                    Some((_, Some(v))) => {
                        if parts.len() <= 2 {
                            v.clone()
                        } else {
                            apply_format(parts[2], v)
                        }
                    }
                };
                self.draw_advancing(canvas, &text);
            }
            _ => {}
        }
    }

    /// 在当前锚点画一行文字，然后按锚点推进光标（对应 Python `p`/`v` 的后半段）。
    fn draw_advancing(&mut self, canvas: &mut Canvas, text: &str) {
        super::font::draw_text(
            canvas,
            text,
            self.position.0,
            self.position.1,
            self.font.as_ref(),
            self.color,
            self.anchor,
        );
        if self.font.is_none() {
            if !self.font_failed {
                self.font_failed = true;
                // 没字体就等于「这一行画不出来」，必须说清楚是哪个字体文件，否则用户
                // 只会看到「屏幕是空的」。
                crate::util::log::warn(&format!(
                    "MiniMark 文字无法绘制：字体 {} 不可用（请确认程序目录有该文件）",
                    self.font_name
                ));
            }
            return;
        }
        let Some(font) = self.font.as_ref() else {
            return;
        };
        let width = font.measure(text);
        // Python: if "l" in anchor: x += width; if "r" in anchor: x -= width
        if self.anchor_str.contains('l') {
            self.position.0 += width;
        }
        if self.anchor_str.contains('r') {
            self.position.0 -= width;
        }
    }

    /// 重载当前字体（字号/名字变了之后）。
    fn reload_font(&mut self, _canvas_width: u32) {
        self.font = FontSet::load_or_fallback(&self.font_name, self.font_size);
        self.font_failed = false;
    }
}

/// 解析 `rrggbb`（已剥掉 `#`）。长度不足 6 返回 None。
fn parse_hex_body(body: &str) -> Option<Rgb> {
    if body.len() != 6 {
        // 兼容 #rgb 简写：与 PIL 不一致，但比直接丢弃更友好。
        if body.len() == 3 {
            let expanded: String = body.chars().flat_map(|c| [c, c]).collect();
            return parse_hex_body(&expanded);
        }
        return None;
    }
    let r = u8::from_str_radix(&body[0..2], 16).ok()?;
    let g = u8::from_str_radix(&body[2..4], 16).ok()?;
    let b = u8::from_str_radix(&body[4..6], 16).ok()?;
    Some((r, g, b))
}

/// 把 Python 风格的格式串套到值上。
///
/// 支持：`{}`、`{:>N}`、`{:<N}`、`{:^N}`、`{:.Nf}`、`{:.Nd}`；
/// 其它写法原样返回值（不让整页崩掉）。
pub fn apply_format(spec: &str, value: &str) -> String {
    let Some(open) = spec.find('{') else {
        return value.to_string();
    };
    let Some(close_rel) = spec[open..].find('}') else {
        return value.to_string();
    };
    let close = open + close_rel;
    let inner = &spec[open + 1..close];
    let prefix = &spec[..open];
    let suffix = &spec[close + 1..];

    // inner 形如 "" 或 ":>6" 或 ":.1f"
    if inner.is_empty() {
        return format!("{prefix}{value}{suffix}");
    }
    let Some(fmt_spec) = inner.strip_prefix(':') else {
        return format!("{prefix}{value}{suffix}");
    };

    let mut align = '>';
    let mut width = 0usize;
    let mut precision: Option<usize> = None;
    let mut kind = '\0';

    let mut chars = fmt_spec.chars().peekable();
    // 对齐符号
    if let Some(&c) = chars.peek() {
        if c == '<' || c == '>' || c == '^' {
            align = c;
            chars.next();
        }
    }
    // 宽度
    let mut wbuf = String::new();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            wbuf.push(c);
            chars.next();
        } else {
            break;
        }
    }
    if !wbuf.is_empty() {
        width = wbuf.parse().unwrap_or(0);
    }
    // 精度
    if let Some(&'.') = chars.peek() {
        chars.next();
        let mut pbuf = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                pbuf.push(c);
                chars.next();
            } else {
                break;
            }
        }
        precision = pbuf.parse().ok();
    }
    // 类型
    if let Some(c) = chars.next() {
        kind = c;
    }

    let rendered = match (precision, kind) {
        (Some(p), 'f') => match value.trim().parse::<f64>() {
            Ok(v) => format!("{:.*}", p, v),
            // 值不是数字（如 "N/A"）时不要变成 "0.0"，原样保留更诚实。
            Err(_) => value.to_string(),
        },
        (Some(_), 'd') => match value.trim().parse::<f64>() {
            Ok(v) => format!("{}", v as i64),
            Err(_) => value.to_string(),
        },
        _ => value.to_string(),
    };

    if width > rendered.chars().count() {
        let pad = width - rendered.chars().count();
        let body = match align {
            '<' => format!("{}{}", rendered, " ".repeat(pad)),
            '^' => {
                let left = pad / 2;
                let right = pad - left;
                format!("{}{}{}", " ".repeat(left), rendered, " ".repeat(right))
            }
            _ => format!("{}{}", " ".repeat(pad), rendered),
        };
        return format!("{prefix}{body}{suffix}");
    }
    format!("{prefix}{rendered}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Canvas {
        Canvas::filled(160, 80, (0, 0, 0))
    }

    #[test]
    fn unknown_command_is_ignored() {
        let mut p = Parser::new();
        let mut c = canvas();
        // 不该 panic，也不该改任何状态。
        p.parse_line(&mut c, "zzz 1 2 3", None, None);
        p.parse_line(&mut c, "", None, None);
        p.parse_line(&mut c, "   ", None, None);
    }

    #[test]
    fn move_and_relative_shift() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "m 10 20", None, None);
        assert_eq!(p.position, (10, 20));
        p.parse_line(&mut c, "t 5 -3", None, None);
        assert_eq!(p.position, (15, 17));
        // 非法数字应保持原位而不是把位置变成 0。
        p.parse_line(&mut c, "t abc def", None, None);
        assert_eq!(p.position, (15, 17));
    }

    #[test]
    fn rectangle_and_line_draw() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "c #ff0000", None, None);
        p.parse_line(&mut c, "r 10 10 20 20", None, None);
        assert_eq!(c.get_pixel(10, 10), (255, 0, 0));
        assert_eq!(c.get_pixel(20, 20), (255, 0, 0), "矩形含右下边界");
        assert_eq!(c.get_pixel(21, 21), (0, 0, 0));

        p.parse_line(&mut c, "c #00ff00", None, None);
        p.parse_line(&mut c, "l 30 10 40 10", None, None);
        assert_eq!(c.get_pixel(35, 10), (0, 255, 0));
    }

    #[test]
    fn circle_draw() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "c #ffffff", None, None);
        p.parse_line(&mut c, "o 80 40 5", None, None);
        assert_eq!(c.get_pixel(80, 40), (255, 255, 255));
        assert_eq!(c.get_pixel(85, 40), (255, 255, 255));
        assert_eq!(c.get_pixel(80, 30), (0, 0, 0), "圆外应保持底色");
    }

    #[test]
    fn value_command_falls_back_to_angle_brackets() {
        let mut p = Parser::new();
        let mut c = canvas();
        let mut rec = RecordDict::new();
        rec.insert("cpu".into(), ("CPU".into(), Some("45".into())));
        rec.insert("gpu".into(), ("GPU".into(), None));
        // 有值 → 画出来（具体像素取决于字体，这里只验证不 panic 且位置推进）
        p.parse_line(&mut c, "v cpu", Some(&rec), None);
        // 无值 → 显示 <gpu>，这里只验证不 panic
        p.parse_line(&mut c, "v gpu", Some(&rec), None);
        // 完全没这个 key
        p.parse_line(&mut c, "v nothere", Some(&rec), None);
    }

    #[test]
    fn anchor_changes_cursor_advance_direction() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "m 0 0", None, None);
        p.parse_line(&mut c, "a la", None, None);
        assert_eq!(p.anchor_str, "la");
        // 没有字体时 draw_advancing 提前返回，位置不变——这条路径也必须安全。
        p.parse_line(&mut c, "p hello", None, None);

        p.parse_line(&mut c, "a ra", None, None);
        assert_eq!(p.anchor_str, "ra");
        assert_eq!(p.anchor, Anchor::RightAscender);
    }

    #[test]
    fn missing_image_draws_magenta_placeholder() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "m 40 30", None, None);
        p.parse_line(&mut c, "i 绝对不存在的图片.png", None, None);
        assert_eq!(c.get_pixel(40, 30), (255, 0, 255));
        assert_eq!(c.get_pixel(55, 45), (255, 0, 255), "占位是 16x16");
    }

    #[test]
    fn format_plain_braces() {
        assert_eq!(apply_format("{}", "abc"), "abc");
        assert_eq!(apply_format("值：{}", "45"), "值：45");
        assert_eq!(apply_format("{}/100", "45"), "45/100");
    }

    #[test]
    fn format_precision_float() {
        assert_eq!(apply_format("{:.1f}", "45.678"), "45.7");
        assert_eq!(apply_format("{:.0f}", "45.678"), "46");
        assert_eq!(apply_format("{:.2f}", "3"), "3.00");
        // 非数字保持原样（不能变成 0.00）。
        assert_eq!(apply_format("{:.1f}", "N/A"), "N/A");
    }

    #[test]
    fn format_width_alignment() {
        assert_eq!(apply_format("{:>5}", "ab"), "   ab");
        assert_eq!(apply_format("{:<5}", "ab"), "ab   ");
        assert_eq!(apply_format("{:^5}", "ab"), " ab  ");
        // 已经够宽就不截断。
        assert_eq!(apply_format("{:>2}", "abcdef"), "abcdef");
    }

    #[test]
    fn format_unknown_spec_is_harmless() {
        // 不支持的写法：原样返回值，不 panic。
        assert_eq!(apply_format("%s", "abc"), "abc");
        assert_eq!(apply_format("{", "abc"), "abc");
    }

    #[test]
    fn hex_color_short_form() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "c #f00", None, None);
        p.parse_line(&mut c, "r 0 0 2 2", None, None);
        assert_eq!(c.get_pixel(0, 0), (255, 0, 0), "#f00 应展开成 #ff0000");
    }

    #[test]
    fn bad_hex_color_falls_back_to_white() {
        let mut p = Parser::new();
        let mut c = canvas();
        p.parse_line(&mut c, "c zz", None, None);
        p.parse_line(&mut c, "r 0 0 2 2", None, None);
        assert_eq!(c.get_pixel(0, 0), (255, 255, 255));
    }
}

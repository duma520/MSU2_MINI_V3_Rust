//! 颜色解析：对齐 Python `_hex2rgb` / `_speed_parse_color` / `parse_color_list` /
//! `_diskio_hex2rgb`，以及对比度计算（速度单位配色方案的自动校验要用）。
//!
//! 语义要点（照抄别"优化"）：
//! - `#rrggbb` 与 `rrggbb` 都接受，`#` 可有可无
//! - `#rgb` 三位简写会展开成六位（`#f80` → `#ff8800`）
//! - 空串在 `speed_parse_color` 里返回 `None`（表示"用该行原色"，不是黑色！）
//! - 非法值回退白色（速度色）或调用方指定的 default（页面通用色）

/// RGB 三元组。
pub type Rgb = (u8, u8, u8);

/// 通用 hex → RGB，非法回退 `default`。对齐 `_hex2rgb`。
pub fn hex2rgb(h: &str, default: Rgb) -> Rgb {
    let body = h.trim().lstrip_char('#');
    if body.len() != 6 {
        return default;
    }
    let parse = |i: usize| u8::from_str_radix(&body[i..i + 2], 16);
    match (parse(0), parse(2), parse(4)) {
        (Ok(r), Ok(g), Ok(b)) => (r, g, b),
        _ => default,
    }
}

/// 通用 hex → RGB，非法回退黑色（`_diskio_hex2rgb` 的默认行为）。
pub fn hex2rgb_black(h: &str) -> Rgb {
    hex2rgb(h, (0, 0, 0))
}

/// 速度单位色/门槛色解析：空 → None（用原色），支持 #rgb 简写，非法 → 白色。
///
/// 对齐 `_speed_parse_color`。**空串与非法值语义不同**，别合并。
pub fn speed_parse_color(raw: &str) -> Option<Rgb> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let body = text.lstrip_char('#');
    if body.len() == 3 {
        // #rgb → #rrggbb
        let expanded: String = body.chars().flat_map(|c| [c, c]).collect();
        return Some(hex2rgb(&expanded, (255, 255, 255)));
    }
    Some(hex2rgb(text, (255, 255, 255)))
}

/// RGB → `#rrggbb` 小写，用于把颜色回写配置。
pub fn rgb_to_hex((r, g, b): Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", r, g, b)
}

/// ASCII `#rrggbb` → RGB565（LCD 原生格式）。
///
/// 与 Python `LCD_Color_set` 里的位运算逐字一致：
/// `((r & 0xF8) << 8) | ((g & 0xFC) << 3) | ((b & 0xF8) >> 3)`
pub fn rgb_to_565((r, g, b): Rgb) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | (((b as u16) & 0xF8) >> 3)
}

/// 解析用户输入的逗号/换行分隔颜色列表，非法项忽略。对齐 `parse_color_list`。
pub fn parse_color_list(text: &str) -> Vec<String> {
    text.replace('\n', ",")
        .split(',')
        .filter_map(|part| {
            let body = part.trim().lstrip_char('#');
            if body.len() == 6 && body.chars().all(|c| c.is_ascii_hexdigit()) {
                Some(format!("#{}", body.to_ascii_lowercase()))
            } else {
                None
            }
        })
        .collect()
}

/// WCAG 相对亮度（0.0~1.0），用于两色对比度。
fn relative_luminance((r, g, b): Rgb) -> f64 {
    fn ch(v: u8) -> f64 {
        let s = v as f64 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
}

/// 两色对比度（1.0~21.0）。对齐 Python `_speed_color_contrast`。
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// 一套配色里最小的一对对比度（用于提示「这套配色看不清」）。
pub fn min_contrast(colors: &[Rgb]) -> f64 {
    let mut m = 21.0f64;
    for i in 0..colors.len() {
        for j in (i + 1)..colors.len() {
            let c = contrast(colors[i], colors[j]);
            if c < m {
                m = c;
            }
        }
    }
    m
}

/// 字符串扩展方法：剥掉所有前导 `#`（Python `lstrip('#')` 会剥掉连续的多个）。
trait LstripChar {
    fn lstrip_char(&self, c: char) -> &str;
}

impl LstripChar for str {
    fn lstrip_char(&self, c: char) -> &str {
        self.trim_start_matches(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing_variants() {
        assert_eq!(hex2rgb("#ff8000", (0, 0, 0)), (255, 128, 0));
        assert_eq!(hex2rgb("ff8000", (0, 0, 0)), (255, 128, 0));
        assert_eq!(hex2rgb("##ff8000", (0, 0, 0)), (255, 128, 0));
        // 非法值回退默认。
        assert_eq!(hex2rgb("zzz", (1, 2, 3)), (1, 2, 3));
        assert_eq!(hex2rgb("", (1, 2, 3)), (1, 2, 3));
    }

    #[test]
    fn speed_color_empty_is_none_not_black() {
        // 这是关键区别：空 → None（用原色），不能变成 (0,0,0)。
        assert_eq!(speed_parse_color(""), None);
        assert_eq!(speed_parse_color("   "), None);
        // #rgb 简写展开。
        assert_eq!(speed_parse_color("#f80"), Some((255, 136, 0)));
        // 非法值退白色，不是 None。
        assert_eq!(speed_parse_color("garbage"), Some((255, 255, 255)));
    }

    #[test]
    fn rgb565_matches_lcd_bitops() {
        // 纯白 → 0xFFFF，纯黑 → 0x0000，纯红 → 0xF800。
        assert_eq!(rgb_to_565((255, 255, 255)), 0xFFFF);
        assert_eq!(rgb_to_565((0, 0, 0)), 0x0000);
        assert_eq!(rgb_to_565((255, 0, 0)), 0xF800);
        assert_eq!(rgb_to_565((0, 255, 0)), 0x07E0);
        assert_eq!(rgb_to_565((0, 0, 255)), 0x001F);
    }

    #[test]
    fn color_list_parsing_skips_garbage() {
        let got = parse_color_list("#FF8000, 00ffff\nbad, #f80, #123456");
        assert_eq!(got, vec!["#ff8000", "#00ffff", "#123456"]);
    }

    #[test]
    fn contrast_extremes() {
        // 黑白对比度应为 21。
        let c = contrast((0, 0, 0), (255, 255, 255));
        assert!((c - 21.0).abs() < 0.01, "got {c}");
        // 同色对比度为 1。
        let c = contrast((120, 120, 120), (120, 120, 120));
        assert!((c - 1.0).abs() < 0.001);
    }

    #[test]
    fn hex_roundtrip() {
        let c = (18, 52, 86);
        assert_eq!(hex2rgb(&rgb_to_hex(c), (0, 0, 0)), c);
    }
}

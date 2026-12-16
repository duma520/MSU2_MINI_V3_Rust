//! 设备端颜色常量。RGB565 与 RGB888 两套，值与 Python 版 `device_protocol.json` 一致。
//!
//! Python 侧 `RED = 0xF800` 这类常量既用作 `color_use`（RGB565，发给设备），
//! 也偶尔参与 RGB888 运算，所以两套都提供、都叫同一个名字容易混淆。
//! 这里明确分成：
//! - `RGB565_*`：设备协议用的 16 位色（`lcd_color_set` / `LCD_Photo_wb` 的 FC）
//! - `RGB_*`：画布用的 24 位色
//!
//! 两套常量是**协议/规范的一部分**（值来自 `device_protocol.json`），
//! 即使当前编码路径只用到其中一部分，也必须完整保留：删一个色号就等于
//! 让后续维护者没法查「设备认的红色是多少」。
#![allow(dead_code)]

use super::color::Rgb;

// ---- RGB565（设备协议色）----
pub const RGB565_RED: u16 = 0xF800;
pub const RGB565_GREEN: u16 = 0x07E0;
pub const RGB565_BLUE: u16 = 0x001F;
pub const RGB565_WHITE: u16 = 0xFFFF;
pub const RGB565_BLACK: u16 = 0x0000;
pub const RGB565_YELLOW: u16 = 0xFFE0;
pub const RGB565_GRAY0: u16 = 0xEF7D;
pub const RGB565_GRAY1: u16 = 0x8410;
pub const RGB565_GRAY2: u16 = 0x4208;

/// Python 里的默认 `color_use`（系统监控页的字体色，红）。
pub const RED: u16 = RGB565_RED;

// ---- RGB888（画布色）----
pub const RGB_BLACK: Rgb = (0, 0, 0);
pub const RGB_WHITE: Rgb = (255, 255, 255);
pub const RGB_RED: Rgb = (255, 0, 0);
pub const RGB_GREEN: Rgb = (0, 255, 0);
pub const RGB_BLUE: Rgb = (0, 0, 255);
pub const RGB_YELLOW: Rgb = (255, 255, 0);
pub const RGB_GRAY: Rgb = (128, 128, 128);
pub const RGB_DARK_GRAY: Rgb = (60, 60, 60);
pub const RGB_MAGENTA: Rgb = (255, 0, 255);

/// Python `bar_colors[0]`：网络流量「经典」模式的柱 1 色。
pub const BAR_COLOR_SENT: Rgb = (235, 139, 139);
/// Python `bar_colors[1]`：网络流量「经典」模式的柱 2 色。
pub const BAR_COLOR_RECV: Rgb = (146, 212, 217);

/// 农历页硬编码的强调色（Python `show_lunar` 里的 `(255,200,0)`）。
pub const LUNAR_ACCENT: Rgb = (255, 200, 0);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::color::rgb_to_565;

    #[test]
    fn rgb565_constants_match_protocol_json() {
        assert_eq!(RED, 0xF800);
        assert_eq!(RGB565_GREEN, 0x07E0);
        assert_eq!(RGB565_GRAY1, 0x8410);
    }

    #[test]
    fn rgb888_maps_back_to_rgb565() {
        // 纯红在 565 里高位对齐
        assert_eq!(rgb_to_565(RGB_RED) & 0xF800, 0xF800);
        assert_eq!(rgb_to_565(RGB_GREEN) & 0x07E0, 0x07E0);
        assert_eq!(rgb_to_565(RGB_BLUE) & 0x001F, 0x001F);
        assert_eq!(rgb_to_565(RGB_WHITE), 0xFFFF);
        assert_eq!(rgb_to_565(RGB_BLACK), 0x0000);
    }
}

//! GB2312/GBK 编码辅助：设备汉字字库是 GB2312，画中文必须先转成两个字节。
//!
//! 为什么用 `encoding_rs` 而不是手写码表：GB2312 有 6763 个汉字，手抄码表
//! 只要错一个字节，屏幕上就会显示成别的字（而且很难一眼看出来）。`encoding_rs`
//! 是 Firefox 实际在用的编码库，GBK 表经过全面验证，比手写可靠得多。
//!
//! 局限（必须在调用方处理）：GB2312/GBK 只收录中日韩常用汉字，生僻字、繁体字
//! （部分）、emoji 都编不进去。这类字符返回 `None`，调用方自行决定显示什么。

use encoding_rs::GBK;

/// 一个字符的 GB2312 双字节码。
///
/// 返回 `None` 表示该字符无法用 GB2312/GBK 表示（或不是双字节汉字）。
pub fn gb2312_bytes(ch: char) -> Option<[u8; 2]> {
    if ch.is_ascii() {
        return None;
    }
    // 单字符编码：GBK 对汉字输出 2 字节。
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let (encoded, _, had_errors) = GBK.encode(s);
    if had_errors || encoded.len() != 2 {
        return None;
    }
    Some([encoded[0], encoded[1]])
}

/// 检查一段文本是否**全部**能用 GB2312 显示。
pub fn can_display(text: &str) -> bool {
    text.chars().all(|c| c.is_ascii() || gb2312_bytes(c).is_some())
}

/// 把字符串拆成「可显示单元」：ASCII 单字符 或 GB2312 双字节。
pub fn to_display_units(text: &str) -> Vec<DisplayUnit> {
    text.chars()
        .map(|ch| {
            if ch.is_ascii() {
                DisplayUnit::Ascii(ch as u8)
            } else {
                match gb2312_bytes(ch) {
                    Some(b) => DisplayUnit::Hanzi(b),
                    None => DisplayUnit::Unsupported(ch),
                }
            }
        })
        .collect()
}

/// 一个可显示单元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayUnit {
    /// ASCII 字符（0x20-0x7E），设备有 32x64 字模。
    Ascii(u8),
    /// GB2312 汉字，16x16 字模。
    Hanzi([u8; 2]),
    /// 设备无法显示的字符。
    Unsupported(char),
}

impl DisplayUnit {
    /// 该单元在 16x16 字模下的宽度：汉字 16px，ASCII 8px（半角）。
    pub fn width_16(&self) -> u32 {
        match self {
            DisplayUnit::Hanzi(_) => 16,
            DisplayUnit::Ascii(_) => 8,
            DisplayUnit::Unsupported(_) => 8,
        }
    }

    /// 用于日志/调试的字符表示。
    pub fn display_char(&self) -> char {
        match self {
            DisplayUnit::Ascii(b) => *b as char,
            DisplayUnit::Hanzi(_) => '中',
            DisplayUnit::Unsupported(c) => *c,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_is_not_hanzi() {
        assert_eq!(gb2312_bytes('A'), None);
        assert_eq!(gb2312_bytes(' '), None);
        // 全角符号也不是 ASCII，但能编码。
        assert!(gb2312_bytes('，').is_some());
    }

    #[test]
    fn known_hanzi_codes_are_correct() {
        // 「中」= D6D0，「文」= CEC4，「副」= B8B1，「屏」= C6C1。
        // 这些是 GB2312 的公开标准值（GB/T 2312-1980），可交叉验证。
        assert_eq!(gb2312_bytes('中'), Some([0xD6, 0xD0]));
        assert_eq!(gb2312_bytes('文'), Some([0xCE, 0xC4]));
        assert_eq!(gb2312_bytes('副'), Some([0xB8, 0xB1]));
        assert_eq!(gb2312_bytes('屏'), Some([0xC6, 0xC1]));
    }

    #[test]
    fn unsupported_char_is_marked() {
        // emoji 不在 GBK 里。
        assert_eq!(gb2312_bytes('😀'), None);
        let units = to_display_units("😀");
        assert!(matches!(units[0], DisplayUnit::Unsupported(_)));
    }

    #[test]
    fn ascii_mixed_with_hanzi() {
        let units = to_display_units("CPU温");
        assert_eq!(units[0], DisplayUnit::Ascii(b'C'));
        assert_eq!(units[1], DisplayUnit::Ascii(b'P'));
        assert_eq!(units[2], DisplayUnit::Ascii(b'U'));
        assert_eq!(units[3], DisplayUnit::Hanzi([0xCE, 0xC2]));
    }

    #[test]
    fn can_display_checker() {
        assert!(can_display("CPU 使用率 45%"));
        assert!(!can_display("温度😀"));
    }
}

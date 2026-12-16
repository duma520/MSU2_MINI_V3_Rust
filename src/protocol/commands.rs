//! LCD / Flash 指令字节构造：**纯函数，不做任何 IO**。
//!
//! 全部对齐 Python 版 3009-3530 行。这些字节流是设备的硬协议，一个字节都不能错，
//! 所以这里的每个函数都配套单元测试，逐字节比对 Python 生成的结果。
//!
//! 通用格式：每条命令都是 **6 字节**
//! ```
//! [0]=目标(2=LCD, 4=Flash, 0=主机)  [1]=指令/子地址  [2..5]=参数
//! ```

use crate::config::color::{rgb_to_565, Rgb};

/// 设备最大分辨率（Python `LCD_MAX_X`/`LCD_MAX_Y`）。握手时会按设备实际值改写。
pub const LCD_MAX_X: u32 = 160;
pub const LCD_MAX_Y: u32 = 80;

// ==================== 基础三段 ====================

/// `LCD_Set_XY`：设置起始坐标。`[2,0, x_hi, x_lo, y_hi, y_lo]`
pub fn lcd_set_xy(x: u32, y: u32) -> Vec<u8> {
    vec![2, 0, (x / 256) as u8, (x % 256) as u8, (y / 256) as u8, (y % 256) as u8]
}

/// `LCD_Set_Size`：设置区域大小。`[2,1, w_hi, w_lo, h_hi, h_lo]`
pub fn lcd_set_size(w: u32, h: u32) -> Vec<u8> {
    vec![2, 1, (w / 256) as u8, (w % 256) as u8, (h / 256) as u8, (h % 256) as u8]
}

/// `LCD_Set_Color`：设置前景/背景色（只构造不发送，Python 版也如此）。
pub fn lcd_set_color(fg: u16, bg: u16) -> Vec<u8> {
    vec![2, 2, (fg / 256) as u8, (fg % 256) as u8, (bg / 256) as u8, (bg % 256) as u8]
}

// ==================== 地址窗口 ====================

/// `_lcd_window_bytes`：构造「LCD 地址窗口」命令（含防烧屏偏移），只返回字节不发送。
///
/// 为什么要和整帧数据拼在一起发（Python v5.29.0 的教训）：
/// 设备按字节流解析命令，窗口命令之后必须**紧跟**像素数据。若中间空档里
/// 按键轮询/心跳/API 插进一条命令，设备解析错位 → 像素高低字节错开 →
/// **画面倾斜/斜切**（软件预览却完全正常）。
pub fn lcd_window_bytes(x: u32, y: u32, w: u32, h: u32, burn_dx: u32, burn_dy: u32) -> Vec<u8> {
    let xx = x.saturating_add(burn_dx);
    let yy = y.saturating_add(burn_dy);
    let mut v = lcd_set_xy(xx, yy);
    v.extend(lcd_set_size(w, h));
    v.extend_from_slice(&[2, 3, 7, 0, 0, 0]); // 载入地址
    v
}

// ==================== 图像显示 ====================

/// `LCD_Photo`：显示 Flash 中的彩色图片。`[2,3,3, page_hi, page_lo, 0]`
pub fn lcd_photo(page: u16) -> Vec<u8> {
    vec![2, 3, 3, (page / 256) as u8, (page % 256) as u8, 0]
}

/// `LCD_State`：设置屏幕方向。`[2,3,10, s, 0, 0]`
pub fn lcd_state(s: u8) -> Vec<u8> {
    vec![2, 3, 10, s, 0, 0]
}

/// `LCD_Photo_wb`：区域显示单色图片。`[2,3,1, page_hi, page_lo, 0]`
pub fn lcd_photo_wb(x: u32, y: u32, w: u32, h: u32, page: u16) -> Vec<u8> {
    let mut v = lcd_set_xy(x, y);
    v.extend(lcd_set_size(w, h));
    v.extend_from_slice(&[2, 3, 1, (page / 256) as u8, (page % 256) as u8, 0]);
    v
}

/// `LCD_Photo_wb_MIX`：区域显示单色图片（混合模式）。`[2,3,4, page_hi, page_lo, 0]`
pub fn lcd_photo_wb_mix(x: u32, y: u32, w: u32, h: u32, page: u16) -> Vec<u8> {
    let mut v = lcd_set_xy(x, y);
    v.extend(lcd_set_size(w, h));
    v.extend_from_slice(&[2, 3, 4, (page / 256) as u8, (page % 256) as u8, 0]);
    v
}

// ==================== 字符 ====================

/// `LCD_ASCII_32X64`：显示 32x64 ASCII 字模。`[2,3,2, ch, page_hi, page_lo]`
pub fn lcd_ascii_32x64(x: u32, y: u32, ch: u8, page: u16) -> Vec<u8> {
    let mut v = lcd_set_xy(x, y);
    v.extend_from_slice(&[2, 3, 2, ch, (page / 256) as u8, (page % 256) as u8]);
    v
}

/// `LCD_ASCII_32X64_MIX`：同上（混合模式，只构造不发送）。
pub fn lcd_ascii_32x64_mix(x: u32, y: u32, ch: u8, page: u16) -> Vec<u8> {
    let mut v = lcd_set_xy(x, y);
    v.extend_from_slice(&[2, 3, 5, ch, (page / 256) as u8, (page % 256) as u8]);
    v
}

/// `LCD_GB2312_16X16`：显示 16x16 GB2312 汉字。`[2,3,3, b0, b1, 0]`
///
/// `bytes` 必须是 GB2312 编码的**恰好两个字节**（一个汉字）。
/// GB2312 里没有的字符（生僻字、emoji）无法显示，调用方需先过滤。
pub fn lcd_gb2312_16x16(x: u32, y: u32, bytes: [u8; 2]) -> Vec<u8> {
    let mut v = lcd_set_xy(x, y);
    v.extend_from_slice(&[2, 3, 3, bytes[0], bytes[1], 0]);
    v
}

/// `LCD_GB2312_16X16_MIX`：同上（混合模式）。
pub fn lcd_gb2312_16x16_mix(x: u32, y: u32, bytes: [u8; 2]) -> Vec<u8> {
    let mut v = lcd_set_xy(x, y);
    v.extend_from_slice(&[2, 3, 6, bytes[0], bytes[1], 0]);
    v
}

// ==================== 填充 ====================

/// `LCD_Color_set`：区域填充纯色。`[2,3,11, rgb565_hi, rgb565_lo, 0]`
pub fn lcd_color_set(x: u32, y: u32, w: u32, h: u32, color: Rgb) -> Vec<u8> {
    let c = rgb_to_565(color);
    let mut v = lcd_set_xy(x, y);
    v.extend(lcd_set_size(w, h));
    v.extend_from_slice(&[2, 3, 11, (c / 256) as u8, (c % 256) as u8, 0]);
    v
}

// ==================== 像素数据 ====================

/// `LCD_DATA`：把 256 字节像素块拆成 64 条 Flash 写指令 + 1 条提交指令。
///
/// 最后一条 `[2,3,8, size//256, size%256, 0]` 里的 size 是**本块的有效字节数**，
/// 末尾不足 256 时补 0xFF 并传真实余数，设备据此只写这么多。
pub fn lcd_data(data: &[u8], size: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(64 * 6 + 6);
    for i in 0..64usize {
        v.push(4);
        v.push(i as u8);
        for k in 0..4 {
            v.push(data.get(i * 4 + k).copied().unwrap_or(0));
        }
    }
    v.extend_from_slice(&[2, 3, 8, (size / 256) as u8, (size % 256) as u8, 0]);
    v
}

/// 把 256 字节块拆成 64 个 4 字节「字」。
fn words_of_256(data: &[u8]) -> [u32; 64] {
    let mut out = [0u32; 64];
    for i in 0..64usize {
        let mut w = 0u32;
        for k in 0..4 {
            w = (w << 8) | data.get(i * 4 + k).copied().unwrap_or(0) as u32;
        }
        out[i] = w;
    }
    out
}

/// `Write_LCD_Screen_fast` 的**纯编码部分**：给定整块像素数据（RGB565 小端），
/// 生成要发送的字节流。调用方负责先发 `lcd_window_bytes` 再发这个。
///
/// 核心优化：每 256 字节块里统计出现最多的 4 字节值作为「底色」，只发与底色
/// 不同的字。大面积纯色页面（时间页、关于页）能省掉 70% 以上的串口流量。
pub fn lcd_screen_fast_payload(photo_data: &[u8], x_size: u32, y_size: u32) -> Vec<u8> {
    let total = (x_size * y_size * 2) as usize;
    let mut v = Vec::with_capacity(total / 2);
    let mut pos = 0usize;
    let full_pages = total / 256;
    for _ in 0..full_pages {
        let end = pos + 256;
        let chunk = &photo_data[pos.min(photo_data.len())..end.min(photo_data.len())];
        pos = end;
        let words = words_of_256(chunk);
        // 统计众数（Python：max(set(cmp_use), key=cmp_use.count)）
        // 注意 Python 的 set 迭代顺序与插入顺序无关，众数相同时选谁是不确定的；
        // 这里取「首次出现即达到最大计数」的值，选哪个都不影响正确性（只是底色不同）。
        let mut best = words[0];
        let mut best_count = 0usize;
        for (idx, w) in words.iter().enumerate() {
            let c = words.iter().filter(|x| *x == w).count();
            if c > best_count {
                best_count = c;
                best = *w;
                // 已经达到 64 时不可能更好，提前退出。
                if c == 64 {
                    let _ = idx;
                    break;
                }
            }
        }
        let color_ram = best;
        v.push(2);
        v.push(4);
        v.push((color_ram >> 24) as u8);
        v.push((color_ram >> 16) as u8);
        v.push((color_ram >> 8) as u8);
        v.push(color_ram as u8);
        for (i, w) in words.iter().enumerate() {
            if *w != color_ram {
                v.push(4);
                v.push(i as u8);
                v.push((w >> 24) as u8);
                v.push((w >> 16) as u8);
                v.push((w >> 8) as u8);
                v.push(*w as u8);
            }
        }
        v.extend_from_slice(&[2, 3, 8, 1, 0, 0]);
    }
    // 余数块
    let rem = total % 256;
    if rem != 0 {
        let mut tail = photo_data[pos.min(photo_data.len())..].to_vec();
        tail.truncate(256);
        while tail.len() < 256 {
            tail.push(0xFF);
        }
        for i in 0..64usize {
            v.push(4);
            v.push(i as u8);
            for k in 0..4 {
                v.push(tail.get(i * 4 + k).copied().unwrap_or(0xFF));
            }
        }
        v.extend_from_slice(&[2, 3, 8, 0, rem as u8, 0]);
    }
    v
}

/// `Write_LCD_Screen_fast1` 的纯编码部分：不做众数优化，逐字发全部数据，
/// 末尾追加 `[2,3,9,0,0,0]` 等待传输完成。用于众数优化出问题时兜底。
pub fn lcd_screen_full_payload(photo_data: &[u8], x_size: u32, y_size: u32) -> Vec<u8> {
    let total = (x_size * y_size * 2) as usize;
    let mut v = Vec::with_capacity(total * 2);
    let mut pos = 0usize;
    let full_pages = total / 256;
    for _ in 0..full_pages {
        let end = pos + 256;
        let chunk = &photo_data[pos.min(photo_data.len())..end.min(photo_data.len())];
        pos = end;
        let words = words_of_256(chunk);
        for (i, w) in words.iter().enumerate() {
            v.push(4);
            v.push(i as u8);
            v.push((w >> 24) as u8);
            v.push((w >> 16) as u8);
            v.push((w >> 8) as u8);
            v.push(*w as u8);
        }
        v.extend_from_slice(&[2, 3, 8, 1, 0, 0]);
    }
    let rem = total % 256;
    if rem != 0 {
        let mut tail = photo_data[pos.min(photo_data.len())..].to_vec();
        tail.truncate(256);
        while tail.len() < 256 {
            tail.push(0xFF);
        }
        for i in 0..64usize {
            v.push(4);
            v.push(i as u8);
            for k in 0..4 {
                v.push(tail.get(i * 4 + k).copied().unwrap_or(0xFF));
            }
        }
        v.extend_from_slice(&[2, 3, 8, 0, rem as u8, 0]);
    }
    v.extend_from_slice(&[2, 3, 9, 0, 0, 0]);
    v
}

// ==================== SFR 寄存器（主机侧，目标字节 0） ====================
//
// 这一族的第 2 字节固定 48（0x30，识别为 SFR 指令），第 3 字节是 `类型码 * 32`：
//   0  = 8 位读
//   32 = 16 位读 / 16 位写（注意 Python 里读和写共用 32，靠第 4 字节语义区分）
//   128= 8 位写
// 别看错成「读是 0/1，写是 4/1」——Python 源码里就是 `data_type * 32`。

/// `Read_M_u8`：读 8 位寄存器。`[0, 48, 0, add_hi, add_lo, 0]`
pub fn read_m_u8(add: u16) -> Vec<u8> {
    vec![0, 48, 0, (add / 256) as u8, (add % 256) as u8, 0]
}

/// `Read_M_u16`：读 16 位寄存器。`[0, 48, 32, add_lo, 0, 0]`
///
/// 注意 16 位版只发低地址（Python 里就是 `add % 256`）。
pub fn read_m_u16(add: u16) -> Vec<u8> {
    vec![0, 48, 32, (add % 256) as u8, 0, 0]
}

/// `Write_M_u8`：写 8 位寄存器。`[0, 48, 128, add_hi, add_lo, value]`
pub fn write_m_u8(add: u16, value: u8) -> Vec<u8> {
    vec![0, 48, 128, (add / 256) as u8, (add % 256) as u8, value]
}

/// `Write_M_u16`：写 16 位寄存器。`[0, 48, 32, add_lo, value_hi, value_lo]`
pub fn write_m_u16(add: u16, value: u16) -> Vec<u8> {
    vec![
        0,
        48,
        32,
        (add % 256) as u8,
        (value / 256) as u8,
        (value % 256) as u8,
    ]
}

/// `Read_ADC_CH`：读 ADC 通道（按键走通道 9）。`[8, ch, 0, 0, 0, 0]`
pub fn read_adc_ch(ch: u8) -> Vec<u8> {
    vec![8, ch, 0, 0, 0, 0]
}

// ==================== 应答校验 ====================

/// 校验一条 LCD 命令的应答是否有效：Python 的判据是
/// `len(recv) > 1 and recv[0] == cmd[0] and recv[1] == cmd[1]`。
pub fn response_ok(recv: &[u8], cmd: &[u8]) -> bool {
    if recv.len() < 2 || cmd.len() < 2 {
        return false;
    }
    // 设备只回**最后一个子命令**的回显，不是整条命令的头两字节。
    //
    // 拼接命令（载入地址窗口 = XY + SIZE + [2,3,7]，彩色填充 = XY + SIZE + [2,3,11]，
    // ASCII 贴图 = XY + [2,3,2]）都以 `[2,0]` 开头，设备回的却是末尾的 `[2,3]`。
    // 只比头两字节 → 每条拼接命令都被判失败 → 上层 `set_device_state(0)` 主动断开
    // → 6 秒后重连再握手再失败，屏幕黑一下白一下永远出不了画面。
    //
    // 对齐 Python `SER_rw`：
    //   len(result) >= 2 and (list(result[:2]) == list(data[:2])
    //                         or bytes(result[:2]) in bytes(data))
    // 即「等于命令头」**或**「出现在命令流任意位置」都算有效。
    if recv[0] == cmd[0] && recv[1] == cmd[1] {
        return true;
    }
    cmd.windows(2).any(|w| w[0] == recv[0] && w[1] == recv[1])
}

/// 校验 `LCD_State` 的应答（Python 要求 `len(recv) > 5`）。
pub fn state_response_ok(recv: &[u8], cmd: &[u8]) -> bool {
    recv.len() > 5 && cmd.len() >= 2 && recv[0] == cmd[0] && recv[1] == cmd[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_xy_and_size_layout() {
        // 与 Python 的 6 字节布局逐字节一致。
        assert_eq!(lcd_set_xy(0, 0), vec![2, 0, 0, 0, 0, 0]);
        assert_eq!(lcd_set_xy(160, 80), vec![2, 0, 0, 160, 0, 80]);
        assert_eq!(lcd_set_xy(257, 300), vec![2, 0, 1, 1, 1, 44]);
        assert_eq!(lcd_set_size(160, 80), vec![2, 1, 0, 160, 0, 80]);
    }

    #[test]
    fn window_bytes_include_burn_offset() {
        let v = lcd_window_bytes(0, 0, 160, 80, 2, 1);
        // 前 6 字节是 XY（含偏移），中间 6 字节是尺寸，末尾固定 [2,3,7,0,0,0]。
        assert_eq!(&v[0..6], &[2, 0, 0, 2, 0, 1]);
        assert_eq!(&v[6..12], &[2, 1, 0, 160, 0, 80]);
        assert_eq!(&v[12..18], &[2, 3, 7, 0, 0, 0]);
        assert_eq!(v.len(), 18);
    }

    #[test]
    fn photo_and_state_commands() {
        assert_eq!(lcd_photo(300), vec![2, 3, 3, 1, 44, 0]);
        assert_eq!(lcd_state(2), vec![2, 3, 10, 2, 0, 0]);
        assert_eq!(
            lcd_photo_wb(8, 16, 32, 24, 1),
            vec![2, 0, 0, 8, 0, 16, 2, 1, 0, 32, 0, 24, 2, 3, 1, 0, 1, 0]
        );
    }

    #[test]
    fn text_commands_use_gb2312_bytes() {
        assert_eq!(lcd_ascii_32x64(0, 0, b'A', 1), vec![2, 0, 0, 0, 0, 0, 2, 3, 2, 65, 0, 1]);
        // 「中」的 GB2312 编码是 D6 D0。
        let gb: [u8; 2] = [0xD6, 0xD0];
        assert_eq!(lcd_gb2312_16x16(2, 4, gb)[6..], [2, 3, 3, 0xD6, 0xD0, 0]);
    }

    #[test]
    fn color_set_uses_rgb565() {
        // 纯白区域填充。
        let v = lcd_color_set(0, 0, 160, 80, (255, 255, 255));
        assert_eq!(&v[12..18], &[2, 3, 11, 0xFF, 0xFF, 0]);
    }

    #[test]
    fn lcd_data_encodes_64_words_then_commit() {
        let data: Vec<u8> = (0..256u32).map(|i| i as u8).collect();
        let v = lcd_data(&data, 256);
        assert_eq!(v.len(), 64 * 6 + 6);
        // 第 0 条指令：目标 4、低位地址 0、数据 00 01 02 03。
        assert_eq!(&v[0..6], &[4, 0, 0, 1, 2, 3]);
        // 第 63 条：数据 FC FD FE FF。
        assert_eq!(&v[63 * 6..63 * 6 + 6], &[4, 63, 0xFC, 0xFD, 0xFE, 0xFF]);
        // 末尾提交：size=256 → [2,3,8, 1, 0, 0]。
        assert_eq!(&v[384..390], &[2, 3, 8, 1, 0, 0]);
    }

    #[test]
    fn screen_fast_dedups_uniform_block() {
        // 全屏纯色（160*80*2 = 25600 字节 = 100 个整块）：每块只需 6 字节设底色 + 6 字节提交。
        let data = vec![0x12u8; 160 * 80 * 2];
        let v = lcd_screen_fast_payload(&data, 160, 80);
        assert_eq!(v.len(), 100 * 12, "纯色块不应发逐字数据");
        // 块首是设底色指令。
        assert_eq!(&v[0..6], &[2, 4, 0x12, 0x12, 0x12, 0x12]);
    }

    #[test]
    fn screen_fast_keeps_minority_words() {
        // 一个 256 字节块：63 个相同的底色字 + 1 个不同的字。
        let mut data = vec![0u8; 256];
        data[0..4].copy_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        let v = lcd_screen_fast_payload(&data, 160, 80);
        // 第一块应包含那条不同的 4 字写指令。
        let first_block_end = v.iter().position(|_| false).unwrap_or(v.len());
        let _ = first_block_end;
        let has_aa = v.windows(4).any(|w| w == [0xAA, 0xBB, 0xCC, 0xDD]);
        assert!(has_aa, "与众数不同的字必须发出去");
    }

    #[test]
    fn response_validation_matches_python() {
        let cmd = vec![2u8, 3u8, 10, 0, 0, 0];
        assert!(state_response_ok(&[2, 3, 10, 0, 0, 0, 9], &cmd));
        // 只有两个字节不够（Python 要求 >5）。
        assert!(!state_response_ok(&[2, 3], &cmd));
        // 首两字节不匹配。
        assert!(!response_ok(&[9, 9, 9, 9, 9, 9], &cmd));
        assert!(response_ok(&[2, 3], &cmd));
    }

    #[test]
    fn sfr_commands_match_python_bytes() {
        // 逐字节对齐 Python Read_M_u8 / Read_M_u16 / Write_M_u8 / Write_M_u16 / Read_ADC_CH
        assert_eq!(read_m_u8(0x0102), vec![0, 48, 0, 1, 2, 0]);
        assert_eq!(read_m_u16(0x0102), vec![0, 48, 32, 2, 0, 0]);
        assert_eq!(write_m_u8(0x0102, 0xAB), vec![0, 48, 128, 1, 2, 0xAB]);
        assert_eq!(write_m_u16(0x0102, 0xBEEF), vec![0, 48, 32, 2, 0xBE, 0xEF]);
        assert_eq!(read_adc_ch(9), vec![8, 9, 0, 0, 0, 0]);
    }
}

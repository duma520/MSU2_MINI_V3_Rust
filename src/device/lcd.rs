//! LCD 指令层：把 `protocol::commands` 的纯字节函数变成「真的发给设备」的操作。
//!
//! 对应 Python 的 `LCD_ADD` / `LCD_State` / `LCD_Set_Color` / `LCD_Photo` /
//! `LCD_Photo_wb` / `LCD_ASCII_32X64` / `LCD_GB2312_16X16` / `LCD_Color_set` /
//! `Read_ADC_CH` / `Read_M_u8` / `Read_M_u16` / `Write_M_u8` / `Write_M_u16`。
//!
//! 每个函数都自己发、自己判响应、失败时按 Python 的行为重试或置掉线。

use std::sync::Arc;

use crate::config::color::Rgb;
use crate::device::frame;
use crate::device::runtime::Device;
use crate::protocol::commands as c;
use crate::util::log;

/// `LCD_ADD`：载入地址窗口。失败重试 2 次（间隔 20ms），两次都失败 → 判掉线。
///
/// 成功时记 `frame_window_time`，供「窗口→数据空档」统计用。
pub fn lcd_add(dev: &Arc<Device>, x: i32, y: i32, w: u32, h: u32) -> bool {
    for attempt in 0..2 {
        let (dx, dy) = {
            dev.update_burn_offset();
            let rt = dev.rt();
            (rt.burn_offset_x.max(0) as u32, rt.burn_offset_y.max(0) as u32)
        };
        let cmd = c::lcd_window_bytes(x.max(0) as u32, y.max(0) as u32, w, h, dx, dy);
        let recv = frame::query(dev, &cmd, 2);
        if c::response_ok(&recv, &cmd) {
            frame::note_picture_ok(dev);
            let now = crate::util::time_fmt::mono_secs();
            dev.rt().frame_window_time = now;
            return true;
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    frame::dev_warn(
        dev.index,
        "lcd_add",
        &format!("{} 载入地址窗口失败（{x},{y} {w}x{h}）", dev.name()),
        5.0,
    );
    dev.set_device_state(0);
    false
}

/// `LCD_State`：设置屏幕方向。成功后清屏为黑。
///
/// 清屏用的是**设备实际分辨率**（配置 `lcd_size`，握手时读到的），不是固定 160x80。
pub fn lcd_state(dev: &Arc<Device>, state: i32) -> bool {
    let cmd = c::lcd_state(state as u8);
    for attempt in 0..2 {
        let recv = frame::query(dev, &cmd, 6);
        if c::state_response_ok(&recv, &cmd) {
            let (w, h) = {
                let rt = dev.rt();
                effective_lcd_size(&rt.config.lcd_size, &rt.lcd_size_detected)
            };
            lcd_color_set(dev, 0, 0, w, h, (0, 0, 0));
            let now = crate::util::time_fmt::mono_secs();
            dev.rt().serial_quiet_until = now + frame::quiet_after_dirchange();
            return true;
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    frame::dev_warn(
        dev.index,
        "lcd_state",
        &format!("{} 设置 LCD 方向失败（state={state}）", dev.name()),
        5.0,
    );
    dev.set_device_state(0);
    false
}

/// 从配置里解析设备分辨率字符串（`"160x80"` 或 `"128x64 (0.96寸OLED)"`），
/// 非法回退协议默认值。
///
/// 配置值是从界面下拉框原样存下来的，**带中文注释**（与 Python 的
/// `lcd_size_options` 一致）。所以要先截掉第一个非 `x`/非数字的字符开始的尾巴，
/// 否则 `"64 (0.96寸OLED)"` 会 parse 失败并静默回落到 160x80 ——
/// 用户选了 128x64、界面照旧按 160x80 渲染，看起来像「设置不生效」。
pub fn parse_lcd_size(text: &str) -> (u32, u32) {
    let t = text.trim().to_ascii_lowercase();
    let core: String = t
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == 'x')
        .collect();
    if let Some((a, b)) = core.split_once('x') {
        if let (Ok(w), Ok(h)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
            if (16..=4096).contains(&w) && (16..=4096).contains(&h) {
                return (w, h);
            }
        }
    }
    (c::LCD_MAX_X, c::LCD_MAX_Y)
}

/// 界面上可选的分辨率（逐字对齐 Python `lcd_size_options`）。
///
/// 第一项 `自动检测` 不是 Python 里的写法——Python 用「配置为空 + 下拉框显示
/// `160x80 (默认)`」来表达「跟随设备」，但那样用户没法回到自动状态。
/// 这里显式给一个选项，配的是空字符串。
pub const LCD_SIZE_OPTIONS: [&str; 6] = [
    "自动检测",
    "160x80 (默认)",
    "128x64 (0.96寸OLED)",
    "240x240 (1.54寸)",
    "320x240 (2.4寸)",
    "240x320 (竖屏)",
];

/// 取当前设备应使用的分辨率：**手动优先，其次握手上报，最后默认 160x80**。
///
/// 三个调用点（清屏、连接信息页、首帧）都必须走这里，否则会各自判断出不同结果。
pub fn effective_lcd_size(rt_manual: &str, rt_detected: &str) -> (u32, u32) {
    if !rt_manual.trim().is_empty() {
        return parse_lcd_size(rt_manual);
    }
    if !rt_detected.trim().is_empty() {
        return parse_lcd_size(rt_detected);
    }
    (c::LCD_MAX_X, c::LCD_MAX_Y)
}

/// `LCD_Set_Color`：只发不收。
pub fn lcd_set_color(dev: &Arc<Device>, fc: u16, bc: u16) {
    let cmd = c::lcd_set_color(fc, bc);
    frame::send(dev, &cmd);
}

/// `LCD_Photo`：显示设备 Flash 里的彩色图。成功须回 `[2,3]`。
pub fn lcd_photo(dev: &Arc<Device>, page: i32) -> bool {
    let cmd = c::lcd_photo(page.clamp(0, u16::MAX as i32) as u16);
    let recv = frame::query(dev, &cmd, 2);
    if c::response_ok(&recv, &cmd) {
        // Python `LCD_Photo` 成功时调 `_note_picture_ok()`（动图/照片页也算「在刷新」）。
        // 这里原先漏了，照片页会被误判成「画面停滞」。
        frame::note_picture_ok(dev);
        return true;
    }
    frame::dev_warn(
        dev.index,
        "lcd_photo",
        &format!("{} LCD_Photo({page}) 失败", dev.name()),
        5.0,
    );
    false
}

/// `LCD_Photo_wb`：单色图。返回命令字节（Python 里也是返回给调用方拼接）。
pub fn lcd_photo_wb_bytes(x: i32, y: i32, w: u32, h: u32, page: i32) -> Vec<u8> {
    c::lcd_photo_wb(
        x.max(0) as u32,
        y.max(0) as u32,
        w,
        h,
        page.clamp(0, u16::MAX as i32) as u16,
    )
}

/// `LCD_Photo_wb` 直接发送版。
pub fn lcd_photo_wb(dev: &Arc<Device>, x: i32, y: i32, w: u32, h: u32, page: i32) -> bool {
    let cmd = lcd_photo_wb_bytes(x, y, w, h, page);
    let recv = frame::query(dev, &cmd, 2);
    if c::response_ok(&recv, &cmd) {
        frame::note_picture_ok(dev);
        return true;
    }
    frame::dev_warn(
        dev.index,
        "lcd_photo_wb",
        &format!("{} LCD_Photo_wb({x},{y},{w},{h},{page}) 失败", dev.name()),
        5.0,
    );
    false
}

/// `LCD_ASCII_32X64`：设备大字库字符。
///
/// 成功时**计一次画面刷新**：时钟页稳态下只发这串字符命令、不发 `LCD_ADD`，
/// 不计的话 `last_frame_ok_time` 会永远停在切页那一刻，界面与底栏一直显示
/// 「画面停滞 N 秒」——而设备端其实每秒都在正常走字（用户实测：软件停在
/// 5:24、小屏已经 5:28，小屏是对的）。纯清屏 `LCD_Color_set` 仍然不计，
/// 「看门狗清屏后一直没重绘」照样能判成停滞。
pub fn lcd_ascii_32x64(dev: &Arc<Device>, x: i32, y: i32, ch: u8, page: i32) -> bool {
    let cmd = c::lcd_ascii_32x64(
        x.max(0) as u32,
        y.max(0) as u32,
        ch,
        page.clamp(0, u16::MAX as i32) as u16,
    );
    let recv = frame::query(dev, &cmd, 2);
    if c::response_ok(&recv, &cmd) {
        frame::note_picture_ok(dev);
        return true;
    }
    frame::dev_warn(
        dev.index,
        "lcd_ascii",
        &format!("{} LCD_ASCII_32X64({ch}) 失败", dev.name()),
        5.0,
    );
    false
}

/// `LCD_GB2312_16X16`：设备汉字库字符（GB2312 双字节）。
pub fn lcd_gb2312(dev: &Arc<Device>, x: i32, y: i32, gb: [u8; 2]) -> bool {
    let cmd = c::lcd_gb2312_16x16(x.max(0) as u32, y.max(0) as u32, gb);
    let recv = frame::query(dev, &cmd, 2);
    if c::response_ok(&recv, &cmd) {
        frame::note_picture_ok(dev);
        return true;
    }
    frame::dev_warn(
        dev.index,
        "lcd_gb2312",
        &format!("{} LCD_GB2312_16X16({gb:02x?}) 失败", dev.name()),
        5.0,
    );
    false
}

/// `LCD_Color_set`：填色矩形。**这是纯清屏，不算「送出画面」**（不刷新 `last_frame_ok_time`）。
pub fn lcd_color_set(dev: &Arc<Device>, x: i32, y: i32, w: u32, h: u32, rgb: Rgb) {
    let cmd = c::lcd_color_set(x.max(0) as u32, y.max(0) as u32, w, h, rgb);
    frame::send(dev, &cmd);
}

/// `LCD_Photo_wb_MIX`。
pub fn lcd_photo_wb_mix(dev: &Arc<Device>, x: i32, y: i32, w: u32, h: u32, page: i32) -> bool {
    let cmd = c::lcd_photo_wb_mix(
        x.max(0) as u32,
        y.max(0) as u32,
        w,
        h,
        page.clamp(0, u16::MAX as i32) as u16,
    );
    let recv = frame::query(dev, &cmd, 2);
    let ok = c::response_ok(&recv, &cmd);
    if ok {
        frame::note_picture_ok(dev);
    }
    ok
}

/// `LCD_ASCII_32X64_MIX`。
pub fn lcd_ascii_32x64_mix(dev: &Arc<Device>, x: i32, y: i32, ch: u8, page: i32) -> bool {
    let cmd = c::lcd_ascii_32x64_mix(
        x.max(0) as u32,
        y.max(0) as u32,
        ch,
        page.clamp(0, u16::MAX as i32) as u16,
    );
    let recv = frame::query(dev, &cmd, 2);
    let ok = c::response_ok(&recv, &cmd);
    if ok {
        frame::note_picture_ok(dev);
    }
    ok
}

/// `LCD_GB2312_16X16_MIX`。
pub fn lcd_gb2312_mix(dev: &Arc<Device>, x: i32, y: i32, gb: [u8; 2]) -> bool {
    let cmd = c::lcd_gb2312_16x16_mix(x.max(0) as u32, y.max(0) as u32, gb);
    let recv = frame::query(dev, &cmd, 2);
    let ok = c::response_ok(&recv, &cmd);
    if ok {
        frame::note_picture_ok(dev);
    }
    ok
}

/// `LCD_DATA`：向已载入的窗口写 256 字节，只发不收。
pub fn lcd_data(dev: &Arc<Device>, data: &[u8], size: usize) {
    let cmd = c::lcd_data(data, size);
    frame::send(dev, &cmd);
}

/// `Read_ADC_CH`：读按键 ADC。
///
/// 失败累计到 10 次才判掉线（USB 串口偶发丢一两条命令是常态）。
pub fn read_adc_ch(dev: &Arc<Device>, ch: u8) -> u16 {
    let cmd = c::read_adc_ch(ch);
    let recv = frame::query(dev, &cmd, 6);
    if recv.len() > 5 && recv[0] == 8 && recv[1] == ch {
        dev.note_comm_ok();
        let v = ((recv[4] as u16) << 8) | recv[5] as u16;
        dev.rt().adc_fail_count = 0;
        return v;
    }
    let mut rt = dev.rt();
    rt.adc_fail_count += 1;
    let n = rt.adc_fail_count;
    drop(rt);
    if n >= 10 {
        let name = dev.name();
        log::info(&format!("{name} ADC 连续读取失败 {n} 次，判定掉线"));
        dev.set_device_state(0);
    }
    // 返回 0 表示读失败（与 Python 一致）
    0
}

/// SFR 8 位寄存器读（`Read_M_u8`）。
pub fn read_m_u8(dev: &Arc<Device>, add: u16) -> Option<u8> {
    let cmd = c::read_m_u8(add);
    let recv = frame::query(dev, &cmd, 6);
    if recv.len() > 5 {
        return Some(recv[5]);
    }
    frame::dev_warn(
        dev.index,
        "sfr_u8",
        &format!("{} SFR u8 读取失败（add={add:#06x}）", dev.name()),
        5.0,
    );
    None
}

/// SFR 16 位寄存器读（`Read_M_u16`）。
pub fn read_m_u16(dev: &Arc<Device>, add: u16) -> Option<u16> {
    let cmd = c::read_m_u16(add);
    let recv = frame::query(dev, &cmd, 6);
    if recv.len() > 5 {
        return Some(((recv[4] as u16) << 8) | recv[5] as u16);
    }
    frame::dev_warn(
        dev.index,
        "sfr_u16",
        &format!("{} SFR u16 读取失败（add={add:#06x}）", dev.name()),
        5.0,
    );
    None
}

/// SFR 8 位寄存器写。
pub fn write_m_u8(dev: &Arc<Device>, add: u16, value: u8) {
    let cmd = c::write_m_u8(add, value);
    frame::send(dev, &cmd);
}

/// SFR 16 位寄存器写。
pub fn write_m_u16(dev: &Arc<Device>, add: u16, value: u16) {
    let cmd = c::write_m_u16(add, value);
    frame::send(dev, &cmd);
}

/// `Read_M_SFR_Data`：连续读一段 SFR。返回 `(地址, 值)` 列表。
pub fn read_sfr_block(dev: &Arc<Device>, start: u16, count: u16) -> Vec<(u16, u8)> {
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let add = start.wrapping_add(i);
        if let Some(v) = read_m_u8(dev, add) {
            out.push((add, v));
        }
    }
    out
}

/// 握手：发 `\x00MSNCN` 并校验回显。
///
/// Python 的判据是 `recv[-6:] == hex_use`（最后 6 字节等于发出去的 6 字节）。
pub fn handshake(dev: &Arc<Device>) -> bool {
    let cmd: &[u8] = b"\x00MSNCN";
    let recv = frame::query(dev, cmd, 6);
    recv.len() >= 6 && &recv[recv.len() - 6..] == cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcd_size_parsing() {
        assert_eq!(parse_lcd_size("160x80"), (160, 80));
        assert_eq!(parse_lcd_size("  240X240 "), (240, 240));
        // 非法回退协议默认
        assert_eq!(parse_lcd_size(""), (160, 80));
        assert_eq!(parse_lcd_size("abc"), (160, 80));
        assert_eq!(parse_lcd_size("0x80"), (160, 80));
        assert_eq!(parse_lcd_size("99999x80"), (160, 80));
    }
}

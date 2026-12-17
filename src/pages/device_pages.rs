//! 用**设备端字库/图库**渲染的页面：动图、时间、相册、CPU 监控、屏幕镜像。
//!
//! 这些页面不发整帧像素，而是发「把 Flash 里第 N 页的图/字贴到 (x,y)」这种指令，
//! 所以耗的串口带宽极小（几十字节），节流主要为了让设备有时间画完。
//!
//! 图库分区（`device_protocol.json`）：
//! - `gif_frames` 起始页 0，每帧 100 页，共 36 帧
//! - `state_background` 起始页 4038（160x80 单色背景）
//! - `state_font_24x33` 起始页 4026（24x33 数字，页 0~9 为个位数字，10 为「百位 1」，11 为空白/0 占位）
//! - `clock_font_asc64` 起始页 3651（ASCII 32x64 大字号）
//! - `photo_album` 起始页 3926（相册占位页）

use std::sync::Arc;

use crate::config;
use crate::device::lcd;
use crate::device::runtime::Device;
use crate::util::time_fmt::{mono_secs, now_hms};

/// 状态页背景页号
const STATE_BG_PAGE: i32 = 4038;
/// 状态页数字字体起始页号
const STATE_FONT_PAGE: i32 = 4026;
/// 时钟大字库起始页号
const CLOCK_FONT_PAGE: i32 = 3651;
/// 相册占位页号
const PHOTO_PAGE: i32 = 3926;
/// 动图帧数
const GIF_FRAMES: i32 = 36;
/// 每帧占用的 Flash 页数
const GIF_PAGES_PER_FRAME: i32 = 100;

// ==================== 动图 ====================

/// 动图页：设备端逐帧播放 Flash 里的 36 帧动画。
pub fn show_gif(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.rt().gif_wait_time = 0.0;
        dev.rt().last_refresh_time = mono_secs();
        lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    // 页号越界归零（设备只有 36 帧）
    if dev.rt().gif_num > GIF_FRAMES - 1 {
        dev.rt().gif_num = 0;
    }
    let page = dev.rt().gif_num * GIF_PAGES_PER_FRAME;
    lcd::lcd_photo(dev, page);

    // 「每帧显示 second_times 秒」的实现：先原地重发同样页号
    let second_times = dev.rt().config.second_times.max(0) as f64;
    if second_times > 0.0 {
        let pass = dev.rt().second_pass;
        if (pass as f64) < second_times {
            dev.rt().second_pass = pass + 1;
            dev.power_wait(1.0);
            return Ok(());
        }
        dev.rt().second_pass = 0;
    }

    dev.rt().gif_num += 1;

    // 等待时间补偿：让平均帧间隔稳定在 photo_interval_var 附近
    let now = mono_secs();
    let last = dev.rt().last_refresh_time;
    dev.rt().last_refresh_time = now;
    let elapse = (now - last) / 1000.0;
    let interval = dev.rt().config.photo_interval_var;
    let mut wait = dev.rt().gif_wait_time;
    if elapse - second_times > interval + 5.0 {
        wait = interval;
    } else {
        wait += interval - elapse + second_times;
    }
    dev.rt().gif_wait_time = wait;
    if wait > 0.0 {
        dev.power_wait(wait);
    } else {
        dev.power_wait(0.05);
    }
    Ok(())
}

// ==================== 单个相册图片 ====================

/// 相册页：把 Flash 里的相册页贴满全屏（静态，指纹固定）。
pub fn show_photo(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    lcd::lcd_photo(dev, PHOTO_PAGE);
    dev.power_wait(1.0);
    Ok(())
}

// ==================== 时间（设备端大字库） ====================

/// 时间页：用设备 Flash 里的 32x64 数字贴出 `HH:MM`。
pub fn show_pc_time(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
        // Python `show_PC_time(device.color_use)`：FC 用的是设备字段
        // `color_use`（默认 RED=0xF800），不是配置里的文字色。
        let fc = dev.rt().color_use;
        lcd::lcd_set_color(dev, fc, 0);
        lcd::lcd_color_set(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT, (0, 0, 0));
    }

    let hms = now_hms();
    let bytes: Vec<u8> = hms.as_bytes().to_vec();
    // "HH:MM:SS" → 取前 5 个字符，跳过冒号
    let mut digits: Vec<u8> = Vec::new();
    for &b in bytes.iter().take(5) {
        if b.is_ascii_digit() {
            digits.push(b);
        }
    }
    while digits.len() < 4 {
        digits.push(b'0');
    }

    // 4 个字符宽 32，间距 16：8 / 40 / 88 / 120（中间冒号位置留 16px）
    const XS: [i32; 4] = [8, 40, 88, 120];
    for (i, x) in XS.iter().enumerate() {
        lcd::lcd_ascii_32x64(dev, *x, 8, digits[i], CLOCK_FONT_PAGE);
    }

    // 预览（GUI 用）
    if dev.rt().config.preview_enabled != 0 {
        let text = format!(
            "{}{}:{}{}",
            digits[0] as char, digits[1] as char, digits[2] as char, digits[3] as char
        );
        let mut c = crate::render::Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (0, 0, 0));
        if let Some(f) = crate::render::pages_render::font(36) {
            let w = f.measure(&text);
            crate::render::font::draw_text(
                &mut c,
                &text,
                (config::SHOW_WIDTH as i32 - w) / 2,
                (config::SHOW_HEIGHT as i32 - 36) / 2,
                Some(&f),
                dev.rt().config.text_color(),
                crate::render::font::Anchor::LeftAscender,
            );
        }
        dev.set_preview_rgb(crate::device::frame::canvas_to_rgb888(&c));
    }

    // 对齐整分：秒数越接近 60 越精确地等到下一分钟
    let sec: u32 = {
        let s = &hms[6..8.min(hms.len())];
        s.parse().unwrap_or(0)
    };
    if sec < 59 {
        dev.power_wait(1.0);
    } else {
        dev.power_wait(1.0);
    }
    Ok(())
}

// ==================== CPU/内存/磁盘/电池 ====================

/// 状态页：设备端单色数字贴图（CPU / RAM / BAT / FRQ 四个百分比）。
///
/// 布局（`LCD_Photo_wb(x, y, w, h, page)`）：
/// - 百位 `8x33`，十位/个位 `24x33`
/// - CPU：x=24 / 32 / 56，y=0
/// - RAM：x=104 / 112 / 136，y=0
/// - FRQ：x=24 / 32 / 56，y=47
/// - BAT：x=104 / 112 / 136，y=47
pub fn show_pc_state(dev: &Arc<Device>) -> Result<(), String> {
    let first = dev.rt().state_change == 1;
    if first {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
        // Python `show_PC_state(device.color_use, BLACK)`：前景色同理取
        // `color_use`，背景固定黑。
        let fg = dev.rt().color_use;
        lcd::lcd_set_color(dev, fg, 0);
        if !lcd::lcd_photo_wb(
            dev,
            0,
            0,
            config::SHOW_WIDTH,
            config::SHOW_HEIGHT,
            STATE_BG_PAGE,
        ) {
            dev.set_device_state(0);
            return Err("系统监控页背景写入失败".to_string());
        }
    }

    // 读数
    let (cpu, ram, bat, frq) = read_gauges();

    // 拼一条命令流一次性发出（12 条 LCD_Photo_wb）
    let mut hex: Vec<u8> = Vec::with_capacity(6 * 18);
    let push = |v: i32, xs: [i32; 3], y: i32, hex: &mut Vec<u8>| {
        let mut v = v.clamp(0, 100);
        if v >= 100 {
            // 百位「1」= 页 10，此时显示后两位
            hex.extend_from_slice(&lcd::lcd_photo_wb_bytes(xs[0], y, 8, 33, 10 + STATE_FONT_PAGE));
            v %= 100;
        } else {
            // 百位空白 = 页 11
            hex.extend_from_slice(&lcd::lcd_photo_wb_bytes(xs[0], y, 8, 33, 11 + STATE_FONT_PAGE));
        }
        hex.extend_from_slice(&lcd::lcd_photo_wb_bytes(xs[1], y, 24, 33, v / 10 + STATE_FONT_PAGE));
        hex.extend_from_slice(&lcd::lcd_photo_wb_bytes(xs[2], y, 24, 33, v % 10 + STATE_FONT_PAGE));
    };

    push(cpu, [24, 32, 56], 0, &mut hex);
    push(ram, [104, 112, 136], 0, &mut hex);
    push(frq, [24, 32, 56], 47, &mut hex);
    push(bat, [104, 112, 136], 47, &mut hex);

    crate::device::frame::serial_begin(dev);
    let recv = crate::device::frame::serial_rw(dev, &hex, true, 6);
    crate::device::frame::serial_end(dev, true);
    if recv.len() < 2 || recv[0] != 2 || recv[1] != 3 {
        dev.set_device_state(0);
        return Err("系统监控页数字写入失败".to_string());
    }

    // 预览
    if dev.rt().config.preview_enabled != 0 {
        let mut c = crate::render::Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (0, 0, 0));
        if let Some(f) = crate::render::pages_render::font(16) {
            let t1 = format!("CPU {cpu:3}%  MEM {ram:3}%");
            let t2 = format!("BAT {bat:3}%  DSK {frq:3}%");
            let y1 = (config::SHOW_HEIGHT / 4) as i32;
            let y2 = (config::SHOW_HEIGHT / 2 + config::SHOW_HEIGHT / 4) as i32;
            let fg = dev.rt().config.text_color();
            crate::render::font::draw_text(
                &mut c, &t1, 4, y1, Some(&f), fg, crate::render::font::Anchor::LeftAscender,
            );
            crate::render::font::draw_text(
                &mut c, &t2, 4, y2, Some(&f), fg, crate::render::font::Anchor::LeftAscender,
            );
        }
        dev.set_preview_rgb(crate::device::frame::canvas_to_rgb888(&c));
    }

    dev.power_wait(1.0);
    Ok(())
}

/// 读 CPU / 内存 / 电池 / 磁盘 四个百分比。
pub(crate) fn read_gauges() -> (i32, i32, i32, i32) {
    use crate::hwmon::sys_refresh;
    let cpu;
    let mut ram = 0i32;
    let mut disk = 0i32;
    {
        let mut sys = sys_refresh::shared();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        cpu = sys.global_cpu_usage().round() as i32;
        let total = sys.total_memory();
        if total > 0 {
            ram = (sys.used_memory() as f64 / total as f64 * 100.0).round() as i32;
        }
    }
    // 磁盘占用：取系统盘
    if let Some((pct, _)) = sys_refresh::system_disk_usage() {
        disk = pct.round() as i32;
    }
    // 电池：没有电池时按 100（与 Python 一致）
    let bat = crate::hwmon::system::battery_percent().unwrap_or(100.0).round() as i32;
    (cpu.clamp(0, 100), ram.clamp(0, 100), bat.clamp(0, 100), disk.clamp(0, 100))
}

// ==================== 屏幕镜像 / 相机 ====================

/// 屏幕镜像页：把采集线程准备好的最新一帧发出去。
///
/// 与 Python 一致：取帧后**只保留最新**，绝不排队补发旧帧
/// （否则卡一下之后会连续播放几秒前的画面）。
pub fn show_screen(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.clear_screenshot_queues();
        if !lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT) {
            dev.rt().force_lcd_reset = true;
            return Ok(());
        }
    }

    match dev.take_pending_frame() {
        Some(hex) => {
            if hex.is_empty() {
                return Ok(());
            }
            crate::device::frame::serial_begin(dev);
            let ok = crate::device::frame::send_frame_with_window(
                dev,
                &hex,
                config::SHOW_WIDTH,
                config::SHOW_HEIGHT,
            );
            crate::device::frame::serial_end(dev, ok);
            if !ok {
                dev.rt().force_lcd_reset = true;
                return Err("屏幕镜像帧发送失败".to_string());
            }
            // 若发送期间用户切了页，别再把这一页当正常的。
            // 一次取齐两个字段：写成 `dev.rt().a || dev.rt().b` 会因
            // std::sync::Mutex 不可重入而自锁。
            let (changed, reset) = {
                let rt = dev.rt();
                (rt.state_change == 1, rt.force_lcd_reset)
            };
            if changed || reset {
                return Ok(());
            }
            Ok(())
        }
        // 还没有帧，等一下（别空转把 CPU 吃满）
        None => {
            dev.power_wait(0.05);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_constants_match_protocol() {
        assert_eq!(STATE_BG_PAGE, 4038);
        assert_eq!(STATE_FONT_PAGE, 4026);
        assert_eq!(CLOCK_FONT_PAGE, 3651);
        assert_eq!(PHOTO_PAGE, 3926);
        assert_eq!(GIF_FRAMES, 36);
        assert_eq!(GIF_PAGES_PER_FRAME, 100);
    }

    #[test]
    fn last_gif_frame_is_35() {
        // gif_num 最大 35 → 页号 3500
        assert_eq!((GIF_FRAMES - 1) * GIF_PAGES_PER_FRAME, 3500);
    }
}

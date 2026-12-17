//! 设备端内容页（时间/状态/屏幕镜像/相机/GIF/相册）的竖屏（80×160）布局。
//!
//! 与 `portrait_layout`（横屏画布 → 竖屏重排）不同，这些页面在横屏模式下
//! 由设备固件用 Flash 里的字库/背景/整帧绘制，电脑侧只发命令；开启
//! `portrait_layout` 后改为由电脑侧直接画一套真正的 80×160 竖屏版：
//!
//! - 时钟页：上「HH」下「MM」大字 + 冒号圆点，黑底文字色
//! - 状态页：CPU / 内存 / 磁盘 / 电池 四行「标签 + 百分比 + 进度条」
//! - 屏幕镜像 / 相机：采集线程直接把源 Bitmap 适配成 80×160（竖屏桌面
//!   正立铺满、横屏桌面居中裁剪/留黑边，不再先缩成 160×80 再旋转）
//! - GIF / 相册：设备 Flash 里的整帧内容只能整幅旋转到设备端竖屏方向，
//!   电脑侧无法读取像素重排（见 `portrait_layout::firmware_vertical_direction`）

use std::sync::Arc;

use crate::config::color::Rgb;
use crate::device::runtime::Device;
use crate::render::canvas::Canvas;
use crate::render::font::{draw_text, Anchor, FontSet};
use crate::util::time_fmt::now_hms;

use super::portrait_layout::{self, PORTRAIT_H, PORTRAIT_W};

const BG: Rgb = (0, 0, 0);

/// 竖屏时钟页：上半「HH」下半「MM」，Orbitron 数字胖体 + 两个圆点冒号。
pub fn show_pc_time_portrait(dev: &Arc<Device>) -> Result<(), String> {
    let first = dev.rt().state_change == 1;
    if first {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
    }
    let hms = now_hms();
    let b = hms.as_bytes();
    let (h1, h2, m1, m2) = (
        *b.get(0).unwrap_or(&b'0'),
        *b.get(1).unwrap_or(&b'0'),
        *b.get(3).unwrap_or(&b'0'),
        *b.get(4).unwrap_or(&b'0'),
    );
    let fp = format!("plclock:{}{}:{}{}", h1 as char, h2 as char, m1 as char, m2 as char);
    if !first {
        let same = dev.rt().static_fp.as_deref() == Some(fp.as_str());
        if same {
            dev.power_wait(1.0);
            return Ok(());
        }
    }

    let hour = format!("{}{}", h1 as char, h2 as char);
    let minute = format!("{}{}", m1 as char, m2 as char);
    let fg = dev.rt().config.text_color();
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, BG);

    // 两个数字块共用最大字号（H 与 M 数字等宽），保证上下大小一致。
    let px = (26..=58)
        .rev()
        .find(|&p| {
            FontSet::try_load("./Orbitron-Bold.ttf", p)
                .map(|f| f.measure(&hour) <= (PORTRAIT_W as i32) - 10)
                .unwrap_or(false)
        })
        .unwrap_or(26);
    let font = FontSet::try_load("./Orbitron-Bold.ttf", px).or_else(|| crate::render::pages_render::font(px));

    if let Some(f) = font.as_ref() {
        let w = f.measure(&hour);
        let top_y = 16i32;
        let bottom_y = 94i32;
        draw_text(&mut c, &hour, (PORTRAIT_W as i32 - w) / 2, top_y, Some(f), fg, Anchor::LeftAscender);
        draw_text(&mut c, &minute, (PORTRAIT_W as i32 - w) / 2, bottom_y, Some(f), fg, Anchor::LeftAscender);
        // 冒号两个圆点：位于上下数字块之间（70..94 的空隙）。
        let cx = (PORTRAIT_W as i32) / 2;
        c.filled_circle(cx, 78, 3, fg);
        c.filled_circle(cx, 86, 3, fg);
    }

    let res = portrait_layout::send_portrait(dev, &c);
    if res.is_ok() {
        dev.rt().static_fp = Some(fp);
    } else {
        dev.rt().static_fp = None;
    }
    res?;
    dev.power_wait(1.0);
    Ok(())
}

/// 竖屏状态页：四行「CPU / 内存 / 磁盘 / 电池」标签 + 百分比 + 进度条。
pub fn show_pc_state_portrait(dev: &Arc<Device>) -> Result<(), String> {
    let first = dev.rt().state_change == 1;
    if first {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
    }
    let (cpu, ram, bat, disk) = super::device_pages::read_gauges();
    let fp = format!("plstate:{cpu}/{ram}/{bat}/{disk}");
    if !first {
        let same = dev.rt().static_fp.as_deref() == Some(fp.as_str());
        if same {
            dev.power_wait(1.0);
            return Ok(());
        }
    }

    let fg = dev.rt().config.text_color();
    let rows: [(&str, i32, Rgb); 4] = [
        ("CPU", cpu, (255, 95, 95)),
        ("内存", ram, (80, 170, 255)),
        ("磁盘", disk, (255, 190, 70)),
        ("电池", bat, (120, 220, 140)),
    ];
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, BG);
    let f = FontSet::try_load("./simhei.ttf", 15).or_else(|| crate::render::pages_render::font(15));
    let bar_x = 4i32;
    let bar_w = (PORTRAIT_W as i32) - 8;
    for (i, (label, pct, accent)) in rows.iter().enumerate() {
        let y0 = 4 + (i as i32) * 39;
        let pct = (*pct).clamp(0, 100);
        let v = format!("{pct:3}%");
        if let Some(font) = f.as_ref() {
            let vw = font.measure(&v);
            draw_text(&mut c, label, bar_x, y0, Some(font), fg, Anchor::LeftAscender);
            draw_text(
                &mut c,
                &v,
                bar_x + bar_w - vw,
                y0,
                Some(font),
                fg,
                Anchor::LeftAscender,
            );
        }
        let bar_y = y0 + 21;
        c.fill_rect(bar_x, bar_y, bar_w, 9, (40, 42, 50));
        let filled = (bar_w * pct / 100).clamp(0, bar_w);
        if filled > 0 {
            c.fill_rect(bar_x, bar_y, filled, 9, *accent);
        }
    }

    let res = portrait_layout::send_portrait(dev, &c);
    if res.is_ok() {
        dev.rt().static_fp = Some(fp);
    } else {
        dev.rt().static_fp = None;
    }
    res?;
    dev.power_wait(1.0);
    Ok(())
}

/// 竖屏屏幕镜像 / 相机：发送采集线程准备好的最新 80×160 竖屏画布。
///
/// 与横屏版一致只保留最新帧，不补发排队旧帧。
pub fn show_screen_portrait(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.clear_screenshot_queues();
    }
    match dev.take_pending_portrait() {
        Some(c)
            if c.width == PORTRAIT_W && c.height == PORTRAIT_H && c.data.len() == (PORTRAIT_W * PORTRAIT_H * 2) as usize =>
        {
            portrait_layout::send_portrait(dev, &c)
        }
        _ => {
            dev.power_wait(0.05);
            Ok(())
        }
    }
}

/// 把采集线程产生的 `Bitmap`（BGRA，任意尺寸）按竖屏 80×160 适配。
///
/// 竖屏镜像/相机遵守同一套 `shrink_type` 语义（1 居中裁剪铺满 / 0 等比缩小留黑边），
/// 但目标画布是 80×160、方向保持源画面正立，不做 90° 旋转——
/// 竖放的主屏/竖构图摄像头得到正立铺满；横屏桌面则居中裁剪或上下留黑边。
pub fn fit_bitmap_to_portrait(bmp_w: i32, bmp_h: i32, bgra: &[u8], shrink_type: i32) -> Canvas {
    let tw = PORTRAIT_W as i32;
    let th = PORTRAIT_H as i32;
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, BG);
    if bmp_w <= 0 || bmp_h <= 0 || bgra.len() < (bmp_w as usize) * (bmp_h as usize) * 4 {
        return c;
    }
    let sw = bmp_w;
    let sh = bmp_h;
    let fill = shrink_type == 1;
    let (crop_x, crop_y, crop_w, crop_h, dst_x, dst_y, dst_w, dst_h) = if fill {
        // 居中裁剪铺满 80×160。
        let src_ratio = sw as f64 / sh as f64;
        let dst_ratio = tw as f64 / th as f64;
        if src_ratio > dst_ratio {
            // 源更宽：保留高度，裁左右
            let cw = ((sh as f64) * dst_ratio).round().max(1.0) as i32;
            ((sw - cw) / 2, 0, cw, sh, 0, 0, tw, th)
        } else {
            // 源更高：保留宽度，裁上下
            let ch = ((sw as f64) / dst_ratio).round().max(1.0) as i32;
            (0, (sh - ch) / 2, sw, ch, 0, 0, tw, th)
        }
    } else {
        // 整幅等比缩小，居中留黑边。
        let scale = (tw as f64 / sw as f64).min(th as f64 / sh as f64);
        let dw = ((sw as f64 * scale).round() as i32).clamp(1, tw);
        let dh = ((sh as f64 * scale).round() as i32).clamp(1, th);
        (0, 0, sw, sh, (tw - dw) / 2, (th - dh) / 2, dw, dh)
    };
    for dy in 0..dst_h {
        let sy = crop_y + ((dy as f64 + 0.5) * crop_h as f64 / dst_h as f64) as i32;
        let sy = sy.clamp(crop_y, crop_y + crop_h - 1);
        for dx in 0..dst_w {
            let sx = crop_x + ((dx as f64 + 0.5) * crop_w as f64 / dst_w as f64) as i32;
            let sx = sx.clamp(crop_x, crop_x + crop_w - 1);
            let off = ((sy * sw + sx) * 4) as usize;
            let b = bgra[off];
            let g = bgra[off + 1];
            let r = bgra[off + 2];
            c.set_pixel(dst_x + dx, dst_y + dy, (r, g, b));
        }
    }
    c
}

/// 竖屏 GIF 帧示例画布（仅用于效果图演示，非设备 Flash 真实像素）。
pub fn sample_gif_frame() -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, (12, 16, 34));
    // 两层渐变色带 + 简笔星星，示意设备端 GIF 整帧被固件旋转到竖向。
    for y in 0..80 {
        let col = (
            (12 + y / 5) as u8,
            (18 + y / 4) as u8,
            (40 + y / 3) as u8,
        );
        c.fill_rect(0, y, PORTRAIT_W as i32, 1, col);
    }
    for (i, &(x, y, r)) in [(14i32, 22i32, 5i32), (60, 34, 3), (40, 14, 2), (24, 58, 3), (58, 68, 2)]
        .iter()
        .enumerate()
    {
        let col: Rgb = if i % 2 == 0 { (255, 225, 120) } else { (140, 200, 255) };
        c.filled_circle(x, y, r, col);
    }
    c.fill_rect(0, 110, PORTRAIT_W as i32, 1, (80, 110, 180));
    if let Some(f) = FontSet::try_load("./simhei.ttf", 15) {
        let t = "GIF 示例";
        let w = f.measure(t);
        draw_text(&mut c, t, (PORTRAIT_W as i32 - w) / 2, 120, Some(&f), (235, 240, 255), Anchor::LeftAscender);
    }
    c
}

/// 竖屏相册示例画布（仅用于效果图演示，非设备 Flash 真实像素）。
pub fn sample_photo_frame() -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, (18, 24, 30));
    // 简笔风景：天空渐变 + 远山 + 太阳 + 地面。
    for y in 0..96 {
        let t = y as f64 / 95.0;
        let r = (40.0 + 90.0 * t) as u8;
        let g = (70.0 + 70.0 * t) as u8;
        let b = (120.0 + 50.0 * t) as u8;
        c.fill_rect(0, y, PORTRAIT_W as i32, 1, (r, g, b));
    }
    c.filled_circle(58, 30, 11, (255, 215, 120));
    // 远山三角
    for x in 0..80 {
        let h = 34 + ((x as f64 - 18.0).abs() * 0.8) as i32;
        let top = 108 - h.min(34);
        c.fill_rect(x, top, 1, 108 - top, (46, 72, 92));
    }
    for x in 0..80 {
        let h = 24 + ((x as f64 - 56.0).abs() * 0.6) as i32;
        let top = 112 - h.min(24);
        c.fill_rect(x, top, 1, 112 - top, (30, 52, 68));
    }
    c.fill_rect(0, 108, PORTRAIT_W as i32, 52, (34, 66, 48));
    if let Some(f) = FontSet::try_load("./simhei.ttf", 14) {
        let t = "相册示例";
        let w = f.measure(t);
        draw_text(&mut c, t, (PORTRAIT_W as i32 - w) / 2, 132, Some(&f), (235, 240, 255), Anchor::LeftAscender);
    }
    c
}

/// 竖屏屏幕镜像示例画布（效果图演示用；不截取真实桌面，避免把用户画面写盘/发布）。
pub fn sample_screen_frame() -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, (18, 28, 46));
    // 顶部标题栏
    c.fill_rect(0, 0, PORTRAIT_W as i32, 14, (38, 60, 92));
    if let Some(f) = FontSet::try_load("./simhei.ttf", 10) {
        draw_text(&mut c, "桌面镜像", 4, 1, Some(&f), (230, 240, 255), Anchor::LeftAscender);
    }
    // 两个并排/上下堆叠的窗口卡片，示意把桌面画面适配成竖屏。
    c.fill_rect(6, 24, 68, 44, (30, 46, 70));
    c.stroke_rect(6, 24, 68, 44, (90, 140, 200));
    c.fill_rect(11, 31, 28, 5, (140, 190, 240));
    c.fill_rect(11, 41, 48, 3, (80, 110, 140));
    c.fill_rect(11, 48, 38, 3, (80, 110, 140));
    c.fill_rect(11, 55, 44, 3, (80, 110, 140));
    c.fill_rect(6, 76, 68, 44, (28, 44, 62));
    c.stroke_rect(6, 76, 68, 44, (70, 160, 140));
    c.fill_rect(11, 83, 22, 5, (120, 220, 190));
    c.fill_rect(11, 93, 50, 3, (85, 120, 115));
    c.fill_rect(11, 100, 36, 3, (85, 120, 115));
    c.fill_rect(11, 107, 42, 3, (85, 120, 115));
    // 底部状态条
    c.fill_rect(0, 148, PORTRAIT_W as i32, 12, (30, 44, 64));
    if let Some(f) = FontSet::try_load("./simhei.ttf", 9) {
        draw_text(&mut c, "竖屏 80x160", 4, 149, Some(&f), (170, 195, 220), Anchor::LeftAscender);
    }
    c
}

/// 竖屏相机视频示例画布（效果图演示用；不打开真实摄像头）。
pub fn sample_camera_frame() -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, (40, 36, 32));
    for y in 0..96 {
        let t = y as f64 / 95.0;
        let r = (40.0 + 70.0 * t) as u8;
        let g = (36.0 + 56.0 * t) as u8;
        let b = (32.0 + 44.0 * t) as u8;
        c.fill_rect(0, y, PORTRAIT_W as i32, 1, (r, g, b));
    }
    // 人像剪影：头 + 肩。
    c.filled_circle(40, 58, 21, (214, 184, 156));
    c.filled_circle(40, 142, 40, (78, 116, 168));
    c.fill_rect(0, 142, PORTRAIT_W as i32, 18, (40, 52, 66));
    // 取景四角
    let corner = (235, 240, 255);
    for (x, y, dx, dy) in [(8, 16, 1, 1), (72, 16, -1, 1), (8, 132, 1, -1), (72, 132, -1, -1)] {
        c.fill_rect(if dx > 0 { x } else { x - 9 }, y, 10, 1, corner);
        c.fill_rect(x, if dy > 0 { y } else { y - 9 }, 1, 10, corner);
    }
    if let Some(f) = FontSet::try_load("./simhei.ttf", 12) {
        let t = "相机预览";
        let w = f.measure(t);
        draw_text(&mut c, t, (PORTRAIT_W as i32 - w) / 2, 4, Some(&f), (255, 236, 200), Anchor::LeftAscender);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_canvas_sizes_and_black_default() {
        let c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, BG);
        assert_eq!(c.width, 80);
        assert_eq!(c.height, 160);
        assert_eq!(c.data.len(), 80 * 160 * 2);
    }

    #[test]
    fn fit_bitmap_to_portrait_letterboxes_landscape_upright() {
        // 160×80 横屏源，留黑边模式 → 80×40 居中（上下各 60 黑边）。
        let mut bgra = vec![0u8; 160 * 80 * 4];
        for px in bgra.chunks_exact_mut(4) {
            px[0] = 255; // B
            px[1] = 0;
            px[2] = 0; // R
            px[3] = 255;
        }
        let c = fit_bitmap_to_portrait(160, 80, &bgra, 0);
        assert_eq!(c.width, 80);
        assert_eq!(c.height, 160);
        assert_eq!(c.get_pixel(40, 2), (0, 0, 0)); // 顶部黑边
        assert_eq!(c.get_pixel(40, 80), (0, 0, 255)); // 中间红色
        assert_eq!(c.get_pixel(40, 158), (0, 0, 0)); // 底部黑边
    }

    #[test]
    fn fit_bitmap_to_portrait_fills_cropped() {
        let mut bgra = vec![0u8; 160 * 80 * 4];
        for px in bgra.chunks_exact_mut(4) {
            // 纯蓝（BGRA → RGB 255 红? 这里 B=255、R=0 → (0,0,255) 蓝）。
            px[0] = 255;
            px[1] = 0;
            px[2] = 0;
            px[3] = 255;
        }
        let c = fit_bitmap_to_portrait(160, 80, &bgra, 1);
        // 裁剪铺满后中央 80×80 蓝色区域放大到上下各 80 行。
        assert_eq!(c.get_pixel(40, 10), (0, 0, 255));
        assert_eq!(c.get_pixel(40, 150), (0, 0, 255));
        assert_eq!(c.get_pixel(2, 80), (0, 0, 255));
    }

    #[test]
    fn fit_bitmap_to_portrait_uses_portrait_source_upright() {
        // 70×160 竖屏源留黑边：按比例缩放到 70×160 居中，左右各 5px 黑边，不旋转。
        let mut bgra = vec![0u8; 70 * 160 * 4];
        for (i, px) in bgra.chunks_exact_mut(4).enumerate() {
            let y = i / 70;
            px[0] = 0;
            px[1] = 0;
            px[2] = if y < 80 { 255 } else { 0 }; // 上半红、下半黑
            px[3] = 255;
        }
        let c = fit_bitmap_to_portrait(70, 160, &bgra, 0);
        // 上下仍为红（上半）与黑（下半），说明方向未旋转；两侧黑边。
        assert_eq!(c.get_pixel(40, 20), (255, 0, 0));
        assert_eq!(c.get_pixel(40, 140), (0, 0, 0));
        assert_eq!(c.get_pixel(1, 80), (0, 0, 0)); // 左侧黑边
        assert_eq!(c.get_pixel(6, 20), (255, 0, 0)); // 进入画面
    }

    #[test]
    fn sample_frames_are_portrait() {
        assert_eq!((sample_gif_frame().width, sample_gif_frame().height), (80, 160));
        assert_eq!((sample_photo_frame().width, sample_photo_frame().height), (80, 160));
        assert_eq!((sample_screen_frame().width, sample_screen_frame().height), (80, 160));
        assert_eq!((sample_camera_frame().width, sample_camera_frame().height), (80, 160));
    }
}

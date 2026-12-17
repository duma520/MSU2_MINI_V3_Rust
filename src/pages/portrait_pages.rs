//! 竖屏专页：网络流量监控（竖屏）与磁盘读写（竖屏）。
//!
//! 物理屏竖着挂的时候，普通横屏页面会被设备整体转 90° 变成侧躺。这两页改为
//! 先在 80×160 的逻辑竖屏画布上排版，再按设备当前方向做反向预旋转，得到
//! 160×80 的设备帧（见 `render::portrait`）。
//!
//! 版面（对齐需求草图）：
//! - 顶部一行速率文字（网络：上传；磁盘：读取），用上行/读的颜色；
//! - 底部一行速率文字（网络：下载；磁盘：写入），用下行/写的颜色；
//! - 中间两条并排的竖直带，左带=上传/读取，右带=下载/写入；
//! - 每条带由若干根**水平**短柱自上而下堆叠而成，柱长代表该秒速率；
//! - 左带柱子右对齐（从右缘向左伸），右带柱子左对齐（从左缘向右伸）；
//! - 上传/读取的历史从下往上滚：最新样本在最底行，旧样本逐格上移；
//! - 下载/写入的历史从上往下滚：最新样本在最顶行，旧样本逐格下移。

use std::sync::Arc;

use crate::config::color::Rgb;
use crate::config;
use crate::device::runtime::Device;
use crate::hwmon;
use crate::render::font::{self, Anchor};
use crate::render::pages_render::{self as pr, BarColorFn, Series};
use crate::render::portrait::{self, PORTRAIT_H, PORTRAIT_W};
use crate::render::Canvas;
use crate::util::time_fmt::mono_secs;

use super::graph_pages::resolve_bar_color;

// ==================== 竖屏版面常量（逻辑 80×160） ====================

/// 顶/底速率文字的字号（放不下时自动缩小，最小 8）。
const TEXT_PX: u32 = 16;
/// 文字与画布左右边缘的最小留白。
const TEXT_MARGIN: i32 = 2;
/// 两条竖直带：左带 x 范围 [9, 37]，右带 [42, 70]，各宽 29，左右留边 9、中缝 4。
const LEFT_X: i32 = 9;
const RIGHT_X: i32 = 42;
const BAND_W: i32 = 29;
/// 带的纵向范围：y ∈ [17, 141]，高 125。
const BAND_TOP: i32 = 17;
const BAND_H: i32 = 125;
/// 每根水平柱的厚度（也是纵向步长）。
const BAR_T: i32 = 2;
/// 每条带能容纳的柱子数（62 根，占 124 像素，余 1 像素）。
const BAND_SLOTS: usize = (BAND_H as usize) / (BAR_T as usize);
/// 底部文字的绘制 y（字号 16 → 占 143..159）。
const BOTTOM_Y: i32 = PORTRAIT_H as i32 - 17;

/// 竖屏页内容（文字 + 两条历史序列 + 背景色）。
pub struct PortraitContent<'a> {
    pub top_text: &'a str,
    pub bottom_text: &'a str,
    pub top_color: Rgb,
    pub bottom_color: Rgb,
    pub first: &'a Series,
    pub second: &'a Series,
    pub bg: Rgb,
}

/// 把速率格式化成草图里的样式（`734.0B/s`、`9.6KB/s`）。
pub fn fmt_rate(bytes_per_sec: f64) -> String {
    format!("{}/s", hwmon::sizeof_fmt(bytes_per_sec, "B", 1024.0).trim())
}

/// 在竖屏画布上居中画一行速率文字（自动缩字号以放进 80 宽）。
fn draw_rate(canvas: &mut Canvas, text: &str, y: i32, color: Rgb) {
    if text.is_empty() {
        return;
    }
    let px = pr::fit_px(text, TEXT_PX, PORTRAIT_W as i32 - TEXT_MARGIN * 2, 8);
    if let Some(f) = pr::font(px) {
        let w = f.measure(text);
        let x = ((PORTRAIT_W as i32 - w) / 2).max(0);
        font::draw_text(canvas, text, x, y, Some(&f), color, Anchor::LeftAscender);
    }
}

/// 画一条竖直带的历史柱。
///
/// - `scroll_up = true`（上传/读取）：最新样本在最底槽位，旧样本向上一格；
/// - `scroll_up = false`（下载/写入）：最新样本在最顶槽位，旧样本向下一格；
/// - `anchor_right = true`（左带）：柱子贴右缘，长度向左伸；
/// - `anchor_right = false`（右带）：柱子贴左缘，长度向右伸。
fn draw_band(
    canvas: &mut Canvas,
    series: &Series,
    x_band: i32,
    scroll_up: bool,
    anchor_right: bool,
    resolve: BarColorFn<'_>,
) {
    let data = &series.data;
    // 只用最近 BAND_SLOTS 个样本（Series 长度固定 80，多出来的旧样本忽略）。
    let start = data.len().saturating_sub(BAND_SLOTS);
    let window = &data[start..];
    let count = window.len();
    if count == 0 {
        return;
    }
    let max_value = window.iter().copied().fold(1.0f64, f64::max).max(1.0);

    for (i, &v) in window.iter().enumerate() {
        if v <= 0.0 {
            continue;
        }
        let len = (((v.max(0.0) / max_value) * BAND_W as f64).round() as i32).clamp(1, BAND_W);
        // i=0 是最旧样本，i=count-1 是最新样本。
        let slot = if scroll_up {
            // 最新在底槽：样本不足时也向底部对齐
            (BAND_SLOTS - count) + i
        } else {
            // 最新在顶槽：样本不足时也向顶部对齐
            (count - 1) - i
        };
        let y = BAND_TOP + slot as i32 * BAR_T;
        let x = if anchor_right { x_band + BAND_W - len } else { x_band };
        canvas.fill_rect(x, y, len, BAR_T, resolve("", v));
    }
}

/// 合成一张逻辑竖屏画布（80×160）。
pub fn compose_portrait(content: &PortraitContent<'_>, resolve: BarColorFn<'_>) -> Canvas {
    let mut canvas = Canvas::filled(PORTRAIT_W, PORTRAIT_H, content.bg);
    draw_rate(&mut canvas, content.top_text, 0, content.top_color);
    draw_rate(&mut canvas, content.bottom_text, BOTTOM_Y, content.bottom_color);
    // 左带：上传/读取，柱子从右缘向左伸，从下往上滚动。
    draw_band(&mut canvas, content.first, LEFT_X, true, true, resolve);
    // 右带：下载/写入，柱子从左缘向右伸，从上往下滚动。
    draw_band(&mut canvas, content.second, RIGHT_X, false, false, resolve);
    canvas
}

/// 取出当前真正发给设备的显示方向码。
///
/// 注意不能读 `rt.config.lcd_change`（那是设备配置里的期望值，可能和实际发送的
/// `lcd_change_now` 不一致）；`render_current` 每轮同步方向时都会更新它。
fn current_direction(dev: &Arc<Device>) -> i32 {
    dev.rt().lcd_change_now
}

/// 文本颜色：非空用配置色，为空时回退到备用配置色。
fn color_or(primary: &str, fallback: &str) -> Rgb {
    let p = primary.trim();
    if p.is_empty() {
        pr::cfg_color(fallback)
    } else {
        pr::cfg_color(p)
    }
}

// ==================== 网络流量监控（竖屏） ====================

/// 竖屏网络流量页：上=上传速率，下=下载速率，左=上传柱（向上滚），右=下载柱（向下滚）。
///
/// 版面固定为竖屏样式，没有「回落到横屏页」的分支：方向切换只在本页内翻转 180°。
pub fn show_netspeed_portrait(dev: &Arc<Device>) -> Result<(), String> {
    // 固件方向码由 render_current 归一到 0..=3 并写进 `lcd_change_now`；这里再兜底取模。
    let dir = current_direction(dev).rem_euclid(4);
    let flip = dev.rt().config.portrait_flip != 0;

    // —— 采样逻辑与 show_netspeed 完全一致（共用 rt 里的累计量与平滑缓存） ——
    // 一次取齐：`dev.rt().a || dev.rt().b` 会在持锁期间再次加锁而自锁。
    let first = {
        let rt = dev.rt();
        rt.state_change == 1 || rt.netspeed_last.is_none()
    };
    if first {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
        // 减 1ms：保证第一帧能算出非零的 elapsed
        dev.rt().netspeed_last_time = mono_secs() - 0.001;
        dev.rt().netspeed_last = Some(hwmon::sys_refresh::net_totals());
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    let now = mono_secs();
    let interval = dev.refresh_interval_secs();
    let (sent_total, recv_total) = hwmon::sys_refresh::net_totals();
    let last_snap = {
        let rt = dev.rt();
        (rt.netspeed_last, rt.netspeed_last_time)
    };
    let (last_total, last_time) = match last_snap {
        (Some(v), t) => (v, t),
        (None, _) => {
            dev.rt().netspeed_last = Some((sent_total, recv_total));
            dev.rt().netspeed_last_time = now;
            return Ok(());
        }
    };
    let dt = (now - last_time).max(0.001);
    let sent_rate = (sent_total.saturating_sub(last_total.0)) as f64 / dt;
    let recv_rate = (recv_total.saturating_sub(last_total.1)) as f64 / dt;

    // 半速平滑：显示值 = 上一帧的一半 + 本帧测得的一半，与横屏页同口径。
    let new_half = ((sent_rate / 2.0) as u64, (recv_rate / 2.0) as u64);
    let prev_half = dev.rt().last_data_half;
    let shown_sent = (prev_half.0 + new_half.0) as f64;
    let shown_recv = (prev_half.1 + new_half.1) as f64;

    {
        let mut rt = dev.rt();
        rt.netspeed_last = Some((sent_total, recv_total));
        rt.netspeed_last_time = now;
        rt.last_data_half = new_half;
        rt.netspeed_plot.first.push(shown_sent);
        rt.netspeed_plot.second.push(shown_recv);
        // 目标刷新间隔来自「设置 → 通用 → 屏幕刷新间隔」，默认 200ms。
        rt.wait_time += interval - dt;
    }

    let (cfg, plot) = {
        let rt = dev.rt();
        (rt.config.clone(), rt.netspeed_plot.clone())
    };

    // 文字配色与横屏流量页同口径：经典模式都用通用文字色，否则用上下行配色。
    let (up_color, down_color) = if cfg.netspeed_mode == "经典" {
        (cfg.text_color(), cfg.text_color())
    } else {
        (
            pr::cfg_color(&cfg.netspeed_up_color),
            pr::cfg_color(&cfg.netspeed_down_color),
        )
    };
    let bg = pr::cfg_color(&cfg.netspeed_bg_color);
    let top = fmt_rate(shown_sent);
    let bottom = fmt_rate(shown_recv);
    let content = PortraitContent {
        top_text: &top,
        bottom_text: &bottom,
        top_color: up_color,
        bottom_color: down_color,
        first: &plot.first,
        second: &plot.second,
        bg,
    };
    let resolve = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    let logical = compose_portrait(&content, &resolve);
    let frame = portrait::portrait_to_device(&logical, dir, flip)
        .ok_or_else(|| "当前显示方向下竖屏页无法正立".to_string())?;
    // 预览始终显示设计正立图（80×160）：`portrait_flip` 只改变发给设备的帧的预旋转
    // 方向，用来抵消不同安装旋向；设置正确时实物与人眼看到的都是这张正立图。
    super::send_canvas_with_preview(dev, &frame, &logical)?;

    let w = dev.rt().wait_time;
    if w > 0.0 {
        dev.power_wait(w);
    }
    Ok(())
}

// ==================== 磁盘读写（竖屏） ====================

/// 竖屏磁盘读写页：上=读取速率，下=写入速率，左=读取柱（向上滚），右=写入柱（向下滚）。
///
/// 版面固定为这一种样式（不受 `diskio_mode` 的经典/经典2/网速样式影响），没有横屏回落。
pub fn show_diskio_portrait(dev: &Arc<Device>) -> Result<(), String> {
    let dir = current_direction(dev).rem_euclid(4);
    let flip = dev.rt().config.portrait_flip != 0;

    // —— 采样逻辑与 show_diskio 完全一致 ——
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.rt().diskio_last = None;
        dev.rt().diskio_last_time = mono_secs() - 0.001;
        dev.rt().diskio_plot = pr::PlotPair::default();
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    let now = mono_secs();
    let interval = dev.refresh_interval_secs();
    let (rd, wr) = hwmon::sys_refresh::disk_totals();
    let last_snap = {
        let rt = dev.rt();
        (rt.diskio_last, rt.diskio_last_time)
    };
    let (rates, dt) = match last_snap {
        (Some((r0, w0)), t0) => {
            let dt = (now - t0).max(0.001);
            (
                (
                    (rd.saturating_sub(r0)) as f64 / dt,
                    (wr.saturating_sub(w0)) as f64 / dt,
                ),
                dt,
            )
        }
        (None, _) => ((0.0, 0.0), 1.0),
    };
    {
        let mut rt = dev.rt();
        rt.diskio_last = Some((rd, wr));
        rt.diskio_last_time = now;
        rt.diskio_plot.first.push(rates.0);
        rt.diskio_plot.second.push(rates.1);
        rt.wait_time += interval - dt;
    }

    let (cfg, plot) = {
        let rt = dev.rt();
        (rt.config.clone(), rt.diskio_plot.clone())
    };

    let read_color = color_or(&cfg.diskio_value_read_color, &cfg.diskio_read_color);
    let write_color = color_or(&cfg.diskio_value_write_color, &cfg.diskio_write_color);
    let bg = pr::cfg_color(&cfg.diskio_bg_color);
    let top = fmt_rate(rates.0);
    let bottom = fmt_rate(rates.1);
    let content = PortraitContent {
        top_text: &top,
        bottom_text: &bottom,
        top_color: read_color,
        bottom_color: write_color,
        first: &plot.first,
        second: &plot.second,
        bg,
    };
    let resolve = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    let logical = compose_portrait(&content, &resolve);
    let frame = portrait::portrait_to_device(&logical, dir, flip)
        .ok_or_else(|| "当前显示方向下竖屏页无法正立".to_string())?;
    // 与网络流量竖屏页一致：预览固定为设计正立图，flip 只作用于发送帧。
    super::send_canvas_with_preview(dev, &frame, &logical)?;

    let w = dev.rt().wait_time;
    if w > 0.0 {
        dev.power_wait(w);
    }
    Ok(())
}

/// 供其它模块/测试查询：某个设备配置是否属于竖屏专页。
pub fn is_portrait_page(page_id: i32) -> bool {
    page_id == config::NETSPEED_PORTRAIT_PAGE_ID || page_id == config::DISKIO_PORTRAIT_PAGE_ID
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgb = (255, 255, 255);
    const BLACK: Rgb = (0, 0, 0);

    fn white_resolver(_row: &str, _v: f64) -> Rgb {
        WHITE
    }

    /// 构造一条固定的 80 样本序列：越界窗口之外的最旧样本故意放一个巨大值，
    /// 用来验证「只取最近 62 个样本」；窗口内最新=1000、次新=500，其余为 0。
    fn sample_series() -> Series {
        let mut data = vec![0.0f64; 80];
        data[0] = 1.0e9; // 窗口外（80-62=18，索引 0..17 会被丢弃）
        data[17] = 1.0e9; // 紧邻窗口外
        data[78] = 500.0; // 次新
        data[79] = 1000.0; // 最新
        Series { data, cap: 80 }
    }

    fn empty_series() -> Series {
        Series { data: vec![0.0; 80], cap: 80 }
    }

    fn content<'a>(first: &'a Series, second: &'a Series) -> PortraitContent<'a> {
        PortraitContent {
            top_text: "734.0B/s",
            bottom_text: "9.6KB/s",
            top_color: WHITE,
            bottom_color: WHITE,
            first,
            second,
            bg: BLACK,
        }
    }

    #[test]
    fn fmt_rate_matches_sketch_style() {
        assert_eq!(fmt_rate(734.0), "734.0B/s");
        assert_eq!(fmt_rate(9.6 * 1024.0), "9.6KB/s");
    }

    #[test]
    fn logical_canvas_is_portrait_80x160() {
        let s = empty_series();
        let c = compose_portrait(&content(&s, &s), &white_resolver);
        assert_eq!((c.width, c.height), (80, 160));
    }

    #[test]
    fn newest_upload_bar_is_at_bottom_and_right_anchored() {
        // 左带窗口内最新样本 = 1000（窗口最大）→ 满长 29，位于最底槽 y = 17+61*2 = 139
        let up = sample_series();
        let down = empty_series();
        let c = compose_portrait(&content(&up, &down), &white_resolver);
        // 满长贴右缘：x ∈ [9, 37]
        assert_eq!(c.get_pixel(9, 139), WHITE);
        assert_eq!(c.get_pixel(37, 139), WHITE);
        // 左边距 8 是背景
        assert_eq!(c.get_pixel(8, 139), BLACK);
        // 右侧两行都被柱子占满（厚度 2）
        assert_eq!(c.get_pixel(9, 140), WHITE);

        // 次新样本 500 → 一半长度 15（四舍五入），槽位在上方一格 y = 17+60*2 = 137，右对齐
        assert_eq!(c.get_pixel(23, 137), WHITE);
        assert_eq!(c.get_pixel(37, 137), WHITE);
        assert_eq!(c.get_pixel(22, 137), BLACK);
        // 次新在最新的上方 → 上传柱随时间向上滚
        assert!(137 < 139);
    }

    #[test]
    fn newest_download_bar_is_at_top_and_left_anchored() {
        // 右带窗口内最新样本 = 1000 → 满长 29，位于最顶槽 y = 17，贴左缘 x ∈ [42, 70]
        let up = empty_series();
        let down = sample_series();
        let c = compose_portrait(&content(&up, &down), &white_resolver);
        assert_eq!(c.get_pixel(42, 17), WHITE);
        assert_eq!(c.get_pixel(70, 17), WHITE);
        assert_eq!(c.get_pixel(71, 17), BLACK);
        assert_eq!(c.get_pixel(42, 18), WHITE);

        // 次新样本 500 → 长度 15，槽位在下方一格 y = 19，左对齐
        assert_eq!(c.get_pixel(42, 19), WHITE);
        assert_eq!(c.get_pixel(56, 19), WHITE);
        assert_eq!(c.get_pixel(57, 19), BLACK);
        // 次新在最新的下方 → 下载柱随时间向下滚
        assert!(19 > 17);
        // 中缝是背景
        assert_eq!(c.get_pixel(40, 17), BLACK);
        assert_eq!(c.get_pixel(71, 19), BLACK);
    }

    #[test]
    fn only_last_62_samples_are_used() {
        // 窗口外 data[0]/data[17] = 1e9 若被算进最大值，最新样本的柱长会被压成 0~1px；
        // 上面两个用例里最新柱是满长 29，说明窗口外样本确实被忽略。
        let s = sample_series();
        let c = compose_portrait(&content(&s, &s), &white_resolver);
        assert_eq!(c.get_pixel(37, 139), WHITE);
        assert_eq!(c.get_pixel(70, 17), WHITE);
    }

    #[test]
    fn zero_and_negative_samples_draw_nothing() {
        let mut s = empty_series();
        s.data[79] = -5.0;
        s.data[78] = 0.0;
        let c = compose_portrait(&content(&s, &s), &white_resolver);
        // 整条左带/右带都应是背景色
        for y in BAND_TOP..(BAND_TOP + BAND_H) {
            assert_eq!(c.get_pixel(20, y), BLACK, "左带 y={y} 不该有柱");
            assert_eq!(c.get_pixel(60, y), BLACK, "右带 y={y} 不该有柱");
        }
    }

    #[test]
    fn bars_never_exceed_band_width_and_bands_do_not_overlap() {
        // 让两列在满幅情况下逐行检查边界：左带只占 [9,37]，右带只占 [42,70]
        let s = sample_series();
        let c = compose_portrait(&content(&s, &s), &white_resolver);
        for y in BAND_TOP..(BAND_TOP + BAND_H) {
            for x in [0, 8, 38, 39, 40, 41, 71, 72, 79] {
                assert_eq!(c.get_pixel(x, y), BLACK, "({x},{y}) 应留黑，不越带");
            }
        }
    }

    #[test]
    fn short_series_is_aligned_to_scroll_edge() {
        // 样本不足 62 根时的鲁棒性：只给 3 个样本（都非零，最新最大）
        let mut s = Series { data: vec![100.0, 500.0, 1000.0], cap: 3 };
        s.cap = 80; // 以任意长度数据测试，不代表真实 Series
        let c = compose_portrait(&content(&s, &s), &white_resolver);
        // 上传：向底部对齐，最新在底槽 y=139，旧的上面两格 y=135、137
        assert_eq!(c.get_pixel(37, 139), WHITE);
        assert_eq!(c.get_pixel(37, 137), WHITE);
        assert_eq!(c.get_pixel(37, 135), WHITE);
        // 下载：向顶部对齐，最新在顶槽 y=17，旧的下面两格 y=19、21
        assert_eq!(c.get_pixel(42, 17), WHITE);
        assert_eq!(c.get_pixel(42, 19), WHITE);
        assert_eq!(c.get_pixel(42, 21), WHITE);
        // 远处不该有柱
        assert_eq!(c.get_pixel(20, 100), BLACK);
        assert_eq!(c.get_pixel(60, 100), BLACK);
    }

    #[test]
    fn portrait_page_ids_are_recognized() {
        assert!(is_portrait_page(config::NETSPEED_PORTRAIT_PAGE_ID));
        assert!(is_portrait_page(config::DISKIO_PORTRAIT_PAGE_ID));
        assert!(!is_portrait_page(config::NETSPEED_PAGE_ID));
        assert!(!is_portrait_page(config::DISKIO_PAGE_ID));
    }
}

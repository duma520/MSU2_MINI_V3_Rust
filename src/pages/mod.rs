//! 页面渲染总调度：对应 Python `MSN_Device_1_State_machine()`。
//!
//! 分派顺序**不能变**（历史上按这个顺序修过多次串台 bug）：
//! 屏号提示 → 投屏覆盖 → 页面本身。
//!
//! 每轮渲染前只做「本屏自己的」方向检查：
//! - 页面号、方向码、竖屏翻转全部取自本屏 `rt.config`，不写共享配置
//!   （共享配置写操作会让一屏的翻页/切方向串到另一屏）；
//! - 仅当「配置目标 ≠ 已生效方向」或明确 `force_lcd_reset` 时才发 `lcd_state()`；
//!   不再定时无条件重发方向码（固件收到重复的同一方向码时画面会翻转 180°，
//!   曾经是「竖屏页面隔十几秒自动变反」的根因）；
//! - 竖屏专页的固件方向码归一到 `0..=3`（该范围内竖版图可以正立），
//!   回到横屏页时再按配置的原始方向码（含 4..7）恢复。

pub mod cache;
pub mod device_portrait;
pub mod device_pages;
pub mod gauge_pages;
pub mod graph_pages;
pub mod net_pages;
pub mod portrait_gallery;
pub mod portrait_layout;
pub mod portrait_pages;
pub mod text_pages;

use std::sync::Arc;

use crate::config;
use crate::device::lcd;
use crate::device::runtime::Device;
use crate::util::time_fmt::mono_secs;

/// 页面列表（按 ID 升序，用于翻页）。
pub fn all_page_ids() -> Vec<i32> {
    config::PAGE_ID_CN.iter().map(|(id, _)| *id).collect()
}

/// 下一页。
pub fn next_page_id(cur: i32) -> i32 {
    let ids = all_page_ids();
    match ids.iter().position(|&x| x == cur) {
        Some(i) => ids[(i + 1) % ids.len()],
        None => ids[0],
    }
}

/// 上一页。
pub fn prev_page_id(cur: i32) -> i32 {
    let ids = all_page_ids();
    match ids.iter().position(|&x| x == cur) {
        Some(0) => ids[ids.len() - 1],
        Some(i) => ids[i - 1],
        None => ids[0],
    }
}

/// LCD 看门狗间隔（`MSU2_MINI_LCD_WATCHDOG_S`，默认 15 秒；`MSU2_MINI_NO_LCD_WATCHDOG=1` 关闭）。
pub fn watchdog_seconds() -> f64 {
    if crate::util::env_flag("MSU2_MINI_NO_LCD_WATCHDOG") {
        return f64::MAX;
    }
    crate::util::env_f64("MSU2_MINI_LCD_WATCHDOG_S", 15.0, 0.0, 3600.0)
}

/// 静态页指纹循环：内容没变就不重发（对齐 Python `_static_page_loop`）。
///
/// 静态页（相册、关于、纪念日、待办、农历）内容可能一整天都不变，
/// 每帧重发 25KB 既费电又白白占用串口。
fn static_loop<F>(dev: &Arc<Device>, fp: &str, render: F) -> Result<(), String>
where
    F: FnOnce(&Arc<Device>) -> Result<(), String>,
{
    if dev.rt().state_change == 0 {
        if dev.rt().static_fp.as_deref() == Some(fp) {
            dev.power_wait(5.0);
            return Ok(());
        }
        dev.rt().static_fp = Some(fp.to_string());
    } else {
        dev.rt().static_fp = Some(fp.to_string());
    }
    render(dev)
}

/// 渲染当前页。返回 `Err` 时由调用方置 `force_lcd_reset` 并隔离该轮。
pub fn render_current(dev: &Arc<Device>) -> Result<(), String> {
    // ① 本屏页面号（每屏独立，不改共享 store）
    let page = dev.rt().state_machine;

    // ② 方向检查：目标取自本屏配置；竖屏专页用固件码 0..=3（norm），
    //    进入竖屏页时若配置是 4..7 只归一这一次，离开后自动恢复原始码。
    let target = {
        let rt = dev.rt();
        let want = rt
            .config
            .lcd_change
            .rem_euclid(config::LCD_STATE_MESSAGE_CN.len() as i32);
        // 竖屏开关打开时，会被重排/重绘成竖屏布局的页面按竖屏口归一方向码（0~3）；
        // 整帧像素在设备 Flash 里的 GIF/相册无法重排，改用固件旋转方向抵消安装角度。
        let pl = rt.config.portrait_layout != 0;
        if pl && portrait_layout::firmware_vertical_page(rt.state_machine) {
            portrait_layout::firmware_vertical_direction(rt.config.portrait_flip != 0)
        } else if portrait_pages::is_portrait_page(rt.state_machine)
            || (pl && portrait_layout::page_supported(rt.state_machine))
        {
            want.rem_euclid(4)
        } else {
            want
        }
    };
    let need_reset = {
        let rt = dev.rt();
        rt.force_lcd_reset || rt.lcd_change_now != target
    };
    if need_reset {
        let ok = lcd::lcd_state(dev, target);
        if ok {
            {
                let mut rt = dev.rt();
                rt.lcd_change_now = target;
                rt.force_lcd_reset = false;
                rt.last_lcd_watchdog_time = mono_secs();
                // 静态页被 lcd_state 清屏后必须补一次重绘
                if config::is_static_redraw_page(rt.state_machine) {
                    rt.state_change = 1;
                    rt.static_fp = None;
                }
            }
            // 方向切换后有一小段串口静默期（0.2s）：等它过去再画，
            // 否则紧随其后的绘制命令会被记成「静默期内插命令」。
            crate::device::frame::wait_quiet_window(dev, 0.5);
        } else {
            // 失败时不要把新方向记成已生效：下轮重试（设备状态已由 lcd_state 置 0）
            dev.rt().force_lcd_reset = true;
            return Err(format!("设置显示方向失败（目标方向码 {target}）"));
        }
    }

    // ④ 外部投屏帧优先（覆盖模式）：任何页面都能被顶掉。
    //    Python 里这是 `_api_try_overlay()`，插在页面分派之前。
    if crate::api::cmd::try_overlay(dev) {
        return Ok(());
    }

    // ⑤ 分派
    // 竖屏开关打开时：网络流量 / 磁盘读写直接复用现成专用竖屏版（构图更合理）。
    {
        let pl = dev.rt().config.portrait_layout != 0;
        if pl && page == config::NETSPEED_PAGE_ID {
            return portrait_pages::show_netspeed_portrait(dev);
        }
        if pl && page == config::DISKIO_PAGE_ID {
            return portrait_pages::show_diskio_portrait(dev);
        }
    }
    match page {
        config::PCTIME_PAGE_ID => {
            if portrait_layout::active_for(dev, page) {
                device_portrait::show_pc_time_portrait(dev)
            } else {
                device_pages::show_pc_time(dev)
            }
        }
        config::PHOTO_PAGE_ID => static_loop(dev, "photo", device_pages::show_photo),
        // GIF / 相册：内容像素在设备 Flash 里读不到，竖屏时仅把整幅画面按固件方向
        // 旋转到竖向铺满 160×80 的竖屏口（方向目标见上方 `target` 的计算）。
        config::SCREEN_PAGE_ID | config::CAMERA_VIDEO_ID => {
            if portrait_layout::active_for(dev, page) {
                device_portrait::show_screen_portrait(dev)
            } else {
                device_pages::show_screen(dev)
            }
        }
        config::STATE_PAGE_ID => {
            if portrait_layout::active_for(dev, page) {
                device_portrait::show_pc_state_portrait(dev)
            } else {
                device_pages::show_pc_state(dev)
            }
        }
        config::NETSPEED_PAGE_ID => graph_pages::show_netspeed(dev),
        config::NETSPEED_PORTRAIT_PAGE_ID => portrait_pages::show_netspeed_portrait(dev),
        config::CUSTOM1_PAGE_ID => graph_pages::show_custom_two_rows(dev),
        config::CUSTOM2_PAGE_ID => graph_pages::show_full_custom(dev),
        config::ABOUT_PAGE_ID => static_loop(dev, "about", text_pages::show_about),
        config::MARQUEE_PAGE_ID => text_pages::show_marquee(dev),
        config::DISKIO_PAGE_ID => graph_pages::show_diskio(dev),
        config::DISKIO_PORTRAIT_PAGE_ID => portrait_pages::show_diskio_portrait(dev),
        config::PING_PAGE_ID => text_pages::show_ping(dev),
        config::PROC_PAGE_ID => text_pages::show_proc(dev),
        config::TIMER_PAGE_ID => text_pages::show_timer(dev),
        config::MEMO_PAGE_ID => {
            let fp = text_pages::memo_fingerprint(dev);
            static_loop(dev, &fp, text_pages::show_memo)
        }
        config::TODO_PAGE_ID => {
            let fp = text_pages::todo_fingerprint(dev);
            static_loop(dev, &fp, text_pages::show_todo)
        }
        config::WORLDCLOCK_PAGE_ID => text_pages::show_worldclock(dev),
        config::LUNAR_PAGE_ID => {
            let fp = format!("lunar{}", crate::util::time_fmt::now_date());
            static_loop(dev, &fp, text_pages::show_lunar)
        }
        config::GAUGE_PAGE_ID => gauge_pages::show_gauge(dev),
        config::HWDETAIL_PAGE_ID => gauge_pages::show_hwdetail(dev),
        config::WEATHER_PAGE_ID => net_pages::show_weather(dev),
        config::CRYPTO_PAGE_ID => net_pages::show_crypto(dev),
        config::HOTSEARCH_PAGE_ID => net_pages::show_hotsearch(dev),
        config::BATTERY_PAGE_ID => net_pages::show_battery(dev),
        config::DEEPSEEK_PAGE_ID => net_pages::show_deepseek(dev),
        config::MUSIC_PAGE_ID => net_pages::show_music(dev),
        config::API_PAGE_ID => net_pages::show_api(dev),
        config::GIF_PAGE_ID => device_pages::show_gif(dev),
        // 未知页面 → 回落动图（sanitize 已经把非法值改掉了，这里只是兜底）
        _ => device_pages::show_gif(dev),
    }
}

/// 页面通用的「首帧处理」：清标志 + 载入地址窗口。
///
/// 返回 `true` 表示这是首帧（调用方通常要做额外初始化）。
pub fn first_frame(dev: &Arc<Device>, w: u32, h: u32) -> bool {
    let first = dev.rt().state_change == 1;
    if first {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
        let (w2, h2) = if w == 0 {
            let rt = dev.rt();
            lcd::effective_lcd_size(&rt.config.lcd_size, &rt.lcd_size_detected)
        } else {
            (w, h)
        };
        lcd::lcd_add(dev, 0, 0, w2, h2);
    }
    first
}

/// 把画布发到屏幕（自动加窗口命令，一次写出）。
pub fn send_canvas(dev: &Arc<Device>, canvas: &crate::render::Canvas) -> Result<(), String> {
    // 竖屏开关打开且当前页属于可重排画布页：横屏画布 → 竖屏重排 → 预旋转发送。
    {
        let page = dev.rt().state_machine;
        if portrait_layout::active_for(dev, page)
            && canvas.width == config::SHOW_WIDTH
            && canvas.height == config::SHOW_HEIGHT
        {
            let logical = portrait_layout::reflow(canvas);
            return portrait_layout::send_portrait(dev, &logical);
        }
    }
    let ok = crate::device::frame::send_canvas(dev, canvas);
    if ok {
        Ok(())
    } else {
        Err("整帧发送失败".to_string())
    }
}

/// 发送设备帧，同时把「人眼所见」的预览图单独交给界面：
/// 竖屏专页的设备帧是做反向预旋转后的 160×80，而预览要的是正立 80×160。
pub fn send_canvas_with_preview(
    dev: &Arc<Device>,
    canvas: &crate::render::Canvas,
    preview: &crate::render::Canvas,
) -> Result<(), String> {
    if portrait_layout::capture_is_on() {
        portrait_layout::capture_store(preview.clone());
        return Ok(());
    }
    let ok = crate::device::frame::send_canvas_with_preview(dev, canvas, preview);
    if ok {
        Ok(())
    } else {
        Err("整帧发送失败".to_string())
    }
}

/// 纯文字页通用：居中画一行字发出去。
pub fn simple_text(
    dev: &Arc<Device>,
    text: &str,
    px: u32,
    front: config::color::Rgb,
    back: config::color::Rgb,
) -> Result<(), String> {
    {
        let page = dev.rt().state_machine;
        if portrait_layout::active_for(dev, page) {
            let logical = portrait_layout::simple_text_canvas(text, px, front, back);
            return portrait_layout::send_portrait(dev, &logical);
        }
    }
    let mut canvas = crate::render::Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, back);
    crate::render::pages_render::draw_centered(&mut canvas, text, px, front, back);
    send_canvas(dev, &canvas)
}

/// 多行文字页通用：按行距逐行画，左对齐 x=4。
#[allow(clippy::too_many_arguments)]
pub fn lines_text(
    dev: &Arc<Device>,
    lines: &[String],
    px: u32,
    front: config::color::Rgb,
    back: config::color::Rgb,
    start_y: i32,
    line_h: i32,
    x: i32,
) -> Result<(), String> {
    {
        let page = dev.rt().state_machine;
        if portrait_layout::active_for(dev, page) {
            let logical = portrait_layout::lines_canvas(lines, px, front, back);
            return portrait_layout::send_portrait(dev, &logical);
        }
    }
    let mut canvas = crate::render::Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, back);
    if let Some(f) = crate::render::pages_render::font(px) {
        for (i, line) in lines.iter().enumerate() {
            crate::render::font::draw_text(
                &mut canvas,
                line,
                x,
                start_y + i as i32 * line_h,
                Some(&f),
                front,
                crate::render::font::Anchor::LeftAscender,
            );
        }
    }
    send_canvas(dev, &canvas)
}

/// 给 UI 用的日志辅助（避免每帧刷屏）。
mod log {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use crate::util::log as inner;
    use crate::util::time_fmt::mono_secs;

    static SEEN: Mutex<Option<HashMap<String, f64>>> = Mutex::new(None);

    /// 同一 key 在 60 秒内只打一次。
    pub fn warn_once(key: &str, msg: &str) {
        let mut g = match SEEN.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if g.is_none() {
            *g = Some(HashMap::new());
        }
        let map = g.as_mut().expect("刚初始化");
        let now = mono_secs();
        if let Some(t) = map.get(key).copied() {
            // mono_secs 是秒，不是毫秒（原先误写成 60_000.0，等于永不限流）
            if now - t < 60.0 {
                return;
            }
        }
        map.insert(key.to_string(), now);
        inner::warn(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_cycle_wraps() {
        let first = all_page_ids()[0];
        let last = *all_page_ids().last().unwrap();
        assert_eq!(prev_page_id(first), last);
        assert_eq!(next_page_id(last), first);
    }

    #[test]
    fn page_cycle_steps_by_one() {
        let ids = all_page_ids();
        assert_eq!(next_page_id(ids[0]), ids[1]);
        assert_eq!(prev_page_id(ids[2]), ids[1]);
    }

    #[test]
    fn unknown_page_falls_back_to_first() {
        assert_eq!(next_page_id(9999), all_page_ids()[0]);
        assert_eq!(prev_page_id(-5), all_page_ids()[0]);
    }

    #[test]
    fn all_ids_are_unique_and_ascending() {
        let ids = all_page_ids();
        assert_eq!(ids.len(), 30);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
        sorted.dedup();
        assert_eq!(sorted.len(), 30);
    }
}

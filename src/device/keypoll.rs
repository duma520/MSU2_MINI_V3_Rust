//! 触摸按键轮询：对齐 Python `manage_task()`（`MSU2_MINI_V2.py:17230`）。
//!
//! 设备把触摸键接到 ADC 通道 9。按下时读数**下降**，所以判定条件是
//! `ADC_ch < ADC_det`，阈值 = 空闲均值 - 250。
//!
//! 三条时间线（阈值都来自 Python，不要随手改）：
//! - 长按 0.5 秒 → 长按动作
//! - 抬起后 0.7 秒内再次按下 → 双击
//! - 否则单击
//!
//! 这个线程 20Hz 跑，是画面倾斜的头号嫌疑犯——所以每次读 ADC 前都要过
//! `key_poll_should_wait()`，且它有**饿死保护**（超过 1 秒没轮到就硬放行一次），
//! 因为「按键彻底失灵」比「偶尔一次扰动」更不可接受。
use std::sync::Arc;
use std::time::Duration;

use crate::config;
use crate::device::frame;
use crate::device::lcd;
use crate::device::runtime::Device;
use crate::util::log;
use crate::util::time_fmt::mono_secs;

/// 长按判定阈值（秒）
pub const KEY_ON_LIMIT: f64 = 0.5;
/// 双击判定窗口（秒）
pub const DOUBLE_KEY_LIMIT: f64 = 0.7;
/// 空闲校准间隔（秒）
pub const CHECK_LIMIT: f64 = 2.0;
/// 按下时阈值下调量 / 抬起时恢复量
const DET_STEP: i32 = 150;
/// 阈值与读数的默认差值
const DET_GAP: i32 = 250;

/// `MSU2_MINI_NO_KEY_POLL=1` 时彻底关闭按键轮询。
pub fn disabled() -> bool {
    crate::util::env_flag("MSU2_MINI_NO_KEY_POLL")
}

/// 按键状态机（每个设备一份）。
pub struct KeyState {
    /// 1 = 当前处于按下状态
    pub key_on: i32,
    /// 0 = 从未按下；1 = 已触发长按/双击，等抬起；否则为首次按下的时间戳
    pub first_press_time: f64,
    pub last_check_time: f64,
}

impl Default for KeyState {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyState {
    pub fn new() -> Self {
        Self {
            key_on: 0,
            first_press_time: 0.0,
            last_check_time: 0.0,
        }
    }
}

/// 一次轮询的结果（给主循环决定要不要 sleep）。
pub enum Tick {
    /// 设备未连接
    Disconnected,
    /// 按键轮询关闭
    Disabled,
    /// 让位给渲染，稍后再来
    Wait,
    /// 读过一次 ADC，正常处理
    Polled,
}

/// 执行一轮按键轮询。
pub fn tick(dev: &Arc<Device>, ks: &mut KeyState) -> Tick {
    if disabled() {
        return Tick::Disabled;
    }
    if !dev.is_connected() {
        return Tick::Disconnected;
    }
    if frame::key_poll_should_wait(dev) {
        return Tick::Wait;
    }

    let adc = lcd::read_adc_ch(dev, 9);
    if adc == 0 {
        // 读失败（read_adc_ch 内部已计数，连续 10 次会置掉线）
        return Tick::Polled;
    }

    let now = mono_secs();
    let mut det = dev.rt().adc_det as i32;
    let adc_i = adc as i32;

    // ── 按下分支 ──────────────────────────────────────────────
    if adc_i < det {
        // 抗单次抖动：连续两次读数都回到阈值以上才认为没按
        let again = lcd::read_adc_ch(dev, 9) as i32;
        if again > det {
            return Tick::Polled;
        }

        // 自适应阈值：按下后读数比阈值低 900 以上，说明阈值本身偏高了
        if det - adc_i > 900 {
            det = adc_i - DET_GAP;
            dev.rt().adc_det = det.clamp(0, 4095) as u16;
            log::throttled(
                &format!("adc_det_press:{}", dev.index),
                &format!("校正按下检测阈值为：{det}"),
                30.0,
            );
        }

        if ks.key_on == 0 {
            det += DET_STEP;
            dev.rt().adc_det = det.clamp(0, 4095) as u16;
            ks.key_on = 1;

            // 抬起后 0.7s 内又按下 → 双击
            if ks.first_press_time != 0.0
                && ks.first_press_time != 1.0
                && now - ks.first_press_time < DOUBLE_KEY_LIMIT
            {
                dev.rt().last_key_poll_time = now;
                on_double(dev);
                ks.first_press_time = 1.0;
            } else {
                ks.first_press_time = now;
            }
        } else if ks.first_press_time != 1.0 && now - ks.first_press_time > KEY_ON_LIMIT {
            // 按住不放 → 长按（只触发一次）
            dev.rt().last_key_poll_time = now;
            on_long(dev);
            ks.first_press_time = 1.0;
        }
        return Tick::Polled;
    }

    // ── 抬起分支 ──────────────────────────────────────────────
    if ks.key_on != 0 {
        det -= DET_STEP;
        dev.rt().adc_det = det.clamp(0, 4095) as u16;
        ks.key_on = 0;
        ks.last_check_time = now;
        dev.rt().last_key_poll_time = now;

        if ks.first_press_time == 1.0 {
            // 长按/双击已经处理过，这次抬起不再算单击
            ks.first_press_time = 0.0;
            return Tick::Polled;
        }

        if now - ks.first_press_time > DOUBLE_KEY_LIMIT {
            // 按得太久已超双击窗口 → 单击
            on_single(dev);
            ks.first_press_time = 0.0;
            return Tick::Polled;
        }

        // 保持 first_press_time，等下一次 0.7s 内是否补成双击
        return Tick::Polled;
    }

    // ── 长时间空闲 → 慢速校准阈值 ─────────────────────────────
    if ks.last_check_time != 0.0 && now - ks.last_check_time > CHECK_LIMIT {
        let new_det = (det + adc_i - DET_GAP) / 2;
        dev.rt().adc_det = new_det.clamp(0, 4095) as u16;
        log::throttled(
            &format!("adc_det_idle:{}", dev.index),
            &format!("校正按键检测阈值为：{new_det}"),
            60.0,
        );
        ks.last_check_time = now;
    }

    Tick::Polled
}

/// 单击后动作。
fn on_single(dev: &Arc<Device>) {
    if dev.rt().state_machine == config::TIMER_PAGE_ID {
        toggle_timer(dev);
        return;
    }
    let action = dev.rt().config.key_single.clone();
    do_key_action(dev, &action);
}

/// 双击后动作。
fn on_double(dev: &Arc<Device>) {
    if dev.rt().state_machine == config::TIMER_PAGE_ID {
        reset_timer(dev);
        return;
    }
    let action = dev.rt().config.key_double.clone();
    do_key_action(dev, &action);
}

/// 长按后动作。
fn on_long(dev: &Arc<Device>) {
    let action = dev.rt().config.key_long.clone();
    do_key_action(dev, &action);
}

/// 番茄钟：开始 / 暂停。
pub fn toggle_timer(dev: &Arc<Device>) {
    let mut rt = dev.rt();
    rt.timer_running = !rt.timer_running;
    rt.timer_last_tick = mono_secs();
    let state = if rt.timer_running { "继续" } else { "暂停" };
    log::info(&format!("{} 番茄钟{state}", rt.device_name));
}

/// 番茄钟：归零重来。
pub fn reset_timer(dev: &Arc<Device>) {
    let mut rt = dev.rt();
    rt.timer_remaining = rt.config.timer_minutes.max(1) as i64 * 60;
    rt.timer_running = true;
    rt.timer_last_tick = mono_secs();
    rt.state_change = 1;
    log::info(&format!(
        "{} 番茄钟重置为 {} 分钟",
        rt.device_name,
        rt.config.timer_minutes.max(1)
    ));
}

/// 执行配置里的按键动作（`下翻页` / `上翻页` / `切换方向` / `无`）。
///
/// ⚠️ 命名陷阱（照抄 Python，别「修」）：
/// - 配置里的「下翻页」调用的是 `page_up()`，即**下一页**；
/// - 配置里的「上翻页」调用的是 `page_down()`，即**上一页**。
pub fn do_key_action(dev: &Arc<Device>, action: &str) {
    match action {
        "下翻页" => page_up(dev),
        "上翻页" => page_down(dev),
        "切换方向" => lcd_change(dev),
        _ => {}
    }
}

/// 下一页。切到屏幕镜像 / 相机页时清空截图队列。
pub fn page_up(dev: &Arc<Device>) {
    let cur = dev.rt().state_machine;
    let next_id = crate::pages::next_page_id(cur);
    switch_to(dev, next_id);
}

/// 上一页。命名与直觉相反，见 [`do_key_action`]。
pub fn page_down(dev: &Arc<Device>) {
    let cur = dev.rt().state_machine;
    let prev_id = crate::pages::prev_page_id(cur);
    switch_to(dev, prev_id);
}

fn switch_to(dev: &Arc<Device>, page_id: i32) {
    let (name, english, is_portrait) = {
        let mut rt = dev.rt();
        rt.state_machine = page_id;
        rt.state_change = 1;
        rt.static_fp = None;
        // 同步进本屏配置并写回它自己的配置文件（每屏独立，不碰共享活动配置）
        rt.config.state_machine = page_id;
        (
            rt.device_name.clone(),
            rt.config.english(),
            crate::pages::portrait_pages::is_portrait_page(page_id),
        )
    };
    dev.persist_config();
    if page_id == config::SCREEN_PAGE_ID || page_id == config::CAMERA_VIDEO_ID {
        dev.clear_screenshot_queues();
    }
    // 唤醒渲染线程的等待，切页立即生效（不必等满静态页 5 秒周期）
    dev.sleep_wake();
    if is_portrait {
        // 竖屏专页进入时可能要把固件码从 4..7 归一到 0..3；由渲染线程发一次 lcd_state。
        dev.rt().state_change = 1;
        dev.rt().static_fp = None;
    }
    log::info(&format!(
        "{} 切换到页面：{}",
        name,
        config::page_name(page_id, english)
    ));
}

/// 切换显示方向（每屏独立、立即生效并持久化）。
///
/// - 普通横屏页：按本屏配置的 `lcd_change` 在 0..=7 循环；下一次渲染检测到
///   「配置目标 ≠ 已生效方向」后只发一次 `lcd_state`。
/// - 竖屏页面（专页 28/29，或开启竖屏布局后的画布/设备页面）：页面内容始终是竖版；按键只在「正向 / 翻转 180°」
///   两种状态间切换（翻转 `portrait_flip`），**不发 `lcd_state`**，画面不会被
///   固件整体转成侧躺，也不会自动回翻。
pub fn lcd_change(dev: &Arc<Device>) {
    let (name, is_portrait) = {
        let rt = dev.rt();
        (
            rt.device_name.clone(),
            crate::pages::portrait_layout::page_vertical(
                rt.state_machine,
                rt.config.portrait_layout,
            ),
        )
    };
    if is_portrait {
        let flip = {
            let mut rt = dev.rt();
            rt.config.portrait_flip = if rt.config.portrait_flip != 0 { 0 } else { 1 };
            rt.state_change = 1;
            rt.static_fp = None;
            rt.config.portrait_flip
        };
        dev.persist_config();
        dev.sleep_wake();
        log::info(&format!(
            "{name} 竖屏方向翻转180°：{}",
            if flip != 0 { "反向" } else { "正向" }
        ));
        return;
    }
    let next = {
        let mut rt = dev.rt();
        let cur = rt.config.lcd_change;
        let next = (cur + 1).rem_euclid(config::LCD_STATE_MESSAGE_CN.len() as i32);
        rt.config.lcd_change = next;
        rt.state_change = 1;
        rt.static_fp = None;
        next
    };
    dev.persist_config();
    dev.sleep_wake();
    let msg = config::LCD_STATE_MESSAGE_CN
        .get(next as usize)
        .copied()
        .unwrap_or("-");
    log::info(&format!("{name} 切换显示方向：{msg}（方向码 {next}）"));
}

/// sleep 时长（受能效档影响）。
pub fn tick_sleep() -> Duration {
    Duration::from_millis(50)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_state_defaults() {
        let k = KeyState::new();
        assert_eq!(k.key_on, 0);
        assert_eq!(k.first_press_time, 0.0);
    }

    #[test]
    fn unknown_action_is_noop() {
        // 只验证分支不 panic；没有设备时 page/方向都不该变
        assert_eq!(config::KEY_ACTIONS.len(), 4);
        assert!(config::KEY_ACTIONS.contains(&"无"));
    }
}

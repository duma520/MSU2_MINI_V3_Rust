//! 后台守护：设备扫描 + 每屏状态机驱动。
//!
//! 对应 Python 的 `daemon_task()` 与 `MSN_Device_1_State_machine()`。
//!
//! 两条线程：
//! - **扫描线程**：每 `5 * factor` 秒枚举端口，发现 WCH 设备就握手接入。
//!   端口归属优先（v5.22.0）：先找 `com_port` 相同的既有对象复用，
//!   **绝不复用别的设备对象**，否则两块屏的配置会串台。
//! - **每屏渲染线程**：一台设备一条，独立 try/except 隔离——
//!   一块屏的页面函数炸了不能拖死另一块屏。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::config;
use crate::config::store;
use crate::device::discovery;
use crate::device::frame;
use crate::device::keypoll;
use crate::device::runtime::{table, Device, Runtime};
use crate::util::log;
use crate::util::time_fmt::mono_secs;

/// 已连接设备多久没有任何成功的通信活动（心跳 / 按键轮询 / 画面刷新）就判定为掉线。
pub const COMM_STALE_SECONDS: f64 = 30.0;
/// 连接后的观察宽限期：握手/首帧初始化期间不做看护判定。
const WATCH_GRACE_SECONDS: f64 = 5.0;

/// 渲染线程的收尾守卫：无论正常退出还是 panic 展开，都复位「已启动」标记，
/// 这样看护逻辑才能重新拉起它（否则标记永远为 true，attach 会被幂等检查直接跳过）。
struct RenderThreadGuard(Arc<Device>);

impl Drop for RenderThreadGuard {
    fn drop(&mut self) {
        self.0.mark_render_thread_stopped();
        log::info(&format!("{} 渲染线程退出", self.0.name()));
    }
}

/// 全局运行开关（关掉后所有线程有序退出）。
pub struct Daemon {
    pub running: Arc<AtomicBool>,
}

impl Daemon {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        for d in table().sorted() {
            d.sleep_wake();
        }
        log::info("后台守护已停止");
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

impl Default for Daemon {
    fn default() -> Self {
        Self::new()
    }
}

/// 启动扫描线程。返回的 `Arc<Daemon>` 用于后续停止。
pub fn start() -> Arc<Daemon> {
    let d = Arc::new(Daemon::new());
    let d2 = d.clone();
    std::thread::Builder::new()
        .name("msu2-scan".to_string())
        .spawn(move || scan_loop(d2))
        .ok();
    d
}

/// 扫描循环：每 5 秒（乘能效系数）重扫一次端口。
fn scan_loop(d: Arc<Daemon>) {
    log::info("设备扫描线程启动");
    // 首次进来立刻扫一遍
    loop {
        if !d.is_running() {
            break;
        }
        let factor = {
            let cfg = store::snapshot();
            power_factor_of(&cfg)
        };
        scan_once();
        // 看护独立于「端口扫描周期」：能效模式 1 的扫描间隔是 20 秒，但通信失效
        // 必须在 5 秒粒度上被发现并重连，不能让省电设置拖慢自愈。
        let mut since_watch = 0u64;
        // 分片睡，方便 stop 时快速退出
        let total = (5.0 * factor * 1000.0) as u64;
        let step = 200u64;
        let mut slept = 0u64;
        while slept < total && d.is_running() {
            std::thread::sleep(Duration::from_millis(step));
            slept += step;
            since_watch += step;
            if since_watch >= 5000 {
                since_watch = 0;
                if watchdog_devices() {
                    // 有设备被判掉线/线程被重新拉起：提前结束本轮睡眠，马上扫一轮重连。
                    break;
                }
            }
        }
    }
    log::info("设备扫描线程退出");
}

fn power_factor_of(cfg: &config::Config) -> f64 {
    match cfg.power_mode {
        p if p <= 0 => 1.0,
        1 => 4.0,
        2 => 3.0,
        3 => 2.0,
        4 => 1.5,
        _ => 1.2,
    }
}

/// 扫一轮端口并尝试接入新设备。
pub fn scan_once() {
    // 掉线设备的端口要释放，否则新设备永远认不上
    for dev in table().sorted() {
        if !dev.is_connected() && !dev.rt().com_port.is_empty() {
            let port = dev.rt().com_port.clone();
            log::throttled(
                &format!("offline:{port}"),
                &format!("{port} 上的设备离线，等待重连"),
                30.0,
            );
        }
    }

    let ports = discovery::scan_ports();
    if ports.is_empty() {
        log::throttled(
            "no-port",
            "没有找到可用的设备，请确认设备是否正确连接",
            15.0,
        );
        return;
    }

    let preferred = store::snapshot().preferred_com_port.clone();
    let mut candidates: Vec<discovery::PortInfo> = ports
        .into_iter()
        .filter(discovery::looks_like_wch)
        .collect();
    if candidates.is_empty() {
        log::throttled(
            "no-wch",
            "没有找到可用的设备，请确认设备是否正确连接",
            15.0,
        );
        return;
    }
    // 用户指定的端口优先
    let pref = preferred.trim().to_ascii_uppercase();
    if !pref.is_empty() {
        candidates.sort_by_key(|p| !p.device.eq_ignore_ascii_case(&pref));
    }

    for info in candidates {
        // 该端口已经有设备对象？→ 复用，不新建（v5.22.0 端口归属优先）
        if let Some(existing) = table().by_port(&info.device) {
            if existing.is_connected() {
                continue;
            }
            log::info(&format!("尝试重连：{}", info.device));
            match discovery::connect(&existing, &info) {
                discovery::HandshakeOutcome::Ok(v) => {
                    log::info(&format!("设备重连: {} → 固件 v{v}", info.device));
                    attach_threads(&existing);
                }
                discovery::HandshakeOutcome::Fail(reason) => {
                    log::throttled(
                        &format!("reconnect-fail:{}", info.device),
                        &format!("{} 重连失败：{reason}", info.device),
                        20.0,
                    );
                }
            }
            continue;
        }

        // 没有归属对象：只有当表里还没有任何设备、或已有设备都离线时，
        // 才复用「主设备」位；否则新建一个（多屏场景）。
        let reuse = table()
            .sorted()
            .into_iter()
            .find(|d| d.rt().com_port.is_empty())
            .or_else(|| {
                if table().sorted().iter().all(|d| !d.is_connected()) {
                    table().sorted().into_iter().next()
                } else {
                    None
                }
            });

        let target = match reuse {
            Some(d) => d,
            None => {
                let idx = table().next_index();
                let dev = Arc::new(Device::new(idx, "", store::snapshot()));
                table().insert(dev.clone());
                dev
            }
        };

        log::info(&format!("尝试连接：{}", info.device));
        match discovery::connect(&target, &info) {
            discovery::HandshakeOutcome::Ok(v) => {
                log::info(&format!(
                    "新设备连接: {} → {}（固件 v{v}）",
                    info.device,
                    target.name()
                ));
                attach_threads(&target);
            }
            discovery::HandshakeOutcome::Fail(reason) => {
                log::throttled(
                    &format!("connect-fail:{}", info.device),
                    &format!("{} 连接失败：{reason}", info.device),
                    20.0,
                );
                // 新建的、没连上、端口还是空的 → 收回，避免空壳占位
                if target.rt().com_port.is_empty() {
                    table().remove(target.index);
                }
            }
        }
    }
}

/// 看护已连接的设备（每 5 秒调用一次）：
/// - 渲染线程标记为「已启动」但实际已退出 → 重新拉起；
/// - 自最后一次成功通信/画面刷新起超过 `COMM_STALE_SECONDS` → 判掉线并唤醒等待，
///   由紧随其后的 `scan_once()` 走正常重连 + 重新初始化流程。
///
/// 返回 true 表示有设备状态被改动，扫描循环应立即进入下一轮重连。
fn watchdog_devices() -> bool {
    let now = mono_secs();
    let mut changed = false;
    for dev in table().sorted() {
        let (connected, burning, young, started) = {
            let rt = dev.rt();
            (
                rt.device_state == 1,
                rt.burn_busy,
                now - rt.connected_time < WATCH_GRACE_SECONDS,
                dev.render_thread_started(),
            )
        };
        if !connected || burning || young {
            continue;
        }
        if !started {
            log::throttled(
                &format!("render-restart:{}", dev.index),
                &format!("{} 渲染线程已不在运行，自动重新拉起", dev.name()),
                10.0,
            );
            attach_threads(&dev);
            changed = true;
            continue;
        }
        let stale = {
            let rt = dev.rt();
            stale_comm_age(&rt, now)
        };
        if let Some(age) = stale {
            log::info(&format!(
                "{} 已 {age:.0} 秒没有成功的通信心跳/按键轮询/画面刷新，自动判定掉线并重连",
                dev.name()
            ));
            dev.set_device_state(0);
            dev.sleep_wake();
            changed = true;
        }
    }
    changed
}

/// 纯判定：已连接设备距最后一次「有效活动」超过阈值时返回 Some(秒数)。
///
/// 有效活动取以下四者的最新值：成功收到回显 `comm_ok_time`、整帧发送成功
/// `last_frame_ok_time`、心跳成功 `last_heartbeat_ok_time`、本次连接建立时间。
/// 烧录中与未连接返回 None。
pub fn stale_comm_age(rt: &Runtime, now: f64) -> Option<f64> {
    if rt.device_state != 1 || rt.burn_busy {
        return None;
    }
    let last = rt
        .comm_ok_time
        .max(rt.last_frame_ok_time)
        .max(rt.last_heartbeat_ok_time)
        .max(rt.connected_time);
    let age = now - last;
    if age > COMM_STALE_SECONDS {
        Some(age)
    } else {
        None
    }
}

/// 设备连上后，为它起渲染线程（幂等）。
fn attach_threads(dev: &Arc<Device>) {
    if dev.render_thread_started() {
        // 渲染线程已在跑：只需唤醒（采集线程同理，见下）
        dev.sleep_wake();
        attach_capture_thread(dev);
        return;
    }
    // 先复位继续运行/唤醒标志并**先**置「已启动」再 spawn：线程可能一启动就退出，
    // 若 spawn 后才置位会把守卫写回的 false 盖成 true，看护就再也拉不起它。
    dev.prepare_render_thread();
    dev.mark_render_thread_started();
    let d = dev.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("msu2-screen{}", d.index))
        .spawn(move || screen_loop(d))
        .is_ok();
    if spawned {
        log::info(&format!("{} 渲染线程已启动", dev.name()));
    } else {
        dev.mark_render_thread_stopped();
        log::warn(&format!("{} 渲染线程启动失败", dev.name()));
    }
    attach_capture_thread(dev);
}

/// 为设备起「屏幕镜像 / 相机」采集线程（幂等）。
///
/// 这条线程负责在 SCREEN / CAMERA 页时准备下一帧并放进 `rt.pending_frame`，
/// 渲染线程只负责把它发出去。两者分开是必要的：抓一帧桌面要 5~20ms、
/// 相机取帧要等驱动，若塞进渲染循环，按键轮询和心跳都会被拖慢。
fn attach_capture_thread(dev: &Arc<Device>) {
    if dev.capture_thread_started() {
        return;
    }
    dev.prepare_capture_thread();
    dev.mark_capture_thread_started();
    let d = dev.clone();
    let running = dev.capture_running_flag();
    let spawned = std::thread::Builder::new()
        .name(format!("msu2-capture{}", d.index))
        .spawn(move || crate::device::screenshot::run(d, running))
        .is_ok();
    if spawned {
        log::info(&format!("{} 采集线程已启动", dev.name()));
    } else {
        dev.mark_capture_thread_stopped();
        log::warn(&format!("{} 采集线程启动失败", dev.name()));
    }
}

/// 单屏渲染主循环：健康心跳 + 按键轮询 + 页面渲染。
fn screen_loop(dev: Arc<Device>) {
    let _guard = RenderThreadGuard(dev.clone());
    let mut ks = keypoll::KeyState::new();
    dev.rt().wait_time = 0.0;
    dev.rt().last_thread_watch_time = mono_secs();

    loop {
        if !dev.is_alive_flag() {
            break;
        }
        if !dev.is_connected() {
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        // 烧录进行中：暂停页面渲染与按键/心跳访问，避免整帧命令打断半页数据。
        if dev.rt().burn_busy {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }

        // ① 健康心跳（通信 / 线程看护 / 画面停滞）
        device_health_tick(&dev);

        // ② 按键轮询（可能是 Wait，那就下轮再来）
        match keypoll::tick(&dev, &mut ks) {
            keypoll::Tick::Wait => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            keypoll::Tick::Disconnected => {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            _ => {}
        }

        // ③ 页面渲染（异常隔离：一页炸了只影响这一轮）
        match crate::pages::render_current(&dev) {
            Ok(()) => {}
            Err(e) => {
                dev.note_render_error(&e);
                dev.rt().force_lcd_reset = true;
                log::warn(&format!("{} 渲染失败：{e}", dev.name()));
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

/// 健康心跳（对齐 Python `_device_health_tick`）。
pub fn device_health_tick(dev: &Arc<Device>) {
    // mono_secs 返回秒，下面比较的 DEVICE_HEARTBEAT_SECONDS / serial_quiet_until
    // 也都是秒，不能再除 1000 —— 否则心跳判定永远为假（间隔被放大 1000 倍）。
    let now = mono_secs();
    let factor = dev.power_factor().max(1.0);

    // ① 通信心跳：静默期内不戳设备
    let need_beat = {
        let rt = dev.rt();
        now - rt.last_heartbeat_time > frame::DEVICE_HEARTBEAT_SECONDS
            && now >= rt.serial_quiet_until
    };
    if need_beat {
        dev.rt().last_heartbeat_time = now;
        // 读一次 ADC 当作心跳（成本最低、又能验证双向通信）
        let v = crate::device::lcd::read_adc_ch(dev, 9);
        if v > 0 {
            dev.rt().last_heartbeat_ok_time = now;
        }
        dev.rt().last_thread_watch_time = now;
    }

    // ② 线程看护
    if now - dev.rt().last_thread_watch_time > frame::THREAD_WATCH_SECONDS {
        dev.rt().last_thread_watch_time = now;
    }

    // ③ 画面停滞
    let (ref_time, notified) = {
        let rt = dev.rt();
        let r = if rt.last_frame_ok_time > 0.0 {
            rt.last_frame_ok_time
        } else {
            rt.frame_baseline_time
        };
        (r, rt.frame_stall_notified)
    };
    if ref_time <= 0.0 {
        dev.rt().frame_baseline_time = now;
        return;
    }
    let age = now - ref_time;
    let limit = frame::FRAME_STALL_SECONDS * factor;
    if age > limit && !notified {
        dev.rt().frame_stall_notified = true;
        log::warn(&format!(
            "{} 画面已停滞 {age:.0} 秒（超过 {limit:.0} 秒阈值）",
            dev.name()
        ));
    } else if age <= limit && notified {
        dev.rt().frame_stall_notified = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn power_factor_table() {
        let mut c = config::Config::default();
        c.power_mode = 0;
        assert_eq!(power_factor_of(&c), 1.0);
        c.power_mode = 1;
        assert_eq!(power_factor_of(&c), 4.0);
        c.power_mode = 5;
        assert_eq!(power_factor_of(&c), 1.2);
    }

    #[test]
    fn daemon_starts_and_stops() {
        let d = Daemon::new();
        assert!(d.is_running());
        d.stop();
        assert!(!d.is_running());
    }

    #[test]
    fn stale_comm_age_uses_latest_success_and_ignores_non_connected() {
        let mut rt = Runtime::new(1, "COM1", Config::default());
        rt.connected_time = 100.0;
        rt.comm_ok_time = 0.0;
        rt.last_frame_ok_time = 0.0;
        rt.last_heartbeat_ok_time = 0.0;
        rt.device_state = 0;
        assert_eq!(stale_comm_age(&rt, 500.0), None, "未连接不看护");

        rt.device_state = 1;
        rt.connected_time = 100.0;
        assert_eq!(stale_comm_age(&rt, 129.5), None);
        let age = stale_comm_age(&rt, 131.0).expect("超过 30 秒判掉线");
        assert!((age - 31.0).abs() < 1e-6);

        // 任一类成功活动都会续期：整帧发送成功后不再判陈旧。
        rt.last_frame_ok_time = 140.0;
        assert_eq!(stale_comm_age(&rt, 150.0), None);
        rt.last_heartbeat_ok_time = 160.0;
        assert_eq!(stale_comm_age(&rt, 185.0), None);
        assert!(stale_comm_age(&rt, 200.0).is_some());

        // 烧录中不打扰。
        rt.burn_busy = true;
        assert_eq!(stale_comm_age(&rt, 999.0), None);
    }

    #[test]
    fn fail_streaks_reset_on_reconnect_and_recovery() {
        let d = Device::new(0, "", Config::default());
        d.set_device_state(1);
        {
            let mut rt = d.rt();
            rt.comm_fail_streak = 2;
            rt.frame_fail_streak = 3;
        }
        d.note_comm_ok();
        assert_eq!(d.rt().comm_fail_streak, 0);
        assert_eq!(d.rt().frame_fail_streak, 3);

        d.set_device_state(0);
        assert_eq!(d.rt().frame_fail_streak, 0);
        assert_eq!(d.rt().comm_fail_streak, 0);
    }

    #[test]
    fn thread_markers_can_be_reset_for_respawn() {
        let d = Device::new(0, "", Config::default());
        d.prepare_render_thread();
        d.mark_render_thread_started();
        assert!(d.render_thread_started());
        d.mark_render_thread_stopped();
        assert!(!d.render_thread_started());
        // 复位后重新拉起（先置位再 spawn 的语义）。
        d.prepare_render_thread();
        d.mark_render_thread_started();
        assert!(d.render_thread_started());

        d.prepare_capture_thread();
        d.mark_capture_thread_started();
        assert!(d.capture_thread_started());
        d.mark_capture_thread_stopped();
        assert!(!d.capture_thread_started());
        d.stop_threads();
    }
}

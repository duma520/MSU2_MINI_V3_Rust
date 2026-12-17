//! 单个副屏设备的运行时状态。
//!
//! 对应 Python 的 `ScreenDevice` 类，但把所有可变字段收进 `Runtime`，
//! 用 `Mutex` 保护。**`Runtime` 的锁绝不跨越串口 IO**——串口有自己的
//! `link` 锁，两类锁不嵌套持有，避免写 25KB 时把 GUI 线程一起卡死。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::config::settings::Config;
use crate::protocol::transport::SerialLink;
// 柱状采样类型只有一份，定义在渲染层；这里只做转发，避免同一语义出现两套结构
// （曾经各写一份 `sent/recv` 与 `first/second`，编译期才发现类型对不上）。
pub use crate::render::pages_render::PlotPair;

/// 设备的全部可变运行时状态。
pub struct Runtime {
    // ---- 身份 ----
    pub com_port: String,
    pub device_name: String,
    pub serial_number: String,
    pub firmware_version: u8,
    pub usb_info: Vec<(String, String)>,
    /// 设备当前连接的配置文件（每屏独立配置）
    pub config_file: Option<PathBuf>,

    // ---- 连接状态 ----
    /// 0 = 未连接，1 = 已连接
    pub device_state: i32,
    pub connected_time: f64,
    /// 1 = 需要重绘首帧（清屏后 / 切页后）
    pub state_change: i32,
    pub lcd_change_now: i32,
    pub force_lcd_reset: bool,
    pub last_lcd_watchdog_time: f64,
    /// 当前显示的页面 ID
    pub state_machine: i32,

    // ---- 串口避让 ----
    pub serial_busy: bool,
    pub serial_busy_since: f64,
    pub serial_quiet_until: f64,
    pub frame_resend_count: u64,
    pub serial_quiet_violations: u64,
    pub last_key_poll_time: f64,
    /// Flash 烧录进行中：渲染线程据此暂停整帧输出（由烧录工作线程置位/复位）。
    pub burn_busy: bool,

    // ---- 帧节奏 ----
    pub wait_time: f64,
    pub screenshot_last_limit_time: f64,
    pub frame_window_time: f64,
    pub frame_gap_count: u64,
    pub frame_gap_max: f64,
    pub frame_gap_intrusions: u64,

    // ---- 健康度 ----
    pub last_frame_ok_time: f64,
    pub last_frame_fail_time: f64,
    pub frame_fail_count: u64,
    /// 连续整帧写入失败次数（成功一次清零）：连续多次失败说明链路已死，主动判掉线重连。
    pub frame_fail_streak: u32,
    pub write_error_seq: u64,
    pub last_write_error: String,
    pub last_write_error_time: f64,
    pub render_error_count: u64,
    pub last_render_error: String,
    pub last_heartbeat_time: f64,
    pub last_heartbeat_ok_time: f64,
    pub last_thread_watch_time: f64,
    pub frame_stall_notified: bool,
    pub frame_baseline_time: f64,
    pub comm_ok_time: f64,
    pub last_comm_note: String,
    pub comm_note_time: f64,
    pub reset_banner_count: u64,

    // ---- 按键 ----
    pub adc_det: u16,
    pub adc_fail_count: u32,
    pub comm_fail_count: u32,
    /// 连续读空/读回无效响应次数（`note_comm_ok()` 清零）：连续多次失败判掉线。
    pub comm_fail_streak: u32,

    // ---- 渲染缓存 ----
    pub color_use: u16,
    pub gif_num: i32,
    pub second_pass: i32,
    pub gif_wait_time: f64,
    pub last_refresh_time: f64,
    pub static_fp: Option<String>,

    // ---- 防烧屏 ----
    pub burn_offset_x: i32,
    pub burn_offset_y: i32,
    pub burn_offset_time: f64,

    // ---- 网络/磁盘图形 ----
    pub netspeed_last: Option<(u64, u64)>,
    pub netspeed_last_time: f64,
    pub netspeed_plot: PlotPair,
    pub custom_plot: PlotPair,
    pub diskio_plot: PlotPair,
    pub diskio_last: Option<(u64, u64)>,
    pub diskio_last_time: f64,
    /// 半速抗锯齿：上一帧的一半速率
    pub last_data_half: (u64, u64),
    /// 仪表盘用的上一次网络总量
    pub netio_last: Option<(u64, u64)>,
    pub netio_last_time: f64,

    /// 握手时从设备读到的实际分辨率（`"160x80"`）。
    ///
    /// **故意不写进 `config.lcd_size`**：配置里那个字段代表「用户手动指定的值」，
    /// 一旦把检测结果也写进去，下次重连就会被当成手动值而永不再检测，
    /// 用户也就再没有办法回到「自动」。
    pub lcd_size_detected: String,

    // ---- 滚动/计时/延迟 ----
    pub marquee_offset: f64,
    pub timer_remaining: i64,
    pub timer_running: bool,
    pub timer_last_tick: f64,
    pub ping_result: String,

    // ---- 预览 ----
    /// 最近一帧 RGB888（160*80*3），供 GUI 预览
    pub last_preview_rgb: Option<Vec<u8>>,
    /// 预览帧的单调序号：每次写 `last_preview_rgb` 递增，UI 据此判断要不要重传纹理
    /// （不必每帧深拷贝 38.4KB 再算哈希）。
    pub preview_seq: u64,
    /// 当前预览数据的版面：`false` = 设备帧 160×80 横版；`true` = 竖屏专页的人眼所见
    /// 逻辑竖屏图 80×160（顶=上行文字、底=下行文字，USB 口在下）。
    pub preview_portrait: bool,

    // ---- 截图流水 ----
    pub screen_frame_generation: u64,

    // ---- 每屏配置 ----
    pub config: Config,

    // ---- 屏号提示 / 投屏覆盖 ----
    pub screen_id_until: f64,
    pub screen_id_value: i32,
    /// API/Webhook 推送的覆盖文字
    pub overlay_text: String,
    /// 覆盖文字到什么时候失效（单调秒）
    pub overlay_until: f64,

    // ---- SFR 描述（握手时读到的 256 字节，供「SFR寄存器」页展示） ----
    pub sfr_data: Vec<(u16, u8)>,

    // ---- 屏幕镜像待发帧（单槽，只保留最新一帧） ----
    pub pending_frame: Option<Vec<u8>>,
    /// 竖屏镜像/相机的待发整帧（逻辑 80×160 画布，由 `send_portrait` 再编码）。
    pub pending_portrait: Option<crate::render::Canvas>,
}

impl Runtime {
    pub fn new(index: usize, com_port: &str, config: Config) -> Self {
        let now = crate::util::time_fmt::mono_secs();
        Self {
            com_port: com_port.to_string(),
            device_name: format!("屏幕{}", index + 1),
            serial_number: String::new(),
            firmware_version: 0,
            usb_info: Vec::new(),
            config_file: None,
            device_state: 0,
            connected_time: 0.0,
            state_change: 1,
            lcd_change_now: 0,
            force_lcd_reset: false,
            last_lcd_watchdog_time: now,
            state_machine: crate::config::SCREEN_PAGE_ID,
            serial_busy: false,
            serial_busy_since: 0.0,
            serial_quiet_until: 0.0,
            frame_resend_count: 0,
            serial_quiet_violations: 0,
            last_key_poll_time: now,
            burn_busy: false,
            wait_time: 0.0,
            screenshot_last_limit_time: now,
            frame_window_time: 0.0,
            frame_gap_count: 0,
            frame_gap_max: 0.0,
            frame_gap_intrusions: 0,
            last_frame_ok_time: 0.0,
            last_frame_fail_time: 0.0,
            frame_fail_count: 0,
            frame_fail_streak: 0,
            write_error_seq: 0,
            last_write_error: String::new(),
            last_write_error_time: 0.0,
            render_error_count: 0,
            last_render_error: String::new(),
            last_heartbeat_time: 0.0,
            last_heartbeat_ok_time: 0.0,
            last_thread_watch_time: now,
            frame_stall_notified: false,
            frame_baseline_time: now,
            comm_ok_time: 0.0,
            last_comm_note: String::new(),
            comm_note_time: 0.0,
            reset_banner_count: 0,
            adc_det: 0,
            adc_fail_count: 0,
            comm_fail_count: 0,
            comm_fail_streak: 0,
            color_use: crate::config::colors::RED,
            gif_num: 0,
            second_pass: 0,
            gif_wait_time: 0.0,
            last_refresh_time: now,
            static_fp: None,
            burn_offset_x: 0,
            burn_offset_y: 0,
            burn_offset_time: now,
            netspeed_last: None,
            netspeed_last_time: 0.0,
            netspeed_plot: PlotPair::new(),
            custom_plot: PlotPair::new(),
            diskio_plot: PlotPair::new(),
            diskio_last: None,
            diskio_last_time: 0.0,
            last_data_half: (0, 0),
            netio_last: None,
            netio_last_time: 0.0,
            lcd_size_detected: String::new(),
            marquee_offset: 0.0,
            timer_remaining: 0,
            timer_running: true,
            timer_last_tick: 0.0,
            ping_result: "检测中…".to_string(),
            last_preview_rgb: None,
            preview_seq: 0,
            preview_portrait: false,
            screen_frame_generation: 0,
            config,
            screen_id_until: 0.0,
            screen_id_value: 0,
            overlay_text: String::new(),
            overlay_until: 0.0,
            sfr_data: Vec::new(),
            pending_frame: None,
            pending_portrait: None,
        }
    }
}

/// 一台副屏设备：运行时状态 + 串口句柄，两者锁分离。
pub struct Device {
    pub index: usize,
    /// 快速状态。**不要在持有它的同时做串口 IO**。
    pub rt: Mutex<Runtime>,
    /// 串口。写一帧 25KB 会持有它约 200ms，这是设计使然（Python 的 SER_lock 同义）。
    pub link: Mutex<Option<SerialLink>>,
    /// 渲染线程是否已启动（幂等）
    thread_started: std::sync::atomic::AtomicBool,
    /// 采集线程（屏幕镜像 / 相机）是否已启动（幂等）
    capture_started: std::sync::atomic::AtomicBool,
    /// 采集线程的继续运行标志（与采集线程共享同一个原子变量）
    capture_running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 本设备线程是否继续运行
    alive: std::sync::atomic::AtomicBool,
    /// 唤醒标志（`power_wait` 分片轮询它）
    wake: std::sync::atomic::AtomicBool,
    /// 锁看护登记用的键：建对象时一次性算好，热路径不再每命令分配字符串。
    key_rt: String,
    key_link: String,
}

impl Device {
    pub fn new(index: usize, com_port: &str, config: Config) -> Self {
        Self {
            index,
            rt: Mutex::new(Runtime::new(index, com_port, config)),
            link: Mutex::new(None),
            thread_started: std::sync::atomic::AtomicBool::new(false),
            capture_started: std::sync::atomic::AtomicBool::new(false),
            capture_running: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            alive: std::sync::atomic::AtomicBool::new(true),
            wake: std::sync::atomic::AtomicBool::new(false),
            key_rt: format!("dev{index}.rt"),
            key_link: format!("dev{index}.link"),
        }
    }

    /// 取运行时状态（panic 意味着别处持锁期间 panic 了，此时继续跑只会更糟）。
    ///
    /// 走 `lock_tracked` 而不是 `lock()`：这把锁**不可重入**，历史上多次出现
    /// 「持锁期间又调了会取同一把锁的方法」导致整个界面冻结。登记持有者后，
    /// 一旦真卡住，日志里能直接看到「谁等锁、谁持锁、是不是同一线程」。
    pub fn rt(&self) -> crate::util::lockwatch::TrackedGuard<'_, Runtime> {
        crate::util::lockwatch::lock_tracked(&self.rt, &self.key_rt)
    }

    pub fn link(&self) -> crate::util::lockwatch::TrackedGuard<'_, Option<SerialLink>> {
        crate::util::lockwatch::lock_tracked(&self.link, &self.key_link)
    }

    pub fn name(&self) -> String {
        self.rt().device_name.clone()
    }

    pub fn is_connected(&self) -> bool {
        self.rt().device_state == 1
    }

    /// 关闭串口并把状态归零（对应 Python `set_device_state(0)` 的关闭部分）。
    pub fn disconnect(&self) {
        // ⚠ 设备名必须**在取 link 锁之前**取走。
        //
        // `self.name()` 内部要取 `rt` 锁；而这里正握着 `link` 锁。虽然当前没有
        // 别处「持 rt 再取 link」的路径（`scan_lock_order.py` 判定为无环），但把
        // 两条锁嵌套在一起毫无收益，一旦将来谁在 rt 锁里调一次 `link()` 就成 ABBA。
        // 这是全工程唯一残留的「持锁跨调用」点，顺手掐掉。
        let name = self.name();
        let mut l = self.link();
        if let Some(s) = l.take() {
            // `close(self)` 会消费所有权（真正关端口在 Drop 里），
            // 所以端口名必须**先**取出来，否则 move 之后就不能再读字段。
            let port = s.com_port.clone();
            s.close();
            crate::util::log::info(&format!("[{name}] 串口已关闭：{port}"));
        }
        let mut rt = self.rt();
        if rt.device_state == 1 {
            rt.device_state = 0;
        }
    }

    /// 对应 Python `set_device_state(state)`。
    pub fn set_device_state(&self, state: i32) {
        let now = crate::util::time_fmt::mono_secs();
        let mut rt = self.rt();
        if rt.device_state != state {
            rt.device_state = state;
            // 状态切换时清零连续失败计数：重新连接后从干净状态开始观察链路。
            rt.frame_fail_streak = 0;
            rt.comm_fail_streak = 0;
            if state == 1 {
                rt.connected_time = now;
            }
        }
        drop(rt);
        if state == 0 {
            let mut l = self.link();
            if let Some(s) = l.take() {
                // `close(self)` 只是消费所有权；真正的关端口发生在 Drop。
                s.close();
            }
            drop(l);
        }
    }

    /// 对应 Python `state_change_set()`：请求重绘。
    pub fn state_change_set(&self) {
        self.rt().state_change = 1;
    }

    pub fn state_change_clear(&self) {
        self.rt().state_change = 0;
    }

    pub fn set_page(&self, page: i32) {
        let mut rt = self.rt();
        if rt.state_machine != page {
            rt.state_machine = page;
            rt.state_change = 1;
            rt.static_fp = None;
        }
    }

    /// 记一次渲染异常（对应 Python 的 `render_error_count`）。
    pub fn note_render_error(&self, err: &str) {
        let mut rt = self.rt();
        rt.render_error_count += 1;
        rt.last_render_error = err.to_string();
    }

    /// 记一次写错误（对应 Python `_note_write_error`）：序号自增，调用方据此判断成功。
    pub fn note_write_error(&self, msg: &str) {
        let now = crate::util::time_fmt::mono_secs();
        let mut rt = self.rt();
        rt.write_error_seq += 1;
        rt.last_write_error = msg.to_string();
        rt.last_write_error_time = now;
    }

    pub fn note_comm_ok(&self) {
        let now = crate::util::time_fmt::mono_secs();
        let mut rt = self.rt();
        rt.comm_ok_time = now;
        rt.comm_fail_count = 0;
        rt.comm_fail_streak = 0;
        rt.adc_fail_count = 0;
        rt.last_comm_note.clear();
    }

    /// 记录一次可展示的通信异常说明（60 秒内优先展示）。
    pub fn note_comm_note(&self, msg: &str) {
        let now = crate::util::time_fmt::mono_secs();
        let mut rt = self.rt();
        rt.last_comm_note = msg.to_string();
        rt.comm_note_time = now;
    }

    /// 防烧屏偏移（对应 Python `update_burn_offset()`）。
    pub fn update_burn_offset(&self) {
        const OFFSETS: [(i32, i32); 9] = [
            (0, 0),
            (2, 0),
            (0, 1),
            (1, 0),
            (2, 2),
            (0, 0),
            (1, 2),
            (2, 1),
            (1, 1),
        ];
        const INTERVAL: f64 = 30.0;
        let now = crate::util::time_fmt::mono_secs();
        let mut rt = self.rt();
        if rt.config.anti_burn == 0 {
            rt.burn_offset_x = 0;
            rt.burn_offset_y = 0;
            return;
        }
        if now - rt.burn_offset_time > INTERVAL {
            let idx = ((now / INTERVAL) as i64).rem_euclid(9) as usize;
            rt.burn_offset_x = OFFSETS[idx].0;
            rt.burn_offset_y = OFFSETS[idx].1;
            rt.burn_offset_time = now;
        }
    }

    /// 能效等级 0..5（对应 Python `_power_level`）。
    pub fn power_level(&self) -> i32 {
        let lv = self.rt().config.power_mode;
        if lv <= 0 {
            0
        } else {
            lv.min(5)
        }
    }

    /// 能效倍数（对应 Python `_power_factor`）。
    pub fn power_factor(&self) -> f64 {
        match self.power_level() {
            0 => 1.0,
            1 => 4.0,
            2 => 3.0,
            3 => 2.0,
            4 => 1.5,
            _ => 1.2,
        }
    }

    /// 对应 Python `_power_wait(dev, base)`：等待 `base * factor` 秒。
    ///
    /// 与 Python 一样是可被唤醒的等待（`sleep_event`），这里分 50ms 片轮询
    /// 唤醒标志，让切页/停止能立刻生效，不用等满一个长周期。
    pub fn power_wait(&self, base: f64) {
        // 离线效果图捕获模式不真正等渲染节拍，避免生成一批图要等几十秒。
        if crate::pages::portrait_layout::capture_is_on() {
            return;
        }
        let secs = base * self.power_factor();
        if secs <= 0.0 {
            return;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
        while std::time::Instant::now() < deadline {
            if self
                .wake
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// 实时图表/数据页面（流量、磁盘、自定义图表）的目标刷新间隔（秒）。
    /// 取自当前屏幕配置的 `refresh_interval_ms`，非法值兜底为 200ms。
    pub fn refresh_interval_secs(&self) -> f64 {
        let ms = self.rt().config.refresh_interval_ms;
        let ms = if ms <= 0 { 200 } else { ms.clamp(50, 5000) };
        ms as f64 / 1000.0
    }

    /// 每屏配置的当前页面（多屏隔离：每屏有自己的 state_machine）。
    pub fn current_page(&self) -> i32 {
        self.rt().state_machine
    }

    /// 把该屏配置推到全局 store（对齐 Python `set_active_device_config`）。
    ///
    /// 注意：Python 是靠全局 `config_obj` 指针切换实现的，Rust 侧用
    /// `store::set_active` 切当前活动配置，渲染时读 `store::with`。
    pub fn activate_config(&self) {
        let rt = self.rt();
        crate::config::store::set_active_from(&rt.config, rt.config_file.as_deref());
    }

    /// 把全局配置的改动同步回本屏（UI 编辑后调用）。
    ///
    /// 页面号与方向属于「每屏独立」的运行时状态，不接受全局设置覆盖，
    /// 否则在一屏上切方向会把另一屏（共享活动配置）带偏。
    pub fn sync_config_from_store(&self) {
        let mut snap = crate::config::store::snapshot();
        let mut rt = self.rt();
        snap.state_machine = rt.state_machine;
        snap.lcd_change = rt.config.lcd_change;
        snap.portrait_flip = rt.config.portrait_flip;
        rt.config = snap;
    }

    /// 取一份配置副本（渲染期间用，避免长时间持锁）。
    pub fn config_snapshot(&self) -> Config {
        self.rt().config.clone()
    }

    /// 立即把本屏配置写回它自己的配置文件（每屏独立，立即生效且持久化）。
    ///
    /// 未连接/尚未分配配置文件（`config_file == None`）时不落盘，只由当前内存生效。
    pub fn persist_config(&self) {
        let (file, cfg) = {
            let rt = self.rt();
            (rt.config_file.clone(), rt.config.clone())
        };
        if let Some(path) = file {
            if let Err(e) = crate::config::store::save_device_config(&path, &cfg) {
                crate::util::log::warn(&format!(
                    "{} 保存本屏配置失败：{}（{}）",
                    self.name(),
                    e,
                    path.display()
                ));
            }
        }
    }

    // ---- 屏幕镜像帧槽（单槽，永远只保留最新一帧） ----

    /// 写入预览帧并推进帧号：UI 只在帧号变化时才取数据、重建纹理。
    pub fn set_preview_rgb(&self, rgb: Vec<u8>) {
        self.set_preview_rgb_shaped(rgb, false);
    }

    /// 写入带版面形状的预览帧：`portrait=true` 时数据为 80×160 RGB888（竖屏专页）。
    pub fn set_preview_rgb_shaped(&self, rgb: Vec<u8>, portrait: bool) {
        let mut rt = self.rt();
        rt.last_preview_rgb = Some(rgb);
        rt.preview_portrait = portrait;
        rt.preview_seq = rt.preview_seq.wrapping_add(1);
    }

    /// 取预览帧号 + 数据快照（给 `/api/screenshot` 这类一次性读取用）。
    pub fn preview_snapshot(&self) -> (u64, Option<Vec<u8>>) {
        let rt = self.rt();
        (rt.preview_seq, rt.last_preview_rgb.clone())
    }

    /// 采集线程放入最新一帧（覆盖旧帧）。
    ///
    /// 覆盖而不是排队，是为了避免「渲染慢于采集」时越积越多、
    /// 屏幕上放的永远是几秒前的画面。
    pub fn set_pending_frame(&self, frame: Vec<u8>) {
        let mut rt = self.rt();
        rt.pending_frame = Some(frame);
        rt.pending_portrait = None;
    }

    /// 渲染线程取走待发帧（一次性）。
    pub fn take_pending_frame(&self) -> Option<Vec<u8>> {
        self.rt().pending_frame.take()
    }

    pub fn clear_pending_frame(&self) {
        let mut rt = self.rt();
        rt.pending_frame = None;
        rt.pending_portrait = None;
    }

    /// 采集线程存放最新一帧竖屏画布（覆盖旧帧，只保留最新）。
    pub fn set_pending_portrait(&self, canvas: crate::render::Canvas) {
        let mut rt = self.rt();
        rt.pending_portrait = Some(canvas);
        rt.pending_frame = None;
    }

    /// 渲染线程取走最新竖屏画布（一次性）。
    pub fn take_pending_portrait(&self) -> Option<crate::render::Canvas> {
        self.rt().pending_portrait.take()
    }

    /// 切页时清空在途帧 + 递增代号，让正在采集的旧帧被丢弃。
    pub fn clear_screenshot_queues(&self) {
        let mut rt = self.rt();
        rt.pending_frame = None;
        rt.pending_portrait = None;
        rt.screen_frame_generation = rt.screen_frame_generation.wrapping_add(1);
    }

    // ---- 线程生命周期 ----

    /// 渲染线程是否已启动（幂等保护，避免重复起线程）。
    pub fn render_thread_started(&self) -> bool {
        self.thread_started.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn mark_render_thread_started(&self) {
        self.thread_started
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// 渲染线程退出（含 panic 展开）时复位标记，让扫描线程可以重新拉起它。
    pub fn mark_render_thread_stopped(&self) {
        self.thread_started
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// 拉起新渲染线程前把继续运行标志和唤醒标志恢复为干净状态。
    pub fn prepare_render_thread(&self) {
        self.alive
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.wake
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// 采集线程是否已启动。
    pub fn capture_thread_started(&self) -> bool {
        self.capture_started
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn mark_capture_thread_started(&self) {
        self.capture_started
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// 采集线程退出（含 panic 展开）时复位标记。
    pub fn mark_capture_thread_stopped(&self) {
        self.capture_started
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// 拉起新采集线程前恢复共享的继续运行标志。
    pub fn prepare_capture_thread(&self) {
        self.alive
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.capture_running
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 采集线程的「继续运行」标志，交给 `screenshot::run` 轮询。
    pub fn capture_running_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        // 返回的是**同一个** Arc 的克隆，不是新开一个开关。
        // 曾写成 new(AtomicBool::new(alive)) 返回新对象，结果 stop_threads()
        // 永远停不掉采集线程——它盯着一个没人再碰的副本。
        self.capture_running.clone()
    }

    /// 唤醒正在 `power_wait` 里的线程（停止/重连时用）。
    pub fn sleep_wake(&self) {
        self.wake.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 本设备线程是否应继续运行。
    pub fn is_alive_flag(&self) -> bool {
        self.alive.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 请求本设备线程退出。
    pub fn stop_threads(&self) {
        self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
        self.capture_running
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.sleep_wake();
    }

    /// 设备状态摘要，给 GUI 用。
    pub fn status_line(&self) -> String {
        let rt = self.rt();
        if rt.device_state != 1 {
            return "未连接".to_string();
        }
        crate::device::frame::frame_status(&rt)
    }
}

/// 设备表：`index -> Device`。多屏共享，用 `RwLock`。
pub struct DeviceTable {
    inner: std::sync::RwLock<HashMap<usize, std::sync::Arc<Device>>>,
}

impl DeviceTable {
    pub fn new() -> Self {
        Self {
            inner: std::sync::RwLock::new(HashMap::new()),
        }
    }

    pub fn insert(&self, dev: std::sync::Arc<Device>) {
        let idx = dev.index;
        match self.inner.write() {
            Ok(mut w) => {
                w.insert(idx, dev);
            }
            Err(p) => {
                p.into_inner().insert(idx, dev);
            }
        }
    }

    /// 解析 160 宽设备在屏表里的稳定顺序。
    pub fn sorted(&self) -> Vec<std::sync::Arc<Device>> {
        let r = match self.inner.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut v: Vec<_> = r.values().cloned().collect();
        v.sort_by_key(|d| d.index);
        v
    }

    pub fn get(&self, index: usize) -> Option<std::sync::Arc<Device>> {
        let r = match self.inner.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        r.get(&index).cloned()
    }

    /// 校验「当前设备」候选：候选若已不在表里（如启动占位连接失败被 `remove`），
    /// 则按 index 取表里现役对象；表里也没有就返回 `None`。
    ///
    /// 背景：`CURRENT`（见 [`current`]）和 `TABLE` 是两份存储。占位对象 index=0
    /// 连接失败被收回后，扫描线程会让真机复用 index=0 重新入表，但 `CURRENT`
    /// 仍指着被移除的旧对象 —— 表现为 `/api/status` 显示「屏幕1 / 未连接 /
    /// 屏幕镜像」，而 `/api/devices` 一切正常。
    pub fn resolve_current(
        &self,
        cand: Option<std::sync::Arc<Device>>,
    ) -> Option<std::sync::Arc<Device>> {
        let cand = cand?;
        match self.get(cand.index) {
            Some(d) if std::sync::Arc::ptr_eq(&d, &cand) => Some(cand),
            Some(d) => Some(d),
            None => None,
        }
    }

    /// 按端口找已有设备（v5.22.0 端口归属优先，绝不复用别的设备对象）。
    pub fn by_port(&self, port: &str) -> Option<std::sync::Arc<Device>> {
        let r = match self.inner.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        r.values()
            .find(|d| d.rt().com_port.eq_ignore_ascii_case(port))
            .cloned()
    }

    pub fn first_connected(&self) -> Option<std::sync::Arc<Device>> {
        self.sorted().into_iter().find(|d| d.is_connected())
    }

    pub fn next_index(&self) -> usize {
        let r = match self.inner.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        r.keys().max().map(|m| m + 1).unwrap_or(0)
    }

    pub fn remove(&self, index: usize) {
        let removed = match self.inner.write() {
            Ok(mut w) => w.remove(&index),
            Err(p) => p.into_inner().remove(&index),
        };
        // 被移除的正是当前设备 → 清空 CURRENT，避免悬空 Arc 长期占用（也
        // 避免之后 /api/status 还读到一个已收回的占位对象）。锁序：TABLE 已
        // 释放后才锁 CURRENT，不与 current() 的「CURRENT→释放→TABLE」交叉。
        if let Some(removed) = removed {
            let mut g = match CURRENT.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            if g.as_ref().is_some_and(|c| std::sync::Arc::ptr_eq(c, &removed)) {
                *g = None;
            }
        }
    }

    pub fn len(&self) -> usize {
        let r = match self.inner.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        r.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for DeviceTable {
    fn default() -> Self {
        Self::new()
    }
}

/// 全局设备表。
static TABLE: std::sync::OnceLock<DeviceTable> = std::sync::OnceLock::new();

pub fn table() -> &'static DeviceTable {
    TABLE.get_or_init(DeviceTable::new)
}

/// 当前正在渲染的设备（对应 Python `get_current_device()` / `set_current_device()`）。
///
/// 多屏并发渲染时必须每轮切换，否则会把 A 屏的页面渲染到 B 屏。
static CURRENT: Mutex<Option<std::sync::Arc<Device>>> = Mutex::new(None);

pub fn set_current(dev: std::sync::Arc<Device>) {
    match CURRENT.lock() {
        Ok(mut g) => *g = Some(dev),
        Err(p) => *p.into_inner() = Some(dev),
    }
}

pub fn current() -> Option<std::sync::Arc<Device>> {
    // 注意：CURRENT 与 TABLE 是两把独立的锁。这里先取候选、**释放 CURRENT 锁**
    // 后再读 TABLE，避免与其它路径形成 ABBA 死锁。
    let cand = {
        let g = match CURRENT.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.clone()
    };
    let resolved = table().resolve_current(cand.clone());
    if let (Some(c), Some(r)) = (cand, resolved.as_ref()) {
        if !std::sync::Arc::ptr_eq(&c, r) {
            set_current(r.clone());
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_defaults_are_sane() {
        let rt = Runtime::new(0, "COM3", Config::default());
        assert_eq!(rt.device_name, "屏幕1");
        assert_eq!(rt.device_state, 0);
        assert_eq!(rt.state_change, 1);
        assert_eq!(rt.state_machine, crate::config::SCREEN_PAGE_ID);
        assert_eq!(
            rt.netspeed_plot.first.data.len(),
            (crate::config::SHOW_WIDTH / crate::config::BAR_WIDTH) as usize
        );
    }

    #[test]
    fn power_factor_matches_python_table() {
        let d = Device::new(0, "COM1", Config::default());
        let expected = [1.0, 4.0, 3.0, 2.0, 1.5, 1.2];
        for (i, want) in expected.iter().enumerate() {
            d.rt().config.power_mode = i as i32;
            assert!((d.power_factor() - want).abs() < 1e-9, "level {i}");
        }
        // 越界夹紧
        d.rt().config.power_mode = 99;
        assert!((d.power_factor() - 1.2).abs() < 1e-9);
        d.rt().config.power_mode = -3;
        assert!((d.power_factor() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn anti_burn_disabled_clears_offset() {
        let d = Device::new(0, "", Config::default());
        d.rt().config.anti_burn = 0;
        d.rt().burn_offset_x = 2;
        d.update_burn_offset();
        assert_eq!(d.rt().burn_offset_x, 0);
    }

    #[test]
    fn table_orders_by_index() {
        let t = DeviceTable::new();
        t.insert(std::sync::Arc::new(Device::new(2, "COM5", Config::default())));
        t.insert(std::sync::Arc::new(Device::new(0, "COM1", Config::default())));
        let v = t.sorted();
        assert_eq!(v[0].index, 0);
        assert_eq!(v[1].index, 2);
        assert_eq!(t.next_index(), 3);
    }

    #[test]
    fn by_port_is_case_insensitive() {
        let t = DeviceTable::new();
        t.insert(std::sync::Arc::new(Device::new(0, "COM7", Config::default())));
        assert!(t.by_port("com7").is_some());
        assert!(t.by_port("COM8").is_none());
    }

    #[test]
    fn resolve_current_recovers_replacement_at_same_index() {
        // 复现 17:23 现场：启动占位（index 0）连接失败被移除，真机复用 index 0 入表，
        // 但 CURRENT 仍指向旧占位 —— resolve_current 必须返回表里现役对象。
        let t = DeviceTable::new();
        let stale = std::sync::Arc::new(Device::new(0, "", Config::default()));
        assert!(t.resolve_current(Some(stale.clone())).is_none());
        let fresh = std::sync::Arc::new(Device::new(0, "COM15", Config::default()));
        t.insert(fresh.clone());
        let got = t.resolve_current(Some(stale.clone())).expect("resolved");
        assert!(std::sync::Arc::ptr_eq(&got, &fresh));
        // 同对象直接返回自身；无候选返回 None。
        let same = t.resolve_current(Some(fresh.clone())).expect("same");
        assert!(std::sync::Arc::ptr_eq(&same, &fresh));
        assert!(t.resolve_current(None).is_none());
    }
}

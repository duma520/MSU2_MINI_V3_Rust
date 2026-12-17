//! 串口事务与整帧发送。
//!
//! 这个文件是整个程序最容易出「画面倾斜」的地方，注释里的每条都是踩坑记录，
//! 改动前请先读一遍 `_send_frame_with_window` 的说明。
//!
//! 三条铁律：
//! 1. **地址窗口与帧数据必须拼成一条字节流、一次写出去**（`_send_frame_with_window`）。
//! 2. **清输入缓冲可以，绝不清输出缓冲**（`SerialLink::reset_input`）。
//! 3. 帧发送前后要有静默期，期间别的命令（按键 ADC、心跳、API）必须避让；
//!    但静默期不能饿死按键轮询（`key_poll_should_wait` 的放行机制）。

use std::sync::Arc;

use crate::config::SHOW_HEIGHT;
use crate::config::SHOW_WIDTH;
use crate::device::runtime::{Device, Runtime};
use crate::protocol::commands;
use crate::protocol::transport::SerialLink;
use crate::util::log;
use crate::util::time_fmt::mono_secs;

/// 画面停滞判定阈值（秒，会再乘能效倍数）。
pub const FRAME_STALL_SECONDS: f64 = 20.0;
/// 连续整帧写入失败达到这个次数 → 判定链路已死，主动掉线重连（否则要等硬件复位横幅或手点重连）。
pub const FRAME_FAIL_STREAK_LIMIT: u32 = 4;
/// 连续读空/读回无效响应达到这个次数 → 判定掉线重连。
pub const COMM_FAIL_STREAK_LIMIT: u32 = 3;
/// 通信心跳间隔（秒）。
pub const DEVICE_HEARTBEAT_SECONDS: f64 = 2.0;
/// 线程看护间隔（秒）。
pub const THREAD_WATCH_SECONDS: f64 = 5.0;
/// 串口事务标志陈旧阈值：超过就强制复位，防止异常路径把整个渲染卡死。
pub const SERIAL_BUSY_STALE: f64 = 1.5;
/// 按键轮询被饿死的上限：超过这么久没轮到就放行一次。
pub const SERIAL_KEY_POLL_MAX_GAP: f64 = 1.0;

/// 帧发送后的静默期。
pub fn quiet_after_frame() -> f64 {
    crate::util::env_f64("MSU2_MINI_FRAME_QUIET_MS", 150.0, 0.0, 5000.0) / 1000.0
}

/// 方向切换后的静默期（至少要 covers 一次整帧静默期）。
pub fn quiet_after_dirchange() -> f64 {
    quiet_after_frame().max(0.2)
}

/// 等待串口静默期结束（最多 `max_secs` 秒）。
///
/// 方向重置 / 整帧发送后 `serial_quiet_until` 会进入静默期（默认 0.2s / 0.15s）。
/// 紧跟其后的绘制命令若不等这几十毫秒就发出，会被 `note_quiet_violation`
/// 记成「静默期内插命令」，日志里每 10 秒刷一条噪音。
/// 在 `render_current` 的方向重置之后调用它：既守住真正的静默窗口，
/// 又不会把正常的重绘流程误判成异常。
pub fn wait_quiet_window(dev: &Arc<Device>, max_secs: f64) {
    let until = dev.rt().serial_quiet_until;
    let now = mono_secs();
    if until > now {
        let d = (until - now).min(max_secs.max(0.0));
        if d > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(d));
        }
    }
}

/// `_serial_begin`：标记串口事务开始。
pub fn serial_begin(dev: &Device) {
    let now = mono_secs();
    let mut rt = dev.rt();
    rt.serial_busy = true;
    rt.serial_busy_since = now;
}

/// `_serial_end`：结束事务；`quiet` 为真时进入静默期。
pub fn serial_end(dev: &Device, quiet: bool) {
    let now = mono_secs();
    let mut rt = dev.rt();
    rt.serial_busy = false;
    rt.serial_busy_since = 0.0;
    if quiet {
        rt.serial_quiet_until = now + quiet_after_frame();
    }
}

/// `_serial_transaction_busy`：现在是否不该发命令。
///
/// 返回 true 表示「避让」。注意陈旧保护：`serial_busy` 卡住超过 1.5 秒就会被
/// 强制清掉，否则一次异常就能让所有命令永久等待。
pub fn serial_transaction_busy(dev: &Device) -> bool {
    let now = mono_secs();
    let mut rt = dev.rt();
    if rt.serial_busy {
        let since = rt.serial_busy_since;
        if since > 0.0 && now - since > SERIAL_BUSY_STALE {
            rt.serial_busy = false;
            rt.serial_busy_since = 0.0;
            drop(rt);
            log::throttled(
                &format!("busy_stale:{}", dev.index),
                &format!(
                    "{} 串口事务标志超时未复位（已 {:.1} 秒），已强制忽略",
                    dev.rt().device_name,
                    now - since
                ),
                30.0,
            );
            return false;
        }
        return true;
    }
    now < rt.serial_quiet_until
}

/// `_key_poll_should_wait`：按键轮询是否需要等待。
///
/// **饿死保护**：渲染 + 静默期连续时，若按键轮询已超过 1 秒没轮到，放行一次。
/// 实体按键彻底失灵比偶尔一次扰动更不可接受。
pub fn key_poll_should_wait(dev: &Device) -> bool {
    let now = mono_secs();
    let mut rt = dev.rt();
    if !rt.serial_busy {
        return false;
    }
    let gap = now - rt.last_key_poll_time;
    if gap > SERIAL_KEY_POLL_MAX_GAP {
        rt.last_key_poll_time = now;
        let name = rt.device_name.clone();
        drop(rt);
        log::throttled(
            &format!("key_poll_starve:{}", dev.index),
            &format!("{name} 按键轮询已 {gap:.1} 秒没轮到（渲染+静默期连续），本次放行一次"),
            10.0,
        );
        return false;
    }
    true
}

/// `_note_serial_quiet_violation`：静默期内仍发命令 → 计数 + 限流告警。
///
/// **本观测只关心「别的命令」插进静默期，有两类不算违规：**
///
/// 1. 按键 ADC 轮询（`08 09 00 00 00 00`，20Hz 常驻）。相机/镜像页每帧都把静默期
///    续上，于是它对静默期的判断永远成立——实测 5 分钟刷了 526 条告警全是这一条
///    命令，对排查毫无帮助。它也不写计数（否则计数永远非 0，监控信号失效）。
/// 2. **整帧数据本身**（>32 字节）。静默期的用途是「帧发完，别拿别的命令去打扰
///    设备」；下一帧并不属于「别的命令」，而且镜像页 20~30fps 时帧间隔（50ms）
///    本来就短于静默期（150ms），所以每帧都必然落在上一帧的静默期内。这在
///    Python 原版同样成立，属于设计内行为，不该算违规也不该刷日志。
///
/// 真正该报警的是短命令（切页、读 ADC 之外的 SFR 读写、心跳等）在静默期里插队
/// ——那才是画面斜切的成因。Python 原版 docstring 说「正常情况下这计数会一直是
/// 0」，加上这两条豁免之后才真的能是 0。
fn note_quiet_violation(dev: &Device, data: &[u8]) {
    if is_adc_poll(data) || data.len() > 32 {
        return;
    }
    let mut rt = dev.rt();
    rt.serial_quiet_violations += 1;
    let n = rt.serial_quiet_violations;
    let name = rt.device_name.clone();
    drop(rt);
    // 只打**前 6 字节**，与 Python 原版 `bytes(bytearray(data)[:6])` 一致。
    //
    // ⚠ 绝不能写 `{data:02x?}`：那样一条日志可能有几万字符——实测确实发生过
    // （配合 10 秒限流仍几天就把日志撑到几十 MB，还把真正有用的行全淹掉）。
    // 6 字节足够认出是「哪条命令」在插队（命令头都是 2 字节）。
    log::throttled(
        &format!("quiet_violation:{}", dev.index),
        &format!(
            "{name} 静默期内仍有命令发出 {}（共 {}B；累计 {n} 次；帧前后尽量别发别的命令）",
            hex_dump(&data[..data.len().min(6)]),
            data.len()
        ),
        10.0,
    );
}

/// `_throttled_dev_print` 的 Rust 对应：按设备 + key 限流。
pub fn dev_warn(dev_index: usize, key: &str, msg: &str, secs: f64) {
    log::throttled(&format!("dev{dev_index}:{key}"), msg, secs);
}

/// 串口原始字节追踪：只对**短命令**（≤32 字节）无条件记录。
///
/// 为什么不加开关：早先试过用环境变量 `MSU2_MINI_SERIAL_TRACE` 打开，但 GUI 进程
/// 由资源管理器/托盘启动时环境变量不一定继承得到，日志里一行都没有，排查时
/// 等于没有这个功能。改成长度判定更可靠——整帧是 25KB，永远不会落进来，
/// 而所有控制命令都是 6 字节，正好全部想看的都能看到。
///
/// **唯一例外是按键 ADC 轮询**（`08 09 00 00 00 00`）：这条命令以 20Hz 常驻，
/// 一次读 ADC 会打 tx + rx 两行，单设备每秒 40 行、双设备 80 行，实测 5 分钟就
/// 写了 2 万多行，把真正有用的日志（切页、重连、锁告警）全埋掉了。它又几乎
/// 不携带信息（每次只有末尾两个字节的 ADC 读数在变），所以单独屏蔽，
/// 改为每 60 秒汇总一行「读写了几次」。
fn trace_command(data: &[u8]) -> bool {
    if data.len() <= 32 {
        return !is_adc_poll(data);
    }
    false
}

/// 是否为按键 ADC 轮询命令（`lcd::read_adc_ch(dev, 9)` 那条）。
fn is_adc_poll(data: &[u8]) -> bool {
    data.len() == 6 && data[0] == 0x08 && data[1] == 0x09
}

/// ADC 轮询计数（每设备），供定期汇总一行用。
fn adc_poll_count(dev_index: usize) -> u32 {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static C: OnceLock<Mutex<HashMap<usize, u32>>> = OnceLock::new();
    let m = C.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let e = g.entry(dev_index).or_insert(0);
    *e = e.saturating_add(1);
    *e
}

/// 把字节串渲染成 `00 4D 53 4E` 形式，超长时截断（整帧 25KB 全打没有意义）。
fn hex_dump(b: &[u8]) -> String {
    const LIMIT: usize = 48;
    let shown = b.len().min(LIMIT);
    let mut s = String::with_capacity(shown * 3 + 16);
    for (i, x) in b[..shown].iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{x:02X}"));
    }
    if b.len() > LIMIT {
        s.push_str(&format!(" …（共 {}B）", b.len()));
    }
    s
}

/// 串口读写：对齐 Python `SER_rw`。
///
/// `need_read=false` 时只写不回读（整帧发送走这条）。
/// `size>0` 时会一直读到累计 `>= size` 字节。
pub fn serial_rw(dev: &Arc<Device>, data: &[u8], need_read: bool, size: usize) -> Vec<u8> {
    let now = mono_secs();
    {
        let rt = dev.rt();
        // ⚠ 不要在这里判 `device_state != 1`。
        //
        // `connect()` 的流程是「读 SFR 描述 → 设方向 → 检测分辨率 → 校准 ADC →
        // 再设一次方向清屏」，**最后一步**才 `set_device_state(1)`。若在这里凭
        // device_state 拦截，握手过程里发出的每条命令都会被自己挡掉、一个字都发不出去
        // （实测症状：设备其实完全正常，但 SFR 读/设方向/载入窗口/ASCII 全部"失败"，
        // 屏幕全黑，6 秒后判离线重连，无限往复）。
        //
        // Python `SER_rw` 也只看 `ser.is_open`，不看 device_state；
        // 真正的「没连上」由下面 `dev.link()` 为 None 自然拦住
        // （`set_device_state(0)` 会 take 掉 link 并关端口）。
        if now < rt.serial_quiet_until {
            drop(rt);
            note_quiet_violation(dev, data);
        }
    }

    note_frame_gap_intrusion(dev);

    let mut guard = dev.link();
    let link = match guard.as_mut() {
        Some(l) => l,
        None => {
            drop(guard);
            dev.note_write_error("串口未打开");
            return Vec::new();
        }
    };

    // 写失败重试一次（USB 适配器偶发忙）。
    if let Err(e) = link.write_all(data) {
        dev.note_write_error(&e);
        log::throttled(
            &format!("write_retry:{}", dev.index),
            &format!("{} 串口写失败，重试一次：{e}", dev.rt().device_name),
            5.0,
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Err(e2) = link.write_all(data) {
            dev.note_write_error(&e2);
            log::throttled(
                &format!("write_fail:{}", dev.index),
                &format!("{} 串口写失败：{e2}", dev.rt().device_name),
                5.0,
            );
            return Vec::new();
        }
    }

    if trace_command(data) {
        log::info(&format!(
            "{} [tx] {}",
            dev.rt().device_name,
            hex_dump(data)
        ));
    } else if is_adc_poll(data) {
        // 计数 + 每 60 秒汇总一行，替代 20Hz 的 tx/rx 逐条打印。
        let n = adc_poll_count(dev.index);
        if n % 1200 == 0 {
            // 这里已经是「每 1200 次（约 60 秒）一行」的汇总，直接落盘。
            // 之前误用 throttled(3600s)：每 60 秒命中一次、随即被限流吞掉，实际一小时才有一行。
            log::info(&format!(
                "{} 按键 ADC 轮询已累计 {n} 次（20Hz 常驻，逐条日志已合并为每 1200 次一行）",
                dev.rt().device_name
            ));
        }
    }

    if !need_read {
        return Vec::new();
    }

    let want = if size == 0 { 2 } else { size };
    let mut recv: Vec<u8> = Vec::with_capacity(want);
    let deadline = mono_secs() + 5.0;
    while recv.len() < want {
        let chunk = link.read_with_first_deadline(0.5, 10);
        if chunk.is_empty() {
            break;
        }
        recv.extend_from_slice(&chunk);
        if mono_secs() > deadline {
            break;
        }
    }
    drop(guard);

    // ADC 轮询的回读同样屏蔽（见 trace_command 的说明），否则「每条命令两行」
    // 依旧是 20Hz × 2。
    if trace_command(data) {
        log::info(&format!(
            "{} [rx] {}（want={want}）",
            dev.rt().device_name,
            hex_dump(&recv)
        ));
    }

    if looks_like_boot_banner(&recv) {
        force_device_reset(dev, &recv);
    } else if recv.len() >= 2
        && ((recv[0] == data[0] && recv[1] == data[1])
            || data.windows(2).any(|w| w[0] == recv[0] && w[1] == recv[1]))
    {
        // 与 `commands::response_ok` 同一判定：设备只回**最后一个子命令**的回显，
        // 拼接命令（XY+SIZE+[2,3,7]）的头两字节是 [2,0]，回显却是 [2,3]。
        dev.note_comm_ok();
    } else {
        if !recv.is_empty() {
            log::throttled(
                &format!("bad_response:{}", dev.index),
                &format!(
                    "通信异常：命令 {data:02x?} 的响应无效 {recv:02x?}（设备可能已复位）"
                ),
                5.0,
            );
        }
        // 读空 / 读回无效也计入连续失败：链路已经不通时不会再有「复位横幅」，
        // 以前空响应直接被忽略，线程就一直挂在已连接状态反复发帧，直到人工重连。
        note_comm_read_failure(dev, data, &recv);
    }
    recv
}

/// 记录一次「读空 / 响应无效」并判断是否该主动掉线重连。
///
/// 只在已连接（`device_state == 1`）且不在烧录事务中时统计；握手阶段（state=0）与
/// 连续成功通信（`note_comm_ok()`）都会把连续计数清零。
pub fn note_comm_read_failure(dev: &Arc<Device>, data: &[u8], recv: &[u8]) {
    let now = mono_secs();
    let (n, grace_ok) = {
        let mut rt = dev.rt();
        if rt.device_state != 1 || rt.burn_busy {
            return;
        }
        rt.comm_fail_count += 1;
        rt.comm_fail_streak += 1;
        (
            rt.comm_fail_streak,
            now - rt.connected_time >= 3.0,
        )
    };
    if n >= COMM_FAIL_STREAK_LIMIT && grace_ok {
        let name = dev.name();
        log::info(&format!(
            "{name} 串口连续 {n} 次无有效响应（命令 {data:02x?}，最后响应 {recv:02x?}），判定掉线并重连"
        ));
        dev.set_device_state(0);
        dev.sleep_wake();
    }
}

/// 一条命令的便捷封装：写并读回前 `size` 字节。
pub fn query(dev: &Arc<Device>, cmd: &[u8], size: usize) -> Vec<u8> {
    serial_rw(dev, cmd, true, size)
}

/// 只发不收。
pub fn send(dev: &Arc<Device>, cmd: &[u8]) {
    serial_rw(dev, cmd, false, 0);
}

/// `_looks_like_boot_banner`：识别设备上电横幅 `\x00MSNxx`。
pub fn looks_like_boot_banner(b: &[u8]) -> bool {
    const PAT: &[u8] = b"\x00MSN";
    if b.len() < 6 {
        return false;
    }
    for i in 0..=(b.len() - 6) {
        if &b[i..i + 4] == PAT && b[i + 4].is_ascii_digit() && b[i + 5].is_ascii_digit() {
            return true;
        }
    }
    false
}

/// `_force_device_reset`：收到上电横幅 = 设备复位铁证 → **立即**判掉线。
///
/// 为什么不等 3 次容错：真实案例里设备复位后一直回横幅，所有命令失效、画面不再更新，
/// 而「收到字节就算通信正常」会把失败计数清零 → 永远到不了阈值 → UI 一直显示已连接
/// （用户看到「屏幕黑了但显示已连接、预览还正常」）。
pub fn force_device_reset(dev: &Arc<Device>, banner: &[u8]) {
    let now = mono_secs();
    {
        let rt = dev.rt();
        if rt.device_state != 1 {
            return;
        }
        // 连接握手阶段可能残留横幅，稳定 3 秒后才信。
        if now - rt.connected_time < 3.0 {
            return;
        }
    }
    let n;
    {
        let mut rt = dev.rt();
        rt.reset_banner_count += 1;
        n = rt.reset_banner_count;
    }
    dev.note_comm_note(&format!("收到设备复位横幅 {banner:02x?}，命令未生效"));
    let name = dev.name();
    log::info(&format!(
        "{name} 检测到设备复位（上电横幅 {banner:02x?}，第 {n} 次）：立即重新连接并重新初始化 LCD"
    ));
    dev.set_device_state(0);
}

/// `_note_frame_gap_intrusion`：统计「地址窗口已开、帧数据未到」期间被插入命令的次数。
fn note_frame_gap_intrusion(dev: &Device) {
    let mut rt = dev.rt();
    if rt.frame_window_time > 0.0 {
        rt.frame_gap_intrusions += 1;
    }
}

/// `_note_picture_ok`：只有真正送出画面才刷新（纯清屏不算）。
pub fn note_picture_ok(dev: &Device) {
    let now = mono_secs();
    dev.rt().last_frame_ok_time = now;
}

/// `_mark_frame_sent`：按写错误序号判断这次到底有没有写出去。
///
/// 除了统计，还负责「连续写入失败 → 主动掉线重连」：USB 适配器被系统挂起/重新枚举后，
/// 端口句柄可能还在但每次写都失败，画面就永远停住；连续 4 次（两次整帧重发都失败）
/// 即判掉线，交给扫描线程重连。
pub fn mark_frame_sent(dev: &Arc<Device>, err_seq_before: u64) {
    let now = mono_secs();
    let (offline, n) = {
        let mut rt = dev.rt();
        if rt.write_error_seq == err_seq_before {
            rt.last_frame_ok_time = now;
            rt.frame_fail_streak = 0;
            (false, 0)
        } else {
            rt.frame_fail_count += 1;
            rt.last_frame_fail_time = now;
            if rt.device_state != 1 || rt.burn_busy {
                (false, 0)
            } else {
                rt.frame_fail_streak += 1;
                let n = rt.frame_fail_streak;
                (
                    n >= FRAME_FAIL_STREAK_LIMIT && now - rt.connected_time >= 3.0,
                    n,
                )
            }
        }
    };
    if offline {
        let name = dev.name();
        log::info(&format!(
            "{name} 整帧发送连续 {n} 次写入失败，判定掉线并重连"
        ));
        dev.set_device_state(0);
        dev.sleep_wake();
    }
}

/// `_close_frame_window_gap`：结算「窗口已开、数据未发」的空档。
fn close_frame_window_gap(dev: &Device) {
    let now = mono_secs();
    let mut rt = dev.rt();
    let t = rt.frame_window_time;
    if t <= 0.0 {
        return;
    }
    let gap = now - t;
    if gap > 0.05 {
        rt.frame_gap_count += 1;
        if gap > rt.frame_gap_max {
            rt.frame_gap_max = gap;
        }
    }
    rt.frame_window_time = 0.0;
    drop(rt);
    if gap > 0.5 {
        dev_warn(
            dev.index,
            "frame_gap_long",
            &format!(
                "整屏窗口与帧数据之间空档 {:.0} ms（旧版本这里被插入命令就会画面倾斜，v5.29.0 已从根上消除影响）",
                gap * 1000.0
            ),
            30.0,
        );
    }
}

/// **核心**：整帧发送。地址窗口与帧数据拼成一条、一次写出去。
///
/// 为什么必须这样（画面倾斜的根因）：
///   设备按字节流解析命令，「载入地址窗口」之后必须紧跟像素数据。如果中间插入
///   任何命令（按键 ADC 约 20Hz、通信心跳每 2 秒、API 调用），解析就会错位，
///   像素高低字节错开 → 画面倾斜/斜切，而软件里的实时预览完全正常。
///   拼成一条写出去后空档归零，其他线程插不进来。
///
/// 失败时**立刻整帧重发一次**（带地址窗口 = 重新对齐），而不是等下一次整屏重绘。
pub fn send_frame_with_window(dev: &Arc<Device>, hexstream: &[u8], w: u32, h: u32) -> bool {
    if hexstream.is_empty() {
        return false;
    }
    close_frame_window_gap(dev);

    for attempt in 0..2 {
        let (dx, dy) = {
            dev.update_burn_offset();
            let rt = dev.rt();
            (rt.burn_offset_x.max(0) as u32, rt.burn_offset_y.max(0) as u32)
        };
        let mut frame = commands::lcd_window_bytes(0, 0, w, h, dx, dy);
        frame.extend_from_slice(hexstream);

        let err_seq = dev.rt().write_error_seq;
        serial_begin(dev);
        let ok;
        {
            // 这里不能走 serial_rw 的「设备未连接就登记写错误」分支吗？能——但需要
            // 区分「写异常」与「写成功」；looks_like_boot_banner 之类对只写场景无意义。
            let _ = attempt;
            serial_rw(dev, &frame, false, 0);
            ok = dev.rt().write_error_seq == err_seq;
            mark_frame_sent(dev, err_seq);
        }
        serial_end(dev, ok);
        if ok {
            return true;
        }
        {
            let mut rt = dev.rt();
            rt.frame_resend_count += 1;
            rt.serial_quiet_until = 0.0; // 重发自身不算「静默期内插命令」
        }
        let n = dev.rt().frame_resend_count;
        dev_warn(
            dev.index,
            "frame_resend",
            &format!("整帧发送失败，立即整帧重发（累计 {n} 次）"),
            5.0,
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// 一帧画布数据的标准发送路径：编码 → 带窗口发送。
pub fn send_canvas(dev: &Arc<Device>, canvas: &crate::render::Canvas) -> bool {
    send_canvas_inner(dev, canvas, None)
}

/// 竖屏专页的发送路径：设备帧仍是 160×80（预旋转后），但预览给人眼实际看到的
/// 逻辑竖屏图（80×160，由调用方给出），并标记 `preview_portrait=true`。
pub fn send_canvas_with_preview(
    dev: &Arc<Device>,
    canvas: &crate::render::Canvas,
    preview: &crate::render::Canvas,
) -> bool {
    send_canvas_inner(dev, canvas, Some(preview))
}

fn send_canvas_inner(
    dev: &Arc<Device>,
    canvas: &crate::render::Canvas,
    portrait_preview: Option<&crate::render::Canvas>,
) -> bool {
    let (dx, dy) = {
        dev.update_burn_offset();
        let rt = dev.rt();
        (rt.burn_offset_x.max(0) as u32, rt.burn_offset_y.max(0) as u32)
    };
    let stream = crate::render::pages_render::encode_canvas(canvas, dx, dy);
    if stream.is_empty() {
        let mut rt = dev.rt();
        rt.force_lcd_reset = true;
        return false;
    }
    let preview_enabled = { dev.rt().config.preview_enabled != 0 };
    if preview_enabled {
        match portrait_preview {
            Some(p) => dev.set_preview_rgb_shaped(canvas_to_rgb888(p), true),
            None => dev.set_preview_rgb(canvas_to_rgb888(canvas)),
        }
    }
    send_frame_with_window(dev, &stream, SHOW_WIDTH, SHOW_HEIGHT)
}

/// 画布（RGB565）→ RGB888 字节，供 GUI 预览。
pub fn canvas_to_rgb888(canvas: &crate::render::Canvas) -> Vec<u8> {
    let mut out = Vec::with_capacity((canvas.width * canvas.height * 3) as usize);
    let data = canvas.bytes();
    let mut i = 0usize;
    while i + 1 < data.len() {
        let v = u16::from_le_bytes([data[i], data[i + 1]]);
        let (r, g, b) = crate::render::canvas::rgb565_to_rgb(v);
        out.push(r);
        out.push(g);
        out.push(b);
        i += 2;
    }
    out
}

/// `device_frame_status`：状态栏短文本。
pub fn frame_status(rt: &Runtime) -> String {
    let now = mono_secs();
    let ok = rt.last_frame_ok_time;
    if !rt.last_write_error.is_empty() && rt.last_write_error_time > ok {
        if !rt.last_comm_note.is_empty() && (now - rt.comm_note_time) < 60.0 {
            return format!(
                "串口通信异常({} 次)：{}",
                rt.write_error_seq, rt.last_comm_note
            );
        }
        return format!(
            "串口通信异常({} 次)：{}",
            rt.write_error_seq, rt.last_write_error
        );
    }
    if ok <= 0.0 {
        return "尚无画面送出（等待首帧）".to_string();
    }
    let age = now - ok;
    let factor: f64 = match rt.config.power_mode {
        lv if lv <= 0 => 1.0,
        1 => 4.0,
        2 => 3.0,
        3 => 2.0,
        4 => 1.5,
        _ => 1.2,
    };
    if age > FRAME_STALL_SECONDS * factor.max(1.0) {
        return format!("画面停滞 {age:.0} 秒（无成功刷新）");
    }
    format!("画面刷新正常（{age:.1} 秒前）")
}

/// `_device_health_tick`：通信心跳 + 画面停滞提示。
///
/// 线程看护（重启截图线程）在 `device::screenshot` 里做，因为那边才有线程句柄。
pub fn health_tick(dev: &Arc<Device>) {
    let now = mono_secs();
    // ① 通信心跳：整帧发送不回读，屏幕不响应也发现不了，这里每 2 秒读一次 ADC。
    let need = {
        let rt = dev.rt();
        now - rt.last_heartbeat_time > DEVICE_HEARTBEAT_SECONDS && now >= rt.serial_quiet_until
    };
    if need {
        dev.rt().last_heartbeat_time = now;
        if crate::device::lcd::read_adc_ch(dev, 9) > 0 {
            dev.rt().last_heartbeat_ok_time = now;
        }
    }

    // ② 画面停滞提示（每次停滞只提示一次，恢复后复位）
    let mut flag_clear = false;
    {
        let mut rt = dev.rt();
        let mut reference = rt.last_frame_ok_time;
        if reference <= 0.0 {
            reference = rt.frame_baseline_time;
            if reference <= 0.0 {
                rt.frame_baseline_time = now;
                reference = now;
            }
        }
        let age = now - reference;
        let limit = FRAME_STALL_SECONDS * 1.0_f64.max(match rt.config.power_mode {
            lv if lv <= 0 => 1.0,
            1 => 4.0,
            2 => 3.0,
            3 => 2.0,
            4 => 1.5,
            _ => 1.2,
        });
        if age > limit {
            if !rt.frame_stall_notified {
                rt.frame_stall_notified = true;
                let status = frame_status(&rt);
                let name = rt.device_name.clone();
                drop(rt);
                log::info(&format!("{name} 画面停滞：{status}"));
                return;
            }
        } else {
            flag_clear = true;
        }
    }
    if flag_clear {
        let mut rt = dev.rt();
        rt.frame_stall_notified = false;
    }
}

/// 打开串口并挂到设备上。
pub fn open_link(dev: &Arc<Device>, port: &str) -> Result<(), String> {
    let link = SerialLink::open(port)?;
    let mut guard = dev.link();
    if let Some(old) = guard.take() {
        old.close();
    }
    *guard = Some(link);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_banner_detection() {
        assert!(looks_like_boot_banner(b"\x00MSN21"));
        assert!(looks_like_boot_banner(b"junk\x00MSN21tail"));
        assert!(!looks_like_boot_banner(b"\x00MSNxx"));
        assert!(!looks_like_boot_banner(b"\x00MSN2"));
        assert!(!looks_like_boot_banner(b""));
    }

    #[test]
    fn frame_status_reports_never_sent() {
        let mut rt = Runtime::new(0, "COM1", crate::config::Config::default());
        rt.last_frame_ok_time = 0.0;
        assert!(frame_status(&rt).contains("尚无画面送出"));
    }

    #[test]
    fn frame_status_reports_recent_ok() {
        let mut rt = Runtime::new(0, "COM1", crate::config::Config::default());
        rt.last_frame_ok_time = mono_secs();
        let s = frame_status(&rt);
        assert!(s.contains("画面刷新正常"), "{s}");
    }

    #[test]
    fn frame_status_prefers_comm_note() {
        let mut rt = Runtime::new(0, "COM1", crate::config::Config::default());
        rt.write_error_seq = 3;
        rt.last_write_error = "写超时".into();
        rt.last_write_error_time = mono_secs();
        rt.last_comm_note = "收到设备复位横幅".into();
        rt.comm_note_time = mono_secs();
        let s = frame_status(&rt);
        assert!(s.contains("串口通信异常(3 次)"), "{s}");
        assert!(s.contains("设备复位"), "{s}");
    }

    #[test]
    fn quiet_period_comes_from_env_with_default() {
        // 不设环境变量时应为 150ms
        assert!((quiet_after_frame() - 0.15).abs() < 1e-9);
        assert!((quiet_after_dirchange() - 0.2).abs() < 1e-9);
    }
}

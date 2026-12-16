//! 设备发现与握手：对齐 Python `Get_MSN_Device()`。
//!
//! 握手流程（顺序不能改，每步都有踩坑记录）：
//! 1. 打开端口 → 读一串字节，空则判定「设备无响应」（可能被别的程序/另一个实例占用）
//! 2. 逐字节找 `\x00MSN` + 两位 ASCII 数字（固件版本号）
//! 3. 发 `\x00MSNCN`，回显末 6 字节相等才算 MSU2 设备
//! 4. 清输入/输出缓冲 → 读 256 字节 SFR 描述 → 设方向并清屏
//! 5. 检测 LCD 分辨率 → 初始化数组 → 读 ADC 阈值（连读 3 次取均值 - 250）
//! 6. **再**设一次方向并清屏 → 睡 100ms → **最后**才 `set_device_state(1)`
//!
//! 第 6 步的顺序是关键：过早置 1 会让截图/处理线程立刻并发发帧，
//! 与后面的初始化命令交错 → 启动后**首帧画面倾斜**。

use std::sync::Arc;

use crate::config::store;
use crate::device::lcd;
use crate::device::runtime::{Device, PlotPair};
use crate::protocol::transport::{list_ports_full, SerialLink};
use crate::util::log;
use crate::util::time_fmt::mono_secs;

/// 握手失败原因（给 UI 消息区用）。
#[derive(Debug, Clone)]
pub struct ConnectFailure {
    pub port: String,
    pub reason: String,
}

/// 扫到的 WCH 设备（`vid == 0x1a86`，MSU2 副屏用的就是这颗 USB 转串口）。
#[derive(Debug, Clone)]
pub struct PortInfo {
    pub device: String,
    pub description: String,
    pub serial_number: String,
    /// USB 厂商号；非 USB 串口为 `None`。
    pub vid: Option<u16>,
    /// USB 产品号；非 USB 串口为 `None`。
    pub pid: Option<u16>,
}

impl PortInfo {
    /// 详细描述（Python 里是 `port.location` / `manufacturer` 那一串）。
    pub fn detail(&self) -> String {
        if self.description.is_empty() {
            self.device.clone()
        } else {
            format!("{} {}", self.device, self.description)
        }
    }
}

/// 枚举所有串口，返回 `(端口名, 描述, 序列号)`。
pub fn scan_ports() -> Vec<PortInfo> {
    let raw = list_ports_full();
    raw.into_iter()
        .map(|p| PortInfo {
            device: p.device,
            description: p.description,
            serial_number: p.serial_number,
            vid: p.vid,
            pid: p.pid,
        })
        .collect()
}

/// 取端口名的数字部分（`COM10` → 10），用于自然排序。
///
/// 字典序会把 `COM10` 排在 `COM2` 前面，多屏时连接顺序会看起来「乱跳」。
fn port_number(name: &str) -> u32 {
    name.trim_start_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .unwrap_or(u32::MAX)
}

/// 是否是 WCH 芯片的串口（MSU2 副屏用的就是 WCH）。
///
/// **判据是 USB VID `0x1A86`，不是描述文本。** 曾经按描述匹配 `CH34x` /
/// `USB-SERIAL` / `WCH`，但 Windows 中文系统给 CH343 的描述是
/// 「Microsoft USB 串行设备 (COM15)」，三个关键词一个都不含 —— 两块真屏被
/// 全部筛掉，日志只能一直报「没有找到可用的设备」。VID 由 USB 描述符给出，
/// 不受系统语言和驱动命名影响，才是可靠依据。
///
/// 描述关键词作为兜底保留：某些适配器/系统组合下 `serialport` 拿不到 VID。
pub fn looks_like_wch(info: &PortInfo) -> bool {
    if info.vid == Some(crate::protocol::transport::WCH_VID) {
        return true;
    }
    let d = info.description.to_ascii_uppercase();
    d.contains("CH34")
        || d.contains("CH35")
        || d.contains("USB-SERIAL")
        || d.contains("USB SERIAL")
        || d.contains("WCH")
}

/// 握手结果。
pub enum HandshakeOutcome {
    /// 成功，返回固件版本号
    Ok(u8),
    /// 该端口不是我们的设备 / 无响应
    Fail(String),
}

/// 在指定端口上做完整握手并把设备推进到「已连接」。
///
/// 成功后 `dev` 已可用：状态为 1、页面取自该屏自己的配置、ADC 阈值已校准。
pub fn connect(dev: &Arc<Device>, info: &PortInfo) -> HandshakeOutcome {
    // 先关掉旧的（重连场景）
    dev.disconnect();

    let mut link = match SerialLink::open(&info.device) {
        Ok(l) => l,
        Err(e) => {
            log::info(&format!("{} 无法打开，请检查是否被其他程序占用: {e}", info.device));
            std::thread::sleep(std::time::Duration::from_millis(200));
            return HandshakeOutcome::Fail(format!(
                "串口打不开（可能被其他程序/另一个实例占用）：{e}"
            ));
        }
    };

    // ① 先看有没有人应答
    let recv = link.read_with_first_deadline(0.5, 10);
    if recv.is_empty() {
        log::info(&format!("未接收到设备响应，打开失败：{}", info.device));
        return HandshakeOutcome::Fail(
            "设备无响应（可能被其他程序/另一个实例占用，或接线/供电异常）".to_string(),
        );
    }

    // ② 找 `\x00MSN` + 两位数字
    let version = match find_msn_version(&recv) {
        Some(v) => v,
        None => {
            log::info(&format!("设备校验失败：{}", info.device));
            return HandshakeOutcome::Fail(
                "设备校验失败（响应不是 MSU2 协议，可能被其他程序干扰）".to_string(),
            );
        }
    };

    // ③ 回显校验（允许重试）
    //
    // 设备刚上电后会**连续**播报横幅 `\x00MSNxx`，此时发 `\x00MSNCN` 拿回来的
    // 往往是残余横幅而不是回显。Python 版只有一次机会，实测两块屏里总有一块
    // 因为「刚好还在播横幅」被判失败（日志：`设备无法连接…[00, 4d, 53, 4e, 30, 31]`），
    // 于是每次扫描都只连上一块。这里清一次输入缓冲再重试，最多 3 次，
    // 既不改变「必须看到正确回显才算连上」的判定，又能避开横幅的尾巴。
    let hex_use: &[u8] = b"\x00MSNCN";
    let mut echo: Vec<u8> = Vec::new();
    let mut ok = false;
    for attempt in 0..3 {
        if attempt > 0 {
            link.reset_input();
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        if let Err(e) = link.write_all(hex_use) {
            return HandshakeOutcome::Fail(format!("握手写入失败：{e}"));
        }
        echo = link.read_with_first_deadline(0.5, 20);
        if echo.len() >= 6 && &echo[echo.len() - 6..] == hex_use {
            ok = true;
            break;
        }
    }
    if !ok {
        log::info(&format!("设备无法连接，请检查连接是否正常：{echo:02x?}"));
        return HandshakeOutcome::Fail(
            "设备校验失败（握手回显不匹配，可能被其他程序干扰）".to_string(),
        );
    }

    // 挂上串口句柄
    {
        let mut guard = dev.link();
        *guard = Some(link);
    }

    // ④ 记录身份信息
    {
        let mut rt = dev.rt();
        rt.com_port = info.device.clone();
        rt.serial_number = info.serial_number.clone();
        rt.firmware_version = version;
        rt.usb_info = vec![
            ("端口".to_string(), info.device.clone()),
            ("描述".to_string(), info.description.clone()),
            ("序列号".to_string(), info.serial_number.clone()),
        ];
        rt.reset_banner_count = 0;
        rt.adc_fail_count = 0;
        rt.comm_fail_count = 0;
        rt.write_error_seq = 0;
        rt.last_write_error.clear();
        rt.last_comm_note.clear();
    }

    // ⑤ 每屏独立配置（提前加载，让本屏页面/方向立即生效）
    let cfg_path = store::switch_to_device(&info.serial_number, &info.device);
    let cfg = store::snapshot();
    {
        let mut rt = dev.rt();
        rt.config = cfg;
        rt.config_file = Some(cfg_path.clone());
        rt.state_machine = rt.config.state_machine;
        rt.lcd_change_now = rt.config.lcd_change;
    }
    // 注意：这里必须只取一次 `rt()`。写成三次 `dev.rt()` 会死锁 ——
    // std::sync::Mutex 不可重入，同一表达式里第一个 MutexGuard 的临时值活到
    // 语句结束，第二次加锁就把自己锁死（表现为界面卡住、HTTP 全部超时）。
    let (page_id, english, direction_text) = {
        let rt = dev.rt();
        let dir = crate::config::LCD_STATE_MESSAGE_CN
            .get((rt.lcd_change_now.max(0) as usize).min(3))
            .copied()
            .unwrap_or("-")
            .to_string();
        (rt.state_machine, rt.config.english(), dir)
    };
    log::info(&format!(
        "连接成功：{}  当前页面：{}  显示方向：{}  配置文件：{}",
        info.device,
        crate::config::page_name(page_id, english),
        direction_text,
        cfg_path.display()
    ));

    // ⑥ 清缓冲 → 读 SFR 描述 → 设方向
    {
        let mut guard = dev.link();
        if let Some(l) = guard.as_mut() {
            l.reset_input();
            // 注意：这里 Python 也 reset_output_buffer()——握手刚成功、没有在途数据，
            // 清输出是安全的。**运行期绝不可这么做**（会截断命令流）。
            l.discard_output();
        }
    }

    let sfr = lcd::read_sfr_block(dev, 256, 256);
    log::info(&format!(
        "{} 读到 SFR 描述 {} 项",
        dev.name(),
        sfr.iter().filter(|(_, v)| *v != 0).count()
    ));
    {
        let mut rt = dev.rt();
        rt.sfr_data = sfr;
        rt.state_change = 1;
    }

    let lcd_change = dev.rt().lcd_change_now;
    lcd::lcd_state(dev, lcd_change);

    // ⑦ 检测分辨率 → 初始化数组 → 校准 ADC 阈值
    detect_lcd_size(dev);
    init_arrays(dev);

    let mut sum = 0u32;
    for _ in 0..3 {
        sum += lcd::read_adc_ch(dev, 9) as u32;
    }
    let avg = (sum / 3) as i32;
    dev.rt().adc_det = (avg - 250).clamp(0, 4095) as u16;

    // ⑧ 稳定化：再设一次方向并清屏，避免首帧倾斜
    let lcd_change = dev.rt().lcd_change_now;
    lcd::lcd_state(dev, lcd_change);
    std::thread::sleep(std::time::Duration::from_millis(100));

    // ⑨ 重置看门狗计时，避免首轮立即触发多余的方向重置
    dev.rt().last_lcd_watchdog_time = mono_secs();

    // ⑩ 最后才标记已连接
    dev.set_device_state(1);
    dev.rt().connected_time = mono_secs();

    HandshakeOutcome::Ok(version)
}

/// 在字节流里找 `\x00MSN` + 两位 ASCII 数字，返回版本号（如 `21`）。
pub fn find_msn_version(b: &[u8]) -> Option<u8> {
    const PAT: &[u8] = b"\x00MSN";
    if b.len() < 6 {
        return None;
    }
    for n in 0..=(b.len() - 6) {
        if &b[n..n + 4] != PAT {
            continue;
        }
        let v1 = b[n + 4].wrapping_sub(48);
        let v2 = b[n + 5].wrapping_sub(48);
        if v1 < 10 && v2 < 10 {
            return Some(v1 * 10 + v2);
        }
    }
    None
}

/// `Detect_LCD_Size`：读设备的 LCD 尺寸寄存器。
///
/// **手动设置优先**（对齐 Python `Detect_LCD_Size` 的 v5.16.0 语义）：
/// 只要配置里的 `lcd_size` 非空，就直接沿用、完全不读设备 ——
/// 否则每次重连都会把用户手选的 128x64 冲回设备报的 160x80，
/// 表现为「设置里改了分辨率，一重连又变回去」。
pub fn detect_lcd_size(dev: &Arc<Device>) {
    let manual = dev.rt().config.lcd_size.clone();
    if !manual.trim().is_empty() {
        let (w, h) = lcd::parse_lcd_size(&manual);
        log::info(&format!(
            "{} 使用手动设置的 LCD 尺寸：{w}x{h}（不自动检测）",
            dev.name()
        ));
        return;
    }
    // 0x0102 高字节 = 宽、低字节 = 高（设备固件约定）。
    if let Some(v) = lcd::read_m_u16(dev, 0x0102) {
        let w = ((v >> 8) & 0xFF) as u32;
        let h = (v & 0xFF) as u32;
        // Python 的合法性判断是 `0 < detected_w <= 1024`；这里同样收窄到 1024，
        // 免得某个恰好可读的寄存器把尺寸读成一个荒唐的 4096。
        if (16..=1024).contains(&w) && (16..=1024).contains(&h) {
            let text = format!("{w}x{h}");
            let mut rt = dev.rt();
            // 写 `lcd_size_detected` 而不是 `config.lcd_size`：
            // 后者是「用户手动值」，上一步的 early-return 依赖它区分手动/自动。
            // 若把检测结果写进配置，就会永久丢失「自动」状态。
            if rt.lcd_size_detected != text {
                log::info(&format!("{} 检测到 LCD 尺寸：{text}", rt.device_name));
                rt.lcd_size_detected = text;
            }
            return;
        }
    }
    log::throttled(
        &format!("lcd_size:{}", dev.index),
        &format!("{} 未能检测到 LCD 尺寸，按 160x80 处理", dev.name()),
        30.0,
    );
}

/// `init_arrays`：初始化网络/磁盘图形采样（**三条都初始化**）。
///
/// Python 里 `custom_plot_data` 那段缩进在 `if netspeed_last_refresh_snetio is None` 里面，
/// 是个原始 bug；这里无条件初始化，否则首次进「自定义两项图表」页会因 None 崩。
pub fn init_arrays(dev: &Arc<Device>) {
    let now = mono_secs();
    let mut rt = dev.rt();
    rt.netspeed_plot = PlotPair::default();
    rt.diskio_plot = PlotPair::default();
    rt.custom_plot = PlotPair::default();
    rt.netspeed_last = None;
    rt.netspeed_last_time = now - 0.001;
    rt.diskio_last = None;
    rt.diskio_last_time = now - 0.001;
    rt.last_data_half = (0, 0);
    rt.netio_last = None;
    rt.netio_last_time = 0.0;
}

/// 清理并断开（对应 Python `cleanup()`）：先清屏再关串口。
pub fn cleanup(dev: &Arc<Device>) {
    if dev.is_connected() {
        let (w, h) = {
            let rt = dev.rt();
            lcd::effective_lcd_size(&rt.config.lcd_size, &rt.lcd_size_detected)
        };
        lcd::lcd_color_set(dev, 0, 0, w, h, (0, 0, 0));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    dev.disconnect();
}

/// 一次性握手所有 WCH 端口，返回成功连接的设备。
///
/// `preferred` 非空时优先试它（用户手填的端口）。
pub fn connect_first(preferred: &str) -> (Option<Arc<Device>>, Vec<ConnectFailure>) {
    let mut ports = scan_ports();
    // 按端口号自然排序（COM2 在 COM10 前面），而不是字典序。
    ports.sort_by_key(|p| port_number(&p.device));

    // 优先端口排到最前
    let mut ordered: Vec<PortInfo> = Vec::with_capacity(ports.len());
    let pref = preferred.trim().to_ascii_uppercase();
    if !pref.is_empty() {
        if let Some(p) = ports.iter().find(|p| p.device.eq_ignore_ascii_case(&pref)) {
            ordered.push(p.clone());
        }
    }
    for p in ports {
        if !ordered.iter().any(|x| x.device == p.device) {
            ordered.push(p);
        }
    }

    let mut failures = Vec::new();
    let idx = crate::device::table().next_index();
    let dev = Arc::new(Device::new(idx, "", store::snapshot()));
    for info in &ordered {
        match connect(&dev, info) {
            HandshakeOutcome::Ok(v) => {
                log::info(&format!("设备握手成功：{} 固件 v{v}", info.device));
                crate::device::table().insert(dev.clone());
                crate::device::runtime::set_current(dev.clone());
                return (Some(dev), failures);
            }
            HandshakeOutcome::Fail(reason) => {
                failures.push(ConnectFailure {
                    port: info.device.clone(),
                    reason,
                });
            }
        }
    }
    dev.disconnect();
    (None, failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msn_version_parsing() {
        assert_eq!(find_msn_version(b"\x00MSN21"), Some(21));
        assert_eq!(find_msn_version(b"xxx\x00MSN05tail"), Some(5));
        // 非数字
        assert_eq!(find_msn_version(b"\x00MSNxx"), None);
        // 太短
        assert_eq!(find_msn_version(b"\x00MSN2"), None);
        // 没有前缀
        assert_eq!(find_msn_version(b"MSN21aaaa"), None);
    }

    #[test]
    fn wch_detection_prefers_vid_over_description() {
        // 真机实测形态：Windows 中文系统把 CH343 描述成「Microsoft USB 串行设备」，
        // 描述里一个 WCH 关键词都没有。VID 命中就必须认，否则真屏会被筛掉。
        let real = PortInfo {
            device: "COM15".into(),
            description: "Microsoft USB 串行设备 (COM15)".into(),
            serial_number: "0123456789".into(),
            vid: Some(0x1A86),
            pid: Some(0xFE0C),
        };
        assert!(looks_like_wch(&real), "VID 0x1A86 必须被识别为 WCH 设备");

        // 描述命中（老式驱动命名）也应识别。
        let legacy = PortInfo {
            device: "COM7".into(),
            description: "USB-SERIAL CH340 (COM7)".into(),
            serial_number: "ABC".into(),
            vid: None,
            pid: None,
        };
        assert!(looks_like_wch(&legacy));

        // 主板原生串口：无 VID、描述无关键词 → 不是我们的设备。
        let native = PortInfo {
            device: "COM1".into(),
            description: "标准串口".into(),
            serial_number: String::new(),
            vid: None,
            pid: None,
        };
        assert!(!looks_like_wch(&native));

        // 其它厂商的 USB 串口（FTDI/CP210x 之类）不应该被误认。
        let other = PortInfo {
            device: "COM9".into(),
            description: "Silicon Labs CP210x".into(),
            serial_number: String::new(),
            vid: Some(0x10C4),
            pid: Some(0xEA60),
        };
        assert!(!looks_like_wch(&other));
    }

    #[test]
    fn port_number_sorts_naturally() {
        assert_eq!(port_number("COM2"), 2);
        assert_eq!(port_number("COM10"), 10);
        assert_eq!(port_number("COM34"), 34);
        assert_eq!(port_number("接管口"), u32::MAX);
        let mut v = vec!["COM10", "COM2", "COM34"];
        v.sort_by_key(|s| port_number(s));
        assert_eq!(v, vec!["COM2", "COM10", "COM34"]);
    }
}

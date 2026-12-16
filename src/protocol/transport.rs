//! 串口传输层：只负责「把字节写出去 / 把字节收进来」，不含协议语义。
//!
//! 对齐 Python 版 `SER_Write` / `SER_Read` 的物理行为，关键细节全部照抄：
//!
//! 1. **写前只 reset_input_buffer，绝不 reset_output_buffer**
//!    Python 版注释写得很清楚：清输出缓冲会截断正在发送的命令流，导致设备解耦错位、
//!    画面倾斜。这个坑一旦踩上表现为「偶发斜切」，极难定位。
//! 2. **分块写 1024 字节**，短写要续写而不是判定失败
//!    USB 转串口适配器的发送缓冲有限，一次 write 可能只接受一部分字节。
//! 3. **写完 flush + 大包后额外 sleep(0.1)**
//!    适配器内部缓冲仍在发，此时若立刻读响应，读到的可能是自己刚发的回声。
//! 4. **读用轮询 in_waiting 而非阻塞 read**
//!    设备不是每字节都及时回，阻塞读会把整帧拖到超时。

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use serialport::{DataBits, FlowControl, Parity, SerialPort, StopBits};

use crate::util::log;

/// 波特率：设备固定 115200。
pub const BAUD_RATE: u32 = 115_200;
/// 单次写入分块大小。
pub const WRITE_CHUNK: usize = 1024;
/// 短写续写总时限（秒）：超过就判定本次写失败。
pub const WRITE_RESUME_DEADLINE: f64 = 0.6;
/// 读响应最长等待（秒），对齐 Python `timeout=5.0`。
pub const READ_TIMEOUT_SECS: f64 = 5.0;
/// 读轮询步进（秒）：先紧密轮询 0.5 秒，之后放慢。
pub const READ_POLL_FAST_SECS: f64 = 0.5;
/// 大包（>1024B）发完后的额外静默（秒）。
pub const BIG_WRITE_EXTRA_QUIET: f64 = 0.1;

/// 一个打开的串口连接。
pub struct SerialLink {
    port: Box<dyn SerialPort>,
    /// 端口名，如 `COM7`（日志与 UI 显示用）。
    pub com_port: String,
    /// 最近一次写是否发生过短写（用于诊断适配器缓冲不足）。
    pub saw_short_write: bool,
}

impl SerialLink {
    /// 关闭串口。`COMPort` 的 `Drop` 会关句柄，这里提供显式入口让调用点读起来是
    /// 「主动关」。消费 `self` 是为了在类型层面保证关闭后不会有人接着往里写。
    pub fn close(self) {}

    /// 打开串口。参数与 Python `serial.Serial(port, 115200, timeout=5.0, write_timeout=5.0, inter_byte_timeout=0.1)` 一致。
    pub fn open(port_name: &str) -> Result<Self, String> {
        let builder = serialport::new(port_name, BAUD_RATE)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(Duration::from_millis((READ_TIMEOUT_SECS * 1000.0) as u64));
        match builder.open() {
            Ok(p) => {
                log::info(&format!("串口已打开：{} @ {}", port_name, BAUD_RATE));
                Ok(Self {
                    port: p,
                    com_port: port_name.to_string(),
                    saw_short_write: false,
                })
            }
            Err(e) => Err(format!("打开串口 {} 失败：{}", port_name, e)),
        }
    }

    /// 清空接收缓冲（对齐 `reset_input_buffer()`）。
    pub fn reset_input(&mut self) {
        let _ = self.port.clear(serialport::ClearBuffer::Input);
    }

    /// 当前接收缓冲里有多少字节可读。
    /// 清空**输出**缓冲。
    ///
    /// ⚠️ 只在握手刚成功、确认没有任何在途数据时才能调用。
    /// 运行期清输出会把还没发完的命令流截断 → 设备解析错位 → 画面倾斜。
    /// 运行期一律用 [`Self::reset_input`]。
    pub fn discard_output(&mut self) {
        let _ = self.port.clear(serialport::ClearBuffer::Output);
    }

    pub fn bytes_available(&mut self) -> usize {
        self.port.bytes_to_read().unwrap_or(0) as usize
    }

    /// 写入全部字节。
    ///
    /// 行为：
    /// - 先清输入缓冲（去掉上一次没收干净的残留，避免响应错位）
    /// - 按 `WRITE_CHUNK` 分块；短写在 `WRITE_RESUME_DEADLINE` 内续写
    /// - 全部写完 `flush()`
    /// - 总量 > 1024 时再静默 `BIG_WRITE_EXTRA_QUIET`
    pub fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        self.reset_input();
        let deadline = Instant::now() + Duration::from_secs_f64(WRITE_RESUME_DEADLINE);
        let mut off = 0usize;
        while off < data.len() {
            let end = (off + WRITE_CHUNK).min(data.len());
            let chunk = &data[off..end];
            let mut written_once = 0usize;
            // 一个块也可能被拆成多次短写，循环直到这个块发完或超时。
            while written_once < chunk.len() {
                match self.port.write(&chunk[written_once..]) {
                    Ok(0) => {
                        if Instant::now() >= deadline {
                            return Err(format!(
                                "串口写入超时：{} 只发出 {}/{} 字节",
                                self.com_port,
                                off + written_once,
                                data.len()
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Ok(n) => {
                        written_once += n;
                        if n < chunk.len() - (written_once - n) {
                            self.saw_short_write = true;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                        if Instant::now() >= deadline {
                            return Err(format!("串口写入超时：{}（{}）", self.com_port, e));
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(e) => return Err(format!("串口写入失败：{}（{}）", self.com_port, e)),
                }
            }
            off = end;
        }
        let _ = self.port.flush();
        if data.len() > WRITE_CHUNK {
            // 适配器内部缓冲里还有数据在飞，立刻读会读到回声。
            std::thread::sleep(Duration::from_secs_f64(BIG_WRITE_EXTRA_QUIET));
        }
        Ok(())
    }

    /// 读取设备响应（不写，只读）。
    ///
    /// 策略对齐 Python `SER_Read()`：
    /// - 前 `READ_POLL_FAST_SECS` 秒用 1ms 紧密轮询 `in_waiting`
    /// - 收到一簇后等 10ms 补收残余（设备会在同一簇里发完整应答）
    /// - 之后若仍无数据，放慢到 10ms 轮询，直到 `READ_TIMEOUT_SECS`
    /// - 超时返回空 Vec（调用方转成 `read_timeout` 日志，不算致命错误）
    pub fn read_response(&mut self) -> Vec<u8> {
        let start = Instant::now();
        let mut out = Vec::with_capacity(64);
        loop {
            let avail = self.bytes_available();
            if avail > 0 {
                let mut buf = vec![0u8; avail];
                match self.port.read(&mut buf) {
                    Ok(n) if n > 0 => {
                        out.extend_from_slice(&buf[..n]);
                        // 同一簇的残余：稍等再收，避免把一帧拆成两次读。
                        std::thread::sleep(Duration::from_millis(10));
                        let more = self.bytes_available();
                        if more > 0 {
                            let mut b2 = vec![0u8; more];
                            if let Ok(m) = self.port.read(&mut b2) {
                                out.extend_from_slice(&b2[..m]);
                            }
                        }
                        return out;
                    }
                    _ => {}
                }
            }
            let elapsed = start.elapsed().as_secs_f64();
            if elapsed >= READ_TIMEOUT_SECS {
                log::throttled(
                    &format!("read_timeout:{}", self.com_port),
                    &format!("串口读超时：{}（{:.1}s 无响应）", self.com_port, READ_TIMEOUT_SECS),
                    5.0,
                );
                return out;
            }
            let step = if elapsed < READ_POLL_FAST_SECS { 1 } else { 10 };
            std::thread::sleep(Duration::from_millis(step));
        }
    }

    /// 从底层读一批已到达的字节（不等待）。返回实际读到的字节数。
    ///
    /// 这是 `read_with_first_deadline` 的零件，也供上层「先探测有没有数据」的场景使用。
    pub fn read_available(&mut self, buf: &mut [u8]) -> usize {
        if buf.is_empty() {
            return 0;
        }
        match self.port.read(buf) {
            Ok(n) => n,
            Err(_) => 0,
        }
    }

    /// 带「首字节死线」的读：`first_secs` 内必须收到第一个字节，否则返回空；
    /// 收到之后再等 `rest_ms` 毫秒补收同一簇的残余字节。
    ///
    /// 对齐 Python `SER_Read()`：首字节 0.5 秒死线 + 收到后 `sleep(0.01)` 补收。
    /// 与 `read_response` 的区别是**超时更短**——按键轮询每 50ms 一次，
    /// 用 5 秒超时会把轮询彻底拖死。
    pub fn read_with_first_deadline(&mut self, first_secs: f64, rest_ms: u64) -> Vec<u8> {
        let start = Instant::now();
        let mut out: Vec<u8> = Vec::with_capacity(64);
        loop {
            let avail = self.bytes_available();
            if avail > 0 {
                let mut buf = vec![0u8; avail.min(4096)];
                let n = self.read_available(&mut buf);
                if n > 0 {
                    out.extend_from_slice(&buf[..n]);
                    break;
                }
            }
            if start.elapsed().as_secs_f64() >= first_secs {
                return out;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if rest_ms > 0 {
            std::thread::sleep(Duration::from_millis(rest_ms));
            let more = self.bytes_available();
            if more > 0 {
                let mut b2 = vec![0u8; more.min(4096)];
                let m = self.read_available(&mut b2);
                out.extend_from_slice(&b2[..m]);
            }
        }
        out
    }

    /// 简单读写一次：写 `data`，然后读响应。`need_read=false` 时只写不读。
    pub fn transact(&mut self, data: &[u8], need_read: bool) -> Result<Vec<u8>, String> {
        self.write_all(data)?;
        if need_read {
            Ok(self.read_response())
        } else {
            Ok(Vec::new())
        }
    }

    /// 端口是否还活着（能被系统枚举到）。
    pub fn is_alive(&self) -> bool {
        serialport::available_ports()
            .map(|ports| ports.iter().any(|p| p.port_name == self.com_port))
            .unwrap_or(true)
    }
}

/// 枚举可用串口，返回 `(端口名, 描述, 序列号)`。
///
/// 序列号不一定有（取决于适配器是否上报 USB iSerial），没有时返回空串。
pub fn list_ports() -> Vec<(String, String, String)> {
    list_ports_full()
        .into_iter()
        .map(|p| (p.device, p.description, p.serial_number))
        .collect()
}

/// 串口完整信息，含 USB 的 VID / PID。
///
/// `list_ports()` 的三元组丢掉了 VID/PID，而**识别 MSU2 副屏唯一可靠的依据就是这个
/// VID**：设备是 WCH 芯片（VID `0x1A86`）。靠端口描述文本匹配是靠不住的——Windows
/// 中文系统上 CH343/CH340 的描述会变成「USB 串行设备 (COM15)」甚至带上厂商名
/// 「Microsoft USB 串行设备 (COM15)」，一个 `CH34x` / `USB-SERIAL` / `WCH` 关键词都不含。
/// 曾经按描述过滤，结果两块真屏被全部筛掉，日志一直报「没有找到可用的设备」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortEntry {
    pub device: String,
    pub description: String,
    pub serial_number: String,
    /// USB 厂商号；非 USB 串口（主板原生、蓝牙）为 `None`。
    pub vid: Option<u16>,
    /// USB 产品号；非 USB 串口为 `None`。
    pub pid: Option<u16>,
}

/// WCH 芯片的 USB 厂商号。MSU2 副屏用的是 CH343/CH340 系列。
pub const WCH_VID: u16 = 0x1A86;

/// 枚举串口并带回 VID/PID，供设备发现按 VID 精准过滤。
pub fn list_ports_full() -> Vec<PortEntry> {
    match serialport::available_ports() {
        Ok(ports) => ports
            .into_iter()
            .map(|p| match p.port_type {
                serialport::SerialPortType::UsbPort(info) => PortEntry {
                    description: format!(
                        "{} {} ({})",
                        info.manufacturer.unwrap_or_default(),
                        info.product.unwrap_or_default(),
                        p.port_name
                    )
                    .trim()
                    .to_string(),
                    serial_number: info.serial_number.unwrap_or_default(),
                    vid: Some(info.vid),
                    pid: Some(info.pid),
                    device: p.port_name.clone(),
                },
                serialport::SerialPortType::PciPort => PortEntry {
                    device: p.port_name.clone(),
                    description: "PCI 串口".to_string(),
                    serial_number: String::new(),
                    vid: None,
                    pid: None,
                },
                serialport::SerialPortType::BluetoothPort => PortEntry {
                    device: p.port_name.clone(),
                    description: "蓝牙串口".to_string(),
                    serial_number: String::new(),
                    vid: None,
                    pid: None,
                },
                serialport::SerialPortType::Unknown => PortEntry {
                    device: p.port_name.clone(),
                    description: String::new(),
                    serial_number: String::new(),
                    vid: None,
                    pid: None,
                },
            })
            .collect(),
        Err(e) => {
            log::warn(&format!("枚举串口失败：{}", e));
            Vec::new()
        }
    }
}

/// 按端口名排序（COM2 排在 COM10 前面，而不是字典序 COM10 在前）。
pub fn sort_ports_by_number(ports: &mut [(String, String, String)]) {
    ports.sort_by_key(|(name, _, _)| {
        let num: u32 = name
            .trim_start_matches("COM")
            .trim_start_matches("com")
            .parse()
            .unwrap_or(u32::MAX);
        num
    });
}

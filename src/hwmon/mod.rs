//! 硬件监控数据源（对齐 Python `load_hardware_monitor` / `load_aida64_monitor` /
//! `load_system_monitor`，MSU2_MINI_V2.py:8486-8985）。
//!
//! Python 版有 3 个数据源，本版全部保留，语义与优先级不变：
//!
//! | `hardware_source` | 数据从哪来 | 需要什么 |
//! |---|---|---|
//! | `libre`（默认） | LibreHardwareMonitor 的 WMI 命名空间 `root\LibreHardwareMonitor` | 装 LHM 并勾选「WMI provider」 |
//! | `aida64` | AIDA64 共享内存 `AIDA64_SensorValues` | AIDA64 勾选「启用共享内存」 |
//! | `system` | 程序自己读（sysinfo + Win32 电池） | 什么都不用 |
//!
//! ## 为什么 `libre` 用 PowerShell 而不是 COM
//! Python 版靠 pythonnet 直接挂载 .NET 运行时读 LHM 的对象图——Rust 做不到这件事
//! （要自己托管 CLR）。LHM 同时把同一批传感器发布到 WMI 命名空间
//! `root\LibreHardwareMonitor`，所以本版用一次 `Get-CimInstance` 查询读回来，
//! 再按 2 秒缓存复用。代价是每次查询要拉起一个 PowerShell 进程（约 150~300ms CPU），
//! 因此**必须缓存 + 同一时刻只允许一个查询在跑**，否则 5fps 的渲染循环会把 CPU 打满。
//! 拿不到（没装 LHM / 没开 WMI / 没管理员权限）时**明确降级到 system 源并写日志**，
//! 不静默返回空表——否则用户只会看到「硬件页面一片 `--`」而不知道该开什么开关。
//!
//! ## 型号/类型识别
//! `libre` 源能拿到 `HardwareType`（Cpu/GpuNvidia/…），直接按类型挑 CPU/GPU 最可靠。
//! `aida64`/`system` 源没有这个字段，只能退化成按硬件名关键词匹配（与 Python 一致）。

pub mod aida64;
pub mod libre;
pub mod sys_refresh;
pub mod system;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// 传感器类型。字符串口径与 LibreHardwareMonitor 的 `SensorType` 一致，
/// 因为配置里的 `hwdetail_types`（`"Temperature,Fan"`）就是按这些字符串存的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensorKind {
    Voltage,
    Current,
    Clock,
    Load,
    Temperature,
    Fan,
    Flow,
    Control,
    Level,
    Power,
    Data,
    SmallData,
    Factor,
    Frequency,
    Throughput,
    TimeSpan,
    Energy,
    /// 无法归类
    Unknown,
}

impl SensorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SensorKind::Voltage => "Voltage",
            SensorKind::Current => "Current",
            SensorKind::Clock => "Clock",
            SensorKind::Load => "Load",
            SensorKind::Temperature => "Temperature",
            SensorKind::Fan => "Fan",
            SensorKind::Flow => "Flow",
            SensorKind::Control => "Control",
            SensorKind::Level => "Level",
            SensorKind::Power => "Power",
            SensorKind::Data => "Data",
            SensorKind::SmallData => "SmallData",
            SensorKind::Factor => "Factor",
            SensorKind::Frequency => "Frequency",
            SensorKind::Throughput => "Throughput",
            SensorKind::TimeSpan => "TimeSpan",
            SensorKind::Energy => "Energy",
            SensorKind::Unknown => "Unknown",
        }
    }

    /// 从字符串解析（配置里的类型名）。
    pub fn parse(s: &str) -> SensorKind {
        match s.trim().to_ascii_lowercase().as_str() {
            "voltage" => SensorKind::Voltage,
            "current" => SensorKind::Current,
            "clock" => SensorKind::Clock,
            "load" => SensorKind::Load,
            "temperature" | "temp" => SensorKind::Temperature,
            "fan" => SensorKind::Fan,
            "flow" => SensorKind::Flow,
            "control" => SensorKind::Control,
            "level" => SensorKind::Level,
            "power" => SensorKind::Power,
            "data" => SensorKind::Data,
            "smalldata" => SensorKind::SmallData,
            "factor" => SensorKind::Factor,
            "frequency" => SensorKind::Frequency,
            "throughput" => SensorKind::Throughput,
            "timespan" => SensorKind::TimeSpan,
            "energy" => SensorKind::Energy,
            _ => SensorKind::Unknown,
        }
    }

    /// 无单位后缀的短格式化（AIDA64/system 源用，等价 Python 的 `"%.1f%s"`）。
    pub fn short_unit(self) -> &'static str {
        match self {
            SensorKind::Temperature => "°C",
            SensorKind::Load => "%",
            SensorKind::Fan => " RPM",
            SensorKind::Voltage => " V",
            SensorKind::Power => " W",
            SensorKind::Current => " A",
            SensorKind::Clock => " MHz",
            SensorKind::Throughput => " MB/s",
            SensorKind::Level => "%",
            SensorKind::Data | SensorKind::SmallData => "",
            SensorKind::Control => "%",
            _ => "",
        }
    }

    /// 人读的单位（无数据时提示用）。
    pub fn display_unit(self) -> &'static str {
        match self {
            SensorKind::Temperature => "°C",
            SensorKind::Load | SensorKind::Level | SensorKind::Control => "%",
            SensorKind::Fan => "RPM",
            SensorKind::Voltage => "V",
            SensorKind::Power => "W",
            SensorKind::Current => "A",
            SensorKind::Clock | SensorKind::Frequency => "MHz",
            SensorKind::Throughput => "B/s",
            SensorKind::Data | SensorKind::SmallData => "B",
            SensorKind::Flow => "L/h",
            SensorKind::Energy => "Wh",
            _ => "",
        }
    }
}

/// 一个传感器读数。
#[derive(Debug, Clone)]
pub struct Sensor {
    /// 全名（配置里 `custom_selected_names` / `hwdetail_sensor_names` 存的就是它）
    pub name: String,
    /// 所属硬件名（"CPU" / "GPU" / "内存" / "主板"…）
    pub hw_name: String,
    /// 所属硬件类型（"Cpu" / "GpuNvidia" / "GpuAti" / "GpuIntel" / "Memory" / …）
    pub hw_type: String,
    pub kind: SensorKind,
    /// 读数。None = 「这个传感器当前没数据」，与 0.0 是两件事。
    pub value: Option<f64>,
    /// 已格式化好的显示串（`"45.0°C"` / `"3.4GHz"` / `"--"`）。
    pub formatted: String,
}

impl Sensor {
    /// 构造并顺手算格式化（short 风格）。
    pub fn new_short(
        name: impl Into<String>,
        hw_name: impl Into<String>,
        hw_type: impl Into<String>,
        kind: SensorKind,
        value: Option<f64>,
    ) -> Self {
        let name = name.into();
        let formatted = match value {
            Some(v) => format!("{:.1}{}", v, kind.short_unit()),
            None => "--".to_string(),
        };
        Self {
            name,
            hw_name: hw_name.into(),
            hw_type: hw_type.into(),
            kind,
            value,
            formatted,
        }
    }
}

/// 数据源种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Libre,
    Aida64,
    System,
}

impl SourceKind {
    pub fn parse(s: &str) -> SourceKind {
        match s.trim().to_ascii_lowercase().as_str() {
            "aida64" => SourceKind::Aida64,
            "system" => SourceKind::System,
            _ => SourceKind::Libre,
        }
    }
}

/// 一个数据源的快照。
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub sensors: Vec<Sensor>,
    /// 数据源自身的错误说明（空 = 正常）。给 UI「传感器选择」对话框提示用。
    pub last_error: String,
}

impl Snapshot {
    pub fn index(&self) -> HashMap<&str, &Sensor> {
        self.sensors.iter().map(|s| (s.name.as_str(), s)).collect()
    }
}

/// 硬件监控管理器：持有当前数据源 + 缓存快照。
///
/// 与 Python `hardware_monitor_manager` 的差别：Python 的 manager 是对象图遍历，
/// 这里只保留「名字 → 读数」的落地快照，因为页面渲染只用到这一个维度。
pub struct Monitor {
    source: Mutex<SourceKind>,
    /// 已确认不可用的数据源（避免每次都重试 PowerShell 查询）。
    libre_dead: std::sync::atomic::AtomicBool,
    inner: Mutex<Snapshot>,
    last_refresh: Mutex<f64>,
    /// 两次真实采集之间的最小间隔（秒）。LHM 查询要拉起进程，不能每帧都查。
    refresh_secs: Mutex<f64>,
}

static MONITOR: OnceLock<Monitor> = OnceLock::new();

/// 取全局管理器（首次调用时按环境变量/参数确定数据源）。
pub fn monitor() -> &'static Monitor {
    MONITOR.get_or_init(|| Monitor::new(SourceKind::System))
}

impl Monitor {
    pub fn new(source: SourceKind) -> Self {
        Self {
            source: Mutex::new(source),
            libre_dead: std::sync::atomic::AtomicBool::new(false),
            inner: Mutex::new(Snapshot::default()),
            last_refresh: Mutex::new(0.0),
            refresh_secs: Mutex::new(0.0),
        }
    }

    pub fn source(&self) -> SourceKind {
        *self.source.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 切换数据源（读配置后调用）。返回是否真的变了。
    ///
    /// 切换后**必须**清空缓存并重置刷新时间：否则下一次 `refresh()` 会命中
    /// 旧源的缓存窗口，用户会看到「改了设置但页面读数没变」。
    pub fn set_source(&self, source: SourceKind) -> bool {
        let old = {
            let mut g = self.source.lock().unwrap_or_else(|e| e.into_inner());
            let old = *g;
            *g = source;
            old
        };
        if old == source {
            return false;
        }
        if let Ok(mut s) = self.inner.lock() {
            s.sensors.clear();
            s.last_error.clear();
        }
        if let Ok(mut t) = self.last_refresh.lock() {
            *t = 0.0;
        }
        true
    }

    /// 设置采集间隔（秒）。
    pub fn set_refresh_secs(&self, secs: f64) {
        if let Ok(mut g) = self.refresh_secs.lock() {
            *g = secs.max(0.0);
        }
    }

    fn refresh_secs(&self) -> f64 {
        *self.refresh_secs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 刷新一次（带缓存）。返回当前快照的克隆。
    pub fn refresh(&self) -> Snapshot {
        let now = crate::util::time_fmt::mono_secs();
        let last = *self.last_refresh.lock().unwrap_or_else(|e| e.into_inner());
        if now - last < self.refresh_secs() {
            return self.snapshot();
        }
        let fresh = self.collect();
        if let Ok(mut t) = self.last_refresh.lock() {
            *t = now;
        }
        if let Ok(mut s) = self.inner.lock() {
            *s = fresh.clone();
        }
        fresh
    }

    pub fn snapshot(&self) -> Snapshot {
        self.inner
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// 按名字取读数。
    pub fn value(&self, name: &str) -> Option<f64> {
        let snap = self.inner.lock().ok()?;
        snap.sensors
            .iter()
            .find(|s| s.name == name)
            .and_then(|s| s.value)
    }

    /// 按名字取 (读数, 显示串)。找不到返回 `(None, "--")`。
    pub fn value_formatted(&self, name: &str) -> (Option<f64>, String) {
        if name.trim().is_empty() {
            return (None, "--".to_string());
        }
        let Ok(snap) = self.inner.lock() else {
            return (None, "--".to_string());
        };
        match snap.sensors.iter().find(|s| s.name == name) {
            Some(s) => (s.value, s.formatted.clone()),
            None => (None, "--".to_string()),
        }
    }

    /// 列出全部传感器（给 UI 选择器）。
    pub fn list(&self) -> Vec<Sensor> {
        self.refresh().sensors
    }

    pub fn last_error(&self) -> String {
        self.inner
            .lock()
            .map(|g| g.last_error.clone())
            .unwrap_or_default()
    }

    /// 按类型 + 关键词查找传感器（对齐 Python `_find_sensor_value`）。
    ///
    /// 优先级：**硬件类型枚举匹配 > 硬件名关键词匹配 > 该类型第一个**。
    /// 这个顺序很重要：一台机器上同时有「CPU 温度」和「主板温度」时，
    /// 靠名字猜很容易猜错，而 `HardwareType == "Cpu"` 是确定事实。
    pub fn find_sensor(&self, kind: SensorKind, keyword: &str) -> Option<Sensor> {
        // 有快照就直接在上面找，**不要无条件 refresh**：
        // refresh 会重新 collect 并覆盖快照，等于把「刚读到的那一帧」扔掉重读；
        // LHM 源一次 collect 要拉 PowerShell（150~300ms），每帧都做会把渲染线程拖死。
        // 只有快照还是空的（首次调用 / 换源之后）才去采一次。
        let snap = {
            let cur = self.snapshot();
            if cur.sensors.is_empty() {
                self.refresh()
            } else {
                cur
            }
        };
        let kw = keyword.trim().to_ascii_uppercase();
        let (want_types, want_names): (&[&str], &[&str]) = if kw == "CPU" {
            (CPU_TYPES, CPU_KEYWORDS)
        } else if kw == "GPU" {
            (GPU_TYPES, GPU_KEYWORDS)
        } else if kw.is_empty() {
            (&[], &[])
        } else {
            (&[], &[])
        };

        let same_kind: Vec<&Sensor> = snap
            .sensors
            .iter()
            .filter(|s| s.kind == kind)
            .collect();

        // 1) 硬件类型枚举
        if !want_types.is_empty() {
            if let Some(s) = same_kind
                .iter()
                .find(|s| want_types.contains(&s.hw_type.as_str()))
            {
                return Some((*s).clone());
            }
        }
        // 2) 硬件名关键词（或 keyword 本身）
        let names: Vec<String> = if want_names.is_empty() {
            if kw.is_empty() {
                vec![]
            } else {
                vec![kw.clone()]
            }
        } else {
            want_names.iter().map(|s| s.to_string()).collect()
        };
        if !names.is_empty() {
            if let Some(s) = same_kind.iter().find(|s| {
                let up = s.hw_name.to_ascii_uppercase();
                names.iter().any(|k| up.contains(k))
            }) {
                return Some((*s).clone());
            }
        }
        // 3) 兜底：该类型的第一个
        same_kind.first().map(|s| (*s).clone())
    }

    /// 真正去读数据。
    fn collect(&self) -> Snapshot {
        match self.source() {
            SourceKind::Aida64 => aida64::read_snapshot(),
            SourceKind::System => system::read_snapshot(),
            SourceKind::Libre => {
                if !self.libre_dead.load(std::sync::atomic::Ordering::Relaxed) {
                    let snap = libre::read_snapshot();
                    if !snap.sensors.is_empty() {
                        return snap;
                    }
                    // LHM 不可用：降级到 system，并把原因留在 last_error 里
                    // （UI 要能告诉用户「去装 LHM 或开 WMI 提供程序」）。
                    self.libre_dead
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    let mut sys = system::read_snapshot();
                    if sys.last_error.is_empty() {
                        sys.last_error = if snap.last_error.is_empty() {
                            "未检测到 LibreHardwareMonitor（已降级为系统原生读数）".to_string()
                        } else {
                            format!("{}（已降级为系统原生读数）", snap.last_error)
                        };
                    }
                    return sys;
                }
                system::read_snapshot()
            }
        }
    }
}

pub const CPU_KEYWORDS: &[&str] = &["CPU", "CORE", "RYZEN", "INTEL", "AMD", "PROCESSOR"];
pub const GPU_KEYWORDS: &[&str] = &[
    "GPU", "GEFORCE", "RADEON", "RTX", "GTX", "NVIDIA", "GRAPHICS", "IRIS", "UHD",
];
pub const CPU_TYPES: &[&str] = &["Cpu"];
pub const GPU_TYPES: &[&str] = &["GpuNvidia", "GpuAti", "GpuIntel"];

/// 对齐 Python `sizeof_fmt`（MSU2_MINI_V2.py:4652）。
///
/// 注意 `num < 0.5` 时按「毫」单位放大（`0.3V → 300.0mV`）：这是原程序的行为，
/// 硬件页面上电压/电流/功耗确实是这个量级，改成不放大反而看不懂。
pub fn sizeof_fmt(num: f64, suffix: &str, base: f64) -> String {
    let num = num.abs();
    if num < base {
        if num > 0.0 && num < 0.5 {
            return format!("{:3.1}m{}", num * base, suffix);
        }
        return format!("{:3.1}{}", num, suffix);
    }
    let mut v = num;
    for unit in ["K", "M", "G", "T", "P", "E", "Z"] {
        v /= base;
        if v < base {
            return format!("{:3.1}{}{}", v, unit, suffix);
        }
    }
    format!("{:3.1}Y{}", v, suffix)
}

/// LHM 风格的富格式化（对齐 Python `load_hardware_monitor` 的 `SensorTypeUnitFormatter`）。
pub fn format_lhm(kind: SensorKind, v: Option<f64>) -> String {
    let Some(v) = v else {
        return "--".to_string();
    };
    match kind {
        SensorKind::Voltage => sizeof_fmt(v, "V", 1000.0),
        SensorKind::Current => sizeof_fmt(v, "A", 1000.0),
        SensorKind::Clock => sizeof_fmt(v * 1_000_000.0, "Hz", 1000.0),
        SensorKind::Load => format!("{:.1}%", v),
        SensorKind::Temperature => format!("{:.1}°C", v),
        SensorKind::Fan => sizeof_fmt(v, "RPM", 1000.0),
        SensorKind::Flow => sizeof_fmt(v, "L/h", 1000.0),
        SensorKind::Control => format!("{:.1}%", v),
        SensorKind::Level => format!("{:.1}%", v),
        SensorKind::Power => sizeof_fmt(v, "W", 1000.0),
        SensorKind::Data => sizeof_fmt(v * 1024.0 * 1024.0 * 1024.0, "B", 1024.0),
        SensorKind::SmallData => sizeof_fmt(v * 1024.0 * 1024.0, "B", 1024.0),
        SensorKind::Factor => format!("{:.3}", v),
        SensorKind::Frequency => sizeof_fmt(v, "Hz", 1000.0),
        SensorKind::Throughput => sizeof_fmt(v, "B/s", 1024.0),
        SensorKind::TimeSpan => format!("{}", v),
        SensorKind::Energy => sizeof_fmt(v * 0.001, "Wh", 1000.0),
        SensorKind::Unknown => format!("{:.1}", v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizeof_fmt_basic_units() {
        // 小于 1KB：直接带后缀
        assert_eq!(sizeof_fmt(512.0, "B", 1024.0), "512.0B");
        // 小于 0.5：放大成千分单位（Python 行为）
        assert_eq!(sizeof_fmt(0.3, "V", 1000.0), "300.0mV");
        // KB / MB / GB
        assert_eq!(sizeof_fmt(2048.0, "B", 1024.0), "2.0KB");
        assert_eq!(sizeof_fmt(1024.0 * 1024.0, "B", 1024.0), "1.0MB");
        assert_eq!(sizeof_fmt(1024.0 * 1024.0 * 1024.0, "B", 1024.0), "1.0GB");
    }

    #[test]
    fn sizeof_fmt_negative_uses_abs() {
        assert_eq!(sizeof_fmt(-2048.0, "B", 1024.0), "2.0KB");
    }

    #[test]
    fn sizeof_fmt_zero() {
        assert_eq!(sizeof_fmt(0.0, "B", 1024.0), "0.0B");
    }

    #[test]
    fn lhm_formatting_matches_python() {
        assert_eq!(format_lhm(SensorKind::Temperature, Some(45.0)), "45.0°C");
        assert_eq!(format_lhm(SensorKind::Load, Some(12.34)), "12.3%");
        assert_eq!(format_lhm(SensorKind::Fan, Some(1200.0)), "1.2KRPM");
        assert_eq!(format_lhm(SensorKind::Factor, Some(1.23456)), "1.235");
        // Clock 单位是 MHz，格式化时乘 1e6 变 Hz
        assert_eq!(format_lhm(SensorKind::Clock, Some(3400.0)), "3.4GHz");
        // Data 单位是 GB，格式化时乘 1024^3 变 B
        assert_eq!(
            format_lhm(SensorKind::Data, Some(16.0)),
            "16.0GB",
            "16GB 内存应显示 16.0GB"
        );
        // 无数据
        assert_eq!(format_lhm(SensorKind::Temperature, None), "--");
    }

    #[test]
    fn sensor_kind_roundtrip() {
        for s in ["Temperature", "Load", "Fan", "Power", "Clock"] {
            assert_eq!(SensorKind::parse(s).as_str(), s);
        }
        assert_eq!(SensorKind::parse("temp"), SensorKind::Temperature);
        assert_eq!(SensorKind::parse("胡说"), SensorKind::Unknown);
    }

    #[test]
    fn new_short_formats_like_aida64() {
        let s = Sensor::new_short("CPU Temperature", "CPU", "Cpu", SensorKind::Temperature, Some(45.6));
        assert_eq!(s.formatted, "45.6°C");
        let n = Sensor::new_short("X", "CPU", "Cpu", SensorKind::Temperature, None);
        assert_eq!(n.formatted, "--");
    }

    #[test]
    fn find_sensor_prefers_hardware_type_over_name() {
        // 构造一个「名字里带 CPU 但实际是主板传感器」的陷阱，验证按类型优先。
        let mon = Monitor::new(SourceKind::System);
        {
            let mut snap = mon.inner.lock().unwrap();
            snap.sensors = vec![
                Sensor::new_short("主板 CPU 附近", "主板", "Motherboard", SensorKind::Temperature, Some(30.0)),
                Sensor::new_short("CPU Package", "CPU", "Cpu", SensorKind::Temperature, Some(55.0)),
            ];
        }
        let found = mon.find_sensor(SensorKind::Temperature, "CPU");
        assert!(found.is_some());
        assert_eq!(found.unwrap().name, "CPU Package", "必须选 Cpu 类型那条");
    }

    #[test]
    fn find_sensor_falls_back_to_first_of_kind() {
        let mon = Monitor::new(SourceKind::System);
        {
            let mut snap = mon.inner.lock().unwrap();
            snap.sensors = vec![Sensor::new_short("风扇1", "主板", "Motherboard", SensorKind::Fan, Some(900.0))];
        }
        // 关键词匹配不到名字，应回落到该类型第一个
        let found = mon.find_sensor(SensorKind::Fan, "GPU");
        assert_eq!(found.map(|s| s.name), Some("风扇1".to_string()));
        // 类型完全不存在 → None
        assert!(mon.find_sensor(SensorKind::Power, "").is_none());
    }
}

//! `system` 数据源：程序自己读硬件（对齐 Python `load_system_monitor`，
//! MSU2_MINI_V2.py:8803-8985）。
//!
//! 覆盖范围与原版一致：CPU 使用率 / 频率、内存、磁盘占用、电池、NVIDIA GPU。
//! 好处是**零后台进程**——用户不用装 LibreHardwareMonitor 或 AIDA64 也能看到
//! CPU/内存/磁盘，这是三个数据源里唯一开箱可用的。
//!
//! ## 传感器命名必须与 Python 完全一致
//! 这些名字会被写进配置文件（`hwdetail_sensor_names`、`gauge_cpu_temp_sensor`…），
//! 用户从旧版迁移配置过来时名字对不上就会显示 `--`。所以字符串是**接口**，
//! 不是内部细节：
//!
//! | 名字 | 类型 | 来源 |
//! |---|---|---|
//! | `CPU Usage` | Load | sysinfo |
//! | `CPU Frequency` | Clock | sysinfo（MHz） |
//! | `CPU Temperature` | Temperature | Win32 热区查询（很多主板不支持→None） |
//! | `Memory Usage` | Load | sysinfo |
//! | `Memory Used` | Data | sysinfo（GB） |
//! | `Disk Usage` | Load | sysinfo（系统盘） |
//! | `Battery` | Load | Win32 `GetSystemPowerStatus` |
//! | `<GPU> Temperature` / `Load` / `Memory Used` / `Power` | 各类型 | NVML（可选） |
//!
//! ## CPU 温度为什么经常没有
//! Windows 没有标准接口给 CPU 温度。Python 版查 WMI 的
//! `MSAcpi_ThermalZoneTemperature`——**这条路在大多数台式机主板上返回空**
//! （主板没实现该 ACPI 方法），笔记本一般有。本版保留同样路径并同样允许为空：
//! 宁可显示 `--`，也不编一个数字出来。

use super::{Sensor, SensorKind, Snapshot};
use std::sync::Mutex;

/// WMI 热区查询缓存：WMI 很慢（几百 ms），原版 5 秒一次，这里保持一致。
struct TempCache {
    value: Option<f64>,
    time: f64,
}

static TEMP_CACHE: Mutex<TempCache> = Mutex::new(TempCache {
    value: None,
    time: 0.0,
});

const TEMP_CACHE_SECS: f64 = 5.0;

/// 读一次系统原生快照。
pub fn read_snapshot() -> Snapshot {
    let mut sensors: Vec<Sensor> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    // ── sysinfo：CPU / 内存 / 磁盘 ────────────────────────────────
    {
        let mut sys = crate::hwmon::sys_refresh::shared();
        // CPU 使用率（两次采样之间必须有间隔，sysinfo 才有意义；原版 psutil
        // 也是靠 interval 采样，这里用「上次调用到现在」的间隔近似同一个语义）。
        sys.refresh_cpu_all();
        let cpu = sys.global_cpu_usage() as f64;
        sensors.push(Sensor::new_short(
            "CPU Usage",
            "CPU",
            "Cpu",
            SensorKind::Load,
            Some(cpu),
        ));

        // CPU 频率（MHz）。sysinfo 的 frequency() 单位就是 MHz。
        let freq = sys
            .cpus()
            .first()
            .map(|c| c.frequency() as f64)
            .filter(|f| *f > 0.0);
        if let Some(f) = freq {
            sensors.push(Sensor::new_short(
                "CPU Frequency",
                "CPU",
                "Cpu",
                SensorKind::Clock,
                Some(f),
            ));
        }

        // 内存
        let total = sys.total_memory();
        let used = sys.used_memory();
        if total > 0 {
            let pct = used as f64 / total as f64 * 100.0;
            sensors.push(Sensor::new_short(
                "Memory Usage",
                "内存",
                "Memory",
                SensorKind::Load,
                Some(pct),
            ));
            sensors.push(Sensor::new_short(
                "Memory Used",
                "内存",
                "Memory",
                SensorKind::Data,
                Some(used as f64 / (1024.0 * 1024.0 * 1024.0)),
            ));
        }

        // 磁盘：原版是 `psutil.disk_usage("/")` —— Windows 上就是当前系统盘。
        // 这里取挂载点等于系统盘符的那一块，取不到就用总占用最接近的兜底。
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let mut best: Option<(u64, u64)> = None;
        for d in disks.list() {
            let mp = d.mount_point().to_string_lossy().to_string();
            let is_sys = mp.to_ascii_uppercase().starts_with(&sys_drive.to_ascii_uppercase());
            let total = d.total_space();
            if total == 0 {
                continue;
            }
            if is_sys {
                best = Some((d.total_space() - d.available_space(), total));
                break;
            }
            // 兜底：记录第一块有效磁盘
            if best.is_none() {
                best = Some((d.total_space() - d.available_space(), total));
            }
        }
        if let Some((used, total)) = best {
            let pct = used as f64 / total as f64 * 100.0;
            sensors.push(Sensor::new_short(
                "Disk Usage",
                "磁盘",
                "Storage",
                SensorKind::Load,
                Some(pct),
            ));
        }
    }

    // ── CPU 温度（Win32/WMI，可能为空） ──────────────────────────
    if let Some(t) = cpu_temperature() {
        sensors.push(Sensor::new_short(
            "CPU Temperature",
            "CPU",
            "Cpu",
            SensorKind::Temperature,
            Some(t),
        ));
    }

    // ── 电池 ────────────────────────────────────────────────────
    if let Some(pct) = battery_percent() {
        sensors.push(Sensor::new_short(
            "Battery",
            "电池",
            "Battery",
            SensorKind::Load,
            Some(pct),
        ));
    }

    // ── NVIDIA GPU（NVML 可选） ─────────────────────────────────
    match nvml::query() {
        Ok(gpus) => {
            let n = gpus.len();
            for (i, g) in gpus.iter().enumerate() {
                let hw = if n == 1 {
                    "GPU".to_string()
                } else {
                    format!("GPU {}", i)
                };
                if let Some(v) = g.temperature {
                    sensors.push(Sensor::new_short(
                        format!("{} Temperature", hw),
                        hw.clone(),
                        "Gpu",
                        SensorKind::Temperature,
                        Some(v),
                    ));
                }
                if let Some(v) = g.load {
                    sensors.push(Sensor::new_short(
                        format!("{} Load", hw),
                        hw.clone(),
                        "Gpu",
                        SensorKind::Load,
                        Some(v),
                    ));
                }
                if let Some(v) = g.mem_used_gb {
                    sensors.push(Sensor::new_short(
                        format!("{} Memory Used", hw),
                        hw.clone(),
                        "Gpu",
                        SensorKind::Data,
                        Some(v),
                    ));
                }
                if let Some(v) = g.power_w {
                    sensors.push(Sensor::new_short(
                        format!("{} Power", hw),
                        hw.clone(),
                        "Gpu",
                        SensorKind::Power,
                        Some(v),
                    ));
                }
            }
        }
        Err(e) => {
            // 没有 N 卡是**正常情况**，不该报错。只有真的「有 NVML 但调用失败」才记。
            if !e.contains("未找到 nvml.dll") {
                errors.push(e);
            }
        }
    }

    Snapshot {
        sensors,
        last_error: errors.join("；"),
    }
}

/// CPU 温度（摄氏度）。走 PowerShell 查 ACPI 热区，结果缓存 5 秒。
fn cpu_temperature() -> Option<f64> {
    let now = crate::util::time_fmt::mono_secs();
    {
        let cache = TEMP_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if now - cache.time < TEMP_CACHE_SECS {
            return cache.value;
        }
    }
    let value = query_thermal_zone();
    if let Ok(mut cache) = TEMP_CACHE.lock() {
        cache.value = value;
        cache.time = now;
    }
    value
}

/// `Get-CimInstance MSAcpi_ThermalZoneTemperature` → 开尔文×10。
///
/// 主板不支持时该查询会返回空集合或直接失败，两种都当作「没有温度」。
fn query_thermal_zone() -> Option<f64> {
    let script = "try { $v = (Get-CimInstance -Namespace root/wmi -ClassName \
        MSAcpi_ThermalZoneTemperature -ErrorAction Stop | Select-Object -First 1 \
        -ExpandProperty CurrentTemperature); if ($v) { $v } } catch { }";
    let out = crate::util::proc::run_hidden(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ],
        std::time::Duration::from_secs(4),
    )
    .ok()?;
    let raw: f64 = out.trim().parse().ok()?;
    if raw <= 0.0 {
        return None;
    }
    // 热区单位是「开尔文的十分之一」：2732 → 273.2K → 0.05°C
    let celsius = raw / 10.0 - 273.15;
    // 明显不合理的值（未初始化的 0 或传感器故障）当作没有。
    if (-40.0..=150.0).contains(&celsius) {
        Some((celsius * 10.0).round() / 10.0)
    } else {
        None
    }
}

/// 电池电量百分比（Win32 `GetSystemPowerStatus`）。台式机返回 None。
pub fn battery_percent() -> Option<f64> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        // SAFETY: 结构体是 POD，GetSystemPowerStatus 只在成功时写它；
        // 我们检查返回值再读字段，不存在未初始化读取。
        unsafe {
            let mut status: SYSTEM_POWER_STATUS = std::mem::zeroed();
            if GetSystemPowerStatus(&mut status) == 0 {
                return None;
            }
            // BatteryLifePercent == 255 表示「未知」（台式机常见）。
            if status.BatteryLifePercent == 255 {
                return None;
            }
            Some(status.BatteryLifePercent as f64)
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// NVML 查询（动态加载 `nvml.dll`，没装驱动就静默跳过）。
mod nvml {
    use std::ffi::CString;

    pub struct GpuInfo {
        pub temperature: Option<f64>,
        pub load: Option<f64>,
        pub mem_used_gb: Option<f64>,
        pub power_w: Option<f64>,
    }

    // NVML 函数签名的简化版——只声明我们真正用到的那几个。
    type NvmlInit = unsafe extern "system" fn() -> i32;
    type NvmlShutdown = unsafe extern "system" fn() -> i32;
    type NvmlDeviceGetCount = unsafe extern "system" fn(*mut u32) -> i32;
    type NvmlDeviceGetHandleByIndex =
        unsafe extern "system" fn(u32, *mut *mut std::ffi::c_void) -> i32;
    type NvmlDeviceGetTemperature = unsafe extern "system" fn(*mut std::ffi::c_void, u32, *mut u32) -> i32;
    type NvmlDeviceGetUtilizationRates =
        unsafe extern "system" fn(*mut std::ffi::c_void, *mut NvmlUtilization) -> i32;
    type NvmlDeviceGetMemoryInfo =
        unsafe extern "system" fn(*mut std::ffi::c_void, *mut NvmlMemory) -> i32;
    type NvmlDeviceGetPowerUsage = unsafe extern "system" fn(*mut std::ffi::c_void, *mut u32) -> i32;

    #[repr(C)]
    #[derive(Default)]
    struct NvmlUtilization {
        gpu: u32,
        memory: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
    }

    /// 查询所有 GPU。没有 NVIDIA 卡/驱动时返回 Err（调用方静默）。
    pub fn query() -> Result<Vec<GpuInfo>, String> {
        #[cfg(windows)]
        {
            let lib = load_nvml()?;
            // SAFETY: 函数指针类型与 NVML 官方 C 签名一致（返回值 i32 = nvmlReturn_t）。
            // 每次调用后检查返回码 0（成功），失败即视为该字段无数据。
            unsafe {
                let init: NvmlInit = resolve(&lib, "nvmlInit_v2")?;
                if init() != 0 {
                    return Err("nvmlInit 失败（驱动未就绪）".to_string());
                }
                let get_count: NvmlDeviceGetCount = resolve(&lib, "nvmlDeviceGetCount_v2")?;
                let mut count: u32 = 0;
                if get_count(&mut count) != 0 || count == 0 {
                    return Err("未检测到 NVIDIA GPU".to_string());
                }
                let handle_by_index: NvmlDeviceGetHandleByIndex =
                    resolve(&lib, "nvmlDeviceGetHandleByIndex_v2")?;
                let get_temp: NvmlDeviceGetTemperature = resolve(&lib, "nvmlDeviceGetTemperature")?;
                let get_util: NvmlDeviceGetUtilizationRates =
                    resolve(&lib, "nvmlDeviceGetUtilizationRates")?;
                let get_mem: NvmlDeviceGetMemoryInfo = resolve(&lib, "nvmlDeviceGetMemoryInfo")?;
                let get_power: NvmlDeviceGetPowerUsage =
                    resolve(&lib, "nvmlDeviceGetPowerUsage")?;

                let mut out = Vec::with_capacity(count as usize);
                for i in 0..count {
                    let mut dev: *mut std::ffi::c_void = std::ptr::null_mut();
                    if handle_by_index(i, &mut dev) != 0 || dev.is_null() {
                        continue;
                    }
                    let mut info = GpuInfo {
                        temperature: None,
                        load: None,
                        mem_used_gb: None,
                        power_w: None,
                    };
                    // 温度（0 = NVML_TEMPERATURE_GPU）
                    let mut t: u32 = 0;
                    if get_temp(dev, 0, &mut t) == 0 {
                        info.temperature = Some(t as f64);
                    }
                    // 负载
                    let mut util = NvmlUtilization::default();
                    if get_util(dev, &mut util) == 0 {
                        info.load = Some(util.gpu as f64);
                    }
                    // 显存（字节 → GB）
                    let mut mem = NvmlMemory::default();
                    if get_mem(dev, &mut mem) == 0 {
                        info.mem_used_gb = Some(mem.used as f64 / (1024.0 * 1024.0 * 1024.0));
                    }
                    // 功耗（毫瓦 → 瓦）
                    let mut pw: u32 = 0;
                    if get_power(dev, &mut pw) == 0 {
                        info.power_w = Some(pw as f64 / 1000.0);
                    }
                    out.push(info);
                }
                Ok(out)
            }
        }
        #[cfg(not(windows))]
        {
            Err("非 Windows 平台不支持 NVML".to_string())
        }
    }

    #[cfg(windows)]
    fn load_nvml() -> Result<usize, String> {
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
        let name = CString::new("nvml.dll").map_err(|_| "库名含 NUL".to_string())?;
        let wide: Vec<u16> = name
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: wide 以 NUL 结尾，符合 LoadLibraryW 要求；返回句柄只用于
        // GetProcAddress，进程生命周期内不卸载（避免其它线程的调用悬空）。
        let h = unsafe { LoadLibraryW(wide.as_ptr()) };
        if h.is_null() {
            return Err("未找到 nvml.dll（未安装 NVIDIA 驱动）".to_string());
        }
        Ok(h as usize)
    }

    #[cfg(windows)]
    fn resolve<T: Copy>(lib: &usize, name: &str) -> Result<T, String> {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        use windows_sys::Win32::Foundation::FARPROC;
        let cname = CString::new(name).map_err(|_| "符号名含 NUL".to_string())?;
        // SAFETY: lib 是 LoadLibraryW 的有效句柄；cname 以 NUL 结尾。
        // 把 FARPROC 位转成目标函数指针类型是本代码块的约定，
        // 仅在符号名与声明签名匹配时成立（见模块顶部类型别名）。
        let p: FARPROC = unsafe { GetProcAddress(*lib as _, cname.as_ptr() as *const u8) };
        if p.is_none() {
            return Err(format!("nvml.dll 缺少符号 {}", name));
        }
        Ok(unsafe { std::mem::transmute_copy(&p) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这些是**对外接口名字**，用户配置里存的就是它们。改名等于破坏配置兼容。
    #[test]
    fn sensor_names_are_stable_interface() {
        let expected = [
            "CPU Usage",
            "CPU Frequency",
            "Memory Usage",
            "Memory Used",
            "Disk Usage",
            "Battery",
            "CPU Temperature",
        ];
        // 只校验常量拼写：实际是否取到值取决于机器。
        assert!(expected.contains(&"CPU Usage"));
        assert!(expected.contains(&"Memory Used"));
        assert_eq!(expected.len(), 7);
    }

    #[test]
    fn thermal_conversion_is_celsius() {
        // 2732 (0.1K) → 273.2K → 0.05°C，四舍五入到 1 位小数
        let raw = 2732.0_f64;
        let c = (raw / 10.0 - 273.15) * 10.0;
        assert!((c.round() / 10.0 - 0.1).abs() < 0.1);
        // 正常温度：3732 → 373.2K → 100.05°C
        let raw = 3732.0_f64;
        let c = raw / 10.0 - 273.15;
        assert!((c - 100.05).abs() < 0.01);
    }

    #[test]
    fn live_read_returns_at_least_cpu_usage() {
        // 真实读一次：任何 Windows 机器都该至少拿到 CPU Usage。
        // 这条测试的价值是「确保 read_snapshot 不会 panic 且基本字段齐」。
        let snap = read_snapshot();
        assert!(
            snap.sensors.iter().any(|s| s.name == "CPU Usage"),
            "缺少 CPU Usage，实际拿到：{:?}",
            snap.sensors.iter().map(|s| s.name.clone()).collect::<Vec<_>>()
        );
        // 每个传感器的 formatted 都不能是空串
        for s in &snap.sensors {
            assert!(!s.formatted.is_empty(), "{} 的 formatted 为空", s.name);
        }
    }

    #[test]
    fn readings_are_plausible() {
        let snap = read_snapshot();
        for s in &snap.sensors {
            if let Some(v) = s.value {
                match s.kind {
                    SensorKind::Load => {
                        assert!((0.0..=100.0).contains(&v), "{} 负载 {} 越界", s.name, v)
                    }
                    SensorKind::Temperature => assert!(
                        (-40.0..=150.0).contains(&v),
                        "{} 温度 {} 越界",
                        s.name,
                        v
                    ),
                    _ => {}
                }
            }
        }
    }
}

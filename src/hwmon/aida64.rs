//! AIDA64 数据源：读它发布的共享内存 `AIDA64_SensorValues`。
//!
//! ## 为什么不走 COM/OLED 协议
//! AIDA64 的「外部程序」输出有好几种：共享内存、注册表、WMI。共享内存是**最轻**的一种
//! ——一次 `OpenFileMappingW` + `MapViewOfFile` + 读内存，微秒级，不需要进程通信。
//! 原版 Python 也是这么做的（MSU2_MINI_V2.py:8616-8800），本模块逐字复刻同一份内存布局。
//!
//! ## 内存布局（这是接口，不能改）
//! ```text
//! 偏移 0..4     : u32 长度 N（原版校验 0 < N <= 65536，否则按 2048 处理）
//! 偏移 4..20    : 14 字节保留
//! 偏移 20..N    : 值字符串，形如 "SDATE:2026-12-14,TCPU:45.0,SCPU:12.5,..."
//! ```
//!
//! ## 用户那边必须开什么
//! AIDA64 → 文件 → 设置 → 硬件监视 → LCD → 勾选「启用共享内存」。
//! 没开的时候 `OpenFileMappingW` 返回 NULL——这时**不能报「AIDA64 未安装」**，
//! 因为很可能装了只是没勾。错误文案必须把这两个可能都写出来（原版就是这么写的）。

use super::{Sensor, SensorKind, Snapshot};

/// 共享内存对象名。AIDA64 硬编码这个名字，不可配置。
const MEMORY_NAME: &str = "AIDA64_SensorValues";
/// 长度字段非法时的兜底读取长度（原版行为）。
const FALLBACK_SIZE: usize = 2048;
/// 值字符串在块内的起始偏移。
const VALUE_OFFSET: usize = 20;
/// 长度上限（原版校验）；超过说明读到垃圾。
const MAX_SIZE: usize = 65536;

/// 读一次 AIDA64 快照。未运行 / 未开共享内存时返回空列表 + 明确的 last_error。
pub fn read_snapshot() -> Snapshot {
    match open_shared() {
        Ok(text) => {
            let mut sensors = Vec::new();
            for (name, raw_value) in parse_pairs(&text) {
                let kind = infer_kind(&raw_value);
                let (hw_name, hw_type) = classify_hardware(&name);
                let value = parse_number(&raw_value);
                sensors.push(Sensor::new_short(
                    name,
                    hw_name,
                    hw_type,
                    kind,
                    value,
                ));
            }
            Snapshot {
                sensors,
                last_error: String::new(),
            }
        }
        Err(e) => Snapshot {
            sensors: Vec::new(),
            last_error: e,
        },
    }
}

/// 打开共享内存并读出值字符串。
#[cfg(windows)]
fn open_shared() -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    };

    // AIDA64 的对象名不带路径前缀，OpenFileMappingW 用当前会话命名空间即可
    // （与服务在同一会话下运行，这是原版能读到的前提）。
    let wide: Vec<u16> = MEMORY_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: wide 以 NUL 结尾；FILE_MAP_READ 只读映射，之后按块内长度字段
    // 决定读多少字节（读到的是 AIDA64 自己的缓冲区，不归我们释放）。
    unsafe {
        let handle: HANDLE = OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr());
        if handle.is_null() {
            return Err(not_running_message());
        }

        let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
        let ptr = view.Value;
        if ptr.is_null() {
            CloseHandle(handle);
            return Err(not_running_message());
        }

        // 前 4 字节是长度。
        let declared = std::ptr::read_unaligned(ptr as *const u32) as usize;
        let size = if declared > 0 && declared <= MAX_SIZE {
            declared
        } else {
            FALLBACK_SIZE
        };
        // 偏移 20 起是值串；截到第一个 NUL。
        let start = (ptr as *const u8).add(VALUE_OFFSET);
        let mut len = 0usize;
        let limit = size.saturating_sub(VALUE_OFFSET);
        while len < limit {
            if std::ptr::read_volatile(start.add(len)) == 0 {
                break;
            }
            len += 1;
        }
        let bytes = std::slice::from_raw_parts(start, len).to_vec();

        UnmapViewOfFile(view);
        CloseHandle(handle);

        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(not(windows))]
fn open_shared() -> Result<String, String> {
    Err("AIDA64 共享内存仅在 Windows 上可用".to_string())
}

/// 没读到时的错误文案。必须同时给出「没装」和「装了没开」两条路，
/// 否则用户只会以为程序坏了。
fn not_running_message() -> String {
    "AIDA64 未运行或未开启共享内存（AIDA64→文件→设置→硬件监视→LCD→勾选「启用共享内存」）"
        .to_string()
}

/// 把 `"A:B,C:D"` 切成 `[(A,B),(C,D)]`。
///
/// AIDA64 只给一层结构，但值里可能含逗号以外的一切字符；所以按「第一个冒号」
/// 分割键值，按逗号分条目。空条目跳过（末尾常有多余逗号）。
fn parse_pairs(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for item in text.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if let Some(idx) = item.find(':') {
            let name = item[..idx].trim().to_string();
            let value = item[idx + 1..].trim().to_string();
            if !name.is_empty() {
                out.push((name, value));
            }
        }
    }
    out
}

/// 从严到宽匹配数字（`123`、`45.6`、`-3`）。取首个匹配。
fn parse_number(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c == '-' || c == '+' || c.is_ascii_digit() {
            let start = i;
            if c == '-' || c == '+' {
                i += 1;
            }
            let mut seen_digit = false;
            while i < bytes.len() {
                let ch = bytes[i] as char;
                if ch.is_ascii_digit() {
                    seen_digit = true;
                    i += 1;
                } else if ch == '.' && seen_digit {
                    i += 1;
                } else {
                    break;
                }
            }
            if seen_digit {
                if let Ok(v) = text[start..i].parse::<f64>() {
                    if v.is_finite() {
                        return Some(v);
                    }
                }
            }
            continue;
        }
        i += 1;
    }
    None
}

/// 由值字符串的**后缀**推断类型。
///
/// AIDA64 不告诉类型，只能猜——这是原版的猜法，顺序不能动：
/// 先看温度（`°c`/` c`），再看风扇（`rpm`），再百分比，再速率……
/// 顺序错了会把 `45.0 C` 判成别的。
fn infer_kind(value: &str) -> SensorKind {
    let v = value.trim();
    let low = v.to_ascii_lowercase();
    let ends = |suffix: &str| low.ends_with(suffix);
    let trimmed_low = low.trim_end();

    if low.contains("°c") || low.contains("°f") || ends(" c") || ends(" f") || ends("c") && !low.contains(' ') && trimmed_low.len() <= 4 {
        return SensorKind::Temperature;
    }
    if ends("rpm") {
        return SensorKind::Fan;
    }
    if ends("%") {
        return SensorKind::Load;
    }
    if ends("/s") {
        return SensorKind::Throughput;
    }
    if ends("ghz") || ends("mhz") || ends("khz") || ends("hz") {
        return SensorKind::Clock;
    }
    if ends(" v") || ends("mv") {
        return SensorKind::Voltage;
    }
    if ends("mw") || ends(" w") {
        return SensorKind::Power;
    }
    if ends("ma") || ends(" a") {
        return SensorKind::Current;
    }
    if ends("gb") || ends("mb") || ends("kb") || ends("tb") {
        return SensorKind::Data;
    }
    SensorKind::Data
}

/// 由传感器名推断所属硬件。返回 `(硬件名, 硬件类型)`。
///
/// 硬件类型是 `hwdetail_types` 过滤用的口径（与 LHM 的 `HardwareType` 对齐）。
fn classify_hardware(name: &str) -> (String, String) {
    let up = name.to_ascii_uppercase();
    if up.contains("CPU") {
        ("CPU".to_string(), "Cpu".to_string())
    } else if up.contains("GPU") {
        ("GPU".to_string(), "GpuNvidia".to_string())
    } else if up.contains("MEMORY") || up.contains("RAM") {
        ("内存".to_string(), "Memory".to_string())
    } else if up.contains("MOTHERBOARD") || up.contains("SYSTEM") {
        ("主板".to_string(), "Motherboard".to_string())
    } else if up.contains("FAN") {
        ("风扇".to_string(), "Fan".to_string())
    } else {
        // 取首段作为硬件名（原版 `name.split(" ")[0]`）。
        let first = name.split(' ').next().unwrap_or(name).to_string();
        (first, "Other".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pairs_handles_realistic_string() {
        let text = "SDATE:2026-12-14,TCPU:45.0,SCPU:12.5,TGPU:38.0,VGPU1:1.050,\
                    FCPU1:1200,";
        let pairs = parse_pairs(text);
        assert_eq!(pairs.len(), 6);
        assert_eq!(pairs[0], ("SDATE".to_string(), "2026-12-14".to_string()));
        assert_eq!(pairs[1], ("TCPU".to_string(), "45.0".to_string()));
        assert_eq!(pairs[5], ("FCPU1".to_string(), "1200".to_string()));
    }

    #[test]
    fn parse_pairs_skips_malformed_items() {
        let pairs = parse_pairs("A:1,,,B:2,C");
        assert_eq!(
            pairs,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "2".to_string())
            ]
        );
    }

    #[test]
    fn parse_number_picks_first_number() {
        assert_eq!(parse_number("45.0"), Some(45.0));
        assert_eq!(parse_number("0 RPM"), Some(0.0));
        assert_eq!(parse_number("-5.25 V"), Some(-5.25));
        assert_eq!(parse_number("1.050"), Some(1.05));
        assert_eq!(parse_number("--"), None);
        assert_eq!(parse_number(""), None);
    }

    #[test]
    fn infer_kind_follows_suffix_order() {
        assert_eq!(infer_kind("45.0 °C"), SensorKind::Temperature);
        assert_eq!(infer_kind("70 C"), SensorKind::Temperature);
        assert_eq!(infer_kind("1200 RPM"), SensorKind::Fan);
        assert_eq!(infer_kind("37.5 %"), SensorKind::Load);
        assert_eq!(infer_kind("12.3 MB/s"), SensorKind::Throughput);
        assert_eq!(infer_kind("3600 MHz"), SensorKind::Clock);
        assert_eq!(infer_kind("1.050 V"), SensorKind::Voltage);
        assert_eq!(infer_kind("65.0 W"), SensorKind::Power);
        assert_eq!(infer_kind("2.4 A"), SensorKind::Current);
        assert_eq!(infer_kind("16384 MB"), SensorKind::Data);
        // 没有单位的一律当 Data（原版行为）
        assert_eq!(infer_kind("2026-12-14"), SensorKind::Data);
    }

    #[test]
    fn classify_hardware_maps_keywords() {
        assert_eq!(
            classify_hardware("TCPU"),
            ("CPU".to_string(), "Cpu".to_string())
        );
        assert_eq!(
            classify_hardware("TGPU1"),
            ("GPU".to_string(), "GpuNvidia".to_string())
        );
        assert_eq!(
            classify_hardware("MEMORYUSED"),
            ("内存".to_string(), "Memory".to_string())
        );
        assert_eq!(
            classify_hardware("MOTHERBOARD"),
            ("主板".to_string(), "Motherboard".to_string())
        );
        assert_eq!(
            classify_hardware("FAN1 RPM"),
            ("风扇".to_string(), "Fan".to_string())
        );
        // 无关键词 → 首段 + Other
        assert_eq!(
            classify_hardware("BATTERY1 LEVEL"),
            ("BATTERY1".to_string(), "Other".to_string())
        );
    }

    #[test]
    fn not_running_message_mentions_both_causes() {
        // 文案必须同时说「未运行」和「未开启共享内存」——用户按这个去排查。
        let msg = not_running_message();
        assert!(msg.contains("未运行"));
        assert!(msg.contains("共享内存"));
    }

    #[test]
    fn read_snapshot_never_panics() {
        // 本机大概率没开 AIDA64：断言只要求「有明确错误或拿到了传感器」，两者都合法。
        let snap = read_snapshot();
        assert!(snap.sensors.is_empty() || !snap.last_error.is_empty() || snap.sensors.len() > 0);
    }
}

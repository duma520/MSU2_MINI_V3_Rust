//! LibreHardwareMonitor 数据源：查它的 WMI 命名空间 `root\LibreHardwareMonitor`。
//!
//! ## 为什么用 PowerShell 而不是 COM
//! Python 版靠 pythonnet 直接把 .NET 运行时挂进进程，读 LHM 的 `Computer` 对象图。
//! Rust 做不到这件事（要自己托管 CLR，代价远超收益）。好在 LHM 会把**同一批传感器**
//! 发布到 WMI 命名空间 `root\LibreHardwareMonitor`——它的 Settings 里默认就开着
//! 「WMI Provider」。本模块用 `Get-CimInstance` 查回来，语义等价。
//!
//! ## 代价：必须缓存 + 单飞
//! 每次查询要拉起一个 PowerShell 进程（150~300 ms CPU）。5fps 的渲染循环如果每帧都查，
//! CPU 会被打满。所以：
//! - 结果缓存（外层 `Monitor` 的 `refresh_secs`，默认 2 秒）
//! - **同一时刻只允许一个查询在跑**（本模块的 `INFLIGHT` 布尔锁），后到的直接拿旧快照
//!
//! ## 拿不到时的行为
//! 没装 LHM / 没开 WMI / 没管理员权限时，**明确返回空并带原因**，
//! 由上层降级到 `system` 源并写日志。不静默返回空表——否则用户只会在硬件页看到一片 `--`
//! 而不知道要开什么开关。

use super::{Sensor, SensorKind, Snapshot};
use std::sync::atomic::{AtomicBool, Ordering};

/// 已在查询中的标志：防止并发起多个 PowerShell。
static INFLIGHT: AtomicBool = AtomicBool::new(false);

/// 值字符串的字段分隔（PowerShell 输出用竖线拼接，避免 CSV 引号转义地狱）。
const FIELD_SEP: char = '\u{1}';

/// 只查需要的属性。`Sensor.Identifier` 太长，用不上。
const QUERY: &str = "\
$ns='root/LibreHardwareMonitor';\
try { $s = Get-CimInstance -Namespace $ns -ClassName Sensor -ErrorAction Stop } \
catch { exit 3 };\
$h = @{};\
try { foreach ($hw in (Get-CimInstance -Namespace $ns -ClassName Hardware -ErrorAction Stop)) { $h[$hw.Identifier] = $hw } } catch { };\
foreach ($x in $s) {\
  $hwid = $null;\
  if ($x.PSObject.Properties.Name -contains 'Parent') { $hwid = $x.Parent };\
  $hw = $null; if ($hwid -ne $null) { $hw = $h[$hwid] };\
  $hwName = if ($hw) { $hw.Name } else { '' };\
  $hwType = if ($hw) { $hw.HardwareType } else { '' };\
  ($x.Name + '|' + $x.SensorType + '|' + $hwName + '|' + $hwType + '|' + $x.Value)\
}";

/// 读一次 LHM 快照。
pub fn read_snapshot() -> Snapshot {
    // 单飞：已有查询在跑就立刻返回空，由上层用旧缓存顶上（不阻塞渲染线程）。
    if INFLIGHT.swap(true, Ordering::AcqRel) {
        return Snapshot {
            sensors: Vec::new(),
            last_error: "LibreHardwareMonitor 查询进行中（跳过本次）".to_string(),
        };
    }

    let result = crate::util::proc::powershell(QUERY, std::time::Duration::from_secs(6));
    INFLIGHT.store(false, Ordering::Release);

    match result {
        Ok(text) => {
            let sensors = parse_output(&text);
            if sensors.is_empty() {
                Snapshot {
                    sensors,
                    last_error: "LibreHardwareMonitor 未返回传感器（LHM 未运行 / 未勾选 WMI Provider / 需管理员权限）".to_string(),
                }
            } else {
                Snapshot {
                    sensors,
                    last_error: String::new(),
                }
            }
        }
        Err(e) => Snapshot {
            sensors: Vec::new(),
            last_error: format!("LibreHardwareMonitor 查询失败：{}", e),
        },
    }
}

/// 把 PowerShell 输出解析成传感器列表。
///
/// 每行 `名称|类型|硬件名|硬件类型|值`。值可能是 `null`（传感器无读数）。
fn parse_output(text: &str) -> Vec<Sensor> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r').trim();
        if line.is_empty() || line.contains('|') == false {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() != 5 {
            continue;
        }
        let name = parts[0].trim();
        let kind_s = parts[1].trim();
        let hw_name = parts[2].trim();
        let hw_type = parts[3].trim();
        let val_s = parts[4].trim();
        if name.is_empty() || kind_s.is_empty() {
            continue;
        }
        // 跳过空值/Null：这类传感器对用户没意义，留着反而挤占硬件页名额。
        let value: Option<f64> = match val_s.parse::<f64>() {
            Ok(v) if v.is_finite() => Some(v),
            _ => None,
        };
        if value.is_none() {
            continue;
        }
        let kind = SensorKind::parse(kind_s);
        out.push(Sensor::new_short(
            name.to_string(),
            hw_name.to_string(),
            hw_type.to_string(),
            kind,
            value,
        ));
    }
    // 顺便让 `FIELD_SEP` 不成为死代码（保留给将来切换到自定义分隔符时用）。
    let _ = FIELD_SEP;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_output_reads_five_fields() {
        let text = "CPU Package|Temperature|AMD Ryzen 7 7800X3D|Cpu|45.5\r\n\
                    CPU Total|Load|AMD Ryzen 7 7800X3D|Cpu|12.3\r\n";
        let sensors = parse_output(text);
        assert_eq!(sensors.len(), 2);
        assert_eq!(sensors[0].name, "CPU Package");
        assert_eq!(sensors[0].kind, SensorKind::Temperature);
        assert_eq!(sensors[0].hw_name, "AMD Ryzen 7 7800X3D");
        assert_eq!(sensors[0].hw_type, "Cpu");
        assert_eq!(sensors[0].value, Some(45.5));
        assert_eq!(sensors[1].kind, SensorKind::Load);
    }

    #[test]
    fn parse_output_skips_null_and_malformed() {
        let text = "A|Temperature|CPU|Cpu|null\n\
                    B|Load|CPU|Cpu|50\n\
                    bad line without pipes\n\
                    C|Load|CPU|Cpu\n\
                    D|Load|CPU|Cpu|1|2\n";
        let sensors = parse_output(text);
        assert_eq!(sensors.len(), 1, "只应保留 B：{:?}", sensors.iter().map(|s| &s.name).collect::<Vec<_>>());
        assert_eq!(sensors[0].name, "B");
    }

    #[test]
    fn parse_output_handles_empty() {
        assert!(parse_output("").is_empty());
        assert!(parse_output("\r\n\r\n").is_empty());
    }

    #[test]
    fn parse_output_keeps_gpu_entries() {
        let text = "GPU Core|Temperature|NVIDIA GeForce RTX 4070|GpuNvidia|52.0\n";
        let s = parse_output(text);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].hw_type, "GpuNvidia");
    }

    #[test]
    fn read_snapshot_never_panics() {
        // 真机可能没装 LHM：允许空 + 有原因。
        let snap = read_snapshot();
        assert!(snap.sensors.is_empty() == !snap.last_error.is_empty() || !snap.sensors.is_empty());
    }

    #[test]
    fn query_string_uses_target_namespace() {
        // 命名空间写错会读不到任何东西，且错误信息误导。这条守卫值钱。
        assert!(QUERY.contains("root/LibreHardwareMonitor"));
        assert!(QUERY.contains("ClassName Sensor"));
    }
}

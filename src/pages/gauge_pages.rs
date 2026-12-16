//! 仪表盘页与硬件详情页。
//!
//! 从 \graph_pages.rs\ 拆出来（那个文件 1026 行，超了 1000 行上限）。
//! 拆分的边界是「靠 hwmon 采集的一屏数值展示」这一整件事：
//! 仪表盘（半圆表 + 5 秒翻页）、硬件详情（多行传感器列表）、以及它们共用的
//! 传感器取值/格式化/半圆绘制。柱状图那类页面仍留在 \graph_pages.rs\。
//!
//! 数值口径与 Python \_pick_sensor_value\ / \mt_value\ 一致：
//! 配置里给了传感器名就按名字精确取，没给就按类型 + 关键词模糊找。

use std::sync::Arc;

use crate::config;
use crate::config::color::Rgb;
use crate::device::runtime::Device;
use crate::hwmon::{self, SensorKind};
use crate::render::font::{self, Anchor};
use crate::render::pages_render::{self as pr, cfg_color};
use crate::render::Canvas;
use crate::util::time_fmt::mono_secs;

// ==================== 仪表盘 ====================

/// 仪表盘页：每页 2 个半圆表，每 5 秒翻页。
pub fn show_gauge(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let cfg = dev.rt().config.clone();
    let items = build_gauges(&cfg);

    const PER_PAGE: usize = 2;
    let pages = items.len().div_ceil(PER_PAGE).max(1);
    let page = ((mono_secs() / 5.0) as usize) % pages;
    let start = page * PER_PAGE;

    let bg = cfg_color(&cfg.gauge_bg_color);
    let label_color = cfg_color(&cfg.gauge_label_color);
    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);

    const POSITIONS: [(i32, i32); 2] = [(40, 52), (120, 52)];
    let label_font = pr::font(12);
    let value_font = pr::font(14);
    for (i, g) in items.iter().skip(start).take(PER_PAGE).enumerate() {
        let (cx, cy) = POSITIONS[i];
        draw_one_gauge(&mut canvas, cx, cy, 34, g, label_font.as_ref(), value_font.as_ref(), label_color);
    }
    super::send_canvas(dev, &canvas)?;
    dev.power_wait(0.5);
    Ok(())
}

/// 一个表要显示的内容。
pub struct GaugeItem {
    pub label: String,
    pub value: Option<f64>,
    pub color: Rgb,
    pub kind: GaugeKind,
}

/// 表的量纲。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GaugeKind {
    /// 百分比，0~100
    Percent,
    /// 温度，0~100 °C
    Temp,
    /// 风扇转速，0~5000 RPM
    Fan,
    /// 速率（B/s），上限取当前值的 2 倍
    Speed,
}

impl GaugeKind {
    fn max_value(&self, v: Option<f64>) -> f64 {
        match self {
            GaugeKind::Percent => 100.0,
            GaugeKind::Temp => 100.0,
            GaugeKind::Fan => 5000.0,
            GaugeKind::Speed => (v.unwrap_or(0.0) * 2.0).max(1.0),
        }
    }
}

/// 按配置组装仪表盘项目（顺序固定：CPU / 内存 / 磁盘 / CPU 温度 / GPU / GPU 温度 / 风扇 / 上传 / 下载）。
pub fn build_gauges(cfg: &config::Config) -> Vec<GaugeItem> {
    use crate::hwmon::sys_refresh;
    let mut out = Vec::new();
    let factor = 1.0;

    if cfg.gauge_show_cpu != 0 {
        let v = {
            let mut s = sys_refresh::shared();
            s.refresh_cpu_usage();
            Some(s.global_cpu_usage() as f64)
        };
        out.push(GaugeItem {
            label: "CPU".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_cpu_color),
            kind: GaugeKind::Percent,
        });
    }
    if cfg.gauge_show_mem != 0 {
        let v = {
            let s = sys_refresh::shared();
            let t = s.total_memory();
            if t > 0 {
                Some(s.used_memory() as f64 / t as f64 * 100.0)
            } else {
                None
            }
        };
        out.push(GaugeItem {
            label: "内存".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_mem_color),
            kind: GaugeKind::Percent,
        });
    }
    if cfg.gauge_show_disk != 0 {
        let v = sys_refresh::system_disk_usage().map(|(p, _)| p);
        out.push(GaugeItem {
            label: "磁盘".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_disk_color),
            kind: GaugeKind::Percent,
        });
    }
    let monitor = hwmon::monitor();
    let _ = &monitor;
    if cfg.gauge_show_cpu_temp != 0 {
        let v = pick_sensor_value(&cfg.gauge_cpu_temp_sensor, SensorKind::Temperature, "CPU");
        out.push(GaugeItem {
            label: "CPU温".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_cpu_temp_color),
            kind: GaugeKind::Temp,
        });
    }
    if cfg.gauge_show_gpu != 0 {
        let v = pick_sensor_value(&cfg.gauge_gpu_load_sensor, SensorKind::Load, "GPU");
        out.push(GaugeItem {
            label: "GPU".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_gpu_color),
            kind: GaugeKind::Percent,
        });
    }
    if cfg.gauge_show_gpu_temp != 0 {
        let v = pick_sensor_value(&cfg.gauge_gpu_temp_sensor, SensorKind::Temperature, "GPU");
        out.push(GaugeItem {
            label: "GPU温".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_gpu_temp_color),
            kind: GaugeKind::Temp,
        });
    }
    if cfg.gauge_show_fan != 0 {
        let v = pick_sensor_value(&cfg.gauge_fan_sensor, SensorKind::Fan, "");
        out.push(GaugeItem {
            label: "风扇".to_string(),
            value: v,
            color: cfg_color(&cfg.gauge_fan_color),
            kind: GaugeKind::Fan,
        });
    }
    if cfg.gauge_show_upload != 0 {
        let v = net_speed_kb(&monitor);
        out.push(GaugeItem {
            label: "上传".to_string(),
            value: Some(v.0 * 1024.0),
            color: cfg_color(&cfg.gauge_upload_color),
            kind: GaugeKind::Speed,
        });
    }
    if cfg.gauge_show_download != 0 {
        let v = net_speed_kb(&monitor);
        out.push(GaugeItem {
            label: "下载".to_string(),
            value: Some(v.1 * 1024.0),
            color: cfg_color(&cfg.gauge_download_color),
            kind: GaugeKind::Speed,
        });
    }
    let _ = factor;

    if out.is_empty() {
        out.push(GaugeItem {
            label: "CPU".to_string(),
            value: Some(0.0),
            color: (255, 80, 80),
            kind: GaugeKind::Percent,
        });
    }
    out
}

/// 全局网速（KB/s），供仪表盘用。
///
/// 单独存一份「上一次采样」，避免和网络流量页互相踩。
fn net_speed_kb(_m: &hwmon::Monitor) -> (f64, f64) {
    use std::sync::Mutex;
    struct S {
        last: Option<(u64, u64)>,
        last_t: f64,
        rate: (f64, f64),
    }
    static ST: Mutex<S> = Mutex::new(S {
        last: None,
        last_t: 0.0,
        rate: (0.0, 0.0),
    });
    let now = mono_secs();
    let (s, r) = crate::hwmon::sys_refresh::net_totals();
    let mut g = match ST.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if let Some((ps, pr)) = g.last {
        let dt = now - g.last_t;
        if dt >= 0.01 {
            g.rate = (
                (s.saturating_sub(ps)) as f64 / dt / 1024.0,
                (r.saturating_sub(pr)) as f64 / dt / 1024.0,
            );
        }
    }
    g.last = Some((s, r));
    g.last_t = now;
    g.rate
}

/// 按配置指定的传感器名取数值；名字为空就按类型 + 关键词找。
fn pick_sensor_value(name: &str, kind: SensorKind, keyword: &str) -> Option<f64> {
    let m = hwmon::monitor();
    if !name.trim().is_empty() {
        if let (Some(v), _) = m.value_formatted(name.trim()) {
            return Some(v);
        }
    }
    m.find_sensor(kind, keyword).and_then(|s| s.value)
}

/// 画一个半圆仪表。
#[allow(clippy::too_many_arguments)]
fn draw_one_gauge(
    canvas: &mut Canvas,
    cx: i32,
    cy: i32,
    r: i32,
    g: &GaugeItem,
    label_font: Option<&font::LoadedFont>,
    value_font: Option<&font::LoadedFont>,
    label_color: Rgb,
) {
    // 底弧
    canvas.arc(cx, cy, r, 6, 0.0, (60, 60, 60));
    let max = g.kind.max_value(g.value);
    let ratio = match g.value {
        Some(v) => (v / max).clamp(0.0, 1.0),
        None => 0.0,
    };
    if ratio > 0.0 {
        canvas.arc(cx, cy, r, 6, ratio, g.color);
    }
    if let Some(f) = label_font {
        font::draw_text(canvas, &g.label, cx - 28, cy - r - 14, Some(f), label_color, Anchor::LeftAscender);
    }
    if let Some(f) = value_font {
        let text = match (g.value, g.kind) {
            (None, _) => "--".to_string(),
            (Some(v), GaugeKind::Percent) => format!("{}%", v.round() as i64),
            (Some(v), GaugeKind::Temp) => format!("{v:.0}°C"),
            (Some(v), GaugeKind::Fan) => format!("{v:.0}RPM"),
            (Some(v), GaugeKind::Speed) => hwmon::sizeof_fmt(v, "B", 1024.0),
        };
        font::draw_text(canvas, &text, cx - 18, cy + 2, Some(f), g.color, Anchor::LeftAscender);
    }
}

// ==================== 硬件详情 ====================

/// 硬件详情页：最多 5 行，每 4 秒翻页。
pub fn show_hwdetail(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let portrait = super::portrait_layout::active_for(dev, config::HWDETAIL_PAGE_ID);
    let cfg = dev.rt().config.clone();
    let m = hwmon::monitor();
    let snap = m.snapshot();
    if snap.sensors.is_empty() && !snap.last_error.is_empty() {
        let back = cfg_color(&cfg.hwdetail_bg_color);
        let limit = if portrait { 120 } else { 24 };
        let msg = if snap.last_error.chars().count() > limit {
            snap.last_error.chars().take(limit).collect::<String>()
        } else {
            snap.last_error.clone()
        };
        return super::simple_text(dev, &msg, 12, (255, 200, 0), back);
    }

    let picks = pick_detail_sensors(&cfg, &snap);
    if picks.is_empty() {
        let back = cfg_color(&cfg.hwdetail_bg_color);
        return super::lines_text(dev, &["未找到传感器".to_string()], 14, (255, 255, 255), back, 0, 15, 4);
    }

    const PER_PAGE: usize = 5;
    let pages = picks.len().div_ceil(PER_PAGE).max(1);
    let page = ((mono_secs() / 4.0) as usize) % pages;
    let start = page * PER_PAGE;

    let mut lines = Vec::new();
    for s in picks.iter().skip(start).take(PER_PAGE) {
        // 名字取冒号后最后一段；横屏截 12 字（对齐 Python `name.split(":")[-1][:12]`），
        // 竖屏放宽到 32 字并交给 lines_canvas 折行，避免 "CPU Frequency" 被截成 "CPU Frequenc"。
        let limit = if portrait { 32 } else { 12 };
        let short: String = s
            .name
            .rsplit(':')
            .next()
            .unwrap_or(&s.name)
            .trim()
            .chars()
            .take(limit)
            .collect();
        lines.push(format!("{} {}", short, fmt_hwdetail(s.kind, s.value)));
    }

    let back = cfg_color(&cfg.hwdetail_bg_color);
    let front = cfg_color(&cfg.hwdetail_text_color);
    super::lines_text(dev, &lines, 14, front, back, 0, 15, 4)?;
    dev.power_wait(1.0);
    Ok(())
}

/// 按配置挑要显示的传感器。
fn pick_detail_sensors<'a>(cfg: &config::Config, snap: &'a hwmon::Snapshot) -> Vec<&'a hwmon::Sensor> {
    let names: Vec<String> = cfg
        .hwdetail_sensor_names
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let max = cfg.hwdetail_max.max(1) as usize;

    if !names.is_empty() {
        let mut out = Vec::new();
        for n in &names {
            if let Some(s) = snap.sensors.iter().find(|s| s.name == *n) {
                out.push(s);
            }
            if out.len() >= max {
                break;
            }
        }
        return out;
    }

    // 按类型过滤（默认 Temperature,Fan）
    let types: Vec<String> = cfg
        .hwdetail_types
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = Vec::new();
    for s in &snap.sensors {
        if types.iter().any(|t| t.eq_ignore_ascii_case(s.kind.as_str())) {
            out.push(s);
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

/// 硬件数值格式化（对齐 Python `fmt_value`）。
pub fn fmt_hwdetail(kind: SensorKind, value: Option<f64>) -> String {
    let Some(v) = value else {
        return "--".to_string();
    };
    match kind {
        SensorKind::Temperature => format!("{v:.0}°C"),
        SensorKind::Fan => format!("{v:.0}RPM"),
        SensorKind::Voltage => format!("{v:.3}V"),
        SensorKind::Load | SensorKind::Control | SensorKind::Level => format!("{v:.0}%"),
        SensorKind::Power => format!("{v:.1}W"),
        // hwmon 内部统一把 Clock/Frequency 归一化为 MHz（见 hwmon::format_lhm），
        // 不能像 Python 那样再除以 1e6，否则 3200MHz 会变成 "0MHz"。
        SensorKind::Clock | SensorKind::Frequency => format!("{v:.0}MHz"),
        _ => format!("{v:.2}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hwdetail_formatting() {
        assert_eq!(fmt_hwdetail(SensorKind::Temperature, Some(45.6)), "46°C");
        assert_eq!(fmt_hwdetail(SensorKind::Fan, Some(1200.0)), "1200RPM");
        assert_eq!(fmt_hwdetail(SensorKind::Voltage, Some(1.2345)), "1.234V");
        assert_eq!(fmt_hwdetail(SensorKind::Load, Some(77.7)), "78%");
        assert_eq!(fmt_hwdetail(SensorKind::Power, Some(12.34)), "12.3W");
        assert_eq!(fmt_hwdetail(SensorKind::Clock, Some(3600.0)), "3600MHz");
        assert_eq!(fmt_hwdetail(SensorKind::Frequency, Some(3200.4)), "3200MHz");
        // 取不到值时统一显示两个短横，而不是 0
        assert_eq!(fmt_hwdetail(SensorKind::Temperature, None), "--");
    }

    #[test]
    fn gauge_kind_maxima() {
        assert_eq!(GaugeKind::Percent.max_value(Some(50.0)), 100.0);
        assert_eq!(GaugeKind::Temp.max_value(None), 100.0);
        assert_eq!(GaugeKind::Fan.max_value(None), 5000.0);
        assert_eq!(GaugeKind::Speed.max_value(Some(100.0)), 200.0);
        // 值为 0 时上限至少 1，避免除零
        assert_eq!(GaugeKind::Speed.max_value(Some(0.0)), 1.0);
    }
}

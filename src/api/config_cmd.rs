//! API 的配置写入子命令：`config_set` 白名单改字段。
//!
//! 从 `cmd.rs` 拆出来（原来那个文件 1014 行，超了 1000 行上限）。
//! 拆分的边界是「按白名单写配置」这一整件事：
//! `apply_config_set` + 类型判定 `Kind` + 白名单 `config_writable` + 两个 setter。
//! 语义与 Python `_API_CONFIG_WRITABLE` / `api_apply_config_set` 逐字段对齐，
//! 关系是「只放改了立刻能生效、且不会破坏运行状态」的字段。

use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::config::{self, store, Config};
use crate::device::Device;

use super::cmd::{current_or_first, err, Resp};

/// 把 cfg 落到「全局配置 + 该设备」两处，并立即写盘。
///
/// 别的模块（`apply_marquee` / `apply_mirror`）也要用，所以是 `pub(super)`。
pub(super) fn commit_to(dev: Arc<Device>, cfg: Config) {
    {
        let mut rt = dev.rt();
        rt.config = cfg.clone();
        rt.state_machine = cfg.state_machine;
        rt.state_change = 1;
    }
    store::update_now(move |c| *c = cfg);
    // 每屏独立配置也写回自己那份文件，重启后不丢；并唤醒渲染线程立刻生效。
    dev.persist_config();
    dev.sleep_wake();
}

/// 按白名单改配置。白名单与 Python `_API_CONFIG_WRITABLE` 同源：
/// 只放「改了立刻能生效、且不会破坏运行状态」的字段。
pub fn apply_config_set(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    let mut cfg = d.config_snapshot();
    let mut changed: Vec<String> = Vec::new();

    for (key, val) in data {
        if matches!(key.as_str(), "type" | "cmd" | "device" | "action") {
            continue;
        }
        let kind = match config_writable(key) {
            Some(k) => k,
            None => continue,
        };
        let applied = match kind {
            Kind::Int => match val {
                Value::Number(n) => n.as_i64().map(|x| x as i32),
                Value::String(s) => s.parse::<i32>().ok(),
                Value::Bool(b) => Some(if *b { 1 } else { 0 }),
                _ => None,
            }
            .map(|n| set_int(&mut cfg, key, n)),
            Kind::Str => val.as_str().map(|s| set_str(&mut cfg, key, s.to_string())),
        };
        match applied {
            Some(Some(())) => changed.push(key.clone()),
            Some(None) => {
                // state_machine 需要额外校验页面是否有效
                if key == "state_machine" {
                    return err("无效页面，可用 /api/pages 查看");
                }
                if key == "lcd_change" {
                    return err("lcd_change 仅支持 0（正向）或 1（反向 180°）");
                }
                changed.push(key.clone());
            }
            None => return err(format!("字段 {key} 的值类型错误")),
        }
    }

    if !changed.is_empty() {
        // state_machine 若被点名修改，同步到设备状态机
        if changed.iter().any(|k| k == "state_machine") {
            d.set_page(cfg.state_machine);
            // 横屏/竖屏的屏幕镜像、相机页（3/4 与 31/32）切换时清掉过期采集帧。
            let base = config::base_page_id(cfg.state_machine);
            if base == config::SCREEN_PAGE_ID || base == config::CAMERA_VIDEO_ID {
                d.clear_screenshot_queues();
            }
        }
        cfg.sanitize();
        commit_to(d, cfg);
    }
    json!({"ok": true, "changed": changed})
}

/// 可写字段的类型。
enum Kind {
    Int,
    Str,
}

/// 白名单：与 Python `_API_CONFIG_WRITABLE` 对齐。
fn config_writable(key: &str) -> Option<Kind> {
    const INT_FIELDS: &[&str] = &[
        "state_machine",
        "lcd_change",
        "portrait_flip",
        "page_cycle_enable",
        "page_cycle_interval",
        "screen_off_timeout",
        "anti_burn",
        "preview_enabled",
        "zoom_enable",
        "zoom_scale",
        "marquee_font_size",
        "marquee_speed",
        "timer_minutes",
        "proc_count",
        "hwdetail_max",
        "hotsearch_interval",
        "hotsearch_total",
        "hotsearch_count",
        "text_color_r",
        "text_color_g",
        "text_color_b",
        "speed_unit_color_enable",
        "diskio_show_title",
        "diskio_font_auto",
        "diskio_font_size",
        "diskio_value_auto",
        "diskio_value_font_size",
        "deepseek_auto_refresh",
        "deepseek_refresh_interval",
        "deepseek_font_auto",
        "deepseek_font_size",
        "refresh_interval_ms",
    ];
    const STR_FIELDS: &[&str] = &[
        "marquee_text",
        "marquee_font",
        "marquee_color",
        "marquee_bg_color",
        "ping_host",
        "weather_city",
        "crypto_symbols",
        "clock_zones",
        "netspeed_mode",
        "netspeed_up_color",
        "netspeed_down_color",
        "netspeed_bar1_color",
        "netspeed_bar2_color",
        "netspeed_bg_color",
        "speed_unit_bar1_color",
        "speed_unit_bar2_color",
        "diskio_mode",
        "diskio_title_color",
        "diskio_read_color",
        "diskio_write_color",
        "diskio_label_color",
        "diskio_bar1_color",
        "diskio_bar2_color",
        "diskio_value_read_color",
        "diskio_value_write_color",
        "diskio_bg_color",
        "weather_bg_color",
        "weather_text_color",
        "crypto_text_color",
        "hotsearch_bg_color",
        "hotsearch_text_color",
        "time_bg_color",
        "timer_text_color",
        "clock_text_color",
        "memo_bg_color",
        "memo_text_color",
        "todo_text_color",
        "proc_bg_color",
        "proc_text_color",
        "hwdetail_bg_color",
        "hwdetail_text_color",
        "gauge_bg_color",
        "gauge_label_color",
        "deepseek_show_items",
        "deepseek_bg_color",
        "deepseek_text_color",
        "deepseek_align",
    ];
    if INT_FIELDS.contains(&key) {
        return Some(Kind::Int);
    }
    if STR_FIELDS.contains(&key) {
        return Some(Kind::Str);
    }
    None
}

/// 改一个 int 字段。返回 `Some(())` 表示成功；`None` 表示值不合法。
fn set_int(cfg: &mut Config, key: &str, v: i32) -> Option<()> {
    match key {
        "state_machine" => {
            if !config::PAGE_ID_CN.iter().any(|(id, _)| *id == v) {
                return None;
            }
            cfg.state_machine = v;
        }
        "lcd_change" => {
            if v != 0 && v != 1 {
                return None;
            }
            cfg.lcd_change = v;
        }
        "portrait_flip" => cfg.portrait_flip = if v != 0 { 1 } else { 0 },
        "page_cycle_enable" => cfg.page_cycle_enable = v,
        "page_cycle_interval" => cfg.page_cycle_interval = v,
        "screen_off_timeout" => cfg.screen_off_timeout = v,
        "anti_burn" => cfg.anti_burn = v,
        "preview_enabled" => cfg.preview_enabled = v,
        "zoom_enable" => cfg.zoom_enable = v,
        "zoom_scale" => cfg.zoom_scale = v,
        "marquee_font_size" => cfg.marquee_font_size = v,
        "marquee_speed" => cfg.marquee_speed = v,
        "timer_minutes" => cfg.timer_minutes = v,
        "proc_count" => cfg.proc_count = v,
        "hwdetail_max" => cfg.hwdetail_max = v,
        "hotsearch_interval" => cfg.hotsearch_interval = v,
        "hotsearch_total" => cfg.hotsearch_total = v,
        "hotsearch_count" => cfg.hotsearch_count = v,
        "text_color_r" => cfg.text_color_r = v.clamp(0, 255) as u8,
        "text_color_g" => cfg.text_color_g = v.clamp(0, 255) as u8,
        "text_color_b" => cfg.text_color_b = v.clamp(0, 255) as u8,
        "speed_unit_color_enable" => cfg.speed_unit_color_enable = v,
        "diskio_show_title" => cfg.diskio_show_title = v,
        "diskio_font_auto" => cfg.diskio_font_auto = v,
        "diskio_font_size" => cfg.diskio_font_size = v,
        "diskio_value_auto" => cfg.diskio_value_auto = v,
        "diskio_value_font_size" => cfg.diskio_value_font_size = v,
        "deepseek_auto_refresh" => cfg.deepseek_auto_refresh = v,
        "deepseek_refresh_interval" => cfg.deepseek_refresh_interval = v,
        "deepseek_font_auto" => cfg.deepseek_font_auto = v,
        "deepseek_font_size" => cfg.deepseek_font_size = v,
        "refresh_interval_ms" => cfg.refresh_interval_ms = v,
        _ => return None,
    }
    Some(())
}

fn set_str(cfg: &mut Config, key: &str, v: String) -> Option<()> {
    match key {
        "marquee_text" => cfg.marquee_text = v,
        "marquee_font" => cfg.marquee_font = v,
        "marquee_color" => cfg.marquee_color = v,
        "marquee_bg_color" => cfg.marquee_bg_color = v,
        "ping_host" => cfg.ping_host = v,
        "weather_city" => cfg.weather_city = v,
        "crypto_symbols" => cfg.crypto_symbols = v,
        "clock_zones" => cfg.clock_zones = v,
        "netspeed_mode" => cfg.netspeed_mode = v,
        "netspeed_up_color" => cfg.netspeed_up_color = v,
        "netspeed_down_color" => cfg.netspeed_down_color = v,
        "netspeed_bar1_color" => cfg.netspeed_bar1_color = v,
        "netspeed_bar2_color" => cfg.netspeed_bar2_color = v,
        "netspeed_bg_color" => cfg.netspeed_bg_color = v,
        // 速度单位配色是 5 单位 × 2 行的十个独立字段，用 `bar1_b` 这种组合键访问。
        k if k.starts_with("speed_unit_bar") => {
            if let Some(unit) = k.strip_prefix("speed_unit_bar1_") {
                cfg.set_speed_unit_color("bar1", unit, &v);
            } else if let Some(unit) = k.strip_prefix("speed_unit_bar2_") {
                cfg.set_speed_unit_color("bar2", unit, &v);
            }
        }
        "diskio_mode" => cfg.diskio_mode = v,
        "diskio_title_color" => cfg.diskio_title_color = v,
        "diskio_read_color" => cfg.diskio_read_color = v,
        "diskio_write_color" => cfg.diskio_write_color = v,
        "diskio_label_color" => cfg.diskio_label_color = v,
        "diskio_bar1_color" => cfg.diskio_bar1_color = v,
        "diskio_bar2_color" => cfg.diskio_bar2_color = v,
        "diskio_value_read_color" => cfg.diskio_value_read_color = v,
        "diskio_value_write_color" => cfg.diskio_value_write_color = v,
        "diskio_bg_color" => cfg.diskio_bg_color = v,
        "weather_bg_color" => cfg.weather_bg_color = v,
        "weather_text_color" => cfg.weather_text_color = v,
        "crypto_text_color" => cfg.crypto_text_color = v,
        "hotsearch_bg_color" => cfg.hotsearch_bg_color = v,
        "hotsearch_text_color" => cfg.hotsearch_text_color = v,
        "time_bg_color" => cfg.time_bg_color = v,
        "timer_text_color" => cfg.timer_text_color = v,
        "clock_text_color" => cfg.clock_text_color = v,
        "memo_bg_color" => cfg.memo_bg_color = v,
        "memo_text_color" => cfg.memo_text_color = v,
        "todo_text_color" => cfg.todo_text_color = v,
        "proc_bg_color" => cfg.proc_bg_color = v,
        "proc_text_color" => cfg.proc_text_color = v,
        "hwdetail_bg_color" => cfg.hwdetail_bg_color = v,
        "hwdetail_text_color" => cfg.hwdetail_text_color = v,
        "gauge_bg_color" => cfg.gauge_bg_color = v,
        "gauge_label_color" => cfg.gauge_label_color = v,
        "deepseek_show_items" => cfg.deepseek_show_items = v,
        "deepseek_bg_color" => cfg.deepseek_bg_color = v,
        "deepseek_text_color" => cfg.deepseek_text_color = v,
        "deepseek_align" => cfg.deepseek_align = v,
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_writable_whitelist_matches_python() {
        assert!(config_writable("marquee_text").is_some());
        assert!(config_writable("state_machine").is_some());
        // 密钥类字段永远不许通过 API 改写
        assert!(config_writable("api_token").is_none());
        assert!(config_writable("nonsense").is_none());
    }

    #[test]
    fn set_int_rejects_unknown_page() {
        let mut cfg = Config::default();
        assert_eq!(set_int(&mut cfg, "state_machine", 99999), None);
        assert!(set_int(&mut cfg, "state_machine", config::SCREEN_PAGE_ID).is_some());
        // 竖屏一套页面 ID（28..=55）也必须是合法页面。
        assert!(set_int(
            &mut cfg,
            "state_machine",
            config::portrait_page_id(config::ABOUT_PAGE_ID).unwrap()
        )
        .is_some());
    }

    #[test]
    fn set_int_only_accepts_plus_minus_180_direction() {
        let mut cfg = Config::default();
        assert!(set_int(&mut cfg, "lcd_change", 1).is_some());
        assert_eq!(cfg.lcd_change, 1);
        assert!(set_int(&mut cfg, "lcd_change", 0).is_some());
        // 旧版 90°/镜像方向值不再可用，绝不静默取模成别的东西。
        for bad in [2, 4, 5, 7, -1, 8] {
            assert_eq!(set_int(&mut cfg, "lcd_change", bad), None, "value={bad}");
        }
        assert_eq!(cfg.lcd_change, 0);
    }

    #[test]
    fn set_int_clamps_color_channels() {
        let mut cfg = Config::default();
        assert!(set_int(&mut cfg, "text_color_r", 300).is_some());
        assert_eq!(cfg.text_color_r, 255);
        assert!(set_int(&mut cfg, "text_color_b", -5).is_some());
        assert_eq!(cfg.text_color_b, 0);
    }

    #[test]
    fn set_str_handles_speed_unit_combo_keys() {
        let mut cfg = Config::default();
        assert!(set_str(&mut cfg, "speed_unit_bar1_mb", "#123456".to_string()).is_some());
        assert!(set_str(&mut cfg, "speed_unit_bar2_tb", "#654321".to_string()).is_some());
        // 不存在的键返回 None，调用方会报「值类型错误」
        assert_eq!(set_str(&mut cfg, "no_such_key", "x".to_string()), None);
    }
}

//! 网络数据页：天气、加密货币、热搜、电池、DeepSeek 余额、音乐、API 投屏。
//!
//! 共同节奏（对齐 Python）：
//! 1. 首帧清标志 + `LCD_ADD`
//! 2. 把缓存标记过期（保证切到该页立刻拉一次）
//! 3. `refresh_if_needed` 起后台线程取数（**当前帧不等**，先画旧数据/「获取中…」）
//! 4. 画文本 → 发送 → 等待
//!
//! 这样任何一页的网络抖动都不会让屏幕卡住。

use std::sync::Arc;

use crate::config;
use crate::config::color::Rgb;
use crate::device::runtime::Device;
use crate::pages::cache;
use crate::render::pages_render::cfg_color;
use crate::util::time_fmt::mono_secs;

/// 天气缓存键
pub const KEY_WEATHER: &str = "weather";
/// 行情缓存键
pub const KEY_CRYPTO: &str = "crypto";
/// 热搜缓存键
pub const KEY_HOT: &str = "hot";
/// 电池缓存键
pub const KEY_BATTERY: &str = "battery";
/// DeepSeek 余额缓存键
pub const KEY_DEEPSEEK: &str = "deepseek";
/// 音乐缓存键
pub const KEY_MUSIC: &str = "music";

// ==================== 天气 ====================

/// 天气页。
pub fn show_weather(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, KEY_WEATHER);

    let city = dev.rt().config.weather_city.clone();
    let factor = dev.power_factor();
    let c2 = city.clone();
    cache::refresh_if_needed(KEY_WEATHER, 60.0, factor, move || {
        let url = if c2.trim().is_empty() {
            "https://wttr.in/?format=j1".to_string()
        } else {
            format!("https://wttr.in/{}?format=j1", urlencode(c2.trim()))
        };
        let body = cache::http_get(&url, 8)?;
        cache::parse_weather(&body, c2.trim())
    });

    let text = cache::lines(KEY_WEATHER)
        .map(|l| l.join("  "))
        .or_else(|| cache::error(KEY_WEATHER))
        .unwrap_or_else(|| "获取中…".to_string());
    let cfg = dev.rt().config.clone();
    super::simple_text(
        dev,
        &text,
        16,
        cfg_color(&cfg.weather_text_color),
        cfg_color(&cfg.weather_bg_color),
    )?;
    dev.power_wait(0.5);
    Ok(())
}

// ==================== 加密行情 ====================

/// 加密货币行情页（最多 4 行）。
pub fn show_crypto(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, KEY_CRYPTO);

    let symbols = dev.rt().config.crypto_symbols.clone();
    let factor = dev.power_factor();
    cache::refresh_if_needed(KEY_CRYPTO, 60.0, factor, move || {
        let first = symbols
            .split(',')
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("BTC");
        let pair = cache::to_gate_pair(first);
        let url = format!("https://api.gateio.ws/api/v4/spot/tickers?currency_pair={pair}");
        let body = cache::http_get(&url, 8)?;
        cache::parse_crypto(&body, first)
    });

    let cfg = dev.rt().config.clone();
    let mut lines = cache::lines(KEY_CRYPTO).unwrap_or_default();
    if lines.is_empty() {
        lines = vec![cache::error(KEY_CRYPTO).unwrap_or_else(|| "获取中…".to_string())];
    }
    lines.truncate(4);
    for l in lines.iter_mut() {
        *l = l.chars().take(20).collect();
    }
    super::lines_text(
        dev,
        &lines,
        16,
        cfg_color(&cfg.crypto_text_color),
        cfg_color(&cfg.weather_bg_color),
        4,
        19,
        4,
    )?;
    dev.power_wait(0.5);
    Ok(())
}

// ==================== 热搜 ====================

/// 热搜页：分页 + 可选横向滚动。
pub fn show_hotsearch(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, KEY_HOT);

    let cfg = dev.rt().config.clone();
    let factor = dev.power_factor();
    // 自动刷新间隔：开了自动刷新就用配置值（至少 10 秒）
    let ttl = if cfg.hotsearch_auto_refresh != 0 {
        (cfg.hotsearch_interval as f64).max(10.0)
    } else {
        3600.0
    };
    cache::refresh_if_needed(KEY_HOT, ttl, factor, || {
        let body = cache::http_get("https://weibo.com/ajax/side/hotSearch", 8)?;
        cache::parse_hotsearch(&body)
    });

    let total = cfg.hotsearch_total.max(1) as usize;
    let mut lines = cache::lines(KEY_HOT)
        .unwrap_or_else(|| vec![cache::error(KEY_HOT).unwrap_or_else(|| "获取中…".to_string())]);
    lines.truncate(total);

    let page_interval = (cfg.hotsearch_page_interval as f64).max(0.5);
    let mut px = if cfg.hotsearch_font_auto != 0 {
        ((config::SHOW_HEIGHT as f64 / cfg.hotsearch_count.max(1) as f64) - 2.0)
            .clamp(8.0, 40.0) as u32
    } else {
        (cfg.hotsearch_font_size as u32).clamp(8, 72)
    };
    // 自动模式下：按最宽一行收字号，并强制关闭滚动（滚动会和分页打架）
    let scroll = cfg.hotsearch_scroll_enable != 0 && cfg.hotsearch_font_auto == 0;
    if cfg.hotsearch_font_auto != 0 {
        let longest = lines
            .iter()
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0)
            .max(1) as u32;
        while px > 8 {
            let probe: String = "测".repeat((longest as usize).min(40));
            if super::graph_pages::orbitron(px).is_none() {
                break;
            }
            px = crate::render::pages_render::fit_px(
                &probe,
                px,
                config::SHOW_WIDTH as i32 - 8,
                8,
            );
            break;
        }
    }

    let line_h = px as i32 + 2;
    let max_fit = ((config::SHOW_HEIGHT as i32) / line_h.max(1)).max(1) as usize;
    let count = (cfg.hotsearch_count.max(1) as usize).min(max_fit).max(1);
    let pages = lines.len().div_ceil(count).max(1);
    let page = ((mono_secs() / page_interval) as usize) % pages;
    let start = page * count;

    let bg = cfg_color(&cfg.hotsearch_bg_color);
    let fg = cfg_color(&cfg.hotsearch_text_color);
    let start_y = ((config::SHOW_HEIGHT as i32 - (lines.len().min(count) as i32) * line_h) / 2).max(0);

    if scroll {
        scroll_line(dev, &lines, px, fg, bg, &cfg)?;
        dev.power_wait(page_interval);
        return Ok(());
    }

    let mut out = Vec::new();
    for (i, line) in lines.iter().skip(start).take(count).enumerate() {
        let rank = start + i + 1;
        out.push(format!("{rank}.{line}"));
    }
    super::lines_text(dev, &out, px, fg, bg, start_y, line_h, 4)?;
    dev.power_wait(page_interval);
    Ok(())
}

/// 单行横向滚动（长文本用）。
fn scroll_line(
    dev: &Arc<Device>,
    lines: &[String],
    px: u32,
    fg: Rgb,
    bg: Rgb,
    cfg: &config::Config,
) -> Result<(), String> {
    use crate::render::font::{self, Anchor};
    let text = lines.first().cloned().unwrap_or_default();
    let mut canvas = crate::render::Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
    if let Some(f) = crate::render::pages_render::font(px) {
        let tw = f.measure(&text);
        let total_w = tw + 20;
        let speed = cfg.hotsearch_scroll_speed.max(0.1);
        let offset = ((mono_secs()) * speed * 10.0) as i32 % total_w.max(1);
        let x = config::SHOW_WIDTH as i32 - offset;
        let y = (config::SHOW_HEIGHT as i32 - px as i32) / 2;
        font::draw_text(&mut canvas, &text, x, y, Some(&f), fg, Anchor::LeftAscender);
        if x + tw < config::SHOW_WIDTH as i32 {
            font::draw_text(&mut canvas, &text, x + tw + 20, y, Some(&f), fg, Anchor::LeftAscender);
        }
    }
    super::send_canvas(dev, &canvas)
}

// ==================== 电池 ====================

/// 电池页：`powercfg /batteryreport` 取设计/满充容量。
pub fn show_battery(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, KEY_BATTERY);
    let factor = dev.power_factor();
    cache::refresh_if_needed(KEY_BATTERY, 300.0, factor, || {
        let tmp = std::env::temp_dir().join("msu2_battery_report.xml");
        let path = tmp.to_string_lossy().to_string();
        let _ = crate::util::proc::run_hidden(
            "powercfg",
            &["/batteryreport", "/output", &path, "/xml"],
            std::time::Duration::from_secs(15),
        );
        let xml = std::fs::read_to_string(&tmp).map_err(|e| format!("读电池报告失败：{e}"))?;
        let _ = std::fs::remove_file(&tmp);
        Ok(cache::parse_battery_xml(&xml))
    });

    let cfg = dev.rt().config.clone();
    let mut lines = cache::lines(KEY_BATTERY).unwrap_or_default();
    if lines.is_empty() {
        lines = vec![cache::error(KEY_BATTERY).unwrap_or_else(|| "获取中…".to_string())];
    }
    super::lines_text(
        dev,
        &lines,
        16,
        cfg_color(&cfg.weather_text_color),
        cfg_color(&cfg.weather_bg_color),
        8,
        22,
        4,
    )?;
    dev.power_wait(1.0);
    Ok(())
}

// ==================== DeepSeek 余额 ====================

/// DeepSeek 余额页。
pub fn show_deepseek(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, KEY_DEEPSEEK);
    let cfg = dev.rt().config.clone();
    let factor = dev.power_factor();
    let ttl = if cfg.deepseek_auto_refresh != 0 {
        (cfg.deepseek_refresh_interval as f64).max(30.0)
    } else {
        3600.0
    };
    cache::refresh_if_needed(KEY_DEEPSEEK, ttl, factor, || {
        let key = crate::util::env::get_key("DEEPSEEK_API_KEY")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "未配置 DEEPSEEK_API_KEY".to_string())?;
        let resp = ureq::get("https://api.deepseek.com/user/balance")
            .set("Authorization", &format!("Bearer {key}"))
            .set("Accept", "application/json")
            .timeout(std::time::Duration::from_secs(8))
            .call()
            .map_err(|e| e.to_string())?;
        let body = resp.into_string().map_err(|e| e.to_string())?;
        cache::parse_deepseek(&body)
    });

    let mut lines = cache::lines(KEY_DEEPSEEK).unwrap_or_default();
    if lines.is_empty() {
        lines = vec![cache::error(KEY_DEEPSEEK).unwrap_or_else(|| "获取中…".to_string())];
    }
    let px = if cfg.deepseek_font_auto != 0 {
        16
    } else {
        (cfg.deepseek_font_size as u32).clamp(8, 40)
    };
    super::lines_text(
        dev,
        &lines,
        px,
        cfg_color(&cfg.deepseek_text_color),
        cfg_color(&cfg.deepseek_bg_color),
        8,
        22,
        4,
    )?;
    dev.power_wait(0.5);
    Ok(())
}

// ==================== 音乐 ====================

/// 音乐播放信息页。
///
/// Windows 的 SMTC（系统媒体传输控件）没有稳定的免依赖接口；
/// Python 版靠 `winsdk`（WinRT 绑定）读，Rust 侧没有等价绑定。
/// 这里明确显示「需要 winsdk 才能读取」，**不编造歌名**。
pub fn show_music(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, KEY_MUSIC);
    let cfg = dev.rt().config.clone();
    let lines = vec![
        "音乐播放信息".to_string(),
        "本版本暂未支持".to_string(),
    ];
    super::lines_text(
        dev,
        &lines,
        14,
        cfg_color(&cfg.weather_text_color),
        cfg_color(&cfg.weather_bg_color),
        16,
        22,
        4,
    )?;
    dev.power_wait(1.0);
    Ok(())
}

// ==================== API 投屏 ====================

/// API 投屏页：显示最近一次由 API / Webhook 推来的文字。
pub fn show_api(dev: &Arc<Device>) -> Result<(), String> {
    first_and_invalidate(dev, "api");
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);

    // 有外部投屏帧就直接发帧（非覆盖模式下 Webhook/API 投屏走这条路径）。
    // 清帧后自动回到「等待请求」提示，与 Python `show_api()` 一致。
    {
        let key = crate::api::frames::device_key(Some(dev));
        if let Some(rgb) = crate::api::frames::get_frame(&key) {
            let canvas = crate::api::frames::rgb888_to_canvas(&rgb);
            super::send_canvas(dev, &canvas)?;
            dev.power_wait(0.05);
            return Ok(());
        }
    }

    let (text, until) = {
        let rt = dev.rt();
        (rt.overlay_text.clone(), rt.overlay_until)
    };
    let now = mono_secs();
    let display = if !text.is_empty() && now < until {
        text
    } else {
        let port = dev.rt().config.api_port;
        format!("API 等待请求 :{port}")
    };
    let cfg = dev.rt().config.clone();
    super::simple_text(
        dev,
        &display,
        16,
        cfg.text_color(),
        (0, 0, 0),
    )?;
    dev.power_wait(0.5);
    Ok(())
}

// ==================== 公共 ====================

/// 首帧清标志 + `LCD_ADD` + 强制刷新缓存。
fn first_and_invalidate(dev: &Arc<Device>, key: &'static str) {
    if super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT) {
        cache::invalidate(key);
    }
}

/// 极简 URL 编码（只处理城市名里可能出现的空格/中文）。
pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlencode_handles_chinese_and_space() {
        assert_eq!(urlencode("Beijing"), "Beijing");
        assert_eq!(urlencode("a b"), "a%20b");
        // 「北京」UTF-8 = E5 8C 97 E4 BA AC
        assert_eq!(urlencode("北京"), "%E5%8C%97%E4%BA%AC");
    }

    #[test]
    fn cache_keys_are_distinct() {
        let keys = [KEY_WEATHER, KEY_CRYPTO, KEY_HOT, KEY_BATTERY, KEY_DEEPSEEK, KEY_MUSIC];
        for i in 0..keys.len() {
            for j in (i + 1)..keys.len() {
                assert_ne!(keys[i], keys[j]);
            }
        }
    }
}

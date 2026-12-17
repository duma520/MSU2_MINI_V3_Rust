//! 图表类页面：网络流量、磁盘读写、仪表盘、硬件详情、自定义两项/多项。
//!
//! 柱状图的画法统一走 `pages_render::render_two_line_bars`，
//! 颜色按「速度单位」逐柱解析（`_speed_bar_color_resolver`），
//! 这是 Python v5.2x 引入的着色规则：同一个柱子按它代表的字节/秒
//! 落在 B/KB/MB/GB/TB 哪个档位取不同颜色。

use std::sync::Arc;

use crate::config;
use crate::config::color::Rgb;
use crate::device::runtime::Device;
use crate::hwmon;
use crate::render::font::{self, Anchor};
use crate::render::pages_render::{self as pr, cfg_color};
use crate::render::Canvas;
use crate::util::log;
use crate::util::time_fmt::mono_secs;

// ==================== 速度单位着色 ====================

/// 数值落在哪个速度单位档（0=B, 1=KB, 2=MB, 3=GB, 4=TB）。
pub fn speed_unit_index(bytes_per_sec: f64) -> usize {
    let v = bytes_per_sec.abs();
    if v < 1024.0 {
        0
    } else if v < 1024.0 * 1024.0 {
        1
    } else if v < 1024.0 * 1024.0 * 1024.0 {
        2
    } else if v < 1024.0 * 1024.0 * 1024.0 * 1024.0 {
        3
    } else {
        4
    }
}

/// 速度单位名（用于日志与 UI 展示）。
pub fn speed_unit_name(idx: usize) -> &'static str {
    ["B", "KB", "MB", "GB", "TB"].get(idx).copied().unwrap_or("B")
}

/// 取某一档的单位颜色（`bar1` / `bar2` 两行）。
pub fn unit_color(cfg: &config::Config, row: &str, bytes_per_sec: f64) -> Rgb {
    let unit = speed_unit_name(speed_unit_index(bytes_per_sec));
    let hex = cfg.speed_unit_color(row, unit);
    cfg_color(hex)
}

/// 先看自定义规则（`speed_color_rules`），命中就用规则色，否则退回单位色。
///
/// 规则字段：`row`（bar1/bar2/任意）、`op`（`>` `<` `>=` `<=` `==`）、
/// `value`、`unit`（可为空 = 不限单位）、`color`。
pub fn resolve_bar_color(cfg: &config::Config, row: &str, bytes_per_sec: f64) -> Rgb {
    // 只在启用时应用规则
    if cfg.speed_unit_color_enable != 0 {
        let unit = speed_unit_name(speed_unit_index(bytes_per_sec));
        for r in &cfg.speed_color_rules {
            if !r.row.is_empty() && r.row != row {
                continue;
            }
            if !r.unit.is_empty() && !r.unit.eq_ignore_ascii_case(unit) {
                continue;
            }
            // 规则里的 value 与当前值比较
            let hit = match r.op.trim() {
                ">" => bytes_per_sec > r.value,
                ">=" => bytes_per_sec >= r.value,
                "<" => bytes_per_sec < r.value,
                "<=" => bytes_per_sec <= r.value,
                "==" | "=" => (bytes_per_sec - r.value).abs() < f64::EPSILON,
                _ => false,
            };
            if hit {
                return cfg_color(&r.color);
            }
        }
    }
    unit_color(cfg, row, bytes_per_sec)
}

// ==================== 网络流量 ====================

/// 网络流量页：上下两行文字 + 两条柱状图。
pub fn show_netspeed(dev: &Arc<Device>) -> Result<(), String> {
    // 一次取齐：`dev.rt().a || dev.rt().b` 会在持锁期间再次加锁而自锁。
    let first = {
        let rt = dev.rt();
        rt.state_change == 1 || rt.netspeed_last.is_none()
    };
    if first {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
        // 减 1ms：保证第一帧能算出非零的 elapsed
        dev.rt().netspeed_last_time = mono_secs() - 0.001;
        dev.rt().netspeed_last = Some(crate::hwmon::sys_refresh::net_totals());
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    let now = mono_secs();
    let interval = dev.refresh_interval_secs();
    let (sent_total, recv_total) = crate::hwmon::sys_refresh::net_totals();
    // ⚠ 先把快照取成值再 match：`match dev.rt().netspeed_last { Some(v) => ...
    // dev.rt().netspeed_last_time ... }` 里 scrutinee 的临时守卫活到整个 match 结束，
    // 分支里再取 dev.rt() 就是同一线程自锁（实测切「网络流量监控」页卡死）。
    let last_snap = {
        let rt = dev.rt();
        (rt.netspeed_last, rt.netspeed_last_time)
    };
    let (last_total, last_time) = match last_snap {
        (Some(v), t) => (v, t),
        (None, _) => {
            dev.rt().netspeed_last = Some((sent_total, recv_total));
            dev.rt().netspeed_last_time = now;
            return Ok(());
        }
    };
    let dt = (now - last_time).max(0.001);
    let sent_rate = (sent_total.saturating_sub(last_total.0)) as f64 / dt;
    let recv_rate = (recv_total.saturating_sub(last_total.1)) as f64 / dt;

    // 半速抗锯齿：显示值 = 上一帧的一半 + 本帧测得的一半，两点平滑
    let new_half = ((sent_rate / 2.0) as u64, (recv_rate / 2.0) as u64);
    let prev_half = dev.rt().last_data_half;
    let shown_sent = (prev_half.0 + new_half.0) as f64;
    let shown_recv = (prev_half.1 + new_half.1) as f64;

    {
        let mut rt = dev.rt();
        rt.netspeed_last = Some((sent_total, recv_total));
        rt.netspeed_last_time = now;
        rt.last_data_half = new_half;
        rt.netspeed_plot.first.push(shown_sent);
        rt.netspeed_plot.second.push(shown_recv);
        rt.wait_time += interval - dt;
    }

    let (cfg, plot) = {
        let rt = dev.rt();
        (rt.config.clone(), rt.netspeed_plot.clone())
    };

    // 颜色两套：经典模式用通用文字色，否则用各自配置
    let (up_color, down_color, bar1, bar2, bg) = if cfg.netspeed_mode == "经典" {
        (
            cfg.text_color(),
            cfg.text_color(),
            crate::config::colors::BAR_COLOR_SENT,
            crate::config::colors::BAR_COLOR_RECV,
            cfg_color(&cfg.netspeed_bg_color),
        )
    } else {
        (
            cfg_color(&cfg.netspeed_up_color),
            cfg_color(&cfg.netspeed_down_color),
            cfg_color(&cfg.netspeed_bar1_color),
            cfg_color(&cfg.netspeed_bar2_color),
            cfg_color(&cfg.netspeed_bg_color),
        )
    };
    let _ = (bar1, bar2);

    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
    let resolve1 = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    let resolve2 = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    pr::render_two_line_bars(
        &mut canvas,
        "上传",
        "下载",
        shown_sent,
        shown_recv,
        up_color,
        down_color,
        &plot,
        bg,
        &resolve1,
        &resolve2,
    );
    super::send_canvas(dev, &canvas)?;

    let w = dev.rt().wait_time;
    if w > 0.0 {
        dev.power_wait(w);
    }
    Ok(())
}

// ==================== 磁盘读写 ====================

/// 磁盘读写页（三种模式：经典 / 经典2 / 网速样式）。
pub fn show_diskio(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.rt().diskio_last = None;
        dev.rt().diskio_last_time = mono_secs() - 0.001;
        dev.rt().diskio_plot = pr::PlotPair::default();
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    let now = mono_secs();
    let interval = dev.refresh_interval_secs();
    let (rd, wr) = crate::hwmon::sys_refresh::disk_totals();
    // 同 show_netspeed：match 的 scrutinee 不能是临时 `dev.rt()` 守卫，
    // 否则守卫活到整个 match 结束，分支里的 `dev.rt().diskio_last_time` 自锁。
    let last_snap = {
        let rt = dev.rt();
        (rt.diskio_last, rt.diskio_last_time)
    };
    let (rates, dt) = match last_snap {
        (Some((r0, w0)), t0) => {
            let dt = (now - t0).max(0.001);
            (
                (
                    (rd.saturating_sub(r0)) as f64 / dt,
                    (wr.saturating_sub(w0)) as f64 / dt,
                ),
                dt,
            )
        }
        (None, _) => ((0.0, 0.0), 1.0),
    };
    {
        let mut rt = dev.rt();
        rt.diskio_last = Some((rd, wr));
        rt.diskio_last_time = now;
        rt.diskio_plot.first.push(rates.0);
        rt.diskio_plot.second.push(rates.1);
        rt.wait_time += interval - dt;
    }

    let mode = {
        let m = dev.rt().config.diskio_mode.trim().to_string();
        if m.is_empty() {
            "经典".to_string()
        } else {
            m
        }
    };
    match mode.as_str() {
        "网速样式" => show_diskio_netspeed(dev, rates.0, rates.1)?,
        "经典2" => show_diskio_classic2(dev, rates.0, rates.1)?,
        _ => show_diskio_classic(dev, rates.0, rates.1)?,
    }

    let w = dev.rt().wait_time;
    if w > 0.0 {
        dev.power_wait(w);
    }
    Ok(())
}

/// 经典模式：最多三行文字（标题 / 读 / 写），字号自适应。
fn show_diskio_classic(dev: &Arc<Device>, read_s: f64, write_s: f64) -> Result<(), String> {
    let cfg = dev.rt().config.clone();
    let show_title = cfg.diskio_show_title != 0;
    let rows = if show_title { 3 } else { 2 };
    let mut px = if cfg.diskio_font_auto != 0 {
        ((config::SHOW_HEIGHT as i32 / rows) - 3).clamp(8, 40) as u32
    } else {
        (cfg.diskio_font_size as u32).clamp(8, 72)
    };
    // 自动缩到最长样例能放下（样例用「读 999.9 MB/s」）
    if cfg.diskio_font_auto != 0 {
        px = pr::fit_px("读 999.9 MB/s", px, config::SHOW_WIDTH as i32 - 4, 8);
    }

    let mut lines: Vec<(String, Rgb)> = Vec::new();
    if show_title {
        lines.push(("磁盘读写".to_string(), cfg_color(&cfg.diskio_title_color)));
    }
    lines.push((
        format!("读 {:.1} MB/s", read_s / 1048576.0),
        cfg_color(&cfg.diskio_read_color),
    ));
    lines.push((
        format!("写 {:.1} MB/s", write_s / 1048576.0),
        cfg_color(&cfg.diskio_write_color),
    ));

    let line_h = px as i32 + 3;
    let start_y = ((config::SHOW_HEIGHT as i32 - lines.len() as i32 * line_h) / 2).max(0);
    let bg = cfg_color(&cfg.diskio_bg_color);

    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
    if let Some(f) = pr::font(px) {
        for (i, (text, color)) in lines.iter().enumerate() {
            font::draw_text(
                &mut canvas,
                text,
                4,
                start_y + i as i32 * line_h,
                Some(&f),
                *color,
                Anchor::LeftAscender,
            );
        }
    }
    super::send_canvas(dev, &canvas)
}

/// 网速样式：两行「标签 + 数值」+ 两条柱状图。
fn show_diskio_netspeed(dev: &Arc<Device>, read_s: f64, write_s: f64) -> Result<(), String> {
    let cfg = dev.rt().config.clone();
    let mut px = if cfg.diskio_value_auto != 0 {
        ((config::SHOW_HEIGHT as i32 / 2) - 6).clamp(8, 40) as u32
    } else {
        (cfg.diskio_value_font_size as u32).clamp(8, 72)
    };
    if cfg.diskio_value_auto != 0 {
        px = pr::fit_px("读 999.9 MB/s", px, config::SHOW_WIDTH as i32 - 4, 8);
    }

    let bg = cfg_color(&cfg.diskio_bg_color);
    let label_color = cfg_color(&cfg.diskio_label_color);
    let read_color = cfg_color(&cfg.diskio_value_read_color);
    let write_color = cfg_color(&cfg.diskio_value_write_color);

    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);

    let y1 = (config::SHOW_HEIGHT as i32 / 4 - px as i32 / 2).max(0);
    let y2 = (config::SHOW_HEIGHT as i32 - config::SHOW_HEIGHT as i32 / 4 - px as i32 / 2).max(0);
    if let Some(f) = pr::font(px) {
        draw_label_value(&mut canvas, &f, "读", read_s, 0, y1, label_color, read_color);
        draw_label_value(&mut canvas, &f, "写", write_s, 0, y2, label_color, write_color);
    }

    let plot = dev.rt().diskio_plot.clone();
    let resolve1 = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    let resolve2 = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    draw_plot_bars(&mut canvas, &plot, bg, &resolve1, &resolve2);
    super::send_canvas(dev, &canvas)
}

/// 经典2：复用网速页的双行柱状布局，只是标签换成读/写。
fn show_diskio_classic2(dev: &Arc<Device>, read_s: f64, write_s: f64) -> Result<(), String> {
    let cfg = dev.rt().config.clone();
    let (read_color, write_color, bar1, bar2) = if cfg.netspeed_mode == "经典" {
        (
            cfg.text_color(),
            cfg.text_color(),
            crate::config::colors::BAR_COLOR_SENT,
            crate::config::colors::BAR_COLOR_RECV,
        )
    } else {
        (
            cfg_color(&cfg.netspeed_up_color),
            cfg_color(&cfg.netspeed_down_color),
            cfg_color(&cfg.netspeed_bar1_color),
            cfg_color(&cfg.netspeed_bar2_color),
        )
    };
    let _ = (bar1, bar2);
    let bg = cfg_color(&cfg.diskio_bg_color);
    let plot = dev.rt().diskio_plot.clone();
    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
    let resolve1 = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    let resolve2 = |row: &str, v: f64| resolve_bar_color(&cfg, row, v);
    pr::render_two_line_bars(
        &mut canvas,
        "读",
        "写",
        read_s,
        write_s,
        read_color,
        write_color,
        &plot,
        bg,
        &resolve1,
        &resolve2,
    );
    super::send_canvas(dev, &canvas)
}

/// 画「标签 + 数值」：标签用 label 色，数值用 value 色，紧贴标签右侧。
fn draw_label_value(
    canvas: &mut Canvas,
    f: &font::LoadedFont,
    label: &str,
    value: f64,
    x: i32,
    y: i32,
    label_color: Rgb,
    value_color: Rgb,
) {
    font::draw_text(canvas, label, x, y, Some(f), label_color, Anchor::LeftAscender);
    let lw = f.measure(label);
    let text = format!("{}", hwmon::sizeof_fmt(value, "B", 1024.0));
    font::draw_text(
        canvas,
        &text,
        x + lw + 2,
        y,
        Some(f),
        value_color,
        Anchor::LeftAscender,
    );
}

/// 只画柱状图（文字已经画好的场景）。
fn draw_plot_bars(
    canvas: &mut Canvas,
    plot: &pr::PlotPair,
    _bg: Rgb,
    resolve1: pr::BarColorFn<'_>,
    resolve2: pr::BarColorFn<'_>,
) {
    let start1 = config::SHOW_HEIGHT as i32 / 4 - 1;
    let start2 = config::SHOW_HEIGHT as i32 - config::SHOW_HEIGHT as i32 / 4 - 1;
    draw_one_bar_row(canvas, &plot.first.data, start1, resolve1);
    draw_one_bar_row(canvas, &plot.second.data, start2, resolve2);
}

fn draw_one_bar_row(canvas: &mut Canvas, values: &[f64], start_y: i32, resolve: pr::BarColorFn<'_>) {
    let min_draw = 1.0f64;
    let max_value = values.iter().copied().fold(min_draw, f64::max).max(min_draw);
    let y1 = config::IMAGE_HEIGHT as i32 + start_y;
    let percent = config::IMAGE_HEIGHT as f64 / max_value;
    let mut x0 = -(config::BAR_WIDTH as i32);
    let mut x1 = -1i32;
    for &v in values.iter().take((config::SHOW_WIDTH / config::BAR_WIDTH) as usize) {
        x0 += config::BAR_WIDTH as i32;
        x1 += config::BAR_WIDTH as i32;
        let h = (percent * v).round() as i32;
        if h <= 0 {
            continue;
        }
        canvas.fill_rect(x0, y1 - h, x1 - x0 + 1, h, resolve("", v));
    }
}


// ==================== 自定义两项图表 ====================

/// 自定义两项图表页：两个硬件数值 + 两条柱状图（字体用 Orbitron）。
pub fn show_custom_two_rows(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.rt().wait_time = 0.0;
        dev.rt().custom_plot = pr::PlotPair::default();
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    let portrait = super::portrait_layout::active_for(dev, config::CUSTOM1_PAGE_ID);
    let (names, displays) = {
        let rt = dev.rt();
        (rt.config.custom_selected_names.clone(), rt.config.custom_selected_displayname.clone())
    };

    let m = hwmon::monitor();
    let mut values = [0.0f64; 2];
    let mut texts = [String::from("--"), String::from("--")];
    let mut labels = [String::from("项目1"), String::from("项目2")];
    for i in 0..2 {
        if let Some(n) = names.get(i).filter(|s| !s.trim().is_empty()) {
            let (v, s) = m.value_formatted(n.trim());
            if let Some(v) = v {
                values[i] = v;
            }
            texts[i] = s;
        }
        if let Some(d) = displays.get(i).filter(|s| !s.trim().is_empty()) {
            labels[i] = d.trim().chars().take(8).collect();
        }
    }

    let dt = 1.0;
    {
        let mut rt = dev.rt();
        rt.custom_plot.first.push(values[0]);
        rt.custom_plot.second.push(values[1]);
        rt.wait_time += 1.0 - dt;
    }

    let plot = dev.rt().custom_plot.clone();
    let cfg = dev.rt().config.clone();
    let bg = cfg_color(&cfg.netspeed_bg_color);
    // 柱状图上限（对齐 Python：max(0.001, 值*2, 历史最大)）
    let max1 = values[0].abs().max(0.001) * 2.0;
    let max2 = values[1].abs().max(0.001) * 2.0;
    if portrait {
        // 竖屏专用排版：80×160 直接绘制（不经过横屏画布重排），上下各占 80px：
        // 文本行（标签 + 数值，放得下同一行，否则分两行）+ 柱状图。
        // 这样数值 "59.0%"、"3200.0 MHz" 不会被空列切块劈成两段。
        let fg = cfg.text_color();
        let mut p = Canvas::filled(80, 160, bg);
        draw_portrait_two_rows(&mut p, &cfg, &labels, &texts, fg, &plot, [max1, max2]);
        super::portrait_layout::send_portrait(dev, &p)?;
    } else {
        let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
        if let Some(f) = pr::font(16) {
            let fg = cfg.text_color();
            // 对齐 Python `"%-6s %-s"`（最小宽 6，不是 8，否则 160px 画布会多占 2 字宽把值尾截掉）。
            let t1 = format!("{:<6} {}", pad6(&labels[0]), texts[0]);
            let t2 = format!("{:<6} {}", pad6(&labels[1]), texts[1]);
            font::draw_text(&mut canvas, &t1, 0, 0, Some(&f), fg, Anchor::LeftAscender);
            font::draw_text(
                &mut canvas,
                &t2,
                0,
                (config::SHOW_HEIGHT / 2) as i32,
                Some(&f),
                fg,
                Anchor::LeftAscender,
            );
            // 标签用 Orbitron（有就用，没有就退回黑体已画好的那份）
            let _ = orbitron(16);
        }
        draw_one_bar_row(&mut canvas, &scaled(&plot.first.data, max1), config::SHOW_HEIGHT as i32 / 4 - 1, &|_, v: f64| resolve_bar_color(&cfg, "bar1", v));
        draw_one_bar_row(
            &mut canvas,
            &scaled(&plot.second.data, max2),
            config::SHOW_HEIGHT as i32 - config::SHOW_HEIGHT as i32 / 4 - 1,
            &|_, v: f64| resolve_bar_color(&cfg, "bar2", v),
        );
        super::send_canvas(dev, &canvas)?;
    }
    let w = dev.rt().wait_time;
    if w > 0.0 {
        dev.power_wait(w);
    }
    Ok(())
}

/// 竖屏自定义两项图表：上下两块各 80px，文本在上、柱状图在下（宽度按 80px 居中，取最近样本）。
fn draw_portrait_two_rows(
    c: &mut Canvas,
    cfg: &config::Config,
    labels: &[String; 2],
    texts: &[String; 2],
    fg: crate::config::color::Rgb,
    plot: &pr::PlotPair,
    maxes: [f64; 2],
) {
    const W: i32 = 80;
    const MAX_W: i32 = 74;
    let fit = |text: &str, base: u32| -> Option<(crate::render::font::LoadedFont, u32)> {
        for sz in [base, base.saturating_sub(2), 10] {
            if let Some(f) = pr::font(sz) {
                if f.measure(text) <= MAX_W {
                    return Some((f, sz));
                }
            }
        }
        None
    };
    for row in 0..2usize {
        let y0 = row as i32 * 80;
        let label = labels[row].trim();
        let value = texts[row].trim();
        let combined = format!("{label} {value}");
        if let Some(f) = pr::font(14) {
            if f.measure(&combined) <= MAX_W {
                font::draw_text(c, &combined, 3, y0 + 4, Some(&f), fg, Anchor::LeftAscender);
            } else {
                if let Some((fl, sz)) = fit(label, 14) {
                    font::draw_text(c, label, 3, y0 + 2, Some(&fl), fg, Anchor::LeftAscender);
                    let _ = sz;
                }
                if let Some((fv, _)) = fit(value, 14) {
                    font::draw_text(c, value, 3, y0 + 18, Some(&fv), fg, Anchor::LeftAscender);
                }
            }
        }
        // 柱状图：基线 y0+78，最高 40px；取最近 n 个样本（n = 屏宽/BAR_WIDTH）。
        let (data, key) = if row == 0 { (&plot.first.data, "bar1") } else { (&plot.second.data, "bar2") };
        let maxv = maxes[row].max(0.001);
        let bar_w = config::BAR_WIDTH as i32;
        let n = (W / bar_w.max(1)).max(1) as usize;
        let total = data.len();
        let skip = total.saturating_sub(n);
        let slice: Vec<f64> = data.iter().skip(skip).copied().collect();
        let x0 = (W - slice.len() as i32 * bar_w).max(0) / 2;
        let baseline = y0 + 78;
        for (i, raw) in slice.iter().enumerate() {
            let norm = (raw / maxv).clamp(0.0, 1.0);
            let h = (norm * 40.0).round() as i32;
            if h <= 0 {
                continue;
            }
            let color = resolve_bar_color(cfg, key, norm);
            c.fill_rect(x0 + i as i32 * bar_w, baseline - h, bar_w, h, color);
        }
    }
}

fn pad6(s: &str) -> String {
    let n = s.chars().count();
    if n >= 6 {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(6 - n))
    }
}

/// 把历史采样按各自上限归一化到 0~1（画柱时再乘回 IMAGE_HEIGHT）。
fn scaled(data: &[f64], max: f64) -> Vec<f64> {
    let m = max.max(0.001);
    data.iter().map(|v| (v / m).clamp(0.0, 1.0)).collect()
}

/// 取 Orbitron 粗体（网络速度用），缺失返回 None。
pub fn orbitron(px: u32) -> Option<font::LoadedFont> {
    font::FontSet::try_load("./Orbitron-Bold.ttf", px)
}

// ==================== 完全自定义（MiniMark） ====================

/// 完全自定义页：跑 MiniMark 模板。
pub fn show_full_custom(dev: &Arc<Device>) -> Result<(), String> {
    let template = dev.rt().config.full_custom_template.clone();
    if template.trim().is_empty() {
        let bg = (255, 255, 255);
        return super::simple_text(dev, "未配置模板", 16, (0, 0, 0), bg);
    }

    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);

    let lines: Vec<String> = template.lines().map(|s| s.trim_end_matches('\r').to_string()).collect();
    let records = build_records(dev);
    let frame_time = mono_secs();

    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (255, 255, 255));
    let mut parser = crate::render::minimark::Parser::new();
    parser.reset();
    parser.render(&mut canvas, &lines, Some(&records), Some(frame_time));
    // 解析器对未知指令静默忽略（与 Python 一致），所以这里不会再抛错；
    // 真正需要报警的是「画完还是纯白」——那通常意味着模板写错了指令。
    if records.is_empty() && !template.contains('v') {
        log::throttled(
            &format!("minimark_empty:{}", dev.index),
            "自定义模板里没有任何变量，画面可能只有静态内容",
            120.0,
        );
    }
    super::send_canvas(dev, &canvas)?;
    dev.power_wait(0.5);
    Ok(())
}

/// 组装 MiniMark 的变量字典：键是 1-based 序号字符串。
///
/// 变量 v1.. 取「显示多项数值」页的 `custom_selected_names_tech`（对齐 Python
/// `get_full_custom_im` :9117/:9127）；`custom_selected_names` 是「显示两项图表」页的。
fn build_records(dev: &Arc<Device>) -> crate::render::minimark::RecordDict {
    let cfg = dev.rt().config.clone();
    build_records_from(&cfg)
}

/// 纯配置版变量表（窗口实时预览与真机页共用，保证预览和屏幕显示一致）。
pub fn build_records_from(cfg: &config::Config) -> crate::render::minimark::RecordDict {
    use std::collections::HashMap;
    let m = hwmon::monitor();
    let mut map: HashMap<String, (String, Option<String>)> = HashMap::new();
    for (i, name) in cfg.custom_selected_names_tech.iter().enumerate() {
        let idx = (i + 1).to_string();
        if name.trim().is_empty() {
            map.insert(idx, ("--".to_string(), None));
            continue;
        }
        let (v, s) = m.value_formatted(name.trim());
        map.insert(idx, (s, v.map(|x| format!("{x:.1}"))));
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_unit_buckets() {
        assert_eq!(speed_unit_index(0.0), 0);
        assert_eq!(speed_unit_index(1023.0), 0);
        assert_eq!(speed_unit_index(1024.0), 1);
        assert_eq!(speed_unit_index(1024.0 * 1024.0), 2);
        assert_eq!(speed_unit_index(1024.0 * 1024.0 * 1024.0), 3);
        assert_eq!(speed_unit_index(1024.0 * 1024.0 * 1024.0 * 1024.0), 4);
    }

    #[test]
    fn unit_names() {
        assert_eq!(speed_unit_name(0), "B");
        assert_eq!(speed_unit_name(2), "MB");
        assert_eq!(speed_unit_name(9), "B");
    }

    #[test]
    fn resolve_color_uses_rules_when_enabled() {
        let mut cfg = config::Config::default();
        cfg.speed_unit_color_enable = 1;
        cfg.speed_color_rules = vec![config::settings::SpeedColorRule {
            row: "bar1".to_string(),
            op: ">".to_string(),
            value: 1000.0,
            unit: String::new(),
            color: "#ff0000".to_string(),
        }];
        // 超过阈值的走规则色
        assert_eq!(resolve_bar_color(&cfg, "bar1", 5000.0), (255, 0, 0));
        // 未超过的走单位色（默认马卡龙）
        assert_ne!(resolve_bar_color(&cfg, "bar1", 10.0), (255, 0, 0));
    }

    #[test]
    fn resolve_color_ignores_rules_when_disabled() {
        let mut cfg = config::Config::default();
        cfg.speed_unit_color_enable = 0;
        cfg.speed_color_rules = vec![config::settings::SpeedColorRule {
            row: "bar1".to_string(),
            op: ">".to_string(),
            value: 0.0,
            unit: String::new(),
            color: "#ff0000".to_string(),
        }];
        assert_ne!(resolve_bar_color(&cfg, "bar1", 5000.0), (255, 0, 0));
    }

    // `hwdetail_formatting` / `gauge_kind_maxima` 已随实现搬进 `gauge_pages::tests`。

    #[test]
    fn scaled_normalizes() {
        let s = scaled(&[0.0, 5.0, 10.0], 10.0);
        assert_eq!(s, vec![0.0, 0.5, 1.0]);
    }

    #[test]
    fn pad6_char_based() {
        assert_eq!(pad6("北京").chars().count(), 6);
        assert_eq!(pad6("1234567890"), "1234567890");
    }
}

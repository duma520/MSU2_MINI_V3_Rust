//! 文字类页面：跑马灯、延迟、进程、番茄钟、纪念日、待办、世界时钟、农历、关于。
//!
//! 这些页面全走「画布 → 整帧发送」路径。字体统一 `./simhei.ttf`，
//! 字号/坐标/行距逐页对齐 Python 原实现（改一个像素都可能挤掉最后一个字）。

use std::sync::Arc;

use crate::config;
use crate::config::color::Rgb;
use crate::device::runtime::Device;
use crate::render::font::{self, Anchor};
use crate::render::pages_render::{cfg_color, font as page_font};
use crate::render::Canvas;
use crate::util::log;
use crate::util::time_fmt::mono_secs;

// ==================== 关于 ====================

/// 关于页：程序信息（静态，指纹固定）。
pub fn show_about(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let lines = about_lines();
    // 竖屏：直接按文本行折行（逐行保留日期/网址标点断点），不经过横屏画布的空列切块，
    // 否则列切块会把 "2026-12-17" / "github.com/duma520" 在字符间隙劈成两段。
    if super::portrait_layout::active_for(dev, config::ABOUT_PAGE_ID) {
        // 80px 宽下用 12px：网址 "github.com/duma520" 正好能在 '/' 后断成 "github.com/" + "duma520"，
        // 14px 时前缀略超 72px 会在 "github." 后断，域名的点显得断得别扭。
        let c = super::portrait_layout::lines_canvas(&lines, 12, (255, 255, 255), (0, 0, 0));
        super::portrait_layout::send_portrait(dev, &c)?;
        dev.power_wait(5.0);
        return Ok(());
    }
    let mut c = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (0, 0, 0));
    if let Some(f) = page_font(14) {
        for (i, line) in lines.iter().take(5).enumerate() {
            font::draw_text(
                &mut c,
                line,
                4,
                i as i32 * 15,
                Some(&f),
                (255, 255, 255),
                Anchor::LeftAscender,
            );
        }
    }
    super::send_canvas(dev, &c)?;
    dev.power_wait(5.0);
    Ok(())
}

/// 关于页的文本行。
pub fn about_lines() -> Vec<String> {
    vec![
        format!("{} v{}", config::PROGRAM_TITLE, config::PROGRAM_VERSION),
        format!("作者 {}", config::PROGRAM_AUTHOR),
        format!("许可证 {}", config::PROGRAM_LICENSE),
        format!("构建 {}", config::PROGRAM_BUILD_DATE),
        "github.com/duma520".to_string(),
    ]
}

// ==================== 跑马灯 ====================

/// 滚动文字页：文字从右往左滚，滚出左边界后从右侧补一份实现无缝循环。
pub fn show_marquee(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        dev.rt().marquee_offset = 0.0;
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }

    let (text, px, color, bg, speed, offset) = {
        let rt = dev.rt();
        let t = if rt.config.marquee_text.trim().is_empty() {
            " ".to_string()
        } else {
            rt.config.marquee_text.clone()
        };
        (
            t,
            rt.config.marquee_font_size.max(8) as u32,
            cfg_color(&rt.config.marquee_color),
            cfg_color(&rt.config.marquee_bg_color),
            (rt.config.marquee_speed as f64).max(0.5),
            rt.marquee_offset,
        )
    };

    // 竖屏跑马灯：竖屏专用纵向滚动。横屏画布只含「当前窗口可见片段」，重排它只会得到残片；
    // 这里直接对完整文字折行后整页滚动（配置项与速度、颜色、字号照旧生效）。
    if super::portrait_layout::active_for(dev, config::MARQUEE_PAGE_ID) {
        let c = super::portrait_layout::marquee_canvas(&text, px, color, bg, offset);
        let cur = offset + speed;
        dev.rt().marquee_offset = if cur > 1.0e7 { 0.0 } else { cur };
        super::portrait_layout::send_portrait(dev, &c)?;
        dev.power_wait(0.05);
        return Ok(());
    }

    let mut c = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
    let text_w = match page_font(px) {
        Some(f) => {
            let w = f.measure(&text);
            let total = config::SHOW_WIDTH as i32 + w + 20;
            let off = (offset as i32).rem_euclid(total.max(1));
            let x = config::SHOW_WIDTH as i32 - off;
            let y = (config::SHOW_HEIGHT as i32 - px as i32) / 2;
            font::draw_text(&mut c, &text, x, y, Some(&f), color, Anchor::LeftAscender);
            // 尾巴也快进屏时，右侧再画一份 → 无缝
            if x + w < config::SHOW_WIDTH as i32 {
                font::draw_text(
                    &mut c,
                    &text,
                    x + w + 20,
                    y,
                    Some(&f),
                    color,
                    Anchor::LeftAscender,
                );
            }
            w
        }
        None => 0,
    };
    let _ = text_w;

    let cur = offset + speed;
    dev.rt().marquee_offset = if cur > 1.0e7 { 0.0 } else { cur };

    super::send_canvas(dev, &c)?;
    dev.power_wait(0.05);
    Ok(())
}

// ==================== 网络延迟 ====================

/// 延迟页：显示 `ping_result`（由后台 `ping_worker` 更新）。
pub fn show_ping(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let text = dev.rt().ping_result.clone();
    let back = cfg_color(&dev.rt().config.netspeed_bg_color);
    // 先把颜色取成值：`super::simple_text(dev, ..., dev.rt().config.text_color(), ...)`
    // 里的 `dev.rt()` 守卫是临时值，会活到整条语句结束——simple_text 内部的
    // send_canvas 再取 dev.rt() 就是同一线程自锁（实测切到「网络延迟测试」页必卡死）。
    let front = dev.rt().config.text_color();
    super::simple_text(dev, &text, 20, front, back)?;
    dev.power_wait(0.5);
    Ok(())
}

/// 后台 ping 循环：只在 ping 页时真去打点。
pub fn ping_worker(dev: Arc<Device>) {
    log::info("网络延迟线程启动");
    loop {
        if !dev.is_alive_flag() {
            break;
        }
        if dev.is_connected() && dev.rt().state_machine == config::PING_PAGE_ID {
            let host = dev.rt().config.ping_host.clone();
            let result = run_ping(&host);
            dev.rt().ping_result = result;
            dev.rt().state_change = 1;
        }
        let factor = dev.power_factor();
        std::thread::sleep(std::time::Duration::from_secs_f64(1.0 * factor));
    }
    log::info("网络延迟线程退出");
}

/// 打一次 `ping -n 1 -w 1000 <host>` 并解析。
///
/// 输出示例（中文系统）：`来自 8.8.8.8 的回复: 字节=32 时间=12ms TTL=118`
pub fn run_ping(host: &str) -> String {
    let host = if host.trim().is_empty() {
        "114.114.114.114"
    } else {
        host.trim()
    };
    let out = crate::util::proc::run_hidden(
        "ping",
        &["-n", "1", "-w", "1000", host],
        std::time::Duration::from_secs(3),
    );
    let text = match out {
        Ok(t) => t,
        Err(_) => return format!("{host}: 失败"),
    };
    // 优先抓毫秒数
    if let Some(ms) = extract_ping_ms(&text) {
        return format!("{host}: {ms}ms");
    }
    if text.contains("TTL=") || text.contains("ttl=") {
        return format!("{host}: 通");
    }
    format!("{host}: 超时")
}

/// 从 ping 输出里抓毫秒数（兼容「时间=12ms」「time=12ms」「时间<1ms」）。
pub fn extract_ping_ms(text: &str) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_lowercase();
        let pos = lower
            .find("时间=")
            .map(|p| p + "时间=".len())
            .or_else(|| lower.find("时间<").map(|p| p + "时间<".len()))
            .or_else(|| lower.find("time=").map(|p| p + "time=".len()))
            .or_else(|| lower.find("time<").map(|p| p + "time<".len()));
        let Some(p) = pos else { continue };
        let digits: String = line[p..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return Some(digits);
        }
    }
    None
}

// ==================== 进程监控 ====================

/// 进程页：按内存占用倒序，每页 5 行，每 3 秒翻页。
pub fn show_proc(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let count = dev.rt().config.proc_count.max(1) as usize;
    let tops = crate::hwmon::sys_refresh::top_processes(count);
    if tops.is_empty() {
        let back = cfg_color(&dev.rt().config.proc_bg_color);
        return super::simple_text(dev, "暂无进程信息", 16, (255, 255, 255), back);
    }

    const PER_PAGE: usize = 5;
    let pages = tops.len().div_ceil(PER_PAGE).max(1);
    let page = ((mono_secs() / 3.0) as usize) % pages;
    let start = page * PER_PAGE;

    let mut lines = Vec::new();
    for (i, (name, mem)) in tops.iter().skip(start).take(PER_PAGE).enumerate() {
        let rank = start + i + 1;
        // 名字截 10 个字符（按字符，避免切坏中文）
        let short: String = name.chars().take(10).collect();
        lines.push(format!("{}.{} {:.0}M", rank, short, *mem as f64 / 1048576.0));
    }

    let back = cfg_color(&dev.rt().config.proc_bg_color);
    let front = cfg_color(&dev.rt().config.proc_text_color);
    super::lines_text(dev, &lines, 14, front, back, 0, 15, 4)?;
    dev.power_wait(1.0);
    Ok(())
}

// ==================== 番茄钟 ====================

/// 番茄钟页：`▶ 24:59` / `⏸ 24:59`。
pub fn show_timer(dev: &Arc<Device>) -> Result<(), String> {
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        let mins = dev.rt().config.timer_minutes.max(1);
        let mut rt = dev.rt();
        rt.timer_remaining = mins as i64 * 60;
        rt.timer_running = true;
        rt.timer_last_tick = mono_secs();
    }

    // 走时
    {
        let now = mono_secs();
        let last = dev.rt().timer_last_tick;
        let elapsed = ((now - last) / 1000.0) as i64;
        if elapsed > 0 {
            let mut rt = dev.rt();
            if rt.timer_running && rt.timer_remaining > 0 {
                rt.timer_remaining = (rt.timer_remaining - elapsed).max(0);
            }
            rt.timer_last_tick = last + elapsed as f64 * 1000.0;
        }
    }

    let (remaining, running) = {
        let rt = dev.rt();
        (rt.timer_remaining, rt.timer_running)
    };
    // 状态前缀用 ASCII：字体缺 ▶/⏸ 字形时会画成方框（竖屏实拍效果图里踩到过）。
    let text = format!(
        "{} {:02}:{:02}",
        if running { ">" } else { "||" },
        remaining / 60,
        remaining % 60
    );
    let front = cfg_color(&dev.rt().config.timer_text_color);
    let back = cfg_color(&dev.rt().config.time_bg_color);
    super::simple_text(dev, &text, 30, front, back)?;
    dev.power_wait(0.2);
    Ok(())
}

// ==================== 纪念日 ====================

/// 纪念日指纹（内容 + 今天日期，日期变了要重算天数）。
pub fn memo_fingerprint(dev: &Arc<Device>) -> String {
    let items = dev.rt().config.memo_items.join(",");
    format!("memo{items}|{}", crate::util::time_fmt::now_date())
}

/// 纪念日页：`名称 123天`，最多 4 行。
pub fn show_memo(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let lines = memo_lines(&dev.rt().config.memo_items);
    let back = cfg_color(&dev.rt().config.memo_bg_color);
    let front = cfg_color(&dev.rt().config.memo_text_color);
    super::lines_text(dev, &lines, 16, front, back, 6, 18, 4)?;
    dev.power_wait(1.0);
    Ok(())
}

/// 计算纪念日行文本。
pub fn memo_lines(items: &[String]) -> Vec<String> {
    use chrono::{Datelike, Local, NaiveDate};
    let today = Local::now().date_naive();
    let mut out = Vec::new();
    for raw in items.iter().filter(|s| !s.trim().is_empty()) {
        // 格式 "名称|MM-DD"（也容忍 "名称|M-D"）
        let (name, md) = match raw.split_once('|') {
            Some(v) => v,
            None => continue,
        };
        let parts: Vec<&str> = md.trim().split('-').collect();
        if parts.len() < 2 {
            continue;
        }
        let m: u32 = parts[0].trim().parse().unwrap_or(0);
        let d: u32 = parts[1].trim().parse().unwrap_or(0);
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            continue;
        }
        // 今年的那天；已过就顺延到明年
        let mut target = NaiveDate::from_ymd_opt(today.year(), m, d);
        if target.is_none() || target.unwrap() < today {
            target = NaiveDate::from_ymd_opt(today.year() + 1, m, d);
        }
        let Some(target) = target else { continue };
        let days = (target - today).num_days();
        let short: String = name.trim().chars().take(10).collect();
        out.push(format!("{short} {days}天"));
        if out.len() >= 4 {
            break;
        }
    }
    if out.is_empty() {
        out.push("暂无纪念日".to_string());
    }
    out
}

// ==================== 待办 ====================

/// 待办指纹。
pub fn todo_fingerprint(dev: &Arc<Device>) -> String {
    format!("todo{}", dev.rt().config.todo_items.join(","))
}

/// 待办页：`□ 内容`，最多 5 行。
pub fn show_todo(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    // 竖屏版宽度只有 80px：横屏的「截 16 字」会把较长条目截掉后半句，
    // 这里不再预截断，交给竖屏折行按整页高度自动缩字号排完整内容。
    let portrait = super::portrait_layout::active_for(dev, config::TODO_PAGE_ID);
    let items = dev.rt().config.todo_items.clone();
    let lines = todo_lines_for(&items, if portrait { 64 } else { 16 });
    let back = cfg_color(&dev.rt().config.memo_bg_color);
    let front = cfg_color(&dev.rt().config.todo_text_color);
    super::lines_text(dev, &lines, 14, front, back, 0, 15, 4)?;
    dev.power_wait(1.0);
    Ok(())
}

/// 生成待办行文本（前缀 `□ `，截 16 字）。
pub fn todo_lines(items: &[String]) -> Vec<String> {
    todo_lines_for(items, 16)
}

/// 生成待办行文本（前缀 `□ `，按 `max_chars` 预截断）。横屏用 16，竖屏用 64。
pub fn todo_lines_for(items: &[String], max_chars: usize) -> Vec<String> {
    let mut out: Vec<String> = items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .take(5)
        .map(|s| {
            let short: String = s.chars().take(max_chars).collect();
            format!("□ {short}")
        })
        .collect();
    if out.is_empty() {
        out.push("暂无待办".to_string());
    }
    out
}

// ==================== 世界时钟 ====================

/// 世界时钟页：`名称 14:30`，每页 4 个，每 4 秒翻页。
pub fn show_worldclock(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let zones = parse_zones(&dev.rt().config.clock_zones);
    let (lines, _) = worldclock_lines(&zones, mono_secs());
    let back = cfg_color(&dev.rt().config.time_bg_color);
    let front = cfg_color(&dev.rt().config.clock_text_color);
    super::lines_text(dev, &lines, 16, front, back, 4, 19, 4)?;
    dev.power_wait(1.0);
    Ok(())
}

/// 解析 `名称|偏移,名称|偏移`。
pub fn parse_zones(text: &str) -> Vec<(String, i32)> {
    let mut out = Vec::new();
    for item in text.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (name, off) = match item.split_once('|') {
            Some(v) => v,
            None => continue,
        };
        let off: i32 = off.trim().parse().unwrap_or(0);
        let name: String = name.trim().chars().take(6).collect();
        if name.is_empty() {
            continue;
        }
        out.push((name, off.clamp(-12, 14)));
    }
    out
}

/// 生成当前这一页的世界时钟行（每页 4 个，按时间翻页）。
pub fn worldclock_lines(zones: &[(String, i32)], now_secs: f64) -> (Vec<String>, usize) {
    if zones.is_empty() {
        return (vec!["未配置时区".to_string()], 0);
    }
    const PER_PAGE: usize = 4;
    let pages = zones.len().div_ceil(PER_PAGE).max(1);
    let page = ((now_secs / 4.0) as usize) % pages;
    let start = page * PER_PAGE;
    let mut out = Vec::new();
    for (name, off) in zones.iter().skip(start).take(PER_PAGE) {
        let hhmm = crate::util::time_fmt::hhmm_with_offset(*off);
        // 名称左对齐补到 6 宽（对齐 Python 的 "%-6s"）
        out.push(format!("{:<6} {}", pad_width(name, 6), hhmm));
    }
    (out, page)
}

/// 按**字符数**左补齐（`format!` 的宽度对中文按字节估算，会错位）。
fn pad_width(s: &str, width: usize) -> String {
    let n = s.chars().count();
    if n >= width {
        s.to_string()
    } else {
        format!("{}{}", s, " ".repeat(width - n))
    }
}

// ==================== 农历 ====================

/// 农历页：公历日期 / 农历年月 / 生肖，三行三色。
pub fn show_lunar(dev: &Arc<Device>) -> Result<(), String> {
    super::first_frame(dev, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    let (l1, l2, l3) = lunar_lines();
    // 竖屏：三行分别带色折行排版，日期/农历行不会在空列处被撕裂。
    if super::portrait_layout::active_for(dev, config::LUNAR_PAGE_ID) {
        let cols: Vec<(String, Rgb)> = vec![
            (l1.clone(), (255, 255, 255)),
            (l2.clone(), (255, 200, 0)),
            (l3.clone(), (255, 255, 255)),
        ];
        let c = super::portrait_layout::lines_canvas_multi(&cols, 18, (0, 0, 0));
        super::portrait_layout::send_portrait(dev, &c)?;
        dev.power_wait(1.0);
        return Ok(());
    }
    let mut c = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (0, 0, 0));
    if let Some(f) = page_font(18) {
        font::draw_text(&mut c, &l1, 4, 4, Some(&f), (255, 255, 255), Anchor::LeftAscender);
        font::draw_text(&mut c, &l2, 4, 30, Some(&f), (255, 200, 0), Anchor::LeftAscender);
        font::draw_text(&mut c, &l3, 4, 56, Some(&f), (255, 255, 255), Anchor::LeftAscender);
    }
    super::send_canvas(dev, &c)?;
    dev.power_wait(1.0);
    Ok(())
}

/// 生成农历三行文本。
pub fn lunar_lines() -> (String, String, String) {
    use chrono::{Datelike, Local};
    let today = Local::now().date_naive();
    let l = crate::util::lunar::from_date(today);
    let line1 = format!("{}-{:02}-{:02}", today.year(), today.month(), today.day());
    let line2 = format!("{}年{}{}", l.ganzhi(), l.month_cn(), l.day_cn());
    let line3 = format!("属{}", l.shengxiao());
    (line1, line2, line3)
}

/// 把 RGB 颜色按可读性提高（暗背景上的字）。
pub fn readable(fg: Rgb, bg: Rgb) -> Rgb {
    if crate::config::color::contrast(fg, bg) >= 4.5 {
        fg
    } else {
        (255, 255, 255)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_ms_extraction() {
        assert_eq!(
            extract_ping_ms("来自 8.8.8.8 的回复: 字节=32 时间=12ms TTL=118"),
            Some("12".to_string())
        );
        assert_eq!(
            extract_ping_ms("Reply from 1.1.1.1: bytes=32 time=8ms TTL=57"),
            Some("8".to_string())
        );
        assert_eq!(extract_ping_ms("请求超时。"), None);
    }

    #[test]
    fn memo_days_are_future() {
        let items = vec!["生日|01-01".to_string(), "坏格式".to_string()];
        let l = memo_lines(&items);
        assert_eq!(l.len(), 1);
        assert!(l[0].contains("天"));
        let days: i64 = l[0]
            .split(' ')
            .nth(1)
            .unwrap()
            .trim_end_matches('天')
            .parse()
            .unwrap();
        assert!((0..=366).contains(&days));
    }

    #[test]
    fn memo_empty_placeholder() {
        assert_eq!(memo_lines(&[]), vec!["暂无纪念日".to_string()]);
    }

    #[test]
    fn todo_prefix_and_clip() {
        let items = vec!["  一二三四五六七八九十一二三四五六七八九".to_string()];
        let l = todo_lines(&items);
        assert!(l[0].starts_with("□ "));
        // 16 个字 + "□ "
        assert_eq!(l[0].chars().count(), 18);
    }

    #[test]
    fn todo_empty_placeholder() {
        assert_eq!(todo_lines(&["".to_string(), "  ".to_string()]), vec!["暂无待办".to_string()]);
    }

    #[test]
    fn zones_parse() {
        let z = parse_zones("北京|8,纽约|-5, 无效,伦敦|0");
        assert_eq!(z.len(), 3);
        assert_eq!(z[0].0, "北京");
        assert_eq!(z[0].1, 8);
        assert_eq!(z[1].1, -5);
    }

    #[test]
    fn worldclock_pages_by_time() {
        let z = vec![
            ("A".to_string(), 0),
            ("B".to_string(), 1),
            ("C".to_string(), 2),
            ("D".to_string(), 3),
            ("E".to_string(), 4),
        ];
        let (lines, page) = worldclock_lines(&z, 0.0);
        assert_eq!(page, 0);
        assert_eq!(lines.len(), 4);
        let (_, page2) = worldclock_lines(&z, 4.0);
        assert_eq!(page2, 1);
    }

    #[test]
    fn pad_uses_char_count() {
        assert_eq!(pad_width("北京", 6).chars().count(), 6);
        assert_eq!(pad_width("ABCDEFGH", 6), "ABCDEFGH");
    }

    #[test]
    fn lunar_lines_have_three_rows() {
        let (a, b, c) = lunar_lines();
        assert!(a.contains('-'));
        assert!(b.contains('年'));
        assert!(c.starts_with("属"));
    }

    #[test]
    fn about_has_version() {
        let l = about_lines();
        assert!(l[0].contains(&config::PROGRAM_VERSION));
    }
}

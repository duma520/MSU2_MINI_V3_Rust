//! 真实页面竖屏效果图（`--portrait-real-gallery [--network]`）。
//!
//! 与 `portrait_layout::write_gallery` 的合成样例不同：这里用**离线假设备**
//! （不占串口、不进设备表）逐个调用真实页面渲染入口 `pages::render_current`，
//! 由捕获钩子拿到「发送前的人眼所见 80×160 逻辑画布」，再放大保存 PNG。
//! 竖屏重排/折行/专用竖屏页/设备时间/状态/镜像页走的都是线上同一条渲染路径。
//! GIF/相册的 Flash 整帧像素电脑侧读不到，效果图里用合成示意画布并在备注里标明；
//! 屏幕镜像/相机也放合成示意画布（不截取用户真实桌面、不打开摄像头）。
//!
//! 假设备只是代入了一组示例数据（备忘/待办内容、通知文本、网络曲线）与
//! 本机真实传感器读数；网络类页面默认跳过（加 `--network` 才尝试联网取数）。

use std::path::Path;
use std::sync::Arc;

use crate::config::{self, Config};
use crate::device::runtime::Device;
use crate::util::log;
use crate::render::Canvas;

use super::portrait_layout as pl;

struct Entry {
    name: String,
    page_id: i32,
    canvas: Canvas,
    note: String,
}

fn sample_config() -> Config {
    let mut c = Config::default();
    c.language = "中文".to_string();
    // 示例配置用偏白文字色，比出厂默认的洋红在效果图里更清晰（仅影响演示）。
    c.text_color_r = 235;
    c.text_color_g = 240;
    c.text_color_b = 248;
    c.portrait_layout = 1;
    c.portrait_flip = 0;
    c.lcd_change = 0;
    c.power_mode = 0;
    // 默认还会显示「下载」表，仪表盘会按 mono_secs()/5 翻页；只要 CPU/内存后
    // 页数恒为 1，效果图就稳定落在 CPU + 内存这一页。
    c.gauge_show_download = 0;
    c.marquee_text = "MSU2 MINI 竖屏布局效果演示 · 欢迎使用 USB 副屏工具 · 真实页面重排输出".to_string();
    c.memo_items = vec![
        "妈妈生日|03-08".to_string(),
        "结婚纪念日|10-01".to_string(),
        "项目上线|12-17".to_string(),
    ];
    c.todo_items = vec![
        "买牛奶和咖啡豆".to_string(),
        format!("提交 Release v{} 说明", config::PROGRAM_VERSION),
        "整理竖屏布局效果截图".to_string(),
        "周末给自行车换链条".to_string(),
    ];
    c.timer_minutes = 25;
    // 自定义两项 / 硬件详情：取本机 hwmon 有读数的传感器；取不到就保留默认占位。
    let available: Vec<crate::hwmon::Sensor> = crate::hwmon::monitor()
        .list()
        .into_iter()
        .filter(|s| s.value.is_some())
        .collect();
    if available.len() >= 2 {
        // 标签给成「硬件名 + 中文类型」，前两字符就看得懂（如 CPU占用 / CPU频率）。
        let label = |s: &crate::hwmon::Sensor| -> String {
            let kind_zh = match s.kind.as_str() {
                "Voltage" => "电压",
                "Current" => "电流",
                "Clock" => "时钟",
                "Load" => "占用",
                "Temperature" => "温度",
                "Fan" => "风扇",
                "Flow" => "流量",
                "Control" => "控制",
                "Level" => "电量",
                "Power" => "功率",
                "Data" | "SmallData" => "数据",
                "Factor" => "系数",
                "Frequency" => "频率",
                "Throughput" => "吞吐",
                "TimeSpan" => "时长",
                "Energy" => "能耗",
                _ => "读数",
            };
            format!("{}{}", s.hw_name.trim(), kind_zh)
        };
        c.custom_selected_names = available.iter().take(2).map(|s| s.name.clone()).collect();
        c.custom_selected_displayname = available.iter().take(2).map(&label).collect();
    }
    if !available.is_empty() {
        c.hwdetail_sensor_names = available
            .iter()
            .take(c.hwdetail_max.max(1) as usize)
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
            .join(",");
    }
    c
}

/// 给竖屏专用流量/磁盘页灌入一组平滑示例曲线，让预览里能看出走势。
fn sample_wave(pp: &mut crate::render::pages_render::PlotPair, base: f64, amp: f64, phase: f64) {
    for i in 0..36 {
        let t = i as f64;
        let a = base + amp * ((t * 0.37 + phase).sin().abs());
        let b = base * 0.7 + amp * 0.85 * ((t * 0.29 + phase + 0.8).sin().abs());
        pp.first.push(a);
        pp.second.push(b);
    }
}

fn fake_device(page_id: i32, cfg: &Config) -> Arc<Device> {
    let mut c = cfg.clone();
    c.portrait_layout = 1;
    c.portrait_flip = 0;
    c.lcd_change = 0;
    c.state_machine = page_id;
    let dev = Arc::new(Device::new(0, "", c));
    {
        let mut rt = dev.rt();
        rt.state_machine = page_id;
        rt.lcd_change_now = 0;
        rt.force_lcd_reset = false;
        // 0 = 不走首帧清屏（伪造设备不能发 lcd_add 命令），各页直接出首张图。
        rt.state_change = 0;
        rt.static_fp = None;
        // Flash 整帧页在 render_current 里会按固件竖向方向码（4/5）检查方向；
        // 假设备没有串口，直接把「已生效方向」设成目标值免得触发 lcd_state。
        if pl::firmware_vertical_page(page_id) {
            rt.lcd_change_now = pl::firmware_vertical_direction(false);
        }
        match page_id {
            config::SCREEN_PAGE_ID => {
                // 采集线程在竖屏模式下直接给出 80×160 逻辑画布；这里预置同尺寸样例。
                rt.pending_portrait = Some(super::device_portrait::sample_screen_frame());
            }
            config::CAMERA_VIDEO_ID => {
                rt.pending_portrait = Some(super::device_portrait::sample_camera_frame());
            }
            config::PING_PAGE_ID => {
                rt.ping_result = "8.8.8.8  延迟 23.4 ms  TTL 117".to_string();
            }
            config::TIMER_PAGE_ID => {
                rt.timer_remaining = rt.config.timer_minutes.max(1) as i64 * 60;
                rt.timer_running = true;
                rt.timer_last_tick = crate::util::time_fmt::mono_secs();
            }
            config::MARQUEE_PAGE_ID => {
                // 竖屏跑马灯走纵向滚动：偏移 0 即完整文本的首屏（顶部第一行起）。
                rt.marquee_offset = 0.0;
            }
            config::NETSPEED_PAGE_ID => {
                let now = crate::util::time_fmt::mono_secs();
                let (s, r) = crate::hwmon::sys_refresh::net_totals();
                // 让本帧按「1 秒内上行约 340KB、下行约 1.25MB」算速率，顶部读数不是 0.0B/s。
                rt.netspeed_last = Some((s.saturating_sub(340_000), r.saturating_sub(1_250_000)));
                rt.netspeed_last_time = now - 1.0;
                rt.netspeed_plot = crate::render::pages_render::PlotPair::default();
                sample_wave(&mut rt.netspeed_plot, 240_000.0, 900_000.0, 0.4);
            }
            config::DISKIO_PAGE_ID => {
                let now = crate::util::time_fmt::mono_secs();
                let (rd, wr) = crate::hwmon::sys_refresh::disk_totals();
                rt.diskio_last = Some((rd.saturating_sub(4_600_000), wr.saturating_sub(8_300_000)));
                rt.diskio_last_time = now - 1.0;
                rt.diskio_plot = crate::render::pages_render::PlotPair::default();
                sample_wave(&mut rt.diskio_plot, 1_800_000.0, 7_000_000.0, 1.3);
            }
            config::CUSTOM1_PAGE_ID => {
                // 自定义两项图表在真机上会按秒累积 custom_plot；伪造设备只渲染一帧，
                // 预置 48 点示例历史（CPU 占用 40~90%、CPU 时钟 2600~3800MHz）让柱状图有内容可看。
                rt.custom_plot = crate::render::pages_render::PlotPair::default();
                for k in 0..48 {
                    let t = k as f64;
                    let a = 45.0 + 40.0 * (t * 0.42).sin().abs();
                    let b = 2600.0 + 1100.0 * (t * 0.37 + 0.6).sin().abs();
                    rt.custom_plot.first.push(a);
                    rt.custom_plot.second.push(b);
                }
            }
            _ => {}
        }
    }
    dev
}

/// 渲染一页并取回竖屏逻辑画布。返回 `(画布, 备注)`；失败时画布为 None。
fn render_one(page_id: i32, cfg: &Config) -> (Option<Canvas>, String) {
    // Flash 整帧（GIF/相册）像素在设备里，电脑侧无法读取/重排：给合成示意画布。
    if page_id == config::GIF_PAGE_ID {
        return (Some(super::device_portrait::sample_gif_frame()), String::new());
    }
    if page_id == config::PHOTO_PAGE_ID {
        return (Some(super::device_portrait::sample_photo_frame()), String::new());
    }
    let dev = fake_device(page_id, cfg);
    pl::capture_begin();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        super::render_current(&dev)
    }));
    let canvas = pl::capture_take();
    pl::capture_end();
    let note = match res {
        Ok(Ok(())) => {
            if canvas.is_some() {
                String::new()
            } else {
                "页面未产出画布（可能依赖设备链表或首帧清屏）".to_string()
            }
        }
        Ok(Err(e)) => format!("渲染返回错误：{e}"),
        Err(_) => "渲染时发生 panic（已由捕获层拦截）".to_string(),
    };
    (canvas, note)
}

fn scaled(c: &Canvas, scale: u32) -> image::RgbImage {
    let mut img = image::RgbImage::new(c.width * scale, c.height * scale);
    for y in 0..c.height * scale {
        for x in 0..c.width * scale {
            let (r, g, b) = c.get_pixel((x / scale) as i32, (y / scale) as i32);
            img.put_pixel(x, y, image::Rgb([r, g, b]));
        }
    }
    img
}

fn ink_ratio(c: &Canvas) -> f64 {
    // 以底色（左上角像素）为背景，统计与底色不同的像素占比，用来粗判「是否有内容」。
    let bg = c.get_pixel(0, 0);
    let mut lit = 0u64;
    for y in 0..c.height as i32 {
        for x in 0..c.width as i32 {
            if c.get_pixel(x, y) != bg {
                lit += 1;
            }
        }
    }
    lit as f64 / (c.width as f64 * c.height as f64)
}

/// 生成真实页面竖屏效果图。
///
/// * `include_network = false` 只渲染离线可得的页面（不触发外部网络请求）；
/// * `true` 时额外尝试天气/行情/热搜/电池/DeepSeek/音乐/指令等取数页
///   （可能受网络与 API 配置影响而显示「获取中…」或错误文案，属真实回落路径）。
///
/// 返回成功捕获的页面数。每页保存 `NN_名称.png`（4× 最近邻放大，320×640），
/// 另存一张总览拼图 `竖屏真实页面总览.png` 与带标题的 `index.html`。
pub fn write_real_gallery(dir: &Path, include_network: bool) -> std::io::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let cfg = sample_config();

    let offline: Vec<(&str, i32, &str)> = vec![
        ("设备时钟·竖屏", config::PCTIME_PAGE_ID, "电脑侧 80×160 竖屏大字时钟（显示本机当前时间）"),
        ("设备状态·竖屏", config::STATE_PAGE_ID, "CPU/内存/磁盘/电池四行进度条（本机真实读数）"),
        ("屏幕镜像·竖屏", config::SCREEN_PAGE_ID, "采集线程把源位图直接适配成 80×160；此处为合成桌面示例画布（不截取真实桌面）"),
        ("相机视频·竖屏", config::CAMERA_VIDEO_ID, "采集线程把摄像头帧直接适配成 80×160；此处为合成相机示例画布（不打开摄像头）"),
        ("动图·竖屏（Flash 示意）", config::GIF_PAGE_ID, "设备 Flash 整帧像素读不到：合成示意画布；真机由固件整幅旋转到竖向铺满"),
        ("相册·竖屏（Flash 示意）", config::PHOTO_PAGE_ID, "同上：合成示意画布，非设备 Flash 真实图片"),
        ("关于", config::ABOUT_PAGE_ID, "真实 about_lines 文本"),
        ("跑马灯", config::MARQUEE_PAGE_ID, "竖屏专用：完整文字折行，纵向滚动首屏"),
        ("网络延迟", config::PING_PAGE_ID, "示例延迟文本（真实页读取 rt.ping_result）"),
        ("进程列表", config::PROC_PAGE_ID, "本机真实进程列表"),
        ("计时器", config::TIMER_PAGE_ID, "25 分钟起始状态"),
        ("纪念日", config::MEMO_PAGE_ID, "3 条示例纪念日（名称|MM-DD）"),
        ("待办", config::TODO_PAGE_ID, "4 条示例待办"),
        ("世界时钟", config::WORLDCLOCK_PAGE_ID, "默认四个时区"),
        ("农历", config::LUNAR_PAGE_ID, "当前日期真实农历"),
        ("仪表盘", config::GAUGE_PAGE_ID, "本机真实传感器与系统读数"),
        ("硬件详情", config::HWDETAIL_PAGE_ID, "本机真实传感器读数"),
        ("自定义两项图表", config::CUSTOM1_PAGE_ID, "本机前两个有读数传感器 + 48 点示例历史柱状图"),
        ("自定义多项", config::CUSTOM2_PAGE_ID, "MiniMark 模板渲染"),
        ("网络流量·专用竖屏", config::NETSPEED_PAGE_ID, "竖屏开关下走 portrait_pages 专用竖屏版，示例曲线"),
        ("磁盘读写·专用竖屏", config::DISKIO_PAGE_ID, "竖屏开关下走 portrait_pages 专用竖屏版，示例曲线"),
    ];
    let network: Vec<(&str, i32, &str)> = vec![
        ("天气", config::WEATHER_PAGE_ID, "wttr.in 实时取数或缓存/错误回落"),
        ("加密货币", config::CRYPTO_PAGE_ID, "Gate.io 行情或错误回落"),
        ("热搜", config::HOTSEARCH_PAGE_ID, "热搜取数或缓存/错误回落"),
        ("电池", config::BATTERY_PAGE_ID, "电池状态（台式机可能显示无电池）"),
        ("DeepSeek 余额", config::DEEPSEEK_PAGE_ID, "余额取数或未配置提示"),
        ("音乐", config::MUSIC_PAGE_ID, "正在播放信息或未播放提示"),
        ("指令说明", config::API_PAGE_ID, "API 指令帮助文本"),
    ];
    let mut plan: Vec<(&str, i32, &str)> = offline;
    if include_network {
        plan.extend(network);
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut failed: Vec<(String, i32, String)> = Vec::new();
    for (name, page_id, note) in &plan {
        let (canvas, err) = render_one(*page_id, &cfg);
        match canvas {
            Some(c) if c.width == pl::PORTRAIT_W && c.height == pl::PORTRAIT_H => {
                entries.push(Entry {
                    name: format!("{} ({})", name, page_id),
                    page_id: *page_id,
                    canvas: c,
                    note: (*note).to_string(),
                });
            }
            Some(c) => {
                failed.push((
                    (*name).to_string(),
                    *page_id,
                    format!("画布尺寸 {0}×{1}，不是 80×160", c.width, c.height),
                ));
            }
            None => failed.push(((*name).to_string(), *page_id, err)),
        }
    }

    let scale = 4u32;
    let cols = 4u32;
    let rows = (entries.len() as u32 + cols - 1) / cols;
    let cw = pl::PORTRAIT_W * scale + 24;
    let ch = pl::PORTRAIT_H * scale + 40;
    let mut sheet = image::RgbImage::from_pixel(
        cols * cw,
        rows.max(1) * ch,
        image::Rgb([24, 24, 28]),
    );
    for (i, e) in entries.iter().enumerate() {
        let img = scaled(&e.canvas, scale);
        let file = format!("{:02}_{}.png", i + 1, e.name);
        img.save(dir.join(&file))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        let col = i as u32 % cols;
        let row = i as u32 / cols;
        let ox = col * cw + 12 + (cw - 24 - pl::PORTRAIT_W * scale) / 2;
        let oy = row * ch + 28;
        for y in 0..pl::PORTRAIT_H * scale {
            for x in 0..pl::PORTRAIT_W * scale {
                sheet.put_pixel(ox + x, oy + y, *img.get_pixel(x, y));
            }
        }
    }
    sheet.save(dir.join("竖屏真实页面总览.png")).ok();

    // 带标题的本地浏览页（离线 HTML，图片相对引用）。
    let mut html = String::new();
    html.push_str("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>MSU2 MINI 真实页面竖屏效果</title><style>");
    html.push_str("body{background:#18181c;color:#e8e8ea;font-family:'Microsoft YaHei','HarmonyOS Sans',sans-serif;margin:24px}h1{font-size:20px}small{color:#9aa0a6}.grid{display:flex;flex-wrap:wrap;gap:18px;margin-top:16px}.card{background:#222228;border:1px solid #33343c;border-radius:8px;padding:10px;width:336px}.card img{width:320px;height:640px;image-rendering:pixelated;display:block}.cap{font-size:14px;margin-top:8px}.note{font-size:12px;color:#9aa0a6;margin-top:4px}</style></head><body>");
    html.push_str(&format!(
        "<h1>MSU2 MINI v{} · 竖屏布局效果（共 {} 页）</h1><small>4× 最近邻放大，逻辑像素 80×160。除 GIF/相册/屏幕镜像/相机的合成示意画布外，均由真实页面渲染入口输出，示例数据仅用于展示布局。生成于 {}</small><div class=\"grid\">",
        config::PROGRAM_VERSION,
        entries.len(),
        crate::util::time_fmt::now_date()
    ));
    for (i, e) in entries.iter().enumerate() {
        let file = format!("{:02}_{}.png", i + 1, e.name);
        html.push_str(&format!(
            "<div class=\"card\"><img src=\"{}\" alt=\"{}\"><div class=\"cap\">{} · {}</div><div class=\"note\">{}</div></div>",
            file, e.name, e.page_id, e.name, e.note
        ));
    }
    html.push_str("</div></body></html>");
    std::fs::write(dir.join("index.html"), html)?;

    for (i, e) in entries.iter().enumerate() {
        log::info(&format!(
            "竖屏效果图 {:02} {} 页号={} 墨迹占比={:.3} {}",
            i + 1,
            e.name,
            e.page_id,
            ink_ratio(&e.canvas),
            e.note
        ));
    }
    for (name, page_id, why) in &failed {
        log::info(&format!("竖屏效果图跳过：{} (页号 {}) — {}", name, page_id, why));
    }
    eprintln!(
        "竖屏效果图：成功 {} 页，跳过 {} 页 → {}",
        entries.len(),
        failed.len(),
        dir.display()
    );
    for (name, page_id, why) in &failed {
        eprintln!("  跳过 {} ({}): {}", name, page_id, why);
    }
    Ok(entries.len())
}

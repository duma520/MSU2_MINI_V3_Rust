//! API 命令层：`execute(dict) -> dict`，HTTP / TCP / UDP / WS / 管道全部复用这一套。
//!
//! 对应 Python 版 `api_execute_command()` 与它调用的那批 `api_apply_*` / `api_get_*`。
//! 响应统一是 `{"ok": bool, ...}`；失败时带 `error` 字段，语义与 Python 逐字段对齐。

use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::api::frames;
use crate::config::{self, store};
use crate::device::{table, Device};
use crate::pages;
// `apply_config_set` 的实现已搬到 `config_cmd`，这里再导出一次，
// 让 `http.rs` 之类的调用方仍然只依赖 `cmd::`，不用知道拆分细节。
pub use crate::api::config_cmd::apply_config_set;
use crate::api::config_cmd::commit_to;

/// 响应类型别名（就是个 JSON 对象）。
pub type Resp = Value;

pub(super) fn ok() -> Resp {
    json!({"ok": true})
}

pub(super) fn err(msg: impl Into<String>) -> Resp {
    json!({"ok": false, "error": msg.into()})
}

/// 从请求参数里解析目标屏：`device` 可以是设备名，也可以是 index。
///
/// 与 Python `_api_resolve_device()` 一致：缺省或找不到都返回「当前活跃屏」。
pub fn resolve_device(data: &Map<String, Value>) -> Option<Arc<Device>> {
    let name = data
        .get("device")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !name.is_empty() {
        for d in table().sorted() {
            let dev_name = d.rt().device_name.clone();
            if dev_name == name || d.index.to_string() == name {
                return Some(d);
            }
        }
    }
    crate::device::runtime::current()
}

/// 当前活跃屏（找不到时回落到第一块）。
pub(super) fn current_or_first() -> Option<Arc<Device>> {
    crate::device::runtime::current().or_else(|| table().sorted().into_iter().next())
}

/// 把 `page` 字段解析成页面 ID：先按中文/英文名查，再按数字解析。
///
/// 与 Python `api_apply_page()` 的查表顺序一致。
pub fn parse_page_id(v: &Value) -> Option<i32> {
    let s = match v {
        Value::Number(n) => return n.as_i64().map(|x| x as i32),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    if let Ok(n) = s.parse::<i32>() {
        return Some(n);
    }
    for (id, name) in config::PAGE_ID_CN.iter() {
        if *name == s {
            return Some(*id);
        }
    }
    for (id, name) in config::PAGE_ID_EN.iter() {
        if name.eq_ignore_ascii_case(&s) {
            return Some(*id);
        }
    }
    // 兼容旧版 API/脚本里的不带后缀页面名：横屏页名去掉「（横屏）」/「 (Landscape)」
    // 后按别名匹配；新名称始终优先（前面两轮已精确匹配）。
    for (id, name) in config::PAGE_ID_CN.iter() {
        if let Some(legacy) = name.strip_suffix("（横屏）") {
            if legacy == s {
                return Some(*id);
            }
        }
    }
    for (id, name) in config::PAGE_ID_EN.iter() {
        if let Some(legacy) = name.strip_suffix(" (Landscape)") {
            if legacy.eq_ignore_ascii_case(&s) {
                return Some(*id);
            }
        }
    }
    None
}

fn page_name_of(id: i32) -> String {
    config::page_name(id, false).to_string()
}

/// 切到指定页并写回本屏自己的配置（每屏独立，立即生效且持久化）。
pub fn set_page(dev: &Arc<Device>, page: i32) {
    dev.set_page(page);
    {
        let mut rt = dev.rt();
        rt.config.state_machine = page;
        rt.state_change = 1;
        rt.static_fp = None;
    }
    // 横屏/竖屏的屏幕镜像、相机页（3/4 与 31/32）切换时清掉过期采集帧。
    let base = config::base_page_id(page);
    if base == config::SCREEN_PAGE_ID || base == config::CAMERA_VIDEO_ID {
        dev.clear_screenshot_queues();
    }
    dev.persist_config();
    dev.sleep_wake();
}

/// 强制投屏覆盖：开着 `api_overlay` 且该屏有帧时直接发帧。
///
/// 对应 Python `_api_try_overlay()`。返回 true 表示「已顶掉普通页面渲染」。
pub fn try_overlay(dev: &Arc<Device>) -> bool {
    let overlay = dev.rt().config.api_overlay != 0;
    if !overlay {
        return false;
    }
    let key = frames::device_key(Some(dev));
    let Some(rgb) = frames::get_frame(&key) else {
        // 没有帧就什么都不做，让普通页面继续渲染
        return false;
    };
    if dev.rt().state_change == 1 {
        dev.state_change_clear();
        crate::device::lcd::lcd_add(dev, 0, 0, config::SHOW_WIDTH, config::SHOW_HEIGHT);
    }
    let canvas = frames::rgb888_to_canvas(&rgb);
    let _ = pages::send_canvas(dev, &canvas);
    dev.power_wait(0.05);
    true
}

// ==================== GET 类 ====================

/// `/api/health`
pub fn get_health() -> Resp {
    // `time` 给调用方做存活判断，单位是秒（和 Python 版 time.time() 一致）。
    json!({"ok": true, "time": crate::util::time_fmt::mono_secs()})
}

/// `/api/version`
pub fn get_version() -> Resp {
    json!({
        "ok": true,
        "name": config::PROGRAM_TITLE,
        "version": config::PROGRAM_VERSION,
        "build_date": config::PROGRAM_BUILD_DATE,
        "author": config::PROGRAM_AUTHOR,
        "license": config::PROGRAM_LICENSE,
        "github": config::PROGRAM_GITHUB,
    })
}

/// `/api/pages`
pub fn get_pages() -> Resp {
    let pages: Vec<Value> = config::PAGE_ID_CN
        .iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect();
    json!({"ok": true, "pages": pages})
}

/// `/api/devices`
pub fn get_devices() -> Resp {
    let mut list = Vec::new();
    for d in table().sorted() {
        let rt = d.rt();
        list.push(json!({
            "name": rt.device_name,
            "index": d.index,
            "port": rt.com_port,
            "connected": rt.device_state == 1,
            "firmware": rt.firmware_version,
            "serial": rt.serial_number,
            "page": page_name_of(rt.state_machine),
            "current": rt.state_machine,
        }));
    }
    json!({"ok": true, "count": list.len(), "devices": list})
}

/// `/api/status`
pub fn get_status() -> Resp {
    let dev = current_or_first();
    let (device_name, connected, page, page_id, direction, portrait, portrait_flip) = match &dev {
        Some(d) => {
            let rt = d.rt();
            let portrait = crate::pages::portrait_layout::page_vertical(rt.state_machine);
            // 竖屏页的 180° 翻转记在 portrait_flip；横屏页记在 lcd_change。
            let direction = if portrait {
                rt.config.portrait_flip
            } else {
                rt.config.lcd_change
            };
            (
                rt.device_name.clone(),
                rt.device_state == 1,
                page_name_of(rt.state_machine),
                rt.state_machine,
                direction,
                portrait,
                rt.config.portrait_flip,
            )
        }
        None => (String::new(), false, String::new(), -1, 0, false, 0),
    };
    let mut devices = Vec::new();
    for d in table().sorted() {
        let rt = d.rt();
        let portrait = crate::pages::portrait_layout::page_vertical(rt.state_machine);
        let direction = if portrait {
            rt.config.portrait_flip
        } else {
            rt.config.lcd_change
        };
        devices.push(json!({
            "name": rt.device_name,
            "index": d.index,
            "connected": rt.device_state == 1,
            "page": page_name_of(rt.state_machine),
            "page_id": rt.state_machine,
            "direction": direction,
            "portrait": portrait,
            "portrait_flip": rt.config.portrait_flip,
        }));
    }
    json!({
        "ok": true,
        "device": device_name,
        "connected": connected,
        "page": page,
        "page_id": page_id,
        "direction": direction,
        "portrait": portrait,
        "portrait_flip": portrait_flip,
        "version": config::PROGRAM_VERSION,
        "devices": devices,
        "casting": frames::casting_keys(),
        "slideshows": frames::slideshow_keys(),
    })
}

/// `/api/config`
pub fn get_config(dev: Option<&Arc<Device>>) -> Resp {
    let cfg = match dev {
        Some(d) => d.config_snapshot(),
        None => store::snapshot(),
    };
    match serde_json::to_value(&cfg) {
        Ok(v) => json!({
            "ok": true,
            "device": dev.map(|d| d.rt().device_name.clone()).unwrap_or_default(),
            "config": v,
        }),
        Err(e) => err(format!("配置序列化失败：{e}")),
    }
}

/// `/api/screenshot`：优先投屏帧，其次最近预览帧；同时给 PNG 与 RGB888 的 base64。
pub fn get_screenshot(dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    let key = frames::device_key(Some(&d));
    // 竖屏两页的预览帧按人眼正立的 80×160 存储；投屏帧始终是设备侧 160×80。
    let (portrait, preview) = {
        let rt = d.rt();
        (rt.preview_portrait, rt.last_preview_rgb.clone())
    };
    let (rgb, w, h, upright) = if let Some(f) = frames::get_frame(&key) {
        (f.as_ref().clone(), config::SHOW_WIDTH, config::SHOW_HEIGHT, false)
    } else {
        match preview {
            Some(p) => {
                if portrait {
                    (p, config::SHOW_HEIGHT, config::SHOW_WIDTH, true)
                } else {
                    (p, config::SHOW_WIDTH, config::SHOW_HEIGHT, true)
                }
            }
            None => return err("当前无可用画面（无投屏帧也无预览帧）"),
        }
    };
    let need = (w * h * 3) as usize;
    if rgb.len() < need {
        return err("帧数据格式异常");
    }
    let png = match crate::api::util::rgb888_to_png_base64_ex(&rgb, w, h) {
        Ok(s) => s,
        Err(e) => return err(e),
    };
    let dev_name = d.rt().device_name.clone();
    json!({
        "ok": true,
        "device": dev_name,
        "width": w,
        "height": h,
        "portrait": upright && portrait,
        "png": png,
        "rgb888": crate::api::util::b64_encode(&rgb[..need]),
    })
}

/// `/api/protocols`：列出全部接入方式（供外部程序自动发现）。
pub fn get_protocols() -> Resp {
    let (port, overlay, mqtt_host, mqtt_port) = {
        let cfg = store::snapshot();
        (cfg.api_port, cfg.api_overlay, cfg.mqtt_host.clone(), cfg.mqtt_port)
    };
    let enabled: Vec<String> = store::snapshot()
        .api_protocols
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let on = |name: &str| enabled.iter().any(|x| x == name);
    let base = crate::util::paths::base_dir();
    let list = vec![
        json!({"name": "HTTP REST", "type": "http", "address": format!("http://127.0.0.1:{port}"),
               "enabled": true, "note": "GET 查询 / POST JSON 命令（主接口）"}),
        json!({"name": "WebSocket", "type": "ws", "address": format!("ws://127.0.0.1:{port}/ws"),
               "enabled": true, "note": "文本帧=JSON命令，二进制帧=RGB888原始帧"}),
        json!({"name": "SSE 事件流", "type": "sse", "address": format!("http://127.0.0.1:{port}/api/events"),
               "enabled": true, "note": "帧版本变化推送 event: frame"}),
        json!({"name": "TCP Socket", "type": "tcp", "address": format!("127.0.0.1:{}", port + 1),
               "enabled": on("tcp"), "note": "JSON 行协议"}),
        json!({"name": "UDP", "type": "udp", "address": format!("127.0.0.1:{}", port + 2),
               "enabled": on("udp"), "note": "JSON 数据报"}),
        json!({"name": "ZeroMQ", "type": "zmq", "address": format!("tcp://127.0.0.1:{}", port.saturating_add(3)),
               "enabled": on("zmq"), "note": "REP/REQ 单条 JSON（内置 ZMTP 3.x NULL 机制，无需 pyzmq；仅监听回环）"}),
        json!({"name": "Unix Domain Socket", "type": "unix",
               "address": crate::util::paths::base_dir().join("api_unix.sock").display().to_string(),
               "enabled": on("unix"), "note": "JSON 行协议（需系统支持 AF_UNIX：Windows 10 1803+ / Unix）"}),
        json!({"name": "MQTT", "type": "mqtt", "address": format!("mqtt://{mqtt_host}:{mqtt_port}"),
               "enabled": on("mqtt"), "note": "订阅命令主题执行投屏命令，发布响应与 RGB888 帧（外部 Broker）"}),
        json!({"name": "热文件夹", "type": "hotfolder",
               "address": base.join("hotfolder").display().to_string(),
               "enabled": on("hotfolder"), "note": "放入图片/文本即投屏"}),
        json!({"name": "stdin 管道", "type": "stdin", "address": "标准输入",
               "enabled": on("stdin"), "note": "管道/重定向启动时按行读 JSON 命令"}),
        json!({"name": "强制投屏覆盖", "type": "overlay", "address": "",
               "enabled": overlay != 0, "note": "开启后任何页面都能被投屏帧顶掉"}),
    ];
    json!({"ok": true, "port": port, "protocols": list})
}

/// `/api/webhook/status`
pub fn get_webhook_status() -> Resp {
    let cfg = store::snapshot();
    let (received, sent) = crate::api::webhook::counters();
    json!({
        "ok": true,
        "enable": cfg.webhook_enable != 0,
        "port": cfg.webhook_port,
        "urls": cfg.webhook_urls.split(['\n', ',', ';'])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
        "auto_display": cfg.webhook_auto_display != 0,
        "display_seconds": cfg.webhook_display_seconds,
        "received": received,
        "sent": sent,
    })
}

// ==================== 投屏 ====================

/// 应用整帧图像：`image`（base64 图片）/ `rgb888`（base64 原始字节）/ `pixels`（数值数组）。
///
/// 对应 Python `api_apply_screen()`。成功返回 true。
pub fn apply_screen(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> bool {
    let key = frames::device_key(dev);
    let fit = data
        .get("fit")
        .and_then(|v| v.as_str())
        .unwrap_or("stretch");

    if let Some(v) = data.get("image").and_then(|v| v.as_str()) {
        let Some(raw) = crate::api::util::b64_decode(v) else {
            return false;
        };
        let Some(rgb) = crate::api::util::image_to_rgb888(&raw) else {
            return false;
        };
        let (w, h) = match crate::api::util::image_size(&raw) {
            Some(s) => s,
            None => return false,
        };
        let Some(f) = frames::prepare_frame(&rgb, w, h, fit) else {
            return false;
        };
        frames::set_frame(&key, Some(f));
        return true;
    }

    if let Some(v) = data.get("rgb888").and_then(|v| v.as_str()) {
        let Some(raw) = crate::api::util::b64_decode(v) else {
            return false;
        };
        let need = (config::SHOW_WIDTH * config::SHOW_HEIGHT * 3) as usize;
        if raw.len() < need {
            return false;
        }
        frames::set_frame(&key, Some(raw[..need].to_vec()));
        return true;
    }

    if let Some(pixels) = data.get("pixels").and_then(|v| v.as_array()) {
        let w = data.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let h = data.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if w == 0 || h == 0 {
            return false;
        }
        let mut raw = Vec::with_capacity(pixels.len());
        for p in pixels {
            raw.push(p.as_u64().unwrap_or(0).min(255) as u8);
        }
        let Some(f) = frames::prepare_frame(&raw, w, h, fit) else {
            return false;
        };
        frames::set_frame(&key, Some(f));
        return true;
    }

    false
}

/// 文本投屏：把文字渲染成一帧（支持字号/颜色/位置/对齐/背景色）。
///
/// 对应 Python `_api_apply_text()`：`text` 为空时等同清帧。
pub fn apply_text(data: &Map<String, Value>, dev: Option<&Arc<Device>>) {
    let key = frames::device_key(dev);
    let text = data.get("text").and_then(|v| v.as_str()).unwrap_or("");
    if text.is_empty() {
        frames::set_frame(&key, None);
        return;
    }
    let px = data
        .get("font_size")
        .and_then(|v| v.as_i64())
        .unwrap_or(16)
        .clamp(8, 72) as u32;
    let color = data
        .get("color")
        .and_then(|v| v.as_str())
        .unwrap_or("#ffffff");
    let back = data
        .get("background")
        .and_then(|v| v.as_str())
        .unwrap_or("#000000");
    let front = crate::config::color::hex2rgb_black(color);
    let bg = crate::config::color::hex2rgb_black(back);
    let align = data.get("align").and_then(|v| v.as_str()).unwrap_or("left");

    let mut canvas =
        crate::render::Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, bg);
    let x = data.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    let y = data.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    if let Some(f) = crate::render::pages_render::font(px) {
        use crate::render::font::{draw_text, Anchor};
        // 对齐：left=左对齐、center=水平居中、right=右对齐。
        let width = f.measure_f(text) as i32;
        let dx = match align {
            "center" => (config::SHOW_WIDTH as i32 - width) / 2,
            "right" => config::SHOW_WIDTH as i32 - width - x,
            _ => x,
        };
        draw_text(&mut canvas, text, dx, y, Some(&f), front, Anchor::LeftAscender);
    }
    let rgb = crate::device::frame::canvas_to_rgb888(&canvas);
    frames::set_frame(&key, Some(rgb));
}

/// 停止投屏：停轮播 + 清帧；非覆盖模式切回 API 投屏页。
///
/// 对应 Python `api_apply_stop()`。
pub fn apply_stop(dev: Option<&Arc<Device>>) -> Resp {
    let key = frames::device_key(dev);
    frames::stop_slideshow(&key);
    frames::set_frame(&key, None);
    match dev {
        Some(d) => {
            let overlay = d.rt().config.api_overlay != 0;
            if overlay {
                // 覆盖模式：不切页，清帧后渲染循环自然回到原页面
                d.state_change_set();
                let page = page_name_of(d.rt().state_machine);
                json!({"ok": true, "page": page, "overlay": true})
            } else {
                set_page(d, config::API_PAGE_ID);
                json!({"ok": true, "page": page_name_of(config::API_PAGE_ID)})
            }
        }
        None => json!({"ok": true, "page": page_name_of(config::API_PAGE_ID)}),
    }
}

/// 多图轮播。
pub fn apply_slideshow(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> Resp {
    let Some(images) = data.get("images").and_then(|v| v.as_array()) else {
        return err("需要 images 数组（base64 图像）");
    };
    if images.is_empty() {
        return err("需要 images 数组（base64 图像）");
    }
    let interval = data
        .get("interval")
        .and_then(|v| v.as_f64())
        .unwrap_or(3.0)
        .max(0.5);
    let fit = data
        .get("fit")
        .and_then(|v| v.as_str())
        .unwrap_or("stretch");
    let mut list: Vec<frames::Frame> = Vec::new();
    for v in images {
        let Some(s) = v.as_str() else {
            return err("images 里每项都必须是 base64 字符串");
        };
        let Some(raw) = crate::api::util::b64_decode(s) else {
            return err("图像 base64 解码失败");
        };
        let Some((w, h)) = crate::api::util::image_size(&raw) else {
            return err("图像格式无法识别");
        };
        let Some(rgb) = crate::api::util::image_to_rgb888(&raw) else {
            return err("图像解码失败");
        };
        let Some(f) = frames::prepare_frame(&rgb, w, h, fit) else {
            return err("图像缩放到屏幕尺寸失败");
        };
        list.push(Arc::new(f));
    }
    let key = frames::device_key(dev);
    let n = list.len();
    frames::start_slideshow(&key, list, interval);
    json!({"ok": true, "count": n, "interval": interval})
}

// ==================== 页面 / 方向 / 按键 ====================

/// 切页。
pub fn apply_page(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    let Some(v) = data.get("page") else {
        return err("需要 page 字段");
    };
    let Some(pid) = parse_page_id(v) else {
        return err("无效页面，可用 /api/pages 查看");
    };
    if config::page_index(pid) >= config::PAGE_ID_CN.len() && !config::PAGE_ID_CN.iter().any(|(i, _)| *i == pid) {
        return err("无效页面，可用 /api/pages 查看");
    }
    set_page(&d, pid);
    json!({"ok": true, "page": page_name_of(pid)})
}

/// 设置 LCD 方向：`direction` 为数字或 `next`/`rotate`/`switch`。
pub fn apply_orientation(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    if d.rt().device_state != 1 {
        return err("设备未连接");
    }
    let dir = data.get("direction");
    let text = dir
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    if matches!(text.as_str(), "next" | "rotate" | "switch") {
        crate::device::keypoll::lcd_change(&d);
    } else {
        let n = match dir {
            Some(Value::Number(n)) => match n.as_i64() {
                Some(v) => v as i32,
                None => return err("direction 需为 0 或 1（正向/反向 180°），或 next"),
            },
            Some(Value::String(s)) => match s.parse::<i32>() {
                Ok(v) => v,
                Err(_) => return err("direction 需为 0 或 1（正向/反向 180°），或 next"),
            },
            _ => return err("需要 direction 字段（0 或 1，或 next）"),
        };
        if n != 0 && n != 1 {
            return err("direction 仅支持 0（正向）或 1（反向 180°），或 next");
        }
        let portrait = crate::pages::portrait_layout::page_vertical(d.rt().state_machine);
        {
            let mut rt = d.rt();
            if portrait {
                // 竖屏页：0=正向，1=预旋转翻转 180°；与按键「切换方向」同一条语义。
                rt.config.portrait_flip = n;
            } else {
                rt.config.lcd_change = n;
                rt.force_lcd_reset = true;
            }
            rt.state_change = 1;
            rt.static_fp = None;
        }
        d.persist_config();
        d.sleep_wake();
    }
    let (idx, flip, portrait) = {
        let rt = d.rt();
        let portrait = crate::pages::portrait_layout::page_vertical(rt.state_machine);
        let idx = if portrait {
            rt.config.portrait_flip
        } else {
            rt.config.lcd_change
        };
        (idx, rt.config.portrait_flip, portrait)
    };
    let name = crate::config::LCD_STATE_MESSAGE_CN
        .get(idx as usize)
        .copied()
        .unwrap_or("正常");
    json!({"ok": true, "direction": idx, "direction_name": name, "portrait": portrait, "portrait_flip": flip})
}

/// 模拟按键：下翻页 / 上翻页 / 切换方向 / 无。
pub fn apply_key(data: &Map<String, Value>) -> Resp {
    let action = data.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if matches!(action, "下翻页" | "上翻页" | "切换方向" | "无") {
        if let Some(d) = current_or_first() {
            crate::device::keypoll::do_key_action(&d, action);
        }
        return json!({"ok": true, "action": action});
    }
    err("action 需为 下翻页/上翻页/切换方向/无")
}

/// 下一页：Python 的 `Page_UP()` 语义就是「下一页」，命名相反但行为一致。
pub fn page_next(dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    crate::device::keypoll::page_up(&d);
    json!({"ok": true, "page": page_name_of(d.rt().state_machine)})
}

/// 上一页。
pub fn page_prev(dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    crate::device::keypoll::page_down(&d);
    json!({"ok": true, "page": page_name_of(d.rt().state_machine)})
}

// ==================== 配置写入 ====================

/// 跑马灯：设置文本并切到跑马灯页。
pub fn apply_marquee(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    let mut cfg = d.config_snapshot();
    if let Some(v) = data.get("text").and_then(|v| v.as_str()) {
        cfg.marquee_text = v.to_string();
    }
    if let Some(v) = data.get("speed").and_then(|v| v.as_i64()) {
        cfg.marquee_speed = v as i32;
    }
    if let Some(v) = data.get("font_size").and_then(|v| v.as_i64()) {
        cfg.marquee_font_size = v as i32;
    }
    if let Some(v) = data.get("color").and_then(|v| v.as_str()) {
        cfg.marquee_color = v.to_string();
    }
    cfg.state_machine = config::MARQUEE_PAGE_ID;
    cfg.sanitize();
    commit_to(d, cfg);
    json!({"ok": true, "page": page_name_of(config::MARQUEE_PAGE_ID)})
}


// ==================== 设备 / 通知 ====================

/// 切换当前活跃屏。
pub fn apply_device_select(data: &Map<String, Value>) -> Resp {
    let name = data.get("device").and_then(|v| v.as_str()).unwrap_or("");
    for d in table().sorted() {
        if d.rt().device_name == name {
            crate::device::runtime::set_current(d.clone());
            d.state_change_set();
            return json!({"ok": true, "device": name});
        }
    }
    err(format!("未找到设备: {name}（可用 /api/devices 查看）"))
}

/// 刷新设备快照。
pub fn apply_device_refresh() -> Resp {
    let all = table().sorted();
    let mut names = Vec::new();
    let mut connected = 0;
    for d in &all {
        names.push(d.rt().device_name.clone());
        if d.rt().device_state == 1 {
            connected += 1;
        }
    }
    json!({
        "ok": true,
        "device_count": all.len(),
        "connected_count": connected,
        "devices": names,
    })
}

/// 在界面底部弹一条通知（不投屏）。
pub fn apply_notify(data: &Map<String, Value>) -> Resp {
    let text = data.get("text").and_then(|v| v.as_str()).unwrap_or("");
    if text.is_empty() {
        return err("需要 text");
    }
    crate::api::notify::push(text);
    ok()
}

/// 退出程序（要求 `force: true`）。
pub fn apply_quit(data: &Map<String, Value>) -> Resp {
    let force = data
        .get("force")
        .map(|v| v.as_bool().unwrap_or(false) || v.as_i64().unwrap_or(0) != 0)
        .unwrap_or(false);
    if !force {
        return err("需要 force: true 才执行退出");
    }
    // 延迟 300ms 再退，保证 HTTP 响应能先发回去（与 Python QTimer.singleShot 同因）。
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        crate::util::log::info("收到 API 退出请求，程序即将退出");
        crate::app::shutdown();
        std::process::exit(0);
    });
    ok()
}

/// 触发「显示屏号」覆盖。
pub fn trigger_screen_id(data: &Map<String, Value>) -> Resp {
    let timeout = data
        .get("timeout")
        .and_then(|v| v.as_f64())
        .unwrap_or(5.0)
        .clamp(1.0, 300.0);
    let mut names = Vec::new();
    // timeout 的单位是秒，而 mono_secs 返回的也是秒 → 不能再除 1000，
    // 否则这个「显示 N 秒」的截止时间会落到 1970 年，界面永远不再回落到原页面。
    let now = crate::util::time_fmt::mono_secs();
    for d in table().sorted() {
        let mut rt = d.rt();
        if rt.device_state == 1 {
            rt.screen_id_until = now + timeout;
            rt.state_change = 1;
            rt.force_lcd_reset = true;
            names.push(rt.device_name.clone());
        }
    }
    json!({"ok": true, "timeout": timeout, "devices": names})
}

/// Webhook 主动推送。
pub fn apply_webhook_send(data: &Map<String, Value>) -> Resp {
    let text = data.get("text").and_then(|v| v.as_str()).unwrap_or("");
    let source = data.get("source").and_then(|v| v.as_str()).unwrap_or("程序");
    crate::api::webhook::send(text, source)
}

// ==================== 统一入口 ====================

/// 统一执行一条命令 dict。HTTP POST、TCP/UDP/WS、管道都走这里。
///
/// `type` 字段决定动作，语义与 Python `api_execute_command()` 一致。
pub fn execute(data: &Value) -> Resp {
    let Some(map) = data.as_object() else {
        return err("需要 JSON 对象");
    };
    let cmd = map.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let dev = resolve_device(map);

    match cmd {
        "screen" => {
            if apply_screen(map, dev.as_ref()) {
                json!({"ok": true, "size": [config::SHOW_WIDTH, config::SHOW_HEIGHT]})
            } else {
                err("需要 image / rgb888 / pixels 之一")
            }
        }
        "text" => {
            apply_text(map, dev.as_ref());
            ok()
        }
        "clear" => {
            let key = frames::device_key(dev.as_ref());
            frames::stop_slideshow(&key);
            frames::set_frame(&key, None);
            ok()
        }
        "slideshow" => apply_slideshow(map, dev.as_ref()),
        "slideshow_stop" => {
            frames::stop_slideshow(&frames::device_key(dev.as_ref()));
            ok()
        }
        "stop" => apply_stop(dev.as_ref()),
        "page" => apply_page(map, dev.as_ref()),
        "page_next" => page_next(dev.as_ref()),
        "page_prev" => page_prev(dev.as_ref()),
        "mirror" => apply_mirror(map, dev.as_ref()),
        "orientation" => apply_orientation(map, dev.as_ref()),
        "key" => apply_key(map),
        "marquee" => apply_marquee(map, dev.as_ref()),
        "config_set" => apply_config_set(map, dev.as_ref()),
        "device_select" => apply_device_select(map),
        "device_refresh" => apply_device_refresh(),
        "notify" => apply_notify(map),
        "webhook_send" => apply_webhook_send(map),
        "webhook_status" => get_webhook_status(),
        "quit" => apply_quit(map),
        "health" => get_health(),
        "version" => get_version(),
        "pages" => get_pages(),
        "devices" => get_devices(),
        "protocols" => get_protocols(),
        "status" => get_status(),
        "config_get" => get_config(dev.as_ref()),
        "screenshot" => get_screenshot(dev.as_ref()),
        "screen_id" => trigger_screen_id(map),
        other => err(format!("未知命令: {other}")),
    }
}

/// 把某个窗口投到指定屏（切到屏幕镜像页 + 记 hwnd）。
pub fn apply_mirror(data: &Map<String, Value>, dev: Option<&Arc<Device>>) -> Resp {
    let Some(d) = dev.cloned().or_else(current_or_first) else {
        return err("no device");
    };
    let hwnd = data.get("hwnd").and_then(|v| v.as_i64()).unwrap_or(0);
    if hwnd == 0 {
        return err("需要 hwnd");
    }
    let mut cfg = d.config_snapshot();
    cfg.select_window_hwnd = hwnd;
    cfg.state_machine = config::SCREEN_PAGE_ID;
    cfg.sanitize();
    commit_to(d, cfg);
    json!({"ok": true, "page": page_name_of(config::SCREEN_PAGE_ID), "hwnd": hwnd})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_page_id_accepts_number_name_and_english() {
        assert_eq!(parse_page_id(&json!(26)), Some(26));
        assert_eq!(parse_page_id(&json!("26")), Some(26));
        // 新名称精确匹配（页面名带横/竖屏后缀）。
        assert_eq!(parse_page_id(&json!("API 投屏（横屏）")), Some(26));
        assert_eq!(parse_page_id(&json!("API 投屏（竖屏）")), Some(54));
        assert_eq!(parse_page_id(&json!("API Cast (Landscape)")), Some(26));
        assert_eq!(parse_page_id(&json!("API Cast (Portrait)")), Some(54));
        assert_eq!(parse_page_id(&json!("API 投屏（竖屏）")), Some(54));
        // 旧脚本不带后缀的中/英文名仍落到横屏页，不破坏旧 API 调用。
        assert_eq!(parse_page_id(&json!("API 投屏")), Some(26));
        assert_eq!(parse_page_id(&json!("API Cast")), Some(26));
        // 竖屏 ID 数字与名称一一对应。
        assert_eq!(parse_page_id(&json!(28)), Some(28));
        assert_eq!(parse_page_id(&json!(55)), Some(55));
        assert_eq!(parse_page_id(&json!("不存在")), None);
    }

    #[test]
    fn execute_rejects_non_object() {
        let r = execute(&json!([1, 2, 3]));
        assert_eq!(r["ok"], json!(false));
    }

    #[test]
    fn execute_unknown_command_is_error() {
        let r = execute(&json!({"type": "nope"}));
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap().contains("未知命令"));
    }

    #[test]
    fn health_and_version_ok() {
        assert_eq!(get_health()["ok"], json!(true));
        assert_eq!(get_version()["ok"], json!(true));
        assert_eq!(get_version()["name"], json!(config::PROGRAM_TITLE));
    }

    // 白名单的 4 条断言已经随 `config_writable` 一起搬进 `config_cmd::tests`。
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    #[test]
    fn stop_without_device_returns_ok() {
        let r = apply_stop(None);
        assert_eq!(r["ok"], true);
    }
}

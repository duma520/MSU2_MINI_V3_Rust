//! HTTP / WebSocket / TCP / UDP / 热文件夹 / 命名管道 / Webhook 的统一服务层。
//!
//! 对应 Python 版的 `start_api_server()` + `start_api_*()` 一组函数。
//! 设计原则：
//! - 所有协议最终都调 `cmd::execute()`，语义只有一份；
//! - 启动/停止都由 `Service` 统一管，配置改了就重启（幂等，重复启动是空操作）；
//! - 任何一路失败只记日志，不影响主程序与其它协议。

pub mod cmd;
pub mod config_cmd;
pub mod frames;
pub mod http;
pub mod mqtt;
pub mod notify;
pub mod pipe;
pub mod stdin;
pub mod tcp;
pub mod udp;
pub mod unix;
pub mod util;
pub mod webhook;
pub mod ws;
pub mod zmq;

use std::sync::{Mutex, OnceLock};

use crate::config::store;

/// 当前运行中的各项服务。
struct Running {
    http: Option<http::Server>,
    tcp: Option<tcp::Listener>,
    udp: Option<udp::Listener>,
    unix: Option<unix::Listener>,
    mqtt: Option<mqtt::Client>,
    zmq: Option<zmq::Listener>,
    webhook: Option<webhook::Receiver>,
    /// 记录上次启动时的配置指纹，配置变了要重启。
    fingerprint: String,
}

fn running() -> &'static Mutex<Running> {
    static R: OnceLock<Mutex<Running>> = OnceLock::new();
    R.get_or_init(|| {
        Mutex::new(Running {
            http: None,
            tcp: None,
            udp: None,
            unix: None,
            mqtt: None,
            zmq: None,
            webhook: None,
            fingerprint: String::new(),
        })
    })
}

/// 配置指纹：端口/开关/协议列表变了才需要重启。
fn fingerprint() -> String {
    let c = store::snapshot();
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        c.api_enable,
        c.api_port,
        c.api_protocols,
        c.webhook_enable,
        c.webhook_port,
        c.api_token,
        c.api_overlay,
        c.mqtt_host,
        c.mqtt_port,
        c.mqtt_username,
        c.mqtt_password,
        c.mqtt_command_topic,
        c.mqtt_response_topic,
    )
}

/// 协议是否启用（`api_protocols` 是逗号分隔的名单）。
pub fn protocol_enabled(name: &str) -> bool {
    let c = store::snapshot();
    c.api_protocols
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .any(|s| s == name)
}

/// 启动（或按最新配置重启）全部服务。幂等。
pub fn start() -> bool {
    let fp = fingerprint();
    let mut g = match running().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };

    if g.fingerprint == fp
        && (g.http.is_some()
            || g.tcp.is_some()
            || g.udp.is_some()
            || g.unix.is_some()
            || g.mqtt.is_some()
            || g.zmq.is_some()
            || g.webhook.is_some())
    {
        return true;
    }

    // 先停掉旧的
    stop_locked(&mut g);

    let cfg = store::snapshot();
    if cfg.api_enable == 0 && cfg.webhook_enable == 0 {
        g.fingerprint = fp;
        return false;
    }

    let mut any = false;

    if cfg.api_enable != 0 {
        let port = cfg.api_port.clamp(1, 65535) as u16;
        g.http = http::start(port);
        any |= g.http.is_some();

        if protocol_enabled("tcp") {
            g.tcp = tcp::start(port.saturating_add(1));
            any |= g.tcp.is_some();
        }
        if protocol_enabled("udp") {
            g.udp = udp::start(port.saturating_add(2));
            any |= g.udp.is_some();
        }
        if protocol_enabled("unix") {
            g.unix = unix::start(unix::default_path());
            any |= g.unix.is_some();
        }
        if protocol_enabled("mqtt") {
            g.mqtt = mqtt::start(mqtt::Options {
                host: cfg.mqtt_host.clone(),
                port: cfg.mqtt_port.clamp(1, 65535) as u16,
                username: cfg.mqtt_username.clone(),
                password: cfg.mqtt_password.clone(),
                command_topic: cfg.mqtt_command_topic.clone(),
                response_topic: cfg.mqtt_response_topic.clone(),
                frame_topic: cfg.mqtt_frame_topic.clone(),
            });
            any |= g.mqtt.is_some();
        }
        if protocol_enabled("zmq") {
            g.zmq = zmq::start(port.saturating_add(3));
            any |= g.zmq.is_some();
        }
        // 命名管道与热文件夹不占端口，只要开了就尽力启动。
        if protocol_enabled("pipe") {
            pipe::start();
        }
        if protocol_enabled("hotfolder") {
            pipe::start_hotfolder();
        }
        if protocol_enabled("stdin") {
            stdin::start();
        }
    }

    if cfg.webhook_enable != 0 {
        let port = cfg.webhook_port.clamp(1, 65535) as u16;
        g.webhook = webhook::start_receiver(port);
        any |= g.webhook.is_some();
    }

    g.fingerprint = fp;
    // 必须先放掉锁再问 `status_line()`：它自己也要锁一次 `running()`，
    // 而 std::sync::Mutex 不可重入。抱着锁调用会自死锁——实测表现是启动后
    // 日志停在「API 热文件夹已监视」不再往下走，窗口也建不出来。
    drop(g);
    crate::util::log::info(&format!("API/Webhook 服务：{}", status_line()));
    any
}

fn stop_locked(g: &mut Running) {
    // 注意：这里的 stop 是**同步**的（置标志 + join 监听线程），必须用 mut 绑定，
    // 保证端口在返回前真正释放；否则设备配置切换触发 `sync()` 重启时，
    // 旧监听线程还阻塞在 accept 上，新绑定立刻报 10048「端口被占用」。
    if let Some(mut s) = g.http.take() {
        s.stop();
    }
    if let Some(mut l) = g.tcp.take() {
        l.stop();
    }
    if let Some(mut l) = g.udp.take() {
        l.stop();
    }
    if let Some(mut w) = g.webhook.take() {
        w.stop();
    }
    if let Some(mut l) = g.unix.take() {
        l.stop();
    }
    if let Some(mut c) = g.mqtt.take() {
        c.stop();
    }
    if let Some(mut z) = g.zmq.take() {
        z.stop();
    }
    pipe::stop();
    g.fingerprint.clear();
}

/// 监听回环 TCP 端口；失败时短暂重试（旧监听刚关闭时系统释放端口可能有毫秒级延迟）。
pub(crate) fn bind_loopback(port: u16) -> std::io::Result<std::net::TcpListener> {
    let addr = ("127.0.0.1", port);
    let mut last = match std::net::TcpListener::bind(addr) {
        Ok(l) => return Ok(l),
        Err(e) => e,
    };
    for _ in 0..12 {
        std::thread::sleep(std::time::Duration::from_millis(25));
        match std::net::TcpListener::bind(addr) {
            Ok(l) => return Ok(l),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// 停止全部服务。
pub fn stop() {
    let mut g = match running().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    stop_locked(&mut g);
}

/// 配置变化后调用：指纹不同就重启，相同则什么都不做。
pub fn sync() {
    let fp = fingerprint();
    let need = {
        let g = match running().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.fingerprint != fp
    };
    if need {
        start();
    }
}

/// 是否在跑（任一路）。
pub fn is_running() -> bool {
    let g = match running().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    g.http.is_some()
        || g.tcp.is_some()
        || g.udp.is_some()
        || g.unix.is_some()
        || g.mqtt.is_some()
        || g.zmq.is_some()
        || g.webhook.is_some()
}

/// 一行状态描述（界面/日志用）。
pub fn status_line() -> String {
    let g = match running().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let cfg = store::snapshot();
    let mut parts: Vec<String> = Vec::new();
    if let Some(h) = g.http.as_ref() {
        parts.push(format!("HTTP:{}", h.port()));
    }
    if let Some(t) = g.tcp.as_ref() {
        parts.push(format!("TCP:{}", t.port()));
    }
    if let Some(u) = g.udp.as_ref() {
        parts.push(format!("UDP:{}", u.port()));
    }
    if let Some(x) = g.unix.as_ref() {
        parts.push(format!("Unix:{}", x.path()));
    }
    if let Some(m) = g.mqtt.as_ref() {
        parts.push(format!("MQTT:{}", m.address()));
    }
    if let Some(z) = g.zmq.as_ref() {
        parts.push(format!("ZeroMQ:{}", z.port()));
    }
    if let Some(w) = g.webhook.as_ref() {
        parts.push(format!("Webhook:{}", w.port()));
    }
    if pipe::is_running() {
        parts.push("管道".to_string());
    }
    if pipe::hotfolder_running() {
        parts.push("热文件夹".to_string());
    }
    if stdin::is_running() {
        parts.push("stdin".to_string());
    }
    if parts.is_empty() {
        if cfg.api_enable == 0 && cfg.webhook_enable == 0 {
            "未启用".to_string()
        } else {
            "启动失败（端口可能被占用）".to_string()
        }
    } else {
        parts.join(" · ")
    }
}

/// 把一段文本投到屏幕上显示 `seconds` 秒，然后自动回落。
///
/// Webhook 收到消息、API `/api/text` 都走这里。实现方式是：
/// 把文字烧成帧放进帧存储（覆盖模式生效时渲染循环会直接用它），
/// 到点后清掉帧，页面自然回到原状态。
pub fn display_text(dev: &std::sync::Arc<crate::device::runtime::Device>, text: &str, source: &str, seconds: f64) {
    use crate::render::Canvas;

    let mut canvas = Canvas::filled(
        crate::config::SHOW_WIDTH,
        crate::config::SHOW_HEIGHT,
        (0, 0, 0),
    );

    // 第一行：消息正文（自动换行到两行以内）
    let lines = crate::render::font::wrap_text(
        text,
        &match crate::render::pages_render::font(18) {
            Some(f) => f,
            None => {
                crate::util::log::warn("显示文字失败：字体未加载");
                return;
            }
        },
        crate::config::SHOW_WIDTH as i32 - 8,
    );
    let show: Vec<&String> = lines.iter().take(3).collect();
    let line_h = 22;
    let start_y = (crate::config::SHOW_HEIGHT as i32 - line_h * show.len() as i32) / 2;

    if let Some(f) = crate::render::pages_render::font(18) {
        for (i, line) in show.iter().enumerate() {
            let w = f.measure_f(line) as i32;
            crate::render::font::draw_text(
                &mut canvas,
                line,
                (crate::config::SHOW_WIDTH as i32 - w) / 2,
                start_y + i as i32 * line_h,
                Some(&f),
                (255, 255, 255),
                crate::render::font::Anchor::LeftAscender,
            );
        }
    }
    // 右下角挂个来源标记，一眼能看出是谁推的
    if let Some(f) = crate::render::pages_render::font(10) {
        let tag = format!("[{source}]");
        let w = f.measure_f(&tag) as i32;
        crate::render::font::draw_text(
            &mut canvas,
            &tag,
            crate::config::SHOW_WIDTH as i32 - w - 2,
            crate::config::SHOW_HEIGHT as i32 - 12,
            Some(&f),
            (120, 200, 255),
            crate::render::font::Anchor::LeftAscender,
        );
    }

    let rgb = crate::device::frame::canvas_to_rgb888(&canvas);
    let key = frames::device_key(Some(dev));
    // 走定时清帧：由单一调度线程按到期时刻清除（不再每次调用起一个睡眠线程）。
    frames::set_frame_timed(&key, std::sync::Arc::new(rgb), seconds.max(0.5));
    // 覆盖模式：让渲染循环立刻切到帧；非覆盖模式：切到 API 页
    {
        let mut rt = dev.rt();
        if rt.config.api_overlay != 0 {
            rt.state_change = 1;
            rt.force_lcd_reset = true;
        } else {
            drop(rt);
            cmd::set_page(dev, crate::config::API_PAGE_ID);
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_enabled_reads_csv_list() {
        store::update(move |c| {
            c.api_protocols = "tcp,hotfolder".to_string();
        });
        assert!(protocol_enabled("tcp"));
        assert!(protocol_enabled("hotfolder"));
        assert!(!protocol_enabled("zmq"));
    }

    #[test]
    fn fingerprint_changes_with_port() {
        store::update(move |c| {
            c.api_port = 9000;
        });
        let a = fingerprint();
        store::update(move |c| {
            c.api_port = 9001;
        });
        assert_ne!(a, fingerprint());
    }

    #[test]
    fn status_line_is_nonempty() {
        assert!(!status_line().is_empty());
    }

    /// 回归：旧监听线程阻塞在 accept 上导致 stop 后端口不释放，
    /// 设备配置切换触发 `sync()` 重启时 8632/8633 再绑定报 10048。
    #[test]
    fn servers_release_ports_synchronously_on_stop() {
        let port = 39177u16;
        if let Some(mut a) = http::start(port) {
            a.stop();
            let Some(mut b) = http::start(port) else {
                panic!("HTTP 停止后端口未释放，无法立即重新绑定 {port}");
            };
            b.stop();
        }
        let tport = 39178u16;
        if let Some(mut a) = tcp::start(tport) {
            a.stop();
            let Some(mut b) = tcp::start(tport) else {
                panic!("TCP 停止后端口未释放，无法立即重新绑定 {tport}");
            };
            b.stop();
        }
        let uport = 39180u16;
        if let Some(mut a) = udp::start(uport) {
            a.stop();
            let Some(mut b) = udp::start(uport) else {
                panic!("UDP 停止后端口未释放，无法立即重新绑定 {uport}");
            };
            b.stop();
        }
    }
}

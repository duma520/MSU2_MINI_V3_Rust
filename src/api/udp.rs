//! 原生 UDP 命令口（`api_port + 2`）。
//!
//! 对应 Python `start_api_udp()`。每个数据报一条 JSON，回一个 JSON 数据报。
//! 单包上限 64KB（UDP 硬限制），超长直接丢弃并记日志。

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::cmd;

/// UDP 监听句柄。
pub struct Listener {
    running: Arc<AtomicBool>,
    port: u16,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Listener {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// 停止并等待监听线程退出（返回时端口已释放）。
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// 启动 UDP 命令口。端口占用返回 None。
pub fn start(port: u16) -> Option<Listener> {
    // 只监听回环：Python 版是 `sock.bind(("127.0.0.1", base + 2))`。
    let socket = match UdpSocket::bind(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            crate::util::log::warn(&format!("API UDP 端口 {port} 无法监听：{e}"));
            return None;
        }
    };
    // 设个读超时，以便 stop 后能退出循环。
    let _ = socket.set_read_timeout(Some(std::time::Duration::from_millis(50)));

    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();

    let thread = std::thread::Builder::new()
        .name("msu2-api-udp".to_string())
        .spawn(move || {
    crate::util::log::info(&format!("API UDP 已监听 127.0.0.1:{port}"));
            let mut buf = vec![0u8; 65536];
            loop {
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                let (n, peer) = match socket.recv_from(&mut buf) {
                    Ok(v) => v,
                    Err(_) => continue, // 超时或临时错误，继续
                };
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let value = serde_json::from_str::<serde_json::Value>(trimmed)
                    .unwrap_or_else(|_| serde_json::json!({"ok": false, "error": "不是合法 JSON"}));
                let resp = cmd::execute(&value).to_string();
                let _ = socket.send_to(resp.as_bytes(), peer);
            }
            crate::util::log::info("API UDP 已停止");
        })
        .ok()?;

    Some(Listener { running, port, thread: Some(thread) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_roundtrip() {
        let port = 39174u16;
        let Some(mut l) = start(port) else {
            return;
        };
        assert!(l.is_running());

        let c = UdpSocket::bind(("127.0.0.1", 0)).expect("bind client");
        c.set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        c.send_to(b"{\"type\":\"health\"}", ("127.0.0.1", port))
            .unwrap();

        let mut buf = [0u8; 4096];
        match c.recv_from(&mut buf) {
            Ok((n, _)) => {
                let s = String::from_utf8_lossy(&buf[..n]);
                assert!(s.contains("\"ok\""), "{s}");
            }
            Err(e) => panic!("没收到 UDP 回包：{e}"),
        }

        l.stop();
    }
}

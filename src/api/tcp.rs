//! 原生 TCP 命令端口（`api_port + 1`）。
//!
//! 对应 Python `start_api_tcp()`。协议极简：一行一条 JSON，回一行 JSON。
//! 用换行分帧（而不是长度前缀），因为这样 `nc` / telnet 也能直接试。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::cmd;

/// TCP 监听句柄。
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

/// 启动 TCP 命令口。端口占用返回 None。
pub fn start(port: u16) -> Option<Listener> {
    // 只监听回环：Python 版是 `ThreadingTCPServer(("127.0.0.1", base + 1))`。
    // 绑 0.0.0.0 会把「谁都能改副屏显示什么」的控制口暴露到整个局域网。
    let listener = match super::bind_loopback(port) {
        Ok(l) => l,
        Err(e) => {
            crate::util::log::warn(&format!("API TCP 端口 {port} 无法监听：{e}"));
            return None;
        }
    };
    if let Err(e) = listener.set_nonblocking(true) {
        crate::util::log::warn(&format!("API TCP 端口 {port} 无法设为非阻塞：{e}"));
        return None;
    }
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();

    let thread = std::thread::Builder::new()
        .name("msu2-api-tcp".to_string())
        .spawn(move || {
    crate::util::log::info(&format!("API TCP 已监听 127.0.0.1:{port}"));
            loop {
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((s, _addr)) => {
                        // 并发连接上限：满则直接丢弃该连接（与 UDP 超限丢弃同策略）。
                        let Some(_permit) = super::util::tcp_slots()
                            .acquire_timeout(std::time::Duration::from_millis(200))
                        else {
                            continue;
                        };
                        let _ = std::thread::Builder::new()
                            .name("msu2-api-tcp-conn".to_string())
                            .spawn(move || {
                                let _permit = _permit;
                                serve_conn(s);
                            });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
            crate::util::log::info("API TCP 已停止");
        })
        .ok()?;

    Some(Listener { running, port, thread: Some(thread) })
}

fn serve_conn(stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(120)));
    let mut writer = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        // 不用 `.lines()`：单行无上限时一个不含换行的超长输入会把内存撑爆。
        // 这里按字符读并在超过 MAX_TCP_LINE 时断开。
        match read_line_limited(&mut reader, &mut line, super::util::MAX_TCP_LINE) {
            Ok(0) => break, // EOF
            Ok(_) => {}
            Err(_) => break, // 超长或 IO 错误
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = serde_json::from_str::<serde_json::Value>(trimmed)
            .unwrap_or_else(|_| serde_json::json!({"error": "不是合法 JSON"}));
        let resp = cmd::execute(&value);
        if writeln!(writer, "{resp}").is_err() {
            break;
        }
        if writer.flush().is_err() {
            break;
        }
    }
}

/// 读一行（到 `\n` 为止，含 `\n`），超过 `limit` 字节返回错误。
fn read_line_limited<R: BufRead>(r: &mut R, out: &mut String, limit: usize) -> std::io::Result<usize> {
    let mut total = 0usize;
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return Ok(total);
        }
        let (used, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if total + used > limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "line too long",
            ));
        }
        // 逐字节 UTF-8 校验：用 lossy 会悄悄替换坏数据，这里不合法就报错断开。
        let chunk = &buf[..used];
        let s = std::str::from_utf8(chunk).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid utf8")
        })?;
        out.push_str(s);
        r.consume(used);
        total += used;
        if done {
            return Ok(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    #[test]
    fn tcp_roundtrip() {
        // 用一个高位随机端口，尽量避免撞车。
        let port = 39172u16;
        let Some(mut l) = start(port) else {
            // 端口被占用就跳过（CI/本机可能已有实例）。
            return;
        };
        assert!(l.is_running());

        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.write_all(b"{\"type\":\"health\"}\n").unwrap();
        s.flush().unwrap();
        let mut rd = BufReader::new(s);
        let mut line = String::new();
        rd.read_line(&mut line).unwrap();
        assert!(line.contains("\"ok\""), "{line}");

        l.stop();
    }
}

//! Unix Domain Socket 命令端口（程序目录 `api_unix.sock`，JSON 行协议）。
//!
//! 对应 Python `start_api_unix()`：Windows 10 1803+ 与 Unix 都支持 AF_UNIX。
//! Windows 上用 `uds_windows`（只把 WinSock 的 AF_UNIX 包成 std 风格接口），
//! Unix 上直接用标准库。协议与 TCP 口完全一致：一行一个 JSON，回一行 JSON。

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

use super::cmd;

/// Unix Socket 监听句柄。
pub struct Listener {
    running: Arc<AtomicBool>,
    path: PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Listener {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// socket 文件路径（`/api/protocols` 与状态行显示用）。
    pub fn path(&self) -> String {
        self.path.display().to_string()
    }

    /// 停止并等待监听线程退出（返回时 socket 文件已清理）。
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 默认路径：程序目录 `api_unix.sock`（与 Python `get_base_config_dir()` 同口径）。
pub fn default_path() -> PathBuf {
    crate::util::paths::base_dir().join("api_unix.sock")
}

/// 启动 Unix Domain Socket 命令口；失败返回 None（只记日志，不影响主程序）。
pub fn start(path: PathBuf) -> Option<Listener> {
    // 与 Python 一致：先清掉残留的旧 socket 文件再绑定。
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            crate::util::log::warn(&format!(
                "API Unix Domain Socket 不可用（{}）：{e}",
                path.display()
            ));
            return None;
        }
    };
    if let Err(e) = listener.set_nonblocking(true) {
        crate::util::log::warn(&format!("API Unix Socket 无法设为非阻塞：{e}"));
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    let thread_path = path.clone();

    let thread = std::thread::Builder::new()
        .name("msu2-api-unix".to_string())
        .spawn(move || {
            crate::util::log::info(&format!(
                "API Unix Domain Socket 已就绪：{}",
                thread_path.display()
            ));
            loop {
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((s, _addr)) => {
                        // 并发连接上限与 TCP 口共享同一个信号量；满则直接丢弃。
                        let Some(_permit) = super::util::tcp_slots()
                            .acquire_timeout(std::time::Duration::from_millis(200))
                        else {
                            continue;
                        };
                        let _ = std::thread::Builder::new()
                            .name("msu2-api-unix-conn".to_string())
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
            let _ = std::fs::remove_file(&thread_path);
            crate::util::log::info("API Unix Domain Socket 已停止");
        })
        .ok()?;

    Some(Listener {
        running,
        path,
        thread: Some(thread),
    })
}

fn serve_conn(stream: UnixStream) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(120)));
    let mut writer = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match read_line_limited(&mut reader, &mut line, super::util::MAX_TCP_LINE) {
            Ok(0) => break, // EOF
            Ok(_) => {}
            Err(_) => break,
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

    #[test]
    fn unix_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "msu2_unix_test_{}.sock",
            std::process::id()
        ));
        let Some(mut l) = start(path.clone()) else {
            // 系统不支持 AF_UNIX（老 Windows）时跳过。
            return;
        };
        assert!(l.is_running());
        let mut s = UnixStream::connect(&path).expect("connect");
        s.write_all(b"{\"type\":\"health\"}\n").unwrap();
        s.flush().unwrap();
        let mut rd = BufReader::new(s);
        let mut line = String::new();
        rd.read_line(&mut line).unwrap();
        assert!(line.contains("\"ok\""), "{line}");
        l.stop();
        assert!(!path.exists());
    }
}

//! ZeroMQ 接入（内置最小 ZMTP 3.0/3.1 实现，零外部依赖）。
//!
//! 对应 Python `start_api_zmq()`：监听 `tcp://127.0.0.1:(api_port + 3)`，ROUTER 角色由
//! 我们这里以 **REP** 角色提供：收一条 JSON 命令 → 调 `cmd::execute` → 回一条 JSON。
//! 只支持 NULL 安全机制、只有 REQ 客户端；不做订阅/多帧业务消息/曲线加密。
//!
//! 线格式（pyzmq 27 / libzmq 实测）：
//! 1. 客户端先发 10 字节签名（`ff 00 00 00 00 00 00 00 01 7f`），等服务器签名；
//! 2. 服务器发完整 64 字节 greeting（签名 + 版本 `03 01` + `NULL` 机制 + 角色 + filler）；
//! 3. 客户端发剩余 54 字节 greeting + READY 命令帧（Socket-Type=REQ）；
//! 4. 服务器回 READY 命令帧（Socket-Type=REP）；
//! 5. REQ 消息 = 空分隔帧(MORE) + 正文帧；REP 应答 = 空分隔帧(MORE) + 正文帧。

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::cmd;

const SIGNATURE: [u8; 10] = [0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x7f];
const FILLER_LEN: usize = 31;
const MECH_LEN: usize = 20;
/// 单条命令/响应 JSON 上限（与 TCP 行上限无关；ZMQ 是长度前缀，可以放心放大到 4MB 以防帧投屏）。
const MAX_MESSAGE: usize = 4 * 1024 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// ZMQ 监听句柄。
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

/// 启动 ZeroMQ REP 端口（`api_port + 3`）。端口占用返回 None。
pub fn start(port: u16) -> Option<Listener> {
    let listener = match super::bind_loopback(port) {
        Ok(l) => l,
        Err(e) => {
            crate::util::log::warn(&format!("API ZeroMQ 端口 {port} 无法监听：{e}"));
            return None;
        }
    };
    if let Err(e) = listener.set_nonblocking(true) {
        crate::util::log::warn(&format!("API ZeroMQ 端口 {port} 无法设为非阻塞：{e}"));
        return None;
    }
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();

    let thread = std::thread::Builder::new()
        .name("msu2-api-zmq".to_string())
        .spawn(move || {
            crate::util::log::info(&format!(
                "API ZeroMQ 已监听 127.0.0.1:{port}（REP/REQ，内置 ZMTP 3.x，JSON）"
            ));
            loop {
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((s, _addr)) => {
                        let Some(permit) = super::util::tcp_slots()
                            .acquire_timeout(Duration::from_millis(200))
                        else {
                            continue;
                        };
                        let conn_flag = flag.clone();
                        let _ = std::thread::Builder::new()
                            .name("msu2-api-zmq-conn".to_string())
                            .spawn(move || {
                                let _permit = permit;
                                serve_conn(s, conn_flag);
                            });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            crate::util::log::info("API ZeroMQ 已停止");
        })
        .ok()?;

    Some(Listener { running, port, thread: Some(thread) })
}

/// 一个已连接的 REQ 客户端处理循环。
fn serve_conn(mut stream: TcpStream, running: Arc<AtomicBool>) {
    // Windows 上 accept 出来的套接字会继承监听套接字的非阻塞模式；
    // 这里改回阻塞 + 读超时，才能用 read_exact/read_timeout 做分帧。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    if handshake(&mut stream).is_err() {
        return;
    }
    // 消息阶段用 400ms 读超时轮询退出标志，这样停止服务时连接线程能及时收尾。
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    loop {
        if !running.load(Ordering::SeqCst) {
            break;
        }
        let msg = match read_message(&mut stream, &running) {
            Ok(Some(m)) => m,
            Ok(None) => continue, // 超时，回去检查 running
            Err(_) => break,     // EOF / 协议错误 / 超长
        };
        let resp = match std::str::from_utf8(&msg) {
            Ok(text) => match serde_json::from_str::<serde_json::Value>(text.trim()) {
                Ok(v) => cmd::execute(&v),
                Err(e) => serde_json::json!({"ok": false, "error": format!("不是合法 JSON：{e}")}),
            },
            Err(e) => serde_json::json!({"ok": false, "error": format!("不是合法 UTF-8：{e}")}),
        };
        let body = match serde_json::to_vec(&resp) {
            Ok(b) => b,
            Err(_) => continue,
        };
        if write_reply(&mut stream, &body).is_err() {
            break;
        }
    }
}

fn read_exact(stream: &mut TcpStream, buf: &mut [u8]) -> io::Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        match stream.read(&mut buf[got..]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut => {
                return Err(e)
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// ZMTP 3.x greeting：先读 10 字节签名 → 发完整 64 字节 greeting → 读剩余 54 字节。
fn handshake(stream: &mut TcpStream) -> io::Result<()> {
    let mut sig = [0u8; 10];
    read_exact(stream, &mut sig)?;
    if sig != SIGNATURE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad zmq signature"));
    }

    let mut greeting = Vec::with_capacity(64);
    greeting.extend_from_slice(&SIGNATURE);
    greeting.extend_from_slice(&[3, 1]); // ZMTP 3.1
    let mut mech = [0u8; MECH_LEN];
    mech[..4].copy_from_slice(b"NULL");
    greeting.extend_from_slice(&mech);
    greeting.push(0x00); // as-server = false（REP 不需要服务器角色）
    greeting.extend_from_slice(&[0u8; FILLER_LEN]);
    debug_assert_eq!(greeting.len(), 64);
    stream.write_all(&greeting)?;
    stream.flush()?;

    let mut rest = [0u8; 64 - 10];
    read_exact(stream, &mut rest)?;
    let major = rest[0];
    let minor = rest[1];
    if major != 3 || minor > 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported zmtp version"));
    }
    if &rest[2..6] != b"NULL" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "only NULL mechanism supported"));
    }

    // 读客户端 READY 命令帧（中间若有其它命令一律拒绝）。
    let (more, is_cmd, body) = read_frame(stream, 4096)?;
    if more || !is_cmd {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected READY command"));
    }
    let name = read_short_string(&body, 0)?;
    if name != "READY" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected READY command"));
    }

    // 回 READY 命令帧：Socket-Type=REP，Identity 空。
    let mut frame = Vec::with_capacity(40);
    frame.push(0x04); // 短命令帧：flags=COMMAND
    let mut payload = Vec::new();
    payload.push(5);
    payload.extend_from_slice(b"READY");
    payload.push(11);
    payload.extend_from_slice(b"Socket-Type");
    payload.extend_from_slice(&3u32.to_be_bytes());
    payload.extend_from_slice(b"REP");
    payload.push(8);
    payload.extend_from_slice(b"Identity");
    payload.extend_from_slice(&0u32.to_be_bytes());
    frame.push(payload.len() as u8);
    frame.extend_from_slice(&payload);
    stream.write_all(&frame)?;
    stream.flush()
}

fn read_short_string(buf: &[u8], pos: usize) -> io::Result<String> {
    let len = *buf.get(pos).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short"))?
        as usize;
    let bytes = buf
        .get(pos + 1..pos + 1 + len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short"))?;
    String::from_utf8(bytes.to_vec())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8"))
}

/// 读一帧：返回 (MORE, COMMAND, payload)。支持短帧与 8 字节长度长帧；超长直接报错断开。
fn read_frame(stream: &mut TcpStream, max: usize) -> io::Result<(bool, bool, Vec<u8>)> {
    let mut flags_buf = [0u8; 1];
    read_exact(stream, &mut flags_buf)?;
    let flags = flags_buf[0];
    let more = flags & 0x01 != 0;
    let long = flags & 0x02 != 0;
    let is_cmd = flags & 0x04 != 0;
    if flags & 0xF8 != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown frame flags"));
    }
    let len: usize = if long {
        let mut lb = [0u8; 8];
        read_exact(stream, &mut lb)?;
        u64::from_be_bytes(lb) as usize
    } else {
        let mut lb = [0u8; 1];
        read_exact(stream, &mut lb)?;
        lb[0] as usize
    };
    if len > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        read_exact(stream, &mut body)?;
    }
    Ok((more, is_cmd, body))
}

/// 读一条完整消息（REQ：空分隔帧 + 正文帧）。读超时且未开始读任何字节时返回 Ok(None)。
fn read_message(stream: &mut TcpStream, running: &Arc<AtomicBool>) -> io::Result<Option<Vec<u8>>> {
    let mut started = false;
    let mut msg: Vec<u8> = Vec::new();
    loop {
        if !running.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let mut head = [0u8; 1];
        match stream.read(&mut head) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof")),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut =>
            {
                if !started {
                    return Ok(None);
                }
                // 已经读到半帧却超时：客户端可能卡死或正在慢速发送，继续等直到 running=false。
                continue;
            }
            Err(e) => return Err(e),
        }
        started = true;
        // 一旦开始读一帧，把超时放宽到握手级，避免大帧正文在 400ms 轮询超时里被误杀。
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let flags = head[0];
        let more = flags & 0x01 != 0;
        let long = flags & 0x02 != 0;
        let is_cmd = flags & 0x04 != 0;
        if flags & 0xF8 != 0 || is_cmd {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected frame"));
        }
        let len: usize = if long {
            let mut lb = [0u8; 8];
            read_exact(stream, &mut lb)?;
            let l = u64::from_be_bytes(lb);
            if l > MAX_MESSAGE as u64 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
            }
            l as usize
        } else {
            let mut lb = [0u8; 1];
            read_exact(stream, &mut lb)?;
            lb[0] as usize
        };
        if msg.len() + len > MAX_MESSAGE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
        }
        if len > 0 {
            let start = msg.len();
            msg.resize(start + len, 0);
            read_exact(stream, &mut msg[start..])?;
        }
        if !more {
            break;
        }
    }
    if msg.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty request"));
    }
    stream.set_read_timeout(Some(Duration::from_millis(400)))?;
    Ok(Some(msg))
}

/// 回 REP 应答：空分隔帧（MORE）+ 正文帧（短帧或长帧）。
fn write_reply(stream: &mut TcpStream, body: &[u8]) -> io::Result<()> {
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(&[0x01, 0x00]); // MORE 空帧
    if body.len() < 256 {
        out.push(0x00);
        out.push(body.len() as u8);
    } else {
        out.push(0x02); // LONG
        out.extend_from_slice(&(body.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(body);
    stream.write_all(&out)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;

    fn send_frame(out: &mut Vec<u8>, flags: u8, body: &[u8]) {
        if body.len() < 256 {
            out.push(flags);
            out.push(body.len() as u8);
        } else {
            out.push(flags | 0x02);
            out.extend_from_slice(&(body.len() as u64).to_be_bytes());
        }
        out.extend_from_slice(body);
    }

    fn ready_payload(socket_type: &str) -> Vec<u8> {
        let mut p = Vec::new();
        p.push(5);
        p.extend_from_slice(b"READY");
        p.push(11);
        p.extend_from_slice(b"Socket-Type");
        p.extend_from_slice(&(socket_type.len() as u32).to_be_bytes());
        p.extend_from_slice(socket_type.as_bytes());
        p.push(8);
        p.extend_from_slice(b"Identity");
        p.extend_from_slice(&0u32.to_be_bytes());
        p
    }

    #[test]
    fn zmq_handshake_and_roundtrip() {
        let port = 39672u16;
        let Some(mut l) = start(port) else {
            return;
        };
        assert!(l.is_running());
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();

        // 客户端：发签名 → 收 64 字节 greeting → 发剩余 54 字节 + READY。
        s.write_all(&SIGNATURE).unwrap();
        s.flush().unwrap();
        let mut greet = [0u8; 64];
        read_exact(&mut s, &mut greet).unwrap();
        assert_eq!(&greet[..10], &SIGNATURE);
        assert_eq!(&greet[10..12], &[3, 1]);
        assert_eq!(&greet[12..16], b"NULL");
        let mut rest = Vec::new();
        rest.extend_from_slice(&[3, 1]);
        let mut mech = [0u8; MECH_LEN];
        mech[..4].copy_from_slice(b"NULL");
        rest.extend_from_slice(&mech);
        rest.push(0);
        rest.extend_from_slice(&[0u8; FILLER_LEN]);
        assert_eq!(rest.len(), 54);
        let mut ready = Vec::new();
        send_frame(&mut ready, 0x04, &ready_payload("REQ"));
        s.write_all(&rest).unwrap();
        s.write_all(&ready).unwrap();
        s.flush().unwrap();

        // 服务器 READY 帧。
        let (more, is_cmd, body) = read_frame(&mut s, 4096).unwrap();
        assert!(!more && is_cmd);
        assert_eq!(read_short_string(&body, 0).unwrap(), "READY");

        // REQ 请求：[空 MORE][正文]；REP 应答：[空 MORE][正文]。
        let req = br#"{"type":"health"}"#;
        let mut out = Vec::new();
        send_frame(&mut out, 0x01, b"");
        send_frame(&mut out, 0x00, req);
        s.write_all(&out).unwrap();
        s.flush().unwrap();

        let (more1, cmd1, body1) = read_frame(&mut s, 4096).unwrap();
        assert!(more1 && !cmd1 && body1.is_empty());
        let (more2, cmd2, body2) = read_frame(&mut s, 4096).unwrap();
        assert!(!more2 && !cmd2);
        let v: serde_json::Value = serde_json::from_slice(&body2).unwrap();
        assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(true), "{v}");
        l.stop();
    }

    #[test]
    fn zmq_bad_signature_is_closed() {
        let port = 39673u16;
        let Some(mut l) = start(port) else {
            return;
        };
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(&[0u8; 10]).unwrap();
        let mut b = [0u8; 1];
        // 服务器应关闭连接或至少不回 greeting。
        let n = s.read(&mut b).unwrap_or(0);
        assert_eq!(n, 0);
        l.stop();
    }

    #[test]
    fn zmq_invalid_json_gets_error_reply() {
        fn send_frame_bytes(out: &mut Vec<u8>, flags: u8, body: &[u8]) {
            if body.len() < 256 {
                out.push(flags);
                out.push(body.len() as u8);
            } else {
                out.push(flags | 0x02);
                out.extend_from_slice(&(body.len() as u64).to_be_bytes());
            }
            out.extend_from_slice(body);
        }
        let port = 39674u16;
        let Some(mut l) = start(port) else {
            return;
        };
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(&SIGNATURE).unwrap();
        let mut greet = [0u8; 64];
        read_exact(&mut s, &mut greet).unwrap();
        let mut rest = Vec::new();
        rest.extend_from_slice(&[3, 1]);
        let mut mech = [0u8; MECH_LEN];
        mech[..4].copy_from_slice(b"NULL");
        rest.extend_from_slice(&mech);
        rest.push(0);
        rest.extend_from_slice(&[0u8; FILLER_LEN]);
        let mut ready = Vec::new();
        send_frame_bytes(&mut ready, 0x04, &ready_payload("REQ"));
        s.write_all(&rest).unwrap();
        s.write_all(&ready).unwrap();
        let (_, _, _) = read_frame(&mut s, 4096).unwrap();
        let mut out = Vec::new();
        send_frame_bytes(&mut out, 0x01, b"");
        send_frame_bytes(&mut out, 0x00, b"{not json");
        s.write_all(&out).unwrap();
        let (_, _, _) = read_frame(&mut s, 4096).unwrap();
        let (_, _, body) = read_frame(&mut s, 4096).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(false), "{v}");
        l.stop();
    }

    /// 真实 libzmq 互操作：由本机 Python + pyzmq 作为 REQ 客户端跑 scaffold\zmq_interop.py。
    /// 需要 Python 环境（可用 MSU2_TEST_PYTHON 指定解释器），所以默认 #[ignore]，手动用
    /// `cargo test --offline zmq::tests::zmq_pyzmq_interop -- --ignored --nocapture` 跑。
    #[test]
    #[ignore = "需要本机 Python + pyzmq 做真实 libzmq 互操作"]
    fn zmq_pyzmq_interop() {
        let port = 39690u16;
        let Some(mut l) = start(port) else {
            return;
        };
        assert!(l.is_running());
        let py = std::env::var("MSU2_TEST_PYTHON").unwrap_or_else(|_| "python".to_string());
        let script = std::path::Path::new("scaffold").join("zmq_interop.py");
        let out = std::process::Command::new(py)
            .arg(&script)
            .arg(port.to_string())
            .output()
            .expect("启动 Python 失败");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "pyzmq 客户端失败：status={:?}\nstdout={stdout}\nstderr={stderr}",
            out.status.code()
        );
        for key in ["REPLY1", "REPLY2", "REPLY3", "REPLY4"] {
            assert!(stdout.contains(key), "缺少 {key}：\n{stdout}");
        }
        assert!(stdout.contains("\"version\""), "version 回包缺字段：\n{stdout}");
        l.stop();
        assert!(!l.is_running());
    }
}

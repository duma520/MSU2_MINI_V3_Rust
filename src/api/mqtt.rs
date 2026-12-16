//! MQTT 3.1.1 客户端接入（外部 Broker，不依赖 paho/tokio）。
//!
//! 对应 Python `start_api_mqtt()`：连接设置里的 Broker，
//! - 订阅命令主题：收到 JSON 命令后走 `cmd::execute()`，把响应发回响应主题；
//! - 低频推送当前活跃屏的投屏帧（RGB888 原始字节，有变化才发，节流 ≥0.5s）。
//! 只用最基础的 CONNECT/SUBSCRIBE/PUBLISH(QoS0)/PINGREQ，断线按 1→10s 指数退避重连。

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

/// 连接参数（来自配置快照，启动时定型）。
#[derive(Clone, Debug)]
pub struct Options {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub command_topic: String,
    pub response_topic: String,
    pub frame_topic: String,
}

fn nonempty(s: &str, default: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        default.to_string()
    } else {
        t.to_string()
    }
}

/// MQTT 客户端句柄。
pub struct Client {
    running: Arc<AtomicBool>,
    sock: Arc<Mutex<Option<TcpStream>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    address: String,
}

impl Client {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// 一行状态描述用（`host:port`）。
    pub fn address(&self) -> String {
        self.address.clone()
    }

    /// 停止：关掉底层 socket 让阻塞读立刻返回，并等线程退出。
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(s) = lock(self.sock.as_ref()).take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// 启动 MQTT 接入。线程立刻返回；连不上只记日志并自动重连。
pub fn start(opts: Options) -> Option<Client> {
    let host = nonempty(&opts.host, "127.0.0.1");
    let port = if opts.port == 0 { 1883 } else { opts.port };
    let password = if opts.password.is_empty() {
        std::env::var("MQTT_PASSWORD").unwrap_or_default()
    } else {
        opts.password.clone()
    };
    let o = Options {
        host: host.clone(),
        port,
        username: opts.username.trim().to_string(),
        password,
        command_topic: nonempty(&opts.command_topic, "msu2/command"),
        response_topic: nonempty(&opts.response_topic, "msu2/response"),
        frame_topic: nonempty(&opts.frame_topic, "msu2/frame"),
    };
    let address = format!("{host}:{port}");
    let running = Arc::new(AtomicBool::new(true));
    let sock = Arc::new(Mutex::new(None::<TcpStream>));
    let flag = running.clone();
    let slot = sock.clone();
    let addr_for_log = address.clone();

    let thread = std::thread::Builder::new()
        .name("msu2-api-mqtt".to_string())
        .spawn(move || {
            let mut backoff_ms: u64 = 1000;
            while flag.load(Ordering::SeqCst) {
                match connect_and_run(&o, &flag, &slot, &mut backoff_ms) {
                    Ok(()) => {}
                    Err(e) => {
                        if flag.load(Ordering::SeqCst) {
                            crate::util::log::warn(&format!(
                                "API MQTT {addr_for_log}：{e}（{} 秒后重连）",
                                backoff_ms / 1000
                            ));
                        }
                    }
                }
                // 确保异常退出也清掉 socket 槽。
                let _ = lock(&slot).take();
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                let until = Instant::now() + Duration::from_millis(backoff_ms);
                while Instant::now() < until && flag.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                backoff_ms = (backoff_ms * 2).min(10_000);
            }
            crate::util::log::info("API MQTT 已停止");
        })
        .ok()?;

    Some(Client {
        running,
        sock,
        thread: Some(thread),
        address,
    })
}

/// 建立一次连接并运行到断开；成功连上会把退避重置回 1 秒。
fn connect_and_run(
    o: &Options,
    running: &AtomicBool,
    sock_slot: &Mutex<Option<TcpStream>>,
    backoff_ms: &mut u64,
) -> Result<(), String> {
    let addrs: Vec<SocketAddr> = (o.host.as_str(), o.port)
        .to_socket_addrs()
        .map_err(|e| format!("解析 Broker 地址失败：{e}"))?
        .collect();
    let stream = addrs
        .iter()
        .find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(3)).ok())
        .ok_or_else(|| format!("无法连接 {}:{}（{e}）", o.host, o.port, e = "连接超时或被拒绝"))?;
    let _ = stream.set_nodelay(true);
    let mut writer = stream.try_clone().map_err(|e| format!("复制 socket 失败：{e}"))?;
    let mut reader = stream.try_clone().map_err(|e| format!("复制 socket 失败：{e}"))?;
    *lock(sock_slot) = Some(stream);

    // ---- CONNECT ----
    let mut body = Vec::new();
    push_utf8(&mut body, "MQTT");
    body.push(4u8); // protocol level 3.1.1
    let mut flags = 0x02u8; // clean session
    if !o.username.is_empty() {
        flags |= 0x80;
        if !o.password.is_empty() {
            flags |= 0x40;
        }
    }
    body.push(flags);
    body.extend_from_slice(&30u16.to_be_bytes()); // keepalive 30s
    push_utf8(&mut body, "msu2_mini_v3_rust");
    if !o.username.is_empty() {
        push_utf8(&mut body, &o.username);
        if !o.password.is_empty() {
            push_utf8(&mut body, &o.password);
        }
    }
    write_packet(&mut writer, 0x10, &body).map_err(|e| format!("发送 CONNECT 失败：{e}"))?;

    let (h, p) = read_packet(&mut reader).map_err(|e| format!("等待 CONNACK 失败：{e}"))?;
    if (h & 0xF0) != 0x20 || p.len() < 2 {
        return Err(format!("Broker 返回了非 CONNACK 报文（0x{h:02X}）"));
    }
    if p[1] != 0 {
        return Err(format!("Broker 拒绝连接，返回码 {}", p[1]));
    }

    // ---- SUBSCRIBE（QoS1，与 Python paho 一致）----
    let mut sub = Vec::new();
    sub.extend_from_slice(&1u16.to_be_bytes()); // packet id
    push_utf8(&mut sub, &o.command_topic);
    sub.push(1u8); // requested QoS 1
    write_packet(&mut writer, 0x82, &sub).map_err(|e| format!("发送 SUBSCRIBE 失败：{e}"))?;

    let w = Arc::new(Mutex::new(writer));
    let status = json!({
        "ok": true, "type": "mqtt_status", "event": "connected",
        "name": crate::config::PROGRAM_TITLE, "version": crate::config::PROGRAM_VERSION,
    });
    let _ = publish_shared(&w, &o.response_topic, status.to_string().as_bytes());

    *backoff_ms = 1000;
    crate::util::log::info(&format!(
        "API MQTT 已连接：{}:{}（命令主题 {}，响应主题 {}）",
        o.host, o.port, o.command_topic, o.response_topic
    ));

    // ---- 帧推送线程（有变化且距上次 ≥0.5s）----
    let stop_side = Arc::new(AtomicBool::new(true));
    let fw = w.clone();
    let fs = stop_side.clone();
    let frame_topic = o.frame_topic.clone();
    let frame_thread = std::thread::Builder::new()
        .name("msu2-mqtt-frame".to_string())
        .spawn(move || frame_loop(&frame_topic, &fw, &fs))
        .ok();

    // ---- 保活线程（每 15s 发一次 PINGREQ，远小于 30s keepalive）----
    let kw = w.clone();
    let ks = stop_side.clone();
    let keepalive_thread = std::thread::Builder::new()
        .name("msu2-mqtt-ka".to_string())
        .spawn(move || {
            let mut last = Instant::now();
            while ks.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(500));
                if !ks.load(Ordering::SeqCst) {
                    break;
                }
                if last.elapsed() >= Duration::from_secs(15) {
                    let sent = {
                        let mut g = lock(&kw);
                        write_packet(&mut *g, 0xC0, &[]).is_ok()
                    };
                    if !sent {
                        break;
                    }
                    last = Instant::now();
                }
            }
        })
        .ok();

    // ---- 收包主循环 ----
    let result: Result<(), String> = (|| loop {
        if !running.load(Ordering::SeqCst) {
            break Ok(());
        }
        let (h, payload) = read_packet(&mut reader).map_err(|e| format!("读取报文失败：{e}"))?;
        match h & 0xF0 {
            0x90 => {
                // SUBACK：最后一个字节是授予的 QoS，0x80 表示失败
                if let Some(code) = payload.get(2) {
                    if *code == 0x80 {
                        crate::util::log::warn(&format!(
                            "API MQTT 订阅命令主题 {} 被 Broker 拒绝",
                            o.command_topic
                        ));
                    } else {
                        crate::util::log::info(&format!(
                            "API MQTT 已订阅命令主题 {}",
                            o.command_topic
                        ));
                    }
                }
            }
            0x30 => {
                // PUBLISH
                let qos = (h >> 1) & 0x03;
                if payload.len() < 2 {
                    continue;
                }
                let tlen = u16::from_be_bytes([payload[0], payload[1]]) as usize;
                if payload.len() < 2 + tlen {
                    continue;
                }
                let topic = String::from_utf8_lossy(&payload[2..2 + tlen]).to_string();
                let mut rest = &payload[2 + tlen..];
                if qos > 0 {
                    if rest.len() < 2 {
                        continue;
                    }
                    let pid = u16::from_be_bytes([rest[0], rest[1]]);
                    rest = &rest[2..];
                    if qos == 1 {
                        let mut g = lock(&w);
                        let _ = write_packet(&mut *g, 0x40, &pid.to_be_bytes());
                    }
                }
                if topic != o.command_topic {
                    continue;
                }
                let text = String::from_utf8_lossy(rest).trim().to_string();
                if text.is_empty() {
                    continue;
                }
                let data = serde_json::from_str::<serde_json::Value>(&text)
                    .unwrap_or_else(|_| json!({"type": text}));
                let resp = super::cmd::execute(&data);
                if publish_shared(&w, &o.response_topic, resp.to_string().as_bytes()).is_err() {
                    break Err("发送响应失败".to_string());
                }
            }
            0xD0 | 0x40 | 0x20 => {} // PINGRESP / PUBACK / 重复 CONNACK：忽略
            0xE0 => break Err("Broker 发送了 DISCONNECT".to_string()),
            _ => {}
        }
    })();

    stop_side.store(false, Ordering::SeqCst);
    if let Some(h) = frame_thread {
        let _ = h.join();
    }
    if let Some(h) = keepalive_thread {
        let _ = h.join();
    }
    result
}

/// 推送当前活跃屏的外部投屏帧：有变化才发，距上次 ≥0.5s。
fn frame_loop(topic: &str, w: &Arc<Mutex<TcpStream>>, running: &AtomicBool) {
    let mut last: Option<Arc<Vec<u8>>> = None;
    let mut last_ts = Instant::now() - Duration::from_secs(1);
    while running.load(Ordering::SeqCst) {
        let key = match crate::device::runtime::current() {
            Some(d) => super::frames::device_key(Some(&d)),
            None => "屏幕1".to_string(),
        };
        if let Some(raw) = super::frames::get_frame(&key) {
            let changed = match &last {
                Some(prev) => **prev != *raw,
                None => true,
            };
            if changed && last_ts.elapsed() >= Duration::from_millis(500) {
                if write_publish_shared(w, topic, &raw).is_ok() {
                    last = Some(raw);
                    last_ts = Instant::now();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ==================== 报文编解码 ====================

fn push_utf8(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(u16::MAX as usize);
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&b[..n]);
}

/// 写一个 MQTT 控制报文（固定头 + 剩余长度变长编码 + body）。
pub fn write_packet(w: &mut dyn Write, header: u8, body: &[u8]) -> io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = header;
    let mut n = body.len();
    let mut i = 1usize;
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        head[i] = b;
        i += 1;
        if n == 0 || i >= head.len() {
            break;
        }
    }
    w.write_all(&head[..i])?;
    w.write_all(body)?;
    w.flush()
}

/// 读一个 MQTT 控制报文；剩余长度上限 16MB。
pub fn read_packet(r: &mut dyn Read) -> io::Result<(u8, Vec<u8>)> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    let header = b[0];
    let mut len = 0usize;
    let mut mult = 1usize;
    for _ in 0..4 {
        let mut c = [0u8; 1];
        r.read_exact(&mut c)?;
        len += (c[0] & 0x7F) as usize * mult;
        if c[0] & 0x80 == 0 {
            break;
        }
        mult *= 128;
    }
    if len > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "MQTT 报文过大"));
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut body)?;
    }
    Ok((header, body))
}

/// 组一个 QoS0 PUBLISH 并写出。
fn write_publish(w: &mut dyn Write, topic: &str, payload: &[u8]) -> io::Result<()> {
    let mut body = Vec::with_capacity(2 + topic.len() + payload.len());
    push_utf8(&mut body, topic);
    body.extend_from_slice(payload);
    write_packet(w, 0x30, &body)
}

fn publish_shared(w: &Arc<Mutex<TcpStream>>, topic: &str, payload: &[u8]) -> io::Result<()> {
    let mut g = lock(w);
    write_publish(&mut *g, topic, payload)
}

fn write_publish_shared(w: &Arc<Mutex<TcpStream>>, topic: &str, payload: &[u8]) -> io::Result<()> {
    publish_shared(w, topic, payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_roundtrip_small_and_large() {
        for size in [0usize, 1, 127, 128, 16_384, 40_000] {
            let body = vec![0x5Au8; size];
            let mut buf = Vec::new();
            write_packet(&mut buf, 0x30, &body).unwrap();
            let mut cur = std::io::Cursor::new(buf);
            let (h, got) = read_packet(&mut cur).unwrap();
            assert_eq!(h, 0x30);
            assert_eq!(got.len(), size);
        }
    }

    #[test]
    fn publish_packet_has_topic_and_payload() {
        let mut buf = Vec::new();
        write_publish(&mut buf, "msu2/frame", b"abc").unwrap();
        let mut cur = std::io::Cursor::new(buf);
        let (h, body) = read_packet(&mut cur).unwrap();
        assert_eq!(h, 0x30);
        let tlen = u16::from_be_bytes([body[0], body[1]]) as usize;
        assert_eq!(&body[2..2 + tlen], b"msu2/frame");
        assert_eq!(&body[2 + tlen..], b"abc");
    }

    #[test]
    fn mqtt_client_talks_to_mock_broker() {
        use std::io::BufReader;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().unwrap().port();
        let broker = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            // 1. CONNECT → CONNACK
            let (h, _) = read_packet(&mut r).unwrap();
            assert_eq!(h & 0xF0, 0x10);
            write_packet(&mut w, 0x20, &[0, 0]).unwrap();
            // 2. SUBSCRIBE → SUBACK（授予 QoS1）
            let (h, p) = read_packet(&mut r).unwrap();
            assert_eq!(h & 0xF0, 0x80);
            let tlen = u16::from_be_bytes([p[2], p[3]]) as usize;
            let sub_topic = String::from_utf8_lossy(&p[4..4 + tlen]).to_string();
            write_packet(&mut w, 0x90, &[0x00, 0x01, 0x01]).unwrap();
            // 3. connected 状态发布
            let (h, p) = read_packet(&mut r).unwrap();
            assert_eq!(h & 0xF0, 0x30);
            let tlen = u16::from_be_bytes([p[0], p[1]]) as usize;
            let topic = String::from_utf8_lossy(&p[2..2 + tlen]).to_string();
            let payload = String::from_utf8_lossy(&p[2 + tlen..]).to_string();
            assert_eq!(topic, "msu2/response");
            assert!(payload.contains("mqtt_status"), "{payload}");
            // 4. Broker 下发一条 QoS0 命令
            let mut body = Vec::new();
            push_utf8(&mut body, "msu2/command");
            body.extend_from_slice(br#"{"type":"health"}"#);
            write_packet(&mut w, 0x30, &body).unwrap();
            // 5. 读客户端的响应发布（跳过可能出现的帧发布）
            for _ in 0..10 {
                let (h, p) = read_packet(&mut r).unwrap_or((0, Vec::new()));
                if (h & 0xF0) != 0x30 || p.len() < 2 {
                    continue;
                }
                let tlen = u16::from_be_bytes([p[0], p[1]]) as usize;
                if p.len() < 2 + tlen {
                    continue;
                }
                let topic = String::from_utf8_lossy(&p[2..2 + tlen]).to_string();
                let payload = String::from_utf8_lossy(&p[2 + tlen..]).to_string();
                if topic == "msu2/response" && !payload.contains("mqtt_status") {
                    return (sub_topic, payload);
                }
            }
            panic!("mock broker: 未等到命令响应");
        });
        let client = start(Options {
            host: "127.0.0.1".to_string(),
            port,
            username: String::new(),
            password: String::new(),
            command_topic: "msu2/command".to_string(),
            response_topic: "msu2/response".to_string(),
            frame_topic: "msu2/frame".to_string(),
        })
        .expect("client");
        let (sub_topic, resp) = broker.join().expect("broker thread");
        assert_eq!(sub_topic, "msu2/command");
        let v: serde_json::Value = serde_json::from_str(&resp).expect("响应应是 JSON");
        assert_eq!(v["ok"], serde_json::json!(true), "{resp}");
        let mut c = client;
        c.stop();
    }
}

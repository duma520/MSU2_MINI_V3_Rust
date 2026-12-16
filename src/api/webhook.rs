//! Webhook：接收端（HTTP 服务）与发送端（主动推送到别人的 URL）。
//!
//! 对应 Python `webhook_receive()` / `webhook_send()` / `WebhookReceiveHandler`。
//!
//! 语义：
//! - 收到一条消息 → 若 `webhook_auto_display` 开着，投到屏幕 `webhook_display_seconds` 秒，
//!   然后自动回落到原页面；同时推一条界面通知。
//! - 发送 → 把 `{text, source, time}` POST 到 `webhook_urls` 里每个地址。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::config::store;

/// 收到的 webhook 消息（最近一条，供 UI/调试查看）。
#[derive(Clone, Debug)]
pub struct Message {
    pub text: String,
    pub source: String,
    pub time: f64,
}

fn last_message() -> &'static std::sync::Mutex<Option<Message>> {
    static M: std::sync::OnceLock<std::sync::Mutex<Option<Message>>> = std::sync::OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new(None))
}

/// 最近收到的一条消息。
pub fn last() -> Option<Message> {
    match last_message().lock() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    }
}

/// 累计收到/发出的条数（UI 展示用）。
static RECV_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SENT_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn counters() -> (u64, u64) {
    (
        RECV_COUNT.load(Ordering::SeqCst),
        SENT_COUNT.load(Ordering::SeqCst),
    )
}

/// 收到一条消息后的处理：记下来、推通知、必要时投屏。
pub fn on_received(text: &str, source: &str) {
    let decoded = decode_incoming(text);
    let now = crate::util::time_fmt::mono_secs();

    {
        let mut g = match last_message().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *g = Some(Message {
            text: decoded.clone(),
            source: source.to_string(),
            time: now,
        });
    }
    RECV_COUNT.fetch_add(1, Ordering::SeqCst);

    crate::api::notify::push(&format!("[{source}] {decoded}"));

    let cfg = store::snapshot();
    if cfg.webhook_auto_display != 0 {
        let dev = crate::device::runtime::current()
            .or_else(|| crate::device::runtime::table().first_connected());
        if let Some(dev) = dev {
            let seconds = cfg.webhook_display_seconds.max(1) as f64;
            crate::api::display_text(&dev, &decoded, &source, seconds);
        }
    }
}

/// 接收端传来的文本可能带 URL 编码/转义，做一层宽松解码。
///
/// 不追求覆盖全部编码，只处理最常见的 `%XX` 与 `+`，其余原样保留。
fn decode_incoming(s: &str) -> String {
    if !s.contains('%') && !s.contains('+') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push((h * 16 + l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 主动推送一条消息到配置里所有 URL。
///
/// 返回 `{ok, total, sent, failed}`。没有配置 URL 时 `ok=false`。
pub fn send(text: &str, source: &str) -> Value {
    let cfg = store::snapshot();
    let urls: Vec<String> = cfg
        .webhook_urls
        .split(['\n', ',', ';'])
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty() && (u.starts_with("http://") || u.starts_with("https://")))
        .collect();

    if urls.is_empty() {
        return json!({"ok": false, "error": "未配置 webhook 地址", "total": 0, "sent": 0, "failed": 0});
    }

    // `time` 是发给接收方的 Unix 时间戳，单位秒；mono_secs 返回的就是秒，
    // 不能再除 1000（那会把 2026 年算成 1970 年 1 月）。
    let now = crate::util::time_fmt::mono_secs();
    let body = json!({"text": text, "source": source, "time": now}).to_string();

    let mut sent = 0u32;
    let mut failed = 0u32;
    let mut errors: Vec<String> = Vec::new();
    for url in &urls {
        match ureq::post(url)
            .set("Content-Type", "application/json; charset=utf-8")
            .timeout(std::time::Duration::from_secs(5))
            .send_string(&body)
        {
            Ok(resp) => {
                let code = resp.status();
                if (200..300).contains(&code) {
                    sent += 1;
                } else {
                    failed += 1;
                    errors.push(format!("{url} → HTTP {code}"));
                }
            }
            Err(e) => {
                failed += 1;
                errors.push(format!("{url} → {e}"));
            }
        }
    }
    SENT_COUNT.fetch_add(sent as u64, Ordering::SeqCst);

    if failed > 0 {
        crate::util::log::warn(&format!("Webhook 推送 {failed} 个地址失败：{errors:?}"));
    }
    json!({"ok": failed == 0, "total": urls.len(), "sent": sent, "failed": failed, "errors": errors})
}

// ==================== 接收服务 ====================

/// 接收端服务句柄。
pub struct Receiver {
    running: Arc<AtomicBool>,
    port: u16,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Receiver {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// 停止监听并等待线程退出（返回时端口已释放）。
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// 启动接收端（幂等：已在跑就返回 None）。端口占用时返回 None 并记日志。
pub fn start_receiver(port: u16) -> Option<Receiver> {
    static CURRENT: std::sync::OnceLock<std::sync::Mutex<Option<Arc<AtomicBool>>>> =
        std::sync::OnceLock::new();
    let slot = CURRENT.get_or_init(|| std::sync::Mutex::new(None));

    {
        let mut g = match slot.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(flag) = g.as_ref() {
            if flag.load(Ordering::SeqCst) {
                return None;
            }
        }
        let flag = Arc::new(AtomicBool::new(true));
        *g = Some(flag.clone());

        let bind_port = port;
        let running = flag.clone();
        let thread = std::thread::Builder::new()
            .name("msu2-webhook".to_string())
            .spawn(move || serve(bind_port, running))
            .ok()?;
        return Some(Receiver {
            running: flag,
            port,
            thread: Some(thread),
        });
    }
}

fn serve(port: u16, running: Arc<AtomicBool>) {
    // 只监听回环：Python `start_webhook_server()` 的注释明确写了「仅监听 127.0.0.1」。
    let listener = match super::bind_loopback(port) {
        Ok(l) => l,
        Err(e) => {
            crate::util::log::warn(&format!("Webhook 接收端 {port} 端口无法监听：{e}"));
            running.store(false, Ordering::SeqCst);
            return;
        }
    };
    if let Err(e) = listener.set_nonblocking(true) {
        crate::util::log::warn(&format!("Webhook 接收端 {port} 无法设为非阻塞：{e}"));
        running.store(false, Ordering::SeqCst);
        return;
    }
    crate::util::log::info(&format!("Webhook 接收端已监听 127.0.0.1:{port}"));

    loop {
        if !running.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((s, _addr)) => {
                let Some(_permit) = super::util::webhook_slots()
                    .acquire_timeout(std::time::Duration::from_millis(200))
                else {
                    continue;
                };
                let _ = std::thread::Builder::new()
                    .name("msu2-webhook-req".to_string())
                    .spawn(move || {
                        let _permit = _permit;
                        handle(s);
                    });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    crate::util::log::info("Webhook 接收端已停止");
}

fn handle(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut buf = [0u8; 8192];
    let n = match stream.read(&mut buf) {
        Ok(n) => n,
        Err(_) => return,
    };
    let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
    let (head, body) = match raw.split_once("\r\n\r\n") {
        Some((h, b)) => (h.to_string(), b.to_string()),
        None => (raw.clone(), String::new()),
    };
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");
    let path_only = path.split('?').next().unwrap_or("/");
    let query = path.split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();

    // content-length 决定的正文可能还没读全，按需继续读。
    let body = read_body(&mut stream, &head, body);

    let cfg = store::snapshot();

    let reply = |stream: &mut TcpStream, code: &str, ctype: &str, payload: &str| {
        let head = format!(
            "HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
             Access-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
            payload.as_bytes().len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(payload.as_bytes());
        let _ = stream.flush();
    };

    if path_only == "/" || path_only == "/webhook" || path_only == "/hook" {
        if method == "POST" {
            // 令牌校验（配置为空则不校验）。
            let token = cfg.webhook_receive_token.trim();
            if !token.is_empty() {
                let got = header_value(&head, "x-webhook-token")
                    .or_else(|| header_value(&head, "x-token"))
                    .unwrap_or_default();
                if got.trim() != token {
                    reply(&mut stream, "401 Unauthorized", "application/json", &json!({"ok": false, "error": "令牌不匹配"}).to_string());
                    return;
                }
            }

            let (text, source) = extract_message(&body, &query);
            if text.trim().is_empty() {
                reply(&mut stream, "400 Bad Request", "application/json", &json!({"ok": false, "error": "消息为空"}).to_string());
                return;
            }
            on_received(&text, &source);
            let (rc, _) = counters();
            reply(&mut stream, "200 OK", "application/json", &json!({"ok": true, "count": rc}).to_string());
            return;
        }
        // GET 用来探活
        let (rc, sc) = counters();
        let last_one = last();
        reply(
            &mut stream,
            "200 OK",
            "application/json",
            &json!({
                "ok": true,
                "received": rc,
                "sent": sc,
                "last": last_one.map(|m| json!({"text": m.text, "source": m.source, "time": m.time})),
            })
            .to_string(),
        );
        return;
    }

    reply(&mut stream, "404 Not Found", "application/json", &json!({"ok": false, "error": "未知路径"}).to_string());
}

/// 按 `Content-Length` 把正文补全。
fn read_body(stream: &mut TcpStream, head: &str, got: String) -> String {
    let want = header_value(head, "content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    // 超出上限的正文直接截到上限内，避免按 Content-Length 无限读内存。
    let want = want.min(super::util::MAX_BODY);
    if got.len() >= want || want == 0 {
        return got;
    }
    let mut body = got.into_bytes();
    let mut buf = [0u8; 4096];
    while body.len() < want {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&body).into_owned()
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

/// 从 body / query 里抠出 `text` 与 `source`。
///
/// 支持三种投递方式：JSON body、表单 body、query string。
fn extract_message(body: &str, query: &str) -> (String, String) {
    let body_trim = body.trim();
    if body_trim.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(body_trim) {
            let text = v
                .get("text")
                .or_else(|| v.get("message"))
                .or_else(|| v.get("content"))
                .or_else(|| v.get("msg"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let source = v
                .get("source")
                .and_then(|x| x.as_str())
                .unwrap_or("Webhook")
                .to_string();
            return (decode_incoming(&text), decode_incoming(&source));
        }
    }

    // 表单 / query：key=value&key=value
    let mut text = String::new();
    let mut source = String::new();
    for chunk in [query, body_trim].iter() {
        if chunk.is_empty() {
            continue;
        }
        for pair in chunk.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            match k {
                "text" | "message" | "content" | "msg" => {
                    if text.is_empty() {
                        text = decode_incoming(v.replace('+', " ").as_str());
                    }
                }
                "source" => {
                    if source.is_empty() {
                        source = decode_incoming(v.replace('+', " ").as_str());
                    }
                }
                _ => {}
            }
        }
    }
    if source.is_empty() {
        // 没给 source 时，用裸文本（整段 body 当消息）兜底。
        if text.is_empty() && !body_trim.is_empty() {
            text = decode_incoming(body_trim);
        }
        source = "Webhook".to_string();
    }
    (text, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_percent_and_plus() {
        assert_eq!(decode_incoming("a%20b+c"), "a b c");
        assert_eq!(decode_incoming("100%"), "100%");
        assert_eq!(decode_incoming("纯文本"), "纯文本");
    }

    #[test]
    fn extract_from_json_body() {
        let (t, s) = extract_message(r#"{"text":"你好","source":"脚本"}"#, "");
        assert_eq!(t, "你好");
        assert_eq!(s, "脚本");
    }

    #[test]
    fn extract_from_form_body() {
        let (t, s) = extract_message("text=hello+world&source=cron", "");
        assert_eq!(t, "hello world");
        assert_eq!(s, "cron");
    }

    #[test]
    fn extract_from_query_when_body_empty() {
        let (t, s) = extract_message("", "text=ping&source=q");
        assert_eq!(t, "ping");
        assert_eq!(s, "q");
    }

    #[test]
    fn extract_bare_body_becomes_text() {
        let (t, s) = extract_message("裸消息", "");
        assert_eq!(t, "裸消息");
        assert_eq!(s, "Webhook");
    }

    #[test]
    fn header_value_is_case_insensitive() {
        let head = "POST / HTTP/1.1\r\nContent-Length: 5\r\nX-Webhook-Token: abc";
        assert_eq!(header_value(head, "content-length").as_deref(), Some("5"));
        assert_eq!(header_value(head, "x-webhook-token").as_deref(), Some("abc"));
        assert_eq!(header_value(head, "missing"), None);
    }

    #[test]
    fn send_without_urls_reports_error() {
        // 未配置 URL 时不应 panic，只返回 ok=false。
        let r = send("hello", "测试");
        assert_eq!(r["ok"], false);
    }
}

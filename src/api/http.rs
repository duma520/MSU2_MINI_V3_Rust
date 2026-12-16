//! HTTP 服务端：请求解析、路由、SSE、OpenAPI。
//!
//! 对应 Python `ApiHandler`（`http.server.ThreadingHTTPServer`）。
//! 这里手写最小实现，不引 HTTP 框架——协议需求只有 GET/POST + JSON + SSE。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use super::{cmd, frames, ws};

/// 一个已解析的请求。
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// 取某个请求头（大小写无关）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// 取 query 里的一个参数（`?a=1&b=2`）。
    pub fn query_param(&self, name: &str) -> Option<String> {
        self.query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            if k == name {
                Some(percent_decode(v))
            } else {
                None
            }
        })
    }

    /// body 当作 JSON 解析；失败返回 None。
    pub fn json(&self) -> Option<Value> {
        if self.body.is_empty() {
            return None;
        }
        serde_json::from_slice::<Value>(&self.body).ok()
    }

    /// body 当作字符串（UTF-8 容错）。
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        if b[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 解析一个连接上的请求。
pub fn parse_request(stream: &mut TcpStream) -> Option<Request> {
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    // 先读到 `\r\n\r\n` 为止，头部分通常小于 4KB。
    loop {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        head.extend_from_slice(&buf[..n]);
        if head.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if head.len() > 64 * 1024 {
            return None;
        }
        // 头部过大（含超长单行）直接拒绝，防止慢速灌包把内存占满
        if head.len() > super::util::MAX_HEAD {
            return None;
        }
    }
    let split = head.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head_text = String::from_utf8_lossy(&head[..split]).into_owned();
    let mut body = head[split + 4..].to_vec();

    let mut lines = head_text.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };

    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let want = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    if want > super::util::MAX_BODY {
        return None;
    }
    // 客户端（.NET / PowerShell 的 HttpWebRequest 等）带 `Expect: 100-continue` 请求体时，
    // 先回一条 100 Continue 再读正文；否则客户端会干等约 1 秒才发正文，
    // 首包还可能出现读到的正文为空（实测 PowerShell Invoke-WebRequest 首包偶发丢 body）。
    let expects_continue = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("expect") && v.to_ascii_lowercase().contains("100-continue")
    });
    if expects_continue {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }
    while body.len() < want {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    body.truncate(want);

    Some(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

/// 一个响应。
pub struct Response {
    pub code: u16,
    pub ctype: String,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(v: &Value) -> Self {
        Self {
            code: 200,
            ctype: "application/json; charset=utf-8".to_string(),
            body: serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    pub fn json_code(code: u16, v: &Value) -> Self {
        Self {
            code,
            ctype: "application/json; charset=utf-8".to_string(),
            body: serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    pub fn text(code: u16, ctype: &str, s: &str) -> Self {
        Self {
            code,
            ctype: ctype.to_string(),
            body: s.as_bytes().to_vec(),
        }
    }

    pub fn not_found(what: &str) -> Self {
        Self::json_code(404, &json!({"ok": false, "error": what}))
    }
}

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "200 OK",
        400 => "400 Bad Request",
        401 => "401 Unauthorized",
        403 => "403 Forbidden",
        404 => "404 Not Found",
        405 => "405 Method Not Allowed",
        500 => "500 Internal Server Error",
        _ => "200 OK",
    }
}

/// 把响应写回连接。
pub fn write_response(stream: &mut TcpStream, resp: &Response) {
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Headers: *\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Connection: close\r\n\r\n",
        status_text(resp.code),
        resp.ctype,
        resp.body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

/// 令牌校验：配置里 `api_token` 非空时要求匹配。
fn check_token(req: &Request) -> bool {
    let token = crate::config::store::snapshot().api_token;
    let token = token.trim();
    if token.is_empty() {
        return true;
    }
    let got = req
        .header("authorization")
        .map(|v| v.trim_start_matches("Bearer ").trim().to_string())
        .or_else(|| req.header("x-api-token").map(|v| v.trim().to_string()))
        .or_else(|| req.query_param("token"));
    matches!(got, Some(g) if g == token)
}

/// 路由分派。返回 None 表示这个请求由 WebSocket 接管（已在内部处理）。
pub fn route(req: &Request, stream: &mut TcpStream) -> Option<Response> {
    // WebSocket 升级：交给 ws 模块，之后不再写普通响应。
    if req.path == "/ws" && req.header("upgrade").is_some() {
        if ws::handshake(stream, &req.headers) {
            ws_loop(stream);
        }
        return None;
    }

    if req.method == "OPTIONS" {
        return Some(Response::text(200, "text/plain", ""));
    }

    if req.path == "/api/events" {
        return Some(sse_loop(stream));
    }

    if !check_token(req) {
        return Some(Response::json_code(
            401,
            &json!({"ok": false, "error": "令牌不匹配"}),
        ));
    }

    Some(match (req.method.as_str(), req.path.as_str()) {
        // ==================== 静态/文档 ====================
        ("GET", "/") | ("GET", "/api") | ("GET", "/docs") => Response::text(
            200,
            "text/html; charset=utf-8",
            &index_html(),
        ),
        ("GET", "/api/openapi.json") | ("GET", "/api.json") | ("GET", "/api/openapi") => {
            Response::json(&openapi())
        }

        // ==================== GET 查询 ====================
        ("GET", "/api/info") => Response::json(&json!({
            "ok": true,
            "name": crate::config::PROGRAM_TITLE,
            "version": crate::config::PROGRAM_VERSION,
            "port": crate::config::store::snapshot().api_port,
            "routes": route_list(),
        })),
        ("GET", "/api/pages") => Response::json(&cmd::get_pages()),
        ("GET", "/api/windows") => Response::json(&windows_json()),
        ("GET", "/api/devices") => Response::json(&cmd::get_devices()),
        ("GET", "/api/health") => Response::json(&cmd::get_health()),
        ("GET", "/api/version") => Response::json(&cmd::get_version()),
        ("GET", "/api/protocols") => Response::json(&cmd::get_protocols()),
        ("GET", "/api/status") => Response::json(&cmd::get_status()),
        ("GET", "/api/webhook/status") => Response::json(&cmd::get_webhook_status()),
        ("GET", "/api/config") => Response::json(&cmd::get_config(None)),
        ("GET", "/api/screenshot") => Response::json(&cmd::get_screenshot(None)),

        // ==================== POST 写操作 ====================
        ("POST", "/api/screen/raw") => {
            // 裸 RGB888 字节直接投屏（Octet-Stream），比 base64 省一半带宽。
            let rgb = req.body.clone();
            let need = (crate::config::SHOW_WIDTH * crate::config::SHOW_HEIGHT * 3) as usize;
            if rgb.len() < need {
                return Some(Response::json_code(
                    400,
                    &json!({"ok": false, "error": format!("需要 {need} 字节 RGB888，收到 {}", rgb.len())}),
                ));
            }
            let key = frames::device_key(None);
            frames::set_frame(&key, Some(rgb));
            Response::json(&json!({"ok": true, "device": key}))
        }
        ("POST", "/api/screen") => {
            let m = body_map(req);
            let ok = cmd::apply_screen(&m, None);
            post_bool(ok, "需要 image / rgb888 / pixels 之一")
        }
        ("POST", "/api/text") => {
            let m = body_map(req);
            cmd::apply_text(&m, None);
            Response::json(&json!({"ok": true}))
        }
        ("POST", "/api/clear") => Response::json(&cmd::apply_stop(None)),
        ("POST", "/api/slideshow") => Response::json(&cmd::apply_slideshow(&body_map(req), None)),
        ("POST", "/api/slideshow/stop") => Response::json(&cmd::apply_stop(None)),
        ("POST", "/api/stop") => Response::json(&cmd::apply_stop(None)),
        ("POST", "/api/page") => Response::json(&cmd::apply_page(&body_map(req), None)),
        ("POST", "/api/mirror") => Response::json(&cmd::apply_mirror(&body_map(req), None)),
        ("POST", "/api/orientation") => Response::json(&cmd::apply_orientation(&body_map(req), None)),
        ("POST", "/api/key") => Response::json(&cmd::apply_key(&body_map(req))),
        ("POST", "/api/page/next") => Response::json(&cmd::page_next(None)),
        ("POST", "/api/page/prev") => Response::json(&cmd::page_prev(None)),
        ("POST", "/api/config/set") => Response::json(&cmd::apply_config_set(&body_map(req), None)),
        ("POST", "/api/device/select") => Response::json(&cmd::apply_device_select(&body_map(req))),
        ("POST", "/api/device/refresh") => Response::json(&cmd::apply_device_refresh()),
        ("POST", "/api/marquee") => Response::json(&cmd::apply_marquee(&body_map(req), None)),
        ("POST", "/api/notify") => Response::json(&cmd::apply_notify(&body_map(req))),
        ("POST", "/api/webhook/send") => Response::json(&cmd::apply_webhook_send(&body_map(req))),
        ("POST", "/api/screen/id") => Response::json(&cmd::trigger_screen_id(&body_map(req))),
        ("POST", "/api/quit") => Response::json(&cmd::apply_quit(&body_map(req))),
        // 万能入口：body 里带 type 就按 api_execute_command 走。
        ("POST", "/api/exec") => {
            let v = req.json().unwrap_or(Value::Null);
            Response::json(&cmd::execute(&v))
        }

        (m, p) if m == "GET" || m == "POST" => Response::not_found(&format!("未知路径 {m} {p}")),
        _ => Response::json_code(405, &json!({"ok": false, "error": "方法不支持"})),
    })
}

fn body_map(req: &Request) -> serde_json::Map<String, Value> {
    match req.json() {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

/// POST /api/screen 的便捷包装（cmd 里的是同名不同参版本）。
fn post_bool(v: bool, hint: &str) -> Response {
    if v {
        Response::json(&json!({"ok": true, "size": [crate::config::SHOW_WIDTH, crate::config::SHOW_HEIGHT]}))
    } else {
        Response::json_code(400, &json!({"ok": false, "error": hint}))
    }
}

/// 可镜像的窗口列表（`/api/windows`）。
fn windows_json() -> Value {
    let wins = crate::device::screenshot::list_windows();
    let list: Vec<Value> = wins
        .iter()
        .map(|(hwnd, title)| json!({"hwnd": hwnd, "title": title}))
        .collect();
    json!({"ok": true, "count": list.len(), "windows": list})
}

fn route_list() -> Value {
    json!({
        "get": [
            "/api", "/api/info", "/api/pages", "/api/windows", "/api/devices",
            "/api/health", "/api/version", "/api/protocols", "/api/status",
            "/api/webhook/status", "/api/config", "/api/screenshot",
            "/api/events", "/api/openapi.json"
        ],
        "post": [
            "/api/screen", "/api/screen/raw", "/api/text", "/api/clear",
            "/api/slideshow", "/api/slideshow/stop", "/api/stop", "/api/page",
            "/api/mirror", "/api/orientation", "/api/key", "/api/page/next",
            "/api/page/prev", "/api/config/set", "/api/device/select",
            "/api/device/refresh", "/api/marquee", "/api/notify",
            "/api/webhook/send", "/api/screen/id", "/api/quit", "/api/exec"
        ],
        "ws": ["/ws"],
    })
}

// ==================== SSE ====================

/// SSE：帧序号变化时推一条事件（`event: frame`）。
fn sse_loop(stream: &mut TcpStream) -> Response {
    // SSE 不能返回 Response（要持续写），这里返回一个 200 空响应占位，
    // 真正的推送在下面直接写 socket。
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n\
                Cache-Control: no-cache\r\nConnection: keep-alive\r\n\
                Access-Control-Allow-Origin: *\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return Response::text(200, "text/event-stream", "");
    }
    let _ = stream.flush();

    let started = std::time::Instant::now();
    let mut last_version = u64::MAX;
    while started.elapsed() < std::time::Duration::from_secs(300) {
        let v = frames::version();
        if v != last_version {
            last_version = v;
            let payload = json!({
                "version": v,
                "casting": frames::casting_keys(),
                "slideshows": frames::slideshow_keys(),
            });
            if stream
                .write_all(format!("event: frame\ndata: {payload}\n\n").as_bytes())
                .is_err()
            {
                break;
            }
            let _ = stream.flush();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Response::text(200, "text/event-stream", "")
}

// ==================== WebSocket ====================

static WS_CLIENTS: AtomicU64 = AtomicU64::new(0);

pub fn ws_client_count() -> u64 {
    WS_CLIENTS.load(Ordering::SeqCst)
}

/// WS 会话循环：收文本帧 → 当命令执行 → 回 JSON 文本帧。
fn ws_loop(stream: &mut TcpStream) {
    WS_CLIENTS.fetch_add(1, Ordering::SeqCst);
    let _ = stream.set_read_timeout(None);
    loop {
        match ws::read_frame(stream) {
            Some(ws::Frame::Text(txt)) => {
                let v = serde_json::from_str::<Value>(&txt).unwrap_or(Value::Null);
                let resp = cmd::execute(&v);
                if ws::send_text(stream, &resp.to_string()).is_err() {
                    break;
                }
            }
            Some(ws::Frame::Binary(data)) => {
                // 二进制帧 = 直接投屏 RGB888
                let need = (crate::config::SHOW_WIDTH * crate::config::SHOW_HEIGHT * 3) as usize;
                if data.len() >= need {
                    let key = frames::device_key(None);
                    frames::set_frame(&key, Some(data));
                    let _ = ws::send_text(stream, &json!({"ok": true, "device": key}).to_string());
                } else {
                    let _ = ws::send_text(
                        stream,
                        &json!({"ok": false, "error": "帧长度不足"}).to_string(),
                    );
                }
            }
            Some(ws::Frame::Ping(p)) => {
                let _ = ws::write_frame(stream, 0xA, &p);
            }
            Some(ws::Frame::Pong(_)) => {}
            Some(ws::Frame::Close) | None => break,
            Some(ws::Frame::Incomplete) => break,
        }
    }
    WS_CLIENTS.fetch_sub(1, Ordering::SeqCst);
}

// ==================== 服务生命周期 ====================

/// HTTP 服务句柄。
pub struct Server {
    running: Arc<AtomicBool>,
    port: u16,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// 停止并**等待监听线程退出**：返回时监听套接字已关闭、端口已释放。
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// 启动 HTTP 服务。端口被占用时返回 None。
pub fn start(port: u16) -> Option<Server> {
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();

    // 先同步 bind 一次，把「端口占用」在返回前就暴露出来，而不是在后台线程里静默失败。
    // 只监听回环：Python 版 `ThreadingHTTPServer(("127.0.0.1", port), ApiHandler)`。
    // 这个接口能改配置、能投屏、能 /api/exec，绑 0.0.0.0 等于把控制权交出去。
    let listener = match super::bind_loopback(port) {
        Ok(l) => l,
        Err(e) => {
            crate::util::log::warn(&format!("API 端口 {port} 无法监听：{e}"));
            return None;
        }
    };
    // 非阻塞 accept + 短睡眠轮询：这样 stop() 置标志后线程能立刻醒来退出并关闭监听套接字，
    // 不会卡在阻塞的 accept 上把端口一直占着（曾导致配置热切换重启后 8632/8633 全失效）。
    if let Err(e) = listener.set_nonblocking(true) {
        crate::util::log::warn(&format!("API 端口 {port} 无法设为非阻塞：{e}"));
        return None;
    }

    let thread = std::thread::Builder::new()
        .name("msu2-api".to_string())
        .spawn(move || {
            crate::util::log::info(&format!("API 服务已启动 http://127.0.0.1:{port}"));
            loop {
                if !flag.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((s, _addr)) => {
                        // 先拿连接名额；满则直接关掉，避免连接风暴拖垮进程。
                        let Some(_permit) = super::util::http_slots().acquire_timeout(std::time::Duration::from_millis(500)) else {
                            continue;
                        };
                        let _ = std::thread::Builder::new()
                            .name("msu2-api-req".to_string())
                            .spawn(move || {
                                let _permit = _permit;
                                handle_conn(s);
                            });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
            crate::util::log::info("API 服务已停止");
        })
        .ok()?;

    Some(Server {
        running,
        port,
        thread: Some(thread),
    })
}

fn handle_conn(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    let Some(req) = parse_request(&mut stream) else {
        return;
    };
    if let Some(resp) = route(&req, &mut stream) {
        // SSE 已经自己写过头了，这里只写普通响应。
        if req.path != "/api/events" {
            write_response(&mut stream, &resp);
        }
    }
}

// ==================== 文档 ====================

fn index_html() -> String {
    let cfg = crate::config::store::snapshot();
    format!(
        r#"<!DOCTYPE html><html lang="zh-CN"><head><meta charset="utf-8">
<title>{title} API</title>
<style>body{{font-family:system-ui,sans-serif;max-width:860px;margin:40px auto;padding:0 16px;line-height:1.6;color:#222}}
h1{{font-size:22px}}code{{background:#f3f3f3;padding:2px 6px;border-radius:3px}}
pre{{background:#f7f7f7;padding:12px;border-radius:6px;overflow:auto;font-size:13px}}
table{{border-collapse:collapse;width:100%;font-size:14px}}td,th{{border:1px solid #ddd;padding:6px 8px;text-align:left}}</style>
</head><body>
<h1>{title} v{version} — HTTP API</h1>
<p>本机接口地址：<code>http://127.0.0.1:{port}</code>　WebSocket：<code>ws://127.0.0.1:{port}/ws</code></p>
<p>投屏示例：</p>
<pre>curl -X POST http://127.0.0.1:{port}/api/text -H "Content-Type: application/json" -d '{{"text":"你好","font_size":24}}'</pre>
<p>或把整帧 RGB888 原始字节直接 POST 到 <code>/api/screen/raw</code>（160*80*3 = 38400 字节）。</p>
<p>完整清单见 <a href="/api/openapi.json">/api/openapi.json</a>，机器可读状态见 <a href="/api/status">/api/status</a>。</p>
</body></html>"#,
        title = crate::config::PROGRAM_TITLE,
        version = crate::config::PROGRAM_VERSION,
        port = cfg.api_port,
    )
}

fn openapi() -> Value {
    let schemas = json!({
        "type": "object",
        "properties": {
            "type": {"type": "string", "description": "命令类型，如 screen / text / clear / page"},
            "device": {"description": "目标屏幕（名称或序号），省略则用当前活跃屏"},
            "text": {"type": "string"},
            "font_size": {"type": "integer"},
            "color": {"type": "string"},
            "page": {"description": "页号或页面名"},
            "image": {"type": "string", "description": "base64 编码的图片"},
            "rgb888": {"type": "string", "description": "base64 编码的 160*80*3 原始字节"},
            "pixels": {"type": "array"}
        }
    });

    let mut paths = serde_json::Map::new();
    let gets = [
        ("/api/info", "接口清单"),
        ("/api/pages", "全部页面"),
        ("/api/windows", "可镜像窗口"),
        ("/api/devices", "设备列表"),
        ("/api/health", "健康检查"),
        ("/api/version", "版本信息"),
        ("/api/protocols", "协议清单"),
        ("/api/status", "运行状态"),
        ("/api/config", "当前配置"),
        ("/api/screenshot", "当前画面（PNG）"),
        ("/api/webhook/status", "Webhook 状态"),
    ];
    for (p, d) in gets {
        paths.insert(
            p.to_string(),
            json!({"get": {"summary": d, "responses": {"200": {"description": "ok"}}}}),
        );
    }
    let posts = [
        ("/api/screen", "投屏整帧"),
        ("/api/text", "显示文字"),
        ("/api/clear", "清屏"),
        ("/api/page", "切页"),
        ("/api/config/set", "改配置"),
        ("/api/notify", "弹出通知"),
        ("/api/webhook/send", "推 Webhook"),
        ("/api/exec", "万能入口（body.type）"),
    ];
    for (p, d) in posts {
        paths.insert(
            p.to_string(),
            json!({"post": {
                "summary": d,
                "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Command"}}}},
                "responses": {"200": {"description": "ok"}}
            }}),
        );
    }

    json!({
        "openapi": "3.0.3",
        "info": {
            "title": format!("{} API", crate::config::PROGRAM_TITLE),
            "version": crate::config::PROGRAM_VERSION,
            "description": "USB 副屏投屏接口"
        },
        "servers": [{"url": format!("http://127.0.0.1:{}", crate::config::store::snapshot().api_port)}],
        "paths": paths,
        "components": {"schemas": {"Command": schemas}}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decode_works() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("a+b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%E4%BD%A0"), "你");
    }

    #[test]
    fn status_text_covers_common_codes() {
        assert_eq!(status_text(200), "200 OK");
        assert_eq!(status_text(404), "404 Not Found");
        assert_eq!(status_text(999), "200 OK");
    }

    #[test]
    fn openapi_has_required_keys() {
        let v = openapi();
        assert_eq!(v["openapi"], "3.0.3");
        assert!(v["paths"].as_object().unwrap().len() >= 18);
    }

    #[test]
    fn route_list_has_three_groups() {
        let v = route_list();
        assert!(v["get"].as_array().unwrap().len() >= 10);
        assert!(v["post"].as_array().unwrap().len() >= 15);
        assert_eq!(v["ws"][0], "/ws");
    }

    #[test]
    fn index_html_mentions_port() {
        let h = index_html();
        assert!(h.contains("http://127.0.0.1:"));
        assert!(h.contains("openapi.json"));
    }
}

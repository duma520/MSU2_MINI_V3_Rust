//! 常驻 stdin 管道：按行读 JSON 命令并回一行 JSON（对应 Python `_api_stdin_loop`）。
//!
//! 只有协议名单里包含 `stdin`、且进程确实继承了标准输入（例如
//! `type cmd.txt | MSU2_MINI_V3_Rust.exe`）时才有意义；GUI 双击启动时
//! 读标准输入立刻 EOF，线程自然退出，不影响程序。

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static STARTED: OnceLock<()> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// 启动 stdin 命令循环（幂等：只会起一个线程）。
pub fn start() {
    STARTED.get_or_init(|| {
        RUNNING.store(true, Ordering::SeqCst);
        let spawned = std::thread::Builder::new()
            .name("msu2-api-stdin".to_string())
            .spawn(|| {
                let stdin = std::io::stdin();
                let mut line = String::new();
                loop {
                    line.clear();
                    match stdin.lock().read_line(&mut line) {
                        Ok(0) => break, // EOF
                        Ok(_) => {}
                        Err(_) => break,
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let resp = match serde_json::from_str::<serde_json::Value>(trimmed) {
                        Ok(v) => super::cmd::execute(&v),
                        Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
                    };
                    if writeln!(std::io::stdout(), "{resp}").is_err() {
                        break;
                    }
                    let _ = std::io::stdout().flush();
                }
                RUNNING.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            RUNNING.store(false, Ordering::SeqCst);
        }
    });
}

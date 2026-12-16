//! 运行日志：对齐 Python `_setup_log_file()` / `_TeeWriter`。
//!
//! 为什么必须有：release 版是 `windows_subsystem="windows"` 的无控制台程序，
//! 所有 `println!` 直接进 NUL，屏幕上什么都看不到。出问题时（「一块屏连不上」）
//! 只能靠 `<程序目录>/MSU2_MINI_log.txt` 事后排查。
//!
//! 规则与 Python 版一致：
//! - 单文件上限 2MB，超出把旧文件滚动为 `MSU2_MINI_log.txt.1`
//! - `MSU2_MINI_NO_LOG=1` 可完全关闭
//! - debug 构建且存在控制台时同时打到 stderr

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

struct Logger {
    file: Option<File>,
    path: Option<PathBuf>,
    /// 是否同时输出到控制台（debug 构建 + 有控制台时）。
    echo_console: bool,
}

static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();
static INIT_ONCE: OnceLock<()> = OnceLock::new();

fn logger() -> &'static Mutex<Logger> {
    LOGGER.get_or_init(|| {
        Mutex::new(Logger {
            file: None,
            path: None,
            echo_console: cfg!(debug_assertions),
        })
    })
}

/// 初始化：写启动横幅、注册 panic 钩子。多次调用只生效一次。
pub fn init() {
    INIT_ONCE.get_or_init(|| {
        if std::env::var("MSU2_MINI_NO_LOG").is_ok() {
            return;
        }
        let path = crate::util::paths::log_path();
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                let _ = writeln!(
                    f,
                    "\n===== {} 启动 v{}（PID {}，程序目录 {}）=====",
                    crate::util::time_fmt::now_datetime_string(),
                    crate::config::PROGRAM_VERSION,
                    std::process::id(),
                    crate::util::paths::base_dir().display()
                );
                let _ = f.flush();
                let mut g = match logger().lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                g.file = Some(f);
                g.path = Some(path);
            }
            Err(_) => {
                // 日志文件打不开（目录只读等）时静默降级，不影响主功能。
            }
        }

        // panic 也要落盘：无控制台时这是唯一能看到崩溃原因的地方。
        // panic="abort" 下钩子仍会在 abort 之前执行。
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            write_raw(&format!(
                "[PANIC] {} {}",
                crate::util::time_fmt::now_datetime_string(),
                info
            ));
            default_hook(info);
        }));
    });
}

/// 日志文件路径（未启用时为 None）。
pub fn path() -> Option<PathBuf> {
    logger().lock().ok().and_then(|g| g.path.clone())
}

fn write_raw(text: &str) {
    let mut g = match logger().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let line = if text.ends_with('\n') {
        text.to_string()
    } else {
        format!("{}\n", text)
    };
    if g.echo_console {
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
    let need_rotate = match (&g.path, &g.file) {
        (Some(p), Some(_)) => std::fs::metadata(p).map(|m| m.len() > LOG_MAX_BYTES).unwrap_or(false),
        _ => false,
    };
    if need_rotate {
        g.file = None;
        if let Some(p) = g.path.clone() {
            let mut bak = p.clone().into_os_string();
            bak.push(".1");
            let _ = std::fs::rename(&p, PathBuf::from(bak));
            g.file = OpenOptions::new().create(true).append(true).open(&p).ok();
        }
    }
    if let Some(f) = g.file.as_mut() {
        let _ = f.write_all(line.as_bytes());
        let _ = f.flush();
    }
}

/// 普通信息。自动加时间戳前缀。
pub fn info(msg: &str) {
    write_raw(&format!(
        "[{}] {}",
        crate::util::time_fmt::now_datetime_string(),
        msg
    ));
}

/// 警告/错误。与 info 同样落盘，带 WARN 标记便于 grep。
pub fn warn(msg: &str) {
    write_raw(&format!(
        "[{}] [WARN] {}",
        crate::util::time_fmt::now_datetime_string(),
        msg
    ));
}

/// 限流打印：同一 key 在 interval_secs 内只打一次。
///
/// 对齐 Python `_throttled_print(key, msg, interval_secs)`。串口读超时这类事件
/// 每秒可能发生多次，必须限流，否则日志几秒钟就滚爆。
pub fn throttled(key: &str, msg: &str, interval_secs: f64) {
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;
    use std::time::Instant;

    static LAST: OnceLock<StdMutex<HashMap<String, Instant>>> = OnceLock::new();
    let map = LAST.get_or_init(|| StdMutex::new(HashMap::new()));
    let now = Instant::now();
    let should = {
        let mut g = match map.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        match g.get(key) {
            Some(last) if now.duration_since(*last).as_secs_f64() < interval_secs => false,
            _ => {
                g.insert(key.to_string(), now);
                true
            }
        }
    };
    if should {
        info(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_writes_and_rotates_path_configured() {
        // 只验证走到写盘路径不 panic；实际文件位置随 exe 目录，测试环境不校验内容。
        init();
        info("单元测试：日志可用");
        warn("单元测试：警告通道可用");
        throttled("unit_test_key", "限流日志第一次", 60.0);
        throttled("unit_test_key", "限流日志第二次（应被吞掉）", 60.0);
    }
}

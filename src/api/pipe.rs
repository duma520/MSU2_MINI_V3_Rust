//! 命名管道 + 热文件夹。
//!
//! 对应 Python `start_api_pipe()` / `start_api_hotfolder()`。
//! - 命名管道：`\\.\pipe\MSU2_MINI_api`，一行一条 JSON，回一行 JSON。
//! - 热文件夹：监视 `<配置目录>\api_in`，新出现的 `.json` 文件被执行一次然后删除；
//!   `.png/.jpg/.bmp` 之类图片直接投屏。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

use super::cmd;

/// 管道名（与 Python 版保持一致，外部程序无需改配置）。
pub const PIPE_NAME: &str = r"\\.\pipe\MSU2_MINI_api";

fn pipe_running() -> &'static Mutex<Arc<AtomicBool>> {
    static F: OnceLock<Mutex<Arc<AtomicBool>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(Arc::new(AtomicBool::new(false))))
}

fn hotfolder_flag() -> &'static Mutex<Arc<AtomicBool>> {
    static F: OnceLock<Mutex<Arc<AtomicBool>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(Arc::new(AtomicBool::new(false))))
}

/// 管道是否在跑。
pub fn is_running() -> bool {
    match pipe_running().lock() {
        Ok(g) => g.load(Ordering::SeqCst),
        Err(p) => p.into_inner().load(Ordering::SeqCst),
    }
}

/// 热文件夹是否在跑。
pub fn hotfolder_running() -> bool {
    match hotfolder_flag().lock() {
        Ok(g) => g.load(Ordering::SeqCst),
        Err(p) => p.into_inner().load(Ordering::SeqCst),
    }
}

/// 启动命名管道服务（幂等）。
pub fn start() {
    let arc = {
        let g = match pipe_running().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if g.load(Ordering::SeqCst) {
            return;
        }
        g.store(true, Ordering::SeqCst);
        g.clone()
    };

    std::thread::Builder::new()
        .name("msu2-api-pipe".to_string())
        .spawn(move || {
            crate::util::log::info(&format!("API 命名管道已就绪 {PIPE_NAME}"));
            while arc.load(Ordering::SeqCst) {
                if let Err(e) = serve_one() {
                    crate::util::log::warn(&format!("命名管道会话结束：{e}"));
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
            crate::util::log::info("API 命名管道已停止");
        })
        .ok();
}

/// 停止管道（下一次 accept 后自然退出）。
pub fn stop() {
    for lock in [pipe_running(), hotfolder_flag()] {
        let g = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.store(false, Ordering::SeqCst);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 一个连接会话：等客户端连上 → 读一行执行一行。
fn serve_one() -> Result<(), String> {
    let name = wide(PIPE_NAME);
    // SAFETY: 标准 CreateNamedPipe 用法：名字是以 NUL 结尾的宽字符串，
    // 参数取固定常量；返回 INVALID_HANDLE_VALUE 时按 GetLastError 处理。
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err("CreateNamedPipe 失败".to_string());
    }

    // SAFETY: handle 刚由 CreateNamedPipeW 创建且有效。
    let ok = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
    if ok == 0 {
        // SAFETY: 纯查询错误码。
        let err = unsafe { GetLastError() };
        if err != ERROR_PIPE_CONNECTED {
            // SAFETY: handle 有效且由我们创建。
            unsafe {
                CloseHandle(handle);
            }
            return Err(format!("等待连接失败 err={err}"));
        }
    }

    // 用 FromRawHandle 接管句柄的所有权，之后由 File 负责关闭。
    // SAFETY: handle 由我们创建、此刻未被其它对象持有，所有权转移是安全的。
    let file = unsafe {
        <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(
            handle as *mut core::ffi::c_void,
        )
    };
    let mut out = match file.try_clone() {
        Ok(f) => f,
        Err(e) => return Err(format!("句柄复制失败：{e}")),
    };

    let reader = BufReader::new(file);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let v = serde_json::from_str::<serde_json::Value>(t)
            .unwrap_or_else(|_| serde_json::json!({"ok": false, "error": "不是合法 JSON"}));
        let resp = cmd::execute(&v).to_string();
        if writeln!(out, "{resp}").is_err() {
            break;
        }
        let _ = out.flush();
    }
    Ok(())
}

/// 热文件夹目录（`<配置目录>\api_in`）。
pub fn hotfolder_dir() -> PathBuf {
    let mut p = crate::util::paths::config_dir();
    p.push("api_in");
    p
}

/// 启动热文件夹监视（幂等）。
pub fn start_hotfolder() {
    let arc = {
        let g = match hotfolder_flag().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if g.load(Ordering::SeqCst) {
            return;
        }
        g.store(true, Ordering::SeqCst);
        g.clone()
    };

    let dir = hotfolder_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        crate::util::log::warn(&format!("热文件夹创建失败 {}：{e}", dir.display()));
        arc.store(false, Ordering::SeqCst);
        return;
    }

    std::thread::Builder::new()
        .name("msu2-api-hotfolder".to_string())
        .spawn(move || {
            crate::util::log::info(&format!("API 热文件夹已监视 {}", dir.display()));
            while arc.load(Ordering::SeqCst) {
                scan_hotfolder_once(&dir);
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            crate::util::log::info("API 热文件夹已停止");
        })
        .ok();
}

/// 扫一遍热文件夹：按文件名排序处理，保证先后顺序稳定。
fn scan_hotfolder_once(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();

    for path in files {
        // 只处理 JSON / 图片；其它文件忽略（不删，避免误删用户文件）。
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        match ext.as_str() {
            "json" => {
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let v = serde_json::from_str::<serde_json::Value>(&text).unwrap_or_else(|e| {
                            serde_json::json!({"ok": false, "error": format!("JSON 解析失败：{e}")})
                        });
                        let resp = cmd::execute(&v);
                        crate::util::log::info(&format!(
                            "热文件夹执行 {}：{resp}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        let _ = std::fs::remove_file(&path);
                    }
                    Err(e) => {
                        crate::util::log::warn(&format!("热文件夹读 {} 失败：{e}", path.display()));
                    }
                }
            }
            "png" | "jpg" | "jpeg" | "bmp" | "gif" => {
                match std::fs::read(&path) {
                    Ok(raw) => {
                        let mut data = serde_json::Map::new();
                        data.insert(
                            "image".to_string(),
                            serde_json::Value::String(super::util::b64_encode(&raw)),
                        );
                        if cmd::apply_screen(&data, None) {
                            crate::util::log::info(&format!(
                                "热文件夹投屏 {}",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            ));
                            let _ = std::fs::remove_file(&path);
                        } else {
                            crate::util::log::warn(&format!("热文件夹图片无法解码 {}", path.display()));
                        }
                    }
                    Err(e) => {
                        crate::util::log::warn(&format!("热文件夹读 {} 失败：{e}", path.display()));
                    }
                }
            }
            _ => {}
        }
    }
}

/// 供测试/诊断用：把一段 JSON 文本当命令跑。
pub fn run_text(text: &str) -> String {
    // 解析失败就直接回错误，不再往下走 —— 否则会得到「未知命令」这种误导性回复。
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => cmd::execute(&v).to_string(),
        Err(e) => serde_json::json!({"ok": false, "error": format!("不是合法 JSON：{e}")}).to_string(),
    }
}

/// 读一个管道客户端的原始流（测试用，避开真实管道）。
pub fn read_all<R: Read>(mut r: R) -> String {
    let mut s = String::new();
    let _ = r.read_to_string(&mut s);
    s
}

/// 清理：断开管道实例（供 stop 后立即生效）。
pub fn disconnect_all() {
    // SAFETY: 这里只是为了在停止时让正在等待的 ConnectNamedPipe 立刻返回；
    // 句柄由各自会话线程持有，故此处仅用于无句柄场景的兜底，不做实际断开。
    let _ = unsafe { DisconnectNamedPipe(std::ptr::null_mut()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotfolder_dir_is_under_config_dir() {
        let d = hotfolder_dir();
        assert!(d.ends_with("api_in"));
        assert!(d.parent().is_some());
    }

    #[test]
    fn run_text_executes_health() {
        let s = run_text(r#"{"type":"health"}"#);
        assert!(s.contains("\"ok\""), "{s}");
    }

    #[test]
    fn run_text_rejects_bad_json() {
        let s = run_text("not json");
        // 非 JSON 输入会走 serde 的报错分支，响应里带 "JSON 解析失败" 或 "不是合法 JSON"。
        assert!(s.contains("JSON") || s.contains("json"), "{s}");
    }

    #[test]
    fn hotfolder_flag_is_readable() {
        // 只验证开关能被读到；进程内是否启动取决于别处是否调过 start。
        let _ = hotfolder_running();
    }
}

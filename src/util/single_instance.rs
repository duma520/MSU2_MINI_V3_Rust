//! 单实例保护：对齐 Python `acquire_single_instance()` / `_find_running_main_window()` /
//! `notify_already_running()`。
//!
//! 为什么必须有：两块小屏的串口没有互斥，同时跑两个实例会「各抢一块屏」——
//! 先打开哪个 COM 口就拥有哪块屏，另一个实例里那块屏永远「像没连接」。
//! 编译成 exe 后最容易出现：源码版与 exe 并存、两个 exe、开机自启动与手动启动同时跑。
//!
//! 做法：命名互斥体（本会话唯一，进程退出自动释放，不会留死锁）+ 把已运行实例的窗口切前台。
//! 互斥体名**故意不带 `Global\` 前缀**，这样普通用户（非管理员）也能创建成功。

/// 互斥体名。用 V3 自己的名字，避免与 Python 版 V2 互相阻塞（两者可以并存调试）。
pub const MUTEX_NAME: &str = "MSU2_MINI_V3_Rust_single_instance";

/// 已运行实例的窗口句柄（用 `usize` 承载 HWND，避免裸指针跨模块传递）。
pub type WindowHandle = usize;

/// 是否跳过单实例检查（`--allow-multiple` 或环境变量 `MSU2_MINI_ALLOW_MULTIPLE`）。
fn allow_multiple() -> bool {
    if std::env::var("MSU2_MINI_ALLOW_MULTIPLE").is_ok() {
        return true;
    }
    std::env::args().any(|a| a == "--allow-multiple")
}

/// 是否安静模式（`--quiet` 或环境变量 `MSU2_MINI_QUIET`）：不弹窗，只写日志。
fn quiet() -> bool {
    if std::env::var("MSU2_MINI_QUIET").is_ok() {
        return true;
    }
    std::env::args().any(|a| a == "--quiet")
}

#[cfg(windows)]
mod imp {
    use super::{allow_multiple, quiet, WindowHandle, MUTEX_NAME};
    use crate::config::PROGRAM_TITLE;
    use crate::util::log;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible, MessageBoxW,
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    /// 持有互斥体句柄，防止句柄被复用；进程退出时系统自动释放。
    static MUTEX_HANDLE: OnceLock<usize> = OnceLock::new();

    /// UTF-8 → 以 NUL 结尾的 UTF-16（Win32 W 系列 API 需要的格式）。
    fn to_wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    /// 尝试获取单实例锁。
    ///
    /// 返回 `Some(窗口句柄或 0)` 表示已有实例在运行；`None` 表示本进程是首个实例。
    pub fn acquire() -> Option<WindowHandle> {
        if allow_multiple() {
            log::info(
                "已指定 --allow-multiple：跳过单实例检查（多实例会各抢一块屏，请确认不是误用）",
            );
            return None;
        }
        if MUTEX_HANDLE.get().is_some() {
            return None; // 本进程已持有
        }
        let name = to_wide(MUTEX_NAME);
        // SAFETY: CreateMutexW 只读 lp_mutex_attributes（传 null 表示用默认安全属性）
        // 与 lp_name（NUL 结尾的 UTF-16），不会保留任何 Rust 侧借用。
        // 返回的 HANDLE 由本进程负责；成功时交给 MUTEX_HANDLE 长期持有（进程退出由系统回收）。
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            // 创建失败：宁可允许运行，也不要因保护而打不开程序。
            log::warn("单实例互斥体创建失败，忽略保护继续启动");
            return None;
        }
        // SAFETY: GetLastError 无参数、无副作用，紧随上一条 Win32 调用读取才有意义。
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            // SAFETY: handle 是本进程刚创建的有效句柄，关闭一次不会重复释放；
            // 关闭后不再使用它。
            unsafe {
                CloseHandle(handle);
            }
            return Some(find_running_main_window().unwrap_or(0));
        }
        let _ = MUTEX_HANDLE.set(handle as usize);
        None
    }

    /// 按窗口标题前缀找已运行实例的主窗口（只看可见窗口，托盘/隐藏状态的不动它）。
    pub fn find_running_main_window() -> Option<WindowHandle> {
        struct Ctx {
            prefix: Vec<u16>,
            found: Option<WindowHandle>,
        }
        // SAFETY（回调）: EnumWindows 在调用线程栈上同步调用回调，lparam 是上方
        // `ctx_ptr`（&mut Ctx 的地址），存活期覆盖整个 EnumWindows 调用；
        // 回调内只做 Win32 只读查询与写 ctx.found，不跨线程、不保存指针。
        // GetWindowTextW 写入的缓冲区长度由 GetWindowTextLengthW + 1 严格限定。
        unsafe extern "system" fn cb(hwnd: HWND, lparam: isize) -> i32 {
            let ctx = &mut *(lparam as *mut Ctx);
            if IsWindowVisible(hwnd) == 0 {
                return 1; // 继续枚举
            }
            let n = GetWindowTextLengthW(hwnd);
            if n <= 0 {
                return 1;
            }
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if got <= 0 {
                return 1;
            }
            buf.truncate(got as usize);
            if buf.starts_with(&ctx.prefix) {
                ctx.found = Some(hwnd as usize);
                return 0; // 找到就停止枚举
            }
            1
        }

        let mut ctx = Ctx {
            prefix: PROGRAM_TITLE.encode_utf16().collect(),
            found: None,
        };
        let ctx_ptr = &mut ctx as *mut Ctx;
        // SAFETY: cb 与 ctx_ptr 的存活期覆盖本次同步的 EnumWindows 调用。
        unsafe {
            EnumWindows(Some(cb), ctx_ptr as isize);
        }
        ctx.found
    }

    /// 已有实例在运行：把它的窗口切到前台；找不到窗口则弹提示说明。
    pub fn notify_already_running(existing: WindowHandle) {
        if quiet() {
            log::info("程序已在运行（单实例保护），本次启动退出");
            return;
        }
        if existing != 0 {
            let hwnd = existing as HWND;
            // SAFETY: existing 来自 EnumWindows 返回的 HWND（同一桌面会话内的窗口）。
            // 句柄可能已被关闭（另一个实例刚退出），此时函数返回 0，下面走弹窗分支。
            let ok = unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd)
            };
            if ok != 0 {
                log::info("程序已在运行，已把已有窗口切到前台，本次启动退出");
                return;
            }
        }
        let text = "程序已经在运行（同一时间只允许一个实例）。\n\n\
已运行的程序窗口未找到——它可能在系统托盘里（右键托盘图标可恢复），\n\
或者正处于最小化状态。\n\n\
为什么限制：同时运行两个实例会各占用一块小屏的串口，\n\
表现为「一块屏正常、另一块像没连接」。\n\
如确实需要同时跑两个实例，请用命令行参数 --allow-multiple 启动。";
        let caption = to_wide(PROGRAM_TITLE);
        let body = to_wide(text);
        // SAFETY: 两个指针都指向以 NUL 结尾、在本作用域内存活的 UTF-16 缓冲区；
        // MessageBoxW 只读它们并模态等待用户确认。null 父窗口表示不绑定归属窗口。
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                caption.as_ptr(),
                0x0000_0040, // MB_ICONINFORMATION
            );
        }
        log::info("程序已在运行，已提示用户，本次启动退出");
    }
}

#[cfg(not(windows))]
mod imp {
    use super::WindowHandle;
    use crate::util::log;

    pub fn acquire() -> Option<WindowHandle> {
        None
    }
    pub fn find_running_main_window() -> Option<WindowHandle> {
        None
    }
    pub fn notify_already_running(_existing: WindowHandle) {
        log::info("程序已在运行（非 Windows 平台不做单实例限制）");
    }
}

/// 返回 `Some(...)` 表示已有实例在运行（值是该实例的主窗口句柄，0 表示没找到窗口）。
pub fn acquire() -> Option<WindowHandle> {
    imp::acquire()
}

/// 让已运行的实例浮到前台，或弹窗说明。
pub fn notify_already_running(existing: WindowHandle) {
    imp::notify_already_running(existing)
}

/// 仅供测试/诊断：找一遍主窗口。
pub fn find_running_main_window() -> Option<WindowHandle> {
    imp::find_running_main_window()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_name_has_no_global_prefix() {
        // 带 Global\ 前缀需要管理员权限，普通用户会创建失败——必须不带。
        assert!(!MUTEX_NAME.starts_with("Global\\"));
        assert!(MUTEX_NAME.starts_with("MSU2_MINI"));
    }

    #[test]
    fn acquire_is_idempotent_in_process() {
        // 同一进程内重复调用不应把第二次判成「已有实例」。
        let first = acquire();
        if first.is_some() {
            // 机器上确实已有实例在跑（罕见），跳过断言。
            return;
        }
        assert!(acquire().is_none(), "同进程第二次 acquire 不应返回 Some");
    }
}

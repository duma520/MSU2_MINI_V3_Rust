//! 系统托盘：隐藏到托盘 + 右键菜单（显示 / 退出）。
//!
//! 对齐 Python `hide_to_tray()`（`MSU2_MINI_V2.py:14802`）：那个函数用 pystray 建一个
//! 只含两项的菜单（「显示」「退出」），然后 `window.hide()`。Rust 版用 `tray-icon`
//! （Tauri 维护，Windows 上直接走 Shell_NotifyIcon，无 GTK 依赖）。
//!
//! 三条实现约束，都踩过：
//! 1. **托盘图标只能在主线程创建**：Windows 的消息循环在主线程，`tray-icon` 的窗口过程
//!    也在主线程。放到别的线程会收不到右键点击事件。
//! 2. **菜单用 ID 区分，不用回调闭包**：`muda` 的菜单是跨线程的，闭包捕获 `egui::Context`
//!    再在菜单线程里 `send_viewport_cmd` 会 panic。这里只发 ID，主线程轮询按 ID 分派。
//! 3. **`TrayIcon` 不能 drop**：drop 即从托盘消失。必须存到全局。
//!
//! 一切失败都降级：托盘建不起来只记日志，程序照常能跑（用户仍可用窗口关闭按钮）。

use std::sync::OnceLock;

use crate::util::log;

/// 菜单项 ID（与 Python 版的两项对应）。
pub const MENU_SHOW: &str = "msu2.show";
pub const MENU_QUIT: &str = "msu2.quit";

/// 托盘想做的事，主线程每帧取一次并执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 从托盘恢复主窗口。
    Show,
    /// 真正退出程序。
    Quit,
}

/// 待处理动作队列。
///
/// 用 `Mutex<Vec>` 而不是 `Atomic`：菜单可能连点两下，要按顺序处理。
static PENDING: OnceLock<std::sync::Mutex<Vec<Action>>> = OnceLock::new();

fn pending() -> &'static std::sync::Mutex<Vec<Action>> {
    PENDING.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

// 托盘句柄只能放线程本地。
//
// `tray_icon::TrayIcon` 内部是 `Rc<RefCell<...>>`（见 E0277：cannot be sent between
// threads safely），既不是 `Send` 也不是 `Sync`，放不进 `static`。
// 而这恰好和真实约束一致：它本来就只能在主线程创建和使用。
// 用 `thread_local!` 编译器会替我们盯住这条规则——别的线程碰它直接编不过。
thread_local! {
    static TRAY: std::cell::RefCell<Option<tray_icon::TrayIcon>> =
        const { std::cell::RefCell::new(None) };
}

/// 取图标字节给托盘用。托盘要 RGBA 原始像素，与窗口图标同源。
fn tray_icon_image() -> Option<tray_icon::Icon> {
    let data = crate::app::icon::window_icon()?;
    match tray_icon::Icon::from_rgba(data.rgba, data.width, data.height) {
        Ok(i) => Some(i),
        Err(e) => {
            log::warn(&format!("托盘图标转 RGBA 失败：{e}"));
            None
        }
    }
}

/// 建立托盘。**必须在主线程调用**（在 eframe 的 app 创建回调里）。
///
/// 返回 `true` 表示托盘可用（`hide_to_tray()` 才有意义）。
pub fn init() -> bool {
    if available() {
        return true;
    }

    let Some(icon) = tray_icon_image() else {
        log::warn("没有可用图标，托盘功能关闭");
        return false;
    };

    use tray_icon::menu::{Menu, MenuItem};

    let menu = Menu::new();
    // 与 Python 的 `MenuItem("显示", show_window, default=True)` / `("退出", quit_window)` 对应。
    let show = MenuItem::with_id(MENU_SHOW, "显示主窗口", true, None);
    let quit = MenuItem::with_id(MENU_QUIT, "退出程序", true, None);
    if let Err(e) = menu.append_items(&[&show, &quit]) {
        log::warn(&format!("组装托盘菜单失败：{e}"));
        return false;
    }

    match tray_icon::TrayIconBuilder::new()
        .with_tooltip(crate::config::PROGRAM_TITLE)
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()
    {
        Ok(t) => {
            TRAY.with(|c| *c.borrow_mut() = Some(t));
            log::info("系统托盘已就绪（右键图标：显示主窗口 / 退出程序）");
            true
        }
        Err(e) => {
            log::warn(&format!("创建系统托盘失败：{e}"));
            false
        }
    }
}

/// 托盘是否可用。
pub fn available() -> bool {
    TRAY
        .try_with(|c| c.borrow().is_some())
        .unwrap_or(false)
}

/// 把菜单/左键点击转成 `Action` 推进队列。
///
/// 每帧调一次：`muda` 的事件是全局队列，不清空会累积。
pub fn pump() {
    // 菜单项点击
    while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
        let id = ev.id().0.as_str();
        let act = match id {
            MENU_SHOW => Some(Action::Show),
            MENU_QUIT => Some(Action::Quit),
            _ => None,
        };
        if let Some(a) = act {
            push(a);
        }
    }
    // 左键单击图标也当作「显示」（Windows 上默认不弹菜单）
    while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
        if matches!(ev, tray_icon::TrayIconEvent::Click { .. }) {
            push(Action::Show);
        }
    }
}

fn push(a: Action) {
    if let Ok(mut q) = pending().lock() {
        // 同一动作连续入队没有意义（连点「显示」只恢复一次）
        if q.last() != Some(&a) {
            q.push(a);
        }
    }
}

/// 取走下一个待处理动作。
pub fn next_action() -> Option<Action> {
    let mut q = pending().lock().ok()?;
    if q.is_empty() {
        None
    } else {
        Some(q.remove(0))
    }
}

/// 隐藏到托盘。托盘不可用时返回 `false`（调用方应保持窗口可见，别让用户找不到窗口）。
pub fn hide_to_tray() -> bool {
    if !available() {
        log::warn("托盘不可用，无法隐藏到托盘");
        return false;
    }
    log::info("已隐藏到系统托盘");
    true
}

/// 退出前移除托盘图标（否则任务栏会残留一个图标到下次登录）。
pub fn remove() {
    // 非主线程（或线程本地已销毁）调用时 `try_with` 失败，静默跳过即可
    let removed = TRAY
        .try_with(|c| c.borrow_mut().take().is_some())
        .unwrap_or(false);
    if removed {
        log::info("托盘图标已移除");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_are_distinct_and_stable() {
        // ID 是注册表式契约：改了就对不上菜单点击，必须稳定
        assert_ne!(MENU_SHOW, MENU_QUIT);
        assert_eq!(MENU_SHOW, "msu2.show");
        assert_eq!(MENU_QUIT, "msu2.quit");
    }

    #[test]
    fn action_queue_dedups_repeats() {
        // 连点「显示」只应恢复一次；中间插一个「退出」则两个都留
        push(Action::Show);
        push(Action::Show);
        assert_eq!(next_action(), Some(Action::Show));
        assert_eq!(next_action(), None);
        push(Action::Show);
        push(Action::Quit);
        assert_eq!(next_action(), Some(Action::Show));
        assert_eq!(next_action(), Some(Action::Quit));
        assert_eq!(next_action(), None);
    }
}

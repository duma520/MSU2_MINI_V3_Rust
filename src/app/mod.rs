//! 应用外壳：命令行参数 → 启动自举（配置/设备/后台线程）→ eframe 入口 → 退出收尾。
//!
//! 对应 Python 版 `apply_command_line_args()` + `main()` 尾部那一大段启动流程。
//! 顺序有意为之：**配置必须在起线程之前就绪**，否则扫描线程拿到的是默认配置，
//! 会用错误的端口/页面初始化设备（Python 版早期就踩过这个坑）。

pub mod fonts;
pub mod burn_panel;
pub mod custom_dialog;
pub mod icon;
pub mod info_view;
pub mod preview;
pub mod settings;
pub mod scheme_ui;
pub mod tray;
pub mod ui;
pub mod ui_state;
pub mod wall_settings;
pub mod wall_view;
pub mod widgets;

use std::sync::{Arc, OnceLock};

use eframe::egui;

use crate::config;
use crate::config::store;
use crate::device::daemon::{self, Daemon};
use crate::device::runtime::{self, table, Device};
use crate::util::{env, log, paths};

/// 命令行选项。
#[derive(Debug, Clone, Default)]
pub struct AppOptions {
    /// `--page <页面名或 ID>`
    pub page: Option<i32>,
    /// `--com <端口>`
    pub com: Option<String>,
    /// `--hide` / `h` / `hide`：启动后直接隐藏到系统托盘
    pub hide: bool,
    /// `--allow-multiple`（由单实例模块自行处理，这里只记录）
    pub allow_multiple: bool,
}

impl AppOptions {
    /// 解析 `std::env::args()`。
    ///
    /// 支持：
    /// - `--page <名称或数字>`
    /// - `--com <COM 端口>`
    /// - `--hide`（也接受 Python 那样的裸词 `h` / `hide`）
    /// - `--allow-multiple`
    ///
    /// 未知参数只记日志不报错——命令行里带别的开关不该让程序起不来。
    pub fn from_command_line() -> Self {
        let mut o = AppOptions::default();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0usize;
        while i < args.len() {
            let a = args[i].as_str();
            match a {
                "--page" => {
                    if let Some(v) = args.get(i + 1) {
                        match parse_page_spec(v) {
                            Some(id) => {
                                o.page = Some(id);
                                log::info(&format!("命令行指定页面：{}（{id}）", config::page_name(id, false)));
                            }
                            None => log::warn(&format!("命令行 --page 参数无法识别：{v}")),
                        }
                        i += 1;
                    }
                }
                "--com" => {
                    if let Some(v) = args.get(i + 1) {
                        let v = v.trim().to_ascii_uppercase();
                        if !v.is_empty() {
                            log::info(&format!("命令行指定串口：{v}"));
                            o.com = Some(v);
                        }
                        i += 1;
                    }
                }
                "--allow-multiple" => o.allow_multiple = true,
                // Python 版接受 `h` / `hide` 两个裸词（`MSU2_MINI_V2.py:14925`），
                // 这里连 `--hide` 一起认，两种习惯都照顾。
                "--hide" | "h" | "hide" => o.hide = true,
                other => {
                    if let Some(rest) = other.strip_prefix("--page=") {
                        if let Some(id) = parse_page_spec(rest) {
                            o.page = Some(id);
                        }
                    } else if let Some(rest) = other.strip_prefix("--com=") {
                        let v = rest.trim().to_ascii_uppercase();
                        if !v.is_empty() {
                            o.com = Some(v);
                        }
                    }
                }
            }
            i += 1;
        }
        o
    }
}

/// 页面说明解析：先按数字，再按中英文名精确匹配。
fn parse_page_spec(spec: &str) -> Option<i32> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i32>() {
        return Some(n);
    }
    for (id, name) in config::PAGE_ID_CN.iter() {
        if name.eq_ignore_ascii_case(s) {
            return Some(*id);
        }
    }
    for (id, name) in config::PAGE_ID_EN.iter() {
        if name.eq_ignore_ascii_case(s) {
            return Some(*id);
        }
    }
    None
}

/// 守护进程句柄（退出时用它停线程）。
static DAEMON: OnceLock<Arc<Daemon>> = OnceLock::new();

/// 启动自举：环境变量、配置、主设备占位、后台线程。
pub fn bootstrap(opts: &AppOptions) {
    // ① `.env` 要在任何联网调用之前加载（DeepSeek Key 从这里来）
    env::load_env_file();

    // ② 配置目录
    let dir = paths::config_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn(&format!("创建配置目录失败：{}（{e}）", dir.display()));
    }

    let main_path = paths::main_config_path();
    let legacy = paths::legacy_main_config_path();
    // ③ 老版本把配置放程序根目录，先搬过来（搬的是内容，不是文件，老文件留着不动）
    if !main_path.exists() && legacy.exists() {
        if let Some(cfg) = store::read_config_file(&legacy) {
            match store::write_config_atomic(&main_path, &cfg) {
                Ok(()) => log::info(&format!("已迁移旧配置：{} → {}", legacy.display(), main_path.display())),
                Err(e) => log::warn(&format!("迁移旧配置失败：{e}")),
            }
        }
    }

    // ④ 初始化配置（读不到就写一份默认的，对齐 Python `FileNotFoundError → save_config()`）
    store::init(main_path);

    // ⑤ 命令行覆盖（覆盖后立刻落盘，避免「重启又变回去」）
    if opts.page.is_some() || opts.com.is_some() {
        store::update_now(|c| {
            if let Some(p) = opts.page {
                c.state_machine = p;
            }
            if let Some(com) = &opts.com {
                c.preferred_com_port = com.clone();
            }
            c.sanitize();
        });
        store::save_now().ok();
    }

    // ⑥ 主设备占位：UI 在扫描线程接上真机之前也要有对象可显示
    if table().is_empty() {
        let dev = Arc::new(Device::new(0, "", store::snapshot()));
        // 命令行 ——com 指定了端口就记到占位对象上，扫描时按归属优先复用
        if let Some(com) = &opts.com {
            dev.rt().com_port = com.clone();
        }
        table().insert(dev.clone());
        runtime::set_current(dev);
    } else if runtime::current().is_none() {
        if let Some(first) = table().sorted().into_iter().next() {
            runtime::set_current(first);
        }
    }

    // ⑦ 后台扫描 + 每屏渲染线程
    let d = daemon::start();
    let _ = DAEMON.set(d);

    // ⑦.5 锁看护看门狗：界面连续 10 秒没刷新就把「谁占着哪把锁」写进日志。
    //      这是**取证**手段：死锁一旦发生，日志能直接指认，不必再靠 review 猜。
    //      阈值 10 秒：正常重绘间隔 120ms，10 秒没动一定是卡了。
    crate::util::lockwatch::spawn_ui_watchdog(10);

    // ⑧ API / Webhook 服务（配置里开着才起，端口占用只记日志不影响主程序）
    crate::api::start();

    // ⑨ 开机自启自愈：配置说开着，但注册表里可能没写（换机器、exe 挪了位置、
    //    上次写入被安全软件拦了）。每次启动对一次账，避免「开关是开的但它没起」。
    //    失败只记日志——不影响本次运行。
    if store::with(|c| c.auto_start) != 0 {
        if let Err(e) = crate::util::autostart::apply(1) {
            log::warn(&format!("启动时同步开机自启动失败：{e}"));
        }
    }

    log::info(&format!(
        "自举完成：配置 {}，设备 {} 个",
        store::active_path().display(),
        table().len()
    ));
}

/// 退出收尾：停线程、落盘。
pub fn shutdown() {
    crate::api::stop();
    if let Some(d) = DAEMON.get() {
        d.stop();
    }
    for dev in table().sorted() {
        dev.stop_threads();
        dev.disconnect();
    }
    store::flush_pending();
    log::info("已退出");
}

fn build_native_options(hide: bool, saved: &ui_state::UiState) -> eframe::NativeOptions {
    // 窗口尺寸按「实际内容需要多少」算，不按「屏幕有多大」定。
    //
    // 主控页三栏是**定宽**的（见 `ui.rs` 的 PREVIEW_COL_W / STATUS_COL_W），
    // 横向最少要占：
    //     左侧设备栏 180 + 预览栏 360 + 分隔线 ≈10 + 状态栏 290 + 面板边距 ≈16 = 856
    // 之前给 800，三栏加起来超了 56 → egui 只能压缩最后一栏，
    // 于是右栏「画面刷新正常（1.4 秒前）」这个右括号被截掉，看着像程序算错。
    // 880 正好装下全部内容；纵向 580 装「顶部标签 + 页面行 + 160 预览 + 按钮行 + 底栏」。
    //
    // 原来给 1000x720 是在还没有具体内容时拍的数，真机上一大片空白，用户反馈「窗口太大」；
    // 现在这个尺寸是算出来的最小可用值，需要更大用户自己拖，拖完记进 MSU2_MINI_ui.json。
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("{} v{}", config::PROGRAM_TITLE, config::PROGRAM_VERSION))
        .with_min_inner_size([820.0, 520.0]);

    // 恢复上次的窗口几何（对应 Python `_ui_load_state()` 里的 `setGeometry`）。
    // 尺寸低于下限或位置明显跑出屏幕时不用——那种记录多半来自外接屏拔掉的场景，
    // 硬套上去窗口会落在看不见的地方，用户以为程序没起来。
    let geo = saved.geometry.filter(|g| {
        let (w, h) = (g[2], g[3]);
        // x/y 允许负值（多屏在左/上方时 Windows 就是负坐标），但不能太离谱
        w >= 820 && h >= 520 && g[0].abs() < 20_000 && g[1].abs() < 20_000
    });
    match geo {
        Some(g) => {
            viewport = viewport
                .with_inner_size([g[2] as f32, g[3] as f32])
                .with_position([g[0] as f32, g[1] as f32]);
        }
        None => viewport = viewport.with_inner_size([880.0, 580.0]),
    }
    if saved.maximized {
        viewport = viewport.with_maximized(true);
    }

    // `--hide` 启动：窗口一开始就不显示，只能从托盘图标恢复。
    // 对齐 Python `hide_to_tray()`（`MSU2_MINI_V2.py:14802`）里 `window.hide()` 的启动分支。
    // 托盘建不起来时不能这么干——否则用户看不到窗口也找不到图标，等于程序消失。
    if hide && tray::available() {
        viewport = viewport.with_visible(false);
    }
    if let Some(ic) = icon::window_icon() {
        viewport = viewport.with_icon(ic);
    }
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

/// 进 GUI 主循环。返回时进程即将退出。
pub fn run(options: AppOptions) {
    bootstrap(&options);

    // 界面状态要在建窗口之前读：窗口几何是 NativeOptions 的一部分，晚了就来不及。
    let saved = ui_state::load();

    // 托盘必须在主线程建（Windows 消息循环在主线程），而这里就是主线程。
    // 建不起来只记日志：退化成「没有托盘」的普通窗口程序，功能不受影响。
    let tray_ok = tray::init();
    if options.hide && !tray_ok {
        log::warn("指定了 --hide 但托盘不可用，改为正常显示窗口");
    }

    let native = build_native_options(options.hide && tray_ok, &saved);
    let app_name = format!("{} v{}", config::PROGRAM_TITLE, config::PROGRAM_VERSION);

    let result = eframe::run_native(
        &app_name,
        native,
        Box::new(move |cc| {
            fonts::install(&cc.egui_ctx);
            Ok(Box::new(ui::AppUi::new(cc, saved)))
        }),
    );

    // 先摘托盘图标再收尾：图标留着不摘，任务栏会残留到下次登录。
    tray::remove();
    shutdown();
    if let Err(e) = result {
        // 无控制台，只能落日志
        log::warn(&format!("图形界面启动失败：{e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_spec_parses_number_and_names() {
        assert_eq!(parse_page_spec("3"), Some(3));
        assert_eq!(parse_page_spec("  7 "), Some(7));
        // 中文名精确匹配
        assert_eq!(
            parse_page_spec(config::page_name(config::PCTIME_PAGE_ID, false)),
            Some(config::PCTIME_PAGE_ID)
        );
        assert_eq!(parse_page_spec("完全不存在"), None);
        assert_eq!(parse_page_spec(""), None);
    }

    #[test]
    fn default_options_are_empty() {
        let o = AppOptions::default();
        assert!(o.page.is_none());
        assert!(o.com.is_none());
        assert!(!o.hide);
        assert!(!o.allow_multiple);
    }
}

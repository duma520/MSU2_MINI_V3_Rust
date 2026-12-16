//! MSU2_MINI_V3_Rust —— USB 副屏工具（Rust 完整重写版）
//!
//! 原 Python 版为 17608 行单文件（PySide6 + pyserial + PIL），本版按 Rust 习惯拆成多模块。
//! 产物特性：
//!  - 无控制台窗口（release 下 windows_subsystem="windows"）
//!  - 带 icon.ico 图标（build.rs 用 windres 编进 PE 资源）

// release 构建不弹控制台；debug 保留控制台便于看日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod api;
mod config;
mod device;
mod hwmon;
mod pages;
mod protocol;
mod render;
mod util;

fn main() {
    // 单实例互斥 + 日志初始化要在一切之前，避免两个实例抢同一个串口。
    util::log::init();
    util::log::info(&format!(
        "{} v{} 启动",
        config::PROGRAM_TITLE,
        config::PROGRAM_VERSION
    ));

    // 开发辅助：`--portrait-gallery <目录>` 生成竖屏布局效果图后直接退出（不开窗口、不占串口）。
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(pos) = args.iter().position(|a| a == "--portrait-gallery") {
            let dir = args.get(pos + 1).cloned().unwrap_or_else(|| "portrait_gallery".to_string());
            let _ = pages::portrait_layout::write_gallery(std::path::Path::new(&dir));
            return;
        }
        // 开发辅助：`--portrait-real-gallery [--network] <目录>` 用离线假设备跑真实页面
        // 渲染入口，导出竖屏效果图（不联网、不占串口；加 --network 才额外尝试取数页）。
        if let Some(pos) = args.iter().position(|a| a == "--portrait-real-gallery") {
            let dir = args.get(pos + 1).cloned().unwrap_or_else(|| "portrait_real_gallery".to_string());
            let network = args.iter().any(|a| a == "--network");
            let _ = pages::portrait_gallery::write_real_gallery(
                std::path::Path::new(&dir),
                network,
            );
            return;
        }
    }

    if let Some(existing) = util::single_instance::acquire() {
        // 已有实例在跑：把它的主窗口拉到前台，然后自己退出。
        util::single_instance::notify_already_running(existing);
        util::log::info("检测到已有实例，本进程退出");
        return;
    }

    let options = app::AppOptions::from_command_line();
    app::run(options);
}

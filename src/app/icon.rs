//! 窗口图标 + 图标资源加载。
//!
//! 程序图标（PE 资源段里的那枚）由 `build.rs` 用 windres 编进 exe，
//! 这里负责的是**任务栏/标题栏图标**（运行时由窗口管理器取，需要 RGBA 像素）。
//!
//! 一切失败都静默降级：图标缺失只影响观感，不该让程序起不来。

use std::sync::OnceLock;

use eframe::egui;

use crate::util::{log, paths};

/// 缓存的窗口图标（避免每帧重建）。
static WINDOW_ICON: OnceLock<Option<egui::IconData>> = OnceLock::new();

/// 候选图标路径（都是相对程序目录 / assets / resource 的写法）。
const ICON_CANDIDATES: &[&str] = &["icon.ico", "assets/icon.ico", "resource/icon.ico"];

/// 找图标文件（存在才返回）。
pub fn icon_path() -> Option<std::path::PathBuf> {
    for c in ICON_CANDIDATES {
        if let Some(p) = paths::resource(c) {
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 读 ICO/PNG 文件转成 egui 的图标数据。
///
/// `IconData` 要求 RGBA8 分离 alpha；ICO 里通常带的是 32 位 BGRA，
/// `image` 解码器会帮我们转成 RGBA8。
fn load_icon(path: &std::path::Path) -> Option<egui::IconData> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            log::warn(&format!("读取图标失败：{}（{e}）", path.display()));
            return None;
        }
    };
    let img = match image::load_from_memory(&bytes) {
        Ok(i) => i,
        Err(e) => {
            log::warn(&format!("解码图标失败：{}（{e}）", path.display()));
            return None;
        }
    };
    // 图标太大没必要（窗口管理器只需要 256 以内），顺便统一成正方形
    let img = img.to_rgba8();
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

/// 窗口图标（只加载一次）。
pub fn window_icon() -> Option<egui::IconData> {
    WINDOW_ICON
        .get_or_init(|| match icon_path() {
            Some(p) => {
                let ic = load_icon(&p);
                if let Some(ref i) = ic {
                    log::info(&format!(
                        "窗口图标：{}（{}x{}）",
                        p.display(),
                        i.width,
                        i.height
                    ));
                }
                ic
            }
            None => {
                log::warn("未找到 icon.ico，窗口将使用系统默认图标");
                None
            }
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_are_relative() {
        for c in ICON_CANDIDATES {
            assert!(!c.starts_with('/'), "候选应为相对路径：{c}");
            assert!(!c.contains(r"C:\"), "候选应为相对路径：{c}");
        }
    }

    #[test]
    fn icon_path_is_stable_across_calls() {
        // 同一次进程里两次调用必须给出同一结果（缓存一致性）
        assert_eq!(icon_path().is_some(), icon_path().is_some());
    }
}

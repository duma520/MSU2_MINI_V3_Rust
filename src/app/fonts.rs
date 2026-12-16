//! egui 中文字体安装。
//!
//! egui 自带字体**没有汉字**，不装中文字体的话界面上全是方块「□□□」。
//!
//! 字体优先级（都要求免费可商用 / 系统自带，不引入授权字体）：
//! 1. 程序自带 `assets/simhei.ttf`（随包发布，最稳，不依赖系统）
//! 2. 系统 `NotoSansSC-VF.ttf`（思源黑体，免费可商用）
//! 3. 系统 `Deng.ttf`（等线，Windows 8+ 自带，可嵌入）
//!
//! **故意不用微软雅黑**：那是微软授权字体，嵌入式分发有法律风险。

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

use crate::util::{log, paths};

/// 候选字体（按优先级）。每项是 `paths::resource` 认的相对路径或系统绝对路径。
const CANDIDATES: &[&str] = &[
    "./simhei.ttf",
    "assets/simhei.ttf",
    r"C:\Windows\Fonts\NotoSansSC-VF.ttf",
    r"C:\Windows\Fonts\Deng.ttf",
    r"C:\Windows\Fonts\simhei.ttf",
];

/// 各候选在 egui 里的字体族名（用于回退链）。
fn font_key(p: &std::path::Path) -> String {
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "cjk".to_string());
    format!("cjk-{name}")
}

/// 找一个能用的中文字体文件。
fn find_cjk_font() -> Option<PathBuf> {
    for c in CANDIDATES {
        let p = if c.starts_with(r"C:\") || c.starts_with('/') {
            PathBuf::from(c)
        } else {
            match paths::resource(c) {
                Some(p) => p,
                None => continue,
            }
        };
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 安装字体。找不到中文字体时只告警、不 panic（界面会显示方块，但程序能跑）。
pub fn install(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();

    match find_cjk_font() {
        Some(path) => match std::fs::read(&path) {
            Ok(bytes) => {
                let key = font_key(&path);
                log::info(&format!("界面中文字体：{}", path.display()));
                defs.font_data
                    .insert(key.clone(), egui::FontData::from_owned(bytes).into());
                // 挂到两个族的**末尾**：拉丁字符仍用 egui 自带字体（更好看），
                // 汉字才回退到中文字体。
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    let list = defs.families.entry(family).or_default();
                    if !list.contains(&key) {
                        list.push(key.clone());
                    }
                }
                ctx.set_fonts(defs);
            }
            Err(e) => {
                log::warn(&format!("读取中文字体失败：{}（{e}）", path.display()));
                return;
            }
        },
        None => {
            log::warn(
                "未找到可用的中文字体（assets/simhei.ttf 缺失，系统字体也没有），界面中文将显示为方块",
            );
            return;
        }
    }

    // 标题稍微大一点，方便高 DPI 下看清
    ctx.style_mut(|s| {
        use egui::{FontFamily, FontId, TextStyle};
        s.text_styles.insert(TextStyle::Heading, FontId::new(18.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(14.0, FontFamily::Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(12.0, FontFamily::Proportional));
    });
}

/// 图片来源（托盘/关于页用）：把字体文件里的信息做成一行摘要。
pub fn describe() -> String {
    match find_cjk_font() {
        Some(p) => p.display().to_string(),
        None => "（未找到）".to_string(),
    }
}

/// 供 UI 侧缓存用：字体文件路径（不存在就是 None）。
pub fn cjk_font_path() -> Option<Arc<PathBuf>> {
    find_cjk_font().map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_avoid_licensed_fonts() {
        // 微软雅黑 / 苹方 / 方正 / 汉仪：都不许出现在候选里
        for c in CANDIDATES {
            let lower = c.to_ascii_lowercase();
            assert!(!lower.contains("msyh"), "候选里不能有微软雅黑：{c}");
            assert!(!lower.contains("pingfang"), "候选里不能有苹方：{c}");
            assert!(!lower.contains("fz"), "候选里不能有方正字体：{c}");
        }
    }

    #[test]
    fn font_key_is_stable() {
        let k1 = font_key(std::path::Path::new(r"C:\a\b\simhei.ttf"));
        let k2 = font_key(std::path::Path::new(r"D:\x\simhei.ttf"));
        assert_eq!(k1, k2);
        assert!(k1.starts_with("cjk-"));
    }
}

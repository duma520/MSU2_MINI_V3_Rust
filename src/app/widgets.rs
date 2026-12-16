//! 主界面用的小控件与小工具。
//!
//! 从 `ui.rs` 拆出来（那个文件已经顶到 1000 行上限）。
//! 这里只放「不持有 `AppUi` 状态、纯粹画东西或转调」的东西，
//! 所以每个函数都写成自由函数，第一个参数是 `ui` 而不是 `&mut self`。

use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};

use crate::config;
use crate::device::{self, Device};

/// 一行「键 —— 值」。
///
/// 键用固定 76 宽（够放三个汉字：名称 / 串口 / 序列号），值一律 `truncate()`：
/// 状态栏里的值是活的（「未连接」↔「12.3 帧」、「COM15」↔「（未分配）」），
/// 不截断的话整列宽度会随文字长短来回变，外层横向布局跟着重排，
/// 视觉上就是「一会大一会小」。截断后列宽由外层 `set_max_width` 决定，稳定不动。
///
/// 截断意味着可能看不全，所以完整内容挂到悬浮提示上——
/// 否则「画面刷新正常（1.0 秒前）」被切掉尾巴，用户只能看到一个半截句子。
///
/// 键列原先给 110，实测太宽：260 的状态列里只剩 150 给值，
/// 连「画面刷新正常（1.0 秒前）」（约 182px）都放不下，截成「画面刷新正常（1.0 秒前」。
pub(super) fn grid_kv(ui: &mut Ui, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([76.0, 16.0], egui::Label::new(RichText::new(k).weak()));
        ui.add(egui::Label::new(v).truncate())
            .on_hover_text(v);
    });
}

/// 算整幅预览图的指纹，用来判断画面有没有变。
///
/// ★ 必须覆盖全部字节，不能靠采样：
/// 之前这里只取「首 / 三分之一 / 中点 / 末」4 个字节，而时钟页是
/// 「160x80 全黑底 + 中间一小块亮色数字」，这 4 个点全都落在黑底上，
/// 每帧取值完全一样 → 指纹不变 → 纹理永不 `set()` → 预览永久停在第一帧，
/// 而设备端其实一直在正常刷新（现象就是「软件显示 5:24，小屏已经 5:28」）。
///
/// 全量 FNV-1a：160x80x3 = 38400 字节，一次线性遍历，成本可忽略
/// （每帧几十微秒，远低于纹理上传本身）。
pub(super) fn fingerprint(rgb: &[u8]) -> usize {
    let mut h = 0xcbf2_9ce4_8422_2325u64; // FNV-1a 64 位偏移基数
    for &b in rgb {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3); // FNV 质数
    }
    // 混入长度，避免不同尺寸的数据偶然撞值（同时保证空图也有稳定值）
    h ^= (rgb.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h as usize
}

/// 电视墙的一个格子：设备名 + 连接状态 + 等比预览图。
pub(super) fn wall_cell(
    ui: &mut Ui,
    dev: &Arc<Device>,
    w: f32,
    h: f32,
    tex: Option<&egui::TextureHandle>,
    portrait: bool,
) -> bool {
    let size = egui::vec2(w.max(120.0), h.max(70.0));
    let resp = ui.allocate_ui(size, |ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    dev.name(),
                    if dev.is_connected() { "●" } else { "○" }
                ))
                .small(),
            );
            // 竖屏页贴图 80×160，横屏页 160×80：按各自比例等比放进格子，居中显示。
            let (tw, th) = if portrait {
                (config::SHOW_HEIGHT, config::SHOW_WIDTH)
            } else {
                (config::SHOW_WIDTH, config::SHOW_HEIGHT)
            };
            let ratio = tw as f32 / th as f32;
            let max_h = (size.y - 24.0).max(40.0);
            let max_w = (size.x - 8.0).max(60.0);
            let mut iw = max_w;
            let mut ih = iw / ratio;
            if ih > max_h {
                ih = max_h;
                iw = ih * ratio;
            }
            match tex {
                Some(t) => {
                    let pad = ((size.x - iw) * 0.5).max(0.0);
                    ui.horizontal(|ui| {
                        if pad > 0.5 {
                            ui.add_space(pad);
                        }
                        ui.add(
                            egui::Image::new((t.id(), egui::vec2(iw, ih)))
                                .fit_to_exact_size(egui::vec2(iw, ih)),
                        );
                    });
                }
                None => {
                    ui.allocate_space(egui::vec2(iw, ih));
                    ui.weak("无预览");
                }
            }
        });
    });
    if resp.response.clicked() {
        // 点格子 → 切到该屏（这里只改选中，真正切换在主控里生效）
        crate::device::runtime::set_current(dev.clone());
        return true;
    }
    false
}

/// 「上一页」按钮：走按键轮询里的 `page_down`。
///
/// **命名陷阱**：`page_down` 的语义是「页号往下走 = 显示下一页」，
/// 所以「上一页」调的是它、而「下一页」调 `page_up`。这与 Python 一致，
/// 不要凭函数名的直觉改过来，否则方向会整个反过来。
pub(super) fn prev_page(dev: &Arc<Device>) {
    device::keypoll::page_down(dev);
}

/// 「下一页」按钮：走按键轮询里的 `page_up`（同上，名字与语义相反）。
pub(super) fn next_page(dev: &Arc<Device>) {
    device::keypoll::page_up(dev);
}

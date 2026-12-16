//! 电视墙（显示墙）视图：控件方式 / 画布方式。
//!
//! - 控件方式：每格一个独立 `egui` 控件（对应 Python QLabel 方式），复用 `widgets::wall_cell`
//! - 画布方式：整面墙只占一个响应区域，用 `Painter` 统一绘制每格底色/文字/预览贴图
//!   （对应 Python `_WallCanvas` 的 QPainter 方式），点击按坐标反查格子
//! - 布局行列来自 `WallSettings`（布局页可调）；`show_live=false` 时只显示设备名称占位
//!
//! 从 `ui.rs` 拆出，避免主界面文件超过 1000 行上限。

use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke};

use crate::config;
use crate::device::{runtime, Device};

use super::preview::PreviewCache;
use super::wall_settings::{WallMode, WallSettings};
use super::widgets::wall_cell;

/// 画一面显示墙；返回被点击的设备 index（调用方负责更新选中）。
pub(super) fn show(
    ui: &mut egui::Ui,
    wall: &WallSettings,
    preview: &mut PreviewCache,
) -> Option<usize> {
    let devs = runtime::table().sorted();
    if devs.is_empty() {
        ui.label("没有设备");
        return None;
    }
    let n = devs.len();
    let (rows, cols) = wall.effective_layout(n);
    let (rows, cols) = (rows as usize, cols as usize);
    let gap = 8.0f32;
    let avail = ui.available_size();
    let cell_w = ((avail.x - (cols as f32 + 1.0) * gap) / cols as f32).max(120.0);
    let cell_h = ((avail.y - (rows as f32 + 1.0) * gap) / rows as f32).max(76.0);

    let mut clicked: Option<usize> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if wall.mode == WallMode::Canvas && wall.show_live {
                let geom = WallGeom { rows, cols, gap, cell_w, cell_h };
                clicked = canvas_wall(ui, &devs, &geom, preview);
            } else {
                for r in 0..rows {
                    ui.horizontal(|ui| {
                        for c in 0..cols {
                            let i = r * cols + c;
                            if let Some(dd) = devs.get(i) {
                                if wall.show_live {
                                    // 每格按各自帧号刷新贴图：不依赖先到主控页点过这块屏。
                                    let idx = dd.index;
                                    let portrait = preview.is_portrait(idx);
                                    let tex = preview.refresh_tex(ui.ctx(), dd);
                                    if wall_cell(ui, dd, cell_w, cell_h, tex, portrait) {
                                        clicked = Some(idx);
                                    }
                                } else if name_only_cell(ui, dd, cell_w, cell_h) {
                                    clicked = Some(dd.index);
                                }
                            } else {
                                empty_cell(ui, cell_w, cell_h);
                            }
                        }
                    });
                }
            }
            ui.add_space(8.0);
            ui.weak("电视墙只是在电脑上并排显示各屏预览；点格子可切到该屏主控。");
        });
    clicked
}

/// 仅显示设备名称 + 连接状态 + 「实时内容已关闭」占位（`wall_show_live=0`）。
fn name_only_cell(ui: &mut egui::Ui, dev: &Arc<Device>, w: f32, h: f32) -> bool {
    let size = egui::vec2(w.max(120.0), h.max(76.0));
    let resp = ui.allocate_ui(size, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    dev.name(),
                    if dev.is_connected() { "●" } else { "○" }
                ))
                .strong(),
            );
            ui.weak("实时内容已关闭");
        });
    });
    if resp.response.clicked() {
        runtime::set_current(dev.clone());
        return true;
    }
    false
}

/// 空位占位。
fn empty_cell(ui: &mut egui::Ui, w: f32, h: f32) {
    ui.allocate_ui(egui::vec2(w.max(120.0), h.max(76.0)), |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(12.0);
            ui.weak("（空位）");
        });
    });
}

/// 画布方式的网格几何（行/列/间距/格宽/格高）。
#[derive(Clone, Copy)]
struct WallGeom {
    rows: usize,
    cols: usize,
    gap: f32,
    cell_w: f32,
    cell_h: f32,
}

/// 画布方式：一个 `allocate_exact_size` 区域 + `Painter` 统一绘制所有格子。
fn canvas_wall(
    ui: &mut egui::Ui,
    devs: &[Arc<Device>],
    geom: &WallGeom,
    preview: &mut PreviewCache,
) -> Option<usize> {
    let WallGeom { rows, cols, gap, cell_w, cell_h } = *geom;
    let total = egui::vec2(
        cols as f32 * cell_w + (cols as f32 + 1.0) * gap,
        rows as f32 * cell_h + (rows as f32 + 1.0) * gap,
    );
    let (area, resp) = ui.allocate_exact_size(total, Sense::click());
    if area.width() <= 0.0 || area.height() <= 0.0 {
        return None;
    }
    let painter = ui.painter_at(area);
    for r in 0..rows {
        for c in 0..cols {
            let i = r * cols + c;
            let x = area.left() + gap + c as f32 * (cell_w + gap);
            let y = area.top() + gap + r as f32 * (cell_h + gap);
            let cell = Rect::from_min_size(egui::pos2(x, y), egui::vec2(cell_w, cell_h));
            painter.rect_filled(cell, 0.0, Color32::from_rgb(24, 26, 30));
            painter.rect_stroke(cell, 0.0, Stroke::new(1.0_f32, Color32::from_gray(70)));
            let Some(dd) = devs.get(i) else {
                painter.text(
                    cell.center(),
                    Align2::CENTER_CENTER,
                    "（空位）",
                    FontId::proportional(13.0),
                    Color32::from_gray(110),
                );
                continue;
            };
            let label = format!(
                "{} {}",
                dd.name(),
                if dd.is_connected() { "●" } else { "○" }
            );
            painter.text(
                egui::pos2(x + 6.0, y + 4.0),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(13.0),
                Color32::from_gray(225),
            );
            let inner_top = y + 22.0;
            let inner_h = (cell_h - 26.0).max(20.0);
            let inner_w = (cell_w - 12.0).max(20.0);
            let portrait = preview.is_portrait(dd.index);
            let tex = preview.refresh_tex(ui.ctx(), dd);
            match tex {
                Some(t) => {
                    let (tw, th) = if portrait {
                        (config::SHOW_HEIGHT, config::SHOW_WIDTH)
                    } else {
                        (config::SHOW_WIDTH, config::SHOW_HEIGHT)
                    };
                    let ratio = tw as f32 / th as f32;
                    let mut iw = inner_w;
                    let mut ih = iw / ratio;
                    if ih > inner_h {
                        ih = inner_h;
                        iw = ih * ratio;
                    }
                    let ix = x + 6.0 + (inner_w - iw) * 0.5;
                    let iy = inner_top + (inner_h - ih) * 0.5;
                    let img_rect = Rect::from_min_size(egui::pos2(ix, iy), egui::vec2(iw, ih));
                    painter.image(
                        t.id(),
                        img_rect,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                None => {
                    painter.text(
                        egui::pos2(x + 6.0 + inner_w * 0.5, inner_top + inner_h * 0.5),
                        Align2::CENTER_CENTER,
                        "无预览",
                        FontId::proportional(13.0),
                        Color32::from_gray(140),
                    );
                }
            }
        }
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let relx = pos.x - (area.left() + gap);
            let rely = pos.y - (area.top() + gap);
            if relx >= 0.0 && rely >= 0.0 {
                let c = (relx / (cell_w + gap)) as usize;
                let r = (rely / (cell_h + gap)) as usize;
                if c < cols && r < rows {
                    let i = r * cols + c;
                    if let Some(dd) = devs.get(i) {
                        runtime::set_current(dd.clone());
                        return Some(dd.index);
                    }
                }
            }
        }
    }
    None
}

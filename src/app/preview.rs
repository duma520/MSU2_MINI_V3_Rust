//! 主控页的预览贴图缓存与预览控件。
//!
//! 从 `ui.rs` 拆出来（那个文件已超过 1000 行上限）。
//! 这里只管「按设备缓存预览纹理 + 画预览图」，不碰界面其它状态。
//!
//! 预览图永远是「人眼看到的正立形状」：横屏页 160×80，竖屏两页 80×160（设计正立图，
//! 与固件方向码无关）。缓存按设备的 `Runtime::preview_portrait` 切换形状。

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};

use crate::config;
use crate::device::Device;

use super::widgets::fingerprint;

/// 预览贴图缓存（按设备 index）。
///
/// - `tex`：egui 纹理句柄
/// - `seq`：上一次用过的帧号（`Runtime::preview_seq`），帧号没变就不取数据、不重建贴图
/// - `fp`：上一次的内容指纹，只在帧号变化时更新，作为纹理是否需要重建的防御判断
/// - `portrait`：上一次贴图的形状（true=80×160 竖版）
#[derive(Default)]
pub(super) struct PreviewCache {
    tex: HashMap<usize, egui::TextureHandle>,
    seq: HashMap<usize, u64>,
    fp: HashMap<usize, usize>,
    portrait: HashMap<usize, bool>,
}

/// 画布形状 → 按 2 倍显示的贴图尺寸（与 `Runtime::last_preview_rgb` 的排列对应）。
fn shape_of(portrait: bool) -> (u32, u32) {
    if portrait {
        (config::SHOW_HEIGHT, config::SHOW_WIDTH)
    } else {
        (config::SHOW_WIDTH, config::SHOW_HEIGHT)
    }
}

/// 一次 `refresh` 的结果：调用方据此决定显示贴图还是占位提示。
pub(super) enum Freshness {
    /// 纹理已是最新（或刚重建）。
    Ready,
    /// 还没有任何预览帧。
    NoFrame,
    /// 有帧但字节数与形状不符（`got`=实际长度，`expected`=应有长度）。
    BadData { got: usize, expected: usize },
}

impl PreviewCache {
    /// 取某设备的预览贴图（电视墙用）。
    pub fn tex(&self, idx: usize) -> Option<&egui::TextureHandle> {
        self.tex.get(&idx)
    }

    /// 该设备最近一次预览贴图是否为竖版（电视墙用它等比排布）。
    pub fn is_portrait(&self, idx: usize) -> bool {
        self.portrait.get(&idx).copied().unwrap_or(false)
    }

    /// 按设备当前帧号把预览纹理刷新到最新（只更新贴图缓存，不绘制任何界面）。
    ///
    /// 主控页 `widget` 与电视墙 `draw_wall` 共用这一入口：渲染线程每帧都会推进
    /// `Runtime::preview_seq`，而贴图缓存以前只在主控页选中该屏时才刷新，
    /// 所以切到电视墙看到的永远是上次留下的旧纹理。这里统一在「谁要显示就谁刷新」，
    /// 帧号没变仍直接复用纹理，不深拷贝预览数据。
    pub fn refresh(&mut self, ctx: &egui::Context, dev: &Arc<Device>) -> Freshness {
        let idx = dev.index;
        // 先只取帧号/有无帧/形状这几个标量（很便宜）；帧号没变就不取数据、不重建纹理。
        let (seq, has_rgb, portrait) = {
            let rt = dev.rt();
            (rt.preview_seq, rt.last_preview_rgb.is_some(), rt.preview_portrait)
        };
        if !has_rgb {
            return Freshness::NoFrame;
        }
        let (tw, th) = shape_of(portrait);
        let last_seq = self.seq.get(&idx).copied();
        let shape_changed = self.portrait.get(&idx).copied() != Some(portrait);
        let need_data = last_seq != Some(seq) || !self.tex.contains_key(&idx) || shape_changed;
        if !need_data {
            return Freshness::Ready;
        }
        let rgb = { dev.rt().last_preview_rgb.clone() };
        let Some(rgb) = rgb else {
            return Freshness::NoFrame;
        };
        let got = rgb.len();
        let expected = (tw * th * 3) as usize;
        if got != expected {
            return Freshness::BadData { got, expected };
        }
        // 帧号变了才比对内容指纹并重建纹理：指纹不变（静态页重复同一帧）就不上传。
        let h = fingerprint(&rgb);
        let fingerprint_changed = self.fp.get(&idx).copied() != Some(h);
        if fingerprint_changed || shape_changed || !self.tex.contains_key(&idx) {
            let img = egui::ColorImage::from_rgb([tw as usize, th as usize], &rgb);
            match self.tex.get_mut(&idx) {
                Some(t) => t.set(img, egui::TextureOptions::NEAREST),
                None => {
                    let t = ctx.load_texture(
                        format!("preview{idx}"),
                        img,
                        egui::TextureOptions::NEAREST,
                    );
                    self.tex.insert(idx, t);
                }
            }
            self.fp.insert(idx, h);
        }
        self.portrait.insert(idx, portrait);
        self.seq.insert(idx, seq);
        Freshness::Ready
    }

    /// 刷新并返回可用于显示的纹理：只有 `Ready`（有帧且长度正确）才返回 `Some`，
    /// 无帧或数据异常返回 `None`，避免把该设备上一次的旧纹理当成当前画面（电视墙用）。
    pub fn refresh_tex(
        &mut self,
        ctx: &egui::Context,
        dev: &Arc<Device>,
    ) -> Option<&egui::TextureHandle> {
        match self.refresh(ctx, dev) {
            Freshness::Ready => self.tex.get(&dev.index),
            _ => None,
        }
    }

    /// 预览贴图（按设备缓存，帧号没变就不重建）。
    pub fn widget(&mut self, ui: &mut Ui, dev: &Arc<Device>) {
        let idx = dev.index;
        let portrait = { dev.rt().preview_portrait };
        let (tw, th) = shape_of(portrait);
        // 预览是固定尺寸，无论有没有帧都占同一块地方。
        // 否则「等待首帧…」的标签和贴图尺寸不同，出第一帧的瞬间整个布局会跳一下。
        let slot = egui::vec2(tw as f32 * 2.0, th as f32 * 2.0);
        match self.refresh(ui.ctx(), dev) {
            Freshness::NoFrame => {
                ui.add_sized(slot, egui::Label::new(RichText::new("等待首帧…").weak()));
                // 说明行也占位，避免首帧到达时下方控件上移。
                ui.add(egui::Label::new(RichText::new(" ").small()).truncate());
                return;
            }
            Freshness::BadData { got, expected } => {
                ui.add_sized(slot, egui::Label::new(RichText::new("预览数据异常").weak()));
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("长度 {got}/{expected}")).small().weak(),
                    )
                    .truncate(),
                );
                return;
            }
            Freshness::Ready => {}
        }
        if let Some(t) = self.tex.get(&idx) {
            ui.add(egui::Image::new((t.id(), slot)).fit_to_exact_size(slot));
        }
        // 这一行是活的（「未连接」↔「12.3 帧」），必须截断 + 定宽，
        // 否则它会把左栏撑宽、右栏跟着左右移动，看着像整块在缩放。
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{}x{} · 最近刷新 {}",
                    tw,
                    th,
                    dev.status_line()
                ))
                .small()
                .weak(),
            )
            .truncate(),
        );
    }

    /// 「屏幕预览」独立窗口。
    pub fn window(&mut self, ctx: &egui::Context, open: &mut bool, dev: Option<&Arc<Device>>) {
        egui::Window::new("屏幕预览")
            .open(open)
            .resizable(true)
            .default_width(720.0)
            .show(ctx, |ui| {
                if let Some(dev) = dev {
                    // 独立预览窗在「关于」等页面也能打开，这里同样按帧号刷新一次。
                    let _ = self.refresh(ui.ctx(), dev);
                    if let Some(t) = self.tex.get(&dev.index) {
                        let (tw, th) = shape_of(self.is_portrait(dev.index));
                        let avail = ui.available_size();
                        let ratio = tw as f32 / th as f32;
                        let min_w = if tw < th { 90.0 } else { 160.0 };
                        let mut w = avail.x.max(min_w);
                        let mut h = w / ratio;
                        if h > avail.y {
                            h = avail.y.max(min_w * ratio);
                            w = h * ratio;
                        }
                        let size = egui::vec2(w, h);
                        ui.add(egui::Image::new((t.id(), size)).fit_to_exact_size(size));
                    } else {
                        ui.label("还没有预览帧");
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::Config;

    fn dev0() -> Arc<Device> {
        Arc::new(Device::new(0, "COM1", Config::default()))
    }

    fn rgb_len() -> usize {
        (config::SHOW_WIDTH * config::SHOW_HEIGHT * 3) as usize
    }

    /// 电视墙场景：不调用 `widget`，只调 `refresh_tex` 也必须跟随 `preview_seq` 更新纹理。
    /// 回归：以前 `draw_wall` 只读 `tex()`，切到电视墙后画面停在旧帧。
    #[test]
    fn refresh_tex_follows_new_frames_without_widget() {
        let ctx = egui::Context::default();
        let dev = dev0();
        let mut cache = PreviewCache::default();
        assert!(cache.refresh_tex(&ctx, &dev).is_none(), "无帧时不应有纹理");
        let n = rgb_len();
        dev.set_preview_rgb(vec![0u8; n]);
        assert!(cache.refresh_tex(&ctx, &dev).is_some(), "首帧应建出纹理");
        let seq1 = cache.seq.get(&0).copied();
        let fp1 = cache.fp.get(&0).copied();
        let mut rgb = vec![0u8; n];
        rgb[1600] = 255;
        dev.set_preview_rgb(rgb);
        assert!(cache.refresh_tex(&ctx, &dev).is_some());
        assert_ne!(cache.seq.get(&0).copied(), seq1, "帧号推进后缓存应记录新帧号");
        assert_ne!(
            cache.fp.get(&0).copied(),
            fp1,
            "内容变化后指纹应更新（纹理已重建）"
        );
        // 静态帧重复（帧号推进但内容回到全黑）：仍 Ready，纹理复用不报错。
        dev.set_preview_rgb(vec![0u8; n]);
        assert!(cache.refresh_tex(&ctx, &dev).is_some());
        assert_eq!(cache.fp.get(&0).copied(), fp1);
    }

    #[test]
    fn refresh_handles_portrait_and_rejects_bad_length() {
        let ctx = egui::Context::default();
        let dev = dev0();
        let mut cache = PreviewCache::default();
        let n = rgb_len();
        dev.set_preview_rgb_shaped(vec![3u8; n], true);
        assert!(cache.refresh_tex(&ctx, &dev).is_some());
        assert!(cache.is_portrait(0));
        // 之后来的帧长度不对 → BadData，refresh_tex 不给显示（不拿旧纹理冒充）。
        dev.set_preview_rgb_shaped(vec![0u8; 10], true);
        assert!(cache.refresh_tex(&ctx, &dev).is_none());
        match cache.refresh(&ctx, &dev) {
            Freshness::BadData { got, expected } => {
                assert_eq!(got, 10);
                assert_eq!(expected, n);
            }
            _ => panic!("长度不符应返回 BadData"),
        }
    }
}

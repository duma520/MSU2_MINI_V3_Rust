//! 设备信息页里的 SFR 变量表面板（对应 Python `_build_hw_tab` 的 SFR 页签）。
//!
//! 串口读取（256 字节描述表 + 逐条变量读值）耗时且会阻塞，全部放到工作线程；
//! 主线程只轮询通道、刷新进度条和表格，不持任何设备锁。

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};

use crate::device::sfr_desc::{self, SfrRow};
use crate::device::Device;
use crate::util::time_fmt;

struct SfrResult {
    dev_index: usize,
    rows: Vec<SfrRow>,
    error: String,
}

/// SFR 变量表面板状态（挂在 `AppUi` 上跨帧保留）。
#[derive(Default)]
pub struct SfrPanel {
    rows: Vec<SfrRow>,
    loading: bool,
    message: String,
    /// 上次发起读取时的（设备 index，连接时间戳）；变了就清空重读。
    last_dev: Option<(usize, f64)>,
    rx: Option<Receiver<SfrResult>>,
    last_ok: f64,
}

impl SfrPanel {
    fn start(&mut self, dev: &Arc<Device>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.message.clear();
        let d = dev.clone();
        let idx = d.index;
        let (tx, rx) = std::sync::mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("sfr-refresh".to_string())
            .spawn(move || {
                let rows = sfr_desc::refresh_table(&d);
                let error = if rows.is_empty() {
                    "未读到 SFR 描述表（TLV 为空或设备未连接）".to_string()
                } else {
                    String::new()
                };
                let _ = tx.send(SfrResult {
                    dev_index: idx,
                    rows,
                    error,
                });
            });
        match spawn {
            Ok(_handle) => self.rx = Some(rx),
            Err(e) => {
                self.loading = false;
                self.message = format!("无法创建读取线程：{e}");
            }
        }
    }

    /// 「刷新」按钮调用的公共入口（设备切换或连接恢复时也会自动调用）。
    pub fn refresh(&mut self, dev: &Arc<Device>) {
        self.start(dev);
    }

    fn poll(&mut self, dev_index: usize) {
        let mut got: Option<SfrResult> = None;
        let mut failed = false;
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(res) => got = Some(res),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => failed = true,
            }
        }
        if failed {
            self.rx = None;
            self.loading = false;
            if self.message.is_empty() {
                self.message = "SFR 读取线程异常退出".to_string();
            }
        }
        if let Some(res) = got {
            if res.dev_index == dev_index {
                self.rows = res.rows;
                if res.error.is_empty() {
                    self.message.clear();
                    self.last_ok = time_fmt::mono_secs();
                } else {
                    self.message = res.error;
                }
            }
            self.rx = None;
            self.loading = false;
        }
    }

    /// 画 SFR 变量表页签（顶部刷新按钮 + 进度条 + 表格）。
    pub fn draw(&mut self, ui: &mut Ui, dev: &Arc<Device>) {
        self.poll(dev.index);
        // 设备切换 / 重连（连接时间戳变化）→ 清空旧表，已连接就自动读一次
        let key = (dev.index, dev.rt().connected_time);
        let connected = dev.is_connected();
        if self.last_dev != Some(key) {
            self.last_dev = Some(key);
            self.rows.clear();
            self.message.clear();
            self.last_ok = 0.0;
            self.rx = None;
            self.loading = false;
            if connected {
                self.start(dev);
            }
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new("SFR 变量表").strong());
            if self.loading {
                ui.add_enabled(false, egui::Button::new("刷新中…"));
            } else if ui
                .button("刷新")
                .on_hover_text("从设备重新读取 SFR 描述表与每个变量的当前值")
                .clicked()
            {
                self.start(dev);
            }
            if !self.loading && !self.rows.is_empty() {
                ui.weak(format!("共 {} 个变量", self.rows.len()));
            }
        });
        ui.add_space(4.0);
        let (p, text) = if self.loading {
            (0.5, "正在从设备读取 SFR 变量表…".to_string())
        } else if !self.rows.is_empty() {
            (
                1.0,
                format!("已读取 {} 个变量（{}）", self.rows.len(), time_fmt::now_hms()),
            )
        } else if !self.message.is_empty() {
            (0.0, self.message.clone())
        } else if !connected {
            (0.0, "设备未连接，连接后自动读取".to_string())
        } else {
            (0.0, "点「刷新」开始读取".to_string())
        };
        ui.add(
            egui::ProgressBar::new(p as f32)
                .desired_width(360.0)
                .text(text)
                .animate(self.loading),
        );
        if !connected {
            ui.weak("设备未连接：连接后会自动读取 SFR 变量表。");
        }
        if !self.loading && !self.rows.is_empty() && self.last_ok > 0.0 {
            let age = (time_fmt::mono_secs() - self.last_ok).max(0.0);
            ui.weak(format!("上次刷新：{age:.1} 秒前"));
        }
        ui.separator();
        if !self.rows.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("sfr_table")
                .max_height(460.0)
                .show(ui, |ui| {
                    egui::Grid::new("sfr_var_grid")
                        .num_columns(4)
                        .striped(true)
                        .spacing([12.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("名称").strong());
                            ui.label(RichText::new("类型").strong());
                            ui.label(RichText::new("地址").strong());
                            ui.label(RichText::new("当前值").strong());
                            ui.end_row();
                            for r in &self.rows {
                                ui.label(&r.name).on_hover_text(&r.name);
                                ui.label(r.type_name);
                                ui.label(&r.addr);
                                ui.label(&r.value).on_hover_text(r.summary());
                                ui.end_row();
                            }
                        });
                });
        } else if self.loading {
            ui.weak("读取中…（需要多次串口往返，请稍候）");
        } else if self.message.is_empty() {
            ui.weak("还没有读取 SFR 变量表。");
        }
    }
}

//! 主控页「烧写区」：选择闪存固件 / 背景图像 / 相册图像 / 动图文件并烧录到设备 Flash。
//!
//! 对应 Python `MSU2_MINI_V2.py:11422-11429` 的 `burn_items` 与
//! `:1523-1544` 的 `Get_Photo_Path` / `Start_Write_Photo_Path`：
//! - 1 = 闪存固件（.bin，页 0 起）
//! - 2 = 背景图像（160x88? 实为 160x80 RGB565，页 3826 起）
//! - 3 = 相册图像（页 3926 起）
//! - 4 = 动图文件（.gif 或 36 张序列图，页 0 起）
//!
//! 所有转换/擦写都在工作线程执行；烧录期间 `rt.burn_busy = true` 让渲染循环暂停整帧输出。

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};

use crate::device::{flash_burn, Device};
use crate::util::log;

#[derive(Clone, Copy)]
enum Job {
    Firmware,
    Background,
    Album,
    Gif,
}

enum BurnEvent {
    Stage(String),
    Progress(u32, u32),
    Done(Result<String, String>),
}

/// 烧录线程的作用域守卫：无论成功/失败/退出都复位 `burn_busy`。
struct BusyGuard(Arc<Device>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.rt().burn_busy = false;
        self.0.sleep_wake();
    }
}

/// 烧写区面板状态（挂在 `AppUi` 上跨帧保留）。
pub struct BurnPanel {
    firmware: String,
    background: String,
    album: String,
    gif: String,
    busy: bool,
    progress: f32,
    stage: String,
    message: String,
    is_error: bool,
    rx: Option<Receiver<BurnEvent>>,
}

impl Default for BurnPanel {
    fn default() -> Self {
        Self {
            firmware: String::new(),
            background: String::new(),
            album: String::new(),
            gif: String::new(),
            busy: false,
            progress: 0.0,
            stage: String::new(),
            message: String::new(),
            is_error: false,
            rx: None,
        }
    }
}

impl BurnPanel {
    fn poll(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for ev in events {
            match ev {
                BurnEvent::Stage(s) => self.stage = s,
                BurnEvent::Progress(done, total) => {
                    if total > 0 {
                        self.progress = (done as f32 / total as f32).clamp(0.0, 1.0);
                    }
                }
                BurnEvent::Done(res) => {
                    self.busy = false;
                    self.rx = None;
                    match res {
                        Ok(msg) => {
                            self.is_error = false;
                            self.progress = 1.0;
                            self.stage = "完成".to_string();
                            log::info(&format!("烧录完成：{msg}"));
                            self.message = msg;
                        }
                        Err(e) => {
                            self.is_error = true;
                            self.stage = "失败".to_string();
                            log::warn(&format!("烧录失败：{e}"));
                            self.message = e;
                        }
                    }
                }
            }
        }
        if disconnected && self.busy {
            self.busy = false;
            self.rx = None;
            self.is_error = true;
            self.message = "烧录线程异常退出".to_string();
        }
    }

    fn start(&mut self, dev: &Arc<Device>, job: Job, path: String) {
        if self.busy {
            return;
        }
        let path = path.trim().to_string();
        let label = match job {
            Job::Firmware => "闪存固件",
            Job::Background => "背景图像",
            Job::Album => "相册图像",
            Job::Gif => "动图文件",
        };
        if path.is_empty() {
            self.is_error = true;
            self.message = format!("{label}未选择");
            return;
        }
        if !Path::new(&path).exists() {
            self.is_error = true;
            self.message = format!("文件不存在：{path}");
            return;
        }
        if !dev.is_connected() {
            self.is_error = true;
            self.message = "设备未连接，烧录失败".to_string();
            return;
        }
        self.busy = true;
        self.progress = 0.0;
        self.is_error = false;
        self.message.clear();
        self.stage = match job {
            Job::Firmware => "准备固件数据…".to_string(),
            Job::Background | Job::Album => "转换图像（160×80 RGB565）…".to_string(),
            Job::Gif => "解码并转换动图（36 帧）…".to_string(),
        };
        let d = dev.clone();
        let (tx, rx) = std::sync::mpsc::channel::<BurnEvent>();
        let spawn = std::thread::Builder::new()
            .name("flash-burn".to_string())
            .spawn(move || {
                // 先暂停渲染线程，再开始任何串口操作
                d.rt().burn_busy = true;
                let _guard = BusyGuard(d.clone());
                let tx_stage = tx.clone();
                let tx_prog = tx.clone();
                let mut on_stage = move |s: &str| {
                    let _ = tx_stage.send(BurnEvent::Stage(s.to_string()));
                };
                let mut on_progress = move |done: u32, total: u32| {
                    let _ = tx_prog.send(BurnEvent::Progress(done, total));
                };
                let result: Result<String, String> = (|| {
                    let t0 = std::time::Instant::now();
                    match job {
                        Job::Firmware => {
                            let data = std::fs::read(&path)
                                .map_err(|e| format!("文件路径或格式出错\"{path}\"：{e}"))?;
                            if data.is_empty() {
                                return Err("未读到数据，取消烧录。".to_string());
                            }
                            let pages = flash_burn::burn_bytes(
                                &d,
                                flash_burn::FIRMWARE_PAGE,
                                &data,
                                &mut on_stage,
                                &mut on_progress,
                            )?;
                            Ok(format!(
                                "固件烧写完成：{} 页（{} 字节），耗时 {:.1} 秒",
                                pages,
                                data.len(),
                                t0.elapsed().as_secs_f64()
                            ))
                        }
                        Job::Background | Job::Album => {
                            let data = flash_burn::image_file_to_lcd_bytes(Path::new(&path))?;
                            let page = if matches!(job, Job::Background) {
                                flash_burn::BG_PAGE
                            } else {
                                flash_burn::ALBUM_PAGE
                            };
                            let pages = flash_burn::burn_bytes(
                                &d,
                                page,
                                &data,
                                &mut on_stage,
                                &mut on_progress,
                            )?;
                            Ok(format!(
                                "{}烧写完成：{} 页，起始页 {}，耗时 {:.1} 秒",
                                if matches!(job, Job::Background) { "背景图像" } else { "相册图像" },
                                pages,
                                page,
                                t0.elapsed().as_secs_f64()
                            ))
                        }
                        Job::Gif => {
                            let prep = flash_burn::prepare_gif(Path::new(&path))?;
                            let interval = prep.interval_secs;
                            if interval > 0.0 {
                                crate::config::store::update(move |c| {
                                    c.photo_interval_var = interval;
                                });
                            }
                            let pages = flash_burn::burn_bytes(
                                &d,
                                flash_burn::FIRMWARE_PAGE,
                                &prep.data,
                                &mut on_stage,
                                &mut on_progress,
                            )?;
                            Ok(format!(
                                "动图烧写完成：{} 帧 / {} 页，耗时 {:.1} 秒（{}）",
                                flash_burn::GIF_FRAMES,
                                pages,
                                t0.elapsed().as_secs_f64(),
                                prep.message
                            ))
                        }
                    }
                })();
                let _ = tx.send(BurnEvent::Done(result));
            });
        match spawn {
            Ok(_handle) => self.rx = Some(rx),
            Err(e) => {
                dev.rt().burn_busy = false;
                self.busy = false;
                self.is_error = true;
                self.message = format!("无法创建烧录线程：{e}");
            }
        }
    }

    fn pick_file(target: &mut String, filters: &[(&str, &[&str])]) {
        let mut dialog = rfd::FileDialog::new();
        for (name, exts) in filters {
            dialog = dialog.add_filter(*name, *exts);
        }
        if let Some(p) = dialog.pick_file() {
            *target = p.to_string_lossy().to_string();
        }
    }

    /// 绘制烧写区。`dev` 是当前选中的设备。
    pub fn draw(&mut self, ui: &mut Ui, dev: &Arc<Device>) {
        self.poll();
        let connected = dev.is_connected();
        ui.add_space(6.0);
        ui.separator();
        egui::CollapsingHeader::new(RichText::new("烧写区（闪存固件 / 背景图像 / 相册图像 / 动图）").strong())
            .id_salt("burn_section")
            .default_open(true)
            .show(ui, |ui| {
                ui.weak("烧写会把数据写入屏幕 Flash 并先整段擦除；写入同一分区会覆盖原内容，请确认文件后再烧写。");
                ui.add_space(4.0);
                let mut pick_action: Option<(usize, String)> = None;
                let mut burn_action: Option<Job> = None;
                let rows: [(usize, &str, &str, &[(&str, &[&str])], Job); 4] = [
                    (
                        0,
                        "闪存固件（.bin）",
                        "选择固件…",
                        &[("固件 / 数据 (*.bin)", &["bin"]), ("所有文件", &["*"])],
                        Job::Firmware,
                    ),
                    (
                        1,
                        "背景图像（160×80 彩色图，页 3826）",
                        "选择背景图…",
                        &[("图片", &["png", "jpg", "jpeg", "bmp", "webp"]), ("所有文件", &["*"])],
                        Job::Background,
                    ),
                    (
                        2,
                        "相册图像（160×80 彩色图，页 3926）",
                        "选择相册图…",
                        &[("图片", &["png", "jpg", "jpeg", "bmp", "webp"]), ("所有文件", &["*"])],
                        Job::Album,
                    ),
                    (
                        3,
                        "动图文件（.gif 或 36 张序列图，页 0）",
                        "选择动图…",
                        &[("动图 / 图片", &["gif", "png", "jpg", "jpeg", "bmp"]), ("所有文件", &["*"])],
                        Job::Gif,
                    ),
                ];
                for (idx, label, pick_label, filters, job) in rows {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        let buf = match idx {
                            0 => &mut self.firmware,
                            1 => &mut self.background,
                            2 => &mut self.album,
                            _ => &mut self.gif,
                        };
                        ui.add(
                            egui::TextEdit::singleline(buf)
                                .desired_width(300.0)
                                .hint_text("未选择文件"),
                        );
                        if ui.add_enabled(!self.busy, egui::Button::new(pick_label)).clicked() {
                            pick_action = Some((idx, pick_label.to_string()));
                        }
                        let can_burn = !self.busy && connected && !buf.trim().is_empty();
                        if ui
                            .add_enabled(can_burn, egui::Button::new("烧写"))
                            .on_hover_text(if !connected {
                                "设备未连接，无法烧写"
                            } else {
                                "擦除对应分区并把转换后的数据写入 Flash"
                            })
                            .clicked()
                        {
                            burn_action = Some(job);
                        }
                    });
                    // 文件选择器放在闭包外触发（避免在闭包内二次借用 self）
                    if let Some((which, _)) = &pick_action {
                        if *which == idx {
                            match idx {
                                0 => Self::pick_file(&mut self.firmware, &[("固件 (*.bin)", &["bin"])]),
                                1 => Self::pick_file(&mut self.background, &[("图片", &["png", "jpg", "jpeg", "bmp", "webp"])]),
                                2 => Self::pick_file(&mut self.album, &[("图片", &["png", "jpg", "jpeg", "bmp", "webp"])]),
                                _ => Self::pick_file(&mut self.gif, &[("动图 / 图片", &["gif", "png", "jpg", "jpeg", "bmp"])]),
                            }
                            pick_action = None;
                        }
                    }
                    let _ = filters;
                }
                if let Some(job) = burn_action {
                    let path = match job {
                        Job::Firmware => self.firmware.clone(),
                        Job::Background => self.background.clone(),
                        Job::Album => self.album.clone(),
                        Job::Gif => self.gif.clone(),
                    };
                    self.start(dev, job, path);
                }
            });
        // 进度条放在折叠头外：收起时烧录进度仍可见
        if self.busy || !self.message.is_empty() || self.progress > 0.0 {
            ui.add_space(4.0);
            let bar = egui::ProgressBar::new(self.progress.clamp(0.0, 1.0))
                .desired_width(420.0)
                .text(if self.busy && !self.stage.is_empty() {
                    self.stage.clone()
                } else if self.busy {
                    "正在烧录…".to_string()
                } else if self.progress >= 1.0 {
                    "烧录完成".to_string()
                } else {
                    "未开始".to_string()
                })
                .animate(self.busy);
            ui.add(bar);
            if !self.message.is_empty() {
                if self.is_error {
                    ui.label(RichText::new(&self.message).color(egui::Color32::from_rgb(220, 60, 60)));
                } else {
                    ui.label(&self.message);
                }
            }
        }
    }
}

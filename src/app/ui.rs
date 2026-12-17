//! 主界面（egui）。
//!
//! 结构对齐 Python 版 PySide6：
//! - 顶层三块：**中控** / **电视墙** / **关于**
//! - 中控里每块屏一页：**主控** / **设置** / **设备信息**
//!
//! 全部控件用布局管理器铺（`SidePanel` + `ScrollArea` + 网格），
//! 窗口拉大拉小、高 DPI 缩放都按相对尺寸重排，不写死坐标。

use std::sync::Arc;

use eframe::egui::{self, Color32, RichText, Ui};

use crate::config::{self, store, Config};
use crate::device::{self, runtime, Device};
use crate::util::{log, time_fmt};

use super::custom_dialog::CustomDialog;
use super::preview::PreviewCache;
use super::settings::{self, SettingsState};
use super::wall_settings::{WallDialog, WallSettings};
use super::widgets::{grid_kv, next_page, prev_page};
use super::{tray, ui_state};

/// 中控页左栏（预览）固定宽度。
///
/// 预览图是固定 320x160，下面还有一行说明文字和两个控件，320 不够放按钮，
/// 取 360 让「实时预览 / 放大」稳稳排在一行。
const PREVIEW_COL_W: f32 = 360.0;

/// 中控页右栏（连接状态 + 刷新进度）固定宽度。
///
/// 220 是 `ProgressBar` 的 `desired_width`，再加键名列 76 + 值列，
/// 290 才能把「画面刷新正常（1.6 秒前）」这类最长的状态文本整句放下
/// （实测 260 时会差一个全角括号，截成「…1.6 秒前」，看着像程序算错了）。
const STATUS_COL_W: f32 = 290.0;

/// 顶层标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TopTab {
    #[default]
    Control,
    Wall,
    About,
}

/// 屏内标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ScreenTab {
    #[default]
    Main,
    Settings,
    Info,
}

/// 设备信息子标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum InfoTab {
    #[default]
    Connect,
    Sfr,
    FlashChip,
    FlashPart,
    System,
}

/// 主界面状态。
pub struct AppUi {
    top: TopTab,
    screen_tab: ScreenTab,
    info_tab: InfoTab,
    settings: SettingsState,
    /// 选中的设备 index
    selected: usize,
    /// 预览贴图缓存（按设备 index；按帧号增量重建）
    preview: PreviewCache,
    /// 全屏预览窗口
    show_preview_big: bool,
    /// 配置文件草稿（跨帧保留，避免每次重画都从 store 拉全量）
    draft: Config,
    /// 上次从 store 同步的版本戳
    draft_stamp: String,
    /// 每次刷新界面时的提示
    toast: String,
    toast_until: f64,
    /// 页面下拉的临时值
    page_pick: i32,
    /// 最近一次扫描到的端口
    ports: Vec<(String, String, String)>,
    ports_at: f64,
    /// 设备信息 → SFR 变量表（后台读取 + 结果回传）
    sfr: super::info_view::SfrPanel,
    /// 帧率估算
    fps_hist: std::collections::VecDeque<f64>,
    fps_last: f64,
    /// 主控页烧写区（闪存固件 / 背景图 / 相册图 / 动图）
    burn: super::burn_panel::BurnPanel,
    /// 界面状态（窗口几何 / 最大化 / 标签），退出时落盘
    ui_state: ui_state::UiState,
    /// 窗口几何上次落盘时的值，变了才写（避免每帧写盘）
    geometry_written: Option<[i32; 4]>,
    /// 「自定义显示内容」编辑窗口
    custom: CustomDialog,
    /// 显示墙设置（独立文件 MSU2_MINI_wall.json）
    wall: WallSettings,
    /// 「显示墙设置」窗口
    wall_dialog: WallDialog,
}

impl AppUi {
    pub fn new(cc: &eframe::CreationContext<'_>, saved: ui_state::UiState) -> Self {
        // 跟随系统主题（用户偏好：不自造配色）
        cc.egui_ctx.set_theme(egui::ThemePreference::System);
        let draft = store::snapshot();
        let selected = runtime::current().map(|d| d.index).unwrap_or(0);
        let page_pick = draft.state_machine;
        // 恢复上次的顶层标签（0 中控 / 1 电视墙 / 2 关于），越界一律回中控
        let top = match saved.top_tab {
            1 => TopTab::Wall,
            2 => TopTab::About,
            _ => TopTab::Control,
        };
        let geometry_written = saved.geometry;
        Self {
            top,
            screen_tab: ScreenTab::default(),
            info_tab: InfoTab::default(),
            settings: SettingsState::default(),
            selected,
            preview: PreviewCache::default(),
            show_preview_big: false,
            draft,
            draft_stamp: String::new(),
            toast: String::new(),
            toast_until: 0.0,
            page_pick,
            ports: Vec::new(),
            ports_at: 0.0,
            sfr: super::info_view::SfrPanel::default(),
            fps_hist: std::collections::VecDeque::with_capacity(64),
            fps_last: time_fmt::mono_secs(),
            burn: super::burn_panel::BurnPanel::default(),
            ui_state: saved,
            geometry_written,
            custom: CustomDialog::default(),
            wall: WallSettings::load(),
            wall_dialog: WallDialog::default(),
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = msg.into();
            // 提示条显示 4 秒。mono_secs 的单位是秒，所以加 4.0 不是 +4000。
            self.toast_until = time_fmt::mono_secs() + 4.0;
    }

    /// 当前选中的设备（不存在时取第一个）。
    fn device(&self) -> Option<Arc<Device>> {
        runtime::table().get(self.selected).or_else(|| {
            let first = runtime::table().sorted().into_iter().next()?;
            Some(first)
        })
    }

    /// 从 store 同步草稿（只在外部改动时覆盖，否则会被自己改的盖掉）。
    fn sync_draft(&mut self) {
        let stamp = format!(
            "{}|{}",
            store::active_path().display(),
            store::snapshot().state_machine
        );
        // 检测「活动配置文件变了」这种必须重新载入的情况
        let path_now = store::active_path();
        let path_tracked = self
            .draft_stamp
            .split('|')
            .next()
            .map(|s| s.to_string())
            .unwrap_or_default();
        if path_tracked != path_now.display().to_string() {
            self.draft = store::snapshot();
            self.draft_stamp = stamp;
            self.page_pick = self.draft.state_machine;
        }
    }

    fn commit_draft(&mut self) {
        settings::commit(&self.draft);
        // 全局设置一改就同步到每一屏（与设置页同样的语义，不依赖手动保存）。
        for d in runtime::table().sorted() {
            d.sync_config_from_store();
        }
    }

    // ------------------------------------------------------------ 托盘 / 窗口状态

    /// 处理托盘队列里的动作。每帧调一次。
    fn poll_tray(&mut self, ctx: &egui::Context) {
        tray::pump();
        while let Some(action) = tray::next_action() {
            match action {
                tray::Action::Show => {
                    // Python `show_window()`：showNormal + raise_ + activateWindow
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    log::info("从托盘恢复主窗口");
                }
                tray::Action::Quit => {
                    log::info("托盘菜单选择退出");
                    self.save_ui_state();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// 隐藏到托盘（状态栏「隐藏」按钮 / `--hide` 之后再次点隐藏）。
    ///
    /// 托盘建不起来时不能隐藏——否则窗口没了、图标也没有，程序等于消失。
    fn send_to_tray(&mut self, ctx: &egui::Context) -> bool {
        if !tray::hide_to_tray() {
            self.toast("系统托盘不可用，无法隐藏");
            return false;
        }
        self.save_ui_state();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.toast("已隐藏到系统托盘，右键图标可恢复");
        true
    }

    /// 记录窗口几何 / 最大化状态（只在内存里，退出时统一落盘）。
    fn track_viewport(&mut self, ctx: &egui::Context) {
        let (rect, maximized) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.outer_rect.or(vp.inner_rect), vp.maximized.unwrap_or(false))
        });
        self.ui_state.maximized = maximized;
        if let Some(r) = rect {
            // 最大化时不记几何：否则下次「还原」会还原成最大化时的尺寸，
            // 与 Python 的 `setGeometry` + `showMaximized` 组合行为一致。
            if !maximized {
                let g = [
                    r.min.x.round() as i32,
                    r.min.y.round() as i32,
                    r.width().round() as i32,
                    r.height().round() as i32,
                ];
                self.ui_state.geometry = Some(g);
            }
        }
        self.ui_state.top_tab = match self.top {
            TopTab::Control => 0,
            TopTab::Wall => 1,
            TopTab::About => 2,
        };
    }

    /// 落盘界面状态。退出/隐藏到托盘时调用。
    ///
    /// 直接写，不做「没变就跳过」的优化：这个函数一局只跑一两次（关闭/隐藏），
    /// 为一个不到 200 字节的 JSON 省一次磁盘 IO 不值得引入判断逻辑——
    /// 那种优化最容易变成「某天标签存不下来」的隐蔽 bug。
    fn save_ui_state(&mut self) {
        ui_state::save(&self.ui_state);
        self.geometry_written = self.ui_state.geometry;
    }
}

impl eframe::App for AppUi {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 界面心跳：锁看护的看门狗靠它判断主线程是否还活着。
        crate::util::lockwatch::ui_beat();

        // 界面要持续刷新：进度条/预览/状态都要动
        ctx.request_repaint_after(std::time::Duration::from_millis(120));

        // 托盘动作（显示 / 退出）。菜单事件是全局队列，必须每帧抽干。
        self.poll_tray(ctx);

        // 点右上角关闭 → 真正退出（**不是**隐藏到托盘）。
        // 依据 Python `closeEvent`（`MSU2_MINI_V2.py:14910`）：它存好状态后直接
        // `event.accept()`，只有状态栏的「隐藏」按钮与 `--hide` 启动参数才进托盘。
        // 不做「关闭即最小化到托盘」，否则用户点了 × 却关不掉，会以为程序卡死。
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_ui_state();
        }

        // 窗口几何/最大化/标签变化时记下来（退出时才真正写盘，见 `save_ui_state`）
        self.track_viewport(ctx);

        // API/Webhook 的端口与开关变了要重启服务（幂等：没变就什么都不做）。
        // 放在帧循环里而不是 store 回调里，是因为启动/停止要拿端口，不能占用写盘线程。
        crate::api::sync();

        self.sync_draft();

        egui::TopBottomPanel::top("top_tabs").show(ctx, |ui| {
            ui.horizontal(|ui| {
                // 这里**不再重复画标题和版本号**：窗口标题栏已经是
                // 「USB副屏工具 v3.1.0」了（见 `app::mod::build_native_options`），
                // 面板里再写一遍等于一行里同样的字出现两次，还白占一百多像素，
                // 窄窗口时正好把右边的时间挤没。这里只放切换标签。
                for (tab, name) in [
                    (TopTab::Control, "中控"),
                    (TopTab::Wall, "电视墙"),
                    (TopTab::About, "关于"),
                ] {
                    if ui.selectable_label(self.top == tab, name).clicked() {
                        self.top = tab;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.toast.is_empty() && time_fmt::mono_secs() < self.toast_until {
                        ui.label(RichText::new(&self.toast).color(Color32::from_rgb(0, 160, 0)));
                    }
                });
            });
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let devs = runtime::table().sorted();
                let status = self.device().map(|d| d.status_line()).unwrap_or_default();

                // 底栏必须**先给左右两边分配好宽度**再画，
                // 不能用「先画左边、再把右边塞进剩余空间」的顺序：
                //   · 先左后右 → 左边那句「画面刷新正常（1.0 秒前）」会撑满整行，
                //     右边的时钟和帧率被挤出可视区（第一版截图就是这样）；
                //   · 先右后左 → 右边块拿走全部剩余宽度，左边连「设备 2 个」都挤成 0 宽看不见。
                // 所以按「右侧预留固定宽度、左边用剩下的」显式分配。
                const RIGHT_RESERVE: f32 = 170.0;
                let left_w = (ui.available_width() - RIGHT_RESERVE).max(120.0);

                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, ui.available_height()),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(format!("设备 {} 个", devs.len()));
                        ui.separator();
                        if !status.is_empty() {
                            ui.add(egui::Label::new(status.clone()).truncate())
                                .on_hover_text(status.clone());
                        }
                        // 状态栏「隐藏」按钮（对应 Python `hide_btn`，`MSU2_MINI_V2.py:10609`）
                        if tray::available() {
                            if ui.small_button("隐藏到托盘").clicked() {
                                self.send_to_tray(ctx);
                            }
                        } else {
                            ui.add_enabled(false, egui::Button::new("隐藏到托盘").small())
                                .on_hover_text("系统托盘不可用（缺图标或外壳异常）");
                        }
                    },
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{} 帧", self.fps_now()));
                    ui.separator();
                    ui.label(time_fmt::now_hms());
                });
            });
        });

        match self.top {
            TopTab::Control => self.draw_control(ctx),
            TopTab::Wall => self.draw_wall(ctx),
            TopTab::About => self.draw_about(ctx),
        }

        if self.show_preview_big {
            self.draw_preview_window(ctx);
        }
        // 自定义显示内容：改动即时落盘并同步到每一屏（规则 3）。
        if self.custom.show(ctx, &mut self.draft) {
            self.commit_draft();
        }
        // 显示墙设置：独立文件，改了立即原子写盘。
        let n_devs = runtime::table().sorted().len();
        if self.wall_dialog.show(ctx, &mut self.wall, n_devs) {
            if let Err(e) = self.wall.save() {
                self.toast(format!("显示墙设置保存失败：{e}"));
            }
        }
        // 配色「存为新方案」弹窗（配色方案管理的一部分）。
        if super::scheme_ui::dialog_window(ctx, &mut self.settings.scheme, &mut self.draft) {
            self.commit_draft();
        }
    }
}

impl AppUi {
    fn fps_now(&mut self) -> String {
        // mono_secs 返回秒，所以 dt 就是「两帧之间过了多少秒」，
        // 帧率 = 1 / dt（之前写成 1000 / dt，于是 8 帧/秒被显示成 9542.6）。
        let now = time_fmt::mono_secs();
        let dt = now - self.fps_last;
        if dt > 0.0 {
            self.fps_hist.push_back(dt);
            if self.fps_hist.len() > 32 {
                self.fps_hist.pop_front();
            }
        }
        self.fps_last = now;
        if self.fps_hist.is_empty() {
            "--".to_string()
        } else {
            let avg = self.fps_hist.iter().sum::<f64>() / self.fps_hist.len() as f64;
            if avg > 0.0 && avg < 10.0 {
                format!("{:.1}", 1.0 / avg)
            } else {
                "--".to_string()
            }
        }
    }

    // ------------------------------------------------------------ 中控

    fn draw_control(&mut self, ctx: &egui::Context) {
        let devs = runtime::table().sorted();
        if devs.is_empty() {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label("正在扫描设备…请确认 USB 副屏已插好");
                });
            });
            return;
        }

        // 左侧设备列表
        egui::SidePanel::left("dev_list")
            .resizable(true)
            .default_width(180.0)
            .width_range(140.0..=320.0)
            .show(ctx, |ui| {
                ui.heading("设备");
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for d in devs.iter() {
                        let rt = d.rt();
                        let label = format!(
                            "{} {}",
                            // 必须从已持有的 `rt` 里读名字：`d.name()` 内部会再锁同一把
                            // `Mutex`（`std::sync::Mutex` 不可重入），在这里调用会自锁。
                            rt.device_name,
                            if rt.device_state == 1 { "●" } else { "○" }
                        );
                        let color = if rt.device_state == 1 {
                            Color32::from_rgb(0, 170, 0)
                        } else {
                            Color32::GRAY
                        };
                        drop(rt);
                        if ui
                            .selectable_label(self.selected == d.index, RichText::new(label).color(color))
                            .clicked()
                        {
                            self.selected = d.index;
                            runtime::set_current(d.clone());
                        }
                    }
                });
                ui.separator();
                if ui.button("重新扫描").clicked() {
                    // 逐个设备复位绘图缓存：柱状图数据、静态页指纹，
                    // 等价 Python 的 `init_arrays()` 全套。
                    for d in runtime::table().sorted() {
                        device::discovery::init_arrays(&d);
                    }
                    self.toast("已复位各屏绘图缓存");
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (tab, name) in [
                    (ScreenTab::Main, "主控"),
                    (ScreenTab::Settings, "设置"),
                    (ScreenTab::Info, "设备信息"),
                ] {
                    if ui.selectable_label(self.screen_tab == tab, name).clicked() {
                        self.screen_tab = tab;
                    }
                }
            });
            ui.separator();
            match self.screen_tab {
                ScreenTab::Main => self.draw_main(ui),
                ScreenTab::Settings => {
                    let mut d = std::mem::take(&mut self.draft);
                    let changed = settings::draw(ui, &mut d, &mut self.settings);
                    self.draft = d;
                    if changed {
                        self.page_pick = self.draft.state_machine;
                        // 同步到所有设备（多屏共享同一份全局设置）
                        for dev in runtime::table().sorted() {
                            dev.sync_config_from_store();
                        }
                    }
                }
                ScreenTab::Info => self.draw_info(ui),
            }
        });
    }

    fn draw_main(&mut self, ui: &mut Ui) {
        let Some(dev) = self.device() else {
            ui.label("没有设备");
            return;
        };

        ui.horizontal(|ui| {
            ui.label(RichText::new("页面").strong());
            let cur = dev.rt().state_machine;
            self.page_pick = cur;
            egui::ComboBox::from_id_salt("page_pick")
                .selected_text(config::page_name(cur, self.draft.english()))
                .show_ui(ui, |ui| {
                    for id in crate::pages::all_page_ids() {
                        ui.selectable_value(
                            &mut self.page_pick,
                            id,
                            config::page_name(id, self.draft.english()),
                        );
                    }
                });
            if ui
                .button("自定义显示…")
                .on_hover_text("编辑自定义显示内容（传感器选择、MiniMark 模板、实时预览）")
                .clicked()
            {
                self.custom.open();
            }
            if self.page_pick != cur {
                dev.set_page(self.page_pick);
                {
                    let mut rt = dev.rt();
                    rt.config.state_machine = self.page_pick;
                    rt.state_change = 1;
                    rt.static_fp = None;
                }
                // 页面是每屏独立的状态：写回本屏的配置文件并唤醒渲染线程。
                dev.persist_config();
                dev.sleep_wake();
                self.draft.state_machine = self.page_pick;
            }
            ui.separator();
            if ui.button("上一页").clicked() {
                prev_page(&dev);
            }
            if ui.button("下一页").clicked() {
                next_page(&dev);
            }
            if ui.button("切换方向").clicked() {
                device::keypoll::lcd_change(&dev);
            }
            ui.separator();
            let mut black = false;
            if ui.button("清屏").clicked() {
                black = true;
            }
            if black {
                let (w, h) = {
                    let rt = dev.rt();
                    device::lcd::effective_lcd_size(&rt.config.lcd_size, &rt.lcd_size_detected)
                };
                device::lcd::lcd_color_set(&dev, 0, 0, w, h, (0, 0, 0));
            }
        });

        ui.add_space(6.0);
        // 主控页文字颜色：色块 + R/G/B 滑条 + 48 项预设 + 配色方案候选 / 存为新方案。
        if super::scheme_ui::main_color_panel(ui, &mut self.draft, &mut self.settings.scheme) {
            self.commit_draft();
        }
        ui.separator();
        ui.horizontal_top(|ui| {
            // 预览
            //
            // 宽度写死：预览图本身是固定 320x160，但下面那行说明文字是活的
            // （「160x80 · 最近刷新 未连接」↔「… 12.3 帧」），不锁宽度的话
            // 左栏宽度会跟着文字长短跳，右边状态栏随之左右移动，
            // 看起来就是「一会大一会小」。这里把左右两栏都定宽。
            ui.vertical(|ui| {
                ui.set_min_width(PREVIEW_COL_W);
                ui.set_max_width(PREVIEW_COL_W);
                self.preview.widget(ui, &dev);
                ui.horizontal(|ui| {
                    let mut prev = self.draft.preview_enabled != 0;
                    if ui.checkbox(&mut prev, "实时预览").changed() {
                        self.draft.preview_enabled = if prev { 1 } else { 0 };
                        self.commit_draft();
                    }
                    if ui.button("放大").clicked() {
                        self.show_preview_big = true;
                    }
                });
            });

            ui.separator();

            // 状态指标
            ui.vertical(|ui| {
                ui.set_min_width(STATUS_COL_W);
                ui.set_max_width(STATUS_COL_W);
                ui.label(RichText::new("连接状态").strong());
                let (state, port, fw, sn, name) = {
                    let rt = dev.rt();
                    (
                        rt.device_state,
                        rt.com_port.clone(),
                        rt.firmware_version,
                        rt.serial_number.clone(),
                        rt.device_name.clone(),
                    )
                };
                grid_kv(ui, "名称", &name);
                grid_kv(ui, "串口", if port.is_empty() { "（未分配）" } else { &port });
                grid_kv(ui, "状态", if state == 1 { "已连接" } else { "未连接" });
                grid_kv(ui, "固件", &format!("v{fw}"));
                grid_kv(ui, "序列号", if sn.is_empty() { "—" } else { &sn });
                grid_kv(ui, "画面", &dev.status_line());
                // 本屏自己的方向与竖屏朝向（每屏独立，不跟全局草稿走）。
                let (dir_name, dir_now, is_portrait, flip) = {
                    let rt = dev.rt();
                    let name = config::LCD_STATE_MESSAGE_CN
                        .get(rt.config.lcd_change.rem_euclid(config::LCD_STATE_MESSAGE_CN.len() as i32) as usize)
                        .copied()
                        .unwrap_or("正常");
                    (
                        name,
                        rt.lcd_change_now,
                        crate::pages::portrait_layout::page_vertical(
                            rt.state_machine,
                            rt.config.portrait_layout,
                        ),
                        rt.config.portrait_flip,
                    )
                };
                let dir_text = if is_portrait {
                    format!(
                        "{dir_name} · 竖屏页{}",
                        if flip != 0 { "翻转180°" } else { "正立" }
                    )
                } else {
                    format!("{dir_name}（当前方向码 {dir_now}）")
                };
                grid_kv(ui, "方向", &dir_text);
                if is_portrait {
                    // 朝向是每屏独立状态：这里直接改当前选中屏自己的运行配置。
                    let mut flip_now = flip != 0;
                    if ui
                        .checkbox(&mut flip_now, "竖屏整体翻转 180°")
                        .on_hover_text("竖屏页面上下、左右互换；「切换方向」按钮会自动翻转本项")
                        .changed()
                    {
                        {
                            let mut rt = dev.rt();
                            rt.config.portrait_flip = if flip_now { 1 } else { 0 };
                            rt.state_change = 1;
                            rt.static_fp = None;
                        }
                        dev.persist_config();
                        dev.sleep_wake();
                    }
                }

                ui.add_space(8.0);
                ui.label(RichText::new("刷新进度").strong());
                // 进度条表示「画面新鲜度」：刚刷新完是满格，越接近停滞阈值越空。
                // `dev.power_factor()` 内部要再锁一次 `rt`，必须在 guard 作用域外取，
                // 否则同一线程重入同一把不可重入的 `Mutex` 会死锁。
                let limit = 20.0 * dev.power_factor();
                let connected = dev.is_connected();
                let age = {
                    let rt = dev.rt();
                    if rt.last_frame_ok_time > 0.0 {
                        // 两边都是秒，直接相减即得「多少秒前刷新过」。
                        Some(time_fmt::mono_secs() - rt.last_frame_ok_time)
                    } else {
                        None
                    }
                };
                // 未连接 / 还没刷新过时不能用一个假数字（之前写 999.0，界面就显示
                // 「999.0s 前刷新」并且进度条还是满的，语义正好反了）。
                let (p, text) = match age {
                    Some(a) => {
                        let frac = (a / limit).clamp(0.0, 1.0);
                        (1.0 - frac, format!("{a:.1}s 前刷新"))
                    }
                    None if !connected => (0.0, "未连接，无法刷新".to_string()),
                    None => (0.0, "等待首帧".to_string()),
                };
                let bar = egui::ProgressBar::new(p as f32)
                    .desired_width(220.0)
                    .text(text);
                ui.add(bar);

                let mut pm = self.draft.power_mode;
                ui.horizontal(|ui| {
                    ui.label("能效");
                    for i in 0..=5 {
                        if ui.selectable_label(pm == i, i.to_string()).clicked() {
                            pm = i;
                        }
                    }
                });
                if pm != self.draft.power_mode {
                    self.draft.power_mode = pm;
                    self.commit_draft();
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("重连").clicked() {
                        // 没有「原地重连」这种操作：串口占着就必须先关掉，
                        // 让 daemon 下一轮扫描重新握手（等价 Python 里把设备
                        // 置为未连接后等 daemon_task 扫回来）。
                        dev.disconnect();
                        self.toast("已断开，正在等待自动重连");
                    }
                    if ui.button("断开").clicked() {
                        dev.disconnect();
                        self.toast("已断开");
                    }
                });
            });
        });

        self.burn.draw(ui, &dev);
    }

    fn draw_preview_window(&mut self, ctx: &egui::Context) {
        let dev = self.device();
        self.preview
            .window(ctx, &mut self.show_preview_big, dev.as_ref());
    }

    // ------------------------------------------------------------ 电视墙

    fn draw_wall(&mut self, ctx: &egui::Context) {
        let mut open_settings = false;
        let mut clicked: Option<usize> = None;
        let wall = &self.wall;
        let preview = &mut self.preview;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("显示墙");
                if ui.button("显示墙设置").clicked() {
                    open_settings = true;
                }
                if !wall.show_live {
                    ui.weak("实时内容已关闭");
                }
            });
            clicked = super::wall_view::show(ui, wall, preview);
        });
        if open_settings {
            self.wall_dialog.open();
        }
        // 点格子后同步选中状态，切回「中控」时左栏高亮的就是刚刚点的那一屏。
        if let Some(idx) = clicked {
            self.selected = idx;
        }
    }

    // ------------------------------------------------------------ 关于

    fn draw_about(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(8.0);
                ui.heading(format!("{}  v{}", config::PROGRAM_TITLE, config::PROGRAM_VERSION));
                ui.label(format!("作者：{}　许可：{}", config::PROGRAM_AUTHOR, config::PROGRAM_LICENSE));
                ui.label(format!("构建：{}", config::PROGRAM_BUILD_DATE));
                ui.hyperlink_to("项目主页", config::PROGRAM_GITHUB);
                ui.separator();
                ui.label("Rust 重写版：界面用 egui，图像用自研 RGB565 画布 + fontdue 排版，");
                ui.label("串口协议与 Python 版逐字节一致（115200-8N1，6 字节命令帧）。");
                ui.separator();
                ui.label(RichText::new("运行环境").strong());
                grid_kv(ui, "程序目录", &crate::util::paths::base_dir().display().to_string());
                grid_kv(ui, "配置文件", &store::active_path().display().to_string());
                if let Some(p) = crate::util::log::path() {
                    grid_kv(ui, "日志", &p.display().to_string());
                }
                grid_kv(ui, "界面字体", &super::fonts::describe());
                grid_kv(
                    ui,
                    "程序图标",
                    &super::icon::icon_path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "（未找到）".to_string()),
                );
                ui.separator();
                ui.label(RichText::new("页面清单").strong());
                for id in crate::pages::all_page_ids() {
                    ui.label(format!(
                        "{:>3}. {}",
                        id,
                        config::page_name(id, self.draft.english())
                    ));
                }
                ui.separator();
                ui.label(RichText::new("快捷键").strong());
                ui.label("设备触摸键：短按 / 双击 / 长按（动作在「设置 → 按键」里绑定）");
                ui.label("命令行：--page <名称|ID>　--com COM3　--allow-multiple");
            });
        });
    }

    // ------------------------------------------------------------ 设备信息

    fn draw_info(&mut self, ui: &mut Ui) {
        let Some(dev) = self.device() else {
            ui.label("没有设备");
            return;
        };
        let mut refresh_clicked = false;
        ui.horizontal(|ui| {
            for (t, n) in [
                (InfoTab::Connect, "连接信息"),
                (InfoTab::Sfr, "SFR寄存器"),
                (InfoTab::FlashChip, "Flash芯片"),
                (InfoTab::FlashPart, "Flash分区"),
                (InfoTab::System, "系统信息"),
            ] {
                if ui.selectable_label(self.info_tab == t, n).clicked() {
                    self.info_tab = t;
                }
            }
            if ui
                .button("刷新")
                .on_hover_text("重新读取当前页的设备信息")
                .clicked()
            {
                refresh_clicked = true;
            }
        });
        ui.separator();
        if refresh_clicked {
            match self.info_tab {
                InfoTab::Sfr => self.sfr.refresh(&dev),
                _ => {
                    crate::hwmon::monitor().refresh();
                    self.toast("已刷新设备信息");
                }
            }
        }

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            match self.info_tab {
                InfoTab::Connect => {
                    let info = { dev.rt().usb_info.clone() };
                    grid_kv(ui, "设备名", &dev.name());
                    let rt = dev.rt();
                    grid_kv(ui, "串口", &rt.com_port);
                    grid_kv(ui, "固件版本", &rt.firmware_version.to_string());
                    grid_kv(ui, "序列号", &rt.serial_number);
                    // 走统一入口：手动值优先、否则用握手上报值、都没有才是默认 160x80。
                    // 顺带把来源标出来，否则用户分不清「现在这个尺寸是哪儿来的」。
                    let (lcd_w, lcd_h) =
                        device::lcd::effective_lcd_size(&rt.config.lcd_size, &rt.lcd_size_detected);
                    let lcd_src = if !rt.config.lcd_size.trim().is_empty() {
                        "手动"
                    } else if !rt.lcd_size_detected.trim().is_empty() {
                        "检测"
                    } else {
                        "默认"
                    };
                    grid_kv(ui, "LCD", &format!("{lcd_w}x{lcd_h}（{lcd_src}）"));
                    grid_kv(ui, "状态变更计数", &rt.state_change.to_string());
                    grid_kv(ui, "帧重发", &rt.frame_resend_count.to_string());
                    grid_kv(ui, "静默期违规", &rt.serial_quiet_violations.to_string());
                    grid_kv(ui, "通信异常", &rt.comm_fail_count.to_string());
                    grid_kv(ui, "渲染异常", &rt.render_error_count.to_string());
                    let conn = rt.connected_time;
                    drop(rt);
                    if conn > 0.0 {
                        // 两个时间戳都是秒，相减就是秒数；再除 1000 会把
                        // 「已连接 3 分钟」显示成「0 秒」。
                        let secs = time_fmt::mono_secs() - conn;
                        grid_kv(ui, "已连接", &time_fmt::hms_from_seconds(secs as i64));
                    }
                    ui.separator();
                    ui.label(RichText::new("USB 信息").strong());
                    if info.is_empty() {
                        ui.weak("（握手未返回端口详情）");
                    } else {
                        for (k, v) in info.iter() {
                            grid_kv(ui, k, v);
                        }
                    }
                }
                InfoTab::Sfr => {
                    self.sfr.draw(ui, &dev);
                }
                InfoTab::FlashChip => {
                    grid_kv(ui, "型号", "P25D80");
                    grid_kv(ui, "容量", "1024 KB");
                    grid_kv(ui, "页大小", "256 B");
                    grid_kv(ui, "总页数", "4096");
                    ui.separator();
                    ui.weak("Flash 烧录需在真机上执行；本界面只读展示分区信息。");
                }
                InfoTab::FlashPart => {
                    egui::Grid::new("flash_part").num_columns(4).spacing([12.0, 3.0]).show(
                        ui,
                        |ui| {
                            ui.label(RichText::new("分区").strong());
                            ui.label(RichText::new("起始页").strong());
                            ui.label(RichText::new("页数").strong());
                            ui.label(RichText::new("用途").strong());
                            ui.end_row();
                            for p in device::flash::PARTITIONS {
                                ui.label(p.name);
                                ui.label(p.start_page.to_string());
                                ui.label(p.pages.to_string());
                                ui.label(p.note);
                                ui.end_row();
                            }
                        },
                    );
                }
                InfoTab::System => {
                    let mut sys = crate::hwmon::sys_refresh::shared();
                    sys.refresh_memory();
                    sys.refresh_cpu_usage();
                    grid_kv(ui, "CPU 使用率", &format!("{:.1}%", sys.global_cpu_usage()));
                    let (total, used) = (sys.total_memory(), sys.used_memory());
                    if total > 0 {
                        grid_kv(
                            ui,
                            "内存",
                            &format!(
                                "{:.1} / {:.1} GB（{:.0}%）",
                                used as f64 / 1073741824.0,
                                total as f64 / 1073741824.0,
                                used as f64 / total as f64 * 100.0
                            ),
                        );
                    }
                    grid_kv(ui, "OS", &std::env::consts::OS);
                    grid_kv(ui, "架构", &std::env::consts::ARCH);
                    if let Some((sent, recv)) = Some(crate::hwmon::sys_refresh::net_totals()) {
                        grid_kv(ui, "网络累计发", &crate::hwmon::sizeof_fmt(sent as f64, "B", 1024.0));
                        grid_kv(ui, "网络累计收", &crate::hwmon::sizeof_fmt(recv as f64, "B", 1024.0));
                    }
                    drop(sys);
                    ui.separator();
                    ui.label(RichText::new("串口").strong());
                    // 串口列表 5 秒过期一次（单位秒，不是 5000 毫秒）。
                    if self.ports.is_empty() || time_fmt::mono_secs() - self.ports_at > 5.0 {
                        self.ports = crate::protocol::transport::list_ports();
                        self.ports_at = time_fmt::mono_secs();
                    }
                    if self.ports.is_empty() {
                        ui.weak("（没有串口）");
                    } else {
                        for (name, desc, sn) in self.ports.clone() {
                            ui.label(format!("{name}  {desc}  {sn}"));
                        }
                    }
                }
            }
        });
    }
}

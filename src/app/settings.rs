//! 设置界面：与 Python 版 PySide6 的分栏一一对应，但用 egui 立即模式重画。
//!
//! 设计要点：
//! 1. **实时保存**——任何控件改动后立刻 `store::update()`（内部 5 秒防抖落盘），
//!    没有「保存」按钮，符合「设置改了就生效、重启不丢」的要求。
//! 2. **草稿 + 回写**——界面拿的是 `Config` 的克隆副本，改完再整体写回 store，
//!    这样渲染线程不会读到「改了一半」的配置。
//! 3. 分栏与 Python 完全一致（通用/自动化/按键/页面内容/配色方案/监控显示/
//!    屏幕镜像/API接入/Webhook/数据管理），便于老用户迁移。

use eframe::egui::{self, Ui};

use crate::config::{self, color, store, Config};

/// 设置分栏。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Automation,
    Keys,
    PageContent,
    Colors,
    Monitor,
    Mirror,
    Api,
    Webhook,
    Data,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 10] = [
        SettingsTab::General,
        SettingsTab::Automation,
        SettingsTab::Keys,
        SettingsTab::PageContent,
        SettingsTab::Colors,
        SettingsTab::Monitor,
        SettingsTab::Mirror,
        SettingsTab::Api,
        SettingsTab::Webhook,
        SettingsTab::Data,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SettingsTab::General => "通用",
            SettingsTab::Automation => "自动化",
            SettingsTab::Keys => "按键",
            SettingsTab::PageContent => "页面内容",
            SettingsTab::Colors => "配色方案",
            SettingsTab::Monitor => "监控显示",
            SettingsTab::Mirror => "屏幕镜像",
            SettingsTab::Api => "API接入",
            SettingsTab::Webhook => "Webhook",
            SettingsTab::Data => "数据管理",
        }
    }
}

/// 设置界面的跨帧状态。
#[derive(Debug, Default)]
pub struct SettingsState {
    pub tab: SettingsTab,
    pub message: String,
    pub message_time: f64,
    pub export_path: String,
    /// 配色方案/色块选色状态（见 `scheme_ui`）。
    pub scheme: super::scheme_ui::SchemeState,
}

impl Default for SettingsTab {
    fn default() -> Self {
        SettingsTab::General
    }
}

/// 画整个设置区。返回 `true` 表示配置被改动过（已写回 store）。
pub fn draw(ui: &mut Ui, cfg: &mut Config, st: &mut SettingsState) -> bool {
    let mut changed = false;

    ui.horizontal_wrapped(|ui| {
        for tab in SettingsTab::ALL {
            if ui.selectable_label(st.tab == tab, tab.title()).clicked() {
                st.tab = tab;
            }
        }
    });
    ui.separator();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            match st.tab {
                SettingsTab::General => {
                    // 开机自启不能只改配置：配置里写 1 但注册表没写，重启后不会起来，
                    // 用户看到的是「开关是开的，但它没自启」。所以这里就地落注册表，
                    // 失败就把配置改回去（对齐 Python `_chg_auto_start` 的 blockSignals 回滚）。
                    let before = cfg.auto_start;
                    let ch = general(ui, cfg);
                    if cfg.auto_start != before {
                        match crate::util::autostart::apply(cfg.auto_start) {
                            Ok(()) => {
                                say(
                                    st,
                                    if cfg.auto_start != 0 {
                                        "开机自启动已开启"
                                    } else {
                                        "开机自启动已关闭"
                                    },
                                );
                                changed |= ch;
                            }
                            Err(e) => {
                                cfg.auto_start = before;
                                say(st, &format!("开机自启动设置失败：{e}"));
                            }
                        }
                    } else {
                        changed |= ch;
                    }
                }
                SettingsTab::Automation => changed |= automation(ui, cfg),
                SettingsTab::Keys => changed |= keys(ui, cfg),
                SettingsTab::PageContent => changed |= page_content(ui, cfg, &mut st.scheme),
                SettingsTab::Colors => changed |= colors(ui, cfg, &mut st.scheme),
                SettingsTab::Monitor => changed |= monitor(ui, cfg, &mut st.scheme),
                SettingsTab::Mirror => changed |= mirror(ui, cfg),
                SettingsTab::Api => changed |= api(ui, cfg),
                SettingsTab::Webhook => changed |= webhook(ui, cfg),
                SettingsTab::Data => changed |= data(ui, cfg, st),
            }
        });

    if changed {
        cfg.sanitize();
        commit(cfg);
    }
    changed
}

/// 把草稿写回全局配置（走防抖保存，实时生效）。
pub fn commit(cfg: &Config) {
    let snap = cfg.clone();
    store::update(move |c| *c = snap);
}

/// 把所有已连接屏幕的竖屏朝向兜底开关写成同一个值，并立即落盘生效。
///
/// 有些批次的显示屏焊接方向与默认相反（USB 接口朝下时实物画面可能上下颠倒），
/// 这是「设置 → 通用」里的全局兜底；单屏仍可在主控右栏单独旋转 180°。
fn apply_portrait_flip_all(flip: bool) {
    let v = if flip { 1 } else { 0 };
    for d in crate::device::runtime::table().sorted() {
        {
            let mut rt = d.rt();
            rt.config.portrait_flip = v;
            rt.state_change = 1;
            rt.static_fp = None;
        }
        d.persist_config();
        d.sleep_wake();
    }
    crate::util::log::info(&format!(
        "设置：竖屏页面整体翻转 180° → {}（已应用到 {} 个屏幕并保存）",
        if v != 0 { "反向" } else { "正向" },
        crate::device::runtime::table().sorted().len()
    ));
}

// ---------------------------------------------------------------- 通用

fn general(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.heading("通用");
    ch |= combo(
        ui,
        "界面语言",
        &mut cfg.language,
        &["中文", "English"],
        "影响页面名称与部分界面文字",
    );
    ch |= int_slider(ui, "采集帧率 (fps)", &mut cfg.fps_var, 1, 60, "屏幕镜像 / 相机 / 相册的采集取帧上限，越高越流畅也越费电");
    ch |= int_row(
        ui,
        "屏幕刷新间隔 (毫秒)",
        &mut cfg.refresh_interval_ms,
        50,
        5000,
        "流量 / 磁盘等实时图表页面的目标刷新间隔；越小越快越费电（默认 200）。整帧经串口发送的实际耗时超过它时，以串口带宽为准",
    );
    ch |= bool_row(ui, "开机自启", &mut cfg.auto_start, "写入 HKCU 的 Run 项，登录后自动运行");
    ch |= int_row(ui, "息屏超时 (秒)", &mut cfg.screen_off_timeout, 0, 86400, "0 表示永不息屏");
    ch |= bool_row(ui, "画面预览", &mut cfg.preview_enabled, "在电脑上显示屏幕当前内容（多占一点内存）");
    ui.label(egui::RichText::new("页面选择（横屏 / 竖屏）").strong());
    ui.weak(
        "横屏 28 页 + 竖屏 28 页两套独立页面，页面名称分别带「（横屏）」「（竖屏）」后缀；\n\
         在中控页「页面」下拉框里直接选任意一页即可切换本屏当前页面（每屏独立、实时生效并保存，\n\
         下一页/上一页与按键翻页只在当前这一套内循环）。不再需要旧版「竖屏页面布局」开关。",
    );
    ui.horizontal(|ui| {
        ui.label("能效等级");
        let mut lv = cfg.power_mode;
        for i in 0..=5 {
            if ui.selectable_label(lv == i, i.to_string()).clicked() {
                lv = i;
            }
        }
        if lv != cfg.power_mode {
            cfg.power_mode = lv;
            ch = true;
        }
        ui.weak("0 = 关闭；1 级最省电（帧率降到 1/4）");
    });
    ch |= bool_row(ui, "防烧屏偏移", &mut cfg.anti_burn, "每 30 秒把画面整体偏移 1~2 像素，避免长时间静止烧出残影");
    ui.separator();
    ui.label(egui::RichText::new("屏幕").strong());
    // 选项表与 Python `lcd_size_options` 逐字对齐；「自动检测」这一项是 Rust 侧新增，
    // 配的是空字符串 —— 配置为空才代表「跟随设备」，也才有机会回到自动状态。
    let mut lcd_sel = if cfg.lcd_size.trim().is_empty() {
        crate::device::lcd::LCD_SIZE_OPTIONS[0].to_string()
    } else {
        cfg.lcd_size.clone()
    };
    if combo(
        ui,
        "LCD 分辨率",
        &mut lcd_sel,
        &crate::device::lcd::LCD_SIZE_OPTIONS,
        "「自动检测」按握手上报的分辨率渲染；选了具体型号就不再检测",
    ) {
        cfg.lcd_size = if lcd_sel == crate::device::lcd::LCD_SIZE_OPTIONS[0] {
            String::new()
        } else {
            lcd_sel
        };
        ch = true;
    }
    ui.separator();
    ui.label(egui::RichText::new("竖屏页面朝向（兜底）").strong());
    // 各批次显示屏焊接方向可能相反（USB 接口在下方时实物画面也未必正立）。
    // 这里显示「所有已连接屏幕是否都已翻转」；勾选/取消会把全部屏幕写成同一个
    // 值并立即保存，新接入的屏幕沿用全局配置里的默认值。
    let mut flip_all: i32 = {
        let devs = crate::device::runtime::table().sorted();
        if devs.is_empty() {
            cfg.portrait_flip
        } else if devs.iter().all(|d| d.rt().config.portrait_flip != 0) {
            1
        } else {
            0
        }
    };
    if bool_row(
        ui,
        "竖屏页面整体翻转 180°（对所有屏幕生效）",
        &mut flip_all,
        "厂家焊接方向相反时勾选：实物画面转正，与程序里的正立预览一致；只对竖屏一套页面生效（ID 28..55，名称带「（竖屏）」），横屏页不受影响，实时生效并保存。\
         单屏微调：主控页右栏「竖屏整体翻转 180°」复选框，或在竖屏页按「切换方向」键（只翻转该屏 180°）",
    ) {
        cfg.portrait_flip = if flip_all != 0 { 1 } else { 0 };
        apply_portrait_flip_all(flip_all != 0);
        ch = true;
    }
    ui.separator();
    ui.label(egui::RichText::new(format!(
        "{} v{}  ·  {}  ·  {}",
        config::PROGRAM_TITLE,
        config::PROGRAM_VERSION,
        config::PROGRAM_AUTHOR,
        config::PROGRAM_LICENSE
    )));
    ch
}

// ---------------------------------------------------------------- 自动化

fn automation(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.heading("自动化");
    ch |= bool_row(ui, "自动轮播页面", &mut cfg.page_cycle_enable, "按下面的间隔自动翻页");
    ch |= int_row(ui, "轮播间隔 (秒)", &mut cfg.page_cycle_interval, 1, 86400, "");
    ui.separator();
    ui.label(egui::RichText::new("动图（GIF）").strong());
    ch |= f64_row(ui, "帧间隔 (秒)", &mut cfg.photo_interval_var, 0.0, 60.0, "每帧停留多久");
    ch |= int_row(ui, "重复次数", &mut cfg.second_times, 0, 100, "同一帧重复推几次（0 = 不重复）");
    ui.separator();
    ui.label(egui::RichText::new("番茄钟").strong());
    ch |= int_row(ui, "计时分钟", &mut cfg.timer_minutes, 1, 1440, "");
    ui.separator();
    ui.label(egui::RichText::new("网络延迟").strong());
    ch |= text_row(ui, "ping 目标", &mut cfg.ping_host, "IP 或域名，短按/长按可切换状态");
    ch
}

// ---------------------------------------------------------------- 按键

fn keys(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.heading("按键");
    ui.label("屏幕下方只有一个触摸键：短按 / 双击 / 长按可以分别绑定动作。");
    ui.add_space(4.0);
    let actions: Vec<&str> = config::KEY_ACTIONS.to_vec();
    ch |= combo(ui, "短按", &mut cfg.key_single, &actions, "");
    ch |= combo(ui, "双击", &mut cfg.key_double, &actions, "");
    ch |= combo(ui, "长按", &mut cfg.key_long, &actions, "");
    ui.separator();
    ui.weak("番茄钟页面下：短按暂停/继续，双击重置计时（与 Python 版一致）。");
    ch
}

// ---------------------------------------------------------------- 页面内容

fn page_content(ui: &mut Ui, cfg: &mut Config, st: &mut super::scheme_ui::SchemeState) -> bool {
    let pal = st.palette(cfg);
    let cf = |ui: &mut Ui, label: &str, v: &mut String, pal: &[String]| {
        super::scheme_ui::color_field(ui, label, v, pal, true)
    };
    let mut ch = false;
    ui.heading("页面内容");

    ui.label(egui::RichText::new("文字跑马灯").strong());
    ch |= text_row(ui, "文字", &mut cfg.marquee_text, "");
    ch |= int_row(ui, "字号", &mut cfg.marquee_font_size, 8, 72, "");
    ch |= int_row(ui, "速度 (像素/帧)", &mut cfg.marquee_speed, 1, 40, "");
    ch |= cf(ui, "文字颜色", &mut cfg.marquee_color, &pal);
    ch |= cf(ui, "背景颜色", &mut cfg.marquee_bg_color, &pal);

    ui.separator();
    ui.label(egui::RichText::new("天气与行情").strong());
    ch |= text_row(ui, "城市", &mut cfg.weather_city, "wttr.in 支持中文城市名，如 Beijing / 上海");
    ch |= text_row(ui, "币种对", &mut cfg.crypto_symbols, "逗号分隔，如 BTCUSDT,ETHUSDT（自动补 _USDT）");
    ch |= cf(ui, "天气背景", &mut cfg.weather_bg_color, &pal);
    ch |= cf(ui, "天气文字", &mut cfg.weather_text_color, &pal);
    ch |= cf(ui, "行情文字", &mut cfg.crypto_text_color, &pal);

    ui.separator();
    ui.label(egui::RichText::new("热搜").strong());
    ch |= int_row(ui, "条数", &mut cfg.hotsearch_total, 1, 30, "");
    ch |= int_row(ui, "每页条数", &mut cfg.hotsearch_count, 1, 30, "");
    ch |= int_row(ui, "刷新间隔 (秒)", &mut cfg.hotsearch_interval, 10, 86400, "");
    ch |= bool_row(ui, "自动刷新", &mut cfg.hotsearch_auto_refresh, "");
    ch |= bool_row(ui, "字号自动", &mut cfg.hotsearch_font_auto, "");
    ch |= int_row(ui, "字号", &mut cfg.hotsearch_font_size, 8, 72, "字号自动时忽略");
    ch |= bool_row(ui, "长文本滚动", &mut cfg.hotsearch_scroll_enable, "");
    ch |= int_row(ui, "翻页间隔 (秒)", &mut cfg.hotsearch_page_interval, 1, 600, "");
    ch |= cf(ui, "背景色", &mut cfg.hotsearch_bg_color, &pal);
    ch |= cf(ui, "文字色", &mut cfg.hotsearch_text_color, &pal);

    ui.separator();
    ui.label(egui::RichText::new("时间").strong());
    ch |= text_row(ui, "世界时钟时区", &mut cfg.clock_zones, "格式：名称|偏移，逗号分隔，如 北京|8,伦敦|0");
    ch |= cf(ui, "数字颜色", &mut cfg.time_bg_color, &pal);
    ch |= cf(ui, "时钟文字", &mut cfg.clock_text_color, &pal);
    ch |= cf(ui, "番茄钟文字", &mut cfg.timer_text_color, &pal);

    ui.separator();
    ui.label(egui::RichText::new("纪念日 / 待办").strong());
    ch |= string_list(ui, "纪念日（名称|月-日）", &mut cfg.memo_items);
    ch |= string_list(ui, "待办事项", &mut cfg.todo_items);
    ch |= cf(ui, "背景色", &mut cfg.memo_bg_color, &pal);
    ch |= cf(ui, "纪念日文字", &mut cfg.memo_text_color, &pal);
    ch |= cf(ui, "待办文字", &mut cfg.todo_text_color, &pal);

    ui.separator();
    ui.label(egui::RichText::new("DeepSeek 余额").strong());
    ch |= text_row(ui, "显示项", &mut cfg.deepseek_show_items, "逗号分隔");
    ch |= bool_row(ui, "自动刷新", &mut cfg.deepseek_auto_refresh, "");
    ch |= int_row(ui, "刷新间隔 (秒)", &mut cfg.deepseek_refresh_interval, 10, 86400, "");
    ch |= bool_row(ui, "字号自动", &mut cfg.deepseek_font_auto, "");
    ch |= int_row(ui, "字号", &mut cfg.deepseek_font_size, 8, 72, "");
    ch |= cf(ui, "背景色", &mut cfg.deepseek_bg_color, &pal);
    ch |= cf(ui, "文字色", &mut cfg.deepseek_text_color, &pal);
    ui.weak("API Key 请在程序目录的 .env 里设置 DEEPSEEK_API_KEY（界面不显示、不写配置）。");
    ch
}

// ---------------------------------------------------------------- 配色方案

fn colors(ui: &mut Ui, cfg: &mut Config, st: &mut super::scheme_ui::SchemeState) -> bool {
    use super::scheme_ui;
    let mut ch = false;
    st.ensure_default();
    ui.heading("配色方案");
    ui.weak("「配色方案」下拉只切换候选色板（不自动套用）；颜色行后的 ■ 可从候选色板点选颜色，也可调色板自定义或输入 #rrggbb。");
    ui.separator();

    let pal = st.palette(cfg);
    let text_group = format!(
        "{},#{:02x}{:02x}{:02x}",
        cfg.marquee_color, cfg.text_color_r, cfg.text_color_g, cfg.text_color_b
    );
    ch |= scheme_ui::color_field(ui, "默认文字色", &mut cfg.marquee_color, &pal, true);
    ui.horizontal(|ui| {
        ui.label("文字 RGB（旧字段）");
        let mut rgb = [cfg.text_color_r, cfg.text_color_g, cfg.text_color_b];
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            cfg.text_color_r = rgb[0];
            cfg.text_color_g = rgb[1];
            cfg.text_color_b = rgb[2];
            ch = true;
        }
        ui.weak("部分页面在不填颜色时用它");
    });
    ch |= scheme_ui::scheme_row(ui, st, cfg, &text_group);
    ui.separator();

    ui.label(egui::RichText::new("系统监控 / 进程 / 磁盘 / 网络").strong());
    let pal = st.palette(cfg);
    let cf = |ui: &mut Ui, label: &str, v: &mut String, pal: &[String]| {
        scheme_ui::color_field(ui, label, v, pal, true)
    };
    ch |= cf(ui, "进程背景", &mut cfg.proc_bg_color, &pal);
    ch |= cf(ui, "进程文字", &mut cfg.proc_text_color, &pal);
    ch |= cf(ui, "硬件详情背景", &mut cfg.hwdetail_bg_color, &pal);
    ch |= cf(ui, "硬件详情文字", &mut cfg.hwdetail_text_color, &pal);
    ch |= cf(ui, "仪表盘背景", &mut cfg.gauge_bg_color, &pal);
    ch |= cf(ui, "仪表盘标签", &mut cfg.gauge_label_color, &pal);
    ch |= cf(ui, "磁盘读写背景", &mut cfg.diskio_bg_color, &pal);
    ch |= cf(ui, "网络流量背景", &mut cfg.netspeed_bg_color, &pal);
    ch |= cf(ui, "磁盘标题色", &mut cfg.diskio_title_color, &pal);
    ch |= cf(ui, "磁盘读颜色", &mut cfg.diskio_read_color, &pal);
    ch |= cf(ui, "磁盘写颜色", &mut cfg.diskio_write_color, &pal);
    ch |= cf(ui, "网络上色", &mut cfg.netspeed_up_color, &pal);
    ch |= cf(ui, "网络下色", &mut cfg.netspeed_down_color, &pal);
    let sys_group = format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        cfg.proc_bg_color, cfg.proc_text_color, cfg.hwdetail_bg_color, cfg.hwdetail_text_color,
        cfg.gauge_bg_color, cfg.gauge_label_color, cfg.diskio_bg_color, cfg.netspeed_bg_color,
        cfg.diskio_title_color, cfg.diskio_read_color, cfg.diskio_write_color,
        cfg.netspeed_up_color, cfg.netspeed_down_color, cfg.marquee_color
    );
    ch |= scheme_ui::scheme_row(ui, st, cfg, &sys_group);

    ui.separator();
    ch |= scheme_ui::speed_unit_section(ui, cfg);
    ui.separator();
    ui.label(egui::RichText::new("方案管理（内置 + 自定义）").strong());
    ch |= scheme_ui::manager(ui, st, cfg);
    ch
}

// ---------------------------------------------------------------- 监控显示

fn monitor(ui: &mut Ui, cfg: &mut Config, st: &mut super::scheme_ui::SchemeState) -> bool {
    use super::scheme_ui;
    st.ensure_default();
    let mut ch = false;
    ui.heading("监控显示");

    ui.label(egui::RichText::new("进程").strong());
    ch |= int_row(ui, "显示条数", &mut cfg.proc_count, 1, 50, "");
    ui.separator();

    ui.label(egui::RichText::new("硬件来源").strong());
    ch |= combo(
        ui,
        "数据源",
        &mut cfg.hardware_source,
        &["libre", "aida64", "system"],
        "libre = LibreHardwareMonitor（最全）；aida64 = 共享内存；system = 系统原生读数",
    );
    ch |= text_row(ui, "详情页类型", &mut cfg.hwdetail_types, "逗号分隔，如 Temperature,Fan");
    ch |= int_row(ui, "详情页最多条", &mut cfg.hwdetail_max, 1, 50, "");
    ch |= text_row(ui, "详情页指定传感器", &mut cfg.hwdetail_sensor_names, "留空则按类型筛选");

    ui.separator();
    ui.label(egui::RichText::new("仪表盘").strong());
    ch |= bool_row(ui, "CPU 负载", &mut cfg.gauge_show_cpu, "");
    ch |= bool_row(ui, "内存占用", &mut cfg.gauge_show_mem, "");
    ch |= bool_row(ui, "磁盘占用", &mut cfg.gauge_show_disk, "");
    ch |= bool_row(ui, "CPU 温度", &mut cfg.gauge_show_cpu_temp, "");
    ch |= bool_row(ui, "GPU 负载", &mut cfg.gauge_show_gpu, "");
    ch |= bool_row(ui, "GPU 温度", &mut cfg.gauge_show_gpu_temp, "");
    ch |= bool_row(ui, "风扇转速", &mut cfg.gauge_show_fan, "");
    ch |= bool_row(ui, "上传速率", &mut cfg.gauge_show_upload, "");
    ch |= bool_row(ui, "下载速率", &mut cfg.gauge_show_download, "");

    ui.separator();
    ui.label(egui::RichText::new("磁盘读写").strong());
    ch |= combo(ui, "样式", &mut cfg.diskio_mode, &["经典", "经典2", "网速样式"], "");
    ch |= bool_row(ui, "显示标题", &mut cfg.diskio_show_title, "");
    ch |= bool_row(ui, "字号自动", &mut cfg.diskio_font_auto, "");
    ch |= int_row(ui, "字号", &mut cfg.diskio_font_size, 8, 72, "");
    let pal = st.palette(cfg);
    ch |= scheme_ui::color_field(ui, "标题色", &mut cfg.diskio_title_color, &pal, true);
    ch |= scheme_ui::color_field(ui, "读颜色", &mut cfg.diskio_read_color, &pal, true);
    ch |= scheme_ui::color_field(ui, "写颜色", &mut cfg.diskio_write_color, &pal, true);
    let diskio_group = format!(
        "{},{},{}",
        cfg.diskio_title_color, cfg.diskio_read_color, cfg.diskio_write_color
    );
    ch |= scheme_ui::scheme_row(ui, st, cfg, &diskio_group);

    ui.separator();
    ui.label(egui::RichText::new("网络流量").strong());
    ch |= combo(ui, "样式", &mut cfg.netspeed_mode, &["经典", "自定义"], "");
    let pal = st.palette(cfg);
    ch |= scheme_ui::color_field(ui, "上传色", &mut cfg.netspeed_up_color, &pal, true);
    ch |= scheme_ui::color_field(ui, "下载色", &mut cfg.netspeed_down_color, &pal, true);
    ch |= scheme_ui::color_field(ui, "柱1色", &mut cfg.netspeed_bar1_color, &pal, true);
    ch |= scheme_ui::color_field(ui, "柱2色", &mut cfg.netspeed_bar2_color, &pal, true);
    let net_group = format!(
        "{},{},{},{}",
        cfg.netspeed_up_color, cfg.netspeed_down_color, cfg.netspeed_bar1_color, cfg.netspeed_bar2_color
    );
    ch |= scheme_ui::scheme_row(ui, st, cfg, &net_group);
    ch
}

// ---------------------------------------------------------------- 屏幕镜像

fn mirror(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.heading("屏幕镜像");

    // 窗口句柄：用本地字符串缓冲，回车/失焦时才解析回写（直接用 to_string() 会丢改动）
    ui.horizontal(|ui| {
        ui.label("窗口句柄");
        let mut buf = cfg.select_window_hwnd.to_string();
        let r = ui.add(
            egui::TextEdit::singleline(&mut buf)
                .desired_width(160.0)
                .hint_text("0 = 整个桌面"),
        );
        if r.lost_focus() || r.changed() {
            match buf.trim().parse::<i64>() {
                Ok(v) if v != cfg.select_window_hwnd => {
                    cfg.select_window_hwnd = v;
                    ch = true;
                }
                _ => {}
            }
        }
        ui.weak("0 = 抓整个桌面；非 0 = 只抓该窗口");
    });

    ui.horizontal(|ui| {
        ui.label("缩放方式");
        let mut s = cfg.shrink_type;
        if ui.selectable_label(s == 1, "裁剪铺满").clicked() {
            s = 1;
        }
        if ui.selectable_label(s == 0, "留黑边适应").clicked() {
            s = 0;
        }
        if s != cfg.shrink_type {
            cfg.shrink_type = s;
            ch = true;
        }
        ui.weak("裁剪不变形；适应能看全图但留黑边");
    });

    ch |= bool_row(ui, "鼠标局部放大", &mut cfg.zoom_enable, "只抓鼠标周围一小块，放大后推到屏幕");
    ch |= int_row(ui, "放大倍数", &mut cfg.zoom_scale, 1, 16, "");
    ui.separator();
    ui.weak("窗口截图只支持单个窗口的整体抓取；最小化/被遮挡的窗口抓到的是遮挡后的画面（GDI 限制）。");

    // ---- 相机视频页 ----
    ui.separator();
    ui.heading("相机视频");
    // 用缓存而不是 list_names()：后者会真的枚举设备（10~100ms），
    // 不能放进每帧重绘的 GUI 里。缓存由相机线程打开设备时刷新。
    let cams = crate::device::camera::cached_names();
    ui.horizontal(|ui| {
        ui.label("摄像头");
        if cams.is_empty() {
            // 没有摄像头是正常状态（台式机没插），不该报错，只提示
            ui.weak("未检测到摄像头（切到「相机视频」页时会自动检测）");
            if ui.small_button("重新检测").clicked() {
                // 真正枚举一次，结果灌进缓存供下一帧显示
                let found = crate::device::camera::list_names();
                crate::device::camera::refresh_names_cache(found);
                ch = true;
            }
        } else {
            let cur = cfg.camera_var.clone();
            let shown = if cur.trim().is_empty() {
                format!("自动（{}）", cams.first().cloned().unwrap_or_default())
            } else {
                cur.clone()
            };
            egui::ComboBox::from_id_salt("camera_pick")
                .selected_text(shown)
                .width(220.0)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(cur.trim().is_empty(), "自动（第一个）")
                        .clicked()
                    {
                        cfg.camera_var = String::new();
                        ch = true;
                    }
                    for (i, name) in cams.iter().enumerate() {
                        if ui.selectable_label(cur == *name, name).clicked() {
                            cfg.camera_var = name.clone();
                            ch = true;
                        }
                        // 同时允许按序号绑定（驱动改名后仍能命中）
                        let idx_txt = i.to_string();
                        if ui
                            .selectable_label(cur == idx_txt, format!("  序号 {idx_txt}"))
                            .clicked()
                        {
                            cfg.camera_var = idx_txt;
                            ch = true;
                        }
                    }
                });
        }
    });
    let (fps, err) = crate::device::camera::stats();
    ui.horizontal(|ui| {
        ui.label("状态");
        if crate::device::camera::is_running() {
            ui.colored_label(
                egui::Color32::from_rgb(80, 200, 120),
                format!("运行中 {fps} fps"),
            );
        } else {
            ui.weak(if err.is_empty() {
                "未启动（切到「相机视频」页后自动开启）".to_string()
            } else {
                err
            });
        }
    });
    ui.weak("相机由独立线程独占，两块屏共享同一帧；离开相机页 3 秒后自动释放设备。");
    ch
}

// ---------------------------------------------------------------- API 接入

fn api(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.heading("API 接入");
    ch |= bool_row(ui, "启用 API", &mut cfg.api_enable, "启用后按下方协议监听端口");
    ch |= int_row(ui, "端口", &mut cfg.api_port, 1, 65535, "");
    ch |= text_row(ui, "Token", &mut cfg.api_token, "留空表示不校验（仅限内网使用）");
    ch |= bool_row(ui, "允许叠加文字", &mut cfg.api_overlay, "");
    ch |= text_row(ui, "协议", &mut cfg.api_protocols, "逗号分隔：tcp,udp,hotfolder,pipe,unix,mqtt,zmq");
    ch |= int_row(ui, "投屏页超时 (秒)", &mut cfg.screen_id_timeout, 1, 86400, "API 指定的页面显示多久后自动恢复");
    ui.separator();
    ui.label(egui::RichText::new("MQTT").strong());
    ch |= text_row(ui, "Broker", &mut cfg.mqtt_host, "");
    ch |= int_row(ui, "端口", &mut cfg.mqtt_port, 1, 65535, "");
    ch |= text_row(ui, "用户名", &mut cfg.mqtt_username, "");
    ui.weak("在协议名单里加入 mqtt 才会连接 Broker；密码留空时读取 .env 的 MQTT_PASSWORD。");
    ch |= text_row(ui, "命令主题", &mut cfg.mqtt_command_topic, "");
    ch |= text_row(ui, "响应主题", &mut cfg.mqtt_response_topic, "");
    ch |= text_row(ui, "画面主题", &mut cfg.mqtt_frame_topic, "");
    ch
}

// ---------------------------------------------------------------- Webhook

fn webhook(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.heading("Webhook");
    ch |= bool_row(ui, "启用 Webhook", &mut cfg.webhook_enable, "");
    ch |= int_row(ui, "端口", &mut cfg.webhook_port, 1, 65535, "");
    ch |= text_row(ui, "推送地址", &mut cfg.webhook_urls, "逗号分隔，多个地址依次推送");
    ch |= bool_row(ui, "收到即上屏", &mut cfg.webhook_auto_display, "");
    ch |= int_row(ui, "上屏时长 (秒)", &mut cfg.webhook_display_seconds, 1, 3600, "");
    ch |= text_row(ui, "接收校验 Token", &mut cfg.webhook_receive_token, "");
    ch
}

// ---------------------------------------------------------------- 数据管理

fn data(ui: &mut Ui, cfg: &mut Config, st: &mut SettingsState) -> bool {
    // 这一页所有改动都在按钮回调里直接 `commit(cfg)` / 调 store，
    // 不经过「本帧改动 → 由调用方统一提交」的路径，所以恒返回 false。
    ui.heading("数据管理");
    ui.label(format!("当前配置文件：{}", store::active_path().display()));
    ui.label(format!("程序目录：{}", crate::util::paths::base_dir().display()));
    if let Some(p) = crate::util::log::path() {
        ui.label(format!("日志：{}", p.display()));
    }
    ui.separator();

    ui.horizontal(|ui| {
        if ui.button("立即保存").clicked() {
            match store::save_now() {
                Ok(()) => say(st, "已保存"),
                Err(e) => say(st, &format!("保存失败：{e}")),
            }
        }
        if ui.button("打开配置目录").clicked() {
            let dir = crate::util::paths::config_dir();
            let _ = crate::util::proc::run_hidden(
                "explorer",
                &[dir.to_string_lossy().as_ref()],
                std::time::Duration::from_secs(3),
            );
        }
        if ui.button("恢复默认设置").clicked() {
            *cfg = Config::default();
            cfg.sanitize();
            commit(cfg);
            say(st, "已恢复默认设置");
        }
    });

    ui.separator();
    ui.label("导入 / 导出（JSON）");
    ui.horizontal(|ui| {
        ui.label("路径");
        if st.export_path.is_empty() {
            st.export_path = store::active_path().to_string_lossy().to_string();
        }
        ui.text_edit_singleline(&mut st.export_path);
    });
    ui.horizontal(|ui| {
        if ui.button("导出到该路径").clicked() {
            let p = std::path::PathBuf::from(st.export_path.trim());
            match store::export_to(&p) {
                Ok(()) => say(st, &format!("已导出到 {}", p.display())),
                Err(e) => say(st, &format!("导出失败：{e}")),
            }
        }
        if ui.button("从该路径导入").clicked() {
            let p = std::path::PathBuf::from(st.export_path.trim());
            match store::import_from(&p) {
                Ok(()) => {
                    *cfg = store::snapshot();
                    cfg.sanitize();
                    say(st, "已导入");
                }
                Err(e) => say(st, &format!("导入失败：{e}")),
            }
        }
    });

    ui.separator();
    ui.label(egui::RichText::new("传感器列表").strong());
    let sensors = crate::hwmon::monitor().list();
    if sensors.is_empty() {
        ui.weak(format!(
            "未读到传感器。{}",
            crate::hwmon::monitor().last_error()
        ));
    } else {
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for s in sensors.iter().take(200) {
                    ui.label(format!(
                        "{} · {} · {}",
                        s.hw_name, s.name, s.formatted
                    ));
                }
            });
    }

    if !st.message.is_empty() {
        ui.separator();
        ui.label(egui::RichText::new(&st.message).strong());
    }
    false
}

fn say(st: &mut SettingsState, msg: &str) {
    st.message = msg.to_string();
    st.message_time = crate::util::time_fmt::mono_secs();
    crate::util::log::info(msg);
}

// ---------------------------------------------------------------- 通用控件

fn changed(resp: egui::Response) -> bool {
    resp.changed() || resp.lost_focus()
}

fn text_row(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let r = ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(320.0)
                .hint_text(hint),
        );
        ch = changed(r);
    });
    ch
}

fn int_row(ui: &mut Ui, label: &str, value: &mut i32, min: i32, max: i32, hint: &str) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let r = ui.add(
            egui::DragValue::new(value)
                .speed(1.0)
                .range(min..=max),
        );
        ch = r.changed();
        if !hint.is_empty() {
            ui.weak(hint);
        }
    });
    ch
}

fn int_slider(ui: &mut Ui, label: &str, value: &mut i32, min: i32, max: i32, hint: &str) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let r = ui.add(egui::Slider::new(value, min..=max));
        ch = r.changed();
        if !hint.is_empty() {
            ui.weak(hint);
        }
    });
    ch
}

fn f64_row(ui: &mut Ui, label: &str, value: &mut f64, min: f64, max: f64, hint: &str) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let r = ui.add(
            egui::DragValue::new(value)
                .speed(0.1)
                .range(min..=max),
        );
        ch = r.changed();
        if !hint.is_empty() {
            ui.weak(hint);
        }
    });
    ch
}

fn bool_row(ui: &mut Ui, label: &str, value: &mut i32, hint: &str) -> bool {
    let mut on = *value != 0;
    let mut ch = false;
    ui.horizontal(|ui| {
        if ui.checkbox(&mut on, label).changed() {
            *value = if on { 1 } else { 0 };
            ch = true;
        }
        if !hint.is_empty() {
            ui.weak(hint);
        }
    });
    ch
}

fn combo(ui: &mut Ui, label: &str, value: &mut String, options: &[&str], hint: &str) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let before = value.clone();
        egui::ComboBox::from_id_salt(label)
            .selected_text(value.as_str())
            .show_ui(ui, |ui| {
                for opt in options {
                    ui.selectable_value(value, (*opt).to_string(), *opt);
                }
            });
        ch = *value != before;
        if !hint.is_empty() {
            ui.weak(hint);
        }
    });
    ch
}

fn color_row(ui: &mut Ui, label: &str, value: &mut String) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let mut rgb = {
            let (r, g, b) = color::hex2rgb_black(value);
            [r, g, b]
        };
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            *value = color::rgb_to_hex((rgb[0], rgb[1], rgb[2]));
            ch = true;
        }
        let r = ui.add(egui::TextEdit::singleline(value).desired_width(90.0));
        ch |= r.changed();
    });
    ch
}

fn color_row_inline(ui: &mut Ui, value: &mut String) -> bool {
    let mut ch = false;
    let mut rgb = {
        let (r, g, b) = color::hex2rgb_black(value);
        [r, g, b]
    };
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        *value = color::rgb_to_hex((rgb[0], rgb[1], rgb[2]));
        ch = true;
    }
    ch
}

fn string_list(ui: &mut Ui, label: &str, items: &mut Vec<String>) -> bool {
    let mut ch = false;
    ui.label(label);
    let mut remove: Option<usize> = None;
    for (i, it) in items.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(it).desired_width(280.0));
            ch |= changed(r);
            if ui.small_button("✖").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        items.remove(i);
        ch = true;
    }
    if ui.small_button("＋ 添加一行").clicked() {
        items.push(String::new());
        ch = true;
    }
    ch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_tabs_have_titles() {
        for t in SettingsTab::ALL {
            assert!(!t.title().is_empty());
        }
        assert_eq!(SettingsTab::ALL.len(), 10);
    }

    #[test]
    fn tab_titles_are_unique() {
        let mut v: Vec<&str> = SettingsTab::ALL.iter().map(|t| t.title()).collect();
        v.sort_unstable();
        let n = v.len();
        v.dedup();
        assert_eq!(v.len(), n);
    }
}

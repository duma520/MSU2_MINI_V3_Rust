//! 配色 UI 组件（对应 Python 主控页的预设颜色/配色方案/存为新方案/色块下拉，
//! 以及「监控显示」里的速度单位换色：18 套色系 + 逐柱换色规则）。
//!
//! 设计要点：
//! * 配色方案只提供「候选色板」，不自动套用——每个颜色行后面有一个色块下拉，
//!   可以从当前方案里点选颜色（允许混合配色）。
//! * 「存为新方案」弹窗写名字 + 逗号分隔的颜色列表，存进当前设备配置的
//!   `custom_color_schemes`（JSON 字符串），与 Python `_scheme_dialog` 等价。
//! * 所有修改由调用方 `settings::commit()` 实时落盘，这里不改 store。

use eframe::egui::{self, Color32, Context, RichText, Ui};

use crate::config::color;
use crate::config::color_schemes;
use crate::config::settings::{Config, SpeedColorRule};
use crate::config::speed_presets as sp;

/// 规则里的「不限单位 / 单位名」选项（与 `speed_unit_name` 输出一致）。
static RULE_UNITS: &[(&str, &str)] = &[
    ("", "不限单位"),
    ("B", "B"),
    ("KB", "KB"),
    ("MB", "MB"),
    ("GB", "GB"),
    ("TB", "TB"),
];

/// 主控页 48 项预设颜色（与 Python `color_presets` 一致）。
pub static COLOR_PRESETS: &[(&str, (u8, u8, u8))] = &[
    ("纯白", (255, 255, 255)),
    ("纯黑", (0, 0, 0)),
    ("大红", (255, 0, 0)),
    ("翠绿", (0, 255, 0)),
    ("宝蓝", (0, 0, 255)),
    ("明黄", (255, 255, 0)),
    ("紫罗兰", (255, 0, 255)),
    ("天青", (0, 255, 255)),
    ("橙色", (255, 128, 0)),
    ("中灰", (128, 128, 128)),
    ("棕色", (139, 69, 19)),
    ("粉色", (255, 192, 203)),
    ("马卡龙粉", (255, 179, 186)),
    ("马卡龙绿", (186, 255, 201)),
    ("马卡龙蓝", (186, 225, 255)),
    ("马卡龙紫", (221, 186, 255)),
    ("马卡龙橘", (255, 214, 186)),
    ("马卡龙柠檬", (255, 255, 186)),
    ("Red 500", (244, 67, 54)),
    ("Pink 300", (240, 98, 146)),
    ("DeepPurple", (103, 58, 183)),
    ("Indigo", (63, 81, 181)),
    ("Blue 500", (33, 150, 243)),
    ("Cyan 500", (0, 188, 212)),
    ("Teal 500", (0, 150, 136)),
    ("Amber 500", (255, 193, 7)),
    ("Orange 500", (255, 152, 0)),
    ("Brown 400", (141, 110, 99)),
    ("暖橙", (255, 140, 50)),
    ("夕阳橙", (255, 180, 100)),
    ("玫瑰红", (220, 50, 80)),
    ("蜜桃", (255, 200, 170)),
    ("珊瑚", (255, 127, 80)),
    ("草莓", (255, 60, 80)),
    ("冰蓝", (135, 206, 235)),
    ("深海蓝", (30, 80, 180)),
    ("薄荷绿", (152, 255, 152)),
    ("森林绿", (50, 150, 80)),
    ("炭灰", (60, 60, 60)),
    ("银白", (200, 200, 200)),
    ("暗金", (200, 160, 60)),
    ("午夜蓝", (20, 30, 80)),
    ("霓虹绿", (57, 255, 20)),
    ("霓虹粉", (255, 20, 147)),
    ("霓虹黄", (255, 255, 50)),
    ("霓虹蓝", (50, 200, 255)),
    ("霓虹橙", (255, 100, 20)),
    ("霓虹紫", (180, 50, 255)),
];

/// 新方案弹窗状态。
#[derive(Debug, Clone, Default)]
pub struct SaveDialog {
    pub name: String,
    pub colors: String,
    pub error: String,
}

/// 配色相关界面状态（挂在 `SettingsState` 上）。
#[derive(Debug, Default)]
pub struct SchemeState {
    /// 当前候选色板名（各方案行共享，与 Python `_current_scheme_colors` 一致）。
    pub current: String,
    /// 方案管理页：搜索关键字 / 新方案名 / 新方案颜色
    pub filter: String,
    pub new_name: String,
    pub new_colors: String,
    /// 存为新方案弹窗
    pub dialog: Option<SaveDialog>,
}

impl SchemeState {
    pub fn ensure_default(&mut self) {
        if self.current.is_empty() {
            self.current = "经典方案".to_string();
        }
    }

    /// 当前候选色板颜色列表。
    pub fn palette(&self, cfg: &Config) -> Vec<String> {
        if self.current.is_empty() {
            return Vec::new();
        }
        color_schemes::get_scheme(&cfg.custom_color_schemes, &self.current).unwrap_or_default()
    }
}

/// hex 字符串 → Color32（非法回退为灰色）。
pub fn color32_of(hex: &str) -> Color32 {
    let (r, g, b) = color::hex2rgb(hex, (128, 128, 128));
    Color32::from_rgb(r, g, b)
}

/// 色块按钮（一个小方块）。
fn swatch_button(ui: &mut Ui, hex: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 16.0), egui::Sense::click());
    ui.painter().rect_filled(rect, 2.0, color32_of(hex));
    ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::from_gray(120)));
    resp
}

/// 「色块下拉」：点开显示当前方案的候选色 + 自定义取色入口。返回是否修改了 `value`。
fn palette_popup(ui: &mut Ui, value: &mut String, items: &[String]) -> bool {
    let mut ch = false;
    let hex_now = value.clone();
    ui.menu_button(RichText::new("■").color(color32_of(&hex_now)), |ui| {
        if items.is_empty() {
            ui.weak("当前方案没有颜色");
        } else {
            ui.horizontal_wrapped(|ui| {
                for c in items {
                    if swatch_button(ui, c).clicked() {
                        *value = c.clone();
                        ch = true;
                        ui.close_menu();
                    }
                }
            });
        }
        ui.separator();
        let mut rgb = {
            let (r, g, b) = color::hex2rgb(value, (0, 0, 0));
            [r, g, b]
        };
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            *value = color::rgb_to_hex((rgb[0], rgb[1], rgb[2]));
            ch = true;
        }
        ui.weak("调色板自定义");
    });
    ch
}

/// 通用颜色行：标签 + 色块下拉（候选色板/取色）+ hex 输入。`show_palette` 为 false 时不给方案候选。
pub fn color_field(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    palette: &[String],
    show_palette: bool,
) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(label);
        if show_palette && palette_popup(ui, value, palette) {
            ch = true;
        }
        let r = ui.add(egui::TextEdit::singleline(value).desired_width(84.0));
        if r.lost_focus() || r.changed() {
            // 输入合法 hex 时立即规整；非法先不覆盖，失焦时统一规范化
            let norm = color_schemes::normalize_hex(value);
            if let Some(h) = &norm {
                if r.lost_focus() && *value != *h {
                    *value = h.clone();
                }
                ch = true;
            } else if r.lost_focus() {
                *value = format!("#{:02x}{:02x}{:02x}", 128, 128, 128);
                ch = true;
            }
        }
    });
    ch
}

/// 「配色方案:」行：下拉只切换候选色板，不自动套用；「存为新方案」弹窗。
/// `colors_text` 是保存当前组合时的预填颜色（逗号分隔）。
pub fn scheme_row(ui: &mut Ui, st: &mut SchemeState, cfg: &mut Config, colors_text: &str) -> bool {
    st.ensure_default();
    let mut ch = false;
    let names: Vec<String> = color_schemes::all_schemes(&cfg.custom_color_schemes)
        .into_iter()
        .map(|s| s.name)
        .collect();
    ui.horizontal_wrapped(|ui| {
        ui.label("配色方案:");
        egui::ComboBox::from_id_salt("scheme_row_combo")
            .selected_text(st.current.clone())
            .width(170.0)
            .show_ui(ui, |ui| {
                for name in &names {
                    if ui
                        .selectable_value(&mut st.current, name.clone(), name)
                        .changed()
                    {
                        ch = true;
                    }
                }
            });
        if ui.button("存为新方案").clicked() {
            st.dialog = Some(SaveDialog {
                name: st.current.clone(),
                colors: colors_text.to_string(),
                error: String::new(),
            });
        }
        ui.weak("选方案后各颜色后的色块下拉可选该方案颜色（可混合配色）");
    });
    ch
}

/// 存为新方案 / 管理重命名 弹窗。返回是否有提交（写入 custom_color_schemes）。
pub fn dialog_window(ctx: &Context, st: &mut SchemeState, cfg: &mut Config) -> bool {
    let mut committed = false;
    let mut open = st.dialog.is_some();
    if let Some(mut d) = st.dialog.clone() {
        egui::Window::new("保存配色为新方案")
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("方案名称");
                ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(320.0));
                ui.label("颜色列表（逗号分隔，如 #ff8000,#00ffff）");
                ui.add(
                    egui::TextEdit::multiline(&mut d.colors)
                        .desired_rows(4)
                        .desired_width(320.0),
                );
                ui.horizontal(|ui| {
                    if ui.button("预览").clicked() {
                        d.error.clear();
                        if d.name.trim().is_empty() {
                            d.error = "请填写方案名称".into();
                        }
                    }
                    if ui.button("保存").clicked() {
                        let name = d.name.trim().to_string();
                        let colors = color_schemes::parse_color_list(&d.colors);
                        if name.is_empty() {
                            d.error = "请填写方案名称".into();
                        } else if colors.is_empty() {
                            d.error = "至少填写一个合法颜色（如 #ff8000）".into();
                        } else if color_schemes::save_custom(cfg, &name, &colors) {
                            st.dialog = None;
                            st.current = name;
                            committed = true;
                        } else {
                            d.error = "保存失败".into();
                        }
                    }
                    if ui.button("取消").clicked() {
                        st.dialog = None;
                    }
                });
                let preview = color_schemes::parse_color_list(&d.colors);
                ui.horizontal_wrapped(|ui| {
                    for c in &preview {
                        swatch_button(ui, c);
                    }
                });
                if !d.error.is_empty() {
                    ui.colored_label(Color32::from_rgb(220, 80, 80), &d.error);
                }
            });
        if st.dialog.is_some() {
            st.dialog = Some(d);
        }
    }
    if !open {
        st.dialog = None;
    }
    committed
}

/// 「配色方案」管理页：浏览 261 内置 + 自定义，选择候选色板，新增/重命名/删除自定义。
pub fn manager(ui: &mut Ui, st: &mut SchemeState, cfg: &mut Config) -> bool {
    let mut changed = false;
    ui.heading("配色方案管理");
    ui.weak("内置方案只读；自定义方案可重命名、删除（点击行内的候选色板会立刻生效）。");
    ui.horizontal(|ui| {
        ui.label("搜索:");
        ui.add(egui::TextEdit::singleline(&mut st.filter).desired_width(180.0));
        if ui.button("清除搜索").clicked() {
            st.filter.clear();
        }
    });
    ui.separator();
    ui.label("新建自定义方案（颜色逗号分隔）");
    ui.horizontal(|ui| {
        ui.label("名称:");
        ui.add(egui::TextEdit::singleline(&mut st.new_name).desired_width(140.0));
        ui.label("颜色:");
        ui.add(egui::TextEdit::singleline(&mut st.new_colors).desired_width(280.0));
        if ui.button("保存新方案").clicked() {
            let name = st.new_name.trim().to_string();
            let colors = color_schemes::parse_color_list(&st.new_colors);
            if !name.is_empty() && !colors.is_empty() && color_schemes::save_custom(cfg, &name, &colors) {
                st.current = name;
                st.new_name.clear();
                st.new_colors.clear();
                changed = true;
            }
        }
    });
    ui.separator();
    let all = color_schemes::all_schemes(&cfg.custom_color_schemes);
    let filter = st.filter.to_lowercase();
    let mut rename_from: Option<(String, String)> = None;
    let mut delete_name: Option<String> = None;
    egui::ScrollArea::vertical()
        .max_height(360.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for s in &all {
                if !filter.is_empty() && !s.name.to_lowercase().contains(&filter) {
                    continue;
                }
                ui.horizontal(|ui| {
                    let label = if s.builtin {
                        format!("{}（内置 {} 色）", s.name, s.colors.len())
                    } else {
                        format!("{}（自定义 {} 色）", s.name, s.colors.len())
                    };
                    if ui
                        .selectable_label(st.current == s.name, label)
                        .clicked()
                    {
                        st.current = s.name.clone();
                    }
                    for c in &s.colors {
                        swatch_button(ui, c);
                    }
                    if !s.builtin {
                        if ui.small_button("用当前色板更新").clicked() {
                            let pal = st.palette(cfg);
                            if !pal.is_empty() && color_schemes::save_custom(cfg, &s.name, &pal) {
                                changed = true;
                            }
                        }
                        if ui.small_button("重命名").clicked() {
                            rename_from = Some((s.name.clone(), s.name.clone()));
                        }
                        if ui.small_button("删除").clicked() {
                            delete_name = Some(s.name.clone());
                        }
                    }
                });
            }
        });
    if let Some(name) = delete_name {
        if color_schemes::remove_custom(cfg, &name) {
            if st.current == name {
                st.current = "经典方案".into();
            }
            changed = true;
        }
    }
    if let Some((old, _)) = rename_from {
        // 简单弹窗重命名
        rename_window(ui.ctx(), cfg, &old, &mut changed);
    }
    if changed {
        st.ensure_default();
    }
    changed
}

/// 重命名弹窗：在临时状态里存新名字。
fn rename_window(ctx: &Context, cfg: &mut Config, old: &str, changed: &mut bool) {
    let id = egui::Id::new("scheme_rename_window");
    let key = id.with("open");
    let mut open = ctx.data(|d| d.get_temp::<String>(key)).is_some();
    let mut new_name = ctx.data(|d| d.get_temp::<String>(key)).unwrap_or_default();
    if open {
        egui::Window::new(format!("重命名方案：{old}"))
            .id(id)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("新名称:");
                ui.add(egui::TextEdit::singleline(&mut new_name).desired_width(220.0));
                ui.horizontal(|ui| {
                    if ui.button("确定").clicked() {
                        if color_schemes::rename_custom(cfg, old, new_name.trim()) {
                            *changed = true;
                            ctx.data_mut(|d| d.remove::<String>(key));
                            open = false;
                        }
                    }
                    if ui.button("取消").clicked() {
                        ctx.data_mut(|d| d.remove::<String>(key));
                        open = false;
                    }
                });
            });
        if open {
            ctx.data_mut(|d| d.insert_temp(key, new_name));
        }
    }
}

/// 主控页「文字颜色」区：色块预览 + R/G/B 滑条 + 48 项预设颜色 + 方案选择/存为新方案。
/// 直接改 `cfg.text_color_r/g/b`，返回是否有修改。
pub fn main_color_panel(ui: &mut Ui, cfg: &mut Config, st: &mut SchemeState) -> bool {
    let mut ch = false;
    let mut rgb = [cfg.text_color_r, cfg.text_color_g, cfg.text_color_b];
    let cur = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    ui.horizontal(|ui| {
        ui.label("文字颜色:");
        let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 18.0), egui::Sense::click());
        ui.painter().rect_filled(rect, 2.0, cur);
        ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::from_gray(110)));
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            cfg.text_color_r = rgb[0];
            cfg.text_color_g = rgb[1];
            cfg.text_color_b = rgb[2];
            ch = true;
        }
        for i in 0..3 {
            let label = ["R", "G", "B"][i];
            let mut v = rgb[i] as i32;
            ui.label(label);
            let a = ui.add(egui::Slider::new(&mut v, 0..=255).show_value(false));
            let b = ui.add(egui::DragValue::new(&mut v).range(0..=255));
            if a.changed() || b.changed() {
                let v = v.clamp(0, 255) as u8;
                rgb[i] = v;
                match i {
                    0 => cfg.text_color_r = v,
                    1 => cfg.text_color_g = v,
                    _ => cfg.text_color_b = v,
                }
                ch = true;
            }
        }
    });
    let cur = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    // 预设颜色下拉：按当前 RGB 反查名字
    let current_preset = COLOR_PRESETS
        .iter()
        .find(|(_, p)| p.0 == rgb[0] && p.1 == rgb[1] && p.2 == rgb[2])
        .map(|(n, _)| *n)
        .unwrap_or("自定义");
    let mut pick = current_preset.to_string();
    ui.horizontal(|ui| {
        ui.label("预设颜色:");
        egui::ComboBox::from_id_salt("main_preset_combo")
            .selected_text(pick.clone())
            .width(150.0)
            .show_ui(ui, |ui| {
                for (name, rgb) in COLOR_PRESETS {
                    let sel = pick == *name;
                    if ui
                        .selectable_label(sel, RichText::new(*name).color(Color32::from_rgb(rgb.0, rgb.1, rgb.2)))
                        .clicked()
                    {
                        pick = name.to_string();
                        cfg.text_color_r = rgb.0;
                        cfg.text_color_g = rgb.1;
                        cfg.text_color_b = rgb.2;
                        ch = true;
                    }
                }
            });
    });
    let hex_now = format!("#{:02x}{:02x}{:02x}", cur.r(), cur.g(), cur.b());
    if scheme_row(ui, st, cfg, &hex_now) {
        ch = true;
    }
    ch
}

/// 速度单位换色（监控显示页）：开启开关 + 18 套色系 + 2×5 单位色（可清空）+ 逐柱换色规则。
pub fn speed_unit_section(ui: &mut Ui, cfg: &mut Config) -> bool {
    let mut ch = false;
    ui.group(|ui| {
        ui.heading("速度单位换色（网络流量 / 磁盘读写 的柱状图）");
        let mut enable = cfg.speed_unit_color_enable != 0;
        if ui.checkbox(&mut enable, "开启逐柱换色（按「换色门槛 → 单位色」给每根柱子上色，未命中的用该行原色）").changed() {
            cfg.speed_unit_color_enable = if enable { 1 } else { 0 };
            ch = true;
        }
        // 当前色系反查
        let cur_name = speed_current_scheme(cfg);
        ui.horizontal(|ui| {
            ui.label("色系:");
            let mut pick = cur_name.clone();
            egui::ComboBox::from_id_salt("speed_unit_scheme_combo")
                .selected_text(pick.clone())
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (name, c1, c2) in sp::SPEED_UNIT_SCHEMES {
                        if ui.selectable_label(pick == *name, *name).clicked() {
                            pick = name.to_string();
                            apply_speed_scheme(cfg, c1, c2);
                            ch = true;
                        }
                    }
                    if ui.selectable_label(pick == sp::SPEED_UNIT_SCHEME_CUSTOM, sp::SPEED_UNIT_SCHEME_CUSTOM).clicked() {
                        ch = true;
                    }
                });
        });
        ui.weak("单位色（每格 = 色值 + 取色 + × 清空；清空 = 该单位用该行原色）：");
        egui::Grid::new("speed_unit_grid").num_columns(6).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("");
            for (_, lb) in sp::SPEED_UNIT_LABELS {
                ui.label(*lb);
            }
            ui.end_row();
            for (row_key, row_label) in [("bar1", "上行/读"), ("bar2", "下行/写")] {
                ui.label(row_label);
                for (unit_key, _) in sp::SPEED_UNIT_LABELS {
                    let cur = cfg.speed_unit_color(row_key, unit_key).to_string();
                    let mut rgb = {
                        let (r, g, b) = color::speed_parse_color(&cur).unwrap_or((0, 0, 0));
                        [r, g, b]
                    };
                    ui.horizontal(|ui| {
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            cfg.set_speed_unit_color(row_key, unit_key, &color::rgb_to_hex((rgb[0], rgb[1], rgb[2])));
                            ch = true;
                        }
                        if !cur.is_empty() && ui.small_button("×").clicked() {
                            cfg.set_speed_unit_color(row_key, unit_key, "");
                            ch = true;
                        }
                    });
                }
                ui.end_row();
            }
        });
        ui.separator();
        ui.label("换色门槛（自定义条件：大于 / 大于等于 / 小于 / 小于等于 / 等于 / 不等于）");
        ui.weak("逐根柱子按下面列表从上到下匹配，第一条命中的颜色即生效；都没命中时用上面的单位色。");
        let mut remove_idx: Option<usize> = None;
        let mut rules = std::mem::take(&mut cfg.speed_color_rules);
        for (i, r) in rules.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(format!("{}.", i + 1));
                // 适用范围
                egui::ComboBox::from_id_salt(("rule_row", i)).selected_text(r.row.clone()).width(110.0).show_ui(ui, |ui| {
                    for (k, lb) in sp::SPEED_RULE_ROWS {
                        if ui.selectable_value(&mut r.row, k.to_string(), *lb).changed() { ch = true; }
                    }
                });
                // 运算符
                egui::ComboBox::from_id_salt(("rule_op", i)).selected_text(r.op.clone()).width(90.0).show_ui(ui, |ui| {
                    for (k, lb) in sp::SPEED_RULE_OPS {
                        if ui.selectable_value(&mut r.op, k.to_string(), *lb).changed() { ch = true; }
                    }
                });
                if ui.add(egui::DragValue::new(&mut r.value).speed(0.5).range(0.0..=1e12)).changed() { ch = true; }
                let u_label = RULE_UNITS
                    .iter()
                    .find(|(k, _)| *k == r.unit)
                    .map(|(_, l)| *l)
                    .unwrap_or("不限单位");
                egui::ComboBox::from_id_salt(("rule_unit", i)).selected_text(u_label).width(90.0).show_ui(ui, |ui| {
                    for (k, lb) in RULE_UNITS {
                        if ui.selectable_value(&mut r.unit, k.to_string(), *lb).changed() { ch = true; }
                    }
                });
                ui.label("时 →");
                let mut rgb = { let (rr, gg, bb) = color::hex2rgb(&r.color, (255, 255, 255)); [rr, gg, bb] };
                if ui.color_edit_button_srgb(&mut rgb).changed() {
                    r.color = color::rgb_to_hex((rgb[0], rgb[1], rgb[2]));
                    ch = true;
                }
                let tr = ui.add(egui::TextEdit::singleline(&mut r.color).desired_width(74.0));
                if tr.changed() { ch = true; }
                if ui.small_button("删除").clicked() { remove_idx = Some(i); }
            });
        }
        cfg.speed_color_rules = rules;
        if let Some(i) = remove_idx {
            cfg.speed_color_rules.remove(i);
            ch = true;
        }
        if ui.button("添加规则").clicked() {
            let def = cfg.speed_unit_color("bar1", "mb").to_string();
            cfg.speed_color_rules.push(SpeedColorRule {
                row: "both".into(), op: ">".into(), value: 1.0, unit: "MB".into(),
                color: if def.is_empty() { "#ff8000".into() } else { def },
            });
            ch = true;
        }
    });
    ch
}

/// 把 18 套色系之一点到配置上（5+5 个单位色）。
pub fn apply_speed_scheme(cfg: &mut Config, c1: &[&str; 5], c2: &[&str; 5]) {
    for (i, (u, _)) in sp::SPEED_UNIT_LABELS.iter().enumerate() {
        cfg.set_speed_unit_color("bar1", u, c1[i]);
        cfg.set_speed_unit_color("bar2", u, c2[i]);
    }
}

/// 按当前 10 个单位色反查色系名（对齐 Python `_speed_current_scheme`）。
pub fn speed_current_scheme(cfg: &Config) -> String {
    for (name, c1, c2) in sp::SPEED_UNIT_SCHEMES {
        let mut matched = true;
        for (i, (u, _)) in sp::SPEED_UNIT_LABELS.iter().enumerate() {
            if !cfg.speed_unit_color("bar1", u).trim().eq_ignore_ascii_case(c1[i]) {
                matched = false;
                break;
            }
            if !cfg.speed_unit_color("bar2", u).trim().eq_ignore_ascii_case(c2[i]) {
                matched = false;
                break;
            }
        }
        if matched {
            return name.to_string();
        }
    }
    sp::SPEED_UNIT_SCHEME_CUSTOM.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_table_is_48_and_valid() {
        assert_eq!(COLOR_PRESETS.len(), 48);
        let names: std::collections::HashSet<&str> = COLOR_PRESETS.iter().map(|(n, _)| *n).collect();
        assert_eq!(names.len(), 48);
    }

    #[test]
    fn speed_current_scheme_detects_default_and_custom() {
        let mut cfg = Config::default();
        // 默认字段来自 SPEED_UNIT_SCHEMES[0]
        for (i, (u, _)) in sp::SPEED_UNIT_LABELS.iter().enumerate() {
            let (_, c1, c2) = sp::SPEED_UNIT_SCHEMES[0];
            cfg.set_speed_unit_color("bar1", u, c1[i]);
            cfg.set_speed_unit_color("bar2", u, c2[i]);
        }
        assert_eq!(speed_current_scheme(&cfg), sp::SPEED_UNIT_SCHEMES[0].0);
        cfg.set_speed_unit_color("bar1", "kb", "#123456");
        assert_eq!(speed_current_scheme(&cfg), sp::SPEED_UNIT_SCHEME_CUSTOM);
    }

    #[test]
    fn apply_speed_scheme_sets_all_ten() {
        let mut cfg = Config::default();
        let (_, c1, c2) = sp::SPEED_UNIT_SCHEMES[10];
        apply_speed_scheme(&mut cfg, &c1, &c2);
        assert_eq!(speed_current_scheme(&cfg), sp::SPEED_UNIT_SCHEMES[10].0);
    }
}

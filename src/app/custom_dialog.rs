//! 「自定义显示内容」编辑窗口。
//!
//! 对应 Python `MSU2_MINI_V2.py::_show_custom_dialog`（PySide6 对话框）：
//! - 显示多项数值：6 行「名称 / 项目」+ MiniMark 模板编辑 + 命令插入行 + 实时预览
//! - 显示两项图表：2 行「名称 / 项目」（柱状图页 7 用）
//! - 图形化编辑：把模板拆成一行行命令逐项编辑（与多项数值页共享同一模板）
//!
//! 所有改动即时写回 `Config`，由调用方 `AppUi` 统一落盘并同步到每一屏（规则 3）。

use std::collections::HashMap;

use eframe::egui::{self, Ui};

use crate::config::{self, Config};
use crate::render::Canvas;
use crate::util::time_fmt::mono_secs;

const TECH_ROWS: usize = 6;
const SIMPLE_ROWS: usize = 2;

/// 命令插入下拉：（命令字母，显示文字）。与 Python `cmd_type_list` 一致。
const CMD_TYPES: &[(&str, &str)] = &[
    ("p", "p 文本"),
    ("a", "a 锚点"),
    ("m", "m 移动到"),
    ("t", "t 相对移动"),
    ("f", "f 字体"),
    ("c", "c 颜色"),
    ("i", "i 图片"),
    ("v", "v 数值"),
    ("r", "r 矩形"),
    ("l", "l 线条"),
    ("o", "o 圆"),
    ("g", "g 动图"),
];

/// 已知的 MiniMark 指令首字母（未知指令解析器会静默忽略，预览里会提示）。
const KNOWN_CMDS: &[&str] = &["p", "a", "m", "t", "f", "c", "i", "v", "r", "l", "o", "g"];

const EXAMPLE_TECH: &str = "i resource/example_background.png\nc #ff3333\nf resource/Orbitron-Regular.ttf 22\nm 16 16\nv 1 {:.0f}\np %\nm 96 16\nv 2 {:.0f}\np %\nm 96 44\nv 3 {:.0f}\np %";

const EXAMPLE_SIMPLE: &str = "m 8 8\nf resource/Orbitron-Bold.ttf 20\np CPU\nt 8 0\nc #3366cc\nv 1\nm 8 28\nc #000000\nf resource/Orbitron-Bold.ttf 20\np RAM\nt 8 0\nc #3366cc\nv 2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Tech,
    Simple,
    Visual,
}

pub struct CustomDialog {
    pub open: bool,
    tab: Tab,
    cmd_kind: usize,
    cmd_arg: String,
    message: String,
    sensors: Vec<(String, String)>,
    sensors_at: f64,
    tex: Option<egui::TextureHandle>,
    tex_sig: String,
    visual_kind: usize,
    visual_arg: String,
}

impl Default for CustomDialog {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::default(),
            cmd_kind: 0,
            cmd_arg: String::new(),
            message: String::new(),
            sensors: Vec::new(),
            sensors_at: -1.0e9,
            tex: None,
            tex_sig: String::new(),
            visual_kind: 0,
            visual_arg: String::new(),
        }
    }
}

impl CustomDialog {
    /// 打开窗口（每次从「显示多项数值」页开始）。
    pub fn open(&mut self) {
        self.open = true;
        self.tab = Tab::Tech;
        self.message.clear();
    }

    /// 画窗口；返回 true 表示配置被改动（调用方负责落盘 + 同步各屏）。
    pub fn show(&mut self, ctx: &egui::Context, cfg: &mut Config) -> bool {
        if !self.open {
            return false;
        }
        // 传感器清单按需刷新（3 秒一次，避免每帧都去锁监控快照）。
        let now = mono_secs();
        if self.open && now - self.sensors_at > 3.0 {
            self.sensors = crate::hwmon::monitor()
                .list()
                .into_iter()
                .map(|s| {
                    let label = format!("{} · {}", s.hw_name, s.name);
                    (s.name, label)
                })
                .collect();
            self.sensors_at = now;
        }

        let mut changed = false;
        let mut open = self.open;
        egui::Window::new("自定义显示内容")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(820.0)
            .min_width(660.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.selectable_label(self.tab == Tab::Tech, "  显示多项数值  ").clicked() {
                        self.tab = Tab::Tech;
                    }
                    if ui.selectable_label(self.tab == Tab::Simple, "  显示两项图表  ").clicked() {
                        self.tab = Tab::Simple;
                    }
                    if ui.selectable_label(self.tab == Tab::Visual, "  图形化编辑  ").clicked() {
                        self.tab = Tab::Visual;
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(600.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let c = match self.tab {
                            Tab::Tech => self.tech_tab(ui, cfg),
                            Tab::Simple => self.simple_tab(ui, cfg),
                            Tab::Visual => self.visual_tab(ui, cfg),
                        };
                        changed |= c;
                    });
            });
        self.open = open;
        changed
    }

    // ------------------------------------------------------------ 多项数值页

    fn tech_tab(&mut self, ui: &mut Ui, cfg: &mut Config) -> bool {
        let mut changed = false;
        ensure_len(&mut cfg.custom_selected_displayname_tech, TECH_ROWS);
        ensure_len(&mut cfg.custom_selected_names_tech, TECH_ROWS);
        ui.label("下方「项目」是硬件监控里的传感器名称；编辑即生效并写入配置文件。");
        ui.add_space(4.0);
        egui::Grid::new("custom_tech_grid")
            .num_columns(3)
            .striped(true)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("名称").strong());
                ui.label(egui::RichText::new("项目（传感器）").strong());
                ui.label("");
                ui.end_row();
                for i in 0..TECH_ROWS {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut cfg.custom_selected_displayname_tech[i])
                            .desired_width(140.0)
                            .hint_text(format!("名称{}", i + 1)),
                    );
                    changed |= r.changed();
                    ui.horizontal(|ui| {
                        let mut v = cfg.custom_selected_names_tech[i].clone();
                        if self.sensor_combo(ui, &mut v, ("tech_sensor", i)) {
                            cfg.custom_selected_names_tech[i] = v;
                            changed = true;
                        }
                        if !cfg.custom_selected_names_tech[i].is_empty()
                            && ui.small_button("清除").clicked()
                        {
                            cfg.custom_selected_names_tech[i].clear();
                            changed = true;
                        }
                    });
                    ui.end_row();
                }
            });

        ui.add_space(8.0);
        ui.label(egui::RichText::new("完全自定义模板代码（MiniMark）：").strong());
        let r = ui.add(
            egui::TextEdit::multiline(&mut cfg.full_custom_template)
                .desired_rows(10)
                .desired_width(f32::INFINITY)
                .code_editor(),
        );
        changed |= r.changed();

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("插入命令：");
            egui::ComboBox::from_id_salt("custom_cmd_kind")
                .selected_text(CMD_TYPES[self.cmd_kind % CMD_TYPES.len()].1)
                .width(130.0)
                .show_ui(ui, |ui| {
                    for (i, (_, label)) in CMD_TYPES.iter().enumerate() {
                        ui.selectable_value(&mut self.cmd_kind, i, *label);
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.cmd_arg)
                    .desired_width(300.0)
                    .hint_text("参数，如 p:文字 / c:#ff0000 / m:8 8 / v:1 {:.1f}"),
            );
            if ui.button("插入").clicked() {
                let letter = CMD_TYPES[self.cmd_kind % CMD_TYPES.len()].0;
                let arg = self.cmd_arg.trim();
                if !cfg.full_custom_template.is_empty()
                    && !cfg.full_custom_template.ends_with('\n')
                {
                    cfg.full_custom_template.push('\n');
                }
                cfg.full_custom_template.push_str(letter);
                if !arg.is_empty() {
                    cfg.full_custom_template.push(' ');
                    cfg.full_custom_template.push_str(arg);
                }
                cfg.full_custom_template.push('\n');
                changed = true;
                self.cmd_arg.clear();
            }
        });

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if ui.button("科技").on_hover_text("带背景图与 Orbitron 字体的示例").clicked() {
                cfg.full_custom_template = EXAMPLE_TECH.to_string();
                changed = true;
                self.message = "已载入「科技」示例模板".to_string();
            }
            if ui.button("简单").on_hover_text("三行文字 + 数值的示例").clicked() {
                cfg.full_custom_template = EXAMPLE_SIMPLE.to_string();
                changed = true;
                self.message = "已载入「简单」示例模板".to_string();
            }
            if ui.button("清空模板").clicked() {
                cfg.full_custom_template.clear();
                changed = true;
                self.message = "模板已清空".to_string();
            }
            if ui.button("查看模板错误").clicked() {
                let errs = validate_template(&cfg.full_custom_template);
                self.message = if errs.is_empty() {
                    "OK：模板可以渲染".to_string()
                } else {
                    errs.join("；")
                };
            }
        });

        if !self.message.is_empty() {
            let ok = self.message.starts_with("OK") || self.message.starts_with("已载入");
            let color = if ok {
                egui::Color32::from_rgb(0, 140, 0)
            } else {
                egui::Color32::from_rgb(200, 60, 0)
            };
            ui.colored_label(color, &self.message);
        }

        ui.add_space(8.0);
        ui.label(egui::RichText::new("实时预览（逻辑屏 160×80，放大显示）").strong());
        self.draw_preview(ui, cfg);
        ui.weak("说明：v 后面的数字对应上表第 N 行的「项目」；f/i 的字体/图片路径相对程序目录。");
        changed
    }

    fn draw_preview(&mut self, ui: &mut Ui, cfg: &Config) {
        let rgb = render_preview(cfg);
        let sig = format!(
            "{}|{:?}|{:?}|{}",
            cfg.full_custom_template,
            cfg.custom_selected_names_tech,
            cfg.custom_selected_displayname_tech,
            (mono_secs() * 2.0) as u64
        );
        if self.tex.is_none() || self.tex_sig != sig {
            let img = egui::ColorImage::from_rgb(
                [config::SHOW_WIDTH as usize, config::SHOW_HEIGHT as usize],
                &rgb,
            );
            match &mut self.tex {
                Some(t) => t.set(img, egui::TextureOptions::NEAREST),
                None => {
                    self.tex =
                        Some(ui.ctx().load_texture("custom_preview", img, egui::TextureOptions::NEAREST));
                }
            }
            self.tex_sig = sig;
        }
        if let Some(t) = &self.tex {
            ui.add(egui::Image::new(egui::load::SizedTexture::new(
                t.id(),
                egui::vec2(config::SHOW_WIDTH as f32 * 3.0, config::SHOW_HEIGHT as f32 * 3.0),
            )));
        }
    }

    /// 传感器下拉；返回 true 表示选中项变了。
    fn sensor_combo(&self, ui: &mut Ui, value: &mut String, id: (&str, usize)) -> bool {
        let selected = if value.trim().is_empty() {
            "（未选择）".to_string()
        } else {
            value.clone()
        };
        let mut changed = false;
        egui::ComboBox::from_id_salt(id)
            .width(320.0)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if ui.selectable_label(value.is_empty(), "（未选择）").clicked() {
                        value.clear();
                        changed = true;
                    }
                    for (key, label) in &self.sensors {
                        if ui.selectable_label(value == key, label).clicked() {
                            *value = key.clone();
                            changed = true;
                        }
                    }
                });
            });
        changed
    }

    // ------------------------------------------------------------ 两项图表页

    fn simple_tab(&mut self, ui: &mut Ui, cfg: &mut Config) -> bool {
        let mut changed = false;
        ensure_len(&mut cfg.custom_selected_displayname, SIMPLE_ROWS);
        ensure_len(&mut cfg.custom_selected_names, SIMPLE_ROWS);
        ui.label("供第 7 页「自定义显示两项图表」使用：每行一个名称 + 一个硬件传感器，显示为文字 + 两条柱状图。");
        ui.add_space(4.0);
        egui::Grid::new("custom_simple_grid")
            .num_columns(2)
            .striped(true)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("名称").strong());
                ui.label(egui::RichText::new("项目（传感器）").strong());
                ui.end_row();
                for i in 0..SIMPLE_ROWS {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut cfg.custom_selected_displayname[i])
                            .desired_width(140.0)
                            .hint_text(format!("名称{}", i + 1)),
                    );
                    changed |= r.changed();
                    ui.horizontal(|ui| {
                        let mut v = cfg.custom_selected_names[i].clone();
                        if self.sensor_combo(ui, &mut v, ("simple_sensor", i)) {
                            cfg.custom_selected_names[i] = v;
                            changed = true;
                        }
                        if !cfg.custom_selected_names[i].is_empty() && ui.small_button("清除").clicked() {
                            cfg.custom_selected_names[i].clear();
                            changed = true;
                        }
                    });
                    ui.end_row();
                }
            });
        changed
    }

    // ------------------------------------------------------------ 图形化编辑页

    fn visual_tab(&mut self, ui: &mut Ui, cfg: &mut Config) -> bool {
        let mut changed = false;
        ui.label("双击列表项不可用，这里用「类型下拉 + 参数」逐行编辑；结果与「显示多项数值」页共享同一模板。");
        ui.weak("数值项格式例：{:.1f}（保留 1 位小数），留空则原样显示；锚点：la/ra/ma 顶对齐，ls/rs/ms 基线，lb/rb 底部，ct 居中。");
        ui.add_space(4.0);

        let parsed = parse_cmds(&cfg.full_custom_template);
        let mut cmds = parsed.clone();
        let mut delete: Option<usize> = None;

        egui::ScrollArea::vertical()
            .id_salt("visual_cmds")
            .max_height(360.0)
            .show(ui, |ui| {
                egui::Grid::new("visual_cmd_grid")
                    .num_columns(4)
                    .striped(true)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        for (i, (cmd, arg)) in cmds.iter_mut().enumerate() {
                            ui.label(format!("{}", i + 1));
                            let mut kind = CMD_TYPES
                                .iter()
                                .position(|(l, _)| *l == cmd.as_str())
                                .unwrap_or(0);
                            egui::ComboBox::from_id_salt(("visual_kind", i))
                                .selected_text(CMD_TYPES[kind].1)
                                .width(120.0)
                                .show_ui(ui, |ui| {
                                    for (k, (_, label)) in CMD_TYPES.iter().enumerate() {
                                        ui.selectable_value(&mut kind, k, *label);
                                    }
                                });
                            *cmd = CMD_TYPES[kind % CMD_TYPES.len()].0.to_string();
                            let r = ui.add(
                                egui::TextEdit::singleline(arg)
                                    .desired_width(360.0)
                                    .hint_text("参数"),
                            );
                            if r.changed() {
                                changed |= false; // 重建模板后由下方整体比较置位
                            }
                            if ui.small_button("删除").clicked() {
                                delete = Some(i);
                            }
                            ui.end_row();
                        }
                    });
            });
        if let Some(i) = delete {
            cmds.remove(i);
        }
        if cmds != parsed {
            cfg.full_custom_template = cmds_to_template(&cmds);
            changed = true;
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("添加元素：");
            egui::ComboBox::from_id_salt("visual_add_kind")
                .selected_text(CMD_TYPES[self.visual_kind % CMD_TYPES.len()].1)
                .width(120.0)
                .show_ui(ui, |ui| {
                    for (k, (_, label)) in CMD_TYPES.iter().enumerate() {
                        ui.selectable_value(&mut self.visual_kind, k, *label);
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.visual_arg)
                    .desired_width(260.0)
                    .hint_text("参数，如 p:文字 / m:8 8 / c:#ff0000"),
            );
            if ui.button("添加").clicked() {
                let letter = CMD_TYPES[self.visual_kind % CMD_TYPES.len()].0;
                let arg = self.visual_arg.trim().to_string();
                let mut all = parse_cmds(&cfg.full_custom_template);
                all.push((letter.to_string(), arg));
                cfg.full_custom_template = cmds_to_template(&all);
                self.visual_arg.clear();
                changed = true;
            }
        });
        changed
    }
}

// ------------------------------------------------------------ 纯函数（可单测）

fn ensure_len(v: &mut Vec<String>, n: usize) {
    while v.len() < n {
        v.push(String::new());
    }
}

/// 把模板拆成（命令字母，参数）列表；跳过空行。
fn parse_cmds(template: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in template.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let mut it = t.splitn(2, char::is_whitespace);
        let cmd = it.next().unwrap_or("").to_string();
        let arg = it.next().unwrap_or("").trim().to_string();
        out.push((cmd, arg));
    }
    out
}

fn cmds_to_template(cmds: &[(String, String)]) -> String {
    cmds.iter()
        .map(|(c, a)| if a.is_empty() { c.clone() } else { format!("{c} {a}") })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 轻量模板校验：只做能立即判断的结构检查（未知指令/缺参数/颜色格式）。
/// MiniMark 解析器对错误指令是静默忽略的（与 Python 一致），这里提前告诉用户。
fn validate_template(template: &str) -> Vec<String> {
    if template.trim().is_empty() {
        return vec!["模板为空".to_string()];
    }
    let mut errs = Vec::new();
    for (i, line) in template.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let (cmd, arg) = match t.split_once(char::is_whitespace) {
            Some((c, a)) => (c, a.trim()),
            None => (t, ""),
        };
        let ln = i + 1;
        if !KNOWN_CMDS.contains(&cmd) {
            errs.push(format!("第 {ln} 行未知指令「{cmd}」会被忽略"));
            continue;
        }
        match cmd {
            "m" | "t" | "r" | "l" | "o" => {
                let nums: Vec<&str> = arg.split_whitespace().collect();
                let need = match cmd {
                    "m" | "t" => 2,
                    "o" => 3,
                    _ => 4,
                };
                if nums.len() < need || nums.iter().take(need).any(|x| x.parse::<i32>().is_err()) {
                    errs.push(format!("第 {ln} 行 {cmd} 需要 {need} 个整数参数"));
                }
            }
            "c" => {
                let body = arg.trim_start_matches('#');
                if body.is_empty() || !body.chars().all(|c| c.is_ascii_hexdigit()) {
                    errs.push(format!("第 {ln} 行颜色「{arg}」不是有效的 #rrggbb/#rgb"));
                }
            }
            "p" | "v" | "a" | "f" | "i" | "g" => {
                if arg.is_empty() {
                    errs.push(format!("第 {ln} 行 {cmd} 缺少参数"));
                }
            }
            _ => {}
        }
    }
    errs
}

/// 用当前 `Config` 的「多项数值」传感器与模板渲染一帧预览（与真机页同一套 MiniMark 解析器）。
fn render_preview(cfg: &Config) -> Vec<u8> {
    let lines: Vec<String> = cfg
        .full_custom_template
        .lines()
        .map(|s| s.trim_end_matches('\r').to_string())
        .collect();
    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (255, 255, 255));
    if !cfg.full_custom_template.trim().is_empty() {
        let records = preview_records(cfg);
        let mut parser = crate::render::minimark::Parser::new();
        parser.reset();
        parser.render(&mut canvas, &lines, Some(&records), Some(mono_secs()));
    }
    crate::device::frame::canvas_to_rgb888(&canvas)
}

/// 预览用变量表：与真机页 `build_records` 一致，取 `custom_selected_names_tech`（变量 v1..）。
fn preview_records(cfg: &Config) -> crate::render::minimark::RecordDict {
    let m = crate::hwmon::monitor();
    let mut map: HashMap<String, (String, Option<String>)> = HashMap::new();
    for (i, name) in cfg.custom_selected_names_tech.iter().enumerate() {
        let idx = (i + 1).to_string();
        if name.trim().is_empty() {
            map.insert(idx, ("--".to_string(), None));
            continue;
        }
        let (v, s) = m.value_formatted(name.trim());
        map.insert(idx, (s, v.map(|x| format!("{x:.1}"))));
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_rebuild_cmds_round_trips() {
        let t = "m 8 8\np CPU\nv 1 {:.1f}\nc #ff0000";
        let cmds = parse_cmds(t);
        assert_eq!(cmds.len(), 4);
        assert_eq!(cmds[0], ("m".to_string(), "8 8".to_string()));
        assert_eq!(cmds[1], ("p".to_string(), "CPU".to_string()));
        assert_eq!(cmds[2], ("v".to_string(), "1 {:.1f}".to_string()));
        assert_eq!(cmds_to_template(&cmds), t);
    }

    #[test]
    fn validation_flags_unknown_and_bad_args() {
        assert!(validate_template("").len() == 1);
        assert!(validate_template("m 1 2\np hi\nv 1 {:.1f}\nc #ffaa00").is_empty());
        let e = validate_template("z foo\nm 1\nc red");
        assert_eq!(e.len(), 3, "{e:?}");
        assert!(e[0].contains("未知指令"));
        assert!(e[1].contains("整数参数"));
        assert!(e[2].contains("颜色"));
    }

    #[test]
    fn preview_is_160x80_rgb() {
        let mut cfg = Config::default();
        cfg.full_custom_template = "m 4 4\np HI\nc #ff0000".to_string();
        let rgb = render_preview(&cfg);
        assert_eq!(rgb.len(), (config::SHOW_WIDTH * config::SHOW_HEIGHT * 3) as usize);
    }

    #[test]
    fn ensure_len_pads_only() {
        let mut v = vec!["a".to_string()];
        ensure_len(&mut v, 3);
        assert_eq!(v, vec!["a", "", ""]);
        ensure_len(&mut v, 2);
        assert_eq!(v.len(), 3);
    }
}

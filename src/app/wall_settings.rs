//! 显示墙（电视墙）设置与独立配置文件 `MSU2_MINI_wall.json`。
//!
//! 对应 Python `MSU2_MINI_V2.py` 的 `_wall_load_config` / `_wall_save` /
//! `_wall_refresh_layout`（显示墙设置 → 布局 / 显示方式）。
//! 字段：`wall_rows`、`wall_cols`、`mode`（widget/canvas）、`wall_show_live`（1/0）。
//! 每次改动即时写盘（规则 3），下次启动自动恢复。

use std::path::PathBuf;

use eframe::egui::{self, Ui};

/// 显示墙渲染方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WallMode {
    /// 每格一个独立控件（对应 Python「控件方式」）。
    #[default]
    Widget,
    /// 整面墙在一个统一区域里绘制（对应 Python「画布方式」）。
    Canvas,
}

impl WallMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            WallMode::Widget => "widget",
            WallMode::Canvas => "canvas",
        }
    }

    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "canvas" => WallMode::Canvas,
            _ => WallMode::Widget,
        }
    }
}

/// 显示墙设置（独立于主配置/每屏配置）。
#[derive(Debug, Clone, PartialEq)]
pub struct WallSettings {
    /// 纵向行数；0 表示没有保存过（使用推荐布局）。
    pub rows: u32,
    /// 横向列数；0 表示没有保存过。
    pub cols: u32,
    pub mode: WallMode,
    /// 在显示器格子内显示实时预览（关闭后仅显示设备名称占位）。
    pub show_live: bool,
}

impl Default for WallSettings {
    fn default() -> Self {
        Self {
            rows: 0,
            cols: 0,
            mode: WallMode::Widget,
            show_live: true,
        }
    }
}

impl WallSettings {
    /// `config/MSU2_MINI_wall.json`（与 Python `get_config_dir()` 同目录）。
    pub fn path() -> PathBuf {
        crate::util::paths::config_dir().join("MSU2_MINI_wall.json")
    }

    /// 从 JSON 文本解析；缺字段按默认值（Python `_wall_load_config` 语义：坏文件回默认）。
    pub fn from_json_str(s: &str) -> Self {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else {
            return Self::default();
        };
        let rows = v
            .get("wall_rows")
            .and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(0)
            .min(8) as u32;
        let cols = v
            .get("wall_cols")
            .and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(0)
            .min(8) as u32;
        let mode = WallMode::parse(v.get("mode").and_then(|x| x.as_str()).unwrap_or("widget"));
        // Python: show_live = bool(int(data.get("wall_show_live", 1)))
        let show_live = match v.get("wall_show_live") {
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(1) != 0,
            Some(serde_json::Value::String(s)) => s.trim() != "0" && !s.trim().is_empty(),
            _ => true,
        };
        Self {
            rows,
            cols,
            mode,
            show_live,
        }
    }

    pub fn to_json_string(&self) -> String {
        let live = if self.show_live { 1 } else { 0 };
        format!(
            "{{\"wall_rows\":{},\"wall_cols\":{},\"mode\":\"{}\",\"wall_show_live\":{}}}",
            self.rows,
            self.cols,
            self.mode.as_str(),
            live
        )
    }

    /// 启动时读取；文件不存在/损坏 → 默认值。
    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(s) => Self::from_json_str(&s),
            Err(_) => Self::default(),
        }
    }

    /// 原子写盘（先写 `.tmp` 再 rename，对应 Python `os.replace`）。
    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let body = self.to_json_string();
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// 已连接屏幕数 n 下所有「行×列 ≥ n」的组合（1..=max(1,n)），最接近正方形者排前面。
    pub fn layout_combos(n: usize) -> Vec<(u32, u32)> {
        let maxv = n.max(1) as u32;
        let mut combos: Vec<(u32, u32)> = Vec::new();
        for r in 1..=maxv {
            for c in 1..=maxv {
                if r * c >= n as u32 {
                    combos.push((r, c));
                }
            }
        }
        combos.sort_by_key(|&(r, c)| ((r as i64 - c as i64).unsigned_abs(), r * c));
        combos
    }

    /// 推荐布局：行×列 ≥ 屏数里最接近方形（并列取面积小）。
    pub fn recommended(n: usize) -> (u32, u32) {
        Self::layout_combos(n).into_iter().next().unwrap_or((1, 1))
    }

    /// 生效布局：保存的组合在当前屏数下合法则用它（`r,c<=n` 且 `r*c>=n`），
    /// 否则临时用推荐布局（不覆盖保存值，屏数恢复后自动还原——与 Python 一致）。
    pub fn effective_layout(&self, n: usize) -> (u32, u32) {
        let maxv = n.max(1) as u32;
        if self.rows >= 1
            && self.cols >= 1
            && self.rows <= maxv
            && self.cols <= maxv
            && self.rows * self.cols >= n as u32
        {
            (self.rows, self.cols)
        } else {
            Self::recommended(n)
        }
    }

    /// 手动调行列且不满足 行×列≥屏数 时自动补足（对应 Python `_on_wall_rc_changed`）。
    pub fn adjust_layout(rows: u32, cols: u32, n: usize) -> (u32, u32) {
        let need = n.max(1) as u32;
        let mut r = rows.clamp(1, 8);
        let mut c = cols.clamp(1, 8);
        if r * c < need {
            let need_rows = (need + c - 1) / c;
            if need_rows != r {
                r = need_rows.clamp(1, 8);
            } else {
                c = ((need + r - 1) / r).clamp(1, 8);
            }
        }
        if r * c < need {
            c = ((need + r - 1) / r).clamp(1, 8);
        }
        (r, c)
    }
}

/// 「显示墙设置」窗口。
#[derive(Debug, Default)]
pub struct WallDialog {
    pub open: bool,
    tab: u8,
    message: String,
}

impl WallDialog {
    pub fn open(&mut self) {
        self.open = true;
        self.tab = 0;
        self.message.clear();
    }

    /// 画设置窗口；返回 true 表示设置变了（调用方即时落盘）。
    pub fn show(&mut self, ctx: &egui::Context, wall: &mut WallSettings, n: usize) -> bool {
        if !self.open {
            return false;
        }
        let mut changed = false;
        let mut open = self.open;
        egui::Window::new("显示墙设置")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.selectable_label(self.tab == 0, "  布局  ").clicked() {
                        self.tab = 0;
                    }
                    if ui.selectable_label(self.tab == 1, "  显示方式  ").clicked() {
                        self.tab = 1;
                    }
                });
                ui.separator();
                let c = if self.tab == 0 {
                    self.layout_tab(ui, wall, n)
                } else {
                    self.mode_tab(ui, wall)
                };
                changed |= c;
                if !self.message.is_empty() {
                    ui.add_space(4.0);
                    ui.weak(&self.message);
                }
            });
        self.open = open;
        changed
    }

    fn layout_tab(&mut self, ui: &mut Ui, wall: &mut WallSettings, n: usize) -> bool {
        let mut changed = false;
        ui.label("显示墙布局设置：根据已连接屏幕数量，选择横向/纵向排布方式。");
        ui.add_space(2.0);
        ui.label(egui::RichText::new(format!("已连接屏幕数量：{n} 台")).weak());

        let combos = WallSettings::layout_combos(n);
        let eff = wall.effective_layout(n);
        let sel = combos.iter().position(|&x| x == eff);
        let mut picked_quick: Option<usize> = None;
        ui.horizontal(|ui| {
            ui.label("快速布局:");
            let text = match sel {
                Some(i) => format!("{} 行 × {} 列", combos[i].0, combos[i].1),
                None => "自定义".to_string(),
            };
            egui::ComboBox::from_id_salt("wall_quick")
                .width(160.0)
                .selected_text(text)
                .show_ui(ui, |ui| {
                    for (i, (r, c)) in combos.iter().enumerate() {
                        if ui
                            .selectable_label(sel == Some(i), format!("{r} 行 × {c} 列"))
                            .clicked()
                        {
                            picked_quick = Some(i);
                        }
                    }
                });
        });
        if let Some(i) = picked_quick {
            let (r, c) = combos[i];
            if (wall.rows, wall.cols) != (r, c) {
                wall.rows = r;
                wall.cols = c;
                changed = true;
                self.message = format!("已选择 {r} 行 × {c} 列");
            }
        }

        // 行列微调（1..=8；不满足 行×列≥屏数 自动补足）
        let mut rows_now = if wall.rows == 0 { eff.0 } else { wall.rows };
        let mut cols_now = if wall.cols == 0 { eff.1 } else { wall.cols };
        let mut manual_changed = false;
        ui.horizontal(|ui| {
            ui.label("纵向行数:");
            manual_changed |= ui
                .add(egui::DragValue::new(&mut rows_now).range(1..=8))
                .changed();
            ui.add_space(12.0);
            ui.label("横向列数:");
            manual_changed |= ui
                .add(egui::DragValue::new(&mut cols_now).range(1..=8))
                .changed();
        });
        if manual_changed {
            let (r, c) = WallSettings::adjust_layout(rows_now, cols_now, n);
            wall.rows = r;
            wall.cols = c;
            changed = true;
            if (r, c) != (rows_now, cols_now) {
                self.message = format!("行×列 不满足屏数，已自动补足为 {r} 行 × {c} 列");
            } else {
                self.message = format!("布局：{r} 行 × {c} 列");
            }
        }
        ui.add_space(4.0);
        ui.weak("提示：行数 × 列数 应 ≥ 已连接屏幕数，多余的格子会留空；屏幕掉线/重连期间保留当前布局，不会被自动覆盖。");
        changed
    }

    fn mode_tab(&mut self, ui: &mut Ui, wall: &mut WallSettings) -> bool {
        let mut changed = false;
        ui.label("选择显示墙的渲染方式：");
        ui.add_space(2.0);
        egui::ComboBox::from_id_salt("wall_mode")
            .width(300.0)
            .selected_text(match wall.mode {
                WallMode::Widget => "控件方式（每格一个控件）",
                WallMode::Canvas => "画布方式（统一绘制，更省资源）",
            })
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(wall.mode == WallMode::Widget, "控件方式（每格一个控件）")
                    .clicked()
                {
                    wall.mode = WallMode::Widget;
                    changed = true;
                }
                if ui
                    .selectable_label(wall.mode == WallMode::Canvas, "画布方式（统一绘制，更省资源）")
                    .clicked()
                {
                    wall.mode = WallMode::Canvas;
                    changed = true;
                }
            });
        ui.weak("提示：小屏数量多时，画布方式在一个区域里统一绘制所有预览，减少控件数量；两种方式都实时刷新。");
        ui.add_space(6.0);
        if ui
            .checkbox(&mut wall.show_live, "在显示器标签内显示实时内容（关闭后仅显示设备名称占位）")
            .changed()
        {
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommended_layouts_match_python_ordering() {
        assert_eq!(WallSettings::recommended(0), (1, 1));
        assert_eq!(WallSettings::recommended(1), (1, 1));
        // Python: 在 r,c ∈ 1..=n 且 r*c>=n 里按 (|r-c|, r*c) 排序，最接近方形者优先 → 2/3/4 屏都选 2×2
        assert_eq!(WallSettings::recommended(2), (2, 2));
        assert_eq!(WallSettings::recommended(3), (2, 2));
        assert_eq!(WallSettings::recommended(4), (2, 2));
        assert_eq!(WallSettings::recommended(5), (3, 3));
        assert_eq!(WallSettings::recommended(6), (3, 3));
    }

    #[test]
    fn json_round_trip_and_defaults() {
        let mut w = WallSettings::default();
        assert_eq!(w.rows, 0);
        assert!(w.show_live);
        w.rows = 3;
        w.cols = 4;
        w.mode = WallMode::Canvas;
        w.show_live = false;
        let s = w.to_json_string();
        assert_eq!(s, "{\"wall_rows\":3,\"wall_cols\":4,\"mode\":\"canvas\",\"wall_show_live\":0}");
        let back = WallSettings::from_json_str(&s);
        assert_eq!(back, w);
        let def = WallSettings::from_json_str("{}");
        assert_eq!(def, WallSettings::default());
        let bad = WallSettings::from_json_str("not json");
        assert_eq!(bad, WallSettings::default());
        assert!(WallSettings::from_json_str("{\"wall_rows\":2,\"wall_cols\":1,\"wall_show_live\":1}").show_live);
    }

    #[test]
    fn effective_layout_keeps_saved_when_fit_else_recommends() {
        let w = WallSettings { rows: 2, cols: 1, ..Default::default() };
        assert_eq!(w.effective_layout(2), (2, 1));
        // 掉线剩 1 台：2×1 不合法（rows<=n 不满足），临时推荐 1×1，但保存值未改
        assert_eq!(w.effective_layout(1), (1, 1));
        assert_eq!((w.rows, w.cols), (2, 1));
        let none = WallSettings::default();
        assert_eq!(none.effective_layout(2), (2, 2));
    }

    #[test]
    fn adjust_ensures_capacity() {
        assert_eq!(WallSettings::adjust_layout(1, 1, 4), (4, 1));
        assert_eq!(WallSettings::adjust_layout(2, 1, 2), (2, 1));
        assert_eq!(WallSettings::adjust_layout(1, 3, 5), (2, 3));
        assert_eq!(WallSettings::adjust_layout(3, 3, 2), (3, 3));
    }
}

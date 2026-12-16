//! 配色方案库（与 Python 原版一致）：261 个内置色系 + 用户自定义方案。
//!
//! - `BUILTIN` 数据表来自 [`color_schemes_data::BUILTIN`]（由
//!   `scaffold/gen_schemes.py` 从 Python 原版导出，原样 261 套 / 2057 色）。
//! - 自定义方案以 JSON 对象文本保存在 [`Config::custom_color_schemes`] 里，
//!   形如 `{"我的方案":["#ff0000","#00ff00"]}`；Python 旧配置里该字段是对象，
//!   [`crate::config::store::read_config_file`] 读入时会自动转成字符串。
//! - 与 Python `get_all_color_schemes()` 同语义：自定义方案同名时覆盖内置方案。

use std::fmt::Write as _;

use super::color_schemes_data::BUILTIN;
use super::settings::Config;

/// 一个配色方案：名字 + 颜色列表（#rrggbb，小写）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorScheme {
    pub name: String,
    pub colors: Vec<String>,
    /// 是否内置（内置方案在管理页只读，但可被同名自定义方案覆盖）。
    pub builtin: bool,
}

impl ColorScheme {
    /// 颜色数；0 表示空方案。
    pub fn len(&self) -> usize {
        self.colors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.colors.is_empty()
    }
}

/// 把颜色文本规范成 `#rrggbb` 小写；非法返回 None。接受 `ff0000` / `#FF0000`。
pub fn normalize_hex(text: &str) -> Option<String> {
    let part = text.trim().trim_start_matches('#');
    if part.len() != 6 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", part.to_ascii_lowercase()))
}

/// 把逗号/换行分隔的颜色文本解析成 `#rrggbb` 列表，非法项忽略（Python `parse_color_list`）。
pub fn parse_color_list(text: &str) -> Vec<String> {
    text.replace(['\r', '\n'], ",")
        .split(',')
        .filter_map(normalize_hex)
        .collect()
}

/// 内置方案数（261）。
pub fn builtin_count() -> usize {
    BUILTIN.len()
}

/// 内置方案颜色总数（2057）。
pub fn builtin_color_count() -> usize {
    BUILTIN.iter().map(|(_, v)| v.len()).sum()
}

/// 某个名字是否是内置方案。
pub fn is_builtin(name: &str) -> bool {
    BUILTIN.iter().any(|(n, _)| *n == name)
}

/// 解析自定义方案 JSON（缺失/非法返回空表）。值可为字符串数组或逗号分隔字符串。
pub fn parse_custom(raw: &str) -> Vec<(String, Vec<String>)> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let Some(obj) = v.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, val) in obj {
        let colors: Vec<String> = match val {
            serde_json::Value::Array(arr) => arr
                .iter()
                .filter_map(|x| x.as_str())
                .filter_map(normalize_hex)
                .collect(),
            serde_json::Value::String(s) => parse_color_list(s),
            _ => Vec::new(),
        };
        if colors.is_empty() {
            continue;
        }
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        out.push((name.to_string(), colors));
    }
    out
}

/// 全部方案：先内置（原顺序），后自定义新增；同名自定义覆盖内置颜色但保留内置顺序。
pub fn all_schemes(raw: &str) -> Vec<ColorScheme> {
    let mut out: Vec<ColorScheme> = BUILTIN
        .iter()
        .map(|(n, cols)| ColorScheme {
            name: (*n).to_string(),
            colors: cols.iter().map(|c| (*c).to_string()).collect(),
            builtin: true,
        })
        .collect();
    for (name, colors) in parse_custom(raw) {
        if let Some(slot) = out.iter_mut().find(|s| s.name == name) {
            slot.colors = colors;
        } else {
            out.push(ColorScheme {
                name,
                colors,
                builtin: false,
            });
        }
    }
    out
}

/// 按名字取方案颜色（找不到返回 None）。
pub fn get_scheme(raw: &str, name: &str) -> Option<Vec<String>> {
    all_schemes(raw).into_iter().find(|s| s.name == name).map(|s| s.colors)
}

/// 自定义方案名列表（管理页用来判断只读/可删）。
pub fn custom_names(raw: &str) -> Vec<String> {
    parse_custom(raw).into_iter().map(|(n, _)| n).collect()
}

/// 写回自定义方案表（JSON 字符串，保持插入顺序：已有的同名替换，其余按名字排序）。
pub fn write_custom(cfg: &mut Config, custom: &[(String, Vec<String>)]) {
    let mut map = serde_json::Map::new();
    for (name, colors) in custom {
        let arr: Vec<serde_json::Value> = colors
            .iter()
            .filter_map(|c| normalize_hex(c))
            .map(serde_json::Value::String)
            .collect();
        if !arr.is_empty() {
            map.insert(name.clone(), serde_json::Value::Array(arr));
        }
    }
    let mut out = String::from("{");
    let mut first = true;
    for (k, v) in &map {
        if !first {
            out.push(',');
        }
        first = false;
        let _ = write!(out, "{}:{}", serde_json::Value::String(k.clone()), v);
    }
    out.push('}');
    cfg.custom_color_schemes = out;
}

/// 新增或覆盖一个自定义方案；颜色为空/名字为空时不动并返回 false。
pub fn save_custom(cfg: &mut Config, name: &str, colors: &[String]) -> bool {
    let name = name.trim();
    let colors: Vec<String> = colors.iter().filter_map(|c| normalize_hex(c)).collect();
    if name.is_empty() || colors.is_empty() {
        return false;
    }
    let mut custom: Vec<(String, Vec<String>)> = parse_custom(&cfg.custom_color_schemes)
        .into_iter()
        .filter(|(n, _)| n != name)
        .collect();
    custom.push((name.to_string(), colors));
    custom.sort_by(|a, b| a.0.cmp(&b.0));
    write_custom(cfg, &custom);
    true
}

/// 删除一个自定义方案（内置名字拒绝删除，返回 false）。
pub fn remove_custom(cfg: &mut Config, name: &str) -> bool {
    if is_builtin(name) {
        return false;
    }
    let mut custom = parse_custom(&cfg.custom_color_schemes);
    let before = custom.len();
    custom.retain(|(n, _)| n != name);
    if custom.len() == before {
        return false;
    }
    write_custom(cfg, &custom);
    true
}

/// 重命名自定义方案（内置或不存在/目标空 → false）。
pub fn rename_custom(cfg: &mut Config, old: &str, new: &str) -> bool {
    let new = new.trim();
    if is_builtin(old) || new.is_empty() || old == new {
        return false;
    }
    let mut custom = parse_custom(&cfg.custom_color_schemes);
    let Some(pos) = custom.iter().position(|(n, _)| n == old) else {
        return false;
    };
    let colors = custom.remove(pos).1;
    custom.retain(|(n, _)| n != new);
    custom.push((new.to_string(), colors));
    custom.sort_by(|a, b| a.0.cmp(&b.0));
    write_custom(cfg, &custom);
    true
}

/// 方案某色块在深色/浅色背景上该用黑字还是白字（供按钮文字用）。
pub fn is_dark_hex(hex: &str) -> bool {
    let (r, g, b) = super::color::hex2rgb_black(hex);
    let lum = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
    lum < 128.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_table_matches_python_counts() {
        assert_eq!(builtin_count(), 261);
        assert_eq!(builtin_color_count(), 2057);
        assert_eq!(BUILTIN[0].0, "经典方案");
        assert_eq!(BUILTIN[0].1, &["#ff8000", "#00ffff", "#eb8b8b"]);
        assert_eq!(BUILTIN[260].0, "谷物色系");
    }

    #[test]
    fn every_builtin_color_is_valid_hex() {
        for (name, cols) in BUILTIN {
            assert!(!cols.is_empty(), "{name} 为空");
            for c in cols.iter() {
                assert_eq!(normalize_hex(c).as_deref(), Some(*c), "{name}: {c}");
            }
        }
    }

    #[test]
    fn parse_color_list_ignores_garbage() {
        let v = parse_color_list(" #FF0000, 00ff00\n#12345, zz0000,#00FFFF ");
        assert_eq!(v, vec!["#ff0000", "#00ff00", "#00ffff"]);
    }

    #[test]
    fn custom_scheme_override_and_delete() {
        let mut cfg = Config::default();
        assert!(save_custom(&mut cfg, "我的方案", &["#FF0000".into(), "#00ff00".into()]));
        let all = all_schemes(&cfg.custom_color_schemes);
        assert_eq!(all.len(), 262);
        assert!(all.iter().any(|s| s.name == "我的方案" && s.len() == 2));
        assert!(get_scheme(&cfg.custom_color_schemes, "我的方案").is_some());
        // 覆盖内置：数量不变，颜色被替换
        assert!(save_custom(&mut cfg, "经典方案", &["#000000".into()]));
        let all = all_schemes(&cfg.custom_color_schemes);
        assert_eq!(all.len(), 262);
        assert_eq!(all[0].colors, vec!["#000000"]);
        // 内置不可删除、不可重命名
        assert!(!remove_custom(&mut cfg, "经典方案"));
        assert!(!rename_custom(&mut cfg, "经典方案", "新经典"));
        // 自定义可重命名
        assert!(rename_custom(&mut cfg, "我的方案", "改名方案"));
        assert!(get_scheme(&cfg.custom_color_schemes, "改名方案").is_some());
        assert!(remove_custom(&mut cfg, "改名方案"));
        assert!(get_scheme(&cfg.custom_color_schemes, "改名方案").is_none());
    }

    #[test]
    fn empty_custom_is_tolerated() {
        assert!(parse_custom("{}").is_empty());
        assert!(parse_custom("").is_empty());
        assert!(parse_custom("not json").is_empty());
        assert!(parse_custom("[1,2]").is_empty());
    }
}

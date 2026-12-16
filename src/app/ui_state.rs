//! 界面状态持久化：窗口几何、最大化、第一层标签。
//!
//! 对应 Python 版 `_ui_save_state()` / `_ui_load_state()`（`MSU2_MINI_V2.py:14840` / `:14859`）。
//!
//! **为什么单独存一个文件，而不是塞进主配置**：Python 版注释写得很清楚——
//! 「UI 状态独立配置文件（程序级，不受多屏 daemon 切换全局 config 影响）」。
//! 主配置会随多屏切换整体替换，窗口大小跟着跳会很莫名；而窗口几何只跟这台机器有关。
//!
//! 文件格式与 Python 保持一致（`<config_dir>/MSU2_MINI_ui.json`），
//! 字段 `geometry:[x,y,w,h]` / `maximized` / `top_tab`。
//! Python 还写 `show_info` / `auto_connect` 两项，那是它自己的界面元素，
//! Rust 界面没有对应控件，因此不写——但**读的时候不报错、写回时保留原值**，
//! 免得用户两个版本换着用时把对方的设置抹掉。

use std::path::PathBuf;

use crate::util::{log, paths};

/// 界面状态。
#[derive(Debug, Clone, PartialEq)]
pub struct UiState {
    /// 窗口外框位置与尺寸（`x, y, w, h`，单位：逻辑点）
    pub geometry: Option<[i32; 4]>,
    /// 是否最大化启动
    pub maximized: bool,
    /// 第一层标签索引（0 中控 / 1 电视墙 / 2 关于）
    pub top_tab: i32,
}

/// 界面布局版本号。
///
/// 改了「内容需要多大地方」之后必须 +1：旧文件里的 `geometry` 是按**上一版布局**
/// 存下来的（多数还是上一版的默认值，不是用户自己拖出来的），
/// 直接沿用会让用户一直看着一个和内容不匹配的窗口。
///
/// 规则：文件里的 `ui_rev` 小于当前值 → 丢弃 `geometry`、用新默认尺寸；
/// 用户拖一次窗口就会以新版本号重新记下来，之后照常记忆。
///
/// v1 → v2：默认窗口 1000x720 缩到 800x560（主控页改成定宽三栏后，
/// 原来那 1000 宽里有一大片空白，用户反馈「窗口太大」）。
///
/// v2 → v3：800 宽装不下定宽三栏（180+360+290+边距 ≈ 856），
/// egui 压缩最后一栏导致右栏文字被截；默认改成 880x580。
pub const UI_REV: i32 = 3;

impl Default for UiState {
    fn default() -> Self {
        Self {
            geometry: None,
            maximized: false,
            top_tab: 0,
        }
    }
}

/// 状态文件路径：`<config_dir>/MSU2_MINI_ui.json`（与 Python 同名同目录）。
pub fn state_path() -> PathBuf {
    paths::config_dir().join("MSU2_MINI_ui.json")
}

/// 读状态。文件缺失/损坏一律回落默认（Python 版同样是 `except → window.show()`）。
pub fn load() -> UiState {
    let path = state_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return UiState::default(),
        Err(e) => {
            log::warn(&format!("读取界面状态失败：{}（{e}）", path.display()));
            return UiState::default();
        }
    };
    let v: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            log::warn(&format!("界面状态不是合法 JSON：{}（{e}）", path.display()));
            return UiState::default();
        }
    };

    let geometry = v
        .get("geometry")
        .and_then(|g| g.as_array())
        .filter(|a| a.len() == 4)
        .and_then(|a| {
            let mut out = [0i32; 4];
            for (i, item) in a.iter().enumerate() {
                // Python 用 int()，这里宽容处理浮点（旧文件可能被别的工具改过）
                let n = item.as_i64().or_else(|| item.as_f64().map(|f| f as i64))?;
                out[i] = n.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            }
            Some(out)
        });

    // Python 存的是 0/1，也可能是 true/false，两种都认
    let flag = |k: &str| -> bool {
        match v.get(k) {
            Some(x) => x.as_bool().unwrap_or_else(|| x.as_i64().unwrap_or(0) != 0),
            None => false,
        }
    };

    // 旧版本布局存下来的几何不能用：那时的默认尺寸和现在的内容不匹配。
    // 缺 `ui_rev` 字段的更是老文件（v1 之前根本没写这个字段），一律丢弃。
    let rev = v.get("ui_rev").and_then(|x| x.as_i64()).unwrap_or(0);
    let mut geometry = geometry;
    if rev < UI_REV as i64 {
        if geometry.is_some() {
            log::info(&format!(
                "界面布局版本 {} → {}，丢弃旧窗口几何 {:?}，改用默认尺寸",
                rev, UI_REV, geometry
            ));
        }
        geometry = None;
    }

    UiState {
        geometry,
        maximized: flag("maximized"),
        top_tab: v.get("top_tab").and_then(|x| x.as_i64()).unwrap_or(0) as i32,
    }
}

/// 写状态（原子替换，与 Python 的 `json.dump` + `os.replace` 同做法）。
///
/// 失败只记日志：窗口几何存不下来不该拦住退出。
pub fn save(state: &UiState) {
    let path = state_path();
    let mut obj = serde_json::Map::new();
    // 保留旧文件里 Python 才认识的字段，避免两个版本互相抹设置
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(serde_json::Value::Object(old)) = serde_json::from_str(&text) {
            for (k, v) in old {
                if matches!(k.as_str(), "show_info" | "auto_connect") {
                    obj.insert(k, v);
                }
            }
        }
    }
    if let Some(g) = state.geometry {
        obj.insert(
            "geometry".to_string(),
            serde_json::Value::Array(g.iter().map(|n| serde_json::json!(*n)).collect()),
        );
    }
    obj.insert("maximized".to_string(), serde_json::json!(state.maximized as i32));
    obj.insert("top_tab".to_string(), serde_json::json!(state.top_tab));
    // 记下当前布局版本：下次读回来才知道这份几何是不是按现在的布局拖的。
    obj.insert("ui_rev".to_string(), serde_json::json!(UI_REV));

    let text = serde_json::Value::Object(obj).to_string();
    if let Err(e) = write_atomic(&path, text.as_bytes()) {
        log::warn(&format!("写入界面状态失败：{}（{e}）", path.display()));
    }
}

/// 原子写：先写 `xxx.json.tmp` 再 rename 覆盖。
///
/// 与 `store::write_config_atomic` 同一套路（Python 版是 `json.dump` + `os.replace`）。
/// 崩溃时最坏丢掉本次修改，不会留下半个 JSON 让下次启动读不进来。
fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)?;
    // Windows 上 rename 覆盖已存在文件会失败，先删目标
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_has_no_geometry() {
        let s = UiState::default();
        assert!(s.geometry.is_none());
        assert!(!s.maximized);
        assert_eq!(s.top_tab, 0);
    }

    #[test]
    fn geometry_parses_int_and_float_forms() {
        // 纯整数
        let v: serde_json::Value = serde_json::from_str(r#"{"geometry":[10,20,1000,720]}"#).unwrap();
        let arr = v.get("geometry").and_then(|g| g.as_array()).unwrap();
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[0].as_i64(), Some(10));
        // 浮点也要认（Python 的 geometry() 返回 int，但被手工改过的文件可能带 .0）
        let v2: serde_json::Value = serde_json::from_str(r#"{"geometry":[10.0,20.0,1000.0,720.0]}"#).unwrap();
        let f = v2.get("geometry").and_then(|g| g.as_array()).unwrap()[0]
            .as_f64()
            .unwrap();
        assert_eq!(f as i32, 10);
    }

    #[test]
    fn flag_accepts_bool_and_int() {
        // Python 写 0/1，手工写 true/false，都不能读错
        let truthy: serde_json::Value = serde_json::from_str(r#"{"maximized":1}"#).unwrap();
        assert_eq!(truthy.get("maximized").unwrap().as_i64(), Some(1));
        let boolform: serde_json::Value = serde_json::from_str(r#"{"maximized":true}"#).unwrap();
        assert_eq!(boolform.get("maximized").unwrap().as_bool(), Some(true));
    }

    #[test]
    fn path_is_beside_main_config() {
        // 必须落在 <config_dir>/ 下，文件名与 Python 一致
        let p = state_path();
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("MSU2_MINI_ui.json"));
        assert_eq!(p.parent().map(|d| d.to_path_buf()), Some(paths::config_dir()));
    }
}

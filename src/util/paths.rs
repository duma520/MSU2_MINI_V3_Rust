//! 路径约定：对齐 Python `get_base_config_dir()` / `get_config_dir()` / `device_config_path()`。
//!
//! 关键语义：**以程序所在目录为基准，不是当前工作目录**。Python 版用
//! `os.path.dirname(os.path.realpath(sys.argv[0]))` 实现，Rust 用 `current_exe()`。
//! 这样双击启动（工作目录可能是 C:\Windows\System32）和开机自启动都能找到同一份配置。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static BASE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 程序目录（exe 所在目录）。取不到时退回当前工作目录。
pub fn base_dir() -> &'static Path {
    BASE_DIR.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    })
}

/// 单独取一下 exe 全路径（用于开机自启动写注册表）。
pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| base_dir().join("MSU2_MINI_V3_Rust.exe"))
}

/// 配置目录：程序目录下的 `config` 子目录（不存在则创建）。
pub fn config_dir() -> PathBuf {
    let d = base_dir().join("config");
    if !d.exists() {
        let _ = std::fs::create_dir_all(&d);
    }
    d
}

/// 主配置文件路径：`<程序目录>/config/MSU2_MINI.json`。
///
/// 注意：Python 版早期把配置放在程序根目录，后来迁到 `config/` 子目录并保留迁移逻辑；
/// 这里同样优先读 `config/`，若不存在再回落到根目录旧文件（由 `store::locate_main_config`
/// 处理迁移），保证老用户设置不丢。
pub fn main_config_path() -> PathBuf {
    config_dir().join("MSU2_MINI.json")
}

/// 程序根目录下的旧主配置（迁移来源）。
pub fn legacy_main_config_path() -> PathBuf {
    base_dir().join("MSU2_MINI.json")
}

/// 按 SN/端口生成设备配置文件名（对齐 `device_config_path`）。
///
/// - SN 与端口都有：`MSU2_MINI_<serial>_<port去掉COM前缀>.json`（SN 冲突时按端口区分）
/// - 只有 SN：`MSU2_MINI_<serial>.json`
/// - 只有端口：`MSU2_MINI_<port去掉COM前缀>.json`
/// - 都没有：`MSU2_MINI.json`
pub fn device_config_path(serial: &str, port: &str) -> PathBuf {
    let dir = config_dir();
    let serial = serial.trim();
    let port = port.trim().trim_start_matches("COM").trim_start_matches("com");
    let name = match (serial.is_empty(), port.is_empty()) {
        (false, false) => format!("MSU2_MINI_{}_{}.json", serial, port),
        (false, true) => format!("MSU2_MINI_{}.json", serial),
        (true, false) => format!("MSU2_MINI_{}.json", port),
        (true, true) => "MSU2_MINI.json".to_string(),
    };
    dir.join(sanitize_filename(&name))
}

/// 文件名里不允许出现的字符替换成下划线（SN 是设备返回的，不能直接信）。
pub fn sanitize_filename(name: &str) -> String {
    const BAD: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let mut out: String = name
        .chars()
        .map(|c| if BAD.contains(&c) || c.is_control() { '_' } else { c })
        .collect();
    if out.is_empty() {
        out = "MSU2_MINI.json".to_string();
    }
    out
}

/// 资源查找：先程序目录，再程序目录下 `assets/`，最后当前工作目录。
///
/// 对齐 Python `_get_resource()`（先程序目录、再 `resource/`、再 `sys._MEIPASS`）。
/// 我们在 Rust 版里把字体等资源放在 `assets/`，同时兼容直接放根目录的老部署。
pub fn resource(relative: &str) -> Option<PathBuf> {
    let rel = relative.trim_start_matches("./").trim_start_matches(".\\");
    let candidates = [
        base_dir().join(rel),
        base_dir().join("assets").join(rel),
        base_dir().join("resource").join(rel),
        PathBuf::from(rel),
    ];
    candidates.into_iter().find(|p| p.exists())
}

/// 同 `resource`，但返回路径（找不到时给一个占位路径，调用方自己判断存在性）。
pub fn resource_or(relative: &str) -> PathBuf {
    resource(relative).unwrap_or_else(|| base_dir().join("assets").join(relative))
}

/// 日志文件路径。
pub fn log_path() -> PathBuf {
    base_dir().join("MSU2_MINI_log.txt")
}

/// `.env` 路径（密钥只在程序目录，不进配置 JSON）。
pub fn env_path() -> PathBuf {
    base_dir().join(".env")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_config_naming_matches_python() {
        let cases = [
            (("ABC123", "COM7"), "MSU2_MINI_ABC123_7.json"),
            (("ABC123", ""), "MSU2_MINI_ABC123.json"),
            (("", "COM7"), "MSU2_MINI_7.json"),
            (("", ""), "MSU2_MINI.json"),
        ];
        for ((serial, port), expect) in cases {
            let p = device_config_path(serial, port);
            assert_eq!(
                p.file_name().unwrap().to_string_lossy(),
                expect,
                "serial={serial} port={port}"
            );
        }
    }

    #[test]
    fn filename_sanitized() {
        assert_eq!(sanitize_filename("A/B:C*"), "A_B_C_");
        assert_eq!(sanitize_filename(""), "MSU2_MINI.json");
    }
}

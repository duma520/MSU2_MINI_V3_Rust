//! 通用工具：路径、日志、单实例、环境变量、开机自启动。

pub mod autostart;
pub mod env;
pub mod lockwatch;
pub mod log;
pub mod lunar;
pub mod paths;
pub mod proc;
pub mod single_instance;
pub mod time_fmt;

/// 把任意错误转成一行可读文本，避免各处重复 `format!("{:?}", e)`。
pub fn err_text<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// 安全取环境变量整数（对齐 Python `_env_int(name, default, lo, hi)`）。
pub fn env_int(name: &str, default: i64, lo: i64, hi: i64) -> i64 {
    match std::env::var(name) {
        Ok(v) => match v.trim().parse::<i64>() {
            Ok(n) => n.clamp(lo, hi),
            Err(_) => default,
        },
        Err(_) => default,
    }
}

/// 安全取环境变量浮点。
pub fn env_f64(name: &str, default: f64, lo: f64, hi: f64) -> f64 {
    match std::env::var(name) {
        Ok(v) => match v.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => n.clamp(lo, hi),
            _ => default,
        },
        Err(_) => default,
    }
}

/// 环境变量布尔开关（存在且不是 0/false 就算开）。
pub fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let t = v.trim().to_ascii_lowercase();
            !(t.is_empty() || t == "0" || t == "false" || t == "no" || t == "off")
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_int_clamps_and_defaults() {
        // 不存在的变量返回默认值并在区间内。
        assert_eq!(env_int("MSU2_TEST_DEFINITELY_MISSING", 42, 0, 100), 42);
        // 越界值被夹到区间边界。
        std::env::set_var("MSU2_TEST_CLAMP_HI", "9999");
        assert_eq!(env_int("MSU2_TEST_CLAMP_HI", 1, 0, 100), 100);
        std::env::set_var("MSU2_TEST_CLAMP_LO", "-50");
        assert_eq!(env_int("MSU2_TEST_CLAMP_LO", 1, 0, 100), 0);
        std::env::remove_var("MSU2_TEST_CLAMP_HI");
        std::env::remove_var("MSU2_TEST_CLAMP_LO");
    }

    #[test]
    fn env_flag_reads_truthy() {
        std::env::set_var("MSU2_TEST_FLAG_ON", "1");
        std::env::set_var("MSU2_TEST_FLAG_OFF", "false");
        assert!(env_flag("MSU2_TEST_FLAG_ON"));
        assert!(!env_flag("MSU2_TEST_FLAG_OFF"));
        assert!(!env_flag("MSU2_TEST_FLAG_MISSING_XYZ"));
        std::env::remove_var("MSU2_TEST_FLAG_ON");
        std::env::remove_var("MSU2_TEST_FLAG_OFF");
    }
}

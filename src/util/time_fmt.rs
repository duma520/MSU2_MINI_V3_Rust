//! 时间格式化：对齐 Python 的 strftime 常用格式。
//!
//! Python 版全程用 `time.strftime(fmt)`，Rust 用 chrono 的 format 一一对应：
//! `%Y`→`%Y`、`%m`→`%m`、`%d`→`%d`、`%H`→`%H`、`%M`→`%M`、`%S`→`%S`、
//! `%A`→星期全名、`%a`→星期缩写、`%B`/`%b`→月份。这里给几个**页面上真正用到**的
//! 固定格式，避免各处手写 format 串导致格式漂移。

use chrono::{Datelike, Local, NaiveDateTime, Timelike};

/// `%Y-%m-%d %H:%M:%S`（Python `get_formatted_time_string`，用于日志与关于页）。
pub fn now_datetime_string() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// `%H:%M:%S`（时间页大字号上行）。
pub fn now_hms() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

/// `%H:%M`（小字号 / 世界时钟）。
pub fn now_hm() -> String {
    Local::now().format("%H:%M").to_string()
}

/// `%Y-%m-%d`（时间页下行 / 纪念日）。
pub fn now_date() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// 星期中文：星期一…星期日。
pub fn weekday_cn(dt: &NaiveDateTime) -> &'static str {
    match dt.weekday().num_days_from_monday() {
        0 => "星期一",
        1 => "星期二",
        2 => "星期三",
        3 => "星期四",
        4 => "星期五",
        5 => "星期六",
        _ => "星期日",
    }
}

/// 星期缩写英文：Mon…Sun。
pub fn weekday_en(dt: &NaiveDateTime) -> &'static str {
    match dt.weekday().num_days_from_monday() {
        0 => "Mon",
        1 => "Tue",
        2 => "Wed",
        3 => "Thu",
        4 => "Fri",
        5 => "Sat",
        _ => "Sun",
    }
}

/// 秒数转 `HH:MM:SS`（番茄钟倒计时用）。
pub fn hms_from_seconds(secs: i64) -> String {
    let s = secs.max(0);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// 秒数转 `MM:SS`（剩余不足一小时时番茄钟显示）。
pub fn ms_from_seconds(secs: i64) -> String {
    let s = secs.max(0);
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 当前时间戳，单位是**秒**（浮点，带小数）。
///
/// 原来叫 `mono_ms`，但实现取的是 `as_secs_f64()`——名字与单位不符，
/// 于是有的调用方当毫秒用（`+ 4000.0` 想表示 4 秒）、有的又除以 1000
/// 想要秒，两边都错。实测症状：界面显示「999.0s 前刷新」、状态栏
/// 「9542.6 帧」。改名为 `mono_secs` 让编译器把每个调用点都逼出来。
///
/// 注意这不是单调时钟（取的是系统时间），只用于节流/间隔计算，
/// 不做跨机器比对。
pub fn mono_secs() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 取某个时区偏移（小时）的本地时间字符串 `HH:MM`。
///
/// Python 版世界时钟用 `utcnow() + timedelta(hours=offset)`；这里用 UTC + 偏移，
/// 结果一致（都不考虑夏令时，因为配置里存的就是固定偏移）。
pub fn hhmm_with_offset(offset_hours: i32) -> String {
    use chrono::Utc;
    let t = Utc::now() + chrono::Duration::hours(offset_hours as i64);
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// 某偏移下的「小时数」（世界时钟画表盘时用）。
pub fn hour_with_offset(offset_hours: i32) -> u32 {
    use chrono::Utc;
    let t = Utc::now() + chrono::Duration::hours(offset_hours as i64);
    t.hour()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hms_formatting() {
        assert_eq!(hms_from_seconds(0), "00:00:00");
        assert_eq!(hms_from_seconds(61), "00:01:01");
        assert_eq!(hms_from_seconds(3661), "01:01:01");
        assert_eq!(ms_from_seconds(61), "01:01");
        // 负数按 0 处理，不出现 "-1:-1" 这种越界显示。
        assert_eq!(ms_from_seconds(-5), "00:00");
    }

    #[test]
    fn weekday_names_are_stable() {
        // 2026-01-01 是星期四。
        let dt = NaiveDateTime::parse_from_str("2026-01-01 00:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
        assert_eq!(weekday_cn(&dt), "星期四");
        assert_eq!(weekday_en(&dt), "Thu");
    }
}

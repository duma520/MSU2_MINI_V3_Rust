//! 程序元数据与常量：对齐 Python 版 110-116、1061-1096、1162-1225 行。
//!
//! 这里的常量值必须与 Python 版逐字一致——页面 ID 是持久化在配置文件里的，
//! 改了会让老用户的配置文件指向错误页面。

pub mod color;
pub mod color_schemes;
pub mod color_schemes_data;
pub mod colors;
pub mod settings;
pub mod speed_presets;
pub mod store;

pub use settings::Config;

pub const PROGRAM_TITLE: &str = "USB副屏工具";
pub const PROGRAM_VERSION: &str = "3.11.0";
pub const PROGRAM_AUTHOR: &str = "杜玛";
pub const PROGRAM_GITHUB: &str = "https://github.com/duma520/MSU2_MINI_V3_Rust";
pub const PROGRAM_LICENSE: &str = "MIT";
pub const PROGRAM_BUILD_DATE: &str = "2026-12-17";

/// 真正画出来的像素尺寸（设备端 160x80）。
pub const SHOW_WIDTH: u32 = 160;
pub const SHOW_HEIGHT: u32 = 80;

/// 两行栏的柱状图柱宽与柱高。
pub const BAR_WIDTH: u32 = 2;
pub const IMAGE_HEIGHT: u32 = SHOW_HEIGHT / 4;

// ==================== 页面 ID ====================
// 数值与 Python 版 1068-1095 完全一致，直接存进 JSON 配置。
pub const GIF_PAGE_ID: i32 = 0;
pub const PCTIME_PAGE_ID: i32 = 1;
pub const PHOTO_PAGE_ID: i32 = 2;
pub const SCREEN_PAGE_ID: i32 = 3;
pub const CAMERA_VIDEO_ID: i32 = 4;
pub const STATE_PAGE_ID: i32 = 5;
pub const NETSPEED_PAGE_ID: i32 = 6;
pub const CUSTOM1_PAGE_ID: i32 = 7;
pub const CUSTOM2_PAGE_ID: i32 = 8;
pub const ABOUT_PAGE_ID: i32 = 9;
pub const MARQUEE_PAGE_ID: i32 = 10;
pub const DISKIO_PAGE_ID: i32 = 11;
pub const PING_PAGE_ID: i32 = 12;
pub const PROC_PAGE_ID: i32 = 13;
pub const TIMER_PAGE_ID: i32 = 14;
pub const MEMO_PAGE_ID: i32 = 15;
pub const TODO_PAGE_ID: i32 = 16;
pub const WORLDCLOCK_PAGE_ID: i32 = 17;
pub const LUNAR_PAGE_ID: i32 = 18;
pub const GAUGE_PAGE_ID: i32 = 19;
pub const HWDETAIL_PAGE_ID: i32 = 20;
pub const WEATHER_PAGE_ID: i32 = 21;
pub const CRYPTO_PAGE_ID: i32 = 22;
pub const HOTSEARCH_PAGE_ID: i32 = 23;
pub const BATTERY_PAGE_ID: i32 = 24;
pub const MUSIC_PAGE_ID: i32 = 25;
pub const API_PAGE_ID: i32 = 26;
pub const DEEPSEEK_PAGE_ID: i32 = 27;
/// 竖屏专页（Rust 版新增，Python 版没有）：网络流量监控（竖屏）。
pub const NETSPEED_PORTRAIT_PAGE_ID: i32 = 28;
/// 竖屏专页（Rust 版新增，Python 版没有）：磁盘读写（竖屏）。
pub const DISKIO_PORTRAIT_PAGE_ID: i32 = 29;

/// 页面 ID → 中文名（Python `PAGE_ID_CN`）。顺序即下拉框顺序。
pub const PAGE_ID_CN: &[(i32, &str)] = &[
    (GIF_PAGE_ID, "动图"),
    (PCTIME_PAGE_ID, "时间"),
    (PHOTO_PAGE_ID, "单个相册图片"),
    (SCREEN_PAGE_ID, "屏幕镜像"),
    (CAMERA_VIDEO_ID, "相机视频"),
    (STATE_PAGE_ID, "电脑CPU/内存/磁盘/电池使用率监控"),
    (NETSPEED_PAGE_ID, "网络流量监控"),
    (CUSTOM1_PAGE_ID, "自定义显示两项图表"),
    (CUSTOM2_PAGE_ID, "自定义显示多项数值"),
    (ABOUT_PAGE_ID, "关于"),
    (MARQUEE_PAGE_ID, "滚动文字"),
    (DISKIO_PAGE_ID, "磁盘读写速度"),
    (PING_PAGE_ID, "网络延迟测试"),
    (PROC_PAGE_ID, "进程监控"),
    (TIMER_PAGE_ID, "番茄钟计时"),
    (MEMO_PAGE_ID, "纪念日"),
    (TODO_PAGE_ID, "待办事项"),
    (WORLDCLOCK_PAGE_ID, "世界时钟"),
    (LUNAR_PAGE_ID, "农历日期"),
    (GAUGE_PAGE_ID, "仪表盘"),
    (HWDETAIL_PAGE_ID, "硬件详细信息"),
    (WEATHER_PAGE_ID, "天气"),
    (CRYPTO_PAGE_ID, "加密货币行情"),
    (HOTSEARCH_PAGE_ID, "热搜榜"),
    (BATTERY_PAGE_ID, "电池状态"),
    (MUSIC_PAGE_ID, "音乐播放信息"),
    (API_PAGE_ID, "API 投屏"),
    (DEEPSEEK_PAGE_ID, "DeepSeek 余额"),
    (NETSPEED_PORTRAIT_PAGE_ID, "网络流量监控（竖屏）"),
    (DISKIO_PORTRAIT_PAGE_ID, "磁盘读写（竖屏）"),
];

/// 页面 ID → 英文名（Python `PAGE_ID_EN`），切换语言时用。
pub const PAGE_ID_EN: &[(i32, &str)] = &[
    (GIF_PAGE_ID, "Animation"),
    (PCTIME_PAGE_ID, "Clock"),
    (PHOTO_PAGE_ID, "Photo Album"),
    (SCREEN_PAGE_ID, "Screen Mirror"),
    (CAMERA_VIDEO_ID, "Camera Video"),
    (STATE_PAGE_ID, "CPU/RAM/Disk/Battery Monitor"),
    (NETSPEED_PAGE_ID, "Network Speed"),
    (CUSTOM1_PAGE_ID, "Custom Two Charts"),
    (CUSTOM2_PAGE_ID, "Custom Multi Values"),
    (ABOUT_PAGE_ID, "About"),
    (MARQUEE_PAGE_ID, "Marquee"),
    (DISKIO_PAGE_ID, "Disk I/O Speed"),
    (PING_PAGE_ID, "Network Ping"),
    (PROC_PAGE_ID, "Process Monitor"),
    (TIMER_PAGE_ID, "Pomodoro Timer"),
    (MEMO_PAGE_ID, "Anniversary"),
    (TODO_PAGE_ID, "Todo List"),
    (WORLDCLOCK_PAGE_ID, "World Clock"),
    (LUNAR_PAGE_ID, "Lunar Date"),
    (GAUGE_PAGE_ID, "Gauges"),
    (HWDETAIL_PAGE_ID, "Hardware Detail"),
    (WEATHER_PAGE_ID, "Weather"),
    (CRYPTO_PAGE_ID, "Crypto Quotes"),
    (HOTSEARCH_PAGE_ID, "Hot Search"),
    (BATTERY_PAGE_ID, "Battery Status"),
    (MUSIC_PAGE_ID, "Music Info"),
    (API_PAGE_ID, "API Cast"),
    (DEEPSEEK_PAGE_ID, "DeepSeek Balance"),
    (NETSPEED_PORTRAIT_PAGE_ID, "Network Speed (Portrait)"),
    (DISKIO_PORTRAIT_PAGE_ID, "Disk I/O (Portrait)"),
];

/// 显示方向消息（Python `LCD_STATE_MESSAGE_CN`），索引即 `lcd_change` 值。
///
/// 8 项与 Python 原版逐项一致：0~3 不换轴（正/反 180°/水平镜像/垂直镜像），
/// 4~7 由固件直接做 90° 旋转（顺/逆 90° 及两种镜像+90°）。
pub const LCD_STATE_MESSAGE_CN: &[&str] = &[
    "正向 (0°)",
    "反向 (180°)",
    "水平镜像",
    "垂直镜像",
    "顺时针90°",
    "逆时针90°",
    "水平镜像+90°",
    "垂直镜像+90°",
];

pub const LCD_STATE_MESSAGE_EN: &[&str] = &[
    "Normal (0°)",
    "Reverse (180°)",
    "H-Mirror",
    "V-Mirror",
    "CW 90°",
    "CCW 90°",
    "H-Mirror+90°",
    "V-Mirror+90°",
];

/// 支持的图片文件扩展名（Python `IMAGE_FILE_TYPES`）。
pub const IMAGE_FILE_TYPES: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "webp", "ico"];

/// 按键动作可选值（Python `do_key_action` 里的三个分支 + 无）。
pub const KEY_ACTIONS: &[&str] = &["下翻页", "上翻页", "切换方向", "无"];

/// 查询页面名（按当前语言）。
pub fn page_name(page_id: i32, english: bool) -> &'static str {
    let table = if english { PAGE_ID_EN } else { PAGE_ID_CN };
    table
        .iter()
        .find(|(id, _)| *id == page_id)
        .map(|(_, n)| *n)
        .unwrap_or("未知页面")
}

/// 页面 ID → 索引（下拉框位置）。
pub fn page_index(page_id: i32) -> usize {
    PAGE_ID_CN
        .iter()
        .position(|(id, _)| *id == page_id)
        .unwrap_or(0)
}

/// 索引 → 页面 ID。
pub fn page_id_at(index: usize) -> i32 {
    PAGE_ID_CN.get(index).map(|(id, _)| *id).unwrap_or(GIF_PAGE_ID)
}

/// 是否属于「静态重绘页」（Python `_is_static_redraw_page`）：
/// 这类页面内容极少变化，用指纹比对跳过整帧重绘，省串口带宽与 CPU。
pub fn is_static_redraw_page(page_id: i32) -> bool {
    matches!(
        page_id,
        PHOTO_PAGE_ID | ABOUT_PAGE_ID | MEMO_PAGE_ID | TODO_PAGE_ID | LUNAR_PAGE_ID
    )
}

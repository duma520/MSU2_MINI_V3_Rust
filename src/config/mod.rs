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
pub const PROGRAM_VERSION: &str = "3.13.0";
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
/// 横屏一套 28 页（ID 0..=27），竖屏一套 28 页（ID 28..=55，一一对应）。
/// 用户界面/页面名明确区分两套，不再共用一个「竖屏布局」开关。
pub const LANDSCAPE_PAGE_COUNT: i32 = 28;
pub const PORTRAIT_PAGE_OFFSET: i32 = 28;
/// 竖屏专页（网络流量监控，对应横屏 ID 6）。
pub const NETSPEED_PORTRAIT_PAGE_ID: i32 = NETSPEED_PAGE_ID + PORTRAIT_PAGE_OFFSET;
/// 竖屏专页（磁盘读写，对应横屏 ID 11）。
pub const DISKIO_PORTRAIT_PAGE_ID: i32 = DISKIO_PAGE_ID + PORTRAIT_PAGE_OFFSET;

/// 横屏页 ID → 对应竖屏页 ID（仅接受 0..=27）。
pub fn portrait_page_id(landscape_page_id: i32) -> Option<i32> {
    if (0..LANDSCAPE_PAGE_COUNT).contains(&landscape_page_id) {
        Some(landscape_page_id + PORTRAIT_PAGE_OFFSET)
    } else {
        None
    }
}

/// 是否属于竖屏一套（ID 28..=55）。
pub fn is_portrait_page_id(page_id: i32) -> bool {
    (PORTRAIT_PAGE_OFFSET..PORTRAIT_PAGE_OFFSET + LANDSCAPE_PAGE_COUNT).contains(&page_id)
}

/// 竖屏 ID → 对应横屏基础页 ID；横屏 ID 原样返回。
pub fn base_page_id(page_id: i32) -> i32 {
    if is_portrait_page_id(page_id) {
        page_id - PORTRAIT_PAGE_OFFSET
    } else {
        page_id
    }
}

/// 页面 ID → 中文名。横屏名统一带「（横屏）」、竖屏名统一带「（竖屏）」后缀。
/// 顺序即下拉框顺序：先横屏 28 页，再竖屏 28 页。
pub const PAGE_ID_CN: &[(i32, &str)] = &[
    (0, "动图（横屏）"),
    (1, "时间（横屏）"),
    (2, "单个相册图片（横屏）"),
    (3, "屏幕镜像（横屏）"),
    (4, "相机视频（横屏）"),
    (5, "电脑CPU/内存/磁盘/电池使用率监控（横屏）"),
    (6, "网络流量监控（横屏）"),
    (7, "自定义显示两项图表（横屏）"),
    (8, "自定义显示多项数值（横屏）"),
    (9, "关于（横屏）"),
    (10, "滚动文字（横屏）"),
    (11, "磁盘读写速度（横屏）"),
    (12, "网络延迟测试（横屏）"),
    (13, "进程监控（横屏）"),
    (14, "番茄钟计时（横屏）"),
    (15, "纪念日（横屏）"),
    (16, "待办事项（横屏）"),
    (17, "世界时钟（横屏）"),
    (18, "农历日期（横屏）"),
    (19, "仪表盘（横屏）"),
    (20, "硬件详细信息（横屏）"),
    (21, "天气（横屏）"),
    (22, "加密货币行情（横屏）"),
    (23, "热搜榜（横屏）"),
    (24, "电池状态（横屏）"),
    (25, "音乐播放信息（横屏）"),
    (26, "API 投屏（横屏）"),
    (27, "DeepSeek 余额（横屏）"),
    (28, "动图（竖屏）"),
    (29, "时间（竖屏）"),
    (30, "单个相册图片（竖屏）"),
    (31, "屏幕镜像（竖屏）"),
    (32, "相机视频（竖屏）"),
    (33, "电脑CPU/内存/磁盘/电池使用率监控（竖屏）"),
    (34, "网络流量监控（竖屏）"),
    (35, "自定义显示两项图表（竖屏）"),
    (36, "自定义显示多项数值（竖屏）"),
    (37, "关于（竖屏）"),
    (38, "滚动文字（竖屏）"),
    (39, "磁盘读写（竖屏）"),
    (40, "网络延迟测试（竖屏）"),
    (41, "进程监控（竖屏）"),
    (42, "番茄钟计时（竖屏）"),
    (43, "纪念日（竖屏）"),
    (44, "待办事项（竖屏）"),
    (45, "世界时钟（竖屏）"),
    (46, "农历日期（竖屏）"),
    (47, "仪表盘（竖屏）"),
    (48, "硬件详细信息（竖屏）"),
    (49, "天气（竖屏）"),
    (50, "加密货币行情（竖屏）"),
    (51, "热搜榜（竖屏）"),
    (52, "电池状态（竖屏）"),
    (53, "音乐播放信息（竖屏）"),
    (54, "API 投屏（竖屏）"),
    (55, "DeepSeek 余额（竖屏）"),
];

/// 页面 ID → 英文名，切换语言时用。
pub const PAGE_ID_EN: &[(i32, &str)] = &[
    (0, "Animation (Landscape)"),
    (1, "Clock (Landscape)"),
    (2, "Photo Album (Landscape)"),
    (3, "Screen Mirror (Landscape)"),
    (4, "Camera Video (Landscape)"),
    (5, "CPU/RAM/Disk/Battery Monitor (Landscape)"),
    (6, "Network Speed (Landscape)"),
    (7, "Custom Two Charts (Landscape)"),
    (8, "Custom Multi Values (Landscape)"),
    (9, "About (Landscape)"),
    (10, "Marquee (Landscape)"),
    (11, "Disk I/O Speed (Landscape)"),
    (12, "Network Ping (Landscape)"),
    (13, "Process Monitor (Landscape)"),
    (14, "Pomodoro Timer (Landscape)"),
    (15, "Anniversary (Landscape)"),
    (16, "Todo List (Landscape)"),
    (17, "World Clock (Landscape)"),
    (18, "Lunar Date (Landscape)"),
    (19, "Gauges (Landscape)"),
    (20, "Hardware Detail (Landscape)"),
    (21, "Weather (Landscape)"),
    (22, "Crypto Quotes (Landscape)"),
    (23, "Hot Search (Landscape)"),
    (24, "Battery Status (Landscape)"),
    (25, "Music Info (Landscape)"),
    (26, "API Cast (Landscape)"),
    (27, "DeepSeek Balance (Landscape)"),
    (28, "Animation (Portrait)"),
    (29, "Clock (Portrait)"),
    (30, "Photo Album (Portrait)"),
    (31, "Screen Mirror (Portrait)"),
    (32, "Camera Video (Portrait)"),
    (33, "CPU/RAM/Disk/Battery Monitor (Portrait)"),
    (34, "Network Speed (Portrait)"),
    (35, "Custom Two Charts (Portrait)"),
    (36, "Custom Multi Values (Portrait)"),
    (37, "About (Portrait)"),
    (38, "Marquee (Portrait)"),
    (39, "Disk I/O (Portrait)"),
    (40, "Network Ping (Portrait)"),
    (41, "Process Monitor (Portrait)"),
    (42, "Pomodoro Timer (Portrait)"),
    (43, "Anniversary (Portrait)"),
    (44, "Todo List (Portrait)"),
    (45, "World Clock (Portrait)"),
    (46, "Lunar Date (Portrait)"),
    (47, "Gauges (Portrait)"),
    (48, "Hardware Detail (Portrait)"),
    (49, "Weather (Portrait)"),
    (50, "Crypto Quotes (Portrait)"),
    (51, "Hot Search (Portrait)"),
    (52, "Battery Status (Portrait)"),
    (53, "Music Info (Portrait)"),
    (54, "API Cast (Portrait)"),
    (55, "DeepSeek Balance (Portrait)"),
];

/// 显示方向消息，索引即方向值（现在只允许 0=正向 / 1=反向 180°）。
pub const LCD_STATE_MESSAGE_CN: &[&str] = &["正向 (0°)", "反向 (180°)"];

pub const LCD_STATE_MESSAGE_EN: &[&str] = &["Normal (0°)", "Reverse (180°)"];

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
        base_page_id(page_id),
        PHOTO_PAGE_ID | ABOUT_PAGE_ID | MEMO_PAGE_ID | TODO_PAGE_ID | LUNAR_PAGE_ID
    )
}

//! 配置结构体：逐字段对齐 Python 版 `class sys_config`（MUS2_MINI_V2.py:10089-10275）。
//!
//! 约 150 个字段，全部带默认值且 `#[serde(default)]`——老配置文件缺字段时自动补齐，
//! 新字段永远有默认值，不会因为「JSON 里没有这个键」而读失败。

use serde::{Deserialize, Serialize};

use super::{
    GIF_PAGE_ID, SCREEN_PAGE_ID,
};

/// 一套「速度单位换色」的十色方案（B/KB/MB/GB/TB × 上行/下行）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeedUnitScheme {
    pub label: String,
    /// 第一行（上行/读）的 5 个颜色，顺序 B、KB、MB、GB、TB。
    pub bar1: Vec<String>,
    /// 第二行（下行/写）的 5 个颜色。
    pub bar2: Vec<String>,
}

/// 一条「速度单位换色」规则。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SpeedColorRule {
    /// both / bar1 / bar2
    pub row: String,
    /// > / >= / < / <= / == / !=
    pub op: String,
    pub value: f64,
    /// B / KB / MB / GB / TB
    pub unit: String,
    pub color: String,
}

/// 旧配置文件里没有 `page_set_schema` 字段：反序列化缺省为 0（触发一次迁移）。
/// 而程序内的 `Config::default()` 是新版默认配置，直接用当前版本号 2，不触发迁移。
fn legacy_page_set_schema() -> i32 {
    0
}

/// 主配置。字段名与 JSON 键一一对应（Python 用 `__dict__` 直接 dump，键名就是属性名）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    // ---------- 文字颜色（RGB 分量存三个整数）----------
    pub text_color_r: u8,
    pub text_color_g: u8,
    pub text_color_b: u8,

    // ---------- 页面与方向 ----------
    pub state_machine: i32,
    pub lcd_change: i32,
    /// 竖屏专页朝向翻转：0 = 默认假定物理安装为顺时针余量；1 = 反过来。
    /// 只在方向码 0~3 时影响竖屏专页的预旋转；真机画面上下颠倒/左右反了时取反即可。
    pub portrait_flip: i32,
    /// 历史字段（竖屏布局开关），仅为兼容旧配置保留；新版起横竖两套页面独立，
    /// `sanitize()` 会把它归零并忽略。
    pub portrait_layout: i32,
    /// 页面集配置版本：0/1 = 旧版 0..27 + 竖屏开关 / 专页 28、29；2 = 横屏 0..27 + 竖屏 28..55。
    /// 用于把老用户的配置一次性迁移到新页面 ID，避免升级后落回默认页。
    #[serde(default = "legacy_page_set_schema")]
    pub page_set_schema: i32,

    // ---------- 动图 ----------
    pub photo_interval_var: f64,
    pub second_times: i32,
    pub camera_var: String,
    pub select_window_hwnd: i64,
    /// 用户偏好的串口（命令行 `--com` 会写这里）。扫描时该端口优先。
    pub preferred_com_port: String,

    // ---------- 采集参数 ----------
    pub fps_var: i32,
    /// 流量/磁盘等实时图表页面的目标刷新间隔（毫秒，50~5000，默认 200）。
    /// 越小越快、越费电；整帧经串口发送的实际耗时超过它时，以串口带宽为准。
    pub refresh_interval_ms: i32,
    pub shrink_type: i32,
    pub anti_burn: i32,
    pub preview_enabled: i32,
    pub power_mode: i32,

    // ---------- 自定义两行 / 多项 ----------
    pub custom_selected_names: Vec<String>,
    pub custom_selected_displayname: Vec<String>,
    pub custom_selected_names_tech: Vec<String>,
    pub custom_selected_displayname_tech: Vec<String>,
    pub full_custom_template: String,

    // ---------- 自动化 ----------
    pub auto_start: i32,
    pub page_cycle_enable: i32,
    pub page_cycle_interval: i32,
    pub screen_off_timeout: i32,

    // ---------- 三个物理按键的映射 ----------
    pub key_single: String,
    pub key_double: String,
    pub key_long: String,

    // ---------- 跑马灯 ----------
    pub marquee_text: String,
    pub marquee_font: String,
    pub marquee_font_size: i32,
    pub marquee_color: String,
    pub marquee_speed: i32,

    // ---------- 网络 / 计时 ----------
    pub ping_host: String,
    pub timer_minutes: i32,

    // ---------- 备忘 / 待办 ----------
    pub memo_items: Vec<String>,
    pub todo_items: Vec<String>,

    // ---------- 缩放 ----------
    pub zoom_enable: i32,
    pub zoom_scale: i32,

    // ---------- 外部数据源 ----------
    pub weather_city: String,
    pub crypto_symbols: String,
    pub language: String,
    pub proc_count: i32,
    pub clock_zones: String,
    pub hwdetail_max: i32,

    // ---------- 仪表盘 ----------
    pub gauge_show_cpu: i32,
    pub gauge_show_mem: i32,
    pub gauge_show_disk: i32,
    pub gauge_cpu_color: String,
    pub gauge_mem_color: String,
    pub gauge_disk_color: String,
    pub gauge_show_cpu_temp: i32,
    pub gauge_show_gpu: i32,
    pub gauge_cpu_temp_color: String,
    pub gauge_gpu_color: String,
    pub gauge_show_gpu_temp: i32,
    pub gauge_show_fan: i32,
    pub gauge_show_upload: i32,
    pub gauge_show_download: i32,
    pub gauge_gpu_temp_color: String,
    pub gauge_fan_color: String,
    pub gauge_upload_color: String,
    pub gauge_download_color: String,

    // ---------- 热搜 ----------
    pub hotsearch_interval: i32,
    pub hotsearch_auto_refresh: i32,
    pub hotsearch_total: i32,
    pub hotsearch_count: i32,
    pub hotsearch_font_size: i32,
    pub hotsearch_font_auto: i32,
    pub hotsearch_scroll_enable: i32,
    pub hotsearch_scroll_speed: f64,
    pub hotsearch_page_interval: i32,

    // ---------- 传感器自由选择 ----------
    pub hwdetail_types: String,
    pub hwdetail_sensor_names: String,
    pub gauge_cpu_temp_sensor: String,
    pub gauge_gpu_temp_sensor: String,
    pub gauge_gpu_load_sensor: String,
    pub gauge_fan_sensor: String,

    // ---------- 磁盘读写页面 ----------
    pub diskio_mode: String,
    pub diskio_show_title: i32,
    pub diskio_font_auto: i32,
    pub diskio_font_size: i32,
    pub diskio_title_color: String,
    pub diskio_read_color: String,
    pub diskio_write_color: String,
    pub diskio_label_color: String,
    pub diskio_value_auto: i32,
    pub diskio_value_font_size: i32,
    pub diskio_bar1_color: String,
    pub diskio_bar2_color: String,
    pub diskio_value_read_color: String,
    pub diskio_value_write_color: String,

    // ---------- 网络流量页面 ----------
    pub netspeed_mode: String,
    pub netspeed_up_color: String,
    pub netspeed_down_color: String,
    pub netspeed_bar1_color: String,
    pub netspeed_bar2_color: String,

    // ---------- 速度单位换色 ----------
    pub speed_unit_color_enable: i32,
    pub speed_color_rules: Vec<SpeedColorRule>,
    // 10 个单位色字段：bar1_b/bar1_kb/.../bar2_tb
    pub bar1_b: String,
    pub bar1_kb: String,
    pub bar1_mb: String,
    pub bar1_gb: String,
    pub bar1_tb: String,
    pub bar2_b: String,
    pub bar2_kb: String,
    pub bar2_mb: String,
    pub bar2_gb: String,
    pub bar2_tb: String,

    // ---------- 各页面配色 ----------
    pub marquee_bg_color: String,
    pub weather_bg_color: String,
    pub weather_text_color: String,
    pub crypto_text_color: String,
    pub hotsearch_bg_color: String,
    pub hotsearch_text_color: String,
    pub time_bg_color: String,
    pub timer_text_color: String,
    pub clock_text_color: String,
    pub memo_bg_color: String,
    pub memo_text_color: String,
    pub todo_text_color: String,
    pub proc_bg_color: String,
    pub proc_text_color: String,
    pub hwdetail_bg_color: String,
    pub hwdetail_text_color: String,
    pub gauge_bg_color: String,
    pub gauge_label_color: String,
    pub diskio_bg_color: String,
    pub netspeed_bg_color: String,

    pub guide_last_page: String,
    pub custom_color_schemes: String,

    // ---------- API ----------
    pub api_enable: i32,
    pub api_port: i32,
    pub api_token: String,
    pub api_overlay: i32,
    pub api_protocols: String,
    pub screen_id_timeout: i32,

    // ---------- MQTT ----------
    pub mqtt_host: String,
    pub mqtt_port: i32,
    pub mqtt_username: String,
    pub mqtt_password: String,
    pub mqtt_command_topic: String,
    pub mqtt_response_topic: String,
    pub mqtt_frame_topic: String,

    // ---------- Webhook ----------
    pub webhook_enable: i32,
    pub webhook_port: i32,
    pub webhook_urls: String,
    pub webhook_auto_display: i32,
    pub webhook_display_seconds: i32,
    pub webhook_receive_token: String,

    // ---------- 硬件数据源 ----------
    pub hardware_source: String,
    pub lcd_size: String,

    // ---------- DeepSeek 余额 ----------
    pub deepseek_show_items: String,
    pub deepseek_auto_refresh: i32,
    pub deepseek_refresh_interval: i32,
    pub deepseek_bg_color: String,
    pub deepseek_text_color: String,
    pub deepseek_font_auto: i32,
    pub deepseek_font_size: i32,
    pub deepseek_align: String,
    pub deepseek_custom_templates: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            text_color_r: 255,
            text_color_g: 0,
            text_color_b: 255,
            state_machine: SCREEN_PAGE_ID,
            lcd_change: 0,
            portrait_flip: 0,
            portrait_layout: 0,
            page_set_schema: 2,
            photo_interval_var: 0.1,
            second_times: 0,
            camera_var: String::new(),
            select_window_hwnd: 0,
            preferred_com_port: String::new(),
            fps_var: 5,
            refresh_interval_ms: 200,
            shrink_type: 1,
            anti_burn: 1,
            preview_enabled: 1,
            power_mode: 0,
            custom_selected_names: vec![String::new(), String::new()],
            custom_selected_displayname: vec![String::new(), String::new()],
            custom_selected_names_tech: vec![String::new(); 6],
            custom_selected_displayname_tech: vec![
                "1. CPU".into(),
                "2. GPU".into(),
                "3. 内存".into(),
                "4.".into(),
                "5.".into(),
                "6.".into(),
            ],
            full_custom_template: "p Hello world".into(),
            auto_start: 0,
            page_cycle_enable: 0,
            page_cycle_interval: 10,
            screen_off_timeout: 0,
            key_single: "下翻页".into(),
            key_double: "上翻页".into(),
            key_long: "切换方向".into(),
            marquee_text: "欢迎使用USB副屏".into(),
            marquee_font: "./simhei.ttf".into(),
            marquee_font_size: 20,
            marquee_color: "#ffffff".into(),
            marquee_speed: 2,
            ping_host: "223.5.5.5".into(),
            timer_minutes: 25,
            memo_items: vec![],
            todo_items: vec![],
            zoom_enable: 0,
            zoom_scale: 2,
            weather_city: "Beijing".into(),
            crypto_symbols: "BTCUSDT,ETHUSDT".into(),
            language: "中文".into(),
            proc_count: 5,
            clock_zones: "北京|8,伦敦|0,纽约|-5,东京|9".into(),
            hwdetail_max: 5,
            gauge_show_cpu: 1,
            gauge_show_mem: 1,
            gauge_show_disk: 0,
            gauge_cpu_color: "#ff5050".into(),
            gauge_mem_color: "#50a0ff".into(),
            gauge_disk_color: "#50ff50".into(),
            gauge_show_cpu_temp: 0,
            gauge_show_gpu: 0,
            gauge_cpu_temp_color: "#ffa500".into(),
            gauge_gpu_color: "#50ff50".into(),
            gauge_show_gpu_temp: 0,
            gauge_show_fan: 0,
            gauge_show_upload: 0,
            gauge_show_download: 1,
            gauge_gpu_temp_color: "#ff00ff".into(),
            gauge_fan_color: "#00ffff".into(),
            gauge_upload_color: "#ff00ff".into(),
            gauge_download_color: "#00ff00".into(),
            hotsearch_interval: 60,
            hotsearch_auto_refresh: 1,
            hotsearch_total: 5,
            hotsearch_count: 5,
            hotsearch_font_size: 14,
            hotsearch_font_auto: 1,
            hotsearch_scroll_enable: 1,
            hotsearch_scroll_speed: 2.0,
            hotsearch_page_interval: 3,
            hwdetail_types: "Temperature,Fan".into(),
            hwdetail_sensor_names: String::new(),
            gauge_cpu_temp_sensor: String::new(),
            gauge_gpu_temp_sensor: String::new(),
            gauge_gpu_load_sensor: String::new(),
            gauge_fan_sensor: String::new(),
            diskio_mode: "经典".into(),
            diskio_show_title: 1,
            diskio_font_auto: 1,
            diskio_font_size: 16,
            diskio_title_color: "#ffffff".into(),
            diskio_read_color: "#ff8000".into(),
            diskio_write_color: "#00ffff".into(),
            diskio_label_color: "#ffffff".into(),
            diskio_value_auto: 1,
            diskio_value_font_size: 20,
            diskio_bar1_color: "#eb8b8b".into(),
            diskio_bar2_color: "#92d3d9".into(),
            diskio_value_read_color: "#ff8000".into(),
            diskio_value_write_color: "#00ffff".into(),
            netspeed_mode: "自定义".into(),
            netspeed_up_color: "#ff8000".into(),
            netspeed_down_color: "#00ffff".into(),
            netspeed_bar1_color: "#eb8b8b".into(),
            netspeed_bar2_color: "#92d3d9".into(),
            speed_unit_color_enable: 0,
            speed_color_rules: vec![],
            // 默认取 SPEED_UNIT_SCHEMES[0]（马卡龙五色），下面在 Default 里直接写死，
            // 与 `speed_unit::default_scheme()` 保持同一份数据。
            bar1_b: "#8ecae6".into(),
            bar1_kb: "#ffb703".into(),
            bar1_mb: "#fb8500".into(),
            bar1_gb: "#219ebc".into(),
            bar1_tb: "#a3c4a8".into(),
            bar2_b: "#e29578".into(),
            bar2_kb: "#f4a261".into(),
            bar2_mb: "#e76f51".into(),
            bar2_gb: "#2a9d8f".into(),
            bar2_tb: "#b5838d".into(),
            marquee_bg_color: "#000000".into(),
            weather_bg_color: "#000000".into(),
            weather_text_color: "#ffffff".into(),
            crypto_text_color: "#ffc800".into(),
            hotsearch_bg_color: "#000000".into(),
            hotsearch_text_color: "#ffffff".into(),
            time_bg_color: "#000000".into(),
            timer_text_color: "#ffffff".into(),
            clock_text_color: "#ffffff".into(),
            memo_bg_color: "#000000".into(),
            memo_text_color: "#ffffff".into(),
            todo_text_color: "#ffffff".into(),
            proc_bg_color: "#000000".into(),
            proc_text_color: "#ffffff".into(),
            hwdetail_bg_color: "#000000".into(),
            hwdetail_text_color: "#ffffff".into(),
            gauge_bg_color: "#000000".into(),
            gauge_label_color: "#ffffff".into(),
            diskio_bg_color: "#000000".into(),
            netspeed_bg_color: "#000000".into(),
            guide_last_page: String::new(),
            custom_color_schemes: "{}".into(),
            api_enable: 1,
            api_port: 8632,
            api_token: String::new(),
            api_overlay: 0,
            api_protocols: "tcp,hotfolder".into(),
            screen_id_timeout: 5,
            mqtt_host: "127.0.0.1".into(),
            mqtt_port: 1883,
            mqtt_username: String::new(),
            mqtt_password: String::new(),
            mqtt_command_topic: "msu2/command".into(),
            mqtt_response_topic: "msu2/response".into(),
            mqtt_frame_topic: "msu2/frame".into(),
            webhook_enable: 0,
            webhook_port: 8633,
            webhook_urls: String::new(),
            webhook_auto_display: 1,
            webhook_display_seconds: 8,
            webhook_receive_token: String::new(),
            hardware_source: "libre".into(),
            lcd_size: String::new(),
            deepseek_show_items: "total_balance,topped_up_balance".into(),
            deepseek_auto_refresh: 1,
            deepseek_refresh_interval: 300,
            deepseek_bg_color: "#000000".into(),
            deepseek_text_color: "#ffffff".into(),
            deepseek_font_auto: 1,
            deepseek_font_size: 13,
            deepseek_align: "center".into(),
            deepseek_custom_templates: "{}".into(),
        }
    }
}

impl Config {
    /// 文字颜色转三元组。
    pub fn text_color(&self) -> (u8, u8, u8) {
        (self.text_color_r, self.text_color_g, self.text_color_b)
    }

    /// 是否英文界面。
    pub fn english(&self) -> bool {
        self.language == "English"
    }

    /// 当前页面的显示名。
    pub fn current_page_name(&self) -> &'static str {
        super::page_name(self.state_machine, self.english())
    }

    /// API 协议集合（逗号分隔 → 小写集合）。
    pub fn enabled_protocols(&self) -> Vec<String> {
        self.api_protocols
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// 某个 (行, 单位) 的颜色字段名，如 ("bar1","kb") -> "bar1_kb"。
    pub fn speed_unit_field(row: &str, unit: &str) -> String {
        format!("{}_{}", row, unit)
    }

    /// 读取某个 (行, 单位) 的颜色值。
    pub fn speed_unit_color(&self, row: &str, unit: &str) -> &str {
        // 十个字段的取值；未知组合退回白色，避免 panic。
        match (row, unit) {
            ("bar1", "b") => &self.bar1_b,
            ("bar1", "kb") => &self.bar1_kb,
            ("bar1", "mb") => &self.bar1_mb,
            ("bar1", "gb") => &self.bar1_gb,
            ("bar1", "tb") => &self.bar1_tb,
            ("bar2", "b") => &self.bar2_b,
            ("bar2", "kb") => &self.bar2_kb,
            ("bar2", "mb") => &self.bar2_mb,
            ("bar2", "gb") => &self.bar2_gb,
            ("bar2", "tb") => &self.bar2_tb,
            _ => "#ffffff",
        }
    }

    /// 写入某个 (行, 单位) 的颜色值。
    pub fn set_speed_unit_color(&mut self, row: &str, unit: &str, color: &str) {
        let v = color.to_string();
        match (row, unit) {
            ("bar1", "b") => self.bar1_b = v,
            ("bar1", "kb") => self.bar1_kb = v,
            ("bar1", "mb") => self.bar1_mb = v,
            ("bar1", "gb") => self.bar1_gb = v,
            ("bar1", "tb") => self.bar1_tb = v,
            ("bar2", "b") => self.bar2_b = v,
            ("bar2", "kb") => self.bar2_kb = v,
            ("bar2", "mb") => self.bar2_mb = v,
            ("bar2", "gb") => self.bar2_gb = v,
            ("bar2", "tb") => self.bar2_tb = v,
            _ => {}
        }
    }

    /// 当前页面在轮播里的位置（用于分页显示的页面）。
    pub fn page_index(&self) -> usize {
        super::page_index(self.state_machine)
    }

    /// 未知页面回落到动图页，避免显示空白。
    pub fn sanitize(&mut self) {
        // 旧配置迁移（只做一次）：旧版 28/29 专页 → 新竖屏 ID；开了旧竖屏布局开关的页面 → 对应竖屏页。
        if self.page_set_schema < 2 {
            let old = self.state_machine;
            let migrated = if old == 28 {
                Some(super::NETSPEED_PORTRAIT_PAGE_ID)
            } else if old == 29 {
                Some(super::DISKIO_PORTRAIT_PAGE_ID)
            } else if self.portrait_layout != 0 {
                super::portrait_page_id(old)
            } else {
                None
            };
            if let Some(p) = migrated {
                self.state_machine = p;
            }
            self.portrait_layout = 0;
            self.page_set_schema = 2;
        }
        // 新的页面集方案不再使用「竖屏布局」全局开关。
        if self.portrait_layout != 0 {
            self.portrait_layout = 0;
        }
        if super::page_index(self.state_machine) == 0 && self.state_machine != GIF_PAGE_ID {
            self.state_machine = GIF_PAGE_ID;
        }
        // 方向只保留 0=正向 / 1=反向 180°，任何历史值（含 2..7 镜像/90°）归一为 0/1。
        if self.lcd_change != 0 && self.lcd_change != 1 {
            self.lcd_change = self.lcd_change.rem_euclid(2);
        }
        if self.portrait_flip != 0 {
            self.portrait_flip = 1;
        }
        if self.api_port <= 0 || self.api_port > 65535 {
            self.api_port = 8632;
        }
        if self.webhook_port <= 0 || self.webhook_port > 65535 {
            self.webhook_port = 8633;
        }
        if self.mqtt_port <= 0 || self.mqtt_port > 65535 {
            self.mqtt_port = 1883;
        }
        if self.fps_var < 1 {
            self.fps_var = 1;
        }
        if self.fps_var > 60 {
            self.fps_var = 60;
        }
        if self.refresh_interval_ms <= 0 {
            self.refresh_interval_ms = 200;
        }
        self.refresh_interval_ms = self.refresh_interval_ms.clamp(50, 5000);
        if self.timer_minutes < 1 {
            self.timer_minutes = 1;
        }
        if self.proc_count < 1 {
            self.proc_count = 1;
        }
        if self.hwdetail_max < 1 {
            self.hwdetail_max = 1;
        }
        if self.photo_interval_var < 0.0 {
            self.photo_interval_var = 0.0;
        }
        if self.zoom_scale < 1 {
            self.zoom_scale = 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_interval_defaults_to_200ms_and_old_json_fills_it() {
        assert_eq!(Config::default().refresh_interval_ms, 200);
        let old: Config = serde_json::from_str(r#"{"fps_var":7}"#).unwrap();
        assert_eq!(old.refresh_interval_ms, 200);
        assert_eq!(old.fps_var, 7);
    }

    #[test]
    fn refresh_interval_is_clamped_to_safe_range() {
        let mut c = Config::default();
        c.refresh_interval_ms = 1;
        c.sanitize();
        assert_eq!(c.refresh_interval_ms, 50);
        c.refresh_interval_ms = 999_999;
        c.sanitize();
        assert_eq!(c.refresh_interval_ms, 5000);
        c.refresh_interval_ms = 0;
        c.sanitize();
        assert_eq!(c.refresh_interval_ms, 200);
        c.refresh_interval_ms = 500;
        c.sanitize();
        assert_eq!(c.refresh_interval_ms, 500);
    }

    #[test]
    fn legacy_page_sets_migrate_once_and_keep_landscape_users_untouched() {
        // 旧版：开了竖屏布局开关的横屏画布页 → 新竖屏页 6+28 = 34。
        let mut c = Config::default();
        c.page_set_schema = 0;
        c.state_machine = crate::config::NETSPEED_PAGE_ID;
        c.portrait_layout = 1;
        c.sanitize();
        assert_eq!(c.state_machine, crate::config::NETSPEED_PORTRAIT_PAGE_ID);
        assert_eq!(c.portrait_layout, 0);
        assert_eq!(c.page_set_schema, 2);
        // 已经是新 ID 时再次 sanitize 不被改动。
        c.sanitize();
        assert_eq!(c.state_machine, crate::config::NETSPEED_PORTRAIT_PAGE_ID);
        // 旧版专页 28/29 → 新的网络/磁盘竖屏页 34/39。
        let mut a = Config::default();
        a.page_set_schema = 0;
        a.state_machine = 28;
        a.sanitize();
        assert_eq!(a.state_machine, crate::config::NETSPEED_PORTRAIT_PAGE_ID);
        let mut b = Config::default();
        b.page_set_schema = 0;
        b.state_machine = 29;
        b.sanitize();
        assert_eq!(b.state_machine, crate::config::DISKIO_PORTRAIT_PAGE_ID);
        // 旧版未开竖屏开关的普通横屏页保持原 ID。
        let mut d = Config::default();
        d.page_set_schema = 0;
        d.state_machine = crate::config::ABOUT_PAGE_ID;
        d.sanitize();
        assert_eq!(d.state_machine, crate::config::ABOUT_PAGE_ID);
        assert_eq!(d.page_set_schema, 2);
    }

    #[test]
    fn old_json_without_schema_triggers_migration_but_new_default_does_not() {
        // 老 JSON：没有 page_set_schema 字段 → 0 → 旧 28/29 先迁移。
        let old: Config = serde_json::from_str(r#"{"state_machine":28}"#).unwrap();
        assert_eq!(old.page_set_schema, 0);
        let mut old = old;
        old.sanitize();
        assert_eq!(old.state_machine, crate::config::NETSPEED_PORTRAIT_PAGE_ID);
        assert_eq!(old.page_set_schema, 2);
        // 程序内默认配置是新版：schema=2，新竖屏 ID 29 不会被当成旧专页搬走。
        let mut fresh = Config::default();
        assert_eq!(fresh.page_set_schema, 2);
        fresh.state_machine = 29;
        fresh.sanitize();
        assert_eq!(fresh.state_machine, 29);
        assert!(crate::config::is_portrait_page_id(fresh.state_machine));
    }

    #[test]
    fn direction_values_collapse_to_plus_or_minus_180_only() {
        for raw in [2, 3, 4, 5, 6, 7, -2, 8] {
            let mut c = Config::default();
            c.lcd_change = raw;
            c.sanitize();
            assert!(c.lcd_change == 0 || c.lcd_change == 1, "raw={raw}");
        }
        let mut c = Config::default();
        c.lcd_change = 1;
        c.sanitize();
        assert_eq!(c.lcd_change, 1);
    }
}

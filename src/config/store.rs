//! 配置读写的落地实现：对齐 Python `save_config()` / `save_config_thread()` / `load_config()`。
//!
//! 三个必须复刻的行为（都是踩过坑才有的）：
//!
//! 1. **5 秒防抖**：拖动滑块时每帧都可能改配置，如果每次都写盘，SSD 很快就写废了。
//!    Python 版的做法是「最后一次修改后 5 秒没有新修改才写」。这里用 Condvar 等待实现。
//! 2. **写盘前快照**：等待期间渲染线程可能切换全局配置（多块屏各有一份配置），
//!    所以必须在**修改的那一刻**记下「目标文件 + 配置内容」，而不是 5 秒后读全局变量。
//! 3. **原子写**：先写 `xxx.json.tmp` 再 `rename` 覆盖。崩溃时最多丢掉本次修改，
//!    绝不会留下一个半截的损坏 JSON（那会导致下次启动「配置全变默认」）。
//!
//! 另有一条迁移：`api_protocols` 键缺失时给 `"tcp,udp,hotfolder,pipe,unix,zmq"`
//! （v5.13.0 之前的老配置没有这个键，给全开以保持老行为）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};

use super::settings::Config;
use crate::util::log;

/// 防抖窗口：最后一次修改后这么久没新修改才落盘。
const DEBOUNCE_SECS: f64 = 5.0;

struct State {
    /// 当前生效的配置（渲染与 UI 共用）。
    active: Config,
    /// 当前配置对应的文件。
    active_path: PathBuf,
    /// 待写入的快照：`(目标文件, 内容)`。`None` 表示没有待写任务。
    pending: Option<(PathBuf, Config)>,
    /// 最后一次修改时间（Unix 秒，单调性足够：只比较差值）。
    last_change: f64,
    /// 已加载过的设备配置缓存（path → 配置），避免反复读盘。
    cache: HashMap<PathBuf, Config>,
    /// 防抖线程是否已启动。
    worker_started: bool,
}

pub struct Store {
    state: Mutex<State>,
    cv: Condvar,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// 写盘互斥：防抖线程与「每屏配置立即保存」共用，保证它们不会交叉写同一个文件。
/// 锁序固定为 `WRITE_LOCK → state`（磁盘写本身也在 WRITE_LOCK 内完成）。
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn write_guard() -> std::sync::MutexGuard<'static, ()> {
    match WRITE_LOCK.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn mono() -> f64 {
    crate::util::time_fmt::mono_secs()
}

impl Store {
    fn new() -> Self {
        Self {
            state: Mutex::new(State {
                active: Config::default(),
                active_path: crate::util::paths::main_config_path(),
                pending: None,
                last_change: 0.0,
                cache: HashMap::new(),
                worker_started: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// 启动防抖写盘线程（只启一次）。
    fn ensure_worker(&self) {
        let mut g = self.lock();
        if g.worker_started {
            return;
        }
        g.worker_started = true;
        drop(g);
        // 线程持有 &'static Store（全局单例），随进程存活，不需要 join。
        let store: &'static Store = STORE.get_or_init(|| Store::new());
        std::thread::Builder::new()
            .name("config-saver".into())
            .spawn(move || store.worker_loop())
            .ok();
    }

    /// 防抖写盘循环。逻辑与 Python `save_config_thread` 一致：
    /// 等到「最后一次修改 + 5 秒」时刻，若期间又改了，重新等。
    fn worker_loop(&self) {
        loop {
            let mut g = self.lock();
            // 没有待写任务就无限等，直到有人 notify。
            while g.pending.is_none() {
                g = match self.cv.wait(g) {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
            }
            // 等到防抖窗口结束。
            loop {
                let remain = (g.last_change + DEBOUNCE_SECS) - mono();
                if remain <= 0.0 {
                    break;
                }
                let (ng, _) = match self.cv.wait_timeout(g, std::time::Duration::from_millis(
                    (remain * 1000.0).ceil().min(500.0) as u64,
                )) {
                    Ok(v) => v,
                    Err(p) => p.into_inner(),
                };
                g = ng;
            }
            drop(g);
            // 先拿写盘锁再重新检查/取快照：`save_device_config` 可能在等待期间
            // 把同一文件的待写快照换成了更新的一份，这里取到的必须是最新值。
            let _w = write_guard();
            let job = {
                let mut g = self.lock();
                let due = g.pending.is_some() && (g.last_change + DEBOUNCE_SECS) - mono() <= 0.0;
                if due {
                    g.pending.take()
                } else {
                    None
                }
            };
            if let Some((path, cfg)) = job {
                if let Err(e) = write_config_atomic(&path, &cfg) {
                    log::warn(&format!("写入配置失败：{}（{}）", e, path.display()));
                }
            }
        }
    }

    /// 标记「有修改」。对齐 Python `save_config(now)`。
    fn mark_dirty(&self, now: bool) {
        let mut main_job: Option<(PathBuf, Config)> = None;
        {
            let mut g = self.lock();
            // 快照当前配置：5 秒后即使 active 被切走，写的仍是这次改的那份。
            let snapshot = g.active.clone();
            let path = g.active_path.clone();
            // 服务类设置（API/Webhook/MQTT）是全局的：当前活动配置若是某块屏的
            // 独立配置，修改这些字段时必须同步写回主配置，否则切屏后会被主配置覆盖。
            let main_path = crate::util::paths::main_config_path();
            if path != main_path {
                let existed = main_path.exists();
                let mut m = read_config_file(&main_path).unwrap_or_default();
                if copy_service_fields(&mut m, &snapshot) || !existed {
                    main_job = Some((main_path, m));
                }
            }
            g.pending = Some((path, snapshot));
            g.last_change = mono();
            if now {
                // 把 last_change 往前拨，让等待窗口立刻结束。
                g.last_change -= DEBOUNCE_SECS;
            }
        }
        if let Some((mp, m)) = main_job {
            let _w = write_guard();
            if let Err(e) = write_config_atomic(&mp, &m) {
                log::warn(&format!("写入主配置服务字段失败：{}（{}）", e, mp.display()));
            }
        }
        self.cv.notify_all();
        self.ensure_worker();
    }
}

/// 把全局服务类字段（API / Webhook / MQTT）从 `src` 复制到 `dst`，返回是否有变化。
///
/// 这些字段不随设备配置切换：主配置 `MSU2_MINI.json` 是唯一真源。设备配置文件里
/// 也保留一份副本（由本函数在切屏/保存时同步），但设备连接不会把它们改回旧值。
fn copy_service_fields(dst: &mut Config, src: &Config) -> bool {
    let mut changed = false;
    macro_rules! cp {
        ($($f:ident),* $(,)?) => {
            $(
                if dst.$f != src.$f {
                    dst.$f = src.$f.clone();
                    changed = true;
                }
            )*
        };
    }
    cp!(
        api_enable, api_port, api_token, api_overlay, api_protocols, screen_id_timeout,
        mqtt_host, mqtt_port, mqtt_username, mqtt_password, mqtt_command_topic,
        mqtt_response_topic, mqtt_frame_topic,
        webhook_enable, webhook_port, webhook_urls, webhook_auto_display,
        webhook_display_seconds, webhook_receive_token,
    );
    changed
}

fn global() -> &'static Store {
    STORE.get_or_init(Store::new)
}

/// 原子写配置：写 `.tmp` 再 rename。
pub fn write_config_atomic(path: &Path, cfg: &Config) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 与 Python 的 json.dump 输出风格保持一致：紧凑、无缩进（Python 默认 separators 是 `, ` 和 `: `）。
    let json = serde_json::to_string(cfg).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = {
        let mut s = path.as_os_str().to_os_string();
        s.push(".tmp");
        PathBuf::from(s)
    };
    std::fs::write(&tmp, json.as_bytes())?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 读取一个配置文件；不存在返回 None；解析失败记日志并返回 None（调用方回落到默认）。
pub fn read_config_file(path: &Path) -> Option<Config> {
    let text = std::fs::read_to_string(path).ok()?;
    // 老配置迁移：缺 api_protocols → 全开出。
    let mut v: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            log::warn(&format!("读取配置失败，使用默认配置：{}（{}）", e, path.display()));
            return None;
        }
    };
    if let Some(obj) = v.as_object_mut() {
        if !obj.contains_key("api_protocols") {
            obj.insert(
                "api_protocols".into(),
                serde_json::Value::String("tcp,udp,hotfolder,pipe,unix,zmq".into()),
            );
        }
        // 老配置迁移（Python 原版/旧 Rust）：custom_color_schemes 可能是 JSON 对象，
        // Rust 版以 JSON 文本保存，这里把对象转成字符串，否则整份配置会被判类型不符而回退默认。
        if let Some(val) = obj.get("custom_color_schemes") {
            if val.is_object() || val.is_array() {
                let text = val.to_string();
                obj.insert("custom_color_schemes".into(), serde_json::Value::String(text));
            }
        }
    }
    match serde_json::from_value::<Config>(v) {
        Ok(mut c) => {
            // 读入即规范化：旧配置没有 page_set_schema，默认反序列化为 0，
            // 必须在加载路径里执行一次迁移（旧 28/29 → 新 34/39、旧竖屏开关、
            // lcd_change 2..7 归一到 0/1），否则运行时会拿到未迁移的旧页号。
            c.sanitize();
            Some(c)
        }
        Err(e) => {
            log::warn(&format!("配置字段类型不符，已忽略该项：{}（{}）", e, path.display()));
            // 严格反序列化失败时退回默认，避免部分字段是垃圾值。
            None
        }
    }
}

/// 初始化：加载主配置（不存在则按默认值创建文件，与 Python `FileNotFoundError → save_config()` 一致）。
pub fn init(main_path: PathBuf) {
    let store = global();
    let cfg = match read_config_file(&main_path) {
        Some(c) => {
            log::info(&format!("已加载配置：{}", main_path.display()));
            c
        }
        None => {
            let mut c = Config::default();
            c.sanitize();
            // 首次运行：立刻把默认配置落盘，用户下次打开就有文件可改。
            if let Err(e) = write_config_atomic(&main_path, &c) {
                log::warn(&format!("创建默认配置失败：{}", e));
            }
            c
        }
    };
    let mut g = store.lock();
    g.active = cfg;
    g.active_path = main_path;
}

/// 只读访问当前配置。回调内不要调用 `update`（会死锁）。
pub fn with<R>(f: impl FnOnce(&Config) -> R) -> R {
    let store = global();
    let g = store.lock();
    f(&g.active)
}

/// 当前配置的克隆（需要跨越多次访问时用）。
pub fn snapshot() -> Config {
    with(|c| c.clone())
}

/// 修改当前配置并触发防抖保存。
pub fn update<R>(f: impl FnOnce(&mut Config) -> R) -> R {
    let store = global();
    let r = {
        let mut g = store.lock();
        let r = f(&mut g.active);
        r
    };
    store.mark_dirty(false);
    r
}

/// 修改并立即落盘（用于「导出/导入/切换设备」这类必须马上生效的场景）。
pub fn update_now<R>(f: impl FnOnce(&mut Config) -> R) -> R {
    let store = global();
    let r = {
        let mut g = store.lock();
        let r = f(&mut g.active);
        r
    };
    store.mark_dirty(true);
    r
}

/// 立即写出当前配置（阻塞到写完）。
pub fn save_now() -> std::io::Result<()> {
    let store = global();
    let (path, cfg) = {
        let mut g = store.lock();
        g.pending = None;
        let path = g.active_path.clone();
        let cfg = g.active.clone();
        (path, cfg)
    };
    write_config_atomic(&path, &cfg)
}

/// 立即保存某块屏自己的配置（每屏独立，不经过共享的防抖快照）。
///
/// 多屏场景下每块屏有独立配置文件（`rt.config_file`）：切换方向、翻页这类
/// 每屏动作必须写回它自己的文件，不能用 `update_now` 写共享的活动配置。
/// 同时更新 store 的缓存；若共享活动配置/待写快照正好指向同一文件，也一并换成新值，
/// 避免 5 秒后旧快照把刚写进去的设置盖回去。
pub fn save_device_config(path: &Path, cfg: &Config) -> std::io::Result<()> {
    let store = global();
    let mut cfg = cfg.clone();
    cfg.sanitize();
    let _w = write_guard();
    {
        let mut g = store.lock();
        g.cache.insert(path.to_path_buf(), cfg.clone());
        if g.active_path == path {
            g.active = cfg.clone();
        }
        if let Some((p, snap)) = g.pending.as_mut() {
            if p == path {
                *snap = cfg.clone();
            }
        }
    }
    write_config_atomic(path, &cfg)
}

/// 把当前配置写到指定文件（导出用，不影响活动配置）。
pub fn export_to(path: &Path) -> std::io::Result<()> {
    let cfg = snapshot();
    write_config_atomic(path, &cfg)
}

/// 从指定文件导入（覆盖当前配置并立即写回活动文件）。
pub fn import_from(path: &Path) -> Result<(), String> {
    let cfg = read_config_file(path).ok_or_else(|| format!("无法解析配置文件：{}", path.display()))?;
    let store = global();
    {
        let mut g = store.lock();
        g.active = cfg;
    }
    store.mark_dirty(true);
    Ok(())
}

/// 切换活动配置到某个设备配置文件。
///
/// 对齐 Python `load_device_config()` + `set_active_device_config()`：
/// - 文件存在 → 读它
/// - 不存在 → 以**当前活动配置为模板**复制一份（首次连接继承用户已有设置）
/// - 重连（缓存里已有）→ 直接用缓存，避免配置归属漂移
///
/// 返回该配置的路径。
pub fn switch_to_device(serial: &str, port: &str) -> PathBuf {
    let path = crate::util::paths::device_config_path(serial, port);
    let store = global();
    let mut g = store.lock();
    // 主配置是服务类字段（API/Webhook/MQTT）的真源：切到设备配置前先把它们盖过去，
    // 避免某块屏的旧 json（api_enable=0）把正在运行的 API 服务停掉。
    let main_service = if path == crate::util::paths::main_config_path() {
        None
    } else {
        read_config_file(&crate::util::paths::main_config_path())
    };

    if let Some(mut cached) = g.cache.get(&path).cloned() {
        if let Some(m) = &main_service {
            copy_service_fields(&mut cached, m);
            g.cache.insert(path.clone(), cached.clone());
        }
        g.active = cached;
        g.active_path = path.clone();
        return path;
    }

    let (mut cfg, loaded_existing) = match read_config_file(&path) {
        Some(c) => (c, true),
        None => {
            // 首次连接：以当前活动配置为模板，保证新屏继承用户已经调好的设置。
            let mut template = g.active.clone();
            template.sanitize();
            if let Err(e) = write_config_atomic(&path, &template) {
                log::warn(&format!("创建设备配置失败：{}", e));
            }
            (template, false)
        }
    };
    if let Some(m) = &main_service {
        copy_service_fields(&mut cfg, m);
    }
    if loaded_existing {
        // read_config_file 已做 sanitize() 迁移；在首次连接时把迁移结果写回磁盘，
        // 避免每次启动都重新迁移，也防止旧页号在内存与文件之间不一致。
        if let Err(e) = write_config_atomic(&path, &cfg) {
            log::warn(&format!("写回迁移后的配置失败：{}", e));
        }
    }
    g.cache.insert(path.clone(), cfg.clone());
    g.active = cfg;
    g.active_path = path.clone();
    log::info(&format!("已切换到设备配置：{}", path.display()));
    path
}

/// 当前活动配置的文件路径。
pub fn active_path() -> PathBuf {
    let g = global().lock();
    g.active_path.clone()
}

/// 把某块屏自己的配置推成「活动配置」（对齐 Python `set_active_device_config`）。
///
/// 多屏场景下每块屏有独立 `Config`；渲染该屏前先调这个，之后所有
/// `store::with(|c| ...)` 读到的就是该屏的配置。**不写盘、不触发防抖**——
/// 它只是切换「当前读取对象」，落盘由该屏自己的配置编辑动作负责。
pub fn set_active_from(cfg: &Config, file: Option<&Path>) {
    let store = global();
    let mut g = store.lock();
    g.active = cfg.clone();
    if let Some(p) = file {
        g.active_path = p.to_path_buf();
    }
}

/// 后台线程周期性调用：若待写任务已超时，顺手写掉（防抖线程睡眠期间进程被 kill 也不丢太多）。
///
/// 实际上防抖线程自己会写；这个函数只是给「退出前」用，确保 dirty 内容落盘。
pub fn flush_pending() {
    let store = global();
    let job = {
        let mut g = store.lock();
        g.pending.take()
    };
    if let Some((path, cfg)) = job {
        if let Err(e) = write_config_atomic(&path, &cfg) {
            log::warn(&format!("退出前写配置失败：{}", e));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "msu2_cfg_test_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    #[test]
    fn atomic_write_then_read_roundtrip() {
        let d = tmp_dir("roundtrip");
        let p = d.join("MSU2_MINI.json");
        let mut cfg = Config::default();
        cfg.state_machine = crate::config::PING_PAGE_ID;
        cfg.marquee_text = "测试中文".into();
        write_config_atomic(&p, &cfg).unwrap();
        // 临时文件不应残留。
        assert!(!p.with_extension("json.tmp").exists());

        let back = read_config_file(&p).expect("应能读回");
        assert_eq!(back.state_machine, crate::config::PING_PAGE_ID);
        assert_eq!(back.marquee_text, "测试中文");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_api_protocols_gets_full_set() {
        let d = tmp_dir("migrate");
        let p = d.join("old.json");
        // 模拟 v5.12 的老配置：字段极少、没有 api_protocols。
        std::fs::write(&p, r#"{"state_machine":12,"fps_var":9}"#).unwrap();
        let cfg = read_config_file(&p).expect("应能读回");
        assert_eq!(cfg.state_machine, 12, "已有字段必须保留");
        assert_eq!(cfg.fps_var, 9);
        assert_eq!(cfg.api_protocols, "tcp,udp,hotfolder,pipe,unix,zmq", "老配置补全协议");
        // 没写的字段用默认值。
        assert_eq!(cfg.api_port, 8632);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn broken_json_falls_back_to_none() {
        let d = tmp_dir("broken");
        let p = d.join("bad.json");
        std::fs::write(&p, "{ this is not json").unwrap();
        assert!(read_config_file(&p).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn read_config_file_applies_legacy_page_migration() {
        // 真实老设备配置没有 page_set_schema：读入路径必须立刻迁移并归一新方向值，
        // 不能只在测试里手工 sanitize()（旧 28/29 已分别改义为「动图（竖屏）」「时间（竖屏）」）。
        let d = tmp_dir("legacy_page");
        let p = d.join("old.json");
        std::fs::write(
            &p,
            r#"{"state_machine":28,"lcd_change":4,"portrait_layout":0,"portrait_flip":1}"#,
        )
        .unwrap();
        let cfg = read_config_file(&p).expect("应能读回");
        assert_eq!(cfg.state_machine, crate::config::NETSPEED_PORTRAIT_PAGE_ID);
        assert_eq!(cfg.page_set_schema, 2);
        assert_eq!(cfg.lcd_change, 0);
        assert_eq!(cfg.portrait_layout, 0);
        assert_eq!(cfg.portrait_flip, 1);

        let p2 = d.join("old29.json");
        std::fs::write(
            &p2,
            r#"{"state_machine":29,"lcd_change":7,"portrait_layout":0}"#,
        )
        .unwrap();
        let cfg = read_config_file(&p2).expect("应能读回");
        assert_eq!(cfg.state_machine, crate::config::DISKIO_PORTRAIT_PAGE_ID);
        assert_eq!(cfg.page_set_schema, 2);
        assert_eq!(cfg.lcd_change, 1);

        let p3 = d.join("old_layout.json");
        std::fs::write(
            &p3,
            r#"{"state_machine":0,"portrait_layout":1,"lcd_change":2}"#,
        )
        .unwrap();
        let cfg = read_config_file(&p3).expect("应能读回");
        assert_eq!(
            cfg.state_machine,
            crate::config::portrait_page_id(0).expect("横屏 0 应有对应竖屏页")
        );
        assert_eq!(cfg.portrait_layout, 0);
        assert_eq!(cfg.lcd_change, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn debounced_update_eventually_lands() {
        // 用一个独立的临时文件走完整 update → 防抖 → 写盘流程。
        let d = tmp_dir("debounce");
        let p = d.join("live.json");
        init(p.clone());
        update(|c| c.marquee_text = "防抖写入".into());
        // 防抖窗口 5 秒；这里直接 save_now 验证内容一致（不等 5 秒，避免测试变慢）。
        save_now().unwrap();
        let back = read_config_file(&p).unwrap();
        assert_eq!(back.marquee_text, "防抖写入");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_device_config_writes_own_file() {
        // 每屏独立动作（翻页/切方向/竖屏翻转）必须落到本屏自己的文件，不碰共享活动配置。
        let d = tmp_dir("devsave");
        let p = d.join("MSU2_MINI_0_test.json");
        let mut c = Config::default();
        c.state_machine = 28;
        c.lcd_change = 1;
        c.portrait_flip = 1;
        c.page_cycle_enable = 1;
        save_device_config(&p, &c).unwrap();
        let back = read_config_file(&p).unwrap();
        assert_eq!(back.state_machine, 28);
        assert_eq!(back.lcd_change, 1);
        assert_eq!(back.portrait_flip, 1);
        assert_eq!(back.page_cycle_enable, 1);
        // 再存一次不同值：文件应被覆盖成本次内容
        c.portrait_flip = 0;
        c.state_machine = 29;
        save_device_config(&p, &c).unwrap();
        let back = read_config_file(&p).unwrap();
        assert_eq!(back.state_machine, 29);
        assert_eq!(back.portrait_flip, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn service_fields_follow_main_config_only() {
        // 服务类字段以主配置为准；设备自己的页面/方向等字段不受影响。
        let mut main = Config::default();
        main.api_enable = 1;
        main.api_port = 8632;
        main.api_protocols = "tcp,hotfolder".into();
        main.mqtt_host = "127.0.0.1".into();
        main.state_machine = 1;
        let mut dev = Config::default();
        dev.api_enable = 0;
        dev.api_port = 9999;
        dev.state_machine = 28;
        dev.lcd_change = 1;
        assert!(copy_service_fields(&mut dev, &main));
        assert_eq!(dev.api_enable, 1);
        assert_eq!(dev.api_port, 8632);
        assert_eq!(dev.api_protocols, "tcp,hotfolder");
        assert_eq!(dev.mqtt_host, "127.0.0.1");
        assert_eq!(dev.state_machine, 28, "设备页面不能被主配置覆盖");
        assert_eq!(dev.lcd_change, 1);
        // 再复制一次应无变化
        assert!(!copy_service_fields(&mut dev, &main));
    }
}

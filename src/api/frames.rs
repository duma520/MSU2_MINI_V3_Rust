//! 外部投屏帧的存放与多图轮播。
//!
//! 对应 Python 版 `api_set_frame` / `api_get_frame` / `api_start_slideshow` /
//! `api_stop_slideshow` 一小撮全局状态（`_api_frames` / `_api_slideshow_stops`）。
//! 键是「屏名」，与 Python `_api_device_key()` 一致：缺省按当前活跃屏的名字。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::config;
use crate::device::Device;

/// 一帧外部投屏画面：RGB888，长度恒为 `SHOW_WIDTH * SHOW_HEIGHT * 3`。
pub type Frame = Arc<Vec<u8>>;

/// 要么存放帧、要么存轮播停止标志的全局表。
struct Store {
    frames: Mutex<HashMap<String, Frame>>,
    stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// 帧版本号，SSE `/api/events` 靠它判断有没有新帧（对应 Python `_api_event_version`）。
    version: AtomicU64,
    /// 定时清帧（`display_text` 用）：key → (令牌, 到期时刻)。
    /// 任何新帧写入都会取消旧定时；到点时还会在 `frames` 锁内比较期望令牌，
    /// 令牌不一致（期间又有新写入）就不清，避免旧的超时误清新帧。
    deadlines: Mutex<HashMap<String, (u64, Instant)>>,
    /// 最近一次写入该 key 的令牌。
    gens: Mutex<HashMap<String, u64>>,
    /// 单调令牌分配器。
    token: AtomicU64,
    /// 新定时写入时唤醒调度线程，避免它一直睡到 500ms 才看到更早的到期时间。
    timer_cv: Condvar,
}

fn store() -> &'static Store {
    static S: OnceLock<Store> = OnceLock::new();
    S.get_or_init(|| Store {
        frames: Mutex::new(HashMap::new()),
        stops: Mutex::new(HashMap::new()),
        version: AtomicU64::new(0),
        deadlines: Mutex::new(HashMap::new()),
        gens: Mutex::new(HashMap::new()),
        token: AtomicU64::new(0),
        timer_cv: Condvar::new(),
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// 把设备解析成帧存储键。`None` 表示「当前活跃屏」，与 Python 同一口径。
pub fn device_key(dev: Option<&Arc<Device>>) -> String {
    match dev {
        Some(d) => {
            // 走 lockwatch 的 rt() 取锁，与设备运行时同一看护口径。
            let name = d.rt().device_name.clone();
            if name.is_empty() {
                format!("屏幕{}", d.index + 1)
            } else {
                name
            }
        }
        None => "屏幕1".to_string(),
    }
}

/// 全局唯一的定时清帧线程。按最近的到期时刻睡眠，没有任务时睡 500ms。
/// 替代原先「每次 display_text 起一个睡线程」的无界线程方案。
fn ensure_timer() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("msu2-frame-timer".to_string())
            .spawn(|| loop {
                let now = Instant::now();
                let mut due: Vec<(String, u64)> = Vec::new();
                let mut wait = Duration::from_millis(500);
                let s = store();
                let mut g = lock(&s.deadlines);
                g.retain(|k, (tok, at)| {
                    if *at <= now {
                        due.push((k.clone(), *tok));
                        false
                    } else {
                        let left = *at - now;
                        if left < wait {
                            wait = left;
                        }
                        true
                    }
                });
                if due.is_empty() {
                    // 释放 deadlines 锁等待；有新定时写入会被 notify_one 立刻唤醒。
                    let _ = s.timer_cv.wait_timeout(g, wait.max(Duration::from_millis(5)));
                    continue;
                }
                drop(g);
                if !due.is_empty() {
                    for (k, tok) in due {
                        // 锁序：frames → gens（写路径也是 frames → gens → deadlines）。
                        let s = store();
                        let mut g = lock(&s.frames);
                        let latest = lock(&s.gens).get(&k).copied();
                        if latest == Some(tok) && g.remove(&k).is_some() {
                            lock(&s.gens).remove(&k);
                            s.version.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    continue;
                }
            });
    });
}

/// 写入一帧（`None` 表示清帧）。热路径：直接共享 `Arc`，不深拷贝像素。
pub fn set_frame_shared(key: &str, frame: Option<Frame>) {
    let s = store();
    {
        let mut g = lock(&s.frames);
        let gen = s.token.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&s.gens).insert(key.to_string(), gen);
        match frame {
            Some(f) => {
                g.insert(key.to_string(), f);
            }
            None => {
                g.remove(key);
            }
        }
        // 新帧/清帧都取消该 key 上旧的定时清除，避免旧超时把新画面清掉。
        lock(&s.deadlines).remove(key);
        s.timer_cv.notify_one();
    }
    // 帧变了就递增版本号，唤醒 SSE 订阅端。
    s.version.fetch_add(1, Ordering::SeqCst);
}

/// 写入一帧并在 `seconds` 秒后自动清帧（定时投屏用）。只占用一个调度线程。
pub fn set_frame_timed(key: &str, frame: Frame, seconds: f64) {
    ensure_timer();
    let s = store();
    // 下限 50ms：防止 0/负数导致立刻清帧；业务上 display_text 自己会把下限提到 0.5 秒。
    let at = Instant::now() + Duration::from_secs_f64(seconds.max(0.05));
    {
        let mut g = lock(&s.frames);
        let tok = s.token.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&s.gens).insert(key.to_string(), tok);
        g.insert(key.to_string(), frame);
        lock(&s.deadlines).insert(key.to_string(), (tok, at));
        s.timer_cv.notify_one();
    }
    s.version.fetch_add(1, Ordering::SeqCst);
}

/// 写入一帧（`None` 表示清帧）。
pub fn set_frame(key: &str, frame: Option<Vec<u8>>) {
    set_frame_shared(key, frame.map(Arc::new));
}

/// 读取一帧。
pub fn get_frame(key: &str) -> Option<Frame> {
    lock(&store().frames).get(key).cloned()
}

/// 当前帧版本号。
pub fn version() -> u64 {
    store().version.load(Ordering::SeqCst)
}

/// 当前有帧的屏名列表（`/api/status` 的 `casting` 字段）。
pub fn casting_keys() -> Vec<String> {
    let mut v: Vec<String> = lock(&store().frames).keys().cloned().collect();
    v.sort();
    v
}

/// 启动多图轮播。`frames` 每张都必须是 SHOW_WIDTH*SHOW_HEIGHT*3 字节。
///
/// 同屏重复调用会先停掉旧轮播再起新的，与 Python `api_start_slideshow` 一致。
pub fn start_slideshow(key: &str, frames: Vec<Frame>, interval: f64) {
    stop_slideshow(key);
    let stop = Arc::new(AtomicBool::new(false));
    lock(&store().stops).insert(key.to_string(), stop.clone());

    let key = key.to_string();
    let interval = interval.max(0.5);
    std::thread::Builder::new()
        .name(format!("msu2-slideshow-{key}"))
        .spawn(move || {
            let n = frames.len();
            if n == 0 {
                return;
            }
            let mut idx = 0usize;
            while !stop.load(Ordering::SeqCst) {
                // 轮播帧本来就在 Arc 里：共享引用即可，禁止每帧深拷贝 38.4KB 的像素。
                let f = Arc::clone(&frames[idx % n]);
                set_frame_shared(&key, Some(f));
                idx = idx.wrapping_add(1);
                // 分段睡，避免停止信号要等满一个间隔才生效。
                let mut left = interval;
                while left > 0.0 && !stop.load(Ordering::SeqCst) {
                    let step = left.min(0.1);
                    std::thread::sleep(std::time::Duration::from_secs_f64(step));
                    left -= step;
                }
            }
        })
        .ok();
}

/// 停止某屏的轮播。
pub fn stop_slideshow(key: &str) {
    let s = store();
    if let Some(flag) = lock(&s.stops).remove(key) {
        flag.store(true, Ordering::SeqCst);
    }
}

/// 正在轮播的屏名列表（`/api/status` 的 `slideshows` 字段）。
pub fn slideshow_keys() -> Vec<String> {
    let mut v: Vec<String> = lock(&store().stops).keys().cloned().collect();
    v.sort();
    v
}

/// 把任意尺寸的 RGB888（`data`，行优先、每像素 3 字节）缩放到屏幕尺寸。
///
/// 对应 Python `_api_prepare_frame`：先 reshape 成 (h, w, 3)，再用 LANCZOS 缩到
/// 160x80。这里用双线性近似——160x80 的目标尺寸下与 LANCZOS 肉眼无差别，
/// 但省掉一个图像库依赖。
pub fn prepare_frame(data: &[u8], width: u32, height: u32, fit: &str) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let need = (width as usize) * (height as usize) * 3;
    if data.len() < need {
        return None;
    }
    let dw = config::SHOW_WIDTH as usize;
    let dh = config::SHOW_HEIGHT as usize;
    let mut out = vec![0u8; dw * dh * 3];

    // 按 fit 决定源矩形与目标矩形：stretch=拉满、contain=等比留黑边、cover=等比裁满。
    let sw = width as f64;
    let sh = height as f64;
    let scale = match fit {
        "contain" => (dw as f64 / sw).min(dh as f64 / sh),
        "cover" => (dw as f64 / sw).max(dh as f64 / sh),
        _ => 0.0, // stretch：两轴各自缩放
    };
    let (dx0, dy0, tw, th) = if scale > 0.0 {
        let tw = sw * scale;
        let th = sh * scale;
        (
            ((dw as f64 - tw) / 2.0).round() as i64,
            ((dh as f64 - th) / 2.0).round() as i64,
            tw,
            th,
        )
    } else {
        (0, 0, dw as f64, dh as f64)
    };

    for y in 0..dh {
        for x in 0..dw {
            // 目标像素在「缩放后矩形」里的相对位置
            let rx = (x as f64 - dx0 as f64 + 0.5) / tw;
            let ry = (y as f64 - dy0 as f64 + 0.5) / th;
            if rx < 0.0 || rx >= 1.0 || ry < 0.0 || ry >= 1.0 {
                continue; // 留黑边：out 初始化为 0 就是黑色
            }
            let sx = ((rx * sw) as usize).min(width as usize - 1);
            let sy = ((ry * sh) as usize).min(height as usize - 1);
            let si = (sy * width as usize + sx) * 3;
            let di = (y * dw + x) * 3;
            out[di] = data[si];
            out[di + 1] = data[si + 1];
            out[di + 2] = data[si + 2];
        }
    }
    Some(out)
}

/// 把 RGB888 转成 `Canvas`（内部是 RGB565），供 `frame::send_canvas` 直接发。
pub fn rgb888_to_canvas(rgb: &[u8]) -> crate::render::canvas::Canvas {
    use crate::config::{SHOW_HEIGHT, SHOW_WIDTH};
    use crate::render::canvas::Canvas;
    let mut c = Canvas::new(SHOW_WIDTH, SHOW_HEIGHT);
    for y in 0..SHOW_HEIGHT as usize {
        for x in 0..SHOW_WIDTH as usize {
            let i = (y * SHOW_WIDTH as usize + x) * 3;
            if i + 2 < rgb.len() {
                c.set_pixel(x as i32, y as i32, (rgb[i], rgb[i + 1], rgb[i + 2]));
            }
        }
    }
    c
}

/// 给某屏的设备状态补上「帧到达」需要的字段（清 state_change 由调用方做）。
pub fn note_frame_arrived(dev: &Arc<Device>) {
    let mut rt = dev.rt();
    // 与 Python `_api_try_overlay` 一致：新帧进来要立刻重画，不能等缓存。
    rt.state_change = 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_frame_stretches_to_screen_size() {
        // 2x1 的纯色图缩到 160x80，整屏都该是那个颜色。
        let data = vec![255u8, 0, 0, 255, 0, 0];
        let out = prepare_frame(&data, 2, 1, "stretch").unwrap();
        assert_eq!(out.len(), (config::SHOW_WIDTH * config::SHOW_HEIGHT * 3) as usize);
        assert_eq!(&out[0..3], &[255, 0, 0]);
    }

    #[test]
    fn prepare_frame_contains_leaves_black_bars() {
        // 极宽图（10x1）按 contain 放进 160x80：上下应留黑。
        let data = vec![255u8, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255];
        let out = prepare_frame(&data, 10, 1, "contain").unwrap();
        // 第一行一定是黑的（等比后高度只有 16 像素，垂直居中）
        assert_eq!(&out[0..3], &[0, 0, 0]);
    }

    #[test]
    fn prepare_frame_rejects_short_input() {
        assert!(prepare_frame(&[1, 2, 3], 4, 4, "stretch").is_none());
        assert!(prepare_frame(&[], 0, 0, "stretch").is_none());
    }

    #[test]
    fn frame_store_roundtrip_and_version() {
        let key = "__test_key__";
        let v0 = version();
        set_frame(key, Some(vec![1, 2, 3]));
        assert_eq!(get_frame(key).unwrap().len(), 3);
        assert!(version() > v0);
        set_frame(key, None);
        assert!(get_frame(key).is_none());
    }

    #[test]
    fn timed_frame_clears_after_deadline() {
        let key = "__test_timed__";
        let data = Arc::new(vec![9, 8, 7, 6]);
        // 1 帧共享同一份像素：克隆的是 Arc，不复制内容
        let shared = Arc::clone(&data);
        set_frame_timed(key, shared, 0.05);
        assert!(get_frame(key).is_some());
        std::thread::sleep(Duration::from_millis(250));
        assert!(get_frame(key).is_none(), "到期后应自动清帧");
    }

    #[test]
    fn new_frame_cancels_old_timed_clear() {
        let key = "__test_cancel__";
        // 先放一个 0.05 秒后到期的帧
        set_frame_timed(key, Arc::new(vec![1, 2, 3]), 0.05);
        // 在到期前覆盖为新画面（无定时）→ 旧超时不应把它清掉
        set_frame(key, Some(vec![4, 5, 6]));
        std::thread::sleep(Duration::from_millis(250));
        let f = get_frame(key).expect("新帧不应被旧超时清掉");
        assert_eq!(&f[..], &[4, 5, 6]);
        set_frame(key, None);
    }

    #[test]
    fn timed_refresh_extends_deadline() {
        let key = "__test_refresh__";
        set_frame_timed(key, Arc::new(vec![1]), 0.25);
        std::thread::sleep(Duration::from_millis(100));
        // 刷新同一 key 的定时：应以新的到期时间为准
        set_frame_timed(key, Arc::new(vec![2]), 0.4);
        std::thread::sleep(Duration::from_millis(250));
        assert!(get_frame(key).is_some(), "刷新后应仍在显示期内");
        assert_eq!(&get_frame(key).unwrap()[..], &[2]);
        std::thread::sleep(Duration::from_millis(350));
        assert!(get_frame(key).is_none(), "新到期时间过后应清除");
    }
}

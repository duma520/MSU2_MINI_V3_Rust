//! USB 摄像头采集（「相机视频」页）。
//!
//! 对应 Python 版的 `camera_open` / `camera_grab_frame` / `camera_release`。
//!
//! # 为什么要单独一条线程
//!
//! nokhwa 的 Windows 后端走的是 Media Foundation（`input-msmf`）。MF 的
//! 源读取器**绑定在创建它的 COM apartment 上**，跨线程调用属于跨套间调用，
//! 轻则返回 `NokhwaError`，重则直接让进程崩掉。
//!
//! 而本程序是「一块屏一条渲染线程」的多屏结构，同一个摄像头会被两块屏同时
//! 需要。因此这里不让渲染线程自己碰 `Camera`，而是：
//!
//! ```text
//!   屏幕1 渲染线程 ─┐
//!                   ├─ take_latest() ─→ 共享快照 Arc<Mutex<Option<Snapshot>>>
//!   屏幕2 渲染线程 ─┘                        ▲
//!                                            │ 写入
//!                                    摄像头线程（唯一持有 Camera）
//! ```
//!
//! 好处有三个：
//!
//! 1. `Camera` 永远只在它自己的线程里被使用，不跨套间。
//! 2. 摄像头只按目标帧率采一次，两块屏共享同一帧，不会把 30fps 的相机
//!    需求放大成 60fps（那样 `frame()` 会阻塞、画面反而卡）。
//! 3. 渲染线程拿帧是非阻塞的：相机卡住只会让画面停住，不会连锁卡死 UI。
//!
//! # 为什么用 `mem::forget` 而不是 `drop`
//!
//! 实测（`scaffold/camtest` 的 `longrun` / `reopen_after_forget` 两组）：
//! 在有数据流打开的状态下 `drop(Camera)` 会让进程异常退出，而
//! `stop_stream()` + `mem::forget()` 后重新打开同一台相机 30 轮、共 150 帧
//! 全部成功。所以释放顺序固定为「先 stop_stream，再 forget」。
//!
//! # 为什么要丢预热帧
//!
//! 实测这台 UVC 相机（`VID_18EC:PID_3399`）上电后前 3 帧是全黑的
//! （ffmpeg 抓帧分别为 802/802/802 字节纯黑，第 30 帧才正常出图）。
//! 若把预热帧直接送上小屏，用户会看到「先黑一下再出画面」，误以为故障。
//! 因此开流后先丢弃 [`WARMUP_FRAMES`] 帧再对外提供数据。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{
    ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
    Resolution,
};
use nokhwa::Camera;

use super::screenshot::Bitmap;
use crate::util::log;

/// 目标分辨率宽度（竖屏模式下的最小档）。
///
/// 2026-12-17 摄像头切换为竖屏模式后只上报竖屏档位（最小 480x640，MJPEG），
/// 旧版的 320x240 已不存在；请求 320x240 连 `Closest` 都会失败，导致相机页
/// 打不开。实测 480x640@30 MJPEG 可正常开流、取帧，且是竖屏档里带宽最低的。
pub const TARGET_W: u32 = 480;
/// 目标分辨率高度。
pub const TARGET_H: u32 = 640;
/// 目标帧率。
pub const TARGET_FPS: u32 = 30;

/// 摄像头仍处于横屏模式时的兼容档位（320x240@30 MJPEG，旧版固件/模式实测稳定）。
const LANDSCAPE_W: u32 = 320;
const LANDSCAPE_H: u32 = 240;

/// 开流后要丢弃的预热帧数量（实测前 3 帧全黑，取 5 帧留余量）。
const WARMUP_FRAMES: u32 = 5;

/// 快照被认为「还是新的」的最长时间。
///
/// 超过这个时间说明相机线程已经停了或卡住，渲染线程应当沿用上一帧而不是
/// 反复报错刷屏。
const SNAPSHOT_FRESH_MS: u64 = 1000;

/// 多久没人要画面就自动关闭相机（秒）。
///
/// 切走相机页后要把设备让出去，否则别的软件（微信、相机 App）打不开它。
const IDLE_RELEASE_SECS: f64 = 3.0;

/// 一块最新的画面快照。
struct Snapshot {
    /// 拍下来的时刻，用来判断新鲜度。
    at: Instant,
    /// BGRA 位图，可直接交给 `screenshot::fit_to_canvas` 缩放。
    ///
    /// 用 `Arc` 包起来是为了让两块屏共享同一帧：多屏时每块屏都要读这一帧，
    /// 若按值克隆，每帧要复制 320*240*4 = 300KB，两屏 30fps 就是 18MB/s 的
    /// 纯内存搬运。改成引用计数后每屏只是加一次引用计数。
    bmp: Arc<Bitmap>,
}

/// 摄像头线程的共享状态。
///
/// 这些字段全部用 `Arc` 包着给摄像头线程和渲染线程共用：渲染线程只读
/// `snap` / `err` / `fps`，写 `last_touch`；摄像头线程反过来写前三个。
struct Shared {
    stop: Arc<AtomicBool>,
    snap: Arc<Mutex<Option<Snapshot>>>,
    err: Arc<Mutex<String>>,
    fps: Arc<AtomicU32>,
    last_touch: Arc<Mutex<Instant>>,
}

/// 当前正在跑的摄像头线程句柄。`None` 表示没有线程。
struct Worker {
    shared: Shared,
    join: Option<std::thread::JoinHandle<()>>,
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

/// 取锁，忽略「上一个持锁线程 panic 了」这种毒化情况。
///
/// 摄像头只是个附加值，不应该因为某次 panic 就让整个相机页永久不可用。
fn lock_worker() -> std::sync::MutexGuard<'static, Option<Worker>> {
    WORKER.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_snap<'a>(m: &'a Mutex<Option<Snapshot>>) -> std::sync::MutexGuard<'a, Option<Snapshot>> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_string<'a>(m: &'a Mutex<String>) -> std::sync::MutexGuard<'a, String> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_instant<'a>(m: &'a Mutex<Instant>) -> std::sync::MutexGuard<'a, Instant> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 列出本机所有摄像头名字。
///
/// 失败时返回空列表——没有摄像头是正常状态（笔记本合盖、台式机没插），
/// 不该让调用方把它当异常处理。
///
/// # 注意：这个函数会做一次真正的设备枚举，耗时约 10~100ms
///
/// GUI 不能每帧调用它。设置页请用 [`cached_names`]。
pub fn list_names() -> Vec<String> {
    // 枚举本身要在有 COM 套间的线程里跑（见文件头的说明），
    // 这里单独保证一次，不依赖 nokhwa 那个全局标志。
    com_init_once_for_this_thread();
    match nokhwa::query(ApiBackend::Auto) {
        Ok(list) => list
            .into_iter()
            .map(|info| info.human_name())
            .filter(|n| !n.trim().is_empty())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// 缓存下来的摄像头名字列表（由 camera 线程在打开设备时刷新）。
static CACHED_NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 读缓存的摄像头名单，**不触发枚举**，可在 GUI 每帧调用。
///
/// 缓存为空时返回空 Vec，设置页据此显示「未检测到摄像头」，
/// 并提供「重新检测」按钮走 [`list_names`]。
pub fn cached_names() -> Vec<String> {
    CACHED_NAMES
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default()
}

/// 把一份新的摄像头名单写进缓存（设置页「重新检测」用）。
pub fn refresh_names_cache(names: Vec<String>) {
    if let Ok(mut v) = CACHED_NAMES.lock() {
        *v = names;
    }
}

fn store_names(names: Vec<String>) {
    refresh_names_cache(names);
}

/// 在**当前线程**上初始化 COM 套间（幂等）。
///
/// nokhwa 用一个全局 `INITIALIZED` 标志来决定是否调用 `CoInitializeEx`，
/// 但 COM 套间是**每线程**的：一旦有别的线程（比如 GUI 线程枚举设备时）
/// 先把标志置位，相机线程就会跳过自己的 `CoInitializeEx`，
/// 于是 Media Foundation 的源读取器被建在一个没有套间的线程上——
/// `frame()` 不会报错，而是**永久阻塞**，表现为「画面准备中」一直刷。
///
/// 所以这里不依赖 nokhwa 的标志，每个要用 MF 的线程都自己保证一次。
#[cfg(windows)]
fn com_init_once_for_this_thread() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::cell::Cell;

    thread_local! {
        // 线程局部：每个线程只初始化一次，且不影响别的线程
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    // 这个静态量只用于给日志去重（同一线程已初始化就不重复打日志）
    static ANY_INIT: AtomicBool = AtomicBool::new(false);

    let need = DONE.with(|d| !d.get());
    if !need {
        return;
    }
    unsafe {
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        // 返回值故意忽略：RPC_E_CHANGED_MODE 表示该线程已经以别的套间初始化过，
        // 这同样能用 Media Foundation，不需要也不应该再动它。
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
    }
    DONE.with(|d| d.set(true));
    if !ANY_INIT.swap(true, Ordering::Relaxed) {
        log::info("摄像头：Media Foundation 套间已初始化");
    }
}

#[cfg(not(windows))]
fn com_init_once_for_this_thread() {}

/// 本机是否有摄像头。
pub fn available() -> bool {
    !list_names().is_empty()
}

/// 把配置里的选择值解析成相机序号。
///
/// 支持两种写法：
/// - 纯数字（`"0"`、`"1"`）：直接当序号用；
/// - 名字片段：在枚举结果里找第一个包含该片段的设备。
///
/// 空串或匹配不到都退回 0 号（本机只有一台相机，这也是最合理的默认）。
fn resolve_index(pref: &str) -> CameraIndex {
    let p = pref.trim();
    if p.is_empty() {
        return CameraIndex::Index(0);
    }
    if let Ok(n) = p.parse::<u32>() {
        return CameraIndex::Index(n);
    }
    let lower = p.to_lowercase();
    if let Ok(list) = nokhwa::query(ApiBackend::Auto) {
        for info in &list {
            if info.human_name().to_lowercase().contains(&lower) {
                return CameraIndex::String(info.index().to_string());
            }
        }
    }
    CameraIndex::Index(0)
}

/// 打开相机并返回可用的 `Camera`。
///
/// 先按竖屏模式的「480x640 / MJPEG / 30fps」精确要格式；若摄像头仍处于横屏模式，
/// 再按旧档「320x240 / MJPEG / 30fps」精确要一次；都不行才退到「最接近」。
/// 选择尽量小的竖屏档，是因为 960x1280 及以上在 USB 带宽/解码上开销更大，
/// 而小屏自身只有 80x160（横屏 160x80）。
fn open_camera(pref: &str) -> Result<Camera, String> {
    // 必须先给**本线程**建 COM 套间，再碰任何 MF 对象。
    com_init_once_for_this_thread();

    let landscape = CameraFormat::new(
        Resolution::new(LANDSCAPE_W, LANDSCAPE_H),
        FrameFormat::MJPEG,
        TARGET_FPS,
    );
    let portrait = CameraFormat::new(
        Resolution::new(TARGET_W, TARGET_H),
        FrameFormat::MJPEG,
        TARGET_FPS,
    );
    let idx = resolve_index(pref);

    let exact_portrait = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Exact(portrait));
    match Camera::new(idx.clone(), exact_portrait) {
        Ok(c) => Ok(c),
        Err(first) => {
            // 兼容用户把摄像头切回横屏模式：320x240@30 MJPEG 是旧版稳定档位。
            let exact_landscape =
                RequestedFormat::new::<RgbFormat>(RequestedFormatType::Exact(landscape));
            if let Ok(c) = Camera::new(idx.clone(), exact_landscape) {
                return Ok(c);
            }
            let closest = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(portrait));
            Camera::new(idx, closest).map_err(|e| {
                format!(
                    "打开摄像头失败：竖屏 {TARGET_W}x{TARGET_H}@{TARGET_FPS} MJPEG 精确档失败（{first}）；横屏 {LANDSCAPE_W}x{LANDSCAPE_H}@{TARGET_FPS} MJPEG 精确档也失败；改用最接近竖屏档仍失败：{e}"
                )
            })
        }
    }
}

/// 把一帧 RGB888 转成 BGRA。
///
/// `screenshot::fit_to_canvas` 吃的是 BGRA（和桌面截图那条链路一致），
/// 这里统一成同样的布局，两条采集路线就能共用同一套缩放代码。
fn rgb_to_bgra(raw: &[u8], width: u32, height: u32) -> Bitmap {
    let mut data = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for px in raw.chunks_exact(3) {
        data.push(px[2]);
        data.push(px[1]);
        data.push(px[0]);
        data.push(255);
    }
    Bitmap {
        width: width as i32,
        height: height as i32,
        data,
    }
}

/// 从相机取一帧并解码成 BGRA。
fn grab_once(cam: &mut Camera) -> Result<Bitmap, String> {
    let frame = cam
        .frame()
        .map_err(|e| format!("摄像头取帧失败：{e}"))?;
    let img = frame
        .decode_image::<RgbFormat>()
        .map_err(|e| format!("摄像头画面解码失败：{e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("摄像头返回了空画面".to_string());
    }
    let raw = img.into_raw();
    if raw.len() < (w as usize) * (h as usize) * 3 {
        return Err(format!("摄像头画面数据不完整：{} 字节", raw.len()));
    }
    Ok(rgb_to_bgra(&raw, w, h))
}

/// 摄像头线程主循环。
fn camera_loop(shared: Shared, pref: String) {
    let snap = shared.snap.clone();
    let err = shared.err.clone();
    let fps_slot = shared.fps.clone();
    let last_touch = shared.last_touch.clone();
    let stop = shared.stop.clone();

    // ① 先枚举名单（必须在打开设备**之前**）
    //
    // 曾经写成「先 open_camera 再 store_names(list_names())」，结果线程
    // 在 list_names() 里永久阻塞：Media Foundation 的设备枚举会去摸所有
    // 摄像头设备，而此时我们已经握着一个已打开（但未开流）的句柄，
    // 驱动侧互斥导致枚举拿不到锁，表现为「打开成功、设备被独占、
    // 但一帧都不出，日志停在『画面准备中』」。
    //
    // 顺序改对之后就不再卡：枚举干净地先做完，再动设备。
    store_names(list_names());

    // ② 打开相机
    let mut cam = match open_camera(&pref) {
        Ok(c) => c,
        Err(e) => {
            *lock_string(&err) = e;
            return;
        }
    };

    if let Err(e) = cam.open_stream() {
        *lock_string(&err) = format!("启动摄像头数据流失败：{e}");
        cam.stop_stream().ok();
        std::mem::forget(cam);
        return;
    }

    // ② 丢预热帧（前几帧是全黑的，送上屏会像故障）
    for i in 0..WARMUP_FRAMES {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match grab_once(&mut cam) {
            Ok(_) => {}
            Err(e) => {
                *lock_string(&err) = format!("预热第 {} 帧失败：{e}", i + 1);
            }
        }
    }
    *lock_string(&err) = String::new();

    // ③ 持续取帧
    let period = Duration::from_millis(1000 / TARGET_FPS.max(1) as u64);
    let mut consecutive_err = 0u32;
    let mut fps_window = Instant::now();
    let mut fps_frames = 0u32;
    let mut total_frames = 0u64;
    log::info(&format!(
        "摄像头已开流（目标 {TARGET_W}x{TARGET_H}@{TARGET_FPS}，预热 {WARMUP_FRAMES} 帧已丢弃）"
    ));

    loop {
        if stop.load(Ordering::Relaxed) {
            log::info("摄像头线程收到停止信号");
            break;
        }

        // 没人要画面就退出（把设备让给别人）
        let idle = lock_instant(&last_touch).elapsed().as_secs_f64() > IDLE_RELEASE_SECS;
        if idle {
            log::info("摄像头空闲超时，释放设备");
            break;
        }

        let tick = Instant::now();
        match grab_once(&mut cam) {
            Ok(bmp) => {
                consecutive_err = 0;
                *lock_string(&err) = String::new();
                let (bw, bh) = (bmp.width, bmp.height);
                *lock_snap(&snap) = Some(Snapshot {
                    at: Instant::now(),
                    bmp: Arc::new(bmp),
                });
                fps_frames += 1;
                total_frames += 1;
                if total_frames % 60 == 0 {
                    log::info(&format!("摄像头已取 {total_frames} 帧（{bw}x{bh}）"));
                }
                if fps_window.elapsed() >= Duration::from_secs(1) {
                    fps_slot.store(fps_frames, Ordering::Relaxed);
                    fps_frames = 0;
                    fps_window = Instant::now();
                }
            }
            Err(e) => {
                consecutive_err += 1;
                log::warn(&format!("摄像头取帧失败（第 {consecutive_err} 次）：{e}"));
                *lock_string(&err) = e;
                // 连续失败说明设备被拔掉或被别的程序抢走了，退出让上层重开
                if consecutive_err >= 10 {
                    log::warn("摄像头连续失败 10 次，退出采集");
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        }

        // 按目标帧率节流（取帧本身可能比 33ms 快，不睡会白烧 CPU）
        let spent = tick.elapsed();
        if spent < period {
            std::thread::sleep(period - spent);
        }
    }

    // ④ 收尾：顺序不能颠倒——先停流，再 forget（drop 会崩）
    cam.stop_stream().ok();
    std::mem::forget(cam);
    fps_slot.store(0, Ordering::Relaxed);
    *lock_snap(&snap) = None;
}

/// 确保摄像头线程在跑（幂等）。
///
/// 线程不存在、或上一次因为空闲/错误退出了，都会在这里被重新拉起来。
fn ensure_started(pref: &str) {
    let mut guard = lock_worker();

    // 已有线程：只要它还活在跑，就只是续期
    if let Some(w) = guard.as_mut() {
        if let Some(j) = w.join.as_ref() {
            // is_finished() 是 std 1.61+ 的稳定 API，据此判断线程是否已退出
            if !j.is_finished() {
                *lock_instant(&w.shared.last_touch) = Instant::now();
                return;
            }
        }
        // 线程已死：把句柄收掉，下面重建
        if let Some(old) = guard.take() {
            if let Some(j) = old.join {
                j.join().ok();
            }
        }
    }

    let shared = Shared {
        stop: Arc::new(AtomicBool::new(false)),
        snap: Arc::new(Mutex::new(None)),
        err: Arc::new(Mutex::new(String::new())),
        fps: Arc::new(AtomicU32::new(0)),
        last_touch: Arc::new(Mutex::new(Instant::now())),
    };
    let s2 = Shared {
        stop: shared.stop.clone(),
        snap: shared.snap.clone(),
        err: shared.err.clone(),
        fps: shared.fps.clone(),
        last_touch: shared.last_touch.clone(),
    };
    let pref_owned = pref.to_string();

    let join = std::thread::Builder::new()
        .name("msu2-camera".to_string())
        .spawn(move || camera_loop(s2, pref_owned))
        .ok();

    *guard = Some(Worker {
        shared,
        join,
    });
}

/// 取最新一帧画面（非阻塞）。
///
/// 调用方是各屏幕的渲染线程。这里只做三件事：续期、读快照、返回克隆。
/// 相机没准备好、或者快照已经过期，都返回 `Err`，由渲染层沿用上一帧。
///
/// 返回 `Bitmap` 的克隆而不是引用，是为了让渲染线程在离开锁之后再做缩放，
/// 不必抱着锁做 CPU 密集的块平均运算（那会把另一块屏也堵住）。
pub fn take_latest(pref: &str) -> Result<Arc<Bitmap>, String> {
    ensure_started(pref);

    let guard = lock_worker();
    let Some(w) = guard.as_ref() else {
        return Err("摄像头线程未能启动".to_string());
    };
    let snap_now = {
        let s = lock_snap(&w.shared.snap);
        match s.as_ref() {
            Some(sn) => {
                if sn.at.elapsed() > Duration::from_millis(SNAPSHOT_FRESH_MS) {
                    None
                } else {
                    Some(sn.bmp.clone())
                }
            }
            None => None,
        }
    };
    let err_text = lock_string(&w.shared.err).clone();
    drop(guard);

    match snap_now {
        Some(bmp) => Ok(bmp),
        None => {
            if err_text.is_empty() {
                Err("摄像头画面准备中".to_string())
            } else {
                Err(err_text)
            }
        }
    }
}

/// 相机页不再需要画面时调用：空闲超过 [`IDLE_RELEASE_SECS`] 就让线程自己退出。
///
/// 这里不直接杀线程，只是不再续期 `last_touch`；线程循环会读到空闲并自行收尾
/// （它才知道怎么安全地 stop_stream + forget）。
pub fn mark_idle() {
    // 故意不动 last_touch：让它自然变旧。
    // 这个函数存在的意义是给调用方一个明确的「我不用了」出口，
    // 同时避免调用方误以为需要自己去 close。
}

/// 立刻停止摄像头线程并释放设备。
///
/// 用于程序退出、切换摄像头、或在设置里改了相机序号时。
pub fn stop() {
    let worker = {
        let mut g = lock_worker();
        g.take()
    };
    let Some(w) = worker else {
        return;
    };
    w.shared.stop.store(true, Ordering::Relaxed);
    if let Some(j) = w.join {
        // 最多等 2 秒。`frame()` 是阻塞调用，驱动抽风时它可能返回不了；
        // 这种情况下直接把 JoinHandle 丢掉（Rust 会 detach 该线程），
        // 程序仍能正常退出，不至于卡在 exit 上。
        let deadline = Instant::now() + Duration::from_secs(2);
        while !j.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if j.is_finished() {
            j.join().ok();
        } else {
            log::warn("摄像头线程 2 秒内未退出，已放弃等待（进程退出时由系统回收）");
        }
    }
    *lock_snap(&w.shared.snap) = None;
    w.shared.fps.store(0, Ordering::Relaxed);
}

/// 摄像头是否正在工作（有新鲜快照）。
pub fn is_running() -> bool {
    let g = lock_worker();
    let Some(w) = g.as_ref() else {
        return false;
    };
    let fresh = {
        let s = lock_snap(&w.shared.snap);
        s.as_ref()
            .map(|sn| sn.at.elapsed() <= Duration::from_millis(SNAPSHOT_FRESH_MS))
            .unwrap_or(false)
    };
    if !fresh {
        return false;
    }
    match w.join.as_ref() {
        Some(j) => !j.is_finished(),
        None => false,
    }
}

/// 当前实际帧率与最后一次错误，供界面显示。
pub fn stats() -> (u32, String) {
    let g = lock_worker();
    let Some(w) = g.as_ref() else {
        return (0, "摄像头未启动".to_string());
    };
    let fps = w.shared.fps.load(Ordering::Relaxed);
    let err = lock_string(&w.shared.err).clone();
    (fps, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_format_is_portrait_480x640() {
        // 与相机页实际使用的格式保持绑定：改这里必须同步改 UI 预览比例与文档
        assert_eq!(TARGET_W, 480);
        assert_eq!(TARGET_H, 640);
        assert_eq!(TARGET_FPS, 30);
        assert_eq!((LANDSCAPE_W, LANDSCAPE_H), (320, 240));
    }

    #[test]
    fn rgb_to_bgra_swizzles_and_pads_alpha() {
        let rgb = [1u8, 2, 3, 4, 5, 6];
        let bmp = rgb_to_bgra(&rgb, 2, 1);
        assert_eq!(bmp.width, 2);
        assert_eq!(bmp.height, 1);
        // 第 1 像素：R=1 G=2 B=3 → BGRA = 3,2,1,255
        assert_eq!(&bmp.data[0..4], &[3, 2, 1, 255]);
        // 第 2 像素：R=4 G=5 B=6 → BGRA = 6,5,4,255
        assert_eq!(&bmp.data[4..8], &[6, 5, 4, 255]);
    }

    #[test]
    fn rgb_to_bgra_handles_empty() {
        let bmp = rgb_to_bgra(&[], 0, 0);
        assert_eq!(bmp.width, 0);
        assert_eq!(bmp.height, 0);
        assert!(bmp.data.is_empty());
    }

    #[test]
    fn resolve_index_defaults_to_zero() {
        // 空串必须落到 0，不依赖机器上有没有摄像头
        assert_eq!(resolve_index(""), CameraIndex::Index(0));
        assert_eq!(resolve_index("0"), CameraIndex::Index(0));
        assert_eq!(resolve_index("1"), CameraIndex::Index(1));
    }

    #[test]
    fn stop_without_thread_is_a_noop() {
        // 没有线程时 stop 不能 panic（程序退出路径会无条件调用）
        stop();
        stop();
    }

    #[test]
    fn take_latest_reports_state_instead_of_panicking() {
        // 本机可能没有摄像头，也可能正被别人占用：
        // 无论哪种情况都只能返回 Err，绝不能 panic。
        match take_latest("") {
            Ok(b) => {
                assert!(b.width > 0 && b.height > 0);
            }
            Err(e) => {
                assert!(!e.is_empty());
            }
        }
        stop();
    }
}

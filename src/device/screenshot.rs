//! 屏幕/窗口镜像采集：对齐 Python `screen_shot_task` + `screen_process_task`。
//!
//! Python 版用 `mss` 抓屏 + `cv2/numpy` 缩放，并在两个线程间用队列传递 BGRA 缓冲。
//! Rust 版用 Win32 GDI 抓屏（桌面/回退 `BitBlt`，窗口优先 `PrintWindow` + `GetDIBits`，
//! 对齐 Python 的 `ContinuousCapture.capture_window` 与 `get_window_image` 回退逻辑），抓完直接在本线程里
//! 缩放编码成「已就绪的帧字节」，只把最终字节放进单槽（只保留最新一帧）。
//!
//! 为什么合并成一条流水线：Python 分两条是因为 numpy 缩放慢、想并行；
//! Rust 的缩放是纯整数运算，单线程 160x80 输出 <2ms，分两条线程只是增加
//! 竞态和「旧帧覆盖新帧」的风险。合并后语义更简单：**永远只发最新一帧**。

use std::sync::Arc;
use std::time::Duration;

use crate::config;
use crate::device::runtime::Device;
use crate::render::Canvas;
use crate::util::log;
use crate::util::time_fmt::mono_secs;

/// 采集目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// 全屏（主显示器）
    Desktop,
    /// 指定窗口句柄
    Window(isize),
}

impl Target {
    /// 从配置里读采集目标：`select_window_hwnd == 0` 就是全屏。
    pub fn from_config(cfg: &config::Config) -> Self {
        if cfg.select_window_hwnd == 0 {
            Target::Desktop
        } else {
            Target::Window(cfg.select_window_hwnd as isize)
        }
    }
}

/// 一帧原始 BGRA 位图。
pub struct Bitmap {
    pub width: i32,
    pub height: i32,
    /// BGRA，每像素 4 字节，行优先，无行尾填充
    pub data: Vec<u8>,
}

#[cfg(windows)]
mod win {
    use super::Bitmap;
    use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
    use std::sync::Mutex;
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
        DIB_RGB_COLORS, RGBQUAD,
        SRCCOPY,
    };
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    // `PrintWindow` 不在 windows-sys 0.59 的绑定里，直接链接 user32 导入。
    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(hwnd: *mut core::ffi::c_void, hdc: *mut core::ffi::c_void, flags: u32) -> i32;
    }

    const PW_CLIENTONLY: u32 = 0x1;
    const PW_RENDERFULLCONTENT: u32 = 0x2;
    /// 与 Python `MIN_WINDOW_SIZE` 一致：小于该尺寸的窗口不做 PrintWindow。
    const MIN_WINDOW_SIZE: i32 = 10;
    /// 与 Python `MSS_FALLBACK_THRESHOLD` 一致：同一窗口连续失败 N 次后改用 BitBlt 区域截图。
    const FALLBACK_THRESHOLD: u32 = 3;
    /// 上一个 PrintWindow 失败的窗口句柄与连续失败次数。
    static FAIL_HWND: AtomicIsize = AtomicIsize::new(0);
    static FAIL_COUNT: AtomicI32 = AtomicI32::new(0);
    /// 上次打印「窗口不可见」日志的单调时间（秒）。
    static LAST_INVISIBLE_LOG: Mutex<f64> = Mutex::new(0.0);

    fn rect_of(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        // SAFETY: `GetWindowRect` 只读地填充我们提供的 RECT；hwnd 由调用方保证
        // 是有效窗口句柄（无效时函数返回 0，我们据此放弃）。
        unsafe {
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd as _, &mut r) == 0 {
                return None;
            }
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if w <= 0 || h <= 0 {
                return None;
            }
            Some((r.left, r.top, w, h))
        }
    }

    fn desktop_rect() -> (i32, i32, i32, i32) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        // SAFETY: 纯查询函数，无副作用。
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if w <= 0 || h <= 0 {
                (0, 0, 1920, 1080)
            } else {
                (x, y, w, h)
            }
        }
    }

    /// 客户端区尺寸（不含标题栏/边框）；窗口最小化或无效时返回 None。
    fn client_size(hwnd: isize) -> Option<(i32, i32)> {
        // SAFETY: `GetClientRect` 只写入我们提供的 RECT；无效句柄时返回 0，我们据此放弃。
        unsafe {
            let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetClientRect(hwnd as _, &mut r) == 0 {
                return None;
            }
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            if w <= 0 || h <= 0 { None } else { Some((w, h)) }
        }
    }

    fn reset_fail() {
        FAIL_HWND.store(0, Ordering::Relaxed);
        FAIL_COUNT.store(0, Ordering::Relaxed);
    }

    fn record_fail(hwnd: isize) {
        if FAIL_HWND.load(Ordering::Relaxed) != hwnd {
            FAIL_HWND.store(hwnd, Ordering::Relaxed);
            FAIL_COUNT.store(1, Ordering::Relaxed);
        } else {
            let n = FAIL_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if n == FALLBACK_THRESHOLD as i32 {
                crate::util::log::info(&format!(
                    "屏幕镜像：PrintWindow 连续失败 {n} 次（窗口句柄 {hwnd}），后续改用窗口区域 BitBlt 回退"
                ));
            }
        }
    }

    /// 用 `PrintWindow(hwnd, memdc, PW_CLIENTONLY|PW_RENDERFULLCONTENT)` 抓客户端区（BGRA），
    /// 对齐 Python `ContinuousCapture.capture_window()`（print_mode=0b11，GetClientRect 尺寸）。
    fn print_window(hwnd: isize, w: i32, h: i32) -> Result<Bitmap, String> {
        // SAFETY: 标准 GDI 序列：建内存 DC/位图 → SelectObject → PrintWindow → GetDIBits，
        // 所有失败路径都按创建逆序释放句柄；PrintWindow 由 user32 同步调用，只写 mem DC 的位图。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return Err("GetDC 失败".to_string());
            }
            let mem = CreateCompatibleDC(screen);
            if mem.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen);
                return Err("CreateCompatibleDC 失败".to_string());
            }
            let bmp = CreateCompatibleBitmap(screen, w, h);
            if bmp.is_null() {
                DeleteDC(mem);
                ReleaseDC(std::ptr::null_mut(), screen);
                return Err("CreateCompatibleBitmap 失败".to_string());
            }
            let old = SelectObject(mem, bmp);
            let ok = PrintWindow(hwnd as _, mem, PW_CLIENTONLY | PW_RENDERFULLCONTENT);
            let mut result = Err("PrintWindow 返回失败".to_string());
            if ok != 0 {
                let mut bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
                };
                let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
                let lines = GetDIBits(mem, bmp, 0, h as u32, buf.as_mut_ptr() as *mut _, &mut bi, DIB_RGB_COLORS);
                if lines > 0 {
                    result = Ok(Bitmap { width: w, height: h, data: buf });
                } else {
                    result = Err("GetDIBits 失败".to_string());
                }
            }
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            result
        }
    }

    /// 用屏幕 DC 的 `BitBlt` 抓一块矩形区域（BGRA）——桌面抓屏与窗口回退共用。
    fn grab_region(x: i32, y: i32, w: i32, h: i32) -> Result<Bitmap, String> {
        // SAFETY: 这一段是标准 GDI 抓屏序列：取 DC → 建内存 DC → 建位图 →
        // SelectObject → BitBlt → GetDIBits → 逐个还原并删除。所有句柄都在
        // 拿到后立即判空，失败路径按创建逆序释放，不会泄漏。
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return Err("GetDC 失败".to_string());
            }
            let mem = CreateCompatibleDC(screen);
            if mem.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen);
                return Err("CreateCompatibleDC 失败".to_string());
            }
            let bmp = CreateCompatibleBitmap(screen, w, h);
            if bmp.is_null() {
                DeleteDC(mem);
                ReleaseDC(std::ptr::null_mut(), screen);
                return Err("CreateCompatibleBitmap 失败".to_string());
            }
            let old = SelectObject(mem, bmp);

            // CAPTUREBLT 让分层窗口（部分播放器/游戏覆盖层）也能抓到
            let ok = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);

            let mut result = Err("BitBlt 失败".to_string());
            if ok != 0 {
                let mut bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        // 负高度 = 自上而下，省掉后面翻转
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [RGBQUAD {
                        rgbBlue: 0,
                        rgbGreen: 0,
                        rgbRed: 0,
                        rgbReserved: 0,
                    }],
                };
                let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
                let lines = GetDIBits(
                    mem,
                    bmp,
                    0,
                    h as u32,
                    buf.as_mut_ptr() as *mut _,
                    &mut bi,
                    DIB_RGB_COLORS,
                );
                if lines > 0 {
                    result = Ok(Bitmap {
                        width: w,
                        height: h,
                        data: buf,
                    });
                } else {
                    result = Err("GetDIBits 失败".to_string());
                }
            }

            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            result
        }
    }

    fn log_invisible_throttled(w: i32, h: i32) {
        let now = crate::util::time_fmt::mono_secs();
        let mut last = match LAST_INVISIBLE_LOG.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if now - *last > 5.0 {
            *last = now;
            crate::util::log::info(&format!(
                "屏幕镜像：窗口不可见（{w}x{h}），回退全桌面截图"
            ));
        }
    }

    /// 抓一帧（BGRA）。
    ///
    /// - 桌面（hwnd==0）：直接 BitBlt 全桌面；
    /// - 窗口：对齐 Python `get_window_image`——不可见/过小直接回退区域 BitBlt；
    ///   同一窗口 PrintWindow 连续失败 `FALLBACK_THRESHOLD` 次后持续走区域 BitBlt 回退
    ///   （对应 Python 用 mss 抓窗口/桌面矩形作回退；Rust 直接用同一套 GDI BitBlt，少一层依赖）。
    pub fn grab(hwnd: isize) -> Result<Bitmap, String> {
        if hwnd == 0 {
            let (x, y, w, h) = desktop_rect();
            return grab_region(x, y, w, h);
        }

        let size = client_size(hwnd);
        let (cw, ch) = match size {
            Some((w, h)) if w >= MIN_WINDOW_SIZE && h >= MIN_WINDOW_SIZE => (w, h),
            Some((w, h)) => {
                // 窗口过小：回退窗口矩形区域截图。
                crate::util::log::info(&format!(
                    "屏幕镜像：窗口过小（{w}x{h}），改用区域 BitBlt 回退"
                ));
                reset_fail();
                let (x, y, rw, rh) = rect_of(hwnd).unwrap_or_else(desktop_rect);
                return grab_region(x, y, rw, rh);
            }
            None => {
                // 窗口不可见/最小化/已关闭：回退全桌面截图（日志节流）。
                log_invisible_throttled(0, 0);
                reset_fail();
                let (x, y, w, h) = desktop_rect();
                return grab_region(x, y, w, h);
            }
        };

        if FAIL_HWND.load(Ordering::Relaxed) == hwnd
            && FAIL_COUNT.load(Ordering::Relaxed) >= FALLBACK_THRESHOLD as i32
        {
            let (x, y, w, h) = rect_of(hwnd).unwrap_or_else(desktop_rect);
            return grab_region(x, y, w, h);
        }

        match print_window(hwnd, cw, ch) {
            Ok(bmp) => {
                reset_fail();
                Ok(bmp)
            }
            Err(e) => {
                record_fail(hwnd);
                crate::util::log::info(&format!(
                    "屏幕镜像：PrintWindow 失败（{e}），改用区域 BitBlt 回退"
                ));
                let (x, y, w, h) = rect_of(hwnd)
                    .ok_or_else(|| "窗口矩形无效（窗口可能已关闭）".to_string())?;
                grab_region(x, y, w, h)
            }
        }
    }

    /// 收集当前所有「可见且有标题」的顶层窗口，供界面里选镜像目标。
    pub fn windows() -> Vec<(isize, String)> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, IsWindowVisible,
        };

        /// 回调里累积结果用的结构。
        struct Acc {
            list: Vec<(isize, String)>,
        }

        unsafe extern "system" fn cb(hwnd: *mut core::ffi::c_void, lparam: isize) -> i32 {
            // SAFETY: lparam 是上面传进来的 `&mut Acc` 的地址，生命周期覆盖整个
            // EnumWindows 调用；回调由 EnumWindows 同步调用，不会并发。
            let acc = unsafe { &mut *(lparam as *mut Acc) };
            // SAFETY: 纯查询，句柄来自系统回调，保证有效。
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            let mut buf = [0u16; 512];
            // SAFETY: buf 是我们自己的定长缓冲，长度如实传入。
            let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if n > 0 {
                let title = String::from_utf16_lossy(&buf[..n as usize]);
                let title = title.trim().to_string();
                if !title.is_empty() {
                    acc.list.push((hwnd as isize, title));
                }
            }
            1 // 继续枚举
        }

        let mut acc = Acc { list: Vec::new() };
        // SAFETY: 回调只读地收集窗口信息；lparam 指向的 Acc 在整个调用期间有效。
        unsafe {
            EnumWindows(Some(cb), &mut acc as *mut Acc as isize);
        }
        acc.list.sort_by(|a, b| a.1.cmp(&b.1));
        acc.list
    }
}

#[cfg(not(windows))]
mod win {
    use super::Bitmap;
    pub fn grab(_hwnd: isize) -> Result<Bitmap, String> {
        Err("屏幕采集仅支持 Windows".to_string())
    }
    pub fn windows() -> Vec<(isize, String)> {
        Vec::new()
    }
}

/// 抓一帧。
pub fn grab(target: Target) -> Result<Bitmap, String> {
    let hwnd = match target {
        Target::Desktop => 0,
        Target::Window(h) => h,
    };
    win::grab(hwnd)
}

/// 列出当前可见的顶层窗口 `(hwnd, 标题)`，供「屏幕镜像」选目标。
pub fn list_windows() -> Vec<(isize, String)> {
    win::windows()
}

/// 把任意尺寸的 BGRA 位图缩放到 160x80，返回 RGB565 画布。
///
/// `shrink_type == 1` 是「裁剪铺满」，否则是「留黑边适应」——与 Python
/// `screen_process_task` 的两条分支一致。
pub fn fit_to_canvas(bmp: &Bitmap, shrink_type: i32) -> Canvas {
    let src_w = bmp.width.max(1) as usize;
    let src_h = bmp.height.max(1) as usize;
    let dst_w = config::SHOW_WIDTH as usize;
    let dst_h = config::SHOW_HEIGHT as usize;

    let mut canvas = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, (0, 0, 0));

    // 源图宽高比 vs 目标宽高比（2:1）
    let src_ratio = src_w as f64 / src_h as f64;
    let dst_ratio = dst_w as f64 / dst_h as f64;

    // 计算实际可映射的源区域（居中裁剪）
    let (crop_x, crop_y, crop_w, crop_h) = if shrink_type == 1 {
        // 裁剪铺满：源区域比例对齐目标比例，取最大内接矩形
        if src_ratio > dst_ratio {
            let w = (src_h as f64 * dst_ratio).round() as usize;
            ((src_w - w) / 2, 0, w.max(1), src_h)
        } else {
            let h = (src_w as f64 / dst_ratio).round() as usize;
            (0, (src_h - h) / 2, src_w, h.max(1))
        }
    } else {
        // 留黑边：整幅图等比缩放到目标内，四周补黑
        (0, 0, src_w, src_h)
    };

    let scale = if shrink_type == 1 {
        // 铺满：分别缩放
        (dst_w as f64 / crop_w as f64, dst_h as f64 / crop_h as f64)
    } else {
        let s = (dst_w as f64 / crop_w as f64).min(dst_h as f64 / crop_h as f64);
        (s, s)
    };

    let out_w = ((crop_w as f64 * scale.0).round() as usize).min(dst_w).max(1);
    let out_h = ((crop_h as f64 * scale.1).round() as usize).min(dst_h).max(1);
    let off_x = (dst_w - out_w) / 2;
    let off_y = (dst_h - out_h) / 2;

    if bmp.data.len() < src_w * src_h * 4 {
        return canvas;
    }

    // 块平均缩放（等价 Python `shrink_image_block_average` 的效果，但更简单：
    // 每个输出像素取对应源矩形的算术平均，避免最近邻的锯齿）
    for oy in 0..out_h {
        let sy0 = crop_y + (oy as f64 * (crop_h as f64 / out_h as f64)) as usize;
        let sy1 = (crop_y + ((oy + 1) as f64 * (crop_h as f64 / out_h as f64)) as usize)
            .min(crop_y + crop_h)
            .max(sy0 + 1);
        for ox in 0..out_w {
            let sx0 = crop_x + (ox as f64 * (crop_w as f64 / out_w as f64)) as usize;
            let sx1 = (crop_x + ((ox + 1) as f64 * (crop_w as f64 / out_w as f64)) as usize)
                .min(crop_x + crop_w)
                .max(sx0 + 1);

            let mut r: u32 = 0;
            let mut g: u32 = 0;
            let mut b: u32 = 0;
            let mut n: u32 = 0;
            for y in sy0..sy1 {
                let row = y * src_w * 4;
                for x in sx0..sx1 {
                    let i = row + x * 4;
                    if i + 3 >= bmp.data.len() {
                        continue;
                    }
                    // BGRA
                    b += bmp.data[i] as u32;
                    g += bmp.data[i + 1] as u32;
                    r += bmp.data[i + 2] as u32;
                    n += 1;
                }
            }
            if n == 0 {
                continue;
            }
            let px = (
                (r / n) as u8,
                (g / n) as u8,
                (b / n) as u8,
            );
            canvas.set_pixel((off_x + ox) as i32, (off_y + oy) as i32, px);
        }
    }
    canvas
}

/// 采集一帧并编码成可直接发送的帧字节。
///
/// 失败返回 `Err`，调用方决定是画提示还是跳过。
pub fn capture_and_encode(
    target: Target,
    shrink_type: i32,
    burn_dx: u32,
    burn_dy: u32,
) -> Result<(Canvas, Vec<u8>), String> {
    let bmp = grab(target)?;
    encode_bitmap(&bmp, shrink_type, burn_dx, burn_dy)
}

/// 把一张现成的位图缩放到小屏尺寸并编码成帧字节。
///
/// 抽出来是为了让桌面截图和相机两条采集路线共用同一段缩放 + 编码 +
/// 上限校验逻辑——两条路线唯一的差别只是「位图从哪来」。
pub fn encode_bitmap(
    bmp: &Bitmap,
    shrink_type: i32,
    burn_dx: u32,
    burn_dy: u32,
) -> Result<(Canvas, Vec<u8>), String> {
    let canvas = fit_to_canvas(bmp, shrink_type);
    let hexstream = crate::render::pages_render::encode_canvas(&canvas, burn_dx, burn_dy);
    if hexstream.is_empty() {
        return Err("编码结果为空".to_string());
    }
    // 与 Python 一致的上限校验：160*80 像素、每像素最坏 6 字节 + 窗口开销
    let limit = 160 * 80 * 6 + 256 * 8;
    if hexstream.len() > limit {
        return Err(format!("帧数据过大 {} 字节", hexstream.len()));
    }
    Ok((canvas, hexstream))
}

/// 采集线程主循环。
///
/// 只在当前页面是「屏幕镜像」或「相机视频」（横屏 3/4 或竖屏 31/32）时才干活，其他页面直接睡。
/// 抓到的最新帧写进 `rt.pending_frame`，页面渲染函数负责真正发出。
/// 采集线程收尾守卫：复位「已启动」标记，看护逻辑才能重新拉起它。
struct CaptureGuard(Arc<Device>);

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        self.0.mark_capture_thread_stopped();
        log::info(&format!("{} 采集线程退出", self.0.name()));
    }
}

pub fn run(dev: Arc<Device>, running: Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    let _guard = CaptureGuard(dev.clone());

    log::info(&format!("{} 采集线程启动", dev.name()));
    dev.rt().screenshot_last_limit_time = mono_secs();
    dev.rt().wait_time = 0.0;

    let mut last_error = String::new();

    while running.load(Ordering::Relaxed) {
        // 页面不对就歇着（对齐 Python：非 SCREEN/CAMERA 页清空队列后慢睡）
        let page = dev.rt().state_machine;
        let base = config::base_page_id(page);
        let is_screen = base == config::SCREEN_PAGE_ID;
        let is_camera = base == config::CAMERA_VIDEO_ID;
        let active = dev.is_connected() && (is_screen || is_camera);
        if !active {
            dev.clear_pending_frame();
            // 离开相机页时把相机让出去，否则别的程序（微信/相机）打不开它
            if is_camera_gate_open() {
                crate::device::camera::mark_idle();
                set_camera_gate(false);
            }
            sleep_ms(200);
            continue;
        }

        let shrink_type = dev.rt().config.shrink_type;
        let camera_pref = dev.rt().config.camera_var.clone();
        // 当前页是竖屏一套且该页支持电脑侧竖屏时：直接把源位图适配成 80×160，
        // 屏幕镜像 / 相机都得到真正的竖屏画面（见 `device_portrait`）。
        let portrait_mode = config::is_portrait_page_id(page)
            && crate::pages::portrait_layout::page_supported(page);

        // 相机页：从摄像头线程取共享快照；屏幕镜像页：抓桌面/窗口
        let shot: Result<Shot, String> = if is_camera {
            set_camera_gate(true);
            let (dx, dy) = (burn_dx_now(&dev), burn_dy_now(&dev));
            match crate::device::camera::take_latest(&camera_pref) {
                Ok(bmp) => {
                    if portrait_mode {
                        Ok(Shot::Portrait(
                            crate::pages::device_portrait::fit_bitmap_to_portrait(
                                bmp.width,
                                bmp.height,
                                &bmp.data,
                                shrink_type,
                            ),
                        ))
                    } else {
                        encode_bitmap(&bmp, shrink_type, dx, dy)
                            .map(|(c, h)| Shot::Landscape(c, h))
                    }
                }
                Err(e) => Err(e),
            }
        } else {
            let target = {
                let rt = dev.rt();
                Target::from_config(&rt.config)
            };
            let (dx, dy) = {
                let rt = dev.rt();
                (
                    rt.burn_offset_x.max(0) as u32,
                    rt.burn_offset_y.max(0) as u32,
                )
            };
            match grab(target) {
                Ok(bmp) => {
                    if portrait_mode {
                        Ok(Shot::Portrait(
                            crate::pages::device_portrait::fit_bitmap_to_portrait(
                                bmp.width,
                                bmp.height,
                                &bmp.data,
                                shrink_type,
                            ),
                        ))
                    } else {
                        encode_bitmap(&bmp, shrink_type, dx, dy)
                            .map(|(c, h)| Shot::Landscape(c, h))
                    }
                }
                Err(e) => Err(e),
            }
        };

        match shot {
            Ok(Shot::Landscape(canvas, hexstream)) => {
                if !last_error.is_empty() {
                    last_error.clear();
                }
                // 预览
                if dev.rt().config.preview_enabled != 0 {
                    let rgb = crate::device::frame::canvas_to_rgb888(&canvas);
                    dev.set_preview_rgb(rgb);
                }
                dev.set_pending_frame(hexstream);
            }
            Ok(Shot::Portrait(canvas)) => {
                if !last_error.is_empty() {
                    last_error.clear();
                }
                // 竖屏画布本身就是逻辑正立的 80×160，预览直接按竖屏显示。
                if dev.rt().config.preview_enabled != 0 {
                    let rgb = crate::device::frame::canvas_to_rgb888(&canvas);
                    dev.set_preview_rgb_shaped(rgb, true);
                }
                dev.set_pending_portrait(canvas);
            }
            Err(e) => {
                if e != last_error {
                    log::throttled(
                        &format!("shot_err:{}", dev.index),
                        &format!(
                            "{}失败 {e}",
                            if is_camera { "获取摄像头画面" } else { "获取图像" }
                        ),
                        10.0,
                    );
                    last_error = e;
                }
            }
        }

        // 帧率控制（含能效降频）
        fps_control(&dev);
    }
}

/// 采集线程一帧的输出：横屏走原有整帧编码，竖屏直接给逻辑 80×160 画布。
enum Shot {
    Landscape(Canvas, Vec<u8>),
    Portrait(Canvas),
}

fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 防烧屏横向偏移（当前值取一次快照）。
fn burn_dx_now(dev: &Arc<Device>) -> u32 {
    dev.rt().burn_offset_x.max(0) as u32
}

/// 防烧屏纵向偏移（当前值取一次快照）。
fn burn_dy_now(dev: &Arc<Device>) -> u32 {
    dev.rt().burn_offset_y.max(0) as u32
}

/// 「有屏幕正在用相机」的全局标记（进程内所有屏共享一台相机）。
///
/// 只在采集线程里被读写，用 AtomicBool 足够。
static CAMERA_GATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn is_camera_gate_open() -> bool {
    CAMERA_GATE.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_camera_gate(v: bool) {
    CAMERA_GATE.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// `fps_control`：按 `fps_var` 与能效系数节流。
///
/// Python 用「欠账累加」让平均帧率稳定；这里保留同样思路，
/// 但上限截断到 2 秒，避免长时间卡顿后一次性灌帧。
pub fn fps_control(dev: &Arc<Device>) {
    // ⚠ 这里必须**先把两把数据都取干净再离开作用域**。
    //
    // 曾经写成 `let rt = dev.rt(); (rt.config.fps_var, dev.power_factor())`，
    // 而 `power_factor()` 内部还要 `self.rt()` —— `std::sync::Mutex` 不可重入，
    // 同一线程第二次 lock 会永久阻塞。症状是「切一下页面整个界面冻住，
    // 但另一块屏的线程还在照常刷日志」，因为只有采集线程卡死、
    // 而 UI 线程正等它持有的那把锁。
    //
    // 能效等级与 fps_var 都在同一份 `rt` 里，一次读完即可，不需要再调方法。
    let (fps_cfg, level) = {
        let rt = dev.rt();
        (rt.config.fps_var.max(1) as f64, rt.config.power_mode)
    };
    let level = if level <= 0 { 0 } else { level.min(5) };
    let factor = match level {
        0 => 1.0,
        1 => 4.0,
        2 => 3.0,
        3 => 2.0,
        4 => 1.5,
        _ => 1.2,
    };
    let fps = if level >= 1 {
        (fps_cfg / factor).max(1.0)
    } else {
        fps_cfg
    };
    let period = 1.0 / fps;

    // 注意：`mono_secs()` 返回的就是「秒」（as_secs_f64）。曾误写成 `now / 1000.0`，
    // 导致与 `screenshot_last_limit_time`（秒）相减得到 −1.7e9 秒，wait_time 被永久
    // 置为巨大正数，每帧都被 `wait.min(2.0)` 睡满 2 秒，采集线程实际只有 ~0.5 fps。
    let now_s = mono_secs();
    let (elapse, wait) = {
        let mut rt = dev.rt();
        let mut elapse = now_s - rt.screenshot_last_limit_time;
        if elapse > 5.0 {
            rt.wait_time = 0.0;
            elapse = period;
        }
        rt.screenshot_last_limit_time = now_s;
        rt.wait_time += period - elapse;
        let w = rt.wait_time;
        if w < -5.0 {
            rt.wait_time = 0.0;
        }
        (elapse, w)
    };
    let _ = elapse;
    if wait > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(wait.min(2.0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_from_config() {
        let mut c = config::Config::default();
        c.select_window_hwnd = 0;
        assert_eq!(Target::from_config(&c), Target::Desktop);
        c.select_window_hwnd = 12345;
        assert_eq!(Target::from_config(&c), Target::Window(12345));
    }

    #[test]
    fn fit_produces_exact_canvas_size() {
        // 构造 4x4 纯红 BGRA
        let bmp = Bitmap {
            width: 4,
            height: 4,
            data: vec![0, 0, 255, 255].repeat(16),
        };
        let c = fit_to_canvas(&bmp, 0);
        assert_eq!(c.width, config::SHOW_WIDTH);
        assert_eq!(c.height, config::SHOW_HEIGHT);
        // 等比缩放后应铺满整个高度（4x4 → 80x80 居中）
        let mid = c.get_pixel(80, 40);
        assert_eq!(mid, (255, 0, 0));
    }

    #[test]
    fn fit_odd_bitmap_does_not_panic() {
        let bmp = Bitmap {
            width: 1,
            height: 1,
            data: vec![255, 255, 255, 255],
        };
        let c = fit_to_canvas(&bmp, 1);
        assert_eq!(c.width, config::SHOW_WIDTH);
    }

    #[cfg(windows)]
    #[test]
    fn window_grab_returns_valid_bitmap() {
        // 真实创建一个小窗口：PrintWindow 成功走客户端区，失败则走 BitBlt 区域回退，
        // 两条路径都必须返回尺寸自洽的 BGRA 位图。
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_POPUP, WS_VISIBLE,
        };
        let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
        let title: Vec<u16> = "MSU2 mirror test".encode_utf16().chain(Some(0)).collect();
        // SAFETY: 用系统内置 STATIC 窗口类创建一个 200x120 的弹出窗口；返回前必定 DestroyWindow。
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                40,
                40,
                200,
                120,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "创建测试窗口失败");
        let grabbed = grab(Target::Window(hwnd as isize));
        // SAFETY: hwnd 由上面的 CreateWindowExW 创建且只销毁这一次。
        unsafe { DestroyWindow(hwnd) };
        let bmp = grabbed.expect("窗口采集应成功（PrintWindow 或回退）");
        assert!(bmp.width > 0 && bmp.height > 0);
        assert_eq!(bmp.data.len(), bmp.width as usize * bmp.height as usize * 4);
    }
}

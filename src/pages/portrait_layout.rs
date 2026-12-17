//! 竖屏页面（80×160 逻辑画布）的布局与横屏画布自适应重排。
//!
//! 从本版起横屏、竖屏各是一套独立页面：横屏 ID 0..27（名称以「（横屏）」结尾），
//! 竖屏 ID 28..55（名称以「（竖屏）」结尾，一一对应）。不再有全局「竖屏布局」开关：
//! - 选到竖屏文字/画布页时，按竖屏宽度重新折行/重排（`reflow`）；
//! - 网络流量/磁盘读写竖屏页走专用布局（`portrait_pages`）；
//! - 时间、状态、屏幕镜像、相机竖屏页由电脑绘 80×160 画布整帧发送（`device_portrait`）；
//! - 只有 Flash 内的动图/相册整帧像素读不到，竖屏页由固件整幅旋转到竖向
//!   （`firmware_vertical_direction`），横竖页之间切换会重设方向。
//!
//! 方向：只保留 0=正向 / 1=反向 180° 两态。竖屏页切换方向时翻转 `portrait_flip`：
//! 逻辑竖屏画布经 `render::portrait::portrait_to_device` 预旋转成 160×80 设备帧，
//! 预览始终给人眼看到的正立 80×160 图；横屏页切换方向只翻转 `lcd_change` 0↔1。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::config;
use crate::config::color::Rgb;
use crate::device::runtime::Device;
use crate::render::Canvas;

pub const PORTRAIT_W: u32 = 80;
pub const PORTRAIT_H: u32 = 160;

/// 离线效果图捕获开关（`--portrait-real-gallery` 专用）。
///
/// 打开后 `send_portrait` / `send_canvas_with_preview` 只把「人眼所见」的
/// 竖屏逻辑画布存进捕获槽，不预旋转、不碰串口；正常运行时恒为 false，零影响。
static CAPTURE_ON: AtomicBool = AtomicBool::new(false);
static CAPTURE_CANVAS: Mutex<Option<Canvas>> = Mutex::new(None);

pub fn capture_begin() {
    CAPTURE_ON.store(true, Ordering::SeqCst);
    *CAPTURE_CANVAS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn capture_end() {
    CAPTURE_ON.store(false, Ordering::SeqCst);
}

pub fn capture_is_on() -> bool {
    CAPTURE_ON.load(Ordering::SeqCst)
}

pub fn capture_store(canvas: Canvas) {
    *CAPTURE_CANVAS.lock().unwrap_or_else(|e| e.into_inner()) = Some(canvas);
}

pub fn capture_take() -> Option<Canvas> {
    CAPTURE_CANVAS.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// 接受横屏 ID 或竖屏 ID，统一按基础页 ID 判断是否有电脑侧 80×160 布局。
/// 不含：动图/相册（Flash 整帧走固件旋转）、网络流量/磁盘读写（专用竖屏布局）。
pub fn page_supported(page_id: i32) -> bool {
    use crate::config::*;
    let base = base_page_id(page_id);
    matches!(
        base,
        ABOUT_PAGE_ID
            | MARQUEE_PAGE_ID
            | PCTIME_PAGE_ID
            | STATE_PAGE_ID
            | SCREEN_PAGE_ID
            | CAMERA_VIDEO_ID
            | PING_PAGE_ID
            | PROC_PAGE_ID
            | TIMER_PAGE_ID
            | MEMO_PAGE_ID
            | TODO_PAGE_ID
            | WORLDCLOCK_PAGE_ID
            | LUNAR_PAGE_ID
            | GAUGE_PAGE_ID
            | HWDETAIL_PAGE_ID
            | WEATHER_PAGE_ID
            | CRYPTO_PAGE_ID
            | HOTSEARCH_PAGE_ID
            | BATTERY_PAGE_ID
            | DEEPSEEK_PAGE_ID
            | MUSIC_PAGE_ID
            | API_PAGE_ID
            | CUSTOM1_PAGE_ID
            | CUSTOM2_PAGE_ID
    )
}

/// 整帧内容存放在设备 Flash 里、电脑侧无法读取像素重排的页面：
/// 只对它们使用固件旋转方向（时间/状态/镜像/相机已改为电脑侧竖屏画布）。
pub fn firmware_vertical_page(page_id: i32) -> bool {
    matches!(
        config::base_page_id(page_id),
        config::GIF_PAGE_ID | config::PHOTO_PAGE_ID
    )
}

/// 固件整幅旋转方向码（仅 4/5 两种）：
/// `portrait_flip == false` 时假定物理安装顺时针（人眼看到的原生帧顺时针转了一次），
/// 因此固件需反向旋转 90° 抵消 → 方向码 **5（逆时针90°）**；
/// `portrait_flip == true`（物理安装逆时针）→ 方向码 **4（顺时针90°）**。
pub fn firmware_vertical_direction(flip: bool) -> i32 {
    if flip {
        4
    } else {
        5
    }
}

/// 页面是否属于竖屏页面集（ID 28..=55）。横竖两套各自独立，不再受配置开关影响。
pub fn page_vertical(page_id: i32) -> bool {
    config::is_portrait_page_id(page_id)
}

/// 当前设备正在渲染的页面是否就是 `page_id` 对应的竖屏版（供文字/画布页内部选择竖屏布局）。
/// `page_id` 传横屏基础常量或当前竖屏 ID 都可以；横屏页恒为 false。
/// 注意：调用方不能持有 `dev.rt()` 守卫时调用本函数（内部会再取锁）。
pub fn active_for(dev: &Arc<Device>, page_id: i32) -> bool {
    let rt = dev.rt();
    let cur = rt.state_machine;
    config::is_portrait_page_id(cur)
        && config::base_page_id(cur) == config::base_page_id(page_id)
        && page_supported(cur)
}

/// 竖屏逻辑画布 → 设备帧预旋转 → 发送（预览用正立逻辑图）。
pub fn send_portrait(dev: &Arc<Device>, logical: &Canvas) -> Result<(), String> {
    if capture_is_on() {
        capture_store(logical.clone());
        return Ok(());
    }
    let (dir, flip) = {
        let rt = dev.rt();
        (rt.lcd_change_now.rem_euclid(4), rt.config.portrait_flip != 0)
    };
    let frame = crate::render::portrait::portrait_to_device(logical, dir, flip)
        .ok_or_else(|| format!("当前显示方向码 {dir} 无法正立显示竖屏布局"))?;
    if crate::device::frame::send_canvas_with_preview(dev, &frame, logical) {
        Ok(())
    } else {
        Err("整帧发送失败".to_string())
    }
}

/// 取画面主色（出现最多的颜色）作为底色。
fn dominant_bg(c: &Canvas) -> Rgb {
    let mut count: HashMap<Rgb, u32> = HashMap::new();
    let step = if c.width * c.height > 4096 { 2 } else { 1 };
    let mut y = 0i32;
    while y < c.height as i32 {
        let mut x = 0i32;
        while x < c.width as i32 {
            *count.entry(c.get_pixel(x, y)).or_insert(0) += 1;
            x += step;
        }
        y += step;
    }
    count
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .map(|(k, _)| k)
        .unwrap_or((0, 0, 0))
}

/// 把任意 160×80（或其它横版）画布重排成 80×160 竖屏逻辑画布。
///
/// 1. 按「整行无墨迹」切出内容条带（一行的文字、一根横条各自成带）；
/// 2. 条带宽度超过 78px 时，在最近的无墨迹空列处切成若干列块（找不到空列则硬切）；
/// 3. 列块按「条带从上到下、每带从左到右」顺序在 80px 宽画布上堆叠；
/// 4. 总高不足 160 时垂直居中；超过 160 时整体等比缩小到 80×160。
pub fn reflow(landscape: &Canvas) -> Canvas {
    let bg = dominant_bg(landscape);
    let w = landscape.width as i32;
    let h = landscape.height as i32;
    let bw = PORTRAIT_W as i32;
    let bh = PORTRAIT_H as i32;
    const MAXW: i32 = 80;
    const GAP: i32 = 3;

    let has_ink = |x: i32, y: i32| landscape.get_pixel(x, y) != bg;
    let row_ink = |y: i32| (0..w).any(|x| has_ink(x, y));
    let col_ink = |x: i32, y0: i32, y1: i32| (y0..y1).any(|y| has_ink(x, y));

    // 1) 条带
    let mut bands: Vec<(i32, i32)> = Vec::new();
    let mut y = 0;
    while y < h {
        while y < h && !row_ink(y) {
            y += 1;
        }
        let y0 = y;
        while y < h && row_ink(y) {
            y += 1;
        }
        if y > y0 {
            bands.push((y0, y));
        }
    }

    // 2) 每个条带切成 ≤MAXW 的列块
    //    整条带是同一颜色的实心横条（进度条/柱状条）时不切开，压缩成一条 ≤78px 的横条，
    //    这样仪表页的「标签 + 横条」不会被拦腰截成两行。
    enum Block {
        Region(i32, i32, i32, i32), // x0,y0,x1,y1
        Bar { y0: i32, y1: i32, color: Rgb, src_w: i32 },
    }
    let mut blocks: Vec<Block> = Vec::new();
    for (y0, y1) in bands {
        let mut solid: Option<Rgb> = None;
        let mut uniform = true;
        let mut minx = w;
        let mut maxx = -1;
        'scan: for yy in y0..y1 {
            for xx in 0..w {
                let p = landscape.get_pixel(xx, yy);
                if p != bg {
                    match solid {
                        None => solid = Some(p),
                        Some(c) if c != p => {
                            uniform = false;
                            break 'scan;
                        }
                        _ => {}
                    }
                    if xx < minx {
                        minx = xx;
                    }
                    if xx > maxx {
                        maxx = xx;
                    }
                }
            }
        }
        if uniform && solid.is_some() && maxx >= 0 && (maxx - minx + 1) <= MAXW {
            // 窄条本身放得下；仍按普通块处理（保留精确像素）。
        } else if uniform && solid.is_some() && maxx >= minx && (y1 - y0) >= 3 {
            blocks.push(Block::Bar {
                y0,
                y1,
                color: solid.unwrap_or(bg),
                src_w: maxx - minx + 1,
            });
            continue;
        }
        let mut x = 0;
        while x < w {
            while x < w && !col_ink(x, y0, y1) {
                x += 1;
            }
            if x >= w {
                break;
            }
            let start = x;
            let limit = (start + MAXW).min(w);
            let mut end = limit;
            if limit < w {
                // 优先在空列处断开，保留完整字符/图形
                let mut probe = limit - 1;
                let floor = start + 24;
                while probe > floor {
                    if !col_ink(probe, y0, y1) {
                        end = probe + 1;
                        break;
                    }
                    probe -= 1;
                }
            }
            // 去掉块尾空白列
            while end > start + 1 && !col_ink(end - 1, y0, y1) {
                end -= 1;
            }
            if end <= start {
                break;
            }
            // 列块内部若全是同一种颜色的连续实心像素（标签右边的进度条），
            // 也按横条等比压缩，而不是截断。
            let mut uni_color: Option<Rgb> = None;
            let mut uni = true;
            'chk: for yy in y0..y1 {
                for xx in start..end {
                    let p = landscape.get_pixel(xx, yy);
                    if p == bg {
                        continue;
                    }
                    match uni_color {
                        None => uni_color = Some(p),
                        Some(c) if c != p => {
                            uni = false;
                            break 'chk;
                        }
                        _ => {}
                    }
                }
            }
            if uni && uni_color.is_some() && (end - start) >= 24 && (y1 - y0) >= 3 {
                blocks.push(Block::Bar {
                    y0,
                    y1,
                    color: uni_color.unwrap_or(bg),
                    src_w: end - start,
                });
            } else {
                blocks.push(Block::Region(start, y0, end, y1));
            }
            x = end;
        }
    }

    if blocks.is_empty() {
        return Canvas::filled(PORTRAIT_W, PORTRAIT_H, bg);
    }

    // 3) 堆叠
    let block_h = |b: &Block| -> i32 {
        match b {
            Block::Region(_, y0, _, y1) => y1 - y0,
            Block::Bar { y0, y1, .. } => y1 - y0,
        }
    };
    let total_h: i32 = blocks.iter().map(&block_h).sum::<i32>() + GAP * (blocks.len() as i32 - 1);
    let mut tall = Canvas::filled(PORTRAIT_W, total_h.max(1) as u32, bg);
    let mut cy = 0i32;
    for b in &blocks {
        match *b {
            Block::Region(x0, y0, x1, y1) => {
                let bwid = x1 - x0;
                let ox = ((bw - bwid) / 2).max(0);
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let px = landscape.get_pixel(xx, yy);
                        if px != bg {
                            tall.set_pixel(ox + (xx - x0), cy + (yy - y0), px);
                        }
                    }
                }
            }
            Block::Bar { y0, y1, color, src_w } => {
                let new_w = ((src_w as f32) * 78.0 / w as f32).round().clamp(4.0, 78.0) as i32;
                let ox = (bw - new_w) / 2;
                for yy in 0..(y1 - y0) {
                    for xx in 0..new_w {
                        tall.set_pixel(ox + xx, cy + yy, color);
                    }
                }
            }
        }
        cy += block_h(b) + GAP;
    }

    // 4) 装进 80×160
    let mut out = Canvas::filled(PORTRAIT_W, PORTRAIT_H, bg);
    if total_h <= bh {
        let off_y = (bh - total_h) / 2;
        for yy in 0..total_h {
            for xx in 0..bw {
                let px = tall.get_pixel(xx, yy);
                if px != bg {
                    out.set_pixel(xx, off_y + yy, px);
                }
            }
        }
    } else {
        // 等比缩小（最近邻）：总高 >160 时才触发
        for dy in 0..bh {
            let sy = (dy as i64 * (total_h as i64 - 1) / (bh as i64 - 1)) as i32;
            for dx in 0..bw {
                let px = tall.get_pixel(dx, sy);
                if px != bg {
                    out.set_pixel(dx, dy, px);
                }
            }
        }
    }
    out
}

// ==================== 文字页竖屏重绘 ====================

const TEXT_MAX_W: i32 = PORTRAIT_W as i32 - 8;

/// 智能折行：
/// - 连续 ASCII 单词/数字（如 `8.8.8.8:`、`23.4`、`TTL`）整体不拆开，放不下才硬切；
/// - 中日韩字符每个可单独成行，空格只在英文单词之间保留一个；
/// - 空行保留。
fn wrap_smart(text: &str, f: &crate::render::font::LoadedFont, max_w: i32, allow_hard: bool) -> Vec<String> {
    // 把一段切成「不可拆单元」：ASCII 词整体一个，CJK 每字一个，空格作分隔符。
    // (前面是否有空白, 单元文本)：空格属于分隔信息，保留英文词与中文之间的间距。
    fn tokenize(para: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        let mut word = String::new();
        let mut pending_space = false;
        for ch in para.chars() {
            let ascii_word = ch.is_ascii() && !ch.is_ascii_whitespace();
            if ascii_word {
                if word.is_empty() {
                    // 记下该词前是否有空白
                }
                word.push(ch);
            } else {
                if !word.is_empty() {
                    out.push((pending_space, std::mem::take(&mut word)));
                    pending_space = false;
                }
                if ch.is_ascii_whitespace() {
                    pending_space = true;
                    continue;
                }
                out.push((pending_space, ch.to_string()));
                pending_space = false;
            }
        }
        if !word.is_empty() {
            out.push((pending_space, word));
        }
        out
    }
    fn hard_split(tok: &str, f: &crate::render::font::LoadedFont, max_w: i32, out: &mut Vec<String>) -> String {
        // 把超长单字拆到 max_w 内；返回最后一行残余（不压入 out）。
        // 策略：先把整串按标点（- . / : _ ,）切成段，再尽量把相邻段装进一行。
        // 这样 "github.com/duma520" 会优先在 '/' 之后断开而不是一溢出就在早先的 '.' 处切，
        // 日期也尽量保留 "YYYY-MM-DD" 的连贯片段；个别段本身超宽时才逐字符硬切。
        let mut segs: Vec<String> = Vec::new();
        let mut cur = String::new();
        for ch in tok.chars() {
            cur.push(ch);
            if matches!(ch, '-' | '.' | '/' | ':' | '_' | ',') {
                segs.push(std::mem::take(&mut cur));
            }
        }
        if !cur.is_empty() {
            segs.push(cur);
        }
        let mut line = String::new();
        for seg in segs {
            let mut trial = line.clone();
            trial.push_str(&seg);
            if f.measure(&trial) <= max_w {
                line = trial;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            if f.measure(&seg) <= max_w {
                line = seg;
                continue;
            }
            // 单个段太宽：逐字符硬切，剩余部分留在 line 里。
            for ch in seg.chars() {
                let mut t2 = line.clone();
                t2.push(ch);
                if f.measure(&t2) > max_w && !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                line.push(ch);
            }
        }
        line
    }
    let mut lines: Vec<String> = Vec::new();
    for para in text.split('\n') {
        if para.is_empty() {
            lines.push(String::new());
            continue;
        }
        let tokens = tokenize(para);
        let mut cur = String::new();
        for (had_space, tok) in tokens {
            let need_space = !cur.is_empty() && had_space;
            let mut trial = cur.clone();
            if need_space {
                trial.push(' ');
            }
            trial.push_str(&tok);
            if f.measure(&trial) <= max_w {
                cur = trial;
                continue;
            }
            if !cur.is_empty() {
                out_push_line(&mut lines, &cur);
                cur.clear();
            }
            let t2 = tok.trim();
            if f.measure(t2) > max_w {
                if allow_hard {
                    cur = hard_split(t2, f, max_w, &mut lines);
                } else {
                    lines.push("\u{0}".to_string());
                }
            } else {
                cur = t2.to_string();
            }
        }
        if !cur.is_empty() {
            out_push_line(&mut lines, &cur);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn out_push_line(lines: &mut Vec<String>, line: &str) {
    let t = line.trim();
    if !t.is_empty() {
        lines.push(t.to_string());
    }
}

/// 按竖屏宽度折行；返回 (字体, 行列表, 行高)。
fn wrap_for_portrait(text: &str, px: u32) -> Option<(crate::render::font::LoadedFont, Vec<String>, i32)> {
    let top = px.max(8).min(60);
    // 第一轮：优先缩小字号保住完整单词/数字（不断行内截断），例如 "8.8.8.8:" 不拆开。
    let mut size = top;
    while size >= 10 {
        if let Some(f) = crate::render::pages_render::font(size) {
            let lh = size as i32 + 3;
            let lines = wrap_smart(text, &f, TEXT_MAX_W, false);
            let broken = lines.iter().any(|l| l == "\u{0}");
            if !broken && lines.len() as i32 * lh <= PORTRAIT_H as i32 - 8 {
                return Some((f, lines, lh));
            }
        }
        size -= 1;
    }
    // 兜底：允许长串硬切，继续缩字号直到放得下。
    let mut size = top;
    loop {
        if let Some(f) = crate::render::pages_render::font(size) {
            let lh = size as i32 + 3;
            let lines = wrap_smart(text, &f, TEXT_MAX_W, true);
            if lines.len() as i32 * lh <= PORTRAIT_H as i32 - 8 || size <= 8 {
                return Some((f, lines, lh));
            }
        }
        if size <= 8 {
            return None;
        }
        size -= 1;
    }
}

pub fn simple_text_canvas(text: &str, px: u32, front: Rgb, back: Rgb) -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, back);
    // 短文本优先整体缩字号保持一行居中（例如计时器 "25:00"），不拆成两行。
    if !text.contains('\n') {
        let mut s = px.max(8).min(60);
        let mut single: Option<(crate::render::font::LoadedFont, u32)> = None;
        while s >= 14 {
            if let Some(f) = crate::render::pages_render::font(s) {
                if f.measure(text) <= TEXT_MAX_W {
                    single = Some((f, s));
                    break;
                }
            }
            s -= 1;
        }
        if let Some((f, sz)) = single {
            let w = f.measure(text);
            let x = ((PORTRAIT_W as i32 - w) / 2).max(2);
            let y = (PORTRAIT_H as i32 - sz as i32) / 2;
            crate::render::font::draw_text(&mut c, text, x, y, Some(&f), front, crate::render::font::Anchor::LeftAscender);
            return c;
        }
    }
    if let Some((f, lines, lh)) = wrap_for_portrait(text, px) {
        let total = lines.len() as i32 * lh;
        let mut y = ((PORTRAIT_H as i32 - total) / 2).max(2);
        for line in &lines {
            let w = f.measure(line);
            let x = ((PORTRAIT_W as i32 - w) / 2).max(2);
            crate::render::font::draw_text(&mut c, line, x, y, Some(&f), front, crate::render::font::Anchor::LeftAscender);
            y += lh;
        }
    }
    c
}

pub fn lines_canvas(lines: &[String], px: u32, front: Rgb, back: Rgb) -> Canvas {
    let colored: Vec<(String, Rgb)> = lines.iter().map(|l| (l.clone(), front)).collect();
    lines_canvas_multi(&colored, px, back)
}

/// 多色逐行版：每个原始行带自己的前景色，折行后各段继承该颜色（农历三色行、天气等用）。
pub fn lines_canvas_multi(lines: &[(String, Rgb)], px: u32, back: Rgb) -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, back);
    // 逐行保留原有换行边界：先在原字号下看折行后是否超页高，超了再逐级缩字号。
    let mut size = px.max(8).min(60);
    let mut chosen: Option<(crate::render::font::LoadedFont, Vec<(String, Rgb)>, i32)> = None;
    loop {
        if let Some(f) = crate::render::pages_render::font(size) {
            let lh = size as i32 + 3;
            let mut wrapped: Vec<(String, Rgb)> = Vec::new();
            for (line, col) in lines {
                if line.trim().is_empty() {
                    wrapped.push((String::new(), *col));
                } else {
                    for seg in wrap_smart(line, &f, TEXT_MAX_W, true) {
                        wrapped.push((seg, *col));
                    }
                }
            }
            if wrapped.len() as i32 * lh <= PORTRAIT_H as i32 - 8 || size <= 8 {
                chosen = Some((f, wrapped, lh));
                break;
            }
        }
        if size <= 8 {
            break;
        }
        size -= 1;
    }
    if let Some((f, wrapped, lh)) = chosen {
        let mut y = 3i32;
        for (line, col) in &wrapped {
            if y + lh > PORTRAIT_H as i32 + lh {
                break;
            }
            crate::render::font::draw_text(&mut c, line, 4, y, Some(&f), *col, crate::render::font::Anchor::LeftAscender);
            y += lh;
        }
    }
    c
}

/// 竖屏跑马灯：把完整文字按屏宽折行；放得下就居中静态显示，放不下就从下往上匀速滚动（循环无缝）。
///
/// 横屏跑马灯的画布只有 160px 宽，任何时刻屏外文字不在画布里；竖屏重排无法恢复屏外内容，
/// 所以竖屏必须从配置原文重新排版，而不是对横屏帧做列切块。
pub fn marquee_canvas(text: &str, px: u32, front: Rgb, back: Rgb, offset: f64) -> Canvas {
    let mut c = Canvas::filled(PORTRAIT_W, PORTRAIT_H, back);
    // 竖屏只有 80px 宽：跑马灯字号设上限 18，保证每行至少约 4 个中文字符（原字号 24 时一行仅 3 字，易出现孤字）。
    // 用户把字号调小（8~18）仍然照常生效。
    let size = px.clamp(8, 18);
    let Some(f) = crate::render::pages_render::font(size) else {
        return c;
    };
    // 用户可能用较长文字，先按原字号折行；若一行都放不下（超长无空格串）允许硬切。
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        lines.extend(wrap_smart(raw, &f, TEXT_MAX_W, true));
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    let lh = size as i32 + 4;
    let total_h = lines.len() as i32 * lh;
    if total_h <= PORTRAIT_H as i32 - 6 {
        let mut y = (PORTRAIT_H as i32 - total_h) / 2;
        for line in &lines {
            let w = f.measure(line);
            let x = ((PORTRAIT_W as i32 - w) / 2).max(2);
            crate::render::font::draw_text(&mut c, line, x, y, Some(&f), front, crate::render::font::Anchor::LeftAscender);
            y += lh;
        }
        return c;
    }
    // 竖向滚动：一整轮 = 全部行 + 2 行空白间隔；offset 增大时内容向上移动。
    let gap = lh * 2;
    let cycle = (total_h + gap).max(1);
    let off = offset.max(0.0).round() as i32 % cycle;
    for round in 0..=2 {
        let base = round * cycle - off;
        let mut y = base;
        for line in &lines {
            if y + lh > 0 && y < PORTRAIT_H as i32 {
                let w = f.measure(line);
                let x = ((PORTRAIT_W as i32 - w) / 2).max(2);
                crate::render::font::draw_text(&mut c, line, x, y, Some(&f), front, crate::render::font::Anchor::LeftAscender);
            }
            y += lh;
        }
    }
    c
}

/// 生成竖屏布局效果图用的演示画布（横屏样例 → 竖屏重排）。返回 (页面名, 竖屏 80×160 画布)。
pub fn demo_portrait_pages() -> Vec<(&'static str, Canvas)> {
    let mut out = Vec::new();
    let white = (255, 255, 255);
    let cyan = (0, 220, 255);
    let black = (0, 0, 0);

    // 1) 纯文字页：竖屏折行
    out.push((
        "网络延迟测试",
        simple_text_canvas("ping 8.8.8.8: 23.4 ms  TTL 117", 20, cyan, black),
    ));

    // 2) 列表页：竖屏逐行折行
    let lines = vec![
        "天气  Beijing  晴 26C".to_string(),
        "湿度 42%  风速 3级".to_string(),
        "空气质量 优  AQI 35".to_string(),
    ];
    out.push(("天气 (文字列表)", lines_canvas(&lines, 16, white, black)));

    // 3) 横屏监控画布 → 自动重排：标签 + 横条（模拟 GPU 仪表）
    let mut land = Canvas::filled(config::SHOW_WIDTH, config::SHOW_HEIGHT, black);
    if let Some(f) = crate::render::pages_render::font(14) {
        crate::render::font::draw_text(&mut land, "CPU 45%", 4, 2, Some(&f), white, crate::render::font::Anchor::LeftAscender);
        land.fill_rect(60, 4, 80, 8, cyan);
        crate::render::font::draw_text(&mut land, "GPU 72%", 4, 30, Some(&f), white, crate::render::font::Anchor::LeftAscender);
        land.fill_rect(60, 32, 120, 8, (255, 160, 0));
        crate::render::font::draw_text(&mut land, "RAM 58%", 4, 58, Some(&f), white, crate::render::font::Anchor::LeftAscender);
        land.fill_rect(60, 60, 96, 8, (120, 255, 120));
    }
    out.push(("状态监控 (画布重排)", reflow(&land)));

    // 4) 大字时钟风格
    out.push(("计时器风格大字", simple_text_canvas("25:00", 34, (255, 210, 0), black)));

    out
}

/// 画出几张演示图的 PNG（供 `--portrait-gallery <dir>` 使用）。
pub fn write_gallery(dir: &std::path::Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let pages = demo_portrait_pages();
    let scale = 4u32;
    let cols = 4u32;
    let rows = (pages.len() as u32 + cols - 1) / cols;
    let cw = PORTRAIT_W * scale + 24;
    let ch = PORTRAIT_H * scale + 40;
    let mut sheet = image::RgbImage::from_pixel(cols * cw, rows * ch, image::Rgb([24, 24, 28]));
    for (i, (name, c)) in pages.iter().enumerate() {
        // 单页放大 4×（最近邻）保存
        let mut img = image::RgbImage::new(PORTRAIT_W * scale, PORTRAIT_H * scale);
        for y in 0..PORTRAIT_H * scale {
            for x in 0..PORTRAIT_W * scale {
                let (r, g, b) = c.get_pixel((x / scale) as i32, (y / scale) as i32);
                img.put_pixel(x, y, image::Rgb([r, g, b]));
            }
        }
        let idx = format!("{:02}_{}.png", i + 1, name);
        let _ = img.save(dir.join(&idx));
        let col = i as u32 % cols;
        let row = i as u32 / cols;
        let ox = col * cw + 12 + (cw - 24 - PORTRAIT_W * scale) / 2;
        let oy = row * ch + 28;
        for y in 0..PORTRAIT_H * scale {
            for x in 0..PORTRAIT_W * scale {
                let p = img.get_pixel(x, y);
                sheet.put_pixel(ox + x, oy + y, *p);
            }
        }
    }
    sheet.save(dir.join("竖屏布局效果总览.png")).ok();
    Ok(pages.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_matrix_matches_design() {
        assert!(page_supported(config::ABOUT_PAGE_ID));
        assert!(page_supported(config::CUSTOM2_PAGE_ID));
        // 设备源页面已改为真正的竖屏版（电脑侧 80×160 画布或采集线程适配）。
        assert!(page_supported(config::SCREEN_PAGE_ID));
        assert!(page_supported(config::CAMERA_VIDEO_ID));
        assert!(page_supported(config::PCTIME_PAGE_ID));
        assert!(page_supported(config::STATE_PAGE_ID));
        // Flash 整帧页无法重排，走固件整幅旋转；专用竖屏页/横屏原生页不进重排。
        assert!(!page_supported(config::GIF_PAGE_ID));
        assert!(!page_supported(config::PHOTO_PAGE_ID));
        assert!(!page_supported(config::NETSPEED_PAGE_ID));
        assert!(!page_supported(config::DISKIO_PAGE_ID));
        // 同一套函数接受竖屏 ID：按基础页判断。
        assert!(page_supported(config::portrait_page_id(config::ABOUT_PAGE_ID).unwrap()));
        assert!(page_supported(config::portrait_page_id(config::SCREEN_PAGE_ID).unwrap()));
        assert!(page_supported(config::portrait_page_id(config::PCTIME_PAGE_ID).unwrap()));
        assert!(!page_supported(config::portrait_page_id(config::GIF_PAGE_ID).unwrap()));
        assert!(!page_supported(config::NETSPEED_PORTRAIT_PAGE_ID));
    }

    #[test]
    fn firmware_vertical_only_flash_pages_and_uses_4_or_5() {
        assert!(firmware_vertical_page(config::GIF_PAGE_ID));
        assert!(firmware_vertical_page(config::PHOTO_PAGE_ID));
        assert!(firmware_vertical_page(config::portrait_page_id(config::GIF_PAGE_ID).unwrap()));
        assert!(firmware_vertical_page(config::portrait_page_id(config::PHOTO_PAGE_ID).unwrap()));
        for id in [
            config::PCTIME_PAGE_ID,
            config::STATE_PAGE_ID,
            config::SCREEN_PAGE_ID,
            config::CAMERA_VIDEO_ID,
            config::ABOUT_PAGE_ID,
        ] {
            assert!(!firmware_vertical_page(id));
        }
        // 物理安装顺时针(flip=false) → 固件逆时针 5；逆时针(flip=true) → 顺时针 4。
        assert_eq!(firmware_vertical_direction(false), 5);
        assert_eq!(firmware_vertical_direction(true), 4);
    }

    #[test]
    fn every_landscape_page_has_a_suffixed_portrait_twin() {
        // 横竖各 28 页、一一对应；名称后缀明确，竖屏不是横屏页的别名。
        assert_eq!(config::PAGE_ID_CN.len(), 56);
        assert_eq!(config::PAGE_ID_EN.len(), 56);
        for base in 0..config::LANDSCAPE_PAGE_COUNT {
            let portrait = config::portrait_page_id(base).expect("横屏 base 应有竖屏对应页");
            assert!(config::page_name(base, false).ends_with("（横屏）"), "横屏页 {base} 缺后缀");
            assert!(config::page_name(portrait, false).ends_with("（竖屏）"), "竖屏页 {portrait} 缺后缀");
            assert!(config::page_name(base, true).ends_with(" (Landscape)"));
            assert!(config::page_name(portrait, true).ends_with(" (Portrait)"));
            assert!(page_vertical(portrait));
            assert!(!page_vertical(base));
            // 除 Flash 整帧页（走固件方向）外，所有竖屏页都必须有渲染路径：
            // page_supported 重排/电脑侧绘制，或网络流量/磁盘读写的专用竖屏布局。
            if firmware_vertical_page(base) {
                continue;
            }
            let dedicated = matches!(base, config::NETSPEED_PAGE_ID | config::DISKIO_PAGE_ID);
            assert!(
                page_supported(portrait) || dedicated,
                "页面 {portrait}（{}）没有竖屏布局",
                config::page_name(portrait, false)
            );
        }
    }

    #[test]
    fn reflow_always_returns_portrait_80x160() {
        let land = Canvas::filled(160, 80, (0, 0, 0));
        let p = reflow(&land);
        assert_eq!((p.width, p.height), (80, 160));
        assert_eq!(p.get_pixel(0, 0), (0, 0, 0));
    }

    #[test]
    fn reflow_stacks_wide_bands_into_portrait() {
        // 一条 140px 宽的亮条：应被切成两列块，而不是被裁掉
        let mut land = Canvas::filled(160, 80, (0, 0, 0));
        land.fill_rect(10, 10, 140, 6, (255, 255, 255));
        let p = reflow(&land);
        assert_eq!((p.width, p.height), (80, 160));
        let mut lit = 0;
        for y in 0..160 {
            for x in 0..80 {
                if p.get_pixel(x, y) != (0, 0, 0) {
                    lit += 1;
                }
            }
        }
        // 实心横条按比例压到竖屏宽度内：new_w = round(140*78/160)=68，面积 68*6
        assert_eq!(lit, 68 * 6);
    }

    #[test]
    fn short_text_centered_and_ink_present() {
        let c = simple_text_canvas("ping 8.8.8.8", 20, (0, 255, 0), (0, 0, 0));
        assert_eq!((c.width, c.height), (80, 160));
        // 单元测试在 target/debug/deps 下运行，找不到部署目录的字体；此时只校验画布尺寸。
        if crate::render::pages_render::font(20).is_none() {
            return;
        }
        let ink = (0..160).flat_map(|y| (0..80).map(move |x| (x, y))).filter(|&(x, y)| c.get_pixel(x, y) != (0, 0, 0)).count();
        assert!(ink > 50, "文字应有像素，实际 {ink}");
    }

    #[test]
    fn long_text_shrinks_to_fit_portrait() {
        let text = "abcdefghij klmnopqrst uvwxyz 0123456789 abcdefghij klmnopqrst uvwxyz";
        let c = simple_text_canvas(text, 24, (255, 255, 255), (0, 0, 0));
        // 底部 4px 以内不应被文字占用（保证没有溢出）
        for y in 156..160 {
            for x in 0..80 {
                assert_eq!(c.get_pixel(x, y), (0, 0, 0), "文字溢出到 y={y}");
            }
        }
    }

    #[test]
    fn lines_shrink_font_when_too_many() {
        let lines: Vec<String> = (0..12).map(|i| format!("Line {i} message abcdef")).collect();
        let c = lines_canvas(&lines, 16, (255, 255, 255), (0, 0, 0));
        assert_eq!((c.width, c.height), (80, 160));
        let last_row_ink = (0..80).any(|x| c.get_pixel(x, 159) != (0, 0, 0));
        assert!(!last_row_ink);
    }

    #[test]
    fn gallery_demo_has_portrait_canvases() {
        let pages = demo_portrait_pages();
        assert!(pages.len() >= 3);
        for (_, c) in pages {
            assert_eq!((c.width, c.height), (80, 160));
        }
    }

    #[test]
    fn date_and_url_break_at_punctuation_not_between_characters() {
        let Some(f) = crate::render::pages_render::font(14) else {
            return;
        };
        let lines = wrap_smart("构建 2026-12-17 github.com/duma520", &f, TEXT_MAX_W, true);
        assert_eq!(
            lines.join("").chars().filter(|c| !c.is_whitespace()).collect::<String>(),
            "构建2026-12-17github.com/duma520"
        );
        // 日期与域名断行必须落在 '-' / '.' / '/' 之后，不能出现 "2026-12-1" + "7"。
        for l in &lines {
            let t = l.trim_end();
            if t.starts_with("2026-") {
                assert!(t.ends_with('-'), "日期断行位置错误: {t}");
            }
            if t.contains("github") {
                assert!(t.ends_with('.') || t.ends_with('/'), "网址断行位置错误: {t}");
            }
        }
    }

    #[test]
    fn marquee_portrait_wraps_full_text_and_scrolls_vertically() {
        if crate::render::pages_render::font(24).is_none() {
            return;
        }
        let long = "MSU2 MINI 竖屏布局效果演示 · 欢迎使用 USB 副屏工具 · 真实页面重排输出";
        let a = marquee_canvas(long, 24, (0, 255, 0), (0, 0, 0), 0.0);
        let b = marquee_canvas(long, 24, (0, 255, 0), (0, 0, 0), 40.0);
        assert_eq!((a.width, a.height), (80, 160));
        let ink = |c: &Canvas| (0..160).flat_map(|y| (0..80).map(move |x| (x, y))).filter(|&(x, y)| c.get_pixel(x, y) != (0, 0, 0)).count();
        assert!(ink(&a) > 100 && ink(&b) > 100);
        assert_ne!(a.data, b.data, "长文本应随偏移纵向滚动");
        let short = marquee_canvas("短", 24, (0, 255, 0), (0, 0, 0), 40.0);
        let short0 = marquee_canvas("短", 24, (0, 255, 0), (0, 0, 0), 0.0);
        assert_eq!(short.data, short0.data, "放得下的短文本应静态居中");
        assert!(ink(&short) > 20);
    }

    #[test]
    fn page_vertical_is_decided_by_page_set_only() {
        assert!(page_vertical(config::NETSPEED_PORTRAIT_PAGE_ID));
        assert!(page_vertical(config::DISKIO_PORTRAIT_PAGE_ID));
        assert!(page_vertical(config::portrait_page_id(config::PCTIME_PAGE_ID).unwrap()));
        assert!(page_vertical(config::portrait_page_id(config::GIF_PAGE_ID).unwrap()));
        assert!(!page_vertical(config::PCTIME_PAGE_ID));
        assert!(!page_vertical(config::ABOUT_PAGE_ID));
        assert!(!page_vertical(config::GIF_PAGE_ID));
        assert!(!page_vertical(config::PHOTO_PAGE_ID));
        assert!(!page_vertical(9999));
    }
}

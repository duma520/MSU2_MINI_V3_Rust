//! Flash 烧录协议 + 图像转 RGB565（对齐 Python `Write_Flash_*` / `convertImageToRGB`）。
//!
//! 协议要点（`MSU2_MINI_V2.py:2803-2968`）：
//! - 写一页：先发 64 条 `[0x04, i, d0, d1, d2, d3]`（把 256 字节拆成 64×4 字节送进设备缓冲），
//!   再发 `[0x03, 0x03, 页高, 页中, 页低, 1]`（`fast`=已擦除直接写）完成该页；
//! - 擦除：`[0x03, 0x02, (addr%65536)>>8, addr&0xFF, (size%65536)>>8, size&0xFF]`（页号低 16 位）；
//! - 读一字节：`[0x03, 0x00, addr>>16, (addr>>8)&0xFF, addr&0xFF, 0]`，应答第 6 字节为值；
//! - 每页 256 字节，不足补 0xFF；整段先擦一次（页数 = 向上取整(len/256)）再逐页写。
//!
//! ⚠ 这些函数都会走串口并持有 `dev.link()`，**禁止在持有 `dev.rt()` guard 时调用**；
//! 烧录期间渲染线程由 `rt.burn_busy` 暂停，避免半页数据被整帧命令打断。

use std::path::Path;
use std::sync::Arc;

use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage};

use crate::config::SHOW_HEIGHT;
use crate::config::SHOW_WIDTH;
use crate::device::frame;
use crate::device::Device;

/// Flash 页大小（字节）。
pub const PAGE_BYTES: usize = 256;
/// 总页数（P25D80，1MB）。
pub const FLASH_PAGES: u32 = 4096;
/// 背景图像起始页（对应 Python `Write_Flash_hex_fast(3826, …)`）。
pub const BG_PAGE: u32 = 3826;
/// 相册图像起始页（对应 Python `Write_Flash_hex_fast(3926, …)`）。
pub const ALBUM_PAGE: u32 = 3926;
/// 固件/动图起始页。
pub const FIRMWARE_PAGE: u32 = 0;
/// 动图帧数（与 Python `Write_Photo_Path4` 一致）。
pub const GIF_FRAMES: usize = 32 + 4;

/// 一页 256 字节 RGB565 数据的字节数（160×80×2）。
pub const PHOTO_BYTES: usize = (SHOW_WIDTH as usize) * (SHOW_HEIGHT as usize) * 2;

/// 构造写一页的完整命令串（64 条 6 字节 + 1 条提交命令 = 390 字节）。
///
/// `fast=true` 对应「已擦除直接写」（提交码 0x03），`false` 对应带擦除写（提交码 0x01）。
pub fn page_commands(page_add: u32, data: &[u8; PAGE_BYTES], fast: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 * 6 + 6);
    for i in 0..64usize {
        out.push(4);
        out.push(i as u8);
        out.extend_from_slice(&data[i * 4..i * 4 + 4]);
    }
    out.push(3);
    out.push(if fast { 3 } else { 1 });
    out.push(((page_add >> 16) & 0xFF) as u8);
    out.push(((page_add >> 8) & 0xFF) as u8);
    out.push((page_add & 0xFF) as u8);
    out.push(1); // 每页一次写 1 页
    out
}

/// 构造擦除命令：`[0x03, 0x02, addr_hi, addr_lo, size_hi, size_lo]`（只取低 16 位）。
pub fn erase_command(page_add: u32, pages: u32) -> [u8; 6] {
    let a = page_add % 65536;
    let s = pages % 65536;
    [
        3,
        2,
        ((a >> 8) & 0xFF) as u8,
        (a & 0xFF) as u8,
        ((s >> 8) & 0xFF) as u8,
        (s & 0xFF) as u8,
    ]
}

/// 构造读 Flash 字节命令。
pub fn read_byte_command(addr: u32) -> [u8; 6] {
    [
        3,
        0,
        ((addr >> 16) & 0xFF) as u8,
        ((addr >> 8) & 0xFF) as u8,
        (addr & 0xFF) as u8,
        0,
    ]
}

/// 擦除 Flash 若干页。返回是否收到设备应答。
pub fn erase_pages(dev: &Arc<Device>, page_add: u32, pages: u32) -> bool {
    if pages == 0 {
        return true;
    }
    let recv = frame::serial_rw(dev, &erase_command(page_add, pages), true, 6);
    !recv.is_empty()
}

/// 写一页（`fast=true` 用于已擦除区域；`fast=false` 对应 Python `Write_Flash_Page`）。
pub fn write_page(dev: &Arc<Device>, page_add: u32, data: &[u8; PAGE_BYTES], fast: bool) -> bool {
    let recv = frame::serial_rw(dev, &page_commands(page_add, data, fast), true, 6);
    !recv.is_empty()
}

/// 读 Flash 一个字节（页内字节地址 `addr = page*256 + offset`）。
pub fn read_flash_byte(dev: &Arc<Device>, addr: u32) -> Option<u8> {
    let recv = frame::serial_rw(dev, &read_byte_command(addr), true, 6);
    if recv.len() > 5 {
        Some(recv[5])
    } else {
        None
    }
}

/// 把任意字节数据烧进 Flash：先整段擦除，再逐页写入（不足 256 字节补 0xFF）。
///
/// `on_progress(已完成页, 总页数)` 会在每页写完后回调；`on_stage` 报告阶段变化。
/// 返回写入的页数。
pub fn burn_bytes(
    dev: &Arc<Device>,
    page_add: u32,
    data: &[u8],
    on_stage: &mut dyn FnMut(&str),
    on_progress: &mut dyn FnMut(u32, u32),
) -> Result<u32, String> {
    if data.is_empty() {
        return Err("未读到数据，取消烧录。".to_string());
    }
    let page_count = (data.len() / PAGE_BYTES) as u32;
    let remain = data.len() % PAGE_BYTES;
    let total_pages = page_count + u32::from(remain != 0);
    if page_add + total_pages > FLASH_PAGES {
        return Err(format!(
            "超出 Flash 范围：起始页 {page_add} + {total_pages} 页 > {FLASH_PAGES} 页"
        ));
    }
    on_stage(&format!("擦除 Flash：起始页 {page_add}，共 {total_pages} 页"));
    on_progress(0, total_pages);
    if !erase_pages(dev, page_add, total_pages) {
        return Err(format!("擦除失败（起始页 {page_add}，{total_pages} 页）"));
    }
    on_stage("写入数据…");
    for i in 0..page_count {
        let mut buf = [0u8; PAGE_BYTES];
        let off = (i as usize) * PAGE_BYTES;
        buf.copy_from_slice(&data[off..off + PAGE_BYTES]);
        if !write_page(dev, page_add + i, &buf, true) {
            return Err(format!("第 {} 页写入失败", page_add + i));
        }
        on_progress(i + 1, total_pages);
    }
    if remain != 0 {
        let mut buf = [0xFFu8; PAGE_BYTES];
        let off = (page_count as usize) * PAGE_BYTES;
        buf[..remain].copy_from_slice(&data[off..off + remain]);
        if !write_page(dev, page_add + page_count, &buf, true) {
            return Err(format!("第 {} 页写入失败", page_add + page_count));
        }
        on_progress(total_pages, total_pages);
    }
    Ok(total_pages)
}

/// 按 Python `convertImageToRGB` 的规则把一张已解码图像转成 160×80 的 RGB565 字节流（25600 字节）。
///
/// 规则：宽高比 > 2:1 → 按高 80 等比缩放后居中裁 160×80；否则按宽 160 等比缩放后居中裁 160×80；
/// 缩放用 LANCZOS（对应 PIL `Image.Resampling.LANCZOS`）。
pub fn image_to_lcd_bytes(img: &DynamicImage) -> Vec<u8> {
    let rgb: RgbImage = img.to_rgb8();
    let w = rgb.width();
    let h = rgb.height();
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let (nw, nh, crop_x0, crop_y0) = if w > h * 2 {
        let nw = ((SHOW_HEIGHT * w) / h).max(1);
        let nh = SHOW_HEIGHT;
        let x0 = (nw.saturating_sub(SHOW_WIDTH)) / 2;
        (nw, nh, x0, 0)
    } else {
        let nw = SHOW_WIDTH;
        let nh = ((SHOW_WIDTH * h) / w).max(1);
        let y0 = (nh.saturating_sub(SHOW_HEIGHT)) / 2;
        (nw, nh, 0, y0)
    };
    let scaled = image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Lanczos3);
    let cropped =
        image::imageops::crop_imm(&scaled, crop_x0, crop_y0, SHOW_WIDTH, SHOW_HEIGHT).to_image();
    rgb_to_device_565(&cropped)
}

/// 逐像素打包为设备格式（对齐 Python :1838-1844 的两字节写法）。
pub fn rgb_to_device_565(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::with_capacity((img.width() * img.height() * 2) as usize);
    for px in img.pixels() {
        let [r, g, b] = px.0;
        out.push(((r >> 3) << 3) | (g >> 5));
        out.push((((g % 32) >> 2) << 5) | (b >> 3));
    }
    out
}

/// 打开任意静态图片文件（按 EXIF 方向摆正）并转为设备 RGB565 字节流。
pub fn image_file_to_lcd_bytes(path: &Path) -> Result<Vec<u8>, String> {
    if !path.exists() {
        return Err(format!("文件不存在：{}", path.display()));
    }
    let reader = ImageReader::open(path)
        .map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?;
    img.apply_orientation(orientation);
    let bytes = image_to_lcd_bytes(&img);
    if bytes.is_empty() {
        return Err(format!("图片\"{}\"转换失败", path.display()));
    }
    Ok(bytes)
}

/// 动图准备结果：36 帧 RGB565 数据 + 建议播放间隔（秒）+ 给用户的提示。
#[derive(Debug, Clone)]
pub struct GifPrepared {
    pub data: Vec<u8>,
    pub interval_secs: f64,
    pub message: String,
}

/// 解码 GIF 帧与延时（返回 RGBA 帧 + 每帧毫秒延时）。
fn decode_gif_frames(path: &Path) -> Result<(Vec<image::RgbaImage>, Vec<u32>), String> {
    use image::AnimationDecoder;
    let bytes = std::fs::read(path).map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?;
    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&bytes))
        .map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?;
    let raw = decoder
        .into_frames()
        .collect_frames()
        .map_err(|e| format!("图片\"{}\"打开失败：{e}", path.display()))?;
    if raw.is_empty() {
        return Err(format!("图片\"{}\"打开失败：无帧", path.display()));
    }
    let mut frames = Vec::with_capacity(raw.len());
    let mut delays = Vec::with_capacity(raw.len());
    for f in raw {
        let (num, den) = f.delay().numer_denom_ms();
        let ms = if den == 0 {
            100
        } else {
            (num / den.max(1)).max(1)
        };
        delays.push(if ms == 0 { 100 } else { ms });
        frames.push(f.into_buffer());
    }
    Ok((frames, delays))
}

/// 把一帧 RGBA 转成 160×80 RGB565 字节流（透明通道忽略，与 PIL `.convert("RGB")` 一致）。
fn frame_to_lcd_bytes(frame: &image::RgbaImage) -> Vec<u8> {
    let rgb = DynamicImage::ImageRgba8(frame.clone()).to_rgb8();
    let img = DynamicImage::ImageRgb8(rgb);
    image_to_lcd_bytes(&img)
}

/// 准备动图写入数据（对齐 Python `Write_Photo_Path4` :1934-2055）。
///
/// - `.gif`：按总时长/36 等分取 36 帧；总时长/36 < 10ms 时仍按 Python 逻辑出 36 帧但建议间隔回退 0.1s；
/// - 非 `.gif`：按 Python 的 `A0..A35` 命名规则或同目录同类扩展名取 36 张序列图。
pub fn prepare_gif(path: &Path) -> Result<GifPrepared, String> {
    if !path.exists() {
        return Err(format!("文件不存在：{}", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .ok_or_else(|| "文件名没有扩展名，名称不符".to_string())?;
    let mut out: Vec<u8> = Vec::with_capacity(PHOTO_BYTES * GIF_FRAMES);
    if ext == ".gif" {
        let (frames, durations) = decode_gif_frames(path)?;
        if frames.len() > 1000 {
            return Err("动图过大，无能为力".to_string());
        }
        if frames.len() <= 1 && durations.iter().sum::<u32>() <= 100 && frames.len() < 2 {
            // 单帧 GIF：按 Python「非动图文件」语义处理仍需提示，但设备端要求 36 帧——明确报错。
            return Err(format!("非动图文件：{}", path.display()));
        }
        let longs: u64 = durations.iter().map(|&d| d as u64).sum();
        let realduration = longs as f64 / GIF_FRAMES as f64;
        let (suggest_secs, message) = if realduration >= 10.0 {
            let secs = realduration / 1000.0;
            (secs, format!("建议动图间隔：{secs:.4}"))
        } else {
            (0.1, "动图太短，不建议使用此动图".to_string())
        };
        let mut gifseek = 0usize;
        let mut curtime = 0.0f64;
        let mut giftime = durations[0] as f64;
        for _ in 0..GIF_FRAMES {
            while giftime < curtime.trunc() {
                gifseek += 1;
                if gifseek >= durations.len() {
                    gifseek = durations.len() - 1;
                    break;
                }
                giftime += durations[gifseek] as f64;
            }
            curtime += realduration;
            let converted = frame_to_lcd_bytes(&frames[gifseek]);
            if converted.len() != PHOTO_BYTES {
                return Err("转换失败".to_string());
            }
            out.extend_from_slice(&converted);
        }
        Ok(GifPrepared {
            data: out,
            interval_secs: suggest_secs,
            message,
        })
    } else {
        // 非 .gif：先探测「…35.ext」规则命名序列，否则同目录按扩展名列前 36 张
        let s = path.to_string_lossy().to_string();
        let idx = s
            .rfind('.')
            .ok_or_else(|| "文件名没有扩展名，名称不符".to_string())?;
        let base = {
            let mut found = None;
            for cut in [idx.saturating_sub(1), idx.saturating_sub(2)] {
                if cut < s.len() {
                    let cand = format!("{}{}35{}", &s[..cut], "", ext);
                    if Path::new(&cand).exists() {
                        found = Some(s[..cut].to_string());
                        break;
                    }
                }
            }
            found
        };
        let files: Vec<std::path::PathBuf> = if let Some(prefix) = base {
            (0..GIF_FRAMES)
                .map(|i| std::path::PathBuf::from(format!("{prefix}{i}{ext}")))
                .collect()
        } else {
            let dir = path.parent().unwrap_or_else(|| Path::new("."));
            let mut list: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
                .map_err(|e| format!("转换失败：{e}"))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| format!(".{}", e.to_ascii_lowercase()) == ext)
                        .unwrap_or(false)
                })
                .collect();
            list.sort();
            if list.len() < GIF_FRAMES {
                return Err("转换失败，图片不够36张".to_string());
            }
            list.into_iter().take(GIF_FRAMES).collect()
        };
        for f in &files {
            let converted = image_file_to_lcd_bytes(f).map_err(|_| "转换失败".to_string())?;
            if converted.len() != PHOTO_BYTES {
                return Err("转换失败".to_string());
            }
            out.extend_from_slice(&converted);
        }
        Ok(GifPrepared {
            data: out,
            interval_secs: 0.0,
            message: format!("序列图 {GIF_FRAMES} 张转换完成"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_commands_shape_and_layout() {
        let mut data = [0u8; PAGE_BYTES];
        for (i, b) in data.iter_mut().enumerate() {
            *b = i as u8;
        }
        let cmds = page_commands(0x012345, &data, true);
        assert_eq!(cmds.len(), 390);
        // 第一条：4, 序号0, 数据 0..3
        assert_eq!(&cmds[0..6], &[4, 0, 0, 1, 2, 3]);
        // 第 64 条（下标 378）：4, 63, 252..255
        assert_eq!(&cmds[378..384], &[4, 63, 252, 253, 254, 255]);
        // 提交命令：3, 3(fast), 页号 01 23 45, 1
        assert_eq!(&cmds[384..390], &[3, 3, 0x01, 0x23, 0x45, 1]);
        let slow = page_commands(1, &data, false);
        assert_eq!(&slow[384..390], &[3, 1, 0x00, 0x00, 0x01, 1]);
    }

    #[test]
    fn erase_and_read_commands() {
        assert_eq!(erase_command(3826, 100), [3, 2, (3826 >> 8) as u8, (3826 & 0xFF) as u8, 0, 100]);
        // size 超过 16 位只取低 16 位（与 Python 一致）
        assert_eq!(erase_command(0x10000, 0x10002)[0..2], [3, 2]);
        assert_eq!(erase_command(0x10000, 0x10002)[2..4], [0, 0]);
        assert_eq!(read_byte_command(0x012345), [3, 0, 0x01, 0x23, 0x45, 0]);
    }

    #[test]
    fn device_565_packing_matches_python() {
        // 红 (255,0,0)：低字节 ((255>>3)<<3)|0 = 248；高字节 0
        let img = RgbImage::from_raw(1, 1, vec![255, 0, 0]).unwrap();
        assert_eq!(rgb_to_device_565(&img), vec![248, 0]);
        // 绿 (0,255,0)：低字节 0|(255>>5)=7；高字节 (((255%32)>>2)<<5)|0 = (31>>2=7)<<5=224
        let img = RgbImage::from_raw(1, 1, vec![0, 255, 0]).unwrap();
        assert_eq!(rgb_to_device_565(&img), vec![7, 224]);
        // 蓝 (0,0,255)：低字节 0；高字节 255>>3 = 31
        let img = RgbImage::from_raw(1, 1, vec![0, 0, 255]).unwrap();
        assert_eq!(rgb_to_device_565(&img), vec![0, 31]);
    }

    #[test]
    fn image_to_lcd_bytes_size_and_aspect() {
        // 正好 2:1 的 320×160 图 → 缩放到 160×80，输出固定 25600 字节
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(320, 160, image::Rgb([10, 20, 30])));
        let bytes = image_to_lcd_bytes(&img);
        assert_eq!(bytes.len(), PHOTO_BYTES);
        // 超宽 600×100 → 按高 80 缩放成 480×80，居中裁 160×80
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(600, 100, image::Rgb([255, 0, 0])));
        assert_eq!(image_to_lcd_bytes(&img).len(), PHOTO_BYTES);
        // 低于 2:1 的 80×200 竖图 → 按宽 160 缩放成 160×400，居中裁
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(80, 200, image::Rgb([0, 0, 255])));
        assert_eq!(image_to_lcd_bytes(&img).len(), PHOTO_BYTES);
    }
}

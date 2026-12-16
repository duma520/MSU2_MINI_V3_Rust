//! 竖屏页面工具：逻辑竖屏画布（80×160）与设备横屏帧（160×80）之间的旋转。
//!
//! ## 方向码语义（以 Python 原版 `LCD_STATE_MESSAGE` 为准）
//!
//! 设备命令 `lcd_state(s)` 发 `[2,3,10,s,0,0]`，固件按 `s` 对整帧做变换：
//!
//! | s | 中文标签 | 固件变换 R_s |
//! |---|---------|-------------|
//! | 0 | 正向 (0°) | 恒等 |
//! | 1 | 反向 (180°) | 旋转 180° |
//! | 2 | 水平镜像 | 左右镜像 H |
//! | 3 | 垂直镜像 | 上下镜像 V |
//! | 4 | 顺时针90° | 顺时针 90° |
//! | 5 | 逆时针90° | 逆时针 90° |
//! | 6 | 水平镜像+90° | H ∘ 顺 90° |
//! | 7 | 垂直镜像+90° | V ∘ 顺 90° |
//!
//! 面板被用户**物理竖装**（相对出厂横向扫描方向多转了 `M = ±90°`）。人眼看到的是
//! `M(R_s(F))`，竖屏页要求它等于逻辑竖屏图 `P`（80×160，人眼正立），所以
//! `F = R_s⁻¹(M⁻¹(P))`。
//!
//! - `s ∈ {0,1,2,3}`：`R_s` 不换轴，`M⁻¹(P)` 已是 160×80，再逆掉 `R_s` 即可——本模块负责。
//! - `s ∈ {4,5,6,7}`：固件自己已经先转了 90°，再叠加物理竖装，人眼看到的是「横图被转正」。
//!   此时任何 80×160 的竖版图都无法正立输出，本模块返回 `None`，调用方回落到横屏页
//!   （横屏页在固件顺/逆 90° 下正好竖着看）。
//!
//! 物理安装的旋向 `M` 是顺时针还是逆时针无法从软件侧探知（固件只回显方向码，不改
//! `Lcd_X/Lcd_Y`），由配置项 `portrait_flip` 提供一键翻转：0 = 假定 `M` 为顺时针
//! （人眼看到的原生帧是顺时针转过的，`M⁻¹ = 逆时针`），1 = 反过来。真机若上下颠倒
//! 或左右反了，把该配置取反即可。
//!
//! 坐标系与 [`super::Canvas`] 一致：左上角 (0,0)，x 向右、y 向下。

use super::Canvas;

/// 竖屏逻辑画布尺寸。
pub const PORTRAIT_W: u32 = 80;
pub const PORTRAIT_H: u32 = 160;

/// 预旋转方式：先绕 `M` 逆变换得到横帧，再逆掉固件变换 `R_s`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreRotate {
    /// 顺时针 90°。
    Cw,
    /// 逆时针 90°。
    Ccw,
    /// 逆时针 90° 后左右镜像（固件 `s=2 水平镜像`）。
    FlipHCcw,
    /// 顺时针 90° 后左右镜像。
    FlipHCw,
    /// 逆时针 90° 后上下镜像（固件 `s=3 垂直镜像`）。
    FlipVCcw,
    /// 顺时针 90° 后上下镜像。
    FlipVCw,
}

/// 设备方向码 + 物理安装旋向 → 预旋转方式。
///
/// - `lcd_direction`：配置里的 `lcd_change`（0..=7，含义见模块文档）。
/// - `flip_mount`：配置 `portrait_flip != 0`，把默认假定的物理安装旋向 `M` 翻转。
///
/// 返回 `None`：方向码不在 0..=3（固件自带 90° 旋转，竖屏页无法正立，回落横屏页）。
pub fn pre_rotate_for(lcd_direction: i32, flip_mount: bool) -> Option<PreRotate> {
    match (lcd_direction, flip_mount) {
        // 默认 M = 顺时针：M⁻¹ = 逆时针 → 基准帧 = 逆时针 90°(P)
        (0, false) => Some(PreRotate::Ccw),
        (1, false) => Some(PreRotate::Cw), // 180° ∘ 逆时针 = 顺时针
        (2, false) => Some(PreRotate::FlipHCcw),
        (3, false) => Some(PreRotate::FlipVCcw),
        // flip：M = 逆时针：M⁻¹ = 顺时针 → 基准帧 = 顺时针 90°(P)
        (0, true) => Some(PreRotate::Cw),
        (1, true) => Some(PreRotate::Ccw),
        (2, true) => Some(PreRotate::FlipHCw),
        (3, true) => Some(PreRotate::FlipVCw),
        _ => None,
    }
}

/// 顺时针旋转 90°：宽高互换，旧 (x,y) → 新 (H-1-y, x)。
pub fn rotate_cw(src: &Canvas) -> Canvas {
    let mut out = Canvas::new(src.height, src.width);
    let h = src.height as i32;
    for y in 0..out.height as i32 {
        for x in 0..out.width as i32 {
            // 新 (x,y) 对应旧 (y, H-1-x)
            out.set_pixel(x, y, src.get_pixel(y, h - 1 - x));
        }
    }
    out
}

/// 逆时针旋转 90°：宽高互换，旧 (x,y) → 新 (y, W-1-x)。
pub fn rotate_ccw(src: &Canvas) -> Canvas {
    let mut out = Canvas::new(src.height, src.width);
    let w = src.width as i32;
    for y in 0..out.height as i32 {
        for x in 0..out.width as i32 {
            // 新 (x,y) 对应旧 (W-1-y, x)
            out.set_pixel(x, y, src.get_pixel(w - 1 - y, x));
        }
    }
    out
}

/// 旋转 180°。
pub fn rotate_180(src: &Canvas) -> Canvas {
    let mut out = Canvas::new(src.width, src.height);
    let w = src.width as i32;
    let h = src.height as i32;
    for y in 0..h {
        for x in 0..w {
            out.set_pixel(x, y, src.get_pixel(w - 1 - x, h - 1 - y));
        }
    }
    out
}

/// 左右镜像（水平镜像）：x → W-1-x。
pub fn flip_h(src: &Canvas) -> Canvas {
    let mut out = Canvas::new(src.width, src.height);
    let w = src.width as i32;
    for y in 0..out.height as i32 {
        for x in 0..out.width as i32 {
            out.set_pixel(x, y, src.get_pixel(w - 1 - x, y));
        }
    }
    out
}

/// 上下镜像（垂直镜像）：y → H-1-y。
pub fn flip_v(src: &Canvas) -> Canvas {
    let mut out = Canvas::new(src.width, src.height);
    let h = src.height as i32;
    for y in 0..out.height as i32 {
        for x in 0..out.width as i32 {
            out.set_pixel(x, y, src.get_pixel(x, h - 1 - y));
        }
    }
    out
}

/// 逻辑竖屏画布（80×160）→ 设备帧（160×80）。
///
/// 返回 `None` 表示当前方向码下竖屏页无法正立（应由调用方回落到横屏页）。
pub fn portrait_to_device(portrait: &Canvas, lcd_direction: i32, flip_mount: bool) -> Option<Canvas> {
    debug_assert_eq!(portrait.width, PORTRAIT_W);
    debug_assert_eq!(portrait.height, PORTRAIT_H);
    let r = match pre_rotate_for(lcd_direction, flip_mount)? {
        PreRotate::Cw => rotate_cw(portrait),
        PreRotate::Ccw => rotate_ccw(portrait),
        PreRotate::FlipHCw => flip_h(&rotate_cw(portrait)),
        PreRotate::FlipHCcw => flip_h(&rotate_ccw(portrait)),
        PreRotate::FlipVCw => flip_v(&rotate_cw(portrait)),
        PreRotate::FlipVCcw => flip_v(&rotate_ccw(portrait)),
    };
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: (u8, u8, u8) = (255, 255, 255);

    /// 画一个 2×2 的测试画布：只有左上角是白色，其余黑色——不对称，才能区分方向。
    fn sample_rect() -> Canvas {
        let mut c = Canvas::new(2, 2);
        c.set_pixel(0, 0, WHITE);
        c
    }

    fn is_black(c: &Canvas, x: i32, y: i32) -> bool {
        c.get_pixel(x, y) == (0, 0, 0)
    }

    #[test]
    fn cw_2x2_moves_top_left_to_top_right() {
        // 旧 (0,0) → 新 (H-1-y=1, x=0)
        let out = rotate_cw(&sample_rect());
        assert_eq!((out.width, out.height), (2, 2));
        assert_eq!(out.get_pixel(1, 0), WHITE);
        assert!(is_black(&out, 0, 0));
        assert!(is_black(&out, 0, 1));
        assert!(is_black(&out, 1, 1));
    }

    #[test]
    fn ccw_2x2_moves_top_left_to_bottom_left() {
        // 旧 (0,0) → 新 (x'=y=0, y'=W-1-x=1)
        let out = rotate_ccw(&sample_rect());
        assert_eq!((out.width, out.height), (2, 2));
        assert_eq!(out.get_pixel(0, 1), WHITE);
        assert!(is_black(&out, 0, 0));
        assert!(is_black(&out, 1, 0));
        assert!(is_black(&out, 1, 1));
    }

    #[test]
    fn half_2x2_moves_top_left_to_bottom_right() {
        let out = rotate_180(&sample_rect());
        assert_eq!(out.get_pixel(1, 1), WHITE);
        assert!(is_black(&out, 0, 0));
        assert!(is_black(&out, 1, 0));
        assert!(is_black(&out, 0, 1));
    }

    #[test]
    fn flips_move_top_left_as_expected() {
        let h = flip_h(&sample_rect());
        assert_eq!(h.get_pixel(1, 0), WHITE);
        assert!(is_black(&h, 0, 1));
        let v = flip_v(&sample_rect());
        assert_eq!(v.get_pixel(0, 1), WHITE);
        assert!(is_black(&v, 1, 0));
    }

    #[test]
    fn cw_then_ccw_roundtrip_on_rectangle() {
        let mut p = Canvas::new(80, 160);
        p.set_pixel(0, 0, WHITE);
        p.set_pixel(79, 0, WHITE);
        p.set_pixel(13, 151, WHITE);
        let back = rotate_ccw(&rotate_cw(&p));
        assert_eq!((back.width, back.height), (80, 160));
        for &(x, y) in &[(0, 0), (79, 0), (13, 151)] {
            assert_eq!(back.get_pixel(x, y), WHITE, "像素 ({x},{y}) 应保持原位");
        }
    }

    #[test]
    fn all_software_correctable_directions_yield_160x80_frames() {
        let p = Canvas::filled(80, 160, WHITE);
        for flip in [false, true] {
            for dir in 0..=3 {
                let f = portrait_to_device(&p, dir, flip).expect("0..=3 应产出设备帧");
                assert_eq!((f.width, f.height), (160, 80), "方向 {dir} flip={flip}");
            }
            // 固件自带 90° 旋转：竖屏页无法正立，交由调用方回落横屏页
            for dir in 4..=7 {
                assert!(portrait_to_device(&p, dir, flip).is_none(), "方向 {dir} 应回落横屏页");
            }
            assert!(portrait_to_device(&p, -1, flip).is_none());
            assert!(portrait_to_device(&p, 8, flip).is_none());
        }
    }

    #[test]
    fn pre_rotate_table_matches_derivation() {
        // flip=false：默认 M 为顺时针 → M⁻¹ = 逆时针
        assert_eq!(pre_rotate_for(0, false), Some(PreRotate::Ccw));
        assert_eq!(pre_rotate_for(1, false), Some(PreRotate::Cw));
        assert_eq!(pre_rotate_for(2, false), Some(PreRotate::FlipHCcw));
        assert_eq!(pre_rotate_for(3, false), Some(PreRotate::FlipVCcw));
        assert_eq!(pre_rotate_for(4, false), None);
        assert_eq!(pre_rotate_for(7, false), None);
        // flip=true：M 翻转为逆时针 → M⁻¹ = 顺时针
        assert_eq!(pre_rotate_for(0, true), Some(PreRotate::Cw));
        assert_eq!(pre_rotate_for(1, true), Some(PreRotate::Ccw));
        assert_eq!(pre_rotate_for(2, true), Some(PreRotate::FlipHCw));
        assert_eq!(pre_rotate_for(3, true), Some(PreRotate::FlipVCw));
        assert_eq!(pre_rotate_for(5, true), None);
        // 固件 180°(s=1) 与把安装旋向翻转等价
        assert_eq!(pre_rotate_for(1, false), pre_rotate_for(0, true));
        assert_eq!(pre_rotate_for(1, true), pre_rotate_for(0, false));
    }

    #[test]
    fn direction_mapping_is_inverse_of_device_rotation() {
        // 竖屏左上角像素在设备帧里的落点：绕一圈应各不相同
        let mut p = Canvas::new(80, 160);
        p.set_pixel(0, 0, WHITE);
        let cw = portrait_to_device(&p, 0, true).unwrap(); // flip=true → 顺时针 90°
        let ccw = portrait_to_device(&p, 0, false).unwrap(); // 默认 → 逆时针 90°
        assert_eq!(cw.get_pixel(159, 0), WHITE);
        assert_eq!(ccw.get_pixel(0, 79), WHITE);
        // 固件 180°(s=1，默认安装旋向) 与 flip 后的 0° 等价：落点为 (159,0)
        let d1 = portrait_to_device(&p, 1, false).unwrap();
        assert_eq!(d1.get_pixel(159, 0), WHITE);
        // 镜像方向把落点再镜像回去
        let h = portrait_to_device(&p, 2, false).unwrap(); // H(CCW)：先落 (0,79) 再左右镜像 → (159,79)
        assert_eq!(h.get_pixel(159, 79), WHITE);
        let v = portrait_to_device(&p, 3, false).unwrap(); // V(CCW)：先落 (0,79) 再上下镜像 → (0,0)
        assert_eq!(v.get_pixel(0, 0), WHITE);
    }

    /// 端到端：模拟「固件 R_s + 物理竖装 M」后，人眼应看到正立的逻辑图。
    fn device_rot(dir: i32, f: &Canvas) -> Canvas {
        match dir {
            0 => f.clone(),
            1 => rotate_180(f),
            2 => flip_h(f),
            3 => flip_v(f),
            _ => unreachable!(),
        }
    }

    #[test]
    fn end_to_end_eye_sees_upright_portrait() {
        // 造一个只有左上角与右下角特征点的竖屏图
        let mut p = Canvas::new(80, 160);
        p.set_pixel(0, 0, WHITE);
        p.set_pixel(79, 159, (0, 255, 0));
        for flip in [false, true] {
            // 人眼看到的是物理安装变换 M 作用于设备展示的帧：
            // 默认 M = 顺时针；flip 后 M = 逆时针。
            let mount = |native: &Canvas| -> Canvas {
                if flip {
                    rotate_ccw(native)
                } else {
                    rotate_cw(native)
                }
            };
            for dir in 0..=3 {
                let f = portrait_to_device(&p, dir, flip).unwrap();
                let shown = device_rot(dir, &f);
                let viewer = mount(&shown);
                assert_eq!((viewer.width, viewer.height), (80, 160));
                assert_eq!(viewer.get_pixel(0, 0), WHITE, "dir={dir} flip={flip} 左上特征点");
                assert_eq!(viewer.get_pixel(79, 159), (0, 255, 0), "dir={dir} flip={flip} 右下特征点");
            }
        }
    }
}

//! 协议层：串口传输 + LCD/Flash 指令字节。
//!
//! 分三层：
//! - `commands`：**纯函数**，只构造字节数组、不碰任何 IO（好测、可穷举验证）
//! - `transport`：串口读写（握手、分块写、静默期、错误统计）
//! - `mod`：把两者组合成「发一条 LCD 命令并校验响应」的高层操作

pub mod commands;
pub mod transport;

// 便捷再导出：调用方写 `protocol::lcd_set_xy(...)` 即可，
// 不必每次都敲 `protocol::commands::lcd_set_xy`。
#[allow(unused_imports)]
pub use commands::*;

/// 通信协议版本（握手时从设备读回的 MSN 版本号，默认 2）。
pub const DEFAULT_MSN_VERSION: u8 = 2;

/// 一帧发送的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameResult {
    /// 设备正常回应。
    Ok,
    /// 设备无响应 / 回应不匹配（已按协议重试过）。
    Failed,
    /// 设备未连接或已判定掉线。
    NotReady,
    /// 被静默期挡住，本次跳过（不是错误）。
    Skipped,
}

impl FrameResult {
    pub fn is_ok(self) -> bool {
        matches!(self, FrameResult::Ok)
    }
}

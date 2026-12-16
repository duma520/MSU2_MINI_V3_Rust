//! 设备层：串口事务、LCD 指令、设备发现、截图流水线、渲染主循环。
//!
//! 模块划分对应 Python 版的功能块，但**不是**逐行翻译：
//!
//! | Python | Rust | 说明 |
//! |---|---|---|
//! | `ScreenDevice` | `runtime::Device` + `runtime::Runtime` | 状态与串口分开加锁 |
//! | `SER_*` / `LCD_*` | `frame::*` / `lcd::*` | 字节构造在 `protocol::commands` |
//! | `Get_MSN_Device` | `discovery::*` | 握手识别 |
//! | `screen_shot_task` / `screen_process_task` | `screenshot::*` | 采集 + 缩放编码 |
//! | `daemon_task` / `manage_task` | `daemon::*` / `keypoll::*` | 两条件主循环 |

pub mod camera;
pub mod daemon;
pub mod discovery;
pub mod flash;
pub mod flash_burn;
pub mod frame;
pub mod keypoll;
pub mod lcd;
pub mod runtime;
pub mod sfr_desc;
pub mod screenshot;

pub use runtime::{table, Device};

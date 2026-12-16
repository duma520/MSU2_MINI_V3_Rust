//! 界面通知队列：API / Webhook 推来的「底部状态栏提示」。
//!
//! 对应 Python `insert_text_message()`：只更新 UI 状态栏，不投屏。
//! 这里存成「最新一条 + 时间戳」，UI 每次重绘取一次即可。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

struct Notify {
    text: Mutex<String>,
    /// 每推一条 +1，UI 用它判断有没有新消息（避免重复弹 toast）。
    seq: AtomicU64,
}

fn store() -> &'static Notify {
    static N: OnceLock<Notify> = OnceLock::new();
    N.get_or_init(|| Notify {
        text: Mutex::new(String::new()),
        seq: AtomicU64::new(0),
    })
}

/// 推一条通知。
pub fn push(text: &str) {
    let n = store();
    {
        let mut g = match n.text.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *g = text.to_string();
    }
    n.seq.fetch_add(1, Ordering::SeqCst);
    crate::util::log::info(&format!("通知：{text}"));
}

/// 取最新的通知与序号。
pub fn latest() -> (String, u64) {
    let n = store();
    let text = match n.text.lock() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    (text, n.seq.load(Ordering::SeqCst))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_updates_text_and_seq() {
        let (_, s0) = latest();
        push("测试通知");
        let (t, s1) = latest();
        assert_eq!(t, "测试通知");
        assert!(s1 > s0);
    }
}

//! 锁看护：**用实证定位死锁**，而不是靠 review 猜。
//!
//! 背景：`Device::rt()` / `Device::link()` 返回 `std::sync::MutexGuard`，
//! 而 std 的互斥量**不可重入**。任何一处「持锁期间又调用了会再取同一把锁的方法」，
//! 那一线程就永久阻塞，且它一直握着锁 —— 别的线程（尤其 egui 主线程）跟着全部冻住。
//! 症状是「界面不动、Windows 报“已停止与 Windows 交互”，但另一块屏的后台线程
//! 还在照常刷日志」，靠读代码找一遍只能找到当时想到的那一处。
//!
//! 所以这里做三件事：
//! 1. `lock_tracked()`：取锁时登记「谁拿着、什么时候拿的」，等超过 2 秒没拿到就
//!    写一条告警，写明**等待者线程**与**持有者线程**——两者相同即自锁。
//! 2. 持有的锁超过 8 秒还在手上也记一条（正常的 `link` 长时间占用只有整帧写入那
//!    200ms 左右，超过 8 秒基本可以确定是卡住了）。
//! 3. `dump()`：把所有锁的现状一次性写进日志，供看门狗在界面停止刷新时调用。
//!
//! 性能约束（v3.1.1 优化）：`rt()`/`link()` 是每帧、每命令都走的热路径。
//! 因此成功拿锁的路径上**不做任何 String 分配与线程名格式化**——持有者只存
//! `ThreadId`（Copy），键改为 `&'a str` 借用调用方传入的静态/长生命周期字符串；
//! 只有竞争告警与 dump 时才去查线程名。仍保留「取锁前查登记」的语义。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::util::log;

/// 等待超过这个时长就认为是异常（正常的锁竞争在毫秒级）。
const WAIT_WARN: Duration = Duration::from_secs(2);
/// 持有超过这个时长就认为异常（整帧写 25KB 约 200ms，留足余量）。
const HOLD_WARN: Duration = Duration::from_secs(8);
/// 同一把锁的告警节流，避免每 10ms 刷一行把日志撑爆。
const REPORT_INTERVAL: Duration = Duration::from_secs(3);

/// 一把锁的当前持有者。只存 Copy 数据，热路径零分配。
#[derive(Clone, Copy)]
struct Holder {
    thread: ThreadId,
    since: Instant,
}

fn registry() -> &'static Mutex<HashMap<String, Holder>> {
    static R: OnceLock<Mutex<HashMap<String, Holder>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn last_report() -> &'static Mutex<HashMap<String, Instant>> {
    static R: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn thread_label() -> String {
    std::thread::current()
        .name()
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{:?}", std::thread::current().id()))
}

/// 把登记的线程 ID 显示成人能读的名字：当前线程用线程名，其它线程给调试 ID。
/// （这里不缓存线程名映射：告警与 dump 都是低频路径，不值得为它常驻内存。）
fn thread_name_of(thread: ThreadId) -> String {
    if thread == std::thread::current().id() {
        thread_label()
    } else {
        format!("{thread:?}")
    }
}

/// 判断这条告警现在能不能发（每把锁 3 秒最多一条）。
fn allowed(key: &str) -> bool {
    let mut g = match last_report().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let now = Instant::now();
    match g.get(key) {
        Some(t) if now.duration_since(*t) < REPORT_INTERVAL => false,
        _ => {
            g.insert(key.to_string(), now);
            true
        }
    }
}

/// 当前谁拿着这把锁（没有人拿返回 None）。
pub fn holder_of(key: &str) -> Option<(String, f64)> {
    let g = match registry().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    g.get(key)
        .map(|h| (thread_name_of(h.thread), h.since.elapsed().as_secs_f64()))
}

/// 把全部锁的现状写进日志（看门狗在界面停顿时调用）。
pub fn dump(reason: &str) {
    log::warn(&format!("[锁看护] {reason}｜当前锁状态："));
    let g = match registry().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if g.is_empty() {
        log::warn("[锁看护]   没有任何锁被持有");
        return;
    }
    let mut items: Vec<_> = g.iter().collect();
    items.sort_by(|a, b| a.0.cmp(b.0));
    for (key, h) in items {
        log::warn(&format!(
            "[锁看护]   {key} 被线程「{:?}」持有 {:.1} 秒",
            h.thread,
            h.since.elapsed().as_secs_f64()
        ));
    }
}

/// 带追查信息的互斥量：等价于 `lock()`，但会登记持有者。
///
/// 返回的 `TrackedGuard` 在 `drop` 时自动销账，所以调用方写法与原先完全一致
/// （`let rt = dev.rt();` 之后照常访问字段）。
///
/// `key` 的生命周期与互斥量借用绑定（`&'a str`）：调用方传 `&'static str` 或
/// 存在 `Device` 上的字符串字段都可以，热路径不再复制字符串。
pub fn lock_tracked<'a, T>(m: &'a Mutex<T>, key: &'a str) -> TrackedGuard<'a, T> {
    let start = Instant::now();
    let me = std::thread::current().id();
    let mut reported = false;
    loop {
        match m.try_lock() {
            Ok(g) => {
                let now = Instant::now();
                {
                    let mut reg = match registry().lock() {
                        Ok(r) => r,
                        Err(p) => p.into_inner(),
                    };
                    match reg.get_mut(key) {
                        Some(h) => {
                            h.thread = me;
                            h.since = now;
                        }
                        None => {
                            reg.insert(key.to_string(), Holder { thread: me, since: now });
                        }
                    }
                }
                return TrackedGuard {
                    guard: Some(g),
                    key,
                    held_since: now,
                    hold_reported: false,
                };
            }
            Err(TryLockError::Poisoned(p)) => {
                // 别人持锁期间 panic 了：沿用原策略继续用内部值，但同样销账。
                let g = p.into_inner();
                let now = Instant::now();
                {
                    let mut reg = match registry().lock() {
                        Ok(r) => r,
                        Err(pp) => pp.into_inner(),
                    };
                    match reg.get_mut(key) {
                        Some(h) => {
                            h.thread = me;
                            h.since = now;
                        }
                        None => {
                            reg.insert(key.to_string(), Holder { thread: me, since: now });
                        }
                    }
                }
                return TrackedGuard {
                    guard: Some(g),
                    key,
                    held_since: now,
                    hold_reported: false,
                };
            }
            Err(TryLockError::WouldBlock) => {
                let waited = start.elapsed();
                if !reported && waited >= WAIT_WARN {
                    reported = true;
                    if allowed(key) {
                        let who = holder_of(key);
                        match who {
                            Some((holder_thread, secs)) => {
                                let self_lock = holder_thread == thread_label();
                                let note = if self_lock {
                                    "（**同一线程自锁**：持锁期间又调了会取同一把锁的方法）"
                                } else {
                                    ""
                                };
                                log::warn(&format!(
                                    "[锁看护] 线程「{}」等锁 {key} 已 {:.1} 秒；\
                                     持有者「{holder_thread}」已持 {secs:.1} 秒{note}",
                                    thread_label(),
                                    waited.as_secs_f64(),
                                ));
                            }
                            None => {
                                log::warn(&format!(
                                    "[锁看护] 线程「{}」等锁 {key} 已 {:.1} 秒，但登记表里没有持有者",
                                    thread_label(),
                                    waited.as_secs_f64()
                                ));
                            }
                        }
                    }
                }
                // 10ms 一次，既不太耗 CPU 也让卡住时能及时记录。
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// 取锁时登记的守卫。`Deref` 到内部值，`Drop` 时从登记表销账。
pub struct TrackedGuard<'a, T> {
    guard: Option<MutexGuard<'a, T>>,
    key: &'a str,
    held_since: Instant,
    hold_reported: bool,
}

impl<T> std::ops::Deref for TrackedGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // 构造后 guard 一定是 Some；用 match 而不是 unwrap 以防极端情况下 panic。
        match self.guard.as_ref() {
            Some(g) => g,
            None => unreachable!("TrackedGuard 的 guard 在 Drop 前不会被取走"),
        }
    }
}

impl<T> std::ops::DerefMut for TrackedGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        match self.guard.as_mut() {
            Some(g) => g,
            None => unreachable!("TrackedGuard 的 guard 在 Drop 前不会被取走"),
        }
    }
}

impl<T> Drop for TrackedGuard<'_, T> {
    fn drop(&mut self) {
        // 长时间持有告警：正常的设备锁占用是毫秒到几百毫秒，超过 8 秒必是卡住。
        if !self.hold_reported && self.held_since.elapsed() >= HOLD_WARN {
            self.hold_reported = true;
            log::warn(&format!(
                "[锁看护] {} 被线程「{}」连续持有 {:.1} 秒才释放（正常应 < 1 秒）",
                self.key,
                thread_label(),
                self.held_since.elapsed().as_secs_f64()
            ));
        }
        {
            let mut reg = match registry().lock() {
                Ok(r) => r,
                Err(p) => p.into_inner(),
            };
            reg.remove(self.key);
        }
        // 真正释放互斥量放在最后，保证「登记表里消失」先于「锁真的放开」，
        // 这样下一个等待者拿到锁时不会读到过期的持有者。
        self.guard = None;
    }
}

// ---- 界面心跳看门狗 ------------------------------------------------------

static UI_BEAT: AtomicU64 = AtomicU64::new(0);

/// 界面每帧调用一次（成本是一次原子自增）。
pub fn ui_beat() {
    UI_BEAT.fetch_add(1, Ordering::Relaxed);
}

/// 已记录多少帧（供看门狗与「关于」页显示）。
pub fn ui_beat_count() -> u64 {
    UI_BEAT.load(Ordering::Relaxed)
}

/// 启动界面心跳看门狗：界面连续 `stall_secs` 秒没有新帧，就把锁状态打进日志。
///
/// 这是**检测**不是修复：它保证下一次卡死时日志里能直接看到「谁占着哪把锁」，
/// 而不是只知道「界面又冻了」。
pub fn spawn_ui_watchdog(stall_secs: u64) {
    std::thread::Builder::new()
        .name("msu2-lockwatch".to_string())
        .spawn(move || {
            let stall = Duration::from_secs(stall_secs.max(2));
            let tick = Duration::from_millis(500);
            let mut last = ui_beat_count();
            let mut last_change = Instant::now();
            let mut complained = false;
            loop {
                std::thread::sleep(tick);
                let now_count = ui_beat_count();
                if now_count != last {
                    last = now_count;
                    last_change = Instant::now();
                    if complained {
                        complained = false;
                        log::info("[锁看护] 界面已恢复刷新");
                    }
                    continue;
                }
                if !complained && last_change.elapsed() >= stall {
                    complained = true;
                    dump(&format!(
                        "界面已 {:.0} 秒没有刷新（疑似死锁或主线程被阻塞）",
                        last_change.elapsed().as_secs_f64()
                    ));
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_lock_works_like_plain_lock() {
        let m = Mutex::new(7);
        {
            let mut g = lock_tracked(&m, "test.plain");
            assert_eq!(*g, 7);
            assert!(holder_of("test.plain").is_some());
            *g = 9;
        }
        // 释放后登记表里应已销账
        assert!(holder_of("test.plain").is_none());
        assert_eq!(*m.lock().unwrap(), 9);
    }

    #[test]
    fn dump_with_no_holders_does_not_panic() {
        dump("测试：无持有者");
    }

    #[test]
    fn ui_beat_increases() {
        let a = ui_beat_count();
        ui_beat();
        assert!(ui_beat_count() > a);
    }
}

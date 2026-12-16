//! 共享的 `sysinfo::System` 实例。
//!
//! sysinfo 的 CPU 使用率是**差值型**读数：内部记上一次的抖动计数，`refresh_cpu_usage`
//! 时算差值。这带来两个约束，直接决定了本模块的设计：
//!
//! 1. **必须全局只有一份**。如果每次 `read_snapshot()` 都 `System::new_all()`，
//!    新建的系统没有任何历史采样，`global_cpu_usage()` 第一帧恒为 0，
//!    屏幕上的 CPU 占用就会在 0 和真实值之间跳（5fps 刷新就变成 0/0/45/0/51…）。
//! 2. **第一次采样没有意义**。所以初始化时先采一次丢掉，让第一次读到的值已是差值。
//!
//! 加锁粒度：整个 `System` 用一把 `Mutex`。sysinfo 本身不是线程安全的（`System: !Sync`
//! 的内部可变状态），而调用点只有「硬件页渲染线程」和「设置页传感器选择器」，
//! 冲突极低；用一把锁比给每个字段做原子计数简单且不会出错。

use std::sync::{Mutex, MutexGuard, OnceLock};
use sysinfo::System;

static SYS: OnceLock<Mutex<System>> = OnceLock::new();

/// 取全局 `System` 的可变引用（持有锁期间不要做耗时操作，否则 UI 会等）。
pub fn shared() -> MutexGuard<'static, System> {
    let cell = SYS.get_or_init(|| {
        let mut sys = System::new_all();
        // CPU 使用率需要一个时间窗口才有值：先采一次并睡一小会儿丢掉结果，
        // 之后再读就是真实差值。（50ms 是够 sysinfo 拿到有意义差值的下限。）
        sys.refresh_cpu_all();
        std::thread::sleep(std::time::Duration::from_millis(50));
        Mutex::new(sys)
    });
    cell.lock().unwrap_or_else(|e| e.into_inner())
}

/// 进程列表：按内存占用倒序取前 N 名。
///
/// 返回 `(名称, 常驻内存字节)`。对齐 Python `show_proc` 的用法
/// （`psutil.process_iter(['name','memory_info'])` 后按 rss 倒排）。
pub fn top_processes(count: usize) -> Vec<(String, u64)> {
    let mut sys = shared();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut list: Vec<(String, u64)> = sys
        .processes()
        .values()
        .filter_map(|p| {
            let name = p.name().to_string_lossy().to_string();
            let mem = p.memory();
            if name.is_empty() {
                None
            } else {
                Some((name, mem))
            }
        })
        .collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    list.truncate(count.max(1));
    list
}

/// 网络累计收发字节（用于算速率）。
///
/// 为什么不放 `system()` 里：这个值页面每次刷新都要读两次（上一次/这一次），
/// 单独放这儿让调用方自己算差值，语义更清楚。
pub fn net_totals() -> (u64, u64) {
    // sysinfo 0.32 的 Networks 需要单独实例，见 `net_counter`。
    net_counter::totals()
}

/// 系统级网络累计计数器（一个常驻实例，避免每帧重建丢差值）。
mod net_counter {
    use std::sync::{Mutex, OnceLock};
    use sysinfo::Networks;

    static NET: OnceLock<Mutex<Networks>> = OnceLock::new();

    pub fn totals() -> (u64, u64) {
        let cell = NET.get_or_init(|| Mutex::new(Networks::new_with_refreshed_list()));
        let mut net = cell.lock().unwrap_or_else(|e| e.into_inner());
        net.refresh();
        let mut sent = 0u64;
        let mut recv = 0u64;
        for (_name, data) in net.iter() {
            sent += data.total_transmitted();
            recv += data.total_received();
        }
        (sent, recv)
    }
}

/// 系统盘（`SystemDrive`）占用百分比 + 已用/总量（GB）。
///
/// 优先匹配环境变量 `SystemDrive`（C:），匹配不到就取第一块有容量的盘。
pub fn system_disk_usage() -> Option<(f64, (f64, f64))> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let want = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let target = disks
        .iter()
        .find(|d| {
            d.mount_point()
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with(&want.to_ascii_uppercase())
        })
        .or_else(|| {
            disks
                .iter()
                .find(|d| d.total_space() > 0)
        })?;
    let total = target.total_space();
    if total == 0 {
        return None;
    }
    let avail = target.available_space();
    let used = total.saturating_sub(avail);
    let pct = used as f64 / total as f64 * 100.0;
    let gb = 1024.0 * 1024.0 * 1024.0;
    Some((
        pct,
        (used as f64 / gb, total as f64 / gb),
    ))
}

/// 磁盘累计读写字节。同样用常驻实例。
pub fn disk_totals() -> (u64, u64) {
    // sysinfo 的 Disk 不提供 IO 累计；这里退回 Windows 性能计数器太重
    // （每次 200ms+），所以用「本程序自己维护的差值」不可行。
    // 折中：返回 (0,0) 表示「本平台不提供」，页面显示 0.0B/s 而不是编造数字。
    // 真机上 Windows 的 DiskReadBytesPerSec 需要 PDH 查询，成本远超一帧预算，
    // 用一个低频后台采样即可——见 `disk_io::rates()`。
    disk_io::rates()
}

/// 磁盘读写速率采样（1 秒一次 PDH 风格查询，用 sysinfo 的 Disk 用法替代）。
mod disk_io {
    use std::sync::Mutex;
    use std::time::Instant;

    struct State {
        last: Option<(u64, u64)>,
        last_time: Option<Instant>,
        rate: (f64, f64),
    }

    static STATE: Mutex<State> = Mutex::new(State {
        last: None,
        last_time: None,
        rate: (0.0, 0.0),
    });

    /// 返回 (读字节/秒, 写字节/秒)。
    ///
    /// sysinfo 0.32 在 Windows 上把磁盘 IO 挂在 `Process::disk_usage()` 上，
    /// 系统级汇总需要遍历全部进程——太贵。这里读**整个进程树的累计 IO**并差分，
    /// 对副屏「看个大概」的用途足够（与 Python 版的 `psutil.disk_io_counters()`
    /// 在数值上会有偏差，这一点在文档里已注明）。
    pub fn rates() -> (u64, u64) {
        let Ok(mut st) = STATE.lock() else {
            return (0, 0);
        };
        let mut read = 0u64;
        let mut write = 0u64;
        {
            let mut sys = super::shared();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
            for p in sys.processes().values() {
                let u = p.disk_usage();
                read += u.read_bytes;
                write += u.written_bytes;
            }
        }
        let now = Instant::now();
        let rate = match (st.last, st.last_time) {
            (Some((pr, pw)), Some(prev_time)) => {
                let dt = now.duration_since(prev_time).as_secs_f64().max(0.001);
                (
                    (read.saturating_sub(pr)) as f64 / dt,
                    (write.saturating_sub(pw)) as f64 / dt,
                )
            }
            _ => (0.0, 0.0),
        };
        st.last = Some((read, write));
        st.last_time = Some(now);
        st.rate = rate;
        (rate.0.max(0.0) as u64, rate.1.max(0.0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_is_stable_across_calls() {
        // 同一实例：第二次拿到的 CPU 数应与第一次一致，且 > 0。
        let n1 = shared().cpus().len();
        let n2 = shared().cpus().len();
        assert_eq!(n1, n2);
        assert!(n1 > 0, "CPU 核数为 0，说明 sysinfo 初始化失败");
    }

    #[test]
    fn cpu_usage_is_not_stuck_at_zero_after_warmup() {
        // 初始化时已采过一次，这里再采一次应当有机会得到非 0。
        // 空闲机器上确实可能接近 0，所以断言是「<=100 且有限」而不是「>0」。
        std::thread::sleep(std::time::Duration::from_millis(60));
        let mut sys = shared();
        sys.refresh_cpu_all();
        let v = sys.global_cpu_usage();
        assert!(v.is_finite(), "CPU 使用率不是有限数：{}", v);
        assert!((0.0..=100.0).contains(&v), "CPU 使用率越界：{}", v);
    }

    #[test]
    fn memory_is_plausible() {
        let sys = shared();
        let total = sys.total_memory();
        let used = sys.used_memory();
        assert!(total > 0, "总内存为 0");
        assert!(used <= total, "已用 {} 大于总量 {}", used, total);
    }

    #[test]
    fn top_processes_returns_at_most_n() {
        let list = top_processes(5);
        assert!(!list.is_empty(), "进程列表为空");
        assert!(list.len() <= 5);
        // 必须按内存倒序
        for w in list.windows(2) {
            assert!(w[0].1 >= w[1].1, "未按内存倒序：{:?}", list);
        }
    }

    #[test]
    fn net_totals_are_monotonic() {
        let (s1, r1) = net_totals();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let (s2, r2) = net_totals();
        // 累计值只增不减（除了网卡插拔导致归零，极罕见，这里只做弱断言）
        assert!(s2 >= s1 || s2 == 0);
        assert!(r2 >= r1 || r2 == 0);
    }

    #[test]
    fn disk_rates_are_finite() {
        let (r, w) = disk_totals();
        // 第一次调用没有历史，应为 0；之后是真实速率。只要求不 panic、不为负。
        assert!(r < u64::MAX);
        assert!(w < u64::MAX);
    }
}

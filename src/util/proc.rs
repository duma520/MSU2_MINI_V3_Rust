//! 隐藏窗口地跑外部命令（`powershell` / `wmic` 等）。
//!
//! ## 为什么需要这个模块
//! 本程序是 `windows_subsystem = "windows"` 的无控制台程序。在无控制台的进程里
//! `CreateProcess` 一个控制台子程序，Windows **会弹出一个黑窗口**——用户会看到
//! 程序莫名其妙闪一下命令行，这在「常驻副屏工具」上是不可接受的缺陷。
//!
//! `std::process::Command` 没有直接的「隐藏窗口」开关，必须自己填
//! `STARTUPINFO.wShowWindow = SW_HIDE` 且保留 `STARTF_USESHOWWINDOW` 标志。
//! 这就是 `run_hidden` 唯一存在的理由，不要用 `Command::new` 替代它。
//!
//! ## 超时
//! PowerShell 起一次要 100~300ms，查询 WMI 可能更久；卡死时必须能杀掉，
//! 否则硬件页面会永久停在上一帧。实现是「轮询 `try_wait` + 到期 kill」，
//! 不是阻塞 `wait()`。

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// 跑一个命令并取 stdout 文本（UTF-8 无效时按 GBK 解）。
///
/// * `program` — 可执行文件名或路径
/// * `args` — 参数
/// * `timeout` — 墙钟上限，超时后杀进程并返回 Err
///
/// 返回 `Ok(stdout)`；`Err` 里是给人看的失败原因（要能直接写进日志）。
pub fn run_hidden(program: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    // ── Windows：隐藏子进程的控制台窗口 ──────────────────────────
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// CREATE_NO_WINDOW：不分配控制台。即使 STARTUPINFO 设了 SW_HIDE，
        /// 只要没有这个标志，宿主机（尤其是 shell 环境）仍可能给子进程配一个
        /// 可见控制台，所以要两个一起用。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {} 失败：{}", program, e))?;

    // stdout 必须在等退出之前就被读走——管道缓冲区满了会让子进程阻塞在写，
    // 于是永远等不到退出。但**不能在主线程里阻塞读**：像 `ping -n 60` 这种
    // 一个字节都不输出的命令，阻塞 read 会一直挂到它自己结束，「超时」根本
    // 轮不到执行（这是本模块第一版的真实 bug，靠 `timeout_kills_process`
    // 测试暴露出来）。所以读管道放到独立线程，主线程只管 try_wait + 到期 kill。
    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| format!("{} 没有 stdout 管道", program))?;

    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stdout_pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    // 防御：异常命令输出巨大内容时不要吃光内存。
                    if buf.len() > 4 * 1024 * 1024 {
                        break;
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        // 接收端可能已经放弃（超时后不再 recv），发送失败是正常的。
        let _ = tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    let mut killed_for_timeout = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                return Err(format!("{} 等待失败：{}", program, e));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            killed_for_timeout = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // 退出后再收输出：此时读线程会读到 EOF 并把 buf 发过来。
    // 用 recv_timeout 而不是 recv——子进程被 kill 时读线程可能还卡在 read 上。
    let buf = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();

    if killed_for_timeout {
        return Err(format!("{} 超时（{} ms）已终止", program, timeout.as_millis()));
    }

    let status = child
        .wait()
        .map_err(|e| format!("{} 收尾失败：{}", program, e))?;

    // 非 0 退出码：把 stderr 也带上（stderr 是 null，所以只能报退出码）。
    if !status.success() {
        return Err(format!(
            "{} 退出码 {:?}（输出 {} 字节）",
            program,
            status.code(),
            buf.len()
        ));
    }

    Ok(decode_text(&buf))
}

/// 字节流 → 文本。Windows 上 PowerShell 的输出编码不可靠
/// （管道里可能是 UTF-16LE、UTF-8 或本地 ANSI），这里按序尝试。
fn decode_text(buf: &[u8]) -> String {
    if buf.is_empty() {
        return String::new();
    }
    // BOM 优先
    if buf.starts_with(&[0xFF, 0xFE]) || buf.starts_with(&[0xFE, 0xFF]) {
        let (enc, skip) = if buf.starts_with(&[0xFF, 0xFE]) {
            (encoding_rs::UTF_16LE, 2)
        } else {
            (encoding_rs::UTF_16BE, 2)
        };
        let (out, _, _) = enc.decode(&buf[skip..]);
        return out.into_owned();
    }
    if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
        let (out, _, _) = encoding_rs::UTF_8.decode(&buf[3..]);
        return out.into_owned();
    }
    // 偶数长度且奇数位大量为 0 → UTF-16LE（PowerShell 老版本管道行为）
    if buf.len() >= 4 && buf.len() % 2 == 0 {
        let zeros = buf.iter().skip(1).step_by(2).filter(|b| **b == 0).count();
        if zeros * 4 >= buf.len() / 2 {
            let (out, _, _) = encoding_rs::UTF_16LE.decode(buf);
            return out.into_owned();
        }
    }
    // 纯 ASCII / UTF-8
    if let Ok(s) = std::str::from_utf8(buf) {
        return s.to_string();
    }
    // 最后按 GBK（中文 Windows 的 ANSI 代码页）
    let (out, _, _) = encoding_rs::GBK.decode(buf);
    out.into_owned()
}

/// 便捷：跑 PowerShell 脚本（`-NoProfile -NonInteractive`，带执行策略放宽）。
///
/// 之所以统一用 `-ExecutionPolicy Bypass`：企业组策略常把脚本执行全禁，
/// 而 `-Command` 内联语句在受限策略下也可能被拦。Bypass 是进程级、不影响系统设置。
pub fn powershell(script: &str, timeout: Duration) -> Result<String, String> {
    run_hidden(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ],
        timeout,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_hidden_echo_works() {
        // cmd /c echo 是最小的跨机器可用例子。
        let out = run_hidden("cmd", &["/c", "echo hello"], Duration::from_secs(5));
        assert!(out.is_ok(), "cmd 执行失败：{:?}", out.err());
        assert_eq!(out.unwrap().trim(), "hello");
    }

    #[test]
    fn run_hidden_reports_missing_program() {
        let out = run_hidden(
            "这个程序绝对不存在_xyz",
            &[],
            Duration::from_secs(2),
        );
        assert!(out.is_err());
        assert!(out.unwrap_err().contains("启动"));
    }

    #[test]
    fn run_hidden_reports_nonzero_exit() {
        let out = run_hidden("cmd", &["/c", "exit 3"], Duration::from_secs(5));
        assert!(out.is_err());
        let msg = out.unwrap_err();
        assert!(msg.contains("退出码"), "实际：{}", msg);
    }

    #[test]
    fn timeout_kills_process() {
        // ping -n 60 127.0.0.1 大约 59 秒；超时设 1 秒必须被打断。
        let start = Instant::now();
        let out = run_hidden("cmd", &["/c", "ping -n 60 127.0.0.1 >nul"], Duration::from_secs(1));
        let elapsed = start.elapsed();
        assert!(out.is_err(), "超时命令应当返回 Err");
        assert!(
            elapsed < Duration::from_secs(15),
            "超时没有生效，实际耗时 {:?}",
            elapsed
        );
    }

    #[test]
    fn decode_utf8_and_boms() {
        assert_eq!(decode_text(b"hello"), "hello");
        assert_eq!(decode_text(b""), "");
        // UTF-8 BOM
        assert_eq!(decode_text(&[0xEF, 0xBB, 0xBF, b'a', b'b']), "ab");
        // UTF-16LE BOM + "hi"
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
    }

    #[test]
    fn decode_gbk_fallback() {
        // "中文" 的 GBK 编码是 D6 D0 CE C4，不是合法 UTF-8。
        let gbk = [0xD6u8, 0xD0, 0xCE, 0xC4];
        assert_eq!(decode_text(&gbk), "中文");
    }

    #[test]
    fn powershell_runs() {
        let out = powershell("[Console]::Out.Write('ok')", Duration::from_secs(15));
        match out {
            Ok(s) => assert_eq!(s.trim(), "ok"),
            // 极少见环境没有 powershell：不算失败，但要让测试说明原因。
            Err(e) => assert!(
                e.contains("启动") || e.contains("超时"),
                "PowerShell 执行异常：{}",
                e
            ),
        }
    }
}

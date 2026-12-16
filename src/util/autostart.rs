//! 开机自启动：写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`。
//!
//! 对齐 Python `set_auto_start(enable)`（`MSU2_MINI_V2.py:9646`）：
//! - 键路径 `Software\Microsoft\Windows\CurrentVersion\Run`
//! - 值名 `MSU2_MINI`（与 Python 版同名，升级时不会在注册表里留两份）
//! - 值内容是 **带引号的 exe 全路径**，因为程序目录常有空格
//!
//! Python 版在这里踩过一个坑（注释里写着「★ v5.23.0」）：它先用
//! `getattr(sys, "frozen", False)` 判断是否打包，但 Nuitka 不设 `sys.frozen`，
//! 结果编译版把 Run 项写成了 `"<exe>" "<exe>"`——自己把自己当参数传。
//! Rust 版编译出来就是一个 exe，`current_exe()` 就是那个 exe，所以不会有这段分支。

use std::path::Path;

/// 注册表值名（与 Python 版一致）。
pub const VALUE_NAME: &str = "MSU2_MINI";

/// Run 键的相对路径。
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// 拼出要写进注册表的命令行：`"C:\path with space\app.exe"`。
///
/// 单独抽出来是为了可测——这段逻辑错了会让开机时静默启动失败。
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// 设置/取消开机自启动。成功返回 `Ok(())`，失败返回给用户看的原因。
#[cfg(windows)]
pub fn set_enabled(enable: bool) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };

    /// 把字符串转成带结尾 0 的宽字符（Win32 API 的入参格式）。
    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let sub = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: 所有入参都由本函数持有到调用结束；`sub` 以 0 结尾且长度合法，
    // `key` 是有效的可写 out 指针。返回值是 Win32 状态码，不动内存。
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
    if rc != ERROR_SUCCESS {
        return Err(format!("无法打开注册表 Run 键（错误码 {rc}）"));
    }

    let result = if enable {
        let cmd = run_command(&crate::util::paths::exe_path());
        let name = wide(VALUE_NAME);
        let data = wide(&cmd);
        // REG_SZ 的字节数要含结尾 0 的那两字节。
        let bytes = (data.len() * 2) as u32;
        // SAFETY: `key` 是上面成功打开的句柄且未关闭；`name`、`data` 都是本函数
        // 持有的、以 0 结尾的宽字符缓冲区，`bytes` 正好是 `data` 的字节长度。
        let rc = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                bytes,
            )
        };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("写入开机自启动失败（错误码 {rc}）"))
        }
    } else {
        let name = wide(VALUE_NAME);
        // SAFETY: `key` 有效；`name` 以 0 结尾。删一个不存在的值会返回
        // ERROR_FILE_NOT_FOUND，那不是错误（本来就没开）。
        let rc = unsafe { RegDeleteValueW(key, name.as_ptr()) };
        if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("取消开机自启动失败（错误码 {rc}）"))
        }
    };

    // SAFETY: `key` 是 RegOpenKeyExW 成功时给出的句柄，无论上面成功失败都只关一次。
    unsafe {
        RegCloseKey(key);
    }
    result
}

/// 非 Windows 平台：明确不支持，让调用方知道不是静默失败。
#[cfg(not(windows))]
pub fn set_enabled(_enable: bool) -> Result<(), String> {
    Err("当前系统不支持开机自启动（仅 Windows）".to_string())
}

/// 配置里的 `auto_start` 改成目标值后调用：把注册表同步到目标状态。
///
/// 返回 `Err` 时调用方应当把配置改回去——否则界面显示「已开启」但注册表里没有，
/// 下次重启就露馅了。
pub fn apply(cfg_auto_start: i32) -> Result<(), String> {
    let want = cfg_auto_start != 0;
    match set_enabled(want) {
        Ok(()) => {
            crate::util::log::info(&format!(
                "开机自启动已{}（注册表项 HKCU\\...\\Run\\{VALUE_NAME}）",
                if want { "开启" } else { "关闭" }
            ));
            Ok(())
        }
        Err(e) => {
            crate::util::log::warn(&format!("开机自启动设置失败：{e}"));
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn command_is_quoted_single_exe() {
        let cmd = run_command(&PathBuf::from(r"C:\Program Files\MSU2\app.exe"));
        // 引号必须包住整条路径，否则带空格的目录会被拆成两个参数。
        assert_eq!(cmd, "\"C:\\Program Files\\MSU2\\app.exe\"");
        // 只能出现一份 exe 路径：Python 版 Nuitka 分支写成过 `"exe" "exe"`，这里防回归。
        assert_eq!(cmd.matches("app.exe").count(), 1);
    }

    #[test]
    fn value_name_matches_python() {
        // 升级时不能改名，否则老用户的 Run 项会留在注册表里指向旧路径。
        assert_eq!(VALUE_NAME, "MSU2_MINI");
    }

    #[cfg(windows)]
    #[test]
    fn disable_is_idempotent() {
        // 反复关闭不应报错（第二次会拿到 ERROR_FILE_NOT_FOUND，已按成功处理）。
        // 这个测试只关闭不开启：测试不该悄悄给开发机装开机自启。
        let _ = set_enabled(false);
        assert!(set_enabled(false).is_ok());
    }
}

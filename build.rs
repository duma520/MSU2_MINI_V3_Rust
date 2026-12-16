//! 构建脚本：把 icon.ico 与 app.manifest 编进 Windows PE 资源。
//!
//! 本机是 x86_64-pc-windows-gnu（无 MSVC），因此用 MinGW 的 windres 生成 COFF 对象，
//! 再交给链接器。找不到 windres 时只告警不失败——保证在没装 MinGW 的机器上也能编出
//! 「有图标但无清单」的降级版本，而不是直接编译失败。

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=build.rs");

    // 只在 Windows 目标上编资源，其它平台直接跳过。
    let target = env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = manifest_dir.join("icon.ico");
    let app_manifest = manifest_dir.join("app.manifest");

    // 图标缺失就不编图标资源（规则：图标文件存在性检测，不硬编码导致崩溃）。
    if !icon.exists() {
        println!("cargo:warning=icon.ico 不存在，跳过图标资源");
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());

    // 现场生成 .rc 脚本：第 1 号图标资源 + 第 1 号 RT_MANIFEST(24) 清单资源。
    let rc_path = out_dir.join("app_resources.rc");
    let mut rc = String::new();
    rc.push_str(&format!("1 ICON \"{}\"\n", escape_for_rc(&icon)));
    if app_manifest.exists() {
        rc.push_str(&format!("1 24 \"{}\"\n", escape_for_rc(&app_manifest)));
    }
    if std::fs::write(&rc_path, rc).is_err() {
        println!("cargo:warning=写入 .rc 失败，跳过图标资源");
        return;
    }

    let obj_path = out_dir.join("app_resources.o");
    let windres = find_windres();
    let Some(windres) = windres else {
        println!("cargo:warning=未找到 windres，跳过图标资源（exe 将没有图标）");
        return;
    };

    // 目标架构要与 cargo 目标一致，否则链接时会报机器类型不匹配。
    let windres_target = if target.contains("x86_64") {
        "pe-x86-64"
    } else if target.contains("aarch64") {
        "pe-aarch64"
    } else if target.contains("i686") {
        "pe-i386"
    } else {
        "pe-x86-64"
    };

    let status = Command::new(&windres)
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&obj_path)
        .arg("--output-format")
        .arg("coff")
        .arg("--target")
        .arg(windres_target)
        .arg("-I")
        .arg(&manifest_dir)
        .status();

    match status {
        Ok(s) if s.success() && obj_path.exists() => {
            println!("cargo:rustc-link-arg-bins={}", obj_path.display());
        }
        Ok(s) => {
            println!("cargo:warning=windres 退出码 {:?}，跳过图标资源", s.code());
        }
        Err(e) => {
            println!("cargo:warning=调用 windres 失败（{}），跳过图标资源", e);
        }
    }
}

/// windres 的 -I 与命令行需要对反斜杠转义，这里统一成双反斜杠。
fn escape_for_rc(p: &PathBuf) -> String {
    p.to_string_lossy().replace('\\', "\\\\")
}

/// 依次在 PATH、MinGW 常见安装位置里找 windres。
fn find_windres() -> Option<String> {
    // 先用 PATH 里的 windres
    if Command::new("windres")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return Some("windres".to_string());
    }

    let candidates = [
        r"D:\mingw64\bin\windres.exe",
        r"C:\mingw64\bin\windres.exe",
        r"C:\msys64\mingw64\bin\windres.exe",
        r"C:\TDM-GCC-64\bin\windres.exe",
        r"C:\Program Files\mingw-w64\bin\windres.exe",
    ];
    for c in candidates {
        if PathBuf::from(c).exists() {
            return Some(c.to_string());
        }
    }
    None
}

//! `.env` 读取与写回：对齐 Python `_load_env_file()` / `_save_env_key()`。
//!
//! 规则（与 Python 版逐条一致，别改）：
//! - 文件在**程序目录**，不是 cwd
//! - `KEY=VALUE`，支持 `#` 注释行，值两侧的引号会被剥掉
//! - **不覆盖已存在的环境变量**（外部显式设置优先）
//! - 写回时：已有该键则替换整行，没有则追加到末尾
//!
//! 用途：`DEEPSEEK_API_KEY` 等密钥只进 `.env`，不进 `MSU2_MINI.json`，
//! 配置文件可以随便发给别人，密钥不会跟着泄露。

use std::collections::BTreeMap;
use std::io::Write;

/// 解析 `.env` 文本为键值对（不做环境写入，便于单元测试）。
pub fn parse_env_text(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        // 剥掉成对引号：Python 版是 v.strip('"').strip("'")，对不成对的引号也会剥，
        // 这里同样用「从两端反复剥引号」的语义，保持结果一致。
        let mut val = v.trim();
        while val.starts_with('"') || val.starts_with('\'') {
            val = &val[1..];
        }
        while val.ends_with('"') || val.ends_with('\'') {
            val = &val[..val.len() - 1];
        }
        out.insert(key.to_string(), val.to_string());
    }
    out
}

/// 启动时调用一次：把 `.env` 里的键加载进进程环境（不覆盖已有变量）。
pub fn load_env_file() {
    let path = crate::util::paths::env_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    for (k, v) in parse_env_text(&text) {
        if std::env::var_os(&k).is_none() {
            std::env::set_var(&k, &v);
        }
    }
    crate::util::log::info(&format!("已加载 .env：{}", path.display()));
}

/// 把某个键写回 `.env`（已有则替换该行，没有则追加）。返回是否成功。
pub fn save_env_key(key: &str, value: &str) -> bool {
    let key = key.trim();
    if key.is_empty() || key.contains('=') || key.contains('\n') {
        return false;
    }
    let path = crate::util::paths::env_path();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(|s| s.to_string()).collect();

    let needle = format!("{}=", key);
    let mut found = false;
    for ln in lines.iter_mut() {
        if ln.trim().starts_with(&needle) {
            *ln = format!("{}={}", key, value);
            found = true;
            break;
        }
    }
    if !found {
        lines.push(format!("{}={}", key, value));
    }

    let mut text = lines.join("\n");
    text.push('\n');
    match std::fs::File::create(&path).and_then(|mut f| f.write_all(text.as_bytes())) {
        Ok(()) => {
            // 同步进本进程环境，让刚保存的密钥立刻生效，不用重启。
            std::env::set_var(key, value);
            true
        }
        Err(e) => {
            crate::util::log::warn(&format!("写入 .env 失败：{}", e));
            false
        }
    }
}

/// 读取某个密钥（先环境变量，即已含 .env 加载结果）。
pub fn get_key(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_quotes_and_blank_lines() {
        let text = "\
# 这是注释
DEEPSEEK_API_KEY=sk-abc123

OTHER=\"quoted value\"
THIRD='single'
BROKEN_LINE_NO_EQUALS
EMPTYVAL=
";
        let m = parse_env_text(text);
        assert_eq!(m.get("DEEPSEEK_API_KEY").unwrap(), "sk-abc123");
        assert_eq!(m.get("OTHER").unwrap(), "quoted value");
        assert_eq!(m.get("THIRD").unwrap(), "single");
        // 没有等号的行被忽略，而不是崩掉。
        assert!(!m.contains_key("BROKEN_LINE_NO_EQUALS"));
        assert_eq!(m.get("EMPTYVAL").unwrap(), "");
    }

    #[test]
    fn value_with_equals_kept_intact() {
        // split_once('=') 只切第一个等号，值里的 base64 padding 不会被吃掉。
        let m = parse_env_text("TOKEN=a=b=c==\n");
        assert_eq!(m.get("TOKEN").unwrap(), "a=b=c==");
    }
}

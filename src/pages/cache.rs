//! 外部数据缓存：天气 / 行情 / 热搜 / 电池 / DeepSeek 余额 / 音乐。
//!
//! 语义对齐 Python 的 `_refresh_cache_if_needed(cache, fetch_func, ttl=60)`：
//! - 缓存过期就起**后台线程**去取，**当前帧不等**（先用旧数据或「获取中…」画）
//! - TTL 乘能效系数（省电档下少打外部接口）
//! - 同一个 key 同时只有一个取数线程在跑（`busy` 标志），避免刷屏把接口打死

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use crate::hwmon::sizeof_fmt;
use crate::util::log;
use crate::util::time_fmt::mono_secs;

/// 一条缓存。
#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// 渲染用的多行文本（空 = 还没取到）
    pub lines: Vec<String>,
    /// 取到数据的时间（单调秒）
    pub time: f64,
    /// 正在取数（防并发重复请求）
    pub busy: bool,
    /// 最近一次错误（展示给用户看的那句）
    pub error: String,
}

impl Entry {
    /// 是否可用（有数据且不太旧）。
    fn fresh(&self, ttl: f64) -> bool {
        // time 存的是秒级时间戳；ttl 也是秒，两者直接比即可。
        !self.lines.is_empty() && mono_secs() - self.time < ttl
    }
}

static CACHE: Mutex<Option<HashMap<&'static str, Entry>>> = Mutex::new(None);

fn with_map<R>(f: impl FnOnce(&mut HashMap<&'static str, Entry>) -> R) -> R {
    let mut guard = match CACHE.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    if guard.is_none() {
        *guard = Some(HashMap::new());
    }
    f(guard.as_mut().expect("刚初始化"))
}

/// 读缓存行（没有就返回 `None`，由调用方决定显示什么占位）。
pub fn lines(key: &'static str) -> Option<Vec<String>> {
    with_map(|m| {
        m.get(key)
            .filter(|e| !e.lines.is_empty())
            .map(|e| e.lines.clone())
    })
}

/// 读缓存里的错误文案（有数据时不展示）。
pub fn error(key: &'static str) -> Option<String> {
    with_map(|m| {
        m.get(key)
            .filter(|e| e.lines.is_empty() && !e.error.is_empty())
            .map(|e| e.error.clone())
    })
}

/// 强制标记过期（切到该页时调用，语义对齐 Python `cache["time"] = 0`）。
pub fn invalidate(key: &'static str) {
    with_map(|m| {
        let e = m.entry(key).or_default();
        e.time = 0.0;
    });
}

/// 写入结果（取数线程内部调用）。
fn store(key: &'static str, lines: Vec<String>, error: String) {
    with_map(|m| {
        let e = m.entry(key).or_default();
        e.busy = false;
        if error.is_empty() {
            e.lines = lines;
            e.error.clear();
            e.time = mono_secs();
        } else {
            e.error = error;
            // 失败也更新时间，否则会每帧都重试、把接口打死
            e.time = mono_secs();
        }
    });
}

/// 缓存过期就起线程取数。`fetch` 在后台线程里跑。
///
/// `factor` 是能效系数（省电档放大 TTL）。
pub fn refresh_if_needed<F>(key: &'static str, ttl: f64, factor: f64, fetch: F)
where
    F: FnOnce() -> Result<Vec<String>, String> + Send + 'static,
{
    let need = with_map(|m| {
        let e = m.entry(key).or_default();
        if e.busy {
            false
        } else if e.fresh(ttl * factor) {
            false
        } else {
            e.busy = true;
            true
        }
    });
    if !need {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name(format!("fetch-{key}"))
        .spawn(move || match fetch() {
            Ok(l) => store(key, l, String::new()),
            Err(e) => {
                log::throttled(&format!("fetch-err-{key}"), &format!("{key} 获取失败：{e}"), 60.0);
                store(key, Vec::new(), e);
            }
        })
        .is_ok();
    if !spawned {
        // 线程起不来（极端情况）→ 重置 busy，下一帧再试
        with_map(|m| {
            if let Some(e) = m.get_mut(key) {
                e.busy = false;
            }
        });
    }
}

// ==================== HTTP ====================

/// 统一 UA（对齐 Python `_http_get`：伪装成浏览器，否则 wttr.in / 微博会拒）。
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/120.0 Safari/537.36";

/// GET 一段文本。
pub fn http_get(url: &str, timeout_secs: u64) -> Result<String, String> {
    let resp = ureq::get(url)
        .set("User-Agent", UA)
        .timeout(Duration::from_secs(timeout_secs))
        .call()
        .map_err(|e| e.to_string())?;
    resp.into_string().map_err(|e| e.to_string())
}

// ==================== 天气 ====================

/// 英文天气描述 → 中文（对齐 Python `WEATHER_DESC_MAP`，14 条）。
pub const WEATHER_DESC_MAP: &[(&str, &str)] = &[
    ("Sunny", "晴"),
    ("Clear", "晴"),
    ("Partly cloudy", "多云"),
    ("Cloudy", "阴"),
    ("Overcast", "阴"),
    ("Mist", "薄雾"),
    ("Fog", "雾"),
    ("Haze", "霾"),
    ("Patchy rain possible", "可能有雨"),
    ("Light rain", "小雨"),
    ("Moderate rain", "中雨"),
    ("Heavy rain", "大雨"),
    ("Light snow", "小雪"),
    ("Thundery outbreaks possible", "雷阵雨"),
];

/// 把 `wttr.in?format=j1` 的 JSON 解析成两行展示文本。
pub fn parse_weather(json: &str, city: &str) -> Result<Vec<String>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("解析失败：{e}"))?;
    let cur = v
        .get("current_condition")
        .and_then(|c| c.get(0))
        .ok_or_else(|| "响应里没有 current_condition".to_string())?;

    let temp = cur
        .get("temp_C")
        .and_then(|x| x.as_str())
        .unwrap_or("--");
    let desc_en = cur
        .get("weatherDesc")
        .and_then(|x| x.get(0))
        .and_then(|x| x.get("value"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let humidity = cur
        .get("humidity")
        .and_then(|x| x.as_str())
        .unwrap_or("--");
    let feels = cur
        .get("FeelsLikeC")
        .and_then(|x| x.as_str())
        .unwrap_or("--");

    // 英文描述翻译（找不到原样显示）
    let desc = WEATHER_DESC_MAP
        .iter()
        .find(|(en, _)| en.eq_ignore_ascii_case(desc_en))
        .map(|(_, cn)| *cn)
        .unwrap_or(desc_en);

    let name = if city.is_empty() { "本地" } else { city };
    Ok(vec![
        format!("{name} {desc} {temp}°C"),
        format!("体感 {feels}°C  湿度 {humidity}%"),
    ])
}

// ==================== 加密行情 ====================

/// 把 `BTC` / `BTCUSDT` / `BTC_USDT` 统一成 gate.io 的 `BTC_USDT` 形式。
pub fn to_gate_pair(symbol: &str) -> String {
    let s = symbol.trim().to_ascii_uppercase().replace('-', "_");
    if s.contains('_') {
        return s;
    }
    for quote in ["USDT", "USDC", "BTC", "ETH", "DAI", "USD"] {
        if let Some(base) = s.strip_suffix(quote) {
            if !base.is_empty() {
                return format!("{base}_{quote}");
            }
        }
    }
    format!("{s}_USDT")
}

/// 解析 gate.io ticker 的 JSON。
pub fn parse_crypto(json: &str, symbol: &str) -> Result<Vec<String>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("解析失败：{e}"))?;
    // gate.io 返回数组：[{ "currency_pair":"BTC_USDT", "last":"...", "change_percentage":"..." }]
    let obj = v
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| "响应不是预期的数组".to_string())?;
    let last = obj.get("last").and_then(|x| x.as_str()).unwrap_or("--");
    let pct = obj
        .get("change_percentage")
        .and_then(|x| x.as_str())
        .unwrap_or("--");
    let high = obj.get("high_24h").and_then(|x| x.as_str()).unwrap_or("--");
    let low = obj.get("low_24h").and_then(|x| x.as_str()).unwrap_or("--");
    let sym = symbol.trim().to_ascii_uppercase();
    Ok(vec![
        format!("{sym} {last}"),
        format!("24h {pct}%"),
        format!("高 {high}"),
        format!("低 {low}"),
    ])
}

// ==================== 热搜 ====================

/// 解析微博热搜（`data.realtime[].word|note|word_scheme`）。
pub fn parse_hotsearch(json: &str) -> Result<Vec<String>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("解析失败：{e}"))?;
    let arr = v
        .get("data")
        .and_then(|d| d.get("realtime"))
        .and_then(|x| x.as_array())
        .ok_or_else(|| "响应里没有 data.realtime".to_string())?;
    let mut out = Vec::new();
    for item in arr {
        let word = item
            .get("word")
            .or_else(|| item.get("note"))
            .or_else(|| item.get("word_scheme"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if word.is_empty() {
            continue;
        }
        // 截到 16 个字符（按字符而不是字节，否则中文会被切坏）
        let clipped: String = word.chars().take(16).collect();
        out.push(clipped);
        if out.len() >= 30 {
            break;
        }
    }
    if out.is_empty() {
        return Err("热搜列表为空".to_string());
    }
    Ok(out)
}

// ==================== 电池 ====================

/// 从 `powercfg /batteryreport /xml` 输出里抓设计容量/满充容量。
pub fn parse_battery_xml(xml: &str) -> Vec<String> {
    fn grab(xml: &str, tag: &str) -> Option<u64> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let a = xml.find(&open)? + open.len();
        let b = xml[a..].find(&close)? + a;
        xml[a..b].trim().parse::<u64>().ok()
    }
    let design = grab(xml, "DesignCapacity");
    let full = grab(xml, "FullChargeCapacity");
    match (design, full) {
        (Some(d), Some(f)) if d > 0 => {
            let pct = (f as f64 / d as f64 * 100.0).min(100.0);
            vec![
                format!("容量 {f}/{d}"),
                format!("健康 {pct:.0}%"),
            ]
        }
        _ => vec!["未检测到电池".to_string()],
    }
}

// ==================== DeepSeek 余额 ====================

/// 解析 DeepSeek 余额接口：取 `balance_infos[0].total_balance`。
pub fn parse_deepseek(json: &str) -> Result<Vec<String>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("解析失败：{e}"))?;
    if let Some(infos) = v.get("balance_infos").and_then(|x| x.as_array()) {
        let mut out = Vec::new();
        for info in infos.iter().take(2) {
            let total = info
                .get("total_balance")
                .and_then(|x| x.as_str())
                .unwrap_or("--");
            let cur = info
                .get("currency")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            out.push(format!("{total} {cur}"));
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    // 老接口：{"balance": 12.34}
    if let Some(b) = v.get("balance") {
        let s = b
            .as_str()
            .map(|x| x.to_string())
            .unwrap_or_else(|| format!("{b}"));
        return Ok(vec![s]);
    }
    Err("响应里没有余额字段".to_string())
}

/// 千字节速率格式化（仪表盘用，单位 KB/s）。
pub fn kb_speed(bytes_per_sec: f64) -> String {
    format!("{}/s", sizeof_fmt(bytes_per_sec / 1024.0, "B", 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_pair_variants() {
        assert_eq!(to_gate_pair("BTC"), "BTC_USDT");
        assert_eq!(to_gate_pair("btcusdt"), "BTC_USDT");
        assert_eq!(to_gate_pair("ETH_USDT"), "ETH_USDT");
        assert_eq!(to_gate_pair("eth-btc"), "ETH_BTC");
    }

    #[test]
    fn weather_parses() {
        let json = r#"{"current_condition":[{"temp_C":"18","FeelsLikeC":"17",
            "humidity":"55","weatherDesc":[{"value":"Partly cloudy"}]}]}"#;
        let l = parse_weather(json, "北京").unwrap();
        assert_eq!(l.len(), 2);
        assert!(l[0].contains("多云"));
        assert!(l[0].contains("18"));
    }

    #[test]
    fn crypto_parses() {
        let json = r#"[{"currency_pair":"BTC_USDT","last":"61000","change_percentage":"1.5",
            "high_24h":"62000","low_24h":"60000"}]"#;
        let l = parse_crypto(json, "BTC").unwrap();
        assert!(l[0].contains("61000"));
        assert!(l[1].contains("1.5"));
    }

    #[test]
    fn hotsearch_parses_and_clips() {
        let json = r#"{"data":{"realtime":[{"word":"一二三四五六七八九十一二三四五六七八"},
            {"note":"短标题"}]}}"#;
        let l = parse_hotsearch(json).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].chars().count(), 16);
        assert_eq!(l[1], "短标题");
    }

    #[test]
    fn hotsearch_empty_is_error() {
        assert!(parse_hotsearch(r#"{"data":{"realtime":[]}}"#).is_err());
    }

    #[test]
    fn battery_xml_parses() {
        let xml = "<Battery><DesignCapacity>50000</DesignCapacity>\
                   <FullChargeCapacity>45000</FullChargeCapacity></Battery>";
        let l = parse_battery_xml(xml);
        assert!(l[0].contains("45000/50000"));
        assert!(l[1].contains("90%"));
    }

    #[test]
    fn battery_missing_tag() {
        assert_eq!(parse_battery_xml("<x/>"), vec!["未检测到电池".to_string()]);
    }

    #[test]
    fn deepseek_parses() {
        let j = r#"{"balance_infos":[{"currency":"CNY","total_balance":"88.50"}]}"#;
        assert_eq!(parse_deepseek(j).unwrap()[0], "88.50 CNY");
        assert_eq!(parse_deepseek(r#"{"balance":12.5}"#).unwrap()[0], "12.5");
    }

    #[test]
    fn cache_roundtrip() {
        store("t_key", vec!["a".into()], String::new());
        assert_eq!(lines("t_key").unwrap(), vec!["a".to_string()]);
        invalidate("t_key");
        assert!(error("t_key").is_none());
    }
}

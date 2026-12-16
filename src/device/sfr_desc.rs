//! 设备 SFR 描述表（MSN_Data TLV）解析与变量读取。
//!
//! 对应 Python `MSU2_MINI_V2.py:2692-2745 Read_M_SFR_Data` 与
//! `:13909-13944 _sfr_addr_str / _read_sfr_value`：
//! - 从 0x0100 起连续读出 256 字节，按 `名称 0x00 单位 0x00 类型族 0x00 数据…` 循环解析；
//! - 类型族首字节 `family[0]`：`//32` 得类型（0=u8地址、1=u16地址、2=u32地址、3=字符串、4=数组），
//!   `%32` 得数据长度（u8/u16/u32 的地址字段长度固定为 2/1/2）。
//!
//! 读取函数会走串口（内部自取 `dev.rt()`/`dev.link()` 锁），**禁止在持有 `rt` guard 时调用**；
//! 界面里一律放到工作线程执行，结果通过通道回传主线程。

use std::sync::Arc;

use crate::device::{lcd, Device};

/// 描述表所在的 SFR 起始地址（`Read_M_SFR_Data(256)`）。
pub const SFR_BASE: u16 = 0x0100;
/// 描述表读取字节数。
pub const SFR_LEN: u16 = 256;

/// 一条 SFR 描述（对应 Python `MSN_Data`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SfrDesc {
    pub name: String,
    pub unit: String,
    pub family: Vec<u8>,
    pub data: Vec<u8>,
}

impl SfrDesc {
    /// 类型码：`family[0] // 32`。
    pub fn type_code(&self) -> u8 {
        self.family.first().copied().unwrap_or(0) / 32
    }

    /// 中文类型名（对齐 Python `_sfr_type_names`）。
    pub fn type_name(&self) -> &'static str {
        match self.type_code() {
            0 => "u8地址",
            1 => "u16地址",
            2 => "u32地址",
            3 => "字符串",
            4 => "数组",
            _ => "?",
        }
    }

    /// `family[0] % 32`：u32 的读取字节数，或字符串/数组的数据长度。
    pub fn length(&self) -> usize {
        (self.family.first().copied().unwrap_or(0) % 32) as usize
    }

    /// 地址值：u8/u32 取 2 字节大端；u16 取 1 字节。
    pub fn addr(&self) -> Option<u32> {
        match self.type_code() {
            0 | 2 => {
                if self.data.len() >= 2 {
                    Some(((self.data[0] as u32) << 8) | self.data[1] as u32)
                } else {
                    None
                }
            }
            1 => self.data.first().map(|&b| b as u32),
            _ => None,
        }
    }

    /// 地址显示串（对齐 Python `_sfr_addr_str`）。
    pub fn addr_str(&self) -> String {
        match self.type_code() {
            0 | 2 => match self.addr() {
                Some(a) => format!("0x{a:04X}({}字节)", self.length()),
                None => "-".to_string(),
            },
            1 => match self.addr() {
                Some(a) => format!("0x{a:02X}"),
                None => "-".to_string(),
            },
            _ => "-".to_string(),
        }
    }

    /// 不需要读寄存器的静态值（字符串/数组）；其它类型返回 None。
    pub fn static_value(&self) -> Option<String> {
        match self.type_code() {
            3 => {
                let s = String::from_utf8_lossy(&self.data);
                Some(s.trim_end_matches('\0').to_string())
            }
            4 => Some(
                self.data
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        }
    }
}

/// 解析 TLV 描述表字节。遇到以 0 结束但名字/单位/类型族为空的段落即停止（Python 语义）。
pub fn parse_tlv(bytes: &[u8]) -> Vec<SfrDesc> {
    let mut out: Vec<SfrDesc> = Vec::new();
    let mut name: Vec<u8> = Vec::new();
    let mut unit: Vec<u8> = Vec::new();
    let mut family: Vec<u8> = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    // 段状态：0=收名称，1=收单位，2=收类型族，3=收数据
    let mut state = 0u8;
    let mut data_left: usize = 0;

    for &b in bytes {
        if state < 3 {
            if b != 0 {
                match state {
                    0 => name.push(b),
                    1 => unit.push(b),
                    _ => family.push(b),
                }
                continue;
            }
            // 遇到分隔 0x00：当前段必须非空，否则表结束
            let len = match state {
                0 => name.len(),
                1 => unit.len(),
                _ => family.len(),
            };
            if len == 0 {
                break;
            }
            state += 1;
            if state == 3 {
                let f0 = family.first().copied().unwrap_or(0);
                data_left = match f0 / 32 {
                    0 => 2,
                    1 => 1,
                    2 => 2,
                    _ => (f0 % 32) as usize,
                };
                if data_left == 0 {
                    push_desc(&mut out, &name, &unit, &family, &data);
                    name.clear();
                    unit.clear();
                    family.clear();
                    data.clear();
                    state = 0;
                }
            }
        } else {
            if data_left > 0 {
                data.push(b);
                data_left -= 1;
            }
            if data_left == 0 {
                push_desc(&mut out, &name, &unit, &family, &data);
                name.clear();
                unit.clear();
                family.clear();
                data.clear();
                state = 0;
            }
        }
    }
    out
}

fn push_desc(out: &mut Vec<SfrDesc>, name: &[u8], unit: &[u8], family: &[u8], data: &[u8]) {
    out.push(SfrDesc {
        name: String::from_utf8_lossy(name).into_owned(),
        unit: String::from_utf8_lossy(unit).into_owned(),
        family: family.to_vec(),
        data: data.to_vec(),
    });
}

/// 把 `read_sfr_block` 的散点列表拼成连续字节（缺失地址按 0，保证偏移不乱）。
pub fn assemble_block(block: &[(u16, u8)], start: u16, len: u16) -> Vec<u8> {
    let mut out = vec![0u8; len as usize];
    for &(addr, val) in block {
        if addr >= start {
            let off = (addr - start) as usize;
            if off < out.len() {
                out[off] = val;
            }
        }
    }
    out
}

/// 从设备读取并解析 SFR 描述表（会走串口，仅可在工作线程调用）。
pub fn read_descs(dev: &Arc<Device>) -> Vec<SfrDesc> {
    let block = lcd::read_sfr_block(dev, SFR_BASE, SFR_LEN);
    if block.is_empty() {
        return Vec::new();
    }
    let bytes = assemble_block(&block, SFR_BASE, SFR_LEN);
    let descs = parse_tlv(&bytes);
    // 结果缓存到运行时（供其它页面/诊断复用）；guard 只做一次赋值后立即释放。
    {
        let mut rt = dev.rt();
        rt.sfr_data = block;
    }
    descs
}

/// 读取一条描述对应的当前值（会走串口，仅可在工作线程调用）。
/// 返回 None 表示读取失败/未连接/不支持的类型。
pub fn read_value(dev: &Arc<Device>, e: &SfrDesc) -> Option<String> {
    let code = e.type_code();
    match code {
        0 => {
            let addr = e.addr()? as u16;
            lcd::read_m_u8(dev, addr).map(|v| v.to_string())
        }
        1 => {
            let addr = e.addr()? as u16;
            lcd::read_m_u16(dev, addr).map(|v| v.to_string())
        }
        2 => {
            let addr = e.addr()? as u16;
            let n = e.length();
            if n == 0 || n > 8 {
                return None;
            }
            let mut val: u64 = 0;
            for i in 0..n {
                let b = lcd::read_m_u8(dev, addr.wrapping_add(i as u16))?;
                val = (val << 8) | b as u64;
            }
            Some(val.to_string())
        }
        3 | 4 => e.static_value(),
        _ => None,
    }
}

/// 一条变量在界面表格里的一行（名称, 类型 地址 = 当前值）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfrRow {
    pub name: String,
    pub type_name: &'static str,
    pub addr: String,
    pub value: String,
}

impl SfrRow {
    /// 对齐 Python 的 `"%s %s = %s"` 描述串。
    pub fn summary(&self) -> String {
        format!("{} {} = {}", self.type_name, self.addr, self.value)
    }
}

/// 刷新整张变量表（在后台线程调用）：先读描述表，再逐条读当前值。
pub fn refresh_table(dev: &Arc<Device>) -> Vec<SfrRow> {
    let descs = read_descs(dev);
    let connected = dev.is_connected();
    descs
        .iter()
        .map(|e| {
            let val = if connected {
                read_value(dev, e).unwrap_or_else(|| "-".to_string())
            } else {
                "-".to_string()
            };
            SfrRow {
                name: if e.name.is_empty() { "?".to_string() } else { e.name.clone() },
                type_name: e.type_name(),
                addr: e.addr_str(),
                value: val,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 拼一段 TLV：名称\0 单位\0 family\0 data。
    fn tlv(name: &str, unit: &str, family: u8, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(name.as_bytes());
        v.push(0);
        v.extend_from_slice(unit.as_bytes());
        v.push(0);
        v.push(family);
        v.push(0);
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn parses_u8_u16_string_and_array() {
        let mut bytes = Vec::new();
        // u8 地址：family = 0*32 + 1（1 字节数据长度），data=2 字节大端地址
        bytes.extend(tlv("LCD_W", "px", 1, &[0x01, 0x20]));
        // u16：family = 1*32 + 2，data=1 字节地址
        bytes.extend(tlv("REG16", "u", 34, &[0x30]));
        // 字符串：family = 3*32 + 3 = 99，3 字节 "ABC"
        bytes.extend(tlv("VER", "s", 96 + 3, b"ABC"));
        // 数组：family = 4*32 + 2 = 130，2 字节
        bytes.extend(tlv("RAW", "b", 128 + 2, &[0x0A, 0xFF]));
        let d = parse_tlv(&bytes);
        assert_eq!(d.len(), 4, "{d:?}");
        assert_eq!(d[0].name, "LCD_W");
        assert_eq!(d[0].type_name(), "u8地址");
        assert_eq!(d[0].addr(), Some(0x0120));
        assert_eq!(d[0].addr_str(), "0x0120(1字节)");
        assert_eq!(d[1].name, "REG16");
        assert_eq!(d[1].type_name(), "u16地址");
        assert_eq!(d[1].addr_str(), "0x30");
        assert_eq!(d[2].static_value().as_deref(), Some("ABC"));
        assert_eq!(d[3].type_name(), "数组");
        assert_eq!(d[3].static_value().as_deref(), Some("0A FF"));
    }

    #[test]
    fn empty_or_truncated_is_safe() {
        assert!(parse_tlv(&[]).is_empty());
        assert!(parse_tlv(&[0, 0, 0]).is_empty());
        // 名称、单位、family 都齐但数据缺失：不产出半条记录
        let mut b = Vec::new();
        b.extend_from_slice(b"X\0U\0");
        b.push(1);
        b.push(0);
        b.push(0x12); // 只给了 1 字节地址（需要 2）
        let d = parse_tlv(&b);
        assert!(d.is_empty());
    }

    #[test]
    fn assemble_block_fills_missing_with_zero() {
        let blk = vec![(0x0101, 0xAB), (0x0103, 0xCD)];
        let bytes = assemble_block(&blk, 0x0100, 4);
        assert_eq!(bytes, vec![0x00, 0xAB, 0x00, 0xCD]);
    }

    #[test]
    fn row_summary_matches_python_format() {
        let r = SfrRow {
            name: "LCD_W".into(),
            type_name: "u8地址",
            addr: "0x0120(1字节)".into(),
            value: "1".into(),
        };
        assert_eq!(r.summary(), "u8地址 0x0120(1字节) = 1");
    }
}

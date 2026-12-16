//! 农历换算（对齐 Python `MSU2_MINI_V2.py:15450-15532`）。
//!
//! 这张 1900~2100 年的编码表是**逐字抄自 Python 的**，不是重新推算的：
//! 农历表本身有历史争议（不同数据源对闰月、大小月的判定在个别年份不同），
//! 重写时必须保持与原程序完全一致，否则用户会发现「同一个日期两个程序显示不同农历」。
//!
//! 编码规则（每年一个 u32）：
//! - bit0..3（`& 0xF`）：闰月月份，0 表示无闰月
//! - bit16（`& 0x10000`）：闰月天数标志，1→30 天，0→29 天
//! - bit4..15（`0x8000 >> (month-1)`）：12 个月的月大小，1→30 天，0→29 天
//!
//! ## 为什么用 `i64` 算天数差
//! 前后相差 200 年，天数是 7 万多，`i32` 够用；但循环变量做减法时如果写错方向
//! 变成负数也无害，所以统一用 `i64` 免得溢出告警干扰真正的逻辑错误。

use chrono::{Datelike, NaiveDate};

/// 1900~2100 年农历编码表（201 项）。
const LUNAR_INFO: [u32; 201] = [
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2,
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977,
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970,
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950,
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557,
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5d0, 0x14573, 0x052d0, 0x0a9a8, 0x0e950, 0x06aa0,
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0,
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b5a0, 0x195a6,
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570,
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x055c0, 0x0ab60, 0x096d5, 0x092e0,
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5,
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930,
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530,
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45,
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0,
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0,
    0x0a2e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4,
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0,
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160,
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150, 0x0f252,
    0x0d520,
];

pub const LUNAR_MONTHS: [&str; 12] = [
    "正", "二", "三", "四", "五", "六", "七", "八", "九", "十", "冬", "腊",
];

pub const LUNAR_DAYS: [&str; 30] = [
    "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十",
    "十一", "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十",
    "廿一", "廿二", "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

pub const GAN: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
pub const ZHI: [&str; 12] = [
    "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
];
pub const SHENGXIAO: [&str; 12] = [
    "鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪",
];

// 1900-01-31 的 `NaiveDate::num_days_from_ce()`（以 0001-01-01 为第 1 天）。
// 注意不是儒略日序号 2415051/2415050——chrono 的 num_days_from_ce 与 JDN 差
// 1721425，直接抄 JDN 会让整张表错位 335 天（曾经把 2024 春节算成 2023 闰二月）。
// 核对：num_days_from_ce(1970-01-01)=719163，1900-01-01 = 719163-(70*365+17)=693596，
// 再加 30 天到 1-31 = 693626。
const BASE_ORDINAL: i64 = 693_626;

/// 农历闰月月份（0 表示该年无闰月）。
fn leap_month(year: i32) -> u32 {
    info(year) & 0xF
}

/// 农历闰月天数（无闰月返回 0）。
fn leap_days(year: i32) -> i64 {
    if leap_month(year) != 0 {
        if info(year) & 0x10000 != 0 {
            30
        } else {
            29
        }
    } else {
        0
    }
}

/// 农历某月的天数（29 或 30）。
fn month_days(year: i32, month: u32) -> i64 {
    if info(year) & (0x10000 >> month) != 0 {
        30
    } else {
        29
    }
}

/// 农历某年的总天数。
fn year_days(year: i32) -> i64 {
    let mut total: i64 = 348; // 12 个月 × 29 天
    let mut i: u32 = 0x8000;
    while i > 0x8 {
        if info(year) & i != 0 {
            total += 1;
        }
        i >>= 1;
    }
    total + leap_days(year)
}

/// 取编码。年份越界时夹到 1900/2100——宁可用最接近的表项，也不能因为
/// 系统时钟被设成 1970 之类就 panic（那会让整页渲染失败）。
fn info(year: i32) -> u32 {
    let idx = (year - 1900).clamp(0, LUNAR_INFO.len() as i32 - 1) as usize;
    LUNAR_INFO[idx]
}

/// 农历日期。`month` 已按人习惯 1-based；`is_leap` 表示该月为闰月。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lunar {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub is_leap: bool,
}

impl Lunar {
    /// 月份中文（闰月加「闰」前缀），如 `闰四月` → 显示名只取 `四`，前缀由调用方拼。
    pub fn month_cn(&self) -> &'static str {
        LUNAR_MONTHS[(self.month.clamp(1, 12) - 1) as usize]
    }

    /// 日期中文（初一…三十）。
    pub fn day_cn(&self) -> &'static str {
        LUNAR_DAYS[(self.day.clamp(1, 30) - 1) as usize]
    }

    /// 完整中文，如「闰四月廿一」或「正月初一」。
    pub fn full_cn(&self) -> String {
        if self.is_leap {
            format!("闰{}月{}", self.month_cn(), self.day_cn())
        } else {
            format!("{}月{}", self.month_cn(), self.day_cn())
        }
    }

    /// 干支纪年，如「甲辰」。
    pub fn ganzhi(&self) -> String {
        let y = self.year;
        // (年-4) 取模定位，1900 年为庚子（index 36 → 庚=6, 子=0）。
        let gi = ((y - 4).rem_euclid(10)) as usize;
        let zi = ((y - 4).rem_euclid(12)) as usize;
        format!("{}{}", GAN[gi], ZHI[zi])
    }

    /// 生肖，如「龙」。
    pub fn shengxiao(&self) -> &'static str {
        SHENGXIAO[((self.year - 4).rem_euclid(12)) as usize]
    }
}

/// 公历 → 农历。超出 1900~2100 时夹取边界年的表项并继续算，
/// 保证任何系统时间都能画出一页（不 panic、不返回空）。
pub fn solar_to_lunar(year: i32, month: u32, day: u32) -> Lunar {
    let ordinal: i64 = NaiveDate::from_ymd_opt(year, month, day)
        .map(|d| d.num_days_from_ce() as i64)
        .unwrap_or(BASE_ORDINAL);
    let mut offset = ordinal - BASE_ORDINAL;

    // 若日期早于 1900-01-31，offset 为负；此时直接给 1900 年正月初一附近的占位，
    // 总比 panic 强（真实的 1900 年前日期用户也基本不会碰到）。
    if offset < 0 {
        return Lunar {
            year: 1900,
            month: 1,
            day: 1,
            is_leap: false,
        };
    }

    let mut ly = 1900i32;
    loop {
        let yd = year_days(ly);
        if offset < yd {
            break;
        }
        offset -= yd;
        ly += 1;
        if ly > 2100 {
            // 表只到 2100；超出后按 2100 年继续，避免死循环。
            ly = 2100;
            offset = offset.rem_euclid(year_days(2100).max(1));
            break;
        }
    }

    let leap = leap_month(ly);
    let mut is_leap = false;
    let mut lm: u32 = 1;
    while lm <= 12 {
        if leap == lm {
            let ld = leap_days(ly);
            if offset < ld {
                is_leap = true;
                break;
            }
            offset -= ld;
        }
        let mdays = month_days(ly, lm);
        if offset < mdays {
            break;
        }
        offset -= mdays;
        lm += 1;
    }
    if lm > 12 {
        lm = 12;
    }

    Lunar {
        year: ly,
        month: lm,
        day: (offset + 1) as u32,
        is_leap,
    }
}

/// 便捷入口：从 `NaiveDate` 换算。
pub fn from_date(d: NaiveDate) -> Lunar {
    solar_to_lunar(d.year(), d.month(), d.day())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_201_entries_for_1900_to_2100() {
        assert_eq!(LUNAR_INFO.len(), 201);
    }

    #[test]
    fn known_dates_match_python_reference() {
        // 这些值是把 Python 版 solar_to_lunar 直接跑出来的结果（逐条实测，
        // 不是查万年历——本项目以 Python 版行为为准，宁可跟它一致）。
        let cases = [
            // (公历, 农历年, 月, 日, 是否闰月)
            ((2024, 2, 10), 2024, 1, 1, false),  // 2024 春节
            ((2024, 2, 9), 2023, 12, 30, false), // 除夕
            ((2024, 1, 1), 2023, 11, 20, false), // 2024 元旦（癸卯年冬月二十）
            ((2025, 1, 29), 2025, 1, 1, false),  // 2025 春节
            ((2026, 2, 17), 2026, 1, 1, false),  // 2026 春节
            ((2023, 2, 20), 2023, 2, 1, true),   // 2023 闰二月初一
            ((2023, 3, 21), 2023, 2, 1, false),  // 闰二月结束，回到二月
            ((2023, 3, 22), 2023, 2, 2, false),
            ((2023, 4, 20), 2023, 3, 1, false),
            ((1900, 1, 31), 1900, 1, 1, false), // 表基准日
        ];
        for ((y, m, d), ey, em, ed, eleap) in cases {
            let l = solar_to_lunar(y, m, d);
            assert_eq!(
                (l.year, l.month, l.day, l.is_leap),
                (ey, em, ed, eleap),
                "{}-{}-{} 换算不符",
                y,
                m,
                d
            );
        }
    }

    #[test]
    fn leap_month_flags_are_consistent() {
        // 2023 有闰二月（闰月 2），2024 无闰月。
        assert_eq!(leap_month(2023), 2);
        assert_eq!(leap_month(2024), 0);
        assert_eq!(leap_days(2023), 29, "2023 闰二月为 29 天");
        assert_eq!(leap_days(2024), 0);
    }

    #[test]
    fn year_days_are_in_range() {
        for y in 1900..=2100 {
            let d = year_days(y);
            assert!(
                (353..=385).contains(&d),
                "{} 年天数 {} 超出农历年合理范围",
                y,
                d
            );
        }
    }

    #[test]
    fn ganzhi_and_shengxiao() {
        let l = solar_to_lunar(2024, 6, 1);
        assert_eq!(l.year, 2024);
        assert_eq!(l.ganzhi(), "甲辰");
        assert_eq!(l.shengxiao(), "龙");

        let l2023 = solar_to_lunar(2023, 6, 1);
        assert_eq!(l2023.ganzhi(), "癸卯");
        assert_eq!(l2023.shengxiao(), "兔");
    }

    #[test]
    fn month_and_day_names() {
        let l = Lunar { year: 2024, month: 1, day: 1, is_leap: false };
        assert_eq!(l.full_cn(), "正月初一");
        let leap = Lunar { year: 2023, month: 2, day: 21, is_leap: true };
        assert_eq!(leap.full_cn(), "闰二月廿一");
        // 边界日不应越界
        let d30 = Lunar { year: 2024, month: 12, day: 30, is_leap: false };
        assert_eq!(d30.full_cn(), "腊月三十");
    }

    #[test]
    fn out_of_range_dates_do_not_panic() {
        // 1900 之前、2100 之后都必须给出结果而不是崩。
        let early = solar_to_lunar(1899, 1, 1);
        assert_eq!(early.year, 1900);
        let late = solar_to_lunar(2200, 1, 1);
        assert!((1900..=2100).contains(&late.year));
        // 非法日期（2 月 30 日）也走兜底
        let bad = solar_to_lunar(2024, 2, 30);
        assert!((1..=12).contains(&bad.month));
    }

    #[test]
    fn every_day_of_a_year_advances_monotonically() {
        // 全年的农历日必须逐日递增到月底再回到初一，不能出现 0 或 31。
        let mut prev = solar_to_lunar(2024, 1, 1);
        for day_offset in 1..365 {
            let d = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap()
                + chrono::Duration::days(day_offset);
            let cur = solar_to_lunar(d.year(), d.month(), d.day());
            assert!((1..=30).contains(&cur.day), "农历日越界：{:?}", cur);
            assert!((1..=12).contains(&cur.month), "农历月越界：{:?}", cur);
            if cur.month == prev.month && cur.is_leap == prev.is_leap {
                assert!(
                    cur.day == prev.day + 1 || (prev.day == 30 && cur.day == 1),
                    "农历日没有连续：{:?} → {:?}",
                    prev,
                    cur
                );
            }
            prev = cur;
        }
    }
}

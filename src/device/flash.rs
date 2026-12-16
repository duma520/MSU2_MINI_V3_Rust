//! Flash 芯片与分区表（只读展示 + 烧录命令的地址来源）。
//!
//! 数据源是源工程的 `device_protocol.json`（`flash` 段），**数值不可改**：
//! 设备固件按这些页号找字库/背景图，改一个数字就等于让设备去读空页。
//!
//! 页大小 256 字节，共 4096 页 = 1024 KB（P25D80）。
//! 本模块提供常量与查询；烧录流程（擦除 → 逐页写）在 `device::flash_burn`，
//! 界面入口在主控页底部「烧写区」（`app::burn_panel`）。

/// Flash 总容量（KB）。
pub const FLASH_SIZE_KB: u32 = 1024;
/// 页大小（字节）。
pub const PAGE_SIZE: u32 = 256;
/// 总页数。
pub const TOTAL_PAGES: u32 = 4096;

/// 一个 Flash 分区：名称 / 起始页 / 页数 / 用途说明。
#[derive(Debug, Clone, Copy)]
pub struct Partition {
    pub name: &'static str,
    pub start_page: u32,
    pub pages: u32,
    pub note: &'static str,
}

/// 全部分区（顺序与 `device_protocol.json` 一致，也是页号升序）。
pub const PARTITIONS: &[Partition] = &[
    Partition {
        name: "gif_frames",
        start_page: 0,
        pages: 3600,
        note: "36 张动图，每张 100 页",
    },
    Partition {
        name: "demo_image",
        start_page: 3600,
        pages: 29,
        note: "示例彩图",
    },
    Partition {
        name: "digit_font_48x66",
        start_page: 3629,
        pages: 22,
        note: "48x66 大号数字（N48X66P）",
    },
    Partition {
        name: "clock_font_asc64",
        start_page: 3651,
        pages: 128,
        note: "64 高 ASCII 字库（ASC64）",
    },
    Partition {
        name: "logo",
        start_page: 3779,
        pages: 12,
        note: "240x102 单色 logo",
    },
    Partition {
        name: "j1_image",
        start_page: 3791,
        pages: 29,
        note: "240x240 单色图",
    },
    Partition {
        name: "mlogo",
        start_page: 3820,
        pages: 6,
        note: "160x68 单色 logo",
    },
    Partition {
        name: "clock_background",
        start_page: 3826,
        pages: 100,
        note: "160x80 彩色时钟背景（CLK_BG）",
    },
    Partition {
        name: "photo_album",
        start_page: 3926,
        pages: 100,
        note: "160x80 彩色相册图（PH1）",
    },
    Partition {
        name: "state_font_24x33",
        start_page: 4026,
        pages: 12,
        note: "24x33 数字（N24X33P）",
    },
    Partition {
        name: "state_background",
        start_page: 4038,
        pages: 7,
        note: "160x80 状态页背景（MP1）",
    },
];

/// 按名称查分区。
pub fn find(name: &str) -> Option<&'static Partition> {
    PARTITIONS.iter().find(|p| p.name == name)
}

/// 分区结束页（不含）。
pub fn end_page(p: &Partition) -> u32 {
    p.start_page + p.pages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_are_contiguous_and_fit() {
        let mut cursor = 0u32;
        for p in PARTITIONS {
            assert_eq!(p.start_page, cursor, "分区 {} 起始页与上一段不连续", p.name);
            assert!(p.pages > 0, "分区 {} 页数为 0", p.name);
            cursor = end_page(p);
        }
        assert!(cursor <= TOTAL_PAGES, "分区总页数 {cursor} 超出 Flash {TOTAL_PAGES}");
    }

    #[test]
    fn total_size_matches_page_math() {
        assert_eq!(TOTAL_PAGES * PAGE_SIZE, FLASH_SIZE_KB * 1024);
    }

    #[test]
    fn known_lookups() {
        assert_eq!(find("state_background").map(|p| p.start_page), Some(4038));
        assert_eq!(find("clock_background").map(|p| p.pages), Some(100));
        assert!(find("不存在").is_none());
    }
}

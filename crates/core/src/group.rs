//! 分組：依名稱、類型、修改日期（今天／昨天／本週／本月／更早）、大小。
//! 只算群組標題與順序，群組內維持原本的排序。
use crate::filter::{kind_of_ext, KindCat};
use crate::listing::Entry;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum GroupBy {
    None,
    Name,
    Kind,
    Modified,
    Size,
}

impl GroupBy {
    pub const ALL: [GroupBy; 5] = [GroupBy::None, GroupBy::Name, GroupBy::Kind, GroupBy::Modified, GroupBy::Size];
    pub fn label(&self) -> &'static str {
        match self {
            GroupBy::None => "（無）",
            GroupBy::Name => "名稱",
            GroupBy::Kind => "類型",
            GroupBy::Modified => "修改日期",
            GroupBy::Size => "大小",
        }
    }
    pub fn code(&self) -> u8 {
        match self {
            GroupBy::None => 0,
            GroupBy::Name => 1,
            GroupBy::Kind => 2,
            GroupBy::Modified => 3,
            GroupBy::Size => 4,
        }
    }
    pub fn from_code(c: u8) -> GroupBy {
        match c {
            1 => GroupBy::Name,
            2 => GroupBy::Kind,
            3 => GroupBy::Modified,
            4 => GroupBy::Size,
            _ => GroupBy::None,
        }
    }
}

/// 日期分組需要的「現在」與時區
#[derive(Clone, Copy, Debug)]
pub struct DateCtx {
    /// unix 秒
    pub now: i64,
    /// 本地時區偏移（秒）
    pub tz: i64,
    /// 一週從星期日開始（台灣 Windows 預設）；false＝星期一
    pub week_starts_sunday: bool,
}

/// 1970-01-01 起算的本地日數
pub fn local_day(t: i64, tz: i64) -> i64 {
    (t + tz).div_euclid(86_400)
}

/// 日數 → (年, 月, 日)（Howard Hinnant 演算法）
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 日期群組：(順序, 標題)
pub fn date_group(t: i64, dc: &DateCtx) -> (u32, &'static str) {
    if t == i64::MIN {
        return (9, "日期不明");
    }
    let today = local_day(dc.now, dc.tz);
    let d = local_day(t, dc.tz);
    if d > today {
        return (0, "未來的日期");
    }
    if d == today {
        return (1, "今天");
    }
    if d == today - 1 {
        return (2, "昨天");
    }
    // 1970-01-01 是星期四：weekday 0＝星期日
    let wd = (today + 4).rem_euclid(7);
    let week_start = if dc.week_starts_sunday { today - wd } else { today - (wd + 6) % 7 };
    if d >= week_start {
        return (3, "本週稍早");
    }
    let (y, m, _) = civil_from_days(today);
    if d >= days_from_civil(y, m, 1) {
        return (4, "本月稍早");
    }
    (5, "更早")
}

pub fn size_group(e: &Entry) -> (u32, &'static str) {
    if e.is_dir {
        return (0, "資料夾");
    }
    const K: u64 = 1024;
    match e.size {
        0 => (1, "空白 (0 KB)"),
        s if s < 16 * K => (2, "極小 (0 - 16 KB)"),
        s if s < K * K => (3, "小 (16 KB - 1 MB)"),
        s if s < 128 * K * K => (4, "中 (1 - 128 MB)"),
        s if s < K * K * K => (5, "大 (128 MB - 1 GB)"),
        s if s < 4 * K * K * K => (6, "非常大 (1 - 4 GB)"),
        _ => (7, "超大 (> 4 GB)"),
    }
}

pub fn name_group(name: &str) -> (u32, &'static str) {
    let c = name.chars().next().unwrap_or(' ');
    let u = c.to_ascii_uppercase();
    match u {
        '0'..='9' => (0, "0 - 9"),
        'A'..='H' => (1, "A - H"),
        'I'..='P' => (2, "I - P"),
        'Q'..='Z' => (3, "Q - Z"),
        _ if is_cjk(c) => (4, "中文"),
        _ => (5, "其他"),
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FFFF)
}

pub fn kind_group(e: &Entry) -> (u32, String) {
    if e.is_dir {
        return (0, "資料夾".into());
    }
    let ext = e.extension_lower();
    if ext.is_empty() {
        return (90, "檔案".into());
    }
    match kind_of_ext(&ext) {
        Some(k) => {
            let o = KindCat::ALL.iter().position(|x| *x == k).unwrap_or(0) as u32 + 1;
            (o, k.label().to_string())
        }
        None => (50, format!("{} 檔案", ext.to_uppercase())),
    }
}

pub fn group_of(e: &Entry, by: GroupBy, dc: &DateCtx) -> (u32, String) {
    match by {
        GroupBy::None => (0, String::new()),
        GroupBy::Name => {
            let (o, l) = name_group(&e.name());
            (o, l.into())
        }
        GroupBy::Kind => kind_group(e),
        GroupBy::Modified => {
            let (o, l) = date_group(e.modified, dc);
            (o, l.into())
        }
        GroupBy::Size => {
            let (o, l) = size_group(e);
            (o, l.into())
        }
    }
}

/// 一個群組：標題與群組內的項目（保持原排序）
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub order: u32,
    pub label: String,
    pub items: Vec<u32>,
}

/// 把已排序的 view 分組。群組依 (順序, 標題) 排列，群組內維持原順序。
pub fn group_view(entries: &[Entry], view: &[u32], by: GroupBy, dc: &DateCtx) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut idx: std::collections::HashMap<(u32, String), usize> = std::collections::HashMap::new();
    for &i in view {
        let k = group_of(&entries[i as usize], by, dc);
        let gi = *idx.entry(k.clone()).or_insert_with(|| {
            groups.push(Group { order: k.0, label: k.1.clone(), items: Vec::new() });
            groups.len() - 1
        });
        groups[gi].items.push(i);
    }
    groups.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| crate::util::natural_cmp(&a.label, &b.label)));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const TZ: i64 = 8 * 3600;
    /// 本地時間 → unix 秒
    fn lt(y: i64, m: u32, d: u32, hh: i64, mm: i64, ss: i64) -> i64 {
        days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss - TZ
    }
    fn e(name: &str, size: u64, modified: i64, dir: bool) -> Entry {
        Entry { path: PathBuf::from(format!("/x/{}", name)).into_boxed_path(), is_dir: dir, size, modified, hidden: false }
    }

    #[test]
    fn civil_roundtrip() {
        for d in [-1000i64, 0, 1, 20_000, 20_792, 30_000] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2026, 12, 5), 20_792);
    }

    #[test]
    fn date_boundaries_sunday_week() {
        // 2026-12-05 星期六 中午
        let dc = DateCtx { now: lt(2026, 12, 5, 12, 0, 0), tz: TZ, week_starts_sunday: true };
        assert_eq!(date_group(lt(2026, 12, 5, 0, 0, 0), &dc).1, "今天");
        assert_eq!(date_group(lt(2026, 12, 5, 23, 59, 59), &dc).1, "今天");
        assert_eq!(date_group(lt(2026, 12, 4, 23, 59, 59), &dc).1, "昨天");
        assert_eq!(date_group(lt(2026, 12, 4, 0, 0, 0), &dc).1, "昨天");
        assert_eq!(date_group(lt(2026, 12, 3, 23, 59, 59), &dc).1, "本週稍早");
        // 週日開始：11/29（日）仍是本週，即使是上個月
        assert_eq!(date_group(lt(2026, 11, 29, 0, 0, 0), &dc).1, "本週稍早");
        assert_eq!(date_group(lt(2026, 11, 28, 23, 59, 59), &dc).1, "更早");
        assert_eq!(date_group(lt(2026, 12, 6, 0, 0, 0), &dc).1, "未來的日期");
        assert_eq!(date_group(i64::MIN, &dc).1, "日期不明");
        // UTC 16:00 = 本地隔天 00:00
        assert_eq!(date_group(days_from_civil(2026, 12, 4) * 86_400 + 16 * 3600, &dc).1, "今天");
    }

    #[test]
    fn date_boundaries_month_and_monday_week() {
        // 2026-12-20 星期日
        let dc = DateCtx { now: lt(2026, 12, 20, 9, 0, 0), tz: TZ, week_starts_sunday: true };
        assert_eq!(date_group(lt(2026, 12, 19, 10, 0, 0), &dc).1, "昨天");
        assert_eq!(date_group(lt(2026, 12, 18, 10, 0, 0), &dc).1, "本月稍早");
        assert_eq!(date_group(lt(2026, 12, 1, 0, 0, 0), &dc).1, "本月稍早");
        assert_eq!(date_group(lt(2026, 11, 30, 23, 59, 59), &dc).1, "更早");
        // 週一開始：12/14（一）～12/18 是本週
        let dm = DateCtx { week_starts_sunday: false, ..dc };
        assert_eq!(date_group(lt(2026, 12, 14, 0, 0, 0), &dm).1, "本週稍早");
        assert_eq!(date_group(lt(2026, 12, 13, 23, 59, 59), &dm).1, "本月稍早");
        // 1 月 1 日：本月從 1 日開始、跨年
        let dj = DateCtx { now: lt(2027, 1, 1, 8, 0, 0), tz: TZ, week_starts_sunday: true };
        assert_eq!(date_group(lt(2026, 12, 31, 8, 0, 0), &dj).1, "昨天");
        assert_eq!(date_group(lt(2026, 12, 27, 8, 0, 0), &dj).1, "本週稍早");
        assert_eq!(date_group(lt(2026, 12, 26, 8, 0, 0), &dj).1, "更早");
    }

    #[test]
    fn size_name_kind_groups() {
        assert_eq!(size_group(&e("a", 0, 0, false)).1, "空白 (0 KB)");
        assert_eq!(size_group(&e("a", 16 * 1024 - 1, 0, false)).1, "極小 (0 - 16 KB)");
        assert_eq!(size_group(&e("a", 16 * 1024, 0, false)).1, "小 (16 KB - 1 MB)");
        assert_eq!(size_group(&e("a", 1 << 20, 0, false)).1, "中 (1 - 128 MB)");
        assert_eq!(size_group(&e("a", 128 << 20, 0, false)).1, "大 (128 MB - 1 GB)");
        assert_eq!(size_group(&e("a", 4u64 << 30, 0, false)).1, "超大 (> 4 GB)");
        assert_eq!(size_group(&e("d", 0, 0, true)).1, "資料夾");
        assert_eq!(name_group("apple").1, "A - H");
        assert_eq!(name_group("Zed").1, "Q - Z");
        assert_eq!(name_group("9x").1, "0 - 9");
        assert_eq!(name_group("報告").1, "中文");
        assert_eq!(name_group("_x").1, "其他");
        assert_eq!(kind_group(&e("a.png", 1, 0, false)).1, "圖片");
        assert_eq!(kind_group(&e("a.xyz", 1, 0, false)).1, "XYZ 檔案");
        assert_eq!(kind_group(&e("d", 0, 0, true)).1, "資料夾");
    }

    #[test]
    fn group_view_keeps_order_inside_groups() {
        let dc = DateCtx { now: lt(2026, 12, 5, 12, 0, 0), tz: TZ, week_starts_sunday: true };
        let es = vec![
            e("b.txt", 10, lt(2026, 12, 5, 1, 0, 0), false),
            e("a.txt", 10, lt(2026, 1, 1, 1, 0, 0), false),
            e("c.txt", 10, lt(2026, 12, 5, 2, 0, 0), false),
            e("d", 0, lt(2026, 12, 4, 2, 0, 0), true),
        ];
        let view = vec![1, 0, 2, 3];
        let g = group_view(&es, &view, GroupBy::Modified, &dc);
        let labels: Vec<&str> = g.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, vec!["今天", "昨天", "更早"]);
        assert_eq!(g[0].items, vec![0, 2]);
        assert_eq!(g[1].items, vec![3]);
        assert_eq!(g[2].items, vec![1]);
        let g = group_view(&es, &view, GroupBy::Kind, &dc);
        assert_eq!(g[0].label, "資料夾");
        assert_eq!(g[1].items, vec![1, 0, 2]);
        assert!(group_view(&es, &[], GroupBy::Size, &dc).is_empty());
    }
}

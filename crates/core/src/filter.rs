//! 搜尋篩選：大小範圍、修改日期範圍、類型、只要資料夾。
use crate::listing::Entry;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KindCat {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
}

impl KindCat {
    pub const ALL: [KindCat; 6] =
        [KindCat::Image, KindCat::Video, KindCat::Audio, KindCat::Document, KindCat::Archive, KindCat::Code];
    pub fn label(self) -> &'static str {
        match self {
            KindCat::Image => "圖片",
            KindCat::Video => "影片",
            KindCat::Audio => "音樂",
            KindCat::Document => "文件",
            KindCat::Archive => "壓縮檔",
            KindCat::Code => "程式碼",
        }
    }
}

pub fn kind_of_ext(ext: &str) -> Option<KindCat> {
    Some(match ext {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff" | "svg" | "heic" | "avif" | "psd" => {
            KindCat::Image
        }
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg" | "3gp" => KindCat::Video,
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "wma" | "opus" | "ape" => KindCat::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp" | "rtf" | "txt" | "md"
        | "csv" | "epub" => KindCat::Document,
        "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "cab" | "iso" => KindCat::Archive,
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "go"
        | "rb" | "php" | "lua" | "sh" | "ps1" | "bat" | "cmd" | "json" | "toml" | "yaml" | "yml" | "xml" | "html"
        | "htm" | "css" | "scss" | "sql" | "gd" | "swift" | "dart" | "vue" | "ini" | "cfg" => KindCat::Code,
        _ => return None,
    })
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct EntryFilter {
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// unix 秒（含）
    pub after: Option<i64>,
    /// unix 秒（不含）
    pub before: Option<i64>,
    pub kind: Option<KindCat>,
    pub dirs_only: bool,
}

impl EntryFilter {
    pub fn is_empty(&self) -> bool {
        *self == EntryFilter::default()
    }
    /// 只靠檔案型態就能先判斷（避免取 metadata）。
    pub fn quick_reject(&self, is_dir: bool) -> bool {
        if self.dirs_only && !is_dir {
            return true;
        }
        if is_dir && (self.min_size.is_some() || self.max_size.is_some() || self.kind.is_some()) {
            return true;
        }
        false
    }
    pub fn matches(&self, e: &Entry) -> bool {
        self.matches_parts(&e.name(), e.is_dir, e.size, e.modified)
    }
    /// 不需要 Entry 的版本（索引搜尋用，避免先組完整路徑）。
    pub fn matches_parts(&self, name: &str, is_dir: bool, size: u64, modified: i64) -> bool {
        if self.quick_reject(is_dir) {
            return false;
        }
        if let Some(m) = self.min_size {
            if size < m {
                return false;
            }
        }
        if let Some(m) = self.max_size {
            if size > m {
                return false;
            }
        }
        if let Some(a) = self.after {
            if modified == i64::MIN || modified < a {
                return false;
            }
        }
        if let Some(b) = self.before {
            if modified == i64::MIN || modified >= b {
                return false;
            }
        }
        if let Some(k) = self.kind {
            let ext = if is_dir { String::new() } else { std::path::Path::new(name).extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default() };
            if kind_of_ext(&ext) != Some(k) {
                return false;
            }
        }
        true
    }
}

/// 解析「10MB」「1.5 G」「500k」「123」（位元組）。空字串回 None。
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase().replace(' ', "");
    if s.is_empty() {
        return None;
    }
    let s = s.trim_end_matches('b');
    let (num, mul) = match s.chars().last()? {
        'k' => (&s[..s.len() - 1], 1024f64),
        'm' => (&s[..s.len() - 1], 1024f64 * 1024.0),
        'g' => (&s[..s.len() - 1], 1024f64 * 1024.0 * 1024.0),
        't' => (&s[..s.len() - 1], 1024f64.powi(4)),
        _ => (s, 1.0),
    };
    let v: f64 = num.parse().ok()?;
    if v < 0.0 {
        return None;
    }
    Some((v * mul).round() as u64)
}

/// 解析「2026-12-01」（或 2026/12/1）為當地時間 00:00 的 unix 秒。
pub fn parse_date(s: &str, tz_offset_secs: i64) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(|c| c == '-' || c == '/' || c == '.').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1970..=9999).contains(&y) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86400 - tz_offset_secs)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    fn ent(name: &str, dir: bool, size: u64, m: i64) -> Entry {
        Entry { path: PathBuf::from(name).into_boxed_path(), is_dir: dir, size, modified: m, hidden: false }
    }
    #[test]
    fn filters() {
        assert_eq!(parse_size("10MB"), Some(10 * 1024 * 1024));
        assert_eq!(parse_size("1.5 g"), Some(1610612736));
        assert_eq!(parse_size("500k"), Some(512000));
        assert_eq!(parse_size("123"), Some(123));
        assert_eq!(parse_size(""), None);
        assert_eq!(parse_size("abc"), None);
        assert_eq!(parse_date("1970-01-02", 0), Some(86400));
        assert_eq!(parse_date("2026/12/05", 8 * 3600), Some(1796428800 - 8 * 3600));
        assert_eq!(parse_date("2026-13-01", 0), None);
        let f = EntryFilter::default();
        assert!(f.is_empty() && f.matches(&ent("a.txt", false, 1, 0)));
        let f = EntryFilter { min_size: Some(10), max_size: Some(100), ..Default::default() };
        assert!(!f.matches(&ent("a.txt", false, 5, 0)));
        assert!(f.matches(&ent("a.txt", false, 50, 0)));
        assert!(!f.matches(&ent("a.txt", false, 500, 0)));
        assert!(!f.matches(&ent("dir", true, 0, 0)));
        let f = EntryFilter { after: Some(100), before: Some(200), ..Default::default() };
        assert!(f.matches(&ent("a", false, 0, 150)) && !f.matches(&ent("a", false, 0, 200)));
        assert!(!f.matches(&ent("a", false, 0, i64::MIN)));
        let f = EntryFilter { kind: Some(KindCat::Image), ..Default::default() };
        assert!(f.matches(&ent("x.JPG", false, 0, 0)) && !f.matches(&ent("x.rs", false, 0, 0)));
        let f = EntryFilter { kind: Some(KindCat::Code), ..Default::default() };
        assert!(f.matches(&ent("main.rs", false, 0, 0)));
        let f = EntryFilter { dirs_only: true, ..Default::default() };
        assert!(f.matches(&ent("d", true, 0, 0)) && !f.matches(&ent("f.txt", false, 0, 0)));
    }
}

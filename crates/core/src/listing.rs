use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// 一個檔案或資料夾項目。為了省記憶體只存完整路徑，名稱需要時再取。
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: Box<Path>,
    pub is_dir: bool,
    pub size: u64,
    /// unix 秒；未知為 i64::MIN
    pub modified: i64,
    pub hidden: bool,
}

impl Entry {
    pub fn name(&self) -> std::borrow::Cow<'_, str> {
        match self.path.file_name() {
            Some(n) => n.to_string_lossy(),
            None => self.path.to_string_lossy(),
        }
    }
    pub fn extension_lower(&self) -> String {
        if self.is_dir {
            return String::new();
        }
        self.path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    }
    pub fn from_path(path: PathBuf) -> Option<Entry> {
        let md = std::fs::symlink_metadata(&path).ok()?;
        Some(Self::from_meta(path, &md))
    }
    pub fn from_meta(path: PathBuf, md: &std::fs::Metadata) -> Entry {
        let mut is_dir = md.is_dir();
        if md.file_type().is_symlink() {
            is_dir = std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
        }
        let hidden = is_hidden(&path, md);
        Entry {
            is_dir,
            size: if is_dir { 0 } else { md.len() },
            modified: md.modified().map(crate::util::unix_secs).unwrap_or(i64::MIN),
            hidden,
            path: path.into_boxed_path(),
        }
    }
}

#[cfg(windows)]
fn is_hidden(_p: &Path, md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x2 != 0
}
#[cfg(not(windows))]
fn is_hidden(p: &Path, _md: &std::fs::Metadata) -> bool {
    p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(false)
}

pub enum ListMsg {
    Batch(Vec<Entry>),
    Done { elapsed: Duration, errors: usize },
    Error(String),
}

/// 串流列舉資料夾：每 `batch` 筆送出一次，讓 UI 可以邊讀邊顯示。
pub fn list_dir_stream(
    dir: &Path,
    cancel: &AtomicBool,
    batch: usize,
    mut sink: impl FnMut(ListMsg),
) {
    let t0 = Instant::now();
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            sink(ListMsg::Error(e.to_string()));
            return;
        }
    };
    let mut buf = Vec::with_capacity(batch.min(4096));
    let mut errors = 0;
    let mut first = true;
    for de in rd {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let de = match de {
            Ok(d) => d,
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        // Windows 上 DirEntry::metadata 直接取自 FindNextFile，不需額外系統呼叫
        match de.metadata() {
            Ok(md) => buf.push(Entry::from_meta(de.path(), &md)),
            Err(_) => errors += 1,
        }
        // 第一批小一點，讓畫面盡快出現
        let lim = if first { 512 } else { batch };
        if buf.len() >= lim {
            first = false;
            sink(ListMsg::Batch(std::mem::take(&mut buf)));
        }
    }
    if !buf.is_empty() {
        sink(ListMsg::Batch(buf));
    }
    sink(ListMsg::Done { elapsed: t0.elapsed(), errors });
}

/// 同步版本（測試與工具用）。
pub fn list_dir(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let cancel = AtomicBool::new(false);
    let mut out = Vec::new();
    let mut err = None;
    list_dir_stream(dir, &cancel, 8192, |m| match m {
        ListMsg::Batch(b) => out.extend(b),
        ListMsg::Error(e) => err = Some(e),
        ListMsg::Done { .. } => {}
    });
    match err {
        Some(e) => Err(std::io::Error::other(e)),
        None => Ok(out),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    Kind,
}

/// 依鍵排序，資料夾永遠在前。回傳排序後的索引（不搬動原始資料）。
pub fn sorted_indices(entries: &[Entry], key: SortKey, desc: bool, filter: &str, show_hidden: bool) -> Vec<u32> {
    let f = filter.to_lowercase();
    let mut idx: Vec<u32> = (0..entries.len() as u32)
        .filter(|&i| {
            let e = &entries[i as usize];
            (show_hidden || !e.hidden) && (f.is_empty() || e.name().to_lowercase().contains(&f))
        })
        .collect();
    use rayon::prelude::*;
    // 先算好排序鍵再平行排序（10 萬筆也只要幾十毫秒）
    match key {
        SortKey::Name => {
            let mut k: Vec<(bool, NatKey, u32)> =
                idx.par_iter().map(|&i| { let e = &entries[i as usize]; (!e.is_dir, NatKey(e.name().to_lowercase()), i) }).collect();
            k.par_sort_unstable();
            idx = k.into_iter().map(|x| x.2).collect();
        }
        SortKey::Size => idx.par_sort_unstable_by_key(|&i| {
            let e = &entries[i as usize];
            (!e.is_dir, e.size, i)
        }),
        SortKey::Modified => idx.par_sort_unstable_by_key(|&i| {
            let e = &entries[i as usize];
            (!e.is_dir, e.modified, i)
        }),
        SortKey::Kind => {
            let mut k: Vec<(bool, String, NatKey, u32)> = idx
                .par_iter()
                .map(|&i| { let e = &entries[i as usize]; (!e.is_dir, e.extension_lower(), NatKey(e.name().to_lowercase()), i) })
                .collect();
            k.par_sort_unstable();
            idx = k.into_iter().map(|x| x.3).collect();
        }
    }
    if desc {
        // 反轉但資料夾仍在前
        let split = idx.iter().position(|&i| !entries[i as usize].is_dir).unwrap_or(idx.len());
        idx[..split].reverse();
        idx[split..].reverse();
    }
    idx
}

#[derive(PartialEq, Eq)]
struct NatKey(String);
impl PartialOrd for NatKey {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for NatKey {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        crate::util::natural_cmp(&self.0, &o.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list_and_sort() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("b10.txt"), "xx").unwrap();
        std::fs::write(d.path().join("b2.txt"), "x").unwrap();
        std::fs::create_dir(d.path().join("中文資料夾")).unwrap();
        let v = list_dir(d.path()).unwrap();
        assert_eq!(v.len(), 3);
        let idx = sorted_indices(&v, SortKey::Name, false, "", true);
        let names: Vec<String> = idx.iter().map(|&i| v[i as usize].name().into_owned()).collect();
        assert_eq!(names, vec!["中文資料夾", "b2.txt", "b10.txt"]);
        let idx = sorted_indices(&v, SortKey::Size, true, "", true);
        assert_eq!(v[idx[1] as usize].name(), "b10.txt");
        let idx = sorted_indices(&v, SortKey::Name, false, "B1", true);
        assert_eq!(idx.len(), 1);
    }
}

//! 資料夾佔用空間分析：平行走訪一次，建立「資料夾 → 總大小」表，可即時往下鑽。
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct DirInfo {
    /// 遞迴總大小
    pub total: u64,
    /// 直接位於此資料夾的檔案大小
    pub direct: u64,
    pub files: u64,
    pub children: Vec<PathBuf>,
}

#[derive(Debug, Default)]
pub struct SpaceTree {
    pub root: PathBuf,
    pub dirs: HashMap<PathBuf, DirInfo>,
    pub elapsed: Duration,
    pub errors: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpaceRow {
    pub path: PathBuf,
    pub size: u64,
    pub files: u64,
    /// false 代表「此資料夾內的檔案」彙總列
    pub is_dir: bool,
}

#[derive(Default)]
pub struct SpaceProgress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
}

pub fn analyze(root: &Path, prog: &SpaceProgress, cancel: &AtomicBool) -> Option<SpaceTree> {
    let t0 = Instant::now();
    let shared: Mutex<(HashMap<PathBuf, DirInfo>, u64)> = Mutex::new((HashMap::new(), 0));
    let walker = ignore::WalkBuilder::new(root).standard_filters(false).hidden(false).follow_links(false).build_parallel();
    walker.run(|| {
        struct Acc<'a> {
            dirs: HashMap<PathBuf, DirInfo>,
            errors: u64,
            out: &'a Mutex<(HashMap<PathBuf, DirInfo>, u64)>,
        }
        impl Drop for Acc<'_> {
            fn drop(&mut self) {
                let mut g = self.out.lock().unwrap();
                g.1 += self.errors;
                for (k, v) in self.dirs.drain() {
                    let e = g.0.entry(k).or_default();
                    e.direct += v.direct;
                    e.files += v.files;
                    e.children.extend(v.children);
                }
            }
        }
        let mut acc = Acc { dirs: HashMap::new(), errors: 0, out: &shared };
        Box::new(move |r| {
            if cancel.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            let de = match r {
                Ok(d) => d,
                Err(_) => {
                    acc.errors += 1;
                    return ignore::WalkState::Continue;
                }
            };
            let ft = match de.file_type() {
                Some(f) => f,
                None => return ignore::WalkState::Continue,
            };
            let path = de.path();
            if ft.is_dir() {
                acc.dirs.entry(path.to_path_buf()).or_default();
                if de.depth() > 0 {
                    if let Some(p) = path.parent() {
                        acc.dirs.entry(p.to_path_buf()).or_default().children.push(path.to_path_buf());
                    }
                }
            } else if let Ok(md) = de.metadata() {
                let len = md.len();
                prog.files.fetch_add(1, Ordering::Relaxed);
                prog.bytes.fetch_add(len, Ordering::Relaxed);
                if let Some(p) = path.parent() {
                    let e = acc.dirs.entry(p.to_path_buf()).or_default();
                    e.direct += len;
                    e.files += 1;
                }
            } else {
                acc.errors += 1;
            }
            ignore::WalkState::Continue
        })
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (mut dirs, errors) = shared.into_inner().unwrap();
    dirs.entry(root.to_path_buf()).or_default();
    // 由深到淺彙總
    let mut order: Vec<PathBuf> = dirs.keys().cloned().collect();
    order.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for p in order {
        let (total, files) = {
            let d = &dirs[&p];
            let mut t = d.direct;
            let mut f = d.files;
            for c in &d.children {
                if let Some(ci) = dirs.get(c) {
                    t += ci.total;
                    f += ci.files_total_hint();
                }
            }
            (t, f)
        };
        let d = dirs.get_mut(&p).unwrap();
        d.total = total;
        d.files = files;
    }
    Some(SpaceTree { root: root.to_path_buf(), dirs, elapsed: t0.elapsed(), errors })
}

impl DirInfo {
    // 彙總後 files 代表遞迴檔案數
    fn files_total_hint(&self) -> u64 {
        self.files
    }
}

impl SpaceTree {
    pub fn total(&self, p: &Path) -> u64 {
        self.dirs.get(p).map(|d| d.total).unwrap_or(0)
    }
    /// 某資料夾的子項目，依大小遞減（含一列「此資料夾內的檔案」）。
    pub fn rows(&self, p: &Path) -> Vec<SpaceRow> {
        let Some(d) = self.dirs.get(p) else { return vec![] };
        let mut v: Vec<SpaceRow> = d
            .children
            .iter()
            .map(|c| {
                let ci = self.dirs.get(c).cloned().unwrap_or_default();
                SpaceRow { path: c.clone(), size: ci.total, files: ci.files, is_dir: true }
            })
            .collect();
        let child_files: u64 = v.iter().map(|r| r.files).sum();
        if d.direct > 0 || d.files > child_files {
            v.push(SpaceRow { path: p.to_path_buf(), size: d.direct, files: d.files - child_files, is_dir: false });
        }
        v.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_aggregate_and_drill() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("影片/2024")).unwrap();
        std::fs::create_dir_all(r.join("docs")).unwrap();
        std::fs::create_dir_all(r.join("empty")).unwrap();
        std::fs::write(r.join("影片/2024/a.mp4"), vec![0u8; 5000]).unwrap();
        std::fs::write(r.join("影片/b.mp4"), vec![0u8; 1000]).unwrap();
        std::fs::write(r.join("docs/x.txt"), vec![0u8; 300]).unwrap();
        std::fs::write(r.join("root.bin"), vec![0u8; 42]).unwrap();
        let t = analyze(r, &SpaceProgress::default(), &AtomicBool::new(false)).unwrap();
        assert_eq!(t.total(r), 6342);
        assert_eq!(t.total(&r.join("影片")), 6000);
        let rows = t.rows(r);
        assert_eq!(rows[0].path, r.join("影片"));
        assert_eq!(rows[0].files, 2);
        assert_eq!(rows[1].size, 300);
        assert!(rows.iter().any(|x| !x.is_dir && x.size == 42 && x.files == 1));
        assert!(rows.iter().any(|x| x.path == r.join("empty") && x.size == 0));
        let sub = t.rows(&r.join("影片"));
        assert_eq!(sub[0].size, 5000);
        assert_eq!(sub[1].size, 1000);
        assert!(!sub[1].is_dir);
    }
}

//! 選用的檔名索引（不需要系統管理員權限）：平行走訪一次把所有路徑存成緊湊格式，
//! 之後搜尋直接在記憶體內平行比對，並可存檔到 %LOCALAPPDATA%\fastfm。
use crate::search::Matcher;
use rayon::prelude::*;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct FileIndex {
    pub root: PathBuf,
    /// 所有路徑以 '\n' 串接
    data: String,
    /// 每條路徑的 (起點, 檔名起點, 終點)
    spans: Vec<(u32, u32, u32)>,
    pub built_in: Duration,
}

impl FileIndex {
    pub fn len(&self) -> usize {
        self.spans.len()
    }
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
    pub fn memory_bytes(&self) -> usize {
        self.data.capacity() + self.spans.capacity() * 12
    }

    fn from_paths(root: PathBuf, paths: Vec<String>, built_in: Duration) -> Result<FileIndex, String> {
        let total: usize = paths.iter().map(|p| p.len() + 1).sum();
        if total > u32::MAX as usize {
            return Err("索引過大".into());
        }
        let mut data = String::with_capacity(total);
        let mut spans = Vec::with_capacity(paths.len());
        for p in paths {
            let s = data.len();
            let name_off = p.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
            data.push_str(&p);
            spans.push((s as u32, (s + name_off) as u32, data.len() as u32));
            data.push('\n');
        }
        Ok(FileIndex { root, data, spans, built_in })
    }

    pub fn build(root: &Path, counter: &AtomicU64, cancel: &AtomicBool) -> Result<FileIndex, String> {
        let t0 = Instant::now();
        let all: Mutex<Vec<String>> = Mutex::new(Vec::new());
        ignore::WalkBuilder::new(root).standard_filters(false).hidden(false).follow_links(false).build_parallel().run(|| {
            struct L<'a>(Vec<String>, &'a Mutex<Vec<String>>);
            impl Drop for L<'_> {
                fn drop(&mut self) {
                    self.1.lock().unwrap().append(&mut self.0);
                }
            }
            let mut l = L(Vec::new(), &all);
            Box::new(move |r| {
                if cancel.load(Ordering::Relaxed) {
                    return ignore::WalkState::Quit;
                }
                if let Ok(de) = r {
                    if de.depth() > 0 {
                        l.0.push(de.path().to_string_lossy().into_owned());
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                }
                ignore::WalkState::Continue
            })
        });
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消".into());
        }
        let mut v = all.into_inner().unwrap();
        v.par_sort_unstable();
        Self::from_paths(root.to_path_buf(), v, t0.elapsed())
    }

    pub fn search(&self, m: &Matcher, limit: usize) -> Vec<PathBuf> {
        let hits: Vec<u32> = self
            .spans
            .par_iter()
            .enumerate()
            .filter(|(_, &(_, n, e))| m.is_match(&self.data[n as usize..e as usize]))
            .map(|(i, _)| i as u32)
            .collect();
        hits.into_iter()
            .take(limit)
            .map(|i| {
                let (s, _, e) = self.spans[i as usize];
                PathBuf::from(&self.data[s as usize..e as usize])
            })
            .collect()
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(p) = file.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = file.with_extension("tmp");
        {
            let mut w = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            writeln!(w, "FASTFM-INDEX-1")?;
            writeln!(w, "{}", self.root.to_string_lossy())?;
            w.write_all(self.data.as_bytes())?;
            w.flush()?;
        }
        std::fs::rename(tmp, file)
    }

    pub fn load(file: &Path) -> Result<FileIndex, String> {
        let t0 = Instant::now();
        let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
        let mut lines = std::io::BufReader::new(f).lines();
        if lines.next().and_then(|l| l.ok()).as_deref() != Some("FASTFM-INDEX-1") {
            return Err("索引檔格式錯誤".into());
        }
        let root = PathBuf::from(lines.next().and_then(|l| l.ok()).ok_or("索引檔缺少根目錄")?);
        let paths: Vec<String> = lines.map_while(Result::ok).filter(|l| !l.is_empty()).collect();
        Self::from_paths(root, paths, t0.elapsed())
    }

    /// 索引檔預設位置。
    pub fn default_file(root: &Path) -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let key = xxhash_rust::xxh3::xxh3_64(root.to_string_lossy().to_lowercase().as_bytes());
        base.join("fastfm").join(format!("index-{:016x}.txt", key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{MatchMode, SearchQuery};
    #[test]
    fn build_search_save_load() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("專案/src")).unwrap();
        std::fs::write(r.join("專案/src/main.rs"), "").unwrap();
        std::fs::write(r.join("專案/README.md"), "").unwrap();
        for i in 0..500 {
            std::fs::write(r.join(format!("f{}.log", i)), "").unwrap();
        }
        let c = AtomicU64::new(0);
        let idx = FileIndex::build(r, &c, &AtomicBool::new(false)).unwrap();
        assert_eq!(idx.len(), 504);
        let m = Matcher::new(&SearchQuery { pattern: "main".into(), mode: MatchMode::Substring, case_sensitive: false }).unwrap();
        let hits = idx.search(&m, 100);
        assert_eq!(hits, vec![r.join("專案/src/main.rs")]);
        // 只比對檔名，不比對目錄名
        let m2 = Matcher::new(&SearchQuery { pattern: "src".into(), mode: MatchMode::Substring, case_sensitive: false }).unwrap();
        assert_eq!(idx.search(&m2, 100).len(), 1);
        let f = r.join("idx/i.txt");
        idx.save(&f).unwrap();
        let l = FileIndex::load(&f).unwrap();
        assert_eq!(l.len(), 504);
        assert_eq!(l.root, r);
        assert_eq!(l.search(&m, 10).len(), 1);
        let m3 = Matcher::new(&SearchQuery { pattern: "*.log".into(), mode: MatchMode::Substring, case_sensitive: false }).unwrap();
        assert_eq!(l.search(&m3, 10).len(), 10);
    }
}

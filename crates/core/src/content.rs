//! 檔案內容搜尋：平行走訪、可取消、略過大檔與二進位檔，支援 Big5 等非 UTF-8 文字檔。
use crate::filter::EntryFilter;
use crate::listing::Entry;
use crate::search::SearchStats;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ContentQuery {
    pub needle: String,
    pub case_sensitive: bool,
    /// 超過這個大小的檔案略過
    pub max_file_size: u64,
}

impl ContentQuery {
    pub fn new(needle: &str) -> Self {
        ContentQuery { needle: needle.to_string(), case_sensitive: false, max_file_size: 32 * 1024 * 1024 }
    }
}

struct Needle {
    bytes_re: regex::bytes::Regex,
    str_re: regex::Regex,
}

impl Needle {
    fn new(q: &ContentQuery) -> Result<Needle, String> {
        let esc = regex::escape(q.needle.trim());
        if esc.is_empty() {
            return Err("請輸入要搜尋的內容".into());
        }
        let bytes_re = regex::bytes::RegexBuilder::new(&esc)
            .case_insensitive(!q.case_sensitive)
            .unicode(true)
            .build()
            .map_err(|e| e.to_string())?;
        let str_re = regex::RegexBuilder::new(&esc)
            .case_insensitive(!q.case_sensitive)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Needle { bytes_re, str_re })
    }
    /// 檔案內容是否包含關鍵字；二進位檔回 false。
    fn file_matches(&self, data: &[u8]) -> bool {
        if crate::encoding::looks_binary(data) {
            return false;
        }
        if self.bytes_re.is_match(data) {
            return true;
        }
        if crate::encoding::is_utf8_prefix(data) {
            return false;
        }
        let (s, _) = crate::encoding::decode(data);
        self.str_re.is_match(&s)
    }
}

/// 單一檔案是否含有關鍵字（給測試與預覽用）。
pub fn file_contains(path: &Path, q: &ContentQuery) -> Result<bool, String> {
    let n = Needle::new(q)?;
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > q.max_file_size {
        return Ok(false);
    }
    let data = read_capped(path, q.max_file_size).ok_or("無法讀取")?;
    Ok(n.file_matches(&data))
}

fn read_capped(path: &Path, max: u64) -> Option<Vec<u8>> {
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf).ok()?;
    Some(buf)
}

pub fn content_search_stream(
    root: &Path,
    q: &ContentQuery,
    filter: &EntryFilter,
    cancel: &AtomicBool,
    max_results: u64,
    sink: &(dyn Fn(Vec<Entry>) + Sync),
) -> Result<SearchStats, String> {
    let needle = Needle::new(q)?;
    let t0 = Instant::now();
    let scanned = AtomicU64::new(0);
    let matched = AtomicU64::new(0);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .hidden(false)
        .follow_links(false)
        .threads(threads)
        .build_parallel();
    let pending: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let last_flush = Mutex::new(Instant::now());
    walker.run(|| {
        let needle = &needle;
        let scanned = &scanned;
        let matched = &matched;
        let pending = &pending;
        let last_flush = &last_flush;
        Box::new(move |res| {
            if cancel.load(Ordering::Relaxed) || matched.load(Ordering::Relaxed) >= max_results {
                return ignore::WalkState::Quit;
            }
            let de = match res {
                Ok(d) => d,
                Err(_) => return ignore::WalkState::Continue,
            };
            if !de.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return ignore::WalkState::Continue;
            }
            let md = match de.metadata() {
                Ok(m) => m,
                Err(_) => return ignore::WalkState::Continue,
            };
            if md.len() > q.max_file_size || md.len() == 0 {
                return ignore::WalkState::Continue;
            }
            let e = Entry::from_meta(de.path().to_path_buf(), &md);
            if !filter.matches(&e) {
                return ignore::WalkState::Continue;
            }
            scanned.fetch_add(1, Ordering::Relaxed);
            // 先讀前 8KB 判斷是否二進位，避免把整個大型二進位檔讀進來
            let mut f = match std::fs::File::open(de.path()) {
                Ok(f) => f,
                Err(_) => return ignore::WalkState::Continue,
            };
            let mut head = vec![0u8; 8192.min(md.len() as usize)];
            if f.read_exact(&mut head).is_err() || crate::encoding::looks_binary(&head) {
                return ignore::WalkState::Continue;
            }
            let mut data = head;
            if f.take(q.max_file_size).read_to_end(&mut data).is_err() {
                return ignore::WalkState::Continue;
            }
            if cancel.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            if needle.file_matches(&data) {
                matched.fetch_add(1, Ordering::Relaxed);
                let mut p = pending.lock().unwrap();
                p.push(e);
                let mut lf = last_flush.lock().unwrap();
                if lf.elapsed() > Duration::from_millis(80) {
                    *lf = Instant::now();
                    sink(std::mem::take(&mut *p));
                }
            }
            ignore::WalkState::Continue
        })
    });
    let rest = std::mem::take(&mut *pending.lock().unwrap());
    if !rest.is_empty() {
        sink(rest);
    }
    Ok(SearchStats {
        scanned: scanned.load(Ordering::Relaxed),
        matched: matched.load(Ordering::Relaxed),
        elapsed: t0.elapsed(),
    })
}

/// 用索引列出的檔案清單做內容搜尋（不用再逐層走訪）。
pub fn content_search_entries(
    ents: Vec<Entry>,
    q: &ContentQuery,
    cancel: &AtomicBool,
    max_results: u64,
    sink: &(dyn Fn(Vec<Entry>) + Sync),
) -> Result<SearchStats, String> {
    use rayon::prelude::*;
    let needle = Needle::new(q)?;
    let t0 = Instant::now();
    let scanned = AtomicU64::new(0);
    let matched = AtomicU64::new(0);
    let pending: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let last_flush = Mutex::new(Instant::now());
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let run = || {
        ents.into_par_iter().for_each(|e| {
            if cancel.load(Ordering::Relaxed) || matched.load(Ordering::Relaxed) >= max_results {
                return;
            }
            if e.is_dir || e.size == 0 || e.size > q.max_file_size {
                return;
            }
            scanned.fetch_add(1, Ordering::Relaxed);
            let Ok(mut f) = std::fs::File::open(&e.path) else { return };
            let mut head = vec![0u8; 8192.min(e.size as usize)];
            if f.read_exact(&mut head).is_err() || crate::encoding::looks_binary(&head) {
                return;
            }
            let mut data = head;
            if f.take(q.max_file_size).read_to_end(&mut data).is_err() {
                return;
            }
            if needle.file_matches(&data) {
                matched.fetch_add(1, Ordering::Relaxed);
                let mut p = pending.lock().unwrap();
                p.push(e);
                let mut lf = last_flush.lock().unwrap();
                if lf.elapsed() > Duration::from_millis(80) {
                    *lf = Instant::now();
                    sink(std::mem::take(&mut *p));
                }
            }
        })
    };
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(run),
        Err(_) => run(),
    }
    let rest = std::mem::take(&mut *pending.lock().unwrap());
    if !rest.is_empty() {
        sink(rest);
    }
    Ok(SearchStats { scanned: scanned.load(Ordering::Relaxed), matched: matched.load(Ordering::Relaxed), elapsed: t0.elapsed() })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(root: &Path, needle: &str, f: &EntryFilter, cancel: bool) -> Vec<String> {
        let out = Mutex::new(Vec::new());
        let c = AtomicBool::new(cancel);
        content_search_stream(root, &ContentQuery::new(needle), f, &c, u64::MAX, &|b: Vec<Entry>| {
            out.lock().unwrap().extend(b.into_iter().map(|e| e.name().into_owned()))
        })
        .unwrap();
        let mut v = out.into_inner().unwrap();
        v.sort();
        v
    }
    #[test]
    fn content_search_with_index_file_list() {
        use crate::fsindex::Index;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("sub")).unwrap();
        std::fs::write(r.join("sub/a.txt"), "會議記錄：吳先生 hello").unwrap();
        std::fs::write(r.join("b.md"), "nothing here").unwrap();
        std::fs::write(r.join("c.rs"), "fn hello() {}").unwrap();
        let (k, c) = (AtomicBool::new(false), AtomicU64::new(0));
        let opts = crate::walk::WalkOpts { excludes: &[], cancel: &k, counter: &c, threads: 2, meta: true };
        let idx = Index::build(&[r.to_path_buf()], &opts, &|_| {});
        let run = |needle: &str, f: &EntryFilter| -> Vec<String> {
            let files = idx.list_files(Some(r), f, 1000, &k).unwrap().ents;
            let out = Mutex::new(Vec::new());
            content_search_entries(files, &ContentQuery::new(needle), &k, 100, &|b: Vec<Entry>| out.lock().unwrap().extend(b.into_iter().map(|e| e.name().into_owned()))).unwrap();
            let mut v = out.into_inner().unwrap();
            v.sort();
            v
        };
        assert_eq!(run("HELLO", &EntryFilter::default()), vec!["a.txt", "c.rs"]);
        assert_eq!(run("吳先生", &EntryFilter::default()), vec!["a.txt"]);
        let f = EntryFilter { kind: Some(crate::filter::KindCat::Code), ..Default::default() };
        assert_eq!(run("hello", &f), vec!["c.rs"]);
    }

    #[test]
    fn content_search() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("sub/deep")).unwrap();
        std::fs::write(r.join("a.txt"), "Hello World\nsecond line").unwrap();
        std::fs::write(r.join("sub/b.rs"), "fn main() { println!(\"hello\"); }").unwrap();
        std::fs::write(r.join("sub/deep/c.md"), "nothing here").unwrap();
        let (big5, _, _) = encoding_rs::BIG5.encode("這是台電的報告內容");
        std::fs::write(r.join("sub/big5.txt"), &*big5).unwrap();
        let mut bin = vec![0u8, 1, 2, 3, 0, 0];
        bin.extend_from_slice(b"hello inside binary");
        std::fs::write(r.join("prog.exe"), bin).unwrap();
        let mut u16 = vec![0xFF, 0xFE];
        u16.extend("utf16 hello 報告".encode_utf16().flat_map(|c| c.to_le_bytes()));
        std::fs::write(r.join("w.txt"), u16).unwrap();
        // 大量無關檔案
        for i in 0..500 {
            std::fs::write(r.join(format!("sub/deep/n{}.txt", i)), "lorem ipsum").unwrap();
        }
        let none = EntryFilter::default();
        assert_eq!(run(r, "hello", &none, false), vec!["a.txt", "b.rs", "w.txt"]);
        assert_eq!(run(r, "報告", &none, false), vec!["big5.txt", "w.txt"]);
        let code = EntryFilter { kind: Some(crate::filter::KindCat::Code), ..Default::default() };
        assert_eq!(run(r, "hello", &code, false), vec!["b.rs"]);
        // 已取消：沒有結果
        assert!(run(r, "hello", &none, true).is_empty());
        // 大小上限
        let q = ContentQuery { max_file_size: 5, ..ContentQuery::new("hello") };
        assert!(!file_contains(&r.join("a.txt"), &q).unwrap());
        assert!(file_contains(&r.join("a.txt"), &ContentQuery::new("WORLD")).unwrap());
        assert!(Needle::new(&ContentQuery::new("  ")).is_err());
    }
    #[test]
    fn filtered_name_search() {
        use crate::search::*;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("photos")).unwrap();
        std::fs::write(r.join("photos/p1.jpg"), vec![0u8; 2000]).unwrap();
        std::fs::write(r.join("photos/p2.png"), vec![0u8; 10]).unwrap();
        std::fs::write(r.join("doc.txt"), "x").unwrap();
        let q = SearchQuery { pattern: String::new(), mode: MatchMode::Substring, case_sensitive: false };
        let go = |f: EntryFilter| {
            let out = Mutex::new(Vec::new());
            search_stream_filtered(r, &q, &f, &AtomicBool::new(false), u64::MAX, &|b: Vec<Entry>| {
                out.lock().unwrap().extend(b.into_iter().map(|e| e.name().into_owned()))
            })
            .unwrap();
            let mut v = out.into_inner().unwrap();
            v.sort();
            v
        };
        assert_eq!(go(EntryFilter { dirs_only: true, ..Default::default() }), vec!["photos"]);
        assert_eq!(
            go(EntryFilter { kind: Some(crate::filter::KindCat::Image), ..Default::default() }),
            vec!["p1.jpg", "p2.png"]
        );
        assert_eq!(go(EntryFilter { min_size: Some(1000), ..Default::default() }), vec!["p1.jpg"]);
    }
}

use crate::filter::EntryFilter;
use crate::listing::Entry;
use regex::{Regex, RegexBuilder};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MatchMode {
    /// 名稱包含（可含 * ? 萬用字元）
    Substring,
    Regex,
}

#[derive(Clone, Debug)]
pub struct SearchQuery {
    pub pattern: String,
    pub mode: MatchMode,
    pub case_sensitive: bool,
}

pub enum Matcher {
    All,
    Lower(String),
    Exact(String),
    Re(Regex),
}

impl Matcher {
    pub fn new(q: &SearchQuery) -> Result<Matcher, String> {
        let p = q.pattern.trim();
        if p.is_empty() {
            return Ok(Matcher::All);
        }
        match q.mode {
            MatchMode::Regex => RegexBuilder::new(p)
                .case_insensitive(!q.case_sensitive)
                .build()
                .map(Matcher::Re)
                .map_err(|e| e.to_string()),
            MatchMode::Substring => {
                if p.contains('*') || p.contains('?') {
                    // 萬用字元：完整比對檔名
                    let mut re = String::from("^");
                    for c in p.chars() {
                        match c {
                            '*' => re.push_str(".*"),
                            '?' => re.push('.'),
                            c => re.push_str(&regex::escape(&c.to_string())),
                        }
                    }
                    re.push('$');
                    RegexBuilder::new(&re)
                        .case_insensitive(!q.case_sensitive)
                        .build()
                        .map(Matcher::Re)
                        .map_err(|e| e.to_string())
                } else if q.case_sensitive {
                    Ok(Matcher::Exact(p.to_string()))
                } else {
                    Ok(Matcher::Lower(p.to_lowercase()))
                }
            }
        }
    }
    #[inline]
    pub fn is_match(&self, name: &str) -> bool {
        match self {
            Matcher::All => true,
            Matcher::Exact(s) => name.contains(s.as_str()),
            Matcher::Lower(s) => {
                if name.is_ascii() && s.is_ascii() {
                    contains_ascii_ci(name.as_bytes(), s.as_bytes())
                } else {
                    name.to_lowercase().contains(s.as_str())
                }
            }
            Matcher::Re(r) => r.is_match(name),
        }
    }
}

fn contains_ascii_ci(h: &[u8], n: &[u8]) -> bool {
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

#[derive(Debug, Default)]
pub struct SearchStats {
    pub scanned: u64,
    pub matched: u64,
    pub elapsed: Duration,
}

/// 平行遞迴搜尋 root 底下名稱符合的項目，結果分批串流送到 sink。
pub fn search_stream(
    root: &Path,
    q: &SearchQuery,
    cancel: &AtomicBool,
    max_results: u64,
    sink: &(dyn Fn(Vec<Entry>) + Sync),
) -> Result<SearchStats, String> {
    search_stream_filtered(root, q, &EntryFilter::default(), cancel, max_results, sink)
}

/// 同 search_stream，另外套用大小／日期／類型／只要資料夾篩選。
/// 使用 walk::par_walk（Windows 上 FindFirstFileExW 大批次取回，名稱、大小、日期一次拿到，不再逐檔 stat）。
pub fn search_stream_filtered(
    root: &Path,
    q: &SearchQuery,
    filter: &EntryFilter,
    cancel: &AtomicBool,
    max_results: u64,
    sink: &(dyn Fn(Vec<Entry>) + Sync),
) -> Result<SearchStats, String> {
    let matcher = Matcher::new(q)?;
    let t0 = Instant::now();
    let scanned = AtomicU64::new(0);
    let matched = AtomicU64::new(0);
    // 使用者取消或結果已滿時停止走訪（每列舉完一個資料夾檢查一次）
    let any = AtomicBool::new(cancel.load(Ordering::Relaxed));
    let pending: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let last_flush = Mutex::new(Instant::now());
    // 只有篩選大小／日期時才需要每筆的中繼資料；Windows 上本來就免費
    let need_meta = filter.min_size.is_some() || filter.max_size.is_some() || filter.after.is_some() || filter.before.is_some();
    let opts = crate::walk::WalkOpts { excludes: &[], cancel: &any, counter: &scanned, threads: crate::walk::WalkOpts::default_threads(), meta: need_meta || cfg!(windows) };
    let lazy_meta = !opts.meta;
    crate::walk::par_walk(root, &opts, |dir, _, ents, _| {
        if cancel.load(Ordering::Relaxed) {
            any.store(true, Ordering::Relaxed);
            return;
        }
        let mut local = Vec::new();
        for e in ents {
            if matcher.is_match(&e.name) && !filter.quick_reject(e.is_dir) && filter.matches_parts(&e.name, e.is_dir, e.size, e.mtime) {
                let p = dir.join(&e.name);
                if lazy_meta {
                    // 只對符合的項目補 stat
                    if let Some(en) = Entry::from_path(p) {
                        local.push(en);
                    }
                } else {
                    local.push(Entry { path: p.into_boxed_path(), is_dir: e.is_dir, size: e.size, modified: e.mtime, hidden: e.hidden });
                }
            }
        }
        if local.is_empty() {
            return;
        }
        let m = matched.fetch_add(local.len() as u64, Ordering::Relaxed) + local.len() as u64;
        if m >= max_results {
            any.store(true, Ordering::Relaxed);
        }
        let mut p = pending.lock().unwrap();
        p.append(&mut local);
        let mut lf = last_flush.lock().unwrap();
        if lf.elapsed() > Duration::from_millis(60) {
            *lf = Instant::now();
            sink(std::mem::take(&mut *p));
        }
    });
    let rest = std::mem::take(&mut *pending.lock().unwrap());
    if !rest.is_empty() {
        sink(rest);
    }
    Ok(SearchStats { scanned: scanned.load(Ordering::Relaxed), matched: matched.load(Ordering::Relaxed), elapsed: t0.elapsed() })
}

/// 舊版（ignore 走訪 + 逐檔 metadata），只留給效能比較。
#[doc(hidden)]
pub fn search_stream_legacy(
    root: &Path,
    q: &SearchQuery,
    filter: &EntryFilter,
    cancel: &AtomicBool,
    max_results: u64,
    sink: &(dyn Fn(Vec<Entry>) + Sync),
) -> Result<SearchStats, String> {
    let matcher = Matcher::new(q)?;
    let filtered = !filter.is_empty();
    let t0 = Instant::now();
    let scanned = AtomicU64::new(0);
    let matched = AtomicU64::new(0);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(12);
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .hidden(false)
        .follow_links(false)
        .threads(threads)
        .build_parallel();
    let pending: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let last_flush = Mutex::new(Instant::now());
    walker.run(|| {
        let matcher = &matcher;
        let scanned = &scanned;
        let matched = &matched;
        let pending = &pending;
        let last_flush = &last_flush;
        let mut local = Local { buf: Vec::new(), pending };
        Box::new(move |res| {
            if cancel.load(Ordering::Relaxed) || matched.load(Ordering::Relaxed) >= max_results {
                return ignore::WalkState::Quit;
            }
            let de = match res {
                Ok(d) => d,
                Err(_) => return ignore::WalkState::Continue,
            };
            if de.depth() == 0 {
                return ignore::WalkState::Continue;
            }
            scanned.fetch_add(1, Ordering::Relaxed);
            let name = de.file_name().to_string_lossy();
            let quick_ok = !filtered
                || !de.file_type().map(|t| filter.quick_reject(t.is_dir())).unwrap_or(false);
            if quick_ok && matcher.is_match(&name) {
                if let Ok(md) = de.metadata() {
                    let e = Entry::from_meta(de.path().to_path_buf(), &md);
                    if !filtered || filter.matches(&e) {
                        local.buf.push(e);
                        matched.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            if local.buf.len() >= 256 {
                let mut p = pending.lock().unwrap();
                p.append(&mut local.buf);
                let mut lf = last_flush.lock().unwrap();
                if lf.elapsed() > Duration::from_millis(60) {
                    *lf = Instant::now();
                    sink(std::mem::take(&mut *p));
                }
            }
            ignore::WalkState::Continue
        })
    });
    // 各執行緒剩下的 local.buf 已在閉包 drop 時併入 pending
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

/// 執行緒結束時把剩餘結果併回共用緩衝區。
struct Local<'a> {
    buf: Vec<Entry>,
    pending: &'a Mutex<Vec<Entry>>,
}
impl Drop for Local<'_> {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            if let Ok(mut p) = self.pending.lock() {
                p.append(&mut self.buf);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    fn run(root: &Path, p: &str, mode: MatchMode) -> Vec<String> {
        let out = Mutex::new(Vec::new());
        let c = AtomicBool::new(false);
        let q = SearchQuery { pattern: p.into(), mode, case_sensitive: false };
        let st = search_stream(root, &q, &c, u64::MAX, &|b: Vec<Entry>| {
            out.lock().unwrap().extend(b.into_iter().map(|e| e.name().into_owned()))
        })
        .unwrap();
        let mut v = out.into_inner().unwrap();
        v.sort();
        assert_eq!(st.matched as usize, v.len());
        v
    }
    #[test]
    fn search_all_modes() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("a/b/c")).unwrap();
        for (i, p) in ["a/Report.TXT", "a/b/report2.md", "a/b/c/照片_報告.jpg", "x.rs"].iter().enumerate() {
            std::fs::write(r.join(p), vec![0u8; i]).unwrap();
        }
        // 大量檔案確認不會漏（跨批次與執行緒）
        for i in 0..2000 {
            std::fs::write(r.join(format!("a/b/c/f{}.dat", i)), "").unwrap();
        }
        assert_eq!(run(r, "report", MatchMode::Substring), vec!["Report.TXT", "report2.md"]);
        assert_eq!(run(r, "報告", MatchMode::Substring), vec!["照片_報告.jpg"]);
        assert_eq!(run(r, "*.rs", MatchMode::Substring), vec!["x.rs"]);
        assert_eq!(run(r, r"^report\d", MatchMode::Regex), vec!["report2.md"]);
        assert_eq!(run(r, ".dat", MatchMode::Substring).len(), 2000);
        assert_eq!(run(r, "", MatchMode::Substring).len(), 2000 + 4 + 3);
    }
}

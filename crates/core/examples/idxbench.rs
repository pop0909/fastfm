//! 索引效能量測：cargo run --release --example idxbench -- <根目錄> [索引檔]
use fastfm_core::filter::EntryFilter;
use fastfm_core::fsindex::Index;
use fastfm_core::search::{search_stream_filtered, search_stream_legacy, MatchMode, SearchQuery};
use fastfm_core::walk::WalkOpts;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Instant;

fn rss_mb() -> f64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        return c.WorkingSetSize as f64 / 1048576.0;
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        s.lines().find(|l| l.starts_with("VmRSS")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
    }
}

fn q(p: &str, re: bool) -> SearchQuery {
    SearchQuery { pattern: p.into(), mode: if re { MatchMode::Regex } else { MatchMode::Substring }, case_sensitive: false }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(&a[1]);
    let file = a.get(2).map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("idxbench.idx"));
    let skip_scan = std::env::var_os("NOSCAN").is_some();
    let k = AtomicBool::new(false);
    println!("rss_start_mb={:.1}", rss_mb());
    if !skip_scan {
        for round in 0..2 {
            let t = Instant::now();
            let st = search_stream_legacy(&root, &q("吳", false), &EntryFilter::default(), &k, u64::MAX, &|_| {}).unwrap();
            println!("scan_old round={} ms={:.0} scanned={} found={}", round, t.elapsed().as_secs_f64() * 1e3, st.scanned, st.matched);
            let t = Instant::now();
            let st = search_stream_filtered(&root, &q("吳", false), &EntryFilter::default(), &k, u64::MAX, &|_| {}).unwrap();
            println!("scan_new round={} ms={:.0} scanned={} found={}", round, t.elapsed().as_secs_f64() * 1e3, st.scanned, st.matched);
        }
    }
    let r0 = rss_mb();
    let c = AtomicU64::new(0);
    let opts = WalkOpts { excludes: &[], cancel: &k, counter: &c, threads: WalkOpts::default_threads(), meta: true };
    let t = Instant::now();
    let idx = Index::build(&[root.clone()], &opts, &|_| {});
    let build_ms = t.elapsed().as_secs_f64() * 1e3;
    println!("build ms={:.0} items={} mem_mb={:.1} rss_delta_mb={:.1}", build_ms, idx.len(), idx.memory_bytes() as f64 / 1048576.0, rss_mb() - r0);
    let t = Instant::now();
    let bytes = idx.save(&file).unwrap();
    println!("save ms={:.0} file_mb={:.1}", t.elapsed().as_secs_f64() * 1e3, bytes as f64 / 1048576.0);
    drop(idx);
    let r1 = rss_mb();
    let t = Instant::now();
    let idx = Index::load(&file).unwrap();
    println!("load ms={:.0} items={} mem_mb={:.1} rss_after_load_mb={:.1} (before {:.1})", t.elapsed().as_secs_f64() * 1e3, idx.len(), idx.memory_bytes() as f64 / 1048576.0, rss_mb(), r1);
    let scope = root.join("top3");
    let cases: Vec<(&str, SearchQuery, Option<&std::path::Path>, EntryFilter)> = vec![
        ("吳", q("吳", false), None, EntryFilter::default()),
        ("report", q("report", false), None, EntryFilter::default()),
        ("REPORT_12", q("REPORT_12", false), None, EntryFilter::default()),
        ("照片", q("照片", false), None, EntryFilter::default()),
        ("*.mp3", q("*.mp3", false), None, EntryFilter::default()),
        ("img_*5.png", q("img_*5.png", false), None, EntryFilter::default()),
        ("regex ^Song \\d+7\\.mp3$", q(r"^Song \d+7\.mp3$", true), None, EntryFilter::default()),
        ("e (many)", q("e", false), None, EntryFilter::default()),
        ("report in top3", q("report", false), Some(scope.as_path()), EntryFilter::default()),
        ("kind=image", q("", false), None, EntryFilter { kind: Some(fastfm_core::filter::KindCat::Image), ..Default::default() }),
    ];
    for (name, qq, sc, f) in &cases {
        let mut ts = vec![];
        let mut out = None;
        for _ in 0..5 {
            let t = Instant::now();
            let r = idx.search(qq, *sc, f, 100_000, &k).unwrap();
            ts.push(t.elapsed().as_secs_f64() * 1e3);
            out = Some((r.total, r.ents.len()));
        }
        ts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (total, shown) = out.unwrap();
        println!("search {:<26} median_ms={:.1} min_ms={:.1} total={} materialized={}", name, ts[2], ts[0], total, shown);
    }
    println!("rss_end_mb={:.1}", rss_mb());
}

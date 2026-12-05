//! 效能量測：bench <平面資料夾> <樹狀資料夾>
use fastfm_core::{dupes, index, listing, search, space};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Instant;

fn rss() -> String {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let g = |k: &str| s.lines().find(|l| l.starts_with(k)).map(|l| l.split_whitespace().nth(1).unwrap_or("0").to_string()).unwrap_or_default();
        return format!("RSS={}KB 峰值={}KB", g("VmRSS:"), g("VmHWM:"));
    }
    #[allow(unreachable_code)]
    String::new()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let flat = Path::new(&a[1]);
    let tree = Path::new(&a[2]);
    for round in 0..2 {
        println!("== 第 {} 輪 ==", round + 1);
        let t = Instant::now();
        let v = listing::list_dir(flat).unwrap();
        let t_list = t.elapsed();
        let t = Instant::now();
        let idx = listing::sorted_indices(&v, listing::SortKey::Name, false, "", true);
        println!("列舉 {} 筆：{:.1} ms，自然排序：{:.1} ms  {}", v.len(), t_list.as_secs_f64() * 1e3, t.elapsed().as_secs_f64() * 1e3, rss());
        drop(idx);
        drop(v);
        let q = search::SearchQuery { pattern: "report".into(), mode: search::MatchMode::Substring, case_sensitive: false };
        let n = AtomicU64::new(0);
        let t = Instant::now();
        let st = search::search_stream(tree, &q, &AtomicBool::new(false), u64::MAX, &|b| {
            n.fetch_add(b.len() as u64, std::sync::atomic::Ordering::Relaxed);
        })
        .unwrap();
        println!("遞迴搜尋 'report'：掃描 {} 項、找到 {} 項，{:.1} ms", st.scanned, st.matched, t.elapsed().as_secs_f64() * 1e3);
        let q2 = search::SearchQuery { pattern: "*.dat".into(), mode: search::MatchMode::Substring, case_sensitive: false };
        let t = Instant::now();
        let st = search::search_stream(tree, &q2, &AtomicBool::new(false), u64::MAX, &|_| {}).unwrap();
        println!("遞迴搜尋 '*.dat'：找到 {} 項，{:.1} ms  {}", st.matched, t.elapsed().as_secs_f64() * 1e3, rss());
        let t = Instant::now();
        let sp = space::analyze(tree, &space::SpaceProgress::default(), &AtomicBool::new(false)).unwrap();
        println!("空間分析：{} 個資料夾、總 {} 位元組，{:.1} ms", sp.dirs.len(), sp.total(tree), t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        let g = dupes::find_duplicates(tree, 1, &dupes::DupProgress::default(), &AtomicBool::new(false));
        println!("重複檔：{} 組（最大一組 {} 個），{:.1} ms", g.len(), g.first().map(|x| x.files.len()).unwrap_or(0), t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        let ix = index::FileIndex::build(tree, &AtomicU64::new(0), &AtomicBool::new(false)).unwrap();
        let tb = t.elapsed();
        let m = search::Matcher::new(&q).unwrap();
        let t = Instant::now();
        let hits = ix.search(&m, usize::MAX);
        println!(
            "索引：建立 {} 項 {:.1} ms（{} KB），索引搜尋 'report' {} 項 {:.2} ms  {}",
            ix.len(),
            tb.as_secs_f64() * 1e3,
            ix.memory_bytes() / 1024,
            hits.len(),
            t.elapsed().as_secs_f64() * 1e3,
            rss()
        );
    }
}

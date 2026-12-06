//! `fastfm.exe --selftest <資料夾>`：在真 Windows 上無介面地跑一次自我測試，結果寫進 <資料夾>\report.txt。
//! 所有寫入都只在 <資料夾> 底下；不讀寫設定檔、不提權、不執行任何右鍵選單項目。
#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

struct Rep {
    out: String,
    file: PathBuf,
    pass: usize,
    fail: usize,
}
impl Rep {
    fn line(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push_str("\r\n");
        let _ = std::fs::write(&self.file, self.out.as_bytes());
    }
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            self.pass += 1;
        } else {
            self.fail += 1;
        }
        self.line(&format!("  [{}] {}", if ok { "PASS" } else { "FAIL" }, what));
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}ms", d.as_secs_f64() * 1000.0)
}

pub fn run(dir: &Path) -> i32 {
    // 安全檢查：只接受名為 selftest 的資料夾
    if dir.file_name().map(|n| n.to_string_lossy().to_lowercase()) != Some("selftest".into()) || !dir.is_dir() {
        return 2;
    }
    let mut r = Rep { out: String::new(), file: dir.join("report.txt"), pass: 0, fail: 0 };
    r.line(&format!("FastFM selftest {}  dir={}", env!("CARGO_PKG_VERSION"), dir.display()));
    let work = dir.join("work");
    let _ = std::fs::create_dir_all(&work);
    let only = std::env::var("FASTFM_SELFTEST_ONLY").unwrap_or_default();
    let want = |k: &str| only.is_empty() || only.split(',').any(|x| x == k);
    type Sec = fn(&mut Rep, &Path, &Path);
    let secs: [(&str, &str, Sec); 9] = [
        ("bin", "1. 資源回收筒", t_bin),
        ("preview", "2. 預覽", t_preview),
        ("menu", "3. 原生右鍵選單（只列舉）", t_menu),
        ("index", "4. 索引／搜尋", t_index),
        ("ops", "5. 檔案操作", t_ops),
        ("args", "6. 預設檔案管理器：命令列位置解析（只解析，不轉交、不碰登錄檔）", t_args),
        ("ipc", "7. 單一實例具名管道（測試專用管道名稱）", t_ipc),
        ("bindrag", "9. 資源回收筒拖出來還原（只動自己送進去的測試項目）", t_bindrag),
        ("shellnew", "8. 新增▸／捷徑／ZIP／開啟檔案的方式／傳送到（開啟方式與傳送到只列舉、不執行）", t_shellnew),
    ];
    for (k, title, f) in secs {
        if !want(k) {
            continue;
        }
        r.line(&format!("== {} ==", title));
        let t = Instant::now();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut r, dir, &work)));
        if let Err(e) = res {
            let m = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            r.check(false, &format!("panic: {}", m));
        }
        r.line(&format!("  ({})", ms(t.elapsed())));
    }
    r.line(&format!("TOTAL pass={} fail={}", r.pass, r.fail));
    r.line("DONE");
    if r.fail == 0 { 0 } else { 1 }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    n(a) == n(b)
}

// ───────── 1. 資源回收筒 ─────────
fn t_bin(r: &mut Rep, _dir: &Path, work: &Path) {
    let bdir = work.join("bin");
    std::fs::create_dir_all(&bdir).unwrap();
    let tag = std::process::id();
    let bin = crate::recyclebin::bin();
    let find = |name: &str| -> (Vec<fastfm_core::recycle::BinItem>, usize, Duration) {
        let t = Instant::now();
        let all = bin.list().unwrap_or_default();
        let n = all.len();
        (all.into_iter().filter(|i| i.name == name && same_dir(&i.original_parent, &bdir)).collect(), n, t.elapsed())
    };
    // 列表速度：快速（讀 $I）vs Shell 列舉，並比對內容
    #[cfg(windows)]
    {
        let t = Instant::now();
        let fast = fastfm_core::rbin::list_fast();
        let tf = t.elapsed();
        let t = Instant::now();
        let shell = fastfm_core::recycle::shell_list();
        let ts = t.elapsed();
        match (&fast, &shell) {
            (Some(f), Ok(sv)) => {
                let mut fa: Vec<String> = f.iter().map(|i| format!("{}|{}", fastfm_core::rbin::r_name(&i.id), i.name)).collect();
                let mut sa: Vec<String> = sv.iter().map(|t| format!("{}|{}", fastfm_core::rbin::r_name(&t.id), t.name)).collect();
                fa.sort();
                sa.sort();
                let same = fa == sa;
                r.check(same, &format!("快速列表 {} 筆 {}，Shell 列表 {} 筆 {}，內容{}", f.len(), ms(tf), sv.len(), ms(ts), if same { "一致" } else { "不一致" }));
                if !same {
                    let only_f: Vec<&String> = fa.iter().filter(|x| !sa.contains(x)).take(5).collect();
                    let only_s: Vec<&String> = sa.iter().filter(|x| !fa.contains(x)).take(5).collect();
                    r.line(&format!("    只在快速：{:?}  只在 Shell：{:?}", only_f, only_s));
                }
                if let Some(t0) = sv.first() {
                    let id = t0.id.to_string_lossy();
                    let masked: String = id.split('\\').map(|seg| if seg.starts_with("S-1-") { "S-1-…" } else { seg }).collect::<Vec<_>>().join("\\");
                    r.line(&format!("    Shell 項目 id 格式：{}", masked));
                }
                // 大小、時間、上層要和 Shell 一致
                let mut diff = 0;
                for t in sv {
                    if let Some(i) = f.iter().find(|i| fastfm_core::rbin::r_name(&i.id) == fastfm_core::rbin::r_name(&t.id)) {
                        if i.is_dir != t.is_dir || i.size != t.size {
                            // Shell 把 .zip 當資料夾（沒有大小）；快速列表照實體檔案算
                            r.line(&format!("    （資訊）{}：快速 dir={} size={:?}；Shell dir={} size={:?}", i.name, i.is_dir, i.size, t.is_dir, t.size));
                        }
                        if i.deleted != t.deleted || !same_dir(&i.original_parent, &t.original_parent) {
                            diff += 1;
                            if diff <= 3 {
                                r.line(&format!("    差異：{} deleted {} vs {}，size {:?} vs {:?}，dir {} vs {}，parent {} vs {}", i.name, i.deleted, t.deleted, i.size, t.size, i.is_dir, t.is_dir, i.original_parent.display(), t.original_parent.display()));
                            }
                        }
                    }
                }
                r.check(diff == 0, &format!("刪除時間、原位置都一致（差異 {} 筆）", diff));
            }
            _ => r.check(false, &format!("快速列表 {:?} / Shell {:?}", fast.as_ref().map(|v| v.len()), shell.as_ref().map(|v| v.len()).map_err(|e| e.to_string()))),
        }
        let t = Instant::now();
        let l = bin.list();
        let el = t.elapsed();
        r.check(l.is_ok() && el < Duration::from_millis(200), &format!("SysBin.list()（FastFM 實際用的）{:?} 筆 {}", l.map(|v| v.len()), ms(el)));
    }
    // 還原
    let n1 = format!("吳回收測試_還原_{}.txt", tag);
    let f1 = bdir.join(&n1);
    std::fs::write(&f1, "restore me 吳").unwrap();
    let t = Instant::now();
    let tr = fastfm_core::fsops::trash_many(&[f1.clone()]);
    r.check(tr.is_ok() && !f1.exists(), &format!("送回收筒 {} {:?} ({})", n1, tr.err(), ms(t.elapsed())));
    let (items, total, el) = find(&n1);
    r.check(items.len() == 1, &format!("回收筒清單找到 {} 筆（清單共 {} 筆，列出 {}）", items.len(), total, ms(el)));
    if let Some(it) = items.first() {
        r.line(&format!("    項目: name={} parent={} size={:?} deleted={}", it.name, it.original_parent.display(), it.size, it.deleted));
        let t = Instant::now();
        let rep = fastfm_core::recycle::restore_items(&*bin, &items, &|p: &Path| p.exists(), &mut |_, _| fastfm_core::ops::Conflict::Skip, &mut |_| Err("不該發生".into()), &|| false);
        let back = std::fs::read_to_string(&f1).unwrap_or_default();
        r.check(rep.errors.is_empty() && rep.restored.len() == 1 && back == "restore me 吳", &format!("還原回原位 restored={} errors={:?} ({})", rep.restored.len(), rep.errors, ms(t.elapsed())));
        let (left, _, _) = find(&n1);
        r.check(left.is_empty(), "還原後回收筒內不再有此項");
    }
    // 永久刪除單一項目
    let n2 = format!("吳回收測試_永久刪除_{}.txt", tag);
    let f2 = bdir.join(&n2);
    std::fs::write(&f2, "purge me").unwrap();
    let tr = fastfm_core::fsops::trash_many(&[f2.clone()]);
    r.check(tr.is_ok() && !f2.exists(), &format!("送回收筒 {}", n2));
    let (items, before, _) = find(&n2);
    r.check(items.len() == 1, &format!("回收筒清單找到 {} 筆", items.len()));
    if items.len() == 1 {
        let t = Instant::now();
        let pr = bin.purge(&items);
        let (left, after, _) = find(&n2);
        r.check(pr.is_ok() && left.is_empty() && after + 1 == before && !f2.exists(), &format!("永久刪除只刪這一筆：{:?}，清單 {}→{} 筆 ({})", pr.err(), before, after, ms(t.elapsed())));
    }
}

// ───────── 2. 預覽 ─────────
#[cfg(windows)]
fn hidden_parent() -> isize {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            PCWSTR::null(),
            WS_POPUP | WS_CLIPCHILDREN,
            -32000,
            -32000,
            800,
            600,
            None,
            None,
            None,
            None,
        )
        .map(|h| h.0 as isize)
        .unwrap_or(0)
    }
}
#[cfg(not(windows))]
fn hidden_parent() -> isize {
    0
}
fn pump(d: Duration) {
    let t = Instant::now();
    loop {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::*;
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if t.elapsed() >= d {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn builtin(p: &Path) -> (bool, String) {
    use crate::preview::Kind;
    match crate::preview::kind_of(p, false) {
        Kind::Text => match std::fs::read(p) {
            Ok(b) => {
                let (s, enc) = fastfm_core::encoding::decode(&b);
                (!s.is_empty(), format!("文字 {} 字元 編碼={} 首行={:?}", s.chars().count(), enc, s.lines().next().unwrap_or("")))
            }
            Err(e) => (false, e.to_string()),
        },
        Kind::Image => match std::fs::read(p).map_err(|e| e.to_string()).and_then(|b| image::load_from_memory(&b).map_err(|e| e.to_string())) {
            Ok(i) => (true, format!("圖片 {}x{}", i.width(), i.height())),
            Err(e) => (false, e),
        },
        Kind::Pdf => match crate::media::pdf_first_page(p, 600) {
            Ok(pg) => (pg.w > 0 && pg.rgba.iter().any(|&b| b != 255), format!("PDF 第一頁 {}x{} 共 {} 頁", pg.w, pg.h, pg.pages)),
            Err(e) => (false, e),
        },
        Kind::Audio => {
            let props = crate::media::audio_props(p);
            let pl = crate::media::Player::open(p).map(|pl| pl.length_ms());
            (!props.is_empty() || pl.is_ok(), format!("音訊屬性 {:?} 播放器 {:?}", props, pl))
        }
        k => (true, format!("內建類型 {:?}（無內建預覽，交給預覽處理常式／縮圖）", k)),
    }
}

fn t_preview(r: &mut Rep, dir: &Path, _work: &Path) {
    let assets = dir.join("assets");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&assets).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    files.sort();
    r.check(!files.is_empty(), &format!("測試檔 {} 個", files.len()));
    let parent = hidden_parent();
    crate::platform::HWND_VAL.store(parent, std::sync::atomic::Ordering::Relaxed);
    r.check(parent != 0, "建立隱藏父視窗（畫面外、不顯示）");
    let mut host = crate::prevhost::PrevHost::default();
    for p in files {
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        r.line(&format!("  - {}", name));
        let t = Instant::now();
        let (ok, msg) = builtin(&p);
        r.check(ok, &format!("內建預覽：{} ({})", msg, ms(t.elapsed())));
        let t = Instant::now();
        let th = crate::platform::shell_thumbnail(&p, 256);
        r.line(&format!("    Shell 縮圖：{} ({})", th.as_ref().map(|t| format!("{}x{}", t.w, t.h)).unwrap_or("無".into()), ms(t.elapsed())));
        match host.handler_for(&ext) {
            None => r.line("    預覽處理常式：無（此副檔名沒註冊）"),
            Some(clsid) => {
                let t = Instant::now();
                let mut st;
                loop {
                    st = host.show(&p, &clsid, [0, 0, 640, 480]);
                    if st != crate::prevhost::HostState::Loading {
                        break;
                    }
                    pump(Duration::from_millis(30));
                }
                let el = t.elapsed();
                r.check(st == crate::prevhost::HostState::Ready, &format!("預覽處理常式 {} → {:?} ({})", clsid, st, ms(el)));
                host.hide();
                pump(Duration::from_millis(400));
            }
        }
    }
    // 讓殘留的 Session 收尾
    pump(Duration::from_secs(3));
    host.hide();
    pump(Duration::from_millis(500));
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(windows::Win32::Foundation::HWND(parent as *mut _));
    }
    crate::platform::HWND_VAL.store(0, std::sync::atomic::Ordering::Relaxed);
}

// ───────── 3. 右鍵選單 ─────────
fn t_menu(r: &mut Rep, _dir: &Path, work: &Path) {
    let mdir = work.join("menu");
    std::fs::create_dir_all(&mdir).unwrap();
    let f = mdir.join("吳選單測試.txt");
    std::fs::write(&f, "menu").unwrap();
    for (ext, label) in [(false, "一般"), (true, "Shift 延伸")] {
        let t = Instant::now();
        match crate::platform::shell_menu_items(&[f.clone()], ext) {
            Ok(items) => {
                let verbs: Vec<&str> = items.iter().map(|(_, v)| v.as_str()).filter(|v| !v.is_empty()).collect();
                r.check(!items.is_empty(), &format!("{}：{} 個項目，有動詞 {} 個 ({})", label, items.len(), verbs.len(), ms(t.elapsed())));
                for (tx, v) in &items {
                    r.line(&format!("      {}  [{}]", tx, v));
                }
                if !ext {
                    r.check(verbs.iter().any(|v| v.eq_ignore_ascii_case("properties")), "含「內容」(properties)");
                }
            }
            Err(e) => r.check(false, &format!("{}：{}", label, e)),
        }
    }
    let t = Instant::now();
    match crate::platform::shell_menu_items(&[mdir.clone()], false) {
        Ok(items) => r.check(!items.is_empty(), &format!("資料夾：{} 個項目 ({})", items.len(), ms(t.elapsed()))),
        Err(e) => r.check(false, &format!("資料夾：{}", e)),
    }
    r.line("    （只呼叫 QueryContextMenu 列舉，沒有呼叫 InvokeCommand）");
}

// ───────── 4. 索引 ─────────
fn t_index(r: &mut Rep, dir: &Path, work: &Path) {
    use fastfm_core::search::{MatchMode, SearchQuery};
    let root = dir.parent().unwrap().to_path_buf();
    let many = work.join("many");
    let n_dirs = 100;
    let per = 300;
    let t = Instant::now();
    let mut wu = 0;
    for d in 0..n_dirs {
        let sub = many.join(format!("目錄{:03}", d));
        std::fs::create_dir_all(&sub).unwrap();
        for i in 0..per {
            let k = d * per + i;
            let name = if k % 10 == 0 { wu += 1; format!("吳測試_{:05}.txt", k) } else { format!("file_{:05}.dat", k) };
            std::fs::File::create(sub.join(name)).unwrap();
        }
    }
    r.line(&format!("    建立 {} 個空檔（含 {} 個「吳」）{}", n_dirs * per, wu, ms(t.elapsed())));
    let cfg = crate::idxsvc::IndexCfg { enabled: true, lazy: false, roots: vec![root.clone()], excludes: vec![], use_mft: false, file: dir.join("idx").join("files.idx") };
    std::fs::create_dir_all(dir.join("idx")).unwrap();
    let ctx = eframe::egui::Context::default();
    let mut svc = crate::idxsvc::IndexSvc::new(cfg);
    let t = Instant::now();
    svc.start(&ctx, true);
    while !svc.is_ready() && t.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let build = t.elapsed();
    let st = svc.status();
    r.check(svc.is_ready(), &format!("建立索引（root={}）：{} 項，{}（status.last_ms={} how={} watching={}）", root.display(), st.items, ms(build), st.last_ms, st.how, st.watching));
    let h = svc.handle();
    let search = |pat: &str, mode: MatchMode| -> (usize, Vec<String>, Duration) {
        let g = h.shared.read().unwrap();
        let q = SearchQuery { pattern: pat.into(), mode, case_sensitive: false };
        let o = g.search(&q, None, &fastfm_core::filter::EntryFilter::default(), 200, &AtomicBool::new(false)).unwrap();
        (o.total, o.ents.iter().map(|e| e.name().into_owned()).collect(), o.elapsed)
    };
    for (pat, mode, want) in [("吳測試", MatchMode::Substring, Some(wu)), ("file_29999", MatchMode::Substring, Some(1)), ("吳", MatchMode::Substring, None), (r"^file_0\d{4}\.dat$", MatchMode::Regex, None), ("file_*.dat", MatchMode::Substring, Some(n_dirs * per - wu))] {
        let mut times = vec![];
        let mut tot = 0;
        for _ in 0..5 {
            let (n, _, el) = search(pat, mode);
            tot = n;
            times.push(el);
        }
        times.sort();
        let ok = want.map(|w| tot == w).unwrap_or(tot > 0);
        r.check(ok, &format!("搜尋 {:?} {:?}：{} 筆，中位數 {}（最快 {}，最慢 {}）", pat, mode, tot, ms(times[2]), ms(times[0]), ms(times[4])));
    }
    // 增量：新增／改名／刪除
    let wait = |pat: &str, want: usize| -> Option<Duration> {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if search(pat, MatchMode::Substring).0 == want {
                return Some(t.elapsed());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    };
    let tag = std::process::id();
    let a = many.join(format!("吳新增_{}.txt", tag));
    std::fs::write(&a, "x").unwrap();
    let l = wait(&format!("吳新增_{}", tag), 1);
    r.check(l.is_some(), &format!("新增檔案後搜尋得到：{:?}", l.map(ms)));
    let b = many.join(format!("吳改名_{}.txt", tag));
    std::fs::rename(&a, &b).unwrap();
    let l1 = wait(&format!("吳改名_{}", tag), 1);
    let l2 = wait(&format!("吳新增_{}", tag), 0);
    r.check(l1.is_some() && l2.is_some(), &format!("改名後新名出現 {:?}、舊名消失 {:?}", l1.map(ms), l2.map(ms)));
    std::fs::remove_file(&b).unwrap();
    let l = wait(&format!("吳改名_{}", tag), 0);
    r.check(l.is_some(), &format!("刪除後搜尋不到：{:?}", l.map(ms)));
    let nd = many.join(format!("吳新資料夾_{}", tag));
    std::fs::create_dir(&nd).unwrap();
    for i in 0..50 {
        std::fs::File::create(nd.join(format!("吳批次_{}_{}.txt", tag, i))).unwrap();
    }
    let l = wait(&format!("吳批次_{}_", tag), 50);
    r.check(l.is_some(), &format!("新資料夾內 50 檔全進索引：{:?}", l.map(ms)));
    std::fs::remove_dir_all(&nd).unwrap();
    let l = wait(&format!("吳批次_{}_", tag), 0);
    r.check(l.is_some(), &format!("整個資料夾刪除後全消失：{:?}", l.map(ms)));
    let t = Instant::now();
    svc.stop();
    r.line(&format!("    停止索引服務 {}；索引檔 {} bytes", ms(t.elapsed()), std::fs::metadata(dir.join("idx").join("files.idx")).map(|m| m.len()).unwrap_or(0)));
    let t = Instant::now();
    let _ = std::fs::remove_dir_all(&many);
    r.line(&format!("    刪除測試檔 {}", ms(t.elapsed())));
}

// ───────── 5. 檔案操作 ─────────
struct AclGuard(PathBuf);
impl Drop for AclGuard {
    fn drop(&mut self) {
        let _ = icacls(&self.0, &["/remove:d", "*S-1-1-0"]);
    }
}
fn icacls(p: &Path, a: &[&str]) -> Result<String, String> {
    let mut c = std::process::Command::new("icacls");
    c.arg(p).args(a);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let o = c.output().map_err(|e| e.to_string())?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into_owned()) } else { Err(format!("{:?}", o.status)) }
}

fn t_ops(r: &mut Rep, dir: &Path, work: &Path) {
    use fastfm_core::fsops;
    let o = work.join("ops");
    std::fs::create_dir_all(&o).unwrap();
    let nf = fsops::new_folder(&o);
    r.check(nf.as_ref().map(|p| p.is_dir()).unwrap_or(false), &format!("新資料夾 {:?}", nf));
    let nf2 = fsops::new_folder(&o);
    r.check(nf2.as_ref().map(|p| p.is_dir() && Some(p) != nf.as_ref().ok()).unwrap_or(false), &format!("再建一個不撞名 {:?}", nf2.map(|p| p.file_name().unwrap().to_string_lossy().into_owned())));
    let src = o.join("來源");
    let dst = o.join("目的地");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    let f = src.join("中文檔_吳.txt");
    std::fs::write(&f, "內容 吳 123").unwrap();
    let c = fsops::copy_into(&f, &dst);
    r.check(c.as_ref().map(|p| std::fs::read_to_string(p).unwrap_or_default() == "內容 吳 123").unwrap_or(false) && f.exists(), &format!("複製中文檔名 {:?}", c));
    let c2 = fsops::copy_into(&f, &dst);
    r.check(c2.as_ref().map(|p| p.exists() && Some(p) != c.as_ref().ok()).unwrap_or(false), &format!("同名再複製自動改名 {:?}", c2.map(|p| p.file_name().unwrap().to_string_lossy().into_owned())));
    let rn = fsops::rename_one(&f, "改名後_吳.txt");
    r.check(rn.as_ref().map(|p| p.exists()).unwrap_or(false) && !f.exists(), &format!("改名 {:?}", rn));
    let bad = fsops::rename_one(&src.join("改名後_吳.txt"), "不合法:名稱?.txt");
    r.check(bad.is_err(), &format!("不合法檔名被擋 {:?}", bad.err()));
    let mv = fsops::move_into(&src.join("改名後_吳.txt"), &dst);
    r.check(mv.as_ref().map(|p| p.exists()).unwrap_or(false) && !src.join("改名後_吳.txt").exists(), &format!("移動 {:?}", mv));
    // 用 GUI 實際走的 ops::transfer 複製整個資料夾
    let tree = o.join("樹狀");
    for i in 0..20 {
        let d = tree.join(format!("子{}", i % 4));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("吳_{}.bin", i)), vec![i as u8; 1024 * (i + 1)]).unwrap();
    }
    let ctl = fastfm_core::ops::OpCtl::default();
    let t = Instant::now();
    let rep = fastfm_core::ops::transfer(&[tree.clone()], &dst, false, &ctl, &mut |_, _| fastfm_core::ops::Conflict::Skip);
    let copied = fastfm_core::ops::measure(&dst.join("樹狀"));
    r.check(rep.errors.is_empty() && copied == fastfm_core::ops::measure(&tree), &format!("transfer 複製資料夾：{:?} errors={:?} ({})", copied, rep.errors, ms(t.elapsed())));
    let rep = fastfm_core::ops::transfer(&[dst.join("樹狀")], &src, true, &ctl, &mut |_, _| fastfm_core::ops::Conflict::Skip);
    r.check(rep.errors.is_empty() && src.join("樹狀").is_dir() && !dst.join("樹狀").exists(), &format!("transfer 移動資料夾 errors={:?}", rep.errors));
    // 長路徑
    let mut lp = o.join("長路徑");
    while lp.as_os_str().len() < 300 {
        lp = lp.join("很長的資料夾名稱_吳_abcdefghijklmnopqrstuvwxyz0123456789");
    }
    let mk = std::fs::create_dir_all(&lp);
    r.check(mk.is_ok(), &format!("建立長路徑（{} 字元）{:?}", lp.as_os_str().len(), mk.err()));
    let lf = lp.join("長路徑檔案_吳.txt");
    let w = std::fs::write(&lf, "long");
    r.check(w.is_ok(), &format!("長路徑寫檔 {:?}", w.err()));
    let lc = fsops::copy_into(&lf, &dst);
    r.check(lc.is_ok(), &format!("從長路徑複製出來 {:?}", lc.err()));
    let lc2 = fsops::copy_into(&dst.join("長路徑檔案_吳.txt"), &lp);
    r.check(lc2.is_ok(), &format!("複製進長路徑（同名改名）{:?}", lc2.as_ref().err()));
    let lr = fsops::rename_one(&lf, "長路徑改名_吳.txt");
    r.check(lr.is_ok(), &format!("長路徑改名 {:?}", lr.err()));
    let lnf = fsops::new_folder(&lp);
    r.check(lnf.is_ok(), &format!("長路徑新資料夾 {:?}", lnf.err()));
    let top = o.join("長路徑");
    let t = Instant::now();
    let rep = fastfm_core::ops::transfer(&[top.clone()], &dst, false, &ctl, &mut |_, _| fastfm_core::ops::Conflict::Skip);
    r.check(rep.errors.is_empty() && fastfm_core::ops::measure(&dst.join("長路徑")) == fastfm_core::ops::measure(&top), &format!("transfer 複製整個長路徑樹 errors={:?} ({})", rep.errors, ms(t.elapsed())));
    let ent = fastfm_core::listing::list_dir(&lp).map(|v| v.len());
    r.line(&format!("    列出長路徑資料夾：{:?}", ent));
    // 存取被拒
    let den = o.join("拒絕寫入");
    std::fs::create_dir_all(&den).unwrap();
    std::fs::write(den.join("已存在.txt"), "x").unwrap();
    let acl = icacls(&den, &["/deny", "*S-1-1-0:(W)"]);
    r.check(acl.is_ok(), &format!("icacls 對 {} 設 Everyone 拒絕寫入 {:?}", den.display(), acl.err()));
    let _g = AclGuard(den.clone());
    let probe = std::fs::write(den.join("probe.txt"), "x");
    r.check(probe.as_ref().err().map(fastfm_core::elevate::is_denied_io).unwrap_or(false), &format!("直接寫入被拒：{:?}", probe.err()));
    let src_f = dst.join(mv.as_ref().map(|p| p.file_name().unwrap().to_os_string()).unwrap_or_default());
    let c = fsops::copy_into(&src_f, &den);
    r.check(c.as_ref().err().map(|e| fastfm_core::elevate::is_denied_msg(e)).unwrap_or(false), &format!("copy_into 回傳存取被拒：{:?}", c));
    let n = fsops::new_folder(&den);
    r.check(n.as_ref().err().map(|e| fastfm_core::elevate::is_denied_msg(e)).unwrap_or(false), &format!("new_folder 回傳存取被拒：{:?}", n));
    let rn = fsops::rename_one(&den.join("已存在.txt"), "改名.txt");
    r.line(&format!("    在拒絕寫入資料夾內改名：{:?}（denied={}）", rn, rn.as_ref().err().map(|e| fastfm_core::elevate::is_denied_msg(e)).unwrap_or(false)));
    let mut asked = vec![];
    let rep = fastfm_core::ops::transfer_ex(&[src_f.clone(), src.join("樹狀")], &den, false, &ctl, &mut |_, _| fastfm_core::ops::Conflict::Skip, &mut |ops| {
        asked.push(ops.len());
        fastfm_core::elevate::Denied::Elevate
    });
    r.check(rep.elevate.len() == 2 && rep.errors.is_empty(), &format!("transfer_ex 存取被拒 → 問使用者 {:?} 次，產生 {} 個提權操作，errors={:?}", asked, rep.elevate.len(), rep.errors));
    for op in &rep.elevate {
        r.line(&format!("      {}", op.describe()));
    }
    let job = fastfm_core::elevate::ElevJob::new(rep.elevate.clone());
    let jp = dir.join("elev-job.json");
    let js = fastfm_core::elevate::to_json(&job);
    std::fs::write(&jp, &js).unwrap();
    let back = std::fs::read_to_string(&jp).map_err(|e| e.to_string()).and_then(|s| fastfm_core::elevate::from_json(&s));
    r.check(back.as_ref().map(|j| j.ops == job.ops).unwrap_or(false), &format!("提權工作檔寫入 {} ({} bytes) 並可讀回", jp.display(), js.len()));
    r.check(!fastfm_core::elevate::job_path_allowed(&jp), "提權輔助程式拒絕執行暫存資料夾以外的工作檔（安全檢查）");
    let mut sk = 0;
    let rep = fastfm_core::ops::transfer_ex(&[src_f.clone()], &den, false, &ctl, &mut |_, _| fastfm_core::ops::Conflict::Skip, &mut |_| {
        sk += 1;
        fastfm_core::elevate::Denied::Skip
    });
    r.check(rep.denied_skipped == 1 && rep.elevate.is_empty(), &format!("選「略過」→ denied_skipped={}", rep.denied_skipped));
    r.line("    （沒有呼叫 runas / UAC）");
    drop(_g);
    let probe = std::fs::write(den.join("probe.txt"), "x");
    r.check(probe.is_ok(), &format!("ACL 已還原，可再寫入 {:?}", probe.err()));
    let _ = std::fs::remove_dir_all(&o);
    r.check(!o.exists(), "清掉 ops 測試資料夾");
}

#[cfg(test)]
mod tests {
    #[test]
    fn refuses_dirs_not_named_selftest() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(super::run(d.path()), 2);
        assert!(!d.path().join("report.txt").exists());
        assert_eq!(super::run(&d.path().join("selftest")), 2); // 不存在
    }
}

// ───────── 6. 命令列解析 ─────────
fn t_args(r: &mut Rep, dir: &Path, _work: &Path) {
    use crate::args::{classify, Target};
    let desk = dir.parent().unwrap().display().to_string();
    let cases: Vec<(String, &str)> = vec![
        ("shell:Downloads".into(), "path"),
        ("shell:Startup".into(), "path"),
        ("shell:Desktop".into(), "path"),
        ("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into(), "pc"),
        ("::{645FF040-5081-101B-9F08-00AA002F954E}".into(), "bin"),
        ("::{B4BFCC3A-DB2C-424C-B029-7FE99A87C641}".into(), "path"), // 桌面
        ("::{088e3905-0323-4b02-9826-5d99428e115f}".into(), "path"), // 下載
        ("::{21EC2020-3AEA-1069-A2DD-08002B30309D}".into(), "shell"), // 控制台
        ("::{26EE0668-A00A-44D7-9371-BEB064C98683}".into(), "shell"), // 控制台（類別）
        ("shell:ControlPanelFolder".into(), "shell"),
        ("shell:NetworkPlacesFolder".into(), "shell"),
        ("shell:Libraries".into(), "shell"),
        ("shell:AppsFolder".into(), "shell"),
        ("::{679f85cb-0220-4080-b29b-5540cc05aab6}".into(), "shell"), // 快速存取
        (format!("file:///{}", desk.replace('\\', "/")), "path"),
        (format!("\"{}\\\"", desk), "path"),
    ];
    for (raw, want) in cases {
        let t = Instant::now();
        let c = classify(&raw);
        let got = match &c {
            Target::Path(p) if p.as_os_str().is_empty() => "pc",
            Target::Path(p) if p.to_string_lossy() == crate::platform::BIN_PATH => "bin",
            Target::Path(p) if p.is_dir() => "path",
            Target::Path(_) => "missing",
            Target::Shell(_) => "shell",
        };
        r.check(got == want, &format!("{} → {:?}（{}）", raw, c, ms(t.elapsed())));
    }
    let a = crate::args::parse_args_from(["/select,".to_string(), format!("{}\\fastfm.exe", desk)]);
    r.check(a.left.as_ref().map(|p| p.display().to_string()) == Some(desk.clone()) && a.select.as_deref() == Some("fastfm.exe"), &format!("/select, \"路徑\" → {:?} 選 {:?}", a.left, a.select));
    let mut a = crate::args::parse_args_from([format!("{}\\selftest\\不存在\\更深", desk)]);
    crate::args::resolve_open(&mut a);
    r.check(a.left.as_deref() == Some(dir) && a.note.is_some(), &format!("不存在的路徑 → 開 {:?}，{:?}", a.left, a.note));
    r.line(&format!("    轉交檔案總管會用：{}（這次沒有實際轉交）", crate::handoff::explorer_exe().display()));
}

// ───────── 7. 單一實例 ─────────
fn t_ipc(r: &mut Rep, dir: &Path, _work: &Path) {
    // 用測試專用的名稱，不會碰到使用者正在開的 FastFM
    let name = format!(r"\\.\pipe\FastFM-selftest-{}", std::process::id());
    let t = Instant::now();
    let ok = crate::ipc::serve(&name);
    r.check(ok, &format!("建立伺服器管道 {}（{}）", name, ms(t.elapsed())));
    r.check(!crate::ipc::serve(&name), "第二個伺服器建立失敗（FILE_FLAG_FIRST_PIPE_INSTANCE，避免兩個都當伺服器）");
    let _ = crate::ipc::take();
    let req = crate::ipc::OpenReq { left: Some(dir.to_path_buf()), select: Some("report.txt".into()), note: None };
    let mut times = vec![];
    for _ in 0..20 {
        let t = Instant::now();
        let f = crate::ipc::forward(&name, &req);
        times.push(t.elapsed());
        if f != crate::ipc::Fwd::Sent {
            r.check(false, &format!("forward {:?}", f));
            return;
        }
    }
    times.sort();
    let got = crate::ipc::take();
    r.check(got.len() == 20 && got.iter().all(|g| *g == req), &format!("同程序轉送 20 次全部收到 {} 筆，中位數 {}，最慢 {}", got.len(), ms(times[10]), ms(times[19])));
    // 另一個程序轉送（模擬雙擊資料夾時新開的 fastfm.exe）
    let exe = std::env::current_exe().unwrap();
    let mut ptimes = vec![];
    for _ in 0..5 {
        let t = Instant::now();
        let st = std::process::Command::new(&exe).arg("--selftest-forward").arg(&name).arg(dir).status();
        ptimes.push(t.elapsed());
        if !matches!(st.map(|s| s.code()), Ok(Some(0))) {
            r.check(false, "子程序轉送失敗");
            return;
        }
    }
    std::thread::sleep(Duration::from_millis(50));
    let got = crate::ipc::take();
    ptimes.sort();
    r.check(got.len() == 5, &format!("新程序啟動→轉送→結束：5 次收到 {} 筆，中位數 {}，最慢 {}", got.len(), ms(ptimes[2]), ms(ptimes[4])));
    let none = crate::ipc::forward(&format!(r"\\.\pipe\FastFM-selftest-none-{}", std::process::id()), &req);
    r.check(none == crate::ipc::Fwd::NoServer, &format!("沒有伺服器時回 NoServer：{:?}", none));
}

/// `--selftest-forward <管道> <路徑>`：子程序只做一次轉送
pub fn forward_once(name: &str, path: &Path) -> i32 {
    let req = crate::ipc::OpenReq { left: Some(path.to_path_buf()), select: None, note: None };
    if crate::ipc::forward(name, &req) == crate::ipc::Fwd::Sent { 0 } else { 1 }
}

// ───────── 8. 新增 ▸ 等右鍵延伸 ─────────
fn t_shellnew(r: &mut Rep, _dir: &Path, work: &Path) {
    use fastfm_core::shellnew::NewKind;
    let t = Instant::now();
    let (raw, classes) = crate::shellx::raw_shellnew();
    r.line(&format!("    登錄檔 ShellNew：{} 筆，Classes 快取清單：{} ({})", raw.len(), match &classes { Some(c) => c.join(" "), None => "（沒有，改列舉 HKCR）".into() }, ms(t.elapsed())));
    for e in &raw {
        r.line(&format!(
            "      {}  名稱=「{}」 Null={} FileName={:?} Data={} Command={:?} MenuText={:?} ItemName={:?}",
            e.ext, e.type_name, e.null_file, e.file_name, e.data.as_ref().map(|d| d.len()).unwrap_or(0), e.command, e.menu_text, e.item_name
        ));
    }
    let t = Instant::now();
    let items = crate::shellx::load_new_items();
    r.check(items.len() >= 2 && items[0].kind == NewKind::Folder && items[1].kind == NewKind::Shortcut, &format!("新增 ▸ 共 {} 項，資料夾、捷徑排最前 ({})", items.len(), ms(t.elapsed())));
    let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
    r.line(&format!("    選單：{}", names.join(" ｜ ")));
    for want in [".bmp", ".docx", ".pptx", ".py", ".txt", ".xlsx", ".zip"] {
        let hit = items.iter().find(|i| i.ext == want);
        r.line(&format!("      {} → {}", want, hit.map(|i| format!("「{}」 檔名「{}{}」", i.name, i.file_base, i.ext)).unwrap_or_else(|| "（沒有）".into())));
    }
    // 逐一建立（只在 selftest\work\new 底下）
    let nd = work.join("new");
    let _ = std::fs::create_dir_all(&nd);
    let tdirs = crate::shellx::template_dirs();
    for it in items.iter().filter(|i| !matches!(i.kind, NewKind::Folder | NewKind::Shortcut)) {
        let t = Instant::now();
        match fastfm_core::shellnew::create(&nd, it, &tdirs) {
            Ok((p, fb)) => {
                let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                let kind = match &it.kind {
                    NewKind::Null => "空檔案".to_string(),
                    NewKind::Data(d) => format!("Data {}B", d.len()),
                    NewKind::Template(t) => format!("範本 {}", t),
                    _ => String::new(),
                };
                r.check(p.is_file(), &format!("建立「{}」→ {}（{}，{}B{}) ({})", it.name, p.file_name().unwrap().to_string_lossy(), kind, len, if fb { "，找不到範本改建空檔" } else { "" }, ms(t.elapsed())));
                if it.ext == ".zip" {
                    r.check(fastfm_core::archive::ZipIndex::open(&p).is_ok(), "  新的壓縮資料夾能被開啟");
                }
            }
            Err(e) => r.check(false, &format!("建立「{}」：{}", it.name, e)),
        }
    }
    if let Some(txt) = items.iter().find(|i| i.ext == ".txt") {
        let a = fastfm_core::shellnew::create(&nd, txt, &tdirs).map(|x| x.0);
        r.check(a.as_ref().map(|p| p.file_name().unwrap().to_string_lossy().contains("(2)")).unwrap_or(false), &format!("同名自動加 (2)：{:?}", a.map(|p| p.file_name().unwrap().to_string_lossy().into_owned())));
    }
    // ZIP 壓縮／解壓縮
    let zsrc = work.join("zipsrc");
    let _ = std::fs::create_dir_all(zsrc.join("子資料夾"));
    let _ = std::fs::write(zsrc.join("中文.txt"), "壓縮測試");
    let _ = std::fs::write(zsrc.join("子資料夾").join("b.bin"), vec![7u8; 100_000]);
    let zip = work.join("壓縮測試.zip");
    let ctl = fastfm_core::ops::OpCtl::default();
    let t = Instant::now();
    let c = fastfm_core::archive::compress(&[zsrc.clone()], &zip, &ctl);
    r.check(matches!(c, Ok(true)) && zip.is_file(), &format!("壓縮成 ZIP 檔：{:?} {}B ({})", c, std::fs::metadata(&zip).map(|m| m.len()).unwrap_or(0), ms(t.elapsed())));
    let out = work.join("解壓縮");
    let t = Instant::now();
    let x = fastfm_core::archive::extract_all(&zip, &out, &ctl);
    let ok = std::fs::read_to_string(out.join("zipsrc").join("中文.txt")).map(|s| s == "壓縮測試").unwrap_or(false) && std::fs::metadata(out.join("zipsrc").join("子資料夾").join("b.bin")).map(|m| m.len() == 100_000).unwrap_or(false);
    r.check(x.is_ok() && ok, &format!("解壓縮全部：{} 個檔案，內容一致={} ({})", x.as_ref().map(|r| r.files).unwrap_or(0), ok, ms(t.elapsed())));
    // 捷徑
    let target = zsrc.join("中文.txt");
    let lnk = crate::shellx::shortcut_path_for(&nd, &target);
    let t = Instant::now();
    let res = crate::shellx::create_shortcut(&lnk, &target);
    let back = crate::shellx::shortcut_target(&lnk);
    r.check(res.is_ok() && back.as_deref().map(|b| same_dir(b, &target)).unwrap_or(false), &format!("建立捷徑 {} → {:?} {:?} ({})", lnk.file_name().unwrap().to_string_lossy(), back, res.err(), ms(t.elapsed())));
    let dl = crate::shellx::shortcut_path_for(&nd, &zsrc);
    r.check(crate::shellx::create_shortcut(&dl, &zsrc).is_ok() && crate::shellx::shortcut_target(&dl).is_some(), &format!("資料夾捷徑 {}", dl.file_name().unwrap().to_string_lossy()));
    let u = nd.join("網址.url");
    r.check(crate::shellx::create_url_shortcut(&u, "https://example.com").is_ok(), "網址捷徑 .url");
    // 開啟檔案的方式（只列舉）
    for ext in ["txt", "png", "jpg", "pdf", "docx", "zip"] {
        let t = Instant::now();
        let v = crate::shellx::open_with_list_sync(ext);
        r.line(&format!("    開啟檔案的方式 .{}：{} 個 ({}) {}", ext, v.len(), ms(t.elapsed()), v.iter().map(|h| h.ui.clone()).collect::<Vec<_>>().join("、")));
    }
    r.check(!crate::shellx::open_with_list_sync("txt").is_empty(), ".txt 至少有一個建議程式（沒有呼叫 Invoke）");
    // 傳送到（只列舉）
    match crate::shellx::sendto_dir() {
        Some(d) => {
            let t = Instant::now();
            let v = crate::shellx::list_sendto(&d);
            r.check(!v.is_empty(), &format!("傳送到：{} 項 ({}) {}（沒有執行）", v.len(), ms(t.elapsed()), v.iter().map(|s| s.name.clone()).collect::<Vec<_>>().join("、")));
        }
        None => r.check(false, "找不到 SendTo 資料夾"),
    }
    r.line(&format!("    終端機：{}（沒有啟動）", crate::shellx::find_wt().map(|p| format!("Windows Terminal {}", p.display())).unwrap_or_else(|| "沒有 wt.exe，會用 PowerShell".into())));
}

// ───────── 9. 資源回收筒：拖出來還原 ─────────
fn t_bindrag(r: &mut Rep, _dir: &Path, work: &Path) {
    use fastfm_core::recycle::{restore_items_to, BinItem};
    let root = work.join("bindrag");
    let _ = std::fs::remove_dir_all(&root);
    let src = root.join("src");
    let d1 = root.join("dest_direct");
    let d2 = root.join("dest_shell");
    for d in [&src, &d1, &d2] {
        std::fs::create_dir_all(d).unwrap();
    }
    let tag = std::process::id();
    let bin = crate::recyclebin::bin();
    let total_before = bin.list().map(|v| v.len()).unwrap_or(0);
    let mine = |names: &[String]| -> Vec<BinItem> {
        bin.list().unwrap_or_default().into_iter().filter(|i| names.contains(&i.name) && same_dir(&i.original_parent, &src)).collect()
    };
    let r_exists = |i: &BinItem| std::path::Path::new(&i.id).symlink_metadata().is_ok();
    let i_exists = |i: &BinItem| fastfm_core::rbin::i_path_for(std::path::Path::new(&i.id)).map(|p| p.symlink_metadata().is_ok()).unwrap_or(false);
    let ctl = fastfm_core::ops::OpCtl::default();
    let skip = |_: &BinItem, _: &Path| fastfm_core::ops::Conflict::Skip;
    let no_trash = |_: &Path| -> Result<(), String> { Err("不該發生".into()) };

    // A. FastFM 內部拖放：多選（檔案＋資料夾）搬到資料夾，原始名稱、$I 移除
    let na = format!("吳拖出_a_{}.txt", tag);
    let nb = format!("吳拖出_b_{}.txt", tag);
    let nd = format!("吳拖出_資料夾_{}", tag);
    std::fs::write(src.join(&na), "AAA 吳").unwrap();
    std::fs::write(src.join(&nb), "BBB").unwrap();
    std::fs::create_dir_all(src.join(&nd).join("深")).unwrap();
    std::fs::write(src.join(&nd).join("深").join("內.txt"), "XXX").unwrap();
    let names = vec![na.clone(), nb.clone(), nd.clone()];
    let paths: Vec<PathBuf> = names.iter().map(|n| src.join(n)).collect();
    let tr = fastfm_core::fsops::trash_many(&paths);
    r.check(tr.is_ok(), &format!("送 3 個自己的測試項目進回收筒 {:?}", tr.err()));
    let items = mine(&names);
    r.check(items.len() == 3, &format!("回收筒找到自己的 {} 項", items.len()));
    let phys: Vec<(bool, bool)> = items.iter().map(|i| (r_exists(i), i_exists(i))).collect();
    r.check(phys.iter().all(|p| p.0 && p.1), &format!("拖出前 $R/$I 都存在 {:?}", phys));
    let t = Instant::now();
    let rep = restore_items_to(&*bin, &items, Some(&d1), &|p: &Path| p.symlink_metadata().is_ok(), &mut skip.clone(), &mut |p| no_trash(p), &ctl, &|| false, &mut |_, _| fastfm_core::elevate::Denied::Skip);
    r.check(rep.errors.is_empty() && rep.restored.len() == 3, &format!("搬出 restored={} errors={:?} ({})", rep.restored.len(), rep.errors, ms(t.elapsed())));
    r.check(std::fs::read_to_string(d1.join(&na)).unwrap_or_default() == "AAA 吳" && std::fs::read_to_string(d1.join(&nb)).unwrap_or_default() == "BBB", "檔案用原始名稱落地，內容正確（不是 $R 名稱）");
    r.check(std::fs::read_to_string(d1.join(&nd).join("深").join("內.txt")).unwrap_or_default() == "XXX", "資料夾連內容整個搬出來");
    r.check(!src.join(&na).exists(), "沒有回到原位置（是搬到拖放位置）");
    r.check(items.iter().all(|i| !r_exists(i) && !i_exists(i)), "$R 與 $I 都不在了（項目離開回收筒）");
    r.check(mine(&names).is_empty(), "回收筒清單不再列出");

    // 同名衝突：保留兩者 → a (2)；略過 → 留在回收筒
    let nc = format!("吳拖出_c_{}.txt", tag);
    std::fs::write(src.join(&nc), "bin 版").unwrap();
    std::fs::write(d1.join(&nc), "既有版").unwrap();
    let _ = fastfm_core::fsops::trash_many(&[src.join(&nc)]);
    let items = mine(&[nc.clone()]);
    let rep = restore_items_to(&*bin, &items, Some(&d1), &|p: &Path| p.symlink_metadata().is_ok(), &mut |_, _| fastfm_core::ops::Conflict::KeepBoth, &mut |p| no_trash(p), &ctl, &|| false, &mut |_, _| fastfm_core::elevate::Denied::Skip);
    let stem = nc.trim_end_matches(".txt");
    r.check(rep.errors.is_empty() && std::fs::read_to_string(d1.join(&nc)).unwrap_or_default() == "既有版" && std::fs::read_to_string(d1.join(format!("{} (2).txt", stem))).unwrap_or_default() == "bin 版", &format!("同名：保留兩者（既有不被覆蓋，新的叫 {} (2).txt）errors={:?}", stem, rep.errors));
    std::fs::write(src.join(&nc), "bin 版2").unwrap();
    let _ = fastfm_core::fsops::trash_many(&[src.join(&nc)]);
    let items = mine(&[nc.clone()]);
    let rep = restore_items_to(&*bin, &items, Some(&d1), &|p: &Path| p.symlink_metadata().is_ok(), &mut |_, _| fastfm_core::ops::Conflict::Skip, &mut |p| no_trash(p), &ctl, &|| false, &mut |_, _| fastfm_core::elevate::Denied::Skip);
    r.check(rep.skipped == 1 && mine(&[nc.clone()]).len() == 1 && std::fs::read_to_string(d1.join(&nc)).unwrap_or_default() == "既有版", "同名：略過 → 項目留在回收筒、既有檔案不動");
    let left = mine(&[nc.clone()]);
    let _ = bin.purge(&left); // 清掉自己的測試項目

    // B. 放到 Shell 的放置目標（等於在檔案總管把回收筒項目拖進資料夾）：用回收筒資料夾自己的 IDataObject
    let ne = format!("吳殼拖_e_{}.txt", tag);
    let nf = format!("吳殼拖_資料夾_{}", tag);
    std::fs::write(src.join(&ne), "EEE 吳").unwrap();
    std::fs::create_dir_all(src.join(&nf)).unwrap();
    std::fs::write(src.join(&nf).join("g.txt"), "GGG").unwrap();
    let names2 = vec![ne.clone(), nf.clone()];
    let _ = fastfm_core::fsops::trash_many(&names2.iter().map(|n| src.join(n)).collect::<Vec<_>>());
    let items2 = mine(&names2);
    r.check(items2.len() == 2, &format!("再送 2 個自己的項目進回收筒（找到 {}）", items2.len()));
    match crate::binshell::probe(&items2) {
        Ok(p) => {
            r.check(p.matched == 2, &format!("Shell 回收筒資料夾找到對應項目 {}/2", p.matched));
            let masked: Vec<String> = p.hdrop.iter().map(|x| x.to_string_lossy().split('\\').map(|seg| if seg.starts_with("S-1-") { "S-1-…".to_string() } else { seg.to_string() }).collect::<Vec<_>>().join("\\")).collect();
            r.line(&format!("    資料物件格式：Shell IDList={} FileGroupDescriptorW={} PreferredDropEffect(設定後)={} CF_HDROP={:?}", p.has_shell_idlist, p.has_file_group_descriptor, p.has_preferred_effect, masked));
            r.check(p.has_shell_idlist, "資料物件含 Shell IDList Array（檔案總管/桌面靠它處理）");
        }
        Err(e) => r.check(false, &format!("probe 失敗：{}", e)),
    }
    let t = Instant::now();
    let res = crate::binshell::drop_on_folder(&items2, &d2);
    r.line(&format!("    Shell 放置結果：{:?} ({})", res, ms(t.elapsed())));
    let got_e = std::fs::read_to_string(d2.join(&ne)).ok();
    let got_g = std::fs::read_to_string(d2.join(&nf).join("g.txt")).ok();
    let names_in_d2: Vec<String> = std::fs::read_dir(&d2).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    r.line(&format!("    目的資料夾內容：{:?}", names_in_d2));
    r.check(res.is_ok() && got_e.as_deref() == Some("EEE 吳") && got_g.as_deref() == Some("GGG"), "Shell 放置：用原始名稱落地（檔案＋資料夾）");
    let remain = mine(&names2);
    r.check(remain.is_empty(), &format!("Shell 放置後項目離開回收筒（剩 {}）；效果={:?}", remain.len(), res.as_ref().ok()));
    if !remain.is_empty() {
        let _ = bin.purge(&remain);
    }
    let total_after = bin.list().map(|v| v.len()).unwrap_or(0);
    r.check(total_after == total_before, &format!("回收筒總數 {} → {}（沒有動到別人的項目）", total_before, total_after));
}

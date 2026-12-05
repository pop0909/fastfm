//! 背景索引服務：載入或建立全磁碟檔名索引、補上離線期間的變動、監看變動並套用、定期存檔。
//! 一般權限用 ReadDirectoryChangesW（notify 遞迴監看各磁碟根目錄）；
//! 以系統管理員執行且在設定開啟時，改用 NTFS MFT 列舉（數秒內可搜尋）與 USN Journal。
use eframe::egui;
use fastfm_core::fsindex::Index;
use fastfm_core::walk::{norm_key, WalkOpts};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct IndexCfg {
    pub enabled: bool,
    /// 需要時才載入（第一次搜尋時）
    pub lazy: bool,
    /// 空＝所有固定磁碟
    pub roots: Vec<PathBuf>,
    pub excludes: Vec<String>,
    pub use_mft: bool,
    pub file: PathBuf,
}

impl IndexCfg {
    pub fn effective_roots(&self) -> Vec<PathBuf> {
        if !self.roots.is_empty() {
            return self.roots.clone();
        }
        fixed_drives()
    }
}

pub fn fixed_drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        fastfm_core::ntfs::fixed_drives()
    }
    #[cfg(not(windows))]
    {
        vec![std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))]
    }
}

pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        fastfm_core::ntfs::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Off,
    /// 「需要時才載入」且尚未載入
    Idle,
    Loading,
    Mft(String),
    Building(String),
    Syncing,
    Ready,
    #[allow(dead_code)]
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Status {
    pub phase: Phase,
    pub items: usize,
    pub mem: usize,
    pub file_size: u64,
    /// 上次建立或載入花費
    pub last_ms: u64,
    pub how: String,
    pub watching: String,
}

impl Default for Status {
    fn default() -> Self {
        Status { phase: Phase::Off, items: 0, mem: 0, file_size: 0, last_ms: 0, how: String::new(), watching: String::new() }
    }
}

/// 給搜尋用的把手（可跨執行緒複製）。
#[derive(Clone)]
pub struct IndexHandle {
    pub shared: Arc<RwLock<Index>>,
    pub ready: Arc<AtomicBool>,
}
impl IndexHandle {
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
}

pub struct IndexSvc {
    pub cfg: IndexCfg,
    h: IndexHandle,
    status: Arc<Mutex<Status>>,
    counter: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl IndexSvc {
    pub fn new(cfg: IndexCfg) -> IndexSvc {
        let phase = if !cfg.enabled { Phase::Off } else { Phase::Idle };
        IndexSvc {
            cfg,
            h: IndexHandle { shared: Arc::new(RwLock::new(Index::new())), ready: Arc::new(AtomicBool::new(false)) },
            status: Arc::new(Mutex::new(Status { phase, ..Default::default() })),
            counter: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }
    pub fn handle(&self) -> IndexHandle {
        self.h.clone()
    }
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
    pub fn progress(&self) -> u64 {
        self.counter.load(Ordering::Relaxed)
    }
    pub fn running(&self) -> bool {
        self.worker.as_ref().map(|w| !w.is_finished()).unwrap_or(false)
    }
    pub fn is_ready(&self) -> bool {
        self.h.is_ready()
    }

    /// 開始（或在 lazy 模式下等第一次搜尋再呼叫）。
    pub fn start(&mut self, ctx: &egui::Context, force_rebuild: bool) {
        if !self.cfg.enabled || self.running() {
            return;
        }
        self.cancel = Arc::new(AtomicBool::new(false));
        self.counter.store(0, Ordering::Relaxed);
        let (cfg, h, st, counter, cancel, ctx) = (self.cfg.clone(), self.h.clone(), self.status.clone(), self.counter.clone(), self.cancel.clone(), ctx.clone());
        self.worker = Some(std::thread::Builder::new().name("fastfm-index".into()).spawn(move || run(cfg, h, st, counter, cancel, ctx, force_rebuild)).expect("index thread"));
    }

    /// 停止背景工作（會先存檔）。
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }

    /// 設定改變時呼叫；回傳是否重新啟動。
    pub fn apply_cfg(&mut self, cfg: IndexCfg, ctx: &egui::Context) -> bool {
        if cfg == self.cfg {
            return false;
        }
        let rebuild = cfg.roots != self.cfg.roots || cfg.excludes != self.cfg.excludes;
        let restart = rebuild || cfg.enabled != self.cfg.enabled || cfg.use_mft != self.cfg.use_mft;
        let lazy_only = !restart && cfg.lazy != self.cfg.lazy;
        self.cfg = cfg;
        if lazy_only {
            if !self.cfg.lazy && !self.running() && !self.is_ready() {
                self.start(ctx, false);
            }
            return false;
        }
        self.stop();
        self.h.ready.store(false, Ordering::Release);
        *self.h.shared.write().unwrap() = Index::new();
        if !self.cfg.enabled {
            self.status.lock().unwrap().phase = Phase::Off;
            return true;
        }
        if rebuild {
            let _ = std::fs::remove_file(&self.cfg.file);
        }
        self.status.lock().unwrap().phase = Phase::Idle;
        if !self.cfg.lazy || rebuild {
            self.start(ctx, rebuild);
        }
        true
    }

    pub fn rebuild(&mut self, ctx: &egui::Context) {
        self.stop();
        self.h.ready.store(false, Ordering::Release);
        *self.h.shared.write().unwrap() = Index::new();
        let _ = std::fs::remove_file(&self.cfg.file);
        self.start(ctx, true);
    }

    pub fn delete_file(&mut self) {
        self.stop();
        self.h.ready.store(false, Ordering::Release);
        *self.h.shared.write().unwrap() = Index::new();
        let _ = std::fs::remove_file(&self.cfg.file);
        let mut s = self.status.lock().unwrap();
        s.phase = if self.cfg.enabled { Phase::Idle } else { Phase::Off };
        s.items = 0;
        s.mem = 0;
        s.file_size = 0;
    }

    /// 狀態列文字（工作中才有）。
    pub fn busy_text(&self) -> Option<String> {
        let n = self.progress();
        match self.status().phase {
            Phase::Loading => Some("載入搜尋索引…".into()),
            Phase::Mft(r) => Some(format!("讀取 {} 主檔案表… {} 項", r, fmt_n(n))),
            Phase::Building(r) => Some(format!("建立搜尋索引（{}）… {} 項", r, fmt_n(n))),
            Phase::Syncing => Some("更新搜尋索引（補上離線期間的變動）…".into()),
            _ => None,
        }
    }
}

impl Drop for IndexSvc {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn fmt_n(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn set_phase(st: &Mutex<Status>, p: Phase, ctx: &egui::Context) {
    st.lock().unwrap().phase = p;
    ctx.request_repaint();
}

fn publish(h: &IndexHandle, st: &Mutex<Status>, idx: Index, ms: u64, how: &str) {
    let (items, mem) = (idx.len(), idx.memory_bytes());
    *h.shared.write().unwrap() = idx;
    h.ready.store(true, Ordering::Release);
    let mut s = st.lock().unwrap();
    s.items = items;
    s.mem = mem;
    s.last_ms = ms;
    s.how = how.to_string();
}

fn save(h: &IndexHandle, st: &Mutex<Status>, file: &Path) {
    let r = h.shared.read().unwrap().save(file);
    match r {
        Ok(sz) => {
            st.lock().unwrap().file_size = sz;
            crate::log(&format!("index saved bytes={} file={}", sz, file.display()));
        }
        Err(e) => crate::log(&format!("index save failed: {}", e)),
    }
}

fn update_counts(h: &IndexHandle, st: &Mutex<Status>) {
    let (items, mem) = {
        let g = h.shared.read().unwrap();
        (g.len(), g.memory_bytes())
    };
    let mut s = st.lock().unwrap();
    s.items = items;
    s.mem = mem;
}

fn run(cfg: IndexCfg, h: IndexHandle, st: Arc<Mutex<Status>>, counter: Arc<AtomicU64>, cancel: Arc<AtomicBool>, ctx: egui::Context, force: bool) {
    let roots = cfg.effective_roots();
    let excludes: Vec<String> = cfg.excludes.iter().filter(|e| !e.trim().is_empty()).map(|e| norm_key(Path::new(e.trim()))).collect();
    let opts = WalkOpts { excludes: &excludes, cancel: &cancel, counter: &counter, threads: WalkOpts::default_threads(), meta: true };
    let use_mft = cfg.use_mft && is_elevated();
    let t0 = Instant::now();
    let mut loaded = false;
    if !force && cfg.file.exists() {
        set_phase(&st, Phase::Loading, &ctx);
        match Index::load(&cfg.file) {
            Ok(i) => {
                let want: HashSet<String> = roots.iter().map(|r| norm_key(r)).collect();
                let have: HashSet<String> = i.roots.iter().map(|r| norm_key(&r.path)).collect();
                if want == have && i.has_meta() {
                    st.lock().unwrap().file_size = std::fs::metadata(&cfg.file).map(|m| m.len()).unwrap_or(0);
                    publish(&h, &st, i, t0.elapsed().as_millis() as u64, "從索引檔載入");
                    loaded = true;
                    crate::log(&format!("index loaded items={} ms={}", h.shared.read().unwrap().len(), t0.elapsed().as_millis()));
                }
            }
            Err(e) => crate::log(&format!("index load failed: {}", e)),
        }
        ctx.request_repaint();
    }
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    #[cfg(windows)]
    let mut journals: Vec<(PathBuf, u64, i64)> = Vec::new();
    if !loaded {
        #[cfg(windows)]
        if use_mft {
            let mut idx = Index::new();
            let mut ok = false;
            for r in &roots {
                if fastfm_core::ntfs::fs_name(r) != "NTFS" {
                    continue;
                }
                set_phase(&st, Phase::Mft(r.display().to_string()), &ctx);
                let res = (|| -> std::io::Result<()> {
                    let v = fastfm_core::ntfs::Volume::open(r)?;
                    let (jid, next) = v.journal()?;
                    let rf = v.root_frn()?;
                    let recs = v.enum_mft(next, &cancel, &counter)?;
                    idx.add_root_from_mft(r, rf, recs, &excludes);
                    journals.push((r.clone(), jid, next));
                    Ok(())
                })();
                match res {
                    Ok(()) => ok = true,
                    Err(e) => crate::log(&format!("mft {} failed: {}", r.display(), e)),
                }
            }
            if ok && !cancel.load(Ordering::Relaxed) {
                // 只有名稱的索引先給搜尋用，完整資訊在下面背景補上
                publish(&h, &st, idx, t0.elapsed().as_millis() as u64, "NTFS 主檔案表（大小與日期補齊中）");
                ctx.request_repaint();
            }
        }
        counter.store(0, Ordering::Relaxed);
        let stc = st.clone();
        let ctxc = ctx.clone();
        let t1 = Instant::now();
        #[allow(unused_mut)]
        let mut idx = Index::build(&roots, &opts, &move |r| set_phase(&stc, Phase::Building(r.display().to_string()), &ctxc));
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        #[cfg(windows)]
        for (r, jid, next) in &journals {
            if let Some(ri) = idx.root_info_mut(r) {
                ri.journal = *jid;
                ri.usn = *next;
            }
        }
        crate::log(&format!("index built items={} ms={} mem={}", idx.len(), t1.elapsed().as_millis(), idx.memory_bytes()));
        publish(&h, &st, idx, t1.elapsed().as_millis() as u64, if use_mft { "NTFS 主檔案表＋完整走訪" } else { "完整走訪" });
        save(&h, &st, &cfg.file);
    } else {
        set_phase(&st, Phase::Syncing, &ctx);
        #[allow(unused_mut)]
        let mut caught = false;
        #[cfg(windows)]
        if use_mft {
            caught = usn_catch_up(&h, &roots, &opts);
        }
        let mut changed = caught;
        if !caught {
            let t2 = Instant::now();
            let n = Index::reconcile(&h.shared, &opts);
            changed = n > 0;
            crate::log(&format!("index reconcile changed={} ms={}", n, t2.elapsed().as_millis()));
        }
        update_counts(&h, &st);
        if changed || !loaded {
            save(&h, &st, &cfg.file);
        } else if let Ok(m) = std::fs::metadata(&cfg.file) {
            st.lock().unwrap().file_size = m.len();
        }
    }
    set_phase(&st, Phase::Ready, &ctx);
    {
        let s = st.lock().unwrap();
        crate::log(&format!("index ready items={} mem={} file={} how={}", s.items, s.mem, s.file_size, s.how));
    }
    watch_loop(&cfg, &roots, &h, &st, &opts, &cancel, &ctx, use_mft);
}

/// 用 USN Journal 補上離線期間的變動；Journal 不連續時回 false（改用資料夾時間比對）。
#[cfg(windows)]
fn usn_catch_up(h: &IndexHandle, roots: &[PathBuf], opts: &WalkOpts) -> bool {
    let saved: Vec<(PathBuf, u64, i64)> = h.shared.read().unwrap().roots.iter().map(|r| (r.path.clone(), r.journal, r.usn)).collect();
    let mut all_ok = true;
    for r in roots {
        let Some((_, jid, usn)) = saved.iter().find(|(p, _, _)| norm_key(p) == norm_key(r)).cloned() else {
            all_ok = false;
            continue;
        };
        if jid == 0 {
            all_ok = false;
            continue;
        }
        let ok = (|| -> std::io::Result<bool> {
            let v = fastfm_core::ntfs::Volume::open(r)?;
            let (cur, _) = v.journal()?;
            if cur != jid {
                return Ok(false);
            }
            let (changes, next) = v.read_changes(jid, usn)?;
            let paths = fastfm_core::ntfs::changed_paths(&v, &changes);
            Index::refresh_paths(&h.shared, &paths, opts);
            if let Some(ri) = h.shared.write().unwrap().root_info_mut(r) {
                ri.usn = next;
            }
            Ok(true)
        })();
        if !matches!(ok, Ok(true)) {
            all_ok = false;
        }
    }
    all_ok
}

#[allow(clippy::too_many_arguments)]
fn watch_loop(cfg: &IndexCfg, roots: &[PathBuf], h: &IndexHandle, st: &Mutex<Status>, opts: &WalkOpts, cancel: &AtomicBool, ctx: &egui::Context, use_mft: bool) {
    let idx_dir = cfg.file.parent().map(norm_key).unwrap_or_default();
    let mut last_save = Instant::now();
    let mut dirty = false;
    #[cfg(windows)]
    if use_mft {
        let vols: Vec<fastfm_core::ntfs::Volume> = roots.iter().filter_map(|r| fastfm_core::ntfs::Volume::open(r).ok()).collect();
        if !vols.is_empty() {
            st.lock().unwrap().watching = "USN Journal".into();
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1000));
                for v in &vols {
                    let (jid, usn) = {
                        let g = h.shared.read().unwrap();
                        let k = norm_key(&v.root);
                        g.roots.iter().find(|r| norm_key(&r.path) == k).map(|r| (r.journal, r.usn)).unwrap_or((0, 0))
                    };
                    if jid == 0 {
                        continue;
                    }
                    match v.read_changes(jid, usn) {
                        Ok((ch, next)) => {
                            if !ch.is_empty() {
                                let paths: Vec<PathBuf> = fastfm_core::ntfs::changed_paths(v, &ch).into_iter().filter(|p| !norm_key(p).starts_with(&idx_dir)).collect();
                                if Index::refresh_paths(&h.shared, &paths, opts) > 0 {
                                    dirty = true;
                                    update_counts(h, st);
                                    ctx.request_repaint();
                                }
                            }
                            if let Some(ri) = h.shared.write().unwrap().root_info_mut(&v.root) {
                                ri.usn = next;
                            }
                        }
                        Err(e) => {
                            crate::log(&format!("usn read failed {}: {}", v.root.display(), e));
                            Index::reconcile(&h.shared, opts);
                            if let Ok((j, n)) = v.journal() {
                                if let Some(ri) = h.shared.write().unwrap().root_info_mut(&v.root) {
                                    ri.journal = j;
                                    ri.usn = n;
                                }
                            }
                            dirty = true;
                        }
                    }
                }
                if dirty && last_save.elapsed() > Duration::from_secs(300) {
                    save(h, st, &cfg.file);
                    dirty = false;
                    last_save = Instant::now();
                }
            }
            save(h, st, &cfg.file);
            return;
        }
    }
    let _ = use_mft;
    use notify::Watcher;
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut w = match notify::recommended_watcher(move |e| {
        let _ = tx.send(e);
    }) {
        Ok(w) => w,
        Err(e) => {
            crate::log(&format!("index watcher failed: {}", e));
            idle_until_cancel(h, st, &cfg.file, cancel, dirty);
            return;
        }
    };
    let mut n = 0;
    for r in roots {
        if w.watch(r, notify::RecursiveMode::Recursive).is_ok() {
            n += 1;
        }
    }
    st.lock().unwrap().watching = format!("ReadDirectoryChangesW（{} 個磁碟）", n);
    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut rescan = false;
    let mut first = None::<Instant>;
    let mut last = Instant::now();
    while !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(ev)) => {
                if ev.need_rescan() {
                    rescan = true;
                }
                if !matches!(ev.kind, notify::EventKind::Access(_)) {
                    for p in ev.paths {
                        if !idx_dir.is_empty() && norm_key(&p).starts_with(&idx_dir) {
                            continue;
                        }
                        pending.insert(p);
                    }
                }
                first.get_or_insert_with(Instant::now);
                last = Instant::now();
            }
            Ok(Err(_)) => {
                // 監看錯誤（通常是緩衝溢位）：用資料夾時間比對補上
                rescan = true;
                first.get_or_insert_with(Instant::now);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let due = first.map(|f| last.elapsed() > Duration::from_millis(300) || f.elapsed() > Duration::from_secs(2)).unwrap_or(false);
        if due {
            first = None;
            let paths: Vec<PathBuf> = pending.drain().collect();
            let mut changed = Index::refresh_paths(&h.shared, &paths, opts);
            if rescan {
                rescan = false;
                changed += Index::reconcile(&h.shared, opts);
            }
            if changed > 0 {
                dirty = true;
                update_counts(h, st);
                ctx.request_repaint();
            }
        }
        if dirty && last_save.elapsed() > Duration::from_secs(300) {
            save(h, st, &cfg.file);
            dirty = false;
            last_save = Instant::now();
        }
    }
    drop(w);
    if dirty {
        save(h, st, &cfg.file);
    }
}

fn idle_until_cancel(h: &IndexHandle, st: &Mutex<Status>, file: &Path, cancel: &AtomicBool, dirty: bool) {
    while !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(200));
    }
    if dirty {
        save(h, st, file);
    }
}

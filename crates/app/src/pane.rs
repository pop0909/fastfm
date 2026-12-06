//! 窗格與分頁：背景列舉、虛擬化（詳細資料／清單／大圖示）、框選、拖放、行內改名、麵包屑網址列。
use crate::layout::{GroupSpan, Layout};
use crate::platform;
use crate::props::PropCache;
use crate::settings::{Settings, ViewMode};
use crate::winshell::{self, DriveInfo};
use fastfm_core::group::{DateCtx, GroupBy};
use fastfm_core::recycle::BinItem;
use std::collections::HashMap;
use crate::testhook::rec;
use crate::theme;
use crate::thumbs::{wants_thumb, Thumbs};
use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;
use crate::idxsvc::IndexHandle;
use fastfm_core::listing::{list_dir_stream, sorted_indices, Entry, ListMsg, SortKey};
use fastfm_core::archive::{split_zip_path, ZipIndex};
use fastfm_core::filter::{EntryFilter, KindCat};
use fastfm_core::search::{search_stream_filtered, Matcher, SearchQuery, SearchStats};
use fastfm_core::util::{format_size, format_time};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub enum Msg {
    List(ListMsg),
    Found(Vec<Entry>),
    SearchDone(Result<SearchStats, String>),
    /// 索引搜尋完成：(符合總數, 顯示數, 索引項目數, 耗時 ms, 是否為內容搜尋)
    IndexDone { total: usize, shown: usize, items: usize, ms: f64 },
    Zip(Arc<ZipIndex>),
    /// 本機：常用資料夾 + 磁碟資訊
    Root(Vec<PathBuf>, Vec<DriveInfo>),
    Bin(Result<Vec<BinItem>, String>),
    Shares(String, Result<Vec<String>, String>),
}

/// 分組標題高度
pub const GROUP_HDR_H: f32 = 30.0;
/// 本機頁磁碟磚高度
pub const TILE_H: f32 = 68.0;
pub const TILE_W: f32 = 290.0;
/// 一次最多顯示的搜尋結果
pub const SEARCH_LIMIT: usize = 100_000;

/// 拖曳中的分頁
pub struct TabDrag {
    pub pane: usize,
    pub idx: usize,
    /// 來源視窗（0＝主視窗）
    pub win: u64,
}

/// 正在繪製的視窗（0＝主視窗）；分頁拖曳時記下來源視窗
pub static CUR_WIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 目前視窗（egui 的 data/記憶體是所有視窗共用的：明確的 Id 要加上視窗編號）
pub fn wid() -> u64 {
    CUR_WIN.load(std::sync::atomic::Ordering::Relaxed)
}

/// 搜尋篩選的輸入欄位（文字形式，套用時才解析）
#[derive(Default, Clone)]
pub struct FilterUi {
    pub min_size: String,
    pub max_size: String,
    pub after: String,
    pub before: String,
    pub kind: Option<KindCat>,
    pub dirs_only: bool,
    pub content: bool,
}

impl FilterUi {
    pub fn to_filter(&self, tz: i64) -> EntryFilter {
        EntryFilter {
            min_size: fastfm_core::filter::parse_size(&self.min_size),
            max_size: fastfm_core::filter::parse_size(&self.max_size),
            after: fastfm_core::filter::parse_date(&self.after, tz),
            before: fastfm_core::filter::parse_date(&self.before, tz).map(|d| d + 86400),
            kind: self.kind,
            dirs_only: self.dirs_only,
        }
    }
    pub fn active(&self) -> bool {
        self.content || !self.to_filter(0).is_empty()
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Mode {
    Dir,
    Search,
}

/// 拖曳中的檔案
pub struct DragPayload {
    pub paths: Vec<PathBuf>,
    /// 從資源回收筒拖出來的項目（paths 是它們的原始路徑，只用來顯示數量與名稱）
    pub bin: Option<Vec<BinItem>>,
}

/// 窗格回報給 App 的動作
pub enum Action {
    Activate,
    OpenFile(PathBuf),
    OpenWith(PathBuf),
    /// 以系統管理員身分執行（exe/bat/cmd，UAC）
    RunAsAdmin(PathBuf),
    OpenInNewTab(PathBuf),
    OpenInOtherPane(PathBuf),
    Copy,
    Cut,
    Paste,
    Trash,
    Rename,
    RenameCommit(PathBuf, String),
    BatchRename,
    NewFolder,
    CopyPath,
    Reveal(PathBuf),
    Properties,
    ShellMenu,
    Pin(PathBuf),
    Drop { paths: Vec<PathBuf>, dest: PathBuf, mov: bool },
    /// 把資源回收筒的項目拖進資料夾：搬出來（原始名稱），不是還原到原位置
    BinDrop { items: Vec<BinItem>, dest: PathBuf },
    /// 解壓縮 zip（to_folder：解到同名資料夾）
    Extract { zip: PathBuf, to_folder: bool },
    Compress,
    /// 資源回收筒：還原選取項目到原位置
    BinRestore,
    /// 資源回收筒：永久刪除選取項目（二次確認）
    BinPurge,
    /// 清空資源回收筒（二次確認）
    BinEmpty,
    /// 把這個窗格的第 n 個分頁移到新視窗
    TabToNewWindow(usize),
    /// 新增 ▸ 系統登錄的檔案類型
    NewItem(fastfm_core::shellnew::NewItem),
    /// 新增 ▸ 捷徑（開啟建立捷徑對話框）
    NewShortcut,
    /// 把剪貼簿的項目貼成捷徑
    PasteShortcut,
    /// 為選取的項目在同一資料夾建立捷徑
    CreateShortcut,
    /// 在終端機中開啟（None＝目前資料夾）
    OpenTerminal(Option<PathBuf>),
    /// 開啟檔案的方式 ▸ 指定的程式
    OpenWithApp(String),
    /// 傳送到 ▸ 目標
    SendTo(PathBuf),
    Share,
    SelectAll,
    Undo,
    Redo,
}

struct Restore {
    selected: HashSet<String>,
    cursor: Option<String>,
    scroll: f32,
}

struct BoxSel {
    start: Pos2, // 內容座標
    base: HashSet<u32>,
}

pub struct Tab {
    pub path: PathBuf,
    pub back: Vec<PathBuf>,
    pub fwd: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    pub view: Vec<u32>,
    view_dirty: bool,
    last_sort: Instant,
    pub sort: SortKey,
    pub desc: bool,
    pub filter: String,
    pub show_hidden: bool,
    pub selected: HashSet<u32>,
    pub cursor: Option<usize>,
    anchor: Option<usize>,
    pub loading: bool,
    rx: Option<mpsc::Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    pub addr: String,
    pub editing_addr: bool,
    addr_first: bool,
    pub status: String,
    pub search_text: String,
    pub search_regex: bool,
    pub use_index: bool,
    /// 邊打邊搜尋：這個時間到了就用索引重新搜尋
    pub live_due: Option<Instant>,
    pub mode: Mode,
    pub search_root: PathBuf,
    t0: Instant,
    pub pending_select: Option<String>,
    restore: Option<Restore>,
    scroll_set: Option<f32>,
    scroll_offset: f32,
    view_h: f32,
    view_w: f32,
    viewport: Rect,
    pub per_line: usize,
    last_line_h: f32,
    pub last_list_ms: Option<(usize, f64, f64)>,
    pub error: Option<String>,
    pub view_mode: ViewMode,
    pub renaming: Option<(u32, String, bool)>,
    box_sel: Option<BoxSel>,
    pub pending_rename: bool,
    pub last_auto: Instant,
    last_click: Option<usize>,
    pub filter_ui: FilterUi,
    /// 目前瀏覽的 zip（路徑在壓縮檔內時）
    pub zip: Option<Arc<ZipIndex>>,
    pub in_zip: bool,
    /// 清單檢視：直向排列（一欄一欄往右）
    col_major: bool,
    vis_cols: usize,
    addr_cache: Option<(PathBuf, Vec<String>)>,
    pub addr_sugg: Vec<String>,
    pub addr_sel: Option<usize>,
    addr_sugg_for: String,
    sugg_rect: Rect,
    /// 每資料夾檢視記憶：上次套用的資料夾與當時狀態
    pub fv_path: Option<PathBuf>,
    pub fv_snap: Option<(ViewMode, SortKey, bool)>,
    /// 上一格的版面（ensure_visible、測試用）
    pub layout: Layout,
    pub group_by: GroupBy,
    /// 使用者在這個分頁自己選過分組（不跟設定的預設值）
    pub group_explicit: bool,
    pub groups: Vec<GroupSpan>,
    pub collapsed: HashSet<String>,
    pub drive_info: HashMap<PathBuf, DriveInfo>,
    /// 資源回收筒項目（與 entries 同索引）
    pub bin_items: Vec<BinItem>,
    pub in_bin: bool,
    /// 目前 view 是依哪種分組建立的
    grouped_as: Option<GroupBy>,
}

impl Tab {
    pub fn new(path: PathBuf, ctx: &egui::Context, show_hidden: bool, view_mode: ViewMode) -> Tab {
        let mut t = Tab {
            addr: addr_text(&path),
            path,
            back: vec![],
            fwd: vec![],
            entries: vec![],
            view: vec![],
            view_dirty: false,
            last_sort: Instant::now(),
            sort: SortKey::Name,
            desc: false,
            filter: String::new(),
            show_hidden,
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            loading: false,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            editing_addr: false,
            addr_first: false,
            status: String::new(),
            search_text: String::new(),
            search_regex: false,
            use_index: true,
            live_due: None,
            mode: Mode::Dir,
            search_root: PathBuf::new(),
            t0: Instant::now(),
            pending_select: None,
            restore: None,
            scroll_set: None,
            scroll_offset: 0.0,
            view_h: 400.0,
            view_w: 600.0,
            viewport: Rect::NOTHING,
            per_line: 1,
            last_line_h: 28.0,
            last_list_ms: None,
            error: None,
            view_mode,
            renaming: None,
            box_sel: None,
            pending_rename: false,
            last_auto: Instant::now(),
            last_click: None,
            filter_ui: FilterUi::default(),
            zip: None,
            in_zip: false,
            col_major: false,
            vis_cols: 1,
            addr_cache: None,
            addr_sugg: vec![],
            addr_sel: None,
            addr_sugg_for: String::new(),
            sugg_rect: Rect::NOTHING,
            fv_path: None,
            fv_snap: None,
            layout: Layout::default(),
            group_by: GroupBy::None,
            group_explicit: false,
            groups: vec![],
            collapsed: HashSet::new(),
            drive_info: HashMap::new(),
            bin_items: vec![],
            in_bin: false,
            grouped_as: None,
        };
        t.load(ctx);
        t
    }

    pub fn title(&self) -> String {
        if self.mode == Mode::Search {
            return format!("{}：{}", if self.filter_ui.content { "內容" } else { "搜尋" }, self.search_text);
        }
        if platform::is_root_view(&self.path) {
            return "本機".into();
        }
        if platform::is_bin(&self.path) {
            return "資源回收筒".into();
        }
        match self.path.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        }
    }

    pub fn set_addr_first(&mut self) {
        self.addr_first = true;
    }

    pub fn navigate(&mut self, p: PathBuf, ctx: &egui::Context) {
        self.filter.clear();
        self.search_text.clear();
        if p != self.path || self.mode == Mode::Search {
            self.back.push(self.path.clone());
            self.fwd.clear();
        }
        self.path = p;
        self.mode = Mode::Dir;
        self.load(ctx);
    }
    pub fn go_back(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.back.pop() {
            self.filter.clear();
            let cur = std::mem::replace(&mut self.path, p);
            self.pending_select = cur.file_name().map(|n| n.to_string_lossy().into_owned());
            self.fwd.push(cur);
            self.mode = Mode::Dir;
            self.load(ctx);
        }
    }
    pub fn go_fwd(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.fwd.pop() {
            self.filter.clear();
            let cur = std::mem::replace(&mut self.path, p);
            self.back.push(cur);
            self.mode = Mode::Dir;
            self.load(ctx);
        }
    }
    pub fn go_up(&mut self, ctx: &egui::Context) {
        if self.mode == Mode::Search {
            self.mode = Mode::Dir;
            self.load(ctx);
            return;
        }
        let unc = fastfm_core::unc::parse_unc(&self.path.to_string_lossy());
        let up = if platform::is_bin(&self.path) {
            PathBuf::new()
        } else if let Some(u) = unc.filter(|u| u.rest.is_empty()) {
            // \\server\share → \\server → 本機
            u.parent().map(|p| PathBuf::from(p.to_string_path())).unwrap_or_default()
        } else {
            match self.path.parent() {
                Some(p) => p.to_path_buf(),
                None if !platform::is_root_view(&self.path) => PathBuf::new(),
                None => return,
            }
        };
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.path.display().to_string());
        self.navigate(up, ctx);
        self.pending_select = Some(name);
    }

    pub fn reload(&mut self, ctx: &egui::Context) {
        if self.mode == Mode::Dir {
            if self.pending_select.is_none() {
                self.pending_select = self.cursor_entry().map(|e| e.name().into_owned());
            }
            self.load(ctx);
        }
    }

    /// 自動重新整理用：保留選取、游標與捲動位置
    pub fn reload_soft(&mut self, ctx: &egui::Context) {
        if self.mode != Mode::Dir || self.loading || self.renaming.is_some() {
            return;
        }
        let selected = self.selected.iter().map(|&i| self.entries[i as usize].name().into_owned()).collect();
        let cursor = self.cursor_entry().map(|e| e.name().into_owned());
        let scroll = self.scroll_offset;
        // 自動重新整理不可打斷正在輸入的網址列
        let editing = self.editing_addr.then(|| std::mem::take(&mut self.addr));
        self.load(ctx);
        if let Some(a) = editing {
            self.addr = a;
            self.editing_addr = true;
        }
        self.restore = Some(Restore { selected, cursor, scroll });
        self.scroll_set = None;
    }

    fn reset(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.entries = Vec::new();
        self.view = Vec::new();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.scroll_set = Some(0.0);
        self.error = None;
        self.restore = None;
        self.renaming = None;
        self.box_sel = None;
        self.t0 = Instant::now();
    }

    pub fn load(&mut self, ctx: &egui::Context) {
        self.reset();
        self.addr = addr_text(&self.path);
        self.editing_addr = false;
        self.in_bin = false;
        self.bin_items.clear();
        let virt: Option<Box<dyn FnOnce() -> Msg + Send>> = if platform::is_root_view(&self.path) {
            // 本機：磁碟資訊在背景讀（光碟機、離線網路磁碟機可能很慢）
            Some(Box::new(|| {
                let quick = ["desktop", "downloads", "documents", "pictures", "videos", "music"]
                    .iter()
                    .filter_map(|k| platform::known_folder(k))
                    .filter(|p| p.is_dir())
                    .collect();
                Msg::Root(quick, winshell::drive_infos())
            }))
        } else if platform::is_bin(&self.path) {
            self.in_bin = true;
            Some(Box::new(|| Msg::Bin(crate::recyclebin::bin().list())))
        } else if let Some(u) = fastfm_core::unc::parse_unc(&self.path.to_string_lossy()).filter(|u| u.is_server_only()) {
            let server = u.server.clone();
            Some(Box::new(move || {
                let r = winshell::net_shares(&server);
                Msg::Shares(server, r)
            }))
        } else {
            None
        };
        if let Some(job) = virt {
            self.zip = None;
            self.in_zip = false;
            self.loading = true;
            self.status = "讀取中…".into();
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(job());
                ctx2.request_repaint();
            });
            return;
        }
        self.loading = true;
        self.status = "讀取中…".into();
        // 壓縮檔：像資料夾一樣瀏覽
        let zsplit = if self.path.is_dir() { None } else { split_zip_path(&self.path) };
        self.in_zip = zsplit.is_some();
        if let Some((zp, inner)) = zsplit {
            if let Some(z) = self.zip.clone().filter(|z| z.zip_path == zp) {
                self.load_zip_listing(&z, &inner);
                return;
            }
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                let t0 = Instant::now();
                match ZipIndex::open(&zp) {
                    Ok(z) => {
                        let z = Arc::new(z);
                        let kids = z.children(&inner);
                        let ok = z.is_dir(&inner);
                        let _ = tx.send(Msg::Zip(z));
                        if ok {
                            let _ = tx.send(Msg::List(ListMsg::Batch(kids)));
                            let _ = tx.send(Msg::List(ListMsg::Done { elapsed: t0.elapsed(), errors: 0 }));
                        } else {
                            let _ = tx.send(Msg::List(ListMsg::Error("壓縮檔內沒有這個資料夾".into())));
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::List(ListMsg::Error(e)));
                    }
                }
                ctx2.request_repaint();
            });
            return;
        }
        self.zip = None;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let c = self.cancel.clone();
        let p = self.path.clone();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            list_dir_stream(&p, &c, 4096, |m| {
                let _ = tx.send(Msg::List(m));
                ctx2.request_repaint();
            });
        });
    }

    fn load_zip_listing(&mut self, z: &Arc<ZipIndex>, inner: &str) {
        self.loading = false;
        if z.is_dir(inner) {
            self.entries = z.children(inner);
            self.status = format!("{} 個項目（zip 壓縮檔）", self.entries.len());
        } else {
            self.error = Some("壓縮檔內沒有這個資料夾".into());
            self.status = "無法開啟".into();
        }
        self.view_dirty = true;
        self.rebuild_view();
    }

    /// 這個項目可以「進入」（資料夾或 zip 檔）
    pub fn enterable(e: &Entry) -> bool {
        e.is_dir || fastfm_core::archive::is_zip_name(&e.path) && std::fs::metadata(&e.path).map(|m| m.is_file()).unwrap_or(false)
    }

    pub fn start_search(&mut self, ctx: &egui::Context, index: Option<IndexHandle>) {
        let q = SearchQuery {
            pattern: self.search_text.clone(),
            mode: if self.search_regex { fastfm_core::search::MatchMode::Regex } else { fastfm_core::search::MatchMode::Substring },
            case_sensitive: false,
        };
        if let Err(e) = Matcher::new(&q) {
            self.status = format!("搜尋條件錯誤：{}", e);
            return;
        }
        let root = if self.mode == Mode::Search { self.search_root.clone() } else { self.path.clone() };
        if platform::is_bin(&root) || fastfm_core::unc::parse_unc(&root.to_string_lossy()).map(|u| u.is_server_only()).unwrap_or(false) {
            self.status = "這裡不支援搜尋".into();
            return;
        }
        if self.in_zip {
            self.status = "壓縮檔內不支援遞迴搜尋（可直接在搜尋框輸入文字篩選）".into();
            return;
        }
        let filter = self.filter_ui.to_filter(local_offset_secs());
        let content = self.filter_ui.content;
        if content && self.search_text.trim().is_empty() {
            self.status = "請輸入要在檔案內容中搜尋的文字".into();
            return;
        }
        if self.mode == Mode::Dir {
            self.back.push(self.path.clone());
            self.fwd.clear();
        }
        self.reset();
        self.filter.clear();
        self.mode = Mode::Search;
        self.search_root = root.clone();
        self.loading = true;
        self.live_due = None;
        self.status = "搜尋中…".into();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let c = self.cancel.clone();
        let ctx2 = ctx.clone();
        let idx = index.filter(|h| self.use_index && h.is_ready());
        let all = platform::is_root_view(&root);
        std::thread::spawn(move || {
            let tx2 = std::sync::Mutex::new(tx.clone());
            let ctx3 = ctx2.clone();
            let sink = move |b| {
                let _ = tx2.lock().unwrap().send(Msg::Found(b));
                ctx3.request_repaint();
            };
            let scope = if all { None } else { Some(root.as_path()) };
            // 1. 索引（就緒且搜尋位置在索引範圍內）
            if let Some(h) = idx {
                let g = h.shared.read().unwrap();
                if content {
                    if let Ok(files) = g.list_files(scope, &filter, 2_000_000, &c) {
                        drop(g);
                        let cq = fastfm_core::content::ContentQuery::new(&q.pattern);
                        let r = fastfm_core::content::content_search_entries(files.ents, &cq, &c, 100_000, &sink);
                        let _ = tx.send(Msg::SearchDone(r));
                        ctx2.request_repaint();
                        return;
                    }
                } else if let Ok(out) = g.search(&q, scope, &filter, SEARCH_LIMIT, &c) {
                    let items = g.len();
                    drop(g);
                    let (total, shown, ms) = (out.total, out.ents.len(), out.elapsed.as_secs_f64() * 1000.0);
                    let _ = tx.send(Msg::Found(out.ents));
                    let _ = tx.send(Msg::IndexDone { total, shown, items, ms });
                    ctx2.request_repaint();
                    return;
                }
            }
            // 2. 直接掃描（本機＝所有固定磁碟）
            let roots = if all { crate::idxsvc::fixed_drives() } else { vec![root.clone()] };
            let mut tot = SearchStats::default();
            let mut err = None;
            for r in roots {
                let res = if content {
                    let cq = fastfm_core::content::ContentQuery::new(&q.pattern);
                    fastfm_core::content::content_search_stream(&r, &cq, &filter, &c, 100_000, &sink)
                } else {
                    search_stream_filtered(&r, &q, &filter, &c, SEARCH_LIMIT as u64, &sink)
                };
                match res {
                    Ok(s) => {
                        tot.scanned += s.scanned;
                        tot.matched += s.matched;
                        tot.elapsed += s.elapsed;
                    }
                    Err(e) => err = Some(e),
                }
            }
            let _ = tx.send(Msg::SearchDone(match err {
                Some(e) if tot.scanned == 0 => Err(e),
                _ => Ok(tot),
            }));
            ctx2.request_repaint();
        });
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = self.rx.take() {
            let mut done = false;
            while let Ok(m) = rx.try_recv() {
                changed = true;
                match m {
                    Msg::List(ListMsg::Batch(b)) | Msg::Found(b) => {
                        self.entries.extend(b);
                        self.view_dirty = true;
                        self.status = if self.mode == Mode::Search {
                            format!("搜尋中… 已找到 {} 項", self.entries.len())
                        } else {
                            format!("讀取中… {} 項", self.entries.len())
                        };
                    }
                    Msg::List(ListMsg::Done { elapsed, errors }) => {
                        done = true;
                        self.loading = false;
                        let t_sort = Instant::now();
                        self.rebuild_view();
                        let sort_ms = t_sort.elapsed().as_secs_f64() * 1000.0;
                        let total = self.t0.elapsed().as_secs_f64() * 1000.0;
                        self.last_list_ms = Some((self.entries.len(), elapsed.as_secs_f64() * 1000.0, total));
                        self.status = format!(
                            "{} 個項目{}",
                            self.entries.len(),
                            if errors > 0 { format!("（{} 項無法讀取）", errors) } else { String::new() }
                        );
                        crate::log(&format!(
                            "list {} entries={} enum_ms={:.1} sort_ms={:.1} total_ms={:.1}",
                            self.path.display(),
                            self.entries.len(),
                            elapsed.as_secs_f64() * 1000.0,
                            sort_ms,
                            total
                        ));
                    }
                    Msg::List(ListMsg::Error(e)) => {
                        done = true;
                        self.loading = false;
                        self.error = Some(e.clone());
                        self.status = format!("無法開啟：{}", e);
                    }
                    Msg::Zip(z) => {
                        self.zip = Some(z);
                    }
                    Msg::Root(quick, drives) => {
                        done = true;
                        self.loading = false;
                        let dir = |p: PathBuf| Entry { path: p.into_boxed_path(), is_dir: true, size: 0, modified: i64::MIN, hidden: false };
                        self.entries = quick.into_iter().map(dir).collect();
                        self.entries.extend(drives.iter().map(|d| dir(d.path.clone())));
                        self.drive_info = drives.into_iter().map(|d| (d.path.clone(), d)).collect();
                        self.status = format!("{} 個磁碟", self.drive_info.len());
                        self.rebuild_view();
                    }
                    Msg::Bin(r) => {
                        done = true;
                        self.loading = false;
                        match r {
                            Ok(items) => {
                                self.entries = items
                                    .iter()
                                    .map(|b| Entry { path: b.original_path().into_boxed_path(), is_dir: b.is_dir, size: b.size.unwrap_or(0), modified: b.deleted, hidden: false })
                                    .collect();
                                let total: u64 = items.iter().filter_map(|b| b.size).sum();
                                self.status = format!("資源回收筒：{} 個項目，{}", items.len(), format_size(total));
                                self.bin_items = items;
                            }
                            Err(e) => {
                                self.error = Some(e.clone());
                                self.status = format!("無法讀取資源回收筒：{}", e);
                            }
                        }
                        self.rebuild_view();
                    }
                    Msg::Shares(server, r) => {
                        done = true;
                        self.loading = false;
                        match r {
                            Ok(v) => {
                                self.entries = v
                                    .into_iter()
                                    .map(|n| Entry { path: PathBuf::from(format!("\\\\{}\\{}", server, n)).into_boxed_path(), is_dir: true, size: 0, modified: i64::MIN, hidden: false })
                                    .collect();
                                self.status = format!("\\\\{}：{} 個共用資料夾", server, self.entries.len());
                            }
                            Err(e) => {
                                self.error = Some(e.clone());
                                self.status = e;
                            }
                        }
                        self.rebuild_view();
                    }
                    Msg::IndexDone { total, shown, items, ms } => {
                        done = true;
                        self.loading = false;
                        self.rebuild_view();
                        self.status = if total > shown {
                            format!("找到 {} 項，顯示前 {} 項（索引 {} 項・{:.0} ms）", total, shown, items, ms)
                        } else {
                            format!("找到 {} 項（索引 {} 項・{:.0} ms）", total, items, ms)
                        };
                        crate::log(&format!("index-search '{}' root={} total={} items={} ms={:.1}", self.search_text, self.search_root.display(), total, items, ms));
                    }
                    Msg::SearchDone(r) => {
                        done = true;
                        self.loading = false;
                        self.rebuild_view();
                        match r {
                            Ok(s) => {
                                self.status = format!("找到 {} 項（掃描 {} 項，{:.0} ms）", s.matched, s.scanned, s.elapsed.as_secs_f64() * 1000.0);
                                crate::log(&format!(
                                    "search '{}' root={} matched={} scanned={} ms={:.1}",
                                    self.search_text,
                                    self.search_root.display(),
                                    s.matched,
                                    s.scanned,
                                    s.elapsed.as_secs_f64() * 1000.0
                                ));
                            }
                            Err(e) => self.status = format!("搜尋失敗：{}", e),
                        }
                    }
                }
            }
            if !done {
                self.rx = Some(rx);
            }
        }
        if self.view_dirty && (!self.loading || self.last_sort.elapsed() > Duration::from_millis(150)) {
            self.rebuild_view();
            changed = true;
        }
        changed
    }

    pub fn mark_dirty(&mut self) {
        self.view_dirty = true;
    }

    /// 實際使用的分組（清單檢視不分組；本機頁固定依裝置類別）
    pub fn effective_group(&self) -> Option<GroupBy> {
        if platform::is_root_view(&self.path) && self.mode == Mode::Dir {
            return None;
        }
        if self.view_mode == ViewMode::List || self.group_by == GroupBy::None {
            return None;
        }
        Some(self.group_by)
    }

    /// 本機頁的分類：0 資料夾、1 裝置和磁碟機、2 網路位置
    fn root_cat(&self, e: &Entry) -> (u32, &'static str) {
        match self.drive_info.get(e.path.as_ref()) {
            None => (0, "資料夾"),
            Some(d) if d.kind == winshell::DriveKind::Network || d.remote.is_some() => (2, "網路位置"),
            Some(_) => (1, "裝置和磁碟機"),
        }
    }

    pub fn rebuild_view(&mut self) {
        let cur = self.cursor.and_then(|c| self.view.get(c).copied());
        let root = platform::is_root_view(&self.path) && self.mode == Mode::Dir;
        self.view = if root {
            // 本機頁維持「資料夾 → 磁碟」的原始順序
            (0..self.entries.len() as u32).collect()
        } else {
            sorted_indices(&self.entries, self.sort, self.desc, &self.filter, self.show_hidden || self.mode == Mode::Search)
        };
        self.groups.clear();
        self.grouped_as = if root { None } else { self.effective_group() };
        let groups: Option<Vec<(String, Vec<u32>)>> = if root {
            let mut gs: Vec<(u32, &str, Vec<u32>)> = vec![];
            for &i in &self.view {
                let (o, l) = self.root_cat(&self.entries[i as usize]);
                match gs.iter_mut().find(|g| g.0 == o) {
                    Some(g) => g.2.push(i),
                    None => gs.push((o, l, vec![i])),
                }
            }
            gs.sort_by_key(|g| g.0);
            Some(gs.into_iter().map(|g| (g.1.to_string(), g.2)).collect())
        } else if let Some(by) = self.effective_group() {
            let dc = DateCtx { now: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0), tz: local_offset_secs(), week_starts_sunday: true };
            Some(fastfm_core::group::group_view(&self.entries, &self.view, by, &dc).into_iter().map(|g| (g.label, g.items)).collect())
        } else {
            None
        };
        if let Some(gs) = groups {
            let mut v = Vec::with_capacity(self.view.len());
            for (label, items) in gs {
                let collapsed = self.collapsed.contains(&label);
                let start = v.len();
                if !collapsed {
                    v.extend_from_slice(&items);
                }
                self.groups.push(GroupSpan { label, start, len: v.len() - start, total: items.len(), collapsed });
            }
            // 收合的項目不能留在選取裡
            let keep: HashSet<u32> = v.iter().copied().collect();
            self.selected.retain(|i| keep.contains(i));
            self.view = v;
        }
        self.view_dirty = false;
        self.last_sort = Instant::now();
        self.cursor = cur.and_then(|ci| self.view.iter().position(|&v| v == ci));
        if !self.loading {
            if let Some(r) = self.restore.take() {
                for (pos, &i) in self.view.iter().enumerate() {
                    let n = self.entries[i as usize].name();
                    if r.selected.contains(n.as_ref()) {
                        self.selected.insert(i);
                    }
                    if r.cursor.as_deref() == Some(n.as_ref()) {
                        self.cursor = Some(pos);
                        self.anchor = Some(pos);
                    }
                }
                self.scroll_set = Some(r.scroll);
            }
            if let Some(name) = self.pending_select.take() {
                if let Some(pos) = self.view.iter().position(|&i| self.entries[i as usize].name() == name.as_str()) {
                    self.set_cursor(pos, false, false);
                    if std::mem::take(&mut self.pending_rename) {
                        self.start_rename();
                    }
                }
            }
        }
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor.and_then(|c| self.view.get(c)).map(|&i| &self.entries[i as usize])
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        if self.selected.is_empty() {
            return self.cursor_entry().map(|e| vec![e.path.to_path_buf()]).unwrap_or_default();
        }
        self.view.iter().filter(|i| self.selected.contains(i)).map(|&i| self.entries[i as usize].path.to_path_buf()).collect()
    }

    pub fn has_selection(&self) -> bool {
        !self.selected.is_empty()
    }

    fn line_h(&self, s: &Settings) -> f32 {
        match self.view_mode {
            ViewMode::Grid => s.icon_size + 52.0,
            _ => s.row_height,
        }
    }

    pub fn set_cursor(&mut self, pos: usize, ctrl: bool, shift: bool) {
        if self.view.is_empty() {
            return;
        }
        let pos = pos.min(self.view.len() - 1);
        if shift {
            let a = self.anchor.unwrap_or(pos);
            if !ctrl {
                self.selected.clear();
            }
            for p in a.min(pos)..=a.max(pos) {
                self.selected.insert(self.view[p]);
            }
        } else if ctrl {
            let id = self.view[pos];
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = Some(pos);
        } else {
            self.selected.clear();
            self.selected.insert(self.view[pos]);
            self.anchor = Some(pos);
        }
        self.cursor = Some(pos);
        self.ensure_visible(pos);
    }

    fn ensure_visible(&mut self, pos: usize) {
        if self.col_major {
            let per = self.per_line.max(1);
            let cw = LIST_CELL_W;
            let x = (pos / per) as f32 * cw;
            if x < self.scroll_offset {
                self.scroll_set = Some(x);
            } else if x + cw > self.scroll_offset + self.view_w {
                self.scroll_set = Some(x + cw - self.view_w);
            }
            return;
        }
        let r = if self.layout.grouped() || self.layout.n == self.view.len() {
            self.layout.item_rect(pos)
        } else {
            let lh = self.last_line_h;
            let y = (pos / self.per_line.max(1)) as f32 * lh;
            Rect::from_min_size(Pos2::new(0.0, y), Vec2::new(1.0, lh))
        };
        // 分組時第一列連同標題一起捲進來
        let top = if self.layout.grouped() && self.groups.iter().any(|g| g.start == pos && g.len > 0) { r.min.y - GROUP_HDR_H } else { r.min.y };
        if top < self.scroll_offset {
            self.scroll_set = Some(top.max(0.0));
        } else if r.max.y > self.scroll_offset + self.view_h {
            self.scroll_set = Some(r.max.y - self.view_h);
        }
    }

    pub fn select_all(&mut self) {
        self.selected = self.view.iter().copied().collect();
    }

    pub fn start_rename(&mut self) {
        if let Some(c) = self.cursor {
            let id = self.view[c];
            let name = self.entries[id as usize].name().into_owned();
            self.renaming = Some((id, name, true));
        }
    }

    /// 方向鍵等清單導覽（沒有文字框焦點時）
    pub fn handle_nav_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let n = self.view.len();
        let per = self.per_line.max(1);
        let page = if self.col_major { per * self.vis_cols.max(1) } else { (((self.view_h / self.last_line_h.max(1.0)) as usize).max(1)) * per };
        // 清單檢視為直向排列：上下＝前後一項，左右＝跳一欄
        let (vstep, hstep, hok) = if self.col_major { (1, per, true) } else { (per, 1, per > 1) };
        let (mods, keys) = ctx.input(|i| {
            let ks: Vec<Key> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, .. } => Some(*key),
                    _ => None,
                })
                .collect();
            (i.modifiers, ks)
        });
        for k in keys {
            let cur = self.cursor;
            let shift = mods.shift;
            if mods.alt {
                continue;
            }
            match k {
                Key::ArrowDown if n > 0 => self.set_cursor(cur.map(|c| (c + vstep).min(n - 1)).unwrap_or(0), false, shift),
                Key::ArrowUp if n > 0 => self.set_cursor(cur.map(|c| c.saturating_sub(vstep)).unwrap_or(0), false, shift),
                Key::ArrowRight if n > 0 && hok => self.set_cursor(cur.map(|c| (c + hstep).min(n - 1)).unwrap_or(0), false, shift),
                Key::ArrowLeft if n > 0 && hok => self.set_cursor(cur.map(|c| c.saturating_sub(hstep)).unwrap_or(0), false, shift),
                Key::PageDown if n > 0 => self.set_cursor(cur.map(|c| c + page).unwrap_or(0), false, shift),
                Key::PageUp if n > 0 => self.set_cursor(cur.map(|c| c.saturating_sub(page)).unwrap_or(0), false, shift),
                Key::Home if n > 0 => self.set_cursor(0, false, shift),
                Key::End if n > 0 => self.set_cursor(n - 1, false, shift),
                Key::Space if mods.command && cur.is_some() => self.set_cursor(cur.unwrap(), true, false),
                Key::Enter if self.in_bin => {}
                Key::Enter => {
                    if let Some(e) = self.cursor_entry() {
                        let (p, d) = (e.path.to_path_buf(), Tab::enterable(e));
                        if d {
                            self.navigate(p, ctx);
                        } else {
                            actions.push(Action::OpenFile(p));
                        }
                    }
                }
                Key::Escape => {
                    if self.loading {
                        self.cancel.store(true, Ordering::Relaxed);
                        self.loading = false;
                        self.rx = None;
                        self.status = "已取消".into();
                    } else {
                        self.selected.clear();
                    }
                }
                _ => {}
            }
        }
    }
}


pub const LIST_CELL_W: f32 = 260.0;

/// 網址列編輯時顯示的文字（虛擬位置用名稱）
pub fn addr_text(p: &Path) -> String {
    if platform::is_root_view(p) {
        "本機".into()
    } else if platform::is_bin(p) {
        "資源回收筒".into()
    } else {
        p.display().to_string()
    }
}

/// 顯示用名稱（可隱藏副檔名）
pub fn display_name(e: &Entry, show_ext: bool) -> std::borrow::Cow<'_, str> {
    let n = e.name();
    if show_ext || e.is_dir {
        return n;
    }
    match n.rfind('.') {
        Some(i) if i > 0 => std::borrow::Cow::Owned(n[..i].to_string()),
        _ => n,
    }
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    let ca = a.components().next();
    let cb = b.components().next();
    match (ca, cb) {
        (Some(x), Some(y)) => x.as_os_str().to_ascii_lowercase() == y.as_os_str().to_ascii_lowercase(),
        _ => false,
    }
}

/// 依修飾鍵決定拖放：Ctrl＝複製、Shift＝移動、否則同磁碟移動／跨磁碟複製
pub fn drop_is_move(ctx: &egui::Context, src: &[PathBuf], dest: &Path) -> bool {
    let m = ctx.input(|i| i.modifiers);
    if m.command || m.ctrl {
        false
    } else if m.shift {
        true
    } else {
        src.first().map(|s| same_volume(s, dest)).unwrap_or(false)
    }
}

fn drag_valid(paths: &[PathBuf], dest: &Path) -> bool {
    !paths.is_empty() && paths.iter().all(|p| p.parent() != Some(dest) && !dest.starts_with(p))
}

/// 拖曳內容放到真實資料夾 dest 有沒有意義（回收筒項目放到任何資料夾都可以，含原本的資料夾）
pub fn drop_ok(pl: &DragPayload, dest: &Path) -> bool {
    match &pl.bin {
        Some(items) => !items.is_empty() && !platform::is_virtual(dest),
        None => drag_valid(&pl.paths, dest),
    }
}

/// 放開時要執行的動作
pub fn drop_action(ctx: &egui::Context, pl: &DragPayload, dest: &Path) -> Action {
    match &pl.bin {
        Some(items) => Action::BinDrop { items: items.clone(), dest: dest.to_path_buf() },
        None => Action::Drop { paths: pl.paths.clone(), dest: dest.to_path_buf(), mov: drop_is_move(ctx, &pl.paths, dest) },
    }
}

/// 游標正停在這個放置目標上：讓拖曳提示顯示「移動至 <名稱>」（下一幀由 App 讀走）
pub fn note_drop_target(ctx: &egui::Context, pl: &DragPayload, dest: &Path) {
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dest.display().to_string());
    let mov = match &pl.bin {
        Some(_) => true,
        None => drop_is_move(ctx, &pl.paths, dest),
    };
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("fastfm_drop_target"), (name, mov)));
}

pub struct ItemInfo {
    pub path: PathBuf,
    pub is_dir: bool,
    pub multi: bool,
    pub in_zip: bool,
}

/// 選單項目旁的系統圖示（沒有就用文字圖示）
fn icon_item(ui: &mut Ui, thumbs: &mut Option<&mut Thumbs>, key: Option<winshell::IconKey>, fallback: &str, text: &str) -> egui::Response {
    let tex = match (thumbs.as_mut(), key) {
        (Some(t), Some(k)) => t.icon(ui.ctx(), k, winshell::ICON_SMALL).map(|t| t.id()),
        _ => None,
    };
    match tex {
        Some(id) => ui.add(egui::Button::image_and_text(egui::Image::new((id, Vec2::splat(16.0))), text)),
        None => ui.button(format!("{}  {}", fallback, text)),
    }
}

/// 「開啟檔案的方式 ▸」子選單內容（建議的程式在背景列舉並快取）
fn open_with_submenu(ui: &mut Ui, path: &Path, thumbs: &mut Option<&mut Thumbs>, actions: &mut Vec<Action>) {
    crate::theme::menu_ui(ui);
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    if !ext.is_empty() {
        match crate::shellx::open_with_list(&ext, ui.ctx()) {
            None => {
                ui.label(egui::RichText::new("載入中…").weak());
            }
            Some(v) => {
                for h in v.iter() {
                    let key = (h.name.to_lowercase().ends_with(".exe")).then(|| winshell::IconKey::File(PathBuf::from(&h.name)));
                    let r = icon_item(ui, thumbs, key, ph::APP_WINDOW, &h.ui);
                    rec(|| format!("menu.openwith.{}", h.ui), r.rect);
                    if r.clicked() {
                        actions.push(Action::OpenWithApp(h.name.clone()));
                        ui.close_menu();
                    }
                }
                if !v.is_empty() {
                    ui.separator();
                }
            }
        }
    }
    let r = ui.button(format!("{}  選擇其他應用程式…", ph::DOTS_THREE));
    rec(|| "menu.選擇其他應用程式".into(), r.rect);
    if r.clicked() {
        actions.push(Action::OpenWith(path.to_path_buf()));
        ui.close_menu();
    }
}

/// 「傳送到 ▸」子選單內容（%APPDATA%\Microsoft\Windows\SendTo）
fn send_to_submenu(ui: &mut Ui, thumbs: &mut Option<&mut Thumbs>, actions: &mut Vec<Action>) {
    crate::theme::menu_ui(ui);
    match crate::shellx::sendto_list(ui.ctx()) {
        None => {
            ui.label(egui::RichText::new(if crate::shellx::sendto_dir().is_some() { "載入中…" } else { "（沒有項目）" }).weak());
        }
        Some(v) if v.is_empty() => {
            ui.label(egui::RichText::new("（沒有項目）").weak());
        }
        Some(v) => {
            for t in v.iter() {
                let r = icon_item(ui, thumbs, Some(winshell::IconKey::File(t.path.clone())), ph::PAPER_PLANE_TILT, &t.name);
                rec(|| format!("menu.sendto.{}", t.name), r.rect);
                if r.clicked() {
                    actions.push(Action::SendTo(t.path.clone()));
                    ui.close_menu();
                }
            }
        }
    }
}

/// 項目右鍵選單（也給導覽窗格／預覽使用）。排列比照 Win11 檔案總管：
/// 上方圖示列（剪下／複製／重新命名／分享／刪除），常用項目，最後「顯示更多選項」開系統完整選單。
pub fn item_menu(ui: &mut Ui, info: &ItemInfo, s: &Settings, mut thumbs: Option<&mut Thumbs>, actions: &mut Vec<Action>) {
    crate::theme::menu_ui(ui);
    use crate::settings::Cmd;
    let item = |ui: &mut Ui, icon: &str, text: &str, sc: Option<Cmd>, a: Action, actions: &mut Vec<Action>| {
        let mut b = egui::Button::new(format!("{}  {}", icon, text));
        if let Some(c) = sc {
            b = b.shortcut_text(s.shortcut_text(c));
        }
        let r = ui.add(b);
        rec(|| format!("menu.{}", text), r.rect);
        if r.clicked() {
            actions.push(a);
            ui.close_menu();
        }
    };
    if info.in_zip {
        // 壓縮檔內：只能開啟（先解到暫存）與複製路徑
        item(ui, if info.is_dir { ph::FOLDER_OPEN } else { ph::ARROW_SQUARE_OUT }, "開啟", None, Action::OpenFile(info.path.clone()), actions);
        ui.separator();
        item(ui, ph::LINK, "複製為路徑", Some(Cmd::CopyPath), Action::CopyPath, actions);
        return;
    }
    // 圖示列
    ui.horizontal(|ui| {
        let rename = if info.multi { ("批次重新命名…", Action::BatchRename) } else { ("重新命名", Action::Rename) };
        let row: [(&str, &str, Option<Cmd>, Action); 5] = [
            (ph::SCISSORS, "剪下", Some(Cmd::Cut), Action::Cut),
            (ph::COPY, "複製", Some(Cmd::Copy), Action::Copy),
            (ph::PENCIL_SIMPLE, rename.0, if info.multi { None } else { Some(Cmd::Rename) }, rename.1),
            (ph::SHARE_NETWORK, "分享", None, Action::Share),
            (ph::TRASH, "刪除（資源回收筒）", Some(Cmd::Delete), Action::Trash),
        ];
        for (icon, text, sc, a) in row {
            let tip = match sc {
                Some(c) => format!("{} ({})", text, s.shortcut_text(c)),
                None => text.to_string(),
            };
            let r = ui.add(egui::Button::new(egui::RichText::new(icon).size(17.0)).min_size(Vec2::new(34.0, 28.0)).frame(false)).on_hover_text(tip);
            rec(|| format!("menu.{}", text), r.rect);
            if r.clicked() {
                actions.push(a);
                ui.close_menu();
            }
        }
    });
    ui.separator();
    let is_zip = !info.is_dir && fastfm_core::archive::is_zip_name(&info.path);
    if info.is_dir {
        item(ui, ph::FOLDER_OPEN, "開啟", None, Action::OpenFile(info.path.clone()), actions);
        item(ui, ph::PLUS, "在新分頁開啟", None, Action::OpenInNewTab(info.path.clone()), actions);
        item(ui, ph::SQUARE_SPLIT_HORIZONTAL, "在另一側窗格開啟", None, Action::OpenInOtherPane(info.path.clone()), actions);
    } else {
        item(ui, ph::ARROW_SQUARE_OUT, "開啟", None, Action::OpenFile(info.path.clone()), actions);
        let mb = ui.menu_button(format!("{}  開啟檔案的方式", ph::APP_WINDOW), |ui| open_with_submenu(ui, &info.path, &mut thumbs, actions));
        rec(|| "menu.開啟檔案的方式".into(), mb.response.rect);
        if !info.multi && crate::elevated::can_run_as_admin(&info.path) {
            item(ui, ph::SHIELD, "以系統管理員身分執行", None, Action::RunAsAdmin(info.path.clone()), actions);
        }
    }
    if info.is_dir {
        let pinned = s.pinned.contains(&info.path);
        item(ui, if pinned { ph::PUSH_PIN_SLASH } else { ph::PUSH_PIN }, if pinned { "從快速存取取消釘選" } else { "釘選到快速存取" }, None, Action::Pin(info.path.clone()), actions);
    }
    ui.separator();
    if is_zip && !info.multi {
        item(ui, ph::FILE_ZIP, "瀏覽壓縮檔內容", None, Action::OpenInNewTab(info.path.clone()), actions);
        let stem = info.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        item(ui, ph::FOLDER_SIMPLE, &format!("解壓縮全部到「{}」", stem), None, Action::Extract { zip: info.path.clone(), to_folder: true }, actions);
        item(ui, ph::ARROW_SQUARE_DOWN, "解壓縮到此處", None, Action::Extract { zip: info.path.clone(), to_folder: false }, actions);
    }
    item(ui, ph::FILE_ZIP, "壓縮成 ZIP 檔", None, Action::Compress, actions);
    item(ui, ph::LINK, "複製為路徑", Some(Cmd::CopyPath), Action::CopyPath, actions);
    item(ui, ph::ARROW_BEND_UP_RIGHT, "建立捷徑", None, Action::CreateShortcut, actions);
    let mb = ui.menu_button(format!("{}  傳送到", ph::PAPER_PLANE_TILT), |ui| send_to_submenu(ui, &mut thumbs, actions));
    rec(|| "menu.傳送到".into(), mb.response.rect);
    ui.separator();
    if info.is_dir && !info.multi {
        item(ui, ph::TERMINAL_WINDOW, "在終端機中開啟", None, Action::OpenTerminal(Some(info.path.clone())), actions);
    }
    item(ui, ph::FOLDER_SIMPLE, "在檔案總管中顯示", None, Action::Reveal(info.path.clone()), actions);
    item(ui, ph::INFO, "內容", None, Action::Properties, actions);
    ui.separator();
    item(ui, ph::DOTS_THREE, "顯示更多選項", None, Action::ShellMenu, actions);
}

/// 資源回收筒項目的右鍵選單
pub fn bin_item_menu(ui: &mut Ui, n: usize, actions: &mut Vec<Action>) {
    crate::theme::menu_ui(ui);
    let r = ui.button(format!("{}  還原{}", ph::ARROW_COUNTER_CLOCKWISE, if n > 1 { format!("（{} 項）", n) } else { String::new() }));
    rec(|| "menu.還原".into(), r.rect);
    if r.clicked() {
        actions.push(Action::BinRestore);
        ui.close_menu();
    }
    ui.separator();
    let r = ui.button(egui::RichText::new(format!("{}  永久刪除…", ph::X_CIRCLE)).color(Color32::from_rgb(210, 60, 50)));
    rec(|| "menu.永久刪除".into(), r.rect);
    if r.clicked() {
        actions.push(Action::BinPurge);
        ui.close_menu();
    }
}

enum Ev {
    Click(usize),
    Double(usize),
    Secondary(usize),
    DragStart(usize),
    BoxStart(Pos2),
}

pub struct ListCtx<'a> {
    /// 可復原／取消復原的動作描述（顯示在空白處右鍵選單）
    pub undo: Option<String>,
    pub redo: Option<String>,
    pub pane_id: usize,
    pub active: bool,
    pub tz: i64,
    pub thumbs: &'a mut Thumbs,
    pub props: &'a mut PropCache,
}

impl Tab {
    /// 清單本體：三種檢視共用「以行為單位」的虛擬化，只繪製看得到的行
    pub fn list_ui(&mut self, ui: &mut Ui, s: &mut Settings, lc: &mut ListCtx, actions: &mut Vec<Action>) {
        let search = self.mode == Mode::Search;
        let pid = lc.pane_id;
        let root_page = platform::is_root_view(&self.path) && self.mode == Mode::Dir;
        let in_bin = self.in_bin;
        // 檢視模式切換後分組狀態要重算（清單檢視不分組）
        if !root_page && self.effective_group() != self.grouped_as && !self.loading {
            self.rebuild_view();
        }
        // Ctrl+滾輪：大圖示調整圖示大小，其他檢視調整列高
        let zd = ui.input(|i| i.zoom_delta());
        if zd != 1.0 && ui.rect_contains_pointer(ui.max_rect()) {
            match self.view_mode {
                ViewMode::Grid => s.icon_size = (s.icon_size * zd).clamp(32.0, 256.0),
                _ => s.row_height = (s.row_height * zd).clamp(20.0, 44.0),
            }
        }
        let full_w = ui.available_width();
        let lh = if root_page { TILE_H } else { self.line_h(s) };
        self.last_line_h = lh;
        let font = FontId::proportional(s.font_size);
        let small = FontId::proportional((s.font_size - 1.0).max(9.0));
        let vis = ui.visuals().clone();
        let text_col = vis.text_color();
        let weak = vis.weak_text_color();
        let acc = theme::accent(s);
        let sel_fill = vis.selection.bg_fill;
        let hover_fill = vis.widgets.hovered.weak_bg_fill;

        // ---- 欄位配置（詳細資料）----
        let c = s.columns.clone();
        let mut fixed: Vec<(&'static str, Option<SortKey>, f32, u8)> = vec![]; // (標題, 排序鍵, 寬, 欄位代號)
        if in_bin {
            // 資源回收筒：原始位置、刪除日期、大小、類型
            fixed.push(("原始位置", None, c.w_dir, 0));
            fixed.push(("刪除日期", Some(SortKey::Modified), c.w_modified, 1));
            fixed.push(("大小", Some(SortKey::Size), c.w_size, 3));
            fixed.push(("類型", Some(SortKey::Kind), c.w_kind, 2));
        } else {
            if search {
                fixed.push(("所在資料夾", None, c.w_dir, 0));
            }
            if c.modified {
                fixed.push(("修改日期", Some(SortKey::Modified), c.w_modified, 1));
            }
            if c.kind && !search {
                fixed.push(("類型", Some(SortKey::Kind), c.w_kind, 2));
            }
            if c.size {
                fixed.push(("大小", Some(SortKey::Size), c.w_size, 3));
            }
            for &code in &c.extras {
                fixed.push((crate::settings::extra_label(code), None, c.w_extra[(code - 10) as usize], code));
            }
        }
        let content_w = full_w - 14.0; // 預留捲軸
        let mut fixed_sum: f32 = fixed.iter().map(|f| f.2).sum();
        // 視窗太窄：等比例縮小固定欄，讓名稱欄至少保有 160px，所有欄位都看得到
        let min_name = 160.0;
        let min_w = |code: u8| match code {
            0 => 120.0,
            1 => 128.0,
            2 => 56.0,
            10..=17 => 50.0,
            _ => 70.0,
        };
        if fixed_sum > 0.0 && content_w - fixed_sum < min_name {
            let k = ((content_w - min_name) / fixed_sum).clamp(0.0, 1.0);
            for f in fixed.iter_mut() {
                f.2 = (f.2 * k).max(min_w(f.3));
            }
            fixed_sum = fixed.iter().map(|f| f.2).sum();
            // 仍然放不下：依序隱藏「類型」「修改日期」
            for drop in [17u8, 16, 15, 14, 13, 12, 11, 10, 2, 1] {
                if content_w - fixed_sum < min_name {
                    fixed.retain(|f| f.3 != drop);
                    fixed_sum = fixed.iter().map(|f| f.2).sum();
                }
            }
        }
        let w_name = (content_w - fixed_sum).max(80.0);

        if self.view_mode == ViewMode::Details && !root_page {
            let (hr, _) = ui.allocate_exact_size(Vec2::new(full_w, 28.0), Sense::hover());
            let p = ui.painter_at(hr);
            p.line_segment([hr.left_bottom(), hr.right_bottom()], Stroke::new(1.0_f32, vis.widgets.noninteractive.bg_stroke.color));
            let mut x = hr.left();
            let mut cols: Vec<(&str, Option<SortKey>, f32, u8)> = vec![("名稱", Some(SortKey::Name), w_name, 9)];
            cols.extend(fixed.iter().copied());
            let mut header_menu = false;
            for (i, (label, key, w, code)) in cols.iter().copied().enumerate() {
                let cr = Rect::from_min_size(Pos2::new(x, hr.top()), Vec2::new(w, hr.height()));
                let r = ui.interact(cr, ui.id().with(("hdr", pid, i)), Sense::click());
                rec(|| format!("p{}.hdr.{}", pid, label), cr);
                if r.hovered() {
                    p.rect_filled(cr.shrink(2.0), 4.0, hover_fill);
                }
                let arrow = match key {
                    Some(k) if k == self.sort => if self.desc { ph::CARET_DOWN } else { ph::CARET_UP },
                    _ => "",
                };
                let right = matches!(code, 3 | 14 | 15);
                let pos = if right { Pos2::new(cr.right() - 10.0, cr.center().y) } else { Pos2::new(cr.left() + 10.0, cr.center().y) };
                p.with_clip_rect(cr).text(pos, if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER }, format!("{} {}", label, arrow), small.clone(), weak);
                if r.clicked() {
                    if let Some(k) = key {
                        if self.sort == k {
                            self.desc = !self.desc;
                        } else {
                            self.sort = k;
                            self.desc = false;
                        }
                        self.view_dirty = true;
                    }
                    actions.push(Action::Activate);
                }
                if r.secondary_clicked() {
                    header_menu = true;
                }
                r.context_menu(|ui| {
                    crate::theme::menu_ui(ui);
                    ui.label(egui::RichText::new("顯示欄位").weak());
                    ui.checkbox(&mut s.columns.modified, "修改日期");
                    ui.checkbox(&mut s.columns.kind, "類型");
                    ui.checkbox(&mut s.columns.size, "大小");
                    ui.separator();
                    for (code, label, _) in crate::settings::EXTRA_COLS {
                        let mut on = s.columns.extras.contains(&code);
                        let cb = ui.checkbox(&mut on, label);
                        rec(|| format!("menu.col.{}", label), cb.rect);
                        if cb.changed() {
                            if on {
                                s.columns.extras.push(code);
                            } else {
                                s.columns.extras.retain(|c| *c != code);
                            }
                        }
                    }
                    ui.separator();
                    if ui.button("還原預設欄寬").clicked() {
                        let d = crate::settings::Columns::default();
                        s.columns.w_modified = d.w_modified;
                        s.columns.w_kind = d.w_kind;
                        s.columns.w_size = d.w_size;
                        s.columns.w_dir = d.w_dir;
                        ui.close_menu();
                    }
                });
                // 固定欄左緣可拖曳改寬
                if code != 9 {
                    let hr2 = Rect::from_center_size(Pos2::new(cr.left(), cr.center().y), Vec2::new(8.0, cr.height()));
                    let h = ui.interact(hr2, ui.id().with(("resize", pid, code)), Sense::drag());
                    rec(|| format!("p{}.resize.{}", pid, code), hr2);
                    if h.hovered() || h.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        p.line_segment([hr2.center_top() + Vec2::new(0.0, 6.0), hr2.center_bottom() - Vec2::new(0.0, 6.0)], Stroke::new(2.0_f32, acc));
                    } else {
                        p.line_segment([hr2.center_top() + Vec2::new(0.0, 8.0), hr2.center_bottom() - Vec2::new(0.0, 8.0)], Stroke::new(1.0_f32, vis.widgets.noninteractive.bg_stroke.color));
                    }
                    if h.dragged() {
                        let dx = h.drag_delta().x;
                        let wref = match code {
                            0 => &mut s.columns.w_dir,
                            1 => &mut s.columns.w_modified,
                            2 => &mut s.columns.w_kind,
                            10..=17 => &mut s.columns.w_extra[(code - 10) as usize],
                            _ => &mut s.columns.w_size,
                        };
                        *wref = (*wref - dx).clamp(50.0, 600.0);
                    }
                }
                x += w;
            }
            let _ = header_menu;
        }

        // ---- 行配置 ----
        // 清單檢視和檔案總管一樣直向排列（一欄排滿再往右），水平捲動
        let col_major = self.view_mode == ViewMode::List && !root_page;
        self.col_major = col_major;
        let icon_sz = s.icon_size;
        let (per_line, cell_w) = if root_page {
            let n = ((content_w / TILE_W).floor() as usize).max(1);
            (n, content_w / n as f32)
        } else {
            match self.view_mode {
            ViewMode::Details => (1usize, content_w),
            ViewMode::List => {
                let avail_h = (ui.available_height() - 14.0).max(lh);
                (((avail_h / lh).floor() as usize).max(1), LIST_CELL_W)
            }
            ViewMode::Grid => {
                let n = ((content_w / (icon_sz + 40.0)).floor() as usize).max(1);
                (n, content_w / n as f32)
            }
            }
        };
        self.per_line = per_line;
        let n_items = self.view.len();
        let n_lines = n_items.div_ceil(per_line); // 清單檢視時是「欄數」
        let layout = Layout::new(per_line, cell_w, lh, col_major, n_items, &self.groups, GROUP_HDR_H);
        self.layout = layout.clone();

        let mut sa = if col_major { egui::ScrollArea::horizontal() } else { egui::ScrollArea::vertical() }
            .id_salt(("list", pid, col_major))
            .auto_shrink([false, false]);
        if let Some(o) = self.scroll_set.take() {
            sa = if col_major { sa.horizontal_scroll_offset(o) } else { sa.vertical_scroll_offset(o) };
        }
        if col_major {
            // 一般滾輪直接水平捲動
            ui.style_mut().always_scroll_the_only_direction = true;
        }
        let ctx = ui.ctx().clone();
        let show_ext = s.show_ext;
        let in_zip = self.in_zip;
        let out = sa.show_viewport(ui, |ui, viewport| {
            if col_major {
                ui.set_width(n_lines as f32 * cell_w);
                ui.set_height(per_line as f32 * lh);
            } else {
                ui.set_height(layout.total_h);
                ui.set_width(content_w);
            }
            let origin = ui.max_rect().min; // 內容座標 (0,0) 的螢幕位置
            let clip = ui.clip_rect();
            self.viewport = clip;
            let item_rect = |pos: usize| -> Rect { layout.item_rect(pos).translate(origin.to_vec2()) };
            // 某個內容座標矩形會碰到的項目範圍（連續區段）
            let range_for = |r: Rect| -> std::ops::Range<usize> { layout.range(r) };
            // 背景先註冊（在最底層）：框選、空白處右鍵、拖放到目前資料夾
            let bg = ui.interact(clip, ui.id().with(("bg", pid)), Sense::click_and_drag());
            rec(|| format!("p{}.bg", pid), clip);
            let painter = ui.painter().clone();
            let mut clicked_any = false;
            let payload = egui::DragAndDrop::payload::<DragPayload>(&ctx);
            let mods = ctx.input(|i| i.modifiers);
            let mut ctx_menu_item: Option<(Rect, egui::Response)> = None;
            let mut evs: Vec<Ev> = Vec::new();
            let root_view = root_page;

            // 分組標題（點一下收合／展開）
            let mut toggle_group: Option<String> = None;
            if layout.grouped() {
                for (gi, hr) in layout.headers(viewport, content_w) {
                    let g = &self.groups[gi];
                    let sr = hr.translate(origin.to_vec2());
                    let resp = ui.interact(sr, ui.id().with(("ghdr", pid, gi)), Sense::click());
                    rec(|| format!("p{}.group.{}", pid, g.label), sr);
                    if resp.hovered() {
                        painter.rect_filled(sr.shrink2(Vec2::new(2.0, 2.0)), 4.0, hover_fill);
                    }
                    let cy = sr.center().y + 2.0;
                    painter.text(Pos2::new(sr.left() + 14.0, cy), Align2::CENTER_CENTER, if g.collapsed { ph::CARET_RIGHT } else { ph::CARET_DOWN }, FontId::proportional(12.0), weak);
                    let label = format!("{}（{}）", g.label, g.total);
                    let gal = ui.fonts(|f| f.layout_no_wrap(label, FontId::proportional(s.font_size), acc));
                    let tw = gal.size().x;
                    painter.galley(Pos2::new(sr.left() + 28.0, cy - gal.size().y / 2.0), gal, acc);
                    let lx = sr.left() + 28.0 + tw + 10.0;
                    if lx < sr.right() - 10.0 {
                        painter.line_segment([Pos2::new(lx, cy), Pos2::new(sr.right() - 10.0, cy)], Stroke::new(1.0_f32, vis.widgets.noninteractive.bg_stroke.color));
                    }
                    if resp.clicked() {
                        toggle_group = Some(g.label.clone());
                    }
                }
            }

            {
                for pos in range_for(viewport) {
                    let id = self.view[pos];
                    let e = &self.entries[id as usize];
                    let r = item_rect(pos);
                    let selected = self.selected.contains(&id);
                    let is_cursor = self.cursor == Some(pos);
                    // 列同時感應點擊與拖曳：從名稱拖＝拖放檔案，從空白處拖＝框選（和檔案總管一樣）
                    let row = ui.interact(r, ui.id().with(("row", pid, id)), Sense::click_and_drag());
                    rec(|| format!("p{}.item.{}", pid, e.name()), r);
                    // 拖曳把手：詳細資料／清單是名稱區，大圖示是整格
                    let name_rect = match self.view_mode {
                        ViewMode::Grid => r.shrink(4.0),
                        _ => {
                            let tw = ui.fonts(|f| f.layout_no_wrap(display_name(e, show_ext).into_owned(), font.clone(), text_col).size().x);
                            let maxw = if self.view_mode == ViewMode::Details { w_name } else { cell_w };
                            Rect::from_min_size(r.min, Vec2::new((36.0 + tw + 8.0).min(maxw), r.height()))
                        }
                    };
                    let rr = r.shrink2(Vec2::new(3.0, 1.5));
                    // 拖放目標
                    let mut drop_hl = false;
                    if e.is_dir && !in_zip && !in_bin {
                        if let Some(pl) = &payload {
                            if row.contains_pointer() && drop_ok(pl, &e.path) {
                                drop_hl = true;
                                note_drop_target(&ctx, pl, &e.path);
                                if let Some(pl) = row.dnd_release_payload::<DragPayload>() {
                                    actions.push(drop_action(&ctx, &pl, &e.path));
                                }
                            }
                        }
                    }
                    if selected {
                        painter.rect_filled(rr, 4.0, sel_fill);
                    } else if row.hovered() || drop_hl {
                        painter.rect_filled(rr, 4.0, hover_fill);
                    }
                    if drop_hl {
                        painter.rect_stroke(rr, 4.0, Stroke::new(1.5_f32, acc), egui::StrokeKind::Inside);
                    } else if is_cursor && lc.active {
                        painter.rect_stroke(rr, 4.0, Stroke::new(1.0_f32, acc.gamma_multiply(0.8)), egui::StrokeKind::Inside);
                    }
                    if selected && self.view_mode != ViewMode::Grid {
                        // Win11 左側強調色小條
                        let bar = Rect::from_min_size(Pos2::new(rr.left() + 1.0, rr.center().y - lh * 0.22), Vec2::new(3.0, lh * 0.44));
                        painter.rect_filled(bar, 2.0, acc);
                    }
                    let ext = if e.is_dir { String::new() } else { e.extension_lower() };
                    let (glyph, gcol) = if root_view && self.drive_info.contains_key(e.path.as_ref()) { (ph::HARD_DRIVE, text_col) } else { theme::file_icon(&ext, e.is_dir) };
                    let editing = matches!(&self.renaming, Some((rid, _, _)) if *rid == id);
                    let ikey = || winshell::icon_key(&e.path, e.is_dir, &ext);
                    if root_view {
                        // 本機頁：磁碟磚（圖示、名稱、容量條、可用空間）
                        let info = self.drive_info.get(e.path.as_ref());
                        let ic = Pos2::new(r.left() + 32.0, r.center().y);
                        let mut drew = false;
                        if s.shell_icons {
                            if let Some(t) = lc.thumbs.icon(&ctx, winshell::IconKey::Path(e.path.to_path_buf()), winshell::ICON_MED) {
                                painter.image(t.id(), Rect::from_center_size(ic, Vec2::splat(40.0)), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                drew = true;
                            }
                        }
                        if !drew {
                            let g = match info {
                                Some(d) if d.kind == winshell::DriveKind::Network => ph::NETWORK,
                                Some(d) if d.kind == winshell::DriveKind::Removable => ph::USB,
                                Some(d) if d.kind == winshell::DriveKind::CdRom => ph::DISC,
                                Some(_) => ph::HARD_DRIVE,
                                None => glyph,
                            };
                            painter.text(ic, Align2::CENTER_CENTER, g, theme::icon_font(34.0, info.is_none()), if info.is_some() { text_col } else { gcol });
                        }
                        let tx = r.left() + 62.0;
                        let tw = (r.right() - 14.0 - tx).max(20.0);
                        let name = match info {
                            Some(d) => d.display(),
                            None => e.name().into_owned(),
                        };
                        let tclip = Rect::from_min_size(Pos2::new(tx, r.top()), Vec2::new(tw, r.height()));
                        painter.with_clip_rect(tclip).text(Pos2::new(tx, r.top() + 15.0), Align2::LEFT_CENTER, name, font.clone(), text_col);
                        match info.and_then(|d| d.used_frac().map(|u| (d, u))) {
                            Some((d, used)) => {
                                let bar = Rect::from_min_size(Pos2::new(tx, r.top() + 29.0), Vec2::new(tw, 7.0));
                                painter.rect_filled(bar, 2.0, vis.widgets.inactive.bg_fill);
                                let fill_col = if d.low() { Color32::from_rgb(218, 38, 38) } else { acc };
                                painter.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * used.clamp(0.0, 1.0), bar.height())), 2.0, fill_col);
                                let sub = format!("{} 可用，共 {}", format_size(d.free.unwrap_or(0)), format_size(d.total.unwrap_or(0)));
                                painter.with_clip_rect(tclip).text(Pos2::new(tx, r.top() + 50.0), Align2::LEFT_CENTER, sub, small.clone(), if d.low() { Color32::from_rgb(218, 38, 38) } else { weak });
                            }
                            None => {
                                let sub = match info {
                                    Some(d) => d.kind.label().to_string(),
                                    None => e.path.display().to_string(),
                                };
                                painter.with_clip_rect(tclip).text(Pos2::new(tx, r.top() + 40.0), Align2::LEFT_CENTER, sub, small.clone(), weak);
                            }
                        }
                    } else {
                    match self.view_mode {
                        ViewMode::Grid => {
                            let icon_area = Rect::from_min_size(r.min + Vec2::new(0.0, 6.0), Vec2::new(r.width(), icon_sz + 4.0));
                            let mut drew = false;
                            if !e.is_dir && wants_thumb(&ext) {
                                if let Some(t) = lc.thumbs.get(&ctx, &e.path) {
                                    let sz = t.size_vec2();
                                    let k = (icon_sz / sz.x.max(sz.y)).min(1.0);
                                    let ir = Rect::from_center_size(icon_area.center(), sz * k);
                                    painter.image(t.id(), ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                    drew = true;
                                }
                            }
                            if !drew && s.shell_icons {
                                let size = if icon_sz > 52.0 { winshell::ICON_JUMBO } else { winshell::ICON_MED };
                                if let Some(t) = lc.thumbs.icon(&ctx, ikey(), size) {
                                    let sz = t.size_vec2();
                                    // 小圖示（被裁成 48 的舊式圖示）最多放大 1.5 倍，避免太糊
                                    let k = (icon_sz * 0.9 / sz.x.max(sz.y)).min(if sz.x <= 48.0 { 1.5 } else { 1.0 });
                                    painter.image(t.id(), Rect::from_center_size(icon_area.center(), sz * k), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                    drew = true;
                                }
                            }
                            if !drew {
                                painter.text(icon_area.center(), Align2::CENTER_CENTER, glyph, theme::icon_font(icon_sz * 0.78, e.is_dir && !root_view), gcol);
                            }
                            let tr = Rect::from_min_max(Pos2::new(r.left() + 4.0, icon_area.bottom() + 2.0), Pos2::new(r.right() - 4.0, r.bottom() - 2.0));
                            if !editing {
                                let mut job = egui::text::LayoutJob::simple(display_name(e, show_ext).into_owned(), small.clone(), text_col, tr.width());
                                job.wrap.max_rows = 2;
                                job.wrap.break_anywhere = true;
                                job.halign = egui::Align::Center;
                                let g = ui.fonts(|f| f.layout_job(job));
                                painter.with_clip_rect(tr).galley(Pos2::new(tr.center().x, tr.top()), g, text_col);
                            }
                        }
                        _ => {
                            let y = r.center().y;
                            let ic = Pos2::new(r.left() + 20.0, y);
                            let tex = if s.shell_icons { lc.thumbs.icon(&ctx, ikey(), winshell::ICON_SMALL).map(|t| t.id()) } else { None };
                            match tex {
                                Some(tid) => {
                                    painter.image(tid, Rect::from_center_size(ic, Vec2::splat((s.font_size + 6.0).round())), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                                }
                                None => {
                                    painter.text(ic, Align2::CENTER_CENTER, glyph, theme::icon_font(s.font_size + 4.0, e.is_dir && !root_view), gcol);
                                }
                            }
                            let nw = if self.view_mode == ViewMode::Details { w_name } else { cell_w };
                            let nr = Rect::from_min_max(Pos2::new(r.left() + 36.0, r.top()), Pos2::new(r.left() + nw - 6.0, r.bottom()));
                            if !editing {
                                let col = if e.hidden { weak } else { text_col };
                                painter.with_clip_rect(nr).text(Pos2::new(nr.left(), y), Align2::LEFT_CENTER, display_name(e, show_ext), font.clone(), col);
                            }
                            if self.view_mode == ViewMode::Details {
                                let mut x = r.left() + w_name;
                                for &(_, _, w, code) in &fixed {
                                    let cr = Rect::from_min_size(Pos2::new(x, r.top()), Vec2::new(w, r.height())).shrink2(Vec2::new(8.0, 0.0));
                                    let pc = painter.with_clip_rect(cr);
                                    match code {
                                        0 => {
                                            let d = e.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                                            pc.text(Pos2::new(cr.left(), y), Align2::LEFT_CENTER, d, small.clone(), weak);
                                        }
                                        1 => {
                                            if e.modified != i64::MIN {
                                                pc.text(Pos2::new(cr.left(), y), Align2::LEFT_CENTER, format_time(e.modified, lc.tz), small.clone(), weak);
                                            }
                                        }
                                        2 => {
                                            let k = if e.is_dir {
                                                "資料夾".to_string()
                                            } else if let Some(t) = lc.props.type_name(&ext) {
                                                t.clone()
                                            } else if ext.is_empty() {
                                                "檔案".into()
                                            } else {
                                                format!("{} 檔案", ext.to_uppercase())
                                            };
                                            pc.text(Pos2::new(cr.left(), y), Align2::LEFT_CENTER, k, small.clone(), weak);
                                        }
                                        10..=17 => {
                                            if in_zip || in_bin {
                                                x += w;
                                                continue;
                                            }
                                            let Some(pr) = lc.props.get(&e.path) else {
                                                x += w;
                                                continue;
                                            };
                                            let secs = |t: Option<std::time::SystemTime>| t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| format_time(d.as_secs() as i64, lc.tz));
                                            let v: Option<String> = match code {
                                                10 => secs(pr.created),
                                                11 => secs(pr.accessed),
                                                12 => Some(pr.attrs.clone()),
                                                13 => pr.dims.clone(),
                                                14 => pr.duration_ms.map(winshell::fmt_duration),
                                                15 => pr.bitrate.map(|b| format!("{}kbps", b / 1000)),
                                                16 => pr.authors.clone(),
                                                _ => pr.title.clone(),
                                            };
                                            if let Some(v) = v {
                                                let right = matches!(code, 14 | 15);
                                                let (px, al) = if right { (cr.right(), Align2::RIGHT_CENTER) } else { (cr.left(), Align2::LEFT_CENTER) };
                                                pc.text(Pos2::new(px, y), al, v, small.clone(), weak);
                                            }
                                        }
                                        _ => {
                                            if !e.is_dir {
                                                pc.text(Pos2::new(cr.right(), y), Align2::RIGHT_CENTER, format_size(e.size), small.clone(), weak);
                                            }
                                        }
                                    }
                                    x += w;
                                }
                            }
                        }
                    }
                    }
                    // 行內重新命名
                    if editing {
                        let er = match self.view_mode {
                            ViewMode::Grid => Rect::from_min_max(Pos2::new(r.left() + 2.0, r.bottom() - 30.0), Pos2::new(r.right() - 2.0, r.bottom() - 4.0)),
                            ViewMode::Details => Rect::from_min_max(Pos2::new(r.left() + 32.0, r.top() + 2.0), Pos2::new(r.left() + w_name - 4.0, r.bottom() - 2.0)),
                            ViewMode::List => Rect::from_min_max(Pos2::new(r.left() + 32.0, r.top() + 2.0), Pos2::new(r.right() - 4.0, r.bottom() - 2.0)),
                        };
                        let (_, text, first) = self.renaming.as_mut().unwrap();
                        let te_id = ui.id().with(("rename", pid));
                        let out = egui::TextEdit::singleline(text).id(te_id).font(font.clone()).show(&mut ui.new_child(egui::UiBuilder::new().max_rect(er)));
                        rec(|| format!("p{}.rename", pid), er);
                        if *first {
                            *first = false;
                            out.response.request_focus();
                            // 預設只選主檔名（不含副檔名），和檔案總管一樣
                            let stem_len = if e.is_dir { text.chars().count() } else { text.rfind('.').filter(|&i| i > 0).map(|i| text[..i].chars().count()).unwrap_or(text.chars().count()) };
                            let mut st = out.state.clone();
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(stem_len))));
                            st.store(&ctx, te_id);
                        }
                        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
                        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
                        if esc {
                            self.renaming = None;
                        } else if out.response.lost_focus() || enter {
                            let new = text.trim().to_string();
                            let old = e.name().into_owned();
                            let p = e.path.to_path_buf();
                            self.renaming = None;
                            if !new.is_empty() && new != old {
                                actions.push(Action::RenameCommit(p, new));
                            }
                        }
                    }
                    // 滑鼠（先記下，迴圈後再處理，避免借用衝突）
                    if row.clicked() {
                        evs.push(Ev::Click(pos));
                    }
                    if row.double_clicked() {
                        evs.push(Ev::Double(pos));
                    }
                    if row.middle_clicked() && e.is_dir && !in_bin {
                        actions.push(Action::OpenInNewTab(e.path.to_path_buf()));
                    }
                    if row.secondary_clicked() {
                        evs.push(Ev::Secondary(pos));
                    }
                    if row.drag_started() {
                        let origin = ctx.input(|i| i.pointer.press_origin()).unwrap_or(r.center());
                        if name_rect.contains(origin) {
                            evs.push(Ev::DragStart(pos));
                        } else {
                            evs.push(Ev::BoxStart(origin));
                        }
                    }
                    if row.secondary_clicked() || row.context_menu_opened() {
                        ctx_menu_item = Some((r, row));
                    }
                }
            }
            // 雙擊必須兩下都點在同一個項目（egui 只看時間間隔）
            let prev_click = self.last_click;
            for ev in evs {
                match ev {
                    Ev::Click(pos) => {
                        clicked_any = true;
                        self.last_click = Some(pos);
                        self.set_cursor(pos, mods.command, mods.shift);
                    }
                    Ev::Double(pos) if prev_click != Some(pos) => {}
                    // 資源回收筒裡的項目不能直接開啟（要先還原）
                    Ev::Double(_) if self.in_bin => {}
                    Ev::Double(pos) => {
                        let e = &self.entries[self.view[pos] as usize];
                        let (p, d) = (e.path.to_path_buf(), Tab::enterable(e));
                        if d {
                            self.navigate(p, &ctx);
                            return (true, None::<()>);
                        } else {
                            actions.push(Action::OpenFile(p));
                        }
                    }
                    Ev::Secondary(pos) => {
                        clicked_any = true;
                        if !self.selected.contains(&self.view[pos]) {
                            self.set_cursor(pos, false, false);
                        } else {
                            self.cursor = Some(pos);
                        }
                    }
                    Ev::DragStart(pos) => {
                        if !self.selected.contains(&self.view[pos]) {
                            self.set_cursor(pos, false, false);
                        }
                        if self.in_zip {
                            self.status = "壓縮檔內的項目請先解壓縮再拖放".into();
                            continue;
                        }
                        if root_view {
                            continue;
                        }
                        if self.in_bin {
                            // 資源回收筒：拖出去＝搬出來還原（原始名稱）；放到哪裡由放置目標決定
                            let mut ids: Vec<u32> = self.view.iter().copied().filter(|i| self.selected.contains(i)).collect();
                            if ids.is_empty() {
                                ids.push(self.view[pos]);
                            }
                            let items: Vec<BinItem> = ids.iter().filter_map(|&i| self.bin_items.get(i as usize).cloned()).collect();
                            if !items.is_empty() {
                                let paths = items.iter().map(|b| b.original_path()).collect();
                                egui::DragAndDrop::set_payload(&ctx, DragPayload { paths, bin: Some(items) });
                                clicked_any = true;
                            }
                            continue;
                        }
                        let paths = self.selected_paths();
                        egui::DragAndDrop::set_payload(&ctx, DragPayload { paths, bin: None });
                        clicked_any = true;
                    }
                    Ev::BoxStart(o) => {
                        let base = if mods.command { self.selected.clone() } else { HashSet::new() };
                        self.box_sel = Some(BoxSel { start: (o - origin).to_pos2(), base });
                        clicked_any = true;
                    }
                }
            }

            // 項目右鍵選單
            if let Some((_, row)) = ctx_menu_item {
                let info = self.cursor_entry().map(|e| ItemInfo { path: e.path.to_path_buf(), is_dir: e.is_dir, multi: self.selected.len() > 1, in_zip: self.in_zip });
                if in_bin {
                    let n = self.selected.len().max(1);
                    row.context_menu(|ui| bin_item_menu(ui, n, actions));
                } else if let Some(info) = info {
                    row.context_menu(|ui| item_menu(ui, &info, s, Some(&mut *lc.thumbs), actions));
                }
            }

            // 空白／讀取中／錯誤狀態
            if n_items == 0 {
                let c = clip.center() - Vec2::new(0.0, 30.0);
                let (icon, msg, sub): (&str, String, String) = if let Some(err) = &self.error {
                    (ph::WARNING_CIRCLE, "無法開啟此資料夾".into(), err.clone())
                } else if self.loading {
                    (ph::HOURGLASS, if search { "搜尋中…".into() } else { "讀取中…".into() }, String::new())
                } else if !self.filter.is_empty() {
                    (ph::FUNNEL, format!("沒有符合「{}」的項目", self.filter), String::new())
                } else if search {
                    (ph::MAGNIFYING_GLASS, "找不到符合的項目".into(), String::new())
                } else if in_bin {
                    (ph::TRASH, "資源回收筒是空的".into(), String::new())
                } else {
                    (ph::FOLDER_OPEN, "此資料夾是空的".into(), "按右鍵可新增資料夾，或把檔案拖進來".into())
                };
                let ic = if self.error.is_some() { Color32::from_rgb(220, 80, 60) } else { weak };
                painter.text(c, Align2::CENTER_CENTER, icon, FontId::proportional(48.0), ic);
                painter.text(c + Vec2::new(0.0, 44.0), Align2::CENTER_CENTER, msg, FontId::proportional(s.font_size + 2.0), text_col);
                if !sub.is_empty() {
                    painter.text(c + Vec2::new(0.0, 68.0), Align2::CENTER_CENTER, sub, small.clone(), weak);
                }
                if self.error.is_some() {
                    let br = Rect::from_center_size(c + Vec2::new(0.0, 104.0), Vec2::new(96.0, 30.0));
                    rec(|| format!("p{}.retry", pid), br);
                    if ui.put(br, egui::Button::new(format!("{} 重試", ph::ARROW_CLOCKWISE))).clicked() {
                        self.reload(&ctx);
                        return (true, None);
                    }
                }
            }

            // 拖放到窗格空白處＝放進目前資料夾
            if let Some(pl) = &payload {
                if self.mode == Mode::Dir && !self.in_zip && !platform::is_virtual(&self.path) && bg.contains_pointer() && drop_ok(pl, &self.path) {
                    painter.rect_stroke(clip.shrink(2.0), 6.0, Stroke::new(2.0_f32, acc.gamma_multiply(0.6)), egui::StrokeKind::Inside);
                    note_drop_target(&ctx, pl, &self.path);
                    if let Some(pl) = bg.dnd_release_payload::<DragPayload>() {
                        actions.push(drop_action(&ctx, &pl, &self.path));
                    }
                }
            }

            // 框選
            if bg.drag_started() && payload.is_none() && self.box_sel.is_none() {
                if let Some(pp) = ctx.input(|i| i.pointer.press_origin()).or(bg.interact_pointer_pos()) {
                    let start = (pp - origin).to_pos2();
                    let base = if mods.command { self.selected.clone() } else { HashSet::new() };
                    self.box_sel = Some(BoxSel { start, base });
                }
            }
            let primary_down = ctx.input(|i| i.pointer.primary_down());
            if let Some(bs) = &self.box_sel {
                if primary_down {
                    if let Some(pp) = ctx.input(|i| i.pointer.latest_pos()) {
                        let cur = (pp - origin).to_pos2();
                        let sel = Rect::from_two_pos(bs.start, cur);
                        let mut set = bs.base.clone();
                        let mut lastpos = None;
                        {
                            {
                                for pos in range_for(sel.expand(1.0)) {
                                    let ir = item_rect(pos).translate(-origin.to_vec2()).shrink(2.0);
                                    // 框到的列就選取（不限定名稱欄），比較直覺
                                    let hit = ir.intersects(sel);
                                    if hit {
                                        set.insert(self.view[pos]);
                                        lastpos = Some(pos);
                                    }
                                }
                            }
                        }
                        self.selected = set;
                        if lastpos.is_some() {
                            self.cursor = lastpos;
                        }
                        let sr = sel.translate(origin.to_vec2()).intersect(clip);
                        painter.rect_filled(sr, 2.0, acc.gamma_multiply(0.18));
                        painter.rect_stroke(sr, 2.0, Stroke::new(1.0_f32, acc), egui::StrokeKind::Inside);
                        // 拖到邊緣自動捲動
                        if col_major {
                            if pp.x > clip.right() - 4.0 {
                                self.scroll_set = Some(viewport.min.x + 24.0);
                                ctx.request_repaint();
                            } else if pp.x < clip.left() + 4.0 {
                                self.scroll_set = Some((viewport.min.x - 24.0).max(0.0));
                                ctx.request_repaint();
                            }
                        } else if pp.y > clip.bottom() - 4.0 {
                            self.scroll_set = Some(viewport.min.y + 18.0);
                            ctx.request_repaint();
                        } else if pp.y < clip.top() + 4.0 {
                            self.scroll_set = Some((viewport.min.y - 18.0).max(0.0));
                            ctx.request_repaint();
                        }
                    }
                }
                if !primary_down {
                    self.box_sel = None;
                }
            }
            if bg.clicked() {
                clicked_any = true;
                if !mods.command && !mods.shift {
                    self.selected.clear();
                }
            }
            if bg.secondary_clicked() {
                clicked_any = true;
                self.selected.clear();
                self.cursor = None;
            }
            if let Some(l) = toggle_group {
                if !self.collapsed.remove(&l) {
                    self.collapsed.insert(l);
                }
                self.view_dirty = true;
                clicked_any = true;
            }
            let in_folder = self.mode == Mode::Dir && !platform::is_virtual(&self.path);
            let can_group = !root_view;
            let gb = &mut self.group_by;
            let mut group_changed = false;
            let bin_has_items = in_bin && n_items > 0;
            let vm = &mut self.view_mode;
            let (sort, desc) = (&mut self.sort, &mut self.desc);
            let mut dirty = false;
            let mut do_reload = false;
            bg.context_menu(|ui| {
                crate::theme::menu_ui(ui);
                ui.menu_button(format!("{}  檢視", ph::SQUARES_FOUR), |ui| {
                    crate::theme::menu_ui(ui);
                    for m in [ViewMode::Details, ViewMode::List, ViewMode::Grid] {
                        if ui.radio_value(vm, m, m.label()).clicked() {
                            ui.close_menu();
                        }
                    }
                });
                ui.menu_button(format!("{}  排序方式", ph::SORT_ASCENDING), |ui| {
                    crate::theme::menu_ui(ui);
                    for (k, l) in [(SortKey::Name, "名稱"), (SortKey::Modified, "修改日期"), (SortKey::Kind, "類型"), (SortKey::Size, "大小")] {
                        if ui.radio_value(sort, k, l).clicked() {
                            dirty = true;
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    if ui.radio_value(desc, false, "遞增").clicked() || false {
                        dirty = true;
                        ui.close_menu();
                    }
                    if ui.radio_value(desc, true, "遞減").clicked() {
                        dirty = true;
                        ui.close_menu();
                    }
                });
                if can_group {
                    let mb = ui.menu_button(format!("{}  分組依據", ph::LIST_DASHES), |ui| {
                        crate::theme::menu_ui(ui);
                        for g in GroupBy::ALL {
                            let rb = ui.radio_value(gb, g, g.label());
                            rec(|| format!("menu.group.{}", g.label()), rb.rect);
                            if rb.clicked() {
                                group_changed = true;
                                ui.close_menu();
                            }
                        }
                        if *vm == ViewMode::List {
                            ui.label(egui::RichText::new("清單檢視不分組").weak().small());
                        }
                    });
                    rec(|| "menu.bg.分組依據".into(), mb.response.rect);
                }
                if ui.button(format!("{}  重新整理", ph::ARROW_CLOCKWISE)).clicked() {
                    do_reload = true;
                    ui.close_menu();
                }
                if bin_has_items {
                    ui.separator();
                    let b = ui.button(format!("{}  清空資源回收筒…", ph::TRASH));
                    rec(|| "menu.bg.清空資源回收筒".into(), b.rect);
                    if b.clicked() {
                        actions.push(Action::BinEmpty);
                        ui.close_menu();
                    }
                }
                if in_folder {
                    ui.separator();
                    let bgi = |ui: &mut Ui, icon: &str, text: &str, sc: Option<crate::settings::Cmd>, a: Action, actions: &mut Vec<Action>| {
                        let mut b = egui::Button::new(format!("{}  {}", icon, text));
                        if let Some(c) = sc {
                            b = b.shortcut_text(s.shortcut_text(c));
                        }
                        let r = ui.add(b);
                        rec(|| format!("menu.bg.{}", text), r.rect);
                        if r.clicked() {
                            actions.push(a);
                            ui.close_menu();
                        }
                    };
                    use crate::settings::Cmd;
                    bgi(ui, ph::CLIPBOARD, "貼上", Some(Cmd::Paste), Action::Paste, actions);
                    bgi(ui, ph::ARROW_BEND_UP_RIGHT, "貼上捷徑", None, Action::PasteShortcut, actions);
                    if let Some(u) = &lc.undo {
                        bgi(ui, ph::ARROW_COUNTER_CLOCKWISE, &format!("復原{}", u), Some(Cmd::Undo), Action::Undo, actions);
                    }
                    if let Some(r) = &lc.redo {
                        bgi(ui, ph::ARROW_CLOCKWISE, &format!("取消復原{}", r), Some(Cmd::Redo), Action::Redo, actions);
                    }
                    ui.separator();
                    // 新增 ▸：資料夾、捷徑，再來是系統登錄的檔案類型（背景載入並快取）
                    let mb = ui.menu_button(format!("{}  新增", ph::PLUS_CIRCLE), |ui| {
                        crate::theme::menu_ui(ui);
                        match crate::shellx::new_items() {
                            None => {
                                ui.label(egui::RichText::new("載入中…").weak());
                            }
                            Some(items) => {
                                for (i, it) in items.iter().enumerate() {
                                    let key = match it.kind {
                                        fastfm_core::shellnew::NewKind::Folder => winshell::IconKey::Dir,
                                        _ => winshell::IconKey::Ext(it.ext.trim_start_matches('.').to_string()),
                                    };
                                    let fallback = match it.kind {
                                        fastfm_core::shellnew::NewKind::Folder => ph::FOLDER_SIMPLE_PLUS,
                                        fastfm_core::shellnew::NewKind::Shortcut => ph::ARROW_BEND_UP_RIGHT,
                                        _ => ph::FILE_PLUS,
                                    };
                                    let mut th = Some(&mut *lc.thumbs);
                                    let r = if it.kind == fastfm_core::shellnew::NewKind::Folder {
                                        // 資料夾附上快捷鍵
                                        let tex = th.as_mut().and_then(|t| t.icon(ui.ctx(), key, winshell::ICON_SMALL).map(|t| t.id()));
                                        let b = match tex {
                                            Some(id) => egui::Button::image_and_text(egui::Image::new((id, Vec2::splat(16.0))), it.name.as_str()),
                                            None => egui::Button::new(format!("{}  {}", fallback, it.name)),
                                        };
                                        ui.add(b.shortcut_text(s.shortcut_text(Cmd::NewFolder)))
                                    } else {
                                        icon_item(ui, &mut th, Some(key), fallback, &it.name)
                                    };
                                    rec(|| format!("menu.bg.新增.{}", it.name), r.rect);
                                    if r.clicked() {
                                        actions.push(match it.kind {
                                            fastfm_core::shellnew::NewKind::Folder => Action::NewFolder,
                                            fastfm_core::shellnew::NewKind::Shortcut => Action::NewShortcut,
                                            _ => Action::NewItem(it.clone()),
                                        });
                                        ui.close_menu();
                                    }
                                    if i == 1 && items.len() > 2 {
                                        ui.separator();
                                    }
                                }
                            }
                        }
                    });
                    rec(|| "menu.bg.新增".into(), mb.response.rect);
                    bgi(ui, ph::SELECTION_ALL, "全選", Some(Cmd::SelectAll), Action::SelectAll, actions);
                    ui.separator();
                    bgi(ui, ph::LINK, "複製此資料夾路徑", None, Action::CopyPath, actions);
                    bgi(ui, ph::TERMINAL_WINDOW, "在終端機中開啟", None, Action::OpenTerminal(None), actions);
                    bgi(ui, ph::FOLDER_SIMPLE, "在檔案總管中開啟", None, Action::Reveal(PathBuf::new()), actions);
                    bgi(ui, ph::INFO, "內容", None, Action::Properties, actions);
                    ui.separator();
                    bgi(ui, ph::DOTS_THREE, "顯示更多選項", None, Action::ShellMenu, actions);
                }
            });
            if dirty {
                self.view_dirty = true;
            }
            if group_changed {
                self.group_explicit = true;
                self.collapsed.clear();
                self.view_dirty = true;
            }
            if do_reload {
                self.reload(&ctx);
            }
            (clicked_any, None)
        });
        let (clicked_any, _) = out.inner;
        self.scroll_offset = if col_major { out.state.offset.x } else { out.state.offset.y };
        self.view_h = out.inner_rect.height();
        self.view_w = out.inner_rect.width();
        self.vis_cols = ((self.view_w / LIST_CELL_W).floor() as usize).max(1);
        if clicked_any {
            actions.push(Action::Activate);
        }
    }
}

pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// 最近關閉的分頁（Ctrl+Shift+T 重新開啟）
    pub closed: Vec<(PathBuf, ViewMode)>,
    /// 本幀分頁的位置（拖曳分頁時計算插入點）
    pub tab_rects: Vec<Rect>,
    pub strip_rect: Rect,
}

impl Pane {
    pub fn new(tabs: Vec<Tab>, active: usize) -> Pane {
        Pane { tabs, active, closed: vec![], tab_rects: vec![], strip_rect: Rect::NOTHING }
    }
    /// 拖放分頁時的插入位置
    pub fn insert_index(&self, x: f32) -> usize {
        self.tab_rects.iter().position(|r| x < r.center().x).unwrap_or(self.tab_rects.len())
    }
    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
    /// 取出分頁（移到別的視窗）；allow_last：可以取出最後一個（窗格之後要跟著關掉）
    pub fn take_tab(&mut self, i: usize, allow_last: bool) -> Option<Tab> {
        if i >= self.tabs.len() || (self.tabs.len() <= 1 && !allow_last) {
            return None;
        }
        let t = self.tabs.remove(i);
        if !self.tabs.is_empty() && (self.active >= self.tabs.len() || self.active > i) {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        Some(t)
    }
    pub fn close_tab(&mut self, i: usize) {
        if self.tabs.len() > 1 && i < self.tabs.len() {
            let t = self.tabs.remove(i);
            if t.mode == Mode::Dir {
                self.closed.push((t.path.clone(), t.view_mode));
                if self.closed.len() > 20 {
                    self.closed.remove(0);
                }
            }
            if self.active >= self.tabs.len() || self.active > i {
                self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
            }
        }
    }

    /// Win11 風格分頁列
    pub fn tabs_ui(&mut self, ui: &mut Ui, pid: usize, s: &Settings, new_tab: &mut bool, actions: &mut Vec<Action>) {
        let vis = ui.visuals().clone();
        let font = FontId::proportional(s.font_size - 0.5);
        self.tab_rects.clear();
        let dragging_tab = egui::DragAndDrop::has_payload_of_type::<TabDrag>(ui.ctx());
        let strip = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut close = None;
            for i in 0..self.tabs.len() {
                let title = self.tabs[i].title();
                let icon = if self.tabs[i].mode == Mode::Search { ph::MAGNIFYING_GLASS } else { egui_phosphor::fill::FOLDER };
                let tw = ui.fonts(|f| f.layout_no_wrap(title.clone(), font.clone(), Color32::WHITE).size().x);
                let w = (tw + 64.0).clamp(90.0, 220.0);
                // 分頁可拖曳：同列換順序、拖到另一側窗格
                let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click_and_drag());
                rec(|| format!("p{}.tab.{}", pid, i), r);
                self.tab_rects.push(r);
                if resp.drag_started() {
                    egui::DragAndDrop::set_payload(ui.ctx(), TabDrag { pane: pid, idx: i, win: CUR_WIN.load(std::sync::atomic::Ordering::Relaxed) });
                }
                let active = i == self.active;
                let p = ui.painter();
                if active {
                    p.rect_filled(r, CornerRadiusTop::r(), vis.extreme_bg_color);
                    p.rect_filled(Rect::from_min_size(Pos2::new(r.left() + 10.0, r.bottom() - 2.0), Vec2::new(r.width() - 20.0, 2.0)), 1.0, theme::accent(s));
                } else if resp.hovered() {
                    p.rect_filled(r, CornerRadiusTop::r(), vis.widgets.hovered.weak_bg_fill);
                }
                let col = if self.tabs[i].mode == Mode::Search { vis.text_color() } else { Color32::from_rgb(234, 182, 58) };
                let ifont = if self.tabs[i].mode == Mode::Search { FontId::proportional(15.0) } else { theme::icon_font(15.0, true) };
                p.text(Pos2::new(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, icon, ifont, col);
                let tr = Rect::from_min_max(Pos2::new(r.left() + 28.0, r.top()), Pos2::new(r.right() - 26.0, r.bottom()));
                p.with_clip_rect(tr).text(Pos2::new(tr.left(), r.center().y), Align2::LEFT_CENTER, &title, font.clone(), if active { vis.strong_text_color() } else { vis.text_color() });
                let xr = Rect::from_center_size(Pos2::new(r.right() - 14.0, r.center().y), Vec2::splat(20.0));
                let xresp = ui.interact(xr, ui.id().with(("tabx", pid, i)), Sense::click());
                rec(|| format!("p{}.tabx.{}", pid, i), xr);
                if self.tabs.len() > 1 && (resp.hovered() || active || xresp.hovered()) {
                    if xresp.hovered() {
                        ui.painter().rect_filled(xr, 4.0, vis.widgets.hovered.bg_fill);
                    }
                    ui.painter().text(xr.center(), Align2::CENTER_CENTER, ph::X, FontId::proportional(12.0), vis.text_color());
                }
                if xresp.clicked() || resp.middle_clicked() {
                    close = Some(i);
                } else if resp.clicked() {
                    self.active = i;
                    actions.push(Action::Activate);
                }
                // 把檔案（或資源回收筒的項目）拖到分頁上＝放進那個分頁的資料夾
                let tab_dir = self.tabs[i].mode == Mode::Dir && !self.tabs[i].in_zip && !platform::is_virtual(&self.tabs[i].path);
                if tab_dir {
                    if let Some(pl) = egui::DragAndDrop::payload::<DragPayload>(ui.ctx()) {
                        if resp.contains_pointer() && drop_ok(&pl, &self.tabs[i].path) {
                            ui.painter().rect_stroke(r.shrink(1.0), 6.0, Stroke::new(1.5_f32, theme::accent(s)), egui::StrokeKind::Inside);
                            note_drop_target(ui.ctx(), &pl, &self.tabs[i].path);
                            if let Some(pl) = resp.dnd_release_payload::<DragPayload>() {
                                actions.push(drop_action(ui.ctx(), &pl, &self.tabs[i].path));
                            }
                        }
                    }
                }
                let resp = if !dragging_tab { resp.on_hover_text(self.tabs[i].path.display().to_string()) } else { resp };
                resp.context_menu(|ui| {
                    crate::theme::menu_ui(ui);
                    let r = ui.button(format!("{}  移到新視窗", ph::APP_WINDOW));
                    rec(|| format!("tabmenu.{}.newwin", pid), r.rect);
                    if r.clicked() {
                        actions.push(Action::TabToNewWindow(i));
                        ui.close_menu();
                    }
                    let r = ui.add_enabled(self.tabs.len() > 1, egui::Button::new(format!("{}  關閉分頁", ph::X)));
                    rec(|| format!("tabmenu.{}.close", pid), r.rect);
                    if r.clicked() {
                        close = Some(i);
                        ui.close_menu();
                    }
                });
            }
            let plus = ui.add(egui::Button::new(ph::PLUS).frame(false).min_size(Vec2::new(30.0, 28.0))).on_hover_text(format!("新增分頁 ({})", s.shortcut_text(crate::settings::Cmd::NewTab)));
            rec(|| format!("p{}.newtab", pid), plus.rect);
            if plus.clicked() {
                *new_tab = true;
                actions.push(Action::Activate);
            }
            if let Some(i) = close {
                self.close_tab(i);
                actions.push(Action::Activate);
            }
        });
        self.strip_rect = strip.response.rect;
    }

    /// 導覽列：上一頁／下一頁／上一層／重新整理 ＋ 麵包屑網址列 ＋ 搜尋框
    pub fn nav_ui(&mut self, ui: &mut Ui, pid: usize, s: &Settings, has_index: bool, index: Option<IndexHandle>, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let t = self.tab_mut();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let b = |ui: &mut Ui, icon: &str, tip: String, en: bool, name: &str| -> bool {
                let r = ui.add_enabled(en, egui::Button::new(egui::RichText::new(icon).size(16.0)).frame(false).min_size(Vec2::new(32.0, 30.0))).on_hover_text(tip);
                rec(|| format!("p{}.{}", pid, name), r.rect);
                r.clicked()
            };
            use crate::settings::Cmd;
            if b(ui, ph::ARROW_LEFT, format!("上一頁 ({})", s.shortcut_text(Cmd::Back)), !t.back.is_empty(), "back") {
                t.go_back(&ctx);
                actions.push(Action::Activate);
            }
            if b(ui, ph::ARROW_RIGHT, format!("下一頁 ({})", s.shortcut_text(Cmd::Forward)), !t.fwd.is_empty(), "fwd") {
                t.go_fwd(&ctx);
                actions.push(Action::Activate);
            }
            if b(ui, ph::ARROW_UP, format!("上一層 ({})", s.shortcut_text(Cmd::Up)), !platform::is_root_view(&t.path) || t.mode == Mode::Search, "up") {
                t.go_up(&ctx);
                actions.push(Action::Activate);
            }
            if b(ui, ph::ARROW_CLOCKWISE, format!("重新整理 ({})", s.shortcut_text(Cmd::Refresh)), true, "refresh") {
                t.reload(&ctx);
                actions.push(Action::Activate);
            }
            ui.add_space(4.0);
            let search_w = (ui.available_width() * 0.25).clamp(140.0, 270.0);
            let addr_w = ui.available_width() - search_w - 8.0;
            let (ar, _) = ui.allocate_exact_size(Vec2::new(addr_w, 30.0), Sense::hover());
            breadcrumb(ui, ar, pid, t, actions);
            ui.add_space(4.0);
            let sid = egui::Id::new(("search", pid, wid()));
            let hint = format!("{} 搜尋 {}", ph::MAGNIFYING_GLASS, if t.mode == Mode::Search { t.search_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { t.title() });
            let resp = ui.add_sized([search_w - (if has_index { 90.0 } else { 60.0 }), 30.0], egui::TextEdit::singleline(&mut t.search_text).id(sid).hint_text(hint).margin(Vec2::new(8.0, 6.0)));
            rec(|| format!("p{}.search", pid), resp.rect);
            if resp.gained_focus() {
                actions.push(Action::Activate);
            }
            if resp.changed() && t.mode == Mode::Dir {
                t.filter = t.search_text.clone();
                t.rebuild_view();
            }
            // 索引就緒時：搜尋結果頁或「本機」頁邊打字邊搜尋
            if resp.changed() && has_index && t.use_index && !t.filter_ui.content && (t.mode == Mode::Search || platform::is_root_view(&t.path)) {
                t.live_due = Some(Instant::now() + Duration::from_millis(120));
            }
            if let Some(d) = t.live_due {
                if Instant::now() >= d {
                    t.live_due = None;
                    if !t.search_text.trim().is_empty() || t.filter_ui.active() {
                        t.start_search(&ctx, index.clone());
                    }
                } else {
                    ctx.request_repaint_after(d - Instant::now());
                }
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && (!t.search_text.is_empty() || t.filter_ui.active()) {
                t.start_search(&ctx, index.clone());
            }
            // 搜尋篩選
            let factive = t.filter_ui.active();
            let fb = ui.add(egui::Button::new(egui::RichText::new(if factive { egui_phosphor::fill::FUNNEL } else { ph::FUNNEL }).size(15.0)).selected(factive).min_size(Vec2::new(28.0, 30.0)));
            rec(|| format!("p{}.filter", pid), fb.rect);
            let fb = fb.on_hover_text("搜尋篩選：大小、日期、類型、只要資料夾、搜尋檔案內容");
            let pop_id = egui::Id::new(("filterpop", pid, wid()));
            if fb.clicked() {
                ui.memory_mut(|m| m.toggle_popup(pop_id));
            }
            let mut run = false;
            if ui.memory(|m| m.is_popup_open(pop_id)) {
                // 靠按鈕右緣對齊往左展開，避免超出視窗被裁掉
                let area = egui::Area::new(pop_id.with("area"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(fb.rect.right_bottom() + Vec2::new(0.0, 4.0))
                    .pivot(egui::Align2::RIGHT_TOP)
                    .constrain(true)
                    .show(&ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_width(300.0);
                            filter_popup(ui, pid, &mut t.filter_ui, &mut run);
                        });
                    });
                let clicked_out = ctx.input(|i| i.pointer.any_click())
                    && ctx.input(|i| i.pointer.interact_pos()).map(|p| !area.response.rect.contains(p) && !fb.rect.contains(p)).unwrap_or(false);
                if clicked_out || ctx.input(|i| i.key_pressed(Key::Escape)) {
                    ui.memory_mut(|m| m.close_popup());
                }
            }
            if run && (!t.search_text.trim().is_empty() || t.filter_ui.active()) {
                ui.memory_mut(|m| m.close_popup());
                t.start_search(&ctx, index.clone());
            }
            let rx = ui.add(egui::Button::new(".*").selected(t.search_regex).min_size(Vec2::new(28.0, 30.0))).on_hover_text("使用正規表示式");
            if rx.clicked() {
                t.search_regex = !t.search_regex;
            }
            if has_index {
                let ix = ui.add(egui::Button::new(ph::LIGHTNING).selected(t.use_index).min_size(Vec2::new(28.0, 30.0))).on_hover_text("使用搜尋索引（即時；關閉＝直接掃描磁碟）");
                rec(|| format!("p{}.use_index", pid), ix.rect);
                if ix.clicked() {
                    t.use_index = !t.use_index;
                }
            }
        });
    }
}


/// 搜尋篩選彈出視窗
fn filter_popup(ui: &mut Ui, pid: usize, f: &mut FilterUi, run: &mut bool) {
    ui.strong("搜尋篩選");
    ui.add_space(2.0);
    let r = ui.checkbox(&mut f.content, "搜尋檔案內容（略過大檔與二進位檔）");
    rec(|| format!("p{}.filter.content", pid), r.rect);
    let r = ui.checkbox(&mut f.dirs_only, "只要資料夾");
    rec(|| format!("p{}.filter.dirs", pid), r.rect);
    ui.horizontal_wrapped(|ui| {
        ui.label("類型");
        let r = ui.selectable_label(f.kind.is_none(), "全部");
        rec(|| format!("p{}.filter.kind.全部", pid), r.rect);
        if r.clicked() {
            f.kind = None;
        }
        for k in KindCat::ALL {
            let r = ui.selectable_label(f.kind == Some(k), k.label());
            rec(|| format!("p{}.filter.kind.{}", pid, k.label()), r.rect);
            if r.clicked() {
                f.kind = if f.kind == Some(k) { None } else { Some(k) };
            }
        }
    });
    egui::Grid::new(("fgrid", pid)).num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
        ui.label("大小");
        let r = ui.add(egui::TextEdit::singleline(&mut f.min_size).hint_text("最小 例 10MB").desired_width(90.0));
        rec(|| format!("p{}.filter.min", pid), r.rect);
        ui.label("～");
        let r = ui.add(egui::TextEdit::singleline(&mut f.max_size).hint_text("最大").desired_width(90.0));
        rec(|| format!("p{}.filter.max", pid), r.rect);
        ui.end_row();
        ui.label("修改日期");
        let r = ui.add(egui::TextEdit::singleline(&mut f.after).hint_text("2026-01-01").desired_width(90.0));
        rec(|| format!("p{}.filter.after", pid), r.rect);
        ui.label("～");
        let r = ui.add(egui::TextEdit::singleline(&mut f.before).hint_text("2026-12-31").desired_width(90.0));
        rec(|| format!("p{}.filter.before", pid), r.rect);
        ui.end_row();
    });
    let bad = [(&f.min_size, true), (&f.max_size, true), (&f.after, false), (&f.before, false)]
        .iter()
        .any(|(t, size)| !t.trim().is_empty() && if *size { fastfm_core::filter::parse_size(t).is_none() } else { fastfm_core::filter::parse_date(t, 0).is_none() });
    if bad {
        ui.colored_label(Color32::from_rgb(220, 80, 60), "格式不正確：大小如 500KB、10MB；日期如 2026-12-05");
    }
    ui.horizontal(|ui| {
        let r = ui.add_enabled(!bad, egui::Button::new(format!("{} 搜尋", ph::MAGNIFYING_GLASS)));
        rec(|| format!("p{}.filter.run", pid), r.rect);
        if r.clicked() {
            *run = true;
        }
        let r = ui.button("清除篩選");
        rec(|| format!("p{}.filter.clear", pid), r.rect);
        if r.clicked() {
            *f = FilterUi::default();
        }
    });
    ui.weak("搜尋框按 Enter 也會套用篩選");
}

struct CornerRadiusTop;
impl CornerRadiusTop {
    fn r() -> egui::CornerRadius {
        egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }
    }
}

/// 麵包屑：點路段跳轉、點空白處改成可輸入的網址
fn breadcrumb(ui: &mut Ui, ar: Rect, pid: usize, t: &mut Tab, actions: &mut Vec<Action>) {
    let ctx = ui.ctx().clone();
    let vis = ui.visuals().clone();
    rec(|| format!("p{}.addr", pid), ar);
    if t.editing_addr {
        let id = egui::Id::new(("addr", pid, wid()));
        // 自動完成：方向鍵選、Tab 補全、Enter 前往（在文字框處理按鍵之前攔截）
        let focused = ctx.memory(|m| m.has_focus(id));
        if focused && !t.addr_sugg.is_empty() {
            let n = t.addr_sugg.len();
            let (down, up, tab) = ui.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                    i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                    i.consume_key(egui::Modifiers::NONE, Key::Tab),
                )
            });
            if down {
                t.addr_sel = Some(t.addr_sel.map(|x| (x + 1) % n).unwrap_or(0));
            }
            if up {
                t.addr_sel = Some(t.addr_sel.map(|x| (x + n - 1) % n).unwrap_or(n - 1));
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            if tab || (enter && t.addr_sel.is_some()) {
                let pick = t.addr_sel.unwrap_or(0).min(n - 1);
                apply_suggestion(t, pick, !enter);
                if tab {
                    move_cursor_end(&ctx, id, &t.addr);
                }
            }
        } else if focused {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
        }
        let out = egui::TextEdit::singleline(&mut t.addr).id(id).lock_focus(true).margin(Vec2::new(8.0, 6.0)).show(&mut ui.new_child(egui::UiBuilder::new().max_rect(ar)));
        if out.response.changed() || t.addr_sugg_for != t.addr {
            update_suggestions(t);
        }
        if !t.addr_sugg.is_empty() {
            let mut clicked = None;
            let area = egui::Area::new(egui::Id::new(("addr_sugg", pid, wid())))
                .order(egui::Order::Foreground)
                .fixed_pos(ar.left_bottom() + Vec2::new(0.0, 2.0))
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(ar.width().min(520.0));
                        for (i, name) in t.addr_sugg.iter().enumerate() {
                            let r = ui.selectable_label(t.addr_sel == Some(i), format!("{}  {}", egui_phosphor::fill::FOLDER, name));
                            rec(|| format!("p{}.sugg.{}", pid, i), r.rect);
                            if r.clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
                });
            t.sugg_rect = area.response.rect;
            if let Some(i) = clicked {
                apply_suggestion(t, i, true);
                out.response.request_focus();
                move_cursor_end(&ctx, id, &t.addr);
            }
        }
        if t.addr_first {
            t.addr_first = false;
            out.response.request_focus();
            let mut st = out.state.clone();
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(t.addr.chars().count()))));
            st.store(&ctx, id);
        }
        let over_popup = !t.addr_sugg.is_empty()
            && ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos())).map(|p| t.sugg_rect.contains(p)).unwrap_or(false);
        if out.response.lost_focus() && over_popup && !ui.input(|i| i.key_pressed(Key::Enter)) {
            // 點建議清單時文字框會先失去焦點：保持編輯狀態
            out.response.request_focus();
        } else if out.response.lost_focus() {
            t.addr_sugg.clear();
            t.addr_sel = None;
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                // 也接受 本機／資源回收筒／shell:…／\\server（共用資料夾清單）／file:///
                let p = crate::args::normalize_path(&t.addr);
                if platform::is_virtual(&p) {
                    t.navigate(p, &ctx);
                } else if p.is_dir() || split_zip_path(&p).is_some() {
                    t.navigate(p, &ctx);
                } else if p.is_file() {
                    actions.push(Action::OpenFile(p));
                    t.editing_addr = false;
                } else {
                    t.status = format!("找不到路徑：{}", p.display());
                    t.editing_addr = false;
                }
            } else {
                t.editing_addr = false;
                t.addr = addr_text(&t.path);
            }
        }
        return;
    }
    let p = ui.painter_at(ar);
    p.rect_filled(ar, 6.0, vis.extreme_bg_color);
    p.rect_stroke(ar, 6.0, vis.widgets.inactive.bg_stroke, egui::StrokeKind::Inside);
    // 背景先註冊；路段按鈕後註冊、在上層
    let bg = ui.interact(ar, ui.id().with(("addrbg", pid)), Sense::click());
    if bg.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::Text);
    }
    if bg.clicked() {
        t.editing_addr = true;
        t.addr_first = true;
        actions.push(Action::Activate);
        ctx.request_repaint();
    }
    // 路段
    let mut segs: Vec<(String, PathBuf)> = vec![];
    segs.push(("本機".into(), PathBuf::new()));
    let unc = fastfm_core::unc::parse_unc(&t.path.to_string_lossy());
    if t.mode == Mode::Search {
        let label = if platform::is_root_view(&t.search_root) {
            format!("搜尋「{}」", t.search_text)
        } else {
            let n = t.search_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| t.search_root.display().to_string());
            format!("在 {} 搜尋「{}」", n, t.search_text)
        };
        segs.push((label, t.search_root.clone()));
    } else if platform::is_bin(&t.path) {
        segs.push(("資源回收筒".into(), t.path.clone()));
    } else if let Some(u) = unc.as_ref().filter(|u| u.is_server_only()) {
        segs.push((format!("\\\\{}", u.server), t.path.clone()));
    } else if !platform::is_root_view(&t.path) {
        if let Some(u) = &unc {
            // \\server\share\… 前面加上伺服器（點了列出共用資料夾）
            segs.push((format!("\\\\{}", u.server), PathBuf::from(format!("\\\\{}", u.server))));
        }
        let anc: Vec<&Path> = t.path.ancestors().collect();
        for a in anc.into_iter().rev() {
            let label = match a.file_name() {
                Some(n) => n.to_string_lossy().into_owned(),
                None => match unc.as_ref().and_then(|u| u.share.clone()) {
                    Some(sh) => sh,
                    None => a.display().to_string().trim_end_matches(['\\', '/']).to_string(),
                },
            };
            let label = if label.is_empty() { "/".to_string() } else { label };
            segs.push((label, a.to_path_buf()));
        }
    }
    let font = FontId::proportional(ui.style().text_styles[&egui::TextStyle::Body].size);
    let widths: Vec<f32> = segs.iter().map(|(l, _)| ui.fonts(|f| f.layout_no_wrap(l.clone(), font.clone(), Color32::WHITE).size().x) + 14.0).collect();
    let chev = 16.0;
    let avail = ar.width() - 40.0;
    let mut start = 0;
    let mut total: f32 = widths.iter().map(|w| w + chev).sum();
    while total > avail && start + 1 < segs.len() {
        total -= widths[start] + chev;
        start += 1;
    }
    let mut x = ar.left() + 6.0;
    if start > 0 {
        p.text(Pos2::new(x + 6.0, ar.center().y), Align2::LEFT_CENTER, "…", font.clone(), vis.weak_text_color());
        x += 22.0;
    }
    let mut goto = None;
    let n = segs.len();
    for (i, (label, path)) in segs.iter().enumerate().skip(start) {
        let r = Rect::from_min_size(Pos2::new(x, ar.top() + 3.0), Vec2::new(widths[i], ar.height() - 6.0));
        let resp = ui.interact(r, ui.id().with(("seg", pid, i)), Sense::click());
        rec(|| format!("p{}.seg.{}", pid, label), r);
        if resp.hovered() {
            p.rect_filled(r, 4.0, vis.widgets.hovered.weak_bg_fill);
        }
        let col = if i + 1 == n { vis.strong_text_color() } else { vis.text_color() };
        p.text(r.center(), Align2::CENTER_CENTER, label, font.clone(), col);
        if resp.clicked() {
            goto = Some(path.clone());
        }
        x += widths[i];
        if i + 1 < n {
            p.text(Pos2::new(x + chev / 2.0, ar.center().y), Align2::CENTER_CENTER, ph::CARET_RIGHT, FontId::proportional(11.0), vis.weak_text_color());
            x += chev;
        }
    }
    if let Some(g) = goto {
        if g != t.path || t.mode == Mode::Search {
            t.navigate(g, &ctx);
        }
        actions.push(Action::Activate);
    }
}
fn update_suggestions(t: &mut Tab) {
    t.addr_sugg_for = t.addr.clone();
    t.addr_sel = None;
    let exp = crate::pathx::expand(&t.addr);
    let Some((dir, prefix)) = crate::pathx::split_for_complete(&exp) else {
        t.addr_sugg.clear();
        return;
    };
    let cached = matches!(&t.addr_cache, Some((d, _)) if *d == dir);
    if !cached {
        t.addr_cache = Some((dir.clone(), crate::pathx::list_subdirs(&dir)));
    }
    let subs = &t.addr_cache.as_ref().unwrap().1;
    let mut v = crate::pathx::complete_in(subs, &prefix, 12);
    // 已完整輸入且唯一時不再提示
    if v.len() == 1 && v[0] == prefix {
        v.clear();
    }
    t.addr_sugg = v;
}

fn apply_suggestion(t: &mut Tab, i: usize, add_sep: bool) {
    let Some(name) = t.addr_sugg.get(i).cloned() else { return };
    let exp = crate::pathx::expand(&t.addr);
    let Some((dir, _)) = crate::pathx::split_for_complete(&exp) else { return };
    let sep = std::path::MAIN_SEPARATOR;
    let mut p = dir.join(&name).display().to_string();
    if add_sep {
        p.push(sep);
    }
    t.addr = p;
    if add_sep {
        update_suggestions(t);
    } else {
        t.addr_sugg_for = t.addr.clone();
        t.addr_sugg.clear();
        t.addr_sel = None;
    }
}

fn move_cursor_end(ctx: &egui::Context, id: egui::Id, text: &str) {
    if let Some(mut st) = egui::TextEdit::load_state(ctx, id) {
        let n = text.chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(n))));
        st.store(ctx, id);
    }
}

/// 本地時區偏移（秒）。Windows 用 GetTimeZoneInformation 太麻煩，改用環境變數 TZ 或預設 +8。
pub fn local_offset_secs() -> i64 {
    static OFF: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        #[cfg(windows)]
        {
            crate::platform::tz_offset_secs().unwrap_or(8 * 3600)
        }
        #[cfg(not(windows))]
        {
            8 * 3600
        }
    })
}

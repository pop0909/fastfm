use crate::nav::{nav_ui, NavItems, NavReq};
use crate::pane::{Action, DragPayload, ListCtx, Mode, Pane, Tab, TabDrag};
use fastfm_core::ops::{Conflict, OpCtl};
use fastfm_core::undo::UndoRec;
use std::collections::VecDeque;
use crate::platform;
use crate::preview::Preview;
use crate::settings::{format_binding, format_shortcut, Binding, Cmd, PaneState, Settings, TabState, ThemeMode, ViewMode, WindowState};
use crate::testhook::rec;
use crate::theme;
use crate::thumbs::Thumbs;
use crate::props::PropCache;
use fastfm_core::defaultfm::Registry;
use fastfm_core::group::GroupBy;
use fastfm_core::recycle::BinItem;
use crate::tools::{DupesTool, RenameTool, SpaceTool, ToolReq};
use crate::idxsvc::{IndexCfg, IndexHandle, IndexSvc, Phase};
use crate::Args;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as ph;
use fastfm_core::fsops;
use fastfm_core::listing::SortKey;
use fastfm_core::util::format_size;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use fastfm_core::elevate::{elev_error_msg, is_denied_msg, summarize, AdminPolicy, Denied, ElevJob, ElevOp};
use crate::elevated::Elevator;

/// 視窗標題（以系統管理員執行時標示）
pub fn window_title() -> String {
    if crate::idxsvc::is_elevated() {
        "FastFM 檔案管理器（系統管理員）".into()
    } else {
        "FastFM 檔案管理器".into()
    }
}

enum Confirm {
    Trash { paths: Vec<PathBuf> },
    Undo(UndoRec),
    Rename,
    Reset,
    /// 資源回收筒永久刪除（stage 0 → 1 二次確認）
    Purge { items: Vec<BinItem>, stage: u8 },
    /// 清空資源回收筒（二次確認）
    EmptyBin { stage: u8 },
    /// 設為預設檔案管理員（說明 + 確認）
    DefaultFm,
    /// 啟動時發現預設檔案管理器指向的 FastFM 已不存在
    FmMissing { registered: PathBuf },
}

pub struct ShortcutDlg {
    pub pi: usize,
    pub dir: PathBuf,
    pub target: String,
    pub name: String,
    pub err: Option<String>,
    /// 第一次顯示時把游標放進目標欄
    pub focused: bool,
}

/// 復原／取消復原後要重新整理的資料夾
fn undo_dirs(rec: &UndoRec) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![];
    let mut add = |p: &std::path::Path| {
        if let Some(d) = p.parent() {
            if !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_path_buf());
            }
        }
    };
    match rec {
        UndoRec::Moved(v) => v.iter().for_each(|(a, b)| {
            add(a);
            add(b);
        }),
        UndoRec::Renamed { from, .. } => add(from),
        UndoRec::NewFolder(p) | UndoRec::NewFile { path: p, .. } => add(p),
        UndoRec::Copied(v) | UndoRec::Trashed(v) => v.iter().for_each(|p| add(p)),
    }
    dirs
}

struct OpDone {
    msg: String,
    refresh: Vec<PathBuf>,
    trashed: Vec<PathBuf>,
    select: Option<String>,
}

/// 背景檔案工作（佇列，一次執行一個）
#[derive(Clone)]
enum JobKind {
    Transfer { srcs: Vec<PathBuf>, dest: PathBuf, mov: bool },
    Extract { zip: PathBuf, dest: PathBuf },
    Compress { srcs: Vec<PathBuf>, dest_zip: PathBuf },
    /// 從資源回收筒還原
    /// dest＝拖放到這個資料夾（原始名稱落地）；None＝還原到原位置
    Restore { items: Vec<BinItem>, dest: Option<PathBuf> },
    /// 送資源回收筒（權限不足時可提權）
    Trash { paths: Vec<PathBuf> },
}

enum JobMsg {
    Conflict { src: PathBuf, dst: PathBuf, src_info: Option<String>, reply: mpsc::Sender<(Conflict, bool)> },
    Done(OpDone, Option<UndoRec>),
    /// 存取被拒：問要不要以系統管理員身分繼續
    Denied { ops: Vec<ElevOp>, reply: mpsc::Sender<(Denied, bool)> },
}

/// 「需要系統管理員權限」對話框
struct AdminAsk {
    ops: Vec<ElevOp>,
    /// 背景工作在等回覆；None＝單一動作（重新命名、新增資料夾）
    reply: Option<mpsc::Sender<(Denied, bool)>>,
    all: bool,
}

/// 背景工作中：把存取被拒的操作交給 UI 詢問並等回覆
fn ask_denied(tx: &mpsc::Sender<JobMsg>, ctx: &egui::Context, ops: &[ElevOp]) -> (Denied, bool) {
    let (rtx, rrx) = mpsc::channel();
    if tx.send(JobMsg::Denied { ops: ops.to_vec(), reply: rtx }).is_err() {
        return (Denied::Cancel, false);
    }
    ctx.request_repaint();
    rrx.recv().unwrap_or((Denied::Cancel, false))
}

/// 以系統管理員身分執行收集到的操作：回傳（成功數, 錯誤, UAC 失敗訊息）
fn run_elevated(elev: &dyn Elevator, ops: &[ElevOp]) -> (usize, Vec<String>, Option<String>) {
    if ops.is_empty() {
        return (0, vec![], None);
    }
    match elev.run(&ElevJob::new(ops.to_vec())) {
        Ok(res) => {
            let s = summarize(ops, &res);
            (s.ok.len(), s.errors, None)
        }
        Err(e) => (0, vec![], Some(elev_error_msg(&e, ops.len()))),
    }
}

fn elevated_note(ok: usize, errs: &[String], uac: &Option<String>, denied_skipped: usize) -> String {
    let mut m = String::new();
    if ok > 0 {
        m.push_str(&format!("；以系統管理員身分完成 {} 項", ok));
    }
    if !errs.is_empty() {
        m.push_str(&format!("；{} 項仍失敗：{}", errs.len(), errs[0]));
    }
    if let Some(u) = uac {
        m.push_str(&format!("；{}", u));
    }
    if denied_skipped > 0 {
        m.push_str(&format!("；{} 項因權限不足略過", denied_skipped));
    }
    m
}

struct Job {
    label: String,
    ctl: Arc<OpCtl>,
    started: Instant,
    rx: mpsc::Receiver<JobMsg>,
    /// 暫停累計（不算進速度）
    paused_total: Duration,
    paused_since: Option<Instant>,
}

struct ConflictAsk {
    src: PathBuf,
    dst: PathBuf,
    src_info: Option<String>,
    reply: mpsc::Sender<(Conflict, bool)>,
    all: bool,
}

fn job_label(k: &JobKind) -> String {
    match k {
        JobKind::Transfer { srcs, mov, .. } => format!("{} {} 個項目", if *mov { "移動" } else { "複製" }, srcs.len()),
        JobKind::Extract { zip, .. } => format!("解壓縮 {}", zip.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()),
        JobKind::Compress { dest_zip, .. } => format!("壓縮成 {}", dest_zip.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()),
        JobKind::Restore { items, dest: None } => format!("還原 {} 個項目", items.len()),
        JobKind::Restore { items, dest: Some(d) } => format!("從資源回收筒移動 {} 個項目到 {}", items.len(), d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.display().to_string())),
        JobKind::Trash { paths } => format!("刪除 {} 個項目（資源回收筒）", paths.len()),
    }
}

/// 在 zip 內的虛擬路徑
fn is_virtual(p: &std::path::Path) -> bool {
    !p.exists() && fastfm_core::archive::split_zip_path(p).map(|(_, i)| !i.is_empty()).unwrap_or(false)
}

fn sort_code(k: SortKey) -> u8 {
    match k {
        SortKey::Name => 0,
        SortKey::Modified => 1,
        SortKey::Kind => 2,
        SortKey::Size => 3,
    }
}
fn sort_from(c: u8) -> SortKey {
    match c {
        1 => SortKey::Modified,
        2 => SortKey::Kind,
        3 => SortKey::Size,
        _ => SortKey::Name,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SettingsPage {
    Look,
    Layout,
    Columns,
    Behavior,
    Index,
    Keys,
    About,
}

/// 視窗位置（邏輯像素：egui 點 × 縮放）
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WinGeom {
    /// 外框左上角
    pub pos: Option<[f32; 2]>,
    /// 內容區大小
    pub size: Option<[f32; 2]>,
    /// 內容區左上角（判斷分頁放到哪個視窗用，不存檔）
    pub inner: Option<[f32; 2]>,
}

/// 額外的 FastFM 視窗（同一行程的 egui viewport）。繪製時和 App 的「目前視窗」欄位互換。
pub struct WinState {
    pub vid: u64,
    pub panes: [Pane; 2],
    pub active: usize,
    pub dual: bool,
    pane_rects: [Rect; 2],
    preview: Preview,
    focus_search: Option<usize>,
    dragging_out: bool,
    /// 從資源回收筒拖出去之後，要再重新整理回收筒清單的時間點（檔案總管的搬移是非同步的）
    bin_refresh_at: Vec<Instant>,
    tab_switch: bool,
    /// 建立時的位置（給 ViewportBuilder，之後不再變，避免和使用者拖曳互相拉扯）
    init: WinGeom,
    /// 目前位置（存設定用）
    pub geom: WinGeom,
    pub close: bool,
    /// 最後操作的先後（重疊時，分頁放到最上層＝最近用過的視窗）
    pub z: u64,
}

/// 視窗相關的請求：在所有視窗畫完後統一處理
enum WinReq {
    /// 新視窗（at：放開滑鼠的全域位置）
    New { tab: Tab, at: Option<Pos2> },
    /// 把 from 視窗的分頁移到 at 底下的視窗；沒有視窗就開新視窗
    MoveTab { from: u64, pane: usize, idx: usize, at: Pos2 },
    /// 結束整個程式（保留所有視窗，下次還原）
    QuitAll,
}

/// 所有視窗（主視窗與子視窗）共用的標題列／工作列圖示；和 exe 內嵌的 fastfm.ico 同一張圖
pub fn app_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let img = image::load_from_memory_with_format(include_bytes!("../assets/icon48.png"), image::ImageFormat::Png).expect("內嵌圖示").into_rgba8();
        let (width, height) = img.dimensions();
        Arc::new(egui::IconData { rgba: img.into_raw(), width, height })
    })
    .clone()
}

/// 頂層面板的 Id：主視窗維持原本的名字，其他視窗加上視窗編號
fn win_id(name: &str) -> egui::Id {
    match crate::pane::wid() {
        0 => egui::Id::new(name),
        w => egui::Id::new(name).with(w),
    }
}

fn pane_states(panes: &[Pane; 2]) -> Vec<PaneState> {
    panes
        .iter()
        .map(|p| PaneState {
            tabs: p.tabs.iter().map(|t| TabState { path: if t.mode == Mode::Search { t.search_root.clone() } else { t.path.clone() }, view: t.view_mode }).collect(),
            active: p.active,
        })
        .collect()
}

/// 由設定建立一個窗格（over：命令列指定的路徑）
fn make_pane(ctx: &egui::Context, s: &Settings, ps: Option<&PaneState>, over: Option<PathBuf>, right: bool) -> Pane {
    let mut tabs = vec![];
    let mut active = 0;
    if let Some(ps) = ps {
        for ts in &ps.tabs {
            if usable(&ts.path) {
                tabs.push(Tab::new(ts.path.clone(), ctx, s.show_hidden, ts.view));
            }
        }
        active = ps.active.min(tabs.len().saturating_sub(1));
    }
    if let Some(p) = over {
        if tabs.is_empty() {
            tabs.push(Tab::new(p, ctx, s.show_hidden, s.default_view));
        } else {
            tabs[active].navigate(p, ctx);
            tabs[active].back.clear();
        }
    }
    if tabs.is_empty() {
        let p = if right && cfg!(windows) { PathBuf::new() } else { home() };
        tabs.push(Tab::new(p, ctx, s.show_hidden, s.default_view));
    }
    Pane::new(tabs, active)
}

impl WinState {
    fn new(vid: u64, panes: [Pane; 2], active: usize, dual: bool, geom: WinGeom) -> WinState {
        WinState {
            vid,
            panes,
            active,
            dual,
            pane_rects: [Rect::NOTHING; 2],
            preview: Preview::default(),
            focus_search: None,
            dragging_out: false,
            bin_refresh_at: vec![],
            tab_switch: false,
            init: geom,
            geom,
            close: false,
            z: 0,
        }
    }
    fn tab_count(&self) -> usize {
        self.panes[0].tabs.len() + if self.dual { self.panes[1].tabs.len() } else { 0 }
    }
}

pub struct App {
    pub s: Settings,
    pub panes: [Pane; 2],
    pub active: usize,
    nav_items: NavItems,
    preview: Preview,
    thumbs: Thumbs,
    props: PropCache,
    /// 登錄檔（預設檔案管理員）；測試用記憶體版本
    pub reg: Box<dyn Registry>,
    default_fm_on: Option<bool>,
    /// 下一格要把這個視窗帶到最前面（0＝主視窗）
    focus_next: Option<u64>,
    clip: Option<(Vec<PathBuf>, bool)>,
    confirm: Option<Confirm>,
    rename_tool: RenameTool,
    dupes: DupesTool,
    space: SpaceTool,
    pub(crate) idx: IndexSvc,
    /// 索引設定頁的草稿（磁碟、排除資料夾），按「套用」才生效
    idx_draft: Option<(Vec<String>, String)>,
    idx_drives: Vec<PathBuf>,
    idx_test: bool,
    ops_rx: Option<mpsc::Receiver<OpDone>>,
    busy: Option<String>,
    pub status: String,
    pub show_settings: bool,
    settings_page: SettingsPage,
    capture: Option<Cmd>,
    args: Args,
    startup_pending: bool,
    mem_text: String,
    mem_at: Instant,
    exit_at: Option<Instant>,
    ctrl_v_was_down: bool,
    tab_switch: bool,
    /// raw_hook 攔截到的側鍵（Extra1＝後、Extra2＝前），本幀稍後處理
    mouse_nav: Option<PointerButton>,
    focus_search: Option<usize>,
    watcher: Option<notify::RecommendedWatcher>,
    watch_rx: Option<mpsc::Receiver<PathBuf>>,
    watched: Vec<PathBuf>,
    watch_pending: HashMap<PathBuf, Instant>,
    saved: Option<Settings>,
    save_check: Instant,
    persist: bool,
    applied: Option<(ThemeMode, [u8; 3], f32, f32)>,
    dark: Option<bool>,
    tz: i64,
    pane_rects: [Rect; 2],
    dragging_out: bool,
    /// 從資源回收筒拖出去之後，要再重新整理回收筒清單的時間點（檔案總管的搬移是非同步的）
    bin_refresh_at: Vec<Instant>,
    pub log_actions: Vec<String>,
    jobs: VecDeque<JobKind>,
    job: Option<Job>,
    conflict: Option<ConflictAsk>,
    pub undo: Option<UndoRec>,
    /// 取消復原（只有移動與重新命名）
    pub redo: Option<UndoRec>,
    /// 建立捷徑對話框
    pub shortcut_dlg: Option<ShortcutDlg>,
    /// 測試用：新工作一開始就暫停
    pub job_start_paused: bool,
    /// 提權執行器（測試時換成假的）
    pub elevator: Arc<dyn Elevator>,
    admin_ask: Option<AdminAsk>,
    /// 其他視窗
    pub wins: Vec<WinState>,
    /// 正在繪製的視窗（0＝主視窗）
    pub cur_win: u64,
    next_vid: u64,
    pub root_geom: WinGeom,
    win_reqs: Vec<WinReq>,
    /// 對話框與工具視窗顯示在哪個視窗（最後操作的那個）
    pub dlg_win: u64,
    quitting: bool,
    z_counter: u64,
    root_z: u64,
    /// 測試用：在主 viewport 裡畫這個子視窗
    pub view_child: Option<u64>,
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn usable(p: &std::path::Path) -> bool {
    platform::is_root_view(p) || platform::is_bin(p) || p.is_dir()
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Args) -> App {
        crate::ipc::set_ctx(&cc.egui_ctx);
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = cc.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    platform::HWND_VAL.store(w.hwnd.get(), Ordering::Relaxed);
                }
            }
        }
        App::with_ctx(&cc.egui_ctx, args, Settings::load(), true)
    }

    pub fn with_ctx(ctx: &egui::Context, args: Args, s: Settings, persist: bool) -> App {
        crate::fonts::install(ctx);
        crate::shellx::start_load(Some(ctx.clone()));
        let mut s = s;
        if args.single {
            s.dual = false;
        }
        let mut left = make_pane(ctx, &s, s.panes.first(), args.left.clone(), false);
        let right = make_pane(ctx, &s, s.panes.get(1), args.right.clone(), true);
        // 上次開著的其他視窗（命令列指定路徑時只開主視窗）
        let restore = args.left.is_none() && args.search.is_none() && args.tool.is_none();
        let mut wins = vec![];
        if restore {
            for (i, ws) in s.windows.iter().enumerate() {
                let a = make_pane(ctx, &s, ws.panes.first(), None, false);
                let b = make_pane(ctx, &s, ws.panes.get(1), None, true);
                let geom = WinGeom { pos: ws.pos, size: ws.size, inner: None };
                let mut w = WinState::new(i as u64 + 1, [a, b], if ws.dual { ws.active_pane.min(1) } else { 0 }, ws.dual, geom);
                w.z = i as u64 + 1;
                wins.push(w);
            }
        }
        let next_vid = wins.len() as u64 + 1;
        let root_geom = WinGeom { pos: s.main_pos, size: s.main_size, inner: None };
        left.tab_mut().pending_select = args.select.clone();
        let active = if s.dual { s.active_pane.min(1) } else { 0 };
        let reg = if persist { crate::fmreg::system_registry() } else { crate::fmreg::mem_registry() };
        // 預設檔案管理器指向別的 FastFM：那個 exe 不見了就跳出提醒（開資料夾會失敗），還在就只在狀態列提示
        let mut startup_status = args.note.clone().unwrap_or_default();
        let mut startup_confirm = None;
        if let Some(other) = crate::fmreg::registered_elsewhere(&*reg) {
            if other.exists() {
                startup_status = format!("預設檔案管理器使用的是另一個 FastFM：{}", other.display());
            } else {
                startup_confirm = Some(Confirm::FmMissing { registered: other });
            }
        }
        App {
            panes: [left, right],
            active,
            nav_items: NavItems::load(),
            preview: Preview::default(),
            thumbs: Thumbs::default(),
            props: {
                let mut pc = PropCache::default();
                pc.set_repaint(ctx);
                pc
            },
            reg,
            default_fm_on: None,
            focus_next: None,
            clip: None,
            confirm: startup_confirm,
            rename_tool: RenameTool::default(),
            dupes: DupesTool::default(),
            space: SpaceTool::default(),
            idx: {
                let mut svc = IndexSvc::new(index_cfg(&s, persist));
                if svc.cfg.enabled && !svc.cfg.lazy {
                    svc.start(ctx, false);
                }
                svc
            },
            idx_draft: None,
            idx_drives: Vec::new(),
            idx_test: false,
            ops_rx: None,
            busy: None,
            status: startup_status,
            show_settings: false,
            settings_page: SettingsPage::Look,
            capture: None,
            startup_pending: args.search.is_some() || args.tool.is_some() || args.exit_after_list,
            args,
            mem_text: String::new(),
            mem_at: Instant::now() - Duration::from_secs(10),
            exit_at: None,
            ctrl_v_was_down: false,
            tab_switch: false,
            mouse_nav: None,
            focus_search: None,
            watcher: None,
            watch_rx: None,
            watched: vec![],
            watch_pending: HashMap::new(),
            saved: if persist { Some(s.clone()) } else { None },
            save_check: Instant::now(),
            persist,
            applied: None,
            dark: None,
            tz: crate::pane::local_offset_secs(),
            pane_rects: [Rect::NOTHING; 2],
            dragging_out: false,
            bin_refresh_at: vec![],
            log_actions: vec![],
            jobs: VecDeque::new(),
            job: None,
            conflict: None,
            undo: None,
            redo: None,
            shortcut_dlg: None,
            job_start_paused: false,
            elevator: crate::elevated::default_elevator(),
            admin_ask: None,
            wins,
            cur_win: 0,
            next_vid,
            root_geom,
            win_reqs: vec![],
            dlg_win: 0,
            quitting: false,
            z_counter: next_vid,
            root_z: 0,
            view_child: None,
            s,
        }
    }

    fn tab(&mut self) -> &mut Tab {
        let a = self.active;
        self.panes[a].tab_mut()
    }

    fn startup(&mut self, ctx: &egui::Context) {
        if !self.startup_pending || self.panes[0].tab().loading {
            return;
        }
        self.startup_pending = false;
        let left = self.panes[0].tab().path.clone();
        if let Some(q) = self.args.search.clone() {
            let t = self.panes[0].tab_mut();
            t.search_text = q;
            let h = Some(self.idx.handle()).filter(|h| h.is_ready());
            t.start_search(ctx, h);
        }
        match self.args.tool.as_deref() {
            Some("space") => {
                self.space.root = left.display().to_string();
                self.space.open = true;
                if self.args.autorun {
                    self.space.start(ctx);
                }
            }
            Some("dupes") => {
                self.dupes.root = left.display().to_string();
                self.dupes.open = true;
                if self.args.autorun {
                    self.dupes.start(ctx);
                }
            }
            Some("rename") => {
                let t = self.panes[0].tab();
                let paths: Vec<PathBuf> = t.view.iter().map(|&i| t.entries[i as usize].path.to_path_buf()).filter(|p| p.is_file()).take(200).collect();
                self.rename_tool.open_with(paths);
                if self.args.autorun {
                    self.rename_tool.rule.find = "IMG_".into();
                    self.rename_tool.rule.replace = String::new();
                    self.rename_tool.rule.template = "旅行_{n}_{name}{ext}".into();
                    self.rename_tool.rule.pad = 3;
                }
            }
            Some("settings") => self.show_settings = true,
            _ => {}
        }
        if self.args.exit_after_list && self.args.search.is_none() {
            self.exit_at = Some(Instant::now() + Duration::from_millis(1500));
        }
    }

    fn start_op(&mut self, label: String, ctx: &egui::Context, f: impl FnOnce() -> OpDone + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.ops_rx = Some(rx);
        self.busy = Some(label);
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let r = f();
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
    }

    fn current_dir_of(&self, pi: usize) -> Option<PathBuf> {
        let t = self.panes[pi].tab();
        if t.mode == Mode::Dir && !t.in_zip && !platform::is_virtual(&t.path) {
            Some(t.path.clone())
        } else {
            None
        }
    }

    fn transfer(&mut self, srcs: Vec<PathBuf>, dest: PathBuf, cut: bool, ctx: &egui::Context) {
        let n = srcs.len();
        if srcs.iter().any(|p| is_virtual(p)) || is_virtual(&dest) {
            self.status = "壓縮檔內的項目不能直接複製或移動，請先解壓縮".into();
            return;
        }
        crate::log(&format!("transfer {} items cut={} dest={}", n, cut, dest.display()));
        self.log_actions.push(format!("transfer {} {} {}", n, if cut { "move" } else { "copy" }, dest.display()));
        self.enqueue(JobKind::Transfer { srcs, dest, mov: cut }, ctx);
    }

    fn enqueue(&mut self, k: JobKind, ctx: &egui::Context) {
        self.jobs.push_back(k);
        self.poll_jobs(ctx);
    }

    fn start_job(&mut self, k: JobKind, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctl = Arc::new(OpCtl::default());
        if self.job_start_paused {
            ctl.pause.store(true, Ordering::Relaxed);
        }
        let label = job_label(&k);
        let ctl2 = ctl.clone();
        let ctx2 = ctx.clone();
        let elev = self.elevator.clone();
        std::thread::spawn(move || {
            let (done, undo) = match k {
                JobKind::Transfer { srcs, dest, mov } => {
                    let mut apply_all: Option<Conflict> = None;
                    let tx2 = tx.clone();
                    let ctx3 = ctx2.clone();
                    let tx4 = tx.clone();
                    let ctx4 = ctx2.clone();
                    let mut pol = AdminPolicy::default();
                    let rep = fastfm_core::ops::transfer_ex(&srcs, &dest, mov, &ctl2, &mut |src, dst| {
                        if let Some(c) = apply_all {
                            return c;
                        }
                        let (rtx, rrx) = mpsc::channel();
                        if tx2.send(JobMsg::Conflict { src: src.to_path_buf(), dst: dst.to_path_buf(), src_info: None, reply: rtx }).is_err() {
                            return Conflict::Skip;
                        }
                        ctx3.request_repaint();
                        match rrx.recv() {
                            Ok((c, all)) => {
                                if all {
                                    apply_all = Some(c);
                                }
                                c
                            }
                            Err(_) => Conflict::Skip,
                        }
                    }, &mut |ops| pol.decide(|| ask_denied(&tx4, &ctx4, ops)));
                    let (eok, eerr, uac) = if rep.cancelled { (0, vec![], None) } else { run_elevated(&*elev, &rep.elevate) };
                    let mut refresh = vec![dest.clone()];
                    if mov {
                        for s in &srcs {
                            if let Some(pp) = s.parent() {
                                if !refresh.iter().any(|r| r == pp) {
                                    refresh.push(pp.to_path_buf());
                                }
                            }
                        }
                    }
                    let verb = if mov { "移動" } else { "複製" };
                    let note = elevated_note(eok, &eerr, &uac, rep.denied_skipped);
                    let msg = if rep.cancelled {
                        let pend = if rep.elevate.is_empty() { String::new() } else { format!("，需要系統管理員權限的 {} 項未處理", rep.elevate.len()) };
                        format!("已取消{}（完成 {} 項{}）", verb, rep.done.len(), pend)
                    } else if rep.done.is_empty() && !rep.elevate.is_empty() && rep.errors.is_empty() {
                        match &uac {
                            Some(u) => u.clone(),
                            None if eerr.is_empty() => format!("已以系統管理員身分{} {} 個項目到 {}", verb, eok, dest.display()),
                            None => format!("以系統管理員身分{}：完成 {} 項，{} 項失敗：{}", verb, eok, eerr.len(), eerr[0]),
                        }
                    } else if !rep.errors.is_empty() {
                        format!("完成 {} 項，{} 個失敗：{}", rep.done.len(), rep.errors.len(), rep.errors[0])
                    } else {
                        format!(
                            "已{} {} 個項目到 {}{}",
                            verb,
                            rep.done.len(),
                            dest.display(),
                            if rep.skipped > 0 { format!("（略過 {} 項）", rep.skipped) } else { String::new() }
                        )
                    };
                    let msg = if rep.cancelled || (rep.done.is_empty() && !rep.elevate.is_empty() && rep.errors.is_empty()) {
                        if rep.denied_skipped > 0 && !rep.cancelled { format!("{}{}", msg, elevated_note(0, &[], &None, rep.denied_skipped)) } else { msg }
                    } else {
                        format!("{}{}", msg, note)
                    };
                    let select = rep.done.first().and_then(|d| d.1.file_name()).map(|n| n.to_string_lossy().into_owned());
                    let undo = if rep.done.is_empty() {
                        None
                    } else if mov {
                        Some(UndoRec::Moved(rep.done.clone()))
                    } else {
                        Some(UndoRec::Copied(rep.done.iter().map(|d| d.1.clone()).collect()))
                    };
                    (OpDone { msg, refresh, trashed: vec![], select }, undo)
                }
                JobKind::Extract { zip, dest } => {
                    let parent = dest.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| dest.clone());
                    let msg = match fastfm_core::archive::extract_all(&zip, &dest, &ctl2) {
                        Ok(r) if r.cancelled => format!("已取消解壓縮（已解出 {} 個檔案）", r.files),
                        Ok(r) => format!(
                            "已解壓縮 {} 個檔案到 {}{}",
                            r.files,
                            dest.display(),
                            if r.skipped_existing > 0 { format!("（{} 個已存在的檔案未覆蓋）", r.skipped_existing) } else { String::new() }
                        ),
                        Err(e) => format!("解壓縮失敗：{}", e),
                    };
                    let select = if parent != dest { dest.file_name().map(|n| n.to_string_lossy().into_owned()) } else { None };
                    (OpDone { msg, refresh: vec![parent, dest], trashed: vec![], select }, None)
                }
                JobKind::Compress { srcs, dest_zip } => {
                    let parent = dest_zip.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let msg = match fastfm_core::archive::compress(&srcs, &dest_zip, &ctl2) {
                        Ok(true) => format!("已壓縮成 {}", dest_zip.display()),
                        Ok(false) => "已取消壓縮".into(),
                        Err(e) => format!("壓縮失敗：{}", e),
                    };
                    let select = dest_zip.file_name().map(|n| n.to_string_lossy().into_owned());
                    (OpDone { msg, refresh: vec![parent], trashed: vec![], select }, None)
                }
                JobKind::Trash { paths } => {
                    let n = paths.len();
                    let mut refresh: Vec<PathBuf> = paths.iter().filter_map(|p| p.parent().map(|x| x.to_path_buf())).collect();
                    refresh.sort();
                    refresh.dedup();
                    refresh.push(PathBuf::from(platform::BIN_PATH));
                    let msg = match fsops::trash_many(&paths) {
                        Ok(()) => format!("已將 {} 個項目移到資源回收筒", n),
                        Err(e) if !is_denied_msg(&e) => format!("送資源回收筒失敗（未刪除任何檔案）：{}", e),
                        Err(_) => {
                            // 有項目權限不足：逐一處理，被拒的問使用者
                            let mut pol = AdminPolicy::default();
                            let (mut done, mut skipped, mut cancelled) = (0usize, 0usize, false);
                            let mut ops = vec![];
                            let mut errs: Vec<String> = vec![];
                            for p in &paths {
                                if p.symlink_metadata().is_err() {
                                    done += 1; // 整批時已經送出
                                    continue;
                                }
                                match fsops::trash_many(&[p.clone()]) {
                                    Ok(()) => done += 1,
                                    Err(e) if is_denied_msg(&e) => {
                                        let op = vec![ElevOp::Trash { path: p.clone() }];
                                        match pol.decide(|| ask_denied(&tx, &ctx2, &op)) {
                                            Denied::Elevate => ops.extend(op),
                                            Denied::Skip => skipped += 1,
                                            Denied::Cancel => {
                                                cancelled = true;
                                                break;
                                            }
                                        }
                                    }
                                    Err(e) => errs.push(format!("{}：{}", p.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(), e)),
                                }
                            }
                            if cancelled {
                                format!("已取消刪除（{} 個項目已移到資源回收筒）", done)
                            } else {
                                let (eok, eerr, uac) = run_elevated(&*elev, &ops);
                                let mut m = format!("已將 {} 個項目移到資源回收筒", done + eok);
                                if !errs.is_empty() {
                                    m.push_str(&format!("；{} 個失敗：{}", errs.len(), errs[0]));
                                }
                                if eok > 0 {
                                    m.push_str(&format!("（其中 {} 項以系統管理員身分）", eok));
                                }
                                m.push_str(&elevated_note(0, &eerr, &uac, skipped));
                                m
                            }
                        }
                    };
                    let trashed: Vec<PathBuf> = paths.iter().filter(|p| p.symlink_metadata().is_err()).cloned().collect();
                    let undo = (!trashed.is_empty()).then(|| UndoRec::Trashed(trashed.clone()));
                    (OpDone { msg, refresh, trashed, select: None }, undo)
                }
                JobKind::Restore { items, dest } => {
                    let bin = crate::recyclebin::bin();
                    let mut apply_all: Option<Conflict> = None;
                    let tx2 = tx.clone();
                    let ctx3 = ctx2.clone();
                    let tz = crate::pane::local_offset_secs();
                    let exists = |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok();
                    let mut pol = AdminPolicy::default();
                    let (tx5, ctx5) = (tx.clone(), ctx2.clone());
                    let mut rep = fastfm_core::recycle::restore_items_to(
                        &*bin,
                        &items,
                        dest.as_deref(),
                        &exists,
                        &mut |it, target| {
                            if let Some(c) = apply_all {
                                return c;
                            }
                            let info = format!(
                                "資源回收筒中的項目・{}・刪除於 {}",
                                if it.is_dir { "資料夾".to_string() } else { format_size(it.size.unwrap_or(0)) },
                                fastfm_core::util::format_time(it.deleted, tz)
                            );
                            let (rtx, rrx) = mpsc::channel();
                            if tx2.send(JobMsg::Conflict { src: PathBuf::from(&it.name), dst: target.to_path_buf(), src_info: Some(info), reply: rtx }).is_err() {
                                return Conflict::Skip;
                            }
                            ctx3.request_repaint();
                            match rrx.recv() {
                                Ok((c, all)) => {
                                    if all {
                                        apply_all = Some(c);
                                    }
                                    c
                                }
                                Err(_) => Conflict::Skip,
                            }
                        },
                        &mut |p| fsops::trash_many(&[p.to_path_buf()]).map_err(|e| e.to_string()),
                        &ctl2,
                        &|| ctl2.cancel.load(Ordering::Relaxed),
                        &mut |it, target| {
                            // 目的資料夾要系統管理員權限：問使用者（一批只會跳一次 UAC）
                            let op = [ElevOp::Copy { src: PathBuf::from(&it.id), dst: target.to_path_buf(), merge: false }];
                            pol.decide(|| ask_denied(&tx5, &ctx5, &op))
                        },
                    );
                    // 以系統管理員複製出去的項目：確認目的地真的有了，才把回收筒裡的原件清掉（項目離開回收筒）
                    let mut elev_note = String::new();
                    if !rep.elevate.is_empty() {
                        let ops: Vec<ElevOp> = rep.elevate.iter().map(|(it, t)| ElevOp::Copy { src: PathBuf::from(&it.id), dst: t.clone(), merge: false }).collect();
                        let (eok, eerr, uac) = run_elevated(&*elev, &ops);
                        let mut moved = vec![];
                        for (it, t) in &rep.elevate {
                            if t.symlink_metadata().is_ok() {
                                moved.push(it.clone());
                                rep.restored.push(t.clone());
                            }
                        }
                        if !moved.is_empty() {
                            let _ = bin.purge(&moved);
                        }
                        elev_note = elevated_note(eok, &eerr, &uac, 0);
                    }
                    let mut refresh = vec![PathBuf::from(platform::BIN_PATH)];
                    match &dest {
                        Some(d) => refresh.push(d.clone()),
                        None => {
                            for it in &items {
                                if !refresh.contains(&it.original_parent) {
                                    refresh.push(it.original_parent.clone());
                                }
                            }
                        }
                    }
                    let mut msg = match &dest {
                        None => format!("已還原 {} 個項目", rep.restored.len()),
                        Some(d) => format!("已從資源回收筒移動 {} 個項目到「{}」", rep.restored.len(), d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.display().to_string())),
                    };
                    msg.push_str(&elev_note);
                    if rep.skipped > 0 {
                        msg.push_str(&format!("，略過 {} 項", rep.skipped));
                    }
                    if !rep.renamed.is_empty() {
                        msg.push_str(&format!("，{} 項改名保留（例如「{}」）", rep.renamed.len(), rep.renamed[0].1));
                    }
                    if !rep.errors.is_empty() {
                        msg.push_str(&format!("，{} 個失敗：{}", rep.errors.len(), rep.errors[0]));
                    }
                    let select = rep.restored.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
                    (OpDone { msg, refresh, trashed: vec![], select }, None)
                }
            };
            let _ = tx.send(JobMsg::Done(done, undo));
            ctx2.request_repaint();
        });
        let paused_since = if self.job_start_paused { Some(Instant::now()) } else { None };
        self.job = Some(Job { label, ctl, started: Instant::now(), rx, paused_total: Duration::ZERO, paused_since });
    }

    fn poll_jobs(&mut self, ctx: &egui::Context) {
        if self.job.is_none() {
            if let Some(k) = self.jobs.pop_front() {
                self.start_job(k, ctx);
            }
        }
        let Some(job) = &self.job else { return };
        let mut finished = None;
        while let Ok(m) = job.rx.try_recv() {
            match m {
                JobMsg::Conflict { src, dst, src_info, reply } => self.conflict = Some(ConflictAsk { src, dst, src_info, reply, all: false }),
                JobMsg::Denied { ops, reply } => self.admin_ask = Some(AdminAsk { ops, reply: Some(reply), all: false }),
                JobMsg::Done(d, u) => finished = Some((d, u)),
            }
        }
        if let Some((done, undo)) = finished {
            self.job = None;
            self.conflict = None;
            self.admin_ask = None;
            if let Some(u) = undo {
                self.set_undo(u);
            }
            self.apply_done(done, ctx);
            if !self.jobs.is_empty() {
                self.poll_jobs(ctx);
            }
        } else if self.conflict.is_none() && self.admin_ask.is_none() {
            // 只有工作進行中才定時重繪（更新進度）
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn apply_done(&mut self, done: OpDone, ctx: &egui::Context) {
        crate::log(&format!("op done: {}", done.msg));
        self.status = done.msg;
        if !done.trashed.is_empty() {
            self.dupes.remove_trashed(&done.trashed);
        }
        if let Some(s) = &done.select {
            for p in &mut self.panes {
                let t = p.tab_mut();
                if done.refresh.first() == Some(&t.path) {
                    t.pending_select = Some(s.clone());
                }
            }
        }
        let r = done.refresh.clone();
        self.refresh_dirs(&r, ctx);
    }

    /// 復原上一個移動／重新命名／新增資料夾
    fn do_undo(&mut self, ctx: &egui::Context) {
        let Some(rec) = self.undo.clone() else {
            self.status = "沒有可以復原的動作".into();
            return;
        };
        if rec.needs_confirm() {
            self.confirm = Some(Confirm::Undo(rec));
            return;
        }
        self.run_undo(rec, ctx);
    }

    fn set_undo(&mut self, rec: UndoRec) {
        self.undo = Some(rec);
        self.redo = None;
    }

    /// 取消復原：把剛剛復原的移動／重新命名再做一次
    fn do_redo(&mut self, ctx: &egui::Context) {
        let Some(rec) = self.redo.clone() else {
            self.status = "沒有可以取消復原的動作".into();
            return;
        };
        let Some(inv) = rec.inverse() else { return };
        self.log_actions.push(format!("redo {}", rec.describe()));
        let dirs = undo_dirs(&rec);
        match fastfm_core::undo::undo(&inv) {
            Ok(_) => {
                self.status = format!("已取消復原：{}", rec.describe());
                self.redo = None;
                self.undo = Some(rec);
            }
            Err(e) => self.status = format!("無法取消復原：{}", e),
        }
        self.refresh_dirs(&dirs, ctx);
    }

    fn run_undo(&mut self, rec: UndoRec, ctx: &egui::Context) {
        if let UndoRec::Trashed(paths) = &rec {
            // 從資源回收筒找回這些項目（同名衝突照一般還原流程詢問）
            let items = match crate::recyclebin::bin().list() {
                Ok(v) => fastfm_core::undo::match_bin(&v, paths),
                Err(e) => {
                    self.status = format!("無法讀取資源回收筒：{}", e);
                    return;
                }
            };
            if items.is_empty() {
                self.status = "資源回收筒裡找不到剛刪除的項目".into();
                self.undo = None;
                return;
            }
            self.log_actions.push(format!("undo {}", rec.describe()));
            self.undo = None;
            self.enqueue(JobKind::Restore { items, dest: None }, ctx);
            return;
        }
        let dirs = undo_dirs(&rec);
        self.log_actions.push(format!("undo {}", rec.describe()));
        match fastfm_core::undo::undo(&rec) {
            Ok(m) => {
                self.status = m;
                self.undo = None;
                self.redo = rec.inverse().map(|_| rec.clone());
            }
            Err(e) => self.status = format!("無法復原：{}", e),
        }
        self.refresh_dirs(&dirs, ctx);
    }

    /// 新增 ▸ 檔案：建立後選取並進入改名；權限不足走提權流程（先在暫存建好再以系統管理員身分複製過去）
    fn new_file(&mut self, pi: usize, item: fastfm_core::shellnew::NewItem, ctx: &egui::Context) {
        let Some(d) = self.current_dir_of(pi) else {
            self.status = "請先進入一個資料夾".into();
            return;
        };
        let tdirs = crate::shellx::template_dirs();
        match fastfm_core::shellnew::create(&d, &item, &tdirs) {
            Ok((p, fallback)) => {
                let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                self.set_undo(UndoRec::NewFile { path: p.clone(), len });
                let t = self.panes[pi].tab_mut();
                t.pending_select = p.file_name().map(|x| x.to_string_lossy().into_owned());
                t.pending_rename = true;
                t.reload(ctx);
                self.log_actions.push(format!("newfile {}", item.ext));
                if fallback {
                    self.status = format!("找不到「{}」的範本，已建立空檔案（程式開啟時會當成新文件）", item.name);
                }
            }
            Err(e) if is_denied_msg(&e) => {
                let tmp = std::env::temp_dir().join(format!("fastfm-new-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&tmp);
                match fastfm_core::shellnew::create(&tmp, &item, &tdirs) {
                    Ok((src, _)) => {
                        let dst = fsops::unique_target(&d, src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().as_str());
                        self.ask_admin_direct(vec![ElevOp::Copy { src, dst, merge: false }]);
                    }
                    Err(e) => self.status = e,
                }
            }
            Err(e) => self.status = format!("無法新增「{}」：{}", item.name, e),
        }
    }

    /// 為 srcs 在 dest 建立「名稱 - 捷徑.lnk」
    fn make_shortcuts(&mut self, pi: usize, srcs: Vec<PathBuf>, dest: PathBuf, ctx: &egui::Context) {
        let mut made: Vec<PathBuf> = vec![];
        let mut denied: Vec<ElevOp> = vec![];
        let mut errs: Vec<String> = vec![];
        for s in &srcs {
            let lnk = crate::shellx::shortcut_path_for(&dest, s);
            match crate::shellx::create_shortcut(&lnk, s) {
                Ok(()) => made.push(lnk),
                Err(e) if is_denied_msg(&e) || e.contains("0x80070005") => {
                    let tmp = std::env::temp_dir().join(format!("fastfm-lnk-{}", std::process::id()));
                    let _ = std::fs::create_dir_all(&tmp);
                    let t = tmp.join(lnk.file_name().unwrap_or_default());
                    let _ = std::fs::remove_file(&t);
                    match crate::shellx::create_shortcut(&t, s) {
                        Ok(()) => denied.push(ElevOp::Copy { src: t, dst: lnk, merge: false }),
                        Err(e) => errs.push(e),
                    }
                }
                Err(e) => errs.push(e),
            }
        }
        self.log_actions.push(format!("shortcut {}", made.len()));
        if !made.is_empty() {
            self.set_undo(UndoRec::Copied(made.clone()));
            let t = self.panes[pi].tab_mut();
            if t.path == dest {
                t.pending_select = made.last().and_then(|p| p.file_name()).map(|x| x.to_string_lossy().into_owned());
                if made.len() == 1 {
                    t.pending_rename = true;
                }
            }
        }
        self.status = match (made.len(), errs.first()) {
            (n, None) if n > 0 => format!("已建立 {} 個捷徑", n),
            (n, Some(e)) => format!("已建立 {} 個捷徑，{} 個失敗：{}", n, errs.len(), e),
            _ => String::new(),
        };
        self.refresh_dirs(&[dest], ctx);
        if !denied.is_empty() {
            self.ask_admin_direct(denied);
        }
    }

    fn shortcut_dialog(&mut self, ctx: &egui::Context) {
        let Some(dlg) = &mut self.shortcut_dlg else { return };
        let mut close = false;
        let mut create = false;
        egui::Window::new(format!("{}  建立捷徑", ph::ARROW_BEND_UP_RIGHT)).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).order(egui::Order::Foreground).show(ctx, |ui| {
            ui.set_min_width(440.0);
            ui.label("要為哪個項目建立捷徑？輸入檔案、資料夾的路徑或網址：");
            let r = ui.add(egui::TextEdit::singleline(&mut dlg.target).desired_width(440.0).hint_text("例如 D:\\資料\\報告.docx 或 https://…"));
            if !dlg.focused {
                dlg.focused = true;
                r.request_focus();
            }
            crate::testhook::rec(|| "shortcut.target".into(), r.rect);
            ui.add_space(4.0);
            ui.label("捷徑名稱（留空＝自動）：");
            let r = ui.add(egui::TextEdit::singleline(&mut dlg.name).desired_width(440.0));
            crate::testhook::rec(|| "shortcut.name".into(), r.rect);
            ui.label(egui::RichText::new(format!("建立在：{}", dlg.dir.display())).weak().small());
            if let Some(e) = &dlg.err {
                ui.colored_label(Color32::from_rgb(210, 60, 50), e);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let b = ui.button("建立");
                crate::testhook::rec(|| "shortcut.ok".into(), b.rect);
                if b.clicked() || (ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    create = true;
                }
                if ui.button("取消").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
        if create {
            let target = dlg.target.trim().trim_matches('"').to_string();
            let url = crate::shellx::is_url(&target);
            let name = dlg.name.trim().to_string();
            let dir = dlg.dir.clone();
            let pi = dlg.pi;
            let file = if url {
                let base = if name.is_empty() { target.split("//").nth(1).unwrap_or("網址").split('/').next().unwrap_or("網址").to_string() } else { name.clone() };
                Ok(fsops::unique_target(&dir, &format!("{}.url", base.trim_end_matches(".url"))))
            } else if target.is_empty() || std::fs::symlink_metadata(&target).is_err() {
                Err("找不到這個項目，請確認路徑".to_string())
            } else if name.is_empty() {
                Ok(crate::shellx::shortcut_path_for(&dir, std::path::Path::new(&target)))
            } else {
                Ok(fsops::unique_target(&dir, &format!("{}.lnk", name.trim_end_matches(".lnk"))))
            };
            let r = file.and_then(|f| {
                let res = if url { crate::shellx::create_url_shortcut(&f, &target) } else { crate::shellx::create_shortcut(&f, std::path::Path::new(&target)) };
                res.map(|_| f)
            });
            match r {
                Ok(f) => {
                    self.shortcut_dlg = None;
                    self.set_undo(UndoRec::Copied(vec![f.clone()]));
                    self.log_actions.push("newshortcut".into());
                    let t = self.panes[pi].tab_mut();
                    t.pending_select = f.file_name().map(|x| x.to_string_lossy().into_owned());
                    self.refresh_dirs(&[dir], ctx);
                    self.status = format!("已建立捷徑「{}」", f.file_name().map(|x| x.to_string_lossy()).unwrap_or_default());
                }
                Err(e) => {
                    if let Some(d) = &mut self.shortcut_dlg {
                        d.err = Some(e);
                    }
                }
            }
        } else if close {
            self.shortcut_dlg = None;
        }
    }

    fn paste(&mut self, pi: usize, ctx: &egui::Context) {
        // 先看系統剪貼簿（可貼上從檔案總管複製的檔案），沒有再用內部剪貼簿
        let sys = platform::get_clipboard_files();
        let Some((srcs, cut)) = sys.or_else(|| self.clip.clone()) else {
            self.status = "剪貼簿是空的".into();
            return;
        };
        let Some(dest) = self.current_dir_of(pi) else {
            self.status = "請先進入要貼上的資料夾".into();
            return;
        };
        if cut {
            self.clip = None;
        }
        self.transfer(srcs, dest, cut, ctx);
    }

    fn do_trash(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        self.log_actions.push(format!("trash {}", paths.len()));
        self.enqueue(JobKind::Trash { paths }, ctx);
    }

    /// 永久刪除（只從資源回收筒）：items＝None 表示清空整個回收筒
    fn do_purge(&mut self, items: Option<Vec<BinItem>>, ctx: &egui::Context) {
        self.log_actions.push(match &items {
            Some(v) => format!("bin purge {}", v.len()),
            None => "bin empty".into(),
        });
        self.start_op("永久刪除中…".into(), ctx, move || {
            let bin = crate::recyclebin::bin();
            let items = match items {
                Some(v) => Ok(v),
                None => bin.list(),
            };
            let refresh = vec![PathBuf::from(platform::BIN_PATH)];
            let msg = match items {
                Ok(v) if v.is_empty() => "資源回收筒是空的".to_string(),
                Ok(v) => match bin.purge(&v) {
                    Ok(()) => format!("已永久刪除 {} 個項目", v.len()),
                    Err(e) => format!("永久刪除失敗：{}", e),
                },
                Err(e) => format!("無法讀取資源回收筒：{}", e),
            };
            OpDone { msg, refresh, trashed: vec![], select: None }
        });
    }

    /// 設為／取消預設檔案管理員（HKCU）
    pub fn set_default_fm(&mut self, on: bool) {
        let r = if on { crate::fmreg::enable(&mut *self.reg) } else { crate::fmreg::disable(&mut *self.reg) };
        self.status = match r {
            Ok(()) if on => "已設為預設檔案管理員（Win+E 與開啟資料夾會使用 FastFM）".into(),
            Ok(()) => "已還原成檔案總管".into(),
            Err(e) => format!("{}失敗：{}", if on { "設定" } else { "還原" }, e),
        };
        self.log_actions.push(format!("default_fm {}", if on { "on" } else { "off" }));
        self.default_fm_on = None;
    }

    /// 先把自己安裝到 %LOCALAPPDATA%\Programs\fastfm，再把預設檔案管理員指向安裝好的那份
    pub fn set_default_fm_install(&mut self) {
        let r = match crate::fmreg::install_target() {
            Some(t) => crate::fmreg::install_to(&crate::fmreg::exe_path(), &t).and_then(|_| crate::fmreg::enable_with(&mut *self.reg, &t)).map(|_| t),
            None => Err("找不到 %LOCALAPPDATA%".into()),
        };
        self.status = match r {
            Ok(t) => format!("已安裝到 {} 並設為預設檔案管理員", t.display()),
            Err(e) => format!("安裝失敗：{}", e),
        };
        self.log_actions.push("default_fm install".into());
        self.default_fm_on = None;
    }

    pub fn default_fm_enabled(&mut self) -> bool {
        if self.default_fm_on.is_none() {
            self.default_fm_on = Some(crate::fmreg::any_registration(&*self.reg));
        }
        self.default_fm_on.unwrap()
    }

    fn targets(&self, pi: usize) -> Vec<PathBuf> {
        let sel = self.panes[pi].tab().selected_paths();
        if sel.is_empty() {
            self.current_dir_of(pi).map(|d| vec![d]).unwrap_or_default()
        } else {
            sel
        }
    }

    fn refresh_dirs(&mut self, dirs: &[PathBuf], ctx: &egui::Context) {
        for p in &mut self.panes {
            for t in &mut p.tabs {
                if t.mode == Mode::Dir && dirs.iter().any(|d| d == &t.path) {
                    t.reload(ctx);
                }
            }
        }
    }

    /// 資源回收筒分頁中選取的項目
    fn bin_selection(&self, pi: usize) -> Vec<BinItem> {
        let t = self.panes[pi].tab();
        if !t.in_bin {
            return vec![];
        }
        let mut idx: Vec<u32> = t.view.iter().copied().filter(|i| t.selected.contains(i)).collect();
        if idx.is_empty() {
            if let Some(c) = t.cursor.and_then(|c| t.view.get(c)) {
                idx.push(*c);
            }
        }
        idx.iter().filter_map(|&i| t.bin_items.get(i as usize).cloned()).collect()
    }

    fn handle_action(&mut self, pi: usize, a: Action, ctx: &egui::Context) {
        let (in_bin, root) = {
            let t = self.panes[pi].tab();
            (t.in_bin && t.mode == Mode::Dir, platform::is_root_view(&t.path) && t.mode == Mode::Dir)
        };
        // 資源回收筒：Delete＝永久刪除（二次確認）；其他會改動檔案的動作都不允許（請先還原）
        let a = if in_bin && matches!(a, Action::Trash) { Action::BinPurge } else { a };
        if in_bin
            && matches!(
                a,
                Action::Cut | Action::Copy | Action::Paste | Action::Rename | Action::RenameCommit(..) | Action::BatchRename | Action::NewFolder | Action::Compress
                    | Action::Drop { .. } | Action::OpenWith(..) | Action::Extract { .. } | Action::ShellMenu | Action::Properties
                    | Action::NewItem(..) | Action::NewShortcut | Action::PasteShortcut | Action::CreateShortcut | Action::OpenWithApp(..) | Action::SendTo(..) | Action::Share
                    | Action::OpenTerminal(..)
            )
        {
            self.status = "資源回收筒裡的項目請先「還原」再操作".into();
            return;
        }
        if root && matches!(a, Action::Cut | Action::Trash | Action::Rename | Action::RenameCommit(..) | Action::BatchRename | Action::Compress | Action::Paste | Action::NewFolder | Action::NewItem(..) | Action::NewShortcut | Action::PasteShortcut | Action::CreateShortcut) {
            self.status = "「本機」頁不能這樣操作".into();
            return;
        }
        if !in_bin && matches!(a, Action::BinRestore | Action::BinPurge) {
            return;
        }
        let in_zip = self.panes[pi].tab().in_zip;
        if in_zip
            && matches!(
                a,
                Action::Cut | Action::Paste | Action::Trash | Action::Rename | Action::RenameCommit(..) | Action::BatchRename | Action::NewFolder | Action::Compress | Action::Drop { .. }
                    | Action::NewItem(..) | Action::NewShortcut | Action::PasteShortcut | Action::CreateShortcut | Action::OpenWithApp(..) | Action::SendTo(..) | Action::Share | Action::OpenTerminal(..)
            )
        {
            self.status = "壓縮檔內只能瀏覽、預覽與開啟；要修改請先解壓縮".into();
            return;
        }
        match a {
            Action::BinRestore => {
                let items = self.bin_selection(pi);
                if !items.is_empty() {
                    self.log_actions.push(format!("bin restore {}", items.len()));
                    self.enqueue(JobKind::Restore { items, dest: None }, ctx);
                }
            }
            Action::BinPurge => {
                let items = self.bin_selection(pi);
                if !items.is_empty() {
                    self.confirm = Some(Confirm::Purge { items, stage: 0 });
                }
            }
            Action::BinEmpty => self.confirm = Some(Confirm::EmptyBin { stage: 0 }),
            Action::TabToNewWindow(i) => match self.panes[pi].take_tab(i, false) {
                Some(tab) => {
                    self.log_actions.push(format!("tab-to-new-window {}", i));
                    self.win_reqs.push(WinReq::New { tab, at: None });
                }
                None => self.status = "窗格至少要保留一個分頁".into(),
            },
            Action::Activate => self.active = pi,
            Action::OpenFile(p) => {
                let zip_file = fastfm_core::archive::is_zip_name(&p) && p.is_file();
                if p.is_dir() || zip_file {
                    self.panes[pi].tab_mut().navigate(p, ctx);
                } else if is_virtual(&p) {
                    let vdir = self.panes[pi].tab().zip.as_ref().map(|z| z.is_dir(&fastfm_core::archive::split_zip_path(&p).map(|x| x.1).unwrap_or_default())).unwrap_or(false);
                    if vdir {
                        self.panes[pi].tab_mut().navigate(p, ctx);
                    } else {
                        self.open_in_zip(p, ctx);
                    }
                } else if cfg!(test) {
                    self.log_actions.push(format!("open {}", p.display()));
                } else if let Err(e) = platform::open_default(&p) {
                    self.status = e;
                } else {
                    self.log_actions.push(format!("open {}", p.display()));
                }
            }
            Action::RunAsAdmin(p) => {
                self.log_actions.push(format!("runas {}", p.display()));
                if !cfg!(test) {
                    match crate::elevated::run_as_admin(&p) {
                        Ok(()) => self.status = format!("已以系統管理員身分執行「{}」", p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()),
                        Err(e) => self.status = e,
                    }
                }
            }
            Action::OpenWith(p) => {
                if let Err(e) = platform::open_with(&p) {
                    self.status = format!("無法顯示「開啟檔案」對話框：{}", e);
                }
            }
            Action::OpenInNewTab(p) => {
                let (sh, v) = (self.s.show_hidden, self.s.default_view);
                let pane = &mut self.panes[pi];
                pane.tabs.push(Tab::new(p, ctx, sh, v));
                pane.active = pane.tabs.len() - 1;
                self.active = pi;
            }
            Action::OpenInOtherPane(p) => {
                if !self.s.dual {
                    self.s.dual = true;
                }
                let other = 1 - pi;
                self.panes[other].tab_mut().navigate(p, ctx);
                self.active = other;
            }
            Action::Copy | Action::Cut => {
                let cut = matches!(a, Action::Cut);
                let sel = self.panes[pi].tab().selected_paths();
                if !sel.is_empty() {
                    // 放到系統剪貼簿（CF_HDROP），可直接貼到檔案總管；失敗時退回文字
                    if !platform::set_clipboard_files(&sel, cut) {
                        let txt: Vec<String> = sel.iter().map(|p| p.display().to_string()).collect();
                        ctx.copy_text(txt.join("\r\n"));
                    }
                    self.status = format!("已{} {} 個項目", if cut { "剪下" } else { "複製" }, sel.len());
                    self.clip = Some((sel, cut));
                }
            }
            Action::Paste => self.paste(pi, ctx),
            Action::Trash => {
                let sel = self.panes[pi].tab().selected_paths();
                if !sel.is_empty() {
                    self.confirm = Some(Confirm::Trash { paths: sel });
                }
            }
            Action::Rename => {
                let t = self.panes[pi].tab_mut();
                if t.selected.len() > 1 {
                    let sel = t.selected_paths();
                    self.rename_tool.open_with(sel);
                } else {
                    t.start_rename();
                }
            }
            Action::RenameCommit(p, new) => match fsops::rename_one(&p, &new) {
                Ok(np) => {
                    self.set_undo(UndoRec::Renamed { from: p.clone(), to: np.clone() });
                    let dir = np.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    for pane in &mut self.panes {
                        let t = pane.tab_mut();
                        if t.path == dir {
                            t.pending_select = Some(new.clone());
                        }
                    }
                    self.refresh_dirs(&[dir], ctx);
                    self.status = format!("已重新命名為「{}」", new);
                    self.log_actions.push(format!("rename {}", new));
                }
                Err(e) if is_denied_msg(&e) => {
                    let to = p.parent().map(|d| d.join(&new)).unwrap_or_else(|| PathBuf::from(&new));
                    self.ask_admin_direct(vec![ElevOp::Rename { from: p, to }]);
                }
                Err(e) => self.status = format!("重新命名失敗：{}", e),
            },
            Action::BatchRename => {
                let sel = self.panes[pi].tab().selected_paths();
                if !sel.is_empty() {
                    self.rename_tool.open_with(sel);
                }
            }
            Action::NewFolder => {
                if let Some(d) = self.current_dir_of(pi) {
                    match fsops::new_folder(&d) {
                        Ok(p) => {
                            self.set_undo(UndoRec::NewFolder(p.clone()));
                            let t = self.panes[pi].tab_mut();
                            t.pending_select = p.file_name().map(|x| x.to_string_lossy().into_owned());
                            t.pending_rename = true;
                            t.reload(ctx);
                            self.log_actions.push("newfolder".into());
                        }
                        Err(e) if is_denied_msg(&e) => {
                            let path = fsops::unique_target(&d, "新資料夾");
                            self.ask_admin_direct(vec![ElevOp::NewFolder { path }]);
                        }
                        Err(e) => self.status = e,
                    }
                } else {
                    self.status = "請先進入一個資料夾".into();
                }
            }
            Action::NewItem(item) => self.new_file(pi, item, ctx),
            Action::NewShortcut => match self.current_dir_of(pi) {
                Some(dir) => {
                    let target = self.clip.as_ref().and_then(|c| c.0.first()).map(|p| p.display().to_string()).unwrap_or_default();
                    self.shortcut_dlg = Some(ShortcutDlg { pi, dir, target, name: String::new(), err: None, focused: false });
                }
                None => self.status = "請先進入一個資料夾".into(),
            },
            Action::PasteShortcut => {
                let Some(dest) = self.current_dir_of(pi) else {
                    self.status = "請先進入要貼上的資料夾".into();
                    return;
                };
                let srcs = platform::get_clipboard_files().or_else(|| self.clip.clone()).map(|c| c.0).unwrap_or_default();
                if srcs.is_empty() {
                    self.status = "剪貼簿是空的（先複製檔案或資料夾）".into();
                    return;
                }
                self.make_shortcuts(pi, srcs, dest, ctx);
            }
            Action::CreateShortcut => {
                let sel = self.panes[pi].tab().selected_paths();
                if let Some(dest) = self.current_dir_of(pi) {
                    if !sel.is_empty() {
                        self.make_shortcuts(pi, sel, dest, ctx);
                    }
                }
            }
            Action::OpenTerminal(p) => {
                let dir = p.filter(|d| d.is_dir()).or_else(|| self.current_dir_of(pi));
                match dir {
                    Some(d) if cfg!(test) => self.log_actions.push(format!("terminal {}", d.display())),
                    Some(d) => {
                        self.status = match crate::shellx::open_terminal(&d) {
                            Ok(m) | Err(m) => m,
                        }
                    }
                    None => self.status = "請先進入一個資料夾".into(),
                }
            }
            Action::OpenWithApp(name) => {
                let t = self.panes[pi].tab().selected_paths();
                if t.is_empty() {
                    return;
                }
                self.log_actions.push(format!("openwith {}", name));
                if cfg!(test) {
                    return;
                }
                let rx = crate::shellx::open_with_handler(t, name);
                self.start_op("開啟中…".into(), ctx, move || {
                    let msg = match rx.recv() {
                        Ok(Ok(())) => String::new(),
                        Ok(Err(e)) => format!("無法開啟：{}", e),
                        Err(_) => String::new(),
                    };
                    OpDone { msg, refresh: vec![], trashed: vec![], select: None }
                });
            }
            Action::SendTo(target) => {
                let t = self.panes[pi].tab().selected_paths();
                if t.is_empty() {
                    return;
                }
                self.log_actions.push(format!("sendto {}", target.display()));
                if cfg!(test) {
                    return;
                }
                let name = target.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let refresh = self.current_dir_of(pi).into_iter().collect::<Vec<_>>();
                let rx = crate::shellx::send_to(t, target);
                self.start_op(format!("傳送到「{}」…", name), ctx, move || {
                    let msg = match rx.recv() {
                        Ok(Ok(())) => format!("已傳送到「{}」", name),
                        Ok(Err(e)) => format!("無法傳送到「{}」：{}", name, e),
                        Err(_) => String::new(),
                    };
                    OpDone { msg, refresh, trashed: vec![], select: None }
                });
            }
            Action::Share => {
                let t = self.targets(pi);
                self.log_actions.push("share".into());
                if !cfg!(test) {
                    if let Err(e) = crate::shellx::share(&t) {
                        self.status = format!("無法分享：{}", e);
                    }
                }
            }
            Action::SelectAll => {
                self.active = pi;
                self.panes[pi].tab_mut().select_all();
            }
            Action::Undo => self.do_undo(ctx),
            Action::Redo => self.do_redo(ctx),
            Action::CopyPath => {
                let txt: Vec<String> = self.targets(pi).iter().map(|p| format!("\"{}\"", p.display())).collect();
                if !txt.is_empty() {
                    ctx.copy_text(txt.join("\r\n"));
                    self.status = "已複製路徑".into();
                }
            }
            Action::Reveal(p) => {
                let r = if p.as_os_str().is_empty() {
                    match self.current_dir_of(pi) {
                        Some(d) => platform::open_default(&d),
                        None => Ok(()),
                    }
                } else {
                    platform::reveal(&p)
                };
                if let Err(e) = r {
                    self.status = e;
                }
            }
            Action::Properties => {
                let t = self.targets(pi);
                if let Err(e) = platform::shell_verb(&t, "properties") {
                    self.status = format!("無法顯示內容：{}", e);
                }
            }
            Action::ShellMenu => {
                let t = self.targets(pi);
                self.log_actions.push("shellmenu".into());
                if let Err(e) = platform::shell_menu(&t) {
                    self.status = format!("無法顯示系統選單：{}", e);
                }
            }
            Action::Pin(p) => self.toggle_pin(p),
            Action::Drop { paths, dest, mov } => {
                self.active = pi;
                self.transfer(paths, dest, mov, ctx);
            }
            Action::BinDrop { items, dest } => {
                self.active = pi;
                self.log_actions.push(format!("bin drop {} -> {}", items.len(), dest.display()));
                self.enqueue(JobKind::Restore { items, dest: Some(dest) }, ctx);
            }
            Action::Extract { zip, to_folder } => {
                let Some(parent) = zip.parent().map(|p| p.to_path_buf()) else { return };
                let dest = if to_folder {
                    let stem = zip.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "解壓縮".into());
                    fsops::unique_target(&parent, &stem)
                } else {
                    parent
                };
                self.log_actions.push(format!("extract {}", dest.display()));
                self.enqueue(JobKind::Extract { zip, dest }, ctx);
            }
            Action::Compress => {
                let sel = self.panes[pi].tab().selected_paths();
                let Some(dir) = self.current_dir_of(pi).or_else(|| sel.first().and_then(|p| p.parent().map(|x| x.to_path_buf()))) else { return };
                if sel.is_empty() {
                    return;
                }
                let base = if sel.len() == 1 {
                    sel[0].file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "封存".into())
                } else {
                    dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "封存".into())
                };
                let dest_zip = fsops::unique_target(&dir, &format!("{}.zip", base));
                self.log_actions.push(format!("compress {}", dest_zip.display()));
                self.enqueue(JobKind::Compress { srcs: sel, dest_zip }, ctx);
            }
        }
    }

    /// 開啟壓縮檔內的檔案：先解到暫存資料夾再用預設程式開啟
    fn open_in_zip(&mut self, p: PathBuf, ctx: &egui::Context) {
        let Some((zip, inner)) = fastfm_core::archive::split_zip_path(&p) else { return };
        self.log_actions.push(format!("open-zip {}", inner));
        let test = cfg!(test);
        self.start_op(format!("從壓縮檔取出 {}…", inner), ctx, move || {
            let r = (|| -> Result<PathBuf, String> {
                let idx = fastfm_core::archive::ZipIndex::open(&zip)?;
                let data = idx.read(&inner, 4 << 30)?;
                let h = fastfm_core::util::unix_secs(std::time::SystemTime::now());
                let dir = std::env::temp_dir().join("fastfm-zip").join(format!("{:x}", h ^ (data.len() as i64)));
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let name = inner.rsplit('/').next().unwrap_or("file");
                let out = dir.join(name);
                std::fs::write(&out, data).map_err(|e| e.to_string())?;
                Ok(out)
            })();
            let msg = match r {
                Ok(out) if test => format!("已取出到 {}", out.display()),
                Ok(out) => match platform::open_default(&out) {
                    Ok(()) => format!("已開啟（暫存於 {}）", out.display()),
                    Err(e) => e,
                },
                Err(e) => format!("無法取出：{}", e),
            };
            OpDone { msg, refresh: vec![], trashed: vec![], select: None }
        });
    }

    fn toggle_pin(&mut self, p: PathBuf) {
        if let Some(i) = self.s.pinned.iter().position(|x| x == &p) {
            self.s.pinned.remove(i);
            self.status = "已取消釘選".into();
        } else {
            self.s.pinned.push(p);
            self.status = "已釘選到快速存取".into();
        }
    }

    /// 游標所在的窗格；不在任一窗格上時用目前作用中的窗格
    fn pointer_pane(&self, ctx: &egui::Context) -> usize {
        if let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) {
            if self.s.dual && self.pane_rects[1].contains(pos) {
                return 1;
            }
            if self.pane_rects[0].contains(pos) {
                return 0;
            }
        }
        self.active
    }

    pub fn run_cmd(&mut self, c: Cmd, ctx: &egui::Context, actions: &mut Vec<(usize, Action)>) {
        let pi = self.active;
        match c {
            Cmd::NewTab => {
                let p = self.panes[pi].tab().path.clone();
                actions.push((pi, Action::OpenInNewTab(p)));
            }
            Cmd::CloseTab => {
                let a = self.panes[pi].active;
                if self.cur_win != 0 && self.panes[pi].tabs.len() == 1 && !self.s.dual {
                    // 子視窗的最後一個分頁：關掉這個視窗
                    let v = self.cur_win;
                    if let Some(w) = self.wins.iter_mut().find(|w| w.vid == v) {
                        w.close = true;
                    }
                } else {
                    self.panes[pi].close_tab(a);
                }
            }
            Cmd::NextTab => {
                let p = &mut self.panes[pi];
                p.active = (p.active + 1) % p.tabs.len();
            }
            Cmd::Search => self.focus_search = Some(pi),
            Cmd::Address => {
                let t = self.tab();
                t.editing_addr = true;
                t.addr = t.path.display().to_string();
                t.addr_first_set();
            }
            Cmd::Rename => actions.push((pi, Action::Rename)),
            Cmd::Delete => actions.push((pi, Action::Trash)),
            Cmd::Copy => actions.push((pi, Action::Copy)),
            Cmd::Cut => actions.push((pi, Action::Cut)),
            Cmd::Paste => actions.push((pi, Action::Paste)),
            Cmd::SelectAll => self.tab().select_all(),
            Cmd::NewFolder => actions.push((pi, Action::NewFolder)),
            Cmd::Refresh => self.tab().reload(ctx),
            Cmd::Back | Cmd::MouseBack => {
                if matches!(c, Cmd::MouseBack) {
                    self.active = self.pointer_pane(ctx);
                }
                self.tab().go_back(ctx);
            }
            Cmd::Forward | Cmd::MouseForward => {
                if matches!(c, Cmd::MouseForward) {
                    self.active = self.pointer_pane(ctx);
                }
                self.tab().go_fwd(ctx);
            }
            Cmd::Up => self.tab().go_up(ctx),
            Cmd::SwitchPane => self.tab_switch = true,
            Cmd::ToggleDual => self.s.dual = !self.s.dual,
            Cmd::ToggleNav => self.s.show_nav = !self.s.show_nav,
            Cmd::TogglePreview => self.s.show_preview = !self.s.show_preview,
            Cmd::Settings => self.show_settings = !self.show_settings,
            Cmd::NewWindow => {
                // 和檔案總管一樣：新視窗開在目前的資料夾
                let t = self.panes[pi].tab();
                let p = if t.mode == Mode::Search { t.search_root.clone() } else { t.path.clone() };
                let (sh, v) = (self.s.show_hidden, t.view_mode);
                let tab = Tab::new(p, ctx, sh, v);
                self.win_reqs.push(WinReq::New { tab, at: None });
            }
            Cmd::ViewDetails => self.tab().view_mode = ViewMode::Details,
            Cmd::ViewList => self.tab().view_mode = ViewMode::List,
            Cmd::ViewGrid => self.tab().view_mode = ViewMode::Grid,
            Cmd::PrevTab => {
                let p = &mut self.panes[pi];
                p.active = (p.active + p.tabs.len() - 1) % p.tabs.len();
            }
            Cmd::ReopenTab => {
                let from = if !self.panes[pi].closed.is_empty() { pi } else { 1 - pi };
                if let Some((path, view)) = self.panes[from].closed.pop() {
                    let sh = self.s.show_hidden;
                    let pane = &mut self.panes[pi];
                    pane.tabs.push(Tab::new(path, ctx, sh, view));
                    pane.active = pane.tabs.len() - 1;
                    self.log_actions.push("reopen-tab".into());
                } else {
                    self.status = "沒有最近關閉的分頁".into();
                }
            }
            Cmd::Undo => self.do_undo(ctx),
            Cmd::Redo => self.do_redo(ctx),
            Cmd::CopyPath => actions.push((pi, Action::CopyPath)),
            Cmd::ToggleHidden => self.s.show_hidden = !self.s.show_hidden,
            Cmd::ToggleExt => self.s.show_ext = !self.s.show_ext,
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<(usize, Action)>) {
        let chord = platform::ctrl_v_down();
        let chord_edge = chord && !self.ctrl_v_was_down;
        self.ctrl_v_was_down = chord;
        let mouse = self.mouse_nav.take();
        if self.confirm.is_some() || self.capture.is_some() || self.conflict.is_some() || self.admin_ask.is_some() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        // 修飾鍵多的先比對（Ctrl+Shift+N 不會被當成 Ctrl+N）
        let mut cmds: Vec<(Cmd, egui::KeyboardShortcut)> = Cmd::ALL.iter().filter_map(|&c| self.s.shortcut(c).map(|k| (c, k))).collect();
        let weight = |m: Modifiers| m.ctrl as u8 + m.command as u8 + m.shift as u8 + m.alt as u8;
        cmds.sort_by_key(|(_, k)| std::cmp::Reverse(weight(k.modifiers)));
        let global = [Cmd::NewWindow, Cmd::NewTab, Cmd::CloseTab, Cmd::NextTab, Cmd::PrevTab, Cmd::ReopenTab, Cmd::Search, Cmd::Address, Cmd::ToggleDual, Cmd::ToggleNav, Cmd::TogglePreview, Cmd::Settings, Cmd::Refresh];
        let mut fired: Vec<Cmd> = vec![];
        if let Some(btn) = mouse {
            for c in Cmd::ALL {
                if let Some(Binding::Pointer(b)) = self.s.binding(c) {
                    if b == btn {
                        fired.push(c);
                        crate::log(&format!("side-button {:?} -> {:?}", btn, c.id()));
                    }
                }
            }
        }
        for (c, k) in cmds {
            if typing && !global.contains(&c) {
                continue;
            }
            if c == Cmd::SwitchPane && k.logical_key == Key::Tab && k.modifiers.is_none() {
                continue; // 由 raw_input_hook 處理
            }
            if ctx.input_mut(|i| i.consume_shortcut(&k)) {
                fired.push(c);
            }
        }
        if !typing {
            // Ctrl+C/X/V 在 egui 中會變成 Copy/Cut/Paste 事件
            let evs: Vec<egui::Event> = ctx.input(|i| i.events.clone());
            let is_default = |c: Cmd| self.s.keys.get(c.id()).map(|v| v == c.default_key()).unwrap_or(true);
            for e in evs {
                match e {
                    egui::Event::Copy if is_default(Cmd::Copy) => fired.push(Cmd::Copy),
                    egui::Event::Cut if is_default(Cmd::Cut) => fired.push(Cmd::Cut),
                    egui::Event::Paste(_) if is_default(Cmd::Paste) => fired.push(Cmd::Paste),
                    _ => {}
                }
            }
            if chord_edge && is_default(Cmd::Paste) {
                fired.push(Cmd::Paste);
            }
        }
        fired.dedup();
        let mut seen = vec![];
        for c in fired {
            if !seen.contains(&c) {
                seen.push(c);
                self.run_cmd(c, ctx, actions);
            }
        }
        if std::mem::take(&mut self.tab_switch) && self.s.dual {
            self.active = 1 - self.active;
            let t = self.panes[self.active].tab_mut();
            if t.cursor.is_none() && !t.view.is_empty() {
                t.set_cursor(0, false, false);
            }
        }
        if !typing {
            let pi = self.active;
            let mut acts = vec![];
            self.panes[pi].tab_mut().handle_nav_keys(ctx, &mut acts);
            actions.extend(acts.into_iter().map(|a| (pi, a)));
        }
    }

    fn update_mem(&mut self) {
        if self.mem_at.elapsed() > Duration::from_secs(1) {
            self.mem_at = Instant::now();
            if let Some((ws, _pr)) = platform::memory() {
                self.mem_text = format!("記憶體 {}", format_size(ws));
            }
        }
    }

    // ───────────── 資料夾自動偵測變更 ─────────────
    fn update_watch(&mut self, ctx: &egui::Context) {
        if !self.s.auto_refresh {
            if self.watcher.is_some() {
                self.watcher = None;
                self.watched.clear();
            }
            return;
        }
        let mut want: Vec<PathBuf> = vec![];
        for p in &self.panes {
            for t in &p.tabs {
                if t.mode == Mode::Dir && !t.in_zip && !platform::is_root_view(&t.path) && !want.contains(&t.path) {
                    want.push(t.path.clone());
                }
            }
        }
        if want == self.watched {
            return;
        }
        use notify::Watcher;
        if self.watcher.is_none() {
            let (tx, rx) = mpsc::channel::<PathBuf>();
            let ctx2 = ctx.clone();
            let w = notify::recommended_watcher(move |r: notify::Result<notify::Event>| {
                if let Ok(ev) = r {
                    if matches!(ev.kind, notify::EventKind::Access(_)) {
                        return;
                    }
                    for p in ev.paths {
                        if let Some(d) = p.parent() {
                            let _ = tx.send(d.to_path_buf());
                        }
                    }
                    ctx2.request_repaint_after(Duration::from_millis(350));
                }
            });
            match w {
                Ok(w) => {
                    self.watcher = Some(w);
                    self.watch_rx = Some(rx);
                }
                Err(e) => {
                    crate::log(&format!("watcher error {}", e));
                    self.s.auto_refresh = false;
                    return;
                }
            }
        }
        let w = self.watcher.as_mut().unwrap();
        for old in &self.watched {
            if !want.contains(old) {
                let _ = w.unwatch(old);
            }
        }
        for new in &want {
            if !self.watched.contains(new) {
                if let Err(e) = w.watch(new, notify::RecursiveMode::NonRecursive) {
                    crate::log(&format!("watch {} failed: {}", new.display(), e));
                }
            }
        }
        self.watched = want;
    }

    fn poll_watch(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.watch_rx {
            while let Ok(d) = rx.try_recv() {
                self.watch_pending.entry(d).or_insert_with(Instant::now);
            }
        }
        if self.watch_pending.is_empty() {
            return;
        }
        let now = Instant::now();
        let ready: Vec<PathBuf> = self.watch_pending.iter().filter(|(_, t)| now.duration_since(**t) >= Duration::from_millis(300)).map(|(p, _)| p.clone()).collect();
        for d in &ready {
            self.watch_pending.remove(d);
            for p in &mut self.panes {
                for t in &mut p.tabs {
                    if t.path == *d {
                        if t.last_auto.elapsed() < Duration::from_millis(800) {
                            // 太頻繁：稍後再處理
                            self.watch_pending.insert(d.clone(), now);
                            continue;
                        }
                        t.last_auto = now;
                        t.reload_soft(ctx);
                        crate::log(&format!("auto-refresh {}", d.display()));
                    }
                }
            }
        }
        if !self.watch_pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(320));
        }
    }

    // ───────────── 設定儲存 ─────────────
    pub(crate) fn sync_state(&mut self) {
        debug_assert_eq!(self.cur_win, 0, "只能在主視窗的狀態換回來時存設定");
        self.s.panes = pane_states(&self.panes);
        self.s.active_pane = self.active;
        self.s.main_pos = self.root_geom.pos;
        self.s.main_size = self.root_geom.size;
        self.s.windows = self
            .wins
            .iter()
            .filter(|w| !w.close)
            .map(|w| WindowState { panes: pane_states(&w.panes), active_pane: w.active, dual: w.dual, pos: w.geom.pos, size: w.geom.size })
            .collect();
    }

    fn maybe_save(&mut self, force: bool) {
        if !self.persist {
            return;
        }
        if !force && self.save_check.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.save_check = Instant::now();
        self.sync_state();
        if self.saved.as_ref() != Some(&self.s) {
            match self.s.save() {
                Ok(()) => {
                    crate::log("settings saved");
                    self.saved = Some(self.s.clone());
                }
                Err(e) => crate::log(&format!("settings save failed: {}", e)),
            }
        }
    }

    /// raw_input_hook：Tab 切窗格、設定快捷鍵時擷取按鍵
    pub fn raw_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Windows：WM_XBUTTON1/2 → winit MouseButton::Back/Forward → egui Extra1/Extra2
        // 先抽掉側鍵事件，避免 egui 把它當成選取、框選、拖放或右鍵選單。
        let mut side = None;
        raw.events.retain(|e| match e {
            egui::Event::PointerButton { button: b @ (PointerButton::Extra1 | PointerButton::Extra2), pressed: true, .. } => {
                side = Some(*b);
                false
            }
            egui::Event::PointerButton { button: PointerButton::Extra1 | PointerButton::Extra2, .. } => false,
            _ => true,
        });

        if let Some(c) = self.capture {
            let mut got = None;
            raw.events.retain(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    got = Some((*key, *modifiers));
                    false
                }
                egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => false,
                _ => true,
            });
            if let Some(b) = side {
                self.s.keys.insert(c.id().to_string(), format_binding(Binding::Pointer(b)));
                self.capture = None;
                return;
            }
            if let Some((k, m)) = got {
                if k == Key::Escape && m.is_none() {
                    self.capture = None;
                } else {
                    self.s.keys.insert(c.id().to_string(), format_shortcut(m, k));
                    self.capture = None;
                }
            }
            return;
        }
        if self.confirm.is_none() {
            if let Some(b) = side {
                self.mouse_nav = Some(b);
            }
        }
        if ctx.wants_keyboard_input() || self.confirm.is_some() {
            return;
        }
        let tab_is_switch = self.s.shortcut(Cmd::SwitchPane).map(|k| k.logical_key == Key::Tab && k.modifiers.is_none()).unwrap_or(false);
        if !tab_is_switch {
            return;
        }
        raw.events.retain(|e| match e {
            egui::Event::Key { key: Key::Tab, pressed, modifiers, .. } if !modifiers.ctrl && !modifiers.alt => {
                if *pressed {
                    self.tab_switch = true;
                }
                false
            }
            _ => true,
        });
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let key = (self.s.theme, self.s.accent, self.s.font_size, self.s.ui_scale);
        if self.applied != Some(key) {
            self.applied = Some(key);
            theme::apply(ctx, &self.s);
        }
        let dark = ctx.style().visuals.dark_mode;
        if self.dark != Some(dark) {
            self.dark = Some(dark);
            platform::style_window(dark);
        }
    }

    /// 每一格的完整 UI（eframe 與測試共用）
    pub fn ui(&mut self, ctx: &egui::Context) {
        self.apply_theme(ctx);
        self.cur_win = 0;
        crate::pane::CUR_WIN.store(0, Ordering::Relaxed);
        self.root_close(ctx);
        self.track_geom(ctx, 0);
        self.handle_open_requests(ctx);
        // 1. 背景工作（所有視窗的分頁）
        let sh = self.s.show_hidden;
        let dg = GroupBy::from_code(self.s.group_by);
        for p in self.panes.iter_mut().chain(self.wins.iter_mut().flat_map(|w| w.panes.iter_mut())) {
            for t in &mut p.tabs {
                if t.show_hidden != sh {
                    t.show_hidden = sh;
                    t.mark_dirty();
                }
                // 設定的預設分組套用到沒有自己選過的分頁
                if !t.group_explicit && t.group_by != dg {
                    t.group_by = dg;
                    t.collapsed.clear();
                    t.mark_dirty();
                }
                t.poll();
            }
        }
        self.dupes.poll();
        self.space.poll();
        self.poll_watch(ctx);
        self.poll_jobs(ctx);
        if let Some(rx) = &self.ops_rx {
            if let Ok(done) = rx.try_recv() {
                self.ops_rx = None;
                self.busy = None;
                self.status = done.msg;
                if !done.trashed.is_empty() {
                    self.dupes.remove_trashed(&done.trashed);
                }
                if let Some(s) = &done.select {
                    for p in self.panes.iter_mut().chain(self.wins.iter_mut().flat_map(|w| w.panes.iter_mut())) {
                        let t = p.tab_mut();
                        if done.refresh.first() == Some(&t.path) {
                            t.pending_select = Some(s.clone());
                        }
                    }
                }
                let r = done.refresh.clone();
                self.refresh_dirs(&r, ctx);
            }
        }
        self.poll_index(ctx);
        self.startup(ctx);
        if let Some(t) = self.exit_at {
            if Instant::now() >= t && !self.panes[0].tab().loading {
                if let Some((ws, pr)) = platform::memory() {
                    crate::log(&format!("mem_at_exit ws={} private={}", ws, pr));
                }
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if self.args.exit_after_list && self.args.search.is_some() && self.exit_at.is_none() && !self.startup_pending {
            let lt = self.panes[0].tab();
            if lt.mode == Mode::Search && !lt.loading {
                self.exit_at = Some(Instant::now() + Duration::from_millis(800));
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        self.update_mem();
        self.update_watch(ctx);
        // 圖示／縮圖／詳細資料欄位：丟掉捲走的請求、收下完成的結果（所有視窗共用快取）
        self.thumbs.begin_frame(ctx);
        self.props.begin_frame();

        // 2. 主視窗（測試可以指定在主 viewport 裡畫某個子視窗）
        match self.view_child.and_then(|v| self.win_index(v)) {
            Some(k) => self.render_child(k, ctx),
            None => self.window_ui(ctx),
        }
        // 3. 其他視窗（同一個行程、共用索引與快取）
        self.child_windows(ctx);
        self.apply_win_reqs(ctx);
        self.maybe_save(false);
    }

    /// 一個視窗的內容；繪製子視窗時，它的狀態已換進 App 的欄位
    fn window_ui(&mut self, ctx: &egui::Context) {
        let root = self.cur_win == 0;
        let modal = self.confirm.is_some() || self.conflict.is_some() || self.admin_ask.is_some() || self.show_settings || self.rename_tool.open || self.dupes.open || self.space.open;
        // 對話框跟著最後操作的視窗；開著對話框時不搬家
        let touched = ctx.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. }) || matches!(e, egui::Event::WindowFocused(true))));
        if touched {
            let v = self.cur_win;
            self.raise(v);
            if !modal {
                self.dlg_win = v;
            }
        }
        if self.dlg_win != 0 && !self.wins.iter().any(|w| w.vid == self.dlg_win && !w.close) {
            self.dlg_win = 0;
        }
        let show_dialogs = self.dlg_win == self.cur_win;
        // 非文字框的焦點（按鈕等）一律放掉，讓方向鍵/Enter 操作清單
        let no_windows = self.confirm.is_none() && !self.rename_tool.open && !self.dupes.open && !self.space.open && !self.show_settings;
        if no_windows && !ctx.wants_keyboard_input() {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        self.preview.poll(ctx);
        self.folder_views();
        if !self.s.dual {
            self.active = 0;
        }

        // 2. 快捷鍵
        let mut actions: Vec<(usize, Action)> = vec![];
        self.handle_keys(ctx, &mut actions);

        // 3. 指令列
        self.command_bar(ctx, &mut actions);
        // 4. 狀態列與工作進度
        self.status_bar(ctx);
        self.job_panel(ctx);

        // 5. 導覽窗格
        let mut nreqs = vec![];
        if self.s.show_nav {
            let cur = self.panes[self.active].tab().path.clone();
            let mut acts = vec![];
            let r = egui::SidePanel::left(win_id("nav"))
                .resizable(true)
                .default_width(self.s.nav_width)
                .width_range(140.0..=480.0)
                .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(6, 4)))
                .show(ctx, |ui| nav_ui(ui, &self.nav_items, &self.s, &cur, &mut nreqs, &mut acts));
            self.s.nav_width = r.response.rect.width().round();
            rec(|| "nav.panel".into(), r.response.rect);
            let a = self.active;
            actions.extend(acts.into_iter().map(|x| (a, x)));
        }
        for r in nreqs {
            let pi = self.active;
            match r {
                NavReq::Go(p) => {
                    self.panes[pi].tab_mut().navigate(p, ctx);
                }
                NavReq::NewTab(p) => actions.push((pi, Action::OpenInNewTab(p))),
                NavReq::OtherPane(p) => actions.push((pi, Action::OpenInOtherPane(p))),
                NavReq::TogglePin(p) => self.toggle_pin(p),
                NavReq::Unpin(i) => {
                    if i < self.s.pinned.len() {
                        self.s.pinned.remove(i);
                    }
                }
                NavReq::MovePin(i, d) => {
                    let j = i as isize + d;
                    if j >= 0 && (j as usize) < self.s.pinned.len() {
                        self.s.pinned.swap(i, j as usize);
                    }
                }
                NavReq::Reveal(p) => {
                    let _ = platform::open_default(&p);
                }
            }
        }

        // 6. 預覽
        if self.s.show_preview {
            let r = egui::SidePanel::right(win_id("preview"))
                .resizable(true)
                .default_width(self.s.preview_width)
                .width_range(200.0..=900.0)
                .show(ctx, |ui| self.preview.ui(ui));
            self.s.preview_width = r.response.rect.width().round();
            rec(|| "preview.panel".into(), r.response.rect);
        }
        if let Some(p) = self.preview.open_request.take() {
            if is_virtual(&p) {
                self.open_in_zip(p, ctx);
            } else if let Err(e) = platform::open_default(&p) {
                self.status = e;
            }
        }

        // 7. 窗格
        let index = Some(self.idx.handle()).filter(|h| h.is_ready());
        let fs = self.focus_search.take();
        egui::CentralPanel::default().frame(egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(6, 4))).show(ctx, |ui| {
            // 中央區的子元件 Id 也要分視窗（捲動位置、選單狀態存在共用的 data 裡）
            let w = crate::pane::wid();
            ui.push_id(("win", w), |ui| self.layout_panes(ui, &index, fs, &mut actions));
        });

        for (pi, a) in actions {
            self.handle_action(pi, a, ctx);
        }
        self.poll_bin_refresh(ctx);
        self.drag_feedback(ctx);
        self.tab_drag(ctx);
        self.external_drop(ctx);

        // 8. 對話框與工具視窗（只在最後操作的視窗）
        let mut reqs: Vec<ToolReq> = vec![];
        if show_dialogs {
            self.tool_windows(ctx, &mut reqs);
        }
        for r in reqs {
            match r {
                ToolReq::ConfirmTrash(p) => self.confirm = Some(Confirm::Trash { paths: p }),
                ToolReq::ConfirmRename => self.confirm = Some(Confirm::Rename),
                ToolReq::Refresh(dirs) => self.refresh_dirs(&dirs, ctx),
                ToolReq::Navigate(p) => {
                    let a = self.active;
                    self.panes[a].tab_mut().navigate(p, ctx);
                }
            }
        }
        if show_dialogs {
            if self.show_settings {
                self.settings_window(ctx);
            }
            self.dialogs(ctx);
        }

        // 9. 預覽目標
        if self.s.show_preview {
            let t = self.panes[self.active].tab();
            let target = t.cursor_entry().filter(|_| !platform::is_virtual(&t.path) || t.mode == Mode::Search).map(|e| (e.path.to_path_buf(), e.is_dir));
            // 原生預覽處理常式掛在主視窗的 HWND 上：子視窗只用內建預覽
            self.preview.use_handlers = self.s.preview_handlers && root;
            // 原生預覽視窗會蓋住 egui 的彈出選單與對話框：有東西蓋在上面時先藏起來
            self.preview.host.occluded = self.show_settings || self.confirm.is_some() || self.conflict.is_some() || self.admin_ask.is_some() || ctx.memory(|m| m.any_popup_open()) || egui::DragAndDrop::has_any_payload(ctx);
            self.preview.set_target(target, ctx);
        } else {
            // 預覽窗關閉時釋放預覽資源（圖片、動畫影格、播放器）
            self.preview.set_target(None, ctx);
        }
    }

    fn tool_windows(&mut self, ctx: &egui::Context, reqs: &mut Vec<ToolReq>) {
        if self.rename_tool.open {
            let mut open = true;
            egui::Window::new("批次改名").open(&mut open).default_size([720.0, 520.0]).show(ctx, |ui| self.rename_tool.ui(ui, reqs));
            self.rename_tool.open &= open;
        }
        if self.dupes.open {
            let mut open = true;
            egui::Window::new("重複檔檢查").open(&mut open).default_size([820.0, 560.0]).show(ctx, |ui| self.dupes.ui(ui, reqs));
            self.dupes.open &= open;
        }
        if self.space.open {
            let mut open = true;
            egui::Window::new("資料夾空間分析").open(&mut open).default_size([820.0, 560.0]).show(ctx, |ui| self.space.ui(ui, reqs));
            self.space.open &= open;
        }
    }

    fn drag_feedback(&mut self, ctx: &egui::Context) {
        let Some(pl) = egui::DragAndDrop::payload::<DragPayload>(ctx) else {
            self.dragging_out = false;
            return;
        };
        let pos = ctx.input(|i| i.pointer.latest_pos());
        let down = ctx.input(|i| i.pointer.primary_down());
        let screen = ctx.screen_rect();
        // 拖出視窗：交給 Windows OLE 拖放（可拖到檔案總管／桌面）
        if let Some(p) = pos {
            if down && !screen.shrink(2.0).contains(p) && !self.dragging_out {
                self.dragging_out = true;
                if cfg!(windows) && pl.bin.is_some() {
                    // 資源回收筒 → 外部：用 Shell 回收筒自己的資料物件，目標（桌面／檔案總管…）負責搬出來、用原始名稱
                    let items = pl.bin.clone().unwrap_or_default();
                    egui::DragAndDrop::clear_payload(ctx);
                    let r = crate::binshell::drag_out(&items);
                    crate::log(&format!("bin drag_out {} items result {:?}", items.len(), r));
                    self.log_actions.push(format!("bin drag_out {}", items.len()));
                    match r {
                        Ok(eff) if eff != 0 => self.status = format!("已從資源回收筒拖出 {} 個項目", items.len()),
                        Ok(_) => {}
                        Err(e) => self.status = format!("無法從資源回收筒拖出：{}", e),
                    }
                    // 放開後立刻重新整理；檔案總管的搬移是背景執行，之後再補幾次
                    self.refresh_bin_tabs(ctx);
                    let now = Instant::now();
                    self.bin_refresh_at = [300u64, 1000, 2500].iter().map(|ms| now + Duration::from_millis(*ms)).collect();
                    ctx.request_repaint_after(Duration::from_millis(300));
                    return;
                }
                if cfg!(windows) {
                    let paths = pl.paths.clone();
                    egui::DragAndDrop::clear_payload(ctx);
                    let r = platform::drag_out(&paths);
                    crate::log(&format!("drag_out result {:?}", r));
                    if let Some(eff) = r {
                        if eff != 0 {
                            self.status = format!("已拖放 {} 個項目到外部", paths.len());
                            let dirs: Vec<PathBuf> = paths.iter().filter_map(|p| p.parent().map(|x| x.to_path_buf())).collect();
                            self.refresh_dirs(&dirs, ctx);
                        }
                    }
                    return;
                }
            }
            if screen.contains(p) {
                self.dragging_out = false;
            }
            let m = ctx.input(|i| i.modifiers);
            // 游標停在放置目標上時，和檔案總管一樣顯示「移動至 <名稱>」
            let tgt = ctx.data_mut(|d| d.remove_temp::<(String, bool)>(egui::Id::new("fastfm_drop_target")));
            let hint = match (&tgt, pl.bin.is_some()) {
                (Some((n, true)), _) => format!("移動至 {}", n),
                (Some((n, false)), _) => format!("複製到 {}", n),
                (None, true) => "拖到資料夾＝移動出來還原".to_string(),
                (None, false) if m.command || m.ctrl => "複製".to_string(),
                (None, false) if m.shift => "移動".to_string(),
                (None, false) => "同磁碟移動 · Ctrl 複製 · Shift 移動".to_string(),
            };
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("dragtip")));
            let text = format!("{} {} 個項目 · {}", ph::FILES, pl.paths.len(), hint);
            let font = FontId::proportional(13.0);
            let tc = ctx.style().visuals.text_color();
            let g = ctx.fonts(|f| f.layout_no_wrap(text, font, tc));
            let mut r = Rect::from_min_size(p + Vec2::new(16.0, 18.0), g.size() + Vec2::new(16.0, 10.0));
            if r.right() > screen.right() - 4.0 {
                r = r.translate(Vec2::new(-(r.width() + 28.0), 0.0));
            }
            painter.rect_filled(r, 6.0, ctx.style().visuals.window_fill);
            painter.rect_stroke(r, 6.0, Stroke::new(1.0_f32, theme::accent(&self.s)), egui::StrokeKind::Inside);
            painter.galley(r.min + Vec2::new(8.0, 5.0), g, Color32::WHITE);
        }
    }

    /// 重新整理所有開著資源回收筒的分頁（拖出去還原之後清單要馬上更新）
    fn refresh_bin_tabs(&mut self, ctx: &egui::Context) {
        for p in &mut self.panes {
            for t in &mut p.tabs {
                if t.in_bin && t.mode == Mode::Dir {
                    t.reload(ctx);
                }
            }
        }
    }

    fn poll_bin_refresh(&mut self, ctx: &egui::Context) {
        if self.bin_refresh_at.is_empty() {
            return;
        }
        let now = Instant::now();
        let due = self.bin_refresh_at.iter().filter(|t| **t <= now).count();
        if due > 0 {
            self.bin_refresh_at.retain(|t| *t > now);
            self.refresh_bin_tabs(ctx);
        }
        if let Some(next) = self.bin_refresh_at.iter().min() {
            ctx.request_repaint_after(next.saturating_duration_since(now));
        }
    }

    fn external_drop(&mut self, ctx: &egui::Context) {
        let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if files.is_empty() {
            return;
        }
        let pos = ctx.input(|i| i.pointer.latest_pos());
        let pi = match pos {
            Some(p) if self.s.dual && self.pane_rects[1].contains(p) => 1,
            Some(p) if self.pane_rects[0].contains(p) => 0,
            _ => self.active,
        };
        // 從資源回收筒拖來的（別的 FastFM 視窗、或其他程式轉手）：路徑是 $R 開頭的回收筒內部檔名，
        // 要用原始名稱搬出來，而不是把 $Rxxxx 複製過去
        if files.iter().all(|f| fastfm_core::rbin::is_bin_r_path(f.as_os_str())) {
            if let (Some(d), Ok(all)) = (self.current_dir_of(pi), crate::recyclebin::bin().list()) {
                let items = fastfm_core::rbin::match_dropped(&all, &files);
                if !items.is_empty() {
                    self.log_actions.push(format!("bin external drop {}", items.len()));
                    self.enqueue(JobKind::Restore { items, dest: Some(d) }, ctx);
                    return;
                }
            }
        }
        match self.current_dir_of(pi) {
            Some(d) => {
                // 和檔案總管一樣：Ctrl＝複製、Shift＝移動、否則同磁碟移動／跨磁碟複製
                let (ctrl, shift) = platform::modifiers_now().unwrap_or_else(|| ctx.input(|i| (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift)));
                let mov = if ctrl {
                    false
                } else if shift {
                    true
                } else {
                    files.first().map(|s| crate::pane::same_volume(s, &d)).unwrap_or(false)
                };
                let files: Vec<PathBuf> = files.into_iter().filter(|f| f.parent() != Some(d.as_path()) || !mov).collect();
                if !files.is_empty() {
                    self.transfer(files, d, mov, ctx);
                }
            }
            None => self.status = "請先進入要放入的資料夾".into(),
        }
    }

    /// 分頁拖曳：同列換順序、拖到另一側窗格
    fn tab_drag(&mut self, ctx: &egui::Context) {
        let Some(pl) = egui::DragAndDrop::payload::<TabDrag>(ctx) else { return };
        if pl.win != self.cur_win {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) else { return };
        let outside = !ctx.screen_rect().contains(pos);
        if outside {
            // 拖到視窗外：放開就變成新視窗（或併到底下的另一個 FastFM 視窗）
            egui::show_tooltip_at_pointer(ctx, egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("taboutl")), egui::Id::new("tabout"), |ui| {
                ui.label(format!("{}  放開：移到新視窗／另一個視窗", ph::APP_WINDOW));
            });
        }
        let target = if self.s.dual && self.pane_rects[1].contains(pos) {
            Some(1)
        } else if self.pane_rects[0].contains(pos) {
            Some(0)
        } else {
            None
        };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tabdrop")));
        let acc = theme::accent(&self.s);
        let mut drop_at = None;
        if let Some(tp) = target {
            let pane = &self.panes[tp];
            let idx = if pane.strip_rect.expand2(Vec2::new(0.0, 6.0)).contains(pos) { pane.insert_index(pos.x) } else { pane.tabs.len() };
            let x = pane.tab_rects.get(idx).map(|r| r.left() - 1.0).or_else(|| pane.tab_rects.last().map(|r| r.right() + 1.0));
            if let (Some(x), Some(r0)) = (x, pane.tab_rects.first()) {
                painter.line_segment([Pos2::new(x, r0.top() + 2.0), Pos2::new(x, r0.bottom() - 2.0)], Stroke::new(3.0_f32, acc));
            }
            if tp != pl.pane {
                painter.rect_stroke(self.pane_rects[tp].shrink(2.0), 8.0, Stroke::new(2.0_f32, acc.gamma_multiply(0.7)), egui::StrokeKind::Inside);
            }
            drop_at = Some((tp, idx));
        }
        if ctx.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ctx);
            if let Some((tp, idx)) = drop_at {
                self.move_tab(pl.pane, pl.idx, tp, idx);
            } else if outside {
                let at = self.global_pos(ctx, pos);
                self.win_reqs.push(WinReq::MoveTab { from: self.cur_win, pane: pl.pane, idx: pl.idx, at });
            }
        }
    }

    pub fn move_tab(&mut self, fp: usize, fi: usize, tp: usize, ti: usize) {
        if fi >= self.panes[fp].tabs.len() {
            return;
        }
        if fp == tp {
            let pane = &mut self.panes[fp];
            let ti = if ti > fi { ti - 1 } else { ti }.min(pane.tabs.len() - 1);
            if ti == fi {
                return;
            }
            let t = pane.tabs.remove(fi);
            pane.tabs.insert(ti, t);
            pane.active = ti;
            self.active = fp;
            self.log_actions.push(format!("tab-move {}->{}", fi, ti));
            return;
        }
        if self.panes[fp].tabs.len() <= 1 {
            self.status = "窗格至少要保留一個分頁".into();
            return;
        }
        let t = self.panes[fp].tabs.remove(fi);
        let src = &mut self.panes[fp];
        if src.active >= src.tabs.len() || src.active > fi {
            src.active = src.active.saturating_sub(1).min(src.tabs.len() - 1);
        }
        let dst = &mut self.panes[tp];
        let ti = ti.min(dst.tabs.len());
        dst.tabs.insert(ti, t);
        dst.active = ti;
        self.active = tp;
        self.log_actions.push(format!("tab-to-pane {}", tp));
    }

    /// 每個資料夾記住自己的檢視與排序（選用）
    fn folder_views(&mut self) {
        if !self.s.remember_folder_view {
            return;
        }
        for pi in 0..2 {
            let t = self.panes[pi].tab_mut();
            if t.mode != Mode::Dir || t.loading {
                continue;
            }
            let key = t.path.display().to_string().to_lowercase();
            let cur = (t.view_mode, t.sort, t.desc);
            if t.fv_path.as_ref() != Some(&t.path) {
                // 剛進入資料夾：套用記住的設定
                t.fv_path = Some(t.path.clone());
                if let Some(fv) = self.s.folder_views.get(&key) {
                    let want = (fv.view, sort_from(fv.sort), fv.desc);
                    if want != cur {
                        t.view_mode = want.0;
                        t.sort = want.1;
                        t.desc = want.2;
                        t.mark_dirty();
                    }
                    t.fv_snap = Some(want);
                } else {
                    t.fv_snap = Some(cur);
                }
            } else if t.fv_snap != Some(cur) {
                // 使用者改了檢視或排序：記下來
                t.fv_snap = Some(cur);
                self.s.folder_views.insert(key, crate::settings::FolderView { view: cur.0, sort: sort_code(cur.1), desc: cur.2 });
                while self.s.folder_views.len() > 500 {
                    let k = self.s.folder_views.keys().next().cloned().unwrap();
                    self.s.folder_views.remove(&k);
                }
            }
        }
    }

    /// 檔案工作進度列：進度、速度、剩餘時間、暫停、取消
    fn job_panel(&mut self, ctx: &egui::Context) {
        let Some(job) = &mut self.job else { return };
        let queued = self.jobs.len();
        egui::TopBottomPanel::bottom(win_id("jobs")).frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(10, 4))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let c = &job.ctl;
                let done = c.done_bytes.load(Ordering::Relaxed);
                let total = c.total_bytes.load(Ordering::Relaxed);
                let paused = c.pause.load(Ordering::Relaxed);
                let frac = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                let mut active = job.started.elapsed().saturating_sub(job.paused_total);
                if let Some(ps) = job.paused_since {
                    active = active.saturating_sub(ps.elapsed());
                }
                let (speed, eta) = fastfm_core::ops::speed_eta(done, total, active);
                ui.label(egui::RichText::new(ph::ARROWS_LEFT_RIGHT).size(15.0));
                ui.label(&job.label);
                ui.add(egui::ProgressBar::new(frac).desired_width(220.0).show_percentage());
                let cur = c.current.lock().map(|s| s.clone()).unwrap_or_default();
                let mut info = format!("{} / {}", format_size(done), format_size(total));
                if paused {
                    info.push_str("・已暫停");
                } else if speed > 0.0 {
                    info.push_str(&format!("・{}/s", format_size(speed as u64)));
                    if let Some(e) = eta {
                        info.push_str(&format!("・剩餘約 {}", fmt_eta(e)));
                    }
                }
                ui.weak(info);
                if !cur.is_empty() {
                    ui.weak(format!("・{}", cur));
                }
                if queued > 0 {
                    ui.weak(format!("・另有 {} 個工作排隊", queued));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let x = ui.button(format!("{} 取消", ph::X));
                    rec(|| "job.cancel".into(), x.rect);
                    if x.clicked() {
                        c.cancel.store(true, Ordering::Relaxed);
                    }
                    let pb = ui.button(if paused { format!("{} 繼續", ph::PLAY) } else { format!("{} 暫停", ph::PAUSE) });
                    rec(|| "job.pause".into(), pb.rect);
                    if pb.clicked() {
                        c.pause.store(!paused, Ordering::Relaxed);
                        if paused {
                            if let Some(ps) = job.paused_since.take() {
                                job.paused_total += ps.elapsed();
                            }
                        } else {
                            job.paused_since = Some(Instant::now());
                        }
                    }
                });
            });
        });
    }

    fn layout_panes(&mut self, ui: &mut egui::Ui, index: &Option<IndexHandle>, fs: Option<usize>, actions: &mut Vec<(usize, Action)>) {
        let rect = ui.max_rect();
        if !self.s.dual {
            self.pane_rects = [rect, Rect::NOTHING];
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", 0)).max_rect(rect).layout(egui::Layout::top_down(egui::Align::LEFT)));
            self.pane_ui(&mut child, 0, index, fs, actions);
            return;
        }
        let gap = 10.0;
        let x = rect.left() + (rect.width() * self.s.split).round();
        let lrect = Rect::from_min_max(rect.min, Pos2::new(x - gap / 2.0, rect.bottom()));
        let rrect = Rect::from_min_max(Pos2::new(x + gap / 2.0, rect.top()), rect.max);
        let srect = Rect::from_min_max(Pos2::new(x - gap / 2.0, rect.top()), Pos2::new(x + gap / 2.0, rect.bottom()));
        let sresp = ui.interact(srect, egui::Id::new(("splitter", crate::pane::wid())), Sense::click_and_drag());
        rec(|| "splitter".into(), srect);
        if sresp.dragged() {
            if let Some(pos) = sresp.interact_pointer_pos() {
                self.s.split = ((pos.x - rect.left()) / rect.width()).clamp(0.2, 0.8);
            }
        }
        if sresp.double_clicked() {
            self.s.split = 0.5;
        }
        if sresp.hovered() || sresp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            ui.painter().vline(x, rect.y_range().shrink(40.0), Stroke::new(2.0_f32, theme::accent(&self.s)));
        }
        self.pane_rects = [lrect, rrect];
        for (pi, r) in [(0usize, lrect), (1usize, rrect)] {
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", pi)).max_rect(r).layout(egui::Layout::top_down(egui::Align::LEFT)));
            child.set_clip_rect(r.intersect(ui.clip_rect()));
            self.pane_ui(&mut child, pi, index, fs, actions);
        }
    }

    fn pane_ui(&mut self, ui: &mut egui::Ui, pi: usize, index: &Option<IndexHandle>, fs: Option<usize>, actions: &mut Vec<(usize, Action)>) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let is_active = self.active == pi;
        let mut acts = vec![];
        let mut new_tab = false;
        let has_index = index.is_some();
        self.panes[pi].tabs_ui(ui, pi, &self.s, &mut new_tab, &mut acts);
        if new_tab {
            let p = self.panes[pi].tab().path.clone();
            acts.push(Action::OpenInNewTab(p));
        }
        ui.add_space(2.0);
        self.panes[pi].nav_ui(ui, pi, &self.s, has_index, index.clone(), &mut acts);
        if fs == Some(pi) {
            ctx.memory_mut(|m| m.request_focus(egui::Id::new(("search", pi, crate::pane::wid()))));
        }
        ui.add_space(4.0);
        // 內容卡片
        let body = ui.available_rect_before_wrap();
        let vis = ui.visuals().clone();
        ui.painter().rect_filled(body, 8.0, vis.extreme_bg_color);
        let stroke = if self.s.dual && is_active { Stroke::new(1.5_f32, theme::accent(&self.s).gamma_multiply(0.7)) } else { vis.widgets.noninteractive.bg_stroke };
        let inner = body.shrink2(Vec2::new(4.0, 4.0));
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("body", pi)).max_rect(inner).layout(egui::Layout::top_down(egui::Align::LEFT)));
        child.set_clip_rect(inner.intersect(ui.clip_rect()));
        let undo_txt = self.undo.as_ref().map(|u| format!("「{}」", u.describe()));
        let redo_txt = self.redo.as_ref().map(|u| format!("「{}」", u.describe()));
        let mut lc = ListCtx { undo: undo_txt, redo: redo_txt, pane_id: pi, active: is_active, tz: self.tz, thumbs: &mut self.thumbs, props: &mut self.props };
        self.panes[pi].tab_mut().list_ui(&mut child, &mut self.s, &mut lc, &mut acts);
        ui.painter().rect_stroke(body, 8.0, stroke, egui::StrokeKind::Inside);
        let _ = full;
        actions.extend(acts.into_iter().map(|a| (pi, a)));
    }

    fn cmd_button(&self, ui: &mut egui::Ui, icon: &str, text: &str, tip: String, enabled: bool, selected: bool, name: &str) -> bool {
        let label = if self.s.show_button_text && !text.is_empty() { format!("{}  {}", icon, text) } else { icon.to_string() };
        let b = egui::Button::new(egui::RichText::new(label).size(self.s.font_size)).frame(selected).selected(selected).min_size(Vec2::new(32.0, 32.0));
        let b = if selected { b } else { b.frame(false) };
        let r = ui.add_enabled(enabled, b).on_hover_text(tip);
        rec(|| format!("cmd.{}", name), r.rect);
        r.clicked()
    }

    fn command_bar(&mut self, ctx: &egui::Context, actions: &mut Vec<(usize, Action)>) {
        let pi = self.active;
        egui::TopBottomPanel::top(win_id("cmdbar")).frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(8, 6))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().button_padding = Vec2::new(8.0, 5.0);
                let (has_sel_any, virt, in_bin) = { let t = self.panes[pi].tab(); (t.has_selection() || t.cursor.is_some(), platform::is_virtual(&t.path) && t.mode == Mode::Dir, platform::is_bin(&t.path) && t.mode == Mode::Dir) };
                let has_sel = has_sel_any && !virt;
                let in_dir = self.current_dir_of(pi).is_some();
                let font = self.s.font_size;
                let new_label = if self.s.show_button_text { format!("{}  新增  {}", ph::PLUS_CIRCLE, ph::CARET_DOWN) } else { format!("{} {}", ph::PLUS_CIRCLE, ph::CARET_DOWN) };
                let r = ui.menu_button(egui::RichText::new(new_label).size(font), |ui| {
                    crate::theme::menu_ui(ui);
                    if ui.add_enabled(in_dir, egui::Button::new(format!("{}  資料夾", ph::FOLDER_SIMPLE_PLUS)).shortcut_text(self.s.shortcut_text(Cmd::NewFolder))).clicked() {
                        actions.push((pi, Action::NewFolder));
                        ui.close_menu();
                    }
                    // 跟空白處右鍵「新增 ▸」同一份清單（背景載入的快取）
                    let items = crate::shellx::new_items();
                    for it in items.iter().flat_map(|v| v.iter()).filter(|i| i.kind != fastfm_core::shellnew::NewKind::Folder) {
                        let tex = self.thumbs.icon(ui.ctx(), crate::winshell::IconKey::Ext(it.ext.trim_start_matches('.').to_string()), crate::winshell::ICON_SMALL).map(|t| t.id());
                        let b = match tex {
                            Some(id) => egui::Button::image_and_text(egui::Image::new((id, Vec2::splat(16.0))), it.name.as_str()),
                            None => egui::Button::new(format!("{}  {}", if it.kind == fastfm_core::shellnew::NewKind::Shortcut { ph::ARROW_BEND_UP_RIGHT } else { ph::FILE_PLUS }, it.name)),
                        };
                        let r = ui.add_enabled(in_dir, b);
                        rec(|| format!("cmd.new.{}", it.name), r.rect);
                        if r.clicked() {
                            actions.push((pi, if it.kind == fastfm_core::shellnew::NewKind::Shortcut { Action::NewShortcut } else { Action::NewItem(it.clone()) }));
                            ui.close_menu();
                        }
                        if it.kind == fastfm_core::shellnew::NewKind::Shortcut {
                            ui.separator();
                        }
                    }
                    if items.is_none() {
                        ui.label(egui::RichText::new("載入中…").weak());
                    }
                    ui.separator();
                    if ui.add(egui::Button::new(format!("{}  分頁", ph::PLUS)).shortcut_text(self.s.shortcut_text(Cmd::NewTab))).clicked() {
                        let p = self.panes[pi].tab().path.clone();
                        actions.push((pi, Action::OpenInNewTab(p)));
                        ui.close_menu();
                    }
                });
                rec(|| "cmd.new".into(), r.response.rect);
                ui.separator();
                if self.cmd_button(ui, ph::SCISSORS, "剪下", format!("剪下 ({})", self.s.shortcut_text(Cmd::Cut)), has_sel, false, "cut") {
                    actions.push((pi, Action::Cut));
                }
                if self.cmd_button(ui, ph::COPY, "複製", format!("複製 ({})", self.s.shortcut_text(Cmd::Copy)), has_sel, false, "copy") {
                    actions.push((pi, Action::Copy));
                }
                if self.cmd_button(ui, ph::CLIPBOARD, "貼上", format!("貼上 ({})", self.s.shortcut_text(Cmd::Paste)), in_dir, false, "paste") {
                    actions.push((pi, Action::Paste));
                }
                if self.cmd_button(ui, ph::PENCIL_SIMPLE, "重新命名", format!("重新命名 ({})，多選時為批次改名", self.s.shortcut_text(Cmd::Rename)), has_sel, false, "rename") {
                    actions.push((pi, Action::Rename));
                }
                let del_tip = if in_bin { format!("從資源回收筒永久刪除 ({})，需二次確認", self.s.shortcut_text(Cmd::Delete)) } else { format!("移到資源回收筒 ({})，會先確認", self.s.shortcut_text(Cmd::Delete)) };
                if self.cmd_button(ui, ph::TRASH, if in_bin { "永久刪除" } else { "刪除" }, del_tip, has_sel || (in_bin && has_sel_any), false, "delete") {
                    actions.push((pi, Action::Trash));
                }
                let undo_tip = match &self.undo {
                    Some(u) => format!("復原：{} ({})", u.describe(), self.s.shortcut_text(Cmd::Undo)),
                    None => "沒有可復原的動作".into(),
                };
                if self.cmd_button(ui, ph::ARROW_COUNTER_CLOCKWISE, "復原", undo_tip, self.undo.is_some(), false, "undo") {
                    self.do_undo(ui.ctx());
                }
                ui.separator();
                let sort_label = if self.s.show_button_text { format!("{}  排序  {}", ph::SORT_ASCENDING, ph::CARET_DOWN) } else { format!("{} {}", ph::SORT_ASCENDING, ph::CARET_DOWN) };
                let r = ui.menu_button(egui::RichText::new(sort_label).size(font), |ui| {
                    crate::theme::menu_ui(ui);
                    let t = self.panes[pi].tab_mut();
                    let mut ch = false;
                    for (k, l) in [(SortKey::Name, "名稱"), (SortKey::Modified, "修改日期"), (SortKey::Kind, "類型"), (SortKey::Size, "大小")] {
                        ch |= ui.radio_value(&mut t.sort, k, l).clicked();
                    }
                    ui.separator();
                    ch |= ui.radio_value(&mut t.desc, false, "遞增").clicked();
                    ch |= ui.radio_value(&mut t.desc, true, "遞減").clicked();
                    if ch {
                        t.mark_dirty();
                        ui.close_menu();
                    }
                });
                rec(|| "cmd.sort".into(), r.response.rect);
                let vm = self.panes[pi].tab().view_mode;
                let view_icon = match vm {
                    ViewMode::Details => ph::ROWS,
                    ViewMode::List => ph::LIST,
                    ViewMode::Grid => ph::SQUARES_FOUR,
                };
                let view_label = if self.s.show_button_text { format!("{}  檢視  {}", view_icon, ph::CARET_DOWN) } else { format!("{} {}", view_icon, ph::CARET_DOWN) };
                let r = ui.menu_button(egui::RichText::new(view_label).size(font), |ui| {
                    crate::theme::menu_ui(ui);
                    for (m, icon, c) in [(ViewMode::Details, ph::ROWS, Cmd::ViewDetails), (ViewMode::List, ph::LIST, Cmd::ViewList), (ViewMode::Grid, ph::SQUARES_FOUR, Cmd::ViewGrid)] {
                        let sel = self.panes[pi].tab().view_mode == m;
                        if ui.add(egui::Button::new(format!("{}  {}", icon, m.label())).selected(sel).shortcut_text(self.s.shortcut_text(c))).clicked() {
                            self.panes[pi].tab_mut().view_mode = m;
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    ui.checkbox(&mut self.s.show_nav, format!("{}  導覽窗格", ph::SIDEBAR));
                    ui.checkbox(&mut self.s.show_preview, format!("{}  預覽窗格", ph::EYE));
                    ui.checkbox(&mut self.s.dual, format!("{}  雙窗格", ph::SQUARE_SPLIT_HORIZONTAL));
                    let r = ui.checkbox(&mut self.s.show_hidden, format!("{}  隱藏的項目", ph::EYE_SLASH));
                    rec(|| "menu.view.hidden".into(), r.rect);
                    let r = ui.checkbox(&mut self.s.show_ext, format!("{}  副檔名", ph::FILE_TEXT));
                    rec(|| "menu.view.ext".into(), r.rect);
                });
                rec(|| "cmd.view".into(), r.response.rect);
                let tools_label = if self.s.show_button_text { format!("{}  工具  {}", ph::WRENCH, ph::CARET_DOWN) } else { format!("{} {}", ph::WRENCH, ph::CARET_DOWN) };
                let r = ui.menu_button(egui::RichText::new(tools_label).size(font), |ui| {
                    crate::theme::menu_ui(ui);
                    if ui.button(format!("{}  批次改名…", ph::PENCIL_SIMPLE)).clicked() {
                        actions.push((pi, Action::BatchRename));
                        ui.close_menu();
                    }
                    if ui.button(format!("{}  重複檔檢查…", ph::COPY)).clicked() {
                        if self.dupes.root.is_empty() || !self.dupes.running() {
                            self.dupes.root = self.current_dir_of(pi).map(|p| p.display().to_string()).unwrap_or_default();
                        }
                        self.dupes.open = true;
                        ui.close_menu();
                    }
                    if ui.button(format!("{}  資料夾空間分析…", ph::CHART_PIE)).clicked() {
                        if !self.space.running() {
                            self.space.root = self.current_dir_of(pi).map(|p| p.display().to_string()).unwrap_or_default();
                        }
                        self.space.open = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    let r = ui.button(format!("{}  新視窗\t{}", ph::APP_WINDOW, self.s.shortcut_text(Cmd::NewWindow)));
                    rec(|| "menu.tools.newwin".into(), r.rect);
                    if r.clicked() {
                        self.run_cmd(Cmd::NewWindow, ui.ctx(), actions);
                        ui.close_menu();
                    }
                    if !self.wins.is_empty() || self.cur_win != 0 {
                        let r = ui.button(format!("{}  結束 FastFM（關閉所有視窗）", ph::SIGN_OUT));
                        rec(|| "menu.tools.quitall".into(), r.rect);
                        if r.clicked() {
                            self.win_reqs.push(WinReq::QuitAll);
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    let st = self.idx.status();
                    let can = self.idx.cfg.enabled && !self.idx.running() || matches!(st.phase, Phase::Ready | Phase::Failed(_));
                    if ui.add_enabled(self.idx.cfg.enabled && can, egui::Button::new(format!("{}  重建搜尋索引", ph::LIGHTNING))).clicked() {
                        self.idx.rebuild(ui.ctx());
                        ui.close_menu();
                    }
                    if ui.button(format!("{}  搜尋索引設定…", ph::GEAR)).clicked() {
                        self.show_settings = true;
                        self.settings_page = SettingsPage::Index;
                        ui.close_menu();
                    }
                    ui.weak(index_summary(&st, self.idx.cfg.enabled));
                });
                rec(|| "cmd.tools".into(), r.response.rect);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.cmd_button(ui, ph::GEAR, "", format!("設定 ({})", self.s.shortcut_text(Cmd::Settings)), true, self.show_settings, "settings") {
                        self.show_settings = !self.show_settings;
                    }
                    let (p, d, n) = (self.s.show_preview, self.s.dual, self.s.show_nav);
                    if self.cmd_button(ui, ph::EYE, "", format!("預覽窗格 ({})", self.s.shortcut_text(Cmd::TogglePreview)), true, p, "preview") {
                        self.s.show_preview = !p;
                    }
                    if self.cmd_button(ui, ph::SQUARE_SPLIT_HORIZONTAL, "", format!("單／雙窗格 ({})", self.s.shortcut_text(Cmd::ToggleDual)), true, d, "dual") {
                        self.s.dual = !d;
                    }
                    if self.cmd_button(ui, ph::SIDEBAR, "", format!("導覽窗格 ({})", self.s.shortcut_text(Cmd::ToggleNav)), true, n, "navtoggle") {
                        self.s.show_nav = !n;
                    }
                });
            });
        });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom(win_id("status")).frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(10, 3))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let pi = self.active;
                {
                    let t = self.panes[pi].tab();
                    if t.loading {
                        ui.spinner();
                    }
                    ui.label(&t.status);
                    if !t.selected.is_empty() {
                        let sz: u64 = t.selected.iter().map(|&i| t.entries[i as usize].size).sum();
                        let dirs = t.selected.iter().filter(|&&i| t.entries[i as usize].is_dir).count();
                        ui.separator();
                        let r = ui.label(format!(
                            "已選取 {} 項・共 {}{}",
                            t.selected.len(),
                            format_size(sz),
                            if dirs > 0 { format!("（{} 個資料夾未計入）", dirs) } else { String::new() }
                        ));
                        rec(|| "status.selection".into(), r.rect);
                    }
                }
                if let Some(b) = &self.busy {
                    ui.separator();
                    ui.spinner();
                    ui.label(b);
                }
                if let Some(b) = self.idx.busy_text() {
                    ui.separator();
                    ui.spinner();
                    let r = ui.label(b);
                    rec(|| "status.index".into(), r.rect);
                }
                if !self.status.is_empty() {
                    ui.separator();
                    ui.label(&self.status);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (m, icon, name) in [(ViewMode::Grid, ph::SQUARES_FOUR, "grid"), (ViewMode::List, ph::LIST, "list"), (ViewMode::Details, ph::ROWS, "details")] {
                        let sel = self.panes[pi].tab().view_mode == m;
                        let r = ui.add(egui::Button::new(icon).selected(sel).frame(sel).min_size(Vec2::new(26.0, 22.0))).on_hover_text(m.label());
                        rec(|| format!("status.{}", name), r.rect);
                        if r.clicked() {
                            self.panes[pi].tab_mut().view_mode = m;
                        }
                    }
                    ui.separator();
                    ui.weak(&self.mem_text);
                    if let Some((p, cut)) = &self.clip {
                        ui.weak(format!("剪貼簿：{} 項（{}）", p.len(), if *cut { "剪下" } else { "複製" }));
                    }
                });
            });
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        egui::Window::new(format!("{}  設定", ph::GEAR))
            .id(egui::Id::new("settings_win"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([680.0, 470.0])
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(150.0);
                        for (p, icon, l) in [
                            (SettingsPage::Look, ph::PALETTE, "外觀"),
                            (SettingsPage::Layout, ph::SIDEBAR, "版面"),
                            (SettingsPage::Columns, ph::ROWS, "欄位"),
                            (SettingsPage::Behavior, ph::WRENCH, "行為"),
                            (SettingsPage::Index, ph::LIGHTNING, "搜尋索引"),
                            (SettingsPage::Keys, ph::KEYBOARD, "快捷鍵"),
                            (SettingsPage::About, ph::INFO, "關於"),
                        ] {
                            let r = ui.add_sized([150.0, 34.0], egui::Button::new(egui::RichText::new(format!("{}  {}", icon, l)).size(self.s.font_size)).selected(self.settings_page == p).frame(self.settings_page == p));
                            rec(|| format!("settings.page.{}", l), r.rect);
                            if r.clicked() {
                                self.settings_page = p;
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        egui::ScrollArea::vertical().id_salt("settings_scroll").auto_shrink([false, false]).show(ui, |ui| self.settings_page_ui(ui));
                    });
                });
            });
        if !open {
            self.show_settings = false;
            self.capture = None;
            self.maybe_save(true);
        }
    }

    fn settings_page_ui(&mut self, ui: &mut egui::Ui) {
        let hfs = self.s.font_size;
        let h = move |ui: &mut egui::Ui, t: &str| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(t).strong().size(hfs + 1.0));
            ui.add_space(2.0);
        };
        match self.settings_page {
            SettingsPage::Look => {
                h(ui, "主題");
                ui.horizontal(|ui| {
                    for (m, l) in [(ThemeMode::System, "跟隨系統"), (ThemeMode::Light, "淺色"), (ThemeMode::Dark, "深色")] {
                        let r = ui.selectable_value(&mut self.s.theme, m, l);
                        rec(|| format!("settings.theme.{}", l), r.rect);
                    }
                });
                h(ui, "強調色");
                ui.horizontal_wrapped(|ui| {
                    for (c, name) in theme::ACCENTS {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                        rec(|| format!("settings.accent.{}", name), r);
                        let col = Color32::from_rgb(c[0], c[1], c[2]);
                        ui.painter().circle_filled(r.center(), 12.0, col);
                        if self.s.accent == c {
                            ui.painter().circle_stroke(r.center(), 14.5, Stroke::new(2.0_f32, ui.visuals().strong_text_color()));
                        }
                        if resp.on_hover_text(name).clicked() {
                            self.s.accent = c;
                        }
                    }
                    ui.label("自訂：");
                    ui.color_edit_button_srgb(&mut self.s.accent);
                });
                h(ui, "文字與縮放");
                egui::Grid::new("look").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("字型大小");
                    ui.add(egui::Slider::new(&mut self.s.font_size, 11.0..=20.0).step_by(0.5).suffix(" pt"));
                    ui.end_row();
                    ui.label("介面縮放");
                    let mut pct = (self.s.ui_scale * 100.0).round();
                    if ui.add(egui::Slider::new(&mut pct, 75.0..=175.0).step_by(5.0).suffix(" %")).changed() {
                        self.s.ui_scale = pct / 100.0;
                    }
                    ui.end_row();
                    ui.label("清單列高");
                    ui.add(egui::Slider::new(&mut self.s.row_height, 22.0..=40.0).step_by(1.0).suffix(" px"));
                    ui.end_row();
                });
                let r = ui.checkbox(&mut self.s.show_button_text, "工具列按鈕顯示文字");
                rec(|| "settings.button_text".into(), r.rect);
                h(ui, "圖示");
                let r = ui.checkbox(&mut self.s.shell_icons, "使用 Windows 的真實檔案圖示與縮圖");
                rec(|| "settings.shell_icons".into(), r.rect);
                ui.weak("關閉時使用內建的向量圖示（最省記憶體）。圖示在背景載入、依副檔名快取，只載入看得到的項目。");
            }
            SettingsPage::Layout => {
                h(ui, "窗格");
                let r = ui.checkbox(&mut self.s.dual, "雙窗格（左右並排）");
                rec(|| "settings.dual".into(), r.rect);
                ui.checkbox(&mut self.s.show_nav, "顯示左側導覽窗格");
                ui.checkbox(&mut self.s.show_preview, "顯示右側預覽窗格");
                ui.weak("提示：窗格邊緣可直接用滑鼠拖曳調整寬度；雙窗格中間的分隔線可拖曳，連點兩下回到一半。");
                h(ui, "新分頁的預設檢視");
                ui.horizontal(|ui| {
                    for m in [ViewMode::Details, ViewMode::List, ViewMode::Grid] {
                        ui.selectable_value(&mut self.s.default_view, m, m.label());
                    }
                });
                h(ui, "目前窗格的檢視");
                let pi = self.active;
                ui.horizontal(|ui| {
                    for m in [ViewMode::Details, ViewMode::List, ViewMode::Grid] {
                        let r = ui.selectable_value(&mut self.panes[pi].tab_mut().view_mode, m, m.label());
                        rec(|| format!("settings.view.{}", m.label()), r.rect);
                    }
                });
            }
            SettingsPage::Columns => {
                h(ui, "詳細資料檢視要顯示的欄位");
                ui.checkbox(&mut self.s.columns.modified, "修改日期");
                ui.checkbox(&mut self.s.columns.kind, "類型");
                ui.checkbox(&mut self.s.columns.size, "大小");
                h(ui, "欄寬");
                egui::Grid::new("cols").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("修改日期");
                    ui.add(egui::Slider::new(&mut self.s.columns.w_modified, 50.0..=600.0));
                    ui.end_row();
                    ui.label("類型");
                    ui.add(egui::Slider::new(&mut self.s.columns.w_kind, 50.0..=600.0));
                    ui.end_row();
                    ui.label("大小");
                    ui.add(egui::Slider::new(&mut self.s.columns.w_size, 50.0..=600.0));
                    ui.end_row();
                    ui.label("所在資料夾（搜尋）");
                    ui.add(egui::Slider::new(&mut self.s.columns.w_dir, 50.0..=600.0));
                    ui.end_row();
                });
                h(ui, "更多欄位（背景讀取、只讀看得到的列）");
                ui.horizontal_wrapped(|ui| {
                    for (code, label, _) in crate::settings::EXTRA_COLS {
                        let mut on = self.s.columns.extras.contains(&code);
                        let r = ui.checkbox(&mut on, label);
                        rec(|| format!("settings.col.{}", label), r.rect);
                        if r.changed() {
                            if on {
                                self.s.columns.extras.push(code);
                            } else {
                                self.s.columns.extras.retain(|c| *c != code);
                            }
                        }
                    }
                });
                h(ui, "預設分組依據");
                ui.horizontal(|ui| {
                    for g in GroupBy::ALL {
                        let r = ui.selectable_value(&mut self.s.group_by, g.code(), g.label());
                        rec(|| format!("settings.group.{}", g.label()), r.rect);
                    }
                });
                ui.weak("套用到詳細資料與大圖示檢視（清單檢視不分組）；也可在空白處按右鍵 →「分組依據」個別設定。點分組標題可收合。");
                ui.weak("提示：也可以直接拖曳欄位標題的分隔線改寬度；在標題上按右鍵可快速開關欄位；點標題排序。");
            }
            SettingsPage::Behavior => {
                h(ui, "預設檔案管理員");
                let on = self.default_fm_enabled();
                let reg_exe = fastfm_core::defaultfm::registered_exe(&*self.reg);
                ui.label(match (&reg_exe, on) {
                    (Some(p), _) if !p.exists() => format!("目前：指向的 FastFM 已不存在（{}），請按「還原成檔案總管」或重新設定", p.display()),
                    (Some(p), _) => format!("目前：FastFM 是預設檔案管理員（{}）", p.display()),
                    (None, true) => "目前：FastFM 是預設檔案管理員".to_string(),
                    (None, false) => "目前：使用 Windows 檔案總管".to_string(),
                });
                let mut want = on;
                let r = ui.checkbox(&mut want, "把 FastFM 設為預設檔案管理員（Win+E、開啟資料夾）");
                rec(|| "settings.default_fm".into(), r.rect);
                if r.changed() {
                    if want {
                        self.confirm = Some(Confirm::DefaultFm);
                    } else {
                        self.set_default_fm(false);
                    }
                }
                ui.horizontal(|ui| {
                    let b = ui.add_enabled(on || crate::fmreg::backup_file().exists(), egui::Button::new(format!("{}  還原成檔案總管", ph::ARROW_COUNTER_CLOCKWISE)));
                    rec(|| "settings.restore_explorer".into(), b.rect);
                    if b.clicked() {
                        self.set_default_fm(false);
                    }
                    let sf = crate::fmreg::restore_script_file();
                    if sf.exists() {
                        let b = ui.button("開啟備用還原檔位置");
                        rec(|| "settings.restore_script".into(), b.rect);
                        if b.clicked() {
                            let _ = platform::reveal(&sf);
                        }
                    }
                });
                if crate::fmreg::restore_script_file().exists() {
                    ui.weak(format!("就算 FastFM 被刪掉，雙擊「{}」也能還原成檔案總管。", crate::fmreg::restore_script_file().display()));
                }
                ui.weak("只寫入目前使用者（HKCU），不需要系統管理員權限；寫入前會備份原本的值，還原時完整寫回。");
                h(ui, "檔案");
                ui.checkbox(&mut self.s.show_hidden, "顯示隱藏的項目（Ctrl+H）");
                ui.checkbox(&mut self.s.show_ext, "顯示副檔名（Ctrl+Shift+H）");
                let r = ui.checkbox(&mut self.s.remember_folder_view, "每個資料夾各自記住檢視與排序");
                rec(|| "settings.remember_view".into(), r.rect);
                let r = ui.checkbox(&mut self.s.auto_refresh, "資料夾內容變更時自動重新整理");
                rec(|| "settings.auto_refresh".into(), r.rect);
                ui.weak("刪除一律送到資源回收筒，並會先詢問確認。");
                h(ui, "預覽");
                let r = ui.checkbox(&mut self.s.preview_handlers, "用系統預覽處理常式預覽 Office 等文件");
                rec(|| "settings.preview_handlers".into(), r.rect);
                ui.weak("在獨立執行緒載入，超過 8 秒會自動放棄並改顯示縮圖。");
                h(ui, "拖放");
                ui.label("拖曳到另一個窗格或資料夾（包含從檔案總管拖進來）：同一磁碟預設移動、跨磁碟預設複製；按住 Ctrl＝複製、Shift＝移動。");
                h(ui, "復原");
                ui.label("Ctrl+Z 可復原最後一次的移動、重新命名或新增資料夾（新資料夾只有在仍是空的時才會送到資源回收筒，並先確認）。");
                h(ui, "滑鼠側鍵");
                ui.label("後側鍵＝上一頁、前側鍵＝下一頁，作用在游標所在的窗格（不在窗格上時用目前窗格）。可在「快捷鍵」頁改綁或停用。");
            }
            SettingsPage::Index => self.index_settings_ui(ui, &h),
            SettingsPage::Keys => {
                h(ui, "快捷鍵");
                ui.weak("點按鈕後按下新的按鍵組合或滑鼠側鍵；Esc 取消。");
                let mut counts: HashMap<String, usize> = HashMap::new();
                for c in Cmd::ALL {
                    let t = self.s.shortcut_text(c);
                    if !t.is_empty() {
                        *counts.entry(t).or_default() += 1;
                    }
                }
                egui::Grid::new("keys").num_columns(3).striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                    for c in Cmd::ALL {
                        ui.label(c.label());
                        let t = self.s.shortcut_text(c);
                        let capturing = self.capture == Some(c);
                        let txt = if capturing { "請按下按鍵…".to_string() } else if t.is_empty() { "（未設定）".into() } else { t.clone() };
                        let conflict = !t.is_empty() && counts.get(&t).copied().unwrap_or(0) > 1;
                        let rt = if conflict { egui::RichText::new(format!("{}  {}", ph::WARNING, txt)).color(Color32::from_rgb(220, 80, 60)) } else { egui::RichText::new(txt) };
                        let r = ui.add(egui::Button::new(rt).selected(capturing).min_size(Vec2::new(150.0, 26.0)));
                        rec(|| format!("settings.key.{}", c.id()), r.rect);
                        if r.clicked() {
                            self.capture = Some(c);
                        }
                        ui.horizontal(|ui| {
                            if ui.small_button("預設").on_hover_text(c.default_key()).clicked() {
                                self.s.keys.remove(c.id());
                            }
                            if ui.small_button("停用").clicked() {
                                self.s.keys.insert(c.id().to_string(), String::new());
                            }
                        });
                        ui.end_row();
                    }
                });
                if ui.button("全部還原預設").clicked() {
                    self.s.keys.clear();
                }
            }
            SettingsPage::About => {
                h(ui, "FastFM");
                ui.label(format!("版本 {}", env!("CARGO_PKG_VERSION")));
                ui.label("快速、省記憶體的 Windows 檔案管理器（Rust + egui）。");
                h(ui, "設定檔");
                let f = Settings::file();
                ui.label(f.display().to_string());
                ui.horizontal(|ui| {
                    if ui.button(format!("{}  開啟設定資料夾", ph::FOLDER_OPEN)).clicked() {
                        if let Some(d) = f.parent() {
                            let _ = platform::open_default(d);
                        }
                    }
                    if ui.button(format!("{}  重設所有設定…", ph::ARROW_CLOCKWISE)).clicked() {
                        self.confirm = Some(Confirm::Reset);
                    }
                });
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.shortcut_dialog(ctx);
        self.conflict_dialog(ctx);
        self.admin_dialog(ctx);
        if let Some(c) = &self.confirm {
            let (title, body) = match c {
                Confirm::Trash { paths } => {
                    let mut b = format!("確定要把 {} 個項目移到資源回收筒嗎？\n（之後可從資源回收筒還原）\n\n", paths.len());
                    for p in paths.iter().take(8) {
                        b.push_str(&format!("・{}\n", p.display()));
                    }
                    if paths.len() > 8 {
                        b.push_str(&format!("…以及另外 {} 項\n", paths.len() - 8));
                    }
                    ("移到資源回收筒", b)
                }
                Confirm::Rename => ("套用批次改名", "確定要套用預覽中的改名嗎？之後可按「復原上一次」還原。".to_string()),
                Confirm::Reset => ("重設設定", "要把外觀、版面、欄位、快捷鍵與釘選全部還原成預設值嗎？".to_string()),
                Confirm::Undo(r) => ("復原", format!("要復原「{}」嗎？\n新增或複製出來的項目會被移到資源回收筒（可還原）。", r.describe())),
                Confirm::Purge { items, stage: 0 } => {
                    let mut b = format!("確定要永久刪除資源回收筒中的 {} 個項目嗎？\n永久刪除後無法還原。\n\n", items.len());
                    for it in items.iter().take(8) {
                        b.push_str(&format!("・{}\n", it.original_path().display()));
                    }
                    if items.len() > 8 {
                        b.push_str(&format!("…以及另外 {} 項\n", items.len() - 8));
                    }
                    ("永久刪除", b)
                }
                Confirm::Purge { items, .. } => ("再次確認：永久刪除", format!("最後確認：這 {} 個項目會從資源回收筒永久刪除，無法從任何地方還原。\n真的要刪除嗎？", items.len())),
                Confirm::EmptyBin { stage: 0 } => ("清空資源回收筒", "確定要清空資源回收筒嗎？\n裡面所有項目都會被永久刪除，無法還原。".to_string()),
                Confirm::EmptyBin { .. } => ("再次確認：清空資源回收筒", "最後確認：資源回收筒中的所有項目都會永久刪除。\n真的要清空嗎？".to_string()),
                Confirm::FmMissing { registered } => (
                    "預設檔案管理器找不到 FastFM",
                    format!(
                        "預設檔案管理器指向的 FastFM 已經不存在：\n{}\n\n\
                         這樣雙擊資料夾或按 Win+E 可能會失敗。要怎麼處理？\n\n目前的 FastFM：{}",
                        registered.display(),
                        crate::fmreg::exe_path().display()
                    ),
                ),
                Confirm::DefaultFm => (
                    "設為預設檔案管理員",
                    format!(
                        "FastFM 會寫入目前使用者的登錄檔（HKCU，不需要系統管理員權限），讓下列動作改用 FastFM 開啟：\n\
                         ・Win+E\n・開啟資料夾、磁碟機（例如雙擊桌面上的資料夾）\n\n\
                         寫入前會先備份原本的值到：\n{}\n\n\
                         隨時可以在設定按「還原成檔案總管」完全還原；另外也會產生一個不需要 FastFM 的還原檔：\n{}\n\n目前的 FastFM：{}{}",
                        crate::fmreg::backup_file().display(),
                        crate::fmreg::restore_script_file().display(),
                        crate::fmreg::exe_path().display(),
                        if crate::fmreg::current_is_stable() {
                            String::new()
                        } else {
                            format!(
                                "\n\n這個位置（例如桌面、下載）很容易被搬走或刪掉，之後開資料夾就會失敗。\n建議先安裝到：{}",
                                crate::fmreg::install_target().map(|p| p.display().to_string()).unwrap_or_default()
                            )
                        }
                    ),
                ),
            };
            // 永久刪除類的對話框：按鈕標示清楚、Enter 不會直接確認
            let dangerous = matches!(c, Confirm::Purge { .. } | Confirm::EmptyBin { .. });
            let yes_label = match c {
                Confirm::Purge { stage: 0, .. } | Confirm::EmptyBin { stage: 0 } => "繼續…",
                Confirm::Purge { .. } => "永久刪除",
                Confirm::EmptyBin { .. } => "清空",
                Confirm::DefaultFm if !crate::fmreg::current_is_stable() => "安裝並設為預設（建議）",
                Confirm::DefaultFm => "設為預設",
                Confirm::FmMissing { .. } => "改用這個 FastFM",
                _ => "確定 (Enter)",
            };
            let alt_label = match c {
                Confirm::DefaultFm if !crate::fmreg::current_is_stable() => Some("用目前位置"),
                Confirm::FmMissing { .. } => Some("還原成檔案總管"),
                _ => None,
            };
            let mut alt = false;
            let mut yes = false;
            let mut no = false;
            // 半透明遮罩，讓對話框更明顯
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("dim")));
            painter.rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha(60));
            egui::Window::new(title).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).order(egui::Order::Foreground).show(ctx, |ui| {
                ui.label(body);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let fill = if dangerous { Color32::from_rgb(196, 43, 28) } else { theme::accent(&self.s) };
                    let y = ui.add(egui::Button::new(egui::RichText::new(yes_label).color(Color32::WHITE)).fill(fill).min_size(Vec2::new(110.0, 30.0)));
                    rec(|| "confirm.yes".into(), y.rect);
                    if y.clicked() {
                        yes = true;
                    }
                    if let Some(l) = alt_label {
                        let a = ui.add(egui::Button::new(l).min_size(Vec2::new(110.0, 30.0)));
                        rec(|| "confirm.alt".into(), a.rect);
                        if a.clicked() {
                            alt = true;
                        }
                    }
                    let n = ui.add(egui::Button::new("取消 (Esc)").min_size(Vec2::new(90.0, 30.0)));
                    rec(|| "confirm.no".into(), n.rect);
                    if n.clicked() {
                        no = true;
                    }
                });
            });
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) && !dangerous && !matches!(self.confirm, Some(Confirm::DefaultFm) | Some(Confirm::FmMissing { .. })) {
                yes = true;
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                no = true;
            }
            if yes {
                match self.confirm.take().unwrap() {
                    Confirm::Trash { paths } => self.do_trash(paths, ctx),
                    Confirm::Rename => {
                        let dirs = self.rename_tool.apply();
                        self.status = self.rename_tool.msg.clone();
                        self.refresh_dirs(&dirs, ctx);
                    }
                    Confirm::Undo(r) => self.run_undo(r, ctx),
                    Confirm::Reset => {
                        let panes = std::mem::take(&mut self.s.panes);
                        self.s = Settings { panes, ..Settings::default() };
                        self.status = "已重設為預設值".into();
                    }
                    Confirm::Purge { items, stage: 0 } => self.confirm = Some(Confirm::Purge { items, stage: 1 }),
                    Confirm::Purge { items, .. } => self.do_purge(Some(items), ctx),
                    Confirm::EmptyBin { stage: 0 } => self.confirm = Some(Confirm::EmptyBin { stage: 1 }),
                    Confirm::EmptyBin { .. } => self.do_purge(None, ctx),
                    Confirm::DefaultFm if !crate::fmreg::current_is_stable() => self.set_default_fm_install(),
                    Confirm::DefaultFm => self.set_default_fm(true),
                    Confirm::FmMissing { .. } => self.set_default_fm(true),
                }
            } else if alt {
                match self.confirm.take().unwrap() {
                    Confirm::DefaultFm => self.set_default_fm(true),
                    Confirm::FmMissing { .. } => self.set_default_fm(false),
                    _ => {}
                }
            } else if no {
                self.confirm = None;
            }
        }
    }
}

fn fmt_eta(secs: f64) -> String {
    let s = secs.round() as u64;
    if s >= 3600 {
        format!("{} 小時 {} 分", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} 分 {} 秒", s / 60, s % 60)
    } else {
        format!("{} 秒", s.max(1))
    }
}

impl App {
    #[cfg(test)]
    pub fn job_running(&self) -> bool {
        self.job.is_some() || !self.jobs.is_empty()
    }
    #[cfg(test)]
    pub fn conflict_pending(&self) -> bool {
        self.conflict.is_some()
    }
    #[cfg(test)]
    pub fn preview(&self) -> &Preview {
        &self.preview
    }

    /// 目標已有同名項目：取代（舊的送回收筒）／略過／保留兩者，可全部套用
    fn conflict_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = &mut self.conflict else { return };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("dim2")));
        painter.rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha(60));
        let mut choice = None;
        let name = c.dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let info = |p: &std::path::Path| -> String {
            match std::fs::metadata(p) {
                Ok(m) => {
                    let t = m.modified().map(fastfm_core::util::unix_secs).unwrap_or(i64::MIN);
                    format!("{}・{}", if m.is_dir() { "資料夾".to_string() } else { format_size(m.len()) }, fastfm_core::util::format_time(t, self.tz))
                }
                Err(_) => String::new(),
            }
        };
        let (si, di) = (c.src_info.clone().unwrap_or_else(|| info(&c.src)), info(&c.dst));
        egui::Window::new("目的地已有同名項目").collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).order(egui::Order::Foreground).show(ctx, |ui| {
            ui.label(format!("「{}」已經存在於 {}", name, c.dst.parent().map(|p| p.display().to_string()).unwrap_or_default()));
            egui::Grid::new("cfgrid").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                ui.weak("要放入的");
                ui.label(si);
                ui.end_row();
                ui.weak("已存在的");
                ui.label(di);
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for (k, label, name) in [
                    (Conflict::Replace, "取代（舊的送回收筒）", "replace"),
                    (Conflict::Skip, "略過", "skip"),
                    (Conflict::KeepBoth, "保留兩者", "keepboth"),
                ] {
                    let r = ui.add(egui::Button::new(label).min_size(Vec2::new(90.0, 30.0)));
                    rec(|| format!("conflict.{}", name), r.rect);
                    if r.clicked() {
                        choice = Some(k);
                    }
                }
            });
            let r = ui.checkbox(&mut c.all, "其餘衝突全部套用相同選擇");
            rec(|| "conflict.all".into(), r.rect);
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            choice = Some(Conflict::Skip);
        }
        if let Some(k) = choice {
            let c = self.conflict.take().unwrap();
            self.log_actions.push(format!("conflict {:?} all={}", k, c.all));
            let _ = c.reply.send((k, c.all));
        }
    }
}

impl App {
    pub fn admin_pending(&self) -> bool {
        self.admin_ask.is_some()
    }

    /// 單一動作（重新命名、新增資料夾）遇到存取被拒
    fn ask_admin_direct(&mut self, ops: Vec<ElevOp>) {
        self.log_actions.push(format!("admin-ask {}", ops[0].verb()));
        self.admin_ask = Some(AdminAsk { ops, reply: None, all: false });
    }

    fn admin_dialog(&mut self, ctx: &egui::Context) {
        let Some(a) = &mut self.admin_ask else { return };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Middle, egui::Id::new("dim3")));
        painter.rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha(60));
        let mut choice = None;
        let in_job = a.reply.is_some();
        egui::Window::new(format!("{}  需要系統管理員權限", ph::SHIELD_WARNING)).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).order(egui::Order::Foreground).show(ctx, |ui| {
            ui.set_max_width(480.0);
            let main = a.ops.iter().find(|o| !matches!(o, ElevOp::Trash { .. })).unwrap_or(&a.ops[0]);
            ui.label(egui::RichText::new(format!("需要系統管理員權限才能{}", main.describe())).strong());
            if a.ops.len() > 1 {
                ui.weak(format!("（取代既有項目：舊的先送到資源回收筒，共 {} 個步驟）", a.ops.len()));
            }
            ui.add_space(4.0);
            ui.weak("按「繼續」會跳出 Windows 的「使用者帳戶控制」視窗詢問；FastFM 不會自動取得系統管理員權限。");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let shield = egui::RichText::new(format!("{}  繼續", ph::SHIELD)).color(Color32::from_rgb(40, 110, 210));
                let r = ui.add(egui::Button::new(shield).min_size(Vec2::new(100.0, 30.0)));
                rec(|| "admin.continue".into(), r.rect);
                if r.clicked() {
                    choice = Some(Denied::Elevate);
                }
                for (k, label, name) in [(Denied::Skip, "略過", "skip"), (Denied::Cancel, "取消", "cancel")] {
                    let r = ui.add(egui::Button::new(label).min_size(Vec2::new(80.0, 30.0)));
                    rec(|| format!("admin.{}", name), r.rect);
                    if r.clicked() {
                        choice = Some(k);
                    }
                }
            });
            if in_job {
                let r = ui.checkbox(&mut a.all, "對所有項目套用");
                rec(|| "admin.all".into(), r.rect);
            }
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            choice = Some(Denied::Cancel);
        }
        let Some(k) = choice else { return };
        let a = self.admin_ask.take().unwrap();
        self.log_actions.push(format!("admin {:?} all={}", k, a.all));
        if let Some(r) = a.reply {
            let _ = r.send((k, a.all));
            return;
        }
        match k {
            Denied::Elevate => {
                let elev = self.elevator.clone();
                let ops = a.ops;
                let verb = ops[0].verb();
                let refresh: Vec<PathBuf> = ops.iter().flat_map(|o| o.dirs()).collect();
                let select = match &ops[0] {
                    ElevOp::Rename { to, .. } => to.file_name().map(|n| n.to_string_lossy().into_owned()),
                    ElevOp::NewFolder { path } => path.file_name().map(|n| n.to_string_lossy().into_owned()),
                    _ => None,
                };
                self.start_op(format!("以系統管理員身分{}…", verb), ctx, move || {
                    let (ok, errs, uac) = run_elevated(&*elev, &ops);
                    let msg = match uac {
                        Some(u) => u,
                        None if ok > 0 && errs.is_empty() => format!("已以系統管理員身分{}", verb),
                        None => format!("以系統管理員身分{}失敗：{}", verb, errs.first().cloned().unwrap_or_default()),
                    };
                    OpDone { msg, refresh, trashed: vec![], select: if ok > 0 { select } else { None } }
                });
            }
            Denied::Skip => self.status = format!("已略過：{}需要系統管理員權限", a.ops[0].verb()),
            Denied::Cancel => self.status = format!("已取消{}", a.ops[0].verb()),
        }
    }
}

impl crate::pane::Tab {
    pub fn addr_first_set(&mut self) {
        self.set_addr_first();
    }
}

// ───────── 多視窗 ─────────
impl App {
    /// 記下視窗被用到的先後
    fn raise(&mut self, vid: u64) {
        self.z_counter += 1;
        let z = self.z_counter;
        if vid == 0 {
            self.root_z = z;
        } else if let Some(k) = self.win_index(vid) {
            self.wins[k].z = z;
        }
    }

    fn win_index(&self, vid: u64) -> Option<usize> {
        self.wins.iter().position(|w| w.vid == vid)
    }

    /// 把第 k 個子視窗的狀態和 App 目前的欄位互換（換兩次就還原）
    fn swap_win(&mut self, k: usize) {
        let w = &mut self.wins[k];
        std::mem::swap(&mut self.panes, &mut w.panes);
        std::mem::swap(&mut self.active, &mut w.active);
        std::mem::swap(&mut self.s.dual, &mut w.dual);
        std::mem::swap(&mut self.pane_rects, &mut w.pane_rects);
        std::mem::swap(&mut self.preview, &mut w.preview);
        std::mem::swap(&mut self.focus_search, &mut w.focus_search);
        std::mem::swap(&mut self.dragging_out, &mut w.dragging_out);
        std::mem::swap(&mut self.bin_refresh_at, &mut w.bin_refresh_at);
        std::mem::swap(&mut self.tab_switch, &mut w.tab_switch);
    }

    /// 記下視窗位置與大小（邏輯像素）；最小化時不記
    fn track_geom(&mut self, ctx: &egui::Context, vid: u64) {
        let zoom = ctx.zoom_factor();
        let (outer, inner, min) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect, i.viewport().minimized));
        let ok = |r: &Option<Rect>| r.map_or(true, |r| r.min.x.is_finite() && r.min.y.is_finite() && r.width().is_finite() && r.height().is_finite());
        if min == Some(true) || !ok(&outer) || !ok(&inner) {
            return;
        }
        let slot = if vid == 0 {
            &mut self.root_geom
        } else {
            match self.win_index(vid) {
                Some(k) => &mut self.wins[k].geom,
                None => return,
            }
        };
        if let Some(r) = outer {
            slot.pos = Some([r.min.x * zoom, r.min.y * zoom]);
        }
        if let Some(r) = inner {
            slot.size = Some([r.width() * zoom, r.height() * zoom]);
            slot.inner = Some([r.min.x * zoom, r.min.y * zoom]);
        }
    }

    /// 視窗內座標 → 螢幕座標（邏輯像素）
    fn global_pos(&self, ctx: &egui::Context, local: Pos2) -> Pos2 {
        let zoom = ctx.zoom_factor();
        let o = ctx.input(|i| i.viewport().inner_rect).map(|r| r.min).unwrap_or(Pos2::ZERO);
        Pos2::new((o.x + local.x) * zoom, (o.y + local.y) * zoom)
    }

    /// 關主視窗時，若還有其他視窗：主視窗接手其中一個的內容，程式繼續執行
    fn root_close(&mut self, ctx: &egui::Context) {
        if self.quitting || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let Some(k) = self.wins.iter().position(|w| !w.close) else { return };
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        self.swap_win(k);
        let g = self.wins[k].geom;
        self.wins[k].close = true;
        self.root_geom = g;
        let zoom = ctx.zoom_factor();
        if let Some(p) = g.pos {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(p[0] / zoom, p[1] / zoom)));
        }
        if let Some(sz) = g.size {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(sz[0] / zoom, sz[1] / zoom)));
        }
        self.log_actions.push("root-close-promote".into());
        crate::log("window: 主視窗關閉，改由另一個視窗接手");
    }

    fn child_viewport_id(vid: u64) -> egui::ViewportId {
        egui::ViewportId::from_hash_of(("fastfm-win", vid))
    }

    /// 畫其他視窗（測試環境沒有原生視窗：只保留狀態不畫）
    fn child_windows(&mut self, ctx: &egui::Context) {
        if ctx.embed_viewports() {
            return;
        }
        let zoom = ctx.zoom_factor();
        let title = window_title();
        for k in 0..self.wins.len() {
            if self.wins[k].close {
                continue;
            }
            let w = &self.wins[k];
            let vid = w.vid;
            let mut b = egui::ViewportBuilder::default().with_title(title.clone()).with_icon(app_icon()).with_min_inner_size([640.0, 400.0]).with_drag_and_drop(true);
            let sz = w.init.size.unwrap_or([1100.0, 700.0]);
            b = b.with_inner_size([sz[0] / zoom, sz[1] / zoom]);
            if let Some(p) = w.init.pos {
                b = b.with_position([p[0] / zoom, p[1] / zoom]);
            }
            ctx.show_viewport_immediate(Self::child_viewport_id(vid), b, |cctx, _class| {
                if cctx.input(|i| i.viewport().close_requested()) {
                    self.wins[k].close = true;
                    self.log_actions.push(format!("win-close {}", vid));
                    return;
                }
                self.track_geom(cctx, vid);
                self.render_child(k, cctx);
            });
        }
    }

    fn render_child(&mut self, k: usize, ctx: &egui::Context) {
        let vid = self.wins[k].vid;
        self.swap_win(k);
        self.cur_win = vid;
        crate::pane::CUR_WIN.store(vid, Ordering::Relaxed);
        self.window_ui(ctx);
        self.swap_win(k);
        self.cur_win = 0;
        crate::pane::CUR_WIN.store(0, Ordering::Relaxed);
    }

    fn apply_win_reqs(&mut self, ctx: &egui::Context) {
        let had_reqs = !self.win_reqs.is_empty();
        for r in std::mem::take(&mut self.win_reqs) {
            match r {
                WinReq::New { tab, at } => self.open_window(tab, at, ctx),
                WinReq::MoveTab { from, pane, idx, at } => self.move_tab_to_window(from, pane, idx, at, ctx),
                WinReq::QuitAll => {
                    // 所有視窗都存起來，下次開啟時還原
                    self.quitting = true;
                    self.maybe_save(true);
                    self.log_actions.push("quit-all".into());
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                }
            }
        }
        if self.wins.iter().any(|w| w.close) {
            self.wins.retain(|w| !w.close);
            if !had_reqs {
                self.status = if self.wins.is_empty() { "已關閉視窗".into() } else { format!("已關閉視窗（還有 {} 個）", self.wins.len() + 1) };
            }
        }
    }

    /// 其他 FastFM 程序轉過來的「開資料夾」請求（雙擊資料夾、Win+E）：各開一個新視窗並帶到最前面
    fn handle_open_requests(&mut self, ctx: &egui::Context) {
        if let Some(v) = self.focus_next.take() {
            let id = if v == 0 { egui::ViewportId::ROOT } else { Self::child_viewport_id(v) };
            ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        }
        for r in crate::ipc::take() {
            self.open_request(r, ctx);
        }
    }

    pub fn open_request(&mut self, r: crate::ipc::OpenReq, ctx: &egui::Context) {
        let path = r.left.unwrap_or_default();
        let mut tab = Tab::new(path, ctx, self.s.show_hidden, self.s.default_view);
        tab.pending_select = r.select;
        self.open_window(tab, None, ctx);
        self.focus_next = Some(self.next_vid - 1);
        if let Some(n) = r.note {
            self.status = n;
        }
        self.log_actions.push("ipc-open".into());
    }

    /// 開新視窗（at：放開分頁的螢幕位置，邏輯像素）
    fn open_window(&mut self, tab: Tab, at: Option<Pos2>, ctx: &egui::Context) {
        let vid = self.next_vid;
        self.next_vid += 1;
        let right = Tab::new(if cfg!(windows) { PathBuf::new() } else { home() }, ctx, self.s.show_hidden, self.s.default_view);
        let size = self.root_geom.size.map(|s| [s[0].min(1400.0), s[1].min(900.0)]).unwrap_or([1100.0, 700.0]);
        let pos = match at {
            // 分頁放開的位置大約落在新視窗的分頁列上
            Some(p) => Some([p.x - 120.0, p.y - 20.0]),
            None => {
                let n = self.wins.len() as f32 + 1.0;
                self.root_geom.pos.map(|p| [p[0] + 36.0 * n, p[1] + 36.0 * n])
            }
        };
        let geom = WinGeom { pos, size: Some(size), inner: None };
        self.wins.push(WinState::new(vid, [Pane::new(vec![tab], 0), Pane::new(vec![right], 0)], 0, false, geom));
        self.raise(vid);
        self.dlg_win = vid;
        self.status = format!("已開新視窗（共 {} 個）", self.wins.len() + 1);
        self.log_actions.push(format!("win-new {}", vid));
        crate::log(&format!("window: new {} at {:?}", vid, pos));
    }

    /// 找螢幕位置底下的 FastFM 視窗（不含 except）
    fn window_at(&self, at: Pos2, except: u64) -> Option<u64> {
        let hit = |g: &WinGeom| match (g.inner, g.size) {
            (Some(o), Some(s)) => at.x >= o[0] && at.y >= o[1] && at.x < o[0] + s[0] && at.y < o[1] + s[1],
            _ => false,
        };
        // 重疊時選最近用過（最上層）的視窗
        let mut best: Option<(u64, u64)> = None;
        if except != 0 && hit(&self.root_geom) {
            best = Some((self.root_z, 0));
        }
        for w in self.wins.iter().filter(|w| !w.close && w.vid != except && hit(&w.geom)) {
            if best.map_or(true, |(z, _)| w.z >= z) {
                best = Some((w.z, w.vid));
            }
        }
        best.map(|(_, v)| v)
    }

    /// 分頁拖到視窗外放開：併到底下的視窗，沒有就開新視窗
    fn move_tab_to_window(&mut self, from: u64, pane: usize, idx: usize, at: Pos2, ctx: &egui::Context) {
        let target = self.window_at(at, from);
        let src_k = if from == 0 { None } else { self.win_index(from) };
        if from != 0 && src_k.is_none() {
            return;
        }
        // 只剩一個分頁的子視窗可以整個併過去（視窗跟著關掉）；其他情況窗格至少留一個分頁
        let (lone, src_tabs) = match src_k {
            None => (false, self.panes[pane].tabs.len()),
            Some(k) => (self.wins[k].tab_count() == 1, self.wins[k].panes[pane].tabs.len()),
        };
        if src_tabs <= 1 && !(lone && target.is_some()) {
            self.status = if lone { "這個視窗只有一個分頁：拖到另一個視窗上才能合併".into() } else { "窗格至少要保留一個分頁".into() };
            return;
        }
        let tab = match src_k {
            None => self.panes[pane].take_tab(idx, false),
            Some(k) => self.wins[k].panes[pane].take_tab(idx, lone),
        };
        let Some(tab) = tab else { return };
        if lone {
            if let Some(k) = src_k {
                self.wins[k].close = true;
            }
        }
        match target {
            None => self.open_window(tab, Some(at), ctx),
            Some(t) => {
                let zoom = ctx.zoom_factor();
                let (panes, active, dual, rects, g) = if t == 0 {
                    (&mut self.panes, &mut self.active, self.s.dual, self.pane_rects, self.root_geom)
                } else {
                    let k = self.win_index(t).unwrap();
                    let w = &mut self.wins[k];
                    (&mut w.panes, &mut w.active, w.dual, w.pane_rects, w.geom)
                };
                let o = g.inner.unwrap_or([0.0, 0.0]);
                let local = Pos2::new((at.x - o[0]) / zoom, (at.y - o[1]) / zoom);
                let tp = if dual && rects[1].contains(local) { 1 } else if rects[0].contains(local) { 0 } else if dual { *active } else { 0 };
                let ti = if panes[tp].strip_rect.expand2(Vec2::new(0.0, 6.0)).contains(local) { panes[tp].insert_index(local.x) } else { panes[tp].tabs.len() };
                let ti = ti.min(panes[tp].tabs.len());
                panes[tp].tabs.insert(ti, tab);
                panes[tp].active = ti;
                *active = tp;
                let id = if t == 0 { egui::ViewportId::ROOT } else { Self::child_viewport_id(t) };
                ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
                self.raise(t);
                self.dlg_win = t;
                self.status = "已把分頁移到另一個視窗".into();
                self.log_actions.push(format!("tab-to-window {}", t));
            }
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.raw_hook(ctx, raw);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ui(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.maybe_save(true);
        self.idx.stop();
    }
}

fn index_cfg(s: &Settings, persist: bool) -> IndexCfg {
    IndexCfg {
        enabled: s.index_enabled && persist,
        lazy: s.index_lazy,
        roots: s.index_roots.iter().filter(|r| !r.trim().is_empty()).map(PathBuf::from).collect(),
        excludes: s.index_excludes.clone(),
        use_mft: s.index_mft,
        file: fastfm_core::fsindex::Index::default_file(),
    }
}

fn index_summary(st: &crate::idxsvc::Status, enabled: bool) -> String {
    use crate::idxsvc::fmt_n;
    if !enabled {
        return "搜尋索引：已關閉".into();
    }
    match &st.phase {
        Phase::Ready => format!("搜尋索引：{} 項・記憶體約 {}・檔案 {}", fmt_n(st.items as u64), format_size(st.mem as u64), format_size(st.file_size)),
        Phase::Idle => "搜尋索引：尚未載入（第一次搜尋時載入）".into(),
        Phase::Failed(e) => format!("搜尋索引失敗：{}", e),
        Phase::Off => "搜尋索引：已關閉".into(),
        _ => "搜尋索引：處理中…".into(),
    }
}

impl App {
    fn poll_index(&mut self, ctx: &egui::Context) {
        // 「需要時才載入」：第一次搜尋時開始
        if self.idx.cfg.enabled && self.idx.cfg.lazy && !self.idx.running() && !self.idx.is_ready() && self.panes.iter().any(|p| p.tabs.iter().any(|t| t.mode == Mode::Search)) {
            self.idx.start(ctx, false);
        }
        let want = IndexCfg { file: self.idx.cfg.file.clone(), roots: self.idx.cfg.roots.clone(), excludes: self.idx.cfg.excludes.clone(), ..index_cfg(&self.s, self.persist || self.idx_test) };
        if want != self.idx.cfg {
            self.idx.apply_cfg(want, ctx);
        }
        if self.idx.busy_text().is_some() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }

    /// 測試用：對指定資料夾啟用索引（索引檔放在 file）。
    #[cfg(test)]
    pub fn enable_index_for_test(&mut self, roots: Vec<PathBuf>, file: PathBuf, ctx: &egui::Context) {
        self.idx_test = true;
        self.s.index_enabled = true;
        self.s.index_lazy = false;
        self.s.index_roots = roots.iter().map(|r| r.display().to_string()).collect();
        let cfg = IndexCfg { enabled: true, lazy: false, roots, excludes: vec![], use_mft: false, file };
        self.idx.apply_cfg(cfg, ctx);
        if !self.idx.running() {
            self.idx.start(ctx, false);
        }
    }

    fn index_settings_ui(&mut self, ui: &mut egui::Ui, h: &dyn Fn(&mut egui::Ui, &str)) {
        use crate::idxsvc::fmt_n;
        h(ui, "全磁碟檔名索引");
        let r = ui.checkbox(&mut self.s.index_enabled, "建立並使用搜尋索引（像 Everything 一樣即時搜尋檔名）");
        rec(|| "settings.index_enabled".into(), r.rect);
        let st = self.idx.status();
        let line = match self.idx.busy_text() {
            Some(b) => b,
            None => index_summary(&st, self.idx.cfg.enabled),
        };
        let r = ui.label(line);
        rec(|| "settings.index_status".into(), r.rect);
        if matches!(st.phase, Phase::Ready) {
            ui.weak(format!("來源：{}；監看：{}；上次耗時 {} ms", st.how, if st.watching.is_empty() { "—" } else { &st.watching }, fmt_n(st.last_ms)));
        }
        let r = ui.checkbox(&mut self.s.index_lazy, "需要時才載入（第一次搜尋時才讀入記憶體，平常更省記憶體）");
        rec(|| "settings.index_lazy".into(), r.rect);
        ui.horizontal(|ui| {
            let r = ui.add_enabled(self.idx.cfg.enabled, egui::Button::new(format!("{}  立即重建", ph::ARROWS_CLOCKWISE)));
            rec(|| "settings.index_rebuild".into(), r.rect);
            if r.clicked() {
                self.idx.rebuild(ui.ctx());
            }
            let r = ui.button(format!("{}  刪除索引檔", ph::TRASH));
            rec(|| "settings.index_delete".into(), r.rect);
            if r.clicked() {
                self.idx.delete_file();
                self.status = "已刪除索引檔".into();
            }
        });
        ui.weak(format!("索引檔：{}", self.idx.cfg.file.display()));
        h(ui, "範圍");
        if self.idx_drives.is_empty() {
            self.idx_drives = crate::idxsvc::fixed_drives();
        }
        let (roots, excl) = self.idx_draft.get_or_insert_with(|| (self.s.index_roots.clone(), self.s.index_excludes.join("\n")));
        ui.label("要建立索引的磁碟或資料夾（都不勾＝所有固定磁碟）：");
        let mut items: Vec<String> = self.idx_drives.iter().map(|d| d.display().to_string()).collect();
        for r in roots.iter() {
            if !items.iter().any(|k| k.eq_ignore_ascii_case(r)) {
                items.push(r.clone());
            }
        }
        ui.horizontal_wrapped(|ui| {
            for k in &items {
                let k = k.clone();
                let mut on = roots.iter().any(|r| r.eq_ignore_ascii_case(&k));
                let r = ui.checkbox(&mut on, &k);
                rec(|| format!("settings.index_drive.{}", k), r.rect);
                if r.changed() {
                    if on {
                        roots.push(k.clone());
                    } else {
                        roots.retain(|r| !r.eq_ignore_ascii_case(&k));
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            let id = egui::Id::new("idx_add_folder");
            let mut txt: String = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
            let r = ui.add(egui::TextEdit::singleline(&mut txt).desired_width(320.0).hint_text("加入資料夾，例如 D:\\Projects"));
            rec(|| "settings.index_add_text".into(), r.rect);
            let b = ui.add_enabled(!txt.trim().is_empty(), egui::Button::new("加入"));
            rec(|| "settings.index_add".into(), b.rect);
            if b.clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !txt.trim().is_empty()) {
                let t = txt.trim().trim_matches('"').to_string();
                if std::path::Path::new(&t).is_dir() && !roots.iter().any(|r| r.eq_ignore_ascii_case(&t)) {
                    roots.push(t);
                }
                txt.clear();
            }
            ui.data_mut(|d| d.insert_temp(id, txt));
        });
        ui.label("排除的資料夾（一行一個）：");
        let r = ui.add(egui::TextEdit::multiline(excl).desired_rows(3).desired_width(f32::INFINITY).hint_text("例如 C:\\Windows\\WinSxS"));
        rec(|| "settings.index_excludes".into(), r.rect);
        let new_ex: Vec<String> = excl.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        let dirty = *roots != self.s.index_roots || new_ex != self.s.index_excludes;
        let r = ui.add_enabled(dirty, egui::Button::new("套用並重建索引"));
        rec(|| "settings.index_apply".into(), r.rect);
        if r.clicked() {
            self.s.index_roots = roots.clone();
            self.s.index_excludes = new_ex;
            let cfg = IndexCfg { roots: self.s.index_roots.iter().map(PathBuf::from).collect(), excludes: self.s.index_excludes.clone(), ..self.idx.cfg.clone() };
            self.idx.apply_cfg(cfg, ui.ctx());
            self.idx_draft = None;
        }
        h(ui, "NTFS 主檔案表（進階）");
        let elevated = crate::idxsvc::is_elevated();
        let r = ui.checkbox(&mut self.s.index_mft, "以系統管理員執行時，用 NTFS 主檔案表（MFT）建立索引並用 USN Journal 更新");
        rec(|| "settings.index_mft".into(), r.rect);
        ui.weak("MFT 列舉通常幾秒內就能搜尋全部檔名（大小與日期隨後在背景補齊），USN Journal 不會漏掉變動。這需要系統管理員權限：FastFM 不會自動要求提權，請自行用「以系統管理員身分執行」開啟才會生效；一般權限時改用資料夾監看（ReadDirectoryChangesW）。");
        ui.label(if elevated { "目前：已是系統管理員，這個選項會生效。" } else { "目前：一般權限（此選項暫不生效）。" });
        h(ui, "說明");
        ui.label("索引就緒後，在「本機」或任何資料夾搜尋都先用索引（只找該資料夾底下），邊打字邊出結果；索引還沒好時改用直接掃描。內容搜尋與大小、日期、類型篩選也會用索引列出候選檔案。");
    }
}

#[cfg(test)]
#[path = "mouse_tests.rs"]
mod mouse_tests;

#[cfg(test)]
mod icon_tests {
    #[test]
    fn app_icon_is_decoded_and_shared() {
        let a = super::app_icon();
        assert_eq!((a.width, a.height), (48, 48));
        assert_eq!(a.rgba.len(), 48 * 48 * 4);
        // 圓角外透明、底是純黑、F 是白色
        assert_eq!(a.rgba[3], 0);
        let px = |x: usize, y: usize| &a.rgba[(y * 48 + x) * 4..(y * 48 + x) * 4 + 4];
        assert_eq!(px(4, 24), &[0, 0, 0, 255]);
        assert!((0..48).any(|y| (0..48).any(|x| px(x, y)[0] > 240 && px(x, y)[1] > 230 && px(x, y)[3] == 255)), "要有白色的 F");
        assert!(std::sync::Arc::ptr_eq(&a, &super::app_icon()), "所有視窗用同一份");
        // exe 內嵌的 .ico 存在且含 16／32／256
        let ico = include_bytes!("../assets/fastfm.ico");
        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
        let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        let sizes: Vec<u8> = (0..n).map(|i| ico[6 + i * 16]).collect();
        for s in [16u8, 32, 48, 0] {
            assert!(sizes.contains(&s), "{:?}", sizes);
        }
    }
}

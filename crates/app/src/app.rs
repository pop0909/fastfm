use crate::pane::{Action, Mode, Pane, Tab};
use crate::platform;
use crate::preview::Preview;
use crate::tools::{DupesTool, IndexJob, RenameTool, SpaceTool, ToolReq};
use crate::Args;
use eframe::egui::{self, Color32, Key, Modifiers};
use fastfm_core::fsops;
use fastfm_core::index::FileIndex;
use fastfm_core::util::format_size;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

enum Confirm {
    Trash { paths: Vec<PathBuf>, from_dupes: bool },
    Rename,
}

struct OpDone {
    msg: String,
    refresh: Vec<PathBuf>,
    trashed: Vec<PathBuf>,
    select: Option<String>,
}

struct SingleRename {
    path: PathBuf,
    text: String,
    first: bool,
}

pub struct App {
    panes: [Pane; 2],
    active: usize,
    dual: bool,
    show_preview: bool,
    show_hidden: bool,
    preview: Preview,
    clip: Option<(Vec<PathBuf>, bool)>,
    confirm: Option<Confirm>,
    single_rename: Option<SingleRename>,
    rename_tool: RenameTool,
    dupes: DupesTool,
    space: SpaceTool,
    index: Option<Arc<FileIndex>>,
    index_job: IndexJob,
    ops_rx: Option<mpsc::Receiver<OpDone>>,
    busy: Option<String>,
    status: String,
    focus_search: Option<usize>,
    focus_addr: Option<usize>,
    show_help: bool,
    args: Args,
    frame_no: u64,
    startup_pending: bool,
    mem_text: String,
    mem_at: Instant,
    exit_at: Option<Instant>,
    split: f32,
    ctrl_v_was_down: bool,
    tab_switch: bool,
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Args) -> App {
        let ctx = &cc.egui_ctx;
        let left = args.left.clone().unwrap_or_else(home);
        let right = args.right.clone().unwrap_or_else(|| if cfg!(windows) { PathBuf::new() } else { home() });
        let mut lt = Tab::new(left, ctx, false);
        lt.pending_select = args.select.clone();
        let rt = Tab::new(right, ctx, false);
        App {
            panes: [Pane { tabs: vec![lt], active: 0 }, Pane { tabs: vec![rt], active: 0 }],
            active: 0,
            dual: !args.single,
            show_preview: true,
            show_hidden: false,
            preview: Preview::default(),
            clip: None,
            confirm: None,
            single_rename: None,
            rename_tool: RenameTool::default(),
            dupes: DupesTool::default(),
            space: SpaceTool::default(),
            index: None,
            index_job: IndexJob::default(),
            ops_rx: None,
            busy: None,
            status: String::new(),
            focus_search: None,
            focus_addr: None,
            show_help: false,
            startup_pending: args.search.is_some() || args.tool.is_some() || args.exit_after_list,
            args,
            frame_no: 0,
            mem_text: String::new(),
            mem_at: Instant::now() - Duration::from_secs(10),
            exit_at: None,
            split: 0.5,
            ctrl_v_was_down: false,
            tab_switch: false,
        }
    }

    fn tab(&mut self) -> &mut Tab {
        let a = self.active;
        self.panes[a].tab()
    }

    fn startup(&mut self, ctx: &egui::Context) {
        if !self.startup_pending || self.panes[0].tab_ref().loading {
            return;
        }
        self.startup_pending = false;
        let left = self.panes[0].tab_ref().path.clone();
        if let Some(q) = self.args.search.clone() {
            let t = self.panes[0].tab();
            t.search_text = q;
            t.start_search(ctx, None);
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
                let t = self.panes[0].tab_ref();
                let paths: Vec<PathBuf> = t.view.iter().map(|&i| t.entries[i as usize].path.to_path_buf()).filter(|p| p.is_file()).take(200).collect();
                self.rename_tool.open_with(paths);
                if self.args.autorun {
                    self.rename_tool.rule.find = "IMG_".into();
                    self.rename_tool.rule.replace = String::new();
                    self.rename_tool.rule.template = "旅行_{n}_{name}{ext}".into();
                    self.rename_tool.rule.pad = 3;
                }
            }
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

    fn current_dir(&self) -> Option<PathBuf> {
        let t = self.panes[self.active].tab_ref();
        if t.mode == Mode::Dir && !platform::is_root_view(&t.path) {
            Some(t.path.clone())
        } else {
            None
        }
    }

    fn paste(&mut self, ctx: &egui::Context) {
        // 先看系統剪貼簿（可貼上從檔案總管複製的檔案），沒有再用內部剪貼簿
        let sys = platform::get_clipboard_files();
        let Some((srcs, cut)) = sys.or_else(|| self.clip.clone()) else {
            self.status = "剪貼簿是空的".into();
            return;
        };
        crate::log(&format!("paste {} items cut={}", srcs.len(), cut));
        let Some(dest) = self.current_dir() else {
            self.status = "請先進入要貼上的資料夾".into();
            return;
        };
        if cut {
            self.clip = None;
        }
        let n = srcs.len();
        self.start_op(format!("{} {} 個項目…", if cut { "移動" } else { "複製" }, n), ctx, move || {
            let mut errs = vec![];
            let mut refresh = vec![dest.clone()];
            let mut first = None;
            for s in &srcs {
                let r = if cut { fsops::move_into(s, &dest) } else { fsops::copy_into(s, &dest) };
                match r {
                    Ok(p) => {
                        if first.is_none() {
                            first = p.file_name().map(|x| x.to_string_lossy().into_owned());
                        }
                        if cut {
                            if let Some(pp) = s.parent() {
                                refresh.push(pp.to_path_buf());
                            }
                        }
                    }
                    Err(e) => errs.push(e),
                }
            }
            OpDone {
                msg: if errs.is_empty() {
                    format!("已貼上（{}）{} 個項目到 {}", if cut { "移動" } else { "複製" }, n, dest.display())
                } else {
                    format!("完成，但有 {} 個失敗：{}", errs.len(), errs[0])
                },
                refresh,
                trashed: vec![],
                select: first,
            }
        });
    }

    fn do_trash(&mut self, paths: Vec<PathBuf>, from_dupes: bool, ctx: &egui::Context) {
        let n = paths.len();
        let _ = from_dupes;
        self.start_op(format!("移到資源回收筒 {} 個項目…", n), ctx, move || {
            let mut refresh: Vec<PathBuf> = paths.iter().filter_map(|p| p.parent().map(|x| x.to_path_buf())).collect();
            refresh.sort();
            refresh.dedup();
            match fsops::trash_many(&paths) {
                Ok(()) => OpDone { msg: format!("已將 {} 個項目移到資源回收筒", n), refresh, trashed: paths, select: None },
                Err(e) => OpDone { msg: format!("送資源回收筒失敗（未刪除任何檔案）：{}", e), refresh, trashed: vec![], select: None },
            }
        });
    }

    fn handle_action(&mut self, pi: usize, a: Action, ctx: &egui::Context) {
        match a {
            Action::Activate => self.active = pi,
            Action::OpenFile(p) => {
                if let Err(e) = platform::open_default(&p) {
                    self.status = e;
                }
            }
            Action::Copy | Action::Cut => {
                let cut = matches!(a, Action::Cut);
                let sel = self.panes[pi].tab_ref().selected_paths();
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
            Action::Paste => self.paste(ctx),
            Action::Trash => {
                let sel = self.panes[pi].tab_ref().selected_paths();
                if !sel.is_empty() {
                    self.confirm = Some(Confirm::Trash { paths: sel, from_dupes: false });
                }
            }
            Action::Rename => self.begin_rename(),
            Action::BatchRename => {
                let sel = self.panes[pi].tab_ref().selected_paths();
                if !sel.is_empty() {
                    self.rename_tool.open_with(sel);
                }
            }
            Action::NewFolder => {
                if let Some(d) = self.current_dir() {
                    match fsops::new_folder(&d) {
                        Ok(p) => {
                            let t = self.tab();
                            t.pending_select = p.file_name().map(|x| x.to_string_lossy().into_owned());
                            t.reload(ctx);
                            self.single_rename = Some(SingleRename { text: "新資料夾".into(), path: p, first: true });
                        }
                        Err(e) => self.status = e,
                    }
                }
            }
            Action::CopyPath => {
                let sel = self.panes[pi].tab_ref().selected_paths();
                let txt: Vec<String> = sel.iter().map(|p| p.display().to_string()).collect();
                ctx.copy_text(txt.join("\r\n"));
                self.status = "已複製路徑".into();
            }
            Action::Reveal(p) => {
                let _ = platform::reveal(&p);
            }
            Action::OpenInOtherPane(p) => {
                let other = if self.dual { 1 - pi } else { pi };
                self.panes[other].tab().navigate(p, ctx);
                self.active = other;
            }
        }
    }

    fn begin_rename(&mut self) {
        let sel = self.tab().selected_paths();
        if sel.len() == 1 {
            let name = sel[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.single_rename = Some(SingleRename { path: sel[0].clone(), text: name, first: true });
        } else if sel.len() > 1 {
            self.rename_tool.open_with(sel);
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<(usize, Action)>) {
        let pi = self.active;
        let chord = platform::ctrl_v_down();
        let chord_edge = chord && !self.ctrl_v_was_down;
        self.ctrl_v_was_down = chord;
        // 對話框優先
        if self.confirm.is_some() || self.single_rename.is_some() {
            return;
        }
        let c = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if c(Modifiers::COMMAND, Key::T) {
            let p = self.panes[pi].tab_ref().path.clone();
            let sh = self.show_hidden;
            self.panes[pi].new_tab(p, ctx, sh);
        }
        if c(Modifiers::COMMAND, Key::W) {
            let a = self.panes[pi].active;
            self.panes[pi].close_tab(a);
        }
        if c(Modifiers::COMMAND, Key::F) {
            self.focus_search = Some(pi);
        }
        if c(Modifiers::COMMAND, Key::L) {
            self.focus_addr = Some(pi);
        }
        if c(Modifiers::NONE, Key::F3) {
            self.show_preview = !self.show_preview;
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        if c(Modifiers::COMMAND | Modifiers::SHIFT, Key::Tab) {
            let p = &mut self.panes[pi];
            p.active = (p.active + p.tabs.len() - 1) % p.tabs.len();
        } else if c(Modifiers::COMMAND, Key::Tab) {
            let p = &mut self.panes[pi];
            p.active = (p.active + 1) % p.tabs.len();
        }
        if std::mem::take(&mut self.tab_switch) && self.dual {
            self.active = 1 - self.active;
            // 切過去的窗格沒有游標時，選第一個項目
            let t = self.panes[self.active].tab();
            if t.cursor.is_none() && !t.view.is_empty() {
                t.cursor = Some(0);
                t.selected.insert(t.view[0]);
            }
        }
        if c(Modifiers::COMMAND | Modifiers::SHIFT, Key::N) {
            actions.push((pi, Action::NewFolder));
        }
        if c(Modifiers::NONE, Key::F2) {
            actions.push((pi, Action::Rename));
        }
        if c(Modifiers::NONE, Key::Delete) {
            actions.push((pi, Action::Trash));
        }
        // Ctrl+C/X/V 在 egui 中是 Copy/Cut/Paste 事件
        let evs: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        let mut pasted = false;
        for e in evs {
            match e {
                egui::Event::Copy => actions.push((pi, Action::Copy)),
                egui::Event::Cut => actions.push((pi, Action::Cut)),
                egui::Event::Paste(_) | egui::Event::Key { key: Key::V, pressed: true, modifiers: Modifiers { ctrl: true, .. }, .. } => {
                    pasted = true;
                }
                _ => {}
            }
        }
        if chord_edge {
            pasted = true;
        }
        if pasted {
            actions.push((pi, Action::Paste));
        }
        let mut acts = vec![];
        self.panes[pi].tab().handle_nav_keys(ctx, &mut acts);
        actions.extend(acts.into_iter().map(|a| (pi, a)));
    }

    fn update_mem(&mut self) {
        if self.mem_at.elapsed() > Duration::from_secs(1) {
            self.mem_at = Instant::now();
            if let Some((ws, pr)) = platform::memory() {
                self.mem_text = if pr > 0 {
                    format!("記憶體 {}（私有 {}）", format_size(ws), format_size(pr))
                } else {
                    format!("記憶體 {}", format_size(ws))
                };
            }
        }
    }
}

/// 窗格版面：單欄或左右雙欄（可拖曳分隔線）。
/// 重點：兩個子 Ui 必須用不同的 id_salt，否則兩邊的 widget 自動 id 會相同，
/// egui 以 id 對應矩形，左窗格的點擊會被右窗格同 id 的矩形取代而失效。
#[allow(clippy::too_many_arguments)]
pub fn layout_panes(
    ui: &mut egui::Ui,
    panes: &mut [Pane; 2],
    split: &mut f32,
    active: usize,
    dual: bool,
    focus_search: &mut Option<usize>,
    focus_addr: &mut Option<usize>,
    index: &Option<Arc<FileIndex>>,
    sh: bool,
    actions: &mut Vec<(usize, Action)>,
) {
    if !dual {
        pane_ui(ui, &mut panes[0], 0, true, false, focus_search, focus_addr, index, sh, actions);
        return;
    }
    let rect = ui.max_rect();
    let gap = 8.0;
    let x = rect.left() + (rect.width() * *split).round();
    let lrect = egui::Rect::from_min_max(rect.min, egui::pos2(x - gap / 2.0, rect.bottom()));
    let rrect = egui::Rect::from_min_max(egui::pos2(x + gap / 2.0, rect.top()), rect.max);
    let srect = egui::Rect::from_min_max(egui::pos2(x - gap / 2.0, rect.top()), egui::pos2(x + gap / 2.0, rect.bottom()));
    let sresp = ui.interact(srect, egui::Id::new("splitter"), egui::Sense::drag());
    if sresp.dragged() {
        if let Some(pos) = sresp.interact_pointer_pos() {
            *split = ((pos.x - rect.left()) / rect.width()).clamp(0.2, 0.8);
        }
    }
    if sresp.hovered() || sresp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    ui.painter().vline(x, rect.y_range(), ui.visuals().widgets.noninteractive.bg_stroke);
    for (pi, r) in [(0usize, lrect), (1usize, rrect)] {
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", pi)).max_rect(r).layout(egui::Layout::top_down(egui::Align::LEFT)));
        child.set_clip_rect(r.intersect(ui.clip_rect()));
        pane_ui(&mut child, &mut panes[pi], pi, active == pi, dual, focus_search, focus_addr, index, sh, actions);
    }
}

#[allow(clippy::too_many_arguments)]
fn pane_ui(
    ui: &mut egui::Ui,
    pane: &mut Pane,
    pi: usize,
    is_active: bool,
    dual: bool,
    focus_search: &mut Option<usize>,
    focus_addr: &mut Option<usize>,
    index: &Option<Arc<FileIndex>>,
    show_hidden: bool,
    actions: &mut Vec<(usize, Action)>,
) {
    let ctx = ui.ctx().clone();
    let full = ui.max_rect();
    // 分頁列
    ui.horizontal(|ui| {
        let mut close = None;
        let mut activate = None;
        for (i, t) in pane.tabs.iter().enumerate() {
            let mut title = t.title();
            if title.chars().count() > 22 {
                title = title.chars().take(20).collect::<String>() + "…";
            }
            let r = ui.selectable_label(i == pane.active, title);
            if r.clicked() {
                activate = Some(i);
            }
            if r.middle_clicked() {
                close = Some(i);
            }
            if pane.tabs.len() > 1 && ui.small_button("×").on_hover_text("關閉分頁 (Ctrl+W)").clicked() {
                close = Some(i);
            }
        }
        if ui.small_button("＋").on_hover_text("新分頁 (Ctrl+T)").clicked() {
            let p = pane.tab_ref().path.clone();
            pane.new_tab(p, &ctx, show_hidden);
            actions.push((pi, Action::Activate));
        }
        if let Some(i) = activate {
            pane.active = i;
            actions.push((pi, Action::Activate));
        }
        if let Some(i) = close {
            pane.close_tab(i);
        }
    });
    let tab = pane.tab();
    tab.show_hidden = show_hidden;
    // 工具列
    ui.horizontal(|ui| {
        if ui.add_enabled(!tab.back.is_empty(), egui::Button::new("⬅")).on_hover_text("上一頁 (Alt+←)").clicked() {
            tab.go_back(&ctx);
        }
        if ui.add_enabled(!tab.fwd.is_empty(), egui::Button::new("➡")).on_hover_text("下一頁 (Alt+→)").clicked() {
            tab.go_fwd(&ctx);
        }
        if ui.button("⬆").on_hover_text("上一層 (Backspace)").clicked() {
            tab.go_up(&ctx);
        }
        if ui.button("⟳").on_hover_text("重新整理 (F5)").clicked() {
            tab.reload(&ctx);
        }
        let addr_id = egui::Id::new(("addr", pi));
        let search_w = 170.0;
        let addr_w = (ui.available_width() - search_w - 3.0 * ui.spacing().item_spacing.x - 36.0).max(60.0);
        let r = ui.add(egui::TextEdit::singleline(&mut tab.addr).id(addr_id).desired_width(addr_w).hint_text("輸入路徑後按 Enter"));
        if *focus_addr == Some(pi) {
            r.request_focus();
            *focus_addr = None;
        }
        if r.gained_focus() {
            actions.push((pi, Action::Activate));
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let s = tab.addr.trim().trim_matches('"').to_string();
            let p = PathBuf::from(&s);
            if s.is_empty() || s == "本機" {
                tab.navigate(PathBuf::new(), &ctx);
            } else if p.is_dir() {
                tab.navigate(p, &ctx);
            } else if p.is_file() {
                if let Some(parent) = p.parent() {
                    tab.navigate(parent.to_path_buf(), &ctx);
                    tab.pending_select = p.file_name().map(|n| n.to_string_lossy().into_owned());
                }
            } else {
                tab.status = format!("找不到路徑：{}", s);
            }
        }
        let sid = egui::Id::new(("search", pi));
        let sr = ui.add(egui::TextEdit::singleline(&mut tab.search_text).id(sid).desired_width(search_w).hint_text("🔍 搜尋子資料夾 (Ctrl+F)"));
        if *focus_search == Some(pi) {
            sr.request_focus();
            *focus_search = None;
        }
        if sr.gained_focus() {
            actions.push((pi, Action::Activate));
        }
        if sr.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !tab.search_text.trim().is_empty() {
            tab.start_search(&ctx, index.clone());
        }
        ui.menu_button("⚙", |ui| {
            ui.checkbox(&mut tab.search_regex, "正規表示式");
            let has_idx = index.as_ref().map(|i| tab.path.starts_with(&i.root)).unwrap_or(false);
            ui.add_enabled(has_idx, egui::Checkbox::new(&mut tab.use_index, "使用索引（更快）"));
            if !has_idx {
                ui.weak("（工具 → 建立索引 後可用）");
            }
            ui.weak("支援 * ? 萬用字元，例：*.mp4");
        });
    });
    // 篩選＋搜尋模式提示
    ui.horizontal(|ui| {
        if tab.mode == Mode::Search {
            ui.label(format!("在「{}」中搜尋", tab.search_root.display()));
            if ui.small_button("✖ 結束搜尋").clicked() {
                tab.go_back(&ctx);
            }
        }
        let fr = ui.add(egui::TextEdit::singleline(&mut tab.filter).desired_width(160.0).hint_text("篩選目前清單…"));
        if fr.changed() {
            tab.rebuild_view();
        }
        if tab.loading {
            ui.spinner();
        }
    });
    let mut acts = vec![];
    tab.list_ui(ui, pi, &mut acts);
    actions.extend(acts.into_iter().map(|a| (pi, a)));
    if dual && is_active {
        ui.painter().rect_stroke(full.shrink(1.0), 4.0, egui::Stroke::new(1.5_f32, ui.visuals().selection.stroke.color), egui::StrokeKind::Inside);
    }
}

impl eframe::App for App {
    /// 在 egui 處理焦點之前攔截 Tab：沒有文字框焦點時用來切換左右窗格，
    /// 不讓 egui 把焦點移到按鈕上（否則 Enter 會按到按鈕）。
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if ctx.wants_keyboard_input() || self.confirm.is_some() || self.single_rename.is_some() {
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

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame_no += 1;
        // 非文字框的焦點（按鈕等）一律放掉，讓方向鍵/Enter 操作清單
        let no_windows = self.confirm.is_none() && self.single_rename.is_none() && !self.rename_tool.open && !self.dupes.open && !self.space.open;
        if no_windows && !ctx.wants_keyboard_input() {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        // 1. 背景工作
        for p in &mut self.panes {
            for t in &mut p.tabs {
                t.poll();
            }
        }
        self.preview.poll(ctx);
        self.dupes.poll();
        self.space.poll();
        if let Some(rx) = &self.ops_rx {
            if let Ok(done) = rx.try_recv() {
                self.ops_rx = None;
                self.busy = None;
                self.status = done.msg;
                if !done.trashed.is_empty() {
                    self.dupes.remove_trashed(&done.trashed);
                }
                for pi in 0..2 {
                    if let Some(s) = &done.select {
                        let t = self.panes[pi].tab();
                        if done.refresh.first() == Some(&t.path) {
                            t.pending_select = Some(s.clone());
                        }
                    }
                    self.panes[pi].refresh_dirs(&done.refresh, ctx);
                }
            }
        }
        if let Some(rx) = &self.index_job.rx {
            if let Ok(r) = rx.try_recv() {
                self.index_job.rx = None;
                match r {
                    Ok(i) => {
                        self.status = format!(
                            "索引完成：{} 項，{:.1} 秒，佔記憶體約 {}（已存到 {}）",
                            i.len(),
                            i.built_in.as_secs_f64(),
                            format_size(i.memory_bytes() as u64),
                            FileIndex::default_file(&i.root).display()
                        );
                        crate::log(&format!("index entries={} ms={:.0}", i.len(), i.built_in.as_secs_f64() * 1000.0));
                        self.index = Some(Arc::new(i));
                        for p in &mut self.panes {
                            for t in &mut p.tabs {
                                t.use_index = true;
                            }
                        }
                    }
                    Err(e) => self.status = format!("索引失敗：{}", e),
                }
            } else {
                self.busy = Some(format!("建立索引中… {} 項", self.index_job.counter.load(Ordering::Relaxed)));
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        self.startup(ctx);
        if let Some(t) = self.exit_at {
            let lt = self.panes[0].tab_ref();
            if Instant::now() >= t && !lt.loading {
                if let Some((ws, pr)) = platform::memory() {
                    crate::log(&format!("mem_at_exit ws={} private={}", ws, pr));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if self.args.exit_after_list && self.args.search.is_some() && self.exit_at.is_none() && !self.startup_pending {
            let lt = self.panes[0].tab_ref();
            if lt.mode == Mode::Search && !lt.loading {
                self.exit_at = Some(Instant::now() + Duration::from_millis(800));
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }

        // 2. 快捷鍵
        let mut actions: Vec<(usize, Action)> = vec![];
        self.handle_keys(ctx, &mut actions);
        self.update_mem();

        // 3. 選單
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                let pi = self.active;
                ui.menu_button("檔案", |ui| {
                    if ui.button("新分頁\tCtrl+T").clicked() {
                        let p = self.panes[pi].tab_ref().path.clone();
                        let sh = self.show_hidden;
                        self.panes[pi].new_tab(p, ctx, sh);
                        ui.close_menu();
                    }
                    if ui.button("關閉分頁\tCtrl+W").clicked() {
                        let a = self.panes[pi].active;
                        self.panes[pi].close_tab(a);
                        ui.close_menu();
                    }
                    if ui.button("新資料夾\tCtrl+Shift+N").clicked() {
                        actions.push((pi, Action::NewFolder));
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("結束").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button("編輯", |ui| {
                    for (l, a) in [
                        ("複製\tCtrl+C", Action::Copy),
                        ("剪下\tCtrl+X", Action::Cut),
                        ("貼上\tCtrl+V", Action::Paste),
                        ("重新命名\tF2", Action::Rename),
                        ("移到資源回收筒\tDel", Action::Trash),
                        ("複製路徑", Action::CopyPath),
                    ] {
                        if ui.button(l).clicked() {
                            actions.push((pi, a));
                            ui.close_menu();
                        }
                    }
                    if ui.button("全選\tCtrl+A").clicked() {
                        self.panes[pi].tab().select_all();
                        ui.close_menu();
                    }
                });
                ui.menu_button("檢視", |ui| {
                    ui.checkbox(&mut self.dual, "雙視窗");
                    ui.checkbox(&mut self.show_preview, "預覽面板\tF3");
                    if ui.checkbox(&mut self.show_hidden, "顯示隱藏檔").changed() {
                        for p in &mut self.panes {
                            for t in &mut p.tabs {
                                t.show_hidden = self.show_hidden;
                                t.rebuild_view();
                            }
                        }
                    }
                    ui.separator();
                    egui::widgets::global_theme_preference_buttons(ui);
                });
                ui.menu_button("工具", |ui| {
                    if ui.button("搜尋\tCtrl+F").clicked() {
                        self.focus_search = Some(pi);
                        ui.close_menu();
                    }
                    if ui.button("批次改名…").clicked() {
                        actions.push((pi, Action::BatchRename));
                        ui.close_menu();
                    }
                    if ui.button("重複檔檢查…").clicked() {
                        if self.dupes.root.is_empty() || !self.dupes.running() {
                            self.dupes.root = self.current_dir().map(|p| p.display().to_string()).unwrap_or_default();
                        }
                        self.dupes.open = true;
                        ui.close_menu();
                    }
                    if ui.button("資料夾空間分析…").clicked() {
                        if !self.space.running() {
                            self.space.root = self.current_dir().map(|p| p.display().to_string()).unwrap_or_default();
                        }
                        self.space.open = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    let running = self.index_job.rx.is_some();
                    if ui.add_enabled(!running, egui::Button::new("為目前資料夾建立搜尋索引")).clicked() {
                        if let Some(d) = self.current_dir() {
                            self.index_job.start(&d, ctx);
                        }
                        ui.close_menu();
                    }
                    if ui.add_enabled(!running, egui::Button::new("載入目前資料夾的已存索引")).clicked() {
                        if let Some(d) = self.current_dir() {
                            match FileIndex::load(&FileIndex::default_file(&d)) {
                                Ok(i) => {
                                    self.status = format!("已載入索引：{} 項", i.len());
                                    self.index = Some(Arc::new(i));
                                }
                                Err(e) => self.status = format!("沒有可用的索引：{}", e),
                            }
                        }
                        ui.close_menu();
                    }
                    if running && ui.button("取消建立索引").clicked() {
                        self.index_job.cancel.store(true, Ordering::Relaxed);
                        ui.close_menu();
                    }
                    if let Some(i) = &self.index {
                        ui.weak(format!("目前索引：{}（{} 項）", i.root.display(), i.len()));
                    }
                });
                ui.menu_button("說明", |ui| {
                    if ui.button("快捷鍵").clicked() {
                        self.show_help = true;
                        ui.close_menu();
                    }
                });
            });
        });

        // 4. 狀態列
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let t = self.panes[self.active].tab_ref();
                ui.label(&t.status);
                if !t.selected.is_empty() {
                    let sz: u64 = t.selected.iter().map(|&i| t.entries[i as usize].size).sum();
                    ui.separator();
                    ui.label(format!("已選取 {} 項（{}）", t.selected.len(), format_size(sz)));
                }
                if let Some(b) = &self.busy {
                    ui.separator();
                    ui.spinner();
                    ui.label(b);
                }
                if !self.status.is_empty() {
                    ui.separator();
                    ui.label(&self.status);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(&self.mem_text);
                    if let Some((p, cut)) = &self.clip {
                        ui.weak(format!("剪貼簿：{} 項（{}）", p.len(), if *cut { "剪下" } else { "複製" }));
                    }
                });
            });
        });

        // 5. 預覽
        if self.show_preview {
            egui::SidePanel::right("preview").resizable(true).default_width(380.0).min_width(220.0).show(ctx, |ui| {
                self.preview.ui(ui);
            });
        }
        if let Some(p) = self.preview.open_request.take() {
            if let Err(e) = platform::open_default(&p) {
                self.status = e;
            }
        }

        // 6. 窗格
        let index = self.index.clone();
        let (dual, active, sh) = (self.dual, self.active, self.show_hidden);
        if !dual {
            self.active = 0;
        }
        let split = &mut self.split;
        let panes = &mut self.panes;
        let (fs, fa) = (&mut self.focus_search, &mut self.focus_addr);
        egui::CentralPanel::default().show(ctx, |ui| {
            layout_panes(ui, panes, split, active, dual, fs, fa, &index, sh, &mut actions);
        });

        for (pi, a) in actions {
            self.handle_action(pi, a, ctx);
        }

        // 7. 對話框與工具視窗
        let mut reqs: Vec<ToolReq> = vec![];
        if self.rename_tool.open {
            let mut open = true;
            egui::Window::new("批次改名").open(&mut open).default_size([720.0, 520.0]).show(ctx, |ui| self.rename_tool.ui(ui, &mut reqs));
            self.rename_tool.open &= open;
        }
        if self.dupes.open {
            let mut open = true;
            egui::Window::new("重複檔檢查").open(&mut open).default_size([820.0, 560.0]).show(ctx, |ui| self.dupes.ui(ui, &mut reqs));
            self.dupes.open &= open;
        }
        if self.space.open {
            let mut open = true;
            egui::Window::new("資料夾空間分析").open(&mut open).default_size([820.0, 560.0]).show(ctx, |ui| self.space.ui(ui, &mut reqs));
            self.space.open &= open;
        }
        for r in reqs {
            match r {
                ToolReq::ConfirmTrash(p) => self.confirm = Some(Confirm::Trash { paths: p, from_dupes: true }),
                ToolReq::ConfirmRename => self.confirm = Some(Confirm::Rename),
                ToolReq::Refresh(dirs) => {
                    for p in &mut self.panes {
                        p.refresh_dirs(&dirs, ctx);
                    }
                }
                ToolReq::Navigate(p) => {
                    let a = self.active;
                    self.panes[a].tab().navigate(p, ctx);
                }
            }
        }
        self.dialogs(ctx);
        if self.show_help {
            let mut open = true;
            egui::Window::new("快捷鍵").open(&mut open).resizable(false).show(ctx, |ui| {
                egui::Grid::new("keys").num_columns(2).show(ui, |ui| {
                    for (k, d) in [
                        ("Ctrl+T / Ctrl+W", "新分頁／關閉分頁"),
                        ("Ctrl+Tab", "切換分頁"),
                        ("Tab", "切換左右窗格"),
                        ("Ctrl+F", "搜尋（Enter 開始）"),
                        ("Ctrl+L", "網址列"),
                        ("F2", "重新命名（多選＝批次改名）"),
                        ("Del", "移到資源回收筒（會先確認）"),
                        ("Ctrl+C / X / V", "複製／剪下／貼上"),
                        ("Ctrl+A", "全選"),
                        ("Ctrl+Shift+N", "新資料夾"),
                        ("Enter / Backspace", "開啟／上一層"),
                        ("Alt+← / Alt+→", "上一頁／下一頁"),
                        ("F3", "預覽面板"),
                        ("F5", "重新整理"),
                        ("Esc", "取消讀取或清除選取"),
                    ] {
                        ui.strong(k);
                        ui.label(d);
                        ui.end_row();
                    }
                });
            });
            self.show_help &= open;
        }

        // 8. 預覽目標
        if self.show_preview {
            let t = self.panes[self.active].tab_ref();
            let target = t.cursor_entry().filter(|_| !platform::is_root_view(&t.path) || t.mode == Mode::Search).map(|e| (e.path.to_path_buf(), e.is_dir));
            self.preview.set_target(target, ctx);
        }
        let _ = Color32::WHITE;
    }
}

impl App {
    fn dialogs(&mut self, ctx: &egui::Context) {
        // 確認對話框
        if let Some(c) = &self.confirm {
            let (title, body) = match c {
                Confirm::Trash { paths, .. } => {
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
            };
            let mut yes = false;
            let mut no = false;
            egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).order(egui::Order::Foreground).show(ctx, |ui| {
                ui.label(body);
                ui.horizontal(|ui| {
                    if ui.button("確定 (Enter)").clicked() {
                        yes = true;
                    }
                    if ui.button("取消 (Esc)").clicked() {
                        no = true;
                    }
                });
            });
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                yes = true;
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                no = true;
            }
            if yes {
                match self.confirm.take().unwrap() {
                    Confirm::Trash { paths, from_dupes } => self.do_trash(paths, from_dupes, ctx),
                    Confirm::Rename => {
                        let dirs = self.rename_tool.apply();
                        self.status = self.rename_tool.msg.clone();
                        for p in &mut self.panes {
                            p.refresh_dirs(&dirs, ctx);
                        }
                    }
                }
            } else if no {
                self.confirm = None;
            }
        }
        // 單一改名
        if let Some(sr) = &mut self.single_rename {
            let mut done: Option<bool> = None;
            egui::Window::new("重新命名").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, -80.0]).order(egui::Order::Foreground).show(ctx, |ui| {
                let id = egui::Id::new("single_rename");
                let out = egui::TextEdit::singleline(&mut sr.text).id(id).desired_width(360.0).show(ui);
                if sr.first {
                    sr.first = false;
                    let stem_len = match sr.text.rfind('.') {
                        Some(i) if i > 0 && !sr.path.is_dir() => sr.text[..i].chars().count(),
                        _ => sr.text.chars().count(),
                    };
                    let mut st = out.state.clone();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(stem_len))));
                    st.store(ui.ctx(), id);
                    out.response.request_focus();
                }
                if out.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    done = Some(true);
                }
                ui.horizontal(|ui| {
                    if ui.button("確定").clicked() {
                        done = Some(true);
                    }
                    if ui.button("取消").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
            match done {
                Some(true) => {
                    let sr = self.single_rename.take().unwrap();
                    match fsops::rename_one(&sr.path, sr.text.trim()) {
                        Ok(np) => {
                            let dir = np.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                            for pi in 0..2 {
                                let t = self.panes[pi].tab();
                                if t.path == dir {
                                    t.pending_select = Some(sr.text.trim().to_string());
                                }
                                self.panes[pi].refresh_dirs(&[dir.clone()], ctx);
                            }
                            self.status = format!("已重新命名為「{}」", sr.text.trim());
                        }
                        Err(e) => self.status = format!("重新命名失敗：{}", e),
                    }
                }
                Some(false) => self.single_rename = None,
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod mouse_tests {
    //! 手動餵 RawInput（PointerMoved / PointerButton）驗證滑鼠點擊確實能點到按鈕、清單與分頁。
    use super::*;
    use egui::{Event, PointerButton, Pos2, RawInput, Rect};

    struct H {
        ctx: egui::Context,
        panes: [Pane; 2],
        split: f32,
        t: f64,
        fs: Option<usize>,
        fa: Option<usize>,
        actions: Vec<(usize, Action)>,
    }

    impl H {
        fn new(dir: &std::path::Path) -> H {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            let mk = |c: &egui::Context| Pane { tabs: vec![Tab::new(dir.to_path_buf(), c, false)], active: 0 };
            let mut h = H { panes: [mk(&ctx), mk(&ctx)], ctx, split: 0.5, t: 0.0, fs: None, fa: None, actions: vec![] };
            for _ in 0..200 {
                h.frame(vec![]);
                if h.panes.iter().all(|p| !p.tabs[0].loading) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            h.frame(vec![]);
            h
        }
        fn frame(&mut self, events: Vec<Event>) {
            self.t += 0.05;
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 600.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            let (panes, split, fs, fa, actions) = (&mut self.panes, &mut self.split, &mut self.fs, &mut self.fa, &mut self.actions);
            let _ = self.ctx.run(raw, |ctx| {
                for p in panes.iter_mut() {
                    for t in &mut p.tabs {
                        t.poll();
                    }
                }
                egui::CentralPanel::default().show(ctx, |ui| layout_panes(ui, panes, split, 0, true, fs, fa, &None, false, actions));
            });
            // 和 App::update 一樣處理動作（至少 Activate）
            self.actions.clear();
        }
        fn click(&mut self, x: f32, y: f32) {
            let pos = Pos2::new(x, y);
            let m = egui::Modifiers::NONE;
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: m }]);
            self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: m }]);
            self.frame(vec![]);
        }
    }

    fn data() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for n in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(d.path().join(n), "x").unwrap();
        }
        d
    }

    #[test]
    fn click_selects_rows_in_both_panes() {
        let d = data();
        let mut h = H::new(d.path());
        assert_eq!(h.panes[0].tabs[0].view.len(), 4);
        for pi in 0..2 {
            let cx = if pi == 0 { 150.0 } else { 650.0 };
            let mut hit = false;
            for y in (60..400).step_by(4) {
                h.click(cx, y as f32);
                if h.panes[pi].tabs[0].cursor.is_some() {
                    hit = true;
                    break;
                }
            }
            assert!(hit, "窗格 {} 的清單點擊完全沒有選到任何項目", pi);
            assert_eq!(h.panes[pi].tabs[0].selected.len(), 1);
        }
    }

    #[test]
    fn click_plus_button_adds_tab_in_both_panes() {
        let d = data();
        let mut h = H::new(d.path());
        for pi in 0..2 {
            let (x0, x1) = if pi == 0 { (0, 480) } else { (500, 1000) };
            let mut hit = false;
            'o: for y in (2..40).step_by(3) {
                for x in (x0..x1).step_by(5) {
                    h.click(x as f32, y as f32);
                    if h.panes[pi].tabs.len() == 2 {
                        hit = true;
                        break 'o;
                    }
                }
            }
            assert!(hit, "窗格 {} 的「＋」分頁按鈕點不到", pi);
        }
    }

    #[test]
    fn click_sort_header_toggles_in_both_panes() {
        let d = data();
        let mut h = H::new(d.path());
        for pi in 0..2 {
            let (x0, x1) = if pi == 0 { (0, 480) } else { (500, 1000) };
            let before = h.panes[pi].tabs[0].desc;
            let mut hit = false;
            'o: for y in (40..110).step_by(3) {
                for x in (x0..x1).step_by(20) {
                    h.click(x as f32, y as f32);
                    if h.panes[pi].tabs[0].desc != before {
                        hit = true;
                        break 'o;
                    }
                }
            }
            assert!(hit, "窗格 {} 的排序標題點不到", pi);
        }
    }
}

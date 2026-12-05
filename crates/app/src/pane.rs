//! 窗格與分頁：背景列舉、虛擬化清單（只畫看得到的列）、搜尋結果串流。
use crate::platform;
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Ui, Vec2};
use fastfm_core::index::FileIndex;
use fastfm_core::listing::{list_dir_stream, sorted_indices, Entry, ListMsg, SortKey};
use fastfm_core::search::{search_stream, Matcher, SearchQuery, SearchStats};
use fastfm_core::util::{format_size, format_time};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub const ROW_H: f32 = 22.0;

pub enum Msg {
    List(ListMsg),
    Found(Vec<Entry>),
    SearchDone(Result<SearchStats, String>),
}

#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Dir,
    Search,
}

/// 窗格回報給 App 的動作
pub enum Action {
    Activate,
    OpenFile(PathBuf),
    Copy,
    Cut,
    Paste,
    Trash,
    Rename,
    BatchRename,
    NewFolder,
    CopyPath,
    Reveal(PathBuf),
    OpenInOtherPane(PathBuf),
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
    pub status: String,
    pub search_text: String,
    pub search_regex: bool,
    pub use_index: bool,
    pub mode: Mode,
    pub search_root: PathBuf,
    t0: Instant,
    pub pending_select: Option<String>,
    scroll_set: Option<f32>,
    scroll_offset: f32,
    view_h: f32,
    pub last_list_ms: Option<(usize, f64, f64)>,
    pub error: Option<String>,
}

impl Tab {
    pub fn new(path: PathBuf, ctx: &egui::Context, show_hidden: bool) -> Tab {
        let mut t = Tab {
            addr: path.display().to_string(),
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
            status: String::new(),
            search_text: String::new(),
            search_regex: false,
            use_index: false,
            mode: Mode::Dir,
            search_root: PathBuf::new(),
            t0: Instant::now(),
            pending_select: None,
            scroll_set: None,
            scroll_offset: 0.0,
            view_h: 400.0,
            last_list_ms: None,
            error: None,
        };
        t.load(ctx);
        t
    }

    pub fn title(&self) -> String {
        if self.mode == Mode::Search {
            return format!("🔍 {}", self.search_text);
        }
        if platform::is_root_view(&self.path) {
            return "本機".into();
        }
        match self.path.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => self.path.display().to_string(),
        }
    }

    pub fn navigate(&mut self, p: PathBuf, ctx: &egui::Context) {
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
            let cur = std::mem::replace(&mut self.path, p);
            self.pending_select = cur.file_name().map(|n| n.to_string_lossy().into_owned());
            self.fwd.push(cur);
            self.mode = Mode::Dir;
            self.load(ctx);
        }
    }
    pub fn go_fwd(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.fwd.pop() {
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
        let up = match self.path.parent() {
            Some(p) => p.to_path_buf(),
            None if cfg!(windows) && !platform::is_root_view(&self.path) => PathBuf::new(),
            None => return,
        };
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.path.display().to_string());
        self.navigate(up, ctx);
        self.pending_select = Some(name);
    }

    pub fn reload(&mut self, ctx: &egui::Context) {
        if self.mode == Mode::Dir {
            // 重新整理時保留游標所在項目
            if self.pending_select.is_none() {
                self.pending_select = self.cursor_entry().map(|e| e.name().into_owned());
            }
            self.load(ctx);
        }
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
        self.t0 = Instant::now();
    }

    pub fn load(&mut self, ctx: &egui::Context) {
        self.reset();
        self.addr = self.path.display().to_string();
        if platform::is_root_view(&self.path) {
            self.entries = platform::drives()
                .into_iter()
                .map(|p| Entry { path: p.into_boxed_path(), is_dir: true, size: 0, modified: i64::MIN, hidden: false })
                .collect();
            self.loading = false;
            self.view_dirty = true;
            self.status = format!("{} 個磁碟", self.entries.len());
            return;
        }
        self.loading = true;
        self.status = "讀取中…".into();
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

    pub fn start_search(&mut self, ctx: &egui::Context, index: Option<Arc<FileIndex>>) {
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
        if platform::is_root_view(&root) {
            self.status = "請先進入一個磁碟或資料夾再搜尋".into();
            return;
        }
        if self.mode == Mode::Dir {
            self.back.push(self.path.clone());
            self.fwd.clear();
        }
        self.reset();
        self.mode = Mode::Search;
        self.search_root = root.clone();
        self.loading = true;
        self.status = "搜尋中…".into();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let c = self.cancel.clone();
        let ctx2 = ctx.clone();
        let idx = index.filter(|i| self.use_index && root.starts_with(&i.root));
        std::thread::spawn(move || {
            if let Some(idx) = idx {
                let t0 = Instant::now();
                let m = Matcher::new(&q).unwrap();
                let hits = idx.search(&m, 200_000);
                let hits: Vec<PathBuf> = hits.into_iter().filter(|p| p.starts_with(&root)).collect();
                use rayon::prelude::*;
                let ents: Vec<Entry> = hits.into_par_iter().filter_map(Entry::from_path).collect();
                let n = ents.len() as u64;
                let _ = tx.send(Msg::Found(ents));
                let _ = tx.send(Msg::SearchDone(Ok(SearchStats { scanned: idx.len() as u64, matched: n, elapsed: t0.elapsed() })));
            } else {
                let tx2 = std::sync::Mutex::new(tx.clone());
                let ctx3 = ctx2.clone();
                let r = search_stream(&root, &q, &c, 500_000, &move |b| {
                    let _ = tx2.lock().unwrap().send(Msg::Found(b));
                    ctx3.request_repaint();
                });
                let _ = tx.send(Msg::SearchDone(r));
            }
            ctx2.request_repaint();
        });
    }

    /// 處理背景訊息，回傳是否有變化。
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
                        if self.mode == Mode::Search {
                            self.status = format!("搜尋中… 已找到 {} 項", self.entries.len());
                        } else {
                            self.status = format!("讀取中… {} 項", self.entries.len());
                        }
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
                            "{} 項（列舉 {:.0} ms，含排序共 {:.0} ms）{}",
                            self.entries.len(),
                            elapsed.as_secs_f64() * 1000.0,
                            total,
                            if errors > 0 { format!("，{} 項無法讀取", errors) } else { String::new() }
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
                    Msg::SearchDone(r) => {
                        done = true;
                        self.loading = false;
                        self.rebuild_view();
                        match r {
                            Ok(s) => {
                                self.status = format!(
                                    "找到 {} 項（掃描 {} 項，{:.0} ms）",
                                    s.matched,
                                    s.scanned,
                                    s.elapsed.as_secs_f64() * 1000.0
                                );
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
        // 讀取中最多每 150ms 重新排序一次；完成時立即排序
        if self.view_dirty && (!self.loading || self.last_sort.elapsed() > Duration::from_millis(150)) {
            self.rebuild_view();
            changed = true;
        }
        changed
    }

    pub fn rebuild_view(&mut self) {
        let cur = self.cursor.and_then(|c| self.view.get(c).copied());
        self.view = sorted_indices(&self.entries, self.sort, self.desc, &self.filter, self.show_hidden || self.mode == Mode::Search);
        self.view_dirty = false;
        self.last_sort = Instant::now();
        self.cursor = cur.and_then(|ci| self.view.iter().position(|&v| v == ci));
        if !self.loading {
            if let Some(name) = self.pending_select.take() {
                if let Some(pos) = self.view.iter().position(|&i| self.entries[i as usize].name() == name.as_str()) {
                    self.set_cursor(pos, false, false);
                }
            }
        }
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor.and_then(|c| self.view.get(c)).map(|&i| &self.entries[i as usize])
    }

    /// 選取的路徑；沒有選取時用游標所在項目。
    pub fn selected_paths(&self) -> Vec<PathBuf> {
        if self.selected.is_empty() {
            return self.cursor_entry().map(|e| vec![e.path.to_path_buf()]).unwrap_or_default();
        }
        // 依顯示順序
        self.view.iter().filter(|i| self.selected.contains(i)).map(|&i| self.entries[i as usize].path.to_path_buf()).collect()
    }

    fn set_cursor(&mut self, pos: usize, ctrl: bool, shift: bool) {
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
        // 捲動讓游標可見
        let y = pos as f32 * ROW_H;
        if y < self.scroll_offset {
            self.scroll_set = Some(y);
        } else if y + ROW_H > self.scroll_offset + self.view_h {
            self.scroll_set = Some(y + ROW_H - self.view_h);
        }
    }

    pub fn select_all(&mut self) {
        self.selected = self.view.iter().copied().collect();
    }

    /// 鍵盤導覽（只在作用中窗格、沒有文字框取得焦點時呼叫）
    pub fn handle_nav_keys(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let n = self.view.len();
        let page = ((self.view_h / ROW_H) as usize).max(1);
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
            let ctrl = mods.command;
            match k {
                Key::ArrowDown if n > 0 && !mods.alt => self.set_cursor(cur.map(|c| c + 1).unwrap_or(0), false, shift),
                Key::ArrowUp if n > 0 && !mods.alt => self.set_cursor(cur.map(|c| c.saturating_sub(1)).unwrap_or(0), false, shift),
                Key::PageDown if n > 0 => self.set_cursor(cur.map(|c| c + page).unwrap_or(0), false, shift),
                Key::PageUp if n > 0 => self.set_cursor(cur.map(|c| c.saturating_sub(page)).unwrap_or(0), false, shift),
                Key::Home if n > 0 => self.set_cursor(0, false, shift),
                Key::End if n > 0 => self.set_cursor(n - 1, false, shift),
                Key::Space if ctrl && cur.is_some() => self.set_cursor(cur.unwrap(), true, false),
                Key::Enter => {
                    if let Some(e) = self.cursor_entry() {
                        let (p, d) = (e.path.to_path_buf(), e.is_dir);
                        if d {
                            self.navigate(p, ctx);
                        } else {
                            actions.push(Action::OpenFile(p));
                        }
                    }
                }
                Key::Backspace => self.go_up(ctx),
                Key::ArrowLeft if mods.alt => self.go_back(ctx),
                Key::ArrowRight if mods.alt => self.go_fwd(ctx),
                Key::ArrowUp if mods.alt => self.go_up(ctx),
                Key::A if ctrl => self.select_all(),
                Key::F5 => self.reload(ctx),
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

    /// 清單本體（虛擬化）
    pub fn list_ui(&mut self, ui: &mut Ui, pane_id: usize, actions: &mut Vec<Action>) {
        let search = self.mode == Mode::Search;
        let full_w = ui.available_width();
        let (w_size, w_time) = (80.0, 124.0);
        // 搜尋模式不顯示類型欄，名稱與所在資料夾各占一半
        let w_kind = if search { 0.0 } else { 64.0 };
        let rest = (full_w - w_size - w_time - w_kind - 16.0).max(120.0);
        let (w_name, w_dir) = if search { (rest * 0.5, rest * 0.5) } else { (rest, 0.0) };
        // 標題列：點擊排序
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let mut hdr = |ui: &mut Ui, label: &str, key: Option<SortKey>, w: f32| {
                let arrow = match key {
                    Some(k) if k == self.sort => if self.desc { " ▼" } else { " ▲" },
                    _ => "",
                };
                let r = ui.add_sized([w, 20.0], egui::Button::new(format!("{}{}", label, arrow)).frame(false));
                if let Some(k) = key {
                    if r.clicked() {
                        if self.sort == k {
                            self.desc = !self.desc;
                        } else {
                            self.sort = k;
                            self.desc = false;
                        }
                        self.view_dirty = true;
                    }
                }
            };
            hdr(ui, "名稱", Some(SortKey::Name), w_name);
            if search {
                hdr(ui, "所在資料夾", None, w_dir);
            }
            if !search {
                hdr(ui, "類型", Some(SortKey::Kind), w_kind);
            }
            hdr(ui, "大小", Some(SortKey::Size), w_size);
            hdr(ui, "修改日期", Some(SortKey::Modified), w_time);
        });
        ui.separator();
        if let Some(e) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, format!("無法開啟此資料夾：{}", e));
        }
        // 背景互動區必須「先」登記：egui 以登記順序決定誰在上層，晚登記的在最上面。
        // 若放在清單之後，這個覆蓋整個清單的 Sense::click 會搶走所有列的點擊（滑鼠完全點不到項目）。
        let bg_rect = ui.available_rect_before_wrap();
        let rest = ui.interact(bg_rect, ui.id().with(("bg", pane_id)), Sense::click());
        let n = self.view.len();
        let tz = local_offset_secs();
        // show_rows 的列高會加上 item_spacing，設 0 讓列高正好是 ROW_H（捲動定位才準）
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut sa = egui::ScrollArea::vertical().id_salt(("list", pane_id)).auto_shrink([false, false]);
        if let Some(y) = self.scroll_set.take() {
            sa = sa.vertical_scroll_offset(y);
        }
        let font = FontId::proportional(14.0);
        let small = FontId::proportional(13.0);
        let mut clicked: Option<(usize, Modifiers, bool)> = None;
        let mut ctx_menu_target: Option<usize> = None;
        let out = sa.show_rows(ui, ROW_H, n, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let text_col = ui.visuals().text_color();
            let weak = ui.visuals().weak_text_color();
            let sel_bg = ui.visuals().selection.bg_fill;
            let hover_bg = ui.visuals().widgets.hovered.weak_bg_fill;
            for pos in range {
                let id = self.view[pos];
                let e = &self.entries[id as usize];
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let painter = ui.painter();
                if self.selected.contains(&id) {
                    painter.rect_filled(rect, 2.0, sel_bg);
                } else if resp.hovered() {
                    painter.rect_filled(rect, 2.0, hover_bg);
                }
                if self.cursor == Some(pos) {
                    painter.rect_stroke(rect.shrink(0.5), 2.0, egui::Stroke::new(1.0_f32, weak), egui::StrokeKind::Inside);
                }
                let y = rect.center().y;
                let mut x = rect.left() + 4.0;
                let icon = if e.is_dir { "📁" } else { file_icon(&e.extension_lower()) };
                let col_rect = |x0: f32, w: f32| Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x0 + w - 6.0, rect.bottom()));
                let p = painter.with_clip_rect(col_rect(x, w_name));
                p.text(egui::pos2(x, y), Align2::LEFT_CENTER, icon, font.clone(), if e.is_dir { Color32::from_rgb(230, 190, 80) } else { weak });
                let name_col = if e.hidden { weak } else { text_col };
                p.text(egui::pos2(x + 22.0, y), Align2::LEFT_CENTER, e.name(), font.clone(), name_col);
                x += w_name;
                if search {
                    let p = painter.with_clip_rect(col_rect(x, w_dir));
                    let parent = e.path.parent().map(|pp| {
                        pp.strip_prefix(&self.search_root).map(|r| r.display().to_string()).unwrap_or_else(|_| pp.display().to_string())
                    });
                    p.text(egui::pos2(x, y), Align2::LEFT_CENTER, parent.unwrap_or_default(), small.clone(), weak);
                    x += w_dir;
                }
                if !search {
                    let p = painter.with_clip_rect(col_rect(x, w_kind));
                    let kind = if e.is_dir { "資料夾".to_string() } else { e.extension_lower().to_uppercase() };
                    p.text(egui::pos2(x, y), Align2::LEFT_CENTER, kind, small.clone(), weak);
                    x += w_kind;
                }
                if !e.is_dir {
                    painter.text(egui::pos2(x + w_size - 10.0, y), Align2::RIGHT_CENTER, format_size(e.size), small.clone(), weak);
                }
                x += w_size;
                let p = painter.with_clip_rect(col_rect(x, w_time));
                p.text(egui::pos2(x + 4.0, y), Align2::LEFT_CENTER, format_time(e.modified, tz), small.clone(), weak);

                if resp.double_clicked() {
                    clicked = Some((pos, Modifiers::NONE, true));
                } else if resp.clicked() {
                    clicked = Some((pos, ui.input(|i| i.modifiers), false));
                } else if resp.secondary_clicked() {
                    ctx_menu_target = Some(pos);
                }
                resp.context_menu(|ui| {
                    row_menu(ui, e, search, actions);
                });
            }
        });
        self.scroll_offset = out.state.offset.y;
        self.view_h = out.inner_rect.height();
        if let Some(pos) = ctx_menu_target {
            actions.push(Action::Activate);
            if !self.selected.contains(&self.view[pos]) {
                self.set_cursor(pos, false, false);
            } else {
                self.cursor = Some(pos);
            }
        }
        if let Some((pos, m, dbl)) = clicked {
            actions.push(Action::Activate);
            if dbl {
                let e = &self.entries[self.view[pos] as usize];
                let (p, d) = (e.path.to_path_buf(), e.is_dir);
                if d {
                    self.navigate(p, ui.ctx());
                } else {
                    actions.push(Action::OpenFile(p));
                }
            } else {
                self.set_cursor(pos, m.command, m.shift);
            }
        }
        // 空白處點擊或右鍵（背景互動區已在清單之前登記，見上方 bg_rect）
        if rest.clicked() {
            actions.push(Action::Activate);
        }
        rest.context_menu(|ui| {
            if ui.button("貼上\tCtrl+V").clicked() {
                actions.push(Action::Paste);
                ui.close_menu();
            }
            if ui.button("新資料夾\tCtrl+Shift+N").clicked() {
                actions.push(Action::NewFolder);
                ui.close_menu();
            }
        });
        if n == 0 && !self.loading && self.error.is_none() {
            ui.painter().text(
                out.inner_rect.center_top() + Vec2::new(0.0, 40.0),
                Align2::CENTER_CENTER,
                if search { "沒有符合的項目" } else { "此資料夾是空的" },
                FontId::proportional(14.0),
                ui.visuals().weak_text_color(),
            );
        }
    }
}

fn row_menu(ui: &mut Ui, e: &Entry, search: bool, actions: &mut Vec<Action>) {
    let p = e.path.to_path_buf();
    let mut item = |ui: &mut Ui, label: &str, a: Action| {
        if ui.button(label).clicked() {
            actions.push(a);
            ui.close_menu();
        }
    };
    if !e.is_dir {
        item(ui, "開啟", Action::OpenFile(p.clone()));
    } else {
        item(ui, "在另一個窗格開啟", Action::OpenInOtherPane(p.clone()));
    }
    if search {
        item(ui, "開啟所在資料夾", Action::OpenInOtherPane(p.parent().map(|x| x.to_path_buf()).unwrap_or_default()));
    }
    ui.separator();
    item(ui, "複製\tCtrl+C", Action::Copy);
    item(ui, "剪下\tCtrl+X", Action::Cut);
    item(ui, "貼上\tCtrl+V", Action::Paste);
    ui.separator();
    item(ui, "重新命名\tF2", Action::Rename);
    item(ui, "批次改名…", Action::BatchRename);
    item(ui, "移到資源回收筒\tDel", Action::Trash);
    ui.separator();
    item(ui, "複製路徑", Action::CopyPath);
    item(ui, "在檔案總管中顯示", Action::Reveal(p));
}

pub fn file_icon(ext: &str) -> &'static str {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tif" | "tiff" | "heic" => "🖼",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "flv" | "m4v" | "ts" | "mpg" | "mpeg" | "3gp" => "🎞",
        "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "wma" => "🎵",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" => "📦",
        "exe" | "msi" | "bat" | "cmd" | "ps1" => "⚙",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" => "📄",
        _ => "🗋",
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

pub struct Pane {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Pane {
    pub fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
    pub fn tab_ref(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn new_tab(&mut self, path: PathBuf, ctx: &egui::Context, show_hidden: bool) {
        self.tabs.push(Tab::new(path, ctx, show_hidden));
        self.active = self.tabs.len() - 1;
    }
    pub fn close_tab(&mut self, i: usize) {
        if self.tabs.len() > 1 {
            self.tabs.remove(i);
            if self.active >= self.tabs.len() || self.active > i {
                self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
            }
        }
    }
    pub fn refresh_dirs(&mut self, dirs: &[PathBuf], ctx: &egui::Context) {
        for t in &mut self.tabs {
            if t.mode == Mode::Dir && dirs.iter().any(|d| d == &t.path) {
                t.reload(ctx);
            }
        }
    }
}


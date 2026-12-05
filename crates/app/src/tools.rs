//! 工具視窗：批次改名、重複檔檢查、空間分析、索引。
use eframe::egui::{self, Align2, Color32, FontId, Sense, Vec2};
use fastfm_core::dupes::{find_duplicates, DupGroup, DupProgress};
use fastfm_core::index::FileIndex;
use fastfm_core::rename::{self, PlanItem, RenameRule, UndoLog};
use fastfm_core::space::{analyze, SpaceProgress, SpaceTree};
use fastfm_core::util::format_size;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// 工具回報給 App 的請求
pub enum ToolReq {
    /// 需要確認後送回收筒
    ConfirmTrash(Vec<PathBuf>),
    /// 需要確認後套用改名
    ConfirmRename,
    Refresh(Vec<PathBuf>),
    Navigate(PathBuf),
}

// ───────────────────────── 批次改名 ─────────────────────────
#[derive(Default)]
pub struct RenameTool {
    pub open: bool,
    pub paths: Vec<PathBuf>,
    pub rule: RenameRule,
    plan: Option<Result<Vec<PlanItem>, String>>,
    last: Option<RenameRule>,
    pub undo: Option<UndoLog>,
    pub msg: String,
}

impl RenameTool {
    pub fn open_with(&mut self, paths: Vec<PathBuf>) {
        self.paths = paths;
        self.plan = None;
        self.last = None;
        self.open = true;
        self.msg.clear();
    }

    fn recompute(&mut self) {
        let changed = match &self.last {
            None => true,
            Some(l) => {
                l.find != self.rule.find
                    || l.replace != self.rule.replace
                    || l.use_regex != self.rule.use_regex
                    || l.case_sensitive != self.rule.case_sensitive
                    || l.include_ext != self.rule.include_ext
                    || l.template != self.rule.template
                    || l.start != self.rule.start
                    || l.pad != self.rule.pad
                    || l.step != self.rule.step
            }
        };
        if changed || self.plan.is_none() {
            self.plan = Some(rename::plan(&self.paths, &self.rule));
            self.last = Some(self.rule.clone());
        }
    }

    pub fn can_apply(&self) -> bool {
        matches!(&self.plan, Some(Ok(v)) if v.iter().any(|i| i.problem == rename::Problem::None) && !v.iter().any(|i| i.problem.blocking()))
    }

    pub fn apply(&mut self) -> Vec<PathBuf> {
        let Some(Ok(items)) = &self.plan else { return vec![] };
        let dirs: Vec<PathBuf> = items.iter().filter_map(|i| i.from.parent().map(|p| p.to_path_buf())).collect();
        match rename::apply(items) {
            Ok(log) => {
                self.msg = format!("已改名 {} 個項目。可按「復原上一次」還原。", log.moves.len());
                // 改名後清單指向新路徑
                for p in &mut self.paths {
                    if let Some((n, _)) = log.moves.iter().find(|(_, o)| o == p) {
                        *p = n.clone();
                    }
                }
                self.undo = Some(log);
            }
            Err(e) => self.msg = format!("未變更任何檔案：{}", e),
        }
        self.plan = None;
        dedup(dirs)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, reqs: &mut Vec<ToolReq>) {
        ui.label(format!("對 {} 個選取的項目改名（只改名稱，不移動）", self.paths.len()));
        egui::Grid::new("rn_grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("尋找");
            ui.add(egui::TextEdit::singleline(&mut self.rule.find).desired_width(260.0).hint_text("留空＝不取代"));
            ui.end_row();
            ui.label("取代為");
            ui.add(egui::TextEdit::singleline(&mut self.rule.replace).desired_width(260.0).hint_text("正規表示式可用 $1"));
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.rule.use_regex, "正規表示式");
                ui.checkbox(&mut self.rule.case_sensitive, "區分大小寫");
                ui.checkbox(&mut self.rule.include_ext, "包含副檔名");
            });
            ui.end_row();
            ui.label("範本");
            ui.add(egui::TextEdit::singleline(&mut self.rule.template).desired_width(260.0));
            ui.end_row();
            ui.label("");
            ui.weak("{name}=取代後名稱  {ext}=副檔名  {n}=序號  {orig}=原名稱");
            ui.end_row();
            ui.label("序號");
            ui.horizontal(|ui| {
                ui.label("起始");
                ui.add(egui::DragValue::new(&mut self.rule.start).range(0..=1_000_000));
                ui.label("間隔");
                ui.add(egui::DragValue::new(&mut self.rule.step).range(1..=1000));
                ui.label("位數");
                ui.add(egui::DragValue::new(&mut self.rule.pad).range(1..=10));
            });
            ui.end_row();
        });
        self.recompute();
        ui.horizontal(|ui| {
            if ui.add_enabled(self.can_apply(), egui::Button::new("套用改名…")).clicked() {
                reqs.push(ToolReq::ConfirmRename);
            }
            if ui.add_enabled(self.undo.is_some(), egui::Button::new("↶ 復原上一次")).clicked() {
                if let Some(log) = self.undo.take() {
                    let dirs: Vec<PathBuf> = log.moves.iter().filter_map(|(n, _)| n.parent().map(|p| p.to_path_buf())).collect();
                    match rename::undo(&log) {
                        Ok(n) => {
                            self.msg = format!("已復原 {} 個項目", n);
                            for p in &mut self.paths {
                                if let Some((_, o)) = log.moves.iter().find(|(nw, _)| nw == p) {
                                    *p = o.clone();
                                }
                            }
                        }
                        Err(e) => {
                            self.msg = format!("復原失敗：{}", e);
                            self.undo = Some(log);
                        }
                    }
                    self.plan = None;
                    reqs.push(ToolReq::Refresh(dedup(dirs)));
                }
            }
            if !self.msg.is_empty() {
                ui.label(&self.msg);
            }
        });
        ui.separator();
        match &self.plan {
            Some(Err(e)) => {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
            Some(Ok(items)) => {
                let bad = items.iter().filter(|i| i.problem.blocking()).count();
                let ok = items.iter().filter(|i| i.problem == rename::Problem::None).count();
                ui.label(format!("預覽：{} 個會改名，{} 個有問題", ok, bad));
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 20.0, items.len(), |ui, range| {
                    for it in &items[range] {
                        ui.horizontal(|ui| {
                            let old = it.from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            ui.allocate_ui_with_layout(egui::vec2(240.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_min_width(240.0);
                                ui.add(egui::Label::new(old).truncate());
                            });
                            ui.label("→");
                            let col = if it.problem.blocking() {
                                Color32::LIGHT_RED
                            } else if it.problem == rename::Problem::Unchanged {
                                ui.visuals().weak_text_color()
                            } else {
                                Color32::from_rgb(120, 210, 140)
                            };
                            ui.colored_label(col, &it.new_name);
                            if it.problem != rename::Problem::None {
                                ui.weak(it.problem.label());
                            }
                        });
                    }
                });
            }
            None => {}
        }
    }
}

fn dedup(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    v.sort();
    v.dedup();
    v
}

// ───────────────────────── 重複檔 ─────────────────────────
pub struct DupesTool {
    pub open: bool,
    pub root: String,
    pub min_kb: u64,
    prog: Arc<DupProgress>,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<(Vec<DupGroup>, Duration)>>,
    pub groups: Vec<DupGroup>,
    pub checked: Vec<Vec<bool>>,
    pub msg: String,
    started: Option<Instant>,
}

impl Default for DupesTool {
    fn default() -> Self {
        DupesTool {
            open: false,
            root: String::new(),
            min_kb: 1,
            prog: Arc::new(DupProgress::default()),
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            groups: vec![],
            checked: vec![],
            msg: String::new(),
            started: None,
        }
    }
}

impl DupesTool {
    pub fn running(&self) -> bool {
        self.rx.is_some()
    }
    pub fn start(&mut self, ctx: &egui::Context) {
        let root = PathBuf::from(self.root.trim());
        if !root.is_dir() {
            self.msg = "請輸入有效的資料夾".into();
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.prog = Arc::new(DupProgress::default());
        self.groups.clear();
        self.checked.clear();
        self.msg.clear();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.started = Some(Instant::now());
        let (p, c, min, ctx2) = (self.prog.clone(), self.cancel.clone(), self.min_kb * 1024, ctx.clone());
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let g = find_duplicates(&root, min, &p, &c);
            let _ = tx.send((g, t0.elapsed()));
            ctx2.request_repaint();
        });
    }
    pub fn poll(&mut self) {
        if let Some(rx) = &self.rx {
            if let Ok((g, el)) = rx.try_recv() {
                let wasted: u64 = g.iter().map(|x| x.wasted()).sum();
                self.msg = format!(
                    "找到 {} 組重複（可省 {}），掃描 {} 個檔案，{:.1} 秒",
                    g.len(),
                    format_size(wasted),
                    self.prog.files_scanned.load(Ordering::Relaxed),
                    el.as_secs_f64()
                );
                crate::log(&format!("dupes groups={} wasted={} ms={:.0}", g.len(), wasted, el.as_secs_f64() * 1000.0));
                self.checked = g.iter().map(|x| vec![false; x.files.len()]).collect();
                self.groups = g;
                self.rx = None;
            }
        }
    }
    pub fn checked_paths(&self) -> Vec<PathBuf> {
        let mut v = vec![];
        for (g, c) in self.groups.iter().zip(&self.checked) {
            for (f, &on) in g.files.iter().zip(c) {
                if on {
                    v.push(f.clone());
                }
            }
        }
        v
    }
    /// 送回收筒成功後，把結果中的檔案移除
    pub fn remove_trashed(&mut self, trashed: &[PathBuf]) {
        for (g, c) in self.groups.iter_mut().zip(self.checked.iter_mut()) {
            let mut i = 0;
            while i < g.files.len() {
                if trashed.contains(&g.files[i]) {
                    g.files.remove(i);
                    c.remove(i);
                } else {
                    i += 1;
                }
            }
        }
        let keep: Vec<bool> = self.groups.iter().map(|g| g.files.len() > 1).collect();
        let mut k = keep.iter();
        self.groups.retain(|_| *k.next().unwrap());
        let mut k = keep.iter();
        self.checked.retain(|_| *k.next().unwrap());
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, reqs: &mut Vec<ToolReq>) {
        ui.horizontal(|ui| {
            ui.label("資料夾");
            ui.add(egui::TextEdit::singleline(&mut self.root).desired_width(320.0));
            ui.label("最小");
            ui.add(egui::DragValue::new(&mut self.min_kb).range(0..=10_000_000).suffix(" KB"));
            if self.running() {
                if ui.button("取消").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.rx = None;
                    self.msg = "已取消".into();
                }
            } else if ui.button("開始檢查").clicked() {
                self.start(ui.ctx());
            }
        });
        if self.running() {
            let ph = self.prog.phase.load(Ordering::Relaxed);
            let txt = match ph {
                0 => format!("① 掃描檔案大小… {} 個", self.prog.files_scanned.load(Ordering::Relaxed)),
                1 => format!("② 部分雜湊 {}/{}", self.prog.hashed.load(Ordering::Relaxed), self.prog.to_hash.load(Ordering::Relaxed)),
                _ => format!(
                    "③ 全檔雜湊 {}/{}（{}）",
                    self.prog.hashed.load(Ordering::Relaxed),
                    self.prog.to_hash.load(Ordering::Relaxed),
                    format_size(self.prog.bytes_hashed.load(Ordering::Relaxed))
                ),
            };
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(txt);
            });
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        if !self.msg.is_empty() {
            ui.label(&self.msg);
        }
        if self.groups.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            if ui.button("每組保留第一個，勾選其餘").clicked() {
                for c in &mut self.checked {
                    for (i, v) in c.iter_mut().enumerate() {
                        *v = i > 0;
                    }
                }
            }
            if ui.button("全部取消勾選").clicked() {
                for c in &mut self.checked {
                    c.iter_mut().for_each(|v| *v = false);
                }
            }
            let sel = self.checked_paths();
            let bytes: u64 = self
                .groups
                .iter()
                .zip(&self.checked)
                .map(|(g, c)| g.size * c.iter().filter(|&&x| x).count() as u64)
                .sum();
            let all_in_group = self.checked.iter().any(|c| !c.is_empty() && c.iter().all(|&x| x));
            let btn = egui::Button::new(format!("🗑 將勾選的 {} 個移到資源回收筒（{}）", sel.len(), format_size(bytes)));
            if ui.add_enabled(!sel.is_empty() && !all_in_group, btn).clicked() {
                reqs.push(ToolReq::ConfirmTrash(sel));
            }
            if all_in_group {
                ui.colored_label(Color32::LIGHT_RED, "有一組全部被勾選，每組至少要保留一份");
            }
        });
        ui.separator();
        // 扁平化：群組標題＋檔案
        let mut rows: Vec<(usize, Option<usize>)> = Vec::new();
        for (gi, g) in self.groups.iter().enumerate() {
            rows.push((gi, None));
            for fi in 0..g.files.len() {
                rows.push((gi, Some(fi)));
            }
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 20.0, rows.len(), |ui, range| {
            for &(gi, fi) in &rows[range] {
                let g = &self.groups[gi];
                match fi {
                    None => {
                        ui.strong(format!("第 {} 組：{} 個 × {}（雜湊 {}）", gi + 1, g.files.len(), format_size(g.size), g.hash));
                    }
                    Some(fi) => {
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            let label = g.files[fi].display().to_string();
                            let mut v = self.checked[gi][fi];
                            if ui.checkbox(&mut v, label).changed() {
                                self.checked[gi][fi] = v;
                            }
                            if ui.small_button("開啟位置").clicked() {
                                if let Some(p) = g.files[fi].parent() {
                                    reqs.push(ToolReq::Navigate(p.to_path_buf()));
                                }
                            }
                        });
                    }
                }
            }
        });
    }
}

// ───────────────────────── 空間分析 ─────────────────────────
pub struct SpaceTool {
    pub open: bool,
    pub root: String,
    prog: Arc<SpaceProgress>,
    cancel: Arc<AtomicBool>,
    rx: Option<mpsc::Receiver<Option<SpaceTree>>>,
    pub tree: Option<SpaceTree>,
    pub cur: PathBuf,
    pub msg: String,
}

impl Default for SpaceTool {
    fn default() -> Self {
        SpaceTool {
            open: false,
            root: String::new(),
            prog: Arc::new(SpaceProgress::default()),
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            tree: None,
            cur: PathBuf::new(),
            msg: String::new(),
        }
    }
}

impl SpaceTool {
    pub fn running(&self) -> bool {
        self.rx.is_some()
    }
    pub fn start(&mut self, ctx: &egui::Context) {
        let root = PathBuf::from(self.root.trim());
        if !root.is_dir() {
            self.msg = "請輸入有效的資料夾".into();
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.prog = Arc::new(SpaceProgress::default());
        self.tree = None;
        self.msg.clear();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let (p, c, ctx2) = (self.prog.clone(), self.cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let t = analyze(&root, &p, &c);
            let _ = tx.send(t);
            ctx2.request_repaint();
        });
    }
    pub fn poll(&mut self) {
        if let Some(rx) = &self.rx {
            if let Ok(t) = rx.try_recv() {
                self.rx = None;
                if let Some(t) = t {
                    self.msg = format!(
                        "共 {}，{} 個檔案、{} 個資料夾，{:.1} 秒{}",
                        format_size(t.total(&t.root)),
                        self.prog.files.load(Ordering::Relaxed),
                        t.dirs.len(),
                        t.elapsed.as_secs_f64(),
                        if t.errors > 0 { format!("（{} 項無法讀取）", t.errors) } else { String::new() }
                    );
                    crate::log(&format!("space files={} dirs={} ms={:.0}", self.prog.files.load(Ordering::Relaxed), t.dirs.len(), t.elapsed.as_secs_f64() * 1000.0));
                    self.cur = t.root.clone();
                    self.tree = Some(t);
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, reqs: &mut Vec<ToolReq>) {
        ui.horizontal(|ui| {
            ui.label("資料夾");
            ui.add(egui::TextEdit::singleline(&mut self.root).desired_width(360.0));
            if self.running() {
                if ui.button("取消").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.rx = None;
                }
            } else if ui.button("開始分析").clicked() {
                self.start(ui.ctx());
            }
        });
        if self.running() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!(
                    "計算中… {} 個檔案，{}",
                    self.prog.files.load(Ordering::Relaxed),
                    format_size(self.prog.bytes.load(Ordering::Relaxed))
                ));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        if !self.msg.is_empty() {
            ui.label(&self.msg);
        }
        let Some(tree) = &self.tree else { return };
        let mut go: Option<PathBuf> = None;
        ui.horizontal(|ui| {
            let can_up = self.cur != tree.root;
            if ui.add_enabled(can_up, egui::Button::new("⬆ 上一層")).clicked() {
                go = self.cur.parent().map(|p| p.to_path_buf());
            }
            ui.strong(format!("{}  —  {}", self.cur.display(), format_size(tree.total(&self.cur))));
            if ui.button("在窗格中開啟").clicked() {
                reqs.push(ToolReq::Navigate(self.cur.clone()));
            }
        });
        ui.separator();
        let rows = tree.rows(&self.cur);
        let parent_total = tree.total(&self.cur).max(1);
        let max = rows.first().map(|r| r.size).unwrap_or(1).max(1);
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 24.0, rows.len(), |ui, range| {
            for r in &rows[range] {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                let bar_w = (rect.width() * 0.45) * (r.size as f32 / max as f32);
                let bar = egui::Rect::from_min_size(rect.left_top() + Vec2::new(2.0, 4.0), Vec2::new(bar_w.max(1.0), 16.0));
                p.rect_filled(bar, 3.0, if r.is_dir { Color32::from_rgb(70, 130, 200) } else { Color32::from_rgb(120, 120, 120) });
                let name = if r.is_dir {
                    format!("📁 {}", r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                } else {
                    "（此資料夾中的檔案）".to_string()
                };
                let pct = r.size as f64 * 100.0 / parent_total as f64;
                let tx = rect.left() + rect.width() * 0.47;
                let font = FontId::proportional(14.0);
                let col = ui.visuals().text_color();
                p.with_clip_rect(egui::Rect::from_min_max(egui::pos2(tx, rect.top()), egui::pos2(rect.right() - 230.0, rect.bottom())))
                    .text(egui::pos2(tx, rect.center().y), Align2::LEFT_CENTER, name, font.clone(), col);
                p.text(
                    egui::pos2(rect.right() - 6.0, rect.center().y),
                    Align2::RIGHT_CENTER,
                    format!("{:>10}  {:5.1}%  {} 個檔案", format_size(r.size), pct, r.files),
                    FontId::monospace(12.5),
                    ui.visuals().weak_text_color(),
                );
                if r.is_dir && resp.clicked() {
                    go = Some(r.path.clone());
                }
                if r.is_dir {
                    resp.on_hover_text("點一下進入");
                }
            }
        });
        if let Some(g) = go {
            if tree.dirs.contains_key(&g) {
                self.cur = g;
            }
        }
    }
}

// ───────────────────────── 索引 ─────────────────────────
#[derive(Default)]
pub struct IndexJob {
    pub rx: Option<mpsc::Receiver<Result<FileIndex, String>>>,
    pub counter: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
}

impl IndexJob {
    pub fn start(&mut self, root: &Path, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.counter = Arc::new(AtomicU64::new(0));
        self.cancel = Arc::new(AtomicBool::new(false));
        let (root, c, k, ctx2) = (root.to_path_buf(), self.counter.clone(), self.cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = FileIndex::build(&root, &c, &k);
            if let Ok(i) = &r {
                let _ = i.save(&FileIndex::default_file(&root));
            }
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
    }
}

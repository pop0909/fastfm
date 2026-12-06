//! 滑鼠自動測試：餵真正的 RawInput（PointerMoved / PointerButton / 修飾鍵）給完整的 App，
//! 用 testhook 取得實際繪製出來的元件位置再點，驗證每一種滑鼠操作。
use super::*;
use crate::testhook;
use egui::{Event, PointerButton, Pos2, RawInput, Rect};
use std::path::Path;
use std::sync::{Arc, Mutex};
use fastfm_core::filter::KindCat;

static LOCK: Mutex<()> = Mutex::new(());

struct H {
    ctx: egui::Context,
    app: App,
    t: f64,
    mods: Modifiers,
    _g: std::sync::MutexGuard<'static, ()>,
}

fn data() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for i in 0..30 {
        std::fs::write(d.path().join(format!("file{:02}.txt", i)), format!("hello {}", i)).unwrap();
    }
    std::fs::create_dir(d.path().join("aaa_dir")).unwrap();
    std::fs::write(d.path().join("aaa_dir").join("inner.txt"), "x").unwrap();
    std::fs::create_dir(d.path().join("bbb_dir")).unwrap();
    d
}

impl H {
    fn new(left: &Path, right: &Path) -> H {
        let g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        testhook::ENABLED.store(true, Ordering::Relaxed);
        testhook::clear();
        let ctx = egui::Context::default();
        let args = Args { left: Some(left.to_path_buf()), right: Some(right.to_path_buf()), ..Default::default() };
        let mut s = Settings::default();
        s.theme = ThemeMode::Light;
        s.show_preview = false;
        s.auto_refresh = false;
        let app = App::with_ctx(&ctx, args, s, false);
        let mut h = H { ctx, app, t: 0.0, mods: Modifiers::NONE, _g: g };
        h.settle();
        h
    }
    fn wait_until(&mut self, mut cond: impl FnMut(&mut Self) -> bool) {
        for _ in 0..500 {
            if cond(self) {
                return;
            }
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn settle(&mut self) {
        for _ in 0..300 {
            self.frame(vec![]);
            if self.app.conflict_pending() || self.app.admin_pending() {
                break;
            }
            let busy = self.app.panes.iter().any(|p| p.tabs.iter().any(|t| t.loading)) || self.app.ops_rx.is_some() || (self.app.job_running() && !self.app.job_start_paused);
            if !busy {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.frame(vec![]);
        self.frame(vec![]);
    }
    fn frame(&mut self, events: Vec<Event>) {
        self.t += 0.05;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 1300.0))),
            time: Some(self.t),
            modifiers: self.mods,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        app.raw_hook(&self.ctx, &mut raw);
        let _ = self.ctx.run(raw, |ctx| app.ui(ctx));
    }
    fn rect(&self, name: &str) -> Rect {
        testhook::get(name).unwrap_or_else(|| panic!("找不到元件 {}", name))
    }
    fn btn(&mut self, p: Pos2, b: PointerButton, pressed: bool) {
        let m = self.mods;
        self.frame(vec![Event::PointerMoved(p), Event::PointerButton { pos: p, button: b, pressed, modifiers: m }]);
    }
    fn click_at(&mut self, p: Pos2, b: PointerButton) {
        self.t += 0.5; // 和前一次點擊隔開，避免被當成雙擊
        self.frame(vec![Event::PointerMoved(p)]);
        self.btn(p, b, true);
        self.btn(p, b, false);
        self.frame(vec![]);
    }
    fn click(&mut self, name: &str) {
        let p = self.rect(name).center();
        self.click_at(p, PointerButton::Primary);
    }
    /// 點網址列右側空白處（中央可能剛好是路段按鈕，路段寬度隨暫存資料夾名稱而變）
    fn click_addr(&mut self, name: &str) {
        let r = self.rect(name);
        self.click_at(egui::pos2(r.right() - 12.0, r.center().y), PointerButton::Primary);
    }
    fn rclick(&mut self, name: &str) {
        let p = self.rect(name).center();
        self.click_at(p, PointerButton::Secondary);
    }
    fn dclick(&mut self, name: &str) {
        let p = self.rect(name).center();
        self.t += 0.5;
        self.frame(vec![Event::PointerMoved(p)]);
        self.btn(p, PointerButton::Primary, true);
        self.btn(p, PointerButton::Primary, false);
        self.btn(p, PointerButton::Primary, true);
        self.btn(p, PointerButton::Primary, false);
        self.frame(vec![]);
    }
    fn drag(&mut self, a: Pos2, b: Pos2) {
        self.frame(vec![Event::PointerMoved(a)]);
        self.btn(a, PointerButton::Primary, true);
        let steps = 12;
        for i in 1..=steps {
            let p = a + (b - a) * (i as f32 / steps as f32);
            self.frame(vec![Event::PointerMoved(p)]);
        }
        self.btn(b, PointerButton::Primary, false);
        self.frame(vec![]);
    }
    fn key(&mut self, k: Key) {
        let m = self.mods;
        self.frame(vec![Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: m }, Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: m }]);
        self.frame(vec![]);
    }
    fn external_drop(&mut self, target: &str, src: &Path, mods: Modifiers) {
        let bg = self.rect(target);
        self.frame(vec![Event::PointerMoved(bg.center())]);
        self.t += 0.05;
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 1300.0))),
            time: Some(self.t),
            modifiers: mods,
            dropped_files: vec![egui::DroppedFile { path: Some(src.to_path_buf()), ..Default::default() }],
            ..Default::default()
        };
        let app = &mut self.app;
        let _ = self.ctx.run(raw, |ctx| app.ui(ctx));
        self.settle();
    }
    fn keym(&mut self, m: Modifiers, k: Key) {
        let old = self.mods;
        self.mods = m;
        self.key(k);
        self.mods = old;
    }
    fn typ(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.to_string())]);
        self.frame(vec![]);
    }
    fn wheel(&mut self, p: Pos2, dy: f32, m: Modifiers) {
        let old = self.mods;
        self.mods = m;
        self.frame(vec![Event::PointerMoved(p)]);
        self.frame(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, dy), modifiers: m }]);
        for _ in 0..20 {
            self.frame(vec![]);
        }
        self.mods = old;
    }
    fn tab(&self, pi: usize) -> &Tab {
        self.app.panes[pi].tab()
    }
    fn selected_names(&self, pi: usize) -> Vec<String> {
        let t = self.tab(pi);
        let mut v: Vec<String> = t.selected.iter().map(|&i| t.entries[i as usize].name().into_owned()).collect();
        v.sort();
        v
    }
}

#[test]
fn row_click_selects_in_both_panes() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    for pi in 0..2 {
        h.click(&format!("p{}.item.file03.txt", pi));
        assert_eq!(h.selected_names(pi), vec!["file03.txt"], "窗格 {}", pi);
        assert_eq!(h.app.active, pi, "點擊應切換作用窗格");
    }
}

#[test]
fn ctrl_and_shift_multi_select() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file01.txt");
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.click("p0.item.file04.txt");
    assert_eq!(h.selected_names(0), vec!["file01.txt", "file04.txt"]);
    h.mods = Modifiers::SHIFT;
    h.click("p0.item.file07.txt");
    // Shift 從錨點 file04 到 file07（不含 Ctrl 時取代選取）
    assert_eq!(h.selected_names(0), vec!["file04.txt", "file05.txt", "file06.txt", "file07.txt"]);
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.click("p0.item.file05.txt");
    assert_eq!(h.selected_names(0), vec!["file04.txt", "file06.txt", "file07.txt"], "Ctrl 再點一次應取消選取");
}

#[test]
fn double_click_enters_folder_and_back_button_returns() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.dclick("p0.item.aaa_dir");
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"));
    assert_eq!(h.tab(0).entries.len(), 1);
    h.click("p0.back");
    h.settle();
    assert_eq!(h.tab(0).path, d.path());
    h.click("p0.fwd");
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"));
    h.click("p0.up");
    h.settle();
    assert_eq!(h.tab(0).path, d.path());
    assert_eq!(h.selected_names(0), vec!["aaa_dir"], "回上一層應選取原本的資料夾");
}

#[test]
fn box_select_by_dragging_background() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let a = h.rect("p0.item.file02.txt");
    let b = h.rect("p0.item.file05.txt");
    // 從名稱欄右側的空白（不是拖曳把手）開始拖
    let start = Pos2::new(a.left() + 300.0, a.center().y);
    let end = Pos2::new(b.left() + 120.0, b.center().y);
    h.drag(start, end);
    assert_eq!(h.selected_names(0), vec!["file02.txt", "file03.txt", "file04.txt", "file05.txt"]);
    // 點空白處清除選取
    let bg = h.rect("p0.bg");
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Primary);
    assert!(h.selected_names(0).is_empty());
}

#[test]
fn drag_file_to_other_pane_copies_with_ctrl() {
    let d = data();
    let dest = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), dest.path());
    let a = h.rect("p0.item.file09.txt");
    let bg = h.rect("p1.bg");
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.drag(Pos2::new(a.left() + 50.0, a.center().y), bg.center());
    h.mods = Modifiers::NONE;
    h.settle();
    assert!(dest.path().join("file09.txt").exists(), "Ctrl 拖放應複製到另一窗格");
    assert!(d.path().join("file09.txt").exists(), "複製不應刪除來源");
    assert!(h.tab(1).entries.iter().any(|e| e.name() == "file09.txt"), "目的窗格應重新整理");
}

#[test]
fn drag_file_onto_folder_moves_on_same_volume() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let a = h.rect("p0.item.file10.txt");
    let f = h.rect("p0.item.bbb_dir");
    h.drag(Pos2::new(a.left() + 50.0, a.center().y), f.center());
    h.settle();
    assert!(d.path().join("bbb_dir").join("file10.txt").exists(), "同磁碟預設移動");
    assert!(!d.path().join("file10.txt").exists());
}

#[test]
fn right_click_menu_rename_inline() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.rclick("p0.item.file11.txt");
    assert_eq!(h.selected_names(0), vec!["file11.txt"], "右鍵應選取該項目");
    // 選單出現，並包含要求的項目
    for m in ["開啟", "開啟檔案的方式", "剪下", "複製", "重新命名", "分享", "刪除（資源回收筒）", "壓縮成 ZIP 檔", "複製為路徑", "建立捷徑", "傳送到", "在檔案總管中顯示", "內容", "顯示更多選項"] {
        assert!(testhook::get(&format!("menu.{}", m)).is_some(), "右鍵選單缺少「{}」", m);
    }
    h.click("menu.重新命名");
    assert!(h.tab(0).renaming.is_some(), "應進入行內重新命名");
    // 全選後輸入新名稱並按 Enter
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.key(Key::A);
    h.mods = Modifiers::NONE;
    h.frame(vec![Event::Text("renamed.txt".into())]);
    h.key(Key::Enter);
    h.settle();
    assert!(d.path().join("renamed.txt").exists(), "行內重新命名失敗");
    assert!(!d.path().join("file11.txt").exists());
}

#[test]
fn delete_needs_confirmation_and_cancel_keeps_file() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file12.txt");
    h.click("cmd.delete");
    assert!(h.app.confirm.is_some(), "刪除前必須確認");
    h.click("confirm.no");
    assert!(h.app.confirm.is_none());
    assert!(d.path().join("file12.txt").exists());
    assert!(!h.app.log_actions.iter().any(|a| a.starts_with("trash")));
}

#[test]
fn background_right_click_new_folder() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let bg = h.rect("p0.bg");
    h.wait_until(|_| crate::shellx::new_items().is_some());
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Secondary);
    h.click("menu.bg.新增");
    h.click("menu.bg.新增.資料夾");
    h.settle();
    let made = std::fs::read_dir(d.path()).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("新資料夾"));
    assert!(made, "空白處右鍵 → 新增資料夾 失敗");
    assert!(h.tab(0).renaming.is_some(), "新資料夾建立後應直接進入改名");
}

#[test]
fn breadcrumb_segment_and_empty_click() {
    let d = data();
    let sub = d.path().join("aaa_dir");
    let mut h = H::new(&sub, d.path());
    let parent_name = d.path().file_name().unwrap().to_string_lossy().into_owned();
    h.click(&format!("p0.seg.{}", parent_name));
    h.settle();
    assert_eq!(h.tab(0).path, d.path(), "點麵包屑路段應跳到該層");
    // 點網址列右側空白 → 變成可輸入
    let ar = h.rect("p0.addr");
    h.click_at(Pos2::new(ar.right() - 10.0, ar.center().y), PointerButton::Primary);
    assert!(h.tab(0).editing_addr, "點空白處應進入輸入模式");
    h.frame(vec![]);
    h.key(Key::Escape);
    assert!(!h.tab(0).editing_addr);
}

#[test]
fn nav_pane_click_and_middle_click() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let drive = platform::drives()[0].display().to_string();
    h.click(&format!("nav.{}", drive));
    h.settle();
    assert_eq!(h.tab(0).path, platform::drives()[0]);
    let p = h.rect(&format!("nav.{}", drive)).center();
    h.click_at(p, PointerButton::Middle);
    assert_eq!(h.app.panes[0].tabs.len(), 2, "中鍵應開新分頁");
}

#[test]
fn view_modes_grid_and_list_click_select() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("status.grid");
    assert_eq!(h.tab(0).view_mode, ViewMode::Grid);
    h.frame(vec![]);
    h.click("p0.item.file02.txt");
    assert_eq!(h.selected_names(0), vec!["file02.txt"]);
    assert!(h.tab(0).per_line > 1, "大圖示應為多欄");
    h.dclick("p0.item.aaa_dir");
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"), "大圖示雙擊應開啟資料夾");
    h.click("p0.back");
    h.settle();
    h.click("status.list");
    assert_eq!(h.tab(0).view_mode, ViewMode::List);
    h.frame(vec![]);
    h.click("p0.item.file20.txt");
    assert_eq!(h.selected_names(0), vec!["file20.txt"]);
    // 大圖示也能框選
    h.click("status.grid");
    h.frame(vec![]);
    let bg = h.rect("p0.bg");
    let last = h.rect("p0.item.file29.txt");
    let below = Pos2::new(bg.right() - 30.0, (last.bottom() + 20.0).min(bg.bottom() - 4.0));
    let a = h.rect("p0.item.file00.txt");
    h.drag(below, a.center());
    assert!(h.selected_names(0).len() >= 10, "大圖示框選應選到多個項目，實際 {}", h.selected_names(0).len());
}

#[test]
fn column_resize_and_sort_header() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let w0 = h.app.s.columns.w_modified;
    let r = h.rect("p0.resize.1");
    h.drag(r.center(), r.center() - egui::vec2(40.0, 0.0));
    let w1 = h.app.s.columns.w_modified;
    assert!(w1 > w0 + 20.0, "拖曳欄位分隔線應改變欄寬：{} → {}", w0, w1);
    let before = h.tab(0).desc;
    h.click("p0.hdr.名稱");
    assert_ne!(h.tab(0).desc, before, "點名稱標題應切換排序方向");
    h.click("p0.hdr.大小");
    assert_eq!(h.tab(0).sort, SortKey::Size);
    // 標題右鍵 → 關閉「類型」欄
    h.rclick("p0.hdr.名稱");
    assert!(h.app.s.columns.kind);
}

#[test]
fn toolbar_toggles_single_pane_nav_preview_and_settings() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    assert!(h.app.s.dual);
    h.click("cmd.dual");
    assert!(!h.app.s.dual, "按鈕應切成單窗格");
    h.frame(vec![]);
    assert!(testhook::get("p0.bg").is_some());
    h.click("cmd.dual");
    assert!(h.app.s.dual);
    h.click("cmd.navtoggle");
    assert!(!h.app.s.show_nav);
    h.click("cmd.navtoggle");
    assert!(h.app.s.show_nav);
    h.click("cmd.preview");
    assert!(h.app.s.show_preview);
    h.click("cmd.settings");
    assert!(h.app.show_settings);
    h.frame(vec![]);
    h.click("settings.theme.深色");
    assert_eq!(h.app.s.theme, ThemeMode::Dark);
    h.frame(vec![]);
    assert!(h.ctx.style().visuals.dark_mode, "深色主題應立即套用");
    h.click("settings.accent.綠");
    assert_eq!(h.app.s.accent, [16, 137, 62]);
    h.click("settings.page.版面");
    h.frame(vec![]);
    h.click("settings.dual");
    assert!(!h.app.s.dual, "設定面板的雙窗格勾選應生效");
    h.click("settings.page.快捷鍵");
    h.frame(vec![]);
    h.click("settings.key.refresh");
    assert_eq!(h.app.capture, Some(Cmd::Refresh));
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.key(Key::R);
    h.mods = Modifiers::NONE;
    assert_eq!(h.app.s.keys.get("refresh").map(|s| s.as_str()), Some("Ctrl+R"));
    assert!(h.app.capture.is_none());
}

#[test]
fn tabs_plus_close_and_click() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p1.newtab");
    assert_eq!(h.app.panes[1].tabs.len(), 2);
    assert_eq!(h.app.panes[1].active, 1);
    h.frame(vec![]);
    h.click("p1.tab.0");
    assert_eq!(h.app.panes[1].active, 0);
    h.frame(vec![]);
    h.click("p1.tabx.1");
    assert_eq!(h.app.panes[1].tabs.len(), 1);
}

#[test]
fn splitter_drag_changes_split() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let s0 = h.app.s.split;
    let r = h.rect("splitter");
    h.drag(r.center(), r.center() + egui::vec2(-120.0, 0.0));
    assert!(h.app.s.split < s0 - 0.05, "分隔線拖曳應改變左右比例 {} → {}", s0, h.app.s.split);
}

#[test]
fn nav_pane_resizable_by_drag() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let r = h.rect("nav.panel");
    let w0 = r.width();
    let edge = Pos2::new(r.right() + 1.0, r.center().y);
    h.drag(edge, edge + egui::vec2(80.0, 0.0));
    h.frame(vec![]);
    let w1 = h.app.s.nav_width;
    assert!(w1 > w0 + 40.0, "導覽窗格寬度應可拖曳：{} → {}", w0, w1);
}

#[test]
fn keyboard_shortcuts_basic() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.aaa_dir");
    h.key(Key::Enter);
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"));
    h.key(Key::Backspace);
    h.settle();
    assert_eq!(h.tab(0).path, d.path());
    h.mods = Modifiers::ALT;
    h.key(Key::ArrowLeft);
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"));
    h.key(Key::ArrowRight);
    h.settle();
    assert_eq!(h.tab(0).path, d.path());
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.key(Key::A);
    assert_eq!(h.tab(0).selected.len(), h.tab(0).view.len());
    h.mods = Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT;
    h.key(Key::N);
    h.mods = Modifiers::NONE;
    h.settle();
    assert!(std::fs::read_dir(d.path()).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("新資料夾")));
}

#[test]
fn soft_reload_keeps_selection() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file05.txt");
    std::fs::write(d.path().join("zz_new.txt"), "n").unwrap();
    let ctx = h.ctx.clone();
    h.app.panes[0].tab_mut().reload_soft(&ctx);
    h.settle();
    assert!(h.tab(0).entries.iter().any(|e| e.name() == "zz_new.txt"));
    assert_eq!(h.selected_names(0), vec!["file05.txt"], "自動重新整理後應保留選取");
}

#[test]
fn click_and_double_click_on_name_text() {
    // 名稱文字本身也是拖放把手：單擊仍要能選取、雙擊仍要能開啟
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let r = h.rect("p0.item.file06.txt");
    h.click_at(Pos2::new(r.left() + 60.0, r.center().y), PointerButton::Primary);
    assert_eq!(h.selected_names(0), vec!["file06.txt"]);
    let r = h.rect("p0.item.aaa_dir");
    let p = Pos2::new(r.left() + 60.0, r.center().y);
    h.t += 0.5;
    h.frame(vec![Event::PointerMoved(p)]);
    for pressed in [true, false, true, false] {
        h.btn(p, PointerButton::Primary, pressed);
    }
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"), "雙擊名稱文字應開啟資料夾");
    assert!(egui::DragAndDrop::payload::<DragPayload>(&h.ctx).is_none(), "單純點擊不應留下拖放狀態");
}

#[test]
fn quick_clicks_on_different_items_are_not_double_click() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    let a = h.rect("p0.item.file01.txt").center();
    let b = h.rect("p0.item.aaa_dir").center();
    h.t += 0.5;
    h.frame(vec![Event::PointerMoved(a)]);
    h.btn(a, PointerButton::Primary, true);
    h.btn(a, PointerButton::Primary, false);
    h.frame(vec![Event::PointerMoved(b)]);
    h.btn(b, PointerButton::Primary, true);
    h.btn(b, PointerButton::Primary, false);
    h.settle();
    assert_eq!(h.tab(0).path, d.path(), "快速點兩個不同項目不應被當成雙擊開啟");
    assert_eq!(h.selected_names(0), vec!["aaa_dir"]);
}

#[test]
fn drag_onto_pinned_nav_folder_and_external_drop() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.app.s.pinned.push(d.path().join("bbb_dir"));
    h.frame(vec![]);
    let a = h.rect("p0.item.file13.txt");
    let n = h.rect("nav.bbb_dir");
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.drag(Pos2::new(a.left() + 50.0, a.center().y), n.center());
    h.mods = Modifiers::NONE;
    h.settle();
    assert!(d.path().join("bbb_dir").join("file13.txt").exists(), "拖到導覽窗格的釘選資料夾應複製進去");
    // 從外部（檔案總管）拖進來：Ctrl＝複製
    let ext = tempfile::tempdir().unwrap();
    let src = ext.path().join("外部檔案.txt");
    std::fs::write(&src, "x").unwrap();
    h.external_drop("p1.bg", &src, Modifiers::CTRL | Modifiers::COMMAND);
    assert!(d.path().join("外部檔案.txt").exists(), "外部拖入應放到滑鼠下的窗格");
    assert!(src.exists(), "按 Ctrl 拖入應為複製");
    // 不按修飾鍵＋同一磁碟＝移動（和檔案總管相同）
    let src2 = ext.path().join("外部2.txt");
    std::fs::write(&src2, "y").unwrap();
    h.external_drop("p1.bg", &src2, Modifiers::NONE);
    assert!(d.path().join("外部2.txt").exists());
    assert!(!src2.exists(), "同磁碟預設移動");
    // Shift＝移動
    let src3 = ext.path().join("外部3.txt");
    std::fs::write(&src3, "z").unwrap();
    h.external_drop("p0.bg", &src3, Modifiers::SHIFT);
    assert!(d.path().join("外部3.txt").exists() && !src3.exists());
    // 外部拖入的移動也能復原
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.key(Key::Z);
    h.mods = Modifiers::NONE;
    h.settle();
    assert!(src3.exists(), "Ctrl+Z 復原外部拖入的移動");
}

#[test]
fn side_buttons_back_and_forward_in_both_panes() {
    // Extra1＝上一頁、Extra2＝下一頁；作用在游標所在的窗格，且不可改變選取。
    let d = data();
    let mut h = H::new(d.path(), d.path());
    for pi in 0..2 {
        h.click(&format!("p{}.item.aaa_dir", pi));
        h.dclick(&format!("p{}.item.aaa_dir", pi));
        h.settle();
        assert_eq!(h.tab(pi).path, d.path().join("aaa_dir"), "窗格 {} 應已進入子資料夾", pi);
        h.app.active = 1 - pi; // 作用中窗格故意設成另一側
        let pos = h.rect(&format!("p{}.item.inner.txt", pi)).center();
        h.t += 0.5;
        h.frame(vec![Event::PointerMoved(pos)]);
        let before_sel = h.selected_names(pi);
        h.click_at(pos, PointerButton::Extra1);
        h.settle();
        assert_eq!(h.tab(pi).path, d.path(), "窗格 {} 後側鍵應上一頁", pi);
        assert_eq!(h.app.active, pi, "側鍵應把作用窗格切到游標所在側");
        assert!(egui::DragAndDrop::payload::<DragPayload>(&h.ctx).is_none(), "側鍵不應開始拖放");
        assert!(h.app.confirm.is_none());
        assert!(testhook::get("menu.開啟").is_none(), "側鍵不應打開右鍵選單");

        // 前側鍵回到子資料夾；游標仍在該窗格
        let pos = h.rect(&format!("p{}.bg", pi)).center();
        h.frame(vec![Event::PointerMoved(pos)]);
        h.click_at(pos, PointerButton::Extra2);
        h.settle();
        assert_eq!(h.tab(pi).path, d.path().join("aaa_dir"), "窗格 {} 前側鍵應下一頁", pi);
        let _ = before_sel;
    }

    // 游標不在窗格上（工具列）→ 作用在目前作用中的窗格
    h.app.active = 0;
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"));
    let bar = h.rect("cmd.settings");
    h.frame(vec![Event::PointerMoved(bar.center())]);
    h.click_at(bar.center(), PointerButton::Extra1);
    h.settle();
    assert_eq!(h.tab(0).path, d.path(), "游標在工具列時，後側鍵應作用於目前窗格");
    assert_eq!(h.tab(1).path, d.path().join("aaa_dir"), "另一側不應被帶動");
    h.click_at(bar.center(), PointerButton::Extra2);
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"), "游標在工具列時，前側鍵應下一頁");

    // 停用後側鍵後按 Extra1 不應上一頁
    h.app.s.keys.insert("mouse_back".into(), String::new());
    let pos = h.rect("p0.bg").center();
    h.frame(vec![Event::PointerMoved(pos)]);
    h.click_at(pos, PointerButton::Extra1);
    h.settle();
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"), "停用後側鍵後不應上一頁");

    // 還原預設後，沒有歷史時側鍵不得改變選取
    h.app.s.keys.remove("mouse_back");
    h.click("p0.item.inner.txt");
    assert_eq!(h.selected_names(0), vec!["inner.txt"]);
    let pos = h.rect("p0.item.inner.txt").center();
    h.click_at(pos, PointerButton::Extra2); // 已在最前，下一頁應無動作
    assert_eq!(h.tab(0).path, d.path().join("aaa_dir"));
    assert_eq!(h.selected_names(0), vec!["inner.txt"], "沒有下一頁時側鍵不應改變選取");
}

// ───────────── 「完善」回合新增的互動 ─────────────

const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };
const CTRL_SHIFT: Modifiers = Modifiers { alt: false, ctrl: true, shift: true, mac_cmd: false, command: true };

fn many(n: usize) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for i in 0..n {
        std::fs::write(d.path().join(format!("f{:03}.txt", i)), "x").unwrap();
    }
    d
}

#[test]
fn list_view_is_column_major_with_horizontal_scroll() {
    let d = many(300);
    let mut h = H::new(d.path(), d.path());
    h.click("status.list");
    h.settle();
    assert_eq!(h.tab(0).view_mode, ViewMode::List);
    let r0 = h.rect("p0.item.f000.txt");
    let r1 = h.rect("p0.item.f001.txt");
    assert_eq!(r0.left(), r1.left(), "清單檢視應直向排列：第二項在第一項正下方");
    assert!(r1.top() > r0.top());
    let rows = h.tab(0).per_line;
    assert!(rows > 5 && rows < 300, "每欄 {} 列", rows);
    let rn = h.rect(&format!("p0.item.f{:03}.txt", rows));
    assert!(rn.left() > r0.left() && (rn.top() - r0.top()).abs() < 1.0, "下一欄從頂端開始");
    // 鍵盤：下＝下一項、右＝跳一欄
    h.click("p0.item.f000.txt");
    h.key(Key::ArrowDown);
    assert_eq!(h.tab(0).cursor, Some(1));
    h.key(Key::ArrowRight);
    assert_eq!(h.tab(0).cursor, Some(1 + rows));
    h.key(Key::ArrowLeft);
    assert_eq!(h.tab(0).cursor, Some(1));
    // 一般滾輪＝水平捲動
    let before = h.rect("p0.item.f001.txt").left();
    let bg = h.rect("p0.bg");
    h.wheel(bg.center(), -300.0, Modifiers::NONE);
    let after = testhook::get("p0.item.f001.txt").map(|r| r.left()).unwrap_or(f32::NEG_INFINITY);
    assert!(after < before, "滾輪應往右捲動 {} -> {}", before, after);
    // 框選在直向排列下也正確
    h.key(Key::Home);
    let a = h.rect("p0.item.f000.txt");
    let c = h.rect("p0.item.f002.txt");
    h.drag(Pos2::new(a.right() - 10.0, a.top() + 2.0), Pos2::new(c.right() - 12.0, c.center().y));
    assert_eq!(h.selected_names(0), vec!["f000.txt", "f001.txt", "f002.txt"]);
}

#[test]
fn tabs_drag_reorder_move_to_other_pane_ctrl_tab_and_reopen() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.newtab");
    h.dclick("p0.item.aaa_dir");
    h.settle();
    assert_eq!(h.app.panes[0].tabs.len(), 2);
    assert!(h.app.panes[0].tabs[1].path.ends_with("aaa_dir"));
    // 拖曳第二個分頁到最前面
    let t0 = h.rect("p0.tab.0");
    let t1 = h.rect("p0.tab.1");
    h.drag(t1.center(), Pos2::new(t0.left() + 5.0, t0.center().y));
    h.settle();
    assert!(h.app.panes[0].tabs[0].path.ends_with("aaa_dir"), "分頁應換到最前面");
    assert_eq!(h.app.panes[0].active, 0);
    // 拖到右側窗格
    let t0 = h.rect("p0.tab.0");
    let target = h.rect("p1.bg").center();
    h.drag(t0.center(), target);
    h.settle();
    assert_eq!(h.app.panes[0].tabs.len(), 1);
    assert_eq!(h.app.panes[1].tabs.len(), 2);
    assert!(h.app.panes[1].tab().path.ends_with("aaa_dir"));
    assert_eq!(h.app.active, 1);
    // 最後一個分頁不能拖走
    let t0 = h.rect("p0.tab.0");
    h.drag(t0.center(), h.rect("p1.bg").center());
    h.settle();
    assert_eq!(h.app.panes[0].tabs.len(), 1, "窗格至少保留一個分頁");
    // Ctrl+Tab／Ctrl+Shift+Tab
    h.click("p1.item.inner.txt");
    assert_eq!(h.app.panes[1].active, 1);
    h.keym(CTRL, Key::Tab);
    assert_eq!(h.app.panes[1].active, 0);
    h.keym(CTRL_SHIFT, Key::Tab);
    assert_eq!(h.app.panes[1].active, 1);
    // Ctrl+W 關閉、Ctrl+Shift+T 重新開啟
    h.keym(CTRL, Key::W);
    assert_eq!(h.app.panes[1].tabs.len(), 1);
    h.keym(CTRL_SHIFT, Key::T);
    h.settle();
    assert_eq!(h.app.panes[1].tabs.len(), 2);
    assert!(h.app.panes[1].tab().path.ends_with("aaa_dir"), "重新開啟剛關閉的分頁");
}

#[test]
fn address_bar_autocomplete_with_keys_click_and_env_vars() {
    let d = data();
    std::fs::create_dir(d.path().join("aab_other")).unwrap();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file01.txt");
    h.keym(CTRL, Key::L);
    assert!(h.tab(0).editing_addr);
    let base = format!("{}{}", d.path().display(), std::path::MAIN_SEPARATOR);
    h.typ(&format!("{}aa", base));
    assert_eq!(h.tab(0).addr_sugg, vec!["aaa_dir", "aab_other"]);
    h.key(Key::ArrowDown);
    h.key(Key::ArrowDown);
    assert_eq!(h.tab(0).addr_sel, Some(1));
    h.key(Key::Tab);
    assert!(h.tab(0).editing_addr, "Tab 補全後仍在編輯");
    assert!(h.tab(0).addr.ends_with(&format!("aab_other{}", std::path::MAIN_SEPARATOR)), "{}", h.tab(0).addr);
    h.key(Key::Enter);
    h.settle();
    assert!(h.tab(0).path.ends_with("aab_other"));
    // 用滑鼠點建議
    h.keym(CTRL, Key::L);
    h.typ(&format!("{}bb", base));
    assert_eq!(h.tab(0).addr_sugg, vec!["bbb_dir"]);
    h.click("p0.sugg.0");
    assert!(h.tab(0).addr.ends_with(&format!("bbb_dir{}", std::path::MAIN_SEPARATOR)));
    h.key(Key::Enter);
    h.settle();
    assert!(h.tab(0).path.ends_with("bbb_dir"));
    // 環境變數
    std::env::set_var("FASTFM_T_DIR", d.path());
    h.keym(CTRL, Key::L);
    h.typ(&format!("%FASTFM_T_DIR%{}aaa", std::path::MAIN_SEPARATOR));
    assert_eq!(h.tab(0).addr_sugg, vec!["aaa_dir"]);
    h.key(Key::Enter); // 沒選建議時直接前往輸入的路徑（不存在 → 狀態訊息）
    h.settle();
    assert!(h.tab(0).path.ends_with("bbb_dir"));
    h.keym(CTRL, Key::L);
    h.typ("%FASTFM_T_DIR%");
    h.key(Key::Enter);
    h.settle();
    assert_eq!(h.tab(0).path, d.path(), "%VAR% 應展開");
}

#[test]
fn search_filter_popup_dirs_only_and_content_search() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.filter");
    h.click("p0.filter.dirs");
    assert!(h.tab(0).filter_ui.dirs_only);
    h.click("p0.filter.run");
    h.settle();
    assert_eq!(h.tab(0).mode, Mode::Search);
    let mut names: Vec<String> = h.tab(0).entries.iter().map(|e| e.name().into_owned()).collect();
    names.sort();
    assert_eq!(names, vec!["aaa_dir", "bbb_dir"]);
    // 改成搜尋檔案內容
    h.click("p0.filter");
    h.click("p0.filter.clear");
    h.click("p0.filter.content");
    assert!(h.tab(0).filter_ui.content && !h.tab(0).filter_ui.dirs_only);
    h.click("p0.filter.kind.文件");
    assert_eq!(h.tab(0).filter_ui.kind, Some(KindCat::Document));
    h.key(Key::Escape);
    h.click("p0.search");
    h.typ("hello 2");
    h.key(Key::Enter);
    h.settle();
    let mut names: Vec<String> = h.tab(0).entries.iter().map(|e| e.name().into_owned()).collect();
    names.sort();
    assert_eq!(names.len(), 11, "{:?}", names); // file02, file20..29
    assert!(names.contains(&"file02.txt".to_string()) && names.contains(&"file29.txt".to_string()));
}

fn make_zip(dir: &Path) -> std::path::PathBuf {
    let src = dir.join("zsrc");
    std::fs::create_dir_all(src.join("內層")).unwrap();
    std::fs::write(src.join("說明.txt"), "壓縮檔內的說明").unwrap();
    std::fs::write(src.join("內層").join("a.rs"), "fn main(){}").unwrap();
    let z = dir.join("pack.zip");
    fastfm_core::archive::compress(&[src.join("說明.txt"), src.join("內層")], &z, &Default::default()).unwrap();
    std::fs::remove_dir_all(&src).unwrap();
    z
}

#[test]
fn zip_browse_preview_extract_and_compress() {
    let d = data();
    let z = make_zip(d.path());
    let mut h = H::new(d.path(), d.path());
    h.app.s.show_preview = true;
    h.dclick("p0.item.pack.zip");
    h.settle();
    assert_eq!(h.tab(0).path, z);
    assert!(h.tab(0).in_zip);
    let mut names: Vec<String> = h.tab(0).entries.iter().map(|e| e.name().into_owned()).collect();
    names.sort();
    assert_eq!(names, vec!["內層", "說明.txt"]);
    // 預覽壓縮檔內的文字
    h.click("p0.item.說明.txt");
    for _ in 0..100 {
        h.frame(vec![]);
        if h.app.preview().text_encoding().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.app.preview().text_encoding(), Some("UTF-8"));
    // 壓縮檔內不能刪除
    h.key(Key::Delete);
    assert!(h.app.confirm.is_none(), "壓縮檔內不應出現刪除確認");
    // 進入內層資料夾、開啟檔案（先解到暫存）
    h.dclick("p0.item.內層");
    h.settle();
    assert!(h.tab(0).path.ends_with("內層"));
    h.dclick("p0.item.a.rs");
    h.settle();
    assert!(h.app.log_actions.iter().any(|a| a == "open-zip 內層/a.rs"), "{:?}", h.app.log_actions);
    assert!(h.app.status.contains("已取出"), "{}", h.app.status);
    // 回到上兩層，右鍵解壓縮到資料夾
    h.click("p0.up");
    h.click("p0.up");
    h.settle();
    assert_eq!(h.tab(0).path, d.path());
    h.rclick("p0.item.pack.zip");
    h.click("menu.解壓縮全部到「pack」");
    h.settle();
    assert_eq!(std::fs::read_to_string(d.path().join("pack").join("說明.txt")).unwrap(), "壓縮檔內的說明");
    assert!(d.path().join("pack").join("內層").join("a.rs").exists());
    // 多選後壓縮成 zip
    h.click("p0.item.file01.txt");
    h.mods = CTRL;
    h.click("p0.item.file02.txt");
    h.mods = Modifiers::NONE;
    h.rclick("p0.item.file02.txt");
    h.click("menu.壓縮成 ZIP 檔");
    h.settle();
    let made = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".zip") && n != "pack.zip").collect::<Vec<_>>();
    assert_eq!(made.len(), 1, "{:?}", made);
    let idx = fastfm_core::archive::ZipIndex::open(&d.path().join(&made[0])).unwrap();
    assert_eq!(idx.children("").len(), 2);
}

#[test]
fn conflict_dialog_keep_both_skip_all_and_undo_move() {
    let a = data();
    let b = tempfile::tempdir().unwrap();
    std::fs::write(b.path().join("file03.txt"), "old").unwrap();
    std::fs::write(b.path().join("file04.txt"), "old4").unwrap();
    let mut h = H::new(a.path(), b.path());
    h.click("p0.item.file03.txt");
    h.mods = CTRL;
    h.click("p0.item.file05.txt");
    h.mods = Modifiers::NONE;
    let r = h.rect("p0.item.file03.txt");
    h.drag(Pos2::new(r.left() + 50.0, r.center().y), h.rect("p1.bg").center());
    h.settle();
    assert!(h.app.conflict_pending(), "同名應跳出衝突對話框");
    h.click("conflict.keepboth");
    h.settle();
    assert_eq!(std::fs::read_to_string(b.path().join("file03.txt")).unwrap(), "old");
    assert!(b.path().join("file03 (2).txt").exists() && b.path().join("file05.txt").exists());
    assert!(!a.path().join("file03.txt").exists(), "同磁碟預設移動");
    // 復原移動（指令列按鈕）
    h.click("cmd.undo");
    h.settle();
    assert!(a.path().join("file03.txt").exists() && a.path().join("file05.txt").exists());
    assert!(!b.path().join("file03 (2).txt").exists());
    // Ctrl 複製兩個衝突檔案：略過＋全部套用
    h.click("p0.item.file03.txt");
    h.mods = CTRL;
    h.click("p0.item.file04.txt");
    let r = h.rect("p0.item.file03.txt");
    h.drag(Pos2::new(r.left() + 50.0, r.center().y), h.rect("p1.bg").center());
    h.mods = Modifiers::NONE;
    h.settle();
    assert!(h.app.conflict_pending());
    h.click("conflict.all");
    h.click("conflict.skip");
    h.settle();
    assert!(!h.app.conflict_pending(), "全部套用後不再詢問");
    assert_eq!(std::fs::read_to_string(b.path().join("file04.txt")).unwrap(), "old4");
    assert!(a.path().join("file03.txt").exists(), "複製不動來源");
    assert!(h.app.log_actions.iter().any(|x| x == "conflict Skip all=true"));
}

#[test]
fn job_progress_pause_resume_and_cancel() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::write(a.path().join("big.bin"), vec![1u8; 3 << 20]).unwrap();
    let mut h = H::new(a.path(), b.path());
    h.app.job_start_paused = true;
    let r = h.rect("p0.item.big.bin");
    h.mods = CTRL;
    h.drag(Pos2::new(r.left() + 40.0, r.center().y), h.rect("p1.bg").center());
    h.mods = Modifiers::NONE;
    for _ in 0..5 {
        h.frame(vec![]);
    }
    assert!(h.app.job_running());
    h.rect("job.pause");
    h.click("job.cancel");
    for _ in 0..100 {
        h.frame(vec![]);
        if !h.app.job_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!h.app.job_running());
    assert!(h.app.status.contains("已取消"), "{}", h.app.status);
    assert!(!b.path().join("big.bin").exists(), "取消後不留半成品");
    // 再一次：按「繼續」後完成
    let r = h.rect("p0.item.big.bin");
    h.mods = CTRL;
    h.drag(Pos2::new(r.left() + 40.0, r.center().y), h.rect("p1.bg").center());
    h.mods = Modifiers::NONE;
    for _ in 0..5 {
        h.frame(vec![]);
    }
    h.click("job.pause");
    h.app.job_start_paused = false;
    h.settle();
    assert_eq!(std::fs::metadata(b.path().join("big.bin")).unwrap().len(), 3 << 20);
}

#[test]
fn undo_rename_and_new_folder_needs_confirm() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file05.txt");
    h.key(Key::F2);
    h.keym(CTRL, Key::A);
    h.typ("改名.txt");
    h.key(Key::Enter);
    h.settle();
    assert!(d.path().join("改名.txt").exists());
    h.keym(CTRL, Key::Z);
    h.settle();
    assert!(d.path().join("file05.txt").exists() && !d.path().join("改名.txt").exists(), "Ctrl+Z 復原改名");
    // 新資料夾 → 復原需要確認（送回收筒），按取消就不動
    h.keym(CTRL_SHIFT, Key::N);
    h.settle();
    h.key(Key::Escape);
    let nf = std::fs::read_dir(d.path()).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("新資料夾")).map(|e| e.path());
    let nf = nf.expect("應建立新資料夾");
    h.keym(CTRL, Key::Z);
    assert!(matches!(h.app.confirm, Some(Confirm::Undo(_))), "復原新資料夾要先確認");
    h.click("confirm.no");
    assert!(nf.exists());
}

#[test]
fn ctrl_wheel_icon_size_toggles_and_folder_view_memory() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("status.grid");
    let before = h.app.s.icon_size;
    let bg = h.rect("p0.bg").center();
    h.wheel(bg, 120.0, CTRL);
    assert!(h.app.s.icon_size > before, "Ctrl+滾輪放大圖示 {} -> {}", before, h.app.s.icon_size);
    h.wheel(bg, -400.0, CTRL);
    assert!(h.app.s.icon_size < before);
    h.click("status.details");
    let rh = h.app.s.row_height;
    h.wheel(bg, 120.0, CTRL);
    assert!(h.app.s.row_height > rh, "詳細資料檢視 Ctrl+滾輪調整列高");
    // Ctrl+H 隱藏的項目、Ctrl+Shift+H 副檔名
    h.click("p0.item.file01.txt");
    h.keym(CTRL, Key::H);
    assert!(h.app.s.show_hidden);
    h.keym(CTRL_SHIFT, Key::H);
    assert!(!h.app.s.show_ext);
    // 多選顯示總大小
    h.mods = CTRL;
    h.click("p0.item.file02.txt");
    h.mods = Modifiers::NONE;
    h.frame(vec![]);
    h.rect("status.selection");
    // 每資料夾記住檢視
    h.app.s.remember_folder_view = true;
    h.click("status.grid");
    h.frame(vec![]);
    h.dclick("p0.item.aaa_dir");
    h.settle();
    h.click("status.list");
    h.frame(vec![]);
    h.click("p0.back");
    h.settle();
    assert_eq!(h.tab(0).view_mode, ViewMode::Grid, "回到上層恢復大圖示");
    h.click("p0.fwd");
    h.settle();
    assert_eq!(h.tab(0).view_mode, ViewMode::List, "子資料夾記得清單檢視");
}

#[test]
fn preview_gif_animation_big5_text_and_audio_fallback() {
    let d = tempfile::tempdir().unwrap();
    let mut data = Vec::new();
    {
        let mut enc = image::codecs::gif::GifEncoder::new(&mut data);
        for i in 0..3u8 {
            let img = image::RgbaImage::from_pixel(16, 16, image::Rgba([i * 80, 0, 0, 255]));
            enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(80, 1))).unwrap();
        }
    }
    std::fs::write(d.path().join("anim.gif"), data).unwrap();
    let (big5, _, _) = encoding_rs::BIG5.encode("繁體中文的設定檔，內容用 Big5 編碼存檔。");
    std::fs::write(d.path().join("big5.txt"), &*big5).unwrap();
    std::fs::write(d.path().join("song.mp3"), vec![0u8; 100]).unwrap();
    let mut h = H::new(d.path(), d.path());
    h.app.s.show_preview = true;
    h.click("p0.item.anim.gif");
    for _ in 0..200 {
        h.frame(vec![]);
        if h.app.preview().anim_frames() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.app.preview().anim_frames(), 3);
    assert!(h.app.preview().is_animating());
    h.click("preview.anim");
    assert!(!h.app.preview().is_animating(), "按鈕可暫停動畫");
    h.click("p0.item.big5.txt");
    for _ in 0..200 {
        h.frame(vec![]);
        if h.app.preview().text_encoding().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.app.preview().anim_frames(), 0, "離開 GIF 後釋放影格");
    assert_eq!(h.app.preview().text_encoding(), Some("Big5"));
    h.click("p0.item.song.mp3");
    h.settle();
    assert_eq!(h.app.preview().kind(), crate::preview::Kind::Audio);
    h.wait_until(|_| testhook::get("preview.play").is_some());
    h.click("preview.play");
    assert!(h.app.preview().player_error().is_some(), "非 Windows／無法播放時顯示訊息，不當機");
    // 關閉預覽窗釋放資源
    h.keym(Modifiers::NONE, Key::F3);
    h.frame(vec![]);
    assert!(h.app.preview().path.is_none());
}

#[test]
fn preview_panel_width_stable_with_long_path() {
    let d = tempfile::tempdir().unwrap();
    let deep = d.path().join("非常長的資料夾名稱_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("很長的檔名_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.txt"), "x".repeat(800)).unwrap();
    let mut h = H::new(&deep, &deep);
    h.app.s.show_preview = true;
    h.settle();
    let w0 = h.rect("preview.panel").width();
    h.click("p0.item.很長的檔名_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.txt");
    for _ in 0..50 {
        h.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    let w1 = h.rect("preview.panel").width();
    eprintln!("panel {} {} pref {}", w0, w1, h.app.s.preview_width);
    assert!((w1 - w0).abs() < 2.0, "預覽面板不應被長路徑撐寬：{} -> {}", w0, w1);
}

// ───────── 本輪新增：分組、額外欄位、本機頁、資源回收筒、預設檔案管理員、文件預覽、真實圖示 ─────────

fn group_labels(t: &Tab) -> Vec<String> {
    t.groups.iter().map(|g| g.label.clone()).collect()
}

#[test]
fn group_by_menu_header_collapse_and_settings_default() {
    let d = data();
    std::fs::write(d.path().join("photo.png"), "x").unwrap();
    let mut h = H::new(d.path(), d.path());
    // 空白處右鍵 → 分組依據 → 類型
    let bg = h.rect("p0.bg");
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Secondary);
    h.click("menu.bg.分組依據");
    h.click("menu.group.類型");
    h.settle();
    let t = h.tab(0);
    assert_eq!(t.group_by, GroupBy::Kind);
    assert!(t.group_explicit);
    let labels = group_labels(t);
    assert_eq!(labels[0], "資料夾", "資料夾組排第一：{:?}", labels);
    assert!(labels.len() >= 3, "{:?}", labels);
    let n_all = t.view.len();
    // 第一個項目在標題下方
    let hdr = h.rect("p0.group.資料夾");
    let first = h.rect("p0.item.aaa_dir");
    assert!(first.top() >= hdr.bottom() - 1.0, "項目應在分組標題下方");
    // 點標題收合：資料夾從 view 移除
    h.click("p0.group.資料夾");
    h.settle();
    assert!(h.tab(0).collapsed.contains("資料夾"));
    assert_eq!(h.tab(0).view.len(), n_all - 2);
    assert!(h.tab(0).view.iter().all(|&i| !h.tab(0).entries[i as usize].is_dir));
    // 收合的組標題還在，點一下展開
    h.click("p0.group.資料夾");
    h.settle();
    assert_eq!(h.tab(0).view.len(), n_all);
    // 鍵盤移動到下一組時捲動正常（不 panic）
    for _ in 0..40 {
        h.key(Key::ArrowDown);
    }
    assert!(h.tab(0).cursor.is_some());
    // 設定的預設分組：套用到沒有自己選過的分頁（右窗格）
    h.app.s.group_by = GroupBy::Modified.code();
    h.settle();
    assert_eq!(h.tab(1).group_by, GroupBy::Modified);
    assert_eq!(h.tab(0).group_by, GroupBy::Kind, "自己選過的分頁不受預設影響");
    assert!(group_labels(h.tab(1)).contains(&"今天".to_string()), "{:?}", group_labels(h.tab(1)));
    // 清單檢視不分組
    h.app.panes[1].tab_mut().view_mode = ViewMode::List;
    h.settle();
    assert!(h.tab(1).groups.is_empty());
    // 大圖示：分組 + 標題
    h.app.panes[0].tab_mut().view_mode = ViewMode::Grid;
    h.settle();
    assert!(!h.tab(0).groups.is_empty());
    let hdr = h.rect("p0.group.資料夾");
    let first = h.rect("p0.item.aaa_dir");
    assert!(first.top() >= hdr.bottom() - 1.0);
}

#[test]
fn extra_columns_from_header_menu_read_image_dimensions() {
    let d = data();
    image::RgbaImage::new(7, 3).save(d.path().join("aaa.png")).unwrap();
    let mut h = H::new(d.path(), d.path());
    h.rclick("p0.hdr.名稱");
    h.click("menu.col.尺寸");
    h.click("menu.col.屬性");
    h.key(Key::Escape);
    assert_eq!(h.app.s.columns.extras, vec![13, 12]);
    let p = d.path().join("aaa.png");
    let mut dims = None;
    for _ in 0..200 {
        h.frame(vec![]);
        if let Some(pr) = h.app.props.get(&p) {
            dims = pr.dims.clone();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(dims.as_deref(), Some("7 x 3"));
    h.rect("p0.hdr.尺寸");
    h.rect("p0.hdr.屬性");
    // 也能從設定頁關掉
    h.app.show_settings = true;
    h.app.settings_page = SettingsPage::Columns;
    h.settle();
    h.click("settings.col.尺寸");
    assert_eq!(h.app.s.columns.extras, vec![12]);
}

#[test]
fn this_pc_page_tiles_and_address_bar() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("nav.本機");
    h.settle();
    let t = h.tab(0);
    assert!(platform::is_root_view(&t.path));
    assert!(!t.drive_info.is_empty(), "應讀到磁碟資訊");
    let (dp, di) = t.drive_info.iter().next().map(|(a, b)| (a.clone(), b.clone())).unwrap();
    assert!(di.total.unwrap_or(0) > 0, "容量");
    assert!(group_labels(t).contains(&"裝置和磁碟機".to_string()), "{:?}", group_labels(t));
    let name = dp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dp.display().to_string());
    let tile = h.rect(&format!("p0.item.{}", name));
    assert!((tile.height() - crate::pane::TILE_H).abs() < 1.0, "磁碟磚高度");
    // 雙擊磁碟進入
    h.dclick(&format!("p0.item.{}", name));
    h.settle();
    assert_eq!(h.tab(0).path, dp);
    // 網址列輸入「本機」回來
    h.click_addr("p0.addr");
    h.typ("本機");
    h.key(Key::Enter);
    h.settle();
    assert!(platform::is_root_view(&h.tab(0).path));
    // UNC 伺服器（非 Windows 會顯示錯誤，但不能卡住或當成一般資料夾）
    h.click_addr("p0.addr");
    h.typ(r"\\nas");
    h.key(Key::Enter);
    h.settle();
    assert_eq!(h.tab(0).path, PathBuf::from(r"\\nas"));
    assert!(!h.tab(0).loading);
    h.click("p0.up");
    h.settle();
    assert!(platform::is_root_view(&h.tab(0).path), "\\\\server 上一層回到本機");
}

#[test]
fn recycle_bin_browse_restore_conflict_purge_twice_confirm_and_empty() {
    use fastfm_core::recycle::FakeBin;
    let d = data();
    let store = tempfile::tempdir().unwrap();
    let fb = Arc::new(FakeBin::new(store.path().to_path_buf()));
    for (i, n) in ["file01.txt", "file02.txt", "file03.txt"].iter().enumerate() {
        fb.put(&d.path().join(n), 1_700_000_000 + i as i64).unwrap();
    }
    std::fs::write(d.path().join("file02.txt"), "new").unwrap();
    let mut h = H::new(d.path(), d.path());
    crate::recyclebin::set_bin(fb.clone());
    h.settle();
    // 網址列輸入「資源回收筒」
    h.click_addr("p0.addr");
    h.settle();
    h.typ("資源回收筒");
    h.key(Key::Enter);
    h.settle();
    h.wait_until(|h| h.tab(0).in_bin && h.tab(0).entries.len() == 3);
    assert!(h.tab(0).in_bin, "path={:?} err={:?} status={} tstatus={} addr={:?} editing={}", h.tab(0).path, h.tab(0).error, h.app.status, h.tab(0).status, h.tab(0).addr, h.tab(0).editing_addr);
    assert_eq!(h.tab(0).entries.len(), 3);
    h.rect("p0.hdr.原始位置");
    h.rect("p0.hdr.刪除日期");
    // 雙擊不會開啟、Enter 不會進入
    h.dclick("p0.item.file01.txt");
    assert!(h.tab(0).in_bin);
    assert!(!h.app.log_actions.iter().any(|a| a.starts_with("open")));
    // 右鍵 → 還原
    h.rclick("p0.item.file01.txt");
    h.click("menu.還原");
    h.settle();
    assert!(d.path().join("file01.txt").exists(), "應還原到原位置");
    assert_eq!(fb.items.lock().unwrap().len(), 2);
    assert_eq!(h.tab(0).entries.len(), 2, "回收筒分頁自動重新整理");
    // 衝突 → 保留兩者
    h.rclick("p0.item.file02.txt");
    h.click("menu.還原");
    h.settle();
    assert!(h.app.conflict_pending(), "原位置已有同名檔案要詢問");
    h.click("conflict.keepboth");
    h.settle();
    assert_eq!(std::fs::read_to_string(d.path().join("file02.txt")).unwrap(), "new");
    assert!(d.path().join("file02 (2).txt").exists());
    // Delete＝永久刪除，要二次確認；Enter 不會直接確認
    h.click("p0.item.file03.txt");
    h.key(Key::Delete);
    assert!(matches!(h.app.confirm, Some(Confirm::Purge { stage: 0, .. })));
    h.key(Key::Enter);
    assert!(matches!(h.app.confirm, Some(Confirm::Purge { stage: 0, .. })), "Enter 不能確認永久刪除");
    h.click("confirm.yes");
    assert!(matches!(h.app.confirm, Some(Confirm::Purge { stage: 1, .. })), "需要第二次確認");
    h.click("confirm.no");
    h.settle();
    assert_eq!(fb.items.lock().unwrap().len(), 1, "取消後不刪除");
    h.click("p0.item.file03.txt");
    h.key(Key::Delete);
    h.click("confirm.yes");
    h.settle();
    h.click("confirm.yes");
    h.settle();
    assert_eq!(fb.items.lock().unwrap().len(), 0);
    // 清空：空白處右鍵 → 清空資源回收筒 → 二次確認
    fb.put(&d.path().join("file04.txt"), 1_700_000_500).unwrap();
    fb.put(&d.path().join("file05.txt"), 1_700_000_600).unwrap();
    h.app.panes[0].tab_mut().reload(&h.ctx.clone());
    h.settle();
    let bg = h.rect("p0.bg");
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Secondary);
    h.click("menu.bg.清空資源回收筒");
    assert!(matches!(h.app.confirm, Some(Confirm::EmptyBin { stage: 0 })));
    h.click("confirm.yes");
    assert!(matches!(h.app.confirm, Some(Confirm::EmptyBin { stage: 1 })));
    h.settle();
    h.click("confirm.yes");
    h.settle();
    assert!(fb.items.lock().unwrap().is_empty(), "status={} log={:?}", h.app.status, h.app.log_actions);
    assert!(h.app.log_actions.iter().any(|a| a == "bin empty"));
    // 一般資料夾的刪除仍然只送回收筒並確認（不是永久刪除）
    h.click("nav.本機");
    h.settle();
    h.app.panes[0].tab_mut().navigate(d.path().to_path_buf(), &h.ctx.clone());
    h.settle();
    h.click("p0.item.file06.txt");
    h.key(Key::Delete);
    assert!(matches!(h.app.confirm, Some(Confirm::Trash { .. })));
    h.click("confirm.no");
    crate::recyclebin::set_bin(Arc::new(fastfm_core::recycle::SysBin));
}

#[test]
fn default_file_manager_toggle_confirm_and_restore() {
    let appdata = tempfile::tempdir().unwrap();
    std::env::set_var("APPDATA", appdata.path());
    let d = data();
    let mut h = H::new(d.path(), d.path());
    // 原本的值（例如其他程式設的）
    h.app.reg.set(r"Software\Classes\Directory\shell", "", "none").unwrap();
    h.app.show_settings = true;
    h.app.settings_page = SettingsPage::Behavior;
    h.settle();
    h.click("settings.default_fm");
    assert!(matches!(h.app.confirm, Some(Confirm::DefaultFm)), "啟用前要說明並確認");
    h.click("confirm.no");
    assert!(!crate::fmreg::is_enabled(&*h.app.reg));
    // 測試執行檔不在安裝位置：「用目前位置」（alt）直接指向自己
    h.click("settings.default_fm");
    h.click("confirm.alt");
    h.settle();
    assert!(crate::fmreg::is_enabled(&*h.app.reg), "status={}", h.app.status);
    assert_eq!(h.app.reg.get(r"Software\Classes\Directory\shell", "").as_deref(), Some("fastfm"));
    assert!(h.app.reg.get(r"Software\Classes\Directory\shell\fastfm\command", "").unwrap().ends_with("\"%1\""));
    assert!(crate::fmreg::backup_file().starts_with(appdata.path()) && crate::fmreg::backup_file().exists(), "要先備份原值");
    let script = std::fs::read(crate::fmreg::restore_script_file()).unwrap();
    assert_eq!(&script[..2], &[0xFF, 0xFE], "備用還原檔是 UTF-16 .reg");
    h.click("settings.restore_explorer");
    h.settle();
    assert!(!crate::fmreg::is_enabled(&*h.app.reg), "status={} log={:?}", h.app.status, h.app.log_actions);
    assert_eq!(h.app.reg.get(r"Software\Classes\Directory\shell", "").as_deref(), Some("none"), "還原成原本的值");
    assert!(h.app.reg.get(r"Software\Classes\Directory\shell\fastfm\command", "").is_none());
    assert!(!crate::fmreg::backup_file().exists());
    assert!(!crate::fmreg::restore_script_file().exists());
    // 「安裝並設為預設（建議）」：複製到 %LOCALAPPDATA%\Programs\fastfm 再指向那份
    let local = tempfile::tempdir().unwrap();
    std::env::set_var("LOCALAPPDATA", local.path());
    h.click("settings.default_fm");
    h.click("confirm.yes");
    h.settle();
    let inst = local.path().join("Programs").join("fastfm").join("fastfm.exe");
    assert!(inst.exists(), "status={}", h.app.status);
    assert_eq!(fastfm_core::defaultfm::registered_exe(&*h.app.reg), Some(inst.clone()));
    assert!(h.app.status.contains("已安裝到"), "{}", h.app.status);
    // 備份檔被刪也要能一鍵還原
    std::fs::remove_file(crate::fmreg::backup_file()).unwrap();
    h.click("settings.restore_explorer");
    h.settle();
    assert!(!fastfm_core::defaultfm::any_registration(&*h.app.reg), "status={}", h.app.status);
    std::env::remove_var("LOCALAPPDATA");
    std::env::remove_var("APPDATA");
}

#[test]
fn document_preview_falls_back_to_open_button_and_icons_toggle() {
    let d = data();
    std::fs::write(d.path().join("report.docx"), b"PK\x03\x04 not really").unwrap();
    let mut h = H::new(d.path(), d.path());
    h.app.s.show_preview = true;
    h.settle();
    h.click("p0.item.report.docx");
    h.settle();
    assert_eq!(h.app.preview().path.as_deref(), Some(d.path().join("report.docx").as_path()));
    if !cfg!(windows) {
        assert!(h.app.preview().handler.is_none());
    }
    h.rect("preview.open");
    // 設定 → 外觀 → 關閉真實圖示
    h.app.show_settings = true;
    h.app.settings_page = SettingsPage::Look;
    h.settle();
    assert!(h.app.s.shell_icons);
    h.click("settings.shell_icons");
    assert!(!h.app.s.shell_icons);
    h.click("settings.shell_icons");
    assert!(h.app.s.shell_icons);
}

fn idx_data() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for i in 0..20 {
        let sub = d.path().join(format!("專案{:02}", i));
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join(format!("報告{:02}.txt", i)), format!("內容 {}", i)).unwrap();
        std::fs::write(sub.join(format!("Photo{:02}.JPG", i)), "x").unwrap();
    }
    std::fs::write(d.path().join("專案03").join("吳家文件.docx"), "吳").unwrap();
    std::fs::write(d.path().join("專案07").join("吳某筆記.txt"), "needle here").unwrap();
    d
}

fn names(t: &Tab) -> Vec<String> {
    let mut v: Vec<String> = t.entries.iter().map(|e| e.name().into_owned()).collect();
    v.sort();
    v
}

fn idx_ready(h: &mut H) {
    h.wait_until(|h| h.app.idx.is_ready() && h.app.idx.status().phase == crate::idxsvc::Phase::Ready);
    assert!(h.app.idx.is_ready(), "索引要建好：{:?}", h.app.idx.status().phase);
}

#[test]
fn index_search_root_view_subtree_live_typing_and_content() {
    let d = idx_data();
    let store = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), d.path());
    let ctx = h.ctx.clone();
    h.app.enable_index_for_test(vec![d.path().to_path_buf()], store.path().join("files.idx"), &ctx);
    idx_ready(&mut h);
    assert!(store.path().join("files.idx").exists(), "建好要存檔");
    // 1. 「本機」直接搜尋（以前會被擋）→ 用索引
    h.click("nav.本機");
    h.settle();
    assert!(platform::is_root_view(&h.tab(0).path));
    h.click("p0.search");
    h.typ("吳"); // 不按 Enter：索引就緒時邊打邊出
    h.wait_until(|h| h.tab(0).mode == Mode::Search && !h.tab(0).loading && h.tab(0).live_due.is_none());
    assert_eq!(h.tab(0).mode, Mode::Search);
    assert_eq!(names(h.tab(0)), vec!["吳家文件.docx", "吳某筆記.txt"]);
    assert!(h.tab(0).status.contains("索引"), "{}", h.tab(0).status);
    // 2. 邊打邊出：再打一個字
    h.typ("家");
    h.wait_until(|h| !h.tab(0).loading && h.tab(0).live_due.is_none() && h.tab(0).entries.len() == 1);
    assert_eq!(names(h.tab(0)), vec!["吳家文件.docx"]);
    // 3. 子資料夾內搜尋只找該子樹；不分大小寫、萬用字元
    let sub = d.path().join("專案05");
    h.click_addr("p1.addr");
    h.typ(&sub.display().to_string());
    h.key(Key::Enter);
    h.settle();
    h.click("p1.search");
    h.typ("*.jpg");
    h.key(Key::Enter);
    h.settle();
    assert_eq!(names(h.tab(1)), vec!["Photo05.JPG"]);
    // 4. 內容搜尋也走索引的檔案清單
    h.app.panes[0].tab_mut().search_text.clear();
    h.click("nav.本機");
    h.settle();
    h.click("p0.filter");
    h.click("p0.filter.content");
    h.key(Key::Escape);
    h.click("p0.search");
    h.typ("needle");
    h.key(Key::Enter);
    h.settle();
    assert_eq!(names(h.tab(0)), vec!["吳某筆記.txt"]);
    // 5. 關掉閃電＝直接掃描（結果相同，狀態列不提索引）
    h.app.panes[0].tab_mut().filter_ui.content = false;
    h.app.panes[0].tab_mut().use_index = false;
    let sub3 = d.path().join("專案03");
    h.click_addr("p0.addr");
    h.typ(&sub3.display().to_string());
    h.key(Key::Enter);
    h.settle();
    h.click("p0.search");
    h.keym(Modifiers::CTRL, Key::A);
    h.typ("吳");
    h.key(Key::Enter);
    h.settle();
    assert_eq!(names(h.tab(0)), vec!["吳家文件.docx"]);
    assert!(h.tab(0).status.contains("掃描"), "{}", h.tab(0).status);
    h.app.idx.stop();
}

#[test]
fn index_follows_file_changes_and_settings_page() {
    let d = idx_data();
    let store = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), d.path());
    let ctx = h.ctx.clone();
    h.app.enable_index_for_test(vec![d.path().to_path_buf()], store.path().join("files.idx"), &ctx);
    idx_ready(&mut h);
    let find = |h: &H, q: &str| -> Vec<String> {
        let hd = h.app.idx.handle();
        let g = hd.shared.read().unwrap();
        let q = fastfm_core::search::SearchQuery { pattern: q.into(), mode: fastfm_core::search::MatchMode::Substring, case_sensitive: false };
        let out = g.search(&q, None, &fastfm_core::filter::EntryFilter::default(), 100, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        let mut v: Vec<String> = out.ents.iter().map(|e| e.name().into_owned()).collect();
        v.sort();
        v
    };
    // 監看：新增、改名、刪除、整個資料夾搬走
    std::fs::write(d.path().join("專案01").join("吳新增.md"), "x").unwrap();
    for _ in 0..400 {
        if find(&h, "吳新增").len() == 1 { break; }
        h.frame(vec![]);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(find(&h, "吳新增"), vec!["吳新增.md"], "新增的檔案要即時進索引");
    std::fs::rename(d.path().join("專案01").join("吳新增.md"), d.path().join("專案01").join("吳改名.md")).unwrap();
    std::fs::remove_file(d.path().join("專案03").join("吳家文件.docx")).unwrap();
    std::fs::rename(d.path().join("專案07"), d.path().join("搬走07")).unwrap();
    for _ in 0..400 {
        if find(&h, "吳") == vec!["吳改名.md", "吳某筆記.txt"] && find(&h, "搬走07").len() == 1 { break; }
        h.frame(vec![]);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(find(&h, "吳"), vec!["吳改名.md", "吳某筆記.txt"]);
    assert_eq!(find(&h, "搬走07"), vec!["搬走07"]);
    // 設定頁：狀態、需要時才載入、重建
    h.app.show_settings = true;
    h.app.settings_page = SettingsPage::Index;
    h.settle();
    let _ = h.rect("settings.index_status");
    h.click("settings.index_lazy");
    h.settle();
    assert!(h.app.s.index_lazy && h.app.idx.cfg.lazy);
    h.click("settings.index_lazy");
    h.settle();
    assert!(!h.app.s.index_lazy);
    h.click("settings.index_rebuild");
    h.frame(vec![]);
    idx_ready(&mut h);
    assert_eq!(find(&h, "吳"), vec!["吳改名.md", "吳某筆記.txt"], "重建後一致");
    // 加入另一個資料夾 → 套用並重建，兩邊都搜得到
    let d2 = tempfile::tempdir().unwrap();
    std::fs::write(d2.path().join("吳第二處.txt"), "x").unwrap();
    h.click("settings.index_add_text");
    h.typ(&d2.path().display().to_string());
    h.click("settings.index_add");
    let _ = h.rect(&format!("settings.index_drive.{}", d2.path().display()));
    h.click("settings.index_apply");
    h.frame(vec![]);
    idx_ready(&mut h);
    assert_eq!(h.app.s.index_roots.len(), 2, "{:?}", h.app.s.index_roots);
    assert_eq!(find(&h, "吳"), vec!["吳改名.md", "吳某筆記.txt", "吳第二處.txt"]);
    // 關閉索引 → 搜尋退回掃描
    h.click("settings.index_enabled");
    h.settle();
    h.wait_until(|h| !h.app.idx.running());
    assert!(!h.app.idx.is_ready());
    h.app.idx.stop();
}

// ───────────── 系統管理員權限提示 ─────────────

#[cfg(unix)]
fn set_mode(p: &Path, m: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
}

#[cfg(unix)]
fn protected() -> (tempfile::TempDir, std::path::PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let prot = t.path().join("Program Files");
    std::fs::create_dir(&prot).unwrap();
    std::fs::write(prot.join("舊設定.ini"), "x").unwrap();
    std::fs::write(prot.join("setup.exe"), "MZ").unwrap();
    set_mode(&prot, 0o555);
    (t, prot)
}

#[cfg(unix)]
fn fake_elev(allow: bool, unlock: Option<std::path::PathBuf>) -> Arc<crate::elevated::FakeElevator> {
    Arc::new(crate::elevated::FakeElevator {
        allow,
        before: Box::new(move || {
            if let Some(p) = &unlock {
                set_mode(p, 0o755);
            }
        }),
        calls: Mutex::new(vec![]),
    })
}

#[cfg(unix)]
fn copy_two_into(h: &mut H) {
    h.click("p0.item.file00.txt");
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.click("p0.item.file01.txt");
    h.key(Key::C);
    h.mods = Modifiers::NONE;
    let bg = h.rect("p1.bg");
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Primary);
    h.keym(Modifiers::CTRL | Modifiers::COMMAND, Key::V);
    h.settle();
}

#[cfg(unix)]
#[test]
fn admin_prompt_copy_continue_all_runs_one_elevation() {
    let d = data();
    let (_t, prot) = protected();
    if std::fs::write(prot.join("probe"), "").is_ok() {
        return; // root 無法模擬
    }
    let mut h = H::new(d.path(), &prot);
    let fe = fake_elev(true, Some(prot.clone()));
    h.app.elevator = fe.clone();
    copy_two_into(&mut h);
    assert!(h.app.admin_pending(), "存取被拒要先詢問，不能自動提權；status={}", h.app.status);
    assert!(fe.calls.lock().unwrap().is_empty(), "按繼續前不能提權");
    let _ = h.rect("admin.skip");
    let _ = h.rect("admin.cancel");
    h.click("admin.all");
    h.click("admin.continue");
    h.settle();
    h.wait_until(|h| !h.app.job_running());
    h.settle();
    assert_eq!(fe.calls.lock().unwrap().len(), 1, "套用全部＝只跳一次 UAC");
    assert_eq!(fe.calls.lock().unwrap()[0].ops.len(), 2);
    assert!(prot.join("file00.txt").exists() && prot.join("file01.txt").exists());
    assert!(h.app.status.contains("以系統管理員身分"), "{}", h.app.status);
    // 目標窗格重新整理後看得到
    h.wait_until(|h| h.tab(1).entries.iter().any(|e| e.name() == "file01.txt"));
    assert!(h.tab(1).entries.iter().any(|e| e.name() == "file01.txt"));
}

#[cfg(unix)]
#[test]
fn admin_prompt_uac_no_skip_and_cancel() {
    let d = data();
    let (_t, prot) = protected();
    if std::fs::write(prot.join("probe"), "").is_ok() {
        return;
    }
    let mut h = H::new(d.path(), &prot);
    // 1. UAC 按「否」→ 視為取消並說明
    let fe = fake_elev(false, None);
    h.app.elevator = fe.clone();
    copy_two_into(&mut h);
    h.click("admin.all");
    h.click("admin.continue");
    h.settle();
    h.wait_until(|h| !h.app.job_running());
    assert_eq!(fe.calls.lock().unwrap().len(), 1);
    assert!(h.app.status.contains("選了「否」"), "{}", h.app.status);
    assert!(!prot.join("file00.txt").exists());
    // 2. 略過第一項、第二項再問一次後取消
    let fe2 = fake_elev(true, Some(prot.clone()));
    h.app.elevator = fe2.clone();
    copy_two_into(&mut h);
    h.click("admin.skip");
    h.settle();
    assert!(h.app.admin_pending(), "沒勾套用全部 → 第二項還要再問");
    h.click("admin.cancel");
    h.settle();
    h.wait_until(|h| !h.app.job_running());
    assert!(fe2.calls.lock().unwrap().is_empty(), "取消就不提權");
    assert!(h.app.status.contains("已取消"), "{}", h.app.status);
    // 3. Esc＝取消
    copy_two_into(&mut h);
    assert!(h.app.admin_pending());
    h.key(Key::Escape);
    h.settle();
    h.wait_until(|h| !h.app.job_running());
    assert!(!h.app.admin_pending() && fe2.calls.lock().unwrap().is_empty());
    set_mode(&prot, 0o755);
}

#[cfg(unix)]
#[test]
fn admin_prompt_rename_new_folder_trash_and_run_as_admin_menu() {
    let (_t, prot) = protected();
    if std::fs::write(prot.join("probe"), "").is_ok() {
        return;
    }
    let mut h = H::new(&prot, &prot);
    let fe = fake_elev(true, Some(prot.clone()));
    h.app.elevator = fe.clone();
    // 右鍵 exe：以系統管理員身分執行
    h.rclick("p0.item.setup.exe");
    h.click("menu.以系統管理員身分執行");
    assert!(h.app.log_actions.iter().any(|a| a.starts_with("runas ") && a.ends_with("setup.exe")), "{:?}", h.app.log_actions);
    testhook::clear();
    h.frame(vec![]);
    h.rclick("p0.item.舊設定.ini");
    assert!(testhook::get("menu.開啟檔案的方式").is_some());
    assert!(testhook::get("menu.以系統管理員身分執行").is_none(), "一般檔案不顯示");
    h.key(Key::Escape);
    // 重新命名被拒 → 詢問（單一動作沒有「對所有項目套用」）→ 繼續
    h.click("p0.item.舊設定.ini");
    h.key(Key::F2);
    h.keym(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    h.frame(vec![Event::Text("新設定.ini".into())]);
    h.key(Key::Enter);
    h.settle();
    assert!(h.app.admin_pending(), "status={}", h.app.status);
    testhook::clear();
    h.frame(vec![]);
    assert!(testhook::get("admin.all").is_none());
    h.click("admin.continue");
    h.settle();
    h.wait_until(|h| prot.join("新設定.ini").exists() && h.app.busy.is_none());
    h.settle();
    assert!(prot.join("新設定.ini").exists(), "status={}", h.app.status);
    assert!(h.app.status.contains("以系統管理員身分重新命名"), "{}", h.app.status);
    // 新增資料夾被拒 → 略過
    set_mode(&prot, 0o555);
    h.keym(Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, Key::N);
    h.settle();
    assert!(h.app.admin_pending());
    h.click("admin.skip");
    assert!(h.app.status.contains("略過"), "{}", h.app.status);
    assert!(!prot.join("新資料夾").exists());
    // 新增資料夾 → 繼續
    h.keym(Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, Key::N);
    h.settle();
    h.click("admin.continue");
    h.wait_until(|h| prot.join("新資料夾").is_dir() && h.app.busy.is_none());
    assert!(prot.join("新資料夾").is_dir(), "status={}", h.app.status);
    // 送資源回收筒被拒 → 繼續（假的提權會打開權限後再送回收筒）
    set_mode(&prot, 0o555);
    let home_trash = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
    std::env::set_var("XDG_DATA_HOME", home_trash.path());
    h.app.panes[0].tab_mut().reload(&h.ctx.clone());
    h.settle();
    h.click("p0.item.setup.exe");
    h.click("cmd.delete");
    h.click("confirm.yes");
    h.settle();
    if h.app.admin_pending() {
        h.click("admin.continue");
        h.settle();
        h.wait_until(|h| !h.app.job_running());
        assert!(!prot.join("setup.exe").exists() || h.app.status.contains("失敗"), "status={}", h.app.status);
        if !prot.join("setup.exe").exists() {
            assert!(h.app.status.contains("其中 1 項以系統管理員身分"), "{}", h.app.status);
        }
    } else {
        eprintln!("此環境送回收筒沒有回報存取被拒：{}", h.app.status);
    }
    std::env::remove_var("XDG_DATA_HOME");
    set_mode(&prot, 0o755);
}

// ───────── 多視窗 ─────────

fn two_tabs(h: &mut H) {
    h.click("p0.newtab");
    h.settle();
    // 不靠雙擊時序（滿載時偶爾不算雙擊）：直接進資料夾
    let c = h.ctx.clone();
    let p = h.app.panes[0].tab().path.join("aaa_dir");
    h.app.panes[0].tab_mut().navigate(p, &c);
    h.settle();
    assert_eq!(h.app.panes[0].tabs.len(), 2);
    assert!(h.app.panes[0].tab().path.ends_with("aaa_dir"));
}

#[test]
fn multiwindow_ctrl_n_tab_menu_and_restore() {
    let d = data();
    let r = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), r.path());
    // Ctrl+N：新視窗開在目前資料夾
    h.keym(CTRL, Key::N);
    h.settle();
    assert_eq!(h.app.wins.len(), 1, "{:?}", h.app.log_actions);
    assert_eq!(h.app.wins[0].panes[0].tabs[0].path, d.path());
    assert_eq!(h.app.panes[0].tabs.len(), 1, "主視窗的分頁不動");
    // 分頁右鍵「移到新視窗」
    two_tabs(&mut h);
    h.rclick("p0.tab.1");
    h.click("tabmenu.0.newwin");
    h.settle();
    assert_eq!(h.app.wins.len(), 2);
    assert_eq!(h.app.panes[0].tabs.len(), 1);
    assert!(h.app.wins[1].panes[0].tabs[0].path.ends_with("aaa_dir"));
    assert!(h.app.log_actions.iter().any(|a| a == "tab-to-new-window 1"), "{:?}", h.app.log_actions);
    // 唯一的分頁不能移走
    h.rclick("p0.tab.0");
    h.click("tabmenu.0.newwin");
    h.settle();
    assert_eq!(h.app.wins.len(), 2);
    assert!(h.app.status.contains("至少要保留一個分頁"), "{}", h.app.status);
    // 工具選單也有「新視窗」
    h.click("cmd.tools");
    h.click("menu.tools.newwin");
    h.settle();
    assert_eq!(h.app.wins.len(), 3);
    h.app.wins[2].close = true;
    h.frame(vec![]);
    assert_eq!(h.app.wins.len(), 2, "關掉的視窗移除");
    // 存設定 → 重新開啟會還原每個視窗
    h.app.wins[1].geom = crate::app::WinGeom { pos: Some([300.0, 200.0]), size: Some([900.0, 640.0]), inner: None };
    h.app.sync_state();
    let s = h.app.s.clone();
    assert_eq!(s.windows.len(), 2);
    assert_eq!(s.windows[1].pos, Some([300.0, 200.0]));
    assert!(s.windows[1].panes[0].tabs[0].path.ends_with("aaa_dir"));
    let ctx = egui::Context::default();
    let app2 = App::with_ctx(&ctx, Args::default(), s.clone(), false);
    assert_eq!(app2.wins.len(), 2);
    assert!(app2.wins[1].panes[0].tabs[0].path.ends_with("aaa_dir"));
    assert_eq!(app2.wins[1].geom.size, Some([900.0, 640.0]));
    assert_eq!(app2.panes[0].tabs[0].path, d.path());
    // 命令列指定資料夾時只開主視窗
    let app3 = App::with_ctx(&ctx, Args { left: Some(r.path().to_path_buf()), ..Default::default() }, s, false);
    assert!(app3.wins.is_empty());
}

#[test]
fn multiwindow_drag_tab_out_merge_back_and_close_root() {
    let d = data();
    let r = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), r.path());
    let z = h.ctx.zoom_factor();
    // 分頁拖到視窗外放開 → 新視窗
    two_tabs(&mut h);
    let t1 = h.rect("p0.tab.1");
    h.drag(t1.center(), Pos2::new(1500.0, 40.0));
    h.settle();
    assert_eq!(h.app.wins.len(), 1, "{:?} {}", h.app.log_actions, h.app.status);
    assert_eq!(h.app.panes[0].tabs.len(), 1);
    assert!(h.app.wins[0].panes[0].tabs[0].path.ends_with("aaa_dir"));
    let vid = h.app.wins[0].vid;
    assert_eq!(h.app.wins[0].geom.pos, Some([1500.0 * z - 120.0, 40.0 * z - 20.0]), "新視窗開在放開的位置");
    // 再拖一個分頁到那個視窗上 → 併進去，不再開新視窗
    h.app.wins[0].geom = crate::app::WinGeom { pos: Some([1440.0 * z, 0.0]), size: Some([1600.0, 900.0]), inner: Some([1450.0 * z, 0.0]) };
    two_tabs(&mut h);
    let t1 = h.rect("p0.tab.1");
    h.drag(t1.center(), Pos2::new(1500.0, 40.0));
    h.settle();
    assert_eq!(h.app.wins.len(), 1);
    assert_eq!(h.app.wins[0].panes[0].tabs.len(), 2);
    assert!(h.app.log_actions.iter().any(|a| a == &format!("tab-to-window {}", vid)), "{:?}", h.app.log_actions);
    // 在子視窗裡操作：把分頁拖回主視窗
    h.app.root_geom = crate::app::WinGeom { pos: Some([-2500.0, 0.0]), size: Some([2400.0, 2000.0]), inner: Some([-2500.0, 0.0]) };
    h.app.view_child = Some(vid);
    h.settle();
    assert_eq!(h.app.panes[0].tabs.len(), 1);
    assert!(testhook::get("p0.tab.1").is_some(), "主 viewport 現在畫的是子視窗（兩個分頁）");
    let t0 = h.rect("p0.tab.0");
    h.drag(t0.center(), Pos2::new(-200.0, 40.0));
    h.settle();
    assert_eq!(h.app.wins[0].panes[0].tabs.len(), 1, "子視窗剩一個分頁");
    assert_eq!(h.app.panes[0].tabs.len(), 2);
    // 最後一個分頁拖到別的視窗 → 合併並關掉子視窗
    let t0 = h.rect("p0.tab.0");
    h.drag(t0.center(), Pos2::new(-200.0, 40.0));
    h.settle();
    assert!(h.app.wins.is_empty(), "{:?} {}", h.app.log_actions, h.app.status);
    assert_eq!(h.app.panes[0].tabs.len(), 3, "主視窗收到兩個分頁");
    // 只剩一個分頁的子視窗拖到空處：不動
    h.app.view_child = None;
    h.keym(CTRL, Key::N);
    h.settle();
    let vid = h.app.wins[0].vid;
    h.app.view_child = Some(vid);
    h.settle();
    let t0 = h.rect("p0.tab.0");
    h.drag(t0.center(), Pos2::new(1500.0, 1000.0));
    h.settle();
    assert_eq!(h.app.wins.len(), 1);
    assert!(h.app.status.contains("拖到另一個視窗上才能合併"), "{}", h.app.status);
    // 子視窗 Ctrl+W 關最後一個分頁 → 關視窗
    h.keym(CTRL, Key::W);
    h.settle();
    assert!(h.app.wins.is_empty());
    h.app.view_child = None;
    // 關主視窗時還有其他視窗：取消關閉，主視窗接手那個視窗的分頁
    let c = h.ctx.clone();
    h.app.panes[0].tab_mut().navigate(d.path().join("bbb_dir"), &c);
    h.settle();
    h.keym(CTRL, Key::N);
    h.settle();
    h.app.panes[0].tab_mut().navigate(d.path().to_path_buf(), &h.ctx.clone());
    h.settle();
    let child_path = h.app.wins[0].panes[0].tabs[0].path.clone();
    assert!(child_path.ends_with("bbb_dir"));
    h.t += 0.05;
    let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 1300.0))), time: Some(h.t), ..Default::default() };
    raw.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() });
    let app = &mut h.app;
    let out = h.ctx.run(raw, |ctx| app.ui(ctx));
    let cmds = &out.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(cmds.contains(&egui::ViewportCommand::CancelClose), "{:?}", cmds);
    h.settle();
    assert!(h.app.wins.is_empty());
    assert!(h.app.panes[0].tab().path.ends_with("bbb_dir"), "主視窗接手子視窗的內容");
    assert!(h.app.log_actions.iter().any(|a| a == "root-close-promote"));
    // 只剩一個視窗時關閉＝真的結束（不取消）
    h.t += 0.05;
    let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 1300.0))), time: Some(h.t), ..Default::default() };
    raw.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() });
    let app = &mut h.app;
    let out = h.ctx.run(raw, |ctx| app.ui(ctx));
    assert!(!out.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::CancelClose));
}

#[test]
fn multiwindow_overlap_picks_most_recent_window() {
    let d = data();
    let r = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), r.path());
    h.keym(CTRL, Key::N);
    h.keym(CTRL, Key::N);
    h.settle();
    assert_eq!(h.app.wins.len(), 2);
    let g = |x: f32| crate::app::WinGeom { pos: Some([x, 0.0]), size: Some([1000.0, 800.0]), inner: Some([x, 30.0]) };
    h.app.root_geom = g(0.0);
    h.app.wins[0].geom = g(100.0);
    h.app.wins[1].geom = g(200.0);
    let (a, b) = (h.app.wins[0].vid, h.app.wins[1].vid);
    let at = Pos2::new(500.0, 300.0);
    assert_eq!(h.app.window_at(at, 999), Some(b), "最新開的在最上層");
    assert_eq!(h.app.window_at(at, b), Some(0), "排除來源視窗；第二次 Ctrl+N 時主視窗比 a 新");
    assert_eq!(h.app.window_at(Pos2::new(1050.0, 300.0), b), Some(a));
    // 點主視窗 → 主視窗變最上層
    h.click("p0.bg");
    assert_eq!(h.app.window_at(at, 999), Some(0));
    assert_eq!(h.app.window_at(Pos2::new(1150.0, 300.0), 999), Some(b), "只有最右邊的視窗蓋到那裡");
    assert_eq!(h.app.window_at(Pos2::new(500.0, 10.0), 999), None, "標題列不算內容區");
}

#[test]
fn multiwindow_menus_and_state_do_not_leak_between_windows() {
    let d = data();
    let r = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), r.path());
    h.keym(CTRL, Key::N);
    h.settle();
    let vid = h.app.wins[0].vid;
    // 主視窗打開「工具」選單
    h.click("cmd.tools");
    assert!(testhook::get("menu.tools.newwin").is_some());
    // 換畫子視窗：選單不能跟著打開（egui 的 data 是共用的，Id 要分視窗）
    h.app.view_child = Some(vid);
    testhook::clear();
    h.frame(vec![]);
    h.frame(vec![]);
    assert!(testhook::get("cmd.tools").is_some(), "子視窗有畫出來");
    assert!(testhook::get("menu.tools.newwin").is_none(), "子視窗不該出現主視窗的選單");
    // 子視窗的對話框只在子視窗：在子視窗按 Delete 後切回主視窗，主視窗不畫對話框
    h.click("p0.item.file00.txt");
    h.key(Key::Delete);
    assert!(h.app.confirm.is_some());
    assert_eq!(h.app.dlg_win, vid);
    h.app.view_child = None;
    testhook::clear();
    h.frame(vec![]);
    assert!(testhook::get("confirm.yes").is_none(), "確認框跟著子視窗");
    h.app.view_child = Some(vid);
    h.frame(vec![]);
    assert!(testhook::get("confirm.yes").is_some(), "子視窗畫確認框");
    h.app.confirm = None;
}

#[test]
fn forwarded_open_request_opens_new_window_with_selection() {
    let d = data();
    let r = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), r.path());
    let c = h.ctx.clone();
    let target = d.path().join("aaa_dir");
    h.app.open_request(crate::ipc::OpenReq { left: Some(d.path().to_path_buf()), select: Some("aaa_dir".into()), note: Some("找不到「X」，改開最近的上層資料夾".into()) }, &c);
    h.settle();
    assert_eq!(h.app.wins.len(), 1);
    assert_eq!(h.app.wins[0].panes[0].tabs[0].path, d.path());
    assert!(h.app.status.contains("找不到"), "{}", h.app.status);
    assert!(h.app.log_actions.iter().any(|a| a == "ipc-open"));
    // Win+E（沒有路徑）→ 本機
    h.app.open_request(crate::ipc::OpenReq::default(), &c);
    h.settle();
    assert_eq!(h.app.wins.len(), 2);
    assert_eq!(h.app.wins[1].panes[0].tabs[0].path, std::path::PathBuf::new());
    let _ = target;
}


fn bg_menu(h: &mut H) {
    h.wait_until(|_| crate::shellx::new_items().is_some());
    let bg = h.rect("p0.bg");
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Secondary);
}

#[test]
fn bg_new_submenu_creates_text_and_zip_with_unique_names() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    bg_menu(&mut h);
    h.click("menu.bg.新增");
    // 資料夾、捷徑排最前
    let f = h.rect("menu.bg.新增.資料夾");
    let l = h.rect("menu.bg.新增.捷徑");
    let t = h.rect("menu.bg.新增.文字文件");
    assert!(f.top() < l.top() && l.top() < t.top(), "順序：資料夾、捷徑、其他");
    h.click("menu.bg.新增.文字文件");
    h.settle();
    assert!(d.path().join("新增文字文件.txt").is_file());
    assert!(h.tab(0).renaming.is_some(), "新檔案建立後應直接進入改名");
    assert!(matches!(h.app.undo, Some(fastfm_core::undo::UndoRec::NewFile { .. })));
    h.key(Key::Escape);
    bg_menu(&mut h);
    h.click("menu.bg.新增");
    h.click("menu.bg.新增.文字文件");
    h.settle();
    assert!(d.path().join("新增文字文件 (2).txt").is_file(), "同名要加 (2)");
    h.key(Key::Escape);
    bg_menu(&mut h);
    h.click("menu.bg.新增");
    h.click("menu.bg.新增.壓縮的 (zipped) 資料夾");
    h.settle();
    let z = d.path().join("新增壓縮的 (zipped) 資料夾.zip");
    assert!(fastfm_core::archive::ZipIndex::open(&z).is_ok(), "空 zip 要能開");
    h.key(Key::Escape);
    // 復原出現在空白處選單，且需要確認
    bg_menu(&mut h);
    let undo = testhook::all_names().into_iter().find(|n| n.starts_with("menu.bg.復原")).expect("選單要有復原");
    h.click(&undo);
    assert!(matches!(h.app.confirm, Some(Confirm::Undo(_))));
    h.click("confirm.no");
    assert!(z.exists());
}

#[test]
fn shortcuts_paste_create_and_dialog() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file03.txt");
    h.keym(CTRL, Key::C);
    bg_menu(&mut h);
    h.click("menu.bg.貼上捷徑");
    h.settle();
    let l = d.path().join("file03.txt - 捷徑.lnk");
    assert!(l.symlink_metadata().is_ok(), "貼上捷徑：{}", h.app.status);
    assert_eq!(crate::shellx::shortcut_target(&l).as_deref(), Some(d.path().join("file03.txt").as_path()));
    h.key(Key::Escape);
    // 項目右鍵 → 建立捷徑
    h.rclick("p0.item.aaa_dir");
    h.click("menu.建立捷徑");
    h.settle();
    assert!(d.path().join("aaa_dir - 捷徑.lnk").symlink_metadata().is_ok());
    h.key(Key::Escape);
    // 新增 ▸ 捷徑 → 對話框
    bg_menu(&mut h);
    h.click("menu.bg.新增");
    h.click("menu.bg.新增.捷徑");
    assert!(h.app.shortcut_dlg.is_some());
    h.app.shortcut_dlg.as_mut().unwrap().target = d.path().join("nope").display().to_string();
    h.click("shortcut.ok");
    assert!(h.app.shortcut_dlg.as_ref().unwrap().err.is_some(), "目標不存在要提示");
    h.app.shortcut_dlg.as_mut().unwrap().target = "https://example.com/x".into();
    h.click("shortcut.ok");
    h.settle();
    assert!(h.app.shortcut_dlg.is_none());
    assert!(d.path().join("example.com.url").is_file());
}

#[test]
fn redo_rename_and_undo_copy_and_select_all_terminal() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.click("p0.item.file05.txt");
    h.key(Key::F2);
    h.keym(CTRL, Key::A);
    h.typ("改名.txt");
    h.key(Key::Enter);
    h.settle();
    h.keym(CTRL, Key::Z);
    h.settle();
    assert!(d.path().join("file05.txt").exists());
    assert!(h.app.redo.is_some());
    h.keym(CTRL, Key::Y);
    h.settle();
    assert!(d.path().join("改名.txt").exists() && !d.path().join("file05.txt").exists(), "Ctrl+Y 取消復原");
    assert!(h.app.undo.is_some() && h.app.redo.is_none());
    // 複製貼上 → 復原紀錄是 Copied
    h.click("p0.item.file06.txt");
    h.keym(CTRL, Key::C);
    h.click("p0.item.aaa_dir");
    h.key(Key::Enter);
    h.settle();
    h.keym(CTRL, Key::V);
    h.settle();
    assert!(d.path().join("aaa_dir").join("file06.txt").exists());
    assert!(matches!(&h.app.undo, Some(fastfm_core::undo::UndoRec::Copied(v)) if v.len() == 1));
    h.keym(CTRL, Key::Z);
    assert!(matches!(h.app.confirm, Some(Confirm::Undo(_))), "復原複製要確認");
    h.click("confirm.no");
    // 全選、在終端機中開啟
    bg_menu(&mut h);
    h.click("menu.bg.全選");
    assert_eq!(h.app.panes[0].tab().selected.len(), 2);
    bg_menu(&mut h);
    h.click("menu.bg.在終端機中開啟");
    assert!(h.app.log_actions.iter().any(|a| a.starts_with("terminal ")));
}

#[test]
fn file_menu_icon_row_order_and_submenus() {
    let d = data();
    let mut h = H::new(d.path(), d.path());
    h.rclick("p0.item.file07.txt");
    let row: Vec<Rect> = ["剪下", "複製", "重新命名", "分享", "刪除（資源回收筒）"].iter().map(|n| h.rect(&format!("menu.{}", n))).collect();
    for w in row.windows(2) {
        assert!((w[0].center().y - w[1].center().y).abs() < 1.0 && w[0].left() < w[1].left(), "圖示列要橫排");
    }
    assert!(row[0].bottom() < h.rect("menu.開啟").top(), "圖示列在最上面");
    h.click("menu.開啟檔案的方式");
    h.wait_until(|_| testhook::get("menu.選擇其他應用程式").is_some());
    h.click("menu.選擇其他應用程式");
    h.key(Key::Escape);
    testhook::clear();
    h.frame(vec![]);
    h.rclick("p0.item.aaa_dir");
    assert!(testhook::get("menu.在終端機中開啟").is_some(), "資料夾要有在終端機中開啟");
    assert!(testhook::get("menu.開啟檔案的方式").is_none());
}

/// 使用者回報：真 Windows 上空白處右鍵選單很窄、字被擠成兩行（先開過窄選單後，egui 共用的選單區塊沿用窄寬度）
fn assert_bg_menu_single_line(h: &mut H, at: Pos2) {
    testhook::clear();
    h.click_at(at, PointerButton::Secondary);
    let one = h.rect("menu.bg.貼上").height();
    for n in ["貼上捷徑", "全選", "複製此資料夾路徑", "在終端機中開啟", "在檔案總管中開啟", "內容", "顯示更多選項"] {
        let r = h.rect(&format!("menu.bg.{}", n));
        assert!(r.height() <= one + 1.0, "「{}」被換行：高 {} vs 單行 {}", n, r.height(), one);
        assert!(r.width() >= crate::theme::MENU_MIN_W - 20.0, "「{}」太窄：{}", n, r.width());
        assert!(r.right() <= 1400.0 + 0.5, "選單超出畫面右緣：{:?}", r);
    }
    h.key(Key::Escape);
}

#[test]
fn context_menus_never_squeezed_after_narrow_menu_dpi_and_right_edge() {
    for ppp in [1.0f32, 1.25, 1.5] {
        let d = data();
        let mut h = H::new(d.path(), d.path());
        h.ctx.set_pixels_per_point(ppp);
        h.settle();
        h.wait_until(|_| crate::shellx::new_items().is_some());
        // 先開一個很窄的選單（分頁選單、欄位選單）
        h.rclick("p0.tab.0");
        h.key(Key::Escape);
        h.rclick("p0.hdr.名稱");
        h.key(Key::Escape);
        let bg = h.rect("p0.bg");
        assert_bg_menu_single_line(&mut h, Pos2::new(bg.center().x, bg.bottom() - 10.0));
        // 靠右緣：往左開，不被壓窄
        assert_bg_menu_single_line(&mut h, Pos2::new(bg.right() - 4.0, bg.bottom() - 10.0));
        // 子選單：新增 ▸ 每項單行
        testhook::clear();
        h.click_at(Pos2::new(bg.right() - 4.0, bg.center().y), PointerButton::Secondary);
        h.click("menu.bg.新增");
        let f = h.rect("menu.bg.新增.資料夾").height();
        for n in ["捷徑", "文字文件", "壓縮的 (zipped) 資料夾"] {
            let r = h.rect(&format!("menu.bg.新增.{}", n));
            assert!(r.height() <= f + 1.0 && r.right() <= 1400.5, "新增 ▸ {} {:?} (ppp {})", n, r, ppp);
        }
        h.key(Key::Escape);
        // 檔案選單
        testhook::clear();
        h.frame(vec![]);
        h.rclick("p0.item.file01.txt");
        let o = h.rect("menu.開啟").height();
        for n in ["開啟檔案的方式", "複製為路徑", "在檔案總管中顯示", "顯示更多選項"] {
            assert!(h.rect(&format!("menu.{}", n)).height() <= o + 1.0, "檔案選單「{}」被換行 (ppp {})", n, ppp);
        }
        h.key(Key::Escape);
    }
}

// ───────── 資源回收筒：拖出來還原（和檔案總管一樣是「移動」，原始名稱） ─────────

use fastfm_core::recycle::RecycleBin as _;

struct BinGuard;
impl Drop for BinGuard {
    fn drop(&mut self) {
        crate::recyclebin::set_bin(Arc::new(fastfm_core::recycle::SysBin));
    }
}

/// 左窗格開資源回收筒（裡面有 a.txt、吳 b.txt、資料夾/內容），右窗格是空的目的資料夾 dest（內有子資料夾 sub）
fn bin_drag_setup() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir, Arc<fastfm_core::recycle::FakeBin>, BinGuard) {
    use fastfm_core::recycle::FakeBin;
    let home = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("a.txt"), "A").unwrap();
    std::fs::write(home.path().join("吳 b.txt"), "B").unwrap();
    std::fs::create_dir_all(home.path().join("資料夾").join("深")).unwrap();
    std::fs::write(home.path().join("資料夾").join("深").join("內容.txt"), "X").unwrap();
    std::fs::create_dir(dest.path().join("sub")).unwrap();
    let fb = Arc::new(FakeBin::new(store.path().to_path_buf()));
    for (i, n) in ["a.txt", "吳 b.txt", "資料夾"].iter().enumerate() {
        fb.put(&home.path().join(n), 1_700_000_000 + i as i64).unwrap();
    }
    (home, dest, store, fb, BinGuard)
}

fn open_bin_left(h: &mut H, fb: &Arc<fastfm_core::recycle::FakeBin>, n: usize) {
    // 全域回收筒要在拿到 H 的鎖之後才換（測試是平行跑的）
    crate::recyclebin::set_bin(fb.clone());
    let ctx = h.ctx.clone();
    h.app.panes[0].tab_mut().navigate(PathBuf::from(platform::BIN_PATH), &ctx);
    h.wait_until(|h| h.tab(0).in_bin && h.tab(0).entries.len() == n);
    h.settle();
    assert!(h.tab(0).in_bin && h.tab(0).entries.len() == n, "回收筒應有 {} 項：{}", n, h.tab(0).entries.len());
}

fn grab(h: &mut H, name: &str) -> Pos2 {
    let r = h.rect(&format!("p0.item.{}", name));
    Pos2::new(r.left() + 50.0, r.center().y)
}

#[test]
fn bin_drag_multi_select_to_other_pane_moves_with_original_names() {
    let (home, dest, _store, fb, _g) = bin_drag_setup();
    let mut h = H::new(home.path(), dest.path());
    open_bin_left(&mut h, &fb, 3);
    // 多選：a.txt + 資料夾（檔案＋資料夾）
    h.click("p0.item.a.txt");
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.click("p0.item.資料夾");
    h.mods = Modifiers::NONE;
    assert_eq!(h.selected_names(0), vec!["a.txt", "資料夾"]);
    let from = grab(&mut h, "資料夾");
    let bg = h.rect("p1.bg");
    h.drag(from, bg.center());
    h.settle();
    assert_eq!(std::fs::read_to_string(dest.path().join("a.txt")).unwrap(), "A", "用原始名稱落地");
    assert_eq!(std::fs::read_to_string(dest.path().join("資料夾").join("深").join("內容.txt")).unwrap(), "X", "整個資料夾連內容");
    assert!(!home.path().join("a.txt").exists() && !home.path().join("資料夾").exists(), "是搬到放開的位置，不是回原位");
    let left: Vec<String> = fb.list().unwrap().into_iter().map(|i| i.name).collect();
    assert_eq!(left, vec!["吳 b.txt"], "拖出去的兩項離開回收筒，沒拖的留著");
    assert_eq!(h.tab(0).entries.len(), 1, "放開後回收筒清單立刻更新");
    assert!(h.tab(1).entries.iter().any(|e| e.name() == "a.txt"), "目的窗格也要更新");
    assert!(h.app.status.contains("移動"), "status={}", h.app.status);
}

#[test]
fn bin_drag_onto_folder_row_tab_and_nav() {
    let (home, dest, _store, fb, _g) = bin_drag_setup();
    let mut h = H::new(home.path(), dest.path());
    open_bin_left(&mut h, &fb, 3);
    // 拖到右窗格的資料夾列（sub）
    let from = grab(&mut h, "a.txt");
    let sub = h.rect("p1.item.sub");
    h.drag(from, sub.center());
    h.settle();
    assert_eq!(std::fs::read_to_string(dest.path().join("sub").join("a.txt")).unwrap(), "A", "放到資料夾列＝進那個資料夾");
    assert!(!dest.path().join("a.txt").exists());
    // 拖到右窗格的分頁（＝該分頁的資料夾）
    let from = grab(&mut h, "吳 b.txt");
    let tab = h.rect("p1.tab.0");
    h.drag(from, tab.center());
    h.settle();
    assert_eq!(std::fs::read_to_string(dest.path().join("吳 b.txt")).unwrap(), "B", "放到分頁＝該分頁資料夾");
    // 拖到側邊欄釘選的資料夾
    h.app.s.pinned.push(dest.path().join("sub"));
    h.frame(vec![]);
    let from = grab(&mut h, "資料夾");
    let n = h.rect("nav.sub");
    h.drag(from, n.center());
    h.settle();
    assert!(dest.path().join("sub").join("資料夾").join("深").join("內容.txt").exists(), "放到側邊欄項目");
    assert!(fb.list().unwrap().is_empty(), "三項都離開回收筒");
    assert!(h.tab(0).entries.is_empty(), "回收筒清單已清空");
}

#[test]
fn bin_drag_name_collision_asks_like_explorer_and_keeps_both() {
    let (home, dest, _store, fb, _g) = bin_drag_setup();
    std::fs::write(dest.path().join("a.txt"), "既有的").unwrap();
    let mut h = H::new(home.path(), dest.path());
    open_bin_left(&mut h, &fb, 3);
    let from = grab(&mut h, "a.txt");
    let bg = h.rect("p1.bg");
    h.drag(from, bg.center());
    h.settle();
    assert!(h.app.conflict_pending(), "同名要詢問（取代／略過／兩者都保留）");
    h.click("conflict.keepboth");
    h.settle();
    assert_eq!(std::fs::read_to_string(dest.path().join("a.txt")).unwrap(), "既有的", "既有檔案不被覆蓋");
    assert_eq!(std::fs::read_to_string(dest.path().join("a (2).txt")).unwrap(), "A", "兩者都保留＝新名稱，內容是回收筒的");
    assert_eq!(fb.list().unwrap().len(), 2);
    // 略過：項目留在回收筒
    std::fs::write(dest.path().join("吳 b.txt"), "舊").unwrap();
    let from = grab(&mut h, "吳 b.txt");
    let c = h.rect("p1.bg").center();
    h.drag(from, c);
    h.settle();
    assert!(h.app.conflict_pending());
    h.click("conflict.skip");
    h.settle();
    assert_eq!(std::fs::read_to_string(dest.path().join("吳 b.txt")).unwrap(), "舊");
    assert!(fb.list().unwrap().iter().any(|i| i.name == "吳 b.txt"), "略過的項目要留在回收筒");
}

#[test]
fn bin_drag_into_bin_does_nothing_and_plain_click_does_not_drag() {
    let (home, dest, _store, fb, _g) = bin_drag_setup();
    let mut h = H::new(home.path(), dest.path());
    open_bin_left(&mut h, &fb, 3);
    h.click("p0.item.a.txt");
    assert!(egui::DragAndDrop::payload::<DragPayload>(&h.ctx).is_none(), "單純點擊不會留下拖放狀態");
    // 拖到回收筒自己的空白處：不處理（回收筒不是真實資料夾）
    let from = grab(&mut h, "a.txt");
    let bg = h.rect("p0.bg");
    h.drag(from, Pos2::new(bg.center().x, bg.bottom() - 20.0));
    h.settle();
    assert_eq!(fb.list().unwrap().len(), 3, "沒有任何項目被搬走");
    assert!(egui::DragAndDrop::payload::<DragPayload>(&h.ctx).is_none(), "放開後拖放狀態要清掉");
}

#[test]
fn bin_drag_payload_carries_bin_items_while_dragging() {
    let (home, dest, _store, fb, _g) = bin_drag_setup();
    let mut h = H::new(home.path(), dest.path());
    open_bin_left(&mut h, &fb, 3);
    let a = grab(&mut h, "a.txt");
    h.frame(vec![Event::PointerMoved(a)]);
    h.btn(a, PointerButton::Primary, true);
    for i in 1..=6 {
        h.frame(vec![Event::PointerMoved(a + egui::vec2(10.0 * i as f32, 0.0))]);
    }
    let pl = egui::DragAndDrop::payload::<DragPayload>(&h.ctx).expect("拖曳中應有 payload");
    let items = pl.bin.as_ref().expect("回收筒拖曳要帶 BinItem（不是只有路徑）");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "a.txt");
    let sub = h.rect("p1.item.sub").center();
    h.frame(vec![Event::PointerMoved(sub)]);
    h.btn(sub, PointerButton::Primary, false);
    h.settle();
}

#[test]
fn file_drag_onto_tab_of_other_pane_copies_there() {
    let d = data();
    let dest = tempfile::tempdir().unwrap();
    let mut h = H::new(d.path(), dest.path());
    let a = h.rect("p0.item.file05.txt");
    let tab = h.rect("p1.tab.0");
    h.mods = Modifiers::CTRL | Modifiers::COMMAND;
    h.drag(Pos2::new(a.left() + 50.0, a.center().y), tab.center());
    h.mods = Modifiers::NONE;
    h.settle();
    assert!(dest.path().join("file05.txt").exists(), "拖到另一個窗格的分頁＝放進該分頁的資料夾");
    assert!(d.path().join("file05.txt").exists(), "Ctrl＝複製");
}

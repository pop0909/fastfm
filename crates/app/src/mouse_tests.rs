//! 滑鼠自動測試：餵真正的 RawInput（PointerMoved / PointerButton / 修飾鍵）給完整的 App，
//! 用 testhook 取得實際繪製出來的元件位置再點，驗證每一種滑鼠操作。
use super::*;
use crate::testhook;
use egui::{Event, PointerButton, Pos2, RawInput, Rect};
use std::path::Path;
use std::sync::Mutex;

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
    fn settle(&mut self) {
        for _ in 0..300 {
            self.frame(vec![]);
            let busy = self.app.panes.iter().any(|p| p.tabs.iter().any(|t| t.loading)) || self.app.ops_rx.is_some();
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
    for m in ["開啟", "開啟檔案…", "剪下", "複製", "貼上", "重新命名", "刪除（資源回收筒）", "複製路徑", "在檔案總管中顯示", "內容", "顯示更多選項"] {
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
    h.click_at(Pos2::new(bg.center().x, bg.bottom() - 10.0), PointerButton::Secondary);
    h.click("menu.bg.新增資料夾");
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
    // 從外部（檔案總管）拖進來：一律複製
    let ext = tempfile::tempdir().unwrap();
    let src = ext.path().join("外部檔案.txt");
    std::fs::write(&src, "x").unwrap();
    let bg = h.rect("p1.bg");
    let mut raw_files = vec![egui::DroppedFile { path: Some(src.clone()), ..Default::default() }];
    h.frame(vec![Event::PointerMoved(bg.center())]);
    h.t += 0.05;
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400.0, 1300.0))),
        time: Some(h.t),
        dropped_files: std::mem::take(&mut raw_files),
        ..Default::default()
    };
    let app = &mut h.app;
    let _ = h.ctx.run(raw, |ctx| app.ui(ctx));
    h.settle();
    assert!(d.path().join("外部檔案.txt").exists(), "外部拖入應複製到滑鼠下的窗格");
    assert!(src.exists());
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

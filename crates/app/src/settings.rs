//! 使用者設定：外觀、版面、欄位、快捷鍵、分頁與上次路徑。存到 %APPDATA%\fastfm\settings.json。
use eframe::egui::{Key, KeyboardShortcut, Modifiers, PointerButton};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Details,
    List,
    Grid,
}

impl ViewMode {
    pub fn label(&self) -> &'static str {
        match self {
            ViewMode::Details => "詳細資料",
            ViewMode::List => "清單",
            ViewMode::Grid => "大圖示",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Columns {
    pub modified: bool,
    pub kind: bool,
    pub size: bool,
    pub w_modified: f32,
    pub w_kind: f32,
    pub w_size: f32,
    pub w_dir: f32,
    /// 額外欄位（代號見 EXTRA_COLS），依加入順序顯示
    pub extras: Vec<u8>,
    /// 額外欄位寬度（代號 10..=17 → 索引 0..=7）
    pub w_extra: [f32; 8],
}

/// 額外欄位：(代號, 標題, 預設寬)
pub const EXTRA_COLS: [(u8, &str, f32); 8] = [
    (10, "建立日期", 150.0),
    (11, "存取日期", 150.0),
    (12, "屬性", 64.0),
    (13, "尺寸", 100.0),
    (14, "長度", 80.0),
    (15, "位元速率", 90.0),
    (16, "作者", 140.0),
    (17, "標題", 160.0),
];
pub fn extra_label(code: u8) -> &'static str {
    EXTRA_COLS.iter().find(|c| c.0 == code).map(|c| c.1).unwrap_or("?")
}

impl Default for Columns {
    fn default() -> Self {
        Columns { modified: true, kind: true, size: true, w_modified: 150.0, w_kind: 90.0, w_size: 90.0, w_dir: 260.0, extras: vec![], w_extra: EXTRA_COLS.map(|c| c.2) }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct TabState {
    pub path: PathBuf,
    pub view: ViewMode,
}

impl Default for TabState {
    fn default() -> Self {
        TabState { path: PathBuf::new(), view: ViewMode::Details }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct PaneState {
    pub tabs: Vec<TabState>,
    pub active: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeMode,
    pub accent: [u8; 3],
    pub font_size: f32,
    pub ui_scale: f32,
    pub row_height: f32,
    pub dual: bool,
    pub split: f32,
    pub show_nav: bool,
    pub nav_width: f32,
    pub show_preview: bool,
    pub preview_width: f32,
    pub default_view: ViewMode,
    pub columns: Columns,
    pub show_hidden: bool,
    pub auto_refresh: bool,
    pub show_button_text: bool,
    pub pinned: Vec<PathBuf>,
    pub panes: Vec<PaneState>,
    pub active_pane: usize,
    /// 指令 id → 快捷鍵文字（例如 "Ctrl+Shift+N"）；空字串＝停用
    pub keys: BTreeMap<String, String>,
    /// 顯示副檔名
    pub show_ext: bool,
    /// 大圖示的圖示大小（Ctrl+滾輪調整）
    pub icon_size: f32,
    /// 每個資料夾各自記住檢視與排序
    pub remember_folder_view: bool,
    pub folder_views: BTreeMap<String, FolderView>,
    /// 使用 Windows 真實檔案圖示（關閉＝內建向量圖示）
    pub shell_icons: bool,
    /// 預設分組（GroupBy 代號：0 無、1 名稱、2 類型、3 修改日期、4 大小）
    pub group_by: u8,
    /// 文件預覽使用系統預覽處理常式（Office 等）
    pub preview_handlers: bool,
    /// 全磁碟檔名索引
    pub index_enabled: bool,
    /// 需要時才載入索引（第一次搜尋時）
    pub index_lazy: bool,
    /// 要建立索引的磁碟（空＝所有固定磁碟）
    pub index_roots: Vec<String>,
    /// 排除的資料夾
    pub index_excludes: Vec<String>,
    /// 以系統管理員執行時使用 NTFS 主檔案表與 USN Journal
    pub index_mft: bool,
    /// 主視窗位置與內部大小（邏輯像素）
    pub main_pos: Option<[f32; 2]>,
    pub main_size: Option<[f32; 2]>,
    /// 其他 FastFM 視窗（同一行程）的分頁與位置
    pub windows: Vec<WindowState>,
}

/// 一個額外視窗的狀態
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct WindowState {
    pub panes: Vec<PaneState>,
    pub active_pane: usize,
    pub dual: bool,
    pub pos: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
}

/// 視窗大小的合理範圍（避免存到 0 或超大）
pub fn sane_size(s: Option<[f32; 2]>) -> Option<[f32; 2]> {
    s.filter(|v| v[0].is_finite() && v[1].is_finite()).map(|v| [v[0].clamp(640.0, 7680.0), v[1].clamp(400.0, 4320.0)])
}

/// 位置：拿掉不合理的值（NaN、離得太遠）
pub fn sane_pos(p: Option<[f32; 2]>) -> Option<[f32; 2]> {
    p.filter(|v| v[0].is_finite() && v[1].is_finite() && v[0].abs() < 20000.0 && v[1].abs() < 20000.0)
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct FolderView {
    pub view: ViewMode,
    /// 0 名稱、1 修改日期、2 類型、3 大小
    pub sort: u8,
    pub desc: bool,
}

impl Default for FolderView {
    fn default() -> Self {
        FolderView { view: ViewMode::Details, sort: 0, desc: false }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeMode::System,
            accent: [0, 103, 192],
            font_size: 14.0,
            ui_scale: 1.0,
            row_height: 28.0,
            dual: true,
            split: 0.5,
            show_nav: true,
            nav_width: 200.0,
            show_preview: false,
            preview_width: 320.0,
            default_view: ViewMode::Details,
            columns: Columns::default(),
            show_hidden: false,
            auto_refresh: true,
            show_button_text: true,
            pinned: vec![],
            panes: vec![],
            active_pane: 0,
            keys: BTreeMap::new(),
            show_ext: true,
            icon_size: 72.0,
            remember_folder_view: false,
            folder_views: BTreeMap::new(),
            shell_icons: true,
            group_by: 0,
            main_pos: None,
            main_size: None,
            windows: vec![],
            preview_handlers: true,
            index_enabled: true,
            index_lazy: false,
            index_roots: vec![],
            index_excludes: vec![],
            index_mft: false,
        }
    }
}

impl Settings {
    pub fn file() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")).unwrap_or_else(std::env::temp_dir)
        });
        base.join("fastfm").join("settings.json")
    }
    pub fn load() -> Settings {
        std::fs::read_to_string(Self::file()).ok().and_then(|s| serde_json::from_str(&s).ok()).map(Self::sanitize).unwrap_or_default()
    }
    fn sanitize(mut s: Settings) -> Settings {
        s.font_size = s.font_size.clamp(10.0, 24.0);
        s.ui_scale = s.ui_scale.clamp(0.75, 2.0);
        s.row_height = s.row_height.clamp(20.0, 44.0);
        s.split = s.split.clamp(0.2, 0.8);
        s.nav_width = s.nav_width.clamp(120.0, 500.0);
        s.preview_width = s.preview_width.clamp(180.0, 900.0);
        s.icon_size = s.icon_size.clamp(32.0, 256.0);
        s.group_by = s.group_by.min(4);
        s.main_pos = sane_pos(s.main_pos);
        s.main_size = sane_size(s.main_size);
        s.windows.retain(|w| !w.panes.is_empty() && w.panes.iter().any(|p| !p.tabs.is_empty()));
        s.windows.truncate(16);
        for w in &mut s.windows {
            w.pos = sane_pos(w.pos);
            w.size = sane_size(w.size);
        }
        s.columns.extras.retain(|c| (10..=17).contains(c));
        s.columns.extras.dedup();
        for w in s.columns.w_extra.iter_mut() {
            *w = w.clamp(40.0, 600.0);
        }
        s
    }
    pub fn save(&self) -> Result<(), String> {
        let f = Self::file();
        if let Some(p) = f.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let tmp = f.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        std::fs::rename(tmp, f).map_err(|e| e.to_string())
    }
    pub fn shortcut(&self, c: Cmd) -> Option<KeyboardShortcut> {
        match self.binding(c) {
            Some(Binding::Key(k)) => Some(k),
            _ => None,
        }
    }
    pub fn binding(&self, c: Cmd) -> Option<Binding> {
        match self.keys.get(c.id()) {
            Some(s) => parse_binding(s),
            None => parse_binding(c.default_key()),
        }
    }
    pub fn shortcut_text(&self, c: Cmd) -> String {
        self.keys.get(c.id()).cloned().unwrap_or_else(|| c.default_key().to_string())
    }
}

/// 可自訂快捷鍵的指令
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Cmd {
    NewTab,
    CloseTab,
    NextTab,
    Search,
    Address,
    Rename,
    Delete,
    Copy,
    Cut,
    Paste,
    SelectAll,
    NewFolder,
    Refresh,
    Back,
    Forward,
    MouseBack,
    MouseForward,
    Up,
    SwitchPane,
    ToggleDual,
    ToggleNav,
    TogglePreview,
    Settings,
    ViewDetails,
    ViewList,
    ViewGrid,
    PrevTab,
    ReopenTab,
    Undo,
    ToggleHidden,
    ToggleExt,
    NewWindow,
    Redo,
    CopyPath,
}

impl Cmd {
    pub const ALL: [Cmd; 34] = [
        Cmd::NewTab,
        Cmd::CloseTab,
        Cmd::NextTab,
        Cmd::Search,
        Cmd::Address,
        Cmd::Rename,
        Cmd::Delete,
        Cmd::Copy,
        Cmd::Cut,
        Cmd::Paste,
        Cmd::SelectAll,
        Cmd::NewFolder,
        Cmd::Refresh,
        Cmd::Back,
        Cmd::Forward,
        Cmd::MouseBack,
        Cmd::MouseForward,
        Cmd::Up,
        Cmd::SwitchPane,
        Cmd::ToggleDual,
        Cmd::ToggleNav,
        Cmd::TogglePreview,
        Cmd::Settings,
        Cmd::ViewDetails,
        Cmd::ViewList,
        Cmd::ViewGrid,
        Cmd::PrevTab,
        Cmd::ReopenTab,
        Cmd::Undo,
        Cmd::ToggleHidden,
        Cmd::ToggleExt,
        Cmd::NewWindow,
        Cmd::Redo,
        Cmd::CopyPath,
    ];
    pub fn id(&self) -> &'static str {
        match self {
            Cmd::NewTab => "new_tab",
            Cmd::CloseTab => "close_tab",
            Cmd::NextTab => "next_tab",
            Cmd::Search => "search",
            Cmd::Address => "address",
            Cmd::Rename => "rename",
            Cmd::Delete => "delete",
            Cmd::Copy => "copy",
            Cmd::Cut => "cut",
            Cmd::Paste => "paste",
            Cmd::SelectAll => "select_all",
            Cmd::NewFolder => "new_folder",
            Cmd::Refresh => "refresh",
            Cmd::Back => "back",
            Cmd::Forward => "forward",
            Cmd::MouseBack => "mouse_back",
            Cmd::MouseForward => "mouse_forward",
            Cmd::Up => "up",
            Cmd::SwitchPane => "switch_pane",
            Cmd::ToggleDual => "toggle_dual",
            Cmd::ToggleNav => "toggle_nav",
            Cmd::TogglePreview => "toggle_preview",
            Cmd::Settings => "settings",
            Cmd::ViewDetails => "view_details",
            Cmd::ViewList => "view_list",
            Cmd::ViewGrid => "view_grid",
            Cmd::PrevTab => "prev_tab",
            Cmd::ReopenTab => "reopen_tab",
            Cmd::Undo => "undo",
            Cmd::ToggleHidden => "toggle_hidden",
            Cmd::ToggleExt => "toggle_ext",
            Cmd::NewWindow => "new_window",
            Cmd::Redo => "redo",
            Cmd::CopyPath => "copy_path",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Cmd::NewTab => "新分頁",
            Cmd::CloseTab => "關閉分頁",
            Cmd::NextTab => "下一個分頁",
            Cmd::Search => "搜尋",
            Cmd::Address => "編輯網址列",
            Cmd::Rename => "重新命名",
            Cmd::Delete => "移到資源回收筒",
            Cmd::Copy => "複製",
            Cmd::Cut => "剪下",
            Cmd::Paste => "貼上",
            Cmd::SelectAll => "全選",
            Cmd::NewFolder => "新資料夾",
            Cmd::Refresh => "重新整理",
            Cmd::Back => "上一頁",
            Cmd::Forward => "下一頁",
            Cmd::MouseBack => "滑鼠後側鍵（上一頁）",
            Cmd::MouseForward => "滑鼠前側鍵（下一頁）",
            Cmd::Up => "上一層",
            Cmd::SwitchPane => "切換左右窗格",
            Cmd::ToggleDual => "單欄／雙欄",
            Cmd::ToggleNav => "顯示／隱藏導覽窗",
            Cmd::TogglePreview => "顯示／隱藏預覽窗",
            Cmd::Settings => "設定",
            Cmd::ViewDetails => "詳細資料檢視",
            Cmd::ViewList => "清單檢視",
            Cmd::ViewGrid => "大圖示檢視",
            Cmd::PrevTab => "上一個分頁",
            Cmd::ReopenTab => "重新開啟關閉的分頁",
            Cmd::Undo => "復原（移動／重新命名／新增／複製／刪除）",
            Cmd::ToggleHidden => "顯示／隱藏隱藏的項目",
            Cmd::ToggleExt => "顯示／隱藏副檔名",
            Cmd::NewWindow => "新視窗",
            Cmd::Redo => "取消復原（移動／重新命名）",
            Cmd::CopyPath => "複製為路徑",
        }
    }
    pub fn default_key(&self) -> &'static str {
        match self {
            Cmd::NewTab => "Ctrl+T",
            Cmd::CloseTab => "Ctrl+W",
            Cmd::NextTab => "Ctrl+Tab",
            Cmd::Search => "Ctrl+F",
            Cmd::Address => "Ctrl+L",
            Cmd::Rename => "F2",
            Cmd::Delete => "Delete",
            Cmd::Copy => "Ctrl+C",
            Cmd::Cut => "Ctrl+X",
            Cmd::Paste => "Ctrl+V",
            Cmd::SelectAll => "Ctrl+A",
            Cmd::NewFolder => "Ctrl+Shift+N",
            Cmd::Refresh => "F5",
            Cmd::Back => "Alt+Left",
            Cmd::Forward => "Alt+Right",
            Cmd::MouseBack => "後側鍵",
            Cmd::MouseForward => "前側鍵",
            Cmd::Up => "Backspace",
            Cmd::SwitchPane => "Tab",
            Cmd::ToggleDual => "Ctrl+D",
            Cmd::ToggleNav => "Ctrl+Shift+E",
            Cmd::TogglePreview => "F3",
            Cmd::Settings => "Ctrl+Comma",
            Cmd::ViewDetails => "Ctrl+Shift+6",
            Cmd::ViewList => "Ctrl+Shift+5",
            Cmd::ViewGrid => "Ctrl+Shift+2",
            Cmd::PrevTab => "Ctrl+Shift+Tab",
            Cmd::ReopenTab => "Ctrl+Shift+T",
            Cmd::Undo => "Ctrl+Z",
            Cmd::ToggleHidden => "Ctrl+H",
            Cmd::ToggleExt => "Ctrl+Shift+H",
            Cmd::NewWindow => "Ctrl+N",
            Cmd::Redo => "Ctrl+Y",
            Cmd::CopyPath => "Ctrl+Shift+C",
        }
    }
}

pub fn parse_shortcut(s: &str) -> Option<KeyboardShortcut> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut m = Modifiers::NONE;
    let mut key = None;
    for part in s.split('+') {
        match part.trim() {
            "Ctrl" | "Control" => m.command = true,
            "Shift" => m.shift = true,
            "Alt" => m.alt = true,
            k => key = Key::from_name(k),
        }
    }
    if m.command {
        m.ctrl = true;
    }
    key.map(|k| KeyboardShortcut::new(m, k))
}

pub fn format_shortcut(m: Modifiers, k: Key) -> String {
    let mut s = String::new();
    if m.ctrl || m.command {
        s.push_str("Ctrl+");
    }
    if m.shift {
        s.push_str("Shift+");
    }
    if m.alt {
        s.push_str("Alt+");
    }
    s.push_str(k.name());
    s
}

/// 快捷鍵可以是鍵盤組合，也可以是滑鼠側鍵。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Key(KeyboardShortcut),
    Pointer(PointerButton),
}

pub fn parse_binding(s: &str) -> Option<Binding> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let btn = match s {
        "後側鍵" | "側鍵後" | "Mouse4" | "Extra1" | "XButton1" => Some(PointerButton::Extra1),
        "前側鍵" | "側鍵前" | "Mouse5" | "Extra2" | "XButton2" => Some(PointerButton::Extra2),
        _ => None,
    };
    if let Some(b) = btn {
        return Some(Binding::Pointer(b));
    }
    parse_shortcut(s).map(Binding::Key)
}

pub fn format_binding(b: Binding) -> String {
    match b {
        Binding::Key(k) => format_shortcut(k.modifiers, k.logical_key),
        Binding::Pointer(PointerButton::Extra1) => "後側鍵".into(),
        Binding::Pointer(PointerButton::Extra2) => "前側鍵".into(),
        Binding::Pointer(PointerButton::Middle) => "中鍵".into(),
        Binding::Pointer(PointerButton::Primary) => "左鍵".into(),
        Binding::Pointer(PointerButton::Secondary) => "右鍵".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcuts_roundtrip() {
        for c in Cmd::ALL {
            let b = parse_binding(c.default_key()).unwrap_or_else(|| panic!("{}", c.default_key()));
            assert_eq!(format_binding(b), c.default_key(), "{:?}", c);
        }
        assert_eq!(parse_binding("Mouse4"), Some(Binding::Pointer(PointerButton::Extra1)));
        assert_eq!(parse_binding("XButton2"), Some(Binding::Pointer(PointerButton::Extra2)));
        assert_eq!(format_binding(Binding::Pointer(PointerButton::Extra1)), "後側鍵");
        let s = Settings::default();
        let j = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        // 舊版或不完整的設定檔也能讀
        let partial: Settings = serde_json::from_str(r#"{"dual":false}"#).unwrap();
        assert!(!partial.dual);
        assert_eq!(partial.row_height, 28.0);
    }

    #[test]
    fn windows_state_roundtrip_and_sanitize() {
        let mut s = Settings::default();
        let tab = |p: &str| TabState { path: PathBuf::from(p), view: ViewMode::Details };
        s.main_pos = Some([100.0, 50.0]);
        s.main_size = Some([1280.0, 760.0]);
        s.windows = vec![
            WindowState { panes: vec![PaneState { tabs: vec![tab("/a"), tab("/b")], active: 1 }], active_pane: 0, dual: false, pos: Some([-1200.0, 30.0]), size: Some([900.0, 600.0]) },
            WindowState { panes: vec![PaneState { tabs: vec![], active: 0 }], ..Default::default() },
            WindowState { panes: vec![PaneState { tabs: vec![tab("/c")], active: 0 }], pos: Some([f32::NAN, 0.0]), size: Some([10.0, 99999.0]), ..Default::default() },
        ];
        // NaN 不能寫進 JSON：先檢查 sanitize，再做存讀
        let c = Settings::sanitize(s.clone());
        s.windows[2].pos = None;
        let j = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.windows.len(), 3);
        assert_eq!(back.windows[0], s.windows[0]);
        assert_eq!(c.windows.len(), 2, "沒有分頁的視窗不還原");
        assert_eq!(c.windows[0].pos, Some([-1200.0, 30.0]), "負座標＝左邊的螢幕，要保留");
        assert_eq!(c.windows[0].panes[0].active, 1);
        assert_eq!(c.windows[1].pos, None);
        assert_eq!(c.windows[1].size, Some([640.0, 4320.0]));
        assert_eq!(c.main_size, Some([1280.0, 760.0]));
        // 舊設定檔沒有 windows 欄位
        let old: Settings = serde_json::from_str(r#"{"dual":true}"#).unwrap();
        assert!(old.windows.is_empty() && old.main_pos.is_none());
        assert_eq!(parse_shortcut(Cmd::NewWindow.default_key()).map(|k| k.logical_key), Some(Key::N));
    }
}

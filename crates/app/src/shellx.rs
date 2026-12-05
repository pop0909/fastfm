//! 檔案總管右鍵選單的延伸功能：新增▸（ShellNew）、開啟檔案的方式▸、傳送到▸、捷徑、在終端機中開啟。
//! 列舉都在背景執行並快取，右鍵選單只讀快取，不會卡畫面。
use eframe::egui;
use fastfm_core::shellnew::{self, NewItem, RawEntry};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ───────────── 新增 ▸ ─────────────

fn new_cache() -> &'static Mutex<Option<Arc<Vec<NewItem>>>> {
    static C: OnceLock<Mutex<Option<Arc<Vec<NewItem>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// 程式啟動時呼叫：背景讀取登錄檔的 ShellNew 清單
pub fn start_load(ctx: Option<egui::Context>) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let v = Arc::new(load_new_items());
        *new_cache().lock().unwrap() = Some(v);
        if let Some(c) = ctx {
            c.request_repaint();
        }
    });
}

/// 快取好的「新增」項目；還在載入回 None
pub fn new_items() -> Option<Arc<Vec<NewItem>>> {
    new_cache().lock().unwrap().clone()
}

/// 登錄檔原始資料與檔案總管的 Classes 快取清單（自我測試報告用）
pub fn raw_shellnew() -> (Vec<RawEntry>, Option<Vec<String>>) {
    imp::read_shellnew()
}

/// 同步讀取（背景執行緒與自我測試用）
pub fn load_new_items() -> Vec<NewItem> {
    let (raw, _classes) = imp::read_shellnew();
    shellnew::build(raw, None)
}

/// 範本資料夾：使用者、所有使用者、%WINDIR%\ShellNew、Office 隨選即用
pub fn template_dirs() -> Vec<PathBuf> {
    let mut v = vec![];
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if let Some(a) = env("APPDATA") {
        v.push(a.join("Microsoft\\Windows\\Templates"));
    }
    if let Some(a) = env("ProgramData") {
        v.push(a.join("Microsoft\\Windows\\Templates"));
    }
    if let Some(w) = env("WINDIR").or_else(|| env("SystemRoot")) {
        v.push(w.join("ShellNew"));
    }
    for k in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(p) = env(k) {
            v.push(p.join("Microsoft Office\\root\\VFS\\Windows\\ShellNew"));
        }
    }
    v
}

/// 把 %VAR% 換成環境變數（找不到的保留原樣）
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 => {
                let name = &after[..j];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

// ───────────── 捷徑 ─────────────

/// 「xxx - 捷徑.lnk」（檔案總管的命名），名稱衝突加 (2)
pub fn shortcut_path_for(dest_dir: &Path, target: &Path) -> PathBuf {
    let s = target.to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    let base = if trimmed.ends_with(':') || target.file_name().is_none() {
        // 磁碟根目錄：「C - 捷徑」
        trimmed.replace(':', "")
    } else {
        target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    };
    fastfm_core::fsops::unique_target(dest_dir, &format!("{} - 捷徑.lnk", base))
}

pub fn is_url(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// 網址捷徑（.url）
pub fn create_url_shortcut(file: &Path, url: &str) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(file).map_err(|e| e.to_string())?;
    write!(f, "[InternetShortcut]\r\nURL={}\r\n", url.trim()).map_err(|e| e.to_string())
}

/// 建立 .lnk 捷徑（target 必須存在）
pub fn create_shortcut(lnk: &Path, target: &Path) -> Result<(), String> {
    if target.symlink_metadata().is_err() {
        return Err(format!("找不到目標：{}", target.display()));
    }
    if lnk.symlink_metadata().is_ok() {
        return Err(format!("已有同名檔案：{}", lnk.display()));
    }
    imp::create_lnk(lnk, target)
}

/// 讀 .lnk 的目標（測試、自我測試用）
pub fn shortcut_target(lnk: &Path) -> Option<PathBuf> {
    imp::lnk_target(lnk)
}

// ───────────── 在終端機中開啟 ─────────────

/// Windows Terminal（App 執行別名是重新分析點，要用 symlink_metadata 判斷）
pub fn find_wt() -> Option<PathBuf> {
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(l).join("Microsoft\\WindowsApps\\wt.exe");
        if p.symlink_metadata().is_ok() {
            return Some(p);
        }
    }
    std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join("wt.exe")).find(|p| p.symlink_metadata().is_ok()))
}

/// (程式, 參數, 工作目錄)：有 Windows Terminal 用 wt -d，否則 PowerShell
pub fn terminal_command(dir: &Path, wt: Option<PathBuf>) -> (PathBuf, Vec<String>, PathBuf) {
    match wt {
        Some(w) => {
            // wt 會把 ; 當成命令分隔
            let d = dir.to_string_lossy().replace(';', "\\;");
            (w, vec!["-d".into(), d], dir.to_path_buf())
        }
        None => (PathBuf::from("powershell.exe"), vec!["-NoExit".into()], dir.to_path_buf()),
    }
}

pub fn open_terminal(dir: &Path) -> Result<String, String> {
    let wt = find_wt();
    let which = if wt.is_some() { "Windows 終端機" } else { "PowerShell" };
    let (prog, args, cwd) = terminal_command(dir, wt);
    let mut c = std::process::Command::new(&prog);
    c.args(&args).current_dir(&cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE
    }
    c.spawn().map(|_| format!("已在{}開啟 {}", which, dir.display())).map_err(|e| format!("無法開啟終端機：{}", e))
}

// ───────────── 開啟檔案的方式 ▸ ─────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Handler {
    /// 顯示名稱
    pub ui: String,
    /// 識別（通常是程式路徑）
    pub name: String,
}

enum Slot {
    Loading,
    Ready(Arc<Vec<Handler>>),
}

fn ow_cache() -> &'static Mutex<HashMap<String, Slot>> {
    static C: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 這個副檔名建議的程式（背景列舉、依副檔名快取）；還在載入回 None
pub fn open_with_list(ext: &str, ctx: &egui::Context) -> Option<Arc<Vec<Handler>>> {
    let key = format!(".{}", ext.trim_start_matches('.').to_lowercase());
    let mut c = ow_cache().lock().unwrap();
    match c.get(&key) {
        Some(Slot::Ready(v)) => return Some(v.clone()),
        Some(Slot::Loading) => return None,
        None => {}
    }
    c.insert(key.clone(), Slot::Loading);
    drop(c);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let v = Arc::new(imp::assoc_handlers(&key));
        ow_cache().lock().unwrap().insert(key, Slot::Ready(v));
        ctx.request_repaint();
    });
    None
}

/// 同步列舉（自我測試用，不執行）
pub fn open_with_list_sync(ext: &str) -> Vec<Handler> {
    imp::assoc_handlers(&format!(".{}", ext.trim_start_matches('.').to_lowercase()))
}

/// 用指定的程式開啟（背景執行）
pub fn open_with_handler(paths: Vec<PathBuf>, handler_name: String) -> std::sync::mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ext = paths.first().and_then(|p| p.extension()).map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        let _ = tx.send(imp::invoke_handler(&paths, &ext, &handler_name));
    });
    rx
}

// ───────────── 傳送到 ▸ ─────────────

#[derive(Clone, Debug, PartialEq)]
pub struct SendTarget {
    pub name: String,
    pub path: PathBuf,
}

pub fn sendto_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Microsoft\\Windows\\SendTo"))
}

fn st_cache() -> &'static Mutex<(Option<std::time::SystemTime>, Option<Arc<Vec<SendTarget>>>, bool)> {
    static C: OnceLock<Mutex<(Option<std::time::SystemTime>, Option<Arc<Vec<SendTarget>>>, bool)>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((None, None, false)))
}

/// 「傳送到」清單（資料夾有變動才在背景重讀）
pub fn sendto_list(ctx: &egui::Context) -> Option<Arc<Vec<SendTarget>>> {
    let dir = sendto_dir()?;
    let mtime = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
    let mut c = st_cache().lock().unwrap();
    if c.1.is_some() && c.0 == mtime {
        return c.1.clone();
    }
    if !c.2 {
        c.2 = true;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let v = Arc::new(list_sendto(&dir));
            let mut c = st_cache().lock().unwrap();
            *c = (mtime, Some(v), false);
            ctx.request_repaint();
        });
    }
    c.1.clone()
}

/// 列出 SendTo 資料夾（略過 desktop.ini 與隱藏檔），名稱用系統顯示名稱（會套用 desktop.ini 的中文名稱、隱藏副檔名）
pub fn list_sendto(dir: &Path) -> Vec<SendTarget> {
    let mut v: Vec<SendTarget> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    n != "desktop.ini" && !n.starts_with('.') && !imp::is_hidden(&e.path())
                })
                .map(|e| {
                    let p = e.path();
                    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let full = e.file_name().to_string_lossy().into_owned();
                    // 傳送到選單一律不顯示副檔名
                    let name = imp::display_name(&p).filter(|n| !n.eq_ignore_ascii_case(&full)).unwrap_or(stem);
                    SendTarget { name, path: p }
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| fastfm_core::util::natural_cmp(&a.name, &b.name));
    v
}

/// 把項目送到目標（模擬拖放到該項目上，跟檔案總管一樣），背景執行
pub fn send_to(paths: Vec<PathBuf>, target: PathBuf) -> std::sync::mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(imp::drop_on(&paths, &target));
    });
    rx
}

/// 分享（Windows 分享面板）
pub fn share(paths: &[PathBuf]) -> Result<(), String> {
    crate::platform::shell_verb(paths, "Windows.ModernShare")
}

// ───────────── Windows 實作 ─────────────

#[cfg(windows)]
mod imp {
    use super::{expand_env, Handler};
    use fastfm_core::shellnew::RawEntry;
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use windows::core::{Interface, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_SUCCESS, POINTL};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IDataObject, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::System::Ole::{IDropTarget, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::System::Registry::*;
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::Storage::FileSystem::{GetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES, INVALID_FILE_ATTRIBUTES};
    use windows::Win32::UI::Shell::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    fn from_w(b: &[u16]) -> String {
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf16_lossy(&b[..n])
    }
    fn com() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
    }

    /// (型別, 原始位元組)
    fn reg_raw(root: HKEY, key: &str, name: &str) -> Option<(u32, Vec<u8>)> {
        unsafe {
            let k = w(key);
            let n = w(name);
            let mut cb = 0u32;
            let mut ty = REG_VALUE_TYPE(0);
            let r = RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_ANY | RRF_NOEXPAND, Some(&mut ty), None, Some(&mut cb));
            if r != ERROR_SUCCESS {
                return None;
            }
            let mut buf = vec![0u8; cb as usize + 2];
            let mut cb2 = buf.len() as u32;
            let r = RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_ANY | RRF_NOEXPAND, Some(&mut ty), Some(buf.as_mut_ptr() as *mut c_void), Some(&mut cb2));
            if r != ERROR_SUCCESS {
                return None;
            }
            buf.truncate(cb2 as usize);
            Some((ty.0, buf))
        }
    }
    fn utf16(b: &[u8]) -> Vec<u16> {
        b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
    }
    fn reg_str(root: HKEY, key: &str, name: &str) -> Option<String> {
        let (ty, b) = reg_raw(root, key, name)?;
        (ty == REG_SZ.0 || ty == REG_EXPAND_SZ.0).then(|| from_w(&utf16(&b)))
    }
    fn key_exists(root: HKEY, key: &str) -> bool {
        unsafe {
            let k = w(key);
            let mut hk = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(k.as_ptr()), 0, KEY_READ, &mut hk) == ERROR_SUCCESS {
                let _ = RegCloseKey(hk);
                true
            } else {
                false
            }
        }
    }
    fn indirect(s: &str) -> String {
        let s = expand_env(s.trim());
        if !s.starts_with('@') {
            return s;
        }
        unsafe {
            let src = w(&s);
            let mut out = [0u16; 512];
            if SHLoadIndirectString(PCWSTR(src.as_ptr()), &mut out, None).is_ok() {
                return from_w(&out);
            }
        }
        String::new()
    }
    fn dot_keys() -> Vec<String> {
        let mut v = vec![];
        unsafe {
            let mut i = 0u32;
            loop {
                let mut buf = [0u16; 256];
                let mut len = buf.len() as u32;
                let r = RegEnumKeyExW(HKEY_CLASSES_ROOT, i, PWSTR(buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None);
                if r != ERROR_SUCCESS {
                    break;
                }
                let s = String::from_utf16_lossy(&buf[..len as usize]);
                if s.starts_with('.') {
                    v.push(s);
                }
                i += 1;
            }
        }
        v
    }

    pub fn read_shellnew() -> (Vec<RawEntry>, Option<Vec<String>>) {
        com();
        let classes = reg_raw(HKEY_CURRENT_USER, "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Discardable\\PostSetup\\ShellNew", "Classes")
            .filter(|(ty, _)| *ty == REG_MULTI_SZ.0)
            .map(|(_, b)| {
                let u = utf16(&b);
                u.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect::<Vec<_>>()
            })
            .filter(|v: &Vec<String>| v.iter().any(|s| s.starts_with('.')));
        // 檔案總管的 Classes 快取常常過期（使用者電腦上就少了 .txt .bmp .py），所以一律列舉 HKCR，
        // 依副檔名排序，跟檔案總管實際顯示的順序一致；Classes 只放進自我測試報告參考。
        let exts: Vec<String> = dot_keys();
        let mut out = vec![];
        for ext in exts {
            let prog = reg_str(HKEY_CLASSES_ROOT, &ext, "").filter(|p| !p.is_empty());
            let mut cands = vec![];
            if let Some(p) = &prog {
                cands.push(format!("{}\\{}\\ShellNew", ext, p));
            }
            cands.push(format!("{}\\ShellNew", ext));
            let Some(key) = cands.into_iter().find(|k| key_exists(HKEY_CLASSES_ROOT, k)) else { continue };
            let get = |n: &str| reg_raw(HKEY_CLASSES_ROOT, &key, n);
            let data = get("Data").map(|(ty, b)| if ty == REG_SZ.0 || ty == REG_EXPAND_SZ.0 { from_w(&utf16(&b)).into_bytes() } else { b });
            let s = |n: &str| reg_str(HKEY_CLASSES_ROOT, &key, n).filter(|x| !x.is_empty());
            out.push(RawEntry {
                type_name: crate::winshell::type_name(&ext[1..]).unwrap_or_default(),
                null_file: get("NullFile").is_some(),
                file_name: s("FileName").map(|f| expand_env(&f)),
                data,
                command: s("Command"),
                menu_text: s("MenuText").map(|m| indirect(&m)),
                item_name: s("ItemName").map(|m| indirect(&m)),
                ext,
            });
        }
        // Store 版記事本／小畫家／Python 等封裝 App 的「新增」項目寫在套件的 AppxManifest.xml，不在 HKCR
        for e in packaged_shellnew() {
            if !out.iter().any(|o: &RawEntry| o.ext.eq_ignore_ascii_case(&e.ext)) {
                out.push(e);
            }
        }
        (out, classes)
    }

    fn sub_keys(root: HKEY, key: &str) -> Vec<String> {
        let mut v = vec![];
        unsafe {
            let k = w(key);
            let mut hk = HKEY::default();
            if RegOpenKeyExW(root, PCWSTR(k.as_ptr()), 0, KEY_READ, &mut hk) != ERROR_SUCCESS {
                return v;
            }
            let mut i = 0u32;
            loop {
                let mut buf = [0u16; 512];
                let mut len = buf.len() as u32;
                if RegEnumKeyExW(hk, i, PWSTR(buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None) != ERROR_SUCCESS {
                    break;
                }
                v.push(String::from_utf16_lossy(&buf[..len as usize]));
                i += 1;
            }
            let _ = RegCloseKey(hk);
        }
        v
    }

    fn packaged_shellnew() -> Vec<RawEntry> {
        const REPO: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
        let mut out: Vec<RawEntry> = vec![];
        // 新版本排在後面：倒著看，同一個副檔名以最新版為準
        for full in sub_keys(HKEY_CURRENT_USER, REPO).into_iter().rev() {
            let Some(root) = reg_str(HKEY_CURRENT_USER, &format!("{}\\{}", REPO, full), "PackageRootFolder").filter(|r| !r.is_empty()) else { continue };
            let root = PathBuf::from(root);
            let Ok(xml) = std::fs::read_to_string(root.join("AppxManifest.xml")) else { continue };
            if !xml.contains("ShellNewFileName") {
                continue;
            }
            for (ext, file, disp) in fastfm_core::shellnew::parse_manifest_shellnew(&xml) {
                if out.iter().any(|o| o.ext == ext) {
                    continue;
                }
                let tpl = root.join(&file);
                let menu = disp.and_then(|d| match fastfm_core::shellnew::ms_resource_ref(&full, &d) {
                    Some(r) => Some(indirect(&r)).filter(|x| !x.is_empty()),
                    None => Some(d),
                });
                out.push(RawEntry {
                    type_name: crate::winshell::type_name(&ext[1..]).unwrap_or_default(),
                    file_name: Some(tpl.display().to_string()),
                    menu_text: menu,
                    ext,
                    ..Default::default()
                });
            }
        }
        out
    }

    pub fn create_lnk(lnk: &Path, target: &Path) -> Result<(), String> {
        com();
        unsafe {
            let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
            let t = crate::platform::imp::wide(target);
            sl.SetPath(PCWSTR(t.as_ptr())).map_err(|e| e.to_string())?;
            if let Some(d) = target.parent().filter(|_| target.is_file()) {
                let dw = crate::platform::imp::wide(d);
                let _ = sl.SetWorkingDirectory(PCWSTR(dw.as_ptr()));
            }
            let pf: IPersistFile = sl.cast().map_err(|e| e.to_string())?;
            let l = crate::platform::imp::wide(lnk);
            pf.Save(PCWSTR(l.as_ptr()), true).map_err(|e| e.to_string())
        }
    }

    pub fn lnk_target(lnk: &Path) -> Option<PathBuf> {
        com();
        unsafe {
            let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let pf: IPersistFile = sl.cast().ok()?;
            let l = crate::platform::imp::wide(lnk);
            pf.Load(PCWSTR(l.as_ptr()), windows::Win32::System::Com::STGM(0)).ok()?;
            let mut buf = [0u16; 1024];
            sl.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let s = from_w(&buf);
            (!s.is_empty()).then(|| PathBuf::from(s))
        }
    }

    unsafe fn enum_handlers(ext: &str) -> Vec<IAssocHandler> {
        let e = w(ext);
        let mut v = vec![];
        if let Ok(en) = SHAssocEnumHandlers(PCWSTR(e.as_ptr()), ASSOC_FILTER_RECOMMENDED) {
            loop {
                let mut one: [Option<IAssocHandler>; 1] = [None];
                let mut got = 0u32;
                if en.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                    break;
                }
                if let Some(h) = one[0].take() {
                    v.push(h);
                }
                if v.len() > 40 {
                    break;
                }
            }
        }
        v
    }
    unsafe fn pw(p: windows::core::Result<PWSTR>) -> String {
        match p {
            Ok(s) if !s.is_null() => {
                let r = s.to_string().unwrap_or_default();
                windows::Win32::System::Com::CoTaskMemFree(Some(s.0 as *const c_void));
                r
            }
            _ => String::new(),
        }
    }

    pub fn assoc_handlers(ext: &str) -> Vec<Handler> {
        com();
        unsafe {
            let mut out: Vec<Handler> = vec![];
            for h in enum_handlers(ext) {
                let ui = pw(h.GetUIName());
                let name = pw(h.GetName());
                if ui.is_empty() || out.iter().any(|o| o.name == name) {
                    continue;
                }
                out.push(Handler { ui, name });
            }
            out
        }
    }

    pub fn invoke_handler(paths: &[PathBuf], ext: &str, name: &str) -> Result<(), String> {
        com();
        unsafe {
            let h = enum_handlers(ext).into_iter().find(|h| pw(h.GetName()) == name).ok_or("找不到這個程式")?;
            let (arr, pidls) = crate::platform::imp::item_array(paths).ok_or("無法取得項目")?;
            let r = (|| -> Result<(), String> {
                let d: IDataObject = arr.BindToHandler(None, &BHID_DataObject).map_err(|e| e.to_string())?;
                h.Invoke(&d).map_err(|e| e.to_string())
            })();
            crate::platform::imp::free_pidls(pidls);
            pump(1500);
            r
        }
    }

    /// 讓 STA 執行緒上的 Shell 物件把事情做完（例如壓縮資料夾的拖放是非同步的）
    fn pump(ms: u64) {
        use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        unsafe {
            let mut m = MSG::default();
            while std::time::Instant::now() < end {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
    }

    pub fn drop_on(paths: &[PathBuf], target: &Path) -> Result<(), String> {
        com();
        unsafe {
            let t = crate::platform::imp::wide(target);
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(t.as_ptr()), None).map_err(|e| e.to_string())?;
            let dt: IDropTarget = item.BindToHandler(None, &BHID_SFUIObject).map_err(|e| format!("這個目標不接受傳送：{}", e))?;
            let (arr, pidls) = crate::platform::imp::item_array(paths).ok_or("無法取得項目")?;
            let r = (|| -> Result<(), String> {
                let d: IDataObject = arr.BindToHandler(None, &BHID_DataObject).map_err(|e| e.to_string())?;
                let pt = POINTL::default();
                let mut eff: DROPEFFECT = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
                dt.DragEnter(&d, MODIFIERKEYS_FLAGS(0), pt, &mut eff).map_err(|e| e.to_string())?;
                if eff.0 == 0 {
                    let _ = dt.DragLeave();
                    return Err("目標不接受這些項目".into());
                }
                dt.Drop(&d, MODIFIERKEYS_FLAGS(0), pt, &mut eff).map_err(|e| e.to_string())
            })();
            crate::platform::imp::free_pidls(pidls);
            pump(3000);
            r
        }
    }

    pub fn is_hidden(p: &Path) -> bool {
        unsafe {
            let a = GetFileAttributesW(PCWSTR(crate::platform::imp::wide(p).as_ptr()));
            a != INVALID_FILE_ATTRIBUTES && a & FILE_ATTRIBUTE_HIDDEN.0 != 0
        }
    }

    pub fn display_name(p: &Path) -> Option<String> {
        unsafe {
            let wp = crate::platform::imp::wide(p);
            let mut sfi = SHFILEINFOW::default();
            let r = SHGetFileInfoW(PCWSTR(wp.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut sfi), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_DISPLAYNAME);
            (r != 0).then(|| from_w(&sfi.szDisplayName)).filter(|s| !s.is_empty())
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Handler;
    use fastfm_core::shellnew::RawEntry;
    use std::path::{Path, PathBuf};
    pub fn read_shellnew() -> (Vec<RawEntry>, Option<Vec<String>>) {
        let zip = vec![0x50, 0x4b, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        (
            vec![
                RawEntry { ext: ".txt".into(), type_name: "文字文件".into(), null_file: true, ..Default::default() },
                RawEntry { ext: ".zip".into(), type_name: "壓縮的 (zipped) 資料夾".into(), data: Some(zip), ..Default::default() },
            ],
            None,
        )
    }
    pub fn create_lnk(lnk: &Path, target: &Path) -> Result<(), String> {
        std::os::unix::fs::symlink(target, lnk).map_err(|e| e.to_string())
    }
    pub fn lnk_target(lnk: &Path) -> Option<PathBuf> {
        std::fs::read_link(lnk).ok()
    }
    pub fn assoc_handlers(_ext: &str) -> Vec<Handler> {
        vec![]
    }
    pub fn invoke_handler(_p: &[PathBuf], _e: &str, _n: &str) -> Result<(), String> {
        Err("只支援 Windows".into())
    }
    pub fn drop_on(_p: &[PathBuf], _t: &Path) -> Result<(), String> {
        Err("只支援 Windows".into())
    }
    pub fn is_hidden(_p: &Path) -> bool {
        false
    }
    pub fn display_name(_p: &Path) -> Option<String> {
        None
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_expand() {
        std::env::set_var("FASTFM_T_X", "C:\\Win");
        assert_eq!(expand_env("%FASTFM_T_X%\\ShellNew\\a.docx"), "C:\\Win\\ShellNew\\a.docx");
        assert_eq!(expand_env("100% %NOPE_FASTFM% x"), "100% %NOPE_FASTFM% x");
        assert_eq!(expand_env("plain"), "plain");
    }

    #[test]
    fn shortcut_names() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("報告.docx");
        std::fs::write(&t, b"x").unwrap();
        let l = shortcut_path_for(d.path(), &t);
        assert_eq!(l.file_name().unwrap(), "報告.docx - 捷徑.lnk");
        std::fs::write(&l, b"").unwrap();
        assert_eq!(shortcut_path_for(d.path(), &t).file_name().unwrap(), "報告.docx - 捷徑 (2).lnk");
        assert_eq!(shortcut_path_for(d.path(), Path::new("C:\\")).file_name().unwrap(), "C - 捷徑.lnk");
        assert!(is_url(" https://a.b ") && !is_url("C:\\x"));
        let u = d.path().join("站.url");
        create_url_shortcut(&u, "https://example.com").unwrap();
        assert!(std::fs::read_to_string(&u).unwrap().contains("URL=https://example.com"));
        assert!(create_shortcut(&d.path().join("x.lnk"), &d.path().join("missing")).is_err());
    }

    #[test]
    fn terminal_cmd() {
        let (p, a, c) = terminal_command(Path::new("C:\\a;b"), Some(PathBuf::from("wt.exe")));
        assert_eq!(p, PathBuf::from("wt.exe"));
        assert_eq!(a, ["-d", "C:\\a\\;b"]);
        assert_eq!(c, PathBuf::from("C:\\a;b"));
        let (p, _, c) = terminal_command(Path::new("D:\\x"), None);
        assert_eq!(p, PathBuf::from("powershell.exe"));
        assert_eq!(c, PathBuf::from("D:\\x"));
    }

    #[test]
    fn sendto_listing_skips_ini_and_sorts() {
        let d = tempfile::tempdir().unwrap();
        for n in ["desktop.ini", "b.lnk", "a 10.lnk", "a 2.lnk"] {
            std::fs::write(d.path().join(n), b"").unwrap();
        }
        let v = list_sendto(d.path());
        let names: Vec<&str> = v.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a 2", "a 10", "b"]);
    }

    #[test]
    fn fallback_new_items() {
        let v = load_new_items();
        assert_eq!(v[0].kind, fastfm_core::shellnew::NewKind::Folder);
        assert_eq!(v[1].kind, fastfm_core::shellnew::NewKind::Shortcut);
        assert!(v.iter().any(|i| i.ext == ".txt"));
    }
}

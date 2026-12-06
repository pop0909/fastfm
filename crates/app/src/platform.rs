//! 平台相關：用預設程式開啟、Shell 縮圖、磁碟清單、記憶體用量。
use std::path::{Path, PathBuf};

pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[cfg(windows)]
pub(crate) mod imp {
    use super::Thumb;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HWND, SIZE};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::FileSystem::GetLogicalDrives;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    pub(crate) fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn open_default(p: &Path) -> Result<(), String> {
        let w = wide(p);
        let r = unsafe { ShellExecuteW(HWND::default(), w!("open"), PCWSTR(w.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        if r.0 as isize > 32 {
            Ok(())
        } else {
            Err(format!("無法開啟（代碼 {}）", r.0 as isize))
        }
    }

    pub fn reveal(p: &Path) -> Result<(), String> {
        std::process::Command::new("explorer.exe").arg(format!("/select,{}", p.display())).spawn().map(|_| ()).map_err(|e| e.to_string())
    }

    /// 用 IShellItemImageFactory 取得與檔案總管相同的縮圖（影片、PDF、Office 等）。
    pub fn shell_thumbnail(p: &Path, size: u32) -> Option<Thumb> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let w = wide(p);
            let fac: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
            let sz = SIZE { cx: size as i32, cy: size as i32 };
            let hbm = fac.GetImage(sz, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY).ok()?;
            let mut bm = BITMAP::default();
            let got = GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut c_void));
            if got == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
                let _ = DeleteObject(HGDIOBJ(hbm.0));
                return None;
            }
            let (wd, ht) = (bm.bmWidth, bm.bmHeight.abs());
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = wd;
            bi.bmiHeader.biHeight = -ht; // 由上而下
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;
            let mut buf = vec![0u8; (wd * ht * 4) as usize];
            let hdc = GetDC(HWND::default());
            let lines = GetDIBits(hdc, hbm, 0, ht as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
            ReleaseDC(HWND::default(), hdc);
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            if lines == 0 {
                return None;
            }
            let all_zero_alpha = buf.chunks_exact(4).all(|c| c[3] == 0);
            for c in buf.chunks_exact_mut(4) {
                c.swap(0, 2);
                if all_zero_alpha {
                    c[3] = 255;
                }
            }
            Some(Thumb { w: wd as u32, h: ht as u32, rgba: buf })
        }
    }

    pub fn drives() -> Vec<PathBuf> {
        let mask = unsafe { GetLogicalDrives() };
        (0..26).filter(|i| mask & (1 << i) != 0).map(|i| PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char))).collect()
    }

    /// (工作集, 私有位元組)
    pub fn memory() -> Option<(u64, u64)> {
        unsafe {
            let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb).ok().ok()?;
            Some((c.WorkingSetSize as u64, c.PrivateUsage as u64))
        }
    }

    // ── 系統剪貼簿（CF_HDROP，與檔案總管互通）──
    use windows::Win32::Foundation::{HANDLE, HGLOBAL, POINT, BOOL};
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_SHIFT};

    unsafe fn put(fmt: u32, bytes: &[u8]) -> bool {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { return false };
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        SetClipboardData(fmt, HANDLE(h.0)).is_ok()
    }

    pub fn set_clipboard_files(paths: &[PathBuf], cut: bool) -> bool {
        unsafe {
            if OpenClipboard(HWND::default()).is_err() {
                return false;
            }
            let _ = EmptyClipboard();
            // DROPFILES + 以 \0 分隔、\0\0 結尾的寬字元路徑清單
            let mut list: Vec<u16> = Vec::new();
            for p in paths {
                list.extend(p.as_os_str().encode_wide());
                list.push(0);
            }
            list.push(0);
            let hdr = std::mem::size_of::<DROPFILES>();
            let mut buf = vec![0u8; hdr + list.len() * 2];
            let df = DROPFILES { pFiles: hdr as u32, pt: POINT::default(), fNC: BOOL(0), fWide: BOOL(1) };
            std::ptr::copy_nonoverlapping(&df as *const _ as *const u8, buf.as_mut_ptr(), hdr);
            std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, buf.as_mut_ptr().add(hdr), list.len() * 2);
            let ok = put(CF_HDROP.0 as u32, &buf);
            let eff = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            let effect: u32 = if cut { 2 } else { 5 };
            put(eff, &effect.to_le_bytes());
            let txt: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            let mut t: Vec<u16> = txt.join("\r\n").encode_utf16().collect();
            t.push(0);
            put(CF_UNICODETEXT.0 as u32, std::slice::from_raw_parts(t.as_ptr() as *const u8, t.len() * 2));
            let _ = CloseClipboard();
            ok
        }
    }

    pub fn get_clipboard_files() -> Option<(Vec<PathBuf>, bool)> {
        use std::os::windows::ffi::OsStringExt;
        unsafe {
            IsClipboardFormatAvailable(CF_HDROP.0 as u32).ok()?;
            OpenClipboard(HWND::default()).ok()?;
            let res = (|| {
                let h = GetClipboardData(CF_HDROP.0 as u32).ok()?;
                let hdrop = HDROP(h.0);
                let n = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                let mut v = Vec::new();
                for i in 0..n {
                    let len = DragQueryFileW(hdrop, i, None) as usize;
                    let mut b = vec![0u16; len + 1];
                    DragQueryFileW(hdrop, i, Some(&mut b));
                    b.truncate(len);
                    v.push(PathBuf::from(std::ffi::OsString::from_wide(&b)));
                }
                let eff = RegisterClipboardFormatW(w!("Preferred DropEffect"));
                let mut cut = false;
                if let Ok(he) = GetClipboardData(eff) {
                    let p = GlobalLock(HGLOBAL(he.0)) as *const u32;
                    if !p.is_null() {
                        cut = *p & 2 != 0 && *p & 1 == 0;
                        let _ = GlobalUnlock(HGLOBAL(he.0));
                    }
                }
                Some((v, cut))
            })();
            let _ = CloseClipboard();
            res.filter(|(v, _)| !v.is_empty())
        }
    }

    /// Ctrl+V 是否按下（系統剪貼簿沒有文字時 egui 不會送出 Paste 事件，所以直接查鍵盤狀態）
    pub fn ctrl_v_down() -> bool {
        unsafe { (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 && (GetAsyncKeyState(0x56) as u16 & 0x8000) != 0 }
    }

    /// 目前 Ctrl / Shift 是否按著（外部拖放進來時決定複製或移動）
    pub fn modifiers_now() -> Option<(bool, bool)> {
        unsafe {
            let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
            Some((down(VK_CONTROL.0 as i32), down(VK_SHIFT.0 as i32)))
        }
    }

    // ── 視窗外觀、Shell 右鍵選單、拖曳到外部、已知資料夾 ──
    use windows::core::{implement, PCSTR, HRESULT};
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
    use windows::Win32::System::Com::{IDataObject, CoTaskMemFree};
    use windows::Win32::System::Ole::{DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_LINK};
    use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_LBUTTON};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, GetCursorPos, TrackPopupMenuEx, TPM_RETURNCMD, TPM_RIGHTBUTTON};

    pub(crate) fn hwnd() -> HWND {
        HWND(super::HWND_VAL.load(std::sync::atomic::Ordering::Relaxed) as *mut c_void)
    }

    /// 深色標題列與 Win11 圓角／Mica 背板（失敗就忽略，舊版 Windows 不支援）
    pub fn style_window(dark: bool) {
        let h = hwnd();
        if h.0.is_null() {
            return;
        }
        unsafe {
            let v: i32 = dark as i32;
            let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(20), &v as *const _ as *const c_void, 4);
            // 33 = DWMWA_WINDOW_CORNER_PREFERENCE, 2 = 圓角
            let round: i32 = 2;
            let _ = DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(33), &round as *const _ as *const c_void, 4);
        }
    }

    pub(crate) unsafe fn item_array(paths: &[PathBuf]) -> Option<(IShellItemArray, Vec<*mut ITEMIDLIST>)> {
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        for p in paths {
            let w = wide(p);
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
                pidls.push(pidl);
            }
        }
        if pidls.is_empty() {
            return None;
        }
        let consts: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const _).collect();
        match SHCreateShellItemArrayFromIDLists(&consts) {
            Ok(a) => Some((a, pidls)),
            Err(_) => {
                for p in pidls {
                    CoTaskMemFree(Some(p as *const c_void));
                }
                None
            }
        }
    }
    pub(crate) unsafe fn free_pidls(v: Vec<*mut ITEMIDLIST>) {
        for p in v {
            CoTaskMemFree(Some(p as *const c_void));
        }
    }

    unsafe fn invoke(cm: &IContextMenu, verb_id: Option<u32>, verb: Option<&[u8]>) -> Result<(), String> {
        let mut ici = CMINVOKECOMMANDINFOEX::default();
        ici.cbSize = std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32;
        ici.hwnd = hwnd();
        ici.nShow = SW_SHOWNORMAL.0;
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        ici.ptInvoke = pt;
        ici.fMask = CMIC_MASK_PTINVOKE;
        if let Some(id) = verb_id {
            ici.lpVerb = PCSTR(id as usize as *const u8);
            ici.lpVerbW = PCWSTR(id as usize as *const u16);
            ici.fMask |= 0x4000; // CMIC_MASK_UNICODE
        } else if let Some(v) = verb {
            ici.lpVerb = PCSTR(v.as_ptr());
        }
        cm.InvokeCommand(&ici as *const _ as *const CMINVOKECOMMANDINFO).map_err(|e| e.to_string())
    }

    /// Windows 原生右鍵選單（在游標位置彈出）
    pub fn shell_menu(paths: &[PathBuf]) -> Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let (arr, pidls) = item_array(paths).ok_or("無法取得項目")?;
            let r = (|| -> Result<(), String> {
                let cm: IContextMenu = arr.BindToHandler(None, &BHID_SFUIObject).map_err(|e| e.to_string())?;
                let menu = CreatePopupMenu().map_err(|e| e.to_string())?;
                cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).map_err(|e| e.to_string())?;
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, hwnd(), None);
                let res = if cmd.0 > 0 { invoke(&cm, Some(cmd.0 as u32 - 1), None) } else { Ok(()) };
                let _ = DestroyMenu(menu);
                res
            })();
            free_pidls(pidls);
            r
        }
    }

    /// Shell 位置（shell:名稱、::{CLSID}）對應的實體資料夾；沒有（控制台、手機…）回 None
    pub fn shell_fs_path(name: &str) -> Option<PathBuf> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let parse = |n: &str| -> Option<*mut ITEMIDLIST> {
                let w: Vec<u16> = n.encode_utf16().chain(Some(0)).collect();
                let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
                (SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).is_ok() && !pidl.is_null()).then_some(pidl)
            };
            // 「下載」「文件」等 CLSID 掛在「本機」底下：::{CLSID} 解析不到就試 ::{本機}\::{CLSID}
            let pidl = match parse(name) {
                Some(p) => p,
                None if name.starts_with("::") => parse(&format!("::{{20D04FE0-3AEA-1069-A2D8-08002B30309D}}\\{}", name))?,
                None => return None,
            };
            let mut buf = [0u16; 32768];
            let ok = SHGetPathFromIDListEx(pidl, &mut buf, GPFIDL_DEFAULT).as_bool();
            CoTaskMemFree(Some(pidl as *const c_void));
            if !ok {
                return None;
            }
            let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
            (n > 0 && p.is_dir()).then_some(p)
        }
    }

    /// 列出原生右鍵選單的項目（文字, 動詞），只查詢不執行任何項目（自我測試用）
    pub fn shell_menu_items(paths: &[PathBuf], extended: bool) -> Result<Vec<(String, String)>, String> {
        use windows::Win32::UI::WindowsAndMessaging as wm;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let (arr, pidls) = item_array(paths).ok_or("無法取得項目")?;
            let r = (|| -> Result<Vec<(String, String)>, String> {
                let cm: IContextMenu = arr.BindToHandler(None, &BHID_SFUIObject).map_err(|e| e.to_string())?;
                let menu = wm::CreatePopupMenu().map_err(|e| e.to_string())?;
                let flags = if extended { CMF_NORMAL | CMF_EXTENDEDVERBS } else { CMF_NORMAL };
                cm.QueryContextMenu(menu, 0, 1, 0x7FFF, flags).map_err(|e| e.to_string())?;
                let mut out = vec![];
                fn walk(cm: &IContextMenu, m: wm::HMENU, depth: usize, out: &mut Vec<(String, String)>) {
                    unsafe {
                        let n = wm::GetMenuItemCount(m);
                        for i in 0..n.max(0) {
                            let mut buf = [0u16; 256];
                            let len = wm::GetMenuStringW(m, i as u32, Some(&mut buf), wm::MF_BYPOSITION);
                            let text = String::from_utf16_lossy(&buf[..len.max(0) as usize]).replace('&', "");
                            let sub = wm::GetSubMenu(m, i);
                            let id = wm::GetMenuItemID(m, i);
                            let mut verb = String::new();
                            if sub.is_invalid() && id != u32::MAX && id >= 1 {
                                let mut vb = [0u16; 128];
                                if cm.GetCommandString((id - 1) as usize, GCS_VERBW, None, windows::core::PSTR(vb.as_mut_ptr() as *mut u8), vb.len() as u32).is_ok() {
                                    let e = vb.iter().position(|&c| c == 0).unwrap_or(0);
                                    verb = String::from_utf16_lossy(&vb[..e]);
                                }
                            }
                            if text.is_empty() && verb.is_empty() {
                                continue; // 分隔線
                            }
                            out.push((format!("{}{}", "  ".repeat(depth), text), verb));
                            if !sub.is_invalid() && depth < 3 {
                                walk(cm, sub, depth + 1, out);
                            }
                        }
                    }
                }
                walk(&cm, menu, 0, &mut out);
                let _ = wm::DestroyMenu(menu);
                Ok(out)
            })();
            free_pidls(pidls);
            r
        }
    }

    /// 以 Shell 動詞執行（例如 "properties"）
    pub fn shell_verb(paths: &[PathBuf], verb: &str) -> Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let (arr, pidls) = item_array(paths).ok_or("無法取得項目")?;
            let r = (|| -> Result<(), String> {
                let cm: IContextMenu = arr.BindToHandler(None, &BHID_SFUIObject).map_err(|e| e.to_string())?;
                let menu = CreatePopupMenu().map_err(|e| e.to_string())?;
                let _ = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
                let mut v = verb.as_bytes().to_vec();
                v.push(0);
                let res = invoke(&cm, None, Some(&v));
                let _ = DestroyMenu(menu);
                res
            })();
            free_pidls(pidls);
            r
        }
    }

    pub fn open_with(p: &Path) -> Result<(), String> {
        let w = wide(p);
        let info = OPENASINFO { pcszFile: PCWSTR(w.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
        unsafe { SHOpenWithDialog(hwnd(), &info).map_err(|e| e.to_string()) }
    }

    #[implement(IDropSource)]
    pub(crate) struct DropSource;
    #[allow(non_snake_case)]
    impl IDropSource_Impl for DropSource_Impl {
        fn QueryContinueDrag(&self, esc: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            if esc.as_bool() {
                HRESULT(0x0004_0101) // DRAGDROP_S_CANCEL
            } else if keys.0 & MK_LBUTTON.0 == 0 {
                HRESULT(0x0004_0100) // DRAGDROP_S_DROP
            } else {
                HRESULT(0)
            }
        }
        fn GiveFeedback(&self, _e: DROPEFFECT) -> HRESULT {
            HRESULT(0x0004_0102) // DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    /// 把檔案拖到 FastFM 以外（檔案總管、桌面、其他程式）。會阻塞到放開滑鼠。
    pub fn drag_out(paths: &[PathBuf]) -> Option<u32> {
        unsafe {
            let (arr, pidls) = item_array(paths)?;
            let r = (|| {
                let data: IDataObject = arr.BindToHandler(None, &BHID_DataObject).ok()?;
                let src: IDropSource = DropSource.into();
                let mut eff = DROPEFFECT(0);
                let _ = DoDragDrop(&data, &src, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK, &mut eff);
                Some(eff.0)
            })();
            free_pidls(pidls);
            r
        }
    }

    pub fn known_folder(name: &str) -> Option<PathBuf> {
        let id = match name {
            "desktop" => &FOLDERID_Desktop,
            "downloads" => &FOLDERID_Downloads,
            "documents" => &FOLDERID_Documents,
            "pictures" => &FOLDERID_Pictures,
            "videos" => &FOLDERID_Videos,
            "music" => &FOLDERID_Music,
            _ => return None,
        };
        unsafe {
            let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const c_void));
            s.map(PathBuf::from)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Thumb;
    use std::path::{Path, PathBuf};
    pub fn open_default(p: &Path) -> Result<(), String> {
        std::process::Command::new("xdg-open").arg(p).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    pub fn reveal(p: &Path) -> Result<(), String> {
        open_default(p.parent().unwrap_or(p))
    }
    pub fn shell_thumbnail(_p: &Path, _size: u32) -> Option<Thumb> {
        None
    }
    pub fn drives() -> Vec<PathBuf> {
        vec![PathBuf::from("/")]
    }
    pub fn set_clipboard_files(_p: &[PathBuf], _cut: bool) -> bool {
        false
    }
    pub fn get_clipboard_files() -> Option<(Vec<PathBuf>, bool)> {
        None
    }
    pub fn ctrl_v_down() -> bool {
        false
    }
    pub fn style_window(_dark: bool) {}
    pub fn modifiers_now() -> Option<(bool, bool)> {
        None
    }
    pub fn shell_menu(_p: &[PathBuf]) -> Result<(), String> {
        Err("只支援 Windows".into())
    }
    pub fn shell_fs_path(_name: &str) -> Option<PathBuf> {
        None
    }
    pub fn shell_menu_items(_p: &[PathBuf], _e: bool) -> Result<Vec<(String, String)>, String> {
        Err("只有 Windows 有".into())
    }
    pub fn shell_verb(_p: &[PathBuf], _v: &str) -> Result<(), String> {
        Err("只支援 Windows".into())
    }
    pub fn open_with(_p: &Path) -> Result<(), String> {
        Err("只支援 Windows".into())
    }
    pub fn drag_out(_p: &[PathBuf]) -> Option<u32> {
        None
    }
    pub fn known_folder(name: &str) -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let sub = match name {
            "desktop" => "Desktop",
            "downloads" => "Downloads",
            "documents" => "Documents",
            "pictures" => "Pictures",
            "videos" => "Videos",
            "music" => "Music",
            _ => return None,
        };
        Some(home.join(sub))
    }
    pub fn memory() -> Option<(u64, u64)> {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let get = |k: &str| -> Option<u64> {
            s.lines().find(|l| l.starts_with(k))?.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb * 1024)
        };
        Some((get("VmRSS:")?, get("RssAnon:").unwrap_or(0)))
    }
}

pub fn open_default(p: &Path) -> Result<(), String> {
    imp::open_default(p)
}
pub fn reveal(p: &Path) -> Result<(), String> {
    imp::reveal(p)
}
pub fn shell_thumbnail(p: &Path, size: u32) -> Option<Thumb> {
    imp::shell_thumbnail(p, size)
}
pub fn drives() -> Vec<PathBuf> {
    imp::drives()
}
pub fn memory() -> Option<(u64, u64)> {
    imp::memory()
}
pub fn set_clipboard_files(p: &[PathBuf], cut: bool) -> bool {
    imp::set_clipboard_files(p, cut)
}
pub fn get_clipboard_files() -> Option<(Vec<PathBuf>, bool)> {
    imp::get_clipboard_files()
}
pub fn ctrl_v_down() -> bool {
    imp::ctrl_v_down()
}
pub fn modifiers_now() -> Option<(bool, bool)> {
    imp::modifiers_now()
}
/// 主視窗 HWND（Windows）；0＝未知
#[allow(dead_code)]
pub static HWND_VAL: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
pub fn style_window(dark: bool) {
    imp::style_window(dark)
}
pub fn shell_menu(p: &[PathBuf]) -> Result<(), String> {
    imp::shell_menu(p)
}
pub fn shell_fs_path(name: &str) -> Option<PathBuf> {
    imp::shell_fs_path(name)
}
#[allow(dead_code)]
pub fn shell_menu_items(p: &[PathBuf], extended: bool) -> Result<Vec<(String, String)>, String> {
    imp::shell_menu_items(p, extended)
}
pub fn shell_verb(p: &[PathBuf], verb: &str) -> Result<(), String> {
    imp::shell_verb(p, verb)
}
pub fn open_with(p: &Path) -> Result<(), String> {
    imp::open_with(p)
}
pub fn drag_out(p: &[PathBuf]) -> Option<u32> {
    imp::drag_out(p)
}
/// desktop/downloads/documents/pictures/videos/music
pub fn known_folder(name: &str) -> Option<PathBuf> {
    imp::known_folder(name)
}

/// 「本機」虛擬路徑（列出磁碟）
pub fn is_root_view(p: &Path) -> bool {
    p.as_os_str().is_empty()
}

/// 資源回收筒虛擬路徑
pub const BIN_PATH: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";
pub fn is_bin(p: &Path) -> bool {
    p.as_os_str() == BIN_PATH
}
/// 本機／資源回收筒／\\server 等不是真實資料夾的位置
pub fn is_virtual(p: &Path) -> bool {
    is_root_view(p) || is_bin(p) || fastfm_core::unc::parse_unc(&p.to_string_lossy()).map(|u| u.is_server_only()).unwrap_or(false)
}

#[cfg(windows)]
pub fn tz_offset_secs() -> Option<i64> {
    // 用 C 執行階段無關的方法：比較 FileTimeToLocalFileTime
    use windows::Win32::Foundation::{FILETIME};
    use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    let ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0x01d0_0000 };
    let mut lt = FILETIME::default();
    unsafe { FileTimeToLocalFileTime(&ft, &mut lt).ok()? };
    let a = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
    let b = ((lt.dwHighDateTime as i64) << 32) | lt.dwLowDateTime as i64;
    Some((b - a) / 10_000_000)
}

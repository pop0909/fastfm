//! 平台相關：用預設程式開啟、Shell 縮圖、磁碟清單、記憶體用量。
use std::path::{Path, PathBuf};

pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[cfg(windows)]
mod imp {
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

    fn wide(p: &Path) -> Vec<u16> {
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
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};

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

/// 「本機」虛擬路徑（列出磁碟）
pub fn is_root_view(p: &Path) -> bool {
    p.as_os_str().is_empty()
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

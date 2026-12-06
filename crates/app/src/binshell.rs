//! 從資源回收筒「拖出來還原」：和檔案總管一樣，用 Shell 回收筒資料夾自己的 IDataObject 開始 OLE 拖放，
//! 由放開位置的目標（桌面、檔案總管視窗、其他程式）自己處理——原始名稱、同名衝突、移除 `$I` 都是 Shell 做。
//! 放到 FastFM 自己的資料夾／分頁／側邊欄是走 app 內部拖放（`recycle::restore_items_to`），不經過這裡。
#![allow(dead_code)]
use fastfm_core::recycle::BinItem;
use std::path::{Path, PathBuf};

/// 診斷用：Shell 資料物件實際提供了什麼
#[derive(Debug, Default)]
pub struct Probe {
    pub matched: usize,
    pub hdrop: Vec<PathBuf>,
    pub has_shell_idlist: bool,
    pub has_file_group_descriptor: bool,
    pub has_preferred_effect: bool,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, POINT, POINTL};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IDataObject, CLSCTX_INPROC_SERVER, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Ole::{DoDragDrop, IDropSource, IDropTarget, ReleaseStgMedium, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE};
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
    use windows::Win32::UI::Shell::*;

    struct BinData {
        data: IDataObject,
        pidls: Vec<*mut ITEMIDLIST>,
        matched: usize,
    }
    impl Drop for BinData {
        fn drop(&mut self) {
            for p in self.pidls.drain(..) {
                unsafe { CoTaskMemFree(Some(p as *const c_void)) };
            }
        }
    }

    fn lower_r_names(items: &[BinItem]) -> HashSet<String> {
        items.iter().map(|i| fastfm_core::rbin::r_name(&i.id)).filter(|s| !s.is_empty()).collect()
    }

    /// 取得這些回收筒項目的 Shell IDataObject（和檔案總管從回收筒拖出來用的同一種）
    fn data_object(items: &[BinItem]) -> Result<BinData, String> {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
            let want = lower_r_names(items);
            if want.is_empty() {
                return Err("沒有可拖出的項目".into());
            }
            let hwnd = crate::platform::imp::hwnd();
            let bin_pidl = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None).map_err(|e| format!("找不到資源回收筒：{}", e))?;
            let folder: Result<IShellFolder, _> = SHBindToObject(None, bin_pidl as *const ITEMIDLIST, None);
            CoTaskMemFree(Some(bin_pidl as *const c_void));
            let folder = folder.map_err(|e| format!("無法開啟資源回收筒：{}", e))?;
            let mut en: Option<IEnumIDList> = None;
            let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
            let _ = folder.EnumObjects(hwnd, flags, &mut en);
            let en = en.ok_or("無法列舉資源回收筒")?;
            let mut keep: Vec<*mut ITEMIDLIST> = vec![];
            loop {
                let mut one = [std::ptr::null_mut::<ITEMIDLIST>()];
                let mut got = 0u32;
                let hr = en.Next(&mut one, Some(&mut got));
                if hr.0 != 0 || got == 0 || one[0].is_null() {
                    break;
                }
                let child = one[0];
                let mut sr = STRRET::default();
                let mut hit = false;
                if folder.GetDisplayNameOf(child as *const ITEMIDLIST, SHGDN_FORPARSING, &mut sr).is_ok() {
                    let mut buf = [0u16; 1024];
                    if StrRetToBufW(&mut sr, Some(child as *const ITEMIDLIST), &mut buf).is_ok() {
                        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                        let s = String::from_utf16_lossy(&buf[..n]);
                        hit = want.contains(&fastfm_core::rbin::r_name(std::ffi::OsStr::new(&s)));
                    }
                }
                if hit {
                    keep.push(child);
                } else {
                    CoTaskMemFree(Some(child as *const c_void));
                }
            }
            if keep.is_empty() {
                return Err("資源回收筒內找不到這些項目（可能已被還原或清除）".into());
            }
            let ids: Vec<*const ITEMIDLIST> = keep.iter().map(|p| *p as *const ITEMIDLIST).collect();
            let data: IDataObject = match folder.GetUIObjectOf(hwnd, &ids, None) {
                Ok(d) => d,
                Err(e) => {
                    for p in keep {
                        CoTaskMemFree(Some(p as *const c_void));
                    }
                    return Err(format!("無法建立拖放資料：{}", e));
                }
            };
            Ok(BinData { data, pidls: keep.clone(), matched: keep.len() })
        }
    }

    fn fmt(cf: u16) -> FORMATETC {
        FORMATETC { cfFormat: cf, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
    }
    unsafe fn named(n: &str) -> u16 {
        let w: Vec<u16> = n.encode_utf16().chain(Some(0)).collect();
        RegisterClipboardFormatW(PCWSTR(w.as_ptr())) as u16
    }

    /// 告訴放開位置的目標「預設是移動」（跨磁碟時檔案總管預設會變成複製，還原應該是搬出來）
    unsafe fn prefer_move(d: &IDataObject) {
        let f = fmt(named("Preferred DropEffect"));
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, 4) else { return };
        let p = GlobalLock(h) as *mut u32;
        if p.is_null() {
            return;
        }
        *p = DROPEFFECT_MOVE.0;
        let _ = GlobalUnlock(h);
        let m = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: h }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
        let _ = d.SetData(&f, &m, true);
    }

    /// 讓目標能顯示「移動至 <資料夾>」提示字（沒有拖曳圖片時也要啟用）
    unsafe fn enable_drop_description(d: &IDataObject) {
        if let Ok(h) = CoCreateInstance::<_, IDragSourceHelper2>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER) {
            let _ = h.SetFlags(DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
            let _ = h.InitializeFromWindow(HWND::default(), None::<*const POINT>, d);
        }
    }

    /// 拖出視窗後呼叫：阻塞到放開滑鼠。回傳 OLE 最後的效果（None＝無法建立）
    pub fn drag_out(items: &[BinItem]) -> Result<u32, String> {
        let bd = data_object(items)?;
        unsafe {
            prefer_move(&bd.data);
            enable_drop_description(&bd.data);
            let src: IDropSource = crate::platform::imp::DropSource.into();
            let mut eff = DROPEFFECT(0);
            let _ = DoDragDrop(&bd.data, &src, DROPEFFECT_MOVE | DROPEFFECT_COPY, &mut eff);
            Ok(eff.0)
        }
    }

    /// 直接對某個資料夾的 Shell 放置目標「放下」這些回收筒項目（等於在檔案總管裡拖進去）；自動化測試用
    pub fn drop_on_folder(items: &[BinItem], target: &Path) -> Result<u32, String> {
        let bd = data_object(items)?;
        unsafe {
            let t = crate::platform::imp::wide(target);
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(t.as_ptr()), None).map_err(|e| e.to_string())?;
            let dt: IDropTarget = item.BindToHandler(None, &BHID_SFUIObject).map_err(|e| format!("目標不接受放置：{}", e))?;
            prefer_move(&bd.data);
            let pt = POINTL::default();
            let mut eff = DROPEFFECT_MOVE;
            dt.DragEnter(&bd.data, MODIFIERKEYS_FLAGS(0), pt, &mut eff).map_err(|e| e.to_string())?;
            if eff.0 == 0 {
                let _ = dt.DragLeave();
                return Err("目標不接受這些項目".into());
            }
            let mut eff2 = eff;
            dt.Drop(&bd.data, MODIFIERKEYS_FLAGS(0), pt, &mut eff2).map_err(|e| e.to_string())?;
            pump(2500);
            Ok(eff2.0)
        }
    }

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

    pub fn probe(items: &[BinItem]) -> Result<Probe, String> {
        let bd = data_object(items)?;
        unsafe {
            let mut p = Probe { matched: bd.matched, ..Default::default() };
            let has = |f: FORMATETC| bd.data.QueryGetData(&f).is_ok();
            p.has_shell_idlist = has(fmt(named("Shell IDList Array")));
            p.has_file_group_descriptor = has(fmt(named("FileGroupDescriptorW")));
            if let Ok(mut m) = bd.data.GetData(&fmt(CF_HDROP.0)) {
                let h = HDROP(m.u.hGlobal.0);
                let n = DragQueryFileW(h, 0xFFFF_FFFF, None);
                for i in 0..n {
                    let len = DragQueryFileW(h, i, None) as usize;
                    let mut buf = vec![0u16; len + 1];
                    DragQueryFileW(h, i, Some(&mut buf));
                    p.hdrop.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
                }
                ReleaseStgMedium(&mut m);
            }
            prefer_move(&bd.data);
            p.has_preferred_effect = has(fmt(named("Preferred DropEffect")));
            Ok(p)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn drag_out(_: &[BinItem]) -> Result<u32, String> {
        Err("只支援 Windows".into())
    }
    pub fn drop_on_folder(_: &[BinItem], _: &Path) -> Result<u32, String> {
        Err("只支援 Windows".into())
    }
    pub fn probe(_: &[BinItem]) -> Result<Probe, String> {
        Err("只支援 Windows".into())
    }
}

/// 把回收筒項目拖到 FastFM 視窗外：阻塞到放開滑鼠；回傳 OLE 效果（DROPEFFECT_*）。
pub fn drag_out(items: &[BinItem]) -> Result<u32, String> {
    imp::drag_out(items)
}
pub fn drop_on_folder(items: &[BinItem], target: &Path) -> Result<u32, String> {
    imp::drop_on_folder(items, target)
}
pub fn probe(items: &[BinItem]) -> Result<Probe, String> {
    imp::probe(items)
}

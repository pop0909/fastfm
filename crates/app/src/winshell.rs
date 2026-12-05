//! Windows Shell 整合：真實檔案圖示、類型名稱、屬性（尺寸／長度／位元率／作者／標題）、
//! 磁碟資訊、網路分享、預覽處理常式查詢、HKCU 登錄檔。非 Windows 上提供最小替代。
use crate::platform::Thumb;
use std::path::{Path, PathBuf};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum IconKey {
    /// 一般檔案：依副檔名共用
    Ext(String),
    /// exe/lnk/ico… 每個檔案圖示不同
    File(PathBuf),
    Dir,
    /// 依實際路徑（磁碟、特殊資料夾）
    Path(PathBuf),
}

pub const ICON_SMALL: u8 = 0; // 32px（詳細資料／清單）
pub const ICON_MED: u8 = 1; // 48px
pub const ICON_JUMBO: u8 = 2; // 256px（大圖示）

/// 這些副檔名每個檔案有自己的圖示
pub fn per_file_icon(ext: &str) -> bool {
    matches!(ext, "exe" | "lnk" | "ico" | "url" | "cur" | "ani" | "msc" | "scr" | "cpl" | "appref-ms")
}

pub fn icon_key(path: &Path, is_dir: bool, ext: &str) -> IconKey {
    if is_dir {
        let s = path.as_os_str().to_string_lossy();
        if s.len() <= 3 && s.ends_with(":\\") || s == "/" {
            return IconKey::Path(path.to_path_buf());
        }
        return IconKey::Dir;
    }
    if per_file_icon(ext) {
        IconKey::File(path.to_path_buf())
    } else {
        IconKey::Ext(ext.to_string())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DriveKind {
    #[default]
    Fixed,
    Removable,
    Network,
    CdRom,
    Ram,
    Unknown,
}
impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Fixed => "本機磁碟",
            DriveKind::Removable => "卸除式磁碟",
            DriveKind::Network => "網路磁碟機",
            DriveKind::CdRom => "光碟機",
            DriveKind::Ram => "RAM 磁碟",
            DriveKind::Unknown => "磁碟",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriveInfo {
    pub path: PathBuf,
    pub label: String,
    pub kind: DriveKind,
    pub total: Option<u64>,
    pub free: Option<u64>,
    pub fs: String,
    /// 網路磁碟機對應的 \\server\share
    pub remote: Option<String>,
}

impl DriveInfo {
    /// 「本機磁碟 (C:)」「資料 (D:)」「share (\\srv) (Z:)」
    pub fn display(&self) -> String {
        let letter = self.path.to_string_lossy().trim_end_matches('\\').to_string();
        if letter == "/" {
            return if self.label.is_empty() { "根目錄 (/)".into() } else { format!("{} (/)", self.label) };
        }
        let name = if let Some(r) = &self.remote {
            match fastfm_core::unc::parse_unc(r) {
                Some(u) if u.share.is_some() => format!("{} (\\\\{})", u.share.clone().unwrap(), u.server),
                _ => r.clone(),
            }
        } else if self.label.is_empty() {
            self.kind.label().to_string()
        } else {
            self.label.clone()
        };
        format!("{} ({})", name, letter)
    }
    /// 已用比例 0..1
    pub fn used_frac(&self) -> Option<f32> {
        match (self.total, self.free) {
            (Some(t), Some(f)) if t > 0 => Some(1.0 - f as f32 / t as f32),
            _ => None,
        }
    }
    /// 可用空間少於 10% → 紅色
    pub fn low(&self) -> bool {
        self.used_frac().map(|u| u > 0.9).unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShellProps {
    pub created: Option<std::time::SystemTime>,
    pub accessed: Option<std::time::SystemTime>,
    pub attrs: String,
    pub dims: Option<String>,
    pub duration_ms: Option<u64>,
    pub bitrate: Option<u32>,
    pub authors: Option<String>,
    pub title: Option<String>,
}

const IMG_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff"];

/// 讀詳細資料欄位（背景執行緒）：中繼資料 + 屬性系統；圖片尺寸在非 Windows 讀檔頭
pub fn file_props(p: &Path) -> ShellProps {
    let mut out = ShellProps::default();
    if let Ok(m) = std::fs::symlink_metadata(p) {
        out.created = m.created().ok();
        out.accessed = m.accessed().ok();
        out.attrs = attr_string(&m);
    }
    imp::fill_props(p, &mut out);
    if out.dims.is_none() {
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if IMG_EXT.contains(&ext.as_str()) {
            if let Ok((w, h)) = image::image_dimensions(p) {
                out.dims = Some(format!("{} x {}", w, h));
            }
        }
    }
    out
}

#[cfg(windows)]
fn attr_string(m: &std::fs::Metadata) -> String {
    use std::os::windows::fs::MetadataExt;
    let a = m.file_attributes();
    let mut s = String::new();
    for (bit, c) in [(0x1, 'R'), (0x2, 'H'), (0x4, 'S'), (0x20, 'A'), (0x800, 'C'), (0x4000, 'E'), (0x400, 'L')] {
        if a & bit != 0 {
            s.push(c);
        }
    }
    s
}
#[cfg(not(windows))]
fn attr_string(m: &std::fs::Metadata) -> String {
    let mut s = String::new();
    if m.permissions().readonly() {
        s.push('R');
    }
    if m.file_type().is_symlink() {
        s.push('L');
    }
    s
}

pub fn fmt_duration(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub use imp::{com_init, drive_infos, net_shares, notify_assoc_changed, preview_handler_clsid, shell_icon, type_name};
#[cfg(windows)]
pub use imp::WinReg;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{HSTRING, PCWSTR, PROPVARIANT, PWSTR};
    use windows::Win32::Foundation::{HWND, ERROR_SUCCESS};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Storage::EnhancedStorage::*;
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantToStringAlloc, PropVariantToUInt64};
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::System::Registry::*;
    use windows::Win32::UI::Controls::IImageList;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreFromParsingName, GPS_DEFAULT, PROPERTYKEY};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

    fn wide_s(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    fn wide_p(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }
    fn from_wide(b: &[u16]) -> String {
        let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        String::from_utf16_lossy(&b[..n])
    }

    pub fn com_init() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
    }

    unsafe fn bitmap_bgra(hbm: HBITMAP) -> Option<(i32, i32, Vec<u8>)> {
        let mut bm = BITMAP::default();
        if GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut c_void)) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let hdc = GetDC(HWND::default());
        let lines = GetDIBits(hdc, hbm, 0, h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(HWND::default(), hdc);
        if lines == 0 {
            return None;
        }
        Some((w, h, buf))
    }

    unsafe fn icon_rgba(hicon: HICON) -> Option<Thumb> {
        let mut ii = ICONINFO::default();
        GetIconInfo(hicon, &mut ii).ok()?;
        let color = if ii.hbmColor.is_invalid() { None } else { bitmap_bgra(ii.hbmColor) };
        let mask = if ii.hbmMask.is_invalid() { None } else { bitmap_bgra(ii.hbmMask) };
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }
        let (w, h, mut buf) = color?;
        let no_alpha = buf.chunks_exact(4).all(|c| c[3] == 0);
        for (i, c) in buf.chunks_exact_mut(4).enumerate() {
            c.swap(0, 2);
            if no_alpha {
                // 舊式圖示：用遮罩決定透明（遮罩白 = 透明）
                let transparent = mask.as_ref().map(|(_, _, m)| m.get(i * 4).copied().unwrap_or(0) != 0).unwrap_or(false);
                c[3] = if transparent { 0 } else { 255 };
            }
        }
        Some(Thumb { w: w as u32, h: h as u32, rgba: buf })
    }

    /// 只有左上 48×48 有內容的 256 圖示（舊程式沒有大圖）→ 裁成 48
    fn crop_small_jumbo(t: Thumb) -> Thumb {
        if t.w < 256 || t.h < 256 {
            return t;
        }
        let w = t.w as usize;
        let outside = t.rgba.chunks_exact(4).enumerate().any(|(i, c)| c[3] != 0 && (i % w >= 48 || i / w >= 48));
        if outside {
            return t;
        }
        let mut out = Vec::with_capacity(48 * 48 * 4);
        for y in 0..48 {
            out.extend_from_slice(&t.rgba[(y * w) * 4..(y * w + 48) * 4]);
        }
        Thumb { w: 48, h: 48, rgba: out }
    }

    pub fn shell_icon(key: &IconKey, size: u8) -> Option<Thumb> {
        unsafe {
            let (w, attrs, flags) = match key {
                IconKey::Ext(e) => (wide_s(&format!("x.{}", e)), FILE_ATTRIBUTE_NORMAL, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES),
                IconKey::Dir => (wide_s("folder"), FILE_ATTRIBUTE_DIRECTORY, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES),
                IconKey::File(p) | IconKey::Path(p) => (wide_p(p), FILE_FLAGS_AND_ATTRIBUTES(0), SHGFI_SYSICONINDEX),
            };
            let mut sfi = SHFILEINFOW::default();
            let r = SHGetFileInfoW(PCWSTR(w.as_ptr()), attrs, Some(&mut sfi), std::mem::size_of::<SHFILEINFOW>() as u32, flags);
            if r == 0 {
                return None;
            }
            let shil = match size {
                ICON_SMALL => SHIL_LARGE,
                ICON_MED => SHIL_EXTRALARGE,
                _ => SHIL_JUMBO,
            } as i32;
            let il: IImageList = SHGetImageList(shil).ok()?;
            let hicon = il.GetIcon(sfi.iIcon, 1 /* ILD_TRANSPARENT */).ok()?;
            let t = icon_rgba(hicon);
            let _ = DestroyIcon(hicon);
            let t = t?;
            if t.rgba.chunks_exact(4).all(|c| c[3] == 0) {
                return None;
            }
            Some(if size == ICON_JUMBO { crop_small_jumbo(t) } else { t })
        }
    }

    pub fn type_name(ext: &str) -> Option<String> {
        unsafe {
            let w = wide_s(&format!(".{}", ext));
            let mut sfi = SHFILEINFOW::default();
            let r = SHGetFileInfoW(
                PCWSTR(w.as_ptr()),
                FILE_ATTRIBUTE_NORMAL,
                Some(&mut sfi),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
            );
            if r == 0 {
                return None;
            }
            Some(from_wide(&sfi.szTypeName)).filter(|s| !s.is_empty())
        }
    }

    fn prop_str(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
        unsafe {
            let v: PROPVARIANT = store.GetValue(key).ok()?;
            if v.is_empty() {
                return None;
            }
            let p = PropVariantToStringAlloc(&v).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.filter(|s| !s.trim().is_empty())
        }
    }
    fn prop_u64(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<u64> {
        unsafe {
            let v: PROPVARIANT = store.GetValue(key).ok()?;
            if v.is_empty() {
                return None;
            }
            PropVariantToUInt64(&v).ok()
        }
    }

    pub fn fill_props(p: &Path, out: &mut ShellProps) {
        unsafe {
            let w = HSTRING::from(p.as_os_str());
            let Ok(store) = SHGetPropertyStoreFromParsingName::<_, _, IPropertyStore>(PCWSTR(w.as_ptr()), None, GPS_DEFAULT) else { return };
            out.dims = prop_str(&store, &PKEY_Image_Dimensions).map(|s| s.trim_matches(|c: char| !c.is_ascii_alphanumeric()).replace('\u{00d7}', "x"));
            if out.dims.is_none() {
                if let (Some(w), Some(h)) = (prop_u64(&store, &PKEY_Video_FrameWidth), prop_u64(&store, &PKEY_Video_FrameHeight)) {
                    out.dims = Some(format!("{} x {}", w, h));
                }
            }
            out.duration_ms = prop_u64(&store, &PKEY_Media_Duration).map(|d| d / 10_000);
            out.bitrate = prop_u64(&store, &PKEY_Audio_EncodingBitrate)
                .or_else(|| prop_u64(&store, &PKEY_Video_TotalBitrate))
                .or_else(|| prop_u64(&store, &PKEY_Video_EncodingBitrate))
                .map(|b| b as u32);
            out.authors = prop_str(&store, &PKEY_Author).or_else(|| prop_str(&store, &PKEY_Music_Artist));
            out.title = prop_str(&store, &PKEY_Title);
        }
    }

    pub fn drive_infos() -> Vec<DriveInfo> {
        crate::platform::drives().into_iter().map(|d| drive_info(&d)).collect()
    }

    fn drive_info(d: &Path) -> DriveInfo {
        let mut info = DriveInfo { path: d.to_path_buf(), ..Default::default() };
        unsafe {
            let w = wide_p(d);
            info.kind = match GetDriveTypeW(PCWSTR(w.as_ptr())) {
                2 => DriveKind::Removable,
                3 => DriveKind::Fixed,
                4 => DriveKind::Network,
                5 => DriveKind::CdRom,
                6 => DriveKind::Ram,
                _ => DriveKind::Unknown,
            };
            let mut name = [0u16; 261];
            let mut fs = [0u16; 64];
            if GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut name), None, None, None, Some(&mut fs)).is_ok() {
                info.label = from_wide(&name);
                info.fs = from_wide(&fs);
            }
            let (mut avail, mut total) = (0u64, 0u64);
            if GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut avail), Some(&mut total), None).is_ok() {
                info.total = Some(total);
                info.free = Some(avail);
            }
            if info.kind == DriveKind::Network {
                let local = wide_s(d.to_string_lossy().trim_end_matches('\\'));
                let mut buf = [0u16; 512];
                let mut n = buf.len() as u32;
                let r = windows::Win32::NetworkManagement::WNet::WNetGetConnectionW(PCWSTR(local.as_ptr()), PWSTR(buf.as_mut_ptr()), &mut n);
                if r == windows::Win32::Foundation::NO_ERROR {
                    info.remote = Some(from_wide(&buf));
                }
            }
        }
        info
    }

    /// \\server 的共用資料夾（不含 $ 隱藏分享）
    pub fn net_shares(server: &str) -> Result<Vec<String>, String> {
        unsafe {
            let w = wide_s(&format!("\\\\{}", server));
            let mut buf: *mut u8 = std::ptr::null_mut();
            let (mut read, mut total) = (0u32, 0u32);
            let r = NetShareEnum(PCWSTR(w.as_ptr()), 1, &mut buf, u32::MAX, &mut read, &mut total, None);
            if r != 0 {
                return Err(format!("無法列出 \\\\{} 的共用資料夾（錯誤 {}）", server, r));
            }
            let mut out = vec![];
            let items = std::slice::from_raw_parts(buf as *const SHARE_INFO_1, read as usize);
            for it in items {
                let name = it.shi1_netname.to_string().unwrap_or_default();
                // STYPE_DISKTREE = 0
                if it.shi1_type.0 & 0xff == 0 && !name.ends_with('$') {
                    out.push(name);
                }
            }
            windows::Win32::NetworkManagement::NetManagement::NetApiBufferFree(Some(buf as *const c_void));
            out.sort_by_key(|s| s.to_lowercase());
            Ok(out)
        }
    }

    pub fn preview_handler_clsid(ext: &str) -> Option<String> {
        unsafe {
            let e = wide_s(&format!(".{}", ext));
            let iid = wide_s("{8895b1c6-b41f-4c1c-a562-0d564250836f}");
            let mut buf = [0u16; 64];
            let mut n = buf.len() as u32;
            AssocQueryStringW(ASSOCF_INIT_DEFAULTTOSTAR, ASSOCSTR_SHELLEXTENSION, PCWSTR(e.as_ptr()), PCWSTR(iid.as_ptr()), PWSTR(buf.as_mut_ptr()), &mut n)
                .ok()
                .ok()?;
            Some(from_wide(&buf)).filter(|s| s.starts_with('{'))
        }
    }

    pub fn notify_assoc_changed() {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }

    /// HKCU 登錄檔（預設檔案管理員的寫入／還原）
    pub struct WinReg;
    impl fastfm_core::defaultfm::Registry for WinReg {
        fn get(&self, key: &str, name: &str) -> Option<String> {
            unsafe {
                let k = wide_s(key);
                let n = wide_s(name);
                let mut cb = 0u32;
                let r = RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, None, None, Some(&mut cb));
                if r != ERROR_SUCCESS {
                    return None;
                }
                let mut buf = vec![0u16; (cb as usize / 2) + 1];
                let mut cb2 = (buf.len() * 2) as u32;
                let r = RegGetValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(k.as_ptr()),
                    PCWSTR(n.as_ptr()),
                    RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                    None,
                    Some(buf.as_mut_ptr() as *mut c_void),
                    Some(&mut cb2),
                );
                if r != ERROR_SUCCESS {
                    return None;
                }
                Some(from_wide(&buf))
            }
        }
        fn set(&mut self, key: &str, name: &str, value: &str) -> Result<(), String> {
            unsafe {
                let k = wide_s(key);
                let n = wide_s(name);
                let v = wide_s(value);
                let r = RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), REG_SZ.0, Some(v.as_ptr() as *const c_void), (v.len() * 2) as u32);
                if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("寫入 HKCU\\{} 失敗（{}）", key, r.0)) }
            }
        }
        fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String> {
            unsafe {
                let k = wide_s(key);
                let n = wide_s(name);
                let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()));
                if r == ERROR_SUCCESS || r == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(format!("刪除 HKCU\\{} 的值失敗（{}）", key, r.0)) }
            }
        }
        fn key_exists(&self, key: &str) -> bool {
            unsafe {
                let k = wide_s(key);
                let mut hk = HKEY::default();
                if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), 0, KEY_READ, &mut hk) == ERROR_SUCCESS {
                    let _ = RegCloseKey(hk);
                    true
                } else {
                    false
                }
            }
        }
        fn key_is_empty(&self, key: &str) -> bool {
            unsafe {
                let k = wide_s(key);
                let mut hk = HKEY::default();
                if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), 0, KEY_READ, &mut hk) != ERROR_SUCCESS {
                    return true;
                }
                let (mut subkeys, mut values) = (0u32, 0u32);
                let r = RegQueryInfoKeyW(hk, PWSTR::null(), None, None, Some(&mut subkeys), None, None, Some(&mut values), None, None, None, None);
                let _ = RegCloseKey(hk);
                r == ERROR_SUCCESS && subkeys == 0 && values == 0
            }
        }
        fn delete_key(&mut self, key: &str) -> Result<(), String> {
            unsafe {
                let k = wide_s(key);
                let r = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()));
                if r == ERROR_SUCCESS || r == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(format!("刪除 HKCU\\{} 失敗（{}）", key, r.0)) }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn com_init() {}
    pub fn shell_icon(_k: &IconKey, _s: u8) -> Option<Thumb> {
        None
    }
    pub fn type_name(_ext: &str) -> Option<String> {
        None
    }
    pub fn fill_props(_p: &Path, _o: &mut ShellProps) {}
    pub fn drive_infos() -> Vec<DriveInfo> {
        let mut info = DriveInfo { path: PathBuf::from("/"), kind: DriveKind::Fixed, ..Default::default() };
        unsafe {
            let mut st: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c"/".as_ptr(), &mut st) == 0 {
                info.total = Some(st.f_blocks as u64 * st.f_frsize as u64);
                info.free = Some(st.f_bavail as u64 * st.f_frsize as u64);
            }
        }
        vec![info]
    }
    pub fn net_shares(server: &str) -> Result<Vec<String>, String> {
        Err(format!("只有 Windows 能列出 \\\\{} 的共用資料夾", server))
    }
    pub fn preview_handler_clsid(_ext: &str) -> Option<String> {
        None
    }
    pub fn notify_assoc_changed() {}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn icon_keys() {
        assert_eq!(icon_key(Path::new("a/b.txt"), false, "txt"), IconKey::Ext("txt".into()));
        assert_eq!(icon_key(Path::new("a/b.exe"), false, "exe"), IconKey::File(PathBuf::from("a/b.exe")));
        assert_eq!(icon_key(Path::new("a/b.lnk"), false, "lnk"), IconKey::File(PathBuf::from("a/b.lnk")));
        assert_eq!(icon_key(Path::new("a/b"), true, ""), IconKey::Dir);
        assert_eq!(icon_key(Path::new("C:\\"), true, ""), IconKey::Path(PathBuf::from("C:\\")));
    }
    #[test]
    fn drive_display() {
        let mut d = DriveInfo { path: PathBuf::from("C:\\"), total: Some(100), free: Some(5), ..Default::default() };
        assert_eq!(d.display(), "本機磁碟 (C:)");
        assert!(d.low());
        d.label = "資料".into();
        d.free = Some(50);
        assert_eq!(d.display(), "資料 (C:)");
        assert!(!d.low());
        d.remote = Some("\\\\nas\\photos".into());
        d.path = PathBuf::from("Z:\\");
        assert_eq!(d.display(), "photos (\\\\nas) (Z:)");
        assert_eq!(fmt_duration(65_000), "01:05");
        assert_eq!(fmt_duration(3_725_000), "01:02:05");
    }
    #[test]
    fn props_reads_image_dims() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.png");
        image::RgbaImage::new(7, 3).save(&p).unwrap();
        let pr = file_props(&p);
        assert_eq!(pr.dims.as_deref(), Some("7 x 3"));
        assert!(pr.created.is_some() || pr.accessed.is_some());
    }
}

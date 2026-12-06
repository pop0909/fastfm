//! 直接讀 `X:\$Recycle.Bin\<SID>\$I*` 列出資源回收筒（不經 Shell，32 筆約幾毫秒）。
//! `$I` 檔格式：
//! - v1（Vista/7）：u64 版本=1、u64 大小、FILETIME 刪除時間、260 個 UTF-16 字元的原始路徑
//! - v2（Win10+）：u64 版本=2、u64 大小、FILETIME、u32 路徑長度（含結尾 0）、UTF-16 路徑
//! 對應的內容在同資料夾的 `$R` + 同樣後綴。
use crate::recycle::BinItem;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub struct Info {
    pub size: u64,
    /// unix 秒
    pub deleted: i64,
    pub path: String,
}

/// FILETIME（1601 起的 100ns）→ unix 秒
pub fn filetime_to_unix(ft: i64) -> i64 {
    ft / 10_000_000 - 11_644_473_600
}

pub fn parse_info(b: &[u8]) -> Option<Info> {
    if b.len() < 24 {
        return None;
    }
    let u64at = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let ver = u64at(0);
    let size = u64at(8);
    let ft = u64at(16) as i64;
    let utf16 = |raw: &[u8]| -> String {
        let v: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        String::from_utf16_lossy(&v)
    };
    let path = match ver {
        1 => utf16(b.get(24..24 + 520).or_else(|| b.get(24..))?),
        2 => {
            let n = u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize;
            utf16(b.get(28..28 + n * 2).or_else(|| b.get(28..))?)
        }
        _ => return None,
    };
    if path.is_empty() {
        return None;
    }
    Some(Info { size, deleted: filetime_to_unix(ft), path })
}

/// 把 Windows 路徑拆成（上層, 名稱）；不依賴目前平台的分隔字元
pub fn split_win(p: &str) -> (PathBuf, String) {
    let t = p.trim_end_matches('\\');
    match t.rfind('\\') {
        Some(i) => {
            let parent = &t[..i];
            // "C:" → "C:\"
            let parent = if parent.len() == 2 && parent.ends_with(':') { format!("{}\\", parent) } else { parent.to_string() };
            (PathBuf::from(parent), t[i + 1..].to_string())
        }
        None => (PathBuf::new(), t.to_string()),
    }
}

/// 讀一個 `$Recycle.Bin\<SID>` 資料夾
pub fn scan_dir(dir: &Path) -> Vec<BinItem> {
    let mut out = vec![];
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return out,
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.len() < 3 || !name[..2].eq_ignore_ascii_case("$I") {
            continue;
        }
        let r = dir.join(format!("$R{}", &name[2..]));
        // 內容不見了（被別的程式清掉）就不列，跟檔案總管一致
        let md = match std::fs::symlink_metadata(&r) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let info = match std::fs::read(e.path()).ok().and_then(|b| parse_info(&b)) {
            Some(i) => i,
            None => continue,
        };
        let (parent, nm) = split_win(&info.path);
        let is_dir = md.is_dir();
        out.push(BinItem { id: r.into_os_string(), name: nm, original_parent: parent, deleted: info.deleted, size: if is_dir { None } else { Some(info.size) }, is_dir });
    }
    out
}

/// `$R` 檔名（BinItem.id 的最後一段，小寫），用來跟 Shell 列出的項目對應
pub fn r_name(id: &std::ffi::OsStr) -> String {
    let s = id.to_string_lossy();
    let s = s.trim_end_matches('\\');
    s.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
}

/// `X:\$Recycle.Bin\<SID>\$R…` 形式的路徑
pub fn is_bin_r_path(id: &std::ffi::OsStr) -> bool {
    let s = id.to_string_lossy().to_lowercase();
    let parts: Vec<&str> = s.split('\\').collect();
    parts.len() == 4 && parts[0].len() == 2 && parts[0].ends_with(':') && parts[1] == "$recycle.bin" && parts[2].starts_with("s-1-") && parts[3].starts_with("$r") && parts[3].len() > 2
}

/// 外部拖放帶來的 `$R` 實體路徑 → 回收筒項目（不分大小寫比對 id）
pub fn match_dropped(all: &[BinItem], files: &[PathBuf]) -> Vec<BinItem> {
    let key = |p: &std::ffi::OsStr| p.to_string_lossy().to_lowercase();
    let want: Vec<String> = files.iter().map(|f| key(f.as_os_str())).collect();
    all.iter().filter(|b| want.contains(&key(&b.id))).cloned().collect()
}

/// `$R…` 對應的 `$I…`（同資料夾）
pub fn i_path_for(r: &Path) -> Option<PathBuf> {
    let name = r.file_name()?.to_string_lossy().into_owned();
    if name.len() < 3 || !name[..2].eq_ignore_ascii_case("$R") {
        return None;
    }
    Some(r.with_file_name(format!("$I{}", &name[2..])))
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(p)?;
    if md.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        match std::fs::remove_file(p) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                let mut perm = md.permissions();
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(p, perm);
                std::fs::remove_file(p)
            }
            r => r,
        }
    }
}

/// 把回收筒內的 `$R` 項目「搬出」到 target（完整目標路徑，不可已存在），名稱由呼叫端決定（原始名稱）。
/// 同磁碟用 rename（瞬間）；跨磁碟先複製、成功後才移除 `$R`。成功後一併移除 `$I`，項目就離開回收筒。
/// 回傳 Ok(false)＝使用者取消（半成品已清掉，回收筒內容不動）。
pub fn move_r_out(r: &Path, target: &Path, ctl: &crate::ops::OpCtl) -> std::io::Result<bool> {
    if target.symlink_metadata().is_ok() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("目的地已有同名項目：{}", target.display())));
    }
    match std::fs::rename(r, target) {
        Ok(()) => {}
        Err(e) if crate::elevate::is_denied_io(&e) => return Err(e),
        Err(_) => {
            // 跨磁碟（或 rename 不能用）：複製 → 成功才移除來源
            match crate::ops::copy_tree(r, target, ctl) {
                Ok(true) => {}
                Ok(false) => {
                    let _ = remove_any(target);
                    return Ok(false);
                }
                Err(e) => {
                    // 半成品清掉；來源完全沒動
                    let _ = remove_any(target);
                    return Err(e);
                }
            }
            if let Err(e) = remove_any(r) {
                // 已複製成功但回收筒內的原件移不掉：保留 $I，讓使用者在回收筒還看得到
                return Err(std::io::Error::new(e.kind(), format!("已複製到目的地，但回收筒內的原件無法移除：{}", e)));
            }
        }
    }
    if let Some(i) = i_path_for(r) {
        match std::fs::remove_file(&i) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                // $I 殘留會變成孤兒（沒有 $R 的 $I 不會被列出），不影響結果
            }
        }
    }
    Ok(true)
}

#[cfg(windows)]
pub fn user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let mut buf = vec![0u8; 256];
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut len);
        CloseHandle(tok);
        if ok == 0 {
            return None;
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(tu.User.Sid, &mut s) == 0 || s.is_null() {
            return None;
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let r = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as *mut _);
        Some(r)
    }
}

/// 各磁碟（固定＋卸除式）上目前使用者的回收筒資料夾
#[cfg(windows)]
pub fn bin_dirs() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let sid = match user_sid() {
        Some(s) => s,
        None => return vec![],
    };
    let mask = unsafe { GetLogicalDrives() };
    (2..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|r| {
            let w: Vec<u16> = r.encode_utf16().chain(Some(0)).collect();
            matches!(unsafe { GetDriveTypeW(w.as_ptr()) }, 2 | 3) // REMOVABLE | FIXED
        })
        .map(|r| PathBuf::from(r).join("$Recycle.Bin").join(&sid))
        .filter(|p| p.is_dir())
        .collect()
}

#[cfg(windows)]
pub fn list_fast() -> Option<Vec<BinItem>> {
    let dirs = bin_dirs();
    if dirs.is_empty() {
        return None;
    }
    Some(dirs.iter().flat_map(|d| scan_dir(d)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v2(size: u64, ft: i64, path: &str) -> Vec<u8> {
        let mut b = vec![];
        b.extend(2u64.to_le_bytes());
        b.extend(size.to_le_bytes());
        b.extend(ft.to_le_bytes());
        let w: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        b.extend((w.len() as u32).to_le_bytes());
        for c in w {
            b.extend(c.to_le_bytes());
        }
        b
    }
    fn v1(size: u64, ft: i64, path: &str) -> Vec<u8> {
        let mut b = vec![];
        b.extend(1u64.to_le_bytes());
        b.extend(size.to_le_bytes());
        b.extend(ft.to_le_bytes());
        let mut w: Vec<u16> = path.encode_utf16().collect();
        w.resize(260, 0);
        for c in w {
            b.extend(c.to_le_bytes());
        }
        b
    }
    // 2026-12-05 00:00:00 UTC
    const FT: i64 = (1_796_428_800 + 11_644_473_600) * 10_000_000;

    #[test]
    fn parses_v1_and_v2() {
        let i = parse_info(&v2(14, FT, r"C:\Users\USER\Desktop\吳 測試.txt")).unwrap();
        assert_eq!(i, Info { size: 14, deleted: 1_796_428_800, path: r"C:\Users\USER\Desktop\吳 測試.txt".into() });
        let i = parse_info(&v1(7, FT, r"D:\a.bin")).unwrap();
        assert_eq!(i.path, r"D:\a.bin");
        assert_eq!(i.size, 7);
        assert!(parse_info(&[0u8; 10]).is_none());
        assert!(parse_info(&v2(1, FT, "")).is_none());
        let mut bad = v2(1, FT, "x");
        bad[0] = 9;
        assert!(parse_info(&bad).is_none());
        // 長度欄位比實際長：讀到結尾為止，不 panic
        let mut t = v2(1, FT, r"C:\abc");
        t[24] = 200;
        assert_eq!(parse_info(&t).unwrap().path, r"C:\abc");
    }

    #[test]
    fn split_windows_paths() {
        assert_eq!(split_win(r"C:\a\b.txt"), (PathBuf::from(r"C:\a"), "b.txt".into()));
        assert_eq!(split_win(r"C:\b.txt"), (PathBuf::from("C:\\"), "b.txt".into()));
        assert_eq!(split_win(r"\\nas\share\x"), (PathBuf::from(r"\\nas\share"), "x".into()));
        assert_eq!(r_name(std::ffi::OsStr::new(r"C:\$Recycle.Bin\S-1\$RAB12CD.txt")), "$rab12cd.txt");
        assert!(is_bin_r_path(std::ffi::OsStr::new(r"C:\$Recycle.Bin\S-1-5-21-1-2-3-1001\$R0NL811.zip")));
        assert!(is_bin_r_path(std::ffi::OsStr::new(r"d:\$RECYCLE.BIN\s-1-5-21-9\$RABC")));
        assert!(!is_bin_r_path(std::ffi::OsStr::new(r"C:\$Recycle.Bin\S-1-5-21-9\$IABC")));
        assert!(!is_bin_r_path(std::ffi::OsStr::new(r"C:\Users\$R0NL811.zip")));
        assert!(!is_bin_r_path(std::ffi::OsStr::new(r"::{645FF040-5081-101B-9F08-00AA002F954E}\x")));
    }

    #[test]
    fn scans_a_bin_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("$IAAA111.txt"), v2(5, FT, r"C:\x\吳.txt")).unwrap();
        std::fs::write(d.path().join("$RAAA111.txt"), b"hello").unwrap();
        std::fs::write(d.path().join("$IBBB222"), v2(4096, FT, r"C:\x\資料夾")).unwrap();
        std::fs::create_dir(d.path().join("$RBBB222")).unwrap();
        // 孤兒 $I（沒有 $R）不列；desktop.ini 之類略過
        std::fs::write(d.path().join("$ICCC333.doc"), v2(1, FT, r"C:\x\gone.doc")).unwrap();
        std::fs::write(d.path().join("desktop.ini"), b"x").unwrap();
        let mut v = scan_dir(d.path());
        v.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "吳.txt");
        assert_eq!(v[0].original_parent, PathBuf::from(r"C:\x"));
        assert_eq!(v[0].size, Some(5));
        assert!(!v[0].is_dir);
        assert_eq!(v[0].deleted, 1_796_428_800);
        assert_eq!(r_name(&v[0].id), "$raaa111.txt");
        assert_eq!(v[1].name, "資料夾");
        assert!(v[1].is_dir && v[1].size.is_none());
        assert!(scan_dir(&d.path().join("nope")).is_empty());
    }

    #[test]
    fn move_r_out_restores_original_name_and_removes_i() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        let dest = d.path().join("dest");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(bin.join("$IAAA111.txt"), v2(5, FT, r"C:\x\吳 測試.txt")).unwrap();
        std::fs::write(bin.join("$RAAA111.txt"), b"hello").unwrap();
        std::fs::write(bin.join("$IBBB222"), v2(0, FT, r"C:\x\資料夾")).unwrap();
        std::fs::create_dir(bin.join("$RBBB222")).unwrap();
        std::fs::write(bin.join("$RBBB222").join("內.txt"), b"in").unwrap();
        let ctl = crate::ops::OpCtl::default();
        let items = scan_dir(&bin);
        assert_eq!(items.len(), 2);
        for it in &items {
            let ok = move_r_out(Path::new(&it.id), &dest.join(&it.name), &ctl).unwrap();
            assert!(ok);
        }
        assert_eq!(std::fs::read(dest.join("吳 測試.txt")).unwrap(), b"hello", "要用原始名稱，不是 $R 名稱");
        assert_eq!(std::fs::read(dest.join("資料夾").join("內.txt")).unwrap(), b"in");
        assert!(!bin.join("$IAAA111.txt").exists() && !bin.join("$RAAA111.txt").exists(), "$I/$R 都要離開回收筒");
        assert!(!bin.join("$IBBB222").exists() && !bin.join("$RBBB222").exists());
        assert!(scan_dir(&bin).is_empty());
    }

    #[test]
    fn move_r_out_never_overwrites_and_keeps_bin_item_on_error() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("$IA.txt"), v2(1, FT, r"C:\x\a.txt")).unwrap();
        std::fs::write(d.path().join("$RA.txt"), b"bin").unwrap();
        std::fs::write(d.path().join("a.txt"), b"existing").unwrap();
        let ctl = crate::ops::OpCtl::default();
        let e = move_r_out(&d.path().join("$RA.txt"), &d.path().join("a.txt"), &ctl).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(d.path().join("a.txt")).unwrap(), b"existing");
        assert!(d.path().join("$IA.txt").exists() && d.path().join("$RA.txt").exists(), "失敗時回收筒項目要原封不動");
        assert_eq!(i_path_for(Path::new(r"/a/$RXYZ.txt")).unwrap(), Path::new("/a/$IXYZ.txt"));
        assert!(i_path_for(Path::new("/a/plain.txt")).is_none());
    }
}

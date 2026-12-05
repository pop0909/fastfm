//! NTFS 主檔案表（MFT）列舉與 USN Journal（只在以系統管理員執行時可用；不會自動提權）。
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetFileInformationByHandle, GetFinalPathNameByHandleW, GetLogicalDrives, GetVolumeInformationW,
    OpenFileById, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::IO::DeviceIoControl;

const FSCTL_ENUM_USN_DATA: u32 = 0x000900b3;
const FSCTL_READ_USN_JOURNAL: u32 = 0x000900bb;
const FSCTL_QUERY_USN_JOURNAL: u32 = 0x000900f4;
const GENERIC_READ: u32 = 0x8000_0000;

pub const USN_REASON_DATA_OVERWRITE: u32 = 0x1;
pub const USN_REASON_DATA_EXTEND: u32 = 0x2;
pub const USN_REASON_DATA_TRUNCATION: u32 = 0x4;
pub const USN_REASON_FILE_CREATE: u32 = 0x100;
pub const USN_REASON_FILE_DELETE: u32 = 0x200;
pub const USN_REASON_RENAME_OLD_NAME: u32 = 0x1000;
pub const USN_REASON_RENAME_NEW_NAME: u32 = 0x2000;
pub const USN_REASON_BASIC_INFO_CHANGE: u32 = 0x8000;

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// 目前程序是否以系統管理員（已提升）執行。
pub fn is_elevated() -> bool {
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut el = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, &mut el as *mut _ as *mut _, std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        CloseHandle(tok);
        ok != 0 && el.TokenIsElevated != 0
    }
}

/// 所有固定磁碟（"C:\" 形式）。
pub fn fixed_drives() -> Vec<PathBuf> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|r| unsafe { GetDriveTypeW(wide(r).as_ptr()) } == 3)
        .map(PathBuf::from)
        .collect()
}

/// 磁碟的檔案系統名稱（NTFS、FAT32…）。
pub fn fs_name(root: &Path) -> String {
    let mut name = [0u16; 64];
    let r = wide(&root.to_string_lossy());
    let ok = unsafe {
        GetVolumeInformationW(r.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), name.as_mut_ptr(), name.len() as u32)
    };
    if ok == 0 {
        return String::new();
    }
    let n = name.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&name[..n])
}

pub struct UsnChange {
    pub frn: u64,
    pub parent: u64,
    pub name: String,
    pub reason: u32,
}

pub struct Volume {
    h: HANDLE,
    pub root: PathBuf,
}
unsafe impl Send for Volume {}

impl Drop for Volume {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.h);
        }
    }
}

#[repr(C)]
struct MftEnumDataV0 {
    start: u64,
    low: i64,
    high: i64,
}
#[repr(C)]
struct ReadUsnJournalDataV0 {
    start: i64,
    reason_mask: u32,
    only_on_close: u32,
    timeout: u64,
    bytes_to_wait: u64,
    journal: u64,
}
#[repr(C)]
#[derive(Default)]
struct UsnJournalDataV0 {
    id: u64,
    first: i64,
    next: i64,
    lowest_valid: i64,
    max: i64,
    max_size: u64,
    delta: u64,
}

fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// 解析一批 USN_RECORD_V2（從 off 開始）。
fn parse_records(buf: &[u8], mut off: usize, mut f: impl FnMut(u64, u64, String, u32, u32)) {
    while off + 60 <= buf.len() {
        let len = rd_u32(buf, off) as usize;
        if len < 60 || off + len > buf.len() {
            break;
        }
        if rd_u16(buf, off + 4) == 2 {
            let frn = rd_u64(buf, off + 8);
            let parent = rd_u64(buf, off + 16);
            let reason = rd_u32(buf, off + 40);
            let attrs = rd_u32(buf, off + 52);
            let nl = rd_u16(buf, off + 56) as usize;
            let no = rd_u16(buf, off + 58) as usize;
            if off + no + nl <= off + len {
                let w: Vec<u16> = buf[off + no..off + no + nl].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                f(frn, parent, String::from_utf16_lossy(&w), attrs, reason);
            }
        }
        off += len;
    }
}

impl Volume {
    /// 開啟磁碟區（需要系統管理員）。root 例如 "C:\"。
    pub fn open(root: &Path) -> io::Result<Volume> {
        let s = root.to_string_lossy();
        let letter = s.chars().next().filter(|c| c.is_ascii_alphabetic()).ok_or_else(|| io::Error::other("不是磁碟根目錄"))?;
        let dev = wide(&format!(r"\\.\{}:", letter));
        let h = unsafe { CreateFileW(dev.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Volume { h, root: root.to_path_buf() })
    }

    fn ioctl(&self, code: u32, inp: *const u8, inlen: usize, out: &mut [u8]) -> io::Result<usize> {
        let mut got = 0u32;
        let ok = unsafe { DeviceIoControl(self.h, code, inp as *const _, inlen as u32, out.as_mut_ptr() as *mut _, out.len() as u32, &mut got, std::ptr::null_mut()) };
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
        }
        Ok(got as usize)
    }

    /// (Journal 代號, 下一個 USN)
    pub fn journal(&self) -> io::Result<(u64, i64)> {
        let mut out = [0u8; std::mem::size_of::<UsnJournalDataV0>()];
        self.ioctl(FSCTL_QUERY_USN_JOURNAL, std::ptr::null(), 0, &mut out)?;
        Ok((rd_u64(&out, 0), rd_u64(&out, 16) as i64))
    }

    /// 根目錄的檔案參照號。
    pub fn root_frn(&self) -> io::Result<u64> {
        let r = wide(&self.root.to_string_lossy());
        unsafe {
            let h = CreateFileW(r.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut());
            if h == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            let ok = GetFileInformationByHandle(h, &mut info);
            CloseHandle(h);
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64)
        }
    }

    /// 列舉整個 MFT：(參照號, 父參照號, 名稱, 屬性)。
    pub fn enum_mft(&self, high_usn: i64, cancel: &AtomicBool, counter: &AtomicU64) -> io::Result<Vec<(u64, u64, String, u32)>> {
        let mut out = Vec::with_capacity(1 << 20);
        let mut buf = vec![0u8; 1 << 20];
        let mut med = MftEnumDataV0 { start: 0, low: 0, high: high_usn };
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("已取消"));
            }
            let got = match self.ioctl(FSCTL_ENUM_USN_DATA, &med as *const _ as *const u8, std::mem::size_of::<MftEnumDataV0>(), &mut buf) {
                Ok(n) => n,
                Err(e) if e.raw_os_error() == Some(38) => break, // ERROR_HANDLE_EOF
                Err(e) => return Err(e),
            };
            if got <= 8 {
                break;
            }
            med.start = rd_u64(&buf, 0);
            let before = out.len();
            parse_records(&buf[..got], 8, |frn, parent, name, attrs, _| out.push((frn, parent, name, attrs)));
            counter.fetch_add((out.len() - before) as u64, Ordering::Relaxed);
        }
        Ok(out)
    }

    /// 讀取 from 之後的變更；回傳 (變更, 下一個 USN)。
    pub fn read_changes(&self, journal: u64, from: i64) -> io::Result<(Vec<UsnChange>, i64)> {
        let mut v = Vec::new();
        let mut buf = vec![0u8; 1 << 16];
        let mut start = from;
        loop {
            let rd = ReadUsnJournalDataV0 { start, reason_mask: 0xFFFF_FFFF, only_on_close: 0, timeout: 0, bytes_to_wait: 0, journal };
            let got = self.ioctl(FSCTL_READ_USN_JOURNAL, &rd as *const _ as *const u8, std::mem::size_of::<ReadUsnJournalDataV0>(), &mut buf)?;
            if got < 8 {
                break;
            }
            let next = rd_u64(&buf, 0) as i64;
            parse_records(&buf[..got], 8, |frn, parent, name, _, reason| v.push(UsnChange { frn, parent, name, reason }));
            if next == start || got <= 8 {
                start = next;
                break;
            }
            start = next;
            if v.len() > 200_000 {
                break;
            }
        }
        Ok((v, start))
    }

    /// 參照號 → 完整路徑（資料夾或檔案仍存在時）。
    pub fn path_of(&self, frn: u64) -> Option<PathBuf> {
        unsafe {
            let mut d: FILE_ID_DESCRIPTOR = std::mem::zeroed();
            d.dwSize = std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32;
            d.Type = 0; // FileIdType
            d.Anonymous.FileId = frn as i64;
            let h = OpenFileById(self.h, &d, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), FILE_FLAG_BACKUP_SEMANTICS);
            if h == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut n = GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0);
            if n as usize > buf.len() {
                buf.resize(n as usize + 1, 0);
                n = GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0);
            }
            CloseHandle(h);
            if n == 0 {
                return None;
            }
            let s = String::from_utf16_lossy(&buf[..n as usize]);
            let s = s.strip_prefix(r"\\?\UNC\").map(|x| format!(r"\\{}", x)).unwrap_or_else(|| s.strip_prefix(r"\\?\").unwrap_or(&s).to_string());
            Some(PathBuf::from(s))
        }
    }
}

/// 把 USN 變更換成「需要重新整理的路徑」。
pub fn changed_paths(vol: &Volume, changes: &[UsnChange]) -> Vec<PathBuf> {
    let mut parents: std::collections::HashMap<u64, Option<PathBuf>> = std::collections::HashMap::new();
    let mut out = Vec::new();
    let mask = USN_REASON_FILE_CREATE
        | USN_REASON_FILE_DELETE
        | USN_REASON_RENAME_OLD_NAME
        | USN_REASON_RENAME_NEW_NAME
        | USN_REASON_DATA_EXTEND
        | USN_REASON_DATA_TRUNCATION
        | USN_REASON_DATA_OVERWRITE
        | USN_REASON_BASIC_INFO_CHANGE;
    for c in changes {
        if c.reason & mask == 0 {
            continue;
        }
        let pp = parents.entry(c.parent).or_insert_with(|| vol.path_of(c.parent)).clone();
        if let Some(p) = pp {
            out.push(p.join(&c.name));
        }
    }
    out.sort();
    out.dedup();
    out
}

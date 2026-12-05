//! 快速目錄列舉與工作竊取平行走訪。
//! Windows：FindFirstFileExW + FindExInfoBasic + FIND_FIRST_EX_LARGE_FETCH，
//! 一次拿到名稱、屬性、大小、日期，不必再逐檔 stat；重解析點（junction、symlink）不進入，避免循環。
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[derive(Clone, Debug)]
pub struct RawEnt {
    pub name: String,
    pub is_dir: bool,
    /// 重解析點／符號連結：記錄但不進入
    pub reparse: bool,
    pub size: u64,
    /// unix 秒；未知 i64::MIN
    pub mtime: i64,
    pub hidden: bool,
}

#[cfg(windows)]
pub fn read_dir_fast(dir: &Path) -> std::io::Result<Vec<RawEnt>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, FIND_FIRST_EX_LARGE_FETCH,
        WIN32_FIND_DATAW,
    };
    let s = dir.as_os_str().to_string_lossy();
    let mut p = if s.starts_with(r"\\?\") {
        s.to_string()
    } else if let Some(rest) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{}", rest)
    } else {
        format!(r"\\?\{}", s.replace('/', "\\"))
    };
    if !p.ends_with('\\') {
        p.push('\\');
    }
    p.push('*');
    let w: Vec<u16> = std::ffi::OsStr::new(&p).encode_wide().chain(std::iter::once(0)).collect();
    let mut out = Vec::new();
    unsafe {
        let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
        let h = FindFirstFileExW(
            w.as_ptr(),
            FindExInfoBasic,
            &mut fd as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            FIND_FIRST_EX_LARGE_FETCH,
        );
        if h == INVALID_HANDLE_VALUE {
            let e = GetLastError();
            // ERROR_FILE_NOT_FOUND：空資料夾（根目錄以外不會發生）
            if e == 2 || e == 18 {
                return Ok(out);
            }
            return Err(std::io::Error::from_raw_os_error(e as i32));
        }
        loop {
            let len = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
            let name = &fd.cFileName[..len];
            let dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dot {
                let a = fd.dwFileAttributes;
                let is_dir = a & 0x10 != 0;
                let ft = ((fd.ftLastWriteTime.dwHighDateTime as u64) << 32) | fd.ftLastWriteTime.dwLowDateTime as u64;
                out.push(RawEnt {
                    name: String::from_utf16_lossy(name),
                    is_dir,
                    reparse: a & 0x400 != 0,
                    size: if is_dir { 0 } else { ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64 },
                    mtime: filetime_to_unix(ft),
                    hidden: a & 0x2 != 0,
                });
            }
            if FindNextFileW(h, &mut fd) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    Ok(out)
}

#[cfg(windows)]
pub fn filetime_to_unix(ft: u64) -> i64 {
    if ft == 0 {
        return i64::MIN;
    }
    (ft as i64 - 116_444_736_000_000_000) / 10_000_000
}

#[cfg(not(windows))]
pub fn read_dir_fast(dir: &Path) -> std::io::Result<Vec<RawEnt>> {
    read_dir_opt(dir, true)
}

/// meta=false 時只用 d_type，不逐檔 stat（大小與日期未知，給只比對名稱的掃描用）。
#[cfg(not(windows))]
pub fn read_dir_opt(dir: &Path, meta: bool) -> std::io::Result<Vec<RawEnt>> {
    let mut out = Vec::new();
    for de in std::fs::read_dir(dir)? {
        let Ok(de) = de else { continue };
        let name = de.file_name().to_string_lossy().into_owned();
        let (ft, size, mtime) = if meta {
            let Ok(md) = de.metadata() else { continue };
            (md.file_type(), md.len(), md.modified().map(crate::util::unix_secs).unwrap_or(i64::MIN))
        } else {
            let Ok(ft) = de.file_type() else { continue };
            (ft, 0, i64::MIN)
        };
        out.push(RawEnt {
            hidden: name.starts_with('.'),
            name,
            is_dir: ft.is_dir(),
            reparse: ft.is_symlink(),
            size: if ft.is_dir() { 0 } else { size },
            mtime,
        });
    }
    Ok(out)
}
#[cfg(windows)]
pub fn read_dir_opt(dir: &Path, _meta: bool) -> std::io::Result<Vec<RawEnt>> {
    read_dir_fast(dir)
}

/// 單一路徑的資訊（不跟隨連結）。
/// 只讀修改時間（資料夾比對用）。Windows 用 GetFileAttributesExW，不必開檔案代碼，比 metadata() 快很多。
pub fn mtime_fast(p: &Path) -> Option<i64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA};
        let s = p.as_os_str().to_string_lossy();
        let lp = if s.starts_with(r"\\?\") {
            s.to_string()
        } else if let Some(rest) = s.strip_prefix(r"\\") {
            format!(r"\\?\UNC\{}", rest)
        } else {
            format!(r"\\?\{}", s.replace('/', "\\"))
        };
        let w: Vec<u16> = std::ffi::OsStr::new(&lp).encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            let mut d: WIN32_FILE_ATTRIBUTE_DATA = std::mem::zeroed();
            if GetFileAttributesExW(w.as_ptr(), GetFileExInfoStandard, &mut d as *mut _ as *mut _) == 0 {
                return None;
            }
            let ft = ((d.ftLastWriteTime.dwHighDateTime as u64) << 32) | d.ftLastWriteTime.dwLowDateTime as u64;
            Some(filetime_to_unix(ft))
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::metadata(p).and_then(|m| m.modified()).ok().map(crate::util::unix_secs)
    }
}

pub fn stat_raw(p: &Path) -> Option<RawEnt> {
    let md = std::fs::symlink_metadata(p).ok()?;
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ft = md.file_type();
    #[cfg(windows)]
    let (reparse, hidden) = {
        use std::os::windows::fs::MetadataExt;
        (md.file_attributes() & 0x400 != 0, md.file_attributes() & 0x2 != 0)
    };
    #[cfg(not(windows))]
    let (reparse, hidden) = (ft.is_symlink(), name.starts_with('.'));
    let is_dir = md.is_dir() || (ft.is_symlink() && cfg!(windows) && std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false));
    Some(RawEnt {
        name,
        is_dir,
        reparse,
        size: if is_dir { 0 } else { md.len() },
        mtime: md.modified().map(crate::util::unix_secs).unwrap_or(i64::MIN),
        hidden,
    })
}

/// 路徑比較用的正規化：Windows 不分大小寫、統一斜線、去掉結尾分隔符。
pub fn norm_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = s.trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s.to_string()
    }
}

pub struct WalkOpts<'a> {
    /// 排除的資料夾（norm_key 格式）
    pub excludes: &'a [String],
    pub cancel: &'a AtomicBool,
    /// 已列舉的項目數（給進度顯示）
    pub counter: &'a AtomicU64,
    pub threads: usize,
    /// 是否需要大小與日期（Windows 一律免費取得；Linux 為 false 時不 stat）
    pub meta: bool,
}

impl WalkOpts<'_> {
    pub fn default_threads() -> usize {
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        (n * 2).clamp(4, 16)
    }
    pub fn is_excluded(&self, p: &Path) -> bool {
        !self.excludes.is_empty() && {
            let k = norm_key(p);
            self.excludes.iter().any(|e| *e == k)
        }
    }
}

/// 平行走訪 root（工作竊取：每個資料夾是一個 rayon 工作，閒置執行緒會偷其他執行緒的工作）。
/// 每列舉完一個資料夾呼叫一次 visit(資料夾路徑, 資料夾代號, 項目, 子資料夾代號)，
/// 子資料夾代號 u32::MAX 代表不會進入（檔案、重解析點、排除）。root 的代號為 0。
/// 回傳 (資料夾數, 無法讀取的資料夾數)。
pub fn par_walk<F>(root: &Path, opts: &WalkOpts, visit: F) -> (u64, u64)
where
    F: Fn(&Path, u32, &[RawEnt], &[u32]) + Sync,
{
    let pool = rayon::ThreadPoolBuilder::new().num_threads(opts.threads.max(1)).thread_name(|i| format!("walk{}", i)).build();
    let next = AtomicU32::new(1);
    let dirs = AtomicU64::new(0);
    let errors = AtomicU64::new(0);
    let ctx = Ctx { opts, visit: &visit, next: &next, dirs: &dirs, errors: &errors };
    match pool {
        Ok(pool) => pool.scope(|s| walk_one(s, root.to_path_buf(), 0, &ctx)),
        Err(_) => rayon::scope(|s| walk_one(s, root.to_path_buf(), 0, &ctx)),
    }
    (dirs.into_inner(), errors.into_inner())
}

struct Ctx<'a, F> {
    opts: &'a WalkOpts<'a>,
    visit: &'a F,
    next: &'a AtomicU32,
    dirs: &'a AtomicU64,
    errors: &'a AtomicU64,
}

fn walk_one<'s, F>(s: &rayon::Scope<'s>, dir: PathBuf, token: u32, ctx: &'s Ctx<'s, F>)
where
    F: Fn(&Path, u32, &[RawEnt], &[u32]) + Sync,
{
    if ctx.opts.cancel.load(Ordering::Relaxed) {
        return;
    }
    let ents = match read_dir_opt(&dir, ctx.opts.meta) {
        Ok(e) => e,
        Err(_) => {
            ctx.errors.fetch_add(1, Ordering::Relaxed);
            Vec::new()
        }
    };
    ctx.dirs.fetch_add(1, Ordering::Relaxed);
    ctx.opts.counter.fetch_add(ents.len() as u64, Ordering::Relaxed);
    let mut toks = vec![u32::MAX; ents.len()];
    let mut kids: Vec<(PathBuf, u32)> = Vec::new();
    for (i, e) in ents.iter().enumerate() {
        if e.is_dir && !e.reparse {
            let p = dir.join(&e.name);
            if ctx.opts.is_excluded(&p) {
                continue;
            }
            let t = ctx.next.fetch_add(1, Ordering::Relaxed);
            toks[i] = t;
            kids.push((p, t));
        }
    }
    (ctx.visit)(&dir, token, &ents, &toks);
    drop(ents);
    for (p, t) in kids {
        s.spawn(move |s| walk_one(s, p, t, ctx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[test]
    fn walk_counts_and_excludes() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for i in 0..20 {
            std::fs::create_dir_all(r.join(format!("d{}/e", i))).unwrap();
            std::fs::write(r.join(format!("d{}/e/f.txt", i)), "abc").unwrap();
        }
        std::fs::create_dir_all(r.join("skip/x")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(r, r.join("loop")).unwrap();
        let c = AtomicU64::new(0);
        let k = AtomicBool::new(false);
        let ex = vec![norm_key(&r.join("skip"))];
        let opts = WalkOpts { excludes: &ex, cancel: &k, counter: &c, threads: 4, meta: true };
        let files = Mutex::new(Vec::new());
        let (dirs, errs) = par_walk(r, &opts, |dir, _, ents, _| {
            for e in ents {
                if !e.is_dir {
                    files.lock().unwrap().push((dir.join(&e.name), e.size));
                }
            }
        });
        assert_eq!(errs, 0);
        // root + 20 d + 20 e（skip 與 loop 不進入）
        assert_eq!(dirs, 41);
        let f = files.into_inner().unwrap();
        assert_eq!(f.iter().filter(|(p, s)| p.ends_with("f.txt") && *s == 3).count(), 20);
    }
}

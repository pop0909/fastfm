//! 預覽處理常式（IPreviewHandler，與檔案總管預覽窗格相同的 Office/PDF/其他文件預覽）。
//! - 依副檔名查 {8895b1c6-…} 處理常式（結果快取）。
//! - 在預覽窗格位置建立子 HWND；處理常式在獨立 STA 執行緒建立（優先 CLSCTX_LOCAL_SERVER = prevhost.exe 外部行程），
//!   UI 執行緒只負責移動/隱藏視窗，不會被處理常式卡住。
//! - 8 秒沒好 → 放棄（改顯示縮圖），切換檔案時 Unload 並釋放。
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq)]
pub enum HostState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

#[derive(Default)]
pub struct PrevHost {
    clsids: HashMap<String, Option<String>>,
    sess: Option<imp::Session>,
    zombies: Vec<imp::Session>,
    /// 有彈出選單／對話框蓋住預覽窗格時隱藏原生視窗（原生視窗會蓋在 egui 上面）
    pub occluded: bool,
    /// 測試用：強制不支援
    pub disabled: bool,
}

impl PrevHost {
    /// 這個副檔名有預覽處理常式嗎（快取）
    pub fn handler_for(&mut self, ext: &str) -> Option<String> {
        if self.disabled || ext.is_empty() {
            return None;
        }
        self.clsids.entry(ext.to_string()).or_insert_with(|| crate::winshell::preview_handler_clsid(ext)).clone()
    }

    /// 每格呼叫：要在 rect（實體像素，相對主視窗工作區）顯示 path 的預覽
    pub fn show(&mut self, path: &Path, clsid: &str, rect: [i32; 4]) -> HostState {
        self.reap();
        let same = self.sess.as_ref().map(|s| s.path == path).unwrap_or(false);
        if !same {
            self.hide();
            match imp::Session::start(path.to_path_buf(), clsid.to_string(), rect) {
                Ok(s) => self.sess = Some(s),
                Err(e) => return HostState::Failed(e),
            }
        }
        let occluded = self.occluded;
        let s = self.sess.as_mut().unwrap();
        let st = s.state();
        if st == HostState::Loading && s.started.elapsed() > TIMEOUT {
            let s = self.sess.take().unwrap();
            s.abandon();
            return HostState::Failed("預覽逾時".into());
        }
        if let HostState::Failed(_) = st {
            return st;
        }
        s.place(rect, !occluded);
        st
    }

    /// 切換檔案或離開時釋放
    pub fn hide(&mut self) {
        if let Some(s) = self.sess.take() {
            let s = s.stop();
            self.zombies.push(s);
        }
        self.reap();
    }

    fn reap(&mut self) {
        self.zombies.retain(|z| !z.try_finish());
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.sess.as_ref().map(|s| s.path.as_path())
    }
}

type Status = Arc<Mutex<(HostState, bool /*worker exited*/)>>;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::mpsc;
    use windows::core::{w, Interface, PCWSTR};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    enum Cmd {
        Rect(RECT),
        Stop,
    }

    pub struct Session {
        pub path: PathBuf,
        pub started: Instant,
        hwnd: isize,
        tx: mpsc::Sender<Cmd>,
        status: Status,
        last: [i32; 4],
        visible: bool,
        stopped_at: Option<Instant>,
    }

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    impl Session {
        pub fn start(path: PathBuf, clsid: String, r: [i32; 4]) -> Result<Session, String> {
            let parent = crate::platform::HWND_VAL.load(std::sync::atomic::Ordering::Relaxed);
            if parent == 0 {
                return Err("沒有主視窗".into());
            }
            let parent = HWND(parent as *mut c_void);
            let hwnd = unsafe {
                // 主視窗加 WS_CLIPCHILDREN，避免 OpenGL 畫面蓋掉子視窗
                let st = GetWindowLongPtrW(parent, GWL_STYLE);
                if st & WS_CLIPCHILDREN.0 as isize == 0 {
                    SetWindowLongPtrW(parent, GWL_STYLE, st | WS_CLIPCHILDREN.0 as isize);
                }
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    PCWSTR::null(),
                    WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                    r[0],
                    r[1],
                    r[2].max(1),
                    r[3].max(1),
                    parent,
                    None,
                    None,
                    None,
                )
                .map_err(|e| e.to_string())?
            };
            let status: Status = Arc::new(Mutex::new((HostState::Loading, false)));
            let (tx, rx) = mpsc::channel();
            let st2 = status.clone();
            let h = hwnd.0 as isize;
            let p2 = path.clone();
            let (w, ht) = (r[2].max(1), r[3].max(1));
            std::thread::Builder::new()
                .name("prevhost".into())
                .spawn(move || unsafe { worker(p2, clsid, h, w, ht, rx, st2) })
                .map_err(|e| e.to_string())?;
            Ok(Session { path, started: Instant::now(), hwnd: h, tx, status, last: r, visible: true, stopped_at: None })
        }

        pub fn state(&self) -> HostState {
            self.status.lock().unwrap().0.clone()
        }

        pub fn place(&mut self, r: [i32; 4], visible: bool) {
            let h = HWND(self.hwnd as *mut c_void);
            unsafe {
                if r != self.last {
                    let _ = MoveWindow(h, r[0], r[1], r[2].max(1), r[3].max(1), true);
                    let _ = self.tx.send(Cmd::Rect(RECT { left: 0, top: 0, right: r[2].max(1), bottom: r[3].max(1) }));
                    self.last = r;
                }
                if visible != self.visible {
                    let _ = ShowWindow(h, if visible { SW_SHOWNA } else { SW_HIDE });
                    self.visible = visible;
                }
            }
        }
    }

    impl Session {
        fn hide_now(&self) {
            unsafe {
                let _ = ShowWindow(HWND(self.hwnd as *mut c_void), SW_HIDE);
            }
        }
        fn destroy(&self) {
            unsafe {
                let _ = DestroyWindow(HWND(self.hwnd as *mut c_void));
            }
        }
    }

    // 生命週期：stop() 隱藏並要求 Unload；try_finish() 等工作執行緒結束（或 3 秒）後銷毀視窗
    impl super::SessionExt for Session {
        fn stop_(&mut self) {
            self.hide_now();
            let _ = self.tx.send(Cmd::Stop);
            self.stopped_at = Some(Instant::now());
        }
        fn try_finish_(&self) -> bool {
            let exited = self.status.lock().unwrap().1;
            let late = self.stopped_at.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true);
            if exited || late {
                self.destroy();
                true
            } else {
                false
            }
        }
        fn abandon_(&self) {
            // 處理常式卡住：不等它，直接拆掉視窗（外部行程的處理常式會因視窗消失而結束）
            let _ = self.tx.send(Cmd::Stop);
            self.destroy();
        }
    }

    unsafe fn create(path: &Path, clsid: &str, hwnd: isize, w: i32, h: i32) -> windows::core::Result<IPreviewHandler> {
        let cw = wide(std::ffi::OsStr::new(clsid));
        let id = CLSIDFromString(PCWSTR(cw.as_ptr()))?;
        let handler: IPreviewHandler = match CoCreateInstance(&id, None, CLSCTX_LOCAL_SERVER) {
            Ok(h) => h,
            Err(_) => CoCreateInstance(&id, None, CLSCTX_INPROC_SERVER)?,
        };
        let pw = wide(path.as_os_str());
        if let Ok(i) = handler.cast::<IInitializeWithFile>() {
            i.Initialize(PCWSTR(pw.as_ptr()), STGM_READ.0)?;
        } else if let Ok(i) = handler.cast::<IInitializeWithItem>() {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(pw.as_ptr()), None)?;
            i.Initialize(&item, STGM_READ.0)?;
        } else if let Ok(i) = handler.cast::<IInitializeWithStream>() {
            let s = SHCreateStreamOnFileEx(PCWSTR(pw.as_ptr()), STGM_READ.0 | STGM_SHARE_DENY_NONE.0, 0, false, None)?;
            i.Initialize(&s, STGM_READ.0)?;
        } else {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_NOINTERFACE));
        }
        let rc = RECT { left: 0, top: 0, right: w, bottom: h };
        handler.SetWindow(HWND(hwnd as *mut c_void), &rc)?;
        handler.DoPreview()?;
        Ok(handler)
    }

    unsafe fn worker(path: PathBuf, clsid: String, hwnd: isize, w: i32, h: i32, rx: mpsc::Receiver<Cmd>, status: Status) {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let handler = match create(&path, &clsid, hwnd, w, h) {
            Ok(hd) => {
                status.lock().unwrap().0 = HostState::Ready;
                Some(hd)
            }
            Err(e) => {
                status.lock().unwrap().0 = HostState::Failed(format!("預覽處理常式失敗：{}", e.message()));
                None
            }
        };
        'outer: loop {
            // 處理常式（同行程時）需要訊息迴圈
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            loop {
                match rx.try_recv() {
                    Ok(Cmd::Rect(r)) => {
                        if let Some(hd) = &handler {
                            let _ = hd.SetRect(&r);
                        }
                    }
                    Ok(Cmd::Stop) | Err(mpsc::TryRecvError::Disconnected) => break 'outer,
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            MsgWaitForMultipleObjects(None, false, 30, QS_ALLINPUT);
        }
        if let Some(hd) = handler {
            let _ = hd.Unload();
        }
        CoUninitialize();
        status.lock().unwrap().1 = true;
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub struct Session {
        pub path: PathBuf,
        pub started: Instant,
    }
    impl Session {
        pub fn start(_p: PathBuf, _c: String, _r: [i32; 4]) -> Result<Session, String> {
            Err("只有 Windows 支援預覽處理常式".into())
        }
        pub fn state(&self) -> HostState {
            HostState::Idle
        }
        pub fn place(&mut self, _r: [i32; 4], _v: bool) {}
    }
    impl super::SessionExt for Session {
        fn stop_(&mut self) {}
        fn try_finish_(&self) -> bool {
            true
        }
        fn abandon_(&self) {}
    }
    #[allow(dead_code)]
    fn _unused(_s: &Status) {}
}

trait SessionExt {
    fn stop_(&mut self);
    fn try_finish_(&self) -> bool;
    fn abandon_(&self);
}
impl imp::Session {
    fn stop(mut self) -> Self {
        SessionExt::stop_(&mut self);
        self
    }
    fn try_finish(&self) -> bool {
        SessionExt::try_finish_(self)
    }
    fn abandon(self) {
        SessionExt::abandon_(&self)
    }
}

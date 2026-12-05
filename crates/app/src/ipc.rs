//! 單一實例：FastFM 已經開著時，新的「開資料夾」請求（雙擊資料夾、Win+E…）交給既有程序開新視窗，
//! 新程序馬上結束。用具名管道 `\\.\pipe\FastFM-<使用者SID>-<u|a>`（系統管理員身分的另開一條，不混用）。
//! 協定：u32 長度（LE）+ JSON(OpenReq)；伺服器回 1 個位元組 'K'。
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct OpenReq {
    /// None＝沒指定（Win+E）：開「本機」
    pub left: Option<PathBuf>,
    pub select: Option<String>,
    pub note: Option<String>,
}

impl OpenReq {
    pub fn from_args(a: &crate::Args) -> OpenReq {
        OpenReq { left: a.left.clone(), select: a.select.clone(), note: a.note.clone() }
    }
}

pub fn encode(r: &OpenReq) -> Vec<u8> {
    let j = serde_json::to_vec(r).unwrap_or_default();
    let mut v = (j.len() as u32).to_le_bytes().to_vec();
    v.extend(j);
    v
}

/// 從串流讀一個請求（長度上限 64KB，防止亂送）
pub fn read_req(r: &mut dyn std::io::Read) -> Result<OpenReq, String> {
    let mut lb = [0u8; 4];
    r.read_exact(&mut lb).map_err(|e| e.to_string())?;
    let n = u32::from_le_bytes(lb) as usize;
    if n > 64 * 1024 {
        return Err("請求太大".into());
    }
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).map_err(|e| e.to_string())?;
    serde_json::from_slice(&b).map_err(|e| e.to_string())
}

fn inbox() -> &'static Mutex<Vec<OpenReq>> {
    static I: OnceLock<Mutex<Vec<OpenReq>>> = OnceLock::new();
    I.get_or_init(|| Mutex::new(vec![]))
}
fn ctx_slot() -> &'static Mutex<Option<eframe::egui::Context>> {
    static C: OnceLock<Mutex<Option<eframe::egui::Context>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// 收到請求：放進佇列並叫醒 UI
pub fn push(r: OpenReq) {
    inbox().lock().unwrap().push(r);
    if let Some(c) = ctx_slot().lock().unwrap().as_ref() {
        c.request_repaint();
    }
}
pub fn set_ctx(c: &eframe::egui::Context) {
    *ctx_slot().lock().unwrap() = Some(c.clone());
}
pub fn take() -> Vec<OpenReq> {
    std::mem::take(&mut *inbox().lock().unwrap())
}

pub fn pipe_name() -> String {
    let sid = {
        #[cfg(windows)]
        {
            fastfm_core::rbin::user_sid()
        }
        #[cfg(not(windows))]
        {
            std::env::var("USER").ok()
        }
    }
    .unwrap_or_else(|| "user".into());
    let el = if crate::idxsvc::is_elevated() { "a" } else { "u" };
    format!(r"\\.\pipe\FastFM-{}-{}", sid, el)
}

#[derive(Debug, PartialEq)]
pub enum Fwd {
    /// 已交給既有程序
    Sent,
    /// 沒有既有程序
    NoServer,
    Failed(String),
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::io::{Read, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn forward(name: &str, req: &OpenReq) -> Fwd {
        let mut tries = 0;
        let mut f = loop {
            match std::fs::OpenOptions::new().read(true).write(true).open(name) {
                Ok(f) => break f,
                Err(e) if e.raw_os_error() == Some(2) => return Fwd::NoServer,
                Err(e) if e.raw_os_error() == Some(231) && tries < 5 => {
                    // ERROR_PIPE_BUSY：等下一個空的管道
                    tries += 1;
                    let w = wide(name);
                    unsafe {
                        let _ = WaitNamedPipeW(PCWSTR(w.as_ptr()), 500);
                    }
                }
                Err(e) => return Fwd::Failed(e.to_string()),
            }
        };
        unsafe {
            let mut pid = 0u32;
            if GetNamedPipeServerProcessId(HANDLE(f.as_raw_handle()), &mut pid).is_ok() && pid != 0 {
                // 讓既有程序可以把新視窗帶到最前面
                let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
            }
        }
        if let Err(e) = f.write_all(&encode(req)) {
            return Fwd::Failed(e.to_string());
        }
        let mut ack = [0u8; 1];
        match f.read_exact(&mut ack) {
            Ok(()) if ack[0] == b'K' => Fwd::Sent,
            Ok(()) => Fwd::Failed("回應不正確".into()),
            Err(e) => Fwd::Failed(e.to_string()),
        }
    }

    fn create(name: &str, first: bool) -> Option<std::fs::File> {
        let w = wide(name);
        let mut mode = PIPE_ACCESS_DUPLEX;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let h = unsafe {
            CreateNamedPipeW(
                PCWSTR(w.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(mode.0),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                None,
            )
        };
        if h.is_invalid() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        Some(unsafe { std::fs::File::from_raw_handle(h.0) })
    }

    /// 建立第一個管道（同步，避免兩個程序同時當伺服器），成功才在背景接收請求
    pub fn serve(name: &str) -> bool {
        let first = match create(name, true) {
            Some(f) => f,
            None => return false,
        };
        let name = name.to_string();
        let _ = std::thread::Builder::new().name("fastfm-ipc".into()).spawn(move || {
            let mut cur = first;
            loop {
                let h = HANDLE(cur.as_raw_handle());
                let connected = unsafe { ConnectNamedPipe(h, None) };
                // ERROR_PIPE_CONNECTED（535）＝客戶端在 Connect 之前就連上了，也算成功
                let ok = connected.is_ok() || connected.as_ref().err().map(|e| e.code().0 as u32 & 0xFFFF == 535).unwrap_or(false);
                // 先準備好下一個管道，讓下一個請求不用等
                let next = create(&name, false);
                if ok {
                    match read_req(&mut cur) {
                        Ok(r) => {
                            crate::log(&format!("ipc: open {:?}", r));
                            push(r);
                            let _ = cur.write_all(b"K");
                            let _ = cur.flush();
                        }
                        Err(e) => crate::log(&format!("ipc: bad request {}", e)),
                    }
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                    }
                }
                drop(cur);
                match next {
                    Some(n) => cur = n,
                    None => {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        match create(&name, false) {
                            Some(n) => cur = n,
                            None => return,
                        }
                    }
                }
            }
        });
        true
    }
}

#[cfg(windows)]
pub use imp::{forward, serve};

#[cfg(not(windows))]
pub fn forward(_name: &str, _req: &OpenReq) -> Fwd {
    Fwd::NoServer
}
#[cfg(not(windows))]
pub fn serve(_name: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_limits() {
        let r = OpenReq { left: Some(PathBuf::from(r"C:\Users\USER\吳 資料夾")), select: Some("a b.txt".into()), note: None };
        let b = encode(&r);
        assert_eq!(read_req(&mut &b[..]).unwrap(), r);
        let empty = OpenReq::default();
        assert_eq!(read_req(&mut &encode(&empty)[..]).unwrap(), empty);
        let mut big = (10_000_000u32).to_le_bytes().to_vec();
        big.extend([0u8; 8]);
        assert!(read_req(&mut &big[..]).is_err());
        assert!(read_req(&mut &b[..3]).is_err());
    }

    #[test]
    fn inbox_queue() {
        push(OpenReq { left: Some(PathBuf::from("/x")), ..Default::default() });
        let v = take();
        assert!(v.iter().any(|r| r.left.as_deref() == Some(std::path::Path::new("/x"))));
        assert!(take().iter().all(|r| r.left.as_deref() != Some(std::path::Path::new("/x"))));
    }
}

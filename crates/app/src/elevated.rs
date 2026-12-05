//! 以系統管理員身分執行：UAC（ShellExecuteExW "runas"）啟動 fastfm.exe 的輔助模式。
//! 絕不自動提權——只有使用者在「需要系統管理員權限」對話框按「繼續」才會呼叫。
use fastfm_core::elevate::{self, ElevError, ElevJob, ElevResult};
use std::path::Path;
use std::sync::Arc;

pub trait Elevator: Send + Sync {
    fn run(&self, job: &ElevJob) -> Result<ElevResult, ElevError>;
}

/// 真正的 UAC 提權（Windows）
pub struct UacElevator;

impl Elevator for UacElevator {
    fn run(&self, job: &ElevJob) -> Result<ElevResult, ElevError> {
        let jp = elevate::new_job_path();
        elevate::write_job(&jp, job).map_err(|e| ElevError::Failed(format!("無法建立工作檔：{}", e)))?;
        let rp = elevate::result_path(&jp);
        let exe = std::env::current_exe().map_err(|e| ElevError::Failed(e.to_string()))?;
        let params = format!("--elevated-op \"{}\"", jp.display());
        crate::log(&format!("elevate: {} ops via {}", job.ops.len(), jp.display()));
        let r = imp::runas(&exe, &params, true);
        // 輔助程式沒跑起來時，工作檔還在：自己刪掉（只刪我們剛建立的暫存檔）
        let _ = std::fs::remove_file(&jp);
        let code = r?;
        let res = elevate::read_result(&rp);
        let _ = std::fs::remove_file(&rp);
        crate::log(&format!("elevate: helper exit={:?} result_ok={}", code, res.is_ok()));
        res.map_err(|e| ElevError::Failed(format!("{}（結束碼 {:?}）", e, code)))
    }
}

pub fn default_elevator() -> Arc<dyn Elevator> {
    Arc::new(UacElevator)
}

/// 右鍵「以系統管理員身分執行」（exe/bat/cmd）
pub fn run_as_admin(p: &Path) -> Result<(), String> {
    match imp::runas(p, "", false) {
        Ok(_) => Ok(()),
        Err(ElevError::Cancelled) => Err("已取消：在「使用者帳戶控制」選了「否」".into()),
        Err(ElevError::Failed(e)) => Err(e),
    }
}

pub fn can_run_as_admin(p: &Path) -> bool {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).map(|e| matches!(e.as_str(), "exe" | "bat" | "cmd" | "msi" | "com")).unwrap_or(false)
}

#[cfg(windows)]
mod imp {
    use fastfm_core::elevate::ElevError;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HWND, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// wait：等輔助程式結束並回傳結束碼
    pub fn runas(file: &Path, params: &str, wait: bool) -> Result<Option<u32>, ElevError> {
        let f = wide(file.as_os_str());
        let pa = wide(std::ffi::OsStr::new(params));
        let dir = file.parent().map(|d| wide(d.as_os_str()));
        let hwnd = HWND(crate::platform::HWND_VAL.load(std::sync::atomic::Ordering::Relaxed) as *mut std::ffi::c_void);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(f.as_ptr()),
            lpParameters: if params.is_empty() { PCWSTR::null() } else { PCWSTR(pa.as_ptr()) },
            lpDirectory: dir.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null()),
            nShow: if wait { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
            ..Default::default()
        };
        if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Err(ElevError::Cancelled);
            }
            return Err(ElevError::Failed(e.message().to_string()));
        }
        if info.hProcess.is_invalid() {
            return Ok(None);
        }
        let mut code = None;
        unsafe {
            if wait && WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0 {
                let mut c = 0u32;
                if GetExitCodeProcess(info.hProcess, &mut c).is_ok() {
                    code = Some(c);
                }
            }
            let _ = CloseHandle(info.hProcess);
        }
        Ok(code)
    }
}

#[cfg(not(windows))]
mod imp {
    use fastfm_core::elevate::ElevError;
    use std::path::Path;
    pub fn runas(_file: &Path, _params: &str, _wait: bool) -> Result<Option<u32>, ElevError> {
        Err(ElevError::Failed("只有 Windows 支援以系統管理員身分執行".into()))
    }
}

/// 測試用：模擬 UAC（允許＝在本行程執行工作檔的內容、拒絕＝Cancelled）
#[cfg(test)]
pub struct FakeElevator {
    pub allow: bool,
    pub before: Box<dyn Fn() + Send + Sync>,
    pub calls: std::sync::Mutex<Vec<ElevJob>>,
}

#[cfg(test)]
impl Elevator for FakeElevator {
    fn run(&self, job: &ElevJob) -> Result<ElevResult, ElevError> {
        self.calls.lock().unwrap().push(job.clone());
        if !self.allow {
            return Err(ElevError::Cancelled);
        }
        (self.before)();
        // 走完整的序列化 → 輔助程式 → 結果檔流程
        let jp = elevate::new_job_path();
        elevate::write_job(&jp, job).unwrap();
        assert_eq!(elevate::run_helper(&jp), 0);
        let rp = elevate::result_path(&jp);
        let r = elevate::read_result(&rp).map_err(ElevError::Failed);
        let _ = std::fs::remove_file(&rp);
        r
    }
}

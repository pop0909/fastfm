//! 預設檔案管理員：App 與命令列共用的入口（實際邏輯在 fastfm_core::defaultfm）。
use fastfm_core::defaultfm::{self, MemRegistry, Registry};
use std::path::PathBuf;

pub fn backup_file() -> PathBuf {
    crate::settings::Settings::file().with_file_name("default_fm_backup.json")
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fastfm.exe"))
}

/// 系統登錄檔（Windows: HKCU）；非 Windows 用記憶體模擬
pub fn system_registry() -> Box<dyn Registry> {
    #[cfg(windows)]
    {
        Box::new(crate::winshell::WinReg)
    }
    #[cfg(not(windows))]
    {
        Box::new(MemRegistry::default())
    }
}

#[allow(dead_code)]
pub fn mem_registry() -> Box<dyn Registry> {
    Box::new(MemRegistry::default())
}

pub fn enable(reg: &mut dyn Registry) -> Result<(), String> {
    defaultfm::enable(reg, &exe_path(), &backup_file()).map(|_| ())?;
    crate::winshell::notify_assoc_changed();
    Ok(())
}
pub fn disable(reg: &mut dyn Registry) -> Result<(), String> {
    defaultfm::disable(reg, &backup_file())?;
    crate::winshell::notify_assoc_changed();
    Ok(())
}
pub fn is_enabled(reg: &dyn Registry) -> bool {
    defaultfm::is_enabled(reg, &exe_path())
}

/// `--default-fm=on|off|status`：不開視窗，結果寫到 FASTFM_LOG 與 stdout
pub fn cli(cmd: &str) -> i32 {
    let mut reg = system_registry();
    let r = match cmd {
        "on" => enable(&mut *reg).map(|_| "enabled".to_string()),
        "off" => disable(&mut *reg).map(|_| "restored".to_string()),
        "status" => Ok(if is_enabled(&*reg) { "status=on".into() } else { "status=off".into() }),
        _ => Err(format!("unknown --default-fm={}", cmd)),
    };
    let (msg, code) = match r {
        Ok(m) => (format!("default-fm: {}", m), 0),
        Err(e) => (format!("default-fm error: {}", e), 1),
    };
    crate::log(&msg);
    println!("{}", msg);
    code
}

//! 預設檔案管理員：App 與命令列共用的入口（實際邏輯在 fastfm_core::defaultfm）。
use fastfm_core::defaultfm::{self, MemRegistry, Registry};
use std::path::{Path, PathBuf};

pub fn backup_file() -> PathBuf {
    crate::settings::Settings::file().with_file_name("default_fm_backup.json")
}

/// 不需要 FastFM 也能還原的 .reg 檔（開啟時寫在設定資料夾）
pub fn restore_script_file() -> PathBuf {
    crate::settings::Settings::file().with_file_name("還原成檔案總管.reg")
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fastfm.exe"))
}

/// 建議的安裝位置：%LOCALAPPDATA%\Programs\fastfm\fastfm.exe（不需系統管理員）
pub fn install_target() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    Some(base.join("Programs").join("fastfm").join("fastfm.exe"))
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().replace('/', "\\")
}

/// 這個 exe 放在「穩定」的位置嗎（安裝位置或 Program Files）。桌面、下載、隨身碟等容易被搬走。
pub fn is_stable_location(exe: &Path, install: Option<&Path>, program_files: &[PathBuf]) -> bool {
    let e = lower(exe);
    if let Some(i) = install {
        if e == lower(i) {
            return true;
        }
    }
    program_files.iter().any(|pf| {
        let p = lower(pf);
        !p.is_empty() && e.starts_with(&format!("{}\\", p.trim_end_matches('\\')))
    })
}

pub fn current_is_stable() -> bool {
    let pf: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"].iter().filter_map(|k| std::env::var_os(k).map(PathBuf::from)).collect();
    is_stable_location(&exe_path(), install_target().as_deref(), &pf)
}

/// 把自己複製到 target（執行中的舊版先改名成 .old，再把新的換上）
pub fn install_to(src: &Path, target: &Path) -> Result<(), String> {
    if lower(src) == lower(target) {
        return Ok(());
    }
    let dir = target.parent().ok_or("安裝位置無效")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("無法建立 {}：{}", dir.display(), e))?;
    let tmp = target.with_extension("exe.new");
    std::fs::copy(src, &tmp).map_err(|e| format!("複製失敗：{}", e))?;
    if target.exists() {
        let old = target.with_extension("exe.old");
        let _ = std::fs::remove_file(&old);
        if std::fs::rename(target, &old).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{} 正在使用中，請先關閉那個 FastFM", target.display()));
        }
    }
    std::fs::rename(&tmp, target).map_err(|e| format!("安裝失敗：{}", e))?;
    let _ = std::fs::remove_file(target.with_extension("exe.old"));
    Ok(())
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

fn write_restore_script() {
    let b = defaultfm::load_backup(&backup_file());
    let _ = std::fs::write(restore_script_file(), defaultfm::utf16le_bom(&defaultfm::restore_reg_script(b.as_ref())));
}

pub fn enable_with(reg: &mut dyn Registry, exe: &Path) -> Result<(), String> {
    defaultfm::enable(reg, exe, &backup_file()).map(|_| ())?;
    write_restore_script();
    crate::winshell::notify_assoc_changed();
    Ok(())
}
pub fn enable(reg: &mut dyn Registry) -> Result<(), String> {
    enable_with(reg, &exe_path())
}
/// 一鍵還原：有備份完整寫回；備份不見也會把 FastFM 的設定拿掉
pub fn disable(reg: &mut dyn Registry) -> Result<(), String> {
    let r = defaultfm::disable_any(reg, &backup_file());
    crate::winshell::notify_assoc_changed();
    r?;
    let _ = std::fs::remove_file(restore_script_file());
    Ok(())
}
pub fn is_enabled(reg: &dyn Registry) -> bool {
    defaultfm::is_enabled(reg, &exe_path())
}
pub fn any_registration(reg: &dyn Registry) -> bool {
    defaultfm::any_registration(reg)
}
pub fn registered_elsewhere(reg: &dyn Registry) -> Option<PathBuf> {
    defaultfm::registered_elsewhere(reg, &exe_path())
}

/// `--default-fm=on|off|status|install`：不開視窗，結果寫到 FASTFM_LOG 與 stdout
pub fn cli(cmd: &str) -> i32 {
    let mut reg = system_registry();
    let r = match cmd {
        "on" => enable(&mut *reg).map(|_| "enabled".to_string()),
        "install" => match install_target() {
            Some(t) => install_to(&exe_path(), &t).and_then(|_| enable_with(&mut *reg, &t)).map(|_| format!("installed {}", t.display())),
            None => Err("找不到 LOCALAPPDATA".into()),
        },
        "off" => disable(&mut *reg).map(|_| "restored".to_string()),
        "status" => Ok(match defaultfm::registered_exe(&*reg) {
            Some(p) if is_enabled(&*reg) => format!("status=on exe={}", p.display()),
            Some(p) => format!("status=other exe={}", p.display()),
            None => "status=off".into(),
        }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_locations() {
        let inst = PathBuf::from(r"C:\Users\USER\AppData\Local\Programs\fastfm\fastfm.exe");
        let pf = vec![PathBuf::from(r"C:\Program Files"), PathBuf::from(r"C:\Program Files (x86)")];
        assert!(is_stable_location(&inst, Some(&inst), &pf));
        assert!(is_stable_location(&PathBuf::from(r"c:\users\user\appdata\local\programs\FASTFM\fastfm.exe"), Some(&inst), &pf));
        assert!(is_stable_location(&PathBuf::from(r"C:\Program Files\FastFM\fastfm.exe"), Some(&inst), &pf));
        assert!(!is_stable_location(&PathBuf::from(r"C:\Users\USER\Desktop\fastfm\fastfm.exe"), Some(&inst), &pf));
        assert!(!is_stable_location(&PathBuf::from(r"C:\Program Files Extra\fastfm.exe"), Some(&inst), &pf));
        assert!(!is_stable_location(&PathBuf::from(r"E:\fastfm.exe"), None, &[]));
    }

    #[test]
    fn install_copies_and_replaces() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.exe");
        std::fs::write(&src, b"v2").unwrap();
        let t = d.path().join("Programs").join("fastfm").join("fastfm.exe");
        install_to(&src, &t).unwrap();
        assert_eq!(std::fs::read(&t).unwrap(), b"v2");
        std::fs::write(&src, b"v3").unwrap();
        install_to(&src, &t).unwrap();
        assert_eq!(std::fs::read(&t).unwrap(), b"v3");
        assert!(!t.with_extension("exe.old").exists() && !t.with_extension("exe.new").exists());
        install_to(&t, &t).unwrap(); // 自己就是安裝位置：不做事
    }
}

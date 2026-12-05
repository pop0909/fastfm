//! FastFM 開不了的位置（控制台、手機、媒體櫃…）轉交 Windows 檔案總管。
//! 防止無限迴圈：一律用 %WINDIR%\explorer.exe 的完整路徑開（不經過「資料夾」的預設動作），
//! 而且同一個位置 8 秒內第二次要轉交時就不再轉（代表又被導回 FastFM 了）。
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const LOOP_WINDOW_MS: u64 = 8000;

pub fn explorer_exe() -> PathBuf {
    let win = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    win.join("explorer.exe")
}

fn guard_file() -> PathBuf {
    std::env::temp_dir().join("fastfm-handoff.txt")
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 記錄這次轉交；如果同一個位置剛剛才轉交過（迴圈）就回傳 false
pub fn guard_ok(file: &Path, target: &str, now: u64) -> bool {
    let key = target.trim().to_lowercase();
    if let Ok(s) = std::fs::read_to_string(file) {
        if let Some((t, k)) = s.split_once('\t') {
            if let Ok(t) = t.parse::<u64>() {
                if k.trim() == key && now.saturating_sub(t) < LOOP_WINDOW_MS {
                    return false;
                }
            }
        }
    }
    let _ = std::fs::write(file, format!("{}\t{}", now, key));
    true
}

pub fn to_explorer(target: &str) -> Result<(), String> {
    if !guard_ok(&guard_file(), target, now_ms()) {
        return Err(format!("「{}」剛剛已經交給檔案總管又被導回 FastFM，為避免無限循環不再轉交", target));
    }
    std::process::Command::new(explorer_exe()).arg(target).spawn().map(|_| ()).map_err(|e| format!("無法啟動檔案總管：{}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loop_guard() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("g.txt");
        assert!(guard_ok(&f, "::{21EC2020-3AEA-1069-A2DD-08002B30309D}", 1000));
        // 同一個位置 8 秒內再來 → 迴圈
        assert!(!guard_ok(&f, "::{21ec2020-3aea-1069-a2dd-08002b30309d}", 3000));
        // 別的位置可以
        assert!(guard_ok(&f, "shell:ControlPanelFolder", 3500));
        assert!(guard_ok(&f, "::{21EC2020-3AEA-1069-A2DD-08002B30309D}", 4000));
        // 超過 8 秒可以再轉交
        assert!(guard_ok(&f, "::{21EC2020-3AEA-1069-A2DD-08002B30309D}", 4000 + LOOP_WINDOW_MS));
        assert!(explorer_exe().ends_with("explorer.exe"));
    }
}

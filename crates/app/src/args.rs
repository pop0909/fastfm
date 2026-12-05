//! 命令列參數。除了自己的選項，也要接受檔案總管／登錄檔傳來的路徑格式：
//!   "C:\"（被引號吃掉變成 C:"）、C:、/e,路徑、/root,路徑、/select,檔案、shell:…、::{CLSID}
use std::path::PathBuf;

/// 啟動參數（也用於自動化截圖）：
///   fastfm.exe [路徑] [--right=路徑] [--select=檔名] [--search=關鍵字]
///              [--tool=rename|dupes|space] [--autorun] [--exit-after-list] [--single]
///              [--default-fm=on|off|status]
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Args {
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
    pub select: Option<String>,
    pub search: Option<String>,
    pub tool: Option<String>,
    pub autorun: bool,
    pub exit_after_list: bool,
    pub single: bool,
    /// 不開視窗，只設定/還原預設檔案管理器
    pub default_fm: Option<String>,
    /// 提權輔助模式：執行工作檔後結束（由主程式透過 UAC 啟動）
    pub elevated_op: Option<PathBuf>,
}

pub const THIS_PC_CLSID: &str = "{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
pub const BIN_CLSID: &str = "{645FF040-5081-101B-9F08-00AA002F954E}";

/// 把各種寫法的路徑整理成 FastFM 的路徑（空路徑＝本機、BIN＝資源回收筒）
pub fn normalize_path(raw: &str) -> PathBuf {
    let mut s = raw.trim().trim_start_matches('"').to_string();
    // "C:\" 經過 Windows 命令列解析後變成 C:"
    while s.ends_with('"') {
        s.pop();
    }
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    // ::{CLSID}、shell:::{CLSID}、shell:名稱
    let clsid = lower.trim_start_matches("shell:").trim_start_matches(':');
    if s.is_empty() || matches!(s, "本機" | "此電腦" | "我的電腦") || lower == "this pc" || lower == "shell:mycomputerfolder" || clsid == THIS_PC_CLSID.to_ascii_lowercase() {
        return PathBuf::new();
    }
    if matches!(s, "資源回收筒" | "回收筒") || lower == "recycle bin" || lower == "shell:recyclebinfolder" || clsid == BIN_CLSID.to_ascii_lowercase() {
        return PathBuf::from(crate::platform::BIN_PATH);
    }
    // file:///C:/x
    if lower.starts_with("file:///") {
        let p = s[8..].replace('/', "\\");
        return PathBuf::from(percent_decode(&p));
    }
    // 只有磁碟代號
    let b = s.as_bytes();
    if b.len() == 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return PathBuf::from(format!("{}\\", s));
    }
    if let Some(u) = fastfm_core::unc::parse_unc(s) {
        return PathBuf::from(u.to_string_path());
    }
    PathBuf::from(crate::pathx::expand(s))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_args_from<I: IntoIterator<Item = String>>(it: I) -> Args {
    let mut a = Args::default();
    let mut want_job = false;
    for s in it {
        let lower = s.to_ascii_lowercase();
        if want_job {
            want_job = false;
            a.elevated_op = Some(PathBuf::from(s.trim_matches('"')));
            continue;
        }
        if s == "--elevated-op" {
            want_job = true;
        } else if let Some(v) = s.strip_prefix("--elevated-op=") {
            a.elevated_op = Some(PathBuf::from(v.trim_matches('"')));
        } else if let Some(v) = s.strip_prefix("--right=") {
            a.right = Some(normalize_path(v));
        } else if let Some(v) = s.strip_prefix("--select=") {
            a.select = Some(v.into());
        } else if let Some(v) = s.strip_prefix("--search=") {
            a.search = Some(v.into());
        } else if let Some(v) = s.strip_prefix("--tool=") {
            a.tool = Some(v.into());
        } else if let Some(v) = s.strip_prefix("--default-fm=") {
            a.default_fm = Some(v.to_ascii_lowercase());
        } else if s == "--autorun" {
            a.autorun = true;
        } else if s == "--exit-after-list" {
            a.exit_after_list = true;
        } else if s == "--single" {
            a.single = true;
        } else if s.starts_with("--") {
            // 不認得的選項：忽略
        } else if lower.starts_with("/select,") {
            // 檔案總管格式：/select,C:\dir\file → 開資料夾並選取檔案
            let p = normalize_path(&s[8..]);
            a.select = p.file_name().map(|n| n.to_string_lossy().into_owned());
            a.left = p.parent().map(|x| x.to_path_buf());
        } else if lower.starts_with("/root,") {
            a.left = Some(normalize_path(&s[6..]));
        } else if lower == "/e" || lower == "/e," || lower == "/n" || lower == "/separate" || lower == "/n," {
            // 檔案總管的視窗選項，略過
        } else if lower.starts_with("/e,") {
            a.left = Some(normalize_path(&s[3..]));
        } else {
            a.left = Some(normalize_path(&s));
        }
    }
    a
}

pub fn parse_args() -> Args {
    parse_args_from(std::env::args().skip(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(v: &[&str]) -> Args {
        parse_args_from(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn own_options() {
        let a = p(&["/tmp/x", "--right=/tmp/y", "--select=a.txt", "--single", "--default-fm=ON"]);
        assert_eq!(a.left, Some(PathBuf::from("/tmp/x")));
        assert_eq!(a.right, Some(PathBuf::from("/tmp/y")));
        assert_eq!(a.select.as_deref(), Some("a.txt"));
        assert!(a.single);
        assert_eq!(a.default_fm.as_deref(), Some("on"));
        assert_eq!(p(&[]), Args::default());
        assert!(p(&["--unknown"]).left.is_none());
        let e = p(&["--elevated-op", "C:\\Temp\\fastfm-elev-1.json"]);
        assert_eq!(e.elevated_op, Some(PathBuf::from("C:\\Temp\\fastfm-elev-1.json")));
        assert!(e.left.is_none(), "工作檔路徑不能被當成要開的資料夾");
        assert_eq!(p(&["--elevated-op=\"/tmp/a.json\""]).elevated_op, Some(PathBuf::from("/tmp/a.json")));
    }

    #[test]
    fn explorer_style_paths() {
        // "%1" 遇到磁碟根目錄：C:\" → C:"
        assert_eq!(p(&["C:\""]).left, Some(PathBuf::from("C:\\")));
        assert_eq!(p(&["D:"]).left, Some(PathBuf::from("D:\\")));
        assert_eq!(p(&["\"C:\\Users\\USER\""]).left, Some(PathBuf::from("C:\\Users\\USER")));
        assert_eq!(p(&["C:\\Program Files\\x"]).left, Some(PathBuf::from("C:\\Program Files\\x")));
        assert_eq!(p(&["/e,", "C:\\x"]).left, Some(PathBuf::from("C:\\x")));
        assert_eq!(p(&["/e,C:\\y"]).left, Some(PathBuf::from("C:\\y")));
        assert_eq!(p(&["/root,C:\\z"]).left, Some(PathBuf::from("C:\\z")));
        let s = p(&["/select,/tmp/dir/file.txt"]);
        assert_eq!(s.left, Some(PathBuf::from("/tmp/dir")));
        assert_eq!(s.select.as_deref(), Some("file.txt"));
        // 本機、資源回收筒
        assert_eq!(p(&["::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"]).left, Some(PathBuf::new()));
        assert_eq!(p(&["shell:MyComputerFolder"]).left, Some(PathBuf::new()));
        assert_eq!(p(&["shell:RecycleBinFolder"]).left, Some(PathBuf::from(crate::platform::BIN_PATH)));
        assert_eq!(p(&["::{645ff040-5081-101b-9f08-00aa002f954e}"]).left, Some(PathBuf::from(crate::platform::BIN_PATH)));
        // UNC 與 file://
        assert_eq!(p(&["//nas/share/a"]).left, Some(PathBuf::from(r"\\nas\share\a")));
        assert_eq!(p(&["file:///C:/My%20Docs"]).left, Some(PathBuf::from(r"C:\My Docs")));
    }
}

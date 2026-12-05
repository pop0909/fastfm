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
    /// FastFM 開不了的特殊位置（控制台、手機、媒體櫃…）：轉交檔案總管
    pub handoff: Option<String>,
    /// 要顯示在狀態列的說明（例如找不到路徑，改開上層）
    pub note: Option<String>,
    /// `--new-process`：不交給已開著的 FastFM
    pub new_process: bool,
}

impl Args {
    /// 一般的「開資料夾」啟動（可以交給已開著的 FastFM）
    pub fn forwardable(&self) -> bool {
        !self.new_process && self.default_fm.is_none() && self.elevated_op.is_none() && self.search.is_none() && self.tool.is_none() && !self.autorun && !self.exit_after_list && self.right.is_none()
    }
}

/// 命令列的位置分類
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Path(PathBuf),
    /// 不是檔案系統路徑的 Shell 位置（::{CLSID}、shell:ControlPanelFolder…）
    Shell(String),
}

pub const THIS_PC_CLSID: &str = "{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
pub const BIN_CLSID: &str = "{645FF040-5081-101B-9F08-00AA002F954E}";

/// 把各種寫法的路徑整理成 FastFM 的路徑（空路徑＝本機、BIN＝資源回收筒）
pub fn normalize_path(raw: &str) -> PathBuf {
    match classify(raw) {
        Target::Path(p) => p,
        Target::Shell(s) => PathBuf::from(s),
    }
}

/// 整理路徑，並分出 FastFM 開不了、要轉交檔案總管的 Shell 位置
pub fn classify(raw: &str) -> Target {
    let mut s = raw.trim().trim_start_matches('"').to_string();
    // "C:\" 經過 Windows 命令列解析後變成 C:"
    while s.ends_with('"') {
        s.pop();
    }
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    // ::{CLSID}、shell:::{CLSID}、shell:名稱
    let clsid = lower.trim_start_matches("shell:").trim_start_matches(':');
    let p = |x: PathBuf| Target::Path(x);
    // 「本機」底下的磁碟：::{20D04FE0-…}\C:\
    let pc_prefix = format!("::{}\\", THIS_PC_CLSID.to_ascii_lowercase());
    if lower.starts_with(&pc_prefix) && s.len() > pc_prefix.len() {
        return classify(&s[pc_prefix.len()..]);
    }
    if s.is_empty() || matches!(s, "本機" | "此電腦" | "我的電腦") || lower == "this pc" || lower == "shell:mycomputerfolder" || clsid == THIS_PC_CLSID.to_ascii_lowercase() {
        return p(PathBuf::new());
    }
    if matches!(s, "資源回收筒" | "回收筒") || lower == "recycle bin" || lower == "shell:recyclebinfolder" || clsid == BIN_CLSID.to_ascii_lowercase() {
        return p(PathBuf::from(crate::platform::BIN_PATH));
    }
    // file:///C:/x、file://localhost/C:/x
    if let Some(rest) = lower.strip_prefix("file://localhost/").map(|_| &s[17..]).or_else(|| lower.strip_prefix("file:///").map(|_| &s[8..])) {
        return p(PathBuf::from(percent_decode(&rest.replace('/', "\\"))));
    }
    // file://server/share → UNC
    if lower.starts_with("file://") {
        return classify(&format!("\\\\{}", percent_decode(&s[7..]).replace('/', "\\")));
    }
    // 只有磁碟代號
    let b = s.as_bytes();
    if b.len() == 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return p(PathBuf::from(format!("{}\\", s)));
    }
    // 裝置路徑（MTP 手機 \\?\usb#…）不是一般資料夾
    if (lower.starts_with("\\\\?\\") || lower.starts_with("\\\\.\\")) && !lower.starts_with("\\\\?\\unc\\") && !(b.len() >= 7 && b[5] == b':') {
        return Target::Shell(s.to_string());
    }
    if let Some(u) = fastfm_core::unc::parse_unc(s) {
        return p(PathBuf::from(u.to_string_path()));
    }
    // shell:名稱、::{CLSID}：先用已知資料夾展開，再問 Shell 有沒有對應的實體路徑，都沒有就交給檔案總管
    let is_shell = lower.starts_with("shell:") || lower.starts_with("::");
    if is_shell {
        let e = crate::pathx::expand(s);
        if !e.to_ascii_lowercase().starts_with("shell:") && !e.starts_with("::") {
            return p(PathBuf::from(e));
        }
        return match crate::platform::shell_fs_path(s) {
            Some(fs) => p(fs),
            None => Target::Shell(s.to_string()),
        };
    }
    p(PathBuf::from(crate::pathx::expand(s)))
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
    let mut want_select = false;
    // 一般位置參數：(原字串, 是否 /select)
    let mut pos: Vec<(String, bool)> = vec![];
    for s in it {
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
        } else if s == "--new-process" {
            a.new_process = true;
        } else if s.starts_with("--") {
            // 不認得的選項：忽略
        } else {
            // 檔案總管的開關可以用逗號串起來：/n,/e,/select,C:\x
            let mut rest = s.as_str();
            let mut sel = want_select;
            loop {
                let l = rest.to_ascii_lowercase();
                let sw = ["/n,", "/e,", "/separate,", "/root,"].iter().find(|p| l.starts_with(*p));
                if let Some(p) = sw {
                    rest = &rest[p.len()..];
                } else if l.starts_with("/select,") {
                    rest = &rest[8..];
                    sel = true;
                } else if matches!(l.as_str(), "/n" | "/e" | "/separate" | "/root") {
                    rest = "";
                } else if l == "/select" {
                    rest = "";
                    sel = true;
                } else {
                    break;
                }
            }
            let rest = rest.trim();
            if rest.is_empty() || rest == "\"" {
                // 「/select,」後面的路徑在下一個參數（/select, "C:\a b\x.txt"）
                want_select = sel;
                continue;
            }
            want_select = false;
            pos.push((rest.to_string(), sel));
        }
    }
    if let Some((raw, sel)) = pick_positional(&pos) {
        match classify(&raw) {
            Target::Shell(sh) => a.handoff = Some(sh),
            Target::Path(p) if sel => {
                a.select = p.file_name().map(|n| n.to_string_lossy().into_owned());
                a.left = p.parent().map(|x| x.to_path_buf());
            }
            Target::Path(p) => a.left = Some(p),
        }
    }
    a
}

/// 多個位置參數：通常只有一個；沒加引號的含空白路徑會被拆開，第一段不存在但合起來存在時用合起來的
fn pick_positional(pos: &[(String, bool)]) -> Option<(String, bool)> {
    let (first, sel) = pos.first()?.clone();
    if pos.len() > 1 {
        let joined = pos.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>().join(" ");
        if let Target::Path(j) = classify(&joined) {
            let first_ok = matches!(classify(&first), Target::Path(f) if f.exists());
            if !first_ok && j.exists() {
                return Some((joined, sel));
            }
        }
    }
    Some((first, sel))
}

/// 開檔案就改成開所在資料夾並選取；路徑不存在就開最近存在的上層（網路路徑不檢查，避免卡住）
pub fn resolve_open(a: &mut Args) {
    let p = match &a.left {
        Some(p) => p.clone(),
        None => return,
    };
    let ps = p.to_string_lossy().to_string();
    if ps.is_empty() || ps == crate::platform::BIN_PATH || ps.starts_with("\\\\") || ps.starts_with("//") {
        return;
    }
    if p.is_dir() {
        return;
    }
    if p.is_file() {
        if a.select.is_none() {
            a.select = p.file_name().map(|n| n.to_string_lossy().into_owned());
        }
        a.left = p.parent().map(|x| x.to_path_buf());
        return;
    }
    let up = p.ancestors().skip(1).find(|x| !x.as_os_str().is_empty() && x.is_dir()).map(|x| x.to_path_buf());
    a.note = Some(match &up {
        Some(u) => format!("找不到「{}」，改開最近的上層資料夾 {}", p.display(), u.display()),
        None => format!("找不到「{}」，改開本機", p.display()),
    });
    a.select = None;
    a.left = Some(up.unwrap_or_default());
}

pub fn parse_args() -> Args {
    let mut a = parse_args_from(std::env::args().skip(1));
    resolve_open(&mut a);
    a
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

    #[test]
    fn select_variants() {
        // /select, 後面有空白：路徑在下一個參數
        let s = p(&["/select,", "/tmp/a b/file.txt"]);
        assert_eq!(s.left, Some(PathBuf::from("/tmp/a b")));
        assert_eq!(s.select.as_deref(), Some("file.txt"));
        // 開關串在一起
        let s = p(&["/n,/e,/select,/tmp/d/x.txt"]);
        assert_eq!(s.left, Some(PathBuf::from("/tmp/d")));
        assert_eq!(s.select.as_deref(), Some("x.txt"));
        let s = p(&["/select", "/tmp/d/y.txt"]);
        assert_eq!(s.select.as_deref(), Some("y.txt"));
        // /n 單獨：沒有路徑
        let n = p(&["/n"]);
        assert!(n.left.is_none() && n.handoff.is_none());
        let e = p(&["/e,"]);
        assert!(e.left.is_none());
        // /root,本機 CLSID
        assert_eq!(p(&["/root,::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"]).left, Some(PathBuf::new()));
        assert_eq!(p(&["/e,::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"]).left, Some(PathBuf::new()));
    }

    #[test]
    fn special_locations_go_to_explorer() {
        // 控制台、網路、媒體櫃、手機（裝置路徑）、未知 shell: 名稱 → 轉交（非 Windows 測試環境沒有 Shell 可問）
        for x in [
            "::{21EC2020-3AEA-1069-A2DD-08002B30309D}",
            "shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}",
            "shell:ControlPanelFolder",
            "shell:NetworkPlacesFolder",
            "::{031E4825-7B94-4dc3-B131-E946B44C8DD5}",
            r"\\?\usb#vid_05ac&pid_12a8#abc#{6ac27878-a6fa-4155-ba85-f98f491d4f33}",
        ] {
            let a = p(&[x]);
            assert_eq!(a.handoff.as_deref(), Some(x), "{}", x);
            assert!(a.left.is_none());
            assert!(a.forwardable());
        }
        // 本機底下的磁碟
        assert_eq!(p(&[r"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}\C:\"]).left, Some(PathBuf::from("C:\\")));
        // 已知 shell: 名稱留在 FastFM
        assert!(p(&["shell:Downloads"]).handoff.is_none());
        assert!(p(&["shell:Downloads"]).left.is_some());
        // \\?\C:\ 長路徑寫法不是裝置
        assert!(p(&[r"\\?\C:\x"]).handoff.is_none());
    }

    #[test]
    fn uri_quotes_unc() {
        assert_eq!(p(&["file://localhost/C:/a%20b"]).left, Some(PathBuf::from(r"C:\a b")));
        assert_eq!(p(&["file://nas/share/%E5%90%B3"]).left, Some(PathBuf::from(r"\\nas\share\吳")));
        assert_eq!(p(&["\"D:\\a b\\\""]).left, Some(PathBuf::from("D:\\a b\\")));
        assert_eq!(p(&[r"\\?\UNC\nas\share"]).left, Some(PathBuf::from(r"\\nas\share")));
        assert_eq!(p(&[r"\\server"]).left, Some(PathBuf::from(r"\\server")));
        let a = p(&["--new-process", "/tmp"]);
        assert!(!a.forwardable());
        assert!(!p(&["--search=x"]).forwardable());
        assert!(p(&[]).forwardable());
    }

    #[test]
    fn unquoted_spaces_and_missing_paths() {
        let d = tempfile::tempdir().unwrap();
        let sp = d.path().join("a b");
        std::fs::create_dir(&sp).unwrap();
        std::fs::write(sp.join("f.txt"), b"x").unwrap();
        let first = format!("{}/a", d.path().display());
        assert_eq!(p(&[&first, "b"]).left, Some(PathBuf::from(format!("{} b", first))));
        // 檔案 → 開所在資料夾並選取
        let mut a = p(&[&sp.join("f.txt").display().to_string()]);
        resolve_open(&mut a);
        assert_eq!(a.left.as_deref(), Some(sp.as_path()));
        assert_eq!(a.select.as_deref(), Some("f.txt"));
        // 不存在 → 最近的上層
        let mut a = p(&[&sp.join("nope").join("deeper").display().to_string()]);
        resolve_open(&mut a);
        assert_eq!(a.left.as_deref(), Some(sp.as_path()));
        assert!(a.note.as_deref().unwrap().contains("找不到"));
        // 資料夾、本機、網路路徑不動
        let mut a = p(&[&sp.display().to_string()]);
        resolve_open(&mut a);
        assert_eq!(a.left.as_deref(), Some(sp.as_path()));
        assert!(a.note.is_none());
        let mut a = p(&[r"\\offline-server\share\x"]);
        resolve_open(&mut a);
        assert_eq!(a.left, Some(PathBuf::from(r"\\offline-server\share\x")));
    }

}

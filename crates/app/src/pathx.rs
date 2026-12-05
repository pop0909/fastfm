//! 網址列：環境變數（%USERPROFILE%）、shell:downloads 之類的展開，以及子資料夾自動完成。
use std::path::{Path, PathBuf};

/// shell: 名稱 → 已知資料夾或環境變數
fn shell_folder(name: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let n = name.to_ascii_lowercase().replace(' ', "");
    let known = match n.as_str() {
        "downloads" => Some("downloads"),
        "desktop" => Some("desktop"),
        "documents" | "personal" | "mydocuments" => Some("documents"),
        "pictures" | "mypictures" => Some("pictures"),
        "videos" | "myvideo" => Some("videos"),
        "music" | "mymusic" => Some("music"),
        _ => None,
    };
    if let Some(k) = known {
        return crate::platform::known_folder(k).map(|p| p.display().to_string());
    }
    let var = match n.as_str() {
        "profile" | "userprofile" => "USERPROFILE",
        "appdata" => "APPDATA",
        "localappdata" => "LOCALAPPDATA",
        "programfiles" => "ProgramFiles",
        "programfilesx86" => "ProgramFiles(x86)",
        "windows" => "WINDIR",
        "temp" => "TEMP",
        _ => return None,
    };
    env(var)
}

/// 展開 %VAR%、shell:xxx、開頭的 ~。未知的變數保留原樣。
pub fn expand_with(input: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let s = input.trim().trim_matches('"');
    // shell:name\rest
    if s.len() > 6 && s[..6].eq_ignore_ascii_case("shell:") {
        let rest = &s[6..];
        let (name, tail) = match rest.find(['\\', '/']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        if let Some(base) = shell_folder(name, env) {
            return format!("{}{}", base, tail);
        }
        return s.to_string();
    }
    let s = if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
        match env("USERPROFILE").or_else(|| env("HOME")) {
            Some(h) => format!("{}{}", h, &s[1..]),
            None => s.to_string(),
        }
    } else {
        s.to_string()
    };
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 => {
                let var = &after[..j];
                match env(var) {
                    Some(v) => out.push_str(&v),
                    None => {
                        out.push('%');
                        out.push_str(var);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn expand(input: &str) -> String {
    expand_with(input, &|k| {
        std::env::var(k).ok().or_else(|| {
            // Windows 環境變數不分大小寫；其他平台補上 USERPROFILE → HOME
            if k.eq_ignore_ascii_case("USERPROFILE") {
                std::env::var("HOME").ok()
            } else {
                None
            }
        })
    })
}

/// 把輸入拆成（要列出的資料夾, 名稱前綴）
pub fn split_for_complete(expanded: &str) -> Option<(PathBuf, String)> {
    if expanded.is_empty() {
        return None;
    }
    if expanded.ends_with(['\\', '/']) {
        return Some((PathBuf::from(expanded), String::new()));
    }
    let p = Path::new(expanded);
    let parent = p.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    Some((parent.to_path_buf(), p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
}

/// 列出 dir 中名稱以 prefix 開頭（不分大小寫）的子資料夾，最多 max 個。
pub fn complete_in(subdirs: &[String], prefix: &str, max: usize) -> Vec<String> {
    let pl = prefix.to_lowercase();
    let mut v: Vec<String> = subdirs.iter().filter(|n| n.to_lowercase().starts_with(&pl)).cloned().collect();
    v.sort_by(|a, b| fastfm_core::util::natural_cmp(a, b));
    v.truncate(max);
    v
}

pub fn list_subdirs(dir: &Path) -> Vec<String> {
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten().take(20_000) {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) || e.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                v.push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    fn env(k: &str) -> Option<String> {
        match k {
            "USERPROFILE" => Some(r"C:\Users\USER".into()),
            "APPDATA" => Some(r"C:\Users\USER\AppData\Roaming".into()),
            _ => None,
        }
    }
    #[test]
    fn expands() {
        assert_eq!(expand_with(r"%USERPROFILE%\Desktop", &env), r"C:\Users\USER\Desktop");
        assert_eq!(expand_with(r"%appdata_x%\a", &env), r"%appdata_x%\a");
        assert_eq!(expand_with(r"shell:appdata\fastfm", &env), r"C:\Users\USER\AppData\Roaming\fastfm");
        assert_eq!(expand_with(r"shell:profile", &env), r"C:\Users\USER");
        assert_eq!(expand_with(r"~\Music", &env), r"C:\Users\USER\Music");
        assert_eq!(expand_with("\"C:\\x\"", &env), r"C:\x");
        assert_eq!(expand_with("100% done", &env), "100% done");
        assert!(expand_with("shell:downloads", &env).to_lowercase().contains("downloads"));
        assert_eq!(complete_in(&["Docs".into(), "desktop".into(), "Data".into(), "x".into()], "d", 10), vec!["Data", "desktop", "Docs"]);
        assert_eq!(complete_in(&["Docs".into(), "desktop".into()], "DE", 10), vec!["desktop"]);
        assert_eq!(split_for_complete("/tmp/ab"), Some((PathBuf::from("/tmp"), "ab".into())));
        assert_eq!(split_for_complete("/tmp/"), Some((PathBuf::from("/tmp/"), "".into())));
    }
}

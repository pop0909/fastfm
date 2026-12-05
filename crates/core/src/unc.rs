//! UNC 網路路徑（\\server\share\資料夾）解析。以字串處理，Linux 上也能測試。

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unc {
    pub server: String,
    pub share: Option<String>,
    pub rest: Vec<String>,
}

impl Unc {
    /// 標準寫法：\\server\share\a\b
    pub fn to_string_path(&self) -> String {
        let mut s = format!(r"\\{}", self.server);
        if let Some(sh) = &self.share {
            s.push('\\');
            s.push_str(sh);
            for r in &self.rest {
                s.push('\\');
                s.push_str(r);
            }
        }
        s
    }
    /// 只有伺服器名稱（要列出分享資料夾）
    pub fn is_server_only(&self) -> bool {
        self.share.is_none()
    }
    /// 上一層：\\s\share\a → \\s\share；\\s\share → \\s；\\s → None（回到「本機」）
    pub fn parent(&self) -> Option<Unc> {
        if !self.rest.is_empty() {
            let mut u = self.clone();
            u.rest.pop();
            return Some(u);
        }
        if self.share.is_some() {
            return Some(Unc { server: self.server.clone(), share: None, rest: vec![] });
        }
        None
    }
}

/// 解析 \\server\share\…、//server/share/…、\\?\UNC\server\share\…、file://server/share。
/// 不是 UNC（本機磁碟、裝置路徑 \\?\C:\、\\.\）時回 None。
pub fn parse_unc(s: &str) -> Option<Unc> {
    let s = s.trim().trim_matches('"');
    let body = if let Some(r) = strip_ci(s, r"\\?\UNC\") {
        r
    } else if let Some(r) = strip_ci(s, "file://") {
        if r.starts_with('/') {
            return None; // file:///C:/ 是本機
        }
        r
    } else if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") || s.starts_with("//?/") || s.starts_with("//./") {
        return None;
    } else if let Some(r) = s.strip_prefix(r"\\").or_else(|| s.strip_prefix("//")) {
        r
    } else {
        return None;
    };
    let parts: Vec<&str> = body.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    let server = *parts.first()?;
    if server.contains(':') || server == "." || server == "?" {
        return None;
    }
    let share = parts.get(1).map(|s| s.to_string());
    let rest = parts.iter().skip(2).filter(|p| **p != ".").map(|s| s.to_string()).fold(Vec::new(), |mut v: Vec<String>, p| {
        if p == ".." {
            v.pop();
        } else {
            v.push(p);
        }
        v
    });
    Some(Unc { server: server.to_string(), share, rest })
}

fn strip_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_unc_forms() {
        let u = parse_unc(r"\\nas\公用\影片\2026").unwrap();
        assert_eq!(u.server, "nas");
        assert_eq!(u.share.as_deref(), Some("公用"));
        assert_eq!(u.rest, vec!["影片", "2026"]);
        assert_eq!(u.to_string_path(), r"\\nas\公用\影片\2026");
        assert_eq!(parse_unc("//nas/share/a/").unwrap().to_string_path(), r"\\nas\share\a");
        assert_eq!(parse_unc(r"\\?\UNC\srv\s\x").unwrap().to_string_path(), r"\\srv\s\x");
        assert_eq!(parse_unc("file://srv/s/x").unwrap().to_string_path(), r"\\srv\s\x");
        assert_eq!(parse_unc("\"\\\\srv\\s\"").unwrap().to_string_path(), r"\\srv\s");
        assert_eq!(parse_unc(r"\\srv\s\a\..\b\.").unwrap().rest, vec!["b"]);
        let s = parse_unc(r"\\192.168.1.10").unwrap();
        assert!(s.is_server_only());
        assert_eq!(s.to_string_path(), r"\\192.168.1.10");
        assert!(parse_unc(r"\\srv\\").unwrap().is_server_only());
    }
    #[test]
    fn rejects_non_unc() {
        for s in [r"C:\Users", r"\\?\C:\x", r"\\.\PhysicalDrive0", "file:///C:/x", r"\\", "", "/home/x", r"\x"] {
            assert!(parse_unc(s).is_none(), "{}", s);
        }
    }
    #[test]
    fn parents() {
        let u = parse_unc(r"\\srv\s\a\b").unwrap();
        let p1 = u.parent().unwrap();
        assert_eq!(p1.to_string_path(), r"\\srv\s\a");
        let p2 = p1.parent().unwrap().parent().unwrap();
        assert_eq!(p2.to_string_path(), r"\\srv");
        assert!(p2.parent().is_none());
    }
}

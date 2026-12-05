//! 設成預設檔案管理器：只寫 HKCU（不需系統管理員），先備份原值，可完整還原。
//!
//! 寫入（都在 HKEY_CURRENT_USER 底下）：
//! - Software\Classes\Directory\shell  預設值＝fastfm（資料夾按兩下改用 FastFM）
//! - Software\Classes\Directory\shell\fastfm\command  "exe" "%1"
//! - Software\Classes\Drive\shell…  同上（磁碟機）
//! - Software\Classes\CLSID\{52205fd8-…}\shell\opennewwindow\command  "exe"、DelegateExecute＝""（Win+E）
use serde_like::*;
use std::path::Path;

/// 登錄檔存取（鍵都是相對於 HKCU 的路徑；值名稱空字串＝預設值）
pub trait Registry {
    fn get(&self, key: &str, name: &str) -> Option<String>;
    fn set(&mut self, key: &str, name: &str, val: &str) -> Result<(), String>;
    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String>;
    fn key_exists(&self, key: &str) -> bool;
    /// 鍵底下沒有任何值與子鍵
    fn key_is_empty(&self, key: &str) -> bool;
    /// 刪除空的鍵（不遞迴）
    fn delete_key(&mut self, key: &str) -> Result<(), String>;
}

pub const VERB: &str = "fastfm";
pub const WIN_E_CLSID: &str = "{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";

/// 一筆寫入
#[derive(Clone, Debug, PartialEq)]
pub struct Write {
    pub key: String,
    pub name: String,
    pub value: String,
}

fn w(key: &str, name: &str, value: &str) -> Write {
    Write { key: key.into(), name: name.into(), value: value.into() }
}

/// 要寫入的值
pub fn plan(exe: &Path) -> Vec<Write> {
    let exe = exe.display().to_string();
    let open = format!("\"{}\" \"%1\"", exe);
    let mut v = vec![];
    for cls in ["Directory", "Drive"] {
        let base = format!(r"Software\Classes\{}\shell", cls);
        v.push(w(&base, "", VERB));
        v.push(w(&format!(r"{}\{}", base, VERB), "", "用 FastFM 開啟"));
        v.push(w(&format!(r"{}\{}\command", base, VERB), "", &open));
    }
    let k = format!(r"Software\Classes\CLSID\{}\shell\opennewwindow\command", WIN_E_CLSID);
    v.push(w(&k, "", &format!("\"{}\"", exe)));
    v.push(w(&k, "DelegateExecute", ""));
    v
}

/// 備份：每個值的原內容（None＝原本沒有），以及這次新建的鍵
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Backup {
    pub values: Vec<(String, String, Option<String>)>,
    pub created_keys: Vec<String>,
}

/// 所有祖先鍵（由淺到深），例如 a\b\c → [a, a\b, a\b\c]
fn key_chain(key: &str) -> Vec<String> {
    let parts: Vec<&str> = key.split('\\').collect();
    (1..=parts.len()).map(|n| parts[..n].join("\\")).collect()
}

/// 開啟：先備份（已有備份檔就沿用舊的，避免重複開啟時把 FastFM 的值當成原值），再寫入
pub fn enable(reg: &mut dyn Registry, exe: &Path, backup_file: &Path) -> Result<Backup, String> {
    let writes = plan(exe);
    let backup = match load_backup(backup_file) {
        Some(b) => b,
        None => {
            let mut b = Backup::default();
            for wr in &writes {
                if !b.values.iter().any(|(k, n, _)| k == &wr.key && n == &wr.name) {
                    b.values.push((wr.key.clone(), wr.name.clone(), reg.get(&wr.key, &wr.name)));
                }
                for k in key_chain(&wr.key) {
                    if !reg.key_exists(&k) && !b.created_keys.contains(&k) {
                        b.created_keys.push(k);
                    }
                }
            }
            save_backup(backup_file, &b)?;
            b
        }
    };
    for wr in &writes {
        reg.set(&wr.key, &wr.name, &wr.value)?;
    }
    Ok(backup)
}

/// 還原成檔案總管：把值改回備份、刪掉當初新建且現在是空的鍵，最後刪除備份檔
pub fn disable(reg: &mut dyn Registry, backup_file: &Path) -> Result<(), String> {
    let b = load_backup(backup_file).ok_or("找不到備份檔，無法還原（可能從未開啟過）")?;
    for (k, n, old) in &b.values {
        match old {
            Some(v) => reg.set(k, n, v)?,
            None => {
                if reg.get(k, n).is_some() {
                    reg.delete_value(k, n)?;
                }
            }
        }
    }
    // 由深到淺刪除新建的鍵，只刪空的（其他程式之後加的內容不動）
    let mut keys = b.created_keys.clone();
    keys.sort_by_key(|k| std::cmp::Reverse(k.matches('\\').count()));
    for k in keys {
        if reg.key_exists(&k) && reg.key_is_empty(&k) {
            reg.delete_key(&k)?;
        }
    }
    std::fs::remove_file(backup_file).map_err(|e| e.to_string())?;
    Ok(())
}

/// 目前是否由這個 exe 接管
pub fn is_enabled(reg: &dyn Registry, exe: &Path) -> bool {
    plan(exe).iter().all(|wr| reg.get(&wr.key, &wr.name).as_deref() == Some(wr.value.as_str()))
}

// ── 備份檔（簡單的 JSON，避免 core 依賴 serde）──
mod serde_like {
    pub fn esc(s: &str) -> String {
        let mut o = String::with_capacity(s.len() + 2);
        o.push('"');
        for c in s.chars() {
            match c {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                '\n' => o.push_str("\\n"),
                c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                c => o.push(c),
            }
        }
        o.push('"');
        o
    }
    /// 解析一個 JSON 字串字面值，回傳 (內容, 剩餘)
    pub fn parse_str(s: &str) -> Option<(String, &str)> {
        let s = s.trim_start();
        let mut it = s.strip_prefix('"')?.char_indices();
        let body = &s[1..];
        let mut out = String::new();
        while let Some((i, c)) = it.next() {
            match c {
                '"' => return Some((out, &body[i + 1..])),
                '\\' => match it.next()?.1 {
                    'n' => out.push('\n'),
                    'u' => {
                        let h: String = (0..4).filter_map(|_| it.next().map(|x| x.1)).collect();
                        out.push(char::from_u32(u32::from_str_radix(&h, 16).ok()?)?);
                    }
                    c => out.push(c),
                },
                c => out.push(c),
            }
        }
        None
    }
}

pub fn backup_to_json(b: &Backup) -> String {
    let mut s = String::from("{\n  \"values\": [\n");
    for (i, (k, n, v)) in b.values.iter().enumerate() {
        s.push_str(&format!(
            "    [{}, {}, {}]{}\n",
            esc(k),
            esc(n),
            v.as_ref().map(|x| esc(x)).unwrap_or_else(|| "null".into()),
            if i + 1 < b.values.len() { "," } else { "" }
        ));
    }
    s.push_str("  ],\n  \"created_keys\": [");
    s.push_str(&b.created_keys.iter().map(|k| esc(k)).collect::<Vec<_>>().join(", "));
    s.push_str("]\n}\n");
    s
}

pub fn backup_from_json(s: &str) -> Option<Backup> {
    let mut b = Backup::default();
    let vi = s.find("\"values\"")?;
    let ci = s.find("\"created_keys\"")?;
    let mut rest = &s[vi + 8..ci];
    rest = &rest[rest.find('[')? + 1..];
    loop {
        rest = rest.trim_start().trim_start_matches(',').trim_start();
        if !rest.starts_with('[') {
            break;
        }
        rest = &rest[1..];
        let (k, r) = parse_str(rest)?;
        let r = r.trim_start().strip_prefix(',')?;
        let (n, r) = parse_str(r)?;
        let r = r.trim_start().strip_prefix(',')?.trim_start();
        let (v, r) = if let Some(r) = r.strip_prefix("null") { (None, r) } else { parse_str(r).map(|(v, r)| (Some(v), r))? };
        rest = r.trim_start().strip_prefix(']')?;
        b.values.push((k, n, v));
    }
    let mut rest = &s[ci + 14..];
    rest = &rest[rest.find('[')? + 1..];
    loop {
        rest = rest.trim_start().trim_start_matches(',').trim_start();
        if rest.starts_with(']') || rest.is_empty() {
            break;
        }
        let (k, r) = parse_str(rest)?;
        b.created_keys.push(k);
        rest = r;
    }
    Some(b)
}

pub fn load_backup(f: &Path) -> Option<Backup> {
    backup_from_json(&std::fs::read_to_string(f).ok()?)
}

pub fn save_backup(f: &Path, b: &Backup) -> Result<(), String> {
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(f, backup_to_json(b)).map_err(|e| e.to_string())
}

/// 記憶體中的登錄檔（測試用，也用來在非 Windows 平台跑設定畫面）
#[derive(Default, Clone, Debug)]
pub struct MemRegistry {
    /// 鍵（小寫比對）→ 值
    pub keys: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

impl MemRegistry {
    fn norm(k: &str) -> String {
        k.to_lowercase()
    }
}

impl Registry for MemRegistry {
    fn get(&self, key: &str, name: &str) -> Option<String> {
        self.keys.get(&Self::norm(key))?.get(&name.to_lowercase()).cloned()
    }
    fn set(&mut self, key: &str, name: &str, val: &str) -> Result<(), String> {
        for k in key_chain(key) {
            self.keys.entry(Self::norm(&k)).or_default();
        }
        self.keys.entry(Self::norm(key)).or_default().insert(name.to_lowercase(), val.to_string());
        Ok(())
    }
    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String> {
        self.keys.get_mut(&Self::norm(key)).ok_or("沒有這個鍵")?.remove(&name.to_lowercase());
        Ok(())
    }
    fn key_exists(&self, key: &str) -> bool {
        self.keys.contains_key(&Self::norm(key))
    }
    fn key_is_empty(&self, key: &str) -> bool {
        let k = Self::norm(key);
        let prefix = format!("{}\\", k);
        self.keys.get(&k).map(|v| v.is_empty()).unwrap_or(true) && !self.keys.keys().any(|x| x.starts_with(&prefix))
    }
    fn delete_key(&mut self, key: &str) -> Result<(), String> {
        if !self.key_is_empty(key) {
            return Err("鍵不是空的".into());
        }
        self.keys.remove(&Self::norm(key));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn exe() -> PathBuf {
        PathBuf::from(r"C:\Users\USER\Desktop\fastfm\fastfm.exe")
    }

    #[test]
    fn enable_then_disable_restores_everything() {
        let d = tempfile::tempdir().unwrap();
        let bf = d.path().join("fastfm").join("default_fm_backup.json");
        let mut reg = MemRegistry::default();
        // 使用者原本就有：Directory\shell 的預設值是 "open"，以及其他程式的子鍵
        reg.set(r"Software\Classes\Directory\shell", "", "open").unwrap();
        reg.set(r"Software\Classes\Directory\shell\cmd\command", "", "cmd.exe").unwrap();
        reg.set(r"Software\Classes\Other", "x", "1").unwrap();
        let before = reg.keys.clone();
        assert!(!is_enabled(&reg, &exe()));
        let b = enable(&mut reg, &exe(), &bf).unwrap();
        assert!(bf.exists());
        assert!(is_enabled(&reg, &exe()));
        assert_eq!(reg.get(r"Software\Classes\Directory\shell", "").as_deref(), Some("fastfm"));
        assert_eq!(
            reg.get(r"Software\Classes\Drive\shell\fastfm\command", "").as_deref(),
            Some("\"C:\\Users\\USER\\Desktop\\fastfm\\fastfm.exe\" \"%1\"")
        );
        let win_e = format!(r"Software\Classes\CLSID\{}\shell\opennewwindow\command", WIN_E_CLSID);
        assert_eq!(reg.get(&win_e, "DelegateExecute").as_deref(), Some(""));
        assert!(b.values.iter().any(|(k, n, v)| k == r"Software\Classes\Directory\shell" && n.is_empty() && v.as_deref() == Some("open")));
        assert!(b.created_keys.iter().any(|k| k == r"Software\Classes\Drive"));
        // 再開一次不覆蓋備份
        enable(&mut reg, &exe(), &bf).unwrap();
        assert_eq!(load_backup(&bf).unwrap(), b);
        disable(&mut reg, &bf).unwrap();
        assert_eq!(reg.keys, before, "還原後登錄檔應與原本完全相同");
        assert!(!bf.exists());
        assert!(disable(&mut reg, &bf).is_err());
    }

    #[test]
    fn disable_keeps_keys_other_apps_added_later() {
        let d = tempfile::tempdir().unwrap();
        let bf = d.path().join("b.json");
        let mut reg = MemRegistry::default();
        enable(&mut reg, &exe(), &bf).unwrap();
        // 開啟後其他程式在新建的 Drive\shell 底下加了東西
        reg.set(r"Software\Classes\Drive\shell\other\command", "", "x.exe").unwrap();
        disable(&mut reg, &bf).unwrap();
        assert_eq!(reg.get(r"Software\Classes\Drive\shell\other\command", "").as_deref(), Some("x.exe"));
        assert!(!reg.key_exists(r"Software\Classes\Drive\shell\fastfm"));
        assert!(!reg.key_exists(r"Software\Classes\Directory"));
        assert_eq!(reg.get(r"Software\Classes\Drive\shell", ""), None);
    }

    #[test]
    fn backup_json_roundtrip() {
        let b = Backup {
            values: vec![
                ("A\\B".into(), "".into(), Some("say \"hi\"\n".into())),
                ("C".into(), "DelegateExecute".into(), None),
                ("中文\\鍵".into(), "x".into(), Some("".into())),
            ],
            created_keys: vec!["A".into(), "A\\B".into()],
        };
        assert_eq!(backup_from_json(&backup_to_json(&b)).unwrap(), b);
        let e = Backup::default();
        assert_eq!(backup_from_json(&backup_to_json(&e)).unwrap(), e);
    }
}

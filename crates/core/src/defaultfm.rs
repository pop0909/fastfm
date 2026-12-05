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

/// 目前登錄檔裡 FastFM 指向哪個 exe（不管是不是這一個）
pub fn registered_exe(reg: &dyn Registry) -> Option<std::path::PathBuf> {
    for cls in ["Directory", "Drive"] {
        if let Some(cmd) = reg.get(&format!(r"Software\Classes\{}\shell\{}\command", cls, VERB), "") {
            if let Some(p) = first_quoted(&cmd) {
                return Some(p.into());
            }
        }
    }
    let k = format!(r"Software\Classes\CLSID\{}\shell\opennewwindow\command", WIN_E_CLSID);
    reg.get(&k, "").and_then(|c| first_quoted(&c)).filter(|p| p.to_lowercase().contains("fastfm")).map(Into::into)
}

/// `"C:\x y\a.exe" "%1"` → `C:\x y\a.exe`；沒引號就取第一段
fn first_quoted(cmd: &str) -> Option<String> {
    let c = cmd.trim();
    let p = if let Some(r) = c.strip_prefix('"') { r.split('"').next()? } else { c.split_whitespace().next()? };
    (!p.is_empty()).then(|| p.to_string())
}

/// 是否有任何 FastFM 的接管痕跡（任何路徑）
pub fn any_registration(reg: &dyn Registry) -> bool {
    registered_exe(reg).is_some() || ["Directory", "Drive"].iter().any(|c| reg.get(&format!(r"Software\Classes\{}\shell", c), "").as_deref() == Some(VERB))
}

fn ci_eq(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// 登錄檔指向別的 exe 時回傳那個路徑（用來在啟動時提醒）
pub fn registered_elsewhere(reg: &dyn Registry, exe: &Path) -> Option<std::path::PathBuf> {
    registered_exe(reg).filter(|p| !ci_eq(p, exe))
}

/// 沒有備份檔時的保底還原：只拿掉 FastFM 自己的東西（verb 鍵、指向 FastFM 的 Win+E）
pub fn disable_force(reg: &mut dyn Registry) -> Result<(), String> {
    for cls in ["Directory", "Drive"] {
        let base = format!(r"Software\Classes\{}\shell", cls);
        if reg.get(&base, "").as_deref() == Some(VERB) {
            reg.delete_value(&base, "")?;
        }
        let vk = format!(r"{}\{}", base, VERB);
        let ck = format!(r"{}\command", vk);
        for (k, n) in [(&ck, ""), (&vk, "")] {
            if reg.get(k, n).is_some() {
                reg.delete_value(k, n)?;
            }
        }
        for k in [&ck, &vk] {
            if reg.key_exists(k) && reg.key_is_empty(k) {
                reg.delete_key(k)?;
            }
        }
    }
    let k = format!(r"Software\Classes\CLSID\{}\shell\opennewwindow\command", WIN_E_CLSID);
    let ours = reg.get(&k, "").map(|c| c.to_lowercase().contains("fastfm")).unwrap_or(false);
    if ours {
        for n in ["", "DelegateExecute"] {
            if reg.get(&k, n).is_some() {
                reg.delete_value(&k, n)?;
            }
        }
        // 由深到淺刪掉變空的鍵（HKCU 原本通常沒有這個 CLSID）
        for key in key_chain(&k).into_iter().rev().take(4) {
            if reg.key_exists(&key) && reg.key_is_empty(&key) {
                reg.delete_key(&key)?;
            }
        }
    }
    Ok(())
}

/// 還原：有備份就完整寫回，沒有就用保底方式拿掉 FastFM 的設定；最後再確認沒有殘留
pub fn disable_any(reg: &mut dyn Registry, backup_file: &Path) -> Result<&'static str, String> {
    let how = if load_backup(backup_file).is_some() {
        disable(reg, backup_file)?;
        "backup"
    } else {
        "force"
    };
    disable_force(reg)?;
    if any_registration(reg) {
        return Err("還原後仍有 FastFM 的設定殘留".into());
    }
    Ok(how)
}

/// 不需要 FastFM 也能還原的 .reg 檔內容（雙擊匯入即可）。只動 HKEY_CURRENT_USER。
pub fn restore_reg_script(b: Option<&Backup>) -> String {
    fn q(s: &str) -> String {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }
    let hk = |k: &str| format!(r"HKEY_CURRENT_USER\{}", k);
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n; 把 FastFM 設成預設檔案管理器之前的狀態寫回去（只動目前使用者 HKCU）\r\n\r\n");
    let mut by_key: Vec<(String, Vec<(String, Option<String>)>)> = vec![];
    match b {
        Some(b) => {
            for (k, n, v) in &b.values {
                match by_key.iter_mut().find(|(x, _)| x == k) {
                    Some((_, vs)) => vs.push((n.clone(), v.clone())),
                    None => by_key.push((k.clone(), vec![(n.clone(), v.clone())])),
                }
            }
        }
        None => {
            // 沒有備份：只把預設動作改回系統預設
            for cls in ["Directory", "Drive"] {
                by_key.push((format!(r"Software\Classes\{}\shell", cls), vec![(String::new(), None)]));
            }
        }
    }
    // 先刪 FastFM 的鍵，再寫回原值（寫回的鍵若被刪會自動重建）
    let mut dels: Vec<String> = ["Directory", "Drive"].iter().map(|c| format!(r"Software\Classes\{}\shell\{}", c, VERB)).collect();
    let clsid = format!(r"Software\Classes\CLSID\{}", WIN_E_CLSID);
    let win_e_created = b.map(|b| b.created_keys.iter().filter(|k| k.to_lowercase().starts_with(&clsid.to_lowercase())).min_by_key(|k| k.len()).cloned());
    match win_e_created {
        Some(Some(k)) => dels.push(k),
        Some(None) => {}
        None => dels.push(format!(r"{}\shell\opennewwindow\command", clsid)),
    }
    for k in &dels {
        out.push_str(&format!("[-{}]\r\n\r\n", hk(k)));
    }
    for (k, vs) in by_key {
        // 這個鍵整個被刪了就不用再處理「刪除值」
        let deleted = dels.iter().any(|d| k.to_lowercase() == d.to_lowercase() || k.to_lowercase().starts_with(&format!("{}\\", d.to_lowercase())));
        let lines: Vec<String> = vs
            .iter()
            .filter(|(_, v)| v.is_some() || !deleted)
            .map(|(n, v)| {
                let name = if n.is_empty() { "@".to_string() } else { q(n) };
                match v {
                    Some(v) => format!("{}={}", name, q(v)),
                    None => format!("{}=-", name),
                }
            })
            .collect();
        if lines.is_empty() {
            continue;
        }
        out.push_str(&format!("[{}]\r\n{}\r\n\r\n", hk(&k), lines.join("\r\n")));
    }
    out
}

/// .reg 檔要存成 UTF-16LE（含 BOM），中文路徑才不會亂碼
pub fn utf16le_bom(s: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFE];
    for c in s.encode_utf16() {
        v.extend(c.to_le_bytes());
    }
    v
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

    /// 迷你 .reg 匯入器（只支援我們產生的語法），用來驗證還原檔
    fn apply_reg(reg: &mut MemRegistry, text: &str) {
        let pre = "hkey_current_user\\";
        let mut cur: Option<String> = None;
        let unq = |s: &str| -> String {
            let b = s.trim().strip_prefix('"').unwrap().strip_suffix('"').unwrap();
            let mut o = String::new();
            let mut it = b.chars();
            while let Some(c) = it.next() {
                if c == '\\' {
                    o.push(it.next().unwrap());
                } else {
                    o.push(c);
                }
            }
            o
        };
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with(';') || line.starts_with("Windows Registry") {
                continue;
            }
            if let Some(k) = line.strip_prefix("[-").and_then(|l| l.strip_suffix(']')) {
                let k = k.to_lowercase();
                let k = k.strip_prefix(pre).expect("只能是 HKCU").to_string();
                let sub = format!("{}\\", k);
                reg.keys.retain(|x, _| x != &k && !x.starts_with(&sub));
                cur = None;
            } else if let Some(k) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let kl = k.to_lowercase();
                assert!(kl.starts_with(pre), "只能寫 HKCU：{}", k);
                let k = k[pre.len()..].to_string();
                for c in key_chain(&k) {
                    reg.keys.entry(c.to_lowercase()).or_default();
                }
                cur = Some(k);
            } else {
                let k = cur.clone().unwrap();
                let (n, v) = line.split_at(line.find('=').unwrap());
                let v = &v[1..];
                let n = if n == "@" { String::new() } else { unq(n) };
                if v == "-" {
                    let _ = reg.delete_value(&k, &n);
                } else {
                    reg.set(&k, &n, &unq(v)).unwrap();
                }
            }
        }
    }

    #[test]
    fn reg_script_restores_without_fastfm() {
        let d = tempfile::tempdir().unwrap();
        let bf = d.path().join("b.json");
        let mut reg = MemRegistry::default();
        reg.set(r"Software\Classes\Directory\shell", "", "open").unwrap();
        reg.set(r"Software\Classes\Directory\shell\cmd\command", "", "cmd.exe \"%V\"").unwrap();
        reg.set(r"Software\Classes\Other", "x", "1").unwrap();
        let before = reg.keys.clone();
        let b = enable(&mut reg, &PathBuf::from(r"C:\Users\USER\Desktop\吳 工具\fastfm.exe"), &bf).unwrap();
        let script = restore_reg_script(Some(&b));
        assert!(!script.to_lowercase().contains("hkey_local_machine"));
        let mut r2 = reg.clone();
        apply_reg(&mut r2, &script);
        // 我們新建的父鍵（Drive、CLSID）可能留下空鍵，其他內容要完全相同
        let strip = |m: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>| -> Vec<(String, std::collections::BTreeMap<String, String>)> {
            m.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        assert_eq!(strip(&r2.keys), strip(&before));
        assert!(!any_registration(&r2));
        assert!(!r2.key_exists(r"Software\Classes\Directory\shell\fastfm"));
        // 沒有備份的版本也能把 FastFM 拿掉
        let mut r3 = reg.clone();
        apply_reg(&mut r3, &restore_reg_script(None));
        assert!(!any_registration(&r3));
        assert_eq!(r3.get(r"Software\Classes\Directory\shell\cmd\command", "").as_deref(), Some("cmd.exe \"%V\""));
        let bytes = utf16le_bom("A吳");
        assert_eq!(bytes, vec![0xFF, 0xFE, 0x41, 0x00, 0x33, 0x54]);
    }

    #[test]
    fn registered_exe_and_force_restore() {
        let d = tempfile::tempdir().unwrap();
        let bf = d.path().join("b.json");
        let mut reg = MemRegistry::default();
        assert_eq!(registered_exe(&reg), None);
        reg.set(r"Software\Classes\Directory\shell\cmd\command", "", "cmd.exe").unwrap();
        let before = reg.keys.clone();
        enable(&mut reg, &exe(), &bf).unwrap();
        assert_eq!(registered_exe(&reg), Some(exe()));
        assert_eq!(registered_elsewhere(&reg, &PathBuf::from(r"c:\users\user\desktop\FASTFM\fastfm.exe")), None, "大小寫不同視為同一個");
        assert_eq!(registered_elsewhere(&reg, &PathBuf::from(r"D:\other\fastfm.exe")), Some(exe()));
        // 備份檔被刪掉了：一鍵還原仍要成功（保底模式）
        std::fs::remove_file(&bf).unwrap();
        assert_eq!(disable_any(&mut reg, &bf).unwrap(), "force");
        assert!(!any_registration(&reg));
        assert_eq!(reg.get(r"Software\Classes\Directory\shell\cmd\command", "").as_deref(), Some("cmd.exe"));
        let win_e = format!(r"Software\Classes\CLSID\{}", WIN_E_CLSID);
        assert!(!reg.key_exists(&win_e));
        let _ = before;
        // 有備份：完整還原
        let mut reg = MemRegistry::default();
        reg.set(r"Software\Classes\Directory\shell", "", "open").unwrap();
        let before = reg.keys.clone();
        enable(&mut reg, &exe(), &bf).unwrap();
        assert_eq!(disable_any(&mut reg, &bf).unwrap(), "backup");
        assert_eq!(reg.keys, before);
        // 別的程式的 Win+E 設定不能被保底還原刪掉
        let mut reg = MemRegistry::default();
        let k = format!(r"Software\Classes\CLSID\{}\shell\opennewwindow\command", WIN_E_CLSID);
        reg.set(&k, "", r"C:\Tools\OtherFM.exe").unwrap();
        disable_force(&mut reg).unwrap();
        assert_eq!(reg.get(&k, "").as_deref(), Some(r"C:\Tools\OtherFM.exe"));
    }

    #[test]
    fn plan_only_touches_hkcu_classes() {
        for w in plan(&exe()) {
            assert!(w.key.starts_with(r"Software\Classes\"), "{}", w.key);
        }
    }

}

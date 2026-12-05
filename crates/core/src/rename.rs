//! 批次改名：尋找取代（文字或正規表示式）、範本與序號、預覽、衝突偵測、可復原。
use regex::RegexBuilder;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct RenameRule {
    pub find: String,
    pub replace: String,
    pub use_regex: bool,
    pub case_sensitive: bool,
    /// 是否連副檔名一起套用尋找取代
    pub include_ext: bool,
    /// 範本：{name}=取代後主檔名、{ext}=含點副檔名、{n}=序號、{orig}=原主檔名
    pub template: String,
    pub start: u64,
    pub step: u64,
    pub pad: usize,
}

impl Default for RenameRule {
    fn default() -> Self {
        RenameRule {
            find: String::new(),
            replace: String::new(),
            use_regex: false,
            case_sensitive: false,
            include_ext: false,
            template: "{name}{ext}".into(),
            start: 1,
            step: 1,
            pad: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    None,
    Unchanged,
    Empty,
    InvalidChars,
    DuplicateInBatch,
    ExistsOnDisk,
}

impl Problem {
    pub fn label(&self) -> &'static str {
        match self {
            Problem::None => "",
            Problem::Unchanged => "未變更",
            Problem::Empty => "名稱空白",
            Problem::InvalidChars => "含不合法字元",
            Problem::DuplicateInBatch => "與批次中其他名稱重複",
            Problem::ExistsOnDisk => "目標已存在",
        }
    }
    pub fn blocking(&self) -> bool {
        !matches!(self, Problem::None | Problem::Unchanged)
    }
}

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub from: PathBuf,
    pub new_name: String,
    pub problem: Problem,
}

fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// 計算新名稱與問題（不動磁碟，只用 exists 檢查目標）。
pub fn plan(paths: &[PathBuf], rule: &RenameRule) -> Result<Vec<PlanItem>, String> {
    let re = if rule.find.is_empty() {
        None
    } else {
        let pat = if rule.use_regex { rule.find.clone() } else { regex::escape(&rule.find) };
        Some(
            RegexBuilder::new(&pat)
                .case_insensitive(!rule.case_sensitive)
                .build()
                .map_err(|e| format!("正規表示式錯誤：{}", e))?,
        )
    };
    let mut out = Vec::with_capacity(paths.len());
    let mut n = rule.start;
    for p in paths {
        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let is_dir = p.is_dir();
        let (stem, ext) = split_name(&name, is_dir);
        let (mut new_stem, mut new_ext) = (stem.to_string(), ext.to_string());
        if let Some(re) = &re {
            if rule.include_ext {
                let whole = re.replace_all(&name, rule.replace.as_str()).into_owned();
                let (s, e) = split_name(&whole, is_dir);
                new_stem = s.to_string();
                new_ext = e.to_string();
            } else {
                new_stem = re.replace_all(stem, rule.replace.as_str()).into_owned();
            }
        }
        let num = format!("{:0width$}", n, width = rule.pad.max(1));
        let tpl = if rule.template.trim().is_empty() { "{name}{ext}" } else { rule.template.as_str() };
        let new_name = tpl
            .replace("{name}", &new_stem)
            .replace("{ext}", &new_ext)
            .replace("{orig}", stem)
            .replace("{n}", &num);
        n += rule.step;
        out.push(PlanItem { from: p.clone(), new_name, problem: Problem::None });
    }
    // 問題檢查
    let sources: HashSet<PathBuf> = paths.iter().map(|p| norm(p)).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut dup_keys: HashSet<String> = HashSet::new();
    for it in &out {
        let parent = it.from.parent().unwrap_or(Path::new(""));
        let key = norm(&parent.join(&it.new_name)).to_string_lossy().into_owned();
        if !seen.insert(key.clone()) {
            dup_keys.insert(key);
        }
    }
    for it in &mut out {
        let old = it.from.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let parent = it.from.parent().unwrap_or(Path::new("")).to_path_buf();
        let target = parent.join(&it.new_name);
        let key = norm(&target).to_string_lossy().into_owned();
        it.problem = if it.new_name.trim().is_empty() || it.new_name == "." || it.new_name == ".." {
            Problem::Empty
        } else if !valid_name(&it.new_name) {
            Problem::InvalidChars
        } else if it.new_name == old {
            Problem::Unchanged
        } else if dup_keys.contains(&key) {
            Problem::DuplicateInBatch
        } else if target.symlink_metadata().is_ok() && !sources.contains(&norm(&target)) {
            // 只差大小寫時（Windows 不分大小寫）是同一個檔案，允許
            if old.to_lowercase() == it.new_name.to_lowercase() {
                Problem::None
            } else {
                Problem::ExistsOnDisk
            }
        } else {
            Problem::None
        };
    }
    Ok(out)
}

fn norm(p: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(p.to_string_lossy().to_lowercase())
    } else {
        p.to_path_buf()
    }
}

pub fn valid_name(n: &str) -> bool {
    if n.ends_with(' ') || n.ends_with('.') {
        return false;
    }
    if n.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32) {
        return false;
    }
    let up = n.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"];
    if reserved.contains(&up.as_str()) {
        return false;
    }
    if (up.starts_with("COM") || up.starts_with("LPT")) && up.len() == 4 && up.as_bytes()[3].is_ascii_digit() {
        return false;
    }
    true
}

/// 已完成的改名（可復原）：(新路徑, 原路徑)
#[derive(Clone, Debug, Default)]
pub struct UndoLog {
    pub moves: Vec<(PathBuf, PathBuf)>,
}

/// 套用計畫。有任何阻擋性問題就整批拒絕。用兩階段（先改暫存名）處理 a↔b 互換。
pub fn apply(items: &[PlanItem]) -> Result<UndoLog, String> {
    if let Some(bad) = items.iter().find(|i| i.problem.blocking()) {
        return Err(format!("「{}」：{}", bad.new_name, bad.problem.label()));
    }
    let todo: Vec<&PlanItem> = items.iter().filter(|i| i.problem == Problem::None).collect();
    let mut stage1: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new(); // (tmp, final, orig)
    let pid = std::process::id();
    for (k, it) in todo.iter().enumerate() {
        let parent = it.from.parent().unwrap_or(Path::new("")).to_path_buf();
        let tmp = parent.join(format!(".fastfm-rn-{}-{}.tmp", pid, k));
        if let Err(e) = std::fs::rename(&it.from, &tmp) {
            // 回滾已改的
            for (t, _, o) in stage1.iter().rev() {
                let _ = std::fs::rename(t, o);
            }
            return Err(format!("無法改名 {}：{}", it.from.display(), e));
        }
        stage1.push((tmp, parent.join(&it.new_name), it.from.clone()));
    }
    let mut log = UndoLog::default();
    for (i, (tmp, fin, orig)) in stage1.iter().enumerate() {
        if fin.symlink_metadata().is_ok() {
            rollback_partial(&stage1[i..], &log);
            return Err(format!("目標已存在：{}", fin.display()));
        }
        if let Err(e) = std::fs::rename(tmp, fin) {
            rollback_partial(&stage1[i..], &log);
            return Err(format!("無法改名為 {}：{}", fin.display(), e));
        }
        log.moves.push((fin.clone(), orig.clone()));
    }
    Ok(log)
}

fn rollback_partial(rest: &[(PathBuf, PathBuf, PathBuf)], done: &UndoLog) {
    for (t, _, o) in rest {
        let _ = std::fs::rename(t, o);
    }
    let _ = undo(done);
}

/// 復原上一次批次改名。
pub fn undo(log: &UndoLog) -> Result<usize, String> {
    let items: Vec<PlanItem> = log
        .moves
        .iter()
        .map(|(now, orig)| PlanItem {
            from: now.clone(),
            new_name: orig.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            problem: Problem::None,
        })
        .collect();
    let n = items.len();
    apply(&items).map(|_| n)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mk(d: &Path, names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| {
                let p = d.join(n);
                std::fs::write(&p, n.as_bytes()).unwrap();
                p
            })
            .collect()
    }
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
    #[test]
    fn find_replace_and_undo() {
        let d = tempfile::tempdir().unwrap();
        let ps = mk(d.path(), &["IMG_001.jpg", "IMG_002.jpg", "note.txt"]);
        let rule = RenameRule { find: "img_".into(), replace: "旅行_".into(), ..Default::default() };
        let pl = plan(&ps, &rule).unwrap();
        assert_eq!(pl[0].new_name, "旅行_001.jpg");
        assert_eq!(pl[2].problem, Problem::Unchanged);
        let log = apply(&pl).unwrap();
        assert_eq!(names(d.path()), vec!["note.txt", "旅行_001.jpg", "旅行_002.jpg"]);
        assert_eq!(log.moves.len(), 2);
        undo(&log).unwrap();
        assert_eq!(names(d.path()), vec!["IMG_001.jpg", "IMG_002.jpg", "note.txt"]);
    }
    #[test]
    fn regex_and_numbering() {
        let d = tempfile::tempdir().unwrap();
        let ps = mk(d.path(), &["a1b.txt", "a22b.txt"]);
        let rule = RenameRule {
            find: r"a(\d+)b".into(),
            replace: "x$1".into(),
            use_regex: true,
            template: "{n}_{name}{ext}".into(),
            start: 9,
            pad: 3,
            ..Default::default()
        };
        let pl = plan(&ps, &rule).unwrap();
        assert_eq!(pl[0].new_name, "009_x1.txt");
        assert_eq!(pl[1].new_name, "010_x22.txt");
        assert!(plan(&ps, &RenameRule { find: "(".into(), use_regex: true, ..Default::default() }).is_err());
    }
    #[test]
    fn conflicts_and_swap() {
        let d = tempfile::tempdir().unwrap();
        let ps = mk(d.path(), &["a.txt", "b.txt", "c.txt"]);
        // 全部改成同名 → 批次內重複
        let pl = plan(&ps, &RenameRule { template: "same{ext}".into(), ..Default::default() }).unwrap();
        assert!(pl.iter().all(|i| i.problem == Problem::DuplicateInBatch));
        assert!(apply(&pl).is_err());
        assert_eq!(names(d.path()), vec!["a.txt", "b.txt", "c.txt"]);
        // a → c（c 不在批次中）→ 已存在
        let pl = plan(&ps[..1], &RenameRule { find: "a".into(), replace: "c".into(), ..Default::default() }).unwrap();
        assert_eq!(pl[0].problem, Problem::ExistsOnDisk);
        // 互換 a↔b：用序號範本產生 b, a
        let mut items = plan(&ps[..2], &RenameRule::default()).unwrap();
        items[0].new_name = "b.txt".into();
        items[0].problem = Problem::None;
        items[1].new_name = "a.txt".into();
        items[1].problem = Problem::None;
        apply(&items).unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("a.txt")).unwrap(), "b.txt");
        // 非法字元
        let pl = plan(&ps[2..], &RenameRule { template: "x?y{ext}".into(), ..Default::default() }).unwrap();
        assert_eq!(pl[0].problem, Problem::InvalidChars);
        assert!(!valid_name("CON.txt"));
        assert!(valid_name("報告 v2.docx"));
    }
}

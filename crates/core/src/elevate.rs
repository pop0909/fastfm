//! 需要系統管理員權限的檔案操作：工作檔序列化、提權輔助程式的執行、錯誤彙整與「對所有項目套用」。
//!
//! 流程：一般權限的主程式遇到「存取被拒」→ 問使用者（繼續／略過／取消）→ 選「繼續」的項目收集成
//! 一個 [`ElevJob`]，寫成暫存 JSON → 以 UAC（runas）啟動 `fastfm.exe --elevated-op <檔案>` →
//! 輔助程式讀完立即刪掉工作檔、逐項執行、把每項結果寫到 `<檔案>.result.json` 後結束。
//! 刪除一律送資源回收筒，輔助程式也沒有永久刪除的操作。
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAGIC: &str = "fastfm-elev";
pub const VERSION: u32 = 1;
/// 工作檔名稱前綴（輔助程式只接受暫存資料夾內、這個前綴的檔案）
pub const PREFIX: &str = "fastfm-elev-";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ElevOp {
    /// 複製 src 成 dst（dst 為完整目標路徑）。merge：dst 是本程式剛建立的半成品，合併覆蓋進去
    Copy { src: PathBuf, dst: PathBuf, merge: bool },
    /// 移動 src 成 dst（同磁碟 rename，否則複製後把來源送回收筒）
    Move { src: PathBuf, dst: PathBuf, merge: bool },
    /// 送資源回收筒
    Trash { path: PathBuf },
    Rename { from: PathBuf, to: PathBuf },
    NewFolder { path: PathBuf },
}

fn fname(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}
fn parent_s(p: &Path) -> String {
    p.parent().map(|x| x.display().to_string()).unwrap_or_default()
}

impl ElevOp {
    pub fn verb(&self) -> &'static str {
        match self {
            ElevOp::Copy { .. } => "複製",
            ElevOp::Move { .. } => "移動",
            ElevOp::Trash { .. } => "刪除（送到資源回收筒）",
            ElevOp::Rename { .. } => "重新命名",
            ElevOp::NewFolder { .. } => "新增資料夾",
        }
    }
    /// 主要的項目路徑
    pub fn item(&self) -> &Path {
        match self {
            ElevOp::Copy { src, .. } | ElevOp::Move { src, .. } => src,
            ElevOp::Trash { path } | ElevOp::NewFolder { path } => path,
            ElevOp::Rename { from, .. } => from,
        }
    }
    /// 對話框文字：「需要系統管理員權限才能把「a.txt」複製到「C:\Program Files」」
    pub fn describe(&self) -> String {
        match self {
            ElevOp::Copy { src, dst, .. } => format!("把「{}」複製到「{}」", fname(src), parent_s(dst)),
            ElevOp::Move { src, dst, .. } => format!("把「{}」移動到「{}」", fname(src), parent_s(dst)),
            ElevOp::Trash { path } => format!("把「{}」送到資源回收筒", fname(path)),
            ElevOp::Rename { from, to } => format!("把「{}」重新命名為「{}」", fname(from), fname(to)),
            ElevOp::NewFolder { path } => format!("在「{}」新增資料夾", parent_s(path)),
        }
    }
    /// 會變動的資料夾（完成後要重新整理）
    pub fn dirs(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = match self {
            ElevOp::Copy { dst, .. } => vec![dst.parent().map(Path::to_path_buf).unwrap_or_default()],
            ElevOp::Move { src, dst, .. } => vec![
                dst.parent().map(Path::to_path_buf).unwrap_or_default(),
                src.parent().map(Path::to_path_buf).unwrap_or_default(),
            ],
            ElevOp::Trash { path } | ElevOp::NewFolder { path } => vec![path.parent().map(Path::to_path_buf).unwrap_or_default()],
            ElevOp::Rename { from, .. } => vec![from.parent().map(Path::to_path_buf).unwrap_or_default()],
        };
        v.dedup();
        v
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ElevJob {
    pub magic: String,
    pub version: u32,
    pub ops: Vec<ElevOp>,
}

impl ElevJob {
    pub fn new(ops: Vec<ElevOp>) -> ElevJob {
        ElevJob { magic: MAGIC.into(), version: VERSION, ops }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OpOutcome {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ElevResult {
    pub results: Vec<OpOutcome>,
    /// 輔助程式本身的錯誤（讀不到工作檔等）
    #[serde(default)]
    pub fatal: Option<String>,
}

pub fn to_json(job: &ElevJob) -> String {
    serde_json::to_string_pretty(job).unwrap_or_default()
}

pub fn from_json(s: &str) -> Result<ElevJob, String> {
    let j: ElevJob = serde_json::from_str(s).map_err(|e| format!("工作檔格式錯誤：{}", e))?;
    if j.magic != MAGIC {
        return Err("不是 FastFM 的工作檔".into());
    }
    if j.version != VERSION {
        return Err(format!("工作檔版本 {} 不支援", j.version));
    }
    for op in &j.ops {
        let paths: Vec<&Path> = match op {
            ElevOp::Copy { src, dst, .. } | ElevOp::Move { src, dst, .. } => vec![src, dst],
            ElevOp::Trash { path } | ElevOp::NewFolder { path } => vec![path],
            ElevOp::Rename { from, to } => vec![from, to],
        };
        if paths.iter().any(|p| !p.is_absolute() || p.parent().is_none()) {
            return Err("工作檔含不完整的路徑".into());
        }
    }
    Ok(j)
}

/// 在暫存資料夾建立新的工作檔路徑
pub fn new_job_path() -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    std::env::temp_dir().join(format!("{}{}-{}.json", PREFIX, std::process::id(), n))
}

pub fn result_path(job: &Path) -> PathBuf {
    let mut s = job.as_os_str().to_os_string();
    s.push(".result.json");
    PathBuf::from(s)
}

/// 輔助程式只接受：暫存資料夾內、PREFIX 開頭、.json 結尾的工作檔
pub fn job_path_allowed(p: &Path) -> bool {
    let name_ok = p.file_name().map(|n| n.to_string_lossy()).map(|n| n.starts_with(PREFIX) && n.ends_with(".json") && !n.ends_with(".result.json")).unwrap_or(false);
    let dir_ok = match (p.parent().and_then(|d| d.canonicalize().ok()), std::env::temp_dir().canonicalize().ok()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    name_ok && dir_ok
}

pub fn write_job(path: &Path, job: &ElevJob) -> std::io::Result<()> {
    std::fs::write(path, to_json(job))
}

fn write_atomic(path: &Path, s: &str) -> std::io::Result<()> {
    let tmp = {
        let mut t = path.as_os_str().to_os_string();
        t.push(".tmp");
        PathBuf::from(t)
    };
    std::fs::write(&tmp, s)?;
    std::fs::rename(&tmp, path)
}

pub fn read_result(path: &Path) -> Result<ElevResult, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("讀不到輔助程式的結果：{}", e))?;
    serde_json::from_str(&s).map_err(|e| format!("結果檔格式錯誤：{}", e))
}

/// 「存取被拒」（Windows ERROR_ACCESS_DENIED／E_ACCESSDENIED、Unix EACCES/EPERM）
pub fn is_denied_io(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5) | Some(1314))
}

pub fn is_denied_msg(s: &str) -> bool {
    let l = s.to_lowercase();
    ["os error 5)", "os error 13)", "os error 1)", "permission denied", "access is denied", "存取被拒", "0x80070005", "-2147024891", "拒絕存取"].iter().any(|k| l.contains(k))
}

// ───────────── 執行（輔助程式內） ─────────────

fn copy_merge(src: &Path, dst: &Path, merge: bool) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(src)?;
    if md.is_dir() {
        match std::fs::create_dir(dst) {
            Ok(()) => {}
            Err(e) if merge && e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_merge(&e.path(), &dst.join(e.file_name()), merge)?;
        }
        Ok(())
    } else {
        if !merge && dst.symlink_metadata().is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("「{}」已存在", fname(dst))));
        }
        std::fs::copy(src, dst).map(|_| ())
    }
}

pub fn execute_op(op: &ElevOp) -> Result<(), String> {
    match op {
        ElevOp::Copy { src, dst, merge } => {
            if dst.starts_with(src) {
                return Err("不能複製到它自己裡面".into());
            }
            copy_merge(src, dst, *merge).map_err(|e| e.to_string())
        }
        ElevOp::Move { src, dst, merge } => {
            if dst.starts_with(src) {
                return Err("不能移動到它自己裡面".into());
            }
            if !*merge && dst.symlink_metadata().is_err() && std::fs::rename(src, dst).is_ok() {
                return Ok(());
            }
            copy_merge(src, dst, *merge).map_err(|e| e.to_string())?;
            crate::fsops::trash_many(&[src.clone()]).map_err(|e| format!("已複製，但來源送回收筒失敗：{}", e))
        }
        ElevOp::Trash { path } => crate::fsops::trash_many(&[path.clone()]),
        ElevOp::Rename { from, to } => {
            let same_ci = fname(from).to_lowercase() == fname(to).to_lowercase();
            if to.symlink_metadata().is_ok() && !same_ci {
                return Err(format!("「{}」已存在", fname(to)));
            }
            std::fs::rename(from, to).map_err(|e| e.to_string())
        }
        ElevOp::NewFolder { path } => std::fs::create_dir(path).map_err(|e| e.to_string()),
    }
}

pub fn execute(job: &ElevJob) -> ElevResult {
    let results = job
        .ops
        .iter()
        .map(|op| match execute_op(op) {
            Ok(()) => OpOutcome { ok: true, error: None },
            Err(e) => OpOutcome { ok: false, error: Some(e) },
        })
        .collect();
    ElevResult { results, fatal: None }
}

/// 提權輔助程式的進入點（`fastfm.exe --elevated-op <檔案>`）。回傳行程結束碼。
pub fn run_helper(job_path: &Path) -> i32 {
    let rp = result_path(job_path);
    if !job_path_allowed(job_path) {
        // 不在暫存資料夾的檔案一律拒絕（不寫結果到任意位置）
        return 2;
    }
    let text = std::fs::read_to_string(job_path);
    // 讀完立即刪除工作檔（這是我們自己產生的暫存檔），避免被重複使用
    let _ = std::fs::remove_file(job_path);
    let res = match text.map_err(|e| e.to_string()).and_then(|t| from_json(&t)) {
        Ok(job) => execute(&job),
        Err(e) => ElevResult { results: vec![], fatal: Some(e) },
    };
    let code = if res.fatal.is_some() { 3 } else { 0 };
    match write_atomic(&rp, &serde_json::to_string(&res).unwrap_or_default()) {
        Ok(()) => code,
        Err(_) => 4,
    }
}

// ───────────── 詢問與彙整 ─────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Denied {
    /// 繼續（以系統管理員身分）
    Elevate,
    Skip,
    Cancel,
}

/// 記住「對所有項目套用」的選擇
#[derive(Default, Debug)]
pub struct AdminPolicy {
    pub remembered: Option<Denied>,
    pub asked: usize,
}

impl AdminPolicy {
    /// ask 回傳（選擇, 是否對所有項目套用）；套用後不再詢問。
    pub fn decide(&mut self, ask: impl FnOnce() -> (Denied, bool)) -> Denied {
        if let Some(d) = self.remembered {
            return d;
        }
        self.asked += 1;
        let (d, all) = ask();
        if all && d != Denied::Cancel {
            self.remembered = Some(d);
        }
        d
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct ElevSummary {
    pub ok: Vec<ElevOp>,
    /// 「a.txt：錯誤訊息」
    pub errors: Vec<String>,
}

/// 把輔助程式回報的每項結果對回操作
pub fn summarize(ops: &[ElevOp], res: &ElevResult) -> ElevSummary {
    let mut s = ElevSummary::default();
    if let Some(f) = &res.fatal {
        s.errors.push(format!("系統管理員輔助程式失敗：{}", f));
        return s;
    }
    for (i, op) in ops.iter().enumerate() {
        match res.results.get(i) {
            Some(o) if o.ok => s.ok.push(op.clone()),
            Some(o) => s.errors.push(format!("{}：{}", fname(op.item()), o.error.clone().unwrap_or_else(|| "未知錯誤".into()))),
            None => s.errors.push(format!("{}：輔助程式沒有回報結果", fname(op.item()))),
        }
    }
    s
}

/// 提權失敗的原因
#[derive(Debug, Clone, PartialEq)]
pub enum ElevError {
    /// 使用者在 UAC 視窗按「否」
    Cancelled,
    Failed(String),
}

pub fn elev_error_msg(e: &ElevError, n: usize) -> String {
    match e {
        ElevError::Cancelled => format!("已取消：在「使用者帳戶控制」選了「否」，需要系統管理員權限的 {} 個項目沒有處理", n),
        ElevError::Failed(m) => format!("無法以系統管理員身分執行（{} 個項目沒有處理）：{}", n, m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<ElevOp> {
        vec![
            ElevOp::Copy { src: "/a/來源.txt".into(), dst: "/Program Files/來源.txt".into(), merge: false },
            ElevOp::Move { src: "/a/b".into(), dst: "/c/b".into(), merge: true },
            ElevOp::Trash { path: "/w/x.dll".into() },
            ElevOp::Rename { from: "/w/舊".into(), to: "/w/新".into() },
            ElevOp::NewFolder { path: "/w/新資料夾".into() },
        ]
    }

    #[test]
    fn job_roundtrip_and_validation() {
        let j = ElevJob::new(sample());
        let s = to_json(&j);
        assert!(s.contains("\"op\": \"copy\"") && s.contains("來源.txt"));
        assert_eq!(from_json(&s).unwrap(), j);
        let mut bad = j.clone();
        bad.magic = "x".into();
        assert!(from_json(&to_json(&bad)).is_err());
        let mut v2 = j.clone();
        v2.version = 9;
        assert!(from_json(&to_json(&v2)).is_err());
        let rel = ElevJob::new(vec![ElevOp::Trash { path: "相對/路徑".into() }]);
        assert!(from_json(&to_json(&rel)).is_err(), "相對路徑要拒絕");
        assert!(from_json("{nope").is_err());
        assert_eq!(sample()[0].describe(), "把「來源.txt」複製到「/Program Files」");
        assert_eq!(sample()[3].verb(), "重新命名");
    }

    #[test]
    fn policy_apply_to_all_and_cancel() {
        let mut p = AdminPolicy::default();
        assert_eq!(p.decide(|| (Denied::Skip, false)), Denied::Skip);
        assert_eq!(p.decide(|| (Denied::Elevate, true)), Denied::Elevate);
        // 之後不再詢問
        assert_eq!(p.decide(|| panic!("不該再問")), Denied::Elevate);
        assert_eq!(p.asked, 2);
        let mut q = AdminPolicy::default();
        assert_eq!(q.decide(|| (Denied::Cancel, true)), Denied::Cancel);
        assert!(q.remembered.is_none(), "取消不記住");
    }

    #[test]
    fn summarize_merges_errors() {
        let ops = sample();
        let res = ElevResult {
            results: vec![
                OpOutcome { ok: true, error: None },
                OpOutcome { ok: false, error: Some("被使用中".into()) },
                OpOutcome { ok: true, error: None },
            ],
            fatal: None,
        };
        let s = summarize(&ops, &res);
        assert_eq!(s.ok.len(), 2);
        assert_eq!(s.errors, vec!["b：被使用中", "舊：輔助程式沒有回報結果", "新資料夾：輔助程式沒有回報結果"]);
        let f = summarize(&ops, &ElevResult { results: vec![], fatal: Some("壞掉".into()) });
        assert!(f.ok.is_empty() && f.errors[0].contains("壞掉"));
        assert!(elev_error_msg(&ElevError::Cancelled, 3).contains("選了「否」"));
    }

    #[test]
    fn denied_detection() {
        assert!(is_denied_io(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)));
        assert!(is_denied_io(&std::io::Error::from_raw_os_error(5)) || cfg!(not(windows)));
        assert!(!is_denied_io(&std::io::Error::from(std::io::ErrorKind::NotFound)));
        assert!(is_denied_msg("Access is denied. (os error 5)"));
        assert!(is_denied_msg("Permission denied (os error 13)"));
        assert!(is_denied_msg("Os { code: -2147024891, description: \"拒絕存取。\" }"));
        assert!(!is_denied_msg("找不到檔案 (os error 2)"));
    }

    #[test]
    fn helper_executes_job_file_and_writes_result() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("src/內")).unwrap();
        std::fs::write(r.join("src/內/f.txt"), "hi").unwrap();
        std::fs::write(r.join("a.txt"), "a").unwrap();
        std::fs::create_dir(r.join("dst")).unwrap();
        // 半成品：merge 要覆蓋進去
        std::fs::create_dir(r.join("dst/src")).unwrap();
        std::fs::write(r.join("dst/src/partial"), "p").unwrap();
        let ops = vec![
            ElevOp::Copy { src: r.join("src"), dst: r.join("dst/src"), merge: true },
            ElevOp::Rename { from: r.join("a.txt"), to: r.join("b.txt") },
            ElevOp::NewFolder { path: r.join("dst/新資料夾") },
            ElevOp::Copy { src: r.join("b.txt"), dst: r.join("dst/src"), merge: false },
            ElevOp::Move { src: r.join("b.txt"), dst: r.join("dst/b.txt"), merge: false },
        ];
        let jp = new_job_path();
        write_job(&jp, &ElevJob::new(ops.clone())).unwrap();
        assert!(job_path_allowed(&jp));
        assert_eq!(run_helper(&jp), 0);
        assert!(!jp.exists(), "工作檔讀完就刪");
        let rp = result_path(&jp);
        let res = read_result(&rp).unwrap();
        std::fs::remove_file(&rp).unwrap();
        let s = summarize(&ops, &res);
        assert_eq!(s.ok.len(), 4, "{:?}", s.errors);
        assert_eq!(s.errors.len(), 1, "已存在的目標不覆蓋");
        assert_eq!(std::fs::read_to_string(r.join("dst/src/內/f.txt")).unwrap(), "hi");
        assert!(r.join("dst/src/partial").exists() && r.join("dst/新資料夾").is_dir());
        assert!(r.join("dst/b.txt").exists() && !r.join("b.txt").exists());
    }

    #[test]
    fn helper_refuses_files_outside_temp() {
        let d = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let p = d.path().join(format!("{}x.json", PREFIX));
        std::fs::write(&p, to_json(&ElevJob::new(vec![]))).unwrap();
        assert!(!job_path_allowed(&p) || std::env::temp_dir().canonicalize().ok() == d.path().canonicalize().ok());
        let other = std::env::temp_dir().join("evil.json");
        assert!(!job_path_allowed(&other));
        assert_eq!(run_helper(&other), 2);
    }
}

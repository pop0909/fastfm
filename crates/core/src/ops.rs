//! 檔案操作佇列的執行引擎：複製／移動含進度、速度、暫停、取消與衝突處理。
//! 被「取代」的既有項目一律先送資源回收筒（不做永久刪除）。
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Default)]
pub struct OpCtl {
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
    pub done_bytes: AtomicU64,
    pub total_bytes: AtomicU64,
    pub done_files: AtomicU64,
    pub total_files: AtomicU64,
    pub current: Mutex<String>,
}

impl OpCtl {
    /// 暫停時在這裡等；回傳 true 代表已取消。
    pub fn checkpoint(&self) -> bool {
        while self.pause.load(Ordering::Relaxed) && !self.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn set_current(&self, s: &str) {
        if let Ok(mut c) = self.current.lock() {
            c.clear();
            c.push_str(s);
        }
    }
    pub fn add_total(&self, files: u64, bytes: u64) {
        self.total_files.fetch_add(files, Ordering::Relaxed);
        self.total_bytes.fetch_add(bytes, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conflict {
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Default, Debug)]
pub struct TransferReport {
    /// (來源, 目標)
    pub done: Vec<(PathBuf, PathBuf)>,
    pub skipped: usize,
    pub errors: Vec<String>,
    pub cancelled: bool,
    /// 存取被拒、使用者選「繼續」的操作（之後一次以系統管理員身分執行）
    pub elevate: Vec<crate::elevate::ElevOp>,
    /// 存取被拒、使用者選「略過」的項目數
    pub denied_skipped: usize,
}

/// 遞迴計算檔案數與位元組。
pub fn measure(p: &Path) -> (u64, u64) {
    let md = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return (0, 0),
    };
    if md.is_dir() {
        let mut f = 0;
        let mut b = 0;
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                let (a, c) = measure(&e.path());
                f += a;
                b += c;
            }
        }
        (f, b)
    } else {
        (1, md.len())
    }
}

const CHUNK: usize = 1 << 20;

fn copy_file(src: &Path, dst: &Path, ctl: &OpCtl) -> std::io::Result<bool> {
    let mut r = std::fs::File::open(src)?;
    let mut w = std::fs::File::create(dst)?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        if ctl.checkpoint() {
            drop(w);
            // 只移除自己剛建立、尚未完成的半成品
            let _ = std::fs::remove_file(dst);
            return Ok(false);
        }
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        ctl.done_bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
    if let Ok(md) = std::fs::metadata(src) {
        if let Ok(m) = md.modified() {
            let _ = w.set_modified(m);
        }
    }
    ctl.done_files.fetch_add(1, Ordering::Relaxed);
    Ok(true)
}

/// 複製 src 到 dst（dst 不存在）。回傳 false 代表中途取消。
pub fn copy_tree(src: &Path, dst: &Path, ctl: &OpCtl) -> std::io::Result<bool> {
    let md = std::fs::symlink_metadata(src)?;
    if md.is_dir() {
        std::fs::create_dir(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            if !copy_tree(&e.path(), &dst.join(e.file_name()), ctl)? {
                return Ok(false);
            }
        }
        Ok(true)
    } else {
        ctl.set_current(&src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        copy_file(src, dst, ctl)
    }
}

/// 把 srcs 複製或移動進 dest。ask 在目標已有同名項目時被呼叫（來源, 既有目標）。
pub fn transfer(
    srcs: &[PathBuf],
    dest: &Path,
    mov: bool,
    ctl: &OpCtl,
    ask: &mut dyn FnMut(&Path, &Path) -> Conflict,
) -> TransferReport {
    transfer_ex(srcs, dest, mov, ctl, ask, &mut |_| Denied::Skip)
}

use crate::elevate::{is_denied_io, is_denied_msg, Denied, ElevOp};

/// 同 transfer；遇到「存取被拒」時呼叫 denied（傳入要以系統管理員執行的操作）：
/// Elevate＝收進 rep.elevate、Skip＝略過、Cancel＝停止整個工作。
pub fn transfer_ex(
    srcs: &[PathBuf],
    dest: &Path,
    mov: bool,
    ctl: &OpCtl,
    ask: &mut dyn FnMut(&Path, &Path) -> Conflict,
    denied: &mut dyn FnMut(&[ElevOp]) -> Denied,
) -> TransferReport {
    let mut rep = TransferReport::default();
    // 回傳 true＝取消整個工作
    let mut on_denied = |rep: &mut TransferReport, ops: Vec<ElevOp>| -> bool {
        match denied(&ops) {
            Denied::Elevate => {
                rep.elevate.extend(ops);
                false
            }
            Denied::Skip => {
                rep.denied_skipped += 1;
                false
            }
            Denied::Cancel => {
                rep.cancelled = true;
                true
            }
        }
    };
    // 預先計算總量（移動到同磁碟時 rename 很快，但仍以位元組計進度）
    for s in srcs {
        let (f, b) = measure(s);
        ctl.add_total(f, b);
    }
    for src in srcs {
        if ctl.checkpoint() {
            rep.cancelled = true;
            break;
        }
        let name = match src.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => {
                rep.errors.push(format!("無效的來源：{}", src.display()));
                continue;
            }
        };
        if dest.starts_with(src) {
            rep.errors.push(format!("不能把資料夾{}到它自己裡面：{}", if mov { "移" } else { "複製" }, name));
            continue;
        }
        let same_parent = src.parent() == Some(dest);
        if mov && same_parent {
            rep.skipped += 1;
            continue;
        }
        let mut dst = dest.join(&name);
        if dst.symlink_metadata().is_ok() {
            let choice = if same_parent { Conflict::KeepBoth } else { ask(src, &dst) };
            match choice {
                Conflict::Skip => {
                    rep.skipped += 1;
                    let (f, b) = measure(src);
                    ctl.done_files.fetch_add(f, Ordering::Relaxed);
                    ctl.done_bytes.fetch_add(b, Ordering::Relaxed);
                    continue;
                }
                Conflict::KeepBoth => dst = crate::fsops::unique_target(dest, &name),
                Conflict::Replace => {
                    if let Err(e) = crate::fsops::trash_many(&[dst.clone()]) {
                        if is_denied_msg(&e) {
                            let op2 = if mov { ElevOp::Move { src: src.clone(), dst: dst.clone(), merge: false } } else { ElevOp::Copy { src: src.clone(), dst: dst.clone(), merge: false } };
                            if on_denied(&mut rep, vec![ElevOp::Trash { path: dst.clone() }, op2]) {
                                break;
                            }
                            continue;
                        }
                        rep.errors.push(format!("無法把既有的 {} 送回收筒：{}", name, e));
                        continue;
                    }
                }
            }
        }
        ctl.set_current(&name);
        if mov && std::fs::rename(src, &dst).is_ok() {
            let (f, b) = measure(&dst);
            ctl.done_files.fetch_add(f, Ordering::Relaxed);
            ctl.done_bytes.fetch_add(b, Ordering::Relaxed);
            rep.done.push((src.clone(), dst));
            continue;
        }
        match copy_tree(src, &dst, ctl) {
            Ok(true) => {
                if mov {
                    if let Err(e) = crate::fsops::trash_many(&[src.clone()]) {
                        if is_denied_msg(&e) {
                            rep.done.push((src.clone(), dst));
                            if on_denied(&mut rep, vec![ElevOp::Trash { path: src.clone() }]) {
                                break;
                            }
                            continue;
                        }
                        rep.errors.push(format!("已複製，但來源送回收筒失敗：{}", e));
                    }
                }
                rep.done.push((src.clone(), dst));
            }
            Ok(false) => {
                rep.cancelled = true;
                break;
            }
            Err(e) if is_denied_io(&e) => {
                // 本程式剛建立的半成品：交給輔助程式合併完成
                let merge = dst.symlink_metadata().is_ok();
                let op = if mov { ElevOp::Move { src: src.clone(), dst: dst.clone(), merge } } else { ElevOp::Copy { src: src.clone(), dst: dst.clone(), merge } };
                if on_denied(&mut rep, vec![op]) {
                    break;
                }
            }
            Err(e) => rep.errors.push(format!("{} 失敗：{}：{}", if mov { "移動" } else { "複製" }, name, e)),
        }
    }
    rep
}

/// 速度（位元組/秒）與剩餘秒數的估算。
pub fn speed_eta(done: u64, total: u64, elapsed: Duration) -> (f64, Option<f64>) {
    let secs = elapsed.as_secs_f64();
    if secs < 0.2 || done == 0 {
        return (0.0, None);
    }
    let speed = done as f64 / secs;
    let left = total.saturating_sub(done) as f64;
    (speed, Some(left / speed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[cfg(unix)]
    #[test]
    fn transfer_access_denied_elevate_skip_cancel() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let prot = d.path().join("Program Files");
        std::fs::create_dir_all(a.join("資料夾/內")).unwrap();
        std::fs::write(a.join("資料夾/內/f.txt"), "f").unwrap();
        std::fs::write(a.join("x.txt"), "x").unwrap();
        std::fs::write(a.join("y.txt"), "y").unwrap();
        std::fs::create_dir(&prot).unwrap();
        std::fs::set_permissions(&prot, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(prot.join("probe"), "").is_ok() {
            eprintln!("以 root 執行，無法模擬存取被拒");
            return;
        }
        let srcs: Vec<PathBuf> = ["x.txt", "資料夾", "y.txt"].iter().map(|n| a.join(n)).collect();
        // 1. 第一項略過、第二項繼續（套用到全部）
        let mut asked = 0;
        let mut pol = crate::elevate::AdminPolicy::default();
        let rep = transfer_ex(&srcs, &prot, false, &OpCtl::default(), &mut |_, _| Conflict::Skip, &mut |ops| {
            asked += 1;
            assert_eq!(ops.len(), 1);
            pol.decide(|| if asked == 1 { (Denied::Skip, false) } else { (Denied::Elevate, true) })
        });
        assert_eq!(rep.denied_skipped, 1);
        assert_eq!(rep.elevate.len(), 2, "{:?}", rep.elevate);
        assert!(rep.errors.is_empty() && rep.done.is_empty() && !rep.cancelled);
        assert_eq!(pol.asked, 2, "套用全部後第三項不再問");
        assert_eq!(rep.elevate[0], ElevOp::Copy { src: a.join("資料夾"), dst: prot.join("資料夾"), merge: false });
        // 模擬提權：權限打開後由輔助程式執行
        std::fs::set_permissions(&prot, std::fs::Permissions::from_mode(0o755)).unwrap();
        let res = crate::elevate::execute(&crate::elevate::ElevJob::new(rep.elevate.clone()));
        assert!(res.results.iter().all(|r| r.ok), "{:?}", res);
        assert_eq!(std::fs::read_to_string(prot.join("資料夾/內/f.txt")).unwrap(), "f");
        // 2. 取消：整個工作停止
        std::fs::set_permissions(&prot, std::fs::Permissions::from_mode(0o555)).unwrap();
        let srcs2: Vec<PathBuf> = vec![a.join("x.txt"), a.join("y.txt")];
        let mut n = 0;
        let rep2 = transfer_ex(&srcs2, &prot, false, &OpCtl::default(), &mut |_, _| Conflict::Skip, &mut |_| {
            n += 1;
            Denied::Cancel
        });
        assert!(rep2.cancelled && n == 1 && rep2.elevate.is_empty());
        // 3. 移動：來源資料夾唯讀 → 複製成功但來源刪不掉 → 提權送回收筒
        let ro = d.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::write(ro.join("m.txt"), "m").unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let out = d.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let rep3 = transfer_ex(&[ro.join("m.txt")], &out, true, &OpCtl::default(), &mut |_, _| Conflict::Skip, &mut |_| Denied::Elevate);
        std::fs::set_permissions(&prot, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        if rep3.errors.iter().any(|e| e.contains("送回收筒")) {
            eprintln!("此環境沒有可用的回收筒：{:?}", rep3.errors);
            return;
        }
        assert_eq!(rep3.done.len(), 1, "{:?}", rep3);
        assert!(out.join("m.txt").exists());
        assert_eq!(rep3.elevate, vec![ElevOp::Trash { path: ro.join("m.txt") }], "{:?}", rep3);
    }
    #[test]
    fn transfer_conflicts() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        std::fs::create_dir_all(a.join("dir/sub")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("x.txt"), "new x").unwrap();
        std::fs::write(a.join("y.txt"), "new y").unwrap();
        std::fs::write(a.join("z.txt"), "new z").unwrap();
        std::fs::write(a.join("dir/sub/f.bin"), vec![7u8; 3 * CHUNK + 5]).unwrap();
        std::fs::write(b.join("x.txt"), "old x").unwrap();
        std::fs::write(b.join("y.txt"), "old y").unwrap();
        let ctl = OpCtl::default();
        let srcs: Vec<PathBuf> = ["x.txt", "y.txt", "z.txt", "dir"].iter().map(|n| a.join(n)).collect();
        let mut asked = vec![];
        let rep = transfer(&srcs, &b, false, &ctl, &mut |s, _| {
            asked.push(s.file_name().unwrap().to_string_lossy().into_owned());
            if s.ends_with("x.txt") { Conflict::Skip } else { Conflict::KeepBoth }
        });
        assert_eq!(asked, vec!["x.txt", "y.txt"]);
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        assert_eq!(rep.skipped, 1);
        assert_eq!(std::fs::read_to_string(b.join("x.txt")).unwrap(), "old x");
        assert_eq!(std::fs::read_to_string(b.join("y.txt")).unwrap(), "old y");
        assert_eq!(std::fs::read_to_string(b.join("y (2).txt")).unwrap(), "new y");
        assert_eq!(std::fs::metadata(b.join("dir/sub/f.bin")).unwrap().len(), 3 * CHUNK as u64 + 5);
        assert_eq!(ctl.done_bytes.load(Ordering::Relaxed), ctl.total_bytes.load(Ordering::Relaxed));
        assert_eq!(ctl.done_files.load(Ordering::Relaxed), 4);
        // 同資料夾複製：自動保留兩者，不詢問
        let ctl = OpCtl::default();
        let rep = transfer(&[a.join("z.txt")], &a, false, &ctl, &mut |_, _| panic!("不應詢問"));
        assert_eq!(rep.done[0].1, a.join("z (2).txt"));
        // 移動
        let c = d.path().join("c");
        std::fs::create_dir_all(&c).unwrap();
        let ctl = OpCtl::default();
        let rep = transfer(&[a.join("z.txt"), a.join("dir")], &c, true, &ctl, &mut |_, _| panic!());
        assert_eq!(rep.done.len(), 2);
        assert!(!a.join("z.txt").exists() && c.join("z.txt").exists() && c.join("dir/sub/f.bin").exists());
        // 移到自己裡面
        let rep = transfer(&[c.join("dir")], &c.join("dir/sub"), true, &OpCtl::default(), &mut |_, _| panic!());
        assert_eq!(rep.errors.len(), 1);
    }
    #[test]
    fn pause_and_cancel() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("big.bin");
        std::fs::write(&src, vec![1u8; 8 * CHUNK]).unwrap();
        let dst_dir = d.path().join("out");
        std::fs::create_dir_all(&dst_dir).unwrap();
        // 一開始就暫停：不應有進度；取消後半成品被清掉
        let ctl = Arc::new(OpCtl::default());
        ctl.pause.store(true, Ordering::Relaxed);
        let c2 = ctl.clone();
        let (s2, d2) = (src.clone(), dst_dir.clone());
        let h = std::thread::spawn(move || transfer(&[s2], &d2, false, &c2, &mut |_, _| Conflict::Skip));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(ctl.done_bytes.load(Ordering::Relaxed), 0);
        assert_eq!(ctl.total_bytes.load(Ordering::Relaxed), 8 * CHUNK as u64);
        ctl.cancel.store(true, Ordering::Relaxed);
        let rep = h.join().unwrap();
        assert!(rep.cancelled);
        assert!(!dst_dir.join("big.bin").exists());
        assert!(src.exists());
        // 暫停後繼續可完成
        let ctl = Arc::new(OpCtl::default());
        ctl.pause.store(true, Ordering::Relaxed);
        let c2 = ctl.clone();
        let (s2, d2) = (src.clone(), dst_dir.clone());
        let h = std::thread::spawn(move || transfer(&[s2], &d2, false, &c2, &mut |_, _| Conflict::Skip));
        std::thread::sleep(Duration::from_millis(150));
        ctl.pause.store(false, Ordering::Relaxed);
        let rep = h.join().unwrap();
        assert!(!rep.cancelled && rep.done.len() == 1);
        assert_eq!(std::fs::metadata(dst_dir.join("big.bin")).unwrap().len(), 8 * CHUNK as u64);
        let (sp, eta) = speed_eta(50, 100, Duration::from_secs(1));
        assert_eq!(sp, 50.0);
        assert_eq!(eta, Some(1.0));
    }
}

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
    let mut rep = TransferReport::default();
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
                        rep.errors.push(format!("已複製，但來源送回收筒失敗：{}", e));
                    }
                }
                rep.done.push((src.clone(), dst));
            }
            Ok(false) => {
                rep.cancelled = true;
                break;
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

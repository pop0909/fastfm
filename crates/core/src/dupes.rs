//! 重複檔檢查：先依大小分組 → 部分雜湊（xxh3，頭尾各 16KB）→ 全檔雜湊（blake3），全部平行。
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct DupGroup {
    pub size: u64,
    pub hash: String,
    pub files: Vec<PathBuf>,
}

impl DupGroup {
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

#[derive(Default)]
pub struct DupProgress {
    /// 0=掃描 1=部分雜湊 2=全檔雜湊 3=完成
    pub phase: AtomicU8,
    pub files_scanned: AtomicU64,
    pub to_hash: AtomicU64,
    pub hashed: AtomicU64,
    pub bytes_hashed: AtomicU64,
}

const PART: u64 = 16 * 1024;

fn partial_hash(p: &Path, size: u64) -> std::io::Result<u64> {
    let mut f = std::fs::File::open(p)?;
    let mut buf = vec![0u8; (PART.min(size)) as usize];
    f.read_exact(&mut buf)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    h.update(&buf);
    if size > PART * 2 {
        f.seek(SeekFrom::Start(size - PART))?;
        f.read_exact(&mut buf)?;
        h.update(&buf);
    }
    Ok(h.digest())
}

fn full_hash(p: &Path, prog: &DupProgress, cancel: &AtomicBool) -> std::io::Result<[u8; 32]> {
    let mut f = std::fs::File::open(p)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("canceled"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        prog.bytes_hashed.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(*h.finalize().as_bytes())
}

/// 找出 root 底下內容相同的檔案（size >= min_size）。依浪費空間大到小排序。
pub fn find_duplicates(root: &Path, min_size: u64, prog: &DupProgress, cancel: &AtomicBool) -> Vec<DupGroup> {
    // 1. 平行掃描大小
    let by_size: Mutex<HashMap<u64, Vec<PathBuf>>> = Mutex::new(HashMap::new());
    let walker = ignore::WalkBuilder::new(root).standard_filters(false).hidden(false).follow_links(false).build_parallel();
    walker.run(|| {
        let by_size = &by_size;
        let mut local: Vec<(u64, PathBuf)> = Vec::new();
        struct Flush<'a>(&'a Mutex<HashMap<u64, Vec<PathBuf>>>, Vec<(u64, PathBuf)>);
        impl Drop for Flush<'_> {
            fn drop(&mut self) {
                let mut m = self.0.lock().unwrap();
                for (s, p) in self.1.drain(..) {
                    m.entry(s).or_default().push(p);
                }
            }
        }
        let mut fl = Flush(by_size, std::mem::take(&mut local));
        Box::new(move |r| {
            if cancel.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            if let Ok(de) = r {
                if de.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    if let Ok(md) = de.metadata() {
                        prog.files_scanned.fetch_add(1, Ordering::Relaxed);
                        if md.len() >= min_size.max(1) {
                            fl.1.push((md.len(), de.into_path()));
                        }
                    }
                }
            }
            ignore::WalkState::Continue
        })
    });
    if cancel.load(Ordering::Relaxed) {
        return vec![];
    }
    let cands: Vec<(u64, Vec<PathBuf>)> = by_size.into_inner().unwrap().into_iter().filter(|(_, v)| v.len() > 1).collect();
    // 2. 部分雜湊
    prog.phase.store(1, Ordering::Relaxed);
    prog.to_hash.store(cands.iter().map(|(_, v)| v.len() as u64).sum(), Ordering::Relaxed);
    prog.hashed.store(0, Ordering::Relaxed);
    let stage2: Vec<(u64, Vec<PathBuf>)> = cands
        .into_par_iter()
        .flat_map_iter(|(size, files)| {
            let mut m: HashMap<u64, Vec<PathBuf>> = HashMap::new();
            for f in files {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(h) = partial_hash(&f, size) {
                    m.entry(h).or_default().push(f);
                }
                prog.hashed.fetch_add(1, Ordering::Relaxed);
            }
            m.into_values().filter(|v| v.len() > 1).map(move |v| (size, v)).collect::<Vec<_>>()
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return vec![];
    }
    // 3. 全檔雜湊（小檔若 <= 32KB 部分雜湊已涵蓋全檔，但仍以 blake3 確認）
    prog.phase.store(2, Ordering::Relaxed);
    let flat: Vec<(u64, usize, PathBuf)> =
        stage2.iter().enumerate().flat_map(|(gi, (s, v))| v.iter().map(move |p| (*s, gi, p.clone()))).collect();
    prog.to_hash.store(flat.len() as u64, Ordering::Relaxed);
    prog.hashed.store(0, Ordering::Relaxed);
    let hashed: Vec<(u64, usize, [u8; 32], PathBuf)> = flat
        .into_par_iter()
        .filter_map(|(s, gi, p)| {
            let r = full_hash(&p, prog, cancel).ok().map(|h| (s, gi, h, p));
            prog.hashed.fetch_add(1, Ordering::Relaxed);
            r
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return vec![];
    }
    let mut groups: HashMap<(usize, [u8; 32]), (u64, Vec<PathBuf>)> = HashMap::new();
    for (s, gi, h, p) in hashed {
        groups.entry((gi, h)).or_insert_with(|| (s, Vec::new())).1.push(p);
    }
    let mut out: Vec<DupGroup> = groups
        .into_iter()
        .filter(|(_, (_, v))| v.len() > 1)
        .map(|((_, h), (size, mut files))| {
            files.sort();
            DupGroup { size, hash: blake3::Hash::from(h).to_hex()[..16].to_string(), files }
        })
        .collect();
    out.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then_with(|| a.files[0].cmp(&b.files[0])));
    prog.phase.store(3, Ordering::Relaxed);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_true_duplicates_only() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("sub/深層")).unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(r.join("a.bin"), &big).unwrap();
        std::fs::write(r.join("sub/a-copy.bin"), &big).unwrap();
        std::fs::write(r.join("sub/深層/a-copy2.bin"), &big).unwrap();
        // 同大小、頭尾相同但中間不同 → 部分雜湊相同，全檔雜湊不同
        let mut mid = big.clone();
        mid[100_000] ^= 0xff;
        std::fs::write(r.join("mid-diff.bin"), &mid).unwrap();
        // 同大小、開頭不同
        let mut head = big.clone();
        head[0] ^= 1;
        std::fs::write(r.join("head-diff.bin"), &head).unwrap();
        std::fs::write(r.join("s1.txt"), "hello").unwrap();
        std::fs::write(r.join("s2.txt"), "hello").unwrap();
        std::fs::write(r.join("s3.txt"), "world").unwrap();
        std::fs::write(r.join("e1"), "").unwrap();
        std::fs::write(r.join("e2"), "").unwrap();
        let prog = DupProgress::default();
        let g = find_duplicates(r, 0, &prog, &AtomicBool::new(false));
        assert_eq!(g.len(), 2, "{:?}", g);
        assert_eq!(g[0].files.len(), 3);
        assert_eq!(g[0].size, 200_000);
        assert_eq!(g[0].wasted(), 400_000);
        assert_eq!(g[1].files.len(), 2);
        assert!(g[1].files[0].ends_with("s1.txt"));
        assert_eq!(prog.phase.load(Ordering::Relaxed), 3);
        // min_size 過濾
        let g = find_duplicates(r, 1000, &DupProgress::default(), &AtomicBool::new(false));
        assert_eq!(g.len(), 1);
    }
}

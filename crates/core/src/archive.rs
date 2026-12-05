//! zip 壓縮檔：像資料夾一樣瀏覽、讀取單一項目（預覽用）、解壓縮、背景壓縮。
//! 只支援 zip（純 Rust、deflate）。7z / rar 沒有輕量純 Rust 的實作，故不支援。
use crate::listing::Entry;
use crate::ops::OpCtl;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;

pub fn is_zip_name(p: &Path) -> bool {
    p.extension().map(|e| e.eq_ignore_ascii_case("zip")).unwrap_or(false)
}

/// 若 p 在某個 zip 檔「裡面」（或就是 zip 檔本身），回傳 (zip 檔, 內部路徑，以 / 分隔，根目錄為 "")。
pub fn split_zip_path(p: &Path) -> Option<(PathBuf, String)> {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if is_zip_name(c) && std::fs::metadata(c).map(|m| m.is_file()).unwrap_or(false) {
            let rest = p.strip_prefix(c).ok()?;
            let inner: Vec<String> = rest
                .components()
                .filter_map(|x| match x {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            return Some((c.to_path_buf(), inner.join("/")));
        }
        cur = c.parent();
    }
    None
}

#[derive(Clone, Debug)]
pub struct ZEnt {
    /// 內部完整路徑（/ 分隔、無結尾斜線）
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    /// zip 中的索引（隱含資料夾為 usize::MAX）
    pub index: usize,
}

pub struct ZipIndex {
    pub zip_path: PathBuf,
    pub entries: Vec<ZEnt>,
    pub mtime: i64,
}

fn zip_time(dt: Option<zip::DateTime>, fallback: i64) -> i64 {
    match dt {
        Some(d) => {
            let days = crate::filter::parse_date(&format!("{}-{}-{}", d.year(), d.month(), d.day()), 0);
            match days {
                Some(s) => s + d.hour() as i64 * 3600 + d.minute() as i64 * 60 + d.second() as i64,
                None => fallback,
            }
        }
        None => fallback,
    }
}

fn clean_name(raw: &str) -> Option<String> {
    let s = raw.replace('\\', "/");
    let parts: Vec<&str> = s.split('/').filter(|x| !x.is_empty() && *x != ".").collect();
    if parts.is_empty() || parts.iter().any(|x| *x == "..") {
        return None;
    }
    Some(parts.join("/"))
}

impl ZipIndex {
    pub fn open(zip_path: &Path) -> Result<ZipIndex, String> {
        let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
        let mtime = f.metadata().ok().and_then(|m| m.modified().ok()).map(crate::util::unix_secs).unwrap_or(0);
        let mut ar = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| format!("不是有效的 zip：{}", e))?;
        let mut entries = Vec::with_capacity(ar.len());
        let mut dirs = BTreeSet::new();
        let mut explicit = BTreeSet::new();
        for i in 0..ar.len() {
            let z = match ar.by_index_raw(i) {
                Ok(z) => z,
                Err(_) => continue,
            };
            let name = match clean_name(z.name()) {
                Some(n) => n,
                None => continue,
            };
            let is_dir = z.is_dir();
            // 補上所有上層資料夾
            let mut acc = String::new();
            let parts: Vec<&str> = name.split('/').collect();
            for p in &parts[..parts.len() - 1] {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(p);
                dirs.insert(acc.clone());
            }
            if is_dir {
                explicit.insert(name.clone());
            }
            entries.push(ZEnt { name, is_dir, size: if is_dir { 0 } else { z.size() }, modified: zip_time(z.last_modified(), mtime), index: i });
        }
        for d in dirs {
            if !explicit.contains(&d) {
                entries.push(ZEnt { name: d, is_dir: true, size: 0, modified: mtime, index: usize::MAX });
            }
        }
        Ok(ZipIndex { zip_path: zip_path.to_path_buf(), entries, mtime })
    }

    fn parent_of(name: &str) -> &str {
        match name.rfind('/') {
            Some(i) => &name[..i],
            None => "",
        }
    }

    pub fn is_dir(&self, inner: &str) -> bool {
        inner.is_empty() || self.entries.iter().any(|e| e.is_dir && e.name == inner)
    }

    /// 內部資料夾 inner 的直接子項目，轉成以虛擬路徑表示的 Entry。
    pub fn children(&self, inner: &str) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|e| Self::parent_of(&e.name) == inner)
            .map(|e| Entry {
                path: self.virtual_path(&e.name).into_boxed_path(),
                is_dir: e.is_dir,
                size: e.size,
                modified: e.modified,
                hidden: false,
            })
            .collect()
    }

    pub fn virtual_path(&self, inner: &str) -> PathBuf {
        let mut p = self.zip_path.clone();
        for part in inner.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    }

    /// 讀出單一檔案內容（最多 cap 位元組）。
    pub fn read(&self, inner: &str, cap: u64) -> Result<Vec<u8>, String> {
        let e = self.entries.iter().find(|e| !e.is_dir && e.name == inner).ok_or("壓縮檔內找不到該檔案")?;
        let f = std::fs::File::open(&self.zip_path).map_err(|e| e.to_string())?;
        let mut ar = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| e.to_string())?;
        let z = ar.by_index(e.index).map_err(|e| format!("無法讀取：{}", e))?;
        let mut out = Vec::with_capacity(e.size.min(cap) as usize);
        z.take(cap).read_to_end(&mut out).map_err(|e| format!("解壓失敗：{}", e))?;
        Ok(out)
    }
}

#[derive(Default, Debug)]
pub struct ExtractReport {
    pub files: u64,
    pub skipped_existing: u64,
    pub cancelled: bool,
}

/// 解壓縮整個 zip 到 dest（已存在的檔案略過，不覆蓋）。防止 zip-slip。
pub fn extract_all(zip_path: &Path, dest: &Path, ctl: &OpCtl) -> Result<ExtractReport, String> {
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut ar = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| format!("不是有效的 zip：{}", e))?;
    let mut total = 0u64;
    for i in 0..ar.len() {
        if let Ok(z) = ar.by_index_raw(i) {
            total += z.size();
        }
    }
    ctl.add_total(ar.len() as u64, total);
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut rep = ExtractReport::default();
    let mut buf = vec![0u8; 1 << 20];
    for i in 0..ar.len() {
        if ctl.checkpoint() {
            rep.cancelled = true;
            break;
        }
        let mut z = ar.by_index(i).map_err(|e| e.to_string())?;
        let rel = match z.enclosed_name() {
            Some(r) => r,
            None => continue, // 危險路徑（../ 或絕對路徑）直接略過
        };
        let out = dest.join(&rel);
        if z.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            ctl.done_files.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        ctl.set_current(&rel.to_string_lossy());
        if out.symlink_metadata().is_ok() {
            rep.skipped_existing += 1;
            ctl.done_bytes.fetch_add(z.size(), Ordering::Relaxed);
            ctl.done_files.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        loop {
            if ctl.checkpoint() {
                drop(w);
                let _ = std::fs::remove_file(&out);
                rep.cancelled = true;
                return Ok(rep);
            }
            let n = z.read(&mut buf).map_err(|e| format!("解壓失敗：{}", e))?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            ctl.done_bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        ctl.done_files.fetch_add(1, Ordering::Relaxed);
        rep.files += 1;
    }
    Ok(rep)
}

/// 把 srcs（檔案或資料夾）壓縮成 dest_zip。取消時刪掉未完成的 zip。
pub fn compress(srcs: &[PathBuf], dest_zip: &Path, ctl: &OpCtl) -> Result<bool, String> {
    for s in srcs {
        let (f, b) = crate::ops::measure(s);
        ctl.add_total(f, b);
    }
    let file = std::fs::File::create(dest_zip).map_err(|e| e.to_string())?;
    let mut zw = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(false);
    let mut buf = vec![0u8; 1 << 20];
    let mut stack: Vec<(PathBuf, String)> = Vec::new();
    for s in srcs {
        let name = s.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        stack.push((s.clone(), name));
    }
    let res: Result<bool, String> = (|| {
        while let Some((p, rel)) = stack.pop() {
            if ctl.checkpoint() {
                return Ok(false);
            }
            if p == dest_zip {
                continue;
            }
            let md = std::fs::symlink_metadata(&p).map_err(|e| e.to_string())?;
            if md.is_dir() {
                zw.add_directory(format!("{}/", rel), opts).map_err(|e| e.to_string())?;
                let mut kids: Vec<_> = std::fs::read_dir(&p).map_err(|e| e.to_string())?.flatten().collect();
                kids.sort_by_key(|k| std::cmp::Reverse(k.file_name()));
                for k in kids {
                    stack.push((k.path(), format!("{}/{}", rel, k.file_name().to_string_lossy())));
                }
            } else {
                ctl.set_current(&rel);
                let o = if md.len() >= 0xFFFF_0000 { opts.large_file(true) } else { opts };
                zw.start_file(rel.as_str(), o).map_err(|e| e.to_string())?;
                let mut r = std::fs::File::open(&p).map_err(|e| e.to_string())?;
                loop {
                    if ctl.checkpoint() {
                        return Ok(false);
                    }
                    let n = r.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    zw.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    ctl.done_bytes.fetch_add(n as u64, Ordering::Relaxed);
                }
                ctl.done_files.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(true)
    })();
    match res {
        Ok(true) => {
            zw.finish().map_err(|e| e.to_string())?;
            Ok(true)
        }
        other => {
            drop(zw);
            // 只刪除自己剛建立、未完成的 zip
            let _ = std::fs::remove_file(dest_zip);
            other
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zip_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        std::fs::create_dir_all(src.join("資料夾/深層")).unwrap();
        std::fs::write(src.join("讀我.txt"), "哈囉 zip").unwrap();
        std::fs::write(src.join("資料夾/a.rs"), "fn main(){}").unwrap();
        std::fs::write(src.join("資料夾/深層/big.bin"), vec![5u8; 3 << 20]).unwrap();
        let z = d.path().join("out.zip");
        let ctl = OpCtl::default();
        assert!(compress(&[src.join("讀我.txt"), src.join("資料夾")], &z, &ctl).unwrap());
        assert_eq!(ctl.done_bytes.load(Ordering::Relaxed), ctl.total_bytes.load(Ordering::Relaxed));
        assert!(std::fs::metadata(&z).unwrap().len() < 100_000, "deflate 應壓縮重複資料");

        let idx = ZipIndex::open(&z).unwrap();
        let mut root: Vec<String> = idx.children("").iter().map(|e| e.name().into_owned()).collect();
        root.sort();
        assert_eq!(root, vec!["讀我.txt", "資料夾"]);
        let sub = idx.children("資料夾");
        assert_eq!(sub.len(), 2);
        assert!(idx.is_dir("資料夾/深層") && !idx.is_dir("讀我.txt"));
        assert_eq!(idx.read("讀我.txt", 1 << 20).unwrap(), "哈囉 zip".as_bytes());
        assert_eq!(idx.read("資料夾/深層/big.bin", 100).unwrap().len(), 100);
        // 虛擬路徑可以反解
        let vp = idx.virtual_path("資料夾/a.rs");
        assert_eq!(split_zip_path(&vp), Some((z.clone(), "資料夾/a.rs".to_string())));
        assert_eq!(split_zip_path(&z), Some((z.clone(), String::new())));
        assert_eq!(split_zip_path(&src), None);

        // 解壓縮；第二次解到同處時已存在的檔案略過
        let out = d.path().join("解出");
        let rep = extract_all(&z, &out, &OpCtl::default()).unwrap();
        assert_eq!(rep.files, 3);
        assert_eq!(std::fs::read_to_string(out.join("讀我.txt")).unwrap(), "哈囉 zip");
        assert_eq!(std::fs::metadata(out.join("資料夾/深層/big.bin")).unwrap().len(), 3 << 20);
        std::fs::write(out.join("讀我.txt"), "使用者改過").unwrap();
        let rep = extract_all(&z, &out, &OpCtl::default()).unwrap();
        assert_eq!(rep.skipped_existing, 3);
        assert_eq!(std::fs::read_to_string(out.join("讀我.txt")).unwrap(), "使用者改過");

        // 取消壓縮：不留下半成品
        let ctl = OpCtl::default();
        ctl.cancel.store(true, Ordering::Relaxed);
        let z2 = d.path().join("cancel.zip");
        assert!(!compress(&[src.clone()], &z2, &ctl).unwrap());
        assert!(!z2.exists());
    }
    #[test]
    fn zip_slip_and_implied_dirs() {
        let d = tempfile::tempdir().unwrap();
        let z = d.path().join("evil.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&z).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("../escape.txt", o).unwrap();
            w.write_all(b"bad").unwrap();
            w.start_file("a/b/c.txt", o).unwrap(); // 沒有明確的資料夾項目
            w.write_all(b"ok").unwrap();
            w.finish().unwrap();
        }
        let idx = ZipIndex::open(&z).unwrap();
        assert_eq!(idx.children("").len(), 1);
        assert_eq!(idx.children("a")[0].name(), "b");
        assert!(idx.children("a")[0].is_dir);
        let out = d.path().join("x");
        extract_all(&z, &out, &OpCtl::default()).unwrap();
        assert!(!d.path().join("escape.txt").exists());
        assert!(out.join("a/b/c.txt").exists());
    }
}

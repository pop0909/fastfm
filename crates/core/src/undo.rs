//! 復原：最後一次移動、重新命名、新增資料夾／檔案、複製、送資源回收筒。
//! 移動與重新命名可以「取消復原」（再做一次）。
//! 新增資料夾的復原只會在資料夾仍是空的時候，把它送到資源回收筒（需由 UI 確認）。
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum UndoRec {
    /// (原位置, 新位置)
    Moved(Vec<(PathBuf, PathBuf)>),
    Renamed { from: PathBuf, to: PathBuf },
    NewFolder(PathBuf),
    /// 新增的檔案與建立時的大小（被修改過就不復原）
    NewFile { path: PathBuf, len: u64 },
    /// 複製出來的新項目（復原＝送資源回收筒）
    Copied(Vec<PathBuf>),
    /// 送到資源回收筒的項目原路徑（復原＝從回收筒還原，由 app 處理）
    Trashed(Vec<PathBuf>),
}

impl UndoRec {
    pub fn describe(&self) -> String {
        match self {
            UndoRec::Moved(v) => format!("移動 {} 個項目", v.len()),
            UndoRec::Renamed { from, .. } => {
                format!("重新命名「{}」", from.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())
            }
            UndoRec::NewFolder(p) => {
                format!("新增資料夾「{}」", p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())
            }
            UndoRec::NewFile { path, .. } => {
                format!("新增「{}」", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())
            }
            UndoRec::Copied(v) => format!("複製 {} 個項目", v.len()),
            UndoRec::Trashed(v) => format!("刪除 {} 個項目", v.len()),
        }
    }
    /// 復原前是否需要使用者確認（會送資源回收筒）。
    pub fn needs_confirm(&self) -> bool {
        matches!(self, UndoRec::NewFolder(_) | UndoRec::NewFile { .. } | UndoRec::Copied(_))
    }
    /// 「取消復原」要做的事：只有移動與重新命名可以再做一次
    pub fn inverse(&self) -> Option<UndoRec> {
        match self {
            UndoRec::Moved(v) => Some(UndoRec::Moved(v.iter().map(|(a, b)| (b.clone(), a.clone())).collect())),
            UndoRec::Renamed { from, to } => Some(UndoRec::Renamed { from: to.clone(), to: from.clone() }),
            _ => None,
        }
    }
}

fn move_back(from_now: &Path, to_orig: &Path) -> Result<(), String> {
    if to_orig.symlink_metadata().is_ok() {
        return Err(format!("原位置已有同名項目：{}", to_orig.display()));
    }
    if from_now.symlink_metadata().is_err() {
        return Err(format!("找不到 {}（可能已被移動或刪除）", from_now.display()));
    }
    if let Some(parent) = to_orig.parent() {
        if !parent.is_dir() {
            return Err(format!("原資料夾不存在：{}", parent.display()));
        }
    }
    match std::fs::rename(from_now, to_orig) {
        Ok(()) => Ok(()),
        Err(_) => {
            let ctl = crate::ops::OpCtl::default();
            crate::ops::copy_tree(from_now, to_orig, &ctl).map_err(|e| e.to_string())?;
            crate::fsops::trash_many(&[from_now.to_path_buf()])
        }
    }
}

/// 執行復原，回傳狀態訊息。
pub fn undo(rec: &UndoRec) -> Result<String, String> {
    match rec {
        UndoRec::Moved(v) => {
            let mut errs = vec![];
            let mut ok = 0;
            for (orig, now) in v.iter().rev() {
                match move_back(now, orig) {
                    Ok(()) => ok += 1,
                    Err(e) => errs.push(e),
                }
            }
            if errs.is_empty() {
                Ok(format!("已復原移動（{} 個項目）", ok))
            } else {
                Err(format!("已復原 {} 個，{} 個失敗：{}", ok, errs.len(), errs[0]))
            }
        }
        UndoRec::Renamed { from, to } => move_back(to, from).map(|_| "已復原重新命名".into()),
        UndoRec::NewFolder(p) => {
            let empty = std::fs::read_dir(p).map_err(|e| e.to_string())?.next().is_none();
            if !empty {
                return Err("資料夾已有內容，不復原（避免誤刪）".into());
            }
            crate::fsops::trash_many(&[p.clone()]).map(|_| "已把新資料夾送到資源回收筒".into())
        }
        UndoRec::NewFile { path, len } => {
            let m = std::fs::metadata(path).map_err(|_| format!("找不到 {}", path.display()))?;
            if m.len() != *len {
                return Err("檔案已被修改，不復原（避免誤刪）".into());
            }
            crate::fsops::trash_many(&[path.clone()]).map(|_| "已把新檔案送到資源回收筒".into())
        }
        UndoRec::Copied(v) => {
            let live: Vec<PathBuf> = v.iter().filter(|p| p.symlink_metadata().is_ok()).cloned().collect();
            if live.is_empty() {
                return Err("複製出來的項目已經不在了".into());
            }
            crate::fsops::trash_many(&live).map(|_| format!("已把複製的 {} 個項目送到資源回收筒", live.len()))
        }
        UndoRec::Trashed(_) => Err("請從資源回收筒還原".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn undo_move_and_rename() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        std::fs::create_dir_all(a.join("folder")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f.txt"), "1").unwrap();
        std::fs::write(a.join("folder/in.txt"), "2").unwrap();
        let mut moved = vec![];
        for n in ["f.txt", "folder"] {
            let to = crate::fsops::move_into(&a.join(n), &b).unwrap();
            moved.push((a.join(n), to));
        }
        let rec = UndoRec::Moved(moved);
        assert!(!rec.needs_confirm());
        assert_eq!(rec.describe(), "移動 2 個項目");
        undo(&rec).unwrap();
        assert!(a.join("f.txt").exists() && a.join("folder/in.txt").exists());
        assert!(!b.join("f.txt").exists());
        // 再復原一次：來源已不在 → 錯誤，不會亂動
        assert!(undo(&rec).is_err());
        // 重新命名
        let to = crate::fsops::rename_one(&a.join("f.txt"), "g.txt").unwrap();
        let rec = UndoRec::Renamed { from: a.join("f.txt"), to };
        undo(&rec).unwrap();
        assert!(a.join("f.txt").exists() && !a.join("g.txt").exists());
        // 原位置被佔用時不覆蓋
        std::fs::write(a.join("g.txt"), "x").unwrap();
        let rec = UndoRec::Renamed { from: a.join("g.txt"), to: a.join("f.txt") };
        assert!(undo(&rec).is_err());
        assert_eq!(std::fs::read_to_string(a.join("f.txt")).unwrap(), "1");
        // 新資料夾：有內容時拒絕
        let rec = UndoRec::NewFolder(a.join("folder"));
        assert!(rec.needs_confirm());
        assert!(undo(&rec).is_err());
        assert!(a.join("folder/in.txt").exists());
    }
}

/// 「復原刪除」：在回收筒清單裡找出這些原路徑最近一次被刪除的項目
pub fn match_bin(items: &[crate::recycle::BinItem], paths: &[PathBuf]) -> Vec<crate::recycle::BinItem> {
    let mut out: Vec<crate::recycle::BinItem> = vec![];
    for p in paths {
        let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else { continue };
        let name = name.to_string_lossy();
        let best = items
            .iter()
            .filter(|it| it.name.eq_ignore_ascii_case(&name) && same_dir(&it.original_parent, parent))
            .max_by_key(|it| it.deleted);
        if let Some(b) = best {
            if !out.iter().any(|o| o.id == b.id) {
                out.push(b.clone());
            }
        }
    }
    out
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    n(a) == n(b)
}

#[cfg(test)]
mod tests2 {
    use super::*;
    use crate::recycle::BinItem;

    fn bi(id: &str, parent: &str, name: &str, deleted: i64) -> BinItem {
        BinItem { id: id.into(), name: name.into(), original_parent: parent.into(), deleted, size: Some(1), is_dir: false }
    }

    #[test]
    fn match_bin_picks_latest() {
        let items = vec![bi("1", "/a", "x.txt", 10), bi("2", "/a/", "X.TXT", 20), bi("3", "/b", "x.txt", 30), bi("4", "/a", "y.txt", 5)];
        let m = match_bin(&items, &[PathBuf::from("/a/x.txt"), PathBuf::from("/a/y.txt"), PathBuf::from("/a/zz")]);
        let ids: Vec<_> = m.iter().map(|b| b.id.to_string_lossy().into_owned()).collect();
        assert_eq!(ids, ["2", "4"]);
    }

    #[test]
    fn inverse_and_new_file() {
        let r = UndoRec::Renamed { from: "/a".into(), to: "/b".into() };
        assert_eq!(r.inverse(), Some(UndoRec::Renamed { from: "/b".into(), to: "/a".into() }));
        assert_eq!(UndoRec::Copied(vec![]).inverse(), None);
        assert!(UndoRec::Copied(vec![]).needs_confirm());
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("n.txt");
        std::fs::write(&f, b"abc").unwrap();
        let e = undo(&UndoRec::NewFile { path: f.clone(), len: 0 }).unwrap_err();
        assert!(e.contains("修改"));
        assert!(f.exists());
        // 移動→復原→取消復原
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        std::fs::write(&a, b"1").unwrap();
        std::fs::rename(&a, &b).unwrap();
        let rec = UndoRec::Renamed { from: a.clone(), to: b.clone() };
        undo(&rec).unwrap();
        assert!(a.exists() && !b.exists());
        undo(&rec.inverse().unwrap()).unwrap();
        assert!(b.exists() && !a.exists());
    }
}

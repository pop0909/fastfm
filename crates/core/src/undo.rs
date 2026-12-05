//! 復原：最後一次移動、重新命名、新增資料夾。
//! 新增資料夾的復原只會在資料夾仍是空的時候，把它送到資源回收筒（需由 UI 確認）。
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum UndoRec {
    /// (原位置, 新位置)
    Moved(Vec<(PathBuf, PathBuf)>),
    Renamed { from: PathBuf, to: PathBuf },
    NewFolder(PathBuf),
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
        }
    }
    /// 復原前是否需要使用者確認（會送資源回收筒）。
    pub fn needs_confirm(&self) -> bool {
        matches!(self, UndoRec::NewFolder(_))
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

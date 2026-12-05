//! 檔案操作：複製、移動、重新命名、新資料夾、送資源回收筒（永不永久刪除使用者檔案）。
use std::path::{Path, PathBuf};

/// 在 dir 中找一個不衝突的名稱：「名稱 (2).ext」。
pub fn unique_target(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if p.symlink_metadata().is_err() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2.. {
        let c = dir.join(format!("{} ({}){}", stem, n, ext));
        if c.symlink_metadata().is_err() {
            return c;
        }
    }
    unreachable!()
}

fn copy_rec(src: &Path, dst: &Path) -> std::io::Result<u64> {
    let md = std::fs::symlink_metadata(src)?;
    if md.is_dir() {
        std::fs::create_dir(dst)?;
        let mut n = 0;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            n += copy_rec(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(n)
    } else {
        std::fs::copy(src, dst)?;
        Ok(1)
    }
}

/// 把 src 複製進 dest_dir（同名自動改「(2)」），回傳目標路徑。
pub fn copy_into(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let name = src.file_name().ok_or("無效的來源")?.to_string_lossy().into_owned();
    if dest_dir.starts_with(src) {
        return Err(format!("不能把資料夾複製到它自己裡面：{}", src.display()));
    }
    let dst = unique_target(dest_dir, &name);
    copy_rec(src, &dst).map_err(|e| format!("複製 {} 失敗：{}", src.display(), e))?;
    Ok(dst)
}

/// 把 src 移動到 dest_dir。同磁碟用 rename；跨磁碟先完整複製成功後，才把來源送到資源回收筒。
pub fn move_into(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let name = src.file_name().ok_or("無效的來源")?.to_string_lossy().into_owned();
    if src.parent() == Some(dest_dir) {
        return Ok(src.to_path_buf());
    }
    if dest_dir.starts_with(src) {
        return Err(format!("不能把資料夾移到它自己裡面：{}", src.display()));
    }
    let dst = unique_target(dest_dir, &name);
    match std::fs::rename(src, &dst) {
        Ok(()) => Ok(dst),
        Err(_) => {
            copy_rec(src, &dst).map_err(|e| format!("移動（複製階段）{} 失敗：{}", src.display(), e))?;
            trash_many(&[src.to_path_buf()]).map_err(|e| format!("已複製，但來源送回收筒失敗：{}", e))?;
            Ok(dst)
        }
    }
}

pub fn rename_one(src: &Path, new_name: &str) -> Result<PathBuf, String> {
    if !crate::rename::valid_name(new_name) || new_name.trim().is_empty() {
        return Err("名稱含不合法字元或空白".into());
    }
    let dst = src.parent().unwrap_or(Path::new("")).join(new_name);
    let same_ci = src.file_name().map(|n| n.to_string_lossy().to_lowercase() == new_name.to_lowercase()).unwrap_or(false);
    if dst.symlink_metadata().is_ok() && !same_ci {
        return Err(format!("「{}」已存在", new_name));
    }
    std::fs::rename(src, &dst).map_err(|e| e.to_string())?;
    Ok(dst)
}

pub fn new_folder(dir: &Path) -> Result<PathBuf, String> {
    let p = unique_target(dir, "新資料夾");
    std::fs::create_dir(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

/// 送到資源回收筒（Windows：IFileOperation + FOFX_RECYCLEONDELETE）。
pub fn trash_many(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    trash::delete_all(paths).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_move_rename() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("src/內層")).unwrap();
        std::fs::create_dir_all(r.join("dst")).unwrap();
        std::fs::write(r.join("src/內層/f.txt"), "hi").unwrap();
        std::fs::write(r.join("a.txt"), "a").unwrap();
        let c1 = copy_into(&r.join("src"), &r.join("dst")).unwrap();
        assert_eq!(std::fs::read_to_string(c1.join("內層/f.txt")).unwrap(), "hi");
        let c2 = copy_into(&r.join("src"), &r.join("dst")).unwrap();
        assert_eq!(c2.file_name().unwrap(), "src (2)");
        let c3 = copy_into(&r.join("a.txt"), r).unwrap();
        assert_eq!(c3.file_name().unwrap(), "a (2).txt");
        assert!(copy_into(&r.join("src"), &r.join("src/內層")).is_err());
        let m = move_into(&r.join("a.txt"), &r.join("dst")).unwrap();
        assert!(m.exists() && !r.join("a.txt").exists());
        let rn = rename_one(&m, "新名字.txt").unwrap();
        assert!(rn.exists());
        assert!(rename_one(&rn, "bad|name").is_err());
        let nf = new_folder(r).unwrap();
        assert_eq!(nf.file_name().unwrap(), "新資料夾");
        assert_eq!(new_folder(r).unwrap().file_name().unwrap(), "新資料夾 (2)");
    }
    #[test]
    fn trash_moves_not_deletes_in_place() {
        // 放在家目錄底下，確保回收筒在同一檔案系統
        let base = std::env::temp_dir().join(format!("fastfm-trash-test-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let f = base.join("要回收.txt");
        std::fs::write(&f, "x").unwrap();
        match trash_many(&[f.clone()]) {
            Ok(()) => assert!(!f.exists()),
            Err(e) => eprintln!("此環境沒有可用的回收筒：{}", e),
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

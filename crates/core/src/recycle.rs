//! 資源回收筒：列出、還原（衝突時詢問）、永久刪除。
//! 透過 `RecycleBin` 抽象，Windows 用系統回收筒（trash crate／Shell API），測試用假的。
use crate::ops::Conflict;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct BinItem {
    /// 系統識別碼（Windows：Shell 解析名稱；Linux：.trashinfo 路徑）
    pub id: std::ffi::OsString,
    pub name: String,
    pub original_parent: PathBuf,
    /// 刪除時間（unix 秒）
    pub deleted: i64,
    /// 檔案大小；資料夾為 None
    pub size: Option<u64>,
    pub is_dir: bool,
}

impl BinItem {
    pub fn original_path(&self) -> PathBuf {
        self.original_parent.join(&self.name)
    }
}

pub trait RecycleBin: Send + Sync {
    fn list(&self) -> Result<Vec<BinItem>, String>;
    /// 還原到 original_parent/name（呼叫端已確認目的地不存在）
    fn restore(&self, items: &[BinItem]) -> Result<(), String>;
    /// 永久刪除（只用在回收筒內的「永久刪除」與「清空」）
    fn purge(&self, items: &[BinItem]) -> Result<(), String>;
    /// 把項目「搬出」到 parent/name（拖放到資料夾）：用原始名稱落地、離開回收筒（`$I` 一併移除）。
    /// 呼叫端已確認目的地不存在。Ok(false)＝取消。不支援的回收筒回傳錯誤。
    fn restore_to(&self, _item: &BinItem, _parent: &Path, _name: &str, _ctl: &crate::ops::OpCtl) -> Result<bool, String> {
        Err("這個資源回收筒不支援拖放還原".into())
    }
}

#[derive(Default, Debug)]
pub struct RestoreReport {
    pub restored: Vec<PathBuf>,
    pub skipped: usize,
    pub errors: Vec<String>,
    /// 保留兩者時改用的新名稱（原名, 新名）
    pub renamed: Vec<(String, String)>,
    /// 權限不足、使用者同意以系統管理員執行的項目（項目, 完整目標路徑）
    pub elevate: Vec<(BinItem, PathBuf)>,
}

/// 同資料夾內不重複的名稱：a.txt → a (2).txt
pub fn unique_name(parent: &Path, name: &str, exists: &dyn Fn(&Path) -> bool) -> String {
    if !exists(&parent.join(name)) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..10_000 {
        let cand = format!("{} ({}){}", stem, n, ext);
        if !exists(&parent.join(&cand)) {
            return cand;
        }
    }
    format!("{} ({}){}", stem, std::process::id(), ext)
}

/// 逐一還原。目的地已有同名項目時呼叫 `ask`：
/// 取代＝先把現有的送回收筒（`trash_existing`）再還原；略過；保留兩者＝改名還原。
pub fn restore_items(
    bin: &dyn RecycleBin,
    items: &[BinItem],
    exists: &dyn Fn(&Path) -> bool,
    ask: &mut dyn FnMut(&BinItem, &Path) -> Conflict,
    trash_existing: &mut dyn FnMut(&Path) -> Result<(), String>,
    cancel: &dyn Fn() -> bool,
) -> RestoreReport {
    restore_items_to(bin, items, None, exists, ask, trash_existing, &crate::ops::OpCtl::default(), &|| cancel(), &mut |_, _| crate::elevate::Denied::Skip)
}

/// 同 restore_items；`dest` 有值＝拖放到那個資料夾（用原始名稱落地，不是還原到原位置）。
/// 遇到權限不足呼叫 `denied(項目, 目標)`：Elevate＝收進 report.elevate、Skip、Cancel。
#[allow(clippy::too_many_arguments)]
pub fn restore_items_to(
    bin: &dyn RecycleBin,
    items: &[BinItem],
    dest: Option<&Path>,
    exists: &dyn Fn(&Path) -> bool,
    ask: &mut dyn FnMut(&BinItem, &Path) -> Conflict,
    trash_existing: &mut dyn FnMut(&Path) -> Result<(), String>,
    ctl: &crate::ops::OpCtl,
    cancel: &dyn Fn() -> bool,
    denied: &mut dyn FnMut(&BinItem, &Path) -> crate::elevate::Denied,
) -> RestoreReport {
    let mut rep = RestoreReport::default();
    for it in items {
        if cancel() {
            break;
        }
        let parent: PathBuf = dest.map(|d| d.to_path_buf()).unwrap_or_else(|| it.original_parent.clone());
        let target = parent.join(&it.name);
        let mut item = it.clone();
        if exists(&target) {
            match ask(it, &target) {
                Conflict::Skip => {
                    rep.skipped += 1;
                    continue;
                }
                Conflict::Replace => {
                    if let Err(e) = trash_existing(&target) {
                        rep.errors.push(format!("{}：無法把現有項目送回收筒（{}）", it.name, e));
                        continue;
                    }
                }
                Conflict::KeepBoth => {
                    let n = unique_name(&parent, &it.name, exists);
                    rep.renamed.push((it.name.clone(), n.clone()));
                    item.name = n;
                }
            }
        }
        let res = match dest {
            None => bin.restore(std::slice::from_ref(&item)).map(|_| true),
            Some(d) => bin.restore_to(&item, d, &item.name, ctl),
        };
        match res {
            Ok(true) => rep.restored.push(parent.join(&item.name)),
            Ok(false) => break, // 取消
            Err(e) if dest.is_some() && crate::elevate::is_denied_msg(&e) => match denied(&item, &parent.join(&item.name)) {
                crate::elevate::Denied::Elevate => rep.elevate.push((item.clone(), parent.join(&item.name))),
                crate::elevate::Denied::Skip => rep.skipped += 1,
                crate::elevate::Denied::Cancel => break,
            },
            Err(e) => rep.errors.push(format!("{}：{}", it.name, e)),
        }
    }
    rep
}

/// 系統資源回收筒（Windows／Linux freedesktop）
pub struct SysBin;

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
mod sys {
    use super::*;
    use trash::os_limited;
    use trash::TrashItem;

    fn to_item(t: &TrashItem) -> BinItem {
        let md = os_limited::metadata(t).ok();
        let (size, is_dir) = match md.map(|m| m.size) {
            Some(trash::TrashItemSize::Bytes(b)) => (Some(b), false),
            Some(trash::TrashItemSize::Entries(_)) => (None, true),
            None => (None, false),
        };
        BinItem {
            id: t.id.clone(),
            name: t.name.to_string_lossy().into_owned(),
            original_parent: t.original_parent.clone(),
            deleted: t.time_deleted,
            size,
            is_dir,
        }
    }
    fn to_trash(b: &BinItem) -> TrashItem {
        TrashItem { id: b.id.clone(), name: b.name.clone().into(), original_parent: b.original_parent.clone(), time_deleted: b.deleted }
    }

    impl RecycleBin for SysBin {
        fn list(&self) -> Result<Vec<BinItem>, String> {
            // Windows：直接讀 $I 檔（快），讀不到才走 Shell 列舉
            #[cfg(windows)]
            if let Some(v) = crate::rbin::list_fast() {
                return Ok(v);
            }
            let v = os_limited::list().map_err(|e| e.to_string())?;
            Ok(v.iter().map(to_item).collect())
        }
        fn restore(&self, items: &[BinItem]) -> Result<(), String> {
            let items = resolve(items)?;
            os_limited::restore_all(items).map_err(|e| match e {
                trash::Error::RestoreCollision { path, .. } => format!("目的地已有同名項目：{}", path.display()),
                e => e.to_string(),
            })
        }
        fn purge(&self, items: &[BinItem]) -> Result<(), String> {
            let items = resolve(items)?;
            os_limited::purge_all(items).map_err(|e| e.to_string())
        }
        fn restore_to(&self, item: &BinItem, parent: &Path, name: &str, ctl: &crate::ops::OpCtl) -> Result<bool, String> {
            #[cfg(windows)]
            {
                // 項目 id 就是實體 $R 路徑：直接搬出並移除 $I（不經 Shell，瞬間完成）
                if !crate::rbin::is_bin_r_path(&item.id) {
                    return Err(format!("找不到「{}」在資源回收筒內的位置", item.name));
                }
                crate::rbin::move_r_out(Path::new(&item.id), &parent.join(name), ctl).map_err(|e| e.to_string())
            }
            #[cfg(not(windows))]
            {
                let _ = (item, parent, name, ctl);
                Err("只支援 Windows".into())
            }
        }
    }

    /// 快速列出的項目 id 是實體 $R 路徑；還原／永久刪除要用 Shell 的項目，依 $R 檔名對應回去。
    /// 走 Shell 的慢速列表（自我測試比對用）
    pub fn shell_list() -> Result<Vec<BinItem>, String> {
        let v = os_limited::list().map_err(|e| e.to_string())?;
        Ok(v.iter().map(to_item).collect())
    }

    #[cfg(windows)]
    fn resolve(items: &[BinItem]) -> Result<Vec<TrashItem>, String> {
        // Shell 的項目 id 就是實體 $R 路徑（實機確認：C:\$Recycle.Bin\<SID>\$Rxxxx.ext）→ 直接用，不必再列一次
        if items.iter().all(|it| crate::rbin::is_bin_r_path(&it.id) && std::path::Path::new(&it.id).symlink_metadata().is_ok()) {
            return Ok(items.iter().map(to_trash).collect());
        }
        let all = os_limited::list().map_err(|e| e.to_string())?;
        let mut out = vec![];
        for it in items {
            let rn = crate::rbin::r_name(&it.id);
            let hit = all.iter().find(|t| t.id == it.id).or_else(|| all.iter().find(|t| !rn.is_empty() && crate::rbin::r_name(&t.id) == rn));
            match hit {
                Some(t) => {
                    let mut t = t.clone();
                    // 「兩者都保留」時還原成新名稱
                    t.name = it.name.clone().into();
                    t.original_parent = it.original_parent.clone();
                    out.push(t);
                }
                None => return Err(format!("資源回收筒內找不到「{}」（可能已被還原或清除）", it.name)),
            }
        }
        Ok(out)
    }
    #[cfg(not(windows))]
    fn resolve(items: &[BinItem]) -> Result<Vec<TrashItem>, String> {
        Ok(items.iter().map(to_trash).collect())
    }
}

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
pub use sys::shell_list;

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
impl RecycleBin for SysBin {
    fn list(&self) -> Result<Vec<BinItem>, String> {
        Err("此平台不支援".into())
    }
    fn restore(&self, _: &[BinItem]) -> Result<(), String> {
        Err("此平台不支援".into())
    }
    fn purge(&self, _: &[BinItem]) -> Result<(), String> {
        Err("此平台不支援".into())
    }
}

/// 測試用的回收筒：項目內容存在 store 資料夾，還原就搬回原位
pub struct FakeBin {
    pub store: PathBuf,
    pub items: std::sync::Mutex<Vec<BinItem>>,
}

impl FakeBin {
    pub fn new(store: PathBuf) -> FakeBin {
        std::fs::create_dir_all(&store).ok();
        FakeBin { store, items: std::sync::Mutex::new(vec![]) }
    }
    /// 模擬「送到回收筒」
    pub fn put(&self, p: &Path, deleted: i64) -> std::io::Result<()> {
        let mut items = self.items.lock().unwrap();
        let id = format!("$R{:04}", items.len() + 1);
        let md = std::fs::metadata(p)?;
        std::fs::rename(p, self.store.join(&id))?;
        items.push(BinItem {
            id: id.into(),
            name: p.file_name().unwrap().to_string_lossy().into_owned(),
            original_parent: p.parent().unwrap().to_path_buf(),
            deleted,
            size: if md.is_dir() { None } else { Some(md.len()) },
            is_dir: md.is_dir(),
        });
        Ok(())
    }
}

impl RecycleBin for FakeBin {
    fn list(&self) -> Result<Vec<BinItem>, String> {
        Ok(self.items.lock().unwrap().clone())
    }
    fn restore(&self, items: &[BinItem]) -> Result<(), String> {
        let mut all = self.items.lock().unwrap();
        for it in items {
            let dst = it.original_path();
            if dst.exists() {
                return Err(format!("目的地已有同名項目：{}", dst.display()));
            }
            std::fs::create_dir_all(&it.original_parent).map_err(|e| e.to_string())?;
            std::fs::rename(self.store.join(&it.id), &dst).map_err(|e| e.to_string())?;
            all.retain(|x| x.id != it.id);
        }
        Ok(())
    }
    fn restore_to(&self, item: &BinItem, parent: &Path, name: &str, _ctl: &crate::ops::OpCtl) -> Result<bool, String> {
        let dst = parent.join(name);
        if dst.exists() {
            return Err(format!("目的地已有同名項目：{}", dst.display()));
        }
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        std::fs::rename(self.store.join(&item.id), &dst).map_err(|e| e.to_string())?;
        self.items.lock().unwrap().retain(|x| x.id != item.id);
        Ok(true)
    }
    fn purge(&self, items: &[BinItem]) -> Result<(), String> {
        let mut all = self.items.lock().unwrap();
        for it in items {
            let p = self.store.join(&it.id);
            if p.is_dir() {
                std::fs::remove_dir_all(&p).map_err(|e| e.to_string())?;
            } else {
                std::fs::remove_file(&p).map_err(|e| e.to_string())?;
            }
            all.retain(|x| x.id != it.id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names() {
        let ex = |p: &Path| p.ends_with("a.txt") || p.ends_with("a (2).txt") || p.ends_with("dir");
        assert_eq!(unique_name(Path::new("/x"), "a.txt", &ex), "a (3).txt");
        assert_eq!(unique_name(Path::new("/x"), "b.txt", &ex), "b.txt");
        assert_eq!(unique_name(Path::new("/x"), "dir", &ex), "dir (2)");
        assert_eq!(unique_name(Path::new("/x"), ".bashrc", &|p: &Path| p.ends_with(".bashrc")), ".bashrc (2)");
    }

    #[test]
    fn restore_with_conflicts() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let bin = FakeBin::new(d.path().join("bin"));
        for (n, c) in [("a.txt", "old-a"), ("b.txt", "old-b"), ("c.txt", "old-c"), ("d.txt", "old-d")] {
            std::fs::write(home.join(n), c).unwrap();
            bin.put(&home.join(n), 100).unwrap();
        }
        // 目的地又出現同名檔：a 取代、b 略過、c 保留兩者；d 沒衝突
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(home.join(n), "new").unwrap();
        }
        let items = bin.list().unwrap();
        let mut asked = vec![];
        let mut trashed = vec![];
        let rep = restore_items(
            &bin,
            &items,
            &|p: &Path| p.exists(),
            &mut |it, _| {
                asked.push(it.name.clone());
                match it.name.as_str() {
                    "a.txt" => Conflict::Replace,
                    "b.txt" => Conflict::Skip,
                    _ => Conflict::KeepBoth,
                }
            },
            &mut |p| {
                trashed.push(p.to_path_buf());
                bin.put(p, 200).map_err(|e| e.to_string())
            },
            &|| false,
        );
        assert_eq!(asked, vec!["a.txt", "b.txt", "c.txt"]);
        assert_eq!(rep.skipped, 1);
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
        assert_eq!(rep.restored.len(), 3);
        assert_eq!(std::fs::read_to_string(home.join("a.txt")).unwrap(), "old-a");
        assert_eq!(trashed, vec![home.join("a.txt")]);
        assert_eq!(std::fs::read_to_string(home.join("b.txt")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(home.join("c.txt")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(home.join("c (2).txt")).unwrap(), "old-c");
        assert_eq!(rep.renamed, vec![("c.txt".to_string(), "c (2).txt".to_string())]);
        assert_eq!(std::fs::read_to_string(home.join("d.txt")).unwrap(), "old-d");
        // 回收筒剩：被略過的 b，以及被取代而送進去的新 a
        let left: Vec<String> = bin.list().unwrap().into_iter().map(|i| i.name).collect();
        assert_eq!(left, vec!["b.txt", "a.txt"]);
    }

    #[test]
    fn twins_and_purge_and_cancel() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("h");
        std::fs::create_dir_all(&home).unwrap();
        let bin = FakeBin::new(d.path().join("bin"));
        std::fs::write(home.join("x.txt"), "1").unwrap();
        bin.put(&home.join("x.txt"), 1).unwrap();
        std::fs::write(home.join("x.txt"), "2").unwrap();
        bin.put(&home.join("x.txt"), 2).unwrap();
        // 同一批兩個同名：第二個會遇到衝突
        let items = bin.list().unwrap();
        let rep = restore_items(&bin, &items, &|p: &Path| p.exists(), &mut |_, _| Conflict::KeepBoth, &mut |_| Ok(()), &|| false);
        assert_eq!(rep.restored.len(), 2);
        assert!(home.join("x (2).txt").exists());
        // 永久刪除
        std::fs::write(home.join("y.txt"), "y").unwrap();
        bin.put(&home.join("y.txt"), 3).unwrap();
        let items = bin.list().unwrap();
        bin.purge(&items).unwrap();
        assert!(bin.list().unwrap().is_empty());
        assert!(!home.join("y.txt").exists());
        // 取消：一個都不還原
        std::fs::write(home.join("z.txt"), "z").unwrap();
        bin.put(&home.join("z.txt"), 4).unwrap();
        let items = bin.list().unwrap();
        let rep = restore_items(&bin, &items, &|p: &Path| p.exists(), &mut |_, _| Conflict::Skip, &mut |_| Ok(()), &|| true);
        assert!(rep.restored.is_empty());
        assert_eq!(bin.list().unwrap().len(), 1);
    }

    fn to_dest(bin: &FakeBin, dest: &Path, choice: Conflict) -> RestoreReport {
        let items = bin.list().unwrap();
        restore_items_to(bin, &items, Some(dest), &|p: &Path| p.exists(), &mut |_, _| choice, &mut |p| std::fs::remove_file(p).map_err(|e| e.to_string()), &crate::ops::OpCtl::default(), &|| false, &mut |_, _| crate::elevate::Denied::Skip)
    }

    #[test]
    fn drag_to_folder_multi_select_folder_original_names() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("h");
        let dest = d.path().join("dest");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let bin = FakeBin::new(d.path().join("bin"));
        std::fs::write(home.join("a.txt"), "A").unwrap();
        std::fs::write(home.join("吳 b.txt"), "B").unwrap();
        std::fs::create_dir_all(home.join("資料夾").join("sub")).unwrap();
        std::fs::write(home.join("資料夾").join("sub").join("x.txt"), "X").unwrap();
        for n in ["a.txt", "吳 b.txt", "資料夾"] {
            bin.put(&home.join(n), 1).unwrap();
        }
        let rep = to_dest(&bin, &dest, Conflict::Skip);
        assert_eq!(rep.restored.len(), 3, "{:?}", rep.errors);
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "A");
        assert_eq!(std::fs::read_to_string(dest.join("吳 b.txt")).unwrap(), "B");
        assert_eq!(std::fs::read_to_string(dest.join("資料夾").join("sub").join("x.txt")).unwrap(), "X");
        assert!(!home.join("a.txt").exists(), "是搬到拖放位置，不是回到原位");
        assert!(bin.list().unwrap().is_empty(), "三個項目都要離開回收筒");
    }

    #[test]
    fn drag_to_folder_name_collision_like_explorer() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("h");
        let dest = d.path().join("dest");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let bin = FakeBin::new(d.path().join("bin"));
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(home.join(n), format!("bin-{}", n)).unwrap();
            bin.put(&home.join(n), 1).unwrap();
            std::fs::write(dest.join(n), format!("old-{}", n)).unwrap();
        }
        let items = bin.list().unwrap();
        // a＝兩者都保留、b＝略過、c＝取代（既有的送去「回收筒」）
        let mut n = 0;
        let rep = restore_items_to(
            &bin,
            &items,
            Some(&dest),
            &|p: &Path| p.exists(),
            &mut |_, _| {
                n += 1;
                [Conflict::KeepBoth, Conflict::Skip, Conflict::Replace][n - 1]
            },
            &mut |p| std::fs::remove_file(p).map_err(|e| e.to_string()),
            &crate::ops::OpCtl::default(),
            &|| false,
            &mut |_, _| crate::elevate::Denied::Skip,
        );
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "old-a.txt", "既有的不被覆蓋");
        assert_eq!(std::fs::read_to_string(dest.join("a (2).txt")).unwrap(), "bin-a.txt", "保留兩者：原名加 (2)");
        assert_eq!(std::fs::read_to_string(dest.join("b.txt")).unwrap(), "old-b.txt");
        assert_eq!(std::fs::read_to_string(dest.join("c.txt")).unwrap(), "bin-c.txt");
        assert_eq!(rep.skipped, 1);
        assert_eq!(rep.renamed, vec![("a.txt".to_string(), "a (2).txt".to_string())]);
        // 只剩被略過的 b 還在回收筒
        let left: Vec<String> = bin.list().unwrap().into_iter().map(|i| i.name).collect();
        assert_eq!(left, vec!["b.txt"]);
    }

    #[test]
    fn drag_to_folder_denied_goes_to_elevate_list_or_cancels() {
        struct Deny(FakeBin);
        impl RecycleBin for Deny {
            fn list(&self) -> Result<Vec<BinItem>, String> {
                self.0.list()
            }
            fn restore(&self, i: &[BinItem]) -> Result<(), String> {
                self.0.restore(i)
            }
            fn purge(&self, i: &[BinItem]) -> Result<(), String> {
                self.0.purge(i)
            }
            fn restore_to(&self, _: &BinItem, _: &Path, _: &str, _: &crate::ops::OpCtl) -> Result<bool, String> {
                Err("Access is denied. (os error 5)".into())
            }
        }
        let d = tempfile::tempdir().unwrap();
        let bin = Deny(FakeBin::new(d.path().join("bin")));
        for n in ["a", "b"] {
            std::fs::write(d.path().join(n), "x").unwrap();
            bin.0.put(&d.path().join(n), 1).unwrap();
        }
        let items = bin.list().unwrap();
        let go = |choice: crate::elevate::Denied| {
            let mut c = Some(choice);
            restore_items_to(&bin, &items, Some(&d.path().join("dest")), &|_| false, &mut |_, _| Conflict::Skip, &mut |_| Ok(()), &crate::ops::OpCtl::default(), &|| false, &mut |_, _| c.take().unwrap_or(crate::elevate::Denied::Skip))
        };
        let rep = go(crate::elevate::Denied::Elevate);
        assert_eq!(rep.elevate.len(), 1);
        assert_eq!(rep.elevate[0].1, d.path().join("dest").join("a"));
        assert_eq!(rep.skipped, 1);
        let rep = go(crate::elevate::Denied::Cancel);
        assert!(rep.elevate.is_empty() && rep.restored.is_empty() && rep.errors.is_empty());
    }
}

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
}

#[derive(Default, Debug)]
pub struct RestoreReport {
    pub restored: Vec<PathBuf>,
    pub skipped: usize,
    pub errors: Vec<String>,
    /// 保留兩者時改用的新名稱（原名, 新名）
    pub renamed: Vec<(String, String)>,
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
    let mut rep = RestoreReport::default();
    for it in items {
        if cancel() {
            break;
        }
        let target = it.original_path();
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
                    let n = unique_name(&it.original_parent, &it.name, exists);
                    rep.renamed.push((it.name.clone(), n.clone()));
                    item.name = n;
                }
            }
        }
        match bin.restore(std::slice::from_ref(&item)) {
            Ok(()) => rep.restored.push(item.original_path()),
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
}

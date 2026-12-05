//! 詳細資料的額外欄位與「類型」名稱：背景讀取、只讀看得到的列、結果快取。
use crate::texcache::AsyncCache;
use crate::winshell::{self, ShellProps};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct PropCache {
    props: AsyncCache<PathBuf, ShellProps, ShellProps>,
    types: AsyncCache<String, String, String>,
}

impl Default for PropCache {
    fn default() -> Self {
        PropCache {
            props: AsyncCache::new(2, 20_000, 8 << 20, Arc::new(|p: &PathBuf| Some(winshell::file_props(p)))).with_init(winshell::com_init),
            types: AsyncCache::new(1, 2000, 1 << 20, Arc::new(|e: &String| winshell::type_name(e))).with_init(winshell::com_init),
        }
    }
}

impl PropCache {
    pub fn set_repaint(&mut self, ctx: &eframe::egui::Context) {
        let c = ctx.clone();
        let f: Arc<dyn Fn() + Send + Sync> = Arc::new(move || c.request_repaint());
        self.props.set_repaint(f.clone());
        self.types.set_repaint(f);
    }
    pub fn begin_frame(&mut self) {
        self.props.begin_frame(|_, v| {
            let sz = 160 + v.attrs.len() + v.dims.as_ref().map_or(0, |s| s.len()) + v.authors.as_ref().map_or(0, |s| s.len()) + v.title.as_ref().map_or(0, |s| s.len());
            Some((v, sz))
        });
        self.types.begin_frame(|_, v| {
            let sz = v.len() + 32;
            Some((v, sz))
        });
    }
    pub fn get(&mut self, p: &Path) -> Option<&ShellProps> {
        self.props.get(&p.to_path_buf())
    }
    /// Windows 的友善類型名稱（例如「Microsoft Word 文件」）；沒有就 None
    pub fn type_name(&mut self, ext: &str) -> Option<&String> {
        if !cfg!(windows) || ext.is_empty() {
            return None;
        }
        self.types.get(&ext.to_string())
    }
    /// 檔案變動後清掉（重新整理）
    pub fn invalidate(&mut self) {
        self.props.clear();
    }
}

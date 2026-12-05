//! 目前使用的資源回收筒（預設系統回收筒；自動化測試換成假的）。
use fastfm_core::recycle::{RecycleBin, SysBin};
use std::sync::{Arc, Mutex, OnceLock};

fn slot() -> &'static Mutex<Arc<dyn RecycleBin>> {
    static S: OnceLock<Mutex<Arc<dyn RecycleBin>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Arc::new(SysBin)))
}

pub fn bin() -> Arc<dyn RecycleBin> {
    slot().lock().unwrap().clone()
}

#[allow(dead_code)]
pub fn set_bin(b: Arc<dyn RecycleBin>) {
    *slot().lock().unwrap() = b;
}

//! 測試用：記錄重要元件的螢幕位置，讓自動測試能把「真的滑鼠事件」送到正確座標。
//! 平常 ENABLED=false，只多一次原子讀取，不配置記憶體。
use eframe::egui::Rect;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

pub static ENABLED: AtomicBool = AtomicBool::new(false);
// 每個執行緒各自一份：平行跑的測試不會互相覆蓋座標
thread_local! {
    static RECTS: std::cell::RefCell<HashMap<String, Rect>> = std::cell::RefCell::new(HashMap::new());
}

#[inline]
pub fn rec(name: impl FnOnce() -> String, r: Rect) {
    if ENABLED.load(Ordering::Relaxed) {
        RECTS.with(|m| m.borrow_mut().insert(name(), r));
    }
}

#[allow(dead_code)]
pub fn get(name: &str) -> Option<Rect> {
    RECTS.with(|m| m.borrow().get(name).copied())
}

#[allow(dead_code)]
pub fn clear() {
    RECTS.with(|m| m.borrow_mut().clear());
}

#[allow(dead_code)]
pub fn all_names() -> Vec<String> {
    RECTS.with(|m| m.borrow().keys().cloned().collect())
}

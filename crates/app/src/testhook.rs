//! 測試用：記錄重要元件的螢幕位置，讓自動測試能把「真的滑鼠事件」送到正確座標。
//! 平常 ENABLED=false，只多一次原子讀取，不配置記憶體。
use eframe::egui::Rect;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub static ENABLED: AtomicBool = AtomicBool::new(false);
static RECTS: Mutex<Option<HashMap<String, Rect>>> = Mutex::new(None);

#[inline]
pub fn rec(name: impl FnOnce() -> String, r: Rect) {
    if ENABLED.load(Ordering::Relaxed) {
        RECTS.lock().unwrap().get_or_insert_with(HashMap::new).insert(name(), r);
    }
}

#[allow(dead_code)]
pub fn get(name: &str) -> Option<Rect> {
    RECTS.lock().unwrap().as_ref().and_then(|m| m.get(name).copied())
}

#[allow(dead_code)]
pub fn clear() {
    if let Some(m) = RECTS.lock().unwrap().as_mut() {
        m.clear();
    }
}

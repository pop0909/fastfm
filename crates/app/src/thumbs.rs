//! 大圖示檢視的縮圖：只替看得到的項目排隊、2 條背景執行緒解碼、LRU 上限避免吃 RAM。
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};

const SIZE: u32 = 128;
const CAP: usize = 300; // 約 300 × 128×128×4 ≈ 19 MB 上限（實際縮圖多半更小）

enum Slot {
    Pending,
    Ready(TextureHandle),
    Failed,
}

type Queue = Arc<(Mutex<Vec<PathBuf>>, Condvar)>;

pub struct Thumbs {
    map: HashMap<PathBuf, Slot>,
    order: VecDeque<PathBuf>,
    queue: Queue,
    rx: mpsc::Receiver<(PathBuf, Option<ColorImage>)>,
    tx: mpsc::Sender<(PathBuf, Option<ColorImage>)>,
    started: bool,
}

pub fn wants_thumb(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
        || (cfg!(windows) && matches!(ext, "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "m4v" | "pdf" | "heic"))
}

fn make(p: &Path) -> Option<ColorImage> {
    if let Some(t) = crate::platform::shell_thumbnail(p, SIZE) {
        if !t.rgba.chunks_exact(4).all(|c| c == &t.rgba[..4]) {
            return Some(ColorImage::from_rgba_unmultiplied([t.w as usize, t.h as usize], &t.rgba));
        }
    }
    let len = std::fs::metadata(p).ok()?.len();
    if len > 64 * 1024 * 1024 {
        return None;
    }
    let r = image::ImageReader::open(p).ok()?.with_guessed_format().ok()?;
    let (w, h) = r.into_dimensions().ok()?;
    if w as u64 * h as u64 > 60_000_000 {
        return None;
    }
    let img = image::ImageReader::open(p).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let t = img.thumbnail(SIZE, SIZE).to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw()))
}

impl Default for Thumbs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Thumbs { map: HashMap::new(), order: VecDeque::new(), queue: Arc::new((Mutex::new(Vec::new()), Condvar::new())), rx, tx, started: false }
    }
}

impl Thumbs {
    fn start(&mut self, ctx: &egui::Context) {
        if self.started {
            return;
        }
        self.started = true;
        for _ in 0..2 {
            let q = self.queue.clone();
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let p = {
                    let (m, cv) = &*q;
                    let mut g = m.lock().unwrap();
                    while g.is_empty() {
                        g = cv.wait(g).unwrap();
                    }
                    g.pop().unwrap()
                };
                let img = make(&p);
                if tx.send((p, img)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
    }

    /// 每格開始：丟掉上一格排隊但還沒開始的請求（使用者已捲走）
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = std::mem::take(&mut *self.queue.0.lock().unwrap());
        for p in dropped {
            self.map.remove(&p);
        }
        while let Ok((p, img)) = self.rx.try_recv() {
            let slot = match img {
                Some(i) => Slot::Ready(ctx.load_texture("thumb", i, TextureOptions::LINEAR)),
                None => Slot::Failed,
            };
            self.map.insert(p.clone(), slot);
            self.order.push_back(p);
            while self.order.len() > CAP {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }

    pub fn get(&mut self, ctx: &egui::Context, p: &Path) -> Option<&TextureHandle> {
        if !self.map.contains_key(p) {
            self.start(ctx);
            self.map.insert(p.to_path_buf(), Slot::Pending);
            let (m, cv) = &*self.queue;
            m.lock().unwrap().push(p.to_path_buf());
            cv.notify_one();
            return None;
        }
        match self.map.get(p) {
            Some(Slot::Ready(t)) => Some(t),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn is_failed(&self, p: &Path) -> bool {
        matches!(self.map.get(p), Some(Slot::Failed))
    }
}

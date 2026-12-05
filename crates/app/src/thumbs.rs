//! 大圖示檢視的縮圖與真實檔案圖示：只替看得到的項目排隊、背景執行緒（STA COM）載入、
//! 依副檔名快取圖示（exe/lnk/ico 等逐檔）、LRU 位元組上限、捲走就取消。
use crate::texcache::AsyncCache;
use crate::winshell::{self, IconKey};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SIZE: u32 = 128;

pub fn wants_thumb(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
        || (cfg!(windows)
            && matches!(
                ext,
                "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "m4v" | "pdf" | "heic" | "heif" | "tif" | "tiff" | "docx" | "xlsx" | "pptx" | "doc"
                    | "xls" | "ppt" | "odt" | "ods" | "odp" | "psd" | "svg" | "jfif" | "avif" | "3mf" | "stl" | "mp3" | "flac" | "m4a"
            ))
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

fn to_tex(ctx: &egui::Context, name: &str, img: ColorImage) -> (TextureHandle, usize) {
    let sz = img.width() * img.height() * 4;
    (ctx.load_texture(name, img, TextureOptions::LINEAR), sz)
}

pub struct Thumbs {
    thumbs: AsyncCache<PathBuf, ColorImage, TextureHandle>,
    icons: AsyncCache<(IconKey, u8), ColorImage, TextureHandle>,
    repaint_set: bool,
}

impl Default for Thumbs {
    fn default() -> Self {
        Thumbs {
            // 縮圖：2 條執行緒、最多 600 張／32 MB
            thumbs: AsyncCache::new(2, 600, 32 << 20, Arc::new(|p: &PathBuf| make(p))).with_init(winshell::com_init),
            // 圖示：1 條執行緒；多半依副檔名共用，逐檔的 exe/lnk 也算在 24 MB 內
            icons: AsyncCache::new(1, 4000, 24 << 20, Arc::new(|k: &(IconKey, u8)| {
                winshell::shell_icon(&k.0, k.1).map(|t| ColorImage::from_rgba_unmultiplied([t.w as usize, t.h as usize], &t.rgba))
            }))
            .with_init(winshell::com_init),
            repaint_set: false,
        }
    }
}

impl Thumbs {
    fn ensure_repaint(&mut self, ctx: &egui::Context) {
        if !self.repaint_set {
            self.repaint_set = true;
            let c = ctx.clone();
            let f: Arc<dyn Fn() + Send + Sync> = Arc::new(move || c.request_repaint());
            self.thumbs.set_repaint(f.clone());
            self.icons.set_repaint(f);
        }
    }

    /// 每格開始：丟掉上一格排隊但還沒開始的請求（使用者已捲走）、收下完成的結果
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.ensure_repaint(ctx);
        self.thumbs.begin_frame(|_, img| Some(to_tex(ctx, "thumb", img)));
        self.icons.begin_frame(|_, img| Some(to_tex(ctx, "icon", img)));
    }

    pub fn get(&mut self, ctx: &egui::Context, p: &Path) -> Option<&TextureHandle> {
        self.ensure_repaint(ctx);
        self.thumbs.get(&p.to_path_buf())
    }

    /// 真實檔案圖示（size：winshell::ICON_*）
    pub fn icon(&mut self, ctx: &egui::Context, key: IconKey, size: u8) -> Option<&TextureHandle> {
        self.ensure_repaint(ctx);
        self.icons.get(&(key, size))
    }

    #[allow(dead_code)]
    pub fn is_failed(&self, p: &Path) -> bool {
        self.thumbs.is_failed(&p.to_path_buf())
    }

    /// (縮圖位元組, 圖示位元組, 圖示數)
    #[allow(dead_code)]
    pub fn stats(&self) -> (usize, usize, usize) {
        (self.thumbs.bytes(), self.icons.bytes(), self.icons.len())
    }

    pub fn clear_icons(&mut self) {
        self.icons.clear();
    }
}

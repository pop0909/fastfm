//! 預覽：圖片（非同步解碼、縮放、記憶體上限）、文字/程式碼（語法上色、只讀前段）、
//! 影片與其他檔案（Windows Shell 縮圖＋檔案資訊＋用預設程式開啟）。
use crate::platform;
use eframe::egui::{self, Color32, ColorImage, FontId, TextFormat, TextureHandle, TextureOptions};
use eframe::egui::text::LayoutJob;
use fastfm_core::util::{format_size, format_time};
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};

const MAX_TEXT_BYTES: usize = 256 * 1024;
const MAX_HL_LINES: usize = 3000;
const MAX_IMG_SIDE: u32 = 2048;
const MAX_IMG_PIXELS: u64 = 120_000_000;
const TEX_CACHE_BYTES: usize = 48 * 1024 * 1024;

type Syn = (syntect::parsing::SyntaxSet, syntect::highlighting::Theme, syntect::highlighting::Theme);
static SYNTAX: OnceLock<Syn> = OnceLock::new();

/// 第一次預覽程式碼時才載入語法定義（省啟動時間與記憶體）
fn syntax() -> &'static Syn {
    SYNTAX.get_or_init(|| {
        let ss = syntect::parsing::SyntaxSet::load_defaults_newlines();
        let mut ts = syntect::highlighting::ThemeSet::load_defaults();
        let dark = ts.themes.remove("base16-ocean.dark").unwrap();
        let light = ts.themes.remove("InspiredGitHub").unwrap();
        (ss, dark, light)
    })
}

#[derive(PartialEq, Clone, Copy)]
pub enum Kind {
    Image,
    Text,
    Video,
    Dir,
    Other,
}

pub fn kind_of(p: &Path, is_dir: bool) -> Kind {
    if is_dir {
        return Kind::Dir;
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => Kind::Image,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "flv" | "m4v" | "ts" | "mpg" | "mpeg" | "3gp" | "m2ts" => Kind::Video,
        "txt" | "md" | "rs" | "py" | "js" | "ts_" | "jsx" | "tsx" | "json" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "c" | "h"
        | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "go" | "rb" | "php" | "html" | "htm" | "css" | "scss" | "xml" | "sh" | "bat"
        | "cmd" | "ps1" | "sql" | "lua" | "gd" | "gdshader" | "tscn" | "tres" | "godot" | "csv" | "log" | "vue" | "swift" | "m" | "r"
        | "pl" | "dart" | "zig" | "nim" | "env_example" | "gitignore" | "dockerfile" | "makefile" | "cmake" | "srt" | "ass" | "lrc" => {
            Kind::Text
        }
        "" => Kind::Text, // 無副檔名先嘗試當文字（會偵測二進位）
        _ => Kind::Other,
    }
}

enum Res {
    Image { img: ColorImage, ow: u32, oh: u32 },
    Text { job: LayoutJob, truncated: bool, lines: usize, plain: bool },
    Thumb(Option<ColorImage>),
    Binary,
    Error(String),
}

enum State {
    Empty,
    Loading,
    Image { tex: TextureHandle, ow: u32, oh: u32 },
    Text { job: Arc<LayoutJob>, truncated: bool, lines: usize, plain: bool },
    Info { thumb: Option<TextureHandle>, note: Option<String> },
}

pub struct Preview {
    pub path: Option<PathBuf>,
    is_dir: bool,
    kind: Kind,
    state: State,
    rx: Option<mpsc::Receiver<(u64, Res)>>,
    gen: u64,
    pub fit: bool,
    pub zoom: f32,
    cache: VecDeque<(PathBuf, TextureHandle, u32, u32, usize)>,
    meta: Option<(u64, i64)>,
    pub open_request: Option<PathBuf>,
}

impl Default for Preview {
    fn default() -> Self {
        Preview {
            path: None,
            is_dir: false,
            kind: Kind::Other,
            state: State::Empty,
            rx: None,
            gen: 0,
            fit: true,
            zoom: 1.0,
            cache: VecDeque::new(),
            meta: None,
            open_request: None,
        }
    }
}

fn decode_image(p: &Path) -> Result<(ColorImage, u32, u32), String> {
    let len = std::fs::metadata(p).map_err(|e| e.to_string())?.len();
    if len > 512 * 1024 * 1024 {
        return Err("檔案太大，不預覽".into());
    }
    let r = image::ImageReader::open(p).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let (ow, oh) = r.into_dimensions().map_err(|e| e.to_string())?;
    if ow as u64 * oh as u64 > MAX_IMG_PIXELS {
        return Err(format!("圖片 {}×{} 超過預覽上限", ow, oh));
    }
    let mut r = image::ImageReader::open(p).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(1024 * 1024 * 1024);
    r.limits(lim);
    let img = r.decode().map_err(|e| e.to_string())?;
    // 縮到最長邊 2048，限制紋理記憶體
    let img = if ow > MAX_IMG_SIDE || oh > MAX_IMG_SIDE { img.thumbnail(MAX_IMG_SIDE, MAX_IMG_SIDE) } else { img };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), ow, oh))
}

fn load_text(p: &Path, dark: bool) -> Res {
    let mut f = match std::fs::File::open(p) {
        Ok(f) => f,
        Err(e) => return Res::Error(e.to_string()),
    };
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::with_capacity(MAX_TEXT_BYTES.min(total as usize + 1));
    let _ = (&mut f).take(MAX_TEXT_BYTES as u64).read_to_end(&mut buf);
    let mut truncated = (buf.len() as u64) < total;
    let text = if buf.starts_with(&[0xFF, 0xFE]) || buf.starts_with(&[0xFE, 0xFF]) {
        let le = buf[0] == 0xFF;
        let u: Vec<u16> = buf[2..].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&u)
    } else {
        if buf.iter().take(8192).any(|&b| b == 0) {
            return Res::Binary;
        }
        let b = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
        String::from_utf8_lossy(b).into_owned()
    };
    let mut text: String = text;
    let line_count = text.lines().count();
    if line_count > MAX_HL_LINES {
        let cut = text.match_indices('\n').nth(MAX_HL_LINES - 1).map(|(i, _)| i).unwrap_or(text.len());
        text.truncate(cut);
        truncated = true;
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    let (ss, th_dark, th_light) = syntax();
    let theme = if dark { th_dark } else { th_light };
    let plain_col = if dark { Color32::from_gray(210) } else { Color32::from_gray(40) };
    let mapped = match ext.as_str() {
        "gd" => "py",
        "tscn" | "tres" | "godot" => "ini",
        "jsx" | "tsx" | "vue" => "js",
        "ps1" | "cmd" => "bat",
        e => e,
    };
    let syn = ss.find_syntax_by_extension(mapped).or_else(|| ss.find_syntax_by_first_line(text.lines().next().unwrap_or("")));
    let plain = syn.is_none() || ss.find_syntax_plain_text().name == syn.unwrap().name;
    if plain {
        job.append(&text, 0.0, TextFormat { font_id: font, color: plain_col, ..Default::default() });
    } else {
        let mut h = syntect::easy::HighlightLines::new(syn.unwrap(), theme);
        for line in syntect::util::LinesWithEndings::from(&text) {
            match h.highlight_line(line, ss) {
                Ok(regions) => {
                    for (st, s) in regions {
                        let c = st.foreground;
                        job.append(s, 0.0, TextFormat { font_id: font.clone(), color: Color32::from_rgb(c.r, c.g, c.b), ..Default::default() });
                    }
                }
                Err(_) => job.append(line, 0.0, TextFormat { font_id: font.clone(), color: plain_col, ..Default::default() }),
            }
        }
    }
    Res::Text { job, truncated, lines: line_count.min(MAX_HL_LINES), plain }
}

/// 全部像素相同（空白縮圖）視為取不到縮圖
fn uniform(rgba: &[u8]) -> bool {
    let first = &rgba[..4.min(rgba.len())];
    rgba.chunks_exact(4).all(|c| c == first)
}

impl Preview {
    pub fn set_target(&mut self, p: Option<(PathBuf, bool)>, ctx: &egui::Context) {
        let same = match (&self.path, &p) {
            (Some(a), Some((b, _))) => a == b,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.gen += 1;
        self.rx = None;
        let Some((path, is_dir)) = p else {
            self.path = None;
            self.state = State::Empty;
            return;
        };
        self.meta = std::fs::metadata(&path).ok().map(|m| (m.len(), m.modified().map(fastfm_core::util::unix_secs).unwrap_or(i64::MIN)));
        self.kind = kind_of(&path, is_dir);
        self.is_dir = is_dir;
        self.path = Some(path.clone());
        // 圖片快取
        if self.kind == Kind::Image {
            if let Some(pos) = self.cache.iter().position(|c| c.0 == path) {
                let c = self.cache.remove(pos).unwrap();
                self.state = State::Image { tex: c.1.clone(), ow: c.2, oh: c.3 };
                self.cache.push_back(c);
                return;
            }
        }
        if self.kind == Kind::Dir {
            self.state = State::Info { thumb: None, note: None };
            return;
        }
        self.state = State::Loading;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let gen = self.gen;
        let kind = self.kind;
        let dark = ctx.style().visuals.dark_mode;
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let r = match kind {
                Kind::Image => match decode_image(&path) {
                    Ok((img, ow, oh)) => Res::Image { img, ow, oh },
                    Err(e) => Res::Error(e),
                },
                Kind::Text => load_text(&path, dark),
                _ => Res::Thumb(platform::shell_thumbnail(&path, 512).filter(|t| !uniform(&t.rgba)).map(|t| ColorImage::from_rgba_unmultiplied([t.w as usize, t.h as usize], &t.rgba))),
            };
            let _ = tx.send((gen, r));
            ctx2.request_repaint();
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        if let Ok((g, r)) = rx.try_recv() {
            self.rx = None;
            if g != self.gen {
                return;
            }
            self.state = match r {
                Res::Image { img, ow, oh } => {
                    let bytes = img.width() * img.height() * 4;
                    let tex = ctx.load_texture("preview", img, TextureOptions::LINEAR);
                    if let Some(p) = &self.path {
                        self.cache.push_back((p.clone(), tex.clone(), ow, oh, bytes));
                        while self.cache.iter().map(|c| c.4).sum::<usize>() > TEX_CACHE_BYTES && self.cache.len() > 1 {
                            self.cache.pop_front();
                        }
                    }
                    State::Image { tex, ow, oh }
                }
                Res::Text { job, truncated, lines, plain } => State::Text { job: Arc::new(job), truncated, lines, plain },
                Res::Binary => State::Info { thumb: None, note: Some("二進位檔，無法以文字預覽".into()) },
                Res::Thumb(img) => State::Info { thumb: img.map(|i| ctx.load_texture("thumb", i, TextureOptions::LINEAR)), note: None },
                Res::Error(e) => State::Info { thumb: None, note: Some(format!("無法預覽：{}", e)) },
            };
        }
    }

    fn info_block(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.path.clone() else { return };
        egui::Grid::new("pv_info").num_columns(2).spacing([8.0, 2.0]).show(ui, |ui| {
            ui.weak("名稱");
            ui.label(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()));
            ui.end_row();
            if let Some((len, m)) = self.meta {
                if !self.is_dir {
                    ui.weak("大小");
                    ui.label(format!("{}（{} 位元組）", format_size(len), len));
                    ui.end_row();
                }
                ui.weak("修改日期");
                ui.label(format_time(m, crate::pane::local_offset_secs()));
                ui.end_row();
            }
            ui.weak("位置");
            ui.label(p.parent().map(|x| x.display().to_string()).unwrap_or_default());
            ui.end_row();
        });
        ui.horizontal(|ui| {
            let label = match self.kind {
                Kind::Video => "▶ 用預設播放器開啟",
                Kind::Dir => "用檔案總管開啟",
                _ => "用預設程式開啟",
            };
            if ui.button(label).clicked() {
                self.open_request = Some(p.clone());
            }
        });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if self.path.is_none() {
            ui.weak("選取檔案即可預覽（F3 開關預覽面板）");
            return;
        }
        self.info_block(ui);
        ui.separator();
        match &self.state {
            State::Empty => {}
            State::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("載入中…");
                });
            }
            State::Image { tex, ow, oh } => {
                let tex = tex.clone();
                let (ow, oh) = (*ow, *oh);
                ui.horizontal(|ui| {
                    ui.label(format!("{}×{}", ow, oh));
                    ui.checkbox(&mut self.fit, "符合視窗");
                    if !self.fit {
                        ui.add(egui::Slider::new(&mut self.zoom, 0.1..=8.0).logarithmic(true).text("縮放"));
                    }
                });
                // Ctrl+滾輪縮放
                let zd = ui.input(|i| if i.modifiers.command { i.zoom_delta() } else { 1.0 });
                if zd != 1.0 && ui.rect_contains_pointer(ui.max_rect()) {
                    self.fit = false;
                    self.zoom = (self.zoom * zd).clamp(0.1, 8.0);
                }
                let avail = ui.available_size();
                let scale_to_orig = ow as f32 / tex.size()[0] as f32;
                let size = if self.fit {
                    let s = (avail.x / ow as f32).min(avail.y / oh as f32).min(1.0);
                    self.zoom = s;
                    egui::vec2(ow as f32 * s, oh as f32 * s)
                } else {
                    egui::vec2(tex.size()[0] as f32 * scale_to_orig * self.zoom, tex.size()[1] as f32 * scale_to_orig * self.zoom)
                };
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(tex.id(), size)));
                });
            }
            State::Text { job, truncated, lines, plain } => {
                let job = job.clone();
                ui.horizontal(|ui| {
                    ui.weak(format!("{} 行{}{}", lines, if *plain { "" } else { "・語法上色" }, if *truncated { "・僅顯示前段（大檔）" } else { "" }));
                });
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new((*job).clone()).extend());
                });
            }
            State::Info { thumb, note } => {
                if let Some(n) = note {
                    ui.weak(n);
                }
                if let Some(t) = thumb {
                    let avail = ui.available_width();
                    let s = (avail / t.size()[0] as f32).min(1.0);
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(t.id(), egui::vec2(t.size()[0] as f32 * s, t.size()[1] as f32 * s))));
                } else if self.kind == Kind::Video {
                    ui.weak("無法取得影片縮圖（需 Windows 縮圖服務／解碼器）。可用上方按鈕以預設播放器開啟。");
                }
            }
        }
    }
}

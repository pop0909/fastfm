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

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Kind {
    Image,
    Text,
    Video,
    Audio,
    Pdf,
    Zip,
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
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "flv" | "m4v" | "mpg" | "mpeg" | "3gp" | "m2ts" => Kind::Video,
        "mp3" | "flac" | "wav" | "m4a" | "aac" | "wma" | "ogg" | "opus" => Kind::Audio,
        "pdf" => Kind::Pdf,
        "zip" => Kind::Zip,
        "txt" | "md" | "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "json" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "c" | "h"
        | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "go" | "rb" | "php" | "html" | "htm" | "css" | "scss" | "xml" | "sh" | "bat"
        | "cmd" | "ps1" | "sql" | "lua" | "gd" | "gdshader" | "tscn" | "tres" | "godot" | "csv" | "log" | "vue" | "swift" | "m" | "r"
        | "pl" | "dart" | "zig" | "nim" | "env_example" | "gitignore" | "dockerfile" | "makefile" | "cmake" | "srt" | "ass" | "lrc"
        | "nfo" | "properties" | "reg" | "inf" => Kind::Text,
        "" => Kind::Text, // 無副檔名先嘗試當文字（會偵測二進位）
        _ => Kind::Other,
    }
}

/// GIF 動畫上限：影格數與解碼後總記憶體
pub const GIF_MAX_FRAMES: usize = 400;
pub const GIF_MAX_BYTES: usize = 48 * 1024 * 1024;
const GIF_MAX_SIDE: u32 = 1024;

pub struct AnimFrames {
    pub frames: Vec<(ColorImage, f32)>,
    pub ow: u32,
    pub oh: u32,
    pub truncated: bool,
}

enum Res {
    Image { img: ColorImage, ow: u32, oh: u32 },
    Anim(AnimFrames),
    Text { job: LayoutJob, truncated: bool, lines: usize, plain: bool, enc: &'static str },
    Thumb(Option<ColorImage>),
    Audio { props: Vec<(String, String)>, cover: Option<ColorImage> },
    Pdf { page: Option<(ColorImage, u32)>, note: Option<String> },
    Zip { count: usize, names: Vec<String> },
    Binary,
    Error(String),
}

enum State {
    Empty,
    Loading,
    Image { tex: TextureHandle, ow: u32, oh: u32 },
    Anim { texs: Vec<(TextureHandle, f32)>, ow: u32, oh: u32, truncated: bool, playing: bool, t0: f64, paused_at: f64 },
    Text { job: Arc<LayoutJob>, truncated: bool, lines: usize, plain: bool, enc: &'static str },
    Info { thumb: Option<TextureHandle>, note: Option<String> },
    Audio { props: Vec<(String, String)>, cover: Option<TextureHandle> },
    Zip { count: usize, names: Vec<String> },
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
    /// 壓縮檔內的項目（虛擬路徑）
    in_zip: bool,
    player: Option<crate::media::Player>,
    player_err: Option<String>,
    seek_pos: Option<f32>,
    /// 系統預覽處理常式（Office 等）
    pub host: crate::prevhost::PrevHost,
    pub use_handlers: bool,
    /// 目前檔案的處理常式 CLSID
    pub handler: Option<String>,
    pub host_failed: Option<String>,
    pub host_state: crate::prevhost::HostState,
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
            in_zip: false,
            player: None,
            player_err: None,
            seek_pos: None,
            host: Default::default(),
            use_handlers: true,
            handler: None,
            host_failed: None,
            host_state: crate::prevhost::HostState::Idle,
        }
    }
}

/// 讀取檔案（或壓縮檔內項目）的前 cap 位元組。
pub fn read_source(p: &Path, cap: u64) -> Result<(Vec<u8>, u64), String> {
    if let Some((zip, inner)) = fastfm_core::archive::split_zip_path(p) {
        if !inner.is_empty() {
            let idx = fastfm_core::archive::ZipIndex::open(&zip)?;
            let total = idx.entries.iter().find(|e| e.name == inner).map(|e| e.size).unwrap_or(0);
            return Ok((idx.read(&inner, cap)?, total));
        }
    }
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut buf = Vec::with_capacity((cap.min(total) as usize).saturating_add(1));
    (&mut f).take(cap).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok((buf, total))
}

fn decode_image(p: &Path) -> Result<(ColorImage, u32, u32), String> {
    let (data, total) = read_source(p, 512 * 1024 * 1024)?;
    if total > 512 * 1024 * 1024 {
        return Err("檔案太大，不預覽".into());
    }
    let r = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().map_err(|e| e.to_string())?;
    let (ow, oh) = r.into_dimensions().map_err(|e| e.to_string())?;
    if ow as u64 * oh as u64 > MAX_IMG_PIXELS {
        return Err(format!("圖片 {}×{} 超過預覽上限", ow, oh));
    }
    let mut r = image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(1024 * 1024 * 1024);
    r.limits(lim);
    let img = r.decode().map_err(|e| e.to_string())?;
    drop(data);
    // 縮到最長邊 2048，限制紋理記憶體
    let img = if ow > MAX_IMG_SIDE || oh > MAX_IMG_SIDE { img.thumbnail(MAX_IMG_SIDE, MAX_IMG_SIDE) } else { img };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), ow, oh))
}

/// 解碼 GIF 所有影格（有影格數與記憶體上限）；只有一格時回 None（當靜態圖）。
pub fn decode_gif(data: &[u8]) -> Result<Option<AnimFrames>, String> {
    use image::AnimationDecoder;
    let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut frames = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    let (mut ow, mut oh) = (0, 0);
    for f in dec.into_frames() {
        let f = f.map_err(|e| e.to_string())?;
        let (n, d) = f.delay().numer_denom_ms();
        let mut ms = if d == 0 { 100.0 } else { n as f32 / d as f32 };
        if ms < 20.0 {
            ms = 100.0; // 與瀏覽器相同：過短的延遲當 100ms
        }
        let buf = f.into_buffer();
        ow = buf.width();
        oh = buf.height();
        let buf = if ow > GIF_MAX_SIDE || oh > GIF_MAX_SIDE {
            image::imageops::thumbnail(&buf, (ow * GIF_MAX_SIDE / ow.max(oh)).max(1), (oh * GIF_MAX_SIDE / ow.max(oh)).max(1))
        } else {
            buf
        };
        let sz = buf.width() as usize * buf.height() as usize * 4;
        if frames.len() >= GIF_MAX_FRAMES || bytes + sz > GIF_MAX_BYTES {
            truncated = true;
            break;
        }
        bytes += sz;
        let ci = ColorImage::from_rgba_unmultiplied([buf.width() as usize, buf.height() as usize], buf.as_raw());
        frames.push((ci, ms / 1000.0));
    }
    if frames.len() <= 1 {
        return Ok(None);
    }
    Ok(Some(AnimFrames { frames, ow, oh, truncated }))
}

/// 依經過時間找出目前影格與距離下一格的秒數。
pub fn anim_frame_at(delays: &[f32], t: f64) -> (usize, f64) {
    let total: f64 = delays.iter().map(|d| *d as f64).sum();
    if total <= 0.0 || delays.is_empty() {
        return (0, 1.0);
    }
    let mut x = t.rem_euclid(total);
    for (i, d) in delays.iter().enumerate() {
        let d = *d as f64;
        if x < d {
            return (i, d - x);
        }
        x -= d;
    }
    (delays.len() - 1, 0.01)
}

fn load_text(p: &Path, dark: bool) -> Res {
    let (buf, total) = match read_source(p, MAX_TEXT_BYTES as u64) {
        Ok(x) => x,
        Err(e) => return Res::Error(e),
    };
    let mut truncated = (buf.len() as u64) < total;
    if fastfm_core::encoding::looks_binary(&buf) {
        return Res::Binary;
    }
    let (text, enc) = fastfm_core::encoding::decode(&buf);
    drop(buf);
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
    Res::Text { job, truncated, lines: line_count.min(MAX_HL_LINES), plain, enc }
}

/// 全部像素相同（空白縮圖）視為取不到縮圖
fn uniform(rgba: &[u8]) -> bool {
    let first = &rgba[..4.min(rgba.len())];
    rgba.chunks_exact(4).all(|c| c == first)
}

fn load_zip_summary(p: &Path) -> Res {
    match fastfm_core::archive::ZipIndex::open(p) {
        Ok(idx) => {
            let mut names: Vec<String> = idx
                .children("")
                .iter()
                .map(|e| format!("{}{}", e.name(), if e.is_dir { "/" } else { "" }))
                .collect();
            names.sort();
            names.truncate(40);
            Res::Zip { count: idx.entries.iter().filter(|e| !e.is_dir).count(), names }
        }
        Err(e) => Res::Error(e),
    }
}

fn to_ci(t: crate::platform::Thumb) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([t.w as usize, t.h as usize], &t.rgba)
}

impl Preview {
    #[cfg(test)]
    pub fn kind(&self) -> Kind {
        self.kind
    }
    #[cfg(test)]
    pub fn is_animating(&self) -> bool {
        matches!(self.state, State::Anim { playing: true, .. })
    }
    #[cfg(test)]
    pub fn text_encoding(&self) -> Option<&'static str> {
        match &self.state {
            State::Text { enc, .. } => Some(enc),
            _ => None,
        }
    }
    #[cfg(test)]
    pub fn player_error(&self) -> Option<&str> {
        self.player_err.as_deref()
    }
    #[cfg(test)]
    pub fn anim_frames(&self) -> usize {
        match &self.state {
            State::Anim { texs, .. } => texs.len(),
            _ => 0,
        }
    }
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
        // 換檔案：卸載系統預覽處理常式
        self.host.hide();
        self.handler = None;
        self.host_failed = None;
        self.host_state = crate::prevhost::HostState::Idle;
        // 離開時釋放動畫影格與播放器
        self.player = None;
        self.player_err = None;
        self.seek_pos = None;
        let Some((path, is_dir)) = p else {
            self.path = None;
            self.state = State::Empty;
            return;
        };
        self.in_zip = fastfm_core::archive::split_zip_path(&path).map(|(_, i)| !i.is_empty()).unwrap_or(false);
        self.meta = if self.in_zip {
            None
        } else {
            std::fs::metadata(&path).ok().map(|m| (m.len(), m.modified().map(fastfm_core::util::unix_secs).unwrap_or(i64::MIN)))
        };
        self.kind = kind_of(&path, is_dir);
        if self.in_zip && !matches!(self.kind, Kind::Image | Kind::Text | Kind::Dir) {
            self.kind = Kind::Other;
        }
        self.is_dir = is_dir;
        self.path = Some(path.clone());
        let is_gif = path.extension().map(|e| e.eq_ignore_ascii_case("gif")).unwrap_or(false);
        // 圖片快取（GIF 動畫不進快取）
        if self.kind == Kind::Image && !is_gif {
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
        if self.in_zip && self.kind == Kind::Other {
            self.state = State::Info { thumb: None, note: Some("壓縮檔內的項目：按「開啟」會先解壓到暫存資料夾".into()) };
            return;
        }
        if self.kind == Kind::Other && self.use_handlers {
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            self.handler = self.host.handler_for(&ext);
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
                Kind::Image if is_gif => match read_source(&path, 256 * 1024 * 1024).and_then(|(d, _)| decode_gif(&d)) {
                    Ok(Some(a)) => Res::Anim(a),
                    _ => match decode_image(&path) {
                        Ok((img, ow, oh)) => Res::Image { img, ow, oh },
                        Err(e) => Res::Error(e),
                    },
                },
                Kind::Image => match decode_image(&path) {
                    Ok((img, ow, oh)) => Res::Image { img, ow, oh },
                    Err(e) => Res::Error(e),
                },
                Kind::Text => load_text(&path, dark),
                Kind::Audio => Res::Audio {
                    props: crate::media::audio_props(&path),
                    cover: platform::shell_thumbnail(&path, 384).filter(|t| !uniform(&t.rgba)).map(to_ci),
                },
                Kind::Pdf => match crate::media::pdf_first_page(&path, 900) {
                    Ok(pg) => Res::Pdf {
                        page: Some((ColorImage::from_rgba_unmultiplied([pg.w as usize, pg.h as usize], &pg.rgba), pg.pages)),
                        note: None,
                    },
                    Err(e) => match platform::shell_thumbnail(&path, 768).filter(|t| !uniform(&t.rgba)) {
                        Some(t) => Res::Pdf { page: Some((to_ci(t), 0)), note: None },
                        None => Res::Pdf { page: None, note: Some(format!("無法產生 PDF 預覽（{}）。可用上方按鈕以預設程式開啟。", e)) },
                    },
                },
                Kind::Zip => load_zip_summary(&path),
                _ => Res::Thumb(platform::shell_thumbnail(&path, 512).filter(|t| !uniform(&t.rgba)).map(to_ci)),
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
                Res::Anim(a) => {
                    let texs = a
                        .frames
                        .into_iter()
                        .enumerate()
                        .map(|(i, (img, d))| (ctx.load_texture(format!("gif{}", i), img, TextureOptions::LINEAR), d))
                        .collect();
                    let now = ctx.input(|i| i.time);
                    State::Anim { texs, ow: a.ow, oh: a.oh, truncated: a.truncated, playing: true, t0: now, paused_at: 0.0 }
                }
                Res::Text { job, truncated, lines, plain, enc } => State::Text { job: Arc::new(job), truncated, lines, plain, enc },
                Res::Binary => State::Info { thumb: None, note: Some("二進位檔，無法以文字預覽".into()) },
                Res::Thumb(img) => State::Info { thumb: img.map(|i| ctx.load_texture("thumb", i, TextureOptions::LINEAR)), note: None },
                Res::Audio { props, cover } => {
                    State::Audio { props, cover: cover.map(|i| ctx.load_texture("cover", i, TextureOptions::LINEAR)) }
                }
                Res::Pdf { page, note } => {
                    let note = note.or_else(|| page.as_ref().filter(|p| p.1 > 0).map(|p| format!("第 1 頁，共 {} 頁", p.1)));
                    State::Info { thumb: page.map(|(i, _)| ctx.load_texture("pdf", i, TextureOptions::LINEAR)), note }
                }
                Res::Zip { count, names } => State::Zip { count, names },
                Res::Error(e) => State::Info { thumb: None, note: Some(format!("無法預覽：{}", e)) },
            };
        }
    }

    fn info_block(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.path.clone() else { return };
        // 不用 Grid：長路徑截斷顯示（滑過看全文），避免預覽面板被撐寬、版面跳動
        fn row(ui: &mut egui::Ui, k: &str, v: String) {
            ui.horizontal(|ui| {
                ui.add_sized([52.0, ui.spacing().interact_size.y], egui::Label::new(egui::RichText::new(k).weak()));
                ui.add(egui::Label::new(v.as_str()).truncate()).on_hover_text(v.as_str());
            });
        }
        row(ui, "名稱", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()));
        if let Some((len, m)) = self.meta {
            if !self.is_dir {
                row(ui, "大小", format!("{}（{} 位元組）", format_size(len), len));
            }
            row(ui, "修改日期", format_time(m, crate::pane::local_offset_secs()));
        }
        row(ui, "位置", p.parent().map(|x| x.display().to_string()).unwrap_or_default());
        ui.horizontal(|ui| {
            let label = match self.kind {
                Kind::Video => "▶ 用預設播放器開啟",
                Kind::Dir => "用檔案總管開啟",
                _ => "用預設程式開啟",
            };
            let r = ui.button(label);
            crate::testhook::rec(|| "preview.open".into(), r.rect);
            if r.clicked() {
                self.open_request = Some(p.clone());
            }
        });
    }

    fn audio_ui(&mut self, ui: &mut egui::Ui) {
        let Some(p) = self.path.clone() else { return };
        ui.horizontal(|ui| {
            let playing = self.player.as_ref().map(|pl| pl.playing()).unwrap_or(false);
            let r = ui.button(if playing { "⏸ 暫停" } else { "▶ 播放" });
            crate::testhook::rec(|| "preview.play".into(), r.rect);
            if r.clicked() {
                if playing {
                    if let Some(pl) = &self.player {
                        pl.pause();
                    }
                } else {
                    if self.player.is_none() {
                        match crate::media::Player::open(&p) {
                            Ok(pl) => self.player = Some(pl),
                            Err(e) => self.player_err = Some(e),
                        }
                    }
                    if let Some(pl) = &self.player {
                        pl.play();
                    }
                }
            }
            if let Some(pl) = &self.player {
                let len = pl.length_ms();
                let pos = pl.position_ms();
                if len > 0 {
                    let mut v = self.seek_pos.unwrap_or(pos as f32 / len as f32);
                    let sr = ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(false));
                    if sr.dragged() {
                        self.seek_pos = Some(v);
                    }
                    if sr.drag_stopped() || (sr.changed() && !sr.dragged()) {
                        pl.seek((v as f64 * len as f64) as u64, playing);
                        self.seek_pos = None;
                    }
                    ui.weak(format!("{} / {}", fmt_ms(pos), fmt_ms(len)));
                }
                if playing {
                    // 只有播放中才定時重繪（更新進度）
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                }
            }
        });
        if let Some(e) = &self.player_err {
            ui.weak(e.as_str());
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if self.path.is_none() {
            ui.weak("選取檔案即可預覽（F3 開關預覽面板）");
            return;
        }
        self.info_block(ui);
        ui.separator();
        if matches!(self.state, State::Audio { .. }) {
            self.audio_ui(ui);
        }
        let now = ui.input(|i| i.time);
        match &mut self.state {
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
            State::Anim { texs, ow, oh, truncated, playing, t0, paused_at } => {
                let delays: Vec<f32> = texs.iter().map(|t| t.1).collect();
                let t = if *playing { now - *t0 } else { *paused_at };
                let (idx, left) = anim_frame_at(&delays, t);
                ui.horizontal(|ui| {
                    ui.label(format!("{}×{}・GIF {} 格{}", ow, oh, texs.len(), if *truncated { "（已達上限，只播放前段）" } else { "" }));
                    let r = ui.button(if *playing { "⏸" } else { "▶" });
                    crate::testhook::rec(|| "preview.anim".into(), r.rect);
                    if r.clicked() {
                        if *playing {
                            *paused_at = now - *t0;
                        } else {
                            *t0 = now - *paused_at;
                        }
                        *playing = !*playing;
                    }
                });
                let tex = &texs[idx].0;
                let avail = ui.available_size();
                let s = (avail.x / *ow as f32).min(avail.y / *oh as f32).min(1.0).max(0.01);
                ui.add(egui::Image::new(egui::load::SizedTexture::new(tex.id(), egui::vec2(*ow as f32 * s, *oh as f32 * s))));
                if *playing {
                    // 只在播放中、依下一格的時間排程重繪
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left.max(0.016)));
                }
            }
            State::Text { job, truncated, lines, plain, enc } => {
                let job = job.clone();
                let info = format!(
                    "{} 行・{}{}{}",
                    lines,
                    enc,
                    if *plain { "" } else { "・語法上色" },
                    if *truncated { "・僅顯示前段（大檔）" } else { "" }
                );
                ui.horizontal(|ui| {
                    ui.weak(info);
                });
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new((*job).clone()).extend());
                });
            }
            State::Audio { props, cover } => {
                egui::Grid::new("pv_audio").num_columns(2).spacing([8.0, 2.0]).show(ui, |ui| {
                    for (k, v) in props.iter() {
                        ui.weak(k.as_str());
                        ui.label(v.as_str());
                        ui.end_row();
                    }
                });
                if props.is_empty() {
                    ui.weak("沒有可讀的標籤資訊");
                }
                if let Some(t) = cover {
                    let avail = ui.available_width();
                    let s = (avail / t.size()[0] as f32).min(1.0);
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(t.id(), egui::vec2(t.size()[0] as f32 * s, t.size()[1] as f32 * s))));
                }
            }
            State::Zip { count, names } => {
                ui.weak(format!("zip 壓縮檔・{} 個檔案（按兩下可像資料夾一樣瀏覽）", count));
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for n in names.iter() {
                        ui.label(n.as_str());
                    }
                });
            }
            State::Info { .. } | State::Loading if self.handler.is_some() && self.host_failed.is_none() && self.path.is_some() => {
                // 系統預覽處理常式：原生子視窗放在這塊區域上
                let (rect, _) = ui.allocate_exact_size(ui.available_size().max(egui::vec2(10.0, 10.0)), egui::Sense::hover());
                crate::testhook::rec(|| "preview.host".into(), rect);
                let ppp = ui.ctx().pixels_per_point();
                let px = [(rect.left() * ppp).round() as i32, (rect.top() * ppp).round() as i32, (rect.width() * ppp).round() as i32, (rect.height() * ppp).round() as i32];
                let path = self.path.clone().unwrap();
                let clsid = self.handler.clone().unwrap();
                let st = self.host.show(&path, &clsid, px);
                match &st {
                    crate::prevhost::HostState::Failed(e) => {
                        self.host_failed = Some(e.clone());
                        ui.ctx().request_repaint();
                    }
                    crate::prevhost::HostState::Loading => {
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "正在載入系統預覽…", egui::FontId::proportional(13.0), ui.visuals().weak_text_color());
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    _ => {}
                }
                self.host_state = st;
            }
            State::Info { thumb, note } => {
                if let Some(n) = note {
                    ui.weak(n.as_str());
                }
                if let Some(e) = &self.host_failed {
                    ui.weak(format!("系統預覽無法使用（{}），改顯示縮圖。", e));
                } else if self.kind == Kind::Other && thumb.is_none() && !self.in_zip {
                    ui.weak("此格式沒有可用的預覽；可用上方按鈕以預設程式開啟。");
                }
                if let Some(t) = thumb {
                    let avail = ui.available_width();
                    let s = (avail / t.size()[0] as f32).min(1.0);
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Image::new(egui::load::SizedTexture::new(t.id(), egui::vec2(t.size()[0] as f32 * s, t.size()[1] as f32 * s))));
                    });
                } else if self.kind == Kind::Video {
                    ui.weak("無法取得影片縮圖（需 Windows 縮圖服務／解碼器）。可用上方按鈕以預設播放器開啟。");
                }
            }
        }
    }
}

fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gif_frames_and_timing() {
        // 產生 3 格 GIF
        let mut data = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut data);
            for i in 0..3u8 {
                let img = image::RgbaImage::from_pixel(8, 6, image::Rgba([i * 80, 0, 0, 255]));
                let fr = image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(50, 1));
                enc.encode_frame(fr).unwrap();
            }
        }
        let a = decode_gif(&data).unwrap().unwrap();
        assert_eq!(a.frames.len(), 3);
        assert_eq!((a.ow, a.oh), (8, 6));
        assert!(!a.truncated);
        let delays: Vec<f32> = a.frames.iter().map(|f| f.1).collect();
        assert_eq!(anim_frame_at(&delays, 0.0).0, 0);
        assert_eq!(anim_frame_at(&delays, 0.06).0, 1);
        assert_eq!(anim_frame_at(&delays, 0.12).0, 2);
        assert_eq!(anim_frame_at(&delays, 0.16).0, 0); // 循環
        // 單格 GIF 視為靜態圖
        let mut one = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut one);
            enc.encode_frame(image::Frame::new(image::RgbaImage::new(4, 4))).unwrap();
        }
        assert!(decode_gif(&one).unwrap().is_none());
        assert_eq!(kind_of(Path::new("a.mp3"), false), Kind::Audio);
        assert_eq!(kind_of(Path::new("a.PDF"), false), Kind::Pdf);
        assert_eq!(kind_of(Path::new("a.zip"), false), Kind::Zip);
    }
    #[test]
    fn gif_memory_cap() {
        // 大量影格會被截斷在上限內
        let mut data = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut data);
            for i in 0..(GIF_MAX_FRAMES + 20) {
                let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([(i % 255) as u8, 0, 0, 255]));
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(30, 1))).unwrap();
            }
        }
        let a = decode_gif(&data).unwrap().unwrap();
        assert_eq!(a.frames.len(), GIF_MAX_FRAMES);
        assert!(a.truncated);
    }
    #[test]
    fn read_inside_zip() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "壓縮檔裡的文字").unwrap();
        let z = d.path().join("t.zip");
        fastfm_core::archive::compress(&[d.path().join("a.txt")], &z, &Default::default()).unwrap();
        let (b, total) = read_source(&z.join("a.txt"), 1 << 20).unwrap();
        assert_eq!(total as usize, "壓縮檔裡的文字".len());
        assert_eq!(fastfm_core::encoding::decode(&b).0, "壓縮檔裡的文字");
    }
}

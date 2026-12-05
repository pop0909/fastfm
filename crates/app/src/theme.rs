//! Windows 11 風格外觀：圓角、留白、強調色、深淺主題；檔案類型向量圖示與顏色。
use crate::settings::{Settings, ThemeMode};
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Theme, ThemePreference};
use egui_phosphor::regular as ph;

pub fn accent(s: &Settings) -> Color32 {
    Color32::from_rgb(s.accent[0], s.accent[1], s.accent[2])
}

pub const ACCENTS: [([u8; 3], &str); 8] = [
    ([0, 103, 192], "藍"),
    ([0, 153, 188], "青"),
    ([16, 137, 62], "綠"),
    ([202, 80, 16], "橘"),
    ([196, 43, 28], "紅"),
    ([194, 57, 179], "粉"),
    ([116, 77, 169], "紫"),
    ([96, 125, 139], "灰"),
];

pub fn apply(ctx: &egui::Context, s: &Settings) {
    ctx.options_mut(|o| {
        o.theme_preference = match s.theme {
            ThemeMode::System => ThemePreference::System,
            ThemeMode::Light => ThemePreference::Light,
            ThemeMode::Dark => ThemePreference::Dark,
        }
    });
    let acc = accent(s);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |st| {
            let dark = theme == Theme::Dark;
            let v = &mut st.visuals;
            *v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
            let r = CornerRadius::same(6);
            v.window_corner_radius = CornerRadius::same(8);
            v.menu_corner_radius = CornerRadius::same(8);
            for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.corner_radius = r;
            }
            if dark {
                v.panel_fill = Color32::from_rgb(32, 32, 32);
                v.window_fill = Color32::from_rgb(43, 43, 43);
                v.extreme_bg_color = Color32::from_rgb(28, 28, 28);
                v.faint_bg_color = Color32::from_rgb(40, 40, 40);
                v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_gray(58));
                v.widgets.inactive.weak_bg_fill = Color32::from_rgb(45, 45, 45);
                v.widgets.inactive.bg_fill = Color32::from_rgb(72, 72, 72);
                v.widgets.hovered.weak_bg_fill = Color32::from_rgb(55, 55, 55);
                v.widgets.hovered.bg_fill = Color32::from_rgb(55, 55, 55);
            } else {
                v.panel_fill = Color32::from_rgb(243, 243, 243);
                v.window_fill = Color32::from_rgb(249, 249, 249);
                v.extreme_bg_color = Color32::WHITE;
                v.faint_bg_color = Color32::from_rgb(247, 247, 247);
                v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_gray(222));
                v.widgets.inactive.weak_bg_fill = Color32::from_rgb(251, 251, 251);
                v.widgets.inactive.bg_fill = Color32::from_rgb(214, 214, 214);
                v.widgets.hovered.weak_bg_fill = Color32::from_rgb(234, 234, 234);
                v.widgets.hovered.bg_fill = Color32::from_rgb(234, 234, 234);
            }
            v.widgets.inactive.bg_stroke = Stroke::NONE;
            v.widgets.hovered.bg_stroke = Stroke::NONE;
            v.selection.bg_fill = acc.gamma_multiply(if dark { 0.55 } else { 0.22 });
            v.selection.stroke = Stroke::new(1.5_f32, acc);
            v.hyperlink_color = acc;
            v.text_cursor.stroke.color = acc;
            v.widgets.active.bg_fill = acc.gamma_multiply(0.5);
            v.window_shadow = egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if dark { 90 } else { 40 }) };
            v.popup_shadow = egui::epaint::Shadow { offset: [0, 3], blur: 10, spread: 0, color: Color32::from_black_alpha(if dark { 90 } else { 35 }) };
            v.indent_has_left_vline = false;
            v.slider_trailing_fill = true;
            let sp = &mut st.spacing;
            sp.item_spacing = egui::vec2(8.0, 6.0);
            sp.button_padding = egui::vec2(10.0, 5.0);
            sp.interact_size.y = 28.0;
            sp.menu_margin = egui::Margin::same(6);
            sp.window_margin = egui::Margin::same(12);
            let f = s.font_size;
            st.text_styles = [
                (TextStyle::Small, FontId::new(f - 2.0, FontFamily::Proportional)),
                (TextStyle::Body, FontId::new(f, FontFamily::Proportional)),
                (TextStyle::Button, FontId::new(f, FontFamily::Proportional)),
                (TextStyle::Heading, FontId::new(f + 6.0, FontFamily::Proportional)),
                (TextStyle::Monospace, FontId::new(f - 1.0, FontFamily::Monospace)),
            ]
            .into();
        });
    }
    if (ctx.zoom_factor() - s.ui_scale).abs() > 0.001 {
        ctx.set_zoom_factor(s.ui_scale);
    }
}

/// 依副檔名回傳 (圖示, 顏色)
pub fn file_icon(ext: &str, is_dir: bool) -> (&'static str, Color32) {
    if is_dir {
        return (egui_phosphor::fill::FOLDER, Color32::from_rgb(234, 182, 58));
    }
    let blue = Color32::from_rgb(52, 126, 219);
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" | "heic" | "svg" => (ph::FILE_IMAGE, Color32::from_rgb(46, 160, 90)),
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "flv" | "m4v" | "ts" | "mpg" | "mpeg" | "3gp" | "m2ts" => (ph::FILE_VIDEO, Color32::from_rgb(140, 82, 214)),
        "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "wma" => (ph::FILE_AUDIO, Color32::from_rgb(214, 70, 140)),
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso" => (ph::FILE_ZIP, Color32::from_rgb(214, 128, 40)),
        "pdf" => (ph::FILE_PDF, Color32::from_rgb(212, 52, 52)),
        "doc" | "docx" | "rtf" | "odt" => (ph::FILE_DOC, blue),
        "xls" | "xlsx" | "csv" | "ods" => (ph::FILE_XLS, Color32::from_rgb(30, 130, 70)),
        "ppt" | "pptx" | "odp" => (ph::FILE_PPT, Color32::from_rgb(208, 88, 40)),
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "lnk" | "com" => (ph::APP_WINDOW, Color32::from_rgb(110, 120, 135)),
        "rs" | "py" | "js" | "jsx" | "tsx" | "c" | "h" | "cpp" | "hpp" | "cs" | "java" | "kt" | "go" | "rb" | "php" | "html" | "htm" | "css" | "scss" | "json"
        | "toml" | "yaml" | "yml" | "xml" | "sh" | "sql" | "lua" | "gd" | "vue" | "swift" | "dart" => (ph::FILE_CODE, blue),
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" => (ph::FILE_TEXT, Color32::from_rgb(120, 128, 140)),
        _ => (ph::FILE, Color32::from_rgb(128, 134, 144)),
    }
}

pub fn icon_font(size: f32, is_dir: bool) -> FontId {
    if is_dir {
        FontId::new(size, FontFamily::Name("ph-fill".into()))
    } else {
        FontId::proportional(size)
    }
}

/// 右鍵選單與下拉選單的最小寬度（點數，跟 DPI 無關）
pub const MENU_MIN_W: f32 = 190.0;

/// 每個選單（含子選單）一開頭呼叫：文字不換行、至少 MENU_MIN_W 寬。
/// egui 的右鍵選單共用同一個浮動區塊並沿用上一次的寬度；文字可以換行時，
/// 只要先開過一個窄選單，之後的選單就會被壓窄、文字擠成兩行，而且不會再變寬。
/// 不換行之後寬度由最長的「圖示＋文字＋快捷鍵」決定；靠近螢幕右緣時 egui 會整個往左移，不會壓窄。
pub fn menu_ui(ui: &mut egui::Ui) {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    ui.set_min_width(MENU_MIN_W);
}

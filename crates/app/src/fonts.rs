//! 執行時從系統讀中文字型（記憶體映射，不複製進 RAM）。
use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use std::sync::Arc;

fn map_static(path: &std::path::Path) -> Option<&'static [u8]> {
    let f = std::fs::File::open(path).ok()?;
    // SAFETY: 字型檔在程式執行期間不會被改寫；映射後永久保留。
    let m = unsafe { memmap2::Mmap::map(&f) }.ok()?;
    let m: &'static memmap2::Mmap = Box::leak(Box::new(m));
    Some(&m[..])
}

fn candidates() -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    if cfg!(windows) {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let fonts = std::path::Path::new(&windir).join("Fonts");
        for n in [
            "msjh.ttc",      // 微軟正黑體（繁中 Windows 內建）
            "msjhl.ttc",
            "mingliu.ttc",   // 細明體
            "msyh.ttc",      // 微軟雅黑
            "simsun.ttc",
            "NotoSansCJK-Regular.ttc",
            "NotoSansTC-VF.ttf",
            "NotoSansTC-Regular.otf",
            "malgun.ttf",
        ] {
            v.push(fonts.join(n));
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            v.push(std::path::Path::new(&local).join("Microsoft\\Windows\\Fonts\\NotoSansCJK-Regular.ttc"));
        }
    } else {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            v.push(p.into());
        }
    }
    v
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut used = None;
    for p in candidates() {
        if let Some(bytes) = map_static(&p) {
            let mut fd = FontData::from_static(bytes);
            fd.index = 0;
            fonts.font_data.insert("cjk".into(), Arc::new(fd));
            for fam in [FontFamily::Proportional, FontFamily::Monospace] {
                // 拉丁字用預設字型，中文退到系統中文字型
                fonts.families.entry(fam).or_default().insert(1, "cjk".into());
            }
            used = Some(p);
            break;
        }
    }
    crate::log(&format!("font: {:?}", used));
    ctx.set_fonts(fonts);
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    ctx.set_style(style);
}

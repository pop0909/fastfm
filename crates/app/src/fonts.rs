//! 執行時從系統讀中文字型（記憶體映射，不複製進 RAM）＋ Phosphor 向量圖示字型。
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
        for n in ["msjh.ttc", "msjhl.ttc", "mingliu.ttc", "msyh.ttc", "simsun.ttc", "NotoSansCJK-Regular.ttc", "NotoSansTC-VF.ttf", "NotoSansTC-Regular.otf", "malgun.ttf"] {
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

/// 中文字型只載入一次（測試會建立很多 Context）
fn cjk() -> Option<&'static [u8]> {
    static C: std::sync::OnceLock<Option<&'static [u8]>> = std::sync::OnceLock::new();
    *C.get_or_init(|| {
        for p in candidates() {
            if let Some(b) = map_static(&p) {
                crate::log(&format!("font: {:?}", p));
                return Some(b);
            }
        }
        crate::log("font: none");
        None
    })
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Some(bytes) = cjk() {
        fonts.font_data.insert("cjk".into(), Arc::new(FontData::from_static(bytes)));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(fam).or_default().insert(1, "cjk".into());
        }
    }
    // Phosphor 圖示（Private Use Area，不會跟文字衝突）
    fonts.font_data.insert("ph".into(), Arc::new(egui_phosphor::Variant::Regular.font_data()));
    fonts.font_data.insert("ph-fill".into(), Arc::new(egui_phosphor::Variant::Fill.font_data()));
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("ph".into());
    }
    let mut fill = vec!["ph-fill".to_string()];
    fill.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(FontFamily::Name("ph-fill".into()), fill);
    ctx.set_fonts(fonts);
}

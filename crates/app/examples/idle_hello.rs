//! 最小 eframe 程式：用來確認 wine 下的閒置 CPU 是否來自 eframe/winit 本身
use eframe::egui;
fn main() -> eframe::Result<()> {
    eframe::run_simple_native("idle-hello", eframe::NativeOptions { renderer: eframe::Renderer::Glow, ..Default::default() }, |ctx, _| {
        egui::CentralPanel::default().show(ctx, |ui| ui.label("hello"));
    })
}

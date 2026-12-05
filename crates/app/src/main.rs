#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod app;
mod args;
mod fmreg;
mod fonts;
mod nav;
mod pane;
mod pathx;
mod media;
mod platform;
mod preview;
mod settings;
mod testhook;
mod theme;
mod thumbs;
mod tools;
mod texcache;
mod layout;
mod props;
mod recyclebin;
mod winshell;
mod prevhost;
mod idxsvc;
mod elevated;
mod selftest;

use eframe::egui;

pub use args::Args;

/// 設定 FASTFM_LOG=檔案路徑 時寫入除錯/效能紀錄。
pub fn log(msg: &str) {
    if let Some(p) = std::env::var_os("FASTFM_LOG") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", msg);
        }
    }
}

fn main() -> eframe::Result<()> {
    {
        let a: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if a.len() == 3 && a[1] == "--selftest" {
            std::process::exit(selftest::run(std::path::Path::new(&a[2])));
        }
    }
    let args = args::parse_args();
    if let Some(cmd) = &args.default_fm {
        std::process::exit(fmreg::cli(cmd));
    }
    if let Some(job) = &args.elevated_op {
        std::process::exit(fastfm_core::elevate::run_helper(job));
    }
    // 主視窗還原上次的位置與大小（邏輯像素；其他視窗由 App 還原）
    let st = settings::Settings::load();
    let mut vp = egui::ViewportBuilder::default()
        .with_inner_size(st.main_size.unwrap_or([1280.0, 760.0]))
        .with_min_inner_size([640.0, 400.0])
        .with_title(app::window_title())
        // 不設的話 eframe 會用預設的 egui「e」圖示
        .with_icon(app::app_icon())
        .with_drag_and_drop(true);
    if let Some(p) = st.main_pos {
        vp = vp.with_position(p);
    }
    let opts = eframe::NativeOptions {
        viewport: vp,
        renderer: eframe::Renderer::Glow,
        vsync: true,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        hardware_acceleration: eframe::HardwareAcceleration::Preferred,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "FastFM",
        opts,
        Box::new(move |cc| {
            Ok(Box::new(app::App::new(cc, args)))
        }),
    )
}

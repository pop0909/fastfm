#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod app;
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

use eframe::egui;

/// 啟動參數（也用於自動化截圖）：
///   fastfm.exe [左窗格路徑] [--right=路徑] [--select=檔名] [--search=關鍵字]
///              [--tool=rename|dupes|space] [--autorun] [--exit-after-list]
#[derive(Default, Clone, Debug)]
pub struct Args {
    pub left: Option<std::path::PathBuf>,
    pub right: Option<std::path::PathBuf>,
    pub select: Option<String>,
    pub search: Option<String>,
    pub tool: Option<String>,
    pub autorun: bool,
    pub exit_after_list: bool,
    pub single: bool,
}

fn parse_args() -> Args {
    let mut a = Args::default();
    for s in std::env::args().skip(1) {
        if let Some(v) = s.strip_prefix("--right=") {
            a.right = Some(v.into());
        } else if let Some(v) = s.strip_prefix("--select=") {
            a.select = Some(v.into());
        } else if let Some(v) = s.strip_prefix("--search=") {
            a.search = Some(v.into());
        } else if let Some(v) = s.strip_prefix("--tool=") {
            a.tool = Some(v.into());
        } else if s == "--autorun" {
            a.autorun = true;
        } else if s == "--exit-after-list" {
            a.exit_after_list = true;
        } else if s == "--single" {
            a.single = true;
        } else if !s.starts_with("--") {
            a.left = Some(s.into());
        }
    }
    a
}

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
    let args = parse_args();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([640.0, 400.0])
            .with_title("FastFM 檔案管理器")
            .with_drag_and_drop(true),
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

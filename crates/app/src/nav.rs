//! 左側導覽窗格：常用資料夾、已釘選、磁碟。可點擊、中鍵開新分頁、右鍵選單、當拖放目標。
use crate::pane::{drop_is_move, Action, DragPayload};
use crate::platform;
use crate::settings::Settings;
use crate::testhook::rec;
use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;
use std::path::{Path, PathBuf};

pub struct NavItems {
    pub quick: Vec<(&'static str, Color32, String, PathBuf)>,
    pub drives: Vec<PathBuf>,
}

impl NavItems {
    pub fn load() -> NavItems {
        let defs: [(&str, &str, &str, Color32); 6] = [
            ("desktop", "桌面", ph::DESKTOP, Color32::from_rgb(52, 126, 219)),
            ("downloads", "下載", ph::DOWNLOAD_SIMPLE, Color32::from_rgb(30, 150, 90)),
            ("documents", "文件", ph::FILE_TEXT, Color32::from_rgb(110, 120, 135)),
            ("pictures", "圖片", ph::IMAGES, Color32::from_rgb(40, 140, 200)),
            ("videos", "影片", ph::FILM_STRIP, Color32::from_rgb(140, 82, 214)),
            ("music", "音樂", ph::MUSIC_NOTES, Color32::from_rgb(214, 70, 140)),
        ];
        let mut quick = vec![];
        for (k, label, icon, col) in defs {
            if let Some(p) = platform::known_folder(k) {
                if p.is_dir() {
                    quick.push((icon, col, label.to_string(), p));
                }
            }
        }
        NavItems { quick, drives: platform::drives() }
    }
}

pub enum NavReq {
    Go(PathBuf),
    NewTab(PathBuf),
    OtherPane(PathBuf),
    TogglePin(PathBuf),
    Unpin(usize),
    MovePin(usize, isize),
    Reveal(PathBuf),
}

pub fn nav_ui(ui: &mut Ui, items: &NavItems, s: &Settings, current: &Path, reqs: &mut Vec<NavReq>, actions: &mut Vec<Action>) {
    let vis = ui.visuals().clone();
    let acc = theme::accent(s);
    egui::ScrollArea::vertical().id_salt("nav").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        let section = |ui: &mut Ui, t: &str| {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(t).size(s.font_size - 2.0).color(vis.weak_text_color()));
            ui.add_space(2.0);
        };
        let entry = |ui: &mut Ui, icon: &str, icol: Color32, fill: bool, label: &str, path: &Path, pin_idx: Option<usize>, reqs: &mut Vec<NavReq>, actions: &mut Vec<Action>| {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), s.row_height + 2.0), Sense::click());
            rec(|| format!("nav.{}", label), r);
            let p = ui.painter();
            let cur = current == path;
            let real = !platform::is_virtual(path);
            let payload = egui::DragAndDrop::payload::<DragPayload>(ui.ctx());
            let mut hl = false;
            if let Some(pl) = &payload {
                if resp.contains_pointer() && real && pl.paths.iter().all(|x| x.parent() != Some(path) && !path.starts_with(x)) {
                    hl = true;
                    if let Some(pl) = resp.dnd_release_payload::<DragPayload>() {
                        let mov = drop_is_move(ui.ctx(), &pl.paths, path);
                        actions.push(Action::Drop { paths: pl.paths.clone(), dest: path.to_path_buf(), mov });
                    }
                }
            }
            if cur {
                p.rect_filled(r.shrink2(Vec2::new(2.0, 1.0)), 4.0, vis.selection.bg_fill);
                p.rect_filled(Rect::from_min_size(Pos2::new(r.left() + 3.0, r.center().y - 8.0), Vec2::new(3.0, 16.0)), 2.0, acc);
            } else if resp.hovered() || hl {
                p.rect_filled(r.shrink2(Vec2::new(2.0, 1.0)), 4.0, vis.widgets.hovered.weak_bg_fill);
            }
            if hl {
                p.rect_stroke(r.shrink2(Vec2::new(2.0, 1.0)), 4.0, Stroke::new(1.5_f32, acc), egui::StrokeKind::Inside);
            }
            let ifont = if fill { theme::icon_font(s.font_size + 3.0, true) } else { FontId::proportional(s.font_size + 3.0) };
            p.text(Pos2::new(r.left() + 20.0, r.center().y), Align2::CENTER_CENTER, icon, ifont, icol);
            let tr = Rect::from_min_max(Pos2::new(r.left() + 36.0, r.top()), Pos2::new(r.right() - 4.0, r.bottom()));
            p.with_clip_rect(tr).text(Pos2::new(tr.left(), r.center().y), Align2::LEFT_CENTER, label, FontId::proportional(s.font_size), vis.text_color());
            if resp.clicked() {
                reqs.push(NavReq::Go(path.to_path_buf()));
            }
            if resp.middle_clicked() && real {
                reqs.push(NavReq::NewTab(path.to_path_buf()));
            }
            let path = path.to_path_buf();
            let pinned = s.pinned.contains(&path);
            let resp = resp.on_hover_text(path.display().to_string());
            resp.context_menu(|ui| {
                crate::theme::menu_ui(ui);
                if ui.button(format!("{}  開啟", ph::FOLDER_OPEN)).clicked() {
                    reqs.push(NavReq::Go(path.clone()));
                    ui.close_menu();
                }
                if !real {
                    if ui.button(format!("{}  在新分頁開啟", ph::PLUS)).clicked() {
                        reqs.push(NavReq::NewTab(path.clone()));
                        ui.close_menu();
                    }
                } else {
                    if ui.button(format!("{}  在新分頁開啟", ph::PLUS)).clicked() {
                        reqs.push(NavReq::NewTab(path.clone()));
                        ui.close_menu();
                    }
                    if ui.button(format!("{}  在另一側窗格開啟", ph::SQUARE_SPLIT_HORIZONTAL)).clicked() {
                        reqs.push(NavReq::OtherPane(path.clone()));
                        ui.close_menu();
                    }
                    ui.separator();
                    if let Some(i) = pin_idx {
                        if ui.button(format!("{}  上移", ph::ARROW_UP)).clicked() {
                            reqs.push(NavReq::MovePin(i, -1));
                            ui.close_menu();
                        }
                        if ui.button(format!("{}  下移", ph::ARROW_DOWN)).clicked() {
                            reqs.push(NavReq::MovePin(i, 1));
                            ui.close_menu();
                        }
                        if ui.button(format!("{}  取消釘選", ph::PUSH_PIN_SLASH)).clicked() {
                            reqs.push(NavReq::Unpin(i));
                            ui.close_menu();
                        }
                    } else if ui.button(format!("{}  {}", if pinned { ph::PUSH_PIN_SLASH } else { ph::PUSH_PIN }, if pinned { "取消釘選" } else { "釘選到快速存取" })).clicked() {
                        reqs.push(NavReq::TogglePin(path.clone()));
                        ui.close_menu();
                    }
                    if ui.button(format!("{}  在檔案總管中顯示", ph::FOLDER_SIMPLE)).clicked() {
                        reqs.push(NavReq::Reveal(path.clone()));
                        ui.close_menu();
                    }
                }
            });
        };
        section(ui, "快速存取");
        for (icon, col, label, p) in &items.quick {
            entry(ui, icon, *col, false, label, p, None, reqs, actions);
        }
        if !s.pinned.is_empty() {
            section(ui, "已釘選");
            for (i, p) in s.pinned.iter().enumerate() {
                let label = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
                entry(ui, egui_phosphor::fill::FOLDER, Color32::from_rgb(234, 182, 58), true, &label, p, Some(i), reqs, actions);
            }
        }
        section(ui, "本機");
        entry(ui, ph::COMPUTER_TOWER, vis.text_color(), false, "本機", Path::new(""), None, reqs, actions);
        for d in &items.drives {
            let label = d.display().to_string();
            entry(ui, ph::HARD_DRIVE, vis.text_color(), false, &label, d, None, reqs, actions);
        }
        entry(ui, ph::TRASH, vis.text_color(), false, "資源回收筒", Path::new(platform::BIN_PATH), None, reqs, actions);
    });
}

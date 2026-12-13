//! The background choice in the interface, worded like App.vue: "Nicht ersetzen", a blurred
//! background, the web app's colours and an own picture (file picker). Shown on the preview
//! page and in the device dialog, with the state of the background protection
//! ("Hintergrundschutz wird vorbereitet …", errors) underneath.
//!
//! The replacement choice is kept in the settings; "Nicht ersetzen" never is and, like in
//! the web app, only lasts until the conference is left.

use std::path::PathBuf;
use std::sync::mpsc;

use super::*;
use vidconfer_core::background::{BackgroundChoice, BackgroundState, COLORS};

pub(super) const BACKGROUND_HINT: &str = "Eigene Bilder bleiben auf deinem Gerät. Die automatische Freistellung kann an Konturen ungenau sein. „Nicht ersetzen“ gilt nur, bis du die Konferenz verlässt.";

#[derive(Default)]
pub(super) struct BackgroundUi {
    /// The file picker runs on its own thread; its answer arrives here.
    picking: Option<mpsc::Receiver<Option<PathBuf>>>,
    /// A choice made in the interface that still has to be stored (an own picture only once
    /// it has loaded).
    persist: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Swatch {
    None,
    Blur,
    Color(usize),
    Image,
}

impl VidConferApp {
    fn background_choice_now(&self) -> Option<BackgroundChoice> {
        self.engine.background().map(|b| b.choice())
    }

    fn choose_background(&mut self, choice: BackgroundChoice) {
        let Some(background) = self.engine.background().cloned() else { return };
        background.set_choice(choice);
        self.background_ui.persist = true;
    }

    fn pick_background_image(&mut self, ctx: &egui::Context) {
        if self.background_ui.picking.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("vidconfer-file-picker".into()).spawn(move || {
            let file = crate::file_dialog::pick_image("Eigenes Hintergrundbild auswählen");
            let _ = tx.send(file);
            ctx.request_repaint();
        });
        if spawned.is_ok() {
            self.background_ui.picking = Some(rx);
        }
    }

    /// Picker answers, notices and storing the choice; called once per frame.
    pub(super) fn background_poll(&mut self) {
        if let Some(rx) = &self.background_ui.picking {
            match rx.try_recv() {
                Ok(file) => {
                    self.background_ui.picking = None;
                    if let Some(path) = file {
                        self.choose_background(BackgroundChoice::Image(path));
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.background_ui.picking = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let Some(background) = self.engine.background().cloned() else { return };
        if let Some(notice) = background.take_notice() {
            self.notify(notice);
        }
        let status = background.status();
        if self.background_ui.persist && !status.loading_image {
            self.background_ui.persist = false;
            if status.choice.replaces() && self.settings.background_choice() != status.choice {
                self.settings.set_background(&status.choice);
                self.settings.save();
            }
        }
    }

    /// Leaving the conference ends "Nicht ersetzen" (App.vue: a new camera always starts
    /// with replacement).
    pub(super) fn background_after_call(&mut self) {
        if self.background_choice_now() == Some(BackgroundChoice::None) {
            if let Some(background) = self.engine.background() {
                background.set_choice(self.settings.background_choice());
            }
        }
    }

    /// The state line: what the others see.
    pub(super) fn background_notice(&self, ui: &mut Ui, light: bool) {
        let Some(background) = self.engine.background() else { return };
        let status = background.status();
        if status.state == BackgroundState::Error {
            if light {
                ui.label(RichText::new(&status.message).size(12.0).color(LEAVE));
            } else {
                alert(ui, &status.message);
            }
            return;
        }
        let icon = match status.state {
            BackgroundState::Loading => Icon::Clock,
            BackgroundState::Off => Icon::Info,
            _ => Icon::Shield,
        };
        ui.scope_builder(UiBuilder::new().accessibility_role(Role::Status).accessibility_label(status.message.clone()), |ui| {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                icons::paint(ui.painter(), r, icon, if light { DIALOG_TITLE } else { BADGE_TEXT });
                let color = if light { DIALOG_TEXT } else { MUTED };
                ui.add(egui::Label::new(RichText::new(&status.message).size(if light { 11.0 } else { 12.0 }).color(color)).wrap());
            });
        });
    }

    /// The row of choices. `light`: on the white dialog.
    pub(super) fn background_choices(&mut self, ui: &mut Ui, id: &str, light: bool) {
        let Some(choice) = self.background_choice_now() else { return };
        let selected = match &choice {
            BackgroundChoice::None => Swatch::None,
            BackgroundChoice::Blur => Swatch::Blur,
            BackgroundChoice::Color(c) => COLORS.iter().position(|(_, v)| v == c).map(Swatch::Color).unwrap_or(Swatch::Image),
            BackgroundChoice::Image(_) => Swatch::Image,
        };
        let mut swatches = vec![
            (Swatch::None, "Hintergrund nicht ersetzen".to_owned(), "Nicht ersetzen".to_owned()),
            (Swatch::Blur, "Hintergrund weichzeichnen".to_owned(), "Unschärfe".to_owned()),
        ];
        for (i, (name, _)) in COLORS.iter().enumerate() {
            swatches.push((Swatch::Color(i), format!("Hintergrund {name}"), (*name).to_owned()));
        }
        swatches.push((Swatch::Image, "Eigenes Hintergrundbild auswählen".to_owned(), "Eigenes Bild".to_owned()));
        let ctx = ui.ctx().clone();
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("background-choices", id.to_owned()))
                .layout(Layout::left_to_right(Align::Center))
                .accessibility_role(Role::Group)
                .accessibility_label("Dein Hintergrund"),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (swatch, label, title) in swatches {
                    let is_selected = swatch == selected;
                    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    let resp = ui.interact(rect, Id::unique(("background", id, label.as_str())), Sense::click());
                    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, is_selected, &label));
                    paint_swatch(ui.painter(), rect, swatch, is_selected, resp.hovered(), light);
                    if resp.has_focus() {
                        ui.painter().rect_stroke(rect.expand(3.0), 11.0, focus_stroke(), StrokeKind::Outside);
                    }
                    let clicked = resp.clicked();
                    resp.on_hover_text(title);
                    if clicked {
                        match swatch {
                            Swatch::None => self.choose_background(BackgroundChoice::None),
                            Swatch::Blur => self.choose_background(BackgroundChoice::Blur),
                            Swatch::Color(i) => self.choose_background(BackgroundChoice::Color(COLORS[i].1)),
                            Swatch::Image => self.pick_background_image(&ctx),
                        }
                    }
                }
            },
        );
    }

    /// The background section of the device dialog (App.vue "Dein Hintergrund").
    pub(super) fn background_section(&mut self, ui: &mut Ui) {
        if self.engine.background().is_none() {
            return;
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Dein Hintergrund").size(14.0).color(DIALOG_TITLE).strong());
        let none = self.background_choice_now() == Some(BackgroundChoice::None);
        ui.label(
            RichText::new(if none {
                "Wird nicht ersetzt: Andere sehen deinen echten Hintergrund."
            } else {
                "Wird auf diesem Gerät ersetzt, bevor das Bild gesendet wird."
            })
            .size(12.0)
            .color(DIALOG_TEXT),
        );
        ui.add_space(4.0);
        self.background_choices(ui, "dialog", true);
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(BACKGROUND_HINT).size(11.0).color(DIALOG_TEXT)).wrap());
        ui.add_space(2.0);
        self.background_notice(ui, true);
    }
}

fn paint_swatch(p: &egui::Painter, rect: Rect, swatch: Swatch, selected: bool, hovered: bool, light: bool) {
    let radius = 9.0;
    let border = if light { Color32::from_rgb(0xc9, 0xd4, 0xc3) } else { Color32::from_rgba_unmultiplied(0xe1, 0xeb, 0xd5, 0x40) };
    let tile = if light { Color32::from_rgb(0xe8, 0xee, 0xe3) } else { Color32::from_rgb(0x20, 0x3a, 0x2e) };
    let fg = if light { DIALOG_TITLE } else { TOOLBAR_FG };
    match swatch {
        Swatch::Color(i) => {
            let [r, g, b] = COLORS[i].1;
            p.rect_filled(rect, radius, Color32::from_rgb(r, g, b));
        }
        Swatch::Blur => {
            // Soft, overlapping discs: a picture out of focus.
            p.rect_filled(rect, radius, tile);
            let c = rect.center();
            for (offset, r, alpha) in [(vec2(-6.0, -4.0), 9.0, 70u8), (vec2(6.0, 3.0), 10.0, 60), (vec2(-2.0, 6.0), 7.0, 80)] {
                for k in 0..4 {
                    let a = alpha / (k + 1);
                    p.circle_filled(c + offset, r - k as f32 * 1.5 + 3.0, Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), a));
                }
            }
        }
        Swatch::None | Swatch::Image => {
            p.rect_filled(rect, radius, tile);
        }
    }
    p.rect_stroke(rect, radius, egui::Stroke::new(1.0, if hovered { ACCENT } else { border }), StrokeKind::Inside);
    let inner = rect.shrink(9.0);
    let stroke = egui::Stroke::new(1.6, fg);
    match swatch {
        Swatch::None if !selected => paint_eye(p, inner, stroke),
        Swatch::Image => paint_picture(p, inner, stroke),
        _ => {}
    }
    if selected {
        let ring = if light { DIALOG_TITLE } else { ACCENT };
        p.rect_stroke(rect.expand(2.5), radius + 2.0, egui::Stroke::new(2.0, ring), StrokeKind::Outside);
        if swatch != Swatch::Image {
            let on = match swatch {
                Swatch::Color(i) if COLORS[i].0 == "Nacht" => Color32::WHITE,
                Swatch::Color(_) => DIALOG_TITLE,
                _ => fg,
            };
            paint_check(p, inner, egui::Stroke::new(2.2, on));
        }
    }
}

fn paint_eye(p: &egui::Painter, r: Rect, stroke: egui::Stroke) {
    let c = r.center();
    let (w, h) = (r.width() / 2.0, r.height() * 0.32);
    let top: Vec<egui::Pos2> = (0..=16).map(|i| {
        let t = i as f32 / 16.0 * std::f32::consts::PI;
        pos2(c.x - w * t.cos(), c.y - h * t.sin())
    }).collect();
    let bottom: Vec<egui::Pos2> = top.iter().map(|q| pos2(q.x, 2.0 * c.y - q.y)).collect();
    p.add(egui::Shape::line(top, stroke));
    p.add(egui::Shape::line(bottom, stroke));
    p.circle_stroke(c, r.height() * 0.17, stroke);
}

fn paint_check(p: &egui::Painter, r: Rect, stroke: egui::Stroke) {
    let points = vec![
        pos2(r.left() + r.width() * 0.12, r.top() + r.height() * 0.55),
        pos2(r.left() + r.width() * 0.4, r.top() + r.height() * 0.82),
        pos2(r.left() + r.width() * 0.9, r.top() + r.height() * 0.2),
    ];
    p.add(egui::Shape::line(points, stroke));
}

fn paint_picture(p: &egui::Painter, r: Rect, stroke: egui::Stroke) {
    p.rect_stroke(r, 3.0, stroke, StrokeKind::Inside);
    let points = vec![
        pos2(r.left() + 1.5, r.bottom() - 3.0),
        pos2(r.left() + r.width() * 0.4, r.top() + r.height() * 0.5),
        pos2(r.left() + r.width() * 0.62, r.top() + r.height() * 0.72),
        pos2(r.left() + r.width() * 0.75, r.top() + r.height() * 0.58),
        pos2(r.right() - 1.5, r.bottom() - 3.0),
    ];
    p.add(egui::Shape::line(points, stroke));
    p.circle_filled(pos2(r.left() + r.width() * 0.72, r.top() + r.height() * 0.3), 1.8, stroke.color);
}

//! The quiet update notice (see crate::update): shown on the start page, the preview and the
//! page after leaving, never during a call. The app only restarts when asked to.

use super::*;
use crate::update::{TEXT_AVAILABLE, UpdateState};

#[derive(Default)]
pub(super) struct UpdateUi {
    /// "Herunterladen und neu starten" was chosen: restart once the download is ready, if
    /// no call is running then.
    restart: bool,
    error: Option<String>,
}

impl VidConferApp {
    pub(super) fn update_notice(&mut self, ctx: &egui::Context, stage: Stage) {
        let Some(updater) = self.updater.clone() else { return };
        // Nothing during a call: no notice and no restart. A download that finishes during a
        // call waits; afterwards the notice asks again ("Jetzt neu starten").
        if stage == Stage::Call {
            self.update_ui.restart = false;
            return;
        }
        if updater.dismissed() {
            return;
        }
        let state = updater.state();
        if self.auto_update && matches!(state, UpdateState::Available { .. }) {
            updater.download();
            self.update_ui.restart = true;
        }
        if self.update_ui.restart && matches!(state, UpdateState::Ready { .. }) {
            self.update_ui.restart = false;
            match updater.apply_after_exit() {
                Ok(()) => {
                    // Velopack's updater waits for this process to end, then starts the new version.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Err(error) => self.update_ui.error = Some(error),
            }
        }
        let (text, action) = match &state {
            UpdateState::Available { version } => (format!("{TEXT_AVAILABLE} ({version})."), Some("Herunterladen und neu starten")),
            UpdateState::Downloading { version } => (format!("Version {version} wird heruntergeladen …"), None),
            UpdateState::Ready { version } if self.update_ui.error.is_none() => {
                (format!("Version {version} ist heruntergeladen."), Some("Jetzt neu starten"))
            }
            UpdateState::Ready { .. } => ("Das Update konnte nicht gestartet werden.".to_owned(), None),
            UpdateState::Failed { version: Some(_), .. } => {
                ("Das Update konnte nicht heruntergeladen werden.".to_owned(), Some("Erneut versuchen"))
            }
            _ => return,
        };
        let mut later = false;
        egui::Area::new(Id::new("update-notice"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .role(Role::Status)
            .accessible_name(text.clone())
            .show(ctx, |ui| {
                Frame::new()
                    .fill(TOAST_BG)
                    .stroke(egui::Stroke::new(1.0, TOAST_BORDER))
                    .corner_radius(12.0)
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            icons::paint(ui.painter(), r, Icon::Info, TOAST_TEXT);
                            ui.label(RichText::new(&text).size(12.0).color(TOAST_TEXT));
                        });
                        ui.horizontal(|ui| {
                            let small = |label: &str| {
                                egui::Button::new(RichText::new(label).size(12.0).color(TOAST_TEXT))
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::new(1.0, TOAST_BORDER))
                                    .corner_radius(9.0)
                                    .min_size(vec2(0.0, 30.0))
                            };
                            if let Some(action) = action {
                                if button(ui, small(action), 9.0).clicked() {
                                    self.update_ui.restart = true;
                                    self.update_ui.error = None;
                                    updater.download();
                                }
                            }
                            if button(ui, small("Später"), 9.0).clicked() {
                                later = true;
                            }
                        });
                    });
            });
        if later {
            updater.dismiss();
        }
    }
}

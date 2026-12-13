//! Host functions in the interface, worded like App.vue: "Konferenz starten" (create a room
//! on a server, with the login of the reverse proxy if it asks for one), the host's links on
//! the preview page, the waiting room in the participant list (admit, deny, deny and renew
//! the link), per-participant actions (mute, remove), the host settings dialog (lock, waiting
//! room, chat and whiteboard rules, mute all, renew the link, copy the host link) and "Für
//! alle beenden".

use super::*;
use vidconfer_core::HostCommand;
use vidconfer_core::link::NewRoom;
use vidconfer_core::protocol::WhiteboardMode;
use vidconfer_core::view::WaitingGuest;

pub(super) const DURATIONS: [(u32, &str); 5] =
    [(60, "1 Stunde"), (120, "2 Stunden"), (240, "4 Stunden"), (480, "8 Stunden"), (1440, "24 Stunden")];

pub(super) struct HostUi {
    server: String,
    user: String,
    login_password: String,
    title: String,
    room_password: String,
    duration: u32,
    waiting_room: bool,
    /// The participant the "Entfernen" dialog is about: (id, name).
    remove: Option<(String, String)>,
}

impl HostUi {
    pub(super) fn new(settings: &Settings) -> HostUi {
        HostUi {
            server: settings.server.clone().unwrap_or_default(),
            user: settings.server_user.clone().unwrap_or_default(),
            login_password: String::new(),
            title: String::new(),
            room_password: String::new(),
            duration: 120,
            waiting_room: false,
            remove: None,
        }
    }
}

fn field(ui: &mut Ui, id: &str, label: &str, value: &mut String, hint: &str, password: bool, limit: usize) -> Response {
    let label = ui.label(RichText::new(label).size(12.0).color(DIALOG_TITLE));
    let resp = ui
        .add(
            egui::TextEdit::singleline(value)
                .id(Id::unique(id))
                .hint_text(hint)
                .password(password)
                .char_limit(limit)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 8)),
        )
        .labelled_by(label.id);
    ui.add_space(6.0);
    resp
}

/// A small glass pill for actions in lists.
fn pill_button(ui: &mut Ui, text: &str, danger: bool, a11y: &str) -> Response {
    let color = if danger { DANGER_TEXT } else { TEXT };
    let b = egui::Button::new(RichText::new(text).size(11.0).color(color))
        .fill(if danger { DANGER_SOFT } else { GLASS })
        .stroke(egui::Stroke::new(1.0, if danger { DANGER_SOFT_BORDER } else { GLASS_BORDER }))
        .corner_radius(14.0)
        .min_size(vec2(0.0, 28.0));
    let resp = button(ui, b, 14.0);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a11y));
    resp
}

/// The accent pill for the main action of a row ("Zulassen").
fn accent_pill(ui: &mut Ui, text: &str, a11y: &str) -> Response {
    let b = egui::Button::new(RichText::new(text).size(11.0).color(ON_ACCENT))
        .fill(ACCENT)
        .stroke(egui::Stroke::new(1.0, ACCENT))
        .corner_radius(14.0)
        .min_size(vec2(0.0, 28.0));
    let resp = button(ui, b, 14.0);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a11y));
    resp
}

fn mode_choice<T: PartialEq + Copy>(ui: &mut Ui, id: &str, label: &str, current: T, options: &[(T, &str)]) -> Option<T> {
    ui.label(RichText::new(label).size(12.0).color(DIALOG_TITLE));
    let mut chosen = None;
    ui.scope_builder(
        UiBuilder::new()
            .id_salt(("mode", id.to_owned()))
            // Align::Min: a centred row would stretch over the whole height of the dialog.
            .layout(Layout::left_to_right(Align::Min))
            .accessibility_role(Role::RadioGroup)
            .accessibility_label(label.to_owned()),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (value, text) in options {
                let selected = *value == current;
                let b = egui::Button::new(RichText::new(*text).size(12.0).color(if selected { ON_ACCENT } else { TEXT }))
                    .fill(if selected { ACCENT } else { GLASS })
                    .stroke(egui::Stroke::new(1.0, if selected { ACCENT } else { GLASS_BORDER }))
                    .corner_radius(16.0)
                    .min_size(vec2(0.0, 32.0));
                let resp = button(ui, b, 16.0);
                resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, format!("{label}: {text}")));
                if resp.clicked() && !selected {
                    chosen = Some(*value);
                }
            }
        },
    );
    ui.add_space(8.0);
    chosen
}

impl VidConferApp {
    // ------------------------------------------------------------------ start page

    /// "Konferenz starten" below the invitation field.
    pub(super) fn create_room_entry(&mut self, ui: &mut Ui, busy: bool) {
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Selbst einladen?").size(13.0).color(MUTED));
            let b = quiet_button(ui, "Konferenz starten");
            if b.clicked() && !busy {
                self.open_dialog(Dialog::CreateRoom);
            }
        });
    }

    /// The web app's "Deine Konferenz starten" dialog. Returns true to close it.
    pub(super) fn create_room_dialog(&mut self, ui: &mut Ui, just_opened: bool) -> bool {
        let (busy, error) = {
            let v = self.engine.view();
            (v.stage == Stage::Creating, if v.stage == Stage::Start || v.stage == Stage::Creating { v.error.clone() } else { String::new() })
        };
        if self.engine.view().stage == Stage::Preview {
            return true;
        }
        ui.label(RichText::new("Ein eigener Raum für euch. Teile danach einfach den Link.").size(12.0).color(DIALOG_TEXT));
        ui.add_space(10.0);
        let ui_state = &mut self.host_ui;
        let first = field(ui, "create-server", "VidConfer-Server", &mut ui_state.server, "z. B. video.example.org", false, 300);
        if just_opened {
            if ui_state.server.is_empty() { first.request_focus() } else { ui.memory_mut(|m| m.request_focus(Id::unique("create-title"))) };
        }
        ui.label(RichText::new("Anmeldung (nur falls der Server sie verlangt)").size(11.0).color(DIALOG_TEXT));
        ui.add_space(2.0);
        ui.columns(2, |cols| {
            field(&mut cols[0], "create-user", "Benutzername", &mut ui_state.user, "", false, 200);
            field(&mut cols[1], "create-login", "Passwort der Anmeldung", &mut ui_state.login_password, "", true, 200);
        });
        let title = field(ui, "create-title", "Name der Konferenz", &mut ui_state.title, "Unsere Konferenz", false, 60);
        let mut submitted = title.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let pw = field(ui, "create-password", "Passwort (optional)", &mut ui_state.room_password, "Zusätzlicher Schutz für deinen Raum", true, 200);
        submitted |= pw.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let label = ui.label(RichText::new("Einladung gültig für").size(12.0).color(DIALOG_TITLE));
        let current = DURATIONS.iter().find(|(m, _)| *m == ui_state.duration).map(|(_, t)| *t).unwrap_or("2 Stunden");
        let combo = egui::ComboBox::from_id_salt("create-duration").selected_text(current).width(ui.available_width()).show_ui(ui, |ui| {
            for (minutes, text) in DURATIONS {
                ui.selectable_value(&mut ui_state.duration, minutes, text);
            }
        });
        combo.response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Einladung gültig für"));
        let _ = label;
        ui.label(RichText::new("Die Konferenz endet spätestens mit Ablauf der Einladung.").size(11.0).color(DIALOG_TEXT));
        ui.add_space(6.0);
        ui.checkbox(&mut ui_state.waiting_room, RichText::new("Warteraum: Gäste erst nach meiner Zulassung hereinlassen").size(12.0).color(DIALOG_TITLE));
        ui.add_space(4.0);
        ui.label(RichText::new("Die Windows-App legt Räume mit direkten Verbindungen an; den Servermodus gibt es nur im Browser.").size(11.0).color(DIALOG_TEXT));
        ui.add_space(8.0);
        if !error.is_empty() {
            alert(ui, &error);
            ui.add_space(6.0);
        }
        let ready = !self.host_ui.server.trim().is_empty() && !self.host_ui.title.trim().is_empty() && !busy;
        let mut close = false;
        ui.horizontal(|ui| {
            let create = primary_button(ui, if busy { "Raum wird erstellt …" } else { "Raum erstellen" }, ready);
            if (create.clicked() || submitted) && ready {
                self.create_room();
            }
            if busy {
                ui.add(egui::Spinner::new().color(ACCENT));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if dialog_button(ui, "Abbrechen", false).clicked() {
                    close = true;
                }
            });
        });
        close
    }

    fn create_room(&mut self) {
        let h = &self.host_ui;
        let new = NewRoom {
            server: h.server.trim().to_owned(),
            user: h.user.trim().to_owned(),
            login_password: h.login_password.clone(),
            title: h.title.trim().to_owned(),
            password: h.room_password.clone(),
            duration_minutes: h.duration,
            waiting_room: h.waiting_room,
        };
        let server = Some(new.server.clone()).filter(|s| !s.is_empty());
        let user = Some(new.user.clone()).filter(|s| !s.is_empty());
        if self.settings.server != server || self.settings.server_user != user {
            self.settings.server = server;
            self.settings.server_user = user;
            self.settings.save();
        }
        // The room password is needed to join as host as well; it is used once and dropped.
        self.password_input = new.password.clone();
        self.engine.create_room(new);
    }

    /// After creating: the password field of the preview is filled already, the dialog
    /// forgets its secrets.
    pub(super) fn room_created(&mut self) {
        self.host_ui.login_password.clear();
        self.host_ui.room_password.clear();
        self.host_ui.title.clear();
        if self.dialog == Some(Dialog::CreateRoom) {
            self.dialog = None;
        }
    }

    // ------------------------------------------------------------------ preview page

    /// On the preview page of a host: both links, with the advice to keep the host link.
    pub(super) fn preview_host_links(&mut self, ui: &mut Ui) {
        let (Some(host_link), Some(guest_link)) = (self.engine.host_link(), self.engine.guest_link()) else { return };
        ui.add_space(10.0);
        Frame::new()
            .fill(ACCENT_SOFT)
            .stroke(egui::Stroke::new(1.0, ACCENT_SOFT_BORDER))
            .corner_radius(RADIUS)
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.label(RichText::new("Du bist Gastgeber dieser Konferenz").size(13.0).color(TEXT).strong());
                ui.label(
                    RichText::new("Bewahre den Gastgeberlink sicher auf: Wer ihn hat, kann die Konferenz leiten. Gäste bekommen den Einladungslink.")
                        .size(11.0)
                        .color(MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if pill_button(ui, "Einladungslink kopieren", false, "Einladungslink kopieren").clicked() {
                        ui.ctx().copy_text(guest_link.clone());
                        self.notify("Einladungslink kopiert. Teile das Passwort am besten getrennt vom Link.");
                    }
                    if pill_button(ui, "Gastgeberlink kopieren", false, "Gastgeberlink kopieren").clicked() {
                        ui.ctx().copy_text(host_link.clone());
                        self.notify("Gastgeberlink kopiert. Gib ihn nicht weiter.");
                    }
                });
            });
    }

    // ------------------------------------------------------------------ call

    /// The "Gastgeber" button in the toolbar (host only).
    pub(super) fn host_button(&mut self, ui: &mut Ui, waiting: usize) {
        let badge = (waiting > 0).then(|| waiting.to_string());
        let a11y = if waiting > 0 {
            format!("Gastgeber-Einstellungen, {waiting} im Warteraum")
        } else {
            "Gastgeber-Einstellungen".to_owned()
        };
        let state = if self.dialog == Some(Dialog::Host) { ToolState::Active } else { ToolState::Normal };
        if toolbar_button(ui, "tool-host", Icon::Shield, "Gastgeber", &a11y, state, badge.as_deref(), true).clicked() {
            self.open_dialog(Dialog::Host);
        }
    }

    /// The waiting room at the top of the participant list (`.waiting-room`).
    pub(super) fn waiting_section(&mut self, ui: &mut Ui, waiting: &[WaitingGuest], waiting_room: bool, locked: bool) {
        if waiting.is_empty() && !waiting_room {
            return;
        }
        ui.scope_builder(UiBuilder::new().id_salt("waiting-room").accessibility_role(Role::Group).accessibility_label("Warteraum"), |ui| {
            Frame::new()
                .fill(GLASS)
                .stroke(egui::Stroke::new(1.0, GLASS_BORDER))
                .corner_radius(RADIUS)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        icons::paint(ui.painter(), r, Icon::Clock, ACCENT_TEXT);
                        ui.label(RichText::new(format!("Warteraum ({})", waiting.len())).size(13.0).color(TEXT));
                        if waiting.len() > 1 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if pill_button(ui, "Alle zulassen", false, "Alle Wartenden zulassen").clicked() {
                                    self.engine.host(HostCommand::AdmitAll);
                                }
                            });
                        }
                    });
                    if waiting.is_empty() {
                        ui.label(RichText::new("Gerade wartet niemand.").size(11.0).color(MUTED));
                    }
                    if locked && !waiting.is_empty() {
                        ui.label(RichText::new(vidconfer_core::session::LOCKED_TEXT).size(11.0).color(WARNING_TEXT));
                    }
                    for guest in waiting {
                        ui.add_space(6.0);
                        ui.scope_builder(
                            UiBuilder::new()
                                .id_salt(("waiting", guest.id.clone()))
                                .accessibility_role(Role::ListItem)
                                .accessibility_label(format!("{} wartet seit {}", guest.name, clock(guest.since))),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&guest.name).size(12.0).color(TEXT).strong());
                                    ui.label(RichText::new(format!("seit {}", clock(guest.since))).size(10.0).color(MUTED));
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if accent_pill(ui, "Zulassen", &format!("{} zulassen", guest.name)).clicked() {
                                        self.engine.host(HostCommand::Admit(guest.id.clone()));
                                    }
                                    if pill_button(ui, "Ablehnen", true, &format!("{} ablehnen", guest.name)).clicked() {
                                        self.engine.host(HostCommand::Deny(guest.id.clone()));
                                    }
                                    if pill_button(ui, "Ablehnen und Link erneuern", true, &format!("{} ablehnen und Einladungslink erneuern", guest.name))
                                        .on_hover_text("Lehnt ab und macht den bisherigen Einladungslink ungültig. Wer schon in der Konferenz ist, bleibt.")
                                        .clicked()
                                    {
                                        self.engine.host(HostCommand::DenyAndRenew(guest.id.clone()));
                                    }
                                });
                            },
                        );
                    }
                });
        });
        ui.add_space(10.0);
    }

    /// Host actions under a participant's row: mute, remove.
    pub(super) fn host_peer_actions(&mut self, ui: &mut Ui, peer: &PeerView) {
        ui.horizontal(|ui| {
            ui.add_space(40.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            if peer.microphone_on && pill_button(ui, "Stummschalten", false, &format!("{} stummschalten", peer.name)).clicked() {
                self.engine.host(HostCommand::Mute(peer.id.clone()));
            }
            if pill_button(ui, "Entfernen", true, &format!("{} entfernen", peer.name)).clicked() {
                self.host_ui.remove = Some((peer.id.clone(), peer.name.clone()));
                self.open_dialog(Dialog::RemovePeer);
            }
        });
        ui.add_space(4.0);
    }

    /// "Teilnehmer entfernen?" Returns true to close.
    pub(super) fn remove_dialog(&mut self, ui: &mut Ui, just_opened: bool) -> bool {
        let Some((id, name)) = self.host_ui.remove.clone() else { return true };
        ui.label(
            RichText::new(format!(
                "{name} verlässt die Konferenz sofort und kann nicht zurückkehren. Der Einladungslink wird dabei erneuert; alle anderen bleiben verbunden und bekommen den neuen Link."
            ))
            .size(12.0)
            .color(DIALOG_TEXT),
        );
        ui.add_space(20.0);
        let mut close = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if dialog_button(ui, "Entfernen", true).clicked() {
                self.engine.host(HostCommand::Remove(id.clone()));
                close = true;
            }
            let cancel = dialog_button(ui, "Abbrechen", false);
            if just_opened {
                cancel.request_focus();
            }
            close |= cancel.clicked();
        });
        if close {
            self.host_ui.remove = None;
        }
        close
    }

    /// The host settings (App.vue's host controls). Returns true to close.
    pub(super) fn host_dialog(&mut self, ui: &mut Ui, just_opened: bool) -> bool {
        let (locked, waiting_room, chat_mode, whiteboard_mode, host_link, guest_link, unverified, peers) = {
            let v = self.engine.view();
            (
                v.locked,
                v.waiting_room,
                v.chat_mode,
                v.whiteboard.mode,
                v.host_link.clone(),
                v.guest_link.clone(),
                v.state_unverified,
                v.peers.len(),
            )
        };
        if unverified {
            Frame::new().fill(DANGER_SOFT).stroke(egui::Stroke::new(1.0, WARNING_BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                ui.label(
                    RichText::new("Die wiederhergestellten Einstellungen sind nicht vom Gastgeber signiert und könnten veraltet sein. Die nächste Änderung signiert sie neu.")
                        .size(11.0)
                        .color(WARNING_TEXT),
                );
            });
            ui.add_space(8.0);
        }
        let lock_text = if locked { "Raum öffnen" } else { "Raum sperren" };
        ui.horizontal(|ui| {
            let lock = pill_button(ui, lock_text, false, lock_text);
            if just_opened {
                lock.request_focus();
            }
            if lock.clicked() {
                self.engine.host(HostCommand::Lock(!locked));
            }
            ui.label(
                RichText::new(if locked { "Gesperrt: Niemand Neues kommt herein." } else { "Offen für Gäste mit gültiger Einladung." })
                    .size(11.0)
                    .color(DIALOG_TEXT),
            );
        });
        ui.add_space(8.0);
        if let Some(on) = mode_choice(ui, "waiting-room", "Warteraum", waiting_room, &[(true, "An"), (false, "Aus")]) {
            self.engine.host(HostCommand::WaitingRoom(on));
        }
        if let Some(mode) = mode_choice(ui, "chat-mode", "Chat", chat_mode, &[(ChatMode::All, "Alle"), (ChatMode::Host, "Nur Gastgeber"), (ChatMode::Off, "Aus")]) {
            self.engine.host(HostCommand::Chat(mode));
        }
        if let Some(mode) = mode_choice(
            ui,
            "whiteboard-mode",
            "Wer darf zeichnen?",
            whiteboard_mode,
            &[(WhiteboardMode::All, "Alle"), (WhiteboardMode::Host, "Nur Gastgeber"), (WhiteboardMode::Off, "Aus")],
        ) {
            self.engine.host(HostCommand::Whiteboard(mode));
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if peers > 0 && pill_button(ui, "Alle stummschalten", false, "Alle Teilnehmer stummschalten").clicked() {
                self.engine.host(HostCommand::MuteAll);
            }
            if let Some(link) = guest_link {
                if pill_button(ui, "Einladungslink kopieren", false, "Einladungslink kopieren").clicked() {
                    ui.ctx().copy_text(link);
                    self.notify("Einladungslink kopiert. Teile das Passwort am besten getrennt vom Link.");
                }
            }
            if let Some(link) = host_link {
                if pill_button(ui, "Gastgeberlink kopieren", false, "Gastgeberlink kopieren").clicked() {
                    ui.ctx().copy_text(link);
                    self.notify("Gastgeberlink kopiert. Gib ihn nicht weiter.");
                }
            }
            if pill_button(ui, "Einladungslink erneuern", true, "Einladungslink erneuern")
                .on_hover_text("Der bisherige Einladungslink gilt danach nicht mehr. Wer schon in der Konferenz ist, bleibt.")
                .clicked()
            {
                self.engine.host(HostCommand::RenewLink);
            }
        });
        ui.add_space(16.0);
        let mut close = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if dialog_button(ui, "Fertig", false).clicked() {
                close = true;
            }
            if dialog_button(ui, "Für alle beenden", true).clicked() {
                self.open_dialog(Dialog::EndForAll);
            }
        });
        close
    }

    /// "Konferenz für alle beenden?" Returns true to close.
    pub(super) fn end_dialog(&mut self, ui: &mut Ui, just_opened: bool) -> bool {
        ui.label(
            RichText::new("Alle Verbindungen werden getrennt und die Einladung wird ungültig. Das lässt sich nicht rückgängig machen.")
                .size(12.0)
                .color(DIALOG_TEXT),
        );
        ui.add_space(20.0);
        let mut close = false;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if dialog_button(ui, "Für alle beenden", true).clicked() {
                self.engine.host(HostCommand::End);
                close = true;
            }
            let cancel = dialog_button(ui, "Abbrechen", false);
            if just_opened {
                cancel.request_focus();
            }
            close |= cancel.clicked();
        });
        close
    }
}

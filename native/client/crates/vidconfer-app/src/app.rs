//! The German interface of the Windows client, modelled on apps/web/src/App.vue: start page
//! (invitation link), preview (camera, microphone, name, password), call (gallery, shares,
//! participants, chat, toolbar) and the page after leaving.
//!
//! Rule from the gui-spike: every interactive area has an explicit, stable id, so keyboard
//! focus and screen readers (AccessKit) see the same widgets from frame to frame.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, Frame, Id, Key, Layout, Margin, Modifiers, Rect, Response, RichText, Sense,
    StrokeKind, Ui, UiBuilder, WidgetInfo, accesskit::Role, pos2, vec2,
};
use eframe::egui_wgpu;
use vidconfer_core::protocol::{ChatMode, Role as PeerRole, chat::MAX_CHAT_TEXT};
use vidconfer_core::{ChatEntry, Command, Engine, PeerStatus, PeerView, Route, Stage, VideoSlot};

use crate::gpu_video::{DrawParams, GpuVideo, MAX_DRAWS, VideoCallback};
use crate::icons::{self, Icon};
use crate::settings::Settings;
use crate::theme::{self, *};

mod background;
mod host;
mod quality;
mod share;
mod update;
mod whiteboard;

const NOTE_PRIVACY: &str = "Kein Konto. Keine Telemetrie. Direkte Verbindungen.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Devices,
    Leave,
    Share,
    ClearBoard,
    /// Host: settings of the running conference.
    Host,
    /// Host: remove the participant in `host_ui.remove`.
    RemovePeer,
    /// Host: end the conference for everybody.
    EndForAll,
    /// Start page: create a room as its host.
    CreateRoom,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolState {
    Normal,
    Off,
    Active,
}

pub struct VidConferApp {
    engine: Arc<Engine>,
    settings: Settings,
    link_input: String,
    name_input: String,
    password_input: String,
    chat_draft: String,
    chat_request: u64,
    pending_chat: Option<u64>,
    chat_open: bool,
    chat_seen: u64,
    participants_open: bool,
    dialog: Option<Dialog>,
    dialog_just_opened: bool,
    toasts: VecDeque<(String, Instant)>,
    focus_peer: Option<String>,
    render_state: Option<egui_wgpu::RenderState>,
    draws: Vec<DrawParams>,
    cpu_textures: HashMap<usize, (u64, egui::TextureHandle)>,
    last_stage: Stage,
    focus_input: bool,
    /// Diagnostics (environment variables, see main.rs): join automatically with this name,
    /// write a screenshot after a delay and close.
    pub auto_join: Option<String>,
    /// Diagnostics: open this side panel ("chat" or "participants") after joining.
    pub open_panel: Option<String>,
    pub screenshot: Option<(std::path::PathBuf, Instant)>,
    screenshot_state: Arc<std::sync::atomic::AtomicU8>,
    /// Diagnostics: share this source once admitted (`monitor:N`, `window:TITLE`, `synthetic`).
    pub auto_share: Option<String>,
    /// Diagnostics: draw these whiteboard strokes once connected (see whiteboard.rs).
    pub auto_draw: Option<String>,
    share_ui: share::ShareUi,
    whiteboard_ui: whiteboard::WhiteboardUi,
    background_ui: background::BackgroundUi,
    /// The update check of this start (main.rs); `None` in tests.
    pub updater: Option<Arc<crate::update::Updater>>,
    /// Diagnostics: download a found update and restart at once (outside a call).
    pub auto_update: bool,
    update_ui: update::UpdateUi,
    host_ui: host::HostUi,
}

impl VidConferApp {
    pub fn new(cc: &eframe::CreationContext<'_>, engine: Arc<Engine>, link: Option<String>) -> Self {
        theme::apply(&cc.egui_ctx);
        let render_state = cc.wgpu_render_state.clone();
        if let Some(rs) = &render_state {
            let video = GpuVideo::new(&rs.device, rs.target_format);
            rs.renderer.write().callback_resources.insert(video);
        }
        Self::with_render_state(engine, link, render_state)
    }

    /// Also used by the interface tests (no GPU: videos fall back to egui textures).
    pub fn with_render_state(
        engine: Arc<Engine>,
        link: Option<String>,
        render_state: Option<egui_wgpu::RenderState>,
    ) -> Self {
        let settings = Settings::load();
        let media = engine.media().clone();
        if settings.camera.is_some() || settings.microphone.is_some() {
            media.set_camera(false, Some(settings.camera.clone()));
            media.set_microphone(false, Some(settings.microphone.clone()));
        }
        media.set_speaker(settings.speaker.clone());
        let host_ui = host::HostUi::new(&settings);
        let mut app = VidConferApp {
            name_input: settings.name.clone(),
            settings,
            engine,
            link_input: String::new(),
            password_input: String::new(),
            chat_draft: String::new(),
            chat_request: 0,
            pending_chat: None,
            chat_open: false,
            chat_seen: 0,
            participants_open: false,
            dialog: None,
            dialog_just_opened: false,
            toasts: VecDeque::new(),
            focus_peer: None,
            render_state,
            draws: Vec::with_capacity(MAX_DRAWS),
            cpu_textures: HashMap::new(),
            last_stage: Stage::Start,
            focus_input: true,
            auto_join: None,
            open_panel: None,
            screenshot: None,
            screenshot_state: Default::default(),
            auto_share: None,
            auto_draw: None,
            share_ui: Default::default(),
            whiteboard_ui: Default::default(),
            background_ui: Default::default(),
            updater: None,
            auto_update: false,
            update_ui: Default::default(),
            host_ui,
        };
        app.apply_stored_resolution();
        if let Some(link) = link.filter(|l| !l.trim().is_empty()) {
            app.link_input = link.trim().to_owned();
            app.engine.open_link(&app.link_input);
        }
        app
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.toasts.push_back((text.into(), Instant::now()));
        while self.toasts.len() > 3 {
            self.toasts.pop_front();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Video

    /// Paints the newest frame of `slot` into `rect`. Returns false before the first frame.
    fn paint_video(&mut self, painter: &egui::Painter, slot: &Arc<VideoSlot>, rect: Rect, radius: f32, mirror: bool) -> bool {
        let Some((sequence, frame)) = slot.latest() else { return false };
        let key = Arc::as_ptr(slot) as usize;
        let content = contain(rect, frame.width as f32 / frame.height.max(1) as f32);
        if let Some(rs) = &self.render_state {
            if self.draws.len() >= MAX_DRAWS {
                return false;
            }
            {
                let mut renderer = rs.renderer.write();
                let Some(video) = renderer.callback_resources.get_mut::<GpuVideo>() else { return false };
                video.upload(&rs.device, &rs.queue, key, sequence, &frame);
            }
            let ppp = painter.ctx().pixels_per_point();
            let clip = content.intersect(rect);
            let slot_index = self.draws.len() as u32;
            self.draws.push(DrawParams {
                clip_px: [clip.min.x * ppp, clip.min.y * ppp, clip.max.x * ppp, clip.max.y * ppp],
                radius_px: radius * ppp,
                mirror,
            });
            painter.add(egui_wgpu::Callback::new_paint_callback(content, VideoCallback { key, slot: slot_index }));
            true
        } else {
            // CPU fallback (no wgpu adapter, interface tests).
            let ctx = painter.ctx().clone();
            let entry = self.cpu_textures.entry(key);
            let texture = match entry {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    if e.get().0 != sequence {
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [frame.width as usize, frame.height as usize],
                            &frame.to_rgba(),
                        );
                        e.get_mut().1.set(image, egui::TextureOptions::LINEAR);
                        e.get_mut().0 = sequence;
                    }
                    e.get().1.clone()
                }
                std::collections::hash_map::Entry::Vacant(v) => {
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied([frame.width as usize, frame.height as usize], &frame.to_rgba());
                    let handle = ctx.load_texture(format!("video-{key}"), image, egui::TextureOptions::LINEAR);
                    v.insert((sequence, handle.clone()));
                    handle
                }
            };
            let uv = if mirror {
                Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0))
            } else {
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
            };
            painter.add(egui::epaint::RectShape::filled(content, radius, Color32::WHITE).with_texture(texture.id(), uv));
            true
        }
    }

    fn begin_video(&mut self) {
        self.draws.clear();
        if let Some(rs) = &self.render_state {
            if let Some(video) = rs.renderer.write().callback_resources.get_mut::<GpuVideo>() {
                video.begin_frame();
            }
        }
    }

    fn end_video(&mut self) {
        if let Some(rs) = &self.render_state {
            if let Some(video) = rs.renderer.write().callback_resources.get_mut::<GpuVideo>() {
                video.write_params(&rs.queue, &self.draws);
                video.end_frame();
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Start page

    fn start_page(&mut self, ui: &mut Ui, checking: bool, error: &str) {
        centered_column(ui, 560.0, |ui| {
            eyebrow(ui, "VIDCONFER FÜR WINDOWS");
            ui.label(RichText::new("Einer Konferenz beitreten").size(30.0).color(TEXT));
            ui.add_space(6.0);
            ui.label(
                RichText::new("Füge den Einladungslink ein, den du vom Gastgeber erhalten hast.").size(14.0).color(MUTED),
            );
            ui.add_space(22.0);
            let label = ui.label(RichText::new("Einladungslink").size(12.0).color(TEXT));
            let edit = egui::TextEdit::singleline(&mut self.link_input)
                .id(Id::unique("link-input"))
                .hint_text("https://…/room/…#k=…")
                .desired_width(f32::INFINITY)
                .char_limit(4000)
                .margin(Margin::symmetric(10, 9));
            let response = ui.add_enabled(!checking, edit).labelled_by(label.id);
            if self.focus_input {
                response.request_focus();
                self.focus_input = false;
            }
            let submitted = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            if !error.is_empty() {
                alert(ui, error);
                ui.add_space(8.0);
            }
            ui.horizontal(|ui| {
                let label = if checking { "Einladung wird geprüft …" } else { "Weiter" };
                let go = primary_button(ui, label, !checking && !self.link_input.trim().is_empty());
                if (go.clicked() || submitted) && !checking {
                    self.engine.open_link(&self.link_input);
                }
                if checking {
                    ui.add(egui::Spinner::new().color(ACCENT));
                }
            });
            self.create_room_entry(ui, checking);
            ui.add_space(26.0);
            privacy_note(ui, NOTE_PRIVACY);
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Der Link enthält die Zugangsberechtigung zu deiner Konferenz. Die App speichert ihn nicht und sendet ihn nur an den Server aus dem Link.",
                )
                .size(11.0)
                .color(ROW_SUB),
            );
        });
    }

    // -----------------------------------------------------------------------------------------
    // Preview page

    fn preview_page(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let (room, error, mic_on) = {
            let v = self.engine.view();
            (v.room.clone().unwrap_or_default(), v.error.clone(), self.engine.media().state().microphone_on)
        };
        let media = self.engine.media().state();
        let full = ui.max_rect();
        let content = Rect::from_center_size(
            full.center(),
            vec2(full.width().min(1100.0) - 40.0, full.height().min(720.0) - 40.0),
        );
        let mut ui = ui.new_child(UiBuilder::new().max_rect(content).id_salt("preview-page"));
        eyebrow(&mut ui, "GLEICH GEHT’S LOS");
        ui.label(RichText::new(&room.title).size(28.0).color(TEXT));
        ui.label(RichText::new("Ein kurzer Blick auf Kamera und Mikrofon. Dann bist du dabei.").size(14.0).color(MUTED));
        ui.add_space(18.0);
        let body = ui.available_rect_before_wrap();
        let left = Rect::from_min_size(body.min, vec2(body.width() * 0.58, body.height()));
        let right = Rect::from_min_max(pos2(left.right() + 28.0, body.top()), body.max);

        // Camera preview with controls.
        let tile = Rect::from_min_size(left.min, vec2(left.width(), (left.width() * 9.0 / 16.0).min(left.height() - 190.0)));
        let preview = self.engine.media().preview.clone();
        let name = if self.name_input.trim().is_empty() { "Deine Vorschau".to_owned() } else { self.name_input.trim().to_owned() };
        self.self_tile(&mut ui, tile, &preview, &name, media.camera_on, mic_on, false, "preview-tile");
        if !media.camera_on {
            let b = Rect::from_center_size(tile.center(), vec2(250.0, 44.0));
            let slot = ui.painter().add(egui::Shape::Noop);
            let resp = ui.put(
                b,
                egui::Button::new(RichText::new("Kameravorschau einschalten").size(13.0).color(PRIMARY_TEXT))
                    .fill(Color32::TRANSPARENT)
                    .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
                    .corner_radius(22.0),
            );
            theme::paint_gradient_button(ui.painter(), slot, &resp);
            if resp.clicked() {
                self.engine.set_camera(true);
            }
        }
        let controls = Rect::from_center_size(pos2(tile.center().x, tile.bottom() + 34.0), vec2(170.0, 48.0));
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(controls)
                .layout(Layout::left_to_right(Align::Center))
                .id_salt("preview-controls")
                .accessibility_role(Role::Toolbar)
                .accessibility_label("Kamera und Mikrofon"),
            |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if round_button(ui, if mic_on { Icon::Mic } else { Icon::MicOff }, !mic_on, if mic_on { "Mikrofon ausschalten" } else { "Mikrofon einschalten" }).clicked() {
                    self.toggle_mic();
                }
                if round_button(ui, if media.camera_on { Icon::Video } else { Icon::VideoOff }, !media.camera_on, if media.camera_on { "Kamera ausschalten" } else { "Kamera einschalten" }).clicked() {
                    self.engine.set_camera(!media.camera_on);
                }
                if round_button(ui, Icon::Settings, false, "Geräte auswählen").clicked() {
                    self.open_dialog(Dialog::Devices);
                }
            },
        );
        let notice_rect = Rect::from_min_max(pos2(left.left(), controls.bottom() + 6.0), pos2(left.right(), left.bottom()));
        ui.scope_builder(UiBuilder::new().max_rect(notice_rect).id_salt("camera-notice"), |ui| {
            if !media.camera_error.is_empty() {
                alert(ui, &media.camera_error);
            }
            if self.engine.background().is_some() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Dein Hintergrund").size(12.0).color(TEXT));
                    ui.add_space(6.0);
                    self.background_choices(ui, "preview", false);
                });
                ui.add_space(2.0);
                self.background_notice(ui, false);
            }
            if !media.audio_available && !self.engine.media().synthetic() {
                note(ui, Icon::MicOff, "Es wurde kein Audiogerät gefunden. Du kannst trotzdem teilnehmen, hörst und sprichst dann aber nicht.");
            }
        });

        // Form, on a glass card (painted into a slot once its height is known).
        let card = ui.painter().add(egui::Shape::Noop);
        let form = ui.scope_builder(UiBuilder::new().max_rect(right.shrink(26.0)).id_salt("preview-form"), |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(17.0, 17.0), Sense::hover());
                icons::paint(ui.painter(), r, Icon::Link, BADGE_TEXT);
                let host = self.engine.host_link().is_some();
                ui.label(RichText::new(if host { "Deine Konferenz" } else { "Du bist eingeladen" }).size(12.0).color(BADGE_TEXT));
            });
            ui.add_space(4.0);
            ui.label(RichText::new("Wie dürfen wir dich nennen?").size(20.0).color(TEXT));
            ui.add_space(14.0);
            let label = ui.label(RichText::new("Dein Anzeigename").size(12.0).color(TEXT));
            let name = ui.add(
                egui::TextEdit::singleline(&mut self.name_input)
                    .id(Id::unique("display-name"))
                    .hint_text("Zum Beispiel: Alex")
                    .char_limit(60)
                    .desired_width(f32::INFINITY)
                    .margin(Margin::symmetric(10, 9)),
            ).labelled_by(label.id);
            if self.focus_input && self.last_stage == Stage::Preview {
                name.request_focus();
                self.focus_input = false;
            }
            let mut submitted = name.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            // The host link authenticates without the conference password.
            let is_host = self.engine.host_link().is_some();
            if room.password_required && !is_host {
                ui.add_space(8.0);
                let label = ui.label(RichText::new("Konferenzpasswort").size(12.0).color(TEXT));
                let pw = ui.add(
                    egui::TextEdit::singleline(&mut self.password_input)
                        .id(Id::unique("conference-password"))
                        .password(true)
                        .hint_text("Passwort aus deiner Einladung")
                        .char_limit(200)
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(10, 9)),
                ).labelled_by(label.id);
                submitted |= pw.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            }
            ui.add_space(12.0);
            if !error.is_empty() {
                alert(ui, &error);
                ui.add_space(8.0);
            }
            let ready = !self.name_input.trim().is_empty() && (!room.password_required || is_host || !self.password_input.is_empty());
            let slot = ui.painter().add(egui::Shape::Noop);
            let join = ui.add_enabled(
                ready,
                // Grow atoms on both sides centre the text like the web's full-width button.
                egui::Button::new((egui::Atom::grow(), RichText::new("Jetzt beitreten").size(15.0).color(PRIMARY_TEXT), egui::Atom::grow()))
                    .fill(Color32::TRANSPARENT)
                    .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
                    .corner_radius(25.0)
                    .min_size(vec2(ui.available_width(), 50.0)),
            );
            theme::paint_gradient_button(ui.painter(), slot, &join);
            if (join.clicked() || submitted) && ready {
                self.join(ctx);
            }
            ui.add_space(14.0);
            privacy_note(ui, NOTE_PRIVACY);
            ui.add_space(6.0);
            if room.expires_at > 0 {
                note(ui, Icon::Clock, &format!("Einladung gültig bis {}", clock(room.expires_at)));
            }
            if is_host {
                self.preview_host_links(ui);
            }
            ui.add_space(10.0);
            if quiet_button(ui, "Anderen Einladungslink verwenden").clicked() {
                self.engine.reset();
                self.focus_input = true;
            }
        });
        ui.painter().set(card, theme::surface_shape(form.response.rect.expand(26.0), RADIUS_XL, theme::Surface::Glass));
    }

    fn join(&mut self, _ctx: &egui::Context) {
        let name = vidconfer_core::protocol::clean_name(&self.name_input, "Teilnehmer");
        self.name_input = name.clone();
        if self.settings.name != name {
            self.settings.name = name.clone();
            self.settings.save();
        }
        let password = std::mem::take(&mut self.password_input);
        self.chat_draft.clear();
        self.chat_seen = 0;
        self.focus_peer = None;
        self.engine.join(&name, &password);
    }

    fn toggle_mic(&mut self) {
        let on = self.engine.media().state().microphone_on;
        self.engine.set_microphone(!on);
        if !on && !self.engine.media().state().microphone_on && !self.engine.media().synthetic() {
            self.notify("Das Mikrofon ist nicht verfügbar. Bitte in den Geräten ein anderes auswählen.");
        }
    }

    // -----------------------------------------------------------------------------------------
    // Call

    fn header(&mut self, ui: &mut Ui, title: &str, count: usize, locked: bool, authenticated: bool, started: Option<Instant>) {
        let rect = ui.max_rect();
        let painter = ui.painter().clone();
        // A floating glass bar, like the toolbar dock at the bottom.
        let bar = Rect::from_min_max(pos2(rect.left() - 7.0, rect.top() + 10.0), pos2(rect.right() + 7.0, rect.bottom() - 4.0));
        theme::surface(&painter, bar, RADIUS_LG, theme::Surface::Glass);
        let cy = bar.center().y;
        brand(&painter, pos2(rect.left() + 4.0, cy));
        let secs = started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
        let elapsed = if secs >= 3600 {
            format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
        } else {
            format!("{:02}:{:02}", (secs / 60) % 60, secs % 60)
        };
        let title_rect = Rect::from_center_size(pos2(rect.center().x, cy - 9.0), vec2(rect.width() * 0.4, 20.0));
        ui.put(title_rect, egui::Label::new(RichText::new(title).size(14.0).color(TEXT)).selectable(false).truncate());
        let info = format!("{elapsed}  |  {count} Teilnehmer{}", if locked { "  · gesperrt" } else { "" });
        let info_w = painter.layout_no_wrap(info.clone(), font(10.0), MUTED).size().x;
        let info_rect = Rect::from_center_size(pos2(rect.center().x + 6.0, cy + 10.0), vec2(260.0, 16.0));
        ui.put(info_rect, egui::Label::new(RichText::new(info).size(10.0).color(MUTED)).selectable(false));
        // The status dot of the web's call title.
        let dot = pos2(info_rect.center().x - info_w / 2.0 - 8.0, info_rect.center().y);
        painter.circle_filled(dot, 5.5, STATUS_DOT.gamma_multiply(0.18));
        painter.circle_filled(dot, 3.0, STATUS_DOT);
        let badge_text = if authenticated { "Direkt & verschlüsselt" } else { "Zugang wird geprüft" };
        let g = painter.layout_no_wrap(badge_text.into(), font(10.0), TEXT);
        let badge = Rect::from_min_size(pos2(rect.right() - g.size().x - 42.0, cy - 15.0), vec2(g.size().x + 42.0, 30.0));
        let resp = ui.interact(badge, Id::unique("security-badge"), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{badge_text} – Verbindungsdetails")));
        theme::pill(&painter, badge, if resp.hovered() { GLASS_HOVER } else { BADGE_BG }, badge_border());
        let shield = if authenticated { SUCCESS } else { WARNING };
        icons::paint(&painter, Rect::from_center_size(pos2(badge.left() + 19.0, cy), vec2(15.0, 15.0)), Icon::Shield, shield);
        painter.galley(pos2(badge.left() + 32.0, cy - g.size().y / 2.0), g, TEXT);
        focus_ring(&painter, &resp, badge.expand(2.0), 17.0);
        if resp.clicked() {
            let text = self.connection_summary();
            self.notify(text);
        }
    }

    fn connection_summary(&self) -> String {
        let v = self.engine.view();
        let connected = v.peers.iter().filter(|p| p.status == PeerStatus::Connected).count();
        let relayed = v.peers.iter().filter(|p| p.route == Some(Route::Relay)).count();
        let mut text = format!(
            "{connected} von {} Gegenstellen verbunden. Audio, Video und Chat sind Ende-zu-Ende per DTLS-SRTP verschlüsselt; die Schlüssel sind an die vom Gastgeber zugelassenen Teilnehmer gebunden.",
            v.peers.len()
        );
        if relayed > 0 {
            text.push_str(&format!(
                " {relayed} davon über das TURN-Relay des Servers; es leitet nur verschlüsselte Pakete weiter."
            ));
        }
        text
    }

    fn toolbar(&mut self, ui: &mut Ui, count: usize, unread: u64, guest_link: Option<String>) {
        let rect = ui.max_rect();
        // The floating glass dock (`.call-toolbar`).
        let dock = Rect::from_min_max(pos2(rect.left() - 9.0, rect.top() - 7.0), pos2(rect.right() + 9.0, rect.bottom() + 4.0));
        theme::surface(ui.painter(), dock, RADIUS_XL, theme::Surface::Panel);
        let gap = 12.0;
        let left = Rect::from_min_size(rect.min, vec2(260.0, rect.height()));
        let (host, waiting) = { let v = self.engine.view(); (v.host, v.waiting.len()) };
        let buttons = if host { 6.0 } else { 5.0 };
        let center = Rect::from_center_size(rect.center(), vec2(buttons * 65.0 + (buttons - 1.0) * gap + 20.0, rect.height()));
        let right = Rect::from_min_max(pos2(rect.right() - 160.0, rect.top()), rect.max);
        let group = |label: &str, r: Rect, align: Layout| {
            UiBuilder::new()
                .id_salt(("toolbar-group", label.to_owned()))
                .max_rect(r)
                .layout(align)
                .accessibility_role(Role::Toolbar)
                .accessibility_label(label.to_owned())
        };
        let media = self.engine.media().state();
        ui.scope_builder(group("Medien", left, Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let mic = media.microphone_on;
            let (a11y, caption, icon) =
                if mic { ("Mikrofon ausschalten", "Mikrofon an", Icon::Mic) } else { ("Mikrofon einschalten", "Mikrofon aus", Icon::MicOff) };
            if toolbar_button(ui, "tool-mic", icon, caption, a11y, if mic { ToolState::Normal } else { ToolState::Off }, None, true)
                .on_hover_text("Mikrofon · Alt+M")
                .clicked()
            {
                self.toggle_mic();
            }
            let cam = media.camera_on;
            let (a11y, caption, icon) =
                if cam { ("Kamera ausschalten", "Kamera an", Icon::Video) } else { ("Kamera einschalten", "Kamera aus", Icon::VideoOff) };
            if toolbar_button(ui, "tool-camera", icon, caption, a11y, if cam { ToolState::Normal } else { ToolState::Off }, None, true)
                .on_hover_text("Kamera · Alt+V")
                .clicked()
            {
                self.engine.set_camera(!cam);
            }
            // Divider before the share button, as in App.vue.
            let (r, _) = ui.allocate_exact_size(vec2(1.0, 38.0), Sense::hover());
            ui.painter().vline(r.center().x, r.y_range(), egui::Stroke::new(1.0, divider()));
            let authenticated = self.engine.view().authenticated;
            self.share_button(ui, authenticated);
        });
        ui.scope_builder(group("Konferenz", center, Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            // The whiteboard comes first, as in App.vue.
            let authenticated = self.engine.view().authenticated;
            self.whiteboard_button(ui, authenticated);
            let count_text = count.to_string();
            let a11y = if self.participants_open { "Teilnehmerliste schließen" } else { "Teilnehmerliste öffnen" };
            let state = if self.participants_open { ToolState::Active } else { ToolState::Normal };
            if toolbar_button(ui, "tool-participants", Icon::Users, "Teilnehmer", a11y, state, Some(&count_text), true).clicked() {
                self.participants_open = !self.participants_open;
                if self.participants_open {
                    self.chat_open = false;
                }
            }
            let badge = (unread > 0).then(|| if unread > 99 { "99+".to_owned() } else { unread.to_string() });
            let a11y = if unread > 0 {
                format!("Chat, {unread} {}", if unread == 1 { "ungelesene Nachricht" } else { "ungelesene Nachrichten" })
            } else if self.chat_open {
                "Chat schließen".to_owned()
            } else {
                "Chat öffnen".to_owned()
            };
            let state = if self.chat_open { ToolState::Active } else { ToolState::Normal };
            if toolbar_button(ui, "tool-chat", Icon::Chat, "Chat", &a11y, state, badge.as_deref(), true).clicked() {
                self.chat_open = !self.chat_open;
                if self.chat_open {
                    self.participants_open = false;
                }
            }
            let can_invite = guest_link.is_some();
            if toolbar_button(ui, "tool-invite", Icon::Link, "Einladen", "Einladungslink kopieren", ToolState::Normal, None, can_invite).clicked() {
                if let Some(link) = guest_link {
                    ui.ctx().copy_text(link);
                    self.notify("Einladungslink kopiert. Teile das Passwort am besten getrennt vom Link.");
                }
            }
            if toolbar_button(ui, "tool-devices", Icon::Settings, "Geräte", "Geräte auswählen", ToolState::Normal, None, true).clicked() {
                self.open_dialog(Dialog::Devices);
            }
            if host {
                self.host_button(ui, waiting);
            }
        });
        ui.scope_builder(group("Konferenz verlassen", right, Layout::right_to_left(Align::Center)), |ui| {
            let leave = egui::Button::new(RichText::new("Verlassen").size(13.0).color(Color32::WHITE))
                .fill(LEAVE)
                .stroke(egui::Stroke::new(1.0, stop_border()))
                .corner_radius(21.0)
                .min_size(vec2(122.0, 42.0));
            if button(ui, leave, 22.0).clicked() {
                self.open_dialog(Dialog::Leave);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn self_tile(&mut self, ui: &mut Ui, rect: Rect, slot: &Arc<VideoSlot>, name: &str, camera_on: bool, mic_on: bool, compact: bool, id: &str) {
        let resp = ui.interact(rect, Id::unique(id), Sense::hover());
        resp.widget_info(|| {
            WidgetInfo::labeled(
                Role::Image,
                true,
                format!("{name} (Du), {}{}", if mic_on { "Mikrofon an" } else { "Mikrofon aus" }, if camera_on { "" } else { ", Kamera aus" }),
            )
        });
        let radius = if compact { 12.0 } else { 20.0 };
        theme::shadow(ui.painter(), rect, radius, 8, 18, 90);
        let p = ui.painter_at(rect);
        let drawn = camera_on && {
            p.rect_filled(rect, radius, VIDEO_BG);
            self.paint_video(&p, slot, rect, radius, true)
        };
        if camera_on && !drawn {
            p.text(rect.center(), Align2::CENTER_CENTER, "Kamera startet …", font(11.0), MUTED);
        }
        if !camera_on {
            avatar(&p, rect, radius, name);
        }
        tile_overlay(&p, rect, name, mic_on, true, compact, false, radius);
    }

    fn peer_tile(&mut self, ui: &mut Ui, rect: Rect, peer: &PeerView, compact: bool, big: bool) {
        let id = Id::unique(("tile", &peer.id, big));
        let resp = ui.interact(rect, id, Sense::click());
        let status = peer_status_text(peer);
        let label = format!(
            "{}{}, {}{}, {status}. {}",
            if big { "Großansicht: " } else { "" },
            peer.name,
            if peer.microphone_on { "Mikrofon an" } else { "Mikrofon aus" },
            if peer.camera_on { "" } else { ", Kamera aus" },
            if big || self.focus_peer.as_deref() == Some(&peer.id) { "Großansicht schließen" } else { "Großansicht öffnen" },
        );
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if resp.clicked() {
            self.focus_peer = if self.focus_peer.as_deref() == Some(&peer.id) { None } else { Some(peer.id.clone()) };
        }
        let radius = if compact && !big { 12.0 } else { 20.0 };
        theme::shadow(ui.painter(), rect, radius, 8, 18, 90);
        let p = ui.painter_at(rect);
        let mut drawn = false;
        if peer.camera_on {
            p.rect_filled(rect, radius, VIDEO_BG);
            if let Some(camera) = &peer.camera {
                drawn = self.paint_video(&p, camera, rect, radius, false);
            }
            if !drawn {
                p.text(rect.center(), Align2::CENTER_CENTER, "Video wird geladen …", font(10.0), MUTED);
            }
        } else {
            avatar(&p, rect, radius, &peer.name);
        }
        if peer.status != PeerStatus::Connected {
            let g = p.layout_no_wrap(status.into(), font(10.0), NAME_TEXT);
            let r = Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 10.0), g.size() + vec2(18.0, 8.0));
            theme::pill(&p, r, name_bg(), self_border());
            p.galley(r.min + vec2(9.0, 4.0), g, NAME_TEXT);
        }
        let speaking = peer.microphone_on && !peer.locally_muted && peer.level.get() > 0.02;
        tile_overlay(&p, rect, &peer.name, peer.microphone_on, false, compact && !big, peer.locally_muted, radius);
        if resp.hovered() || resp.has_focus() {
            let s = if compact { 22.0 } else { 32.0 };
            let r = Rect::from_min_size(pos2(rect.right() - 10.0 - s, rect.top() + 10.0), vec2(s, s));
            theme::pill(&p, r, expand_bg(), self_border());
            icons::paint(&p, r.shrink(s * 0.28), Icon::Expand, NAME_TEXT);
        }
        if speaking {
            // `.video-tile.is-speaking`: accent border with a soft halo around the tile.
            ui.painter().rect_stroke(rect.expand(1.0), radius + 1.0, egui::Stroke::new(4.0, theme::ACCENT_SOFT), StrokeKind::Outside);
            p.rect_stroke(rect, radius, egui::Stroke::new(2.0, SPEAKING), StrokeKind::Inside);
        } else {
            p.rect_stroke(rect, radius, egui::Stroke::new(1.0, tile_border()), StrokeKind::Inside);
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(rect.expand(3.0), radius + 3.0, focus_stroke(), StrokeKind::Outside);
        }
    }

    fn stage(&mut self, ui: &mut Ui, peers: &[PeerView], self_name: &str, waiting: bool, authenticated: bool, mute_notice: &str) {
        let full = ui.max_rect();
        let inner = Rect::from_min_max(full.min + vec2(24.0, 20.0), full.max - vec2(24.0, 10.0));
        let media = self.engine.media().state();
        let screens = self.stage_shares(peers);
        if self.focus_peer.as_ref().is_some_and(|f| !peers.iter().any(|p| &p.id == f)) {
            self.focus_peer = None;
        }
        let focused = self.focus_peer.as_ref().and_then(|f| peers.iter().find(|p| &p.id == f)).cloned();
        let mut gallery = inner;
        if self.whiteboard_ui.open {
            gallery.min.y = self.whiteboard_stage(ui, inner, &screens, focused.as_ref());
        } else if !screens.is_empty() || focused.is_some() {
            gallery.min.y = self.shared_stage(ui, inner, &screens, focused.as_ref());
        }
        let count = peers.len() + 1;
        let gap = 10.0;
        let columns = grid_columns(count, gallery.width(), gallery.height(), gap);
        let rows = count.div_ceil(columns);
        let tw = (gallery.width() - gap * (columns as f32 - 1.0)) / columns as f32;
        let th = ((gallery.height() - gap * (rows as f32 - 1.0)) / rows as f32).min(tw * 9.0 / 16.0);
        let tw = tw.min(th * 16.0 / 9.0);
        let total_w = columns as f32 * tw + (columns as f32 - 1.0) * gap;
        let total_h = rows as f32 * th + (rows as f32 - 1.0) * gap;
        let origin = pos2(gallery.center().x - total_w / 2.0, gallery.center().y - total_h / 2.0);
        let dense = count > 9;
        let preview = self.engine.media().preview.clone();
        ui.scope_builder(
            UiBuilder::new().id_salt("gallery").max_rect(gallery).accessibility_role(Role::Group).accessibility_label("Teilnehmergalerie"),
            |ui| {
                for i in 0..count {
                    let (c, r) = (i % columns, i / columns);
                    // The last row is centred like the web gallery.
                    let in_row = if r == rows - 1 { count - r * columns } else { columns };
                    let offset = (columns - in_row) as f32 * (tw + gap) / 2.0;
                    let tile = Rect::from_min_size(
                        pos2(origin.x + offset + c as f32 * (tw + gap), origin.y + r as f32 * (th + gap)),
                        vec2(tw, th),
                    );
                    if i == 0 {
                        self.self_tile(ui, tile, &preview, self_name, media.camera_on, media.microphone_on, dense, "self-tile");
                    } else {
                        self.peer_tile(ui, tile, &peers[i - 1], dense, false);
                    }
                }
            },
        );
        // Notices over the stage.
        let mut y = inner.bottom() - 10.0;
        if waiting {
            y = banner(ui, y, inner, Icon::Clock, "Du bist im Warteraum.", "Der Gastgeber wurde informiert und lässt dich gleich herein. Bitte dieses Fenster geöffnet lassen.", "waiting-notice");
        } else if authenticated && peers.is_empty() {
            y = banner(ui, y, inner, Icon::Users, "Noch ist niemand sonst da.", "Sobald weitere Teilnehmer beitreten, erscheinen sie hier.", "empty-notice");
        }
        if !mute_notice.is_empty() {
            let r = Rect::from_center_size(pos2(inner.center().x, y - 30.0), vec2(520.0, 48.0));
            ui.scope_builder(
                UiBuilder::new().max_rect(r).id_salt("mute-notice").accessibility_role(Role::Status).accessibility_label(mute_notice.trim().to_owned()),
                |ui| {
                    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| node.set_live(egui::accesskit::Live::Polite));
                    theme::toast_frame().stroke(egui::Stroke::new(1.0, WARNING_BORDER)).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            icons::paint(ui.painter(), r, Icon::MicOff, WARNING);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(mute_notice.trim()).size(12.0).color(TOAST_TEXT));
                                ui.label(RichText::new("Du kannst es jederzeit wieder einschalten.").size(10.0).color(MUTED));
                            });
                            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                            if icon_button(ui, r, resp, Icon::Close, "Hinweis zur Stummschaltung schließen", MUTED).clicked() {
                                self.engine.command(Command::DismissMuteNotice);
                            }
                        });
                    });
                },
            );
        }
        if !media.camera_error.is_empty() {
            let r = Rect::from_min_size(inner.min, vec2(inner.width(), 28.0));
            ui.painter().text(r.center(), Align2::CENTER_CENTER, &media.camera_error, font(11.0), STOP_TEXT);
        }
    }

    fn participants_panel(&mut self, ui: &mut Ui, peers: &[PeerView], self_name: &str) {
        let count = peers.len() + 1;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Teilnehmer").size(14.0).color(TEXT));
            ui.label(RichText::new(format!("{count}/30")).size(11.0).color(COUNT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                if icon_button(ui, r, resp, Icon::Close, "Teilnehmerliste schließen", TEXT).clicked() {
                    self.participants_open = false;
                }
            });
        });
        ui.add_space(8.0);
        let mic_on = self.engine.media().state().microphone_on;
        let (host, waiting, waiting_room, locked) = {
            let v = self.engine.view();
            (v.host, v.waiting.clone(), v.waiting_room, v.locked)
        };
        if host {
            self.waiting_section(ui, &waiting, waiting_room, locked);
        }
        egui::ScrollArea::vertical().id_salt("participants-scroll").auto_shrink([false, false]).max_height((ui.available_height() - 60.0).max(80.0)).show(ui, |ui| {
            ui.scope_builder(UiBuilder::new().accessibility_role(Role::List).accessibility_label("Teilnehmerliste"), |ui| {
                participant_row(ui, "row-self", &format!("{self_name} (Du)"), if host { "Gastgeber" } else { "Teilnehmer" }, mic_on, None);
                for peer in peers {
                    let status = peer_status_text(peer);
                    let sub = if peer.status == PeerStatus::Connected && peer.role == PeerRole::Host { format!("Gastgeber · {status}") } else { status.to_owned() };
                    let action = if peer.locally_muted { "Für mich wieder hörbar machen" } else { "Nur für mich stummschalten" };
                    let clicked = participant_row(ui, &format!("row-{}", peer.id), &peer.name, &sub, peer.microphone_on, Some((action, peer.locally_muted)));
                    if clicked {
                        self.engine.command(Command::LocalMute(peer.id.clone()));
                    }
                    if host {
                        self.host_peer_actions(ui, peer);
                    }
                }
            });
        });
        if peers.iter().any(|p| p.status == PeerStatus::Failed) {
            ui.add_space(10.0);
            let b = egui::Button::new(RichText::new("Verbindungen erneut versuchen").size(11.0).color(QUIET_PANEL_TEXT))
                .fill(BADGE_BG)
                .stroke(egui::Stroke::new(1.0, quiet_panel_border()))
                .corner_radius(18.0)
                .min_size(vec2(ui.available_width(), 36.0));
            if button(ui, b, 19.0).clicked() {
                self.engine.command(Command::RetryConnections);
            }
        }
    }

    fn chat_panel(&mut self, ui: &mut Ui, chat: &[ChatEntry], mode: ChatMode, authenticated: bool) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Chat").size(14.0).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                if icon_button(ui, r, resp, Icon::Close, "Chat schließen", TEXT).clicked() {
                    self.chat_open = false;
                }
            });
        });
        note(ui, Icon::Lock, "Du siehst nur Nachrichten ab deinem Beitritt. Sie gehen verschlüsselt direkt an die verbundenen Teilnehmer und werden nicht gespeichert.");
        ui.add_space(6.0);
        let can_chat = authenticated && mode == ChatMode::All;
        let hint = if !authenticated {
            "Der Chat ist verfügbar, sobald du zugelassen bist."
        } else if mode == ChatMode::Off {
            "Der Gastgeber hat den Chat ausgeschaltet."
        } else if mode == ChatMode::Host {
            "Nur der Gastgeber kann gerade schreiben."
        } else if self.chat_draft.chars().count() > MAX_CHAT_TEXT - 200 {
            ""
        } else {
            "Enter sendet, Umschalt+Enter beginnt eine neue Zeile."
        };
        let input_h = 92.0;
        egui::ScrollArea::vertical()
            .id_salt("chat-scroll")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .max_height((ui.available_height() - input_h - 30.0).max(60.0))
            .show(ui, |ui| {
                ui.scope_builder(UiBuilder::new().accessibility_role(Role::List).accessibility_label("Chatverlauf"), |ui| {
                    if chat.is_empty() {
                        ui.label(RichText::new("Noch keine Nachrichten.").size(11.0).color(ROW_SUB));
                    }
                    let host = self.engine.view().host;
                    for entry in chat {
                        if chat_message(ui, entry, host && !entry.own && !entry.deleted) {
                            self.engine.host(vidconfer_core::HostCommand::DeleteChat(entry.key.clone()));
                        }
                    }
                });
            });
        ui.add_space(6.0);
        let mut send = false;
        ui.horizontal(|ui| {
            let enter = ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
            let edit = egui::TextEdit::multiline(&mut self.chat_draft)
                .id(Id::unique("chat-input"))
                .hint_text(if can_chat { "Nachricht an alle …" } else { "" })
                .desired_rows(2)
                .char_limit(MAX_CHAT_TEXT)
                .desired_width(ui.available_width() - 44.0)
                .margin(Margin::symmetric(8, 6));
            let resp = ui.add_enabled(can_chat, edit);
            resp.widget_info(|| WidgetInfo::labeled(Role::MultilineTextInput, can_chat, "Nachricht an alle"));
            if resp.has_focus() && enter {
                // The multiline edit inserted the line break already; Enter means "send".
                if self.chat_draft.ends_with('\n') {
                    self.chat_draft.pop();
                }
                send = true;
            }
            let (r, b) = ui.allocate_exact_size(vec2(36.0, 36.0), if can_chat && !self.chat_draft.trim().is_empty() { Sense::click() } else { Sense::hover() });
            // `.chat-send`: a gradient disc once there is something to send.
            let ready = can_chat && !self.chat_draft.trim().is_empty();
            ui.painter().add(if ready { theme::accent_gradient_shape(r, 18.0, b.hovered(), true) } else { egui::Shape::circle_filled(r.center(), 18.0, BADGE_BG) });
            if icon_button(ui, r, b, Icon::Send, "Nachricht senden", if ready { ON_ACCENT } else { MUTED }).clicked() {
                send = true;
            }
        });
        let counter = if hint.is_empty() { format!("{} von {MAX_CHAT_TEXT} Zeichen", self.chat_draft.chars().count()) } else { hint.to_owned() };
        ui.label(RichText::new(counter).size(10.0).color(ROW_SUB));
        if send && can_chat && !self.chat_draft.trim().is_empty() && self.pending_chat.is_none() {
            self.chat_request += 1;
            self.pending_chat = Some(self.chat_request);
            self.engine.command(Command::SendChat { request: self.chat_request, text: self.chat_draft.clone() });
        }
    }

    // -----------------------------------------------------------------------------------------
    // Dialogs, toasts, keyboard

    fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.dialog_just_opened = true;
        self.engine.refresh_devices();
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog else { return };
        let title = match dialog {
            Dialog::Devices => "Geräte",
            Dialog::Leave => "Konferenz verlassen?",
            Dialog::Share => "Bildschirm freigeben",
            Dialog::ClearBoard => "Whiteboard für alle löschen?",
            Dialog::Host => "Gastgeber",
            Dialog::RemovePeer => "Teilnehmer entfernen?",
            Dialog::EndForAll => "Konferenz für alle beenden?",
            Dialog::CreateRoom => "Deine Konferenz starten",
        };
        let id = Id::unique("dialog");
        let frame = theme::dialog_frame().inner_margin(Margin::same(28));
        let just_opened = std::mem::take(&mut self.dialog_just_opened);
        let devices = self.engine.view().devices.clone();
        let media = self.engine.media().state();
        let response = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).accessible_name(title))
            .backdrop_color(backdrop())
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(match dialog {
                    Dialog::Share => 560.0,
                    Dialog::Host | Dialog::CreateRoom => 500.0,
                    _ => 440.0,
                });
                ui.visuals_mut().override_text_color = Some(DIALOG_TITLE);
                let mut close = false;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).size(21.0).color(DIALOG_TITLE));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                        if icon_button(ui, r, resp, Icon::Close, "Dialog schließen", MUTED).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(12.0);
                match dialog {
                    Dialog::Devices => {
                        let mut camera = media.camera_device.clone();
                        let first = combo(ui, "device-camera", "Kamera", &mut camera, devices.cameras.iter().map(|d| (d.id.clone(), d.name.clone())).collect());
                        if just_opened {
                            first.request_focus();
                        }
                        if camera != media.camera_device {
                            self.engine.media().set_camera(media.camera_on, Some(camera.clone()));
                            self.settings.camera = camera;
                            self.settings.save();
                        }
                        let mut microphone = media.microphone_device.clone();
                        combo(ui, "device-microphone", "Mikrofon", &mut microphone, devices.microphones.iter().map(|d| (d.id.clone(), d.name.clone())).collect());
                        if microphone != media.microphone_device {
                            self.engine.media().set_microphone(media.microphone_on, Some(microphone.clone()));
                            self.settings.microphone = microphone;
                            self.settings.save();
                        }
                        let mut speaker = media.speaker_device.clone();
                        combo(ui, "device-speaker", "Lautsprecher", &mut speaker, devices.speakers.iter().map(|d| (d.id.clone(), d.name.clone())).collect());
                        if speaker != media.speaker_device {
                            self.engine.media().set_speaker(speaker.clone());
                            self.settings.speaker = speaker;
                            self.settings.save();
                        }
                        self.resolution_section(ui);
                        self.background_section(ui);
                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if dialog_button(ui, "Fertig", false).clicked() {
                                close = true;
                            }
                        });
                    }
                    Dialog::Leave => {
                        ui.label(RichText::new("Deine Verbindungen zu allen Teilnehmern werden getrennt.").size(12.0).color(DIALOG_TEXT));
                        ui.add_space(22.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            if dialog_button(ui, "Verlassen", true).clicked() {
                                self.engine.leave();
                                close = true;
                            }
                            if self.engine.view().host && dialog_button(ui, "Für alle beenden", true).clicked() {
                                self.open_dialog(Dialog::EndForAll);
                            }
                            let cancel = dialog_button(ui, "Abbrechen", false);
                            if just_opened {
                                cancel.request_focus();
                            }
                            if cancel.clicked() {
                                close = true;
                            }
                        });
                    }
                    Dialog::Share => close |= self.share_dialog(ui, just_opened),
                    Dialog::ClearBoard => close |= self.clear_board_dialog(ui, just_opened),
                    Dialog::Host => close |= self.host_dialog(ui, just_opened),
                    Dialog::RemovePeer => close |= self.remove_dialog(ui, just_opened),
                    Dialog::EndForAll => close |= self.end_dialog(ui, just_opened),
                    Dialog::CreateRoom => close |= self.create_room_dialog(ui, just_opened),
                }
                close
            });
        if (response.inner || response.should_close()) && self.dialog == Some(dialog) {
            self.dialog = None;
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        let ttl = Duration::from_secs(7);
        self.toasts.retain(|(_, t)| t.elapsed() < ttl);
        let Some((text, since)) = self.toasts.back().cloned() else { return };
        ctx.request_repaint_after(ttl.saturating_sub(since.elapsed()));
        let mut close = false;
        egui::Area::new(Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -120.0))
            .order(egui::Order::Foreground)
            .role(Role::Status)
            .accessible_name("Hinweis")
            .show(ctx, |ui| {
                ui.ctx().accesskit_node_builder(ui.unique_id(), |node| node.set_live(egui::accesskit::Live::Polite));
                theme::toast_frame()
                    .inner_margin(Margin { left: 16, right: 8, top: 8, bottom: 8 })
                    .show(ui, |ui| {
                        ui.set_max_width(620.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            icons::paint(ui.painter(), r, Icon::Info, ACCENT_2);
                            ui.label(RichText::new(&text).size(12.0).color(TOAST_TEXT));
                            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                            if icon_button(ui, r, resp, Icon::Close, "Hinweis schließen", MUTED).clicked() {
                                close = true;
                            }
                        });
                    });
            });
        if close {
            self.toasts.pop_back();
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, in_call: bool) {
        if !in_call {
            return;
        }
        let (mic, cam) = ctx.input_mut(|i| (i.consume_key(Modifiers::ALT, Key::M), i.consume_key(Modifiers::ALT, Key::V)));
        if mic {
            self.toggle_mic();
        }
        if cam {
            let on = self.engine.media().state().camera_on;
            self.engine.set_camera(!on);
        }
        if self.dialog.is_none() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.focus_peer.is_some() {
                self.focus_peer = None;
            } else if self.chat_open {
                self.chat_open = false;
            } else if self.participants_open {
                self.participants_open = false;
            } else if self.whiteboard_ui.open {
                self.toggle_whiteboard();
            }
        }
    }

    fn diagnostics(&mut self, ctx: &egui::Context, stage: Stage) {
        use std::sync::atomic::Ordering;
        if stage == Stage::Preview {
            if let Some(name) = self.auto_join.take() {
                self.name_input = name;
                self.join(ctx);
            }
        }
        if stage == Stage::Start && self.open_panel.as_deref() == Some("create") {
            self.open_panel = None;
            self.open_dialog(Dialog::CreateRoom);
        }
        if stage == Stage::Call {
            match self.open_panel.take().as_deref() {
                Some("host") => self.open_dialog(Dialog::Host),
                Some("chat") => self.chat_open = true,
                Some("participants") => self.participants_open = true,
                Some("share") => self.open_share_picker(),
                Some("whiteboard") => self.toggle_whiteboard(),
                Some("devices") => self.open_dialog(Dialog::Devices),
                Some("leave") => self.open_dialog(Dialog::Leave),
                _ => {}
            }
            let (authenticated, connected) = {
                let v = self.engine.view();
                (v.authenticated, v.peers.iter().any(|p| p.status == PeerStatus::Connected))
            };
            self.share_diagnostics(authenticated);
            self.whiteboard_diagnostics(connected);
        }
        let Some((path, at)) = self.screenshot.clone() else { return };
        ctx.request_repaint_after(Duration::from_millis(200));
        match self.screenshot_state.load(Ordering::Relaxed) {
            0 if Instant::now() >= at => {
                self.screenshot_state.store(1, Ordering::Relaxed);
                let state = self.screenshot_state.clone();
                let repaint = ctx.clone();
                ctx.request_screenshot(move |image| {
                    let [w, h] = image.resolution();
                    let _ = crate::png::write_rgba(&path, w as u32, h as u32, image.as_raw());
                    state.store(2, Ordering::Relaxed);
                    repaint.request_repaint();
                });
            }
            2 => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
    }

    fn left_page(&mut self, ui: &mut Ui, reason: &str) {
        centered_column(ui, 560.0, |ui| {
            eyebrow(ui, "KONFERENZ VERLASSEN");
            ui.label(RichText::new(reason).size(26.0).color(TEXT));
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Erneut beitreten", true).clicked() {
                    self.engine.shared().update(|v| {
                        v.stage = Stage::Preview;
                        v.error.clear();
                    });
                }
                if quiet_button(ui, "Anderen Einladungslink öffnen").clicked() {
                    self.engine.reset();
                    self.link_input.clear();
                    self.focus_input = true;
                }
            });
            ui.add_space(14.0);
            note(ui, Icon::Lock, "Chatnachrichten dieser Konferenz wurden nicht gespeichert.");
        });
    }
}

impl eframe::App for VidConferApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (stage, error, title, peers, chat, chat_mode, authenticated, waiting, status, signal_online, mute_notice, left_reason, guest_link, started, incoming, self_name, locked, chat_sent) = {
            let mut v = self.engine.view();
            let toasts: Vec<String> = v.toasts.drain(..).collect();
            for t in toasts {
                self.toasts.push_back((t, Instant::now()));
            }
            (
                v.stage,
                v.error.clone(),
                v.room.as_ref().map(|r| r.title.clone()).unwrap_or_default(),
                v.peers.clone(),
                if self.chat_open { v.chat.clone() } else { Vec::new() },
                v.chat_mode,
                v.authenticated,
                v.in_waiting_room,
                v.status.clone(),
                v.signal_online,
                v.mute_notice.clone(),
                v.left_reason.clone(),
                v.guest_link.clone(),
                v.call_started,
                v.chat_incoming,
                v.name.clone(),
                v.locked,
                v.chat_sent,
            )
        };
        if stage != self.last_stage {
            if stage == Stage::Preview && self.last_stage != Stage::Call {
                self.focus_input = true;
                if !self.engine.media().state().camera_on && self.engine.media().state().camera_error.is_empty() {
                    self.engine.set_camera(true);
                }
            }
            if stage == Stage::Preview && self.last_stage == Stage::Creating {
                self.room_created();
            }
            if stage == Stage::Left || (stage == Stage::Start && self.last_stage != Stage::Creating) {
                self.chat_open = false;
                self.participants_open = false;
                self.dialog = None;
                self.background_after_call();
            }
            self.last_stage = stage;
        }
        if let (Some(request), Some((answered, ok))) = (self.pending_chat, chat_sent) {
            if request == answered {
                if ok {
                    self.chat_draft.clear();
                }
                self.pending_chat = None;
            }
        }
        if self.chat_open {
            self.chat_seen = incoming;
        }
        let unread = incoming.saturating_sub(self.chat_seen);
        self.background_poll();
        self.shortcuts(&ctx, stage == Stage::Call);
        self.whiteboard_frame(&ctx, stage == Stage::Call);
        self.begin_video();
        theme::paint_background(ui.painter(), ui.max_rect());

        match stage {
            Stage::Start | Stage::Checking | Stage::Creating => {
                egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
                    // Errors of a room creation are shown in its dialog.
                    let error = if self.dialog == Some(Dialog::CreateRoom) { String::new() } else { error.clone() };
                    self.start_page(ui, stage != Stage::Start, &error);
                });
            }
            Stage::Preview => {
                egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| self.preview_page(ui, &ctx));
            }
            Stage::Left => {
                egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| self.left_page(ui, &left_reason));
            }
            Stage::Call => {
                let count = peers.len() + 1;
                egui::Panel::top("call-header")
                    .exact_size(76.0)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(Frame::new().inner_margin(Margin::symmetric(27, 0)))
                    .show(ui, |ui| stable(ui, "header", |ui| self.header(ui, &title, count, locked, authenticated, started)));
                if !status.is_empty() || !signal_online {
                    let text = if status.is_empty() { "Verbindung wird aufgebaut …".to_owned() } else { status.clone() };
                    egui::Panel::top("call-status")
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(theme::status_frame().inner_margin(Margin::symmetric(16, 8)).outer_margin(Margin { left: 20, right: 20, top: 2, bottom: 6 }))
                        .show(ui, |ui| {
                            ui.scope_builder(UiBuilder::new().id_salt("call-status").accessibility_role(Role::Status).accessibility_label(text.clone()), |ui| {
                                ui.ctx().accesskit_node_builder(ui.unique_id(), |node| node.set_live(egui::accesskit::Live::Polite));
                                ui.label(RichText::new(text).size(12.0).color(STATUS_BAR_TEXT));
                            });
                        });
                }
                egui::Panel::bottom("call-toolbar")
                    .exact_size(97.0)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(Frame::new().inner_margin(Margin { left: 27, right: 27, top: 13, bottom: 15 }))
                    .show(ui, |ui| stable(ui, "toolbar", |ui| self.toolbar(ui, count, unread, guest_link.clone())));
                if self.participants_open {
                    egui::Panel::right("participants")
                        .exact_size(320.0)
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(theme::panel_frame().inner_margin(Margin::symmetric(17, 19)).outer_margin(Margin { left: 0, right: 20, top: 6, bottom: 12 }))
                        .show(ui, |ui| {
                            ui.scope_builder(
                                UiBuilder::new().id_salt("participants-panel").accessibility_role(Role::Complementary).accessibility_label("Teilnehmer"),
                                |ui| self.participants_panel(ui, &peers, &self_name),
                            )
                        });
                }
                if self.chat_open {
                    egui::Panel::right("chat")
                        .exact_size(360.0)
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(theme::panel_frame().inner_margin(Margin::symmetric(17, 19)).outer_margin(Margin { left: 0, right: 20, top: 6, bottom: 12 }))
                        .show(ui, |ui| {
                            ui.scope_builder(
                                UiBuilder::new().id_salt("chat-panel").accessibility_role(Role::Complementary).accessibility_label("Chat"),
                                |ui| self.chat_panel(ui, &chat, chat_mode, authenticated),
                            )
                        });
                }
                egui::CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
                    stable(ui, "stage", |ui| self.stage(ui, &peers, &self_name, waiting, authenticated, &mute_notice))
                });
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        self.dialogs(&ctx);
        self.toasts(&ctx);
        self.update_notice(&ctx, stage);
        self.end_video();
        self.diagnostics(&ctx, stage);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self) {
        self.engine.shutdown();
    }
}

// ---------------------------------------------------------------------------------------------
// Widgets and helpers

fn stable<R>(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().id_salt(("scope", name.to_owned())), add).inner
}

fn centered_column(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let full = ui.max_rect();
    let w = width.min(full.width() - 48.0);
    let rect = Rect::from_min_size(pos2(full.center().x - w / 2.0, full.top() + (full.height() * 0.16).max(40.0)), vec2(w, full.height() * 0.8));
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect).id_salt("column").layout(Layout::top_down(Align::Min)));
    brand(child.painter(), pos2(rect.left(), rect.top() - 70.0));
    add(&mut child);
}

fn brand(painter: &egui::Painter, left_center: egui::Pos2) {
    let icon_box = Rect::from_min_size(pos2(left_center.x, left_center.y - 19.0), vec2(38.0, 38.0));
    theme::shadow(painter, icon_box, 13.0, 6, 18, 60);
    theme::accent_gradient(painter, icon_box, 13.0);
    icons::paint(painter, icon_box.shrink(9.0), Icon::Video, ON_ACCENT);
    let g = painter.layout_no_wrap("Vid".into(), font(22.0), BRAND_TEXT);
    let x = icon_box.right() + 10.0;
    let w = g.size().x;
    painter.galley(pos2(x, left_center.y - g.size().y / 2.0), g, BRAND_TEXT);
    painter.text(pos2(x + w, left_center.y), Align2::LEFT_CENTER, "Confer", font(22.0), BRAND_LIGHT);
}

fn eyebrow(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).color(BADGE_TEXT).strong());
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, icon: Icon, text: &str) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        icons::paint(ui.painter(), r, icon, BADGE_TEXT);
        ui.add(egui::Label::new(RichText::new(text).size(11.0).color(MUTED)).wrap());
    });
}

fn privacy_note(ui: &mut Ui, text: &str) {
    note(ui, Icon::Shield, text);
}

fn alert(ui: &mut Ui, text: &str) {
    ui.scope_builder(UiBuilder::new().accessibility_role(Role::Alert).accessibility_label(text.to_owned()), |ui| {
        theme::alert_frame()
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(text).size(12.0).color(STOP_TEXT)).wrap());
            });
    });
}

fn banner(ui: &mut Ui, bottom: f32, area: Rect, icon: Icon, title: &str, text: &str, id: &str) -> f32 {
    let rect = Rect::from_min_max(pos2(area.center().x - 280.0, bottom - 64.0), pos2(area.center().x + 280.0, bottom));
    ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(id.to_owned()).accessibility_role(Role::Status).accessibility_label(format!("{title} {text}")), |ui| {
        theme::toast_frame().inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                icons::paint(ui.painter(), r, icon, if icon == Icon::Clock { WARNING } else { ACCENT_2 });
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(13.0).color(TOAST_TEXT).strong());
                    ui.add(egui::Label::new(RichText::new(text).size(11.0).color(MUTED)).wrap());
                });
            });
        });
    });
    rect.top() - 8.0
}

fn avatar(p: &egui::Painter, rect: Rect, radius: f32, name: &str) {
    theme::avatar_space(p, rect, radius, false);
    let r = (rect.width().min(rect.height()) * 0.18).clamp(12.0, 42.0);
    theme::shadow(p, Rect::from_center_size(rect.center(), vec2(2.0 * r, 2.0 * r)), r, 10, 30, 80);
    theme::avatar_disc(p, rect.center(), r);
    p.text(rect.center(), Align2::CENTER_CENTER, initial(name), font(r * 0.75), AVATAR_TEXT);
}

#[allow(clippy::too_many_arguments)]
fn tile_overlay(p: &egui::Painter, rect: Rect, name: &str, mic_on: bool, own: bool, compact: bool, locally_muted: bool, radius: f32) {
    let m = if compact { 5.0 } else { 10.0 };
    let size = if compact { 9.0 } else { 11.0 };
    let mic_box = if compact { 18.0 } else { 28.0 };
    let mic_rect = Rect::from_min_size(pos2(rect.right() - m - mic_box, rect.bottom() - m - mic_box), vec2(mic_box, mic_box));
    // `.tile-mic`: the accent gradient while the microphone is on, glass when off, the
    // warning colour when muted only for me.
    let icon = if locally_muted { Icon::SpeakerOff } else if mic_on { Icon::Mic } else { Icon::MicOff };
    let fg = if locally_muted {
        p.circle(mic_rect.center(), mic_box / 2.0, WARNING, egui::Stroke::NONE);
        ON_WARNING
    } else if mic_on {
        theme::accent_gradient(p, mic_rect, mic_box / 2.0);
        MIC_ON_FG
    } else {
        theme::pill(p, mic_rect, mic_off_bg(), self_border());
        MIC_OFF_FG
    };
    icons::paint(p, mic_rect.shrink(mic_box * 0.24), icon, fg);
    let max_w = (mic_rect.left() - 6.0 - (rect.left() + m)).max(20.0);
    let pad = if compact { vec2(7.0, 2.0) } else { vec2(11.0, 4.0) };
    let g = elided(p, name, size, NAME_TEXT, max_w - 2.0 * pad.x);
    let name_rect = Rect::from_min_size(
        pos2(rect.left() + m, mic_rect.center().y - g.size().y / 2.0 - pad.y),
        g.size() + 2.0 * pad,
    );
    theme::pill(p, name_rect, name_bg(), self_border());
    p.galley(name_rect.min + pad, g, NAME_TEXT);
    if own {
        let g = p.layout_no_wrap("Du".into(), font(if compact { 8.0 } else { 10.0 }), SELF_TEXT);
        let pad = if compact { vec2(6.0, 2.0) } else { vec2(9.0, 3.0) };
        let badge = Rect::from_min_size(pos2(rect.left() + m, rect.top() + m), g.size() + 2.0 * pad);
        theme::pill(p, badge, self_bg(), self_border());
        p.galley(badge.min + pad, g, SELF_TEXT);
        p.rect_stroke(rect, radius, egui::Stroke::new(1.0, tile_border()), StrokeKind::Inside);
    }
}

fn peer_status_text(peer: &PeerView) -> &'static str {
    match peer.status {
        PeerStatus::Authenticating => "Wird geprüft …",
        PeerStatus::Connecting => "Verbindet …",
        PeerStatus::Disconnected => "Unterbrochen",
        PeerStatus::Failed => "Fehlgeschlagen",
        PeerStatus::Connected => match peer.route {
            Some(Route::Relay) => "Über Relay (verschlüsselt)",
            Some(Route::Direct) => "Direkt",
            None => "Verbunden",
        },
    }
}

/// One row of the participant list. Returns true when the local mute action was clicked.
fn participant_row(ui: &mut Ui, id: &str, name: &str, sub: &str, mic_on: bool, action: Option<(&str, bool)>) -> bool {
    let label = format!("{name}, {sub}, {}", if mic_on { "Mikrofon an" } else { "Mikrofon aus" });
    let mut clicked = false;
    ui.scope_builder(UiBuilder::new().id_salt(id.to_owned()).accessibility_role(Role::ListItem).accessibility_label(label), |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 55.0), Sense::hover());
        let p = ui.painter().clone();
        p.hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, row_border()));
        let cy = rect.center().y;
        let av = pos2(rect.left() + 15.5, cy);
        theme::avatar_disc(&p, av, 15.5);
        p.text(av, Align2::CENTER_CENTER, initial(name), font(12.0), ROW_AVATAR_TEXT);
        let text_x = rect.left() + 40.0;
        let right_space = if action.is_some() { 62.0 } else { 30.0 };
        let g = elided(&p, name, 12.0, ROW_TEXT, rect.right() - right_space - text_x);
        p.galley(pos2(text_x, cy - 14.0), g, ROW_TEXT);
        let g = elided(&p, sub, 10.0, ROW_SUB, rect.right() - right_space - text_x);
        p.galley(pos2(text_x, cy + 3.0), g, ROW_SUB);
        let mic_rect = Rect::from_center_size(pos2(rect.right() - right_space + 14.0, cy), vec2(16.0, 16.0));
        icons::paint(&p, mic_rect, if mic_on { Icon::Mic } else { Icon::MicOff }, ROW_TEXT);
        if let Some((text, muted)) = action {
            let r = Rect::from_center_size(pos2(rect.right() - 14.0, cy), vec2(26.0, 26.0));
            let resp = ui.interact(r, Id::unique((id, "local-mute")), Sense::click());
            let icon = if muted { Icon::SpeakerOff } else { Icon::Speaker };
            if muted {
                // `.mute-trigger.local-muted`: muted only for me, in the warning colour.
                ui.painter().circle_filled(r.center(), 13.0, WARNING);
            }
            if icon_button(ui, r, resp, icon, text, if muted { ON_WARNING } else { MUTED }).clicked() {
                clicked = true;
            }
        }
    });
    clicked
}

/// One chat message; with `can_delete` (host) a delete button. Returns true when clicked.
fn chat_message(ui: &mut Ui, entry: &ChatEntry, can_delete: bool) -> bool {
    let mut delete = false;
    let who = if entry.own { format!("{} (Du)", entry.name) } else { entry.name.clone() };
    let text = if entry.deleted { "Vom Gastgeber für alle gelöscht.".to_owned() } else { entry.text.clone() };
    let label = format!("{}{who}, {}: {text}", if entry.host { "Gastgeber " } else { "" }, clock(entry.at));
    ui.scope_builder(UiBuilder::new().id_salt(("chat", entry.key.clone())).accessibility_role(Role::ListItem).accessibility_label(label), |ui| {
        let bubble = Frame::new()
            .fill(if entry.own { CHAT_OWN } else { CHAT_OTHER })
            .stroke(egui::Stroke::new(1.0, if entry.own { CHAT_OWN_BORDER } else { CHAT_OTHER_BORDER }))
            .corner_radius(if entry.own { egui::CornerRadius { nw: 14, ne: 14, sw: 14, se: 4 } } else { egui::CornerRadius { nw: 14, ne: 14, sw: 4, se: 14 } })
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                // Compact rows like `.chat-meta` and `.chat-text`.
                ui.spacing_mut().interact_size.y = 18.0;
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&who).size(11.0).color(ROW_TEXT).strong());
                    if entry.host {
                        // `.host-badge`: a warning-coloured pill behind the label.
                        let slot = ui.painter().add(egui::Shape::Noop);
                        ui.add_space(4.0);
                        let badge = ui.label(RichText::new("Gastgeber").size(9.0).color(ON_WARNING));
                        ui.add_space(4.0);
                        let pill = badge.rect.expand2(vec2(6.0, 2.0));
                        ui.painter().set(slot, egui::epaint::RectShape::filled(pill, pill.height() / 2.0, WARNING));
                    }
                    ui.label(RichText::new(clock(entry.at)).size(10.0).color(ROW_SUB));
                    if can_delete {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                            let label = format!("Nachricht von {} löschen", entry.name);
                            if icon_button(ui, r, resp, Icon::Trash, &label, DANGER_TEXT).clicked() {
                                delete = true;
                            }
                        });
                    }
                });
                let body = RichText::new(&text).size(12.0);
                let body = if entry.deleted { body.italics().color(ROW_SUB) } else { body.color(TEXT) };
                // Plain text only, never interpreted.
                ui.add(egui::Label::new(body).wrap().selectable(true));
            });
        if entry.host {
            // `.chat-message.from-host`: a warning-coloured bar on the left edge.
            let r = bubble.response.rect;
            ui.painter().vline(r.left() + 2.0, (r.top() + 7.0)..=(r.bottom() - 7.0), egui::Stroke::new(3.0, WARNING));
        }
        ui.add_space(4.0);
    });
    delete
}

fn combo(ui: &mut Ui, id: &str, label: &str, value: &mut Option<String>, options: Vec<(String, String)>) -> Response {
    ui.label(RichText::new(label).size(12.0).color(DIALOG_TITLE));
    let selected = value
        .as_ref()
        .and_then(|v| options.iter().find(|(id, _)| id == v).map(|(_, n)| n.clone()))
        .unwrap_or_else(|| if options.is_empty() { "Kein Gerät gefunden".into() } else { "Standard".into() });
    let response = egui::ComboBox::from_id_salt(id.to_owned())
        .selected_text(selected)
        .width(ui.available_width())
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, "Standard");
            for (option, name) in &options {
                ui.selectable_value(value, Some(option.clone()), name);
            }
        })
        .response;
    response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    ui.add_space(8.0);
    response
}

fn dialog_button(ui: &mut Ui, text: &str, danger: bool) -> Response {
    let b = if danger {
        egui::Button::new(RichText::new(text).size(13.0).color(Color32::WHITE)).fill(LEAVE).stroke(egui::Stroke::new(1.0, stop_border()))
    } else {
        egui::Button::new(RichText::new(text).size(13.0).color(QUIET_TEXT)).fill(BADGE_BG).stroke(egui::Stroke::new(1.0, quiet_panel_border()))
    };
    button(ui, b.corner_radius(22.0).min_size(vec2(96.0, 44.0)), 23.0)
}

fn primary_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let b = egui::Button::new(RichText::new(text).size(14.0).color(PRIMARY_TEXT))
        .fill(Color32::TRANSPARENT)
        .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
        .corner_radius(22.0)
        .min_size(vec2(130.0, 44.0));
    // The accent gradient goes into a slot under the button's text.
    let slot = ui.painter().add(egui::Shape::Noop);
    let resp = ui.add_enabled(enabled, b);
    theme::paint_gradient_button(ui.painter(), slot, &resp);
    resp
}

fn quiet_button(ui: &mut Ui, text: &str) -> Response {
    let b = egui::Button::new(RichText::new(text).size(12.0).color(QUIET_PANEL_TEXT))
        .fill(BADGE_BG)
        .stroke(egui::Stroke::new(1.0, quiet_panel_border()))
        .corner_radius(22.0)
        .min_size(vec2(0.0, 44.0));
    button(ui, b, 23.0)
}

fn round_button(ui: &mut Ui, icon: Icon, off: bool, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let p = ui.painter();
    // `.round-control`: glass, a strong danger tint when off.
    let (bg, border) = match (off, resp.hovered()) {
        (true, false) => (theme::DANGER_STRONG.gamma_multiply(0.85), theme::DANGER_SOFT_BORDER),
        (true, true) => (theme::DANGER_STRONG_HOVER, theme::DANGER_SOFT_BORDER),
        (false, false) => (BADGE_BG, quiet_panel_border()),
        (false, true) => (TOOLBAR_HOVER_BG, quiet_panel_border()),
    };
    p.circle(rect.center(), 23.0, bg, egui::Stroke::new(1.0, border));
    icons::paint(p, rect.shrink(12.5), icon, if off { Color32::WHITE } else { TOOLBAR_FG });
    if resp.has_focus() {
        p.circle_stroke(rect.center(), 26.0, focus_stroke());
    }
    resp.on_hover_text(label)
}

/// Column count that maximises the 16:9 tile area (same algorithm as App.vue).
pub fn grid_columns(count: usize, width: f32, height: f32, gap: f32) -> usize {
    let mut best = 0.0;
    let mut columns = 1;
    for c in 1..=count.clamp(1, 10) {
        let rows = count.div_ceil(c);
        let w = (width - (c as f32 - 1.0) * gap) / c as f32;
        let h = (height - (rows as f32 - 1.0) * gap) / rows as f32;
        let area = w.min(h * 16.0 / 9.0).powi(2);
        if area > best {
            best = area;
            columns = c;
        }
    }
    columns
}

/// Largest rect with `aspect` inside `rect` (CSS `object-fit: contain`).
pub fn contain(rect: Rect, aspect: f32) -> Rect {
    let (w, h) = (rect.width(), rect.height());
    if aspect <= 0.0 || !aspect.is_finite() {
        return rect;
    }
    if w / h > aspect {
        Rect::from_center_size(rect.center(), vec2(h * aspect, h))
    } else {
        Rect::from_center_size(rect.center(), vec2(w, w / aspect))
    }
}

fn initial(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// Local wall-clock time "HH:MM" of a timestamp in milliseconds.
pub fn clock(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

fn elided(p: &egui::Painter, text: &str, size: f32, color: Color32, max_w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font(size), color);
    job.wrap = egui::text::TextWrapping { max_width: max_w.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    p.layout_job(job)
}

fn focus_ring(painter: &egui::Painter, resp: &Response, rect: Rect, radius: f32) {
    if resp.has_focus() {
        painter.rect_stroke(rect, radius, focus_stroke(), StrokeKind::Outside);
    }
}

fn button(ui: &mut Ui, button: egui::Button<'_>, radius: f32) -> Response {
    let resp = ui.add(button);
    focus_ring(ui.painter(), &resp, resp.rect.expand(1.0), radius);
    resp
}

#[allow(clippy::too_many_arguments)]
fn toolbar_button(ui: &mut Ui, id: &str, icon: Icon, caption: &str, a11y: &str, state: ToolState, badge: Option<&str>, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, _) = ui.allocate_exact_size(vec2(65.0, 64.0), Sense::hover());
    let resp = ui.interact(rect, Id::unique(id), sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, a11y));
    let p = ui.painter();
    // `.toolbar-button > span`: a glass pill around the icon, tinted when active or off.
    let box_w = if badge.is_some() { 64.0 } else { 46.0 };
    let icon_box = Rect::from_center_size(pos2(rect.center().x, rect.top() + 20.0), vec2(box_w, 40.0));
    let hovered = resp.hovered() && enabled;
    let (bg, border, fg) = match state {
        ToolState::Active => (TOOLBAR_ACTIVE_BG, theme::ACCENT_SOFT_BORDER, TOOLBAR_ACTIVE_FG),
        ToolState::Off if hovered => (theme::DANGER_SOFT.gamma_multiply(1.4), theme::DANGER_SOFT_BORDER, TOOLBAR_OFF_FG),
        ToolState::Off => (TOOLBAR_OFF_BG, theme::DANGER_SOFT_BORDER, TOOLBAR_OFF_FG),
        ToolState::Normal if hovered => (TOOLBAR_HOVER_BG, theme::GLASS_BORDER_STRONG, TOOLBAR_HOVER_FG),
        ToolState::Normal => (BADGE_BG, theme::LINE_SOFT, TOOLBAR_FG),
    };
    let fade = if enabled { 1.0 } else { 0.45 };
    let fg = fg.gamma_multiply(fade);
    theme::pill(p, icon_box, bg.gamma_multiply(fade), border.gamma_multiply(fade));
    theme::highlight(p, icon_box, 20.0);
    let icon_center = if badge.is_some() { icon_box.center() - vec2(10.0, 0.0) } else { icon_box.center() };
    icons::paint(p, Rect::from_center_size(icon_center, vec2(22.0, 22.0)), icon, fg);
    if let Some(b) = badge {
        p.text(icon_center + vec2(16.0, 0.0), Align2::LEFT_CENTER, b, font(11.0), fg);
    }
    let caption_color = if state == ToolState::Active { TEXT } else { MUTED };
    p.text(pos2(rect.center().x, icon_box.bottom() + 5.0), Align2::CENTER_TOP, caption, font(10.0), caption_color.gamma_multiply(fade));
    if resp.has_focus() {
        p.rect_stroke(icon_box.expand(2.0), 22.0, focus_stroke(), StrokeKind::Outside);
    }
    resp.on_hover_text(a11y)
}

fn icon_button(ui: &Ui, rect: Rect, resp: Response, icon: Icon, label: &str, color: Color32) -> Response {
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let p = ui.painter();
    // `.icon-button`: round, glass on hover.
    let radius = rect.width().min(rect.height()) / 2.0;
    if resp.hovered() {
        p.rect_filled(rect, radius, GLASS_HOVER);
    }
    icons::paint(p, rect.shrink(rect.width() * 0.22), icon, color);
    if resp.has_focus() {
        p.rect_stroke(rect, radius, focus_stroke(), StrokeKind::Inside);
    }
    resp.on_hover_text(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_matches_web_layout() {
        assert_eq!(grid_columns(30, 1872.0, 470.0, 10.0), 8);
        assert_eq!(grid_columns(30, 1872.0, 830.0, 10.0), 6);
        assert_eq!(grid_columns(1, 800.0, 600.0, 10.0), 1);
        assert_eq!(grid_columns(2, 1200.0, 600.0, 10.0), 2);
    }

    #[test]
    fn contain_keeps_aspect() {
        let r = contain(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 100.0)), 16.0 / 9.0);
        assert!((r.width() / r.height() - 16.0 / 9.0).abs() < 1e-3);
        assert_eq!(r.height(), 100.0);
    }

    #[test]
    fn clock_formats_hours_and_minutes() {
        let text = clock(1_700_000_000_000);
        assert_eq!(text.len(), 5);
        assert_eq!(&text[2..3], ":");
    }
}

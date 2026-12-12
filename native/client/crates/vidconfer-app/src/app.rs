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
use vidconfer_core::view::ScreenView;
use vidconfer_core::{ChatEntry, Command, Engine, PeerStatus, PeerView, Route, Stage, VideoSlot};

use crate::gpu_video::{DrawParams, GpuVideo, MAX_DRAWS, VideoCallback};
use crate::icons::{self, Icon};
use crate::settings::Settings;
use crate::theme::{self, *};

const NOTE_PRIVACY: &str = "Kein Konto. Keine Telemetrie. Direkte Verbindungen.";
const NOTE_BACKGROUND: &str = "Diese Windows-Version ersetzt den Hintergrund noch nicht: Die anderen sehen dein Kamerabild mit deinem echten Hintergrund.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Devices,
    Leave,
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
        };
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
        let tile = Rect::from_min_size(left.min, vec2(left.width(), (left.width() * 9.0 / 16.0).min(left.height() - 120.0)));
        let preview = self.engine.media().preview.clone();
        let name = if self.name_input.trim().is_empty() { "Deine Vorschau".to_owned() } else { self.name_input.trim().to_owned() };
        self.self_tile(&mut ui, tile, &preview, &name, media.camera_on, mic_on, false, "preview-tile");
        if !media.camera_on {
            let b = Rect::from_center_size(tile.center(), vec2(250.0, 40.0));
            let resp = ui.put(
                b,
                egui::Button::new(RichText::new("Kameravorschau einschalten").size(13.0).color(PRIMARY_TEXT))
                    .fill(ACCENT)
                    .corner_radius(11.0),
            );
            focus_ring(ui.painter(), &resp, resp.rect, 12.0);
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
        let notice_rect = Rect::from_min_size(pos2(left.left(), controls.bottom() + 8.0), vec2(left.width(), 60.0));
        ui.scope_builder(UiBuilder::new().max_rect(notice_rect).id_salt("camera-notice"), |ui| {
            if !media.camera_error.is_empty() {
                alert(ui, &media.camera_error);
            } else {
                note(ui, Icon::Info, NOTE_BACKGROUND);
            }
            if !media.audio_available && !self.engine.media().synthetic() {
                note(ui, Icon::MicOff, "Es wurde kein Audiogerät gefunden. Du kannst trotzdem teilnehmen, hörst und sprichst dann aber nicht.");
            }
        });

        // Form.
        ui.scope_builder(UiBuilder::new().max_rect(right).id_salt("preview-form"), |ui| {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(17.0, 17.0), Sense::hover());
                icons::paint(ui.painter(), r, Icon::Link, BADGE_TEXT);
                ui.label(RichText::new("Du bist eingeladen").size(12.0).color(BADGE_TEXT));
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
            if room.password_required {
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
            let ready = !self.name_input.trim().is_empty() && (!room.password_required || !self.password_input.is_empty());
            let join = ui.add_enabled(
                ready,
                egui::Button::new(RichText::new("Jetzt beitreten").size(15.0).color(PRIMARY_TEXT))
                    .fill(ACCENT)
                    .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
                    .corner_radius(12.0)
                    .min_size(vec2(ui.available_width(), 46.0)),
            );
            focus_ring(ui.painter(), &join, join.rect.expand(1.0), 13.0);
            if (join.clicked() || submitted) && ready {
                self.join(ctx);
            }
            ui.add_space(14.0);
            privacy_note(ui, NOTE_PRIVACY);
            ui.add_space(6.0);
            if room.expires_at > 0 {
                note(ui, Icon::Clock, &format!("Einladung gültig bis {}", clock(room.expires_at)));
            }
            ui.add_space(10.0);
            if quiet_button(ui, "Anderen Einladungslink verwenden").clicked() {
                self.engine.reset();
                self.focus_input = true;
            }
        });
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
        painter.hline((rect.left() - 27.0)..=(rect.right() + 27.0), rect.bottom(), egui::Stroke::new(1.0, header_border()));
        let cy = rect.center().y;
        brand(&painter, pos2(rect.left(), cy));
        let secs = started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
        let elapsed = if secs >= 3600 {
            format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
        } else {
            format!("{:02}:{:02}", (secs / 60) % 60, secs % 60)
        };
        let title_rect = Rect::from_center_size(pos2(rect.center().x, cy - 9.0), vec2(rect.width() * 0.4, 20.0));
        ui.put(title_rect, egui::Label::new(RichText::new(title).size(14.0).color(TEXT)).selectable(false).truncate());
        let info = format!("{elapsed}  |  {count} Teilnehmer{}", if locked { "  · gesperrt" } else { "" });
        let info_rect = Rect::from_center_size(pos2(rect.center().x, cy + 10.0), vec2(260.0, 16.0));
        ui.put(info_rect, egui::Label::new(RichText::new(info).size(10.0).color(MUTED)).selectable(false));
        let badge_text = if authenticated { "Direkt & verschlüsselt" } else { "Zugang wird geprüft" };
        let g = painter.layout_no_wrap(badge_text.into(), font(10.0), BADGE_TEXT);
        let badge = Rect::from_min_size(pos2(rect.right() - g.size().x - 46.0, cy - 15.0), vec2(g.size().x + 46.0, 30.0));
        let resp = ui.interact(badge, Id::unique("security-badge"), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{badge_text} – Verbindungsdetails")));
        painter.rect(badge, 15.0, BADGE_BG, egui::Stroke::new(1.0, badge_border()), StrokeKind::Inside);
        icons::paint(&painter, Rect::from_center_size(pos2(badge.left() + 20.0, cy), vec2(16.0, 16.0)), Icon::Shield, BADGE_TEXT);
        painter.galley(pos2(badge.left() + 34.0, cy - g.size().y / 2.0), g, BADGE_TEXT);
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
        ui.painter().hline((rect.left() - 27.0)..=(rect.right() + 27.0), rect.top() - 13.0, egui::Stroke::new(1.0, toolbar_border()));
        let gap = 12.0;
        let left = Rect::from_min_size(rect.min, vec2(170.0, rect.height()));
        let center = Rect::from_center_size(rect.center(), vec2(4.0 * 65.0 + 3.0 * gap + 20.0, rect.height()));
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
        });
        ui.scope_builder(group("Konferenz", center, Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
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
        });
        ui.scope_builder(group("Konferenz verlassen", right, Layout::right_to_left(Align::Center)), |ui| {
            let leave = egui::Button::new(RichText::new("Verlassen").size(12.0).color(Color32::WHITE))
                .fill(LEAVE)
                .corner_radius(10.0)
                .min_size(vec2(118.0, 39.0));
            if button(ui, leave, 10.0).clicked() {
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
        let radius = if compact { 8.0 } else { 13.0 };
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
        let radius = if compact && !big { 8.0 } else { 13.0 };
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
            let r = Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 10.0), g.size() + vec2(12.0, 6.0));
            p.rect_filled(r, 6.0, name_bg());
            p.galley(r.min + vec2(6.0, 3.0), g, NAME_TEXT);
        }
        let speaking = peer.microphone_on && !peer.locally_muted && peer.level.get() > 0.02;
        tile_overlay(&p, rect, &peer.name, peer.microphone_on, false, compact && !big, peer.locally_muted, radius);
        if resp.hovered() || resp.has_focus() {
            let s = if compact { 20.0 } else { 28.0 };
            let r = Rect::from_min_size(pos2(rect.right() - 10.0 - s, rect.top() + 10.0), vec2(s, s));
            p.rect_filled(r, 6.0, expand_bg());
            icons::paint(&p, r.shrink(s * 0.25), Icon::Expand, NAME_TEXT);
        }
        let border = if speaking { egui::Stroke::new(2.0, SPEAKING) } else { egui::Stroke::new(1.0, tile_border()) };
        p.rect_stroke(rect, radius, border, StrokeKind::Inside);
        if resp.has_focus() {
            p.rect_stroke(rect.shrink(1.0), radius, focus_stroke(), StrokeKind::Inside);
        }
    }

    fn screen_tile(&mut self, ui: &mut Ui, rect: Rect, screen: &ScreenView, index: usize) {
        let resp = ui.interact(rect, Id::unique(("screen", index)), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("Bildschirmfreigabe: {}", screen.label)));
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 13.0, SCREEN_BG);
        if !self.paint_video(&p, &screen.video, rect, 13.0, false) {
            p.text(rect.center(), Align2::CENTER_CENTER, "Freigabe wird geladen …", font(10.0), MUTED);
        }
        let g = elided(&p, &screen.label, 11.0, NAME_TEXT, rect.width() - 40.0);
        let pad = vec2(7.0, 3.0);
        let name_rect = Rect::from_min_size(pos2(rect.left() + 11.0, rect.bottom() - 16.0 - g.size().y), g.size() + 2.0 * pad);
        p.rect_filled(name_rect, 5.0, name_bg());
        p.galley(name_rect.min + pad, g, NAME_TEXT);
        p.rect_stroke(rect, 13.0, egui::Stroke::new(1.0, tile_border()), StrokeKind::Inside);
    }

    fn stage(&mut self, ui: &mut Ui, peers: &[PeerView], self_name: &str, waiting: bool, authenticated: bool, mute_notice: &str) {
        let full = ui.max_rect();
        let inner = Rect::from_min_max(full.min + vec2(24.0, 20.0), full.max - vec2(24.0, 10.0));
        let media = self.engine.media().state();
        let screens: Vec<ScreenView> = peers.iter().flat_map(|p| p.screens.iter().cloned()).collect();
        if self.focus_peer.as_ref().is_some_and(|f| !peers.iter().any(|p| &p.id == f)) {
            self.focus_peer = None;
        }
        let focused = self.focus_peer.as_ref().and_then(|f| peers.iter().find(|p| &p.id == f)).cloned();
        let mut gallery = inner;
        if !screens.is_empty() || focused.is_some() {
            let top = Rect::from_min_size(inner.min, vec2(inner.width(), (inner.height() * 0.6).round()));
            let header = Rect::from_min_size(top.min, vec2(top.width(), 22.0));
            let title = match (screens.len(), &focused) {
                (0, _) => "Großansicht".to_owned(),
                (1, _) => "1 Freigabe".to_owned(),
                (n, _) => format!("{n} Freigaben"),
            };
            icons::paint(ui.painter(), Rect::from_min_size(pos2(header.left(), header.center().y - 8.0), vec2(16.0, 16.0)), if screens.is_empty() { Icon::Video } else { Icon::Screen }, SHARED_HEADER);
            ui.painter().text(pos2(header.left() + 23.0, header.center().y), Align2::LEFT_CENTER, title, font(11.0), SHARED_HEADER);
            if focused.is_some() {
                let r = Rect::from_min_size(pos2(header.right() - 160.0, header.top()), vec2(160.0, 22.0));
                let b = egui::Button::new(RichText::new("Großansicht schließen").size(10.0).color(SHARED_HEADER)).frame(false);
                let resp = ui.put(r, b);
                focus_ring(ui.painter(), &resp, resp.rect, 4.0);
                if resp.clicked() {
                    self.focus_peer = None;
                }
            }
            let grid = Rect::from_min_max(pos2(top.left(), header.bottom() + 8.0), top.max);
            let items = screens.len() + usize::from(focused.is_some());
            let gap = 10.0;
            let w = (grid.width() - gap * (items as f32 - 1.0)) / items as f32;
            for (k, screen) in screens.iter().enumerate() {
                let r = Rect::from_min_size(pos2(grid.left() + k as f32 * (w + gap), grid.top()), vec2(w, grid.height()));
                self.screen_tile(ui, r, screen, k);
            }
            if let Some(peer) = &focused {
                let r = Rect::from_min_size(pos2(grid.left() + screens.len() as f32 * (w + gap), grid.top()), vec2(w, grid.height()));
                self.peer_tile(ui, r, peer, false, true);
            }
            gallery.min.y = top.max.y + 12.0;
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
                    Frame::new().fill(TOAST_BG).stroke(egui::Stroke::new(1.0, TOAST_BORDER)).corner_radius(12.0).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            icons::paint(ui.painter(), r, Icon::MicOff, TOAST_TEXT);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(mute_notice.trim()).size(12.0).color(TOAST_TEXT));
                                ui.label(RichText::new("Du kannst es jederzeit wieder einschalten.").size(10.0).color(MUTED));
                            });
                            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                            if icon_button(ui, r, resp, Icon::Close, "Hinweis zur Stummschaltung schließen", TOAST_TEXT).clicked() {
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
        egui::ScrollArea::vertical().id_salt("participants-scroll").auto_shrink([false, false]).max_height((ui.available_height() - 60.0).max(80.0)).show(ui, |ui| {
            ui.scope_builder(UiBuilder::new().accessibility_role(Role::List).accessibility_label("Teilnehmerliste"), |ui| {
                participant_row(ui, "row-self", &format!("{self_name} (Du)"), "Teilnehmer", mic_on, None);
                for peer in peers {
                    let status = peer_status_text(peer);
                    let sub = if peer.status == PeerStatus::Connected && peer.role == PeerRole::Host { format!("Gastgeber · {status}") } else { status.to_owned() };
                    let action = if peer.locally_muted { "Für mich wieder hörbar machen" } else { "Nur für mich stummschalten" };
                    let clicked = participant_row(ui, &format!("row-{}", peer.id), &peer.name, &sub, peer.microphone_on, Some((action, peer.locally_muted)));
                    if clicked {
                        self.engine.command(Command::LocalMute(peer.id.clone()));
                    }
                }
            });
        });
        if peers.iter().any(|p| p.status == PeerStatus::Failed) {
            ui.add_space(10.0);
            let b = egui::Button::new(RichText::new("Verbindungen erneut versuchen").size(11.0).color(QUIET_PANEL_TEXT))
                .fill(Color32::TRANSPARENT)
                .stroke(egui::Stroke::new(1.0, quiet_panel_border()))
                .corner_radius(11.0)
                .min_size(vec2(ui.available_width(), 36.0));
            if button(ui, b, 11.0).clicked() {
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
                    for entry in chat {
                        chat_message(ui, entry);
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
            if icon_button(ui, r, b, Icon::Send, "Nachricht senden", if can_chat { ACCENT } else { MUTED }).clicked() {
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
        };
        let id = Id::unique("dialog");
        let frame = Frame::new()
            .fill(DIALOG_BG)
            .stroke(egui::Stroke::new(1.0, DIALOG_BORDER))
            .corner_radius(20.0)
            .inner_margin(Margin::same(27))
            .shadow(egui::Shadow { offset: [0, 30], blur: 130, spread: 0, color: Color32::from_black_alpha(85) });
        let just_opened = std::mem::take(&mut self.dialog_just_opened);
        let devices = self.engine.view().devices.clone();
        let media = self.engine.media().state();
        let response = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).accessible_name(title))
            .backdrop_color(backdrop())
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.visuals_mut().override_text_color = Some(DIALOG_TITLE);
                let mut close = false;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).size(21.0).color(DIALOG_TITLE));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                        if icon_button(ui, r, resp, Icon::Close, "Dialog schließen", DIALOG_TITLE).clicked() {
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
                        ui.add_space(10.0);
                        ui.label(RichText::new(NOTE_BACKGROUND).size(11.0).color(DIALOG_TEXT));
                        ui.add_space(4.0);
                        let p = self.engine.media().profile();
                        ui.label(
                            RichText::new(format!("Gesendet wird höchstens {} × {}, {} Bilder/s.", p.width, p.height, p.frame_rate))
                                .size(11.0)
                                .color(DIALOG_TEXT),
                        );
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
                            let cancel = dialog_button(ui, "Abbrechen", false);
                            if just_opened {
                                cancel.request_focus();
                            }
                            if cancel.clicked() {
                                close = true;
                            }
                        });
                    }
                }
                close
            });
        if response.inner || response.should_close() {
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
                Frame::new()
                    .fill(TOAST_BG)
                    .stroke(egui::Stroke::new(1.0, TOAST_BORDER))
                    .corner_radius(12.0)
                    .inner_margin(Margin { left: 14, right: 6, top: 6, bottom: 6 })
                    .show(ui, |ui| {
                        ui.set_max_width(620.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            icons::paint(ui.painter(), r, Icon::Info, TOAST_TEXT);
                            ui.label(RichText::new(&text).size(12.0).color(TOAST_TEXT));
                            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                            if icon_button(ui, r, resp, Icon::Close, "Hinweis schließen", TOAST_TEXT).clicked() {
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
        if stage == Stage::Call {
            match self.open_panel.take().as_deref() {
                Some("chat") => self.chat_open = true,
                Some("participants") => self.participants_open = true,
                _ => {}
            }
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
            if stage == Stage::Left || stage == Stage::Start {
                self.chat_open = false;
                self.participants_open = false;
                self.dialog = None;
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
        self.shortcuts(&ctx, stage == Stage::Call);
        self.begin_video();

        match stage {
            Stage::Start | Stage::Checking => {
                egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| {
                    self.start_page(ui, stage == Stage::Checking, &error);
                });
            }
            Stage::Preview => {
                egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| self.preview_page(ui, &ctx));
            }
            Stage::Left => {
                egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| self.left_page(ui, &left_reason));
            }
            Stage::Call => {
                let count = peers.len() + 1;
                egui::Panel::top("call-header")
                    .exact_size(76.0)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(27, 0)))
                    .show(ui, |ui| stable(ui, "header", |ui| self.header(ui, &title, count, locked, authenticated, started)));
                if !status.is_empty() || !signal_online {
                    let text = if status.is_empty() { "Verbindung wird aufgebaut …".to_owned() } else { status.clone() };
                    egui::Panel::top("call-status")
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(Frame::new().fill(STATUS_BAR_BG).stroke(egui::Stroke::new(1.0, STATUS_BAR_BORDER)).inner_margin(Margin::symmetric(25, 6)))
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
                    .frame(Frame::new().fill(TOOLBAR_BG).inner_margin(Margin { left: 27, right: 27, top: 13, bottom: 15 }))
                    .show(ui, |ui| stable(ui, "toolbar", |ui| self.toolbar(ui, count, unread, guest_link.clone())));
                if self.participants_open {
                    egui::Panel::right("participants")
                        .exact_size(300.0)
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(Frame::new().fill(PANEL_BG).inner_margin(Margin::symmetric(17, 19)))
                        .show(ui, |ui| {
                            ui.scope_builder(
                                UiBuilder::new().id_salt("participants-panel").accessibility_role(Role::Complementary).accessibility_label("Teilnehmer"),
                                |ui| self.participants_panel(ui, &peers, &self_name),
                            )
                        });
                }
                if self.chat_open {
                    egui::Panel::right("chat")
                        .exact_size(340.0)
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(Frame::new().fill(PANEL_BG).inner_margin(Margin::symmetric(17, 19)))
                        .show(ui, |ui| {
                            ui.scope_builder(
                                UiBuilder::new().id_salt("chat-panel").accessibility_role(Role::Complementary).accessibility_label("Chat"),
                                |ui| self.chat_panel(ui, &chat, chat_mode, authenticated),
                            )
                        });
                }
                egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| {
                    stable(ui, "stage", |ui| self.stage(ui, &peers, &self_name, waiting, authenticated, &mute_notice))
                });
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        self.dialogs(&ctx);
        self.toasts(&ctx);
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
    painter.rect_filled(icon_box, 11.0, BRAND_ICON_BG);
    icons::paint(painter, icon_box.shrink(8.0), Icon::Video, ACCENT);
    let g = painter.layout_no_wrap("Vid".into(), font(22.0), BRAND_TEXT);
    let x = icon_box.right() + 10.0;
    let w = g.size().x;
    painter.galley(pos2(x, left_center.y - g.size().y / 2.0), g, BRAND_TEXT);
    painter.text(pos2(x + w, left_center.y), Align2::LEFT_CENTER, "Confer", font(22.0), BRAND_TEXT.gamma_multiply(0.8));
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
        Frame::new()
            .fill(Color32::from_rgb(0x4a, 0x26, 0x22))
            .stroke(egui::Stroke::new(1.0, Color32::from_rgb(0x8f, 0x4a, 0x40)))
            .corner_radius(10.0)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(text).size(12.0).color(STOP_TEXT)).wrap());
            });
    });
}

fn banner(ui: &mut Ui, bottom: f32, area: Rect, icon: Icon, title: &str, text: &str, id: &str) -> f32 {
    let rect = Rect::from_min_max(pos2(area.center().x - 280.0, bottom - 64.0), pos2(area.center().x + 280.0, bottom));
    ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(id.to_owned()).accessibility_role(Role::Status).accessibility_label(format!("{title} {text}")), |ui| {
        Frame::new().fill(TOAST_BG).stroke(egui::Stroke::new(1.0, TOAST_BORDER)).corner_radius(12.0).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                icons::paint(ui.painter(), r, icon, TOAST_TEXT);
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
    p.rect_filled(rect, radius, AVATAR_SPACE);
    let r = (rect.width().min(rect.height()) * 0.18).clamp(12.0, 40.0);
    p.circle_filled(rect.center(), r, AVATAR);
    p.text(rect.center(), Align2::CENTER_CENTER, initial(name), font(r * 0.75), AVATAR_TEXT);
}

#[allow(clippy::too_many_arguments)]
fn tile_overlay(p: &egui::Painter, rect: Rect, name: &str, mic_on: bool, own: bool, compact: bool, locally_muted: bool, radius: f32) {
    let m = if compact { 5.0 } else { 10.0 };
    let size = if compact { 9.0 } else { 11.0 };
    let mic_box = if compact { 16.0 } else { 23.0 };
    let mic_rect = Rect::from_min_size(pos2(rect.right() - m - mic_box, rect.bottom() - m - mic_box), vec2(mic_box, mic_box));
    p.rect_filled(mic_rect, if compact { 4.0 } else { 6.0 }, if mic_on && !locally_muted { MIC_ON_BG } else { mic_off_bg() });
    let icon = if locally_muted { Icon::SpeakerOff } else if mic_on { Icon::Mic } else { Icon::MicOff };
    icons::paint(p, mic_rect.shrink(if compact { 3.0 } else { 5.0 }), icon, if mic_on { MIC_ON_FG } else { MIC_OFF_FG });
    let max_w = (mic_rect.left() - 6.0 - (rect.left() + m)).max(20.0);
    let g = elided(p, name, size, NAME_TEXT, max_w - 10.0);
    let pad = if compact { vec2(5.0, 2.0) } else { vec2(7.0, 3.0) };
    let name_rect = Rect::from_min_size(pos2(rect.left() + m, rect.bottom() - m - g.size().y - 2.0 * pad.y), g.size() + 2.0 * pad);
    p.rect_filled(name_rect, 5.0, name_bg());
    p.galley(name_rect.min + pad, g, NAME_TEXT);
    if own {
        let g = p.layout_no_wrap("Du".into(), font(if compact { 8.0 } else { 9.0 }), SELF_TEXT);
        let badge = Rect::from_min_size(pos2(rect.left() + m, rect.top() + m), g.size() + vec2(10.0, 5.0));
        p.rect(badge, 5.0, self_bg(), egui::Stroke::new(1.0, self_border()), StrokeKind::Inside);
        p.galley(badge.min + vec2(5.0, 2.5), g, SELF_TEXT);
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
        p.circle_filled(av, 15.5, ROW_AVATAR);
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
            if icon_button(ui, r, resp, icon, text, if muted { STOP_TEXT } else { REMOVE }).clicked() {
                clicked = true;
            }
        }
    });
    clicked
}

fn chat_message(ui: &mut Ui, entry: &ChatEntry) {
    let who = if entry.own { format!("{} (Du)", entry.name) } else { entry.name.clone() };
    let text = if entry.deleted { "Vom Gastgeber für alle gelöscht.".to_owned() } else { entry.text.clone() };
    let label = format!("{}{who}, {}: {text}", if entry.host { "Gastgeber " } else { "" }, clock(entry.at));
    ui.scope_builder(UiBuilder::new().id_salt(("chat", entry.key.clone())).accessibility_role(Role::ListItem).accessibility_label(label), |ui| {
        Frame::new()
            .fill(if entry.own { Color32::from_rgb(0x2a, 0x45, 0x34) } else { Color32::from_rgb(0x22, 0x3a, 0x2d) })
            .corner_radius(10.0)
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&who).size(11.0).color(ROW_TEXT).strong());
                    if entry.host {
                        Frame::new().fill(MIC_ON_BG).corner_radius(5.0).inner_margin(Margin::symmetric(5, 1)).show(ui, |ui| {
                            ui.label(RichText::new("Gastgeber").size(9.0).color(MIC_ON_FG));
                        });
                    }
                    ui.label(RichText::new(clock(entry.at)).size(10.0).color(ROW_SUB));
                });
                let body = RichText::new(&text).size(12.0);
                let body = if entry.deleted { body.italics().color(ROW_SUB) } else { body.color(TEXT) };
                // Plain text only, never interpreted.
                ui.add(egui::Label::new(body).wrap().selectable(true));
            });
        ui.add_space(4.0);
    });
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
        egui::Button::new(RichText::new(text).size(13.0).color(Color32::WHITE)).fill(LEAVE)
    } else {
        egui::Button::new(RichText::new(text).size(13.0).color(QUIET_TEXT)).fill(Color32::TRANSPARENT).stroke(egui::Stroke::new(1.0, LINE))
    };
    button(ui, b.corner_radius(11.0).min_size(vec2(0.0, 44.0)), 11.0)
}

fn primary_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let b = egui::Button::new(RichText::new(text).size(14.0).color(PRIMARY_TEXT))
        .fill(ACCENT)
        .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
        .corner_radius(11.0)
        .min_size(vec2(130.0, 42.0));
    let resp = ui.add_enabled(enabled, b);
    focus_ring(ui.painter(), &resp, resp.rect.expand(1.0), 12.0);
    resp
}

fn quiet_button(ui: &mut Ui, text: &str) -> Response {
    let b = egui::Button::new(RichText::new(text).size(12.0).color(QUIET_PANEL_TEXT))
        .fill(Color32::TRANSPARENT)
        .stroke(egui::Stroke::new(1.0, quiet_panel_border()))
        .corner_radius(11.0)
        .min_size(vec2(0.0, 42.0));
    button(ui, b, 11.0)
}

fn round_button(ui: &mut Ui, icon: Icon, off: bool, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let p = ui.painter();
    let bg = if off { TOOLBAR_OFF_BG } else if resp.hovered() { TOOLBAR_HOVER_BG } else { BADGE_BG };
    p.circle_filled(rect.center(), 23.0, bg);
    icons::paint(p, rect.shrink(12.0), icon, if off { TOOLBAR_OFF_FG } else { TOOLBAR_FG });
    if resp.has_focus() {
        p.circle_stroke(rect.center(), 25.0, focus_stroke());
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
    let box_w = if badge.is_some() { 64.0 } else { 47.0 };
    let icon_box = Rect::from_center_size(pos2(rect.center().x, rect.top() + 19.0), vec2(box_w, 38.0));
    let (bg, fg) = match state {
        ToolState::Active => (Some(TOOLBAR_ACTIVE_BG), TOOLBAR_ACTIVE_FG),
        ToolState::Off => (Some(TOOLBAR_OFF_BG), TOOLBAR_OFF_FG),
        ToolState::Normal if resp.hovered() && enabled => (Some(TOOLBAR_HOVER_BG), TOOLBAR_HOVER_FG),
        ToolState::Normal => (None, TOOLBAR_FG),
    };
    let fg = if enabled { fg } else { fg.gamma_multiply(0.45) };
    if let Some(bg) = bg {
        p.rect_filled(icon_box, 10.0, bg);
    }
    let icon_center = if badge.is_some() { icon_box.center() - vec2(10.0, 0.0) } else { icon_box.center() };
    icons::paint(p, Rect::from_center_size(icon_center, vec2(23.0, 23.0)), icon, fg);
    if let Some(b) = badge {
        p.text(icon_center + vec2(17.0, 0.0), Align2::LEFT_CENTER, b, font(10.0), fg);
    }
    p.text(pos2(rect.center().x, icon_box.bottom() + 7.0), Align2::CENTER_TOP, caption, font(9.5), fg);
    if resp.has_focus() {
        p.rect_stroke(icon_box.expand(2.0), 12.0, focus_stroke(), StrokeKind::Outside);
    }
    resp.on_hover_text(a11y)
}

fn icon_button(ui: &Ui, rect: Rect, resp: Response, icon: Icon, label: &str, color: Color32) -> Response {
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 8.0, Color32::from_rgba_unmultiplied(0x8f, 0xa1, 0x8c, 0x30));
    }
    icons::paint(p, rect.shrink(rect.width() * 0.2), icon, color);
    if resp.has_focus() {
        p.rect_stroke(rect, 8.0, focus_stroke(), StrokeKind::Inside);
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

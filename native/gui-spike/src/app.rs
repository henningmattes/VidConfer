//! The German UI skeleton (gallery, shares, participant panel, toolbar, dialog, toast) and the
//! glue between the synthetic sources and the two rendering paths.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, Frame, Id, Key, Layout, Margin, Modifiers, Rect, Response,
    RichText, Sense, StrokeKind, Ui, UiBuilder, ViewportCommand, WidgetInfo, accesskit::Role,
    pos2, vec2,
};
use eframe::egui_wgpu;

use crate::config::{Bench, Config, RenderPath};
use crate::cpu_video::CpuVideo;
use crate::gpu_video::{DrawParams, GpuVideo, MAX_DRAWS, VideoCallback};
use crate::icons::{self, Icon};
use crate::stats::{self, FrameStats, ProcessSample, ReportMeta, Summary};
use crate::synth::{HubTotals, Matrix, PixelFormat, Produce, StreamKind, StreamSpec, VideoHub};
use crate::theme::{self, *};

/// Participant names; index 0 is the local person ("Du").
pub const NAMES: [&str; 30] = [
    "Alex Hoffmann",
    "Anna Becker",
    "Ben Schulz",
    "Clara Wagner",
    "David Krüger",
    "Elif Yilmaz",
    "Felix Braun",
    "Greta Vogel",
    "Hannes Neumann",
    "Ida Weber",
    "Jonas Schäfer",
    "Katrin Fischer",
    "Leon Zimmermann",
    "Mia Hartmann",
    "Noah Richter",
    "Olga Petrova",
    "Paul Maier",
    "Rosa Lehmann",
    "Samuel König",
    "Tara Schmitt",
    "Uwe Krause",
    "Vera Lange",
    "Wim de Vries",
    "Xenia Frank",
    "Yusuf Demir",
    "Zoe Kaiser",
    "Jürgen Öztürk",
    "Lena Groß",
    "Moritz Busch",
    "Nele Jäger",
];

pub const CONFERENCE_TITLE: &str = "Unsere Konferenz";

#[derive(Clone, Debug)]
pub struct Person {
    pub name: String,
    pub mic_on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialog {
    EndForAll,
    Remove(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolState {
    Normal,
    Off,
    Active,
}

/// One screen share in the shared stage.
struct Share {
    stream: usize,
    label: String,
    local: bool,
    active: bool,
}

struct GpuInfo {
    adapter: String,
    backend: String,
    driver: String,
    target_format: String,
}

struct BenchRun {
    cfg: Bench,
    since: Option<Instant>,
    cpu0: ProcessSample,
    sys0: (Duration, Duration),
    totals0: HubTotals,
    tex_alloc0: u64,
    ws_mb: Vec<f32>,
    private_mb: Vec<f32>,
    last_sample: Instant,
    done: bool,
}

pub struct SpikeApp {
    cfg: Config,
    path: RenderPath,
    pending_path: Option<RenderPath>,
    people: Vec<Person>,
    shares: Vec<Share>,
    stream_specs: Vec<StreamSpec>,
    hub: Option<VideoHub>,
    cpu: CpuVideo,
    gpu: Option<GpuInfo>,
    gpu_ready: Vec<bool>,
    draws: Vec<DrawParams>,

    mic_on: bool,
    cam_on: bool,
    participants_open: bool,
    locked: bool,
    dialog: Option<Dialog>,
    dialog_just_opened: bool,
    /// Widget that opened the dialog / panel, to restore keyboard focus.
    return_focus: Option<Id>,
    focus_next_frame: Option<(Id, u64)>,
    toast: Option<(String, Instant)>,
    focus_tile: Option<usize>,

    started: Instant,
    stats: FrameStats,
    bench: Option<BenchRun>,
    size_fixed: bool,
    frame_no: u64,
    screenshot_requested: bool,
    screenshot_done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SpikeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, cfg: Config) -> Self {
        let ctx = &cc.egui_ctx;
        theme::apply(ctx);
        ctx.set_zoom_factor(cfg.zoom);
        if cfg.force_accesskit {
            ctx.enable_accesskit();
        }

        let gpu = cc.wgpu_render_state.as_ref().map(|rs| {
            let mut video = GpuVideo::new(&rs.device, rs.target_format);
            video.batched = !cfg.per_plane_upload;
            rs.renderer.write().callback_resources.insert(video);
            let info = rs.adapter.get_info();
            GpuInfo {
                adapter: info.name.clone(),
                backend: format!("{:?}", info.backend),
                driver: format!("{} {}", info.driver, info.driver_info).trim().to_owned(),
                target_format: format!("{:?}", rs.target_format),
            }
        });
        if let Some(g) = &gpu {
            eprintln!(
                "wgpu adapter: {} ({}), driver {}, surface {}",
                g.adapter, g.backend, g.driver, g.target_format
            );
        }
        let mut path = cfg.path;
        if path == RenderPath::Gpu && gpu.is_none() {
            path = RenderPath::Cpu;
        }

        let people: Vec<Person> = NAMES
            .iter()
            .take(cfg.tiles)
            .enumerate()
            .map(|(i, n)| Person { name: (*n).to_owned(), mic_on: matches!(i, 3 | 8 | 17) })
            .collect();

        let mut specs = Vec::new();
        for (i, p) in people.iter().enumerate() {
            specs.push(StreamSpec {
                index: i,
                kind: StreamKind::Camera,
                label: p.name.clone(),
                width: cfg.tile_size[0],
                height: cfg.tile_size[1],
                fps: cfg.fps,
                format: PixelFormat::I420,
                matrix: Matrix::Bt601,
                tint: (96 + ((i * 37) % 64) as u8, 100 + ((i * 53) % 70) as u8),
            });
        }
        let presenter = people.get(1).map_or("Anna Becker", |p| p.name.as_str()).to_owned();
        let share_labels = [
            (format!("Bildschirm 1 · {presenter}"), false),
            ("Fenster · Du".to_owned(), true),
        ];
        let mut shares = Vec::new();
        for (k, (label, local)) in share_labels.into_iter().enumerate() {
            let index = specs.len();
            specs.push(StreamSpec {
                index,
                kind: StreamKind::Screen,
                label: label.clone(),
                width: cfg.share_size[0],
                height: cfg.share_size[1],
                fps: cfg.fps,
                format: PixelFormat::Nv12,
                matrix: Matrix::Bt709,
                tint: (128 - 6 * k as u8, 120 + 8 * k as u8),
            });
            shares.push(Share { stream: index, label, local, active: k < cfg.shares });
        }

        let hub = cfg.sources.then(|| {
            let produce = if path == RenderPath::Cpu { Produce::Rgba } else { Produce::Yuv };
            let hub = VideoHub::start(specs.clone(), produce, Some(ctx.clone()));
            for s in &shares {
                hub.streams[s.stream].enabled.store(s.active, std::sync::atomic::Ordering::Relaxed);
            }
            hub.set_repaint(path != RenderPath::Off && cfg.max_ui_fps.is_none());
            hub
        });

        let bench = cfg.bench.clone().map(|b| BenchRun {
            cfg: b,
            since: None,
            cpu0: ProcessSample::default(),
            sys0: (Duration::ZERO, Duration::ZERO),
            totals0: HubTotals::default(),
            tex_alloc0: 0,
            ws_mb: Vec::new(),
            private_mb: Vec::new(),
            last_sample: Instant::now(),
            done: false,
        });
        let toast = (bench.is_none() && cfg.sources).then(|| {
            (
                format!(
                    "Prototyp: {} synthetische Kameras und {} Freigabe(n) laufen. F2 wechselt die Darstellung.",
                    people.len(),
                    cfg.shares
                ),
                Instant::now(),
            )
        });

        Self {
            participants_open: cfg.participants_open,
            cpu: CpuVideo::new(cfg.naive_cpu_upload),
            gpu_ready: vec![false; specs.len()],
            stream_specs: specs,
            cfg,
            path,
            pending_path: None,
            people,
            shares,
            hub,
            gpu,
            draws: Vec::with_capacity(MAX_DRAWS),
            mic_on: false,
            cam_on: true,
            locked: false,
            dialog: None,
            dialog_just_opened: false,
            return_focus: None,
            focus_next_frame: None,
            toast,
            focus_tile: None,
            started: Instant::now(),
            stats: FrameStats::default(),
            bench,
            size_fixed: false,
            frame_no: 0,
            screenshot_requested: false,
            screenshot_done: Default::default(),
        }
        .with_start_dialog()
    }

    fn with_start_dialog(mut self) -> Self {
        if self.cfg.open_dialog {
            self.open_dialog(Dialog::EndForAll, Id::unique("start"));
        }
        self
    }

    pub fn render_path(&self) -> RenderPath {
        self.path
    }

    pub fn microphone_on(&self) -> bool {
        self.mic_on
    }

    fn notify(&mut self, text: impl Into<String>) {
        if self.bench.is_none() {
            self.toast = Some((text.into(), Instant::now()));
        }
    }

    // -----------------------------------------------------------------------------------------
    // Video plumbing

    fn apply_path(&mut self, frame: &eframe::Frame, path: RenderPath) {
        if path == self.path || (path == RenderPath::Gpu && self.gpu.is_none()) {
            return;
        }
        self.path = path;
        self.cpu.clear();
        self.gpu_ready.fill(false);
        if let Some(rs) = frame.wgpu_render_state()
            && let Some(video) = rs.renderer.write().callback_resources.get_mut::<GpuVideo>()
        {
            video.clear();
        }
        if let Some(hub) = &self.hub {
            hub.set_produce(if path == RenderPath::Cpu { Produce::Rgba } else { Produce::Yuv });
            hub.set_repaint(path != RenderPath::Off && self.cfg.max_ui_fps.is_none());
        }
        self.notify(format!("Darstellung: {}", path.label()));
    }

    /// Takes the newest frame of every stream and uploads it. Returns (ms, frames, bytes).
    fn pull_frames(&mut self, ctx: &egui::Context, frame: &eframe::Frame) -> (f32, u64, u64) {
        let Some(hub) = &self.hub else { return (0.0, 0, 0) };
        let t0 = Instant::now();
        let (mut frames, mut bytes) = (0u64, 0u64);
        match self.path {
            RenderPath::Gpu => {
                if let Some(rs) = frame.wgpu_render_state() {
                    let mut renderer = rs.renderer.write();
                    if let Some(video) = renderer.callback_resources.get_mut::<GpuVideo>() {
                        for (i, s) in hub.streams.iter().enumerate() {
                            if let Some(f) = s.take_yuv() {
                                bytes += video.upload(&rs.device, &rs.queue, i, &f) as u64;
                                frames += 1;
                                self.gpu_ready[i] = true;
                            }
                        }
                        video.flush(&rs.device, &rs.queue);
                    }
                }
            }
            RenderPath::Cpu => {
                for (i, s) in hub.streams.iter().enumerate() {
                    if let Some(img) = s.take_rgba() {
                        bytes += self.cpu.update(ctx, i, img) as u64;
                        frames += 1;
                    }
                }
            }
            RenderPath::Off => {
                for s in &hub.streams {
                    let _ = s.take_yuv();
                }
            }
        }
        (t0.elapsed().as_secs_f32() * 1000.0, frames, bytes)
    }

    /// Paints stream `stream` into `rect` with rounded corners. Returns false if no frame yet.
    fn paint_video(
        &mut self,
        painter: &egui::Painter,
        stream: usize,
        rect: Rect,
        radius: f32,
        mirror: bool,
    ) -> bool {
        match self.path {
            RenderPath::Gpu => {
                if !self.gpu_ready.get(stream).copied().unwrap_or(false) || self.draws.len() >= MAX_DRAWS {
                    return false;
                }
                let ppp = painter.ctx().pixels_per_point();
                let spec = &self.stream_specs[stream];
                let slot = self.draws.len() as u32;
                self.draws.push(DrawParams {
                    clip_px: [rect.min.x * ppp, rect.min.y * ppp, rect.max.x * ppp, rect.max.y * ppp],
                    radius_px: radius * ppp,
                    mirror,
                    format: spec.format,
                    matrix: spec.matrix,
                });
                painter.add(egui_wgpu::Callback::new_paint_callback(rect, VideoCallback { stream, slot }));
                true
            }
            RenderPath::Cpu => {
                let Some(tex) = self.cpu.texture(stream) else { return false };
                let uv = if mirror {
                    Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0))
                } else {
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
                };
                painter.add(egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(tex, uv));
                true
            }
            RenderPath::Off => false,
        }
    }

    fn write_gpu_params(&mut self, frame: &eframe::Frame) {
        if self.path != RenderPath::Gpu || self.draws.is_empty() {
            return;
        }
        if let Some(rs) = frame.wgpu_render_state()
            && let Some(video) = rs.renderer.write().callback_resources.get_mut::<GpuVideo>()
        {
            video.write_params(&rs.queue, &self.draws);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Layout

    fn header(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let painter = ui.painter().clone();
        painter.hline(
            (rect.left() - 27.0)..=(rect.right() + 27.0),
            rect.bottom(),
            egui::Stroke::new(1.0, header_border()),
        );
        let cy = rect.center().y;

        // Brand (button, as in the web client it opens the about information).
        let brand = Rect::from_min_size(pos2(rect.left(), cy - 21.0), vec2(160.0, 42.0));
        let resp = ui.interact(brand, Id::unique("brand"), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "VidConfer Informationen"));
        let icon_box = Rect::from_min_size(pos2(brand.left(), cy - 19.0), vec2(38.0, 38.0));
        painter.rect_filled(icon_box, 11.0, BRAND_ICON_BG);
        icons::paint(&painter, icon_box.shrink(8.0), Icon::Video, ACCENT);
        let g = painter.layout_no_wrap("Vid".into(), font(22.0), BRAND_TEXT);
        let x = icon_box.right() + 10.0;
        let w = g.size().x;
        painter.galley(pos2(x, cy - g.size().y / 2.0), g, BRAND_TEXT);
        painter.text(pos2(x + w, cy), Align2::LEFT_CENTER, "Confer", font(22.0), BRAND_TEXT.gamma_multiply(0.8));
        focus_ring(&painter, &resp, brand.expand(3.0), 12.0);
        if resp.clicked() {
            self.notify("VidConfer verbindet Teilnehmer direkt. Audio, Kamerabilder und Freigaben werden verschlüsselt.");
        }

        // Title and meeting info (real labels, so screen readers find them).
        let secs = self.started.elapsed().as_secs();
        let elapsed = if secs >= 3600 {
            format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
        } else {
            format!("{:02}:{:02}", (secs / 60) % 60, secs % 60)
        };
        let count = self.people.len();
        let title_rect = Rect::from_center_size(pos2(rect.center().x, cy - 9.0), vec2(rect.width() * 0.4, 20.0));
        ui.put(
            title_rect,
            egui::Label::new(RichText::new(CONFERENCE_TITLE).size(14.0).color(TEXT)).selectable(false),
        );
        let info = format!("{elapsed}  |  {count} Teilnehmer");
        let info_rect = Rect::from_center_size(pos2(rect.center().x + 6.0, cy + 10.0), vec2(200.0, 16.0));
        let r = ui.put(
            info_rect,
            egui::Label::new(RichText::new(info).size(10.0).color(MUTED)).selectable(false),
        );
        // `ui.put` centres the label; the dot goes in front of the actual text.
        let text_w = painter.layout_no_wrap(format!("{elapsed}  |  {count} Teilnehmer"), font(10.0), MUTED).size().x;
        painter.circle_filled(pos2(r.rect.center().x - text_w / 2.0 - 8.0, r.rect.center().y), 2.5, STATUS_DOT);

        // Security badge.
        let badge_text = "Direkt & verschlüsselt";
        let g = painter.layout_no_wrap(badge_text.into(), font(10.0), BADGE_TEXT);
        let badge = Rect::from_min_size(
            pos2(rect.right() - g.size().x - 22.0 - 24.0, cy - 15.0),
            vec2(g.size().x + 22.0 + 24.0, 30.0),
        );
        let resp = ui.interact(badge, Id::unique("security-badge"), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Direkt & verschlüsselt – Verbindungsdetails"));
        painter.rect(badge, 15.0, BADGE_BG, egui::Stroke::new(1.0, badge_border()), StrokeKind::Inside);
        icons::paint(&painter, Rect::from_center_size(pos2(badge.left() + 20.0, cy), vec2(16.0, 16.0)), Icon::Shield, BADGE_TEXT);
        painter.galley(pos2(badge.left() + 34.0, cy - g.size().y / 2.0), g, BADGE_TEXT);
        focus_ring(&painter, &resp, badge.expand(2.0), 17.0);
        if resp.clicked() {
            self.notify("Medien werden direkt zwischen den Geräten übertragen.");
        }
    }

    fn spike_bar(&mut self, ui: &mut Ui) {
        ui.scope_builder(
            UiBuilder::new()
                .accessibility_role(Role::Toolbar)
                .accessibility_label("Prototyp-Steuerung"),
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Prototyp · Darstellung (F2):").size(11.0).color(STATUS_BAR_TEXT));
                    for p in [RenderPath::Cpu, RenderPath::Gpu, RenderPath::Off] {
                        let enabled = p != RenderPath::Gpu || self.gpu.is_some();
                        let text = RichText::new(p.label()).size(11.0);
                        let r = ui.add_enabled(enabled, egui::Button::selectable(self.path == p, text));
                        if r.clicked() {
                            self.pending_path = Some(p);
                        }
                    }
                    ui.separator();
                    let (fps, mean, p95) = self.stats.overlay();
                    let adapter = self.gpu.as_ref().map_or_else(
                        || "kein wgpu".to_owned(),
                        |g| format!("{} · {}", g.adapter, g.backend),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} Bilder/s · Bildzeit {} ms (95 %: {} ms) · {}",
                            de(fps, 0),
                            de(mean, 1),
                            de(p95, 1),
                            adapter
                        ))
                        .size(11.0)
                        .color(STATUS_BAR_TEXT),
                    );
                });
            },
        );
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        ui.painter().hline(
            (rect.left() - 27.0)..=(rect.right() + 27.0),
            rect.top() - 13.0,
            egui::Stroke::new(1.0, toolbar_border()),
        );
        let gap = 12.0;
        let left = Rect::from_min_size(rect.min, vec2(260.0, rect.height()));
        let center = Rect::from_center_size(rect.center(), vec2(3.0 * 65.0 + 2.0 * gap + 20.0, rect.height()));
        let right = Rect::from_min_max(pos2(rect.right() - 160.0, rect.top()), rect.max);
        let group = |label: &str, r: Rect, align: Layout| {
            UiBuilder::new()
                .scope_id(Id::unique(("toolbar-group", label)))
                .max_rect(r)
                .layout(align)
                .accessibility_role(Role::Toolbar)
                .accessibility_label(label.to_owned())
        };

        ui.scope_builder(group("Medien", left, Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let (a11y, caption, icon) = if self.mic_on {
                ("Mikrofon ausschalten", "Mikrofon an", Icon::Mic)
            } else {
                ("Mikrofon einschalten", "Mikrofon aus", Icon::MicOff)
            };
            let state = if self.mic_on { ToolState::Normal } else { ToolState::Off };
            if toolbar_button(ui, icon, caption, a11y, state, None, true)
                .on_hover_text("Mikrofon · Alt+M")
                .clicked()
            {
                self.toggle_mic();
            }
            let (a11y, caption, icon) = if self.cam_on {
                ("Kamera ausschalten", "Kamera an", Icon::Video)
            } else {
                ("Kamera einschalten", "Kamera aus", Icon::VideoOff)
            };
            let state = if self.cam_on { ToolState::Normal } else { ToolState::Off };
            if toolbar_button(ui, icon, caption, a11y, state, None, true)
                .on_hover_text("Kamera · Alt+V")
                .clicked()
            {
                self.toggle_cam();
            }
            let (r, _) = ui.allocate_exact_size(vec2(1.0, 35.0), Sense::hover());
            ui.painter().rect_filled(r, 0.0, divider());
            let local = self.shares.iter().position(|s| s.local);
            let local_active = local.is_some_and(|i| self.shares[i].active);
            let caption = if local_active { "Freigabe beenden" } else { "Bildschirm teilen" };
            let state = if local_active { ToolState::Active } else { ToolState::Normal };
            if toolbar_button(ui, Icon::Screen, caption, caption, state, None, local.is_some()).clicked()
                && let Some(i) = local
            {
                self.set_share(i, !local_active);
            }
        });

        ui.scope_builder(group("Konferenz", center, Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let count = self.people.len().to_string();
            let state = if self.participants_open { ToolState::Active } else { ToolState::Normal };
            let a11y = if self.participants_open { "Teilnehmerliste schließen" } else { "Teilnehmerliste öffnen" };
            let r = toolbar_button(ui, Icon::Users, "Teilnehmer", a11y, state, Some(&count), true);
            if r.clicked() {
                self.participants_open = !self.participants_open;
                self.return_focus = Some(r.id);
            }
            if toolbar_button(ui, Icon::Link, "Einladen", "Einladen", ToolState::Normal, None, true).clicked() {
                self.notify("Einladungslink kopiert. Teile das Passwort am besten getrennt vom Link.");
            }
            if toolbar_button(ui, Icon::Settings, "Einstellungen", "Einstellungen", ToolState::Normal, None, true)
                .clicked()
            {
                self.notify("Geräte & Hintergrund sind in diesem Prototyp nicht enthalten.");
            }
        });

        ui.scope_builder(group("Konferenz verlassen", right, Layout::right_to_left(Align::Center)), |ui| {
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let leave = egui::Button::new(
                    RichText::new("Verlassen").size(11.0).color(Color32::WHITE),
                )
                .fill(LEAVE)
                .corner_radius(10.0)
                .min_size(vec2(118.0, 39.0));
                if button(ui, leave, 10.0).clicked() {
                    self.notify("Prototyp: Verlassen ist hier ohne Funktion.");
                }
                let end = egui::Button::new(RichText::new("Für alle beenden").size(9.0).color(END_ROOM))
                    .frame(false);
                let r = button(ui, end, 4.0);
                if r.clicked() {
                    self.open_dialog(Dialog::EndForAll, r.id);
                }
            });
        });
    }

    fn participants_panel(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        ui.painter().vline(
            rect.left() - 17.0,
            (rect.top() - 19.0)..=(rect.bottom() + 19.0),
            egui::Stroke::new(1.0, panel_border()),
        );
        ui.horizontal(|ui| {
            ui.label(RichText::new("Teilnehmer").size(13.0).color(TEXT));
            ui.label(RichText::new(format!("{}/30", self.people.len())).size(10.0).color(COUNT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                if icon_button(ui, r, resp, Icon::Close, "Teilnehmerliste schließen", TEXT).clicked() {
                    self.participants_open = false;
                    self.restore_focus(ui.ctx());
                }
            });
        });
        ui.add_space(8.0);
        let actions_h = 110.0;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - actions_h).max(80.0))
            .show(ui, |ui| {
                ui.scope_builder(
                    UiBuilder::new().accessibility_role(Role::List).accessibility_label("Teilnehmerliste"),
                    |ui| {
                        for i in 0..self.people.len() {
                            self.participant_row(ui, i);
                        }
                    },
                );
            });
        ui.add_space(14.0);
        let invite = egui::Button::new(RichText::new("Einladen").size(12.0).color(PRIMARY_TEXT))
            .fill(ACCENT)
            .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
            .corner_radius(11.0)
            .min_size(vec2(ui.available_width(), 40.0));
        if button(ui, invite, 11.0).clicked() {
            self.notify("Einladungslink kopiert.");
        }
        let lock_text = if self.locked { "Raum wieder öffnen" } else { "Raum für neue Teilnehmer sperren" };
        let lock = egui::Button::new(RichText::new(lock_text).size(10.0).color(QUIET_PANEL_TEXT))
            .fill(Color32::TRANSPARENT)
            .stroke(egui::Stroke::new(1.0, quiet_panel_border()))
            .corner_radius(11.0)
            .min_size(vec2(ui.available_width(), 36.0));
        if button(ui, lock, 11.0).clicked() {
            self.locked = !self.locked;
            self.notify(if self.locked { "Der Raum ist für neue Teilnehmer gesperrt." } else { "Der Raum ist wieder offen." });
        }
    }

    fn participant_row(&mut self, ui: &mut Ui, i: usize) {
        let is_self = i == 0;
        let name = self.people[i].name.clone();
        let mic_on = if is_self { self.mic_on } else { self.people[i].mic_on };
        let status = if is_self { "Gastgeber" } else { "Sicher verbunden" };
        let mic = if mic_on { "Mikrofon an" } else { "Mikrofon aus" };
        let label = format!("{name}{}, {status}, {mic}", if is_self { " (Du)" } else { "" });
        ui.scope_builder(
            UiBuilder::new().accessibility_role(Role::ListItem).accessibility_label(label),
            |ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 55.0), Sense::hover());
                let p = ui.painter().clone();
                p.hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, row_border()));
                let cy = rect.center().y;
                let av = pos2(rect.left() + 15.5, cy);
                p.circle_filled(av, 15.5, ROW_AVATAR);
                p.text(av, Align2::CENTER_CENTER, initial(&name), font(12.0), ROW_AVATAR_TEXT);
                let text_x = rect.left() + 40.0;
                let right_space = if is_self { 30.0 } else { 58.0 };
                let max_w = rect.right() - right_space - text_x;
                let name_text = if is_self { format!("{name} (Du)") } else { name.clone() };
                let g = elided(&p, &name_text, 11.0, ROW_TEXT, max_w);
                p.galley(pos2(text_x, cy - 13.0), g, ROW_TEXT);
                p.text(pos2(text_x, cy + 4.0), Align2::LEFT_TOP, status, font(9.0), ROW_SUB);
                let mic_rect = Rect::from_center_size(pos2(rect.right() - right_space + 14.0, cy), vec2(16.0, 16.0));
                icons::paint(&p, mic_rect, if mic_on { Icon::Mic } else { Icon::MicOff }, ROW_TEXT);
                if !is_self {
                    let r = Rect::from_center_size(pos2(rect.right() - 12.0, cy), vec2(24.0, 24.0));
                    let resp = ui.interact(r, Id::unique(("remove", i)), Sense::click());
                    if icon_button(ui, r, resp, Icon::Close, &format!("{name} entfernen"), REMOVE).clicked() {
                        let id = Id::unique(("remove", i));
                        self.open_dialog(Dialog::Remove(i), id);
                    }
                }
            },
        );
    }

    fn stage(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let inner = Rect::from_min_max(full.min + vec2(24.0, 20.0), full.max - vec2(24.0, 10.0));
        let active: Vec<usize> = (0..self.shares.len()).filter(|&i| self.shares[i].active).collect();
        if let Some(t) = self.focus_tile
            && t >= self.people.len()
        {
            self.focus_tile = None;
        }
        let mut gallery = inner;
        if !active.is_empty() || self.focus_tile.is_some() {
            let top = Rect::from_min_size(inner.min, vec2(inner.width(), (inner.height() * 0.47).round()));
            stable(ui, "shared-stage", |ui| self.shared_stage(ui, top, &active));
            gallery.min.y = top.max.y + 12.0;
        }
        ui.scope_builder(
            UiBuilder::new()
                .scope_id(Id::unique("gallery"))
                .max_rect(gallery)
                .accessibility_role(Role::Group)
                .accessibility_label("Teilnehmergalerie"),
            |ui| self.gallery(ui, gallery),
        );
    }

    fn shared_stage(&mut self, ui: &mut Ui, rect: Rect, active: &[usize]) {
        let header = Rect::from_min_size(rect.min, vec2(rect.width(), 22.0));
        let p = ui.painter().clone();
        let n = active.len();
        let title = if n == 0 {
            "Großansicht".to_owned()
        } else if n == 1 {
            "1 Freigabe".to_owned()
        } else {
            format!("{n} Freigaben")
        };
        icons::paint(
            &p,
            Rect::from_min_size(pos2(header.left(), header.center().y - 8.0), vec2(16.0, 16.0)),
            if n > 0 { Icon::Screen } else { Icon::Video },
            SHARED_HEADER,
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(pos2(header.left() + 23.0, header.top()), vec2(200.0, 22.0)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| ui.add(egui::Label::new(RichText::new(title).size(10.0).color(SHARED_HEADER)).selectable(false)),
        );
        if self.focus_tile.is_some() {
            let r = Rect::from_min_size(pos2(header.right() - 150.0, header.top()), vec2(150.0, 22.0));
            let b = egui::Button::new(RichText::new("Großansicht schließen").size(9.0).color(SHARED_HEADER)).frame(false);
            let resp = ui.put(r, b);
            focus_ring(ui.painter(), &resp, resp.rect, 4.0);
            if resp.clicked() {
                self.focus_tile = None;
            }
        }
        let grid = Rect::from_min_max(pos2(rect.left(), header.bottom() + 8.0), rect.max);
        let items = n + usize::from(self.focus_tile.is_some());
        let gap = 10.0;
        let w = (grid.width() - gap * (items as f32 - 1.0)) / items as f32;
        for (k, &share) in active.iter().enumerate() {
            let r = Rect::from_min_size(pos2(grid.left() + k as f32 * (w + gap), grid.top()), vec2(w, grid.height()));
            self.share_tile(ui, r, share);
        }
        if let Some(t) = self.focus_tile {
            let r = Rect::from_min_size(pos2(grid.left() + n as f32 * (w + gap), grid.top()), vec2(w, grid.height()));
            self.camera_tile(ui, r, t, false, true);
        }
    }

    fn gallery(&mut self, ui: &mut Ui, rect: Rect) {
        let count = self.people.len();
        let gap = 10.0;
        let columns = grid_columns(count, rect.width(), rect.height(), gap);
        let rows = count.div_ceil(columns);
        let tw = (rect.width() - gap * (columns as f32 - 1.0)) / columns as f32;
        let th = (rect.height() - gap * (rows as f32 - 1.0)) / rows as f32;
        let dense = count > 9;
        for i in 0..count {
            let (c, r) = (i % columns, i / columns);
            let tile = Rect::from_min_size(
                pos2(rect.left() + c as f32 * (tw + gap), rect.top() + r as f32 * (th + gap)),
                vec2(tw, th),
            );
            self.camera_tile(ui, tile, i, dense, false);
        }
    }

    fn camera_tile(&mut self, ui: &mut Ui, rect: Rect, tile: usize, dense: bool, big: bool) {
        let is_self = tile == 0;
        let cam_on = !is_self || self.cam_on;
        let mic_on = if is_self { self.mic_on } else { self.people[tile].mic_on };
        let name = self.people[tile].name.clone();
        let action = if big {
            "Schließen"
        } else if self.focus_tile == Some(tile) {
            "Großansicht schließen"
        } else {
            "Großansicht öffnen"
        };
        let label = format!(
            "{}{name}{}, {}{}. {action}",
            if big { "Großansicht: " } else { "" },
            if is_self { " (Du)" } else { "" },
            if mic_on { "Mikrofon an" } else { "Mikrofon aus" },
            if cam_on { "" } else { ", Kamera aus" },
        );
        let resp = ui.interact(rect, Id::unique(("tile", tile, big)), Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if resp.clicked() {
            self.focus_tile = if self.focus_tile == Some(tile) { None } else { Some(tile) };
        }

        let radius = if dense && !big { 8.0 } else { 13.0 };
        let p = ui.painter_at(rect);
        let mut drawn = false;
        if cam_on && self.hub.is_some() {
            p.rect_filled(rect, radius, VIDEO_BG);
            let spec = &self.stream_specs[tile];
            let content = contain(rect, spec.width as f32 / spec.height as f32);
            drawn = self.paint_video(&p, tile, content, radius, is_self);
            if !drawn {
                p.text(rect.center(), Align2::CENTER_CENTER, "Video wird geladen …", font(10.0), MUTED);
            }
        }
        if !drawn && !(cam_on && self.hub.is_some()) {
            p.rect_filled(rect, radius, AVATAR_SPACE);
            let r = (rect.width().min(rect.height()) * 0.18).clamp(12.0, 40.0);
            p.circle_filled(rect.center(), r, AVATAR);
            p.text(rect.center(), Align2::CENTER_CENTER, initial(&name), font(r * 0.75), AVATAR_TEXT);
        }

        // Overlays.
        let compact = dense && !big;
        let m = if compact { 5.0 } else { 10.0 };
        let size = if compact { 9.0 } else { 11.0 };
        let mic_box = if compact { 16.0 } else { 23.0 };
        let mic_rect = Rect::from_min_size(pos2(rect.right() - m - mic_box, rect.bottom() - m - mic_box), vec2(mic_box, mic_box));
        p.rect_filled(mic_rect, if compact { 4.0 } else { 6.0 }, if mic_on { MIC_ON_BG } else { mic_off_bg() });
        icons::paint(
            &p,
            mic_rect.shrink(if compact { 3.0 } else { 5.0 }),
            if mic_on { Icon::Mic } else { Icon::MicOff },
            if mic_on { MIC_ON_FG } else { MIC_OFF_FG },
        );
        let max_w = (mic_rect.left() - 6.0 - (rect.left() + m)).max(20.0);
        let g = elided(&p, &name, size, NAME_TEXT, max_w - 10.0);
        let pad = if compact { vec2(5.0, 2.0) } else { vec2(7.0, 3.0) };
        let name_rect = Rect::from_min_size(
            pos2(rect.left() + m, rect.bottom() - m - g.size().y - 2.0 * pad.y),
            g.size() + 2.0 * pad,
        );
        p.rect_filled(name_rect, 5.0, name_bg());
        p.galley(name_rect.min + pad, g, NAME_TEXT);
        if is_self {
            let size = if compact { 8.0 } else { 9.0 };
            let g = p.layout_no_wrap("Du".into(), font(size), SELF_TEXT);
            let badge = Rect::from_min_size(pos2(rect.left() + m, rect.top() + m), g.size() + vec2(10.0, 5.0));
            p.rect(badge, 5.0, self_bg(), egui::Stroke::new(1.0, self_border()), StrokeKind::Inside);
            p.galley(badge.min + vec2(5.0, 2.5), g, SELF_TEXT);
        }
        if resp.hovered() || resp.has_focus() {
            let s = if compact { 20.0 } else { 28.0 };
            let r = Rect::from_min_size(pos2(rect.right() - m - s, rect.top() + m), vec2(s, s));
            p.rect_filled(r, 6.0, expand_bg());
            icons::paint(&p, r.shrink(s * 0.25), Icon::Expand, NAME_TEXT);
        }
        let speaking = mic_on && self.speaking_tile() == Some(tile);
        let border = if speaking { egui::Stroke::new(1.5, SPEAKING) } else { egui::Stroke::new(1.0, tile_border()) };
        p.rect_stroke(rect, radius, border, StrokeKind::Inside);
        if resp.has_focus() {
            p.rect_stroke(rect.shrink(1.0), radius, focus_stroke(), StrokeKind::Inside);
        }
    }

    fn share_tile(&mut self, ui: &mut Ui, rect: Rect, share: usize) {
        let stream = self.shares[share].stream;
        let label = self.shares[share].label.clone();
        let local = self.shares[share].local;
        let resp = ui.interact(rect, Id::unique(("share", share)), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("Bildschirmfreigabe: {label}")));
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 13.0, SCREEN_BG);
        let spec = &self.stream_specs[stream];
        let content = contain(rect, spec.width as f32 / spec.height as f32);
        if self.hub.is_some() && !self.paint_video(&p, stream, content, 13.0, false) {
            p.text(rect.center(), Align2::CENTER_CENTER, "Freigabe wird geladen …", font(10.0), MUTED);
        }
        let g = elided(&p, &label, 11.0, NAME_TEXT, rect.width() - 140.0);
        let pad = vec2(7.0, 3.0);
        let name_rect = Rect::from_min_size(pos2(rect.left() + 11.0, rect.bottom() - 10.0 - g.size().y - 6.0), g.size() + 2.0 * pad);
        p.rect_filled(name_rect, 5.0, name_bg());
        p.galley(name_rect.min + pad, g, NAME_TEXT);
        p.rect_stroke(rect, 13.0, egui::Stroke::new(1.0, tile_border()), StrokeKind::Inside);
        if local {
            let r = Rect::from_min_size(pos2(rect.right() - 11.0 - 120.0, rect.bottom() - 10.0 - 24.0), vec2(120.0, 24.0));
            let b = egui::Button::new(RichText::new("Freigabe beenden").size(10.0).color(STOP_TEXT))
                .fill(stop_bg())
                .stroke(egui::Stroke::new(1.0, stop_border()))
                .corner_radius(6.0);
            let resp = ui.put(r, b);
            focus_ring(ui.painter(), &resp, resp.rect.expand(1.0), 7.0);
            if resp.clicked() {
                self.set_share(share, false);
            }
        }
    }

    fn speaking_tile(&self) -> Option<usize> {
        let talkers: Vec<usize> = (0..self.people.len())
            .filter(|&i| if i == 0 { self.mic_on } else { self.people[i].mic_on })
            .collect();
        if talkers.is_empty() {
            return None;
        }
        Some(talkers[(self.started.elapsed().as_secs() / 4) as usize % talkers.len()])
    }

    // -----------------------------------------------------------------------------------------
    // Actions, dialog, toast, keyboard

    fn toggle_mic(&mut self) {
        self.mic_on = !self.mic_on;
    }

    fn toggle_cam(&mut self) {
        self.cam_on = !self.cam_on;
        if let Some(hub) = &self.hub {
            hub.streams[0].enabled.store(self.cam_on, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn set_share(&mut self, share: usize, active: bool) {
        self.shares[share].active = active;
        if let Some(hub) = &self.hub {
            hub.streams[self.shares[share].stream]
                .enabled
                .store(active, std::sync::atomic::Ordering::Relaxed);
        }
        self.gpu_ready[self.shares[share].stream] &= active;
        self.notify(if active { "Freigabe gestartet: Fenster" } else { "Freigabe beendet." });
    }

    fn open_dialog(&mut self, dialog: Dialog, opener: Id) {
        self.dialog = Some(dialog);
        self.dialog_just_opened = true;
        self.return_focus = Some(opener);
    }

    /// Gives keyboard focus back to the opener at the end of the *next* frame. Doing it
    /// immediately does not stick: in the frame after the modal closed, egui still uses the
    /// modal layer of the previous frame, so `Context::create_widget` calls `ignore_focus`
    /// for every widget behind it and drops the requested focus.
    fn restore_focus(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.return_focus.take() {
            self.focus_next_frame = Some((id, self.frame_no));
            ctx.request_repaint();
        }
    }

    fn dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog else { return };
        let (title, text, confirm) = match dialog {
            Dialog::EndForAll => (
                "Konferenz für alle beenden?".to_owned(),
                "Alle Teilnehmer werden getrennt. Dieser Raum kann anschließend nicht erneut betreten werden.".to_owned(),
                "Für alle beenden",
            ),
            Dialog::Remove(i) => (
                "Teilnahme beenden?".to_owned(),
                format!(
                    "{} wird aus der Konferenz entfernt. Der Einladungslink wird für künftige Beitritte erneuert.",
                    self.people[i].name
                ),
                "Teilnehmer entfernen",
            ),
        };
        let id = Id::unique("dialog");
        let frame = Frame::new()
            .fill(DIALOG_BG)
            .stroke(egui::Stroke::new(1.0, DIALOG_BORDER))
            .corner_radius(20.0)
            .inner_margin(Margin::same(27))
            .shadow(egui::Shadow { offset: [0, 30], blur: 130, spread: 0, color: Color32::from_black_alpha(85) });
        let just_opened = std::mem::take(&mut self.dialog_just_opened);
        let response = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).accessible_name(title.clone()))
            .backdrop_color(backdrop())
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(406.0);
                ui.visuals_mut().override_text_color = Some(DIALOG_TITLE);
                let mut action = None;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&title).size(21.0).color(DIALOG_TITLE));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                        if icon_button(ui, r, resp, Icon::Close, "Dialog schließen", DIALOG_TITLE).clicked() {
                            action = Some(false);
                        }
                    });
                });
                ui.add_space(12.0);
                ui.label(RichText::new(&text).size(12.0).color(DIALOG_TEXT));
                ui.add_space(25.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let ok = egui::Button::new(RichText::new(confirm).size(13.0).color(Color32::WHITE))
                        .fill(LEAVE)
                        .corner_radius(11.0)
                        .min_size(vec2(0.0, 44.0));
                    if button(ui, ok, 11.0).clicked() {
                        action = Some(true);
                    }
                    let cancel = egui::Button::new(RichText::new("Abbrechen").size(13.0).color(QUIET_TEXT))
                        .fill(Color32::TRANSPARENT)
                        .stroke(egui::Stroke::new(1.0, LINE))
                        .corner_radius(11.0)
                        .min_size(vec2(0.0, 44.0));
                    let c = button(ui, cancel, 11.0);
                    if just_opened {
                        // Safe default focus, as with the browser's <dialog>.
                        c.request_focus();
                    }
                    if c.clicked() {
                        action = Some(false);
                    }
                });
                action
            });
        let action = response.inner.or_else(|| response.should_close().then_some(false));
        if let Some(confirmed) = action {
            self.dialog = None;
            self.restore_focus(ctx);
            if confirmed {
                self.notify(match dialog {
                    Dialog::EndForAll => "Prototyp: Die Konferenz würde jetzt für alle beendet.".to_owned(),
                    Dialog::Remove(i) => format!("{} wurde entfernt (Prototyp).", self.people[i].name),
                });
            }
        }
    }

    fn toast(&mut self, ctx: &egui::Context) {
        let Some((text, since)) = self.toast.clone() else { return };
        let ttl = Duration::from_secs(8);
        if since.elapsed() >= ttl {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(ttl - since.elapsed());
        let bottom = 97.0 + 16.0;
        let mut close = false;
        egui::Area::new(Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -bottom))
            .order(egui::Order::Foreground)
            .role(Role::Status)
            .accessible_name("Hinweis")
            .show(ctx, |ui| {
                // Polite live region: Narrator/NVDA announce the text without moving focus.
                ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
                    node.set_live(egui::accesskit::Live::Polite);
                });
                Frame::new()
                    .fill(TOAST_BG)
                    .stroke(egui::Stroke::new(1.0, TOAST_BORDER))
                    .corner_radius(12.0)
                    .inner_margin(Margin { left: 14, right: 6, top: 6, bottom: 6 })
                    .show(ui, |ui| {
                        ui.set_max_width(600.0);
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
            self.toast = None;
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (mic, cam, next_path) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::ALT, Key::M),
                i.consume_key(Modifiers::ALT, Key::V),
                i.consume_key(Modifiers::NONE, Key::F2),
            )
        });
        if mic {
            self.toggle_mic();
        }
        if cam {
            self.toggle_cam();
        }
        if next_path {
            let mut p = self.path.next();
            if p == RenderPath::Gpu && self.gpu.is_none() {
                p = p.next();
            }
            self.pending_path = Some(p);
        }
        // Escape closes (in this order) the dialog (handled by egui::Modal), the large view,
        // the participant panel.
        if self.dialog.is_none() {
            if self.focus_tile.is_some() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.focus_tile = None;
            } else if self.participants_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.participants_open = false;
                self.restore_focus(ctx);
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Measurement

    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.cfg.screenshot.clone() else { return };
        ctx.request_repaint_after(Duration::from_millis(250));
        if !self.screenshot_requested && self.started.elapsed().as_secs_f32() >= self.cfg.screenshot_after {
            self.screenshot_requested = true;
            let done = self.screenshot_done.clone();
            let repaint = ctx.clone();
            ctx.request_screenshot(move |image| {
                let [w, h] = image.resolution();
                match crate::png::write_rgba(&path, w as u32, h as u32, image.as_raw()) {
                    Ok(()) => eprintln!("Bildschirmfoto: {} ({w}x{h})", path.display()),
                    Err(e) => eprintln!("Bildschirmfoto fehlgeschlagen: {e}"),
                }
                done.store(true, std::sync::atomic::Ordering::Relaxed);
                repaint.request_repaint();
            });
        }
        if self.screenshot_done.load(std::sync::atomic::Ordering::Relaxed) && self.bench.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn fix_window_size(&mut self, ctx: &egui::Context) {
        let Some([w, h]) = self.cfg.window_px else { return };
        if self.size_fixed || self.frame_no < 3 {
            return;
        }
        // Viewport sizes are in egui points, which include the zoom factor.
        let ppp = ctx.pixels_per_point();
        if let Some(inner) = ctx.input(|i| i.viewport().inner_rect) {
            let px = inner.size() * ppp;
            if (px.x - w as f32).abs() > 1.0 || (px.y - h as f32).abs() > 1.0 {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(w as f32, h as f32) / ppp));
            }
            self.size_fixed = true;
        }
    }

    fn bench_tick(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(mut b) = self.bench.take() else { return };
        if !b.done {
            ctx.request_repaint_after(Duration::from_millis(200));
            match b.since {
                None if self.started.elapsed().as_secs_f32() >= b.cfg.warmup_s => {
                    b.since = Some(Instant::now());
                    b.cpu0 = stats::process_sample();
                    b.sys0 = stats::system_times();
                    b.totals0 = self.hub.as_ref().map(VideoHub::totals).unwrap_or_default();
                    b.tex_alloc0 = gpu_allocations(frame);
                    b.last_sample = Instant::now();
                    self.stats.recording = true;
                }
                Some(since) => {
                    if b.last_sample.elapsed() >= Duration::from_secs(1) {
                        b.last_sample = Instant::now();
                        let s = stats::process_sample();
                        b.ws_mb.push(s.working_set as f32 / 1e6);
                        b.private_mb.push(s.private_bytes as f32 / 1e6);
                    }
                    if since.elapsed().as_secs_f32() >= b.cfg.seconds {
                        self.finish_bench(ctx, frame, &mut b, since);
                    }
                }
                None => {}
            }
        }
        self.bench = Some(b);
    }

    fn finish_bench(&mut self, ctx: &egui::Context, frame: &eframe::Frame, b: &mut BenchRun, since: Instant) {
        self.stats.recording = false;
        b.done = true;
        let duration = since.elapsed().as_secs_f64();
        let cpu1 = stats::process_sample();
        let (idle1, busy1) = stats::system_times();
        let (idle, busy) = ((idle1 - b.sys0.0).as_secs_f64(), (busy1 - b.sys0.1).as_secs_f64());
        let system_cpu_pct = if idle + busy > 0.0 { busy / (idle + busy) * 100.0 } else { 0.0 };
        let totals = self.hub.as_ref().map(VideoHub::totals).unwrap_or_default();
        let produced = totals.produced - b.totals0.produced;
        let per_frame = |ns: u64| if produced == 0 { 0.0 } else { ns as f64 / produced as f64 / 1e6 };
        let ppp = ctx.pixels_per_point();
        let size = ctx.content_rect().size() * ppp;
        let gpu = self.gpu.as_ref();
        let meta = ReportMeta {
            label: b.cfg.label.clone(),
            path: self.path.key().to_owned(),
            naive_upload: self.cfg.naive_cpu_upload,
            gpu_upload: if self.cfg.per_plane_upload { "write_texture je Ebene".into() } else { "gebündelt".into() },
            tiles: self.people.len(),
            shares: self.shares.iter().filter(|s| s.active).count(),
            fps: self.cfg.fps,
            zoom: self.cfg.zoom,
            pixels_per_point: ppp,
            window_px: [size.x.round() as u32, size.y.round() as u32],
            adapter: gpu.map_or_else(String::new, |g| g.adapter.clone()),
            backend: gpu.map_or_else(String::new, |g| g.backend.clone()),
            driver: gpu.map_or_else(String::new, |g| g.driver.clone()),
            target_format: gpu.map_or_else(String::new, |g| g.target_format.clone()),
            present: if self.cfg.vsync { "AutoVsync".into() } else { "AutoNoVsync".into() },
            logical_cpus: std::thread::available_parallelism().map_or(1, |n| n.get()),
            accesskit: self.cfg.force_accesskit,
            duration_s: duration,
            cpu_time_s: (cpu1.cpu_time - b.cpu0.cpu_time).as_secs_f64(),
            system_cpu_pct,
            working_set_mb: Summary::of(&b.ws_mb),
            private_mb: Summary::of(&b.private_mb),
            peak_working_set_mb: cpu1.peak_working_set as f64 / 1e6,
            produced,
            overwritten: totals.overwritten - b.totals0.overwritten,
            late: totals.late - b.totals0.late,
            gen_ms_per_frame: per_frame(totals.gen_ns - b.totals0.gen_ns),
            convert_ms_per_frame: per_frame(totals.convert_ns - b.totals0.convert_ns),
            texture_allocations: gpu_allocations(frame) - b.tex_alloc0,
        };
        let json = stats::report_json(&meta, &self.stats);
        if let Some(dir) = b.cfg.report.parent()
            && !dir.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(dir);
        }
        match std::fs::write(&b.cfg.report, &json) {
            Ok(()) => eprintln!("Bericht geschrieben: {}", b.cfg.report.display()),
            Err(e) => eprintln!("Bericht konnte nicht geschrieben werden: {e}"),
        }
        eprintln!("{json}");
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
}

fn gpu_allocations(frame: &eframe::Frame) -> u64 {
    frame
        .wgpu_render_state()
        .and_then(|rs| rs.renderer.read().callback_resources.get::<GpuVideo>().map(|v| v.texture_allocations))
        .unwrap_or(0)
}

impl eframe::App for SpikeApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let t0 = Instant::now();
        let ctx = ui.ctx().clone();
        let first_pass = ctx.current_pass_index() == 0;
        if first_pass {
            self.frame_no += 1;
            self.stats.begin(frame.info().cpu_usage);
            self.bench_tick(&ctx, frame);
            self.fix_window_size(&ctx);
            self.screenshot(&ctx);
        }
        if let Some(p) = self.pending_path.take() {
            self.apply_path(frame, p);
        }
        let (upload_ms, frames, bytes) = self.pull_frames(&ctx, frame);
        self.draws.clear();
        self.shortcuts(&ctx);

        egui::Panel::top("call-header")
            .exact_size(76.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(27, 0)))
            .show(ui, |ui| stable(ui, "header", |ui| self.header(ui)));
        egui::Panel::top("spike-bar")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(STATUS_BAR_BG)
                    .stroke(egui::Stroke::new(1.0, STATUS_BAR_BORDER))
                    .inner_margin(Margin::symmetric(25, 5)),
            )
            .show(ui, |ui| stable(ui, "spike-bar", |ui| self.spike_bar(ui)));
        egui::Panel::bottom("call-toolbar")
            .exact_size(97.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(TOOLBAR_BG).inner_margin(Margin { left: 27, right: 27, top: 13, bottom: 15 }))
            .show(ui, |ui| stable(ui, "toolbar", |ui| self.toolbar(ui)));
        if self.participants_open {
            egui::Panel::right("participants")
                .exact_size(285.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new().fill(PANEL_BG).inner_margin(Margin::symmetric(17, 19)))
                .show(ui, |ui| {
                    ui.scope_builder(
                        UiBuilder::new()
                            .scope_id(Id::unique("participants-panel"))
                            .accessibility_role(Role::Complementary)
                            .accessibility_label("Teilnehmer"),
                        |ui| self.participants_panel(ui),
                    )
                });
        }
        egui::CentralPanel::no_frame().show(ui, |ui| stable(ui, "stage", |ui| self.stage(ui)));
        self.dialog(&ctx);
        self.toast(&ctx);
        // After all widgets of this pass: in the first frame after a modal closed, egui still
        // treats the background as blocked and drops focus from widgets created there.
        if let Some((id, set_in)) = self.focus_next_frame
            && self.frame_no > set_in
        {
            ctx.memory_mut(|m| m.request_focus(id));
            self.focus_next_frame = None;
        }

        self.write_gpu_params(frame);
        if first_pass {
            self.stats.record_work(t0.elapsed().as_secs_f32() * 1000.0, upload_ms, frames, bytes);
        }
        if let Some(fps) = self.cfg.max_ui_fps
            && self.path != RenderPath::Off
        {
            ctx.request_repaint_after(Duration::from_secs_f32(1.0 / fps.max(1.0)));
        }
        // Clock in the header.
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
}

// ---------------------------------------------------------------------------------------------
// Widgets and helpers

/// Runs `add` in a child `Ui` with an explicit, globally unique scope id.
///
/// egui derives automatic widget ids (and thus AccessKit node ids) from a per-`Ui` counter, so
/// they change whenever something earlier in the parent adds or removes a widget. Explicit
/// scopes keep the ids of buttons, panels and tiles stable across frames, which keyboard focus
/// restoration and screen readers rely on.
fn stable<R>(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope_builder(UiBuilder::new().scope_id(Id::unique(("scope", name))), add).inner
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
fn contain(rect: Rect, aspect: f32) -> Rect {
    let (w, h) = (rect.width(), rect.height());
    if w / h > aspect {
        Rect::from_center_size(rect.center(), vec2(h * aspect, h))
    } else {
        Rect::from_center_size(rect.center(), vec2(w, w / aspect))
    }
}

fn initial(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// German number formatting with decimal comma.
fn de(v: f32, decimals: usize) -> String {
    format!("{v:.decimals$}").replace('.', ",")
}

fn elided(p: &egui::Painter, text: &str, size: f32, color: Color32, max_w: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font(size), color);
    job.wrap = egui::text::TextWrapping {
        max_width: max_w.max(10.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    p.layout_job(job)
}

fn focus_ring(painter: &egui::Painter, resp: &Response, rect: Rect, radius: f32) {
    if resp.has_focus() {
        painter.rect_stroke(rect, radius, focus_stroke(), StrokeKind::Outside);
    }
}

/// Adds a button and draws a visible keyboard focus ring: egui shows focus through the
/// button's stroke, which an explicit `.stroke(..)` / `.frame(false)` overrides.
fn button(ui: &mut Ui, button: egui::Button<'_>, radius: f32) -> Response {
    let resp = ui.add(button);
    focus_ring(ui.painter(), &resp, resp.rect.expand(1.0), radius);
    resp
}

/// Toolbar button as in the web client: icon box with caption below.
fn toolbar_button(
    ui: &mut Ui,
    icon: Icon,
    caption: &str,
    a11y: &str,
    state: ToolState,
    badge: Option<&str>,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(65.0, 64.0), sense);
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
    resp
}

/// Icon-only button; the accessible name is mandatory.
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
        // 30 tiles below a share (1872x470): 8 columns x 4 rows.
        assert_eq!(grid_columns(30, 1872.0, 470.0, 10.0), 8);
        // Without shares the gallery is taller: 6 columns x 5 rows.
        assert_eq!(grid_columns(30, 1872.0, 830.0, 10.0), 6);
        assert_eq!(grid_columns(1, 800.0, 600.0, 10.0), 1);
    }

    #[test]
    fn contain_keeps_aspect() {
        let r = contain(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 100.0)), 16.0 / 9.0);
        assert!((r.width() / r.height() - 16.0 / 9.0).abs() < 1e-3);
        assert_eq!(r.height(), 100.0);
    }
}

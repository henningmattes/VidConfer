//! Screen sharing in the interface: the toolbar button ("Bildschirm teilen" / "Weiteres
//! Fenster" like App.vue), the picker for monitors and windows, the shared stage with own
//! and received shares shown large (`object-fit: contain`) above the camera strip, switching
//! between several shares, and the "Freigabe beenden" control on own shares.

use super::*;
use vidconfer_core::screen::{self, MAX_SHARES, ShareSource, SourceKind};

/// One share on the stage, own or received.
#[derive(Clone)]
pub(super) struct StageShare {
    /// Stable while the share lives (the video slot's address).
    pub key: usize,
    /// "Bildschirm 1 · Anna", own shares "… · Du".
    pub label: String,
    pub video: Arc<VideoSlot>,
    /// Stream id of an own share.
    pub own: Option<String>,
}

#[derive(Default)]
pub(super) struct ShareUi {
    /// Picker entries, read when the picker opens.
    sources: Vec<ShareSource>,
    choice: Option<usize>,
    /// The share shown large when there are several (by key); `None`: the first.
    selected: Option<usize>,
    side_by_side: bool,
    /// Shares seen in the previous frame.
    known: Vec<usize>,
}

impl VidConferApp {
    /// Own shares first (like App.vue's `screens`), then those of the others.
    pub(super) fn stage_shares(&self, peers: &[PeerView]) -> Vec<StageShare> {
        let own = self.engine.media().local_shares().into_iter().map(|s| StageShare {
            key: Arc::as_ptr(&s.preview) as usize,
            label: format!("{} · Du", s.label),
            video: s.preview,
            own: Some(s.id),
        });
        let remote = peers.iter().flat_map(|p| p.screens.iter()).map(|s| StageShare {
            key: Arc::as_ptr(&s.video) as usize,
            label: s.label.clone(),
            video: s.video.clone(),
            own: None,
        });
        own.chain(remote).collect()
    }

    /// The toolbar button. Disabled until admitted and while two shares run.
    pub(super) fn share_button(&mut self, ui: &mut Ui, authenticated: bool) {
        let count = self.engine.media().local_shares().len();
        let (caption, a11y) =
            if count == 0 { ("Bildschirm teilen", "Bildschirm freigeben") } else { ("Weiteres Fenster", "Weiteres Fenster freigeben") };
        let enabled = authenticated && count < MAX_SHARES;
        let state = if count > 0 { ToolState::Active } else { ToolState::Normal };
        if toolbar_button(ui, "tool-share", Icon::Screen, caption, a11y, state, None, enabled).clicked() {
            self.open_share_picker();
        }
    }

    pub(super) fn open_share_picker(&mut self) {
        let mut sources = screen::list_sources();
        if self.engine.media().synthetic() {
            sources.push(screen::synthetic_source());
        }
        self.share_ui.sources = sources;
        self.share_ui.choice = None;
        self.dialog = Some(Dialog::Share);
        self.dialog_just_opened = true;
    }

    pub(super) fn start_share(&mut self, source: &ShareSource) {
        if let Err(error) = self.engine.media().start_share(source) {
            self.notify(error);
        }
    }

    /// Starts the share named by `VIDCONFER_SHARE` (`monitor:N`, `window:TITLE`,
    /// `synthetic`) once admitted, and turns ended shares into notices.
    pub(super) fn share_diagnostics(&mut self, authenticated: bool) {
        if let Some(notice) = self.engine.media().take_share_notice() {
            self.notify(notice);
        }
        if !authenticated {
            return;
        }
        let Some(spec) = self.auto_share.take() else { return };
        let source = if spec == "synthetic" {
            Some(screen::synthetic_source())
        } else if let Some(n) = spec.strip_prefix("monitor:") {
            n.parse::<usize>().ok().and_then(|i| screen::list_monitors().into_iter().nth(i))
        } else if let Some(title) = spec.strip_prefix("window:") {
            screen::find_window(title)
        } else {
            None
        };
        match source {
            Some(source) => self.start_share(&source),
            None => self.notify(format!("Freigabequelle „{spec}“ nicht gefunden.")),
        }
    }

    /// The picker's body. Returns true when the dialog should close.
    pub(super) fn share_dialog(&mut self, ui: &mut Ui, just_opened: bool) -> bool {
        let mut close = false;
        ui.label(
            RichText::new("Wähle einen Bildschirm oder ein Fenster. Die anderen sehen es, bis du die Freigabe beendest. Ton wird nicht übertragen.")
                .size(12.0)
                .color(DIALOG_TEXT),
        );
        ui.add_space(10.0);
        let sources = self.share_ui.sources.clone();
        let mut first: Option<Response> = None;
        let mut chosen_now = None;
        let mut section = |ui: &mut Ui, title: &str, kinds: &[SourceKind], first: &mut Option<Response>| {
            let entries: Vec<(usize, &ShareSource)> = sources.iter().enumerate().filter(|(_, s)| kinds.contains(&s.kind)).collect();
            ui.label(RichText::new(title).size(11.0).strong().color(DIALOG_TITLE));
            if entries.is_empty() {
                ui.label(RichText::new("Keine gefunden.").size(11.0).color(DIALOG_TEXT));
            }
            for (i, source) in entries {
                let selected = self.share_ui.choice == Some(i);
                let resp = source_row(ui, source, selected);
                if first.is_none() {
                    *first = Some(resp.clone());
                }
                if resp.clicked() {
                    self.share_ui.choice = Some(i);
                }
                if resp.double_clicked() {
                    chosen_now = Some(i);
                }
            }
        };
        section(ui, "Bildschirme", &[SourceKind::Monitor, SourceKind::Synthetic], &mut first);
        ui.add_space(8.0);
        egui::ScrollArea::vertical().id_salt("share-windows").max_height(250.0).auto_shrink([false, true]).show(ui, |ui| {
            section(ui, "Fenster", &[SourceKind::Window], &mut first);
        });
        if just_opened {
            if let Some(first) = &first {
                first.request_focus();
            }
        }
        ui.add_space(16.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let ready = self.share_ui.choice.is_some();
            let share = egui::Button::new(RichText::new("Freigeben").size(13.0).color(PRIMARY_TEXT))
                .fill(Color32::TRANSPARENT)
                .stroke(egui::Stroke::new(1.0, PRIMARY_BORDER))
                .corner_radius(22.0)
                .min_size(vec2(110.0, 44.0));
            let slot = ui.painter().add(egui::Shape::Noop);
            let resp = ui.add_enabled(ready, share);
            theme::paint_gradient_button(ui.painter(), slot, &resp);
            if resp.clicked() {
                chosen_now = self.share_ui.choice;
            }
            if dialog_button(ui, "Abbrechen", false).clicked() {
                close = true;
            }
        });
        if let Some(i) = chosen_now {
            if let Some(source) = self.share_ui.sources.get(i).cloned() {
                self.start_share(&source);
            }
            close = true;
        }
        close
    }

    /// The shared stage above the camera gallery: header (count, switching, "Großansicht
    /// schließen") and the selected share(s) next to a focused participant. Returns the top
    /// of the gallery strip.
    pub(super) fn shared_stage(&mut self, ui: &mut Ui, inner: Rect, shares: &[StageShare], focused: Option<&PeerView>) -> f32 {
        let ratio = if shares.is_empty() { 0.6 } else { 0.7 };
        let top = Rect::from_min_size(inner.min, vec2(inner.width(), (inner.height() * ratio).round()));
        let header = Rect::from_min_size(top.min, vec2(top.width(), 24.0));
        let title = match shares.len() {
            0 => "Großansicht".to_owned(),
            1 => "1 Freigabe".to_owned(),
            n => format!("{n} Freigaben"),
        };
        let icon = if shares.is_empty() { Icon::Video } else { Icon::Screen };
        icons::paint(ui.painter(), Rect::from_min_size(pos2(header.left(), header.center().y - 8.0), vec2(16.0, 16.0)), icon, SHARED_HEADER);
        let title_g = ui.painter().layout_no_wrap(title, font(11.0), SHARED_HEADER);
        let mut x = header.left() + 23.0 + title_g.size().x + 16.0;
        ui.painter().galley(pos2(header.left() + 23.0, header.center().y - title_g.size().y / 2.0), title_g, SHARED_HEADER);
        // Several shares: one large at a time (a new share comes to the front), or all side
        // by side.
        if let Some(new) = shares.iter().find(|s| !self.share_ui.known.contains(&s.key)) {
            self.share_ui.selected = Some(new.key);
            self.share_ui.side_by_side = false;
        }
        self.share_ui.known = shares.iter().map(|s| s.key).collect();
        if self.share_ui.selected.is_none_or(|k| !shares.iter().any(|s| s.key == k)) {
            self.share_ui.selected = shares.first().map(|s| s.key);
        }
        if shares.len() > 1 {
            let right_limit = header.right() - if focused.is_some() { 170.0 } else { 0.0 };
            let mut chips: Vec<(String, String, bool, Option<usize>)> = shares
                .iter()
                .map(|s| {
                    let on = !self.share_ui.side_by_side && self.share_ui.selected == Some(s.key);
                    (s.label.clone(), format!("Freigabe groß zeigen: {}", s.label), on, Some(s.key))
                })
                .collect();
            chips.push(("Nebeneinander".into(), "Alle Freigaben nebeneinander zeigen".into(), self.share_ui.side_by_side, None));
            for (k, (text, a11y, on, key)) in chips.into_iter().enumerate() {
                let g = elided(ui.painter(), &text, 10.0, if on { TOOLBAR_ACTIVE_FG } else { SHARED_HEADER }, 180.0);
                let w = g.size().x + 20.0;
                if x + w > right_limit {
                    break;
                }
                let r = Rect::from_min_size(pos2(x, header.top()), vec2(w, header.height()));
                let resp = ui.interact(r, Id::unique(("share-chip", k)), Sense::click());
                resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &a11y));
                let fill = if on { TOOLBAR_ACTIVE_BG } else if resp.hovered() { TOOLBAR_HOVER_BG } else { BADGE_BG };
                theme::pill(ui.painter(), r, fill, if on { theme::ACCENT_SOFT_BORDER } else { theme::GLASS_BORDER });
                ui.painter().galley(pos2(r.left() + 10.0, r.center().y - g.size().y / 2.0), g, SHARED_HEADER);
                focus_ring(ui.painter(), &resp, r, 12.0);
                if resp.clicked() {
                    match key {
                        Some(key) => {
                            self.share_ui.selected = Some(key);
                            self.share_ui.side_by_side = false;
                        }
                        None => self.share_ui.side_by_side = true,
                    }
                }
                x += w + 8.0;
            }
        }
        if focused.is_some() {
            let r = Rect::from_min_size(pos2(header.right() - 160.0, header.top()), vec2(160.0, header.height()));
            let b = egui::Button::new(RichText::new("Großansicht schließen").size(10.0).color(SHARED_HEADER)).frame(false);
            let resp = ui.put(r, b);
            focus_ring(ui.painter(), &resp, resp.rect, 4.0);
            if resp.clicked() {
                self.focus_peer = None;
            }
        }
        let shown: Vec<&StageShare> = if self.share_ui.side_by_side || shares.len() <= 1 {
            shares.iter().collect()
        } else {
            shares.iter().filter(|s| Some(s.key) == self.share_ui.selected).collect()
        };
        let grid = Rect::from_min_max(pos2(top.left(), header.bottom() + 8.0), top.max);
        let items = shown.len() + usize::from(focused.is_some());
        let gap = 10.0;
        let w = (grid.width() - gap * (items as f32 - 1.0)) / items as f32;
        for (k, share) in shown.iter().enumerate() {
            let r = Rect::from_min_size(pos2(grid.left() + k as f32 * (w + gap), grid.top()), vec2(w, grid.height()));
            self.share_tile(ui, r, share);
        }
        if let Some(peer) = focused {
            let r = Rect::from_min_size(pos2(grid.left() + shown.len() as f32 * (w + gap), grid.top()), vec2(w, grid.height()));
            self.peer_tile(ui, r, peer, false, true);
        }
        top.max.y + 12.0
    }

    pub(super) fn share_tile(&mut self, ui: &mut Ui, rect: Rect, share: &StageShare) {
        let resp = ui.interact(rect, Id::unique(("screen", share.key)), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("Bildschirmfreigabe: {}", share.label)));
        theme::shadow(ui.painter(), rect, 20.0, 8, 18, 90);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 20.0, SCREEN_BG);
        if !self.paint_video(&p, &share.video, rect, 20.0, false) {
            let text = if share.own.is_some() { "Freigabe startet …" } else { "Freigabe wird geladen …" };
            p.text(rect.center(), Align2::CENTER_CENTER, text, font(10.0), MUTED);
        }
        let stop_w = if share.own.is_some() { 130.0 } else { 0.0 };
        let pad = vec2(11.0, 4.0);
        let g = elided(&p, &share.label, 11.0, NAME_TEXT, rect.width() - 40.0 - stop_w);
        let name_rect = Rect::from_min_size(pos2(rect.left() + 10.0, rect.bottom() - 24.0 - g.size().y / 2.0 - pad.y), g.size() + 2.0 * pad);
        theme::pill(&p, name_rect, name_bg(), self_border());
        p.galley(name_rect.min + pad, g, NAME_TEXT);
        p.rect_stroke(rect, 20.0, egui::Stroke::new(1.0, tile_border()), StrokeKind::Inside);
        if let Some(id) = &share.own {
            let r = Rect::from_min_size(pos2(rect.right() - 10.0 - 124.0, rect.bottom() - 10.0 - 28.0), vec2(124.0, 28.0));
            let resp = ui.interact(r, Id::unique(("share-stop", share.key)), Sense::click());
            let label = share.label.trim_end_matches(" · Du");
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("Freigabe beenden: {label}")));
            theme::pill(&p, r, if resp.hovered() { LEAVE_HOVER } else { stop_bg() }, stop_border());
            p.text(r.center(), Align2::CENTER_CENTER, "Freigabe beenden", font(11.0), Color32::WHITE);
            focus_ring(&p, &resp, r, 15.0);
            if resp.clicked() {
                self.engine.media().stop_share(id);
            }
        }
    }
}

/// A picker entry: icon, label and detail; selectable like a radio button.
fn source_row(ui: &mut Ui, source: &ShareSource, selected: bool) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 40.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, format!("{}, {}", source.label, source.detail)));
    let p = ui.painter();
    let fill = if selected {
        theme::ACCENT_SOFT
    } else if resp.hovered() {
        GLASS_HOVER
    } else {
        theme::GLASS
    };
    p.rect(rect, 12.0, fill, egui::Stroke::new(1.0, if selected { theme::ACCENT_SOFT_BORDER } else { LINE }), StrokeKind::Inside);
    let icon_center = pos2(rect.left() + 22.0, rect.center().y);
    if source.kind == SourceKind::Window {
        // A small window: frame and title bar.
        let r = Rect::from_center_size(icon_center, vec2(17.0, 14.0));
        let stroke = egui::Stroke::new(1.5, DIALOG_TITLE);
        p.rect_stroke(r, 2.0, stroke, StrokeKind::Inside);
        p.hline(r.x_range(), r.top() + 4.5, stroke);
    } else {
        icons::paint(p, Rect::from_center_size(icon_center, vec2(18.0, 18.0)), Icon::Screen, DIALOG_TITLE);
    }
    let detail = p.layout_no_wrap(source.detail.clone(), font(10.0), DIALOG_TEXT);
    let label = elided(p, &source.label, 12.0, DIALOG_TITLE, width - 60.0 - detail.size().x - 20.0);
    p.galley(pos2(rect.left() + 42.0, rect.center().y - label.size().y / 2.0), label, DIALOG_TITLE);
    p.galley(pos2(rect.right() - 12.0 - detail.size().x, rect.center().y - detail.size().y / 2.0), detail, DIALOG_TEXT);
    if resp.has_focus() {
        p.rect_stroke(rect, 12.0, focus_stroke(), StrokeKind::Outside);
    }
    resp
}

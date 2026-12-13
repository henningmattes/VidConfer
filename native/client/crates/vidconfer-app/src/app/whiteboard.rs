//! The shared whiteboard in the interface, modelled on apps/web/src/components/Whiteboard.vue
//! and its place in App.vue: the toolbar button ("Whiteboard", "neu" for new drawings, off
//! when the host switched it off), the board on the shared stage above the camera strip
//! (next to shares, spanning two columns then), tools (pen, eraser, five colours, two widths,
//! undo, PNG export, "Alles löschen" for the host) and the hints of the web app.
//!
//! The board is a white 16:9 surface; pointer positions become board units 0…10 000 on both
//! axes (`boardPoint`), so strokes line up on every client whatever its window size. The
//! strokes come from the core's [`WhiteboardView`]; drawing goes to the core as commands.

use super::*;
use vidconfer_core::protocol::WhiteboardMode;
use vidconfer_core::protocol::whiteboard::{WHITEBOARD_ASPECT, WHITEBOARD_COLORS, WHITEBOARD_SCALE, WHITEBOARD_WIDTHS};
use vidconfer_core::whiteboard::{Stroke, WhiteboardView};

const PANEL: Color32 = Color32::from_rgb(0x1b, 0x30, 0x25);
const PANEL_BORDER: Color32 = Color32::from_rgba_premultiplied(0x0f, 0x10, 0x0d, 0x17);
const HINT: Color32 = Color32::from_rgb(0xa9, 0xbf, 0x98);
const TOOL_BG: Color32 = Color32::from_rgb(0x21, 0x3a, 0x2c);
const TOOL_HOVER: Color32 = Color32::from_rgb(0x2b, 0x46, 0x33);
const TOOL_FG: Color32 = Color32::from_rgb(0xd3, 0xdf, 0xc7);
const TOOL_BORDER: Color32 = Color32::from_rgba_premultiplied(0x23, 0x29, 0x1f, 0x40);
const TOOL_ON_BG: Color32 = Color32::from_rgb(0xb8, 0xd6, 0x8f);
const TOOL_ON_FG: Color32 = Color32::from_rgb(0x1c, 0x2f, 0x17);
const CLEAR_FG: Color32 = Color32::from_rgb(0xf2, 0xce, 0xc1);
const CLEAR_BORDER: Color32 = Color32::from_rgba_premultiplied(0x4d, 0x33, 0x2e, 0x66);
const SWATCH_RING: Color32 = Color32::from_rgb(0x7f, 0xa3, 0x5a);
const SWATCH_ON: Color32 = Color32::from_rgb(0xf2, 0xf8, 0xea);
const SWATCH_OFF: Color32 = Color32::from_rgba_premultiplied(0x3a, 0x3b, 0x38, 0x40);

pub(super) const OFF_TEXT: &str = "Der Gastgeber hat das Whiteboard ausgeschaltet.";
const HELP_TEXT: &str = "Die Zeichenfläche lässt sich mit Maus, Stift oder Finger bedienen; ihr Inhalt ist nur als Bild verfügbar. Striche gehen verschlüsselt direkt an die verbundenen Teilnehmer und werden nicht gespeichert. Strg+Z entfernt deinen letzten Strich, Escape schließt das Whiteboard.";

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tool {
    #[default]
    Pen,
    Eraser,
}

/// The whiteboard opens and closes on this device only; its content is shared.
#[derive(Default)]
pub(super) struct WhiteboardUi {
    pub open: bool,
    /// The core's activity counter when the board was last seen ("neu" on the button).
    seen: u64,
    tool: Tool,
    color: u8,
    width: u8,
    /// The primary pointer went down on the board and has not been released.
    drawing: bool,
    focus_on_open: bool,
    /// Diagnostics (`VIDCONFER_DRAW`): when to draw.
    auto_draw_at: Option<Instant>,
    /// Drawing commands sent from the board (tests only).
    #[cfg(test)]
    log: Vec<Command>,
}

fn rgb(index: u8) -> Color32 {
    let value = WHITEBOARD_COLORS[index as usize].0;
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

impl VidConferApp {
    fn board_view(&self) -> WhiteboardView {
        self.engine.view().whiteboard.clone()
    }

    /// The toolbar button. Disabled until admitted; under "Aus" guests are told instead.
    pub(super) fn whiteboard_button(&mut self, ui: &mut Ui, authenticated: bool) {
        let view = self.board_view();
        let off = view.mode == WhiteboardMode::Off && !view.host;
        let unseen = !self.whiteboard_ui.open && view.activity > self.whiteboard_ui.seen;
        let a11y = if off {
            "Whiteboard, vom Gastgeber ausgeschaltet"
        } else if unseen {
            "Whiteboard, neue Zeichnungen"
        } else if self.whiteboard_ui.open {
            "Whiteboard schließen"
        } else {
            "Whiteboard öffnen"
        };
        let state = if self.whiteboard_ui.open {
            ToolState::Active
        } else if off {
            ToolState::Off
        } else {
            ToolState::Normal
        };
        let badge = unseen.then_some("neu");
        if toolbar_button(ui, "tool-whiteboard", Icon::Whiteboard, "Whiteboard", a11y, state, badge, authenticated).clicked() {
            self.toggle_whiteboard();
        }
    }

    pub(super) fn toggle_whiteboard(&mut self) {
        if self.whiteboard_ui.open {
            self.close_whiteboard();
            return;
        }
        let view = self.board_view();
        if view.mode == WhiteboardMode::Off && !view.host {
            self.notify(OFF_TEXT);
            return;
        }
        self.whiteboard_ui.open = true;
        self.whiteboard_ui.seen = view.activity;
        self.whiteboard_ui.focus_on_open = true;
    }

    fn close_whiteboard(&mut self) {
        if self.whiteboard_ui.drawing {
            self.engine.command(Command::WhiteboardEnd);
        }
        self.whiteboard_ui.open = false;
        self.whiteboard_ui.drawing = false;
    }

    /// Every frame: the board closes when the host switches it off, an open board counts as
    /// seen, and the core's announcements reach screen readers. Ctrl+Z undoes.
    pub(super) fn whiteboard_frame(&mut self, ctx: &egui::Context, in_call: bool) {
        if !in_call {
            if self.whiteboard_ui.open {
                self.close_whiteboard();
            }
            return;
        }
        let view = self.board_view();
        if self.whiteboard_ui.open {
            self.whiteboard_ui.seen = view.activity;
            if view.mode == WhiteboardMode::Off && !view.host {
                self.close_whiteboard();
            }
        } else if view.activity < self.whiteboard_ui.seen {
            self.whiteboard_ui.seen = view.activity;
        }
        if self.whiteboard_ui.open
            && self.dialog.is_none()
            && !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z))
        {
            self.board_command(Command::WhiteboardUndo);
        }
        if !view.announcement.is_empty() {
            let text = view.announcement.trim_end_matches('\u{a0}').to_owned();
            egui::Area::new(Id::unique("whiteboard-live"))
                .fixed_pos(pos2(-10_000.0, -10_000.0))
                .order(egui::Order::Background)
                .show(ctx, |ui| {
                    ui.scope_builder(
                        UiBuilder::new().accessibility_role(Role::Status).accessibility_label(view.announcement.clone()),
                        |ui| {
                            ui.ctx().accesskit_node_builder(ui.unique_id(), |node| node.set_live(egui::accesskit::Live::Polite));
                            ui.label(RichText::new(text).size(1.0).color(Color32::TRANSPARENT));
                        },
                    );
                });
        }
    }

    /// The shared stage with the whiteboard: header, the board (two columns wide next to
    /// shares or a focused participant), then shares and the focused participant. Returns the
    /// top of the gallery strip.
    pub(super) fn whiteboard_stage(&mut self, ui: &mut Ui, inner: Rect, shares: &[share::StageShare], focused: Option<&PeerView>) -> f32 {
        let top = Rect::from_min_size(inner.min, vec2(inner.width(), (inner.height() * 0.62).round()));
        let header = Rect::from_min_size(top.min, vec2(top.width(), 24.0));
        let mut title = "Whiteboard".to_owned();
        match shares.len() {
            0 if focused.is_some() => title.push_str(" · Großansicht"),
            0 => {}
            1 => title.push_str(" · 1 Freigabe"),
            n => title.push_str(&format!(" · {n} Freigaben")),
        }
        icons::paint(ui.painter(), Rect::from_min_size(pos2(header.left(), header.center().y - 8.0), vec2(16.0, 16.0)), Icon::Whiteboard, SHARED_HEADER);
        ui.painter().text(pos2(header.left() + 23.0, header.center().y), Align2::LEFT_CENTER, title, font(11.0), SHARED_HEADER);
        if focused.is_some() {
            let r = Rect::from_min_size(pos2(header.right() - 160.0, header.top()), vec2(160.0, header.height()));
            let b = egui::Button::new(RichText::new("Großansicht schließen").size(10.0).color(SHARED_HEADER)).frame(false);
            let resp = ui.put(r, b);
            focus_ring(ui.painter(), &resp, resp.rect, 4.0);
            if resp.clicked() {
                self.focus_peer = None;
            }
        }
        let grid = Rect::from_min_max(pos2(top.left(), header.bottom() + 8.0), top.max);
        let others = shares.len() + usize::from(focused.is_some());
        let gap = 10.0;
        let units = if others == 0 { 1.0 } else { 2.0 + others as f32 };
        let unit = (grid.width() - gap * (if others == 0 { 0.0 } else { others as f32 })) / units;
        let board_w = if others == 0 { grid.width() } else { 2.0 * unit };
        self.whiteboard_panel(ui, Rect::from_min_size(grid.min, vec2(board_w, grid.height())));
        let mut x = grid.left() + board_w + gap;
        for share in shares {
            self.share_tile(ui, Rect::from_min_size(pos2(x, grid.top()), vec2(unit, grid.height())), share);
            x += unit + gap;
        }
        if let Some(peer) = focused {
            self.peer_tile(ui, Rect::from_min_size(pos2(x, grid.top()), vec2(unit, grid.height())), peer, false, true);
        }
        top.max.y + 12.0
    }

    fn whiteboard_hint(&self, view: &WhiteboardView) -> &'static str {
        if view.mode == WhiteboardMode::Off {
            if view.host {
                "Das Whiteboard ist ausgeschaltet. Niemand kann zeichnen; Gäste können es nicht öffnen."
            } else {
                OFF_TEXT
            }
        } else if view.mode == WhiteboardMode::Host && !view.host {
            "Nur der Gastgeber kann gerade zeichnen. Du siehst zu."
        } else if view.full {
            "Das Whiteboard ist voll. Entferne eigene Striche, oder der Gastgeber löscht alles."
        } else if view.loading {
            "Das aktuelle Whiteboard wird von den anderen geladen …"
        } else if self.whiteboard_ui.tool == Tool::Eraser {
            "Radierer: Tippe oder fahre über einen deiner Striche, um ihn zu entfernen."
        } else {
            "Zeichne mit Maus, Stift oder Finger. Alle Verbundenen sehen es direkt."
        }
    }

    /// The whiteboard panel (Whiteboard.vue): head, tools, the white board.
    fn whiteboard_panel(&mut self, ui: &mut Ui, rect: Rect) {
        let view = self.board_view();
        let can_draw = view.may_draw;
        ui.scope_builder(
            UiBuilder::new().id_salt("whiteboard").max_rect(rect).accessibility_role(Role::Region).accessibility_label("Whiteboard"),
            |ui| {
                let p = ui.painter().clone();
                p.rect(rect, 13.0, PANEL, egui::Stroke::new(1.0, PANEL_BORDER), StrokeKind::Inside);
                let inner = Rect::from_min_max(rect.min + vec2(10.0, 8.0), rect.max - vec2(10.0, 10.0));
                // Head: title, hint, close.
                let head = Rect::from_min_size(inner.min, vec2(inner.width(), 28.0));
                let cy = head.center().y;
                icons::paint(&p, Rect::from_center_size(pos2(head.left() + 8.0, cy), vec2(15.0, 15.0)), Icon::Whiteboard, TEXT);
                let title = p.layout_no_wrap("Whiteboard".into(), font(12.0), TEXT);
                let title_w = title.size().x;
                p.galley(pos2(head.left() + 22.0, cy - title.size().y / 2.0), title, TEXT);
                let close = Rect::from_center_size(pos2(head.right() - 14.0, cy), vec2(28.0, 28.0));
                let hint = self.whiteboard_hint(&view);
                let hint_left = head.left() + 22.0 + title_w + 10.0;
                let hint_g = elided(&p, hint, 10.0, HINT, close.left() - 8.0 - hint_left);
                p.galley(pos2(hint_left, cy - hint_g.size().y / 2.0), hint_g, HINT);
                let hint_rect = Rect::from_min_max(pos2(hint_left, head.top()), pos2(close.left() - 8.0, head.bottom()));
                let hint_resp = ui.interact(hint_rect, Id::unique("whiteboard-hint"), Sense::hover());
                hint_resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, hint));
                hint_resp.on_hover_text(hint);
                let resp = ui.interact(close, Id::unique("whiteboard-close"), Sense::click());
                if icon_button(ui, close, resp, Icon::Close, "Whiteboard schließen", TOOL_FG).clicked() {
                    self.close_whiteboard();
                }
                // Tools.
                let tools_top = head.bottom() + 6.0;
                let bottom = self.whiteboard_tools(ui, Rect::from_min_max(pos2(inner.left(), tools_top), inner.max), &view);
                // The board.
                let surface = Rect::from_min_max(pos2(inner.left(), bottom + 8.0), inner.max);
                if surface.height() > 20.0 {
                    self.board_surface(ui, surface, &view, can_draw);
                }
            },
        );
    }

    /// The tool row(s), wrapping like the web's flexbox. Returns their bottom.
    fn whiteboard_tools(&mut self, ui: &mut Ui, area: Rect, view: &WhiteboardView) -> f32 {
        let can_draw = view.may_draw;
        let p = ui.painter().clone();
        let row_h = 30.0;
        let mut x = area.left();
        let mut y = area.top();
        let mut place = |w: f32, group_start: bool| -> Rect {
            let gap = if x == area.left() { 0.0 } else if group_start { 12.0 } else { 4.0 };
            if x + gap + w > area.right() && x > area.left() {
                x = area.left();
                y += row_h + 6.0;
                let r = Rect::from_min_size(pos2(x, y), vec2(w, row_h));
                x += w;
                return r;
            }
            let r = Rect::from_min_size(pos2(x + gap, y), vec2(w, row_h));
            x += gap + w;
            r
        };
        let measure = |text: &str, icon: bool| p.layout_no_wrap(text.into(), font(10.0), TOOL_FG).size().x + 18.0 + if icon { 20.0 } else { 0.0 };
        let mut focus_target: Option<Response> = None;
        // Werkzeug.
        let tools = [(Tool::Pen, Icon::Pen, "Stift", "Stift"), (Tool::Eraser, Icon::Eraser, "Radierer", "Radierer: entfernt eigene Striche")];
        for (k, (tool, icon, text, a11y)) in tools.into_iter().enumerate() {
            let r = place(measure(text, true), k == 0);
            let on = self.whiteboard_ui.tool == tool;
            let resp = tool_button(ui, r, ("wb-tool", k), Some(icon), text, a11y, Some(on), can_draw, false);
            if resp.clicked() {
                self.whiteboard_ui.tool = tool;
            }
            if k == 0 {
                focus_target = Some(resp);
            }
        }
        // Farbe.
        for (index, (_, name)) in WHITEBOARD_COLORS.iter().enumerate() {
            let r = place(22.0, index == 0);
            let r = Rect::from_center_size(r.center(), vec2(22.0, 22.0));
            let resp = ui.interact(r, Id::unique(("wb-color", index)), if can_draw { Sense::click() } else { Sense::hover() });
            let on = self.whiteboard_ui.color as usize == index;
            resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, can_draw, on, format!("Farbe {name}")));
            let fade = if can_draw { 1.0 } else { 0.45 };
            if on {
                p.circle_stroke(r.center(), 13.0, egui::Stroke::new(2.0, SWATCH_RING.gamma_multiply(fade)));
            }
            p.circle_filled(r.center(), 11.0, rgb(index as u8).gamma_multiply(fade));
            p.circle_stroke(r.center(), 10.0, egui::Stroke::new(2.0, if on { SWATCH_ON } else { SWATCH_OFF }.gamma_multiply(fade)));
            if resp.has_focus() {
                p.circle_stroke(r.center(), 15.0, focus_stroke());
            }
            if resp.clicked() {
                self.whiteboard_ui.color = index as u8;
                self.whiteboard_ui.tool = Tool::Pen;
            }
            resp.on_hover_text(*name);
        }
        // Strichstärke.
        for (index, (_, name)) in WHITEBOARD_WIDTHS.iter().enumerate() {
            let r = place(measure(name, false), index == 0);
            let on = self.whiteboard_ui.width as usize == index;
            let a11y = format!("Strichstärke {name}");
            if tool_button(ui, r, ("wb-width", index), None, name, &a11y, Some(on), can_draw, false).clicked() {
                self.whiteboard_ui.width = index as u8;
                self.whiteboard_ui.tool = Tool::Pen;
            }
        }
        // Aktionen.
        let r = place(measure("Rückgängig", true), true);
        if tool_button(ui, r, "wb-undo", Some(Icon::Undo), "Rückgängig", "Deinen letzten Strich entfernen (Strg+Z)", None, can_draw && view.own > 0, false)
            .clicked()
        {
            self.engine.command(Command::WhiteboardUndo);
        }
        let r = place(measure("Als PNG exportieren", true), false);
        let export = tool_button(ui, r, "wb-export", Some(Icon::Download), "Als PNG exportieren", "Als PNG exportieren", None, true, false);
        if export.clicked() {
            self.export_whiteboard(&view);
        }

        if view.host {
            let r = place(measure("Alles löschen", true), false);
            if tool_button(ui, r, "wb-clear", Some(Icon::Trash), "Alles löschen", "Whiteboard für alle löschen", None, true, true).clicked() {
                self.open_dialog(Dialog::ClearBoard);
            }
        }
        if std::mem::take(&mut self.whiteboard_ui.focus_on_open) {
            if let Some(target) = if can_draw { focus_target } else { Some(export) } {
                target.request_focus();
            }
        }
        y + row_h
    }

    /// The white 16:9 board: painting, and drawing with mouse, pen or finger (one pointer).
    fn board_surface(&mut self, ui: &mut Ui, surface: Rect, view: &WhiteboardView, can_draw: bool) {
        let board = contain(surface, WHITEBOARD_ASPECT as f32);
        let count = view.strokes.len();
        let description = format!(
            "Gemeinsames Whiteboard, {}{}",
            if count == 0 { "leer".to_owned() } else { format!("{count} {}", if count == 1 { "Strich" } else { "Striche" }) },
            if view.own > 0 { format!(", davon {} von dir", view.own) } else { String::new() },
        );
        let resp = ui.interact(board, Id::unique("whiteboard-canvas"), if can_draw { Sense::click_and_drag() } else { Sense::hover() });
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, &description));
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(HELP_TEXT));
        let painter = ui.painter_at(board.expand(1.0));
        painter.rect_filled(board, 6.0, Color32::WHITE);
        paint_strokes(&painter, board, &view.strokes, ui.ctx().pixels_per_point());
        painter.rect_stroke(board, 6.0, egui::Stroke::new(1.0, Color32::from_black_alpha(42)), StrokeKind::Outside);
        if can_draw && resp.hovered() {
            ui.ctx().set_cursor_icon(if self.whiteboard_ui.tool == Tool::Eraser { egui::CursorIcon::Cell } else { egui::CursorIcon::Crosshair });
        }
        self.board_input(ui, board, &resp, can_draw);
    }

    fn board_input(&mut self, ui: &Ui, board: Rect, resp: &Response, can_draw: bool) {
        let to_board = |pos: egui::Pos2| {
            (
                ((pos.x - board.left()) / board.width()) as f64 * WHITEBOARD_SCALE as f64,
                ((pos.y - board.top()) / board.height()) as f64 * WHITEBOARD_SCALE as f64,
            )
        };
        if !can_draw || self.dialog.is_some() {
            if self.whiteboard_ui.drawing {
                self.whiteboard_ui.drawing = false;
                self.board_command(Command::WhiteboardEnd);
            }
            return;
        }
        let events = ui.input(|i| i.events.clone());
        let mut moves = Vec::new();
        let eraser = self.whiteboard_ui.tool == Tool::Eraser;
        for event in events {
            match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. }
                    if !self.whiteboard_ui.drawing && board.contains(pos) && resp.contains_pointer() =>
                {
                    let (x, y) = to_board(pos);
                    self.whiteboard_ui.drawing = true;
                    if eraser {
                        self.board_command(Command::WhiteboardErase { x, y });
                    } else {
                        let (color, width) = (self.whiteboard_ui.color, self.whiteboard_ui.width);
                        self.board_command(Command::WhiteboardBegin { color, width, x, y });
                    }
                }
                egui::Event::PointerMoved(pos) if self.whiteboard_ui.drawing => {
                    let (x, y) = to_board(pos);
                    if eraser {
                        self.board_command(Command::WhiteboardErase { x, y });
                    } else {
                        moves.push((x, y));
                    }
                }
                egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, pos, .. }
                    if self.whiteboard_ui.drawing =>
                {
                    if !eraser {
                        moves.push(to_board(pos));
                    }
                    self.flush_moves(&mut moves);
                    self.whiteboard_ui.drawing = false;
                    self.board_command(Command::WhiteboardEnd);
                }
                egui::Event::PointerGone if self.whiteboard_ui.drawing => {
                    self.flush_moves(&mut moves);
                    self.whiteboard_ui.drawing = false;
                    self.board_command(Command::WhiteboardEnd);
                }
                _ => {}
            }
        }
        self.flush_moves(&mut moves);
    }

    /// Drawing commands go to the core (and, in tests, into a log).
    fn board_command(&mut self, command: Command) {
        #[cfg(test)]
        self.whiteboard_ui.log.push(command.clone());
        self.engine.command(command);
    }

    fn flush_moves(&mut self, moves: &mut Vec<(f64, f64)>) {
        if !moves.is_empty() {
            self.board_command(Command::WhiteboardExtend(std::mem::take(moves)));
        }
    }

    /// "Als PNG exportieren": the board alone, on white, in full HD, into the Downloads folder.
    fn export_whiteboard(&mut self, view: &WhiteboardView) {
        let (w, h) = (1920usize, 1080usize);
        let rgba = rasterize(&view.strokes, w, h);
        let folder = std::env::var_os("USERPROFILE")
            .map(|home| std::path::PathBuf::from(home).join("Downloads"))
            .filter(|d| d.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let stem = format!("whiteboard-{}", chrono::Local::now().format("%Y-%m-%d-%H%M"));
        let mut path = folder.join(format!("{stem}.png"));
        let mut n = 2;
        while path.exists() {
            path = folder.join(format!("{stem} ({n}).png"));
            n += 1;
        }
        match crate::png::write_rgba(&path, w as u32, h as u32, &rgba) {
            Ok(()) => self.notify(format!("Whiteboard als Bild gespeichert: {}", path.display())),
            Err(_) => self.notify("Das Bild konnte nicht erstellt werden."),
        }
    }

    /// The body of the "Whiteboard für alle löschen?" dialog. Returns true when it closes.
    pub(super) fn clear_board_dialog(&mut self, ui: &mut Ui, just_opened: bool) -> bool {
        let mut close = false;
        ui.add(
            egui::Label::new(
                RichText::new("Alle Striche verschwinden bei allen verbundenen Teilnehmern. Das lässt sich nicht rückgängig machen; exportiere das Whiteboard vorher als PNG, wenn du es behalten möchtest.")
                    .size(12.0)
                    .color(DIALOG_TEXT),
            )
            .wrap(),
        );
        ui.add_space(22.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if dialog_button(ui, "Alles löschen", true).clicked() {
                self.engine.command(Command::WhiteboardClear);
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
        close
    }

    /// Diagnostics: `VIDCONFER_DRAW=X1;Y1;X2;Y2[;COLOR;WIDTH]|…` draws these strokes (board
    /// units) once a participant is connected and the board is loaded.
    pub(super) fn whiteboard_diagnostics(&mut self, peers_connected: bool) {
        if self.auto_draw.is_none() || !peers_connected || self.board_view().loading {
            return;
        }
        let at = *self.whiteboard_ui.auto_draw_at.get_or_insert_with(|| Instant::now() + Duration::from_millis(1500));
        if Instant::now() < at {
            return;
        }
        let spec = self.auto_draw.take().unwrap_or_default();
        for stroke in spec.split('|') {
            let n: Vec<f64> = stroke.split(';').filter_map(|v| v.trim().parse().ok()).collect();
            if n.len() < 4 {
                continue;
            }
            let (color, width) = (n.get(4).copied().unwrap_or(0.0) as u8, n.get(5).copied().unwrap_or(0.0) as u8);
            self.engine.command(Command::WhiteboardBegin { color, width, x: n[0], y: n[1] });
            let steps = 16;
            let points = (1..=steps)
                .map(|i| {
                    let t = i as f64 / steps as f64;
                    (n[0] + (n[2] - n[0]) * t, n[1] + (n[3] - n[1]) * t)
                })
                .collect();
            self.engine.command(Command::WhiteboardExtend(points));
            self.engine.command(Command::WhiteboardEnd);
        }
    }
}

/// A small button of the whiteboard tools (`.whiteboard-tool`): optional icon, text,
/// `aria-pressed` state.
#[allow(clippy::too_many_arguments)]
fn tool_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    icon: Option<Icon>,
    text: &str,
    a11y: &str,
    pressed: Option<bool>,
    enabled: bool,
    danger: bool,
) -> Response {
    let resp = ui.interact(rect, Id::unique(id), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| match pressed {
        Some(on) => WidgetInfo::selected(Role::Button, enabled, on, a11y),
        None => WidgetInfo::labeled(Role::Button, enabled, a11y),
    });
    let on = pressed == Some(true);
    let p = ui.painter();
    let fade = if enabled { 1.0 } else { 0.45 };
    let (bg, fg, border) = if on {
        (TOOL_ON_BG, TOOL_ON_FG, TOOL_ON_BG)
    } else if danger {
        (if resp.hovered() { TOOL_HOVER } else { TOOL_BG }, CLEAR_FG, CLEAR_BORDER)
    } else {
        (if resp.hovered() && enabled { TOOL_HOVER } else { TOOL_BG }, TOOL_FG, TOOL_BORDER)
    };
    p.rect(rect, 8.0, bg.gamma_multiply(fade), egui::Stroke::new(1.0, border.gamma_multiply(fade)), StrokeKind::Inside);
    let mut x = rect.left() + 9.0;
    if let Some(icon) = icon {
        icons::paint(p, Rect::from_center_size(pos2(x + 7.5, rect.center().y), vec2(15.0, 15.0)), icon, fg.gamma_multiply(fade));
        x += 20.0;
    }
    p.text(pos2(x, rect.center().y), Align2::LEFT_CENTER, text, font(10.0), fg.gamma_multiply(fade));
    if resp.has_focus() {
        p.rect_stroke(rect.expand(2.0), 9.0, focus_stroke(), StrokeKind::Outside);
    }
    resp.on_hover_text(a11y)
}

/// Line width of a stroke in screen units: relative to the board width, at least two
/// device pixels (a thinner line is spread over two pixel rows by antialiasing and shows
/// only as a pale tint).
fn line_width(stroke: &Stroke, board_width: f32, pixels_per_point: f32) -> f32 {
    (WHITEBOARD_WIDTHS[stroke.width as usize].0 as f32 / WHITEBOARD_SCALE as f32 * board_width).max(2.0 / pixels_per_point)
}

/// Paints the strokes in arrival order with round caps; sharp corners get round joins too.
fn paint_strokes(painter: &egui::Painter, board: Rect, strokes: &[std::sync::Arc<Stroke>], pixels_per_point: f32) {
    let scale = WHITEBOARD_SCALE as f32;
    for stroke in strokes {
        let color = rgb(stroke.color);
        let width = line_width(stroke, board.width(), pixels_per_point);
        let points: Vec<egui::Pos2> = stroke
            .points
            .chunks_exact(2)
            .map(|c| pos2(board.left() + c[0] as f32 / scale * board.width(), board.top() + c[1] as f32 / scale * board.height()))
            .collect();
        let Some((&first, &last)) = points.first().zip(points.last()) else { continue };
        let radius = width / 2.0;
        if points.len() == 1 {
            painter.circle_filled(first, radius, color);
            continue;
        }
        painter.add(egui::Shape::line(points.clone(), egui::Stroke::new(width, color)));
        if width >= 2.5 {
            painter.circle_filled(first, radius, color);
            painter.circle_filled(last, radius, color);
            for w in points.windows(3) {
                let (a, b) = ((w[1] - w[0]).normalized(), (w[2] - w[1]).normalized());
                // Turns sharper than about 35 degrees would show a notch or a spike.
                if a.dot(b) < 0.82 {
                    painter.circle_filled(w[1], radius, color);
                }
            }
        }
    }
}

/// The board as an RGBA picture of `w` × `h` pixels on white (PNG export), antialiased.
fn rasterize(strokes: &[std::sync::Arc<Stroke>], w: usize, h: usize) -> Vec<u8> {
    let mut rgba = vec![255u8; w * h * 4];
    let scale = WHITEBOARD_SCALE as f32;
    for stroke in strokes {
        let value = WHITEBOARD_COLORS[stroke.color as usize].0;
        let color = [(value >> 16) as u8 as f32, (value >> 8) as u8 as f32, value as u8 as f32];
        let radius = (WHITEBOARD_WIDTHS[stroke.width as usize].0 as f32 / scale * w as f32).max(2.0) / 2.0;
        let points: Vec<(f32, f32)> =
            stroke.points.chunks_exact(2).map(|c| (c[0] as f32 / scale * w as f32, c[1] as f32 / scale * h as f32)).collect();
        let segments: Vec<((f32, f32), (f32, f32))> =
            if points.len() == 1 { vec![(points[0], points[0])] } else { points.windows(2).map(|p| (p[0], p[1])).collect() };
        // Coverage per pixel is the maximum over the stroke's segments, so joins are not
        // painted twice at the edges.
        let mut cover: std::collections::HashMap<usize, f32> = std::collections::HashMap::new();
        for (a, b) in segments {
            let x0 = (a.0.min(b.0) - radius - 1.0).floor().max(0.0) as usize;
            let x1 = ((a.0.max(b.0) + radius + 1.0).ceil() as usize).min(w);
            let y0 = (a.1.min(b.1) - radius - 1.0).floor().max(0.0) as usize;
            let y1 = ((a.1.max(b.1) + radius + 1.0).ceil() as usize).min(h);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx * dx + dy * dy;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let t = if length > 0.0 { (((px - a.0) * dx + (py - a.1) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
                    let d = (px - (a.0 + t * dx)).hypot(py - (a.1 + t * dy));
                    let c = (radius + 0.5 - d).clamp(0.0, 1.0);
                    if c > 0.0 {
                        let entry = cover.entry(y * w + x).or_insert(0.0);
                        *entry = entry.max(c);
                    }
                }
            }
        }
        for (index, c) in cover {
            let px = &mut rgba[index * 4..index * 4 + 3];
            for k in 0..3 {
                px[k] = (px[k] as f32 * (1.0 - c) + color[k] * c).round() as u8;
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use vidconfer_core::{EngineOptions, MediaOptions};

    fn call_harness(may_draw: bool) -> Harness<'static, VidConferApp> {
        let options = EngineOptions { media: MediaOptions { synthetic: true, ..Default::default() }, ..Default::default() };
        let engine = Engine::new(options, Arc::new(|| {}));
        engine.shared().update(|v| {
            v.stage = Stage::Call;
            v.authenticated = true;
            v.signal_online = true;
            v.name = "Alex".into();
            v.whiteboard.may_draw = may_draw;
        });
        Harness::builder()
            .with_size(egui::vec2(1400.0, 860.0))
            .build_eframe(move |_cc| VidConferApp::with_render_state(engine.clone(), None, None))
    }

    #[test]
    fn pointer_drags_on_the_board_become_strokes_in_board_units() {
        let mut h = call_harness(true);
        h.run();
        h.state_mut().toggle_whiteboard();
        h.run();
        let board = h.get_by_role_and_label(Role::Image, "Gemeinsames Whiteboard, leer").rect();
        let at = |x: f32, y: f32| pos2(board.left() + x * board.width(), board.top() + y * board.height());
        h.hover_at(at(0.25, 0.5));
        h.drag_at(at(0.25, 0.5));
        h.run();
        for k in 1..=4 {
            h.hover_at(at(0.25 + 0.1 * k as f32, 0.5 + 0.05 * k as f32));
        }
        h.run();
        h.drop_at(at(0.75, 0.75));
        h.run();
        let log = std::mem::take(&mut h.state_mut().whiteboard_ui.log);
        let close = |a: f64, b: f64| (a - b).abs() < 30.0;
        match &log[..] {
            [Command::WhiteboardBegin { color: 0, width: 0, x, y }, middle @ .., Command::WhiteboardEnd] => {
                assert!(close(*x, 2500.0) && close(*y, 5000.0), "{x} {y}");
                let points: Vec<(f64, f64)> = middle
                    .iter()
                    .flat_map(|c| match c {
                        Command::WhiteboardExtend(p) => p.clone(),
                        other => panic!("unexpected {other:?}"),
                    })
                    .collect();
                assert!(points.len() >= 5, "{points:?}");
                let (lx, ly) = *points.last().unwrap();
                assert!(close(lx, 7500.0) && close(ly, 7500.0), "{lx} {ly}");
            }
            other => panic!("unexpected commands {other:?}"),
        }
        // The eraser erases along the way; Ctrl+Z undoes.
        h.get_by_label("Radierer: entfernt eigene Striche").click();
        h.run();
        h.hover_at(at(0.5, 0.5));
        h.drag_at(at(0.5, 0.5));
        h.hover_at(at(0.6, 0.5));
        h.drop_at(at(0.6, 0.5));
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run();
        let log = std::mem::take(&mut h.state_mut().whiteboard_ui.log);
        assert!(matches!(log.first(), Some(Command::WhiteboardErase { .. })), "{log:?}");
        assert!(log.iter().filter(|c| matches!(c, Command::WhiteboardErase { .. })).count() >= 2, "{log:?}");
        assert!(log.iter().any(|c| matches!(c, Command::WhiteboardEnd)), "{log:?}");
        assert!(matches!(log.last(), Some(Command::WhiteboardUndo)), "{log:?}");
    }

    #[test]
    fn nothing_is_drawn_while_the_mode_does_not_allow_it() {
        let mut h = call_harness(false);
        h.run();
        h.state_mut().toggle_whiteboard();
        h.run();
        let board = h.get_by_role_and_label(Role::Image, "Gemeinsames Whiteboard, leer").rect();
        h.hover_at(board.center());
        h.drag_at(board.center());
        h.hover_at(board.center() + vec2(40.0, 10.0));
        h.drop_at(board.center() + vec2(40.0, 10.0));
        h.run();
        assert!(h.state().whiteboard_ui.log.is_empty());
    }

    fn stroke(points: Vec<u16>, color: u8, width: u8) -> std::sync::Arc<Stroke> {
        std::sync::Arc::new(Stroke {
            key: "a:b".into(),
            author: "a".into(),
            id: "b".into(),
            color,
            width,
            points,
            next_part: 0,
        })
    }

    #[test]
    fn the_export_paints_strokes_at_board_positions_on_white() {
        let strokes = vec![stroke(vec![1000, 5000, 9000, 5000], 1, 1), stroke(vec![5000, 9000], 2, 0)];
        let (w, h) = (192, 108);
        let rgba = rasterize(&strokes, w, h);
        let at = |x: usize, y: usize| &rgba[(y * w + x) * 4..(y * w + x) * 4 + 4];
        assert_eq!(at(0, 0), &[255, 255, 255, 255]);
        assert_eq!(at(96, 54), &[0xd3, 0x2f, 0x2f, 255], "red, thick, across the middle");
        assert_eq!(at(10, 20), &[255, 255, 255, 255]);
        let blue = at(96, 97);
        assert!(blue[2] > blue[0], "a single point is a dot: {blue:?}");
    }

    #[test]
    fn thin_lines_keep_two_device_pixels() {
        let thin = stroke(vec![0, 0, 10, 10], 0, 0);
        assert_eq!(line_width(&thin, 400.0, 1.0), 2.0);
        assert_eq!(line_width(&thin, 400.0, 2.0), 1.0);
        assert!((line_width(&stroke(vec![0, 0], 0, 1), 1000.0, 1.0) - 8.0).abs() < 1e-4);
    }
}

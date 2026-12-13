//! The dark glass design of the web client (apps/web/src/styles/base.css, conference.css):
//! a deep blue gradient with soft colour fields, translucent glass surfaces with a light
//! 1 px border and soft shadows, pill-shaped buttons and the accent gradient
//! #7c8cff â†’ #22d3ee. There is no backdrop blur; transparency, borders and shadows carry the
//! glass impression.
//!
//! Contrast (WCAG AA) is checked by the tests at the end of this file against the brightest
//! points of the background, with every translucent surface composited over it.
//!
//! Reusable painting: [`paint_background`], [`glass_panel`], [`surface`], [`pill`],
//! [`accent_gradient`], [`gradient_rect`], [`avatar_disc`], [`avatar_space`], [`shadow`],
//! [`gradient_button`]; frames for egui containers: [`panel_frame`], [`glass_frame`],
//! [`dialog_frame`], [`toast_frame`], [`status_frame`], [`alert_frame`].

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Mesh, Painter, Pos2, Rect, Response, Shadow,
    Shape, Stroke, StrokeKind, TextStyle, Ui, Vec2, layers::ShapeIdx, pos2, vec2,
};

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// `#rrggbbaa` as in the CSS (unmultiplied alpha).
const fn rgba(hex: u32) -> Color32 {
    Color32::from_rgba_unmultiplied_const((hex >> 24) as u8, (hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// `rgba(255, 255, 255, alpha)` with `alpha` in percent.
const fn white(percent: u32) -> Color32 {
    let a = ((percent * 255 + 50) / 100) as u8;
    Color32::from_rgba_premultiplied(a, a, a, a)
}

// ---------------------------------------------------------------------------------------------
// Tokens (base.css :root)

/// Top left of the background gradient (`--bg-deep`).
pub const BG_DEEP: Color32 = rgb(0x0b1020);
/// Bottom right of the background gradient (`--bg-mid`).
pub const BG_MID: Color32 = rgb(0x151a3a);
/// The soft colour fields of the background (Indigo #6366f1, Violet #a855f7, Cyan #22d3ee).
pub const FIELD_INDIGO: Color32 = rgba(0x6366f138);
pub const FIELD_VIOLET: Color32 = rgba(0xa855f733);
pub const FIELD_CYAN: Color32 = rgba(0x22d3ee1f);

pub const TEXT_MUTED: Color32 = rgb(0xa9b1c7);
/// Only for decoration (dots, dividers), never for text: below 4.5:1 on glass.
pub const TEXT_FAINT: Color32 = rgb(0x8d95ad);
/// Labels above form fields.
pub const LABEL: Color32 = rgb(0xd6dbea);

pub const ACCENT_2: Color32 = rgb(0x22d3ee);
/// Accent as text and icon colour on dark surfaces (eyebrows, links, room type).
pub const ACCENT_TEXT: Color32 = rgb(0xaab5ff);
/// Text and icons on the accent gradient.
pub const ON_ACCENT: Color32 = rgb(0x0b1020);
/// Keyboard focus ring (2 px), clearly distinct from the indigo "active" state.
pub const FOCUS: Color32 = rgb(0x22d3ee);

pub const DANGER: Color32 = rgb(0xff6b8a);
/// Danger as text on dark surfaces.
pub const DANGER_TEXT: Color32 = rgb(0xffa3b6);
/// Filled danger buttons (leave, stop sharing) with white text: white on #ff6b8a itself
/// would only reach 2.8:1.
pub const DANGER_STRONG: Color32 = rgb(0xc42d50);
pub const DANGER_STRONG_HOVER: Color32 = rgb(0xd23a5d);
pub const SUCCESS: Color32 = rgb(0x4ade80);
pub const WARNING: Color32 = rgb(0xfbbf24);
pub const WARNING_TEXT: Color32 = rgb(0xfcd679);
/// Border of notices that need attention (waiting room, mute notice).
pub const WARNING_BORDER: Color32 = rgba(0xfbbf2473);
/// Text on [`WARNING`] (host badge, counters).
pub const ON_WARNING: Color32 = rgb(0x2a1d02);

/// Glass surfaces (`--glass`, `--glass-strong`, â€¦): white at low opacity.
pub const GLASS: Color32 = white(7);
pub const GLASS_STRONG: Color32 = white(8);
pub const GLASS_HOVER: Color32 = white(11);
pub const GLASS_PRESS: Color32 = white(14);
pub const GLASS_BORDER: Color32 = white(14);
pub const GLASS_BORDER_STRONG: Color32 = white(20);
/// The lit top edge of glass (`--glass-highlight`).
pub const GLASS_HIGHLIGHT: Color32 = white(10);
/// Surfaces in the call (`--panel`): tinted, as there is moving video behind them.
pub const PANEL: Color32 = rgba(0x121632b8);
/// Opaque panel colour for popups and menus (`--panel-solid`).
pub const PANEL_SOLID: Color32 = rgb(0x161b3d);
/// Dialogs: `--dialog`, but more opaque, as there is no backdrop blur behind them here and
/// a bright video would show through.
pub const DIALOG: Color32 = rgba(0x161b3df2);
/// Inset form fields (`--field`).
pub const FIELD: Color32 = rgba(0x080b1c59);
/// Boundary of form fields: 3:1 against the surface around them (WCAG 1.4.11).
pub const FIELD_BORDER: Color32 = white(42);
/// Thin separators (`--line`).
pub const LINE_SOFT: Color32 = white(10);
/// Small glass pills over video (`.tile-name`, `.tile-mic`): readable on a white picture.
pub const PILL_ON_VIDEO: Color32 = rgba(0x0b10209e);
/// Accent tint for "active" toggles (`.toolbar-button.active`).
pub const ACCENT_SOFT: Color32 = rgba(0x7c8cff42);
pub const ACCENT_SOFT_BORDER: Color32 = rgba(0x9aa8ffa6);
/// Danger tint for "off" toggles (`.toolbar-button.off`).
pub const DANGER_SOFT: Color32 = rgba(0xff6b8a2e);
pub const DANGER_SOFT_BORDER: Color32 = rgba(0xff6b8a6b);

/// Chat messages (`.chat-message`, `.chat-message.own`) and their borders.
pub const CHAT_OTHER: Color32 = white(6);
pub const CHAT_OTHER_BORDER: Color32 = LINE_SOFT;
pub const CHAT_OWN: Color32 = rgba(0x7c8cff29);
pub const CHAT_OWN_BORDER: Color32 = rgba(0x9aa8ff4d);

pub const RADIUS_XL: f32 = 24.0;
pub const RADIUS_LG: f32 = 20.0;
pub const RADIUS: f32 = 16.0;
pub const RADIUS_SM: f32 = 12.0;

// ---------------------------------------------------------------------------------------------
// Names used throughout the interface (from the first design, mapped to the tokens)

/// Solid fallback of the background (window clear colour).
pub const BG: Color32 = BG_DEEP;
pub const TEXT: Color32 = rgb(0xf4f6fb);
pub const BRAND_TEXT: Color32 = TEXT;
pub const BRAND_ICON_BG: Color32 = ACCENT;
/// The accent (`--accent`); fills use [`accent_gradient`].
pub const ACCENT: Color32 = rgb(0x7c8cff);
pub const MUTED: Color32 = TEXT_MUTED;
pub const STATUS_DOT: Color32 = SUCCESS;
pub const TITLE_DIVIDER: Color32 = white(22);
/// "Confer" in the brand (`.brand-light`).
pub const BRAND_LIGHT: Color32 = rgb(0xd3d8e8);
pub const BADGE_BG: Color32 = GLASS;
/// Eyebrows, icons of small notes, "Du bist eingeladen".
pub const BADGE_TEXT: Color32 = ACCENT_TEXT;
pub const STATUS_BAR_BG: Color32 = rgba(0x252b60e6);
pub const STATUS_BAR_TEXT: Color32 = TEXT;
pub const STATUS_BAR_BORDER: Color32 = rgba(0x9aa8ff59);

pub const TILE_BG: Color32 = rgb(0x0d1230);
pub const VIDEO_BG: Color32 = rgb(0x0d1230);
pub const SCREEN_BG: Color32 = rgb(0x080b1c);
/// Border of the active speaker's tile.
pub const SPEAKING: Color32 = rgb(0x8f9cff);
pub const AVATAR_SPACE: Color32 = rgb(0x10142f);
pub const AVATAR: Color32 = rgb(0x4b4f9e);
pub const AVATAR_TEXT: Color32 = Color32::WHITE;
pub const NAME_TEXT: Color32 = Color32::WHITE;
pub const MIC_ON_BG: Color32 = ACCENT;
pub const MIC_ON_FG: Color32 = ON_ACCENT;
pub const MIC_OFF_FG: Color32 = Color32::WHITE;
pub const SELF_TEXT: Color32 = Color32::WHITE;
pub const SHARED_HEADER: Color32 = TEXT_MUTED;
/// Error text on dark surfaces.
pub const STOP_TEXT: Color32 = DANGER_TEXT;

pub const TOOLBAR_BG: Color32 = PANEL;
pub const TOOLBAR_FG: Color32 = TEXT;
pub const TOOLBAR_HOVER_BG: Color32 = GLASS_PRESS;
pub const TOOLBAR_HOVER_FG: Color32 = TEXT;
pub const TOOLBAR_OFF_BG: Color32 = DANGER_SOFT;
/// A little lighter than [`DANGER_TEXT`]: 4.5:1 on the danger tint over every surface.
pub const TOOLBAR_OFF_FG: Color32 = rgb(0xffb4c4);
pub const TOOLBAR_ACTIVE_BG: Color32 = ACCENT_SOFT;
pub const TOOLBAR_ACTIVE_FG: Color32 = rgb(0xdfe3ff);
pub const LEAVE: Color32 = DANGER_STRONG;
pub const LEAVE_HOVER: Color32 = DANGER_STRONG_HOVER;
pub const END_ROOM: Color32 = DANGER_TEXT;
pub const END_ROOM_HOVER: Color32 = rgb(0xffc2cf);

pub const PANEL_BG: Color32 = PANEL;
pub const ROW_TEXT: Color32 = TEXT;
pub const ROW_SUB: Color32 = TEXT_MUTED;
pub const ROW_AVATAR: Color32 = rgb(0x4b4f9e);
pub const ROW_AVATAR_TEXT: Color32 = Color32::WHITE;
pub const COUNT: Color32 = TEXT_MUTED;
pub const REMOVE: Color32 = DANGER_TEXT;
pub const QUIET_PANEL_TEXT: Color32 = TEXT;
pub const PRIMARY_TEXT: Color32 = ON_ACCENT;
pub const PRIMARY_BORDER: Color32 = white(25);

pub const DIALOG_BG: Color32 = DIALOG;
pub const DIALOG_BORDER: Color32 = GLASS_BORDER_STRONG;
pub const DIALOG_TITLE: Color32 = TEXT;
pub const DIALOG_TEXT: Color32 = TEXT_MUTED;
pub const LINE: Color32 = GLASS_BORDER;
pub const QUIET_TEXT: Color32 = TEXT;

pub const TOAST_BG: Color32 = rgba(0x1e244ef0);
pub const TOAST_BORDER: Color32 = GLASS_BORDER_STRONG;
pub const TOAST_TEXT: Color32 = TEXT;

pub fn header_border() -> Color32 {
    GLASS_BORDER
}
pub fn badge_border() -> Color32 {
    GLASS_BORDER
}
pub fn tile_border() -> Color32 {
    white(9)
}
pub fn name_bg() -> Color32 {
    PILL_ON_VIDEO
}
pub fn mic_off_bg() -> Color32 {
    PILL_ON_VIDEO
}
pub fn self_bg() -> Color32 {
    PILL_ON_VIDEO
}
pub fn self_border() -> Color32 {
    GLASS_BORDER
}
pub fn expand_bg() -> Color32 {
    PILL_ON_VIDEO
}
pub fn toolbar_border() -> Color32 {
    GLASS_BORDER
}
pub fn divider() -> Color32 {
    white(12)
}
pub fn panel_border() -> Color32 {
    GLASS_BORDER
}
pub fn row_border() -> Color32 {
    LINE_SOFT
}
pub fn quiet_panel_border() -> Color32 {
    GLASS_BORDER_STRONG
}
pub fn stop_bg() -> Color32 {
    DANGER_STRONG
}
pub fn stop_border() -> Color32 {
    white(20)
}
pub fn backdrop() -> Color32 {
    rgba(0x05081499)
}

/// Keyboard focus ring.
pub fn focus_stroke() -> Stroke {
    Stroke::new(2.0, FOCUS)
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

// ---------------------------------------------------------------------------------------------
// Painting

/// The window background: the 160Â° gradient from [`BG_DEEP`] to [`BG_MID`] with the three
/// soft colour fields of `body::before`. A few hundred vertices, painted once per frame
/// behind everything.
pub fn paint_background(painter: &Painter, rect: Rect) {
    painter.add(gradient_rect(rect, 0.0, 160.0, BG_DEEP, BG_MID));
    let vmax = rect.width().max(rect.height()) / 100.0;
    // radial-gradient(R vmax at x% y%, colour, transparent 70%)
    for (radius, x, y, color) in [(42.0, 0.08, 0.04, FIELD_INDIGO), (38.0, 0.96, 0.18, FIELD_VIOLET), (44.0, 0.62, 1.08, FIELD_CYAN)] {
        let center = pos2(rect.left() + rect.width() * x, rect.top() + rect.height() * y);
        painter.add(radial_glow(center, Vec2::splat(radius * vmax * 0.7), color));
    }
}

/// A radial gradient from `color` in the centre to transparent at `radii` (an ellipse).
pub fn radial_glow(center: Pos2, radii: Vec2, color: Color32) -> Shape {
    const SEGMENTS: u32 = 64;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(SEGMENTS as usize + 1);
    mesh.reserve_triangles(SEGMENTS as usize);
    mesh.colored_vertex(center, color);
    for i in 0..SEGMENTS {
        let a = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(a.cos() * radii.x, a.sin() * radii.y), Color32::TRANSPARENT);
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % SEGMENTS);
    }
    Shape::mesh(mesh)
}

/// The outline of a rounded rectangle, clockwise on screen.
fn rounded_outline(rect: Rect, radius: f32) -> Vec<Pos2> {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.5);
    let steps = ((r * 0.5).ceil() as usize).clamp(2, 20);
    let corners = [
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (pos2(rect.left() + r, rect.bottom() - r), 0.25),
        (pos2(rect.left() + r, rect.top() + r), 0.5),
        (pos2(rect.right() - r, rect.top() + r), 0.75),
    ];
    let mut arcs = Vec::with_capacity(4 * (steps + 1));
    for (center, start) in corners {
        for i in 0..=steps {
            let a = (start + 0.25 * i as f32 / steps as f32) * std::f32::consts::TAU;
            arcs.push(center + vec2(a.cos(), a.sin()) * r);
        }
    }
    // Long straight edges get points every 12 px: the fan from the centre then has narrow
    // triangles, so a gradient shows no seams where neighbouring triangles meet.
    let mut points = Vec::with_capacity(arcs.len() * 2);
    for (i, &p) in arcs.iter().enumerate() {
        points.push(p);
        let next = arcs[(i + 1) % arcs.len()];
        let pieces = ((next - p).length() / 12.0).floor() as usize;
        for k in 1..pieces {
            points.push(p + (next - p) * (k as f32 / pieces as f32));
        }
    }
    points
}

/// A filled rounded rectangle whose colour is `color_at(position)`, with an antialiased
/// edge `feather` points wide. Exact for colours that change linearly over the rect.
pub fn shaded_rect(rect: Rect, radius: f32, feather: f32, color_at: impl Fn(Pos2) -> Color32) -> Shape {
    let points = rounded_outline(rect, radius);
    let n = points.len() as u32;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + 2 * n as usize);
    mesh.reserve_triangles(3 * n as usize);
    mesh.colored_vertex(rect.center(), color_at(rect.center()));
    for (i, &p) in points.iter().enumerate() {
        let prev = points[(i + points.len() - 1) % points.len()];
        let next = points[(i + 1) % points.len()];
        let edge = (next - prev).normalized();
        let normal = vec2(edge.y, -edge.x) * (feather / 2.0);
        mesh.colored_vertex(p - normal, color_at(p));
        mesh.colored_vertex(p + normal, Color32::TRANSPARENT);
    }
    for i in 0..n {
        let j = (i + 1) % n;
        let (inner_i, outer_i, inner_j, outer_j) = (1 + 2 * i, 2 + 2 * i, 1 + 2 * j, 2 + 2 * j);
        mesh.add_triangle(0, inner_i, inner_j);
        mesh.add_triangle(inner_i, outer_i, outer_j);
        mesh.add_triangle(inner_i, outer_j, inner_j);
    }
    Shape::mesh(mesh)
}

/// A CSS `linear-gradient(<angle>deg, from, to)` in a rounded rectangle.
pub fn gradient_rect(rect: Rect, radius: f32, angle_deg: f32, from: Color32, to: Color32) -> Shape {
    let a = angle_deg.to_radians();
    let dir = vec2(a.sin(), -a.cos());
    let length = (rect.width() * a.sin()).abs() + (rect.height() * a.cos()).abs();
    let center = rect.center();
    shaded_rect(rect, radius, 1.0, move |p| {
        let t = ((p - center).dot(dir) / length.max(1.0) + 0.5).clamp(0.0, 1.0);
        from.lerp_to_gamma(to, t)
    })
}

/// The accent gradient #7c8cff â†’ #22d3ee, horizontal, for primary buttons, the microphone
/// pill and the brand icon.
pub fn accent_gradient(painter: &Painter, rect: Rect, radius: f32) {
    painter.add(gradient_rect(rect, radius, 90.0, ACCENT, ACCENT_2));
}

/// [`accent_gradient`] as a shape, brightened on hover and faded when disabled.
pub fn accent_gradient_shape(rect: Rect, radius: f32, hovered: bool, enabled: bool) -> Shape {
    let (mut from, mut to) = (ACCENT, ACCENT_2);
    if hovered && enabled {
        // filter: brightness(1.08)
        from = from.lerp_to_gamma(Color32::WHITE, 0.08);
        to = to.lerp_to_gamma(Color32::WHITE, 0.08);
    }
    if !enabled {
        from = from.gamma_multiply(0.5);
        to = to.gamma_multiply(0.5);
    }
    gradient_rect(rect, radius, 90.0, from, to)
}

/// A soft drop shadow under a surface (`0 offset_y blur rgba(2,4,14,alpha)`).
pub fn shadow(painter: &Painter, rect: Rect, radius: f32, offset_y: i8, blur: u8, alpha: u8) {
    let s = Shadow { offset: [0, offset_y], blur, spread: 0, color: Color32::from_rgba_premultiplied(1, 2, 5, alpha) };
    painter.add(s.as_shape(rect, radius_of(radius)));
}

/// The kinds of glass surface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Surface {
    /// Cards outside the call: white at 7 % ([`GLASS`]).
    Glass,
    /// Bars and panels in the call ([`PANEL`]).
    Panel,
    /// Dialogs ([`DIALOG`]).
    Dialog,
    /// Toasts and banners ([`TOAST_BG`]).
    Toast,
    /// Pills over video ([`PILL_ON_VIDEO`]).
    OnVideo,
}

impl Surface {
    pub fn fill(self) -> Color32 {
        match self {
            Surface::Glass => GLASS,
            Surface::Panel => PANEL,
            Surface::Dialog => DIALOG,
            Surface::Toast => TOAST_BG,
            Surface::OnVideo => PILL_ON_VIDEO,
        }
    }

    pub fn border(self) -> Color32 {
        match self {
            Surface::Dialog | Surface::Toast => GLASS_BORDER_STRONG,
            _ => GLASS_BORDER,
        }
    }

    pub fn shadow(self) -> Shadow {
        let (offset, blur, alpha) = match self {
            Surface::Glass => (16, 48, 100),
            Surface::Panel => (14, 40, 100),
            Surface::Dialog => (30, 110, 150),
            Surface::Toast => (12, 32, 125),
            Surface::OnVideo => return Shadow::NONE,
        };
        Shadow { offset: [0, offset], blur, spread: 0, color: Color32::from_rgba_premultiplied(1, 2, 5, alpha) }
    }
}

/// A glass surface: shadow, translucent fill, 1 px light border and a lit top edge.
pub fn surface(painter: &Painter, rect: Rect, radius: f32, kind: Surface) {
    painter.add(surface_shape(rect, radius, kind));
}

/// [`surface`] as one shape, e.g. for a slot reserved before the content was laid out.
pub fn surface_shape(rect: Rect, radius: f32, kind: Surface) -> Shape {
    let mut shapes = Vec::with_capacity(3);
    let s = kind.shadow();
    if s != Shadow::NONE {
        shapes.push(Shape::Rect(s.as_shape(rect, radius_of(radius))));
    }
    shapes.push(Shape::Rect(egui::epaint::RectShape::new(
        rect,
        radius_of(radius),
        kind.fill(),
        Stroke::new(1.0, kind.border()),
        StrokeKind::Inside,
    )));
    let r = radius.min(rect.height() / 2.0);
    if rect.width() > 2.0 * r + 2.0 {
        shapes.push(Shape::hline((rect.left() + r)..=(rect.right() - r), rect.top() + 1.5, Stroke::new(1.0, GLASS_HIGHLIGHT)));
    }
    Shape::Vec(shapes)
}

/// The default glass card ([`Surface::Glass`]).
pub fn glass_panel(painter: &Painter, rect: Rect, radius: f32) {
    surface(painter, rect, radius, Surface::Glass);
}

/// `inset 0 1px 0 rgba(255,255,255,.1)`: a lit line just inside the top border.
pub fn highlight(painter: &Painter, rect: Rect, radius: f32) {
    let r = radius.min(rect.height() / 2.0);
    if rect.width() > 2.0 * r + 2.0 {
        painter.hline((rect.left() + r)..=(rect.right() - r), rect.top() + 1.5, Stroke::new(1.0, GLASS_HIGHLIGHT));
    }
}

/// A pill (fully rounded ends) with a 1 px border; `stroke` may be transparent.
pub fn pill(painter: &Painter, rect: Rect, fill: Color32, stroke: Color32) {
    painter.rect(rect, rect.height() / 2.0, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
}

/// Base of [`avatar_disc`], opaque so that the avatar reads the same anywhere.
const AVATAR_BASE: Color32 = rgb(0x1a1f4a);
const AVATAR_FROM: Color32 = rgba(0x7c8cff66);
const AVATAR_TO: Color32 = rgba(0xa855f74d);

/// A round avatar like `.avatar`: indigo â†’ violet glass with a light border. White text on it.
pub fn avatar_disc(painter: &Painter, center: Pos2, radius: f32) {
    let rect = Rect::from_center_size(center, Vec2::splat(2.0 * radius));
    painter.circle_filled(center, radius - 0.5, AVATAR_BASE);
    painter.add(gradient_rect(rect, radius, 135.0, AVATAR_FROM, AVATAR_TO));
    painter.circle_stroke(center, radius - 0.5, Stroke::new(1.0, white(22)));
}

/// The space behind an avatar (`.avatar-space`): dark indigo with a soft glow above the
/// middle; `own` uses the cyan glow of the self tile.
pub fn avatar_space(painter: &Painter, rect: Rect, radius: f32, own: bool) {
    let top = if own { rgb(0x182046) } else { rgb(0x1a1f4a) };
    painter.add(gradient_rect(rect, radius, 160.0, top, rgb(0x10142f)));
    // radial-gradient(ellipse at 50% 30%, glow, transparent 65%): farthest-corner ellipse.
    let glow = if own { rgba(0x22d3ee29) } else { rgba(0x7c8cff38) };
    let center = pos2(rect.center().x, rect.top() + rect.height() * 0.3);
    painter.add(radial_glow(center, vec2(rect.width() * 0.825, rect.height() * 0.495), glow));
}

/// Adds `button` as a primary button: pill-shaped, the accent gradient behind its text
/// (which should use [`ON_ACCENT`]) and a focus ring.
pub fn gradient_button(ui: &mut Ui, button: egui::Button<'_>) -> Response {
    let slot = ui.painter().add(Shape::Noop);
    let resp = ui.add(button.fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, PRIMARY_BORDER)).corner_radius(CornerRadius::same(99)));
    paint_gradient_button(ui.painter(), slot, &resp);
    resp
}

/// Fills `slot` (reserved with `painter.add(Shape::Noop)` before the button was added) with
/// the accent gradient and draws the focus ring.
pub fn paint_gradient_button(painter: &Painter, slot: ShapeIdx, resp: &Response) {
    let rect = resp.rect;
    painter.set(slot, accent_gradient_shape(rect, rect.height() / 2.0, resp.hovered(), resp.enabled()));
    if resp.has_focus() {
        painter.rect_stroke(rect.expand(2.0), rect.height() / 2.0 + 2.0, focus_stroke(), StrokeKind::Outside);
    }
}

fn radius_of(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)
}

fn frame_of(kind: Surface, radius: f32) -> Frame {
    Frame::new().fill(kind.fill()).stroke(Stroke::new(1.0, kind.border())).corner_radius(radius_of(radius)).shadow(kind.shadow())
}

/// Side panels and the floating bars of the call: [`Surface::Panel`], radius 20.
pub fn panel_frame() -> Frame {
    frame_of(Surface::Panel, RADIUS_LG)
}

/// Glass cards outside the call (preview form): [`Surface::Glass`], radius 24.
pub fn glass_frame() -> Frame {
    frame_of(Surface::Glass, RADIUS_XL)
}

/// Dialogs: [`Surface::Dialog`], radius 24.
pub fn dialog_frame() -> Frame {
    frame_of(Surface::Dialog, RADIUS_XL)
}

/// Toasts, banners and notices: [`Surface::Toast`], radius 16.
pub fn toast_frame() -> Frame {
    frame_of(Surface::Toast, RADIUS)
}

/// The connection status bar under the header.
pub fn status_frame() -> Frame {
    Frame::new()
        .fill(STATUS_BAR_BG)
        .stroke(Stroke::new(1.0, STATUS_BAR_BORDER))
        .corner_radius(radius_of(RADIUS))
        .shadow(Surface::Toast.shadow())
}

/// Alerts (`.alert-error`): danger tint and border; text in [`DANGER_TEXT`].
pub fn alert_frame() -> Frame {
    Frame::new()
        .fill(ALERT_BG)
        .stroke(Stroke::new(1.0, rgba(0xff6b8a59)))
        .corner_radius(radius_of(RADIUS_SM))
        .inner_margin(Margin::symmetric(14, 10))
}
const ALERT_BG: Color32 = rgba(0xff6b8a29);

pub fn apply(ctx: &egui::Context) {
    ctx.set_visuals_of(egui::Theme::Dark, visuals());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, font(10.0)),
            (TextStyle::Body, font(12.0)),
            (TextStyle::Button, font(12.0)),
            (TextStyle::Heading, font(18.0)),
            (TextStyle::Monospace, FontId::new(11.0, FontFamily::Monospace)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(14.0, 8.0);
        style.spacing.interact_size.y = 30.0;
        style.animation_time = 0.12;
    });
}

fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    // The background is painted by `paint_background`; panels stay transparent.
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = PANEL_SOLID;
    v.window_stroke = Stroke::new(1.0, GLASS_BORDER_STRONG);
    v.window_corner_radius = radius_of(RADIUS);
    v.window_shadow = Shadow { offset: [0, 16], blur: 40, spread: 0, color: Color32::from_black_alpha(120) };
    v.popup_shadow = Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(110) };
    v.menu_corner_radius = radius_of(RADIUS_SM);
    v.extreme_bg_color = rgb(0x0a0e22);
    v.text_edit_bg_color = Some(FIELD);
    v.faint_bg_color = white(4);
    v.override_text_color = None;
    v.weak_text_color = Some(TEXT_MUTED);
    v.hyperlink_color = ACCENT_TEXT;
    v.warn_fg_color = WARNING_TEXT;
    v.error_fg_color = DANGER_TEXT;
    // Selected text and list entries: indigo tint; the stroke also outlines a focused text field.
    v.selection.bg_fill = rgba(0x7c8cff73);
    v.selection.stroke = focus_stroke();
    let r = radius_of(RADIUS_SM);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.bg_stroke = Stroke::new(1.0, LINE_SOFT);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = GLASS;
    w.inactive.weak_bg_fill = GLASS;
    w.inactive.bg_stroke = Stroke::new(1.0, FIELD_BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = GLASS_HOVER;
    w.hovered.weak_bg_fill = GLASS_HOVER;
    w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    w.hovered.bg_stroke = Stroke::new(1.0, white(50));
    w.hovered.corner_radius = r;
    // egui shows keyboard focus with the "active" visuals: make it clearly visible.
    w.active.bg_fill = ACCENT_SOFT;
    w.active.weak_bg_fill = ACCENT_SOFT;
    w.active.fg_stroke = Stroke::new(1.0, TEXT);
    w.active.bg_stroke = focus_stroke();
    w.active.corner_radius = r;
    w.open.bg_fill = GLASS_HOVER;
    w.open.weak_bg_fill = GLASS_HOVER;
    w.open.fg_stroke = Stroke::new(1.0, TEXT);
    w.open.bg_stroke = Stroke::new(1.0, white(50));
    w.open.corner_radius = r;
    v
}

#[cfg(test)]
mod tests {
    //! WCAG 2.1 contrast of the key text/background pairs. Translucent surfaces are
    //! composited (in gamma space, like CSS and egui) over the brightest points of the
    //! background: the end of the gradient under each colour field at its strongest.
    use super::*;

    fn channel(c: u8) -> f64 {
        let c = c as f64 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    }

    fn luminance(c: Color32) -> f64 {
        assert_eq!(c.a(), 255, "contrast needs an opaque colour");
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn over(base: Color32, layer: Color32) -> Color32 {
        base.blend(layer)
    }

    /// The brightest points of the window background.
    fn backgrounds() -> Vec<(&'static str, Color32)> {
        vec![
            ("deep", BG_DEEP),
            ("mid", BG_MID),
            ("indigo field", over(BG_MID, FIELD_INDIGO)),
            ("violet field", over(BG_MID, FIELD_VIOLET)),
            ("cyan field", over(BG_MID, FIELD_CYAN)),
        ]
    }

    struct Report(Vec<(f64, String)>);

    impl Report {
        fn check(&mut self, what: &str, fg: Color32, bg: Color32, min: f64) {
            let ratio = contrast(fg, bg);
            assert!(ratio >= min, "{what}: {ratio:.2} < {min}");
            self.0.push((ratio, what.to_owned()));
        }
    }

    #[test]
    fn text_meets_wcag_aa() {
        let mut r = Report(Vec::new());
        for (name, bg) in backgrounds() {
            // Text straight on the background (start page, headings, notes).
            for (label, fg) in [
                ("text", TEXT),
                ("muted", TEXT_MUTED),
                ("label", LABEL),
                ("accent text", ACCENT_TEXT),
                ("danger text", DANGER_TEXT),
                ("danger", DANGER),
                ("success", SUCCESS),
                ("warning text", WARNING_TEXT),
            ] {
                r.check(&format!("{label} on {name}"), fg, bg, 4.5);
            }
            r.check(&format!("focus ring on {name}"), FOCUS, bg, 3.0);
            // Glass surfaces and their hover/active states.
            for (surface, fill) in [("glass", GLASS_STRONG), ("panel", PANEL), ("toast", TOAST_BG), ("status bar", STATUS_BAR_BG)] {
                let s = over(bg, fill);
                r.check(&format!("text on {surface} over {name}"), TEXT, s, 4.5);
                r.check(&format!("muted on {surface} over {name}"), TEXT_MUTED, s, 4.5);
                r.check(&format!("accent text on {surface} over {name}"), ACCENT_TEXT, s, 4.5);
                r.check(&format!("danger text on {surface} over {name}"), DANGER_TEXT, s, 4.5);
                r.check(&format!("text on hover over {surface} over {name}"), TEXT, over(s, GLASS_PRESS), 4.5);
                r.check(&format!("off toggle over {surface} over {name}"), TOOLBAR_OFF_FG, over(s, TOOLBAR_OFF_BG), 4.5);
                r.check(&format!("active toggle over {surface} over {name}"), TOOLBAR_ACTIVE_FG, over(s, TOOLBAR_ACTIVE_BG), 4.5);
                r.check(&format!("muted in a field over {surface} over {name}"), TEXT_MUTED, over(s, FIELD), 4.5);
                r.check(&format!("alert text over {surface} over {name}"), DANGER_TEXT, over(s, ALERT_BG), 4.5);
                r.check(&format!("field border over {surface} over {name}"), over(s, FIELD_BORDER), s, 3.0);
                r.check(&format!("focus ring over {surface} over {name}"), FOCUS, s, 3.0);
                r.check(&format!("speaking border over {surface} over {name}"), SPEAKING, s, 3.0);
            }
            // Chat messages (only in the panel).
            let panel = over(bg, PANEL);
            for (bubble, fill) in [("own", CHAT_OWN), ("other", CHAT_OTHER)] {
                let b = over(panel, fill);
                r.check(&format!("text in {bubble} chat message over {name}"), TEXT, b, 4.5);
                r.check(&format!("muted in {bubble} chat message over {name}"), TEXT_MUTED, b, 4.5);
            }
        }
        // Dialogs over the dimmed window, also over a white video behind the backdrop.
        for (name, behind) in backgrounds().into_iter().chain([("white video", Color32::WHITE)]) {
            let d = over(over(behind, backdrop()), DIALOG);
            r.check(&format!("dialog title over {name}"), DIALOG_TITLE, d, 4.5);
            r.check(&format!("dialog text over {name}"), DIALOG_TEXT, d, 4.5);
            r.check(&format!("danger text in dialog over {name}"), DANGER_TEXT, d, 4.5);
            r.check(&format!("selected entry in dialog over {name}"), DIALOG_TITLE, over(d, ACCENT_SOFT), 4.5);
            r.check(&format!("field border in dialog over {name}"), over(d, FIELD_BORDER), d, 3.0);
            r.check(&format!("focus ring in dialog over {name}"), FOCUS, d, 3.0);
        }
        // Text on filled buttons and badges.
        for (name, fill) in [("accent", ACCENT), ("accent 2", ACCENT_2)] {
            r.check(&format!("on-accent on {name}"), ON_ACCENT, fill, 4.5);
            r.check(&format!("on-accent on hovered {name}"), ON_ACCENT, fill.lerp_to_gamma(Color32::WHITE, 0.08), 4.5);
        }
        r.check("white on leave button", Color32::WHITE, DANGER_STRONG, 4.5);
        r.check("white on hovered leave button", Color32::WHITE, DANGER_STRONG_HOVER, 4.5);
        r.check("host badge", ON_WARNING, WARNING, 4.5);
        // Pills over video: readable on a white, grey and black picture.
        for (name, video) in [("white video", Color32::WHITE), ("grey video", Color32::from_gray(128)), ("black video", Color32::BLACK)] {
            r.check(&format!("name pill on {name}"), NAME_TEXT, over(video, PILL_ON_VIDEO), 4.5);
        }
        // Initials on avatars.
        r.check("avatar initial (indigo end)", AVATAR_TEXT, over(AVATAR_BASE, AVATAR_FROM), 4.5);
        r.check("avatar initial (violet end)", AVATAR_TEXT, over(AVATAR_BASE, AVATAR_TO), 4.5);
        r.check("participant avatar initial", ROW_AVATAR_TEXT, ROW_AVATAR, 4.5);
        r.0.sort_by(|a, b| a.0.total_cmp(&b.0));
        println!("{} pairs checked; the ten lowest:", r.0.len());
        for (ratio, what) in r.0.iter().take(10) {
            println!("{ratio:6.2}  {what}");
        }
    }

    #[test]
    fn gradient_rect_reaches_both_colours() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 40.0));
        let Shape::Mesh(mesh) = gradient_rect(rect, 20.0, 90.0, ACCENT, ACCENT_2) else { panic!("mesh expected") };
        let opaque = || mesh.vertices.iter().filter(|v| v.color.a() == 255);
        let left = opaque().min_by(|a, b| a.pos.x.total_cmp(&b.pos.x)).unwrap();
        let right = opaque().max_by(|a, b| a.pos.x.total_cmp(&b.pos.x)).unwrap();
        assert!(left.color.r().abs_diff(ACCENT.r()) <= 3, "{:?}", left.color);
        assert!(right.color.g().abs_diff(ACCENT_2.g()) <= 3, "{:?}", right.color);
        assert!(mesh.is_valid());
    }
}

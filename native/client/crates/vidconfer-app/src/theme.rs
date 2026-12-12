//! Colours and style taken from the web client (apps/web/src/styles/conference.css, base.css).

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// `#rrggbbaa` as in the CSS (unmultiplied alpha).
fn rgba(hex: u32) -> Color32 {
    Color32::from_rgba_unmultiplied((hex >> 24) as u8, (hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const BG: Color32 = rgb(0x122520);
pub const TEXT: Color32 = rgb(0xe6ecdf);
pub const BRAND_TEXT: Color32 = rgb(0xe4ecde);
pub const BRAND_ICON_BG: Color32 = rgb(0x2a493a);
pub const ACCENT: Color32 = rgb(0xd0ef9c);
pub const MUTED: Color32 = rgb(0x8fa58a);
pub const STATUS_DOT: Color32 = rgb(0xb4d592);
pub const TITLE_DIVIDER: Color32 = rgb(0x61775d);
pub const BADGE_BG: Color32 = rgb(0x1d3529);
pub const BADGE_TEXT: Color32 = rgb(0xa4c384);
pub const STATUS_BAR_BG: Color32 = rgb(0x354630);
pub const STATUS_BAR_TEXT: Color32 = rgb(0xcbdab9);
pub const STATUS_BAR_BORDER: Color32 = rgb(0x5d754d);

pub const TILE_BG: Color32 = rgb(0x254337);
pub const VIDEO_BG: Color32 = rgb(0x20372a);
pub const SCREEN_BG: Color32 = rgb(0x0d1a12);
pub const SPEAKING: Color32 = rgb(0xbddb8d);
pub const AVATAR_SPACE: Color32 = rgb(0x2c4a3c);
pub const AVATAR: Color32 = rgb(0x5d785b);
pub const AVATAR_TEXT: Color32 = rgb(0xe2ecd9);
pub const NAME_TEXT: Color32 = rgb(0xedf4e6);
pub const MIC_ON_BG: Color32 = rgb(0x446335);
pub const MIC_ON_FG: Color32 = rgb(0xe0efca);
pub const MIC_OFF_FG: Color32 = rgb(0xc2cebb);
pub const SELF_TEXT: Color32 = rgb(0xd7e4cb);
pub const SHARED_HEADER: Color32 = rgb(0xa9c18e);
pub const STOP_TEXT: Color32 = rgb(0xffded3);

pub const TOOLBAR_BG: Color32 = rgb(0x162b22);
pub const TOOLBAR_FG: Color32 = rgb(0xbfd0b2);
pub const TOOLBAR_HOVER_BG: Color32 = rgb(0x2b4633);
pub const TOOLBAR_HOVER_FG: Color32 = rgb(0xe0efcd);
pub const TOOLBAR_OFF_BG: Color32 = rgb(0x354a38);
pub const TOOLBAR_OFF_FG: Color32 = rgb(0xd0d8c7);
pub const TOOLBAR_ACTIVE_BG: Color32 = rgb(0x4c6635);
pub const TOOLBAR_ACTIVE_FG: Color32 = rgb(0xe0f0bf);
pub const LEAVE: Color32 = rgb(0xb84840);
pub const LEAVE_HOVER: Color32 = rgb(0xc6534c);
pub const END_ROOM: Color32 = rgb(0xc1a293);
pub const END_ROOM_HOVER: Color32 = rgb(0xf2cec1);

pub const PANEL_BG: Color32 = rgb(0x1b3025);
pub const ROW_TEXT: Color32 = rgb(0xbfceb0);
pub const ROW_SUB: Color32 = rgb(0x7f9770);
pub const ROW_AVATAR: Color32 = rgb(0x42593b);
pub const ROW_AVATAR_TEXT: Color32 = rgb(0xc8d8b9);
pub const COUNT: Color32 = rgb(0x879d78);
pub const REMOVE: Color32 = rgb(0xbc9786);
pub const QUIET_PANEL_TEXT: Color32 = rgb(0xa7bd94);
pub const PRIMARY_TEXT: Color32 = rgb(0x16342b);
pub const PRIMARY_BORDER: Color32 = rgb(0xc6e68f);

pub const DIALOG_BG: Color32 = rgb(0xf9fbf5);
pub const DIALOG_BORDER: Color32 = rgb(0xdce5d6);
pub const DIALOG_TITLE: Color32 = rgb(0x24402f);
pub const DIALOG_TEXT: Color32 = rgb(0x788771);
pub const LINE: Color32 = rgb(0xdfe5da);
pub const QUIET_TEXT: Color32 = rgb(0x2e4d41);

pub const TOAST_BG: Color32 = rgb(0x2a4637);
pub const TOAST_BORDER: Color32 = rgb(0x587148);
pub const TOAST_TEXT: Color32 = rgb(0xedf5e6);

pub fn header_border() -> Color32 {
    rgba(0x9bb09318)
}
pub fn badge_border() -> Color32 {
    rgba(0x8faf7030)
}
pub fn tile_border() -> Color32 {
    rgba(0xa3b79317)
}
pub fn name_bg() -> Color32 {
    rgba(0x13291d75)
}
pub fn mic_off_bg() -> Color32 {
    rgba(0x152a2080)
}
pub fn self_bg() -> Color32 {
    rgba(0x203c3170)
}
pub fn self_border() -> Color32 {
    rgba(0xe1ebd522)
}
pub fn expand_bg() -> Color32 {
    rgba(0x12271c55)
}
pub fn toolbar_border() -> Color32 {
    rgba(0xa2b5921a)
}
pub fn divider() -> Color32 {
    rgba(0xa4ba8b25)
}
pub fn panel_border() -> Color32 {
    rgba(0x8ba57a22)
}
pub fn row_border() -> Color32 {
    rgba(0x94aa7e13)
}
pub fn quiet_panel_border() -> Color32 {
    rgba(0x5b754442)
}
pub fn stop_bg() -> Color32 {
    rgba(0x742f29b0)
}
pub fn stop_border() -> Color32 {
    rgba(0xc0807377)
}
pub fn backdrop() -> Color32 {
    rgba(0x11271f80)
}

/// Keyboard focus ring.
pub fn focus_stroke() -> Stroke {
    Stroke::new(2.0, ACCENT)
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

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
    v.panel_fill = BG;
    v.window_fill = BG;
    v.extreme_bg_color = rgb(0x0f1f19);
    v.override_text_color = None;
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = rgb(0x4c6635);
    v.selection.stroke = Stroke::new(1.5, ACCENT);
    let r = CornerRadius::same(10);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.bg_stroke = Stroke::new(1.0, header_border());
    w.inactive.bg_fill = rgb(0x203a2e);
    w.inactive.weak_bg_fill = rgb(0x203a2e);
    w.inactive.fg_stroke = Stroke::new(1.0, TOOLBAR_FG);
    w.inactive.corner_radius = r;
    w.hovered.bg_fill = TOOLBAR_HOVER_BG;
    w.hovered.weak_bg_fill = TOOLBAR_HOVER_BG;
    w.hovered.fg_stroke = Stroke::new(1.0, TOOLBAR_HOVER_FG);
    w.hovered.bg_stroke = Stroke::new(1.0, rgb(0x5b7544));
    w.hovered.corner_radius = r;
    // egui shows keyboard focus with the "active" visuals: make it clearly visible.
    w.active.bg_fill = TOOLBAR_ACTIVE_BG;
    w.active.weak_bg_fill = TOOLBAR_ACTIVE_BG;
    w.active.fg_stroke = Stroke::new(1.0, TOOLBAR_ACTIVE_FG);
    w.active.bg_stroke = focus_stroke();
    w.active.corner_radius = r;
    w.open.corner_radius = r;
    v
}

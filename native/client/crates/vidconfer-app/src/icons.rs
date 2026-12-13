//! Small line icons painted with egui shapes, modelled on the 24x24 icons of the web client.

use std::f32::consts::{FRAC_PI_4, PI, TAU};

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, pos2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Video,
    VideoOff,
    Mic,
    MicOff,
    Screen,
    Users,
    Link,
    Settings,
    Leave,
    Shield,
    Close,
    Info,
    Lock,
    Expand,
    Chat,
    Send,
    Trash,
    Refresh,
    Clock,
    SpeakerOff,
    Speaker,
    Whiteboard,
    Pen,
    Eraser,
    Undo,
    Download,
}

/// Paints `icon` into `rect` (the 24x24 design grid is scaled to the rect).
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 24.0;
    let o = rect.center() - eframe::egui::vec2(12.0 * s, 12.0 * s);
    let p = |x: f32, y: f32| pos2(o.x + x * s, o.y + y * s);
    let stroke = Stroke::new((2.0 * s).max(1.0), color);
    let line = |a: Pos2, b: Pos2| painter.line_segment([a, b], stroke);
    let path = |pts: Vec<Pos2>, closed: bool| {
        if closed {
            painter.add(Shape::closed_line(pts, stroke));
        } else {
            painter.add(Shape::line(pts, stroke));
        }
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<Pos2> {
        let n = 16;
        (0..=n)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / n as f32;
                p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };
    let rrect = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        painter.rect_stroke(
            Rect::from_min_max(p(x0, y0), p(x1, y1)),
            r * s,
            stroke,
            eframe::egui::StrokeKind::Middle,
        );
    };
    match icon {
        Icon::Video | Icon::VideoOff => {
            rrect(2.0, 6.0, 16.0, 18.0, 2.0);
            path(vec![p(16.0, 10.5), p(22.0, 7.0), p(22.0, 17.0), p(16.0, 13.5)], false);
            if icon == Icon::VideoOff {
                line(p(2.0, 2.0), p(22.0, 22.0));
            }
        }
        Icon::Mic | Icon::MicOff => {
            rrect(9.0, 2.0, 15.0, 14.0, 3.0);
            path(arc(12.0, 10.0, 7.0, 0.0, PI), false);
            line(p(12.0, 17.0), p(12.0, 21.0));
            line(p(8.5, 21.0), p(15.5, 21.0));
            if icon == Icon::MicOff {
                line(p(2.0, 2.0), p(22.0, 22.0));
            }
        }
        Icon::Screen => {
            rrect(2.0, 3.0, 22.0, 16.0, 2.0);
            line(p(12.0, 16.0), p(12.0, 21.0));
            line(p(8.0, 21.0), p(16.0, 21.0));
        }
        Icon::Users => {
            path(arc(9.0, 7.5, 4.0, 0.0, TAU), true);
            path(arc(9.0, 21.0, 7.0, PI, TAU), false);
            path(arc(16.5, 8.0, 3.0, -PI * 0.5, PI * 0.5), false);
            path(arc(16.5, 21.0, 6.0, PI * 1.5, TAU), false);
        }
        Icon::Link => {
            path(arc(8.5, 15.5, 4.5, PI * 0.25, PI * 1.75), false);
            path(arc(15.5, 8.5, 4.5, PI * 1.25, PI * 2.75), false);
            line(p(9.5, 14.5), p(14.5, 9.5));
        }
        Icon::Settings => {
            path(arc(12.0, 12.0, 3.0, 0.0, TAU), true);
            path(arc(12.0, 12.0, 7.0, 0.0, TAU), true);
            for k in 0..8 {
                let a = k as f32 * FRAC_PI_4;
                line(p(12.0 + 7.0 * a.cos(), 12.0 + 7.0 * a.sin()), p(12.0 + 10.0 * a.cos(), 12.0 + 10.0 * a.sin()));
            }
        }
        Icon::Leave => {
            path(vec![p(9.0, 21.0), p(5.0, 21.0), p(5.0, 3.0), p(9.0, 3.0)], false);
            path(vec![p(16.0, 17.0), p(21.0, 12.0), p(16.0, 7.0)], false);
            line(p(21.0, 12.0), p(9.0, 12.0));
        }
        Icon::Shield => path(
            vec![
                p(12.0, 2.0),
                p(20.0, 5.0),
                p(20.0, 11.0),
                p(17.0, 17.0),
                p(12.0, 22.0),
                p(7.0, 17.0),
                p(4.0, 11.0),
                p(4.0, 5.0),
            ],
            true,
        ),
        Icon::Close => {
            line(p(6.0, 6.0), p(18.0, 18.0));
            line(p(18.0, 6.0), p(6.0, 18.0));
        }
        Icon::Info => {
            path(arc(12.0, 12.0, 10.0, 0.0, TAU), true);
            line(p(12.0, 11.0), p(12.0, 16.5));
            painter.circle_filled(p(12.0, 7.5), 1.3 * s, color);
        }
        Icon::Lock => {
            rrect(5.0, 11.0, 19.0, 21.0, 2.0);
            path(arc(12.0, 7.5, 4.0, PI, TAU), false);
            line(p(8.0, 7.5), p(8.0, 11.0));
            line(p(16.0, 7.5), p(16.0, 11.0));
        }
        Icon::Expand => {
            path(vec![p(15.0, 3.0), p(21.0, 3.0), p(21.0, 9.0)], false);
            path(vec![p(9.0, 21.0), p(3.0, 21.0), p(3.0, 15.0)], false);
            line(p(21.0, 3.0), p(14.0, 10.0));
            line(p(3.0, 21.0), p(10.0, 14.0));
        }
        Icon::Chat => {
            path(vec![p(4.0, 4.0), p(20.0, 4.0), p(20.0, 16.0), p(9.0, 16.0), p(4.0, 20.0)], true);
        }
        Icon::Send => {
            path(vec![p(3.0, 11.0), p(21.0, 3.0), p(13.0, 21.0), p(11.0, 13.0)], true);
            line(p(11.0, 13.0), p(21.0, 3.0));
        }
        Icon::Trash => {
            line(p(4.0, 6.0), p(20.0, 6.0));
            path(vec![p(6.0, 6.0), p(7.0, 21.0), p(17.0, 21.0), p(18.0, 6.0)], false);
            path(vec![p(9.0, 6.0), p(9.0, 3.0), p(15.0, 3.0), p(15.0, 6.0)], false);
        }
        Icon::Refresh => {
            path(arc(12.0, 12.0, 8.0, -PI * 0.4, PI * 1.5), false);
            path(vec![p(16.5, 2.5), p(15.0, 5.6), p(18.6, 6.6)], false);
        }
        Icon::Clock => {
            path(arc(12.0, 12.0, 9.0, 0.0, TAU), true);
            path(vec![p(12.0, 7.0), p(12.0, 12.0), p(15.5, 14.0)], false);
        }
        Icon::Speaker => {
            path(vec![p(3.0, 9.0), p(7.0, 9.0), p(12.0, 5.0), p(12.0, 19.0), p(7.0, 15.0), p(3.0, 15.0)], true);
            path(arc(13.0, 12.0, 4.0, -PI * 0.3, PI * 0.3), false);
            path(arc(13.0, 12.0, 8.0, -PI * 0.3, PI * 0.3), false);
        }
        Icon::SpeakerOff => {
            path(vec![p(3.0, 9.0), p(7.0, 9.0), p(12.0, 5.0), p(12.0, 19.0), p(7.0, 15.0), p(3.0, 15.0)], true);
            line(p(16.0, 9.0), p(22.0, 15.0));
            line(p(22.0, 9.0), p(16.0, 15.0));
        }
        // The whiteboard icons follow Icon.vue's paths.
        Icon::Whiteboard => {
            rrect(3.0, 4.0, 21.0, 16.0, 0.5);
            line(p(12.0, 16.0), p(12.0, 19.0));
            path(vec![p(8.0, 21.0), p(12.0, 19.0), p(16.0, 21.0)], false);
            path(vec![p(7.0, 12.0), p(10.0, 9.0), p(12.0, 11.0), p(16.0, 7.0)], false);
        }
        Icon::Pen => {
            path(vec![p(4.0, 20.0), p(5.0, 16.0), p(16.0, 5.0), p(19.0, 8.0), p(8.0, 19.0)], true);
            line(p(14.0, 7.0), p(17.0, 10.0));
        }
        Icon::Eraser => {
            line(p(8.0, 20.0), p(20.0, 20.0));
            path(vec![p(4.0, 15.0), p(13.0, 5.0), p(20.0, 12.0), p(12.0, 20.0), p(8.0, 20.0)], true);
            line(p(9.0, 9.0), p(16.0, 16.0));
        }
        Icon::Undo => {
            path(vec![p(9.0, 14.0), p(4.0, 9.0), p(9.0, 4.0)], false);
            line(p(4.0, 9.0), p(14.0, 9.0));
            path(arc(14.0, 15.0, 6.0, -PI * 0.5, PI * 0.5), false);
            line(p(14.0, 21.0), p(11.0, 21.0));
        }
        Icon::Download => {
            line(p(12.0, 3.0), p(12.0, 15.0));
            path(vec![p(7.0, 10.0), p(12.0, 15.0), p(17.0, 10.0)], false);
            path(vec![p(3.0, 15.0), p(3.0, 21.0), p(21.0, 21.0), p(21.0, 15.0)], false);
        }
    }
}
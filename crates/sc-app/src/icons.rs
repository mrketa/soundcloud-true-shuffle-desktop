use iced::mouse;
use iced::widget::canvas::{Frame, Geometry, Path, Program, Stroke};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

use crate::theme::BG_BASE;

/// Minimal brand mark matching the tray icon (#090a0c disc + accent ring + play triangle).
pub struct BrandMark {
    pub accent: Color,
}

impl<M> Program<M> for BrandMark {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let side = bounds.width.min(bounds.height);
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let r = side * 0.44;

        frame.fill(&Path::circle(center, r), BG_BASE);
        frame.stroke(
            &Path::circle(center, r),
            Stroke::default().with_color(self.accent).with_width(1.6),
        );

        let tri = Path::new(|b| {
            b.move_to(Point::new(center.x - r * 0.28, center.y - r * 0.42));
            b.line_to(Point::new(center.x + r * 0.44, center.y));
            b.line_to(Point::new(center.x - r * 0.28, center.y + r * 0.42));
            b.close();
        });
        frame.fill(&tri, self.accent);

        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Heart,
}

/// Lightweight vector icon canvas used exclusively on static chrome (player bar / mini-player).
pub struct TransportIcon {
    pub kind: IconKind,
    pub color: Color,
}

impl<M> Program<M> for TransportIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        let cx = w * 0.5;
        let cy = h * 0.5;
        let s = w.min(h);
        let stroke = Stroke::default().with_color(self.color).with_width(1.5);

        match self.kind {
            IconKind::Play => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.26, cy - s * 0.36));
                    b.line_to(Point::new(cx + s * 0.36, cy));
                    b.line_to(Point::new(cx - s * 0.26, cy + s * 0.36));
                    b.close();
                });
                frame.fill(&p, self.color);
            }
            IconKind::Pause => {
                let bw = (s * 0.2).max(2.0);
                let bh = (s * 0.68).max(6.0);
                let gap = (s * 0.14).max(2.0);
                frame.fill(
                    &Path::rectangle(Point::new(cx - gap * 0.5 - bw, cy - bh * 0.5), Size::new(bw, bh)),
                    self.color,
                );
                frame.fill(
                    &Path::rectangle(Point::new(cx + gap * 0.5, cy - bh * 0.5), Size::new(bw, bh)),
                    self.color,
                );
            }
            IconKind::Prev => {
                let bar_w = (s * 0.14).max(1.8);
                let bh = s * 0.64;
                frame.fill(
                    &Path::rectangle(Point::new(cx - s * 0.36, cy - bh * 0.5), Size::new(bar_w, bh)),
                    self.color,
                );
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.34, cy - s * 0.32));
                    b.line_to(Point::new(cx - s * 0.18, cy));
                    b.line_to(Point::new(cx + s * 0.34, cy + s * 0.32));
                    b.close();
                });
                frame.fill(&p, self.color);
            }
            IconKind::Next => {
                let bar_w = (s * 0.14).max(1.8);
                let bh = s * 0.64;
                frame.fill(
                    &Path::rectangle(Point::new(cx + s * 0.36 - bar_w, cy - bh * 0.5), Size::new(bar_w, bh)),
                    self.color,
                );
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.34, cy - s * 0.32));
                    b.line_to(Point::new(cx + s * 0.18, cy));
                    b.line_to(Point::new(cx - s * 0.34, cy + s * 0.32));
                    b.close();
                });
                frame.fill(&p, self.color);
            }
            IconKind::Shuffle => {
                let l = cx - s * 0.38;
                let r = cx + s * 0.38;
                let t = cy - s * 0.24;
                let b_y = cy + s * 0.24;
                let p1 = Path::new(|p| {
                    p.move_to(Point::new(l, t));
                    p.line_to(Point::new(cx - s * 0.08, t));
                    p.line_to(Point::new(cx + s * 0.12, b_y));
                    p.line_to(Point::new(r, b_y));
                });
                let p2 = Path::new(|p| {
                    p.move_to(Point::new(l, b_y));
                    p.line_to(Point::new(cx - s * 0.08, b_y));
                    p.line_to(Point::new(cx + s * 0.12, t));
                    p.line_to(Point::new(r, t));
                });
                frame.stroke(&p1, stroke);
                frame.stroke(&p2, stroke);
                // Small arrowheads on the right.
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, t - s * 0.12), Point::new(r, t)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, t + s * 0.12), Point::new(r, t)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, b_y - s * 0.12), Point::new(r, b_y)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, b_y + s * 0.12), Point::new(r, b_y)),
                    stroke,
                );
            }
            IconKind::Heart => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx, cy + s * 0.34));
                    b.bezier_curve_to(
                        Point::new(cx - s * 0.46, cy + s * 0.04),
                        Point::new(cx - s * 0.42, cy - s * 0.38),
                        Point::new(cx, cy - s * 0.14),
                    );
                    b.bezier_curve_to(
                        Point::new(cx + s * 0.42, cy - s * 0.38),
                        Point::new(cx + s * 0.46, cy + s * 0.04),
                        Point::new(cx, cy + s * 0.34),
                    );
                });
                frame.stroke(&p, stroke);
            }
        }

        vec![frame.into_geometry()]
    }
}

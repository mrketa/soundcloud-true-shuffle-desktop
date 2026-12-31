use std::cell::Cell;

use iced::alignment::Vertical;
use iced::mouse;
use iced::widget::canvas::{
    Action, Cache, Event, Geometry, LineCap, LineDash, LineJoin, Path, Program, Stroke, Text,
    gradient,
};
use iced::widget::text::Alignment as TextAlignment;
use iced::{Color, Point, Rectangle, Renderer, Size, Theme, window};

use crate::theme::{FONT_MEDIUM, FONT_SEMIBOLD, palette_of};

fn color_key(c: Color) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

fn finite_clamp(v: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        fallback
    }
}

pub const BAND_SHORT_LABELS: [&str; 5] = ["80", "250", "1k", "4k", "12k"];
pub const LEFT_PAD: f32 = 52.0;
pub const RIGHT_PAD: f32 = 34.0;
pub const TOP_PAD: f32 = 28.0;
pub const BOTTOM_PAD: f32 = 34.0;
pub const POINT_RADIUS: f32 = 5.5;
pub const HIT_RADIUS: f32 = 20.0;
const LANE_HIT_HALF_W: f32 = 24.0;

pub fn band_point(bounds: Size, idx: usize, db: f32) -> Point {
    let i = idx.min(4);
    let plot_w = (bounds.width - LEFT_PAD - RIGHT_PAD).max(1.0);
    let plot_h = (bounds.height - TOP_PAD - BOTTOM_PAD).max(1.0);
    let x = LEFT_PAD + (i as f32 / 4.0) * plot_w;
    let clamped = finite_clamp(db, -12.0, 12.0, 0.0);
    let norm = (12.0 - clamped) / 24.0;
    let y = TOP_PAD + norm * plot_h;
    Point::new(x, y)
}

pub fn y_to_db_snapped(bounds: Size, y: f32) -> f32 {
    if !y.is_finite() {
        return 0.0;
    }
    let plot_h = (bounds.height - TOP_PAD - BOTTOM_PAD).max(1.0);
    let norm = finite_clamp((y - TOP_PAD) / plot_h, 0.0, 1.0, 0.5);
    let raw = 12.0 - norm * 24.0;
    finite_clamp((raw * 2.0).round() * 0.5, -12.0, 12.0, 0.0)
}

pub fn hit_test_band(bounds: Size, bands_db: [f32; 5], pos: Point) -> Option<usize> {
    let mut best_point: Option<(usize, f32)> = None;
    for (idx, &db) in bands_db.iter().enumerate() {
        let p = band_point(bounds, idx, db);
        let dist = ((pos.x - p.x).powi(2) + (pos.y - p.y).powi(2)).sqrt();
        if dist <= HIT_RADIUS && best_point.is_none_or(|(_, d)| dist < d) {
            best_point = Some((idx, dist));
        }
    }
    if let Some((idx, _)) = best_point {
        return Some(idx);
    }

    let plot_bot = (bounds.height - BOTTOM_PAD).max(TOP_PAD + 1.0);
    if pos.y < TOP_PAD - 12.0 || pos.y > plot_bot + 12.0 {
        return None;
    }
    let mut best_lane: Option<(usize, f32)> = None;
    for (idx, &db) in bands_db.iter().enumerate() {
        let p = band_point(bounds, idx, db);
        let dx = (pos.x - p.x).abs();
        if dx <= LANE_HIT_HALF_W && best_lane.is_none_or(|(_, d)| dx < d) {
            best_lane = Some((idx, dx));
        }
    }
    best_lane.map(|(idx, _)| idx)
}

pub fn format_db_compact(db: f32) -> String {
    let safe = finite_clamp(db, -12.0, 12.0, 0.0);
    let rounded = (safe * 2.0).round() * 0.5;
    if rounded.abs() < 0.01 {
        "0".to_string()
    } else if (rounded.fract()).abs() < 0.01 {
        if rounded > 0.0 {
            format!("+{:.0}", rounded)
        } else {
            format!("{:.0}", rounded)
        }
    } else if rounded > 0.0 {
        format!("+{:.1}", rounded)
    } else {
        format!("{:.1}", rounded)
    }
}

pub struct EqCurveEditor<M> {
    pub bands_db: [f32; 5],
    pub enabled: bool,
    pub accent: Color,
    pub on_band_change: fn(usize, f32) -> M,
}

type EqCacheKey = (u32, u32, [u32; 5], Option<usize>, Option<usize>, u32, u32);

pub struct EqEditorState {
    dragging_band: Option<usize>,
    cache: Cache,
    last_key: Cell<EqCacheKey>,
}

impl Default for EqEditorState {
    fn default() -> Self {
        Self {
            dragging_band: None,
            cache: Cache::new(),
            last_key: Cell::new((0, 0, [0; 5], None, None, 0, 0)),
        }
    }
}

impl<M> Program<M> for EqCurveEditor<M> {
    type State = EqEditorState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        match event {
            Event::Window(window::Event::Unfocused) => {
                state.dragging_band = None;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds)
                    && let Some(idx) = hit_test_band(bounds.size(), self.bands_db, pos)
                {
                    state.dragging_band = Some(idx);
                    let db = y_to_db_snapped(bounds.size(), pos.y);
                    return Some(Action::publish((self.on_band_change)(idx, db)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    for (idx, &db) in self.bands_db.iter().enumerate() {
                        let p = band_point(bounds.size(), idx, db);
                        let dist = ((pos.x - p.x).powi(2) + (pos.y - p.y).powi(2)).sqrt();
                        if dist <= HIT_RADIUS {
                            return Some(
                                Action::publish((self.on_band_change)(idx, 0.0)).and_capture(),
                            );
                        }
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(idx) = state.dragging_band
                    && let Some(pos) = cursor.position()
                {
                    let db = y_to_db_snapped(bounds.size(), pos.y - bounds.y);
                    return Some(Action::publish((self.on_band_change)(idx, db)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging_band.take().is_some() {
                    return Some(Action::capture());
                }
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let p_theme = palette_of(theme);
        let size = bounds.size();
        let hovered_band = cursor
            .position_in(bounds)
            .and_then(|pos| hit_test_band(size, self.bands_db, pos));
        let band_bits = self.bands_db.map(f32::to_bits);
        let key: EqCacheKey = (
            bounds.width.to_bits(),
            bounds.height.to_bits(),
            band_bits,
            state.dragging_band,
            hovered_band,
            color_key(self.accent),
            color_key(p_theme.bg_base) ^ u32::from(self.enabled),
        );
        if state.last_key.get() != key {
            state.cache.clear();
            state.last_key.set(key);
        }
        let geom = state.cache.draw(renderer, size, |frame| {
        let plot_top = TOP_PAD;
        let plot_bot = (size.height - BOTTOM_PAD).max(plot_top + 10.0);
        let zero_y = (plot_top + plot_bot) * 0.5;
        let left_x = LEFT_PAD - 16.0;
        let right_x = (size.width - RIGHT_PAD + 16.0).max(left_x + 10.0);

        let pts: [Point; 5] = [
            band_point(size, 0, self.bands_db[0]),
            band_point(size, 1, self.bands_db[1]),
            band_point(size, 2, self.bands_db[2]),
            band_point(size, 3, self.bands_db[3]),
            band_point(size, 4, self.bands_db[4]),
        ];

        // Vertical dashed frequency guide lines (matching browser extension 3/4 dash).
        let dash_stroke = Stroke {
            width: 1.0,
            line_dash: LineDash {
                segments: &[3.0, 4.0],
                offset: 0,
            },
            ..Stroke::default().with_color(p_theme.overlay(0.12))
        };
        for p in &pts {
            frame.stroke(
                &Path::line(Point::new(p.x, plot_top), Point::new(p.x, plot_bot)),
                dash_stroke,
            );
        }

        // Solid 0 dB center axis.
        frame.stroke(
            &Path::line(Point::new(left_x, zero_y), Point::new(right_x, zero_y)),
            Stroke::default()
                .with_color(p_theme.overlay(0.28))
                .with_width(1.0),
        );

        // Left Y-axis labels (+12, 0, -12).
        for (label, y) in [("+12", plot_top), ("0", zero_y), ("-12", plot_bot)] {
            frame.fill_text(Text {
                content: label.to_string(),
                position: Point::new(left_x - 8.0, y),
                color: p_theme.text_muted,
                size: 10.0.into(),
                font: FONT_MEDIUM,
                align_x: TextAlignment::Right,
                align_y: Vertical::Center,
                ..Text::default()
            });
        }

        // Smooth midpoint cubic-Bezier curve matching `equalizerGraphPath` in SC Trueshuffle.js.
        let curve_path = Path::new(|b| {
            b.move_to(pts[0]);
            for i in 1..5 {
                let prev = pts[i - 1];
                let curr = pts[i];
                let mid_x = (prev.x + curr.x) * 0.5;
                b.bezier_curve_to(Point::new(mid_x, prev.y), Point::new(mid_x, curr.y), curr);
            }
        });

        let area_path = Path::new(|b| {
            b.move_to(pts[0]);
            for i in 1..5 {
                let prev = pts[i - 1];
                let curr = pts[i];
                let mid_x = (prev.x + curr.x) * 0.5;
                b.bezier_curve_to(Point::new(mid_x, prev.y), Point::new(mid_x, curr.y), curr);
            }
            b.line_to(Point::new(pts[4].x, plot_bot));
            b.line_to(Point::new(pts[0].x, plot_bot));
            b.close();
        });

        let alpha_mul = if self.enabled { 1.0 } else { 0.35 };
        let fill_grad = gradient::Linear::new(Point::new(0.0, plot_top), Point::new(0.0, plot_bot))
            .add_stop(
                0.0,
                Color {
                    a: 0.14 * alpha_mul,
                    ..self.accent
                },
            )
            .add_stop(
                1.0,
                Color {
                    a: 0.01 * alpha_mul,
                    ..self.accent
                },
            );
        frame.fill(&area_path, fill_grad);

        let curve_stroke = Stroke::default()
            .with_color(Color {
                a: if self.enabled { 1.0 } else { 0.38 },
                ..self.accent
            })
            .with_width(2.5)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
        frame.stroke(&curve_path, curve_stroke);

        for (i, &db) in self.bands_db.iter().enumerate() {
            let p = pts[i];
            let is_hot = state.dragging_band == Some(i) || hovered_band == Some(i);

            if is_hot {
                frame.fill(
                    &Path::circle(p, 11.0),
                    Color {
                        a: 0.22,
                        ..self.accent
                    },
                );
            }

            frame.fill(
                &Path::circle(p, POINT_RADIUS + 2.2),
                Color {
                    a: if self.enabled || is_hot { 1.0 } else { 0.55 },
                    ..p_theme.text_primary
                },
            );
            frame.fill(
                &Path::circle(p, POINT_RADIUS),
                if is_hot {
                    p_theme.bg_base
                } else {
                    Color {
                        a: if self.enabled { 1.0 } else { 0.45 },
                        ..p_theme.accent
                    }
                },
            );

            // Live dB value label above point.
            frame.fill_text(Text {
                content: format_db_compact(db),
                position: Point::new(p.x, (p.y - 17.0).max(11.0)),
                color: if is_hot {
                    p_theme.text_primary
                } else {
                    Color {
                        a: if self.enabled { 0.80 } else { 0.45 },
                        ..p_theme.text_primary
                    }
                },
                size: 10.0.into(),
                font: FONT_SEMIBOLD,
                align_x: TextAlignment::Center,
                align_y: Vertical::Center,
                ..Text::default()
            });

            // Frequency label below axis.
            frame.fill_text(Text {
                content: BAND_SHORT_LABELS[i].to_string(),
                position: Point::new(p.x, plot_bot + 16.0),
                color: if is_hot { p_theme.text_primary } else { p_theme.text_muted },
                size: 11.0.into(),
                font: FONT_MEDIUM,
                align_x: TextAlignment::Center,
                align_y: Vertical::Center,
                ..Text::default()
            });
        }
        });

        vec![geom]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging_band.is_some() {
            return mouse::Interaction::ResizingVertically;
        }
        if let Some(pos) = cursor.position_in(bounds)
            && hit_test_band(bounds.size(), self.bands_db, pos).is_some()
        {
            return mouse::Interaction::ResizingVertically;
        }
        mouse::Interaction::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_gain_and_y_roundtrip_with_half_db_snapping_and_clamping() {
        let size = Size::new(560.0, 230.0);
        for target in [-12.0_f32, -5.5, 0.0, 2.5, 7.0, 12.0] {
            let p = band_point(size, 2, target);
            let back = y_to_db_snapped(size, p.y);
            assert!((back - target).abs() < 1e-4, "expected {target}, got {back}");
        }
        assert_eq!(y_to_db_snapped(size, -100.0), 12.0);
        assert_eq!(y_to_db_snapped(size, 999.0), -12.0);
        assert_eq!(format_db_compact(0.0), "0");
        assert_eq!(format_db_compact(5.5), "+5.5");
        assert_eq!(format_db_compact(-1.0), "-1");
        assert_eq!(format_db_compact(4.0), "+4");
    }

    #[test]
    fn eq_hit_test_finds_nearest_band_handle() {
        let size = Size::new(560.0, 230.0);
        let bands = [5.5, 2.5, 0.0, -1.0, 1.0];
        let p3 = band_point(size, 3, bands[3]);
        assert_eq!(hit_test_band(size, bands, Point::new(p3.x + 6.0, p3.y - 4.0)), Some(3));
        // Clicking anywhere in a band's vertical lane selects that band.
        assert_eq!(hit_test_band(size, bands, Point::new(p3.x + 8.0, TOP_PAD + 4.0)), Some(3));
        // Far away outside lane returns None.
        assert_eq!(hit_test_band(size, bands, Point::new(2.0, 2.0)), None);
    }

    #[test]
    fn eq_guards_non_finite_inputs() {
        let size = Size::new(560.0, 230.0);
        let p = band_point(size, 2, f32::NAN);
        assert!(p.x.is_finite() && p.y.is_finite());
        assert_eq!(y_to_db_snapped(size, f32::NAN), 0.0);
        assert_eq!(y_to_db_snapped(size, f32::INFINITY), 0.0);
        assert_eq!(format_db_compact(f32::NAN), "0");
    }
}

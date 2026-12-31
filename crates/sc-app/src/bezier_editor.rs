use std::cell::Cell;

use iced::mouse;
use iced::widget::canvas::{Action, Cache, Event, Geometry, Path, Program, Stroke, Text};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme, window};
use sc_audio::evaluate_crossfade_gains;
use sc_model::CrossfadeCurve;

use crate::theme::palette_of;

fn color_key(c: Color) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

fn finite_clamp01(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

pub const PLOT_PADDING: f32 = 18.0;
pub const HANDLE_RADIUS: f32 = 4.5;
pub const HIT_RADIUS: f32 = 14.0;
const CURVE_SAMPLES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BezierHandles {
    pub linked: bool,
    pub out_p1: (f32, f32),
    pub out_p2: (f32, f32),
    pub in_p1: (f32, f32),
    pub in_p2: (f32, f32),
}

pub fn handles_for_curve(curve: &CrossfadeCurve) -> BezierHandles {
    match *curve {
        CrossfadeCurve::Smooth => BezierHandles {
            linked: true,
            out_p1: (0.37, 0.0),
            out_p2: (0.63, 1.0),
            in_p1: (0.37, 0.0),
            in_p2: (0.63, 1.0),
        },
        CrossfadeCurve::Clean => BezierHandles {
            linked: true,
            out_p1: (0.42, 0.0),
            out_p2: (0.58, 1.0),
            in_p1: (0.42, 0.0),
            in_p2: (0.58, 1.0),
        },
        CrossfadeCurve::Dj => BezierHandles {
            linked: false,
            out_p1: (0.55, 0.10),
            out_p2: (0.85, 0.65),
            in_p1: (0.15, 0.35),
            in_p2: (0.45, 0.90),
        },
        CrossfadeCurve::CustomBezier {
            linked,
            out_p1,
            out_p2,
            in_p1,
            in_p2,
        } => BezierHandles {
            linked,
            out_p1,
            out_p2,
            in_p1,
            in_p2,
        },
    }
}

pub fn clamp_handle(x: f32, y: f32) -> (f32, f32) {
    (finite_clamp01(x, 0.5), finite_clamp01(y, 0.5))
}

/// Convert normalized curve handle `(x, y)` to screen coordinates inside `bounds`.
/// Incoming handles (`0`, `1`) sit directly in `(t, gain)` space.
/// Outgoing handles (`2`, `3`) sit in `(t, 1 - gain)` space because `evaluate_crossfade_gains`
/// computes `y_out = 1.0 - bezier(t, out_p1, out_p2)`.
pub fn handle_to_screen(bounds: Size, handle_idx: usize, pt: (f32, f32)) -> Point {
    let w = (bounds.width - PLOT_PADDING * 2.0).max(1.0);
    let h = (bounds.height - PLOT_PADDING * 2.0).max(1.0);
    let px = finite_clamp01(pt.0, 0.5);
    let py = finite_clamp01(pt.1, 0.5);
    let gain_y = if handle_idx >= 2 { 1.0 - py } else { py };
    Point::new(
        PLOT_PADDING + px * w,
        PLOT_PADDING + (1.0 - finite_clamp01(gain_y, 0.5)) * h,
    )
}

/// Convert screen cursor point into normalized handle `(x, y)` for `handle_idx`.
pub fn screen_to_handle(bounds: Size, handle_idx: usize, pos: Point) -> (f32, f32) {
    let w = (bounds.width - PLOT_PADDING * 2.0).max(1.0);
    let h = (bounds.height - PLOT_PADDING * 2.0).max(1.0);
    let t = finite_clamp01((pos.x - PLOT_PADDING) / w, 0.5);
    let gain = finite_clamp01(1.0 - (pos.y - PLOT_PADDING) / h, 0.5);
    let y = if handle_idx >= 2 { 1.0 - gain } else { gain };
    clamp_handle(t, y)
}

pub fn hit_test_handle(
    bounds: Size,
    handles: BezierHandles,
    pos: Point,
    hit_radius: f32,
) -> Option<usize> {
    let candidates: &[(usize, (f32, f32))] = if handles.linked {
        &[(0, handles.in_p1), (1, handles.in_p2)]
    } else {
        &[
            (0, handles.in_p1),
            (1, handles.in_p2),
            (2, handles.out_p1),
            (3, handles.out_p2),
        ]
    };
    let mut best: Option<(usize, f32)> = None;
    for &(idx, pt) in candidates {
        let p = handle_to_screen(bounds, idx, pt);
        let dx = pos.x - p.x;
        let dy = pos.y - p.y;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist <= hit_radius && best.is_none_or(|(_, d)| dist < d) {
            best = Some((idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

pub struct BezierEditor<'a, M> {
    pub curve: &'a CrossfadeCurve,
    pub accent: Color,
    pub on_drag: fn(usize, f32, f32) -> M,
}

type BezierCacheKey = (u32, u32, [u32; 8], Option<usize>, Option<usize>, bool, u32, u32);

pub struct BezierEditorState {
    dragging_handle: Option<usize>,
    cache: Cache,
    last_key: Cell<BezierCacheKey>,
}

impl Default for BezierEditorState {
    fn default() -> Self {
        Self {
            dragging_handle: None,
            cache: Cache::new(),
            last_key: Cell::new((0, 0, [0; 8], None, None, false, 0, 0)),
        }
    }
}

impl<M> Program<M> for BezierEditor<'_, M> {
    type State = BezierEditorState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        let handles = handles_for_curve(self.curve);
        match event {
            Event::Window(window::Event::Unfocused) => {
                state.dragging_handle = None;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds)
                    && let Some(idx) = hit_test_handle(bounds.size(), handles, pos, HIT_RADIUS)
                {
                    state.dragging_handle = Some(idx);
                    let (x, y) = screen_to_handle(bounds.size(), idx, pos);
                    return Some(Action::publish((self.on_drag)(idx, x, y)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(idx) = state.dragging_handle
                    && let Some(pos) = cursor.position()
                {
                    let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                    let (x, y) = screen_to_handle(bounds.size(), idx, local);
                    return Some(Action::publish((self.on_drag)(idx, x, y)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging_handle.take().is_some() {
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
        let handles = handles_for_curve(self.curve);
        let hovered = cursor
            .position_in(bounds)
            .and_then(|pos| hit_test_handle(bounds.size(), handles, pos, HIT_RADIUS));
        let h_bits = [
            handles.in_p1.0.to_bits(),
            handles.in_p1.1.to_bits(),
            handles.in_p2.0.to_bits(),
            handles.in_p2.1.to_bits(),
            handles.out_p1.0.to_bits(),
            handles.out_p1.1.to_bits(),
            handles.out_p2.0.to_bits(),
            handles.out_p2.1.to_bits(),
        ];
        let key: BezierCacheKey = (
            bounds.width.to_bits(),
            bounds.height.to_bits(),
            h_bits,
            state.dragging_handle,
            hovered,
            handles.linked,
            color_key(self.accent),
            color_key(p_theme.bg_base),
        );
        if state.last_key.get() != key {
            state.cache.clear();
            state.last_key.set(key);
        }
        let geom = state.cache.draw(renderer, bounds.size(), |frame| {
        let w = (bounds.width - PLOT_PADDING * 2.0).max(1.0);
        let h = (bounds.height - PLOT_PADDING * 2.0).max(1.0);

        // Plot surface background
        frame.fill(
            &Path::rectangle(Point::ORIGIN, bounds.size()),
            p_theme.bg_base,
        );

        // 4x4 grid lines
        let grid_stroke = Stroke::default()
            .with_color(p_theme.border_subtle)
            .with_width(1.0);
        for i in 0..=4 {
            let frac = i as f32 / 4.0;
            let x = PLOT_PADDING + frac * w;
            let y = PLOT_PADDING + frac * h;
            frame.stroke(&Path::line(Point::new(x, PLOT_PADDING), Point::new(x, PLOT_PADDING + h)), grid_stroke);
            frame.stroke(&Path::line(Point::new(PLOT_PADDING, y), Point::new(PLOT_PADDING + w, y)), grid_stroke);
        }

        // Axis labels
        frame.fill_text(Text {
            content: "1.0".to_string(),
            position: Point::new(2.0, PLOT_PADDING - 5.0),
            color: p_theme.text_muted,
            size: 9.0.into(),
            ..Default::default()
        });
        frame.fill_text(Text {
            content: "0.0".to_string(),
            position: Point::new(2.0, PLOT_PADDING + h - 5.0),
            color: p_theme.text_muted,
            size: 9.0.into(),
            ..Default::default()
        });
        let out_color = Color {
            a: 0.72,
            ..p_theme.text_primary
        };
        frame.fill_text(Text {
            content: "OUT".to_string(),
            position: Point::new(PLOT_PADDING + 4.0, PLOT_PADDING + 2.0),
            color: out_color,
            size: 9.0.into(),
            ..Default::default()
        });
        frame.fill_text(Text {
            content: "IN".to_string(),
            position: Point::new(PLOT_PADDING + w - 16.0, PLOT_PADDING + 2.0),
            color: self.accent,
            size: 9.0.into(),
            ..Default::default()
        });

        let to_pt = |t: f32, g: f32| {
            Point::new(
                PLOT_PADDING + finite_clamp01(t, 0.0) * w,
                PLOT_PADDING + (1.0 - finite_clamp01(g, 0.0)) * h,
            )
        };

        // Plot outgoing & incoming gain curves using the real DSP evaluator.
        let out_path = Path::new(|b| {
            for i in 0..=CURVE_SAMPLES {
                let t = i as f32 / CURVE_SAMPLES as f32;
                let (g_out, _) = evaluate_crossfade_gains(self.curve, t);
                let p = to_pt(t, g_out);
                if i == 0 {
                    b.move_to(p);
                } else {
                    b.line_to(p);
                }
            }
        });
        let in_path = Path::new(|b| {
            for i in 0..=CURVE_SAMPLES {
                let t = i as f32 / CURVE_SAMPLES as f32;
                let (_, g_in) = evaluate_crossfade_gains(self.curve, t);
                let p = to_pt(t, g_in);
                if i == 0 {
                    b.move_to(p);
                } else {
                    b.line_to(p);
                }
            }
        });
        frame.stroke(
            &out_path,
            Stroke::default().with_color(out_color).with_width(2.0),
        );
        frame.stroke(
            &in_path,
            Stroke::default().with_color(self.accent).with_width(2.0),
        );

        // Draw tangent guides & draggable handles
        let in_p1_px = handle_to_screen(bounds.size(), 0, handles.in_p1);
        let in_p2_px = handle_to_screen(bounds.size(), 1, handles.in_p2);
        let in_guide = Stroke::default()
            .with_color(Color { a: 0.42, ..self.accent })
            .with_width(1.0);
        frame.stroke(&Path::line(to_pt(0.0, 0.0), in_p1_px), in_guide);
        frame.stroke(&Path::line(to_pt(1.0, 1.0), in_p2_px), in_guide);

        let mut draw_list = vec![(0usize, in_p1_px, self.accent), (1usize, in_p2_px, self.accent)];

        if !handles.linked {
            let out_p1_px = handle_to_screen(bounds.size(), 2, handles.out_p1);
            let out_p2_px = handle_to_screen(bounds.size(), 3, handles.out_p2);
            let out_guide = Stroke::default()
                .with_color(Color { a: 0.40, ..out_color })
                .with_width(1.0);
            frame.stroke(&Path::line(to_pt(0.0, 1.0), out_p1_px), out_guide);
            frame.stroke(&Path::line(to_pt(1.0, 0.0), out_p2_px), out_guide);
            draw_list.push((2usize, out_p1_px, out_color));
            draw_list.push((3usize, out_p2_px, out_color));
        }

        for (idx, center, color) in draw_list {
            let active = state.dragging_handle == Some(idx) || hovered == Some(idx);
            let r = if active { HANDLE_RADIUS + 1.5 } else { HANDLE_RADIUS };
            frame.fill(&Path::circle(center, r), p_theme.bg_base);
            frame.stroke(
                &Path::circle(center, r),
                Stroke::default()
                    .with_color(if active { p_theme.text_primary } else { color })
                    .with_width(2.0),
            );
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
        if state.dragging_handle.is_some() {
            return mouse::Interaction::Grabbing;
        }
        if let Some(pos) = cursor.position_in(bounds)
            && hit_test_handle(bounds.size(), handles_for_curve(self.curve), pos, HIT_RADIUS)
                .is_some()
        {
            return mouse::Interaction::Grab;
        }
        mouse::Interaction::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_hit_testing_and_clamping_work_in_linked_and_split_modes() {
        let size = Size::new(300.0, 180.0);
        let split = CrossfadeCurve::CustomBezier {
            linked: false,
            out_p1: (0.2, 0.8),
            out_p2: (0.8, 0.2),
            in_p1: (0.25, 0.15),
            in_p2: (0.75, 0.85),
        };
        let handles = handles_for_curve(&split);

        // Exact hit on incoming handle 0 and outgoing handle 2.
        let p0 = handle_to_screen(size, 0, handles.in_p1);
        let p2 = handle_to_screen(size, 2, handles.out_p1);
        assert_eq!(hit_test_handle(size, handles, p0, HIT_RADIUS), Some(0));
        assert_eq!(hit_test_handle(size, handles, p2, HIT_RADIUS), Some(2));

        // Linked mode hides outgoing handles 2 & 3.
        let mut linked = handles;
        linked.linked = true;
        assert_eq!(hit_test_handle(size, linked, p2, HIT_RADIUS), None);

        // Round-trip screen_to_handle and clamping beyond plot bounds.
        let (rx, ry) = screen_to_handle(size, 2, p2);
        assert!((rx - 0.2).abs() < 1e-3);
        assert!((ry - 0.8).abs() < 1e-3);
        assert_eq!(screen_to_handle(size, 0, Point::new(-50.0, 999.0)), (0.0, 0.0));
        assert_eq!(screen_to_handle(size, 0, Point::new(999.0, -50.0)), (1.0, 1.0));
        assert_eq!(clamp_handle(-0.5, 1.4), (0.0, 1.0));
        assert_eq!(clamp_handle(f32::NAN, f32::INFINITY), (0.5, 0.5));
        let nan_pt = handle_to_screen(size, 0, (f32::NAN, f32::NEG_INFINITY));
        assert!(nan_pt.x.is_finite() && nan_pt.y.is_finite());
        assert_eq!(
            screen_to_handle(size, 0, Point::new(f32::NAN, f32::INFINITY)),
            (0.5, 0.5)
        );
    }
}

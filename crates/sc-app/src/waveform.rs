use iced::mouse;
use iced::widget::canvas::{Action, Event, Frame, Geometry, Path, Program};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

use crate::theme::palette_of;

pub const WAVEFORM_BARS: usize = 120;

/// Downsample SoundCloud waveform sample array into `bars_count` normalized `[0.0..=1.0]` values.
pub fn parse_and_downsample_waveform(json_text: &str, bars_count: usize) -> Option<Vec<f32>> {
    let val: serde_json::Value = serde_json::from_str(json_text).ok()?;
    let samples = val.get("samples")?.as_array()?;
    if samples.is_empty() || bars_count == 0 {
        return None;
    }
    let raw: Vec<f32> = samples
        .iter()
        .filter_map(|v| v.as_f64().map(|n| n.max(0.0) as f32))
        .collect();
    if raw.is_empty() {
        return None;
    }
    let peak = raw.iter().copied().fold(1.0_f32, f32::max);
    let mut out = Vec::with_capacity(bars_count);
    for i in 0..bars_count {
        let start = i * raw.len() / bars_count;
        let end = ((i + 1) * raw.len() / bars_count).max(start + 1).min(raw.len());
        let avg = raw[start..end].iter().sum::<f32>() / (end - start) as f32;
        out.push((avg / peak).clamp(0.08, 1.0));
    }
    Some(out)
}

pub fn default_waveform() -> Vec<f32> {
    (0..WAVEFORM_BARS)
        .map(|i| {
            let x = i as f32 / WAVEFORM_BARS as f32;
            (0.28 + 0.22 * (x * std::f32::consts::TAU * 3.0).sin().abs()).clamp(0.12, 0.7)
        })
        .collect()
}

pub struct WaveformScrubber<'a, M> {
    pub bars: &'a [f32],
    pub progress: f32,
    pub reveal: f32,
    pub edge_to_edge: bool,
    pub on_seek: fn(f32) -> M,
}

#[derive(Default)]
pub struct WaveformState {
    dragging: bool,
}

impl<M> Program<M> for WaveformScrubber<'_, M> {
    type State = WaveformState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        let pad_x = if self.edge_to_edge { 0.0_f32 } else { 4.0_f32 };
        let track_w = (bounds.width - pad_x * 2.0).max(1.0);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    let frac = ((pos.x - pad_x) / track_w).clamp(0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(pos) = cursor.position() {
                    let frac = ((pos.x - bounds.x - pad_x) / track_w).clamp(0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                state.dragging = false;
                if let Some(pos) = cursor.position() {
                    let frac = ((pos.x - bounds.x - pad_x) / track_w).clamp(0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)));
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
        let _ = self.bars;
        let mut frame = Frame::new(renderer, bounds.size());
        let p = palette_of(theme);
        let accent = p.accent;
        let hovered = cursor.is_over(bounds);
        let active = state.dragging || hovered;

        let pad_x = if self.edge_to_edge { 0.0_f32 } else { 4.0_f32 };
        let track_w = (bounds.width - pad_x * 2.0).max(1.0);
        let reveal = self.reveal.clamp(0.0, 1.0);
        let (track_h, track_y, radius, knob_cy) = if self.edge_to_edge {
            let h = (if active { 4.5 } else { 2.5 }) * (0.55 + 0.45 * reveal);
            (h, 0.0_f32, 0.0_f32, h * 0.5)
        } else {
            let cy = bounds.height * 0.5;
            let h = (if active { 4.5 } else { 3.0 }) * (0.55 + 0.45 * reveal);
            (h, cy - h * 0.5, h * 0.5, cy)
        };
        let fill_w = track_w * self.progress.clamp(0.0, 1.0);

        // Unplayed rail
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(pad_x, track_y),
                Size::new(track_w, track_h),
                radius.into(),
            ),
            p.overlay(if self.edge_to_edge { 0.12 } else { 0.14 }),
        );

        // Subtle hover preview segment ahead of playhead
        if hovered
            && !state.dragging
            && let Some(pos) = cursor.position_in(bounds)
        {
            let hover_x = (pos.x - pad_x).clamp(0.0, track_w);
            if hover_x > fill_w {
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(pad_x, track_y),
                        Size::new(hover_x.max(track_h), track_h),
                        radius.into(),
                    ),
                    p.overlay(0.16),
                );
            }
        }

        // Played accent fill
        if fill_w > 0.5 {
            let played_color = if active {
                Color {
                    r: (accent.r + 0.06).min(1.0),
                    g: (accent.g + 0.06).min(1.0),
                    b: (accent.b + 0.06).min(1.0),
                    a: accent.a,
                }
            } else {
                accent
            };
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(pad_x, track_y),
                    Size::new(fill_w.max(track_h), track_h),
                    radius.into(),
                ),
                played_color,
            );
        }

        // Circular thumb knob on hover/drag
        if active {
            let knob_x = if self.edge_to_edge {
                (pad_x + fill_w).clamp(5.0, (bounds.width - 5.0).max(5.0))
            } else {
                pad_x + fill_w
            };
            let knob_center = Point::new(knob_x, knob_cy);
            frame.fill(&Path::circle(knob_center, 5.5), p.bg_base);
            frame.fill(&Path::circle(knob_center, 4.5), p.text_primary);
        }

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsamples_soundcloud_waveform_samples_into_normalized_bars() {
        let json = r#"{"width":1800,"height":140,"samples":[0,20,40,80,100,50,25,10]}"#;
        let bars = parse_and_downsample_waveform(json, 4).unwrap();
        assert_eq!(bars.len(), 4);
        assert!(bars.iter().all(|&b| (0.08..=1.0).contains(&b)));
        assert!(bars[2] > bars[0]);
    }
}

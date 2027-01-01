use std::cell::Cell;

use iced::mouse;
use iced::widget::canvas::{Action, Cache, Event, Geometry, Path, Program};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme, window};

use crate::theme::palette_of;

fn color_key(c: Color) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

pub const WAVEFORM_BARS: usize = 120;

fn finite_clamp(v: f32, min: f32, max: f32) -> f32 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        min
    }
}

/// Downsample SoundCloud waveform sample array into `bars_count` normalized `[0.0..=1.0]` values.
pub fn parse_and_downsample_waveform(json_text: &str, bars_count: usize) -> Option<Vec<f32>> {
    let val: serde_json::Value = serde_json::from_str(json_text).ok()?;
    let samples = val.get("samples")?.as_array()?;
    if samples.is_empty() || bars_count == 0 {
        return None;
    }
    let raw: Vec<f32> = samples
        .iter()
        .filter_map(|v| {
            v.as_f64()
                .filter(|n| n.is_finite())
                .map(|n| n.max(0.0) as f32)
        })
        .collect();
    if raw.is_empty() {
        return None;
    }
    let peak = raw
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(1.0_f32, f32::max);
    let mut out = Vec::with_capacity(bars_count);
    for i in 0..bars_count {
        let start = i * raw.len() / bars_count;
        let end = ((i + 1) * raw.len() / bars_count).max(start + 1).min(raw.len());
        let avg = raw[start..end].iter().sum::<f32>() / (end - start) as f32;
        out.push(finite_clamp(avg / peak, 0.08, 1.0));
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
    pub crossfade_glow: f32,
    pub edge_to_edge: bool,
    pub on_seek: fn(f32) -> M,
}

pub struct WaveformState {
    dragging: bool,
    cache: Cache,
    last_key: Cell<(u32, u32, u32, u32, u32, bool, bool, u32, u32, u32, u32)>,
}

impl Default for WaveformState {
    fn default() -> Self {
        Self {
            dragging: false,
            cache: Cache::new(),
            last_key: Cell::new((0, 0, u32::MAX, u32::MAX, 0, false, false, 0, 0, 0, 0)),
        }
    }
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
            Event::Window(window::Event::Unfocused) => {
                state.dragging = false;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    let frac = finite_clamp((pos.x - pad_x) / track_w, 0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(pos) = cursor.position() {
                    let frac = finite_clamp((pos.x - bounds.x - pad_x) / track_w, 0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                state.dragging = false;
                if let Some(pos) = cursor.position() {
                    let frac = finite_clamp((pos.x - bounds.x - pad_x) / track_w, 0.0, 1.0);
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
        let p = palette_of(theme);
        let accent = p.accent;
        let hovered = cursor.is_over(bounds);
        let active = state.dragging || hovered;

        let pad_x = if self.edge_to_edge { 0.0_f32 } else { 4.0_f32 };
        let track_w = (bounds.width - pad_x * 2.0).max(1.0);
        let reveal = finite_clamp(self.reveal, 0.0, 1.0);
        let progress = finite_clamp(self.progress, 0.0, 1.0);
        let glow = finite_clamp(self.crossfade_glow, 0.0, 1.0);
        let progress_px = (progress * track_w * 2.0).round() as u32;
        let reveal_q = (reveal * 200.0).round() as u32;
        let glow_q = (glow * 100.0).round() as u32;
        let bars_fp = (self.bars.len() as u32)
            ^ self.bars.first().map(|v| v.to_bits()).unwrap_or(0)
            ^ self
                .bars
                .get(self.bars.len() / 2)
                .map(|v| v.to_bits())
                .unwrap_or(0);
        let hover_pos = if hovered && !state.dragging {
            cursor.position_in(bounds)
        } else {
            None
        };
        let hover_px = hover_pos
            .map(|pos| (finite_clamp(pos.x - pad_x, 0.0, track_w) * 2.0).round() as u32)
            .unwrap_or(0);
        let key = (
            bounds.width.to_bits(),
            bounds.height.to_bits(),
            progress_px,
            reveal_q,
            hover_px,
            hovered,
            state.dragging,
            color_key(accent),
            color_key(p.overlay(0.14)),
            glow_q,
            bars_fp,
        );
        if state.last_key.get() != key {
            state.cache.clear();
            state.last_key.set(key);
        }

        let geom = state.cache.draw(renderer, bounds.size(), |frame| {
        let cy = bounds.height * 0.5;
        let fill_w = track_w * progress;
        let played_color = if active || glow > 0.01 {
            let boost = if active { 0.06 } else { 0.0 } + 0.12 * glow;
            Color {
                r: (accent.r + boost).min(1.0),
                g: (accent.g + boost).min(1.0),
                b: (accent.b + boost).min(1.0),
                a: accent.a,
            }
        } else {
            accent
        };

        // Tall mode: cinematic rolling-wave vertical capsules for Fullscreen Now Playing.
        if !self.edge_to_edge && bounds.height >= 24.0 && !self.bars.is_empty() {
            let bar_count = 72usize.min(self.bars.len()).max(1);
            let step = track_w / bar_count as f32;
            let bar_w = (step * 0.62).clamp(2.0, 5.0);
            let max_h = (bounds.height - 6.0).max(8.0);
            let fill_x = pad_x + fill_w;
            let hover_x = hover_pos.map(|pos| pad_x + finite_clamp(pos.x - pad_x, 0.0, track_w));

            if glow > 0.01 {
                let halo_h = (max_h * 0.85).max(12.0);
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(pad_x, cy - halo_h * 0.5),
                        Size::new(track_w, halo_h),
                        (halo_h * 0.5).into(),
                    ),
                    Color {
                        a: 0.08 * glow,
                        ..accent
                    },
                );
            }

            let unplayed_color = p.overlay(if active { 0.26 } else { 0.18 });
            let preview_color = p.overlay(0.32);
            for i in 0..bar_count {
                let src_idx = (i * self.bars.len()) / bar_count;
                let amp = finite_clamp(self.bars[src_idx], 0.08, 1.0);
                let x_frac = if bar_count > 1 {
                    i as f32 / (bar_count - 1) as f32
                } else {
                    0.0
                };
                let bar_t = ((reveal * 1.45) - x_frac * 0.45).clamp(0.0, 1.0);
                let eased_t = bar_t * bar_t * (3.0 - 2.0 * bar_t);
                let h = (max_h * amp * (0.14 + 0.86 * eased_t)).max(2.5);
                let x = pad_x + i as f32 * step + (step - bar_w) * 0.5;
                let center_x = x + bar_w * 0.5;
                let y = cy - h * 0.5;
                let r = (bar_w * 0.5).into();

                let is_played = center_x <= fill_x;
                if is_played && glow > 0.01 {
                    frame.fill(
                        &Path::rounded_rectangle(
                            Point::new(x - 1.5, y - 2.0),
                            Size::new(bar_w + 3.0, h + 4.0),
                            ((bar_w + 3.0) * 0.5).into(),
                        ),
                        Color {
                            a: 0.22 * glow,
                            ..accent
                        },
                    );
                }

                let color = if is_played {
                    played_color
                } else if hover_x.is_some_and(|hx| center_x <= hx) {
                    preview_color
                } else {
                    unplayed_color
                };
                frame.fill(&Path::rounded_rectangle(Point::new(x, y), Size::new(bar_w, h), r), color);
            }

            if glow > 0.01 && fill_w > 0.5 {
                let beam_w = 18.0_f32;
                let beam_x = (fill_x - beam_w * 0.5).clamp(pad_x, (pad_x + track_w - beam_w).max(pad_x));
                frame.fill(
                    &Path::rounded_rectangle(
                        Point::new(beam_x, cy - max_h * 0.48),
                        Size::new(beam_w.min(track_w), max_h * 0.96),
                        6.0.into(),
                    ),
                    Color {
                        a: 0.26 * glow,
                        ..accent
                    },
                );
            }

            if active {
                let knob_outer_r = 6.0_f32;
                let knob_inner_r = 4.5_f32;
                let knob_center = Point::new(fill_x, cy);
                frame.fill(&Path::circle(knob_center, knob_outer_r), p.bg_base);
                frame.fill(&Path::circle(knob_center, knob_inner_r), p.text_primary);
            }
            return;
        }

        // Minimalist thin rail mode (dock, apple music top bar, mini-player).
        let (track_h, track_y, radius, knob_cy, knob_outer_r) = if self.edge_to_edge {
            let h = (if active { 4.5 } else { 2.5 }) * (0.55 + 0.45 * reveal);
            let outer_r = (bounds.height * 0.5).min(5.5).max(2.5);
            (h, cy - h * 0.5, 0.0_f32, cy, outer_r)
        } else {
            let h = (if active { 4.5 } else { 3.0 }) * (0.55 + 0.45 * reveal);
            (h, cy - h * 0.5, h * 0.5, cy, 5.5_f32)
        };
        let knob_inner_r = (knob_outer_r - 1.0).max(1.5);

        if glow > 0.01 {
            let aura_h = (track_h + 6.0).min(bounds.height.max(track_h));
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(pad_x, cy - aura_h * 0.5),
                    Size::new(track_w, aura_h),
                    (aura_h * 0.5).into(),
                ),
                Color {
                    a: 0.24 * glow,
                    ..accent
                },
            );
        }

        // Unplayed rail
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(pad_x, track_y),
                Size::new(track_w, track_h),
                radius.into(),
            ),
            p.overlay(if self.edge_to_edge { 0.12 } else { 0.14 }),
        );

        // Soft accent reveal sheen while animating in
        if reveal < 0.99 {
            let sheen_w = (track_w * 0.22).max(16.0);
            let sheen_x = pad_x + (track_w - sheen_w) * reveal;
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(sheen_x, track_y),
                    Size::new(sheen_w.min(track_w), track_h),
                    radius.into(),
                ),
                Color {
                    a: 0.35 * (1.0 - reveal),
                    ..accent
                },
            );
        }

        // Subtle hover preview segment ahead of playhead
        if let Some(pos) = hover_pos {
            let hover_x = finite_clamp(pos.x - pad_x, 0.0, track_w);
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
                finite_clamp(
                    pad_x + fill_w,
                    knob_outer_r,
                    (bounds.width - knob_outer_r).max(knob_outer_r),
                )
            } else {
                pad_x + fill_w
            };
            let knob_center = Point::new(knob_x, knob_cy);
            frame.fill(&Path::circle(knob_center, knob_outer_r), p.bg_base);
            frame.fill(&Path::circle(knob_center, knob_inner_r), p.text_primary);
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

    #[test]
    fn finite_clamp_and_non_finite_waveform_inputs_are_safe() {
        assert_eq!(finite_clamp(f32::NAN, 0.0, 1.0), 0.0);
        assert_eq!(finite_clamp(f32::INFINITY, 0.0, 1.0), 0.0);
        assert_eq!(finite_clamp(f32::NEG_INFINITY, 0.0, 1.0), 0.0);
        assert_eq!(finite_clamp(1.5, 0.0, 1.0), 1.0);

        let json = r#"{"samples":[null,10,"bad",50,100]}"#;
        let bars = parse_and_downsample_waveform(json, 3).unwrap();
        assert!(bars.iter().all(|b| b.is_finite() && (0.08..=1.0).contains(b)));
    }
}

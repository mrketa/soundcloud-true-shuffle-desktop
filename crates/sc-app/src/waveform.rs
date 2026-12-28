use iced::mouse;
use iced::widget::canvas::{Action, Event, Frame, Geometry, Path, Program};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

use crate::theme::{BORDER_SUBTLE, TEXT_MUTED};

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
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    let frac = (pos.x / bounds.width.max(1.0)).clamp(0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                if let Some(pos) = cursor.position() {
                    let frac = ((pos.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                state.dragging = false;
                if let Some(pos) = cursor.position() {
                    let frac = ((pos.x - bounds.x) / bounds.width.max(1.0)).clamp(0.0, 1.0);
                    return Some(Action::publish((self.on_seek)(frac)));
                }
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let accent = theme.palette().primary;
        let bars = if self.bars.is_empty() {
            &[]
        } else {
            self.bars
        };
        let count = bars.len().max(1);
        let step = bounds.width / count as f32;
        let bar_w = (step * 0.65).max(1.5);
        let mid_y = bounds.height * 0.56;
        let max_up = bounds.height * 0.46;
        let max_down = bounds.height * 0.24;
        let progress_x = bounds.width * self.progress.clamp(0.0, 1.0);

        // Subtle center baseline hairline for visual crispness
        frame.fill(
            &Path::rectangle(
                Point::new(0.0, mid_y),
                Size::new(bounds.width, 1.0),
            ),
            Color { a: 0.35, ..BORDER_SUBTLE },
        );

        for (i, &amp) in bars.iter().enumerate() {
            let x = i as f32 * step;
            let played = x <= progress_x;
            let top_color = if played { accent } else { BORDER_SUBTLE };
            let bot_color = if played {
                Color { a: 0.42, ..accent }
            } else {
                Color { a: 0.45, ..BORDER_SUBTLE }
            };
            let up_h = (amp * max_up).max(2.0);
            let down_h = (amp * max_down).max(1.0);
            frame.fill(
                &Path::rectangle(Point::new(x, mid_y - up_h), Size::new(bar_w, up_h)),
                top_color,
            );
            frame.fill(
                &Path::rectangle(Point::new(x, mid_y + 1.0), Size::new(bar_w, down_h)),
                bot_color,
            );
        }

        // Playhead hairline
        frame.fill(
            &Path::rectangle(
                Point::new(progress_x.clamp(0.0, (bounds.width - 2.0).max(0.0)), 2.0),
                Size::new(2.0, (bounds.height - 4.0).max(0.0)),
            ),
            accent,
        );

        // Subtle hover cursor hairline
        if let Some(pos) = cursor.position_in(bounds) {
            frame.fill(
                &Path::rectangle(
                    Point::new(pos.x, 0.0),
                    Size::new(1.0, bounds.height),
                ),
                Color { a: 0.55, ..TEXT_MUTED },
            );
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

use std::time::{Duration, Instant};

#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    1.0 - x * x * x
}

#[inline]
pub fn ease_out_quint(t: f32) -> f32 {
    let x = 1.0 - t.clamp(0.0, 1.0);
    let x2 = x * x;
    1.0 - x2 * x2 * x
}

#[inline]
pub fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    const C1: f32 = 1.35;
    const C3: f32 = C1 + 1.0;
    let x = t - 1.0;
    1.0 + C3 * x * x * x + C1 * x * x
}

#[inline]
pub fn ease_out_back_soft(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    const C1: f32 = 0.85;
    const C3: f32 = C1 + 1.0;
    let x = t - 1.0;
    1.0 + C3 * x * x * x + C1 * x * x
}

#[inline]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let f = -2.0 * t + 2.0;
        1.0 - (f * f * f) * 0.5
    }
}

#[inline]
pub fn ease_out_expo(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

/// Computes a staggered quint-out sub-progress in `[0.0..=1.0]` from a master progress.
#[inline]
pub fn stagger_progress(master: f32, delay: f32, span: f32) -> f32 {
    ease_out_quint(((master - delay) / span.max(1e-4)).clamp(0.0, 1.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EaseCurve {
    #[default]
    CubicOut,
    QuintOut,
    SpringBack,
    InOutCubic,
    ExpoOut,
}

/// Lightweight frame-clocked float tween with retargeting and zero idle overhead.
#[derive(Debug, Clone)]
pub struct EasedValue {
    from: f32,
    to: f32,
    current: f32,
    duration: Duration,
    curve: EaseCurve,
    started_at: Option<Instant>,
}

impl EasedValue {
    pub fn new(initial: f32, duration_ms: u64) -> Self {
        Self::with_curve(initial, duration_ms, EaseCurve::CubicOut)
    }

    pub fn with_curve(initial: f32, duration_ms: u64, curve: EaseCurve) -> Self {
        Self {
            from: initial,
            to: initial,
            current: initial,
            duration: Duration::from_millis(duration_ms.max(1)),
            curve,
            started_at: None,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        if (target - self.to).abs() < 1e-4 {
            return;
        }
        self.from = self.current;
        self.to = target;
        self.started_at = Some(Instant::now());
    }

    pub fn reset_and_animate(&mut self, from: f32, to: f32) {
        self.from = from;
        self.to = to;
        self.current = from;
        self.started_at = Some(Instant::now());
    }

    pub fn snap(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.current = value;
        self.started_at = None;
    }

    /// Advance animation toward target. Returns `true` while still animating.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(start) = self.started_at else {
            return false;
        };
        let elapsed = now.saturating_duration_since(start);
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        if t >= 1.0 {
            self.current = self.to;
            self.started_at = None;
            return false;
        }
        let eased = match self.curve {
            EaseCurve::CubicOut => ease_out_cubic(t),
            EaseCurve::QuintOut => ease_out_quint(t),
            EaseCurve::SpringBack => {
                if self.to > self.from {
                    ease_out_back_soft(t)
                } else {
                    ease_out_cubic(t)
                }
            }
            EaseCurve::InOutCubic => ease_in_out_cubic(t),
            EaseCurve::ExpoOut => ease_out_expo(t),
        };
        self.current = self.from + (self.to - self.from) * eased;
        true
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn from(&self) -> f32 {
        self.from
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.to
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.started_at.is_some()
    }
}

/// Smoothly interpolates an optional RGB dominant color with zero idle overhead.
#[derive(Debug, Clone)]
pub struct EasedColor {
    r: EasedValue,
    g: EasedValue,
    b: EasedValue,
    blend: EasedValue,
}

impl EasedColor {
    pub fn new(duration_ms: u64) -> Self {
        Self {
            r: EasedValue::with_curve(0.0, duration_ms, EaseCurve::QuintOut),
            g: EasedValue::with_curve(0.0, duration_ms, EaseCurve::QuintOut),
            b: EasedValue::with_curve(0.0, duration_ms, EaseCurve::QuintOut),
            blend: EasedValue::with_curve(0.0, duration_ms, EaseCurve::QuintOut),
        }
    }

    pub fn set_target(&mut self, rgb: Option<[u8; 3]>) {
        match rgb {
            Some([r, g, b]) => {
                if self.blend.value() <= 0.01 && self.blend.target() <= 0.01 {
                    self.r.snap(r as f32);
                    self.g.snap(g as f32);
                    self.b.snap(b as f32);
                } else {
                    self.r.set_target(r as f32);
                    self.g.set_target(g as f32);
                    self.b.set_target(b as f32);
                }
                self.blend.set_target(1.0);
            }
            None => {
                self.blend.set_target(0.0);
            }
        }
    }

    pub fn snap(&mut self, rgb: Option<[u8; 3]>) {
        match rgb {
            Some([r, g, b]) => {
                self.r.snap(r as f32);
                self.g.snap(g as f32);
                self.b.snap(b as f32);
                self.blend.snap(1.0);
            }
            None => {
                self.blend.snap(0.0);
            }
        }
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let a = self.r.tick(now);
        let b = self.g.tick(now);
        let c = self.b.tick(now);
        let d = self.blend.tick(now);
        a || b || c || d
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.r.is_active() || self.g.is_active() || self.b.is_active() || self.blend.is_active()
    }

    pub fn value(&self) -> (Option<[u8; 3]>, f32) {
        let blend = self.blend.value().clamp(0.0, 1.0);
        if blend <= 0.005 {
            (None, 0.0)
        } else {
            let rgb = [
                self.r.value().round().clamp(0.0, 255.0) as u8,
                self.g.value().round().clamp(0.0, 255.0) as u8,
                self.b.value().round().clamp(0.0, 255.0) as u8,
            ];
            (Some(rgb), blend)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_endpoints_and_concavity() {
        assert!((ease_out_cubic(0.0) - 0.0).abs() < 1e-5);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_cubic(0.5) > 0.5);
        assert!((ease_out_quint(0.0) - 0.0).abs() < 1e-5);
        assert!((ease_out_quint(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_quint(0.5) > ease_out_cubic(0.5));
        assert!((ease_out_back(0.0) - 0.0).abs() < 1e-5);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_back(0.75) > 1.0);
        assert!((ease_out_back_soft(0.0) - 0.0).abs() < 1e-5);
        assert!((ease_out_back_soft(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_back_soft(0.75) > 1.0);
        assert!(ease_out_back_soft(0.75) < ease_out_back(0.75));
    }

    #[test]
    fn spring_back_overshoots_on_open_and_glides_cleanly_on_close() {
        let mut v = EasedValue::with_curve(0.0, 200, EaseCurve::SpringBack);
        v.set_target(1.0);
        let s1 = v.started_at.unwrap();
        assert!(v.tick(s1 + Duration::from_millis(150)));
        assert!(v.value() > 1.0, "expected soft overshoot on open, got {}", v.value());
        assert!(!v.tick(s1 + Duration::from_millis(200)));
        assert!((v.value() - 1.0).abs() < 1e-5);

        v.set_target(0.0);
        let s2 = v.started_at.unwrap();
        let mut prev = 1.0_f32;
        for ms in [40, 80, 120, 160, 200] {
            v.tick(s2 + Duration::from_millis(ms));
            assert!(v.value() <= prev + 1e-5 && v.value() >= 0.0);
            prev = v.value();
        }
        assert!(!v.is_active());
        assert!((v.value() - 0.0).abs() < 1e-5);
    }

    #[test]
    fn eased_value_retargets_smoothly_and_snaps() {
        let mut v = EasedValue::new(0.0, 200);
        assert!(!v.is_active());
        v.set_target(1.0);
        assert!(v.is_active());
        let start = v.started_at.unwrap();
        assert!(v.tick(start + Duration::from_millis(100)));
        let mid = v.value();
        assert!(mid > 0.5 && mid < 1.0);

        // Retarget from current value without jumping back to 0.
        v.set_target(0.0);
        assert!((v.value() - mid).abs() < 1e-5);

        // Complete tween cleanly.
        let start2 = v.started_at.unwrap();
        assert!(!v.tick(start2 + Duration::from_millis(250)));
        assert!((v.value() - 0.0).abs() < 1e-5);
        assert!(!v.is_active());

        v.reset_and_animate(0.0, 1.0);
        assert!(v.is_active());
        v.snap(0.42);
        assert!(!v.is_active());
        assert!((v.value() - 0.42).abs() < 1e-5);
        assert!((v.from() - 0.42).abs() < 1e-5);
        assert!((v.target() - 0.42).abs() < 1e-5);
    }

    #[test]
    fn in_out_cubic_and_expo_out_curves_are_bounded() {
        assert!((ease_in_out_cubic(0.0) - 0.0).abs() < 1e-5);
        assert!((ease_in_out_cubic(0.5) - 0.5).abs() < 1e-5);
        assert!((ease_in_out_cubic(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_in_out_cubic(0.25) < 0.25);
        assert!(ease_in_out_cubic(0.75) > 0.75);
        assert!((ease_out_expo(0.0) - 0.0).abs() < 1e-5);
        assert!((ease_out_expo(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_expo(0.25) > ease_out_quint(0.25));
    }

    #[test]
    fn stagger_progress_delays_and_clamps_cleanly() {
        assert_eq!(stagger_progress(0.0, 0.2, 0.5), 0.0);
        assert_eq!(stagger_progress(0.2, 0.2, 0.5), 0.0);
        let mid = stagger_progress(0.45, 0.2, 0.5);
        assert!(mid > 0.5 && mid < 1.0, "expected eased midpoint, got {mid}");
        assert_eq!(stagger_progress(0.7, 0.2, 0.5), 1.0);
        assert_eq!(stagger_progress(1.0, 0.2, 0.5), 1.0);
        assert_eq!(stagger_progress(0.5, 0.5, 0.0), 0.0);
        assert_eq!(stagger_progress(0.6, 0.5, 0.0), 1.0);
    }

    #[test]
    fn eased_color_fades_in_from_neutral_interpolates_and_fades_out() {
        let mut c = EasedColor::new(400);
        assert_eq!(c.value(), (None, 0.0));
        assert!(!c.is_active());

        // Neutral -> Some snaps RGB so we never sweep through black.
        c.set_target(Some([200, 100, 50]));
        assert!(c.is_active());
        let s1 = c.blend.started_at.unwrap();
        c.tick(s1 + Duration::from_millis(120));
        let (rgb1, b1) = c.value();
        assert_eq!(rgb1, Some([200, 100, 50]));
        assert!(b1 > 0.4 && b1 < 1.0);
        c.tick(s1 + Duration::from_millis(450));
        assert_eq!(c.value(), (Some([200, 100, 50]), 1.0));
        assert!(!c.is_active());

        // Color -> Color smoothly interpolates channels.
        c.set_target(Some([0, 200, 250]));
        let s2 = c.r.started_at.unwrap();
        c.tick(s2 + Duration::from_millis(100));
        let (rgb2, b2) = c.value();
        let [r, g, b] = rgb2.unwrap();
        assert!(r > 0 && r < 200);
        assert!(g > 100 && g < 200);
        assert!(b > 50 && b < 250);
        assert!((b2 - 1.0).abs() < 1e-4);

        // Color -> None fades blend down to 0 while keeping last RGB until settled.
        c.set_target(None);
        let s3 = c.blend.started_at.unwrap();
        c.tick(s3 + Duration::from_millis(450));
        assert_eq!(c.value(), (None, 0.0));
        assert!(!c.is_active());
    }
}

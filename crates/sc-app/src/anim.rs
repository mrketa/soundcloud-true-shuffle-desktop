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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EaseCurve {
    #[default]
    CubicOut,
    QuintOut,
    SpringBack,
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
        };
        self.current = self.from + (self.to - self.from) * eased;
        true
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.started_at.is_some()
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
    }
}

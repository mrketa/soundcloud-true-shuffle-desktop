use sc_model::{AutoLevelStats, CrossfadeCurve, EqSettings, TransitionDspFx};

pub const SOFT_CLIP_KNEE: f32 = 0.95;
pub const DEFAULT_TARGET_LUFS: f32 = -14.0;
pub const AUTO_LEVEL_MIN_DB: f32 = -12.0;
pub const AUTO_LEVEL_MAX_DB: f32 = 6.0;
pub const AUTO_LEVEL_PROVISIONAL_MAX_DB: f32 = 2.0;
pub const AUTO_LEVEL_HEADROOM_DB: f32 = -0.5;
pub const AUTO_LEVEL_LIMITER_ALLOWANCE_DB: f32 = 3.0;
pub const SAFETY_LIMITER_CEILING: f32 = 0.94;
pub const EQ_BAND_FREQS_HZ: [f32; 5] = [80.0, 250.0, 1000.0, 4000.0, 12000.0];
pub const EQ_MIN_DB: f32 = -12.0;
pub const EQ_MAX_DB: f32 = 12.0;

#[inline]
pub fn clamp_finite(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback.clamp(lo, hi)
    }
}

#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 1.0;
    }
    10.0_f32.powf(db / 20.0)
}

#[inline]
pub fn linear_to_db(lin: f32) -> f32 {
    if lin <= 1e-6 {
        -120.0
    } else {
        20.0 * lin.log10()
    }
}

/// Maps a UI volume slider value in `[0.0, 1.0]` to linear amplitude gain using a cubic
/// perceptual curve (`v³`, ~-18 dB at 50%, ~-27 dB at 35%, ~-60 dB at 10%, 0 dB at 100%).
#[inline]
pub fn perceptual_volume_gain(slider_vol: f32) -> f32 {
    let v = clamp_finite(slider_vol, 0.0, 1.0, 0.0);
    v * v * v
}

/// Evaluate outgoing and incoming gains for normalized crossfade progress `t` in `[0.0, 1.0]`.
/// Allocation-free and monotonic at boundaries (`t <= 0 => (1, 0)`, `t >= 1 => (0, 1)`).
pub fn evaluate_crossfade_gains(curve: &CrossfadeCurve, t: f32) -> (f32, f32) {
    if !t.is_finite() || t <= 0.0 {
        return (1.0, 0.0);
    }
    if t >= 1.0 {
        return (0.0, 1.0);
    }
    match *curve {
        CrossfadeCurve::Smooth => {
            let angle = t * std::f32::consts::FRAC_PI_2;
            (angle.cos(), angle.sin())
        }
        CrossfadeCurve::Clean => {
            let s = t * t * (3.0 - 2.0 * t);
            (1.0 - s, s)
        }
        CrossfadeCurve::Dj => {
            let out_angle = t.powf(1.5) * std::f32::consts::FRAC_PI_2;
            let in_angle = t.powf(0.75) * std::f32::consts::FRAC_PI_2;
            (out_angle.cos(), in_angle.sin())
        }
        CrossfadeCurve::CustomBezier {
            linked,
            out_p1,
            out_p2,
            in_p1,
            in_p2,
        } => {
            let y_in = eval_cubic_bezier_y(t, in_p1, in_p2);
            let y_out = if linked {
                1.0 - y_in
            } else {
                1.0 - eval_cubic_bezier_y(t, out_p1, out_p2)
            };
            (
                clamp_finite(y_out, 0.0, 1.0, 0.0),
                clamp_finite(y_in, 0.0, 1.0, 0.0),
            )
        }
    }
}

/// Solve cubic Bézier `(0,0) -> p1 -> p2 -> (1,1)` for `x(u) = t`, returning `y(u)`.
fn eval_cubic_bezier_y(t: f32, p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let x1 = clamp_finite(p1.0, 0.0, 1.0, 0.0);
    let y1 = clamp_finite(p1.1, 0.0, 1.0, 0.0);
    let x2 = clamp_finite(p2.0, 0.0, 1.0, 1.0);
    let y2 = clamp_finite(p2.1, 0.0, 1.0, 1.0);

    let bez = |u: f32, c1: f32, c2: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * c1 + 3.0 * inv * u * u * c2 + u * u * u
    };
    let bez_deriv = |u: f32, c1: f32, c2: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * c1 + 6.0 * inv * u * (c2 - c1) + 3.0 * u * u * (1.0 - c2)
    };

    let mut u = t;
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..8 {
        let x = bez(u, x1, x2);
        let err = x - t;
        if err.abs() < 1e-5 {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dx = bez_deriv(u, x1, x2);
        if dx.abs() > 1e-5 {
            let next = u - err / dx;
            if next > lo && next < hi {
                u = next;
                continue;
            }
        }
        u = 0.5 * (lo + hi);
    }
    clamp_finite(bez(u, y1, y2), 0.0, 1.0, t)
}

/// Smooth soft-clipper: linear below 0.95, tanh saturation approaching +-1.0.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= SOFT_CLIP_KNEE {
        x
    } else {
        let excess = (ax - SOFT_CLIP_KNEE) / (1.0 - SOFT_CLIP_KNEE);
        let shaped = SOFT_CLIP_KNEE + (1.0 - SOFT_CLIP_KNEE) * excess.tanh();
        shaped.copysign(x)
    }
}

/// Per-sample linear anti-click ramp (zero allocation).
#[derive(Debug, Clone, Copy)]
pub struct AntiClickRamp {
    current: f32,
    target: f32,
    step: f32,
    remaining: usize,
}

impl AntiClickRamp {
    pub fn new(initial: f32) -> Self {
        let v = if initial.is_finite() { initial } else { 0.0 };
        Self {
            current: v,
            target: v,
            step: 0.0,
            remaining: 0,
        }
    }

    pub fn set_immediate(&mut self, value: f32) {
        let v = if value.is_finite() { value } else { 0.0 };
        self.current = v;
        self.target = v;
        self.step = 0.0;
        self.remaining = 0;
    }

    pub fn ramp_to(&mut self, target: f32, frames: usize) {
        let t = if target.is_finite() {
            target
        } else {
            self.current
        };
        if frames == 0 || (t - self.current).abs() < 1e-6 {
            self.set_immediate(t);
            return;
        }
        self.target = t;
        self.step = (t - self.current) / frames as f32;
        self.remaining = frames;
    }

    #[inline]
    pub fn next_value(&mut self) -> f32 {
        if self.remaining > 0 {
            self.current += self.step;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            }
        }
        self.current
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn is_ramping(&self) -> bool {
        self.remaining > 0
    }
}

/// Transposed Direct Form II stereo biquad filter (stack-only, zero allocation).
#[derive(Debug, Clone, Copy, Default)]
struct StereoBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl StereoBiquad {
    fn reset_state(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    fn set_identity(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
    }

    fn set_low_shelf(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if !sample_rate.is_finite()
            || sample_rate <= 0.0
            || !freq_hz.is_finite()
            || !q.is_finite()
            || q <= 0.0
            || !gain_db.is_finite()
            || gain_db.abs() < 0.05
            || freq_hz >= sample_rate * 0.45
        {
            self.set_identity();
            return;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.assign_normalized(b0, b1, b2, a0, a1, a2);
    }

    fn set_high_shelf(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if !sample_rate.is_finite()
            || sample_rate <= 0.0
            || !freq_hz.is_finite()
            || !q.is_finite()
            || q <= 0.0
            || !gain_db.is_finite()
            || gain_db.abs() < 0.05
            || freq_hz >= sample_rate * 0.45
        {
            self.set_identity();
            return;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.assign_normalized(b0, b1, b2, a0, a1, a2);
    }

    fn set_peaking(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if !sample_rate.is_finite()
            || sample_rate <= 0.0
            || !freq_hz.is_finite()
            || !q.is_finite()
            || q <= 0.0
            || !gain_db.is_finite()
            || gain_db.abs() < 0.05
            || freq_hz >= sample_rate * 0.45
        {
            self.set_identity();
            return;
        }
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        self.assign_normalized(b0, b1, b2, a0, a1, a2);
    }

    fn set_high_pass(&mut self, sample_rate: f32, freq_hz: f32, q: f32) {
        if !sample_rate.is_finite()
            || sample_rate <= 0.0
            || !freq_hz.is_finite()
            || !q.is_finite()
            || q <= 0.0
            || freq_hz <= 26.0
            || freq_hz >= sample_rate * 0.45
        {
            self.set_identity();
            return;
        }
        let w0 = std::f32::consts::TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.assign_normalized(b0, b1, b2, a0, a1, a2);
    }

    fn set_low_pass(&mut self, sample_rate: f32, freq_hz: f32, q: f32) {
        if !sample_rate.is_finite()
            || sample_rate <= 0.0
            || !freq_hz.is_finite()
            || !q.is_finite()
            || q <= 0.0
            || freq_hz <= 0.0
            || freq_hz >= 17_900.0
            || freq_hz >= sample_rate * 0.45
        {
            self.set_identity();
            return;
        }
        let w0 = std::f32::consts::TAU * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.assign_normalized(b0, b1, b2, a0, a1, a2);
    }

    #[inline]
    fn assign_normalized(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        if !a0.is_finite() || a0.abs() < 1e-12 {
            self.set_identity();
            return;
        }
        let inv = 1.0 / a0;
        let nb0 = b0 * inv;
        let nb1 = b1 * inv;
        let nb2 = b2 * inv;
        let na1 = a1 * inv;
        let na2 = a2 * inv;
        if !(nb0.is_finite()
            && nb1.is_finite()
            && nb2.is_finite()
            && na1.is_finite()
            && na2.is_finite())
        {
            self.set_identity();
            return;
        }
        self.b0 = nb0;
        self.b1 = nb1;
        self.b2 = nb2;
        self.a1 = na1;
        self.a2 = na2;
    }

    #[inline]
    fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let mut out_l = self.b0 * l + self.z1_l;
        let mut z1_l = self.b1 * l - self.a1 * out_l + self.z2_l;
        let mut z2_l = self.b2 * l - self.a2 * out_l;
        if !out_l.is_finite() || out_l.abs() < 1e-20 {
            out_l = 0.0;
        }
        if !z1_l.is_finite() || z1_l.abs() < 1e-20 {
            z1_l = 0.0;
        }
        if !z2_l.is_finite() || z2_l.abs() < 1e-20 {
            z2_l = 0.0;
        }
        self.z1_l = z1_l;
        self.z2_l = z2_l;

        let mut out_r = self.b0 * r + self.z1_r;
        let mut z1_r = self.b1 * r - self.a1 * out_r + self.z2_r;
        let mut z2_r = self.b2 * r - self.a2 * out_r;
        if !out_r.is_finite() || out_r.abs() < 1e-20 {
            out_r = 0.0;
        }
        if !z1_r.is_finite() || z1_r.abs() < 1e-20 {
            z1_r = 0.0;
        }
        if !z2_r.is_finite() || z2_r.abs() < 1e-20 {
            z2_r = 0.0;
        }
        self.z1_r = z1_r;
        self.z2_r = z2_r;
        (out_l, out_r)
    }
}

/// 5-band stereo RBJ biquad EQ (80 / 250 / 1000 / 4000 / 12000 Hz), zero heap allocation.
#[derive(Debug, Clone, Copy)]
pub struct FiveBandEq {
    sample_rate: f32,
    enabled: bool,
    bypass: bool,
    bands_db: [f32; 5],
    filters: [StereoBiquad; 5],
}

impl FiveBandEq {
    pub fn new(sample_rate: u32) -> Self {
        let mut eq = Self {
            sample_rate: sample_rate.max(8_000) as f32,
            enabled: false,
            bypass: true,
            bands_db: [0.0; 5],
            filters: [StereoBiquad::default(); 5],
        };
        eq.recompute();
        eq
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8_000) as f32;
        self.reset_state();
        self.recompute();
    }

    pub fn reset_state(&mut self) {
        for f in &mut self.filters {
            f.reset_state();
        }
    }

    pub fn apply_settings(&mut self, settings: &EqSettings) {
        self.enabled = settings.enabled;
        for i in 0..5 {
            self.bands_db[i] = clamp_finite(settings.bands_db[i], EQ_MIN_DB, EQ_MAX_DB, 0.0);
        }
        self.recompute();
    }

    pub fn apply_raw(&mut self, enabled: bool, bands_db: [f32; 5]) {
        self.enabled = enabled;
        for i in 0..5 {
            self.bands_db[i] = clamp_finite(bands_db[i], EQ_MIN_DB, EQ_MAX_DB, 0.0);
        }
        self.recompute();
    }

    fn recompute(&mut self) {
        self.bypass = !self.enabled || self.bands_db.iter().all(|db| db.abs() < 0.05);
        let sr = self.sample_rate;
        self.filters[0].set_low_shelf(sr, EQ_BAND_FREQS_HZ[0], 0.707, self.bands_db[0]);
        self.filters[1].set_peaking(sr, EQ_BAND_FREQS_HZ[1], 1.0, self.bands_db[1]);
        self.filters[2].set_peaking(sr, EQ_BAND_FREQS_HZ[2], 1.0, self.bands_db[2]);
        self.filters[3].set_peaking(sr, EQ_BAND_FREQS_HZ[3], 1.0, self.bands_db[3]);
        self.filters[4].set_high_shelf(sr, EQ_BAND_FREQS_HZ[4], 0.707, self.bands_db[4]);
    }

    #[inline]
    pub fn process_stereo(&mut self, mut l: f32, mut r: f32) -> (f32, f32) {
        if !l.is_finite() || l.abs() < 1e-20 {
            l = 0.0;
        }
        if !r.is_finite() || r.abs() < 1e-20 {
            r = 0.0;
        }
        if self.bypass {
            return (l, r);
        }
        for filter in &mut self.filters {
            (l, r) = filter.process_stereo(l, r);
        }
        if !l.is_finite() || l.abs() < 1e-20 {
            l = 0.0;
        }
        if !r.is_finite() || r.abs() < 1e-20 {
            r = 0.0;
        }
        (l, r)
    }
}

/// 4-point Catmull-Rom / cubic Hermite interpolation (stack-only, zero allocation).
#[inline]
pub fn cubic_hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t = clamp_finite(t, 0.0, 1.0, 0.0);
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    let out = ((c3 * t + c2) * t + c1) * t + c0;
    if out.is_finite() { out } else { y1 }
}

const REVERB_MAX_SAMPLE_RATE: usize = 384_000;
const REVERB_REF_SAMPLE_RATE: f32 = 44_100.0;
const REVERB_COMB_BASE: [usize; 4] = [1116, 1188, 1277, 1356];
const REVERB_ALLPASS_BASE: [usize; 2] = [556, 441];
const REVERB_STEREO_SPREAD_BASE: usize = 23;

#[inline]
fn scale_damp_for_sample_rate(damp_44k: f32, sample_rate: u32) -> f32 {
    let base = clamp_finite(damp_44k, 0.0, 0.99, 0.28);
    if base <= 0.0 {
        0.0
    } else {
        base.powf(REVERB_REF_SAMPLE_RATE / sample_rate.max(8_000) as f32)
    }
}

struct CombFilter {
    buf: Vec<f32>,
    active_len: usize,
    idx: usize,
    filter_store: f32,
}

impl CombFilter {
    fn new(base_len: usize) -> Self {
        let max_len = ((base_len as f32 * REVERB_MAX_SAMPLE_RATE as f32 / REVERB_REF_SAMPLE_RATE)
            .ceil() as usize)
            .max(16);
        Self {
            buf: vec![0.0; max_len],
            active_len: base_len.clamp(16, max_len),
            idx: 0,
            filter_store: 0.0,
        }
    }

    fn set_sample_rate(&mut self, base_len: usize, sample_rate: u32) {
        let scaled = ((base_len as f32 * sample_rate as f32 / REVERB_REF_SAMPLE_RATE).round()
            as usize)
            .clamp(16, self.buf.len());
        self.active_len = scaled;
        self.buf.fill(0.0);
        self.idx = 0;
        self.filter_store = 0.0;
    }

    fn clear(&mut self) {
        self.buf[..self.active_len].fill(0.0);
        self.idx = 0;
        self.filter_store = 0.0;
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.filter_store = out * (1.0 - damp) + self.filter_store * damp;
        if !self.filter_store.is_finite() || self.filter_store.abs() < 1e-20 {
            self.filter_store = 0.0;
        }
        let mut next = input + self.filter_store * feedback;
        if !next.is_finite() || next.abs() < 1e-20 {
            next = 0.0;
        }
        self.buf[self.idx] = next;
        self.idx += 1;
        if self.idx >= self.active_len {
            self.idx = 0;
        }
        out
    }
}

struct AllpassFilter {
    buf: Vec<f32>,
    active_len: usize,
    idx: usize,
}

impl AllpassFilter {
    fn new(base_len: usize) -> Self {
        let max_len = ((base_len as f32 * REVERB_MAX_SAMPLE_RATE as f32 / REVERB_REF_SAMPLE_RATE)
            .ceil() as usize)
            .max(16);
        Self {
            buf: vec![0.0; max_len],
            active_len: base_len.clamp(16, max_len),
            idx: 0,
        }
    }

    fn set_sample_rate(&mut self, base_len: usize, sample_rate: u32) {
        let scaled = ((base_len as f32 * sample_rate as f32 / REVERB_REF_SAMPLE_RATE).round()
            as usize)
            .clamp(16, self.buf.len());
        self.active_len = scaled;
        self.buf.fill(0.0);
        self.idx = 0;
    }

    fn clear(&mut self) {
        self.buf[..self.active_len].fill(0.0);
        self.idx = 0;
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let mut next = input + buf_out * 0.5;
        if !next.is_finite() || next.abs() < 1e-20 {
            next = 0.0;
        }
        let out = buf_out - next * 0.5;
        self.buf[self.idx] = next;
        self.idx += 1;
        if self.idx >= self.active_len {
            self.idx = 0;
        }
        if !out.is_finite() || out.abs() < 1e-20 {
            0.0
        } else {
            out
        }
    }
}

/// Preallocated Freeverb-style stereo reverb (4 parallel damped combs + 2 series allpasses per
/// channel). Zero heap allocations after `new()`.
pub struct StereoReverb {
    sample_rate: u32,
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    allpass_l: [AllpassFilter; 2],
    allpass_r: [AllpassFilter; 2],
    mix_ramp: AntiClickRamp,
    feedback: f32,
    damp_44k: f32,
    damp: f32,
    cleared: bool,
}

impl StereoReverb {
    pub fn new(sample_rate: u32) -> Self {
        let mut rev = Self {
            sample_rate: sample_rate.max(8_000),
            combs_l: REVERB_COMB_BASE.map(CombFilter::new),
            combs_r: REVERB_COMB_BASE.map(|b| CombFilter::new(b + REVERB_STEREO_SPREAD_BASE)),
            allpass_l: REVERB_ALLPASS_BASE.map(AllpassFilter::new),
            allpass_r: REVERB_ALLPASS_BASE
                .map(|b| AllpassFilter::new(b + REVERB_STEREO_SPREAD_BASE)),
            mix_ramp: AntiClickRamp::new(0.0),
            feedback: 0.71,
            damp_44k: 0.28,
            damp: 0.28,
            cleared: true,
        };
        rev.set_sample_rate(sample_rate);
        rev
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        self.sample_rate = sr;
        self.damp = scale_damp_for_sample_rate(self.damp_44k, sr);
        for (i, &base) in REVERB_COMB_BASE.iter().enumerate() {
            self.combs_l[i].set_sample_rate(base, sr);
            self.combs_r[i].set_sample_rate(base + REVERB_STEREO_SPREAD_BASE, sr);
        }
        for (i, &base) in REVERB_ALLPASS_BASE.iter().enumerate() {
            self.allpass_l[i].set_sample_rate(base, sr);
            self.allpass_r[i].set_sample_rate(base + REVERB_STEREO_SPREAD_BASE, sr);
        }
        self.cleared = true;
    }

    pub fn set_params(&mut self, mix: f32, room: f32) {
        let clean_mix = clamp_finite(mix, 0.0, 0.85, 0.0);
        let clean_room = clamp_finite(room, 0.15, 0.95, 0.55);
        self.feedback = (0.50 + clean_room * 0.38).min(0.88);
        self.damp_44k = 0.34 - clean_room * 0.14;
        self.damp = scale_damp_for_sample_rate(self.damp_44k, self.sample_rate);
        let ramp_frames = (self.sample_rate / 40).max(32) as usize;
        self.mix_ramp.ramp_to(clean_mix, ramp_frames);
    }

    pub fn clear(&mut self) {
        if self.cleared {
            return;
        }
        for c in &mut self.combs_l {
            c.clear();
        }
        for c in &mut self.combs_r {
            c.clear();
        }
        for a in &mut self.allpass_l {
            a.clear();
        }
        for a in &mut self.allpass_r {
            a.clear();
        }
        self.cleared = true;
    }

    #[inline]
    pub fn is_cleared(&self) -> bool {
        self.cleared
    }

    #[inline]
    pub fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.mix_ramp.current() <= 1e-5 && !self.mix_ramp.is_ramping() {
            if !self.cleared {
                self.clear();
            }
            return (l, r);
        }
        self.cleared = false;
        let wet_mix = self.mix_ramp.next_value();
        let dry_mix = 1.0 - wet_mix * 0.45;
        let input = (l + r) * 0.04;
        let mut out_l = 0.0_f32;
        let mut out_r = 0.0_f32;
        for c in &mut self.combs_l {
            out_l += c.process(input, self.feedback, self.damp);
        }
        for c in &mut self.combs_r {
            out_r += c.process(input, self.feedback, self.damp);
        }
        for a in &mut self.allpass_l {
            out_l = a.process(out_l);
        }
        for a in &mut self.allpass_r {
            out_r = a.process(out_r);
        }
        let res_l = l * dry_mix + out_l * wet_mix;
        let res_r = r * dry_mix + out_r * wet_mix;
        (
            if res_l.is_finite() { res_l } else { l },
            if res_r.is_finite() { res_r } else { r },
        )
    }

    /// Processes `(l, r)` through the reverb tank and returns pure 100% wet output
    /// without blending in the dry input signal (zero heap allocations).
    #[inline]
    pub fn process_wet_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        self.cleared = false;
        let lf = if l.is_finite() { l } else { 0.0 };
        let rf = if r.is_finite() { r } else { 0.0 };
        let input = (lf + rf) * 0.04;
        let mut out_l = 0.0_f32;
        let mut out_r = 0.0_f32;
        for c in &mut self.combs_l {
            out_l += c.process(input, self.feedback, self.damp);
        }
        for c in &mut self.combs_r {
            out_r += c.process(input, self.feedback, self.damp);
        }
        for a in &mut self.allpass_l {
            out_l = a.process(out_l);
        }
        for a in &mut self.allpass_r {
            out_r = a.process(out_r);
        }
        (flush_denormal(out_l), flush_denormal(out_r))
    }
}

#[inline]
fn flush_denormal(v: f32) -> f32 {
    if !v.is_finite() || v.abs() < 1e-20 {
        0.0
    } else {
        v
    }
}

#[inline]
fn smoothstep(x: f32, edge0: f32, edge1: f32) -> f32 {
    if !x.is_finite() || !edge0.is_finite() || !edge1.is_finite() || edge1 <= edge0 {
        return 0.0;
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn exp_sweep(start_hz: f32, end_hz: f32, t: f32) -> f32 {
    let clean_t = clamp_finite(t, 0.0, 1.0, 0.0);
    start_hz * (end_hz / start_hz).powf(clean_t)
}

/// Pre-allocated per-deck transition DSP processor for Mix styles.
/// Zero heap allocations/deallocations after `new()`.
pub struct TransitionDsp {
    sample_rate: f32,
    fx: TransitionDspFx,
    out_filter: StereoBiquad,
    in_filter: StereoBiquad,
    reverb: StereoReverb,
    update_counter: u32,
    afterglow_tail_frames: u64,
    afterglow_tail_total: u64,
}

impl TransitionDsp {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let mut out_filter = StereoBiquad::default();
        out_filter.set_identity();
        let mut in_filter = StereoBiquad::default();
        in_filter.set_identity();
        Self {
            sample_rate: sr as f32,
            fx: TransitionDspFx::GainOnly,
            out_filter,
            in_filter,
            reverb: StereoReverb::new(sr),
            update_counter: 0,
            afterglow_tail_frames: 0,
            afterglow_tail_total: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        self.sample_rate = sr as f32;
        self.out_filter.reset_state();
        self.in_filter.reset_state();
        self.reverb.set_sample_rate(sr);
        self.update_counter = 0;
        self.afterglow_tail_frames = 0;
        self.afterglow_tail_total = 0;
    }

    pub fn reset(&mut self) {
        self.fx = TransitionDspFx::GainOnly;
        self.out_filter.reset_state();
        self.out_filter.set_identity();
        self.in_filter.reset_state();
        self.in_filter.set_identity();
        self.reverb.clear();
        self.update_counter = 0;
        self.afterglow_tail_frames = 0;
        self.afterglow_tail_total = 0;
    }

    pub fn start(&mut self, fx: TransitionDspFx) {
        self.out_filter.reset_state();
        self.out_filter.set_identity();
        self.in_filter.reset_state();
        self.in_filter.set_identity();
        self.reverb.clear();
        self.fx = fx;
        self.update_counter = 0;
        self.afterglow_tail_frames = 0;
        self.afterglow_tail_total = 0;
        if fx == TransitionDspFx::ReverbAfterglow {
            self.reverb.set_params(1.0, 0.82);
        }
        self.update_filter_coeffs(0.0);
    }

    pub fn finish_crossfade(&mut self) {
        if self.fx == TransitionDspFx::ReverbAfterglow {
            let total = (self.sample_rate * 0.5).round().max(1.0) as u64;
            self.afterglow_tail_total = total;
            self.afterglow_tail_frames = total;
            self.fx = TransitionDspFx::GainOnly;
            self.out_filter.reset_state();
            self.out_filter.set_identity();
            self.in_filter.reset_state();
            self.in_filter.set_identity();
            self.update_counter = 0;
        } else {
            self.reset();
        }
    }

    #[inline]
    fn update_filter_coeffs(&mut self, p: f32) {
        let sr = self.sample_rate;
        match self.fx {
            TransitionDspFx::GainOnly | TransitionDspFx::ReverbAfterglow => {}
            TransitionDspFx::BassSwap => {
                let out_db = -18.0 * smoothstep(p, 0.12, 0.55);
                let in_db = -18.0 * (1.0 - smoothstep(p, 0.42, 0.82));
                self.out_filter.set_low_shelf(sr, 200.0, 0.707, out_db);
                self.in_filter.set_low_shelf(sr, 200.0, 0.707, in_db);
            }
            TransitionDspFx::HighPassRise => {
                let out_hz = exp_sweep(25.0, 1_400.0, p);
                let in_hz = exp_sweep(240.0, 25.0, smoothstep(p, 0.0, 0.65));
                self.out_filter.set_high_pass(sr, out_hz, 0.707);
                self.in_filter.set_high_pass(sr, in_hz, 0.707);
            }
            TransitionDspFx::HighPassSurge => {
                let out_hz = exp_sweep(35.0, 3_200.0, p);
                let out_q = 0.75 + 0.95 * smoothstep(p, 0.15, 0.75);
                let in_hz = exp_sweep(480.0, 25.0, smoothstep(p, 0.35, 0.70));
                self.out_filter.set_high_pass(sr, out_hz, out_q);
                self.in_filter.set_high_pass(sr, in_hz, 0.707);
            }
            TransitionDspFx::LowPassMelt => {
                let t = smoothstep(p, 0.10, 0.85);
                let out_hz = exp_sweep(18_000.0, 650.0, t);
                let in_hz = exp_sweep(1_100.0, 18_000.0, t);
                self.out_filter.set_low_pass(sr, out_hz, 0.707);
                self.in_filter.set_low_pass(sr, in_hz, 0.707);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn process_crossfade_frame(
        &mut self,
        progress: f32,
        out_l: f32,
        out_r: f32,
        in_l: f32,
        in_r: f32,
        g_out: f32,
        g_in: f32,
    ) -> (f32, f32) {
        let p = clamp_finite(progress, 0.0, 1.0, 0.0);
        let ol = flush_denormal(out_l);
        let or = flush_denormal(out_r);
        let il = flush_denormal(in_l);
        let ir = flush_denormal(in_r);
        let go = clamp_finite(g_out, 0.0, 2.0, 0.0);
        let gi = clamp_finite(g_in, 0.0, 2.0, 0.0);

        match self.fx {
            TransitionDspFx::GainOnly => (
                flush_denormal(ol * go + il * gi),
                flush_denormal(or * go + ir * gi),
            ),
            TransitionDspFx::ReverbAfterglow => {
                let send = smoothstep(p, 0.04, 0.35) * (1.0 - smoothstep(p, 0.68, 0.96));
                let (wet_l, wet_r) = self.reverb.process_wet_stereo(ol * send, or * send);
                (
                    flush_denormal(ol * go + wet_l * 0.55 + il * gi),
                    flush_denormal(or * go + wet_r * 0.55 + ir * gi),
                )
            }
            TransitionDspFx::BassSwap
            | TransitionDspFx::HighPassRise
            | TransitionDspFx::HighPassSurge
            | TransitionDspFx::LowPassMelt => {
                if self.update_counter == 0 {
                    self.update_filter_coeffs(p);
                }
                self.update_counter = (self.update_counter + 1) & 63;
                let (fol, for_) = self.out_filter.process_stereo(ol, or);
                let (fil, fir) = self.in_filter.process_stereo(il, ir);
                (
                    flush_denormal(fol * go + fil * gi),
                    flush_denormal(for_ * go + fir * gi),
                )
            }
        }
    }

    #[inline]
    pub fn process_post_tail(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.afterglow_tail_frames == 0 {
            return (l, r);
        }
        let fade = (self.afterglow_tail_frames as f32 / self.afterglow_tail_total.max(1) as f32)
            .clamp(0.0, 1.0);
        let (wet_l, wet_r) = self.reverb.process_wet_stereo(0.0, 0.0);
        self.afterglow_tail_frames -= 1;
        if self.afterglow_tail_frames == 0 {
            self.reverb.clear();
            self.afterglow_tail_total = 0;
        }
        (
            flush_denormal(l + wet_l * 0.55 * fade),
            flush_denormal(r + wet_r * 0.55 * fade),
        )
    }
}

/// Transparent real-time peak safety limiter (zero allocations, unity bypass below ceiling).
#[derive(Debug, Clone, Copy)]
pub struct SafetyLimiter {
    env_gain: f32,
    attack_coeff: f32,
    release_coeff: f32,
}

impl SafetyLimiter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let attack_coeff = 1.0 - (-1.0 / (0.0005 * sr)).exp();
        let release_coeff = 1.0 - (-1.0 / (0.080 * sr)).exp();
        Self {
            env_gain: 1.0,
            attack_coeff,
            release_coeff,
        }
    }

    #[inline]
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000) as f32;
        self.attack_coeff = 1.0 - (-1.0 / (0.0005 * sr)).exp();
        self.release_coeff = 1.0 - (-1.0 / (0.080 * sr)).exp();
    }

    #[inline]
    pub fn reset(&mut self) {
        self.env_gain = 1.0;
    }

    #[inline]
    pub fn process_stereo(&mut self, l: f32, r: f32) -> (f32, f32) {
        let lf = if l.is_finite() { l } else { 0.0 };
        let rf = if r.is_finite() { r } else { 0.0 };
        let peak = lf.abs().max(rf.abs());
        if peak <= SAFETY_LIMITER_CEILING && self.env_gain >= 0.99999 {
            self.env_gain = 1.0;
            return (lf, rf);
        }
        let target = if peak > SAFETY_LIMITER_CEILING {
            SAFETY_LIMITER_CEILING / peak
        } else {
            1.0
        };
        let coeff = if target < self.env_gain {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env_gain = (self.env_gain + (target - self.env_gain) * coeff).clamp(0.05, 1.0);
        (lf * self.env_gain, rf * self.env_gain)
    }
}

/// Compute linear auto-level gain from stored loudness stats with limiter-backed headroom.
pub fn compute_auto_level_gain(stats: &AutoLevelStats, target_lufs: f32) -> f32 {
    let ref_level = if stats.integrated_lufs.is_finite() && stats.integrated_lufs > -70.0 {
        stats.integrated_lufs
    } else if stats.rms_db.is_finite() && stats.rms_db > -70.0 {
        stats.rms_db
    } else {
        return 1.0;
    };
    let mut gain_db = clamp_finite(
        target_lufs - ref_level,
        AUTO_LEVEL_MIN_DB,
        AUTO_LEVEL_MAX_DB,
        0.0,
    );
    if gain_db > 0.0 && stats.peak_db.is_finite() && stats.peak_db > -60.0 {
        // Clamp lossy decode overshoots (+0.1..+6 dBFS) to 0.0 so single-sample MP3/Opus peaks
        // never steal boost or cause extra attenuation on top of loudness matching.
        let effective_peak_db = stats.peak_db.min(0.0);
        let max_safe_boost_db =
            (AUTO_LEVEL_HEADROOM_DB + AUTO_LEVEL_LIMITER_ALLOWANCE_DB - effective_peak_db).max(0.0);
        if gain_db > max_safe_boost_db {
            gain_db = max_safe_boost_db;
        }
    }
    db_to_linear(gain_db)
}

/// Compute conservative provisional gain for uncached live playback (strict peak cap, <= +2 dB).
pub fn compute_provisional_auto_level_gain(stats: &AutoLevelStats, target_lufs: f32) -> f32 {
    let ref_level = if stats.integrated_lufs.is_finite() && stats.integrated_lufs > -70.0 {
        stats.integrated_lufs
    } else if stats.rms_db.is_finite() && stats.rms_db > -70.0 {
        stats.rms_db
    } else {
        return 1.0;
    };
    let mut gain_db = clamp_finite(
        target_lufs - ref_level,
        AUTO_LEVEL_MIN_DB,
        AUTO_LEVEL_PROVISIONAL_MAX_DB,
        0.0,
    );
    if gain_db > 0.0 && stats.peak_db.is_finite() && stats.peak_db > -60.0 {
        let max_safe_boost_db = (AUTO_LEVEL_HEADROOM_DB - stats.peak_db).max(0.0);
        if gain_db > max_safe_boost_db {
            gain_db = max_safe_boost_db;
        }
    }
    db_to_linear(gain_db)
}

const LUFS_HIST_BINS: usize = 800; // -70.0 .. +10.0 LUFS in 0.1 dB steps
const LUFS_HIST_MIN_DB: f64 = -70.0;
const LUFS_HIST_STEP_DB: f64 = 0.1;

#[derive(Debug, Clone, Copy)]
struct BiquadCoeffsF64 {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadStateF64 {
    z1: f64,
    z2: f64,
}

impl BiquadStateF64 {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process(&mut self, x: f64, c: BiquadCoeffsF64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

fn k_weight_coeffs(sample_rate: u32) -> (BiquadCoeffsF64, BiquadCoeffsF64) {
    let fs = sample_rate.clamp(8_000, 384_000) as f64;
    // ITU-R BS.1770-4 Stage 1: pre-filter high shelf.
    let db = 3.999843853973347_f64;
    let f0_1 = 1681.974450955533_f64;
    let q_1 = 0.7071752369554196_f64;
    let k1 = (std::f64::consts::PI * f0_1 / fs).tan();
    let vh = 10.0_f64.powf(db / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0_1 = 1.0 + k1 / q_1 + k1 * k1;
    let s1 = BiquadCoeffsF64 {
        b0: (vh + vb * k1 / q_1 + k1 * k1) / a0_1,
        b1: 2.0 * (k1 * k1 - vh) / a0_1,
        b2: (vh - vb * k1 / q_1 + k1 * k1) / a0_1,
        a1: 2.0 * (k1 * k1 - 1.0) / a0_1,
        a2: (1.0 - k1 / q_1 + k1 * k1) / a0_1,
    };
    // ITU-R BS.1770-4 Stage 2: RLB high-pass.
    let f0_2 = 38.13547087602444_f64;
    let q_2 = 0.5003270373238773_f64;
    let k2 = (std::f64::consts::PI * f0_2 / fs).tan();
    let a0_2 = 1.0 + k2 / q_2 + k2 * k2;
    let s2 = BiquadCoeffsF64 {
        b0: 1.0 / a0_2,
        b1: -2.0 / a0_2,
        b2: 1.0 / a0_2,
        a1: 2.0 * (k2 * k2 - 1.0) / a0_2,
        a2: (1.0 - k2 / q_2 + k2 * k2) / a0_2,
    };
    (s1, s2)
}

/// ITU-R BS.1770-4 K-weighted, 400 ms block-gated (100 ms hop) loudness meter.
/// Run on the decoder thread only (never in the real-time audio callback).
#[derive(Debug, Clone)]
pub struct RunningLevelMeter {
    sample_rate: u32,
    hop_frames: usize,
    stage1: BiquadCoeffsF64,
    stage2: BiquadCoeffsF64,
    s1_l: BiquadStateF64,
    s1_r: BiquadStateF64,
    s2_l: BiquadStateF64,
    s2_r: BiquadStateF64,
    sum_sq: f64,
    samples: u64,
    peak: f32,
    total_frames: u64,
    k_total_sq: f64,
    sub_power: [f64; 4],
    sub_written: u64,
    cur_sub_sq: f64,
    cur_sub_frames: usize,
    abs_gated_sum: f64,
    abs_gated_count: u64,
    hist: Box<[u32; LUFS_HIST_BINS]>,
}

impl Default for RunningLevelMeter {
    fn default() -> Self {
        Self::new(48_000)
    }
}

impl RunningLevelMeter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.clamp(8_000, 384_000);
        let (stage1, stage2) = k_weight_coeffs(sr);
        Self {
            sample_rate: sr,
            hop_frames: ((sr / 10) as usize).max(1),
            stage1,
            stage2,
            s1_l: BiquadStateF64::default(),
            s1_r: BiquadStateF64::default(),
            s2_l: BiquadStateF64::default(),
            s2_r: BiquadStateF64::default(),
            sum_sq: 0.0,
            samples: 0,
            peak: 0.0,
            total_frames: 0,
            k_total_sq: 0.0,
            sub_power: [0.0; 4],
            sub_written: 0,
            cur_sub_sq: 0.0,
            cur_sub_frames: 0,
            abs_gated_sum: 0.0,
            abs_gated_count: 0,
            hist: Box::new([0u32; LUFS_HIST_BINS]),
        }
    }

    pub fn configure_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.clamp(8_000, 384_000);
        if sr == self.sample_rate {
            return;
        }
        let (stage1, stage2) = k_weight_coeffs(sr);
        self.sample_rate = sr;
        self.hop_frames = ((sr / 10) as usize).max(1);
        self.stage1 = stage1;
        self.stage2 = stage2;
        self.s1_l.reset();
        self.s1_r.reset();
        self.s2_l.reset();
        self.s2_r.reset();
        self.cur_sub_sq = 0.0;
        self.cur_sub_frames = 0;
    }

    pub fn observe_stereo(&mut self, l: f32, r: f32) {
        let lf = if l.is_finite() { l } else { 0.0 };
        let rf = if r.is_finite() { r } else { 0.0 };
        let l64 = lf as f64;
        let r64 = rf as f64;
        self.sum_sq += l64 * l64 + r64 * r64;
        self.samples += 2;
        self.total_frames += 1;
        let p = lf.abs().max(rf.abs());
        if p > self.peak {
            self.peak = p;
        }

        let kl = self.s2_l.process(self.s1_l.process(l64, self.stage1), self.stage2);
        let kr = self.s2_r.process(self.s1_r.process(r64, self.stage1), self.stage2);
        let k_pow = kl * kl + kr * kr;
        self.k_total_sq += k_pow;
        self.cur_sub_sq += k_pow;
        self.cur_sub_frames += 1;

        if self.cur_sub_frames >= self.hop_frames {
            let slot = (self.sub_written % 4) as usize;
            self.sub_power[slot] = self.cur_sub_sq / self.hop_frames as f64;
            self.sub_written += 1;
            self.cur_sub_sq = 0.0;
            self.cur_sub_frames = 0;

            if self.sub_written >= 4 {
                let block_power = 0.25
                    * (self.sub_power[0]
                        + self.sub_power[1]
                        + self.sub_power[2]
                        + self.sub_power[3]);
                if block_power > 0.0 {
                    let block_lufs = -0.691 + 10.0 * block_power.log10();
                    if block_lufs > LUFS_HIST_MIN_DB {
                        let idx = ((block_lufs - LUFS_HIST_MIN_DB) / LUFS_HIST_STEP_DB)
                            .floor()
                            .clamp(0.0, (LUFS_HIST_BINS - 1) as f64)
                            as usize;
                        self.hist[idx] = self.hist[idx].saturating_add(1);
                        self.abs_gated_sum += block_power;
                        self.abs_gated_count += 1;
                    }
                }
            }
        }
    }

    #[inline]
    pub fn gated_blocks(&self) -> u64 {
        self.abs_gated_count
    }

    pub fn integrated_lufs(&self) -> Option<f32> {
        if self.abs_gated_count > 0 {
            let abs_mean = self.abs_gated_sum / self.abs_gated_count as f64;
            if abs_mean > 0.0 {
                let rel_thresh = -0.691 + 10.0 * abs_mean.log10() - 10.0;
                let mut rel_sum = 0.0_f64;
                let mut rel_count = 0u64;
                for (i, &count) in self.hist.iter().enumerate() {
                    if count == 0 {
                        continue;
                    }
                    let center_lufs = LUFS_HIST_MIN_DB + (i as f64 + 0.5) * LUFS_HIST_STEP_DB;
                    if center_lufs > rel_thresh {
                        let bin_power = 10.0_f64.powf((center_lufs + 0.691) / 10.0);
                        rel_sum += count as f64 * bin_power;
                        rel_count += count as u64;
                    }
                }
                if rel_count > 0 && rel_sum > 0.0 {
                    let lufs = -0.691 + 10.0 * (rel_sum / rel_count as f64).log10();
                    if lufs.is_finite() {
                        return Some(lufs as f32);
                    }
                }
            }
        } else if self.total_frames > 0 && self.k_total_sq > 0.0 {
            let lufs = -0.691 + 10.0 * (self.k_total_sq / self.total_frames as f64).log10();
            if lufs.is_finite() && lufs > LUFS_HIST_MIN_DB {
                return Some(lufs as f32);
            }
        }
        None
    }

    pub fn snapshot(&self, track_id: u64, now_unix: u64) -> Option<AutoLevelStats> {
        if self.samples == 0 {
            return None;
        }
        let integrated_lufs = self.integrated_lufs()?;
        let rms = (self.sum_sq / self.samples as f64).sqrt() as f32;
        let rms_db = linear_to_db(rms);
        let peak_db = linear_to_db(self.peak);
        Some(AutoLevelStats {
            track_id,
            integrated_lufs,
            rms_db,
            peak_db,
            updated_at_unix: now_unix,
        })
    }

    pub fn finalize(&self, track_id: u64, now_unix: u64) -> Option<AutoLevelStats> {
        self.snapshot(track_id, now_unix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perceptual_volume_gain_is_monotonic_and_tapered() {
        assert_eq!(perceptual_volume_gain(0.0), 0.0);
        assert_eq!(perceptual_volume_gain(-0.5), 0.0);
        assert_eq!(perceptual_volume_gain(f32::NAN), 0.0);
        assert_eq!(perceptual_volume_gain(f32::INFINITY), 0.0);
        assert_eq!(perceptual_volume_gain(1.0), 1.0);
        assert_eq!(perceptual_volume_gain(1.5), 1.0);
        assert!((perceptual_volume_gain(0.5) - 0.125).abs() < 1e-6);
        assert!((perceptual_volume_gain(0.25) - 0.015625).abs() < 1e-6);

        let mut prev = -1.0_f32;
        for step in 0..=100 {
            let v = step as f32 / 100.0;
            let g = perceptual_volume_gain(v);
            assert!(g > prev, "expected monotonic increase at step {step}: {g} <= {prev}");
            prev = g;
        }
    }

    #[test]
    fn cubic_hermite_interpolates_linear_and_endpoints() {
        assert!((cubic_hermite(0.0, 1.0, 2.0, 3.0, 0.0) - 1.0).abs() < 1e-6);
        assert!((cubic_hermite(0.0, 1.0, 2.0, 3.0, 1.0) - 2.0).abs() < 1e-6);
        assert!((cubic_hermite(0.0, 1.0, 2.0, 3.0, 0.5) - 1.5).abs() < 1e-6);
        assert!((cubic_hermite(0.0, 1.0, 2.0, 3.0, 0.25) - 1.25).abs() < 1e-6);
    }

    #[test]
    fn stereo_reverb_bypass_is_identity_and_wet_tail_decays_finitely() {
        let mut rev = StereoReverb::new(48_000);
        assert_eq!(rev.process_stereo(0.42, -0.37), (0.42, -0.37));

        rev.set_params(0.4, 0.78);
        // Feed impulse then silence.
        let mut energy_early = 0.0_f32;
        let mut energy_late = 0.0_f32;
        for i in 0..48_000usize {
            let inp = if i == 0 { 0.9 } else { 0.0 };
            let (l, r) = rev.process_stereo(inp, inp);
            assert!(l.is_finite() && r.is_finite());
            if (2_000..12_000).contains(&i) {
                energy_early += l.abs() + r.abs();
            } else if i >= 40_000 {
                energy_late += l.abs() + r.abs();
            }
        }
        assert!(energy_early > 0.1, "expected audible reverb tail, got {energy_early}");
        assert!(
            energy_late < energy_early,
            "expected decaying tail: late={energy_late} early={energy_early}"
        );
    }

    #[test]
    fn allpass_is_unity_gain_and_reverb_scales_to_192khz_without_gain_surge() {
        // Parseval energy check: Schroeder allpass must preserve unit impulse energy.
        let mut ap = AllpassFilter::new(32);
        let mut energy = 0.0_f64;
        for i in 0..4_096usize {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = ap.process(x) as f64;
            energy += y * y;
        }
        assert!(
            (energy - 1.0).abs() < 1e-5,
            "expected unity-gain allpass energy == 1.0, got {energy}"
        );

        // 192 kHz DAC delay scaling and damping scaling.
        let mut rev = StereoReverb::new(192_000);
        let expected_comb_l0 = (REVERB_COMB_BASE[0] as f32 * 192_000.0 / REVERB_REF_SAMPLE_RATE)
            .round() as usize;
        assert_eq!(rev.combs_l[0].active_len, expected_comb_l0);
        assert!(rev.combs_l[0].active_len > 4_000);

        rev.set_params(0.85, 0.95);
        let expected_damp = (0.34_f32 - 0.95 * 0.14).powf(REVERB_REF_SAMPLE_RATE / 192_000.0);
        assert!((rev.damp - expected_damp).abs() < 1e-5);

        // At hot 0.85 mix / 0.95 room with loud steady sine input, peak stays well calibrated.
        let mut max_peak = 0.0_f32;
        for i in 0..48_000usize {
            let s = (std::f32::consts::TAU * 440.0 * i as f32 / 192_000.0).sin() * 0.7;
            let (l, r) = rev.process_stereo(s, s);
            assert!(l.is_finite() && r.is_finite());
            max_peak = max_peak.max(l.abs()).max(r.abs());
        }
        assert!(
            max_peak < 1.15,
            "expected calibrated reverb peak without slamming soft_clip, got {max_peak}"
        );

        // Clear resets buffers cleanly.
        rev.clear();
        assert!(rev.combs_l[0].buf[..rev.combs_l[0].active_len].iter().all(|&x| x == 0.0));
        assert!(rev.allpass_l[0].buf[..rev.allpass_l[0].active_len].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn five_band_eq_reset_state_clears_ringing_immediately() {
        let mut eq = FiveBandEq::new(48_000);
        eq.apply_raw(true, [12.0, 0.0, 0.0, 0.0, 0.0]);
        let _ = eq.process_stereo(1.0, -1.0);
        let (ring_l, ring_r) = eq.process_stereo(0.0, 0.0);
        assert!(ring_l.abs() > 1e-3 && ring_r.abs() > 1e-3);
        eq.reset_state();
        assert_eq!(eq.process_stereo(0.0, 0.0), (0.0, 0.0));
    }

    fn rms_of_mono(samples: &[f32]) -> f32 {
        let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum / samples.len().max(1) as f64).sqrt() as f32
    }

    #[test]
    fn transition_dsp_all_variants_finite_and_bounded_at_48khz() {
        let sr = 48_000_u32;
        let frames = 24_000_usize;
        let variants = [
            TransitionDspFx::GainOnly,
            TransitionDspFx::BassSwap,
            TransitionDspFx::HighPassRise,
            TransitionDspFx::HighPassSurge,
            TransitionDspFx::LowPassMelt,
            TransitionDspFx::ReverbAfterglow,
        ];
        for fx in variants {
            let mut dsp = TransitionDsp::new(sr);
            dsp.start(fx);
            let mut max_peak = 0.0_f32;
            for i in 0..frames {
                let p = i as f32 / (frames - 1) as f32;
                let (g_out, g_in) = evaluate_crossfade_gains(&CrossfadeCurve::Smooth, p);
                let out_s =
                    (std::f32::consts::TAU * 120.0 * i as f32 / sr as f32).sin() * 0.6;
                let in_s =
                    (std::f32::consts::TAU * 880.0 * i as f32 / sr as f32).sin() * 0.6;
                let (l, r) =
                    dsp.process_crossfade_frame(p, out_s, out_s, in_s, in_s, g_out, g_in);
                assert!(l.is_finite() && r.is_finite(), "non-finite output for {fx:?} at {i}");
                max_peak = max_peak.max(l.abs()).max(r.abs());
            }
            assert!(
                max_peak < 2.0,
                "expected bounded output for {fx:?}, got max_peak={max_peak}"
            );
            dsp.finish_crossfade();
        }

        // Non-finite inputs must also produce finite outputs.
        let mut dsp = TransitionDsp::new(sr);
        dsp.start(TransitionDspFx::HighPassSurge);
        let (l, r) = dsp.process_crossfade_frame(
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            0.2,
            f32::NAN,
            1.0,
        );
        assert!(l.is_finite() && r.is_finite());
    }

    #[test]
    fn transition_dsp_bass_swap_attenuates_80hz_and_preserves_4khz() {
        let sr = 48_000_u32;
        let run_tone = |freq_hz: f32| -> f32 {
            let mut dsp = TransitionDsp::new(sr);
            dsp.start(TransitionDspFx::BassSwap);
            let mut samples = Vec::with_capacity(4_000);
            for i in 0..8_000usize {
                let s = (std::f32::consts::TAU * freq_hz * i as f32 / sr as f32).sin() * 0.5;
                let (l, _) = dsp.process_crossfade_frame(0.5, s, s, 0.0, 0.0, 1.0, 0.0);
                if i >= 4_000 {
                    samples.push(l);
                }
            }
            rms_of_mono(&samples)
        };
        let input_rms = 0.5 / std::f32::consts::SQRT_2;
        let rms_80 = run_tone(80.0);
        let rms_4k = run_tone(4_000.0);
        assert!(
            rms_80 < input_rms * 0.35,
            "expected BassSwap to strongly attenuate 80 Hz at p=0.5: rms_80={rms_80} input_rms={input_rms}"
        );
        assert!(
            rms_4k > input_rms * 0.90,
            "expected BassSwap to preserve 4 kHz at p=0.5: rms_4k={rms_4k} input_rms={input_rms}"
        );
    }

    #[test]
    fn transition_dsp_high_pass_surge_attenuates_100hz_at_p08() {
        let sr = 48_000_u32;
        let mut dsp = TransitionDsp::new(sr);
        dsp.start(TransitionDspFx::HighPassSurge);
        let mut samples = Vec::with_capacity(4_000);
        for i in 0..8_000usize {
            let s = (std::f32::consts::TAU * 100.0 * i as f32 / sr as f32).sin() * 0.5;
            let (l, _) = dsp.process_crossfade_frame(0.8, s, s, 0.0, 0.0, 1.0, 0.0);
            if i >= 4_000 {
                samples.push(l);
            }
        }
        let input_rms = 0.5 / std::f32::consts::SQRT_2;
        let rms_100 = rms_of_mono(&samples);
        assert!(
            rms_100 < input_rms * 0.1,
            "expected HighPassSurge to strongly attenuate 100 Hz at p=0.8: rms_100={rms_100} input_rms={input_rms}"
        );
    }

    #[test]
    fn transition_dsp_low_pass_melt_attenuates_6khz_at_p08() {
        let sr = 48_000_u32;
        let mut dsp = TransitionDsp::new(sr);
        dsp.start(TransitionDspFx::LowPassMelt);
        let mut samples = Vec::with_capacity(4_000);
        for i in 0..8_000usize {
            let s = (std::f32::consts::TAU * 6_000.0 * i as f32 / sr as f32).sin() * 0.5;
            let (l, _) = dsp.process_crossfade_frame(0.8, s, s, 0.0, 0.0, 1.0, 0.0);
            if i >= 4_000 {
                samples.push(l);
            }
        }
        let input_rms = 0.5 / std::f32::consts::SQRT_2;
        let rms_6k = rms_of_mono(&samples);
        assert!(
            rms_6k < input_rms * 0.1,
            "expected LowPassMelt to strongly attenuate 6 kHz at p=0.8: rms_6k={rms_6k} input_rms={input_rms}"
        );
    }

    #[test]
    fn transition_dsp_reverb_afterglow_is_pure_wet_and_decays_cleanly_to_zero() {
        let sr = 48_000_u32;
        let mut rev = StereoReverb::new(sr);
        rev.set_params(1.0, 0.82);
        // Immediate impulse must have zero dry leak on sample 0 because comb delay lines start empty.
        assert_eq!(rev.process_wet_stereo(0.9, -0.9), (0.0, 0.0));

        let mut dsp = TransitionDsp::new(sr);
        dsp.start(TransitionDspFx::ReverbAfterglow);
        let frames = 24_000_usize;
        for i in 0..frames {
            let p = i as f32 / (frames - 1) as f32;
            let s = (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin() * 0.6;
            let _ = dsp.process_crossfade_frame(p, s, s, 0.0, 0.0, 1.0 - p, p);
        }
        dsp.finish_crossfade();
        assert_eq!(dsp.afterglow_tail_frames, (sr / 2) as u64);

        let mut early = Vec::with_capacity(6_000);
        let mut late = Vec::with_capacity(6_000);
        for i in 0..(sr / 2) as usize {
            let (l, r) = dsp.process_post_tail(0.0, 0.0);
            assert!(l.is_finite() && r.is_finite());
            if i < 6_000 {
                early.push(l);
            } else if i >= (sr / 2) as usize - 6_000 {
                late.push(l);
            }
        }
        let early_rms = rms_of_mono(&early);
        let late_rms = rms_of_mono(&late);
        assert!(early_rms > 1e-3, "expected audible wet tail early, got {early_rms}");
        assert!(
            late_rms < early_rms,
            "expected decaying tail: late_rms={late_rms} early_rms={early_rms}"
        );
        assert_eq!(dsp.afterglow_tail_frames, 0);
        assert!(dsp.reverb.is_cleared());
        assert_eq!(dsp.process_post_tail(0.25, -0.25), (0.25, -0.25));
    }
}

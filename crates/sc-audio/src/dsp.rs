use sc_model::{AutoLevelStats, CrossfadeCurve, EqSettings};

pub const SOFT_CLIP_KNEE: f32 = 0.95;
pub const DEFAULT_TARGET_LUFS: f32 = -14.0;
pub const AUTO_LEVEL_MIN_DB: f32 = -12.0;
pub const AUTO_LEVEL_MAX_DB: f32 = 9.0;
pub const AUTO_LEVEL_HEADROOM_DB: f32 = -0.5;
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
}

/// Compute linear auto-level gain from stored loudness stats with peak headroom protection.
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
    if stats.peak_db.is_finite() && stats.peak_db > -60.0 {
        let max_safe_db = AUTO_LEVEL_HEADROOM_DB - stats.peak_db;
        if gain_db > max_safe_db {
            gain_db = max_safe_db;
        }
    }
    db_to_linear(gain_db)
}

/// Lightweight RMS/peak meter run on the decoder thread (never in the audio callback).
#[derive(Debug, Default, Clone, Copy)]
pub struct RunningLevelMeter {
    sum_sq: f64,
    samples: u64,
    peak: f32,
}

impl RunningLevelMeter {
    pub fn observe_stereo(&mut self, l: f32, r: f32) {
        let lf = if l.is_finite() { l } else { 0.0 };
        let rf = if r.is_finite() { r } else { 0.0 };
        self.sum_sq += (lf as f64) * (lf as f64) + (rf as f64) * (rf as f64);
        self.samples += 2;
        let p = lf.abs().max(rf.abs());
        if p > self.peak {
            self.peak = p;
        }
    }

    pub fn finalize(&self, track_id: u64, now_unix: u64) -> Option<AutoLevelStats> {
        if self.samples == 0 {
            return None;
        }
        let rms = (self.sum_sq / self.samples as f64).sqrt() as f32;
        let rms_db = linear_to_db(rms);
        let peak_db = linear_to_db(self.peak);
        Some(AutoLevelStats {
            track_id,
            integrated_lufs: rms_db + 3.01,
            rms_db,
            peak_db,
            updated_at_unix: now_unix,
        })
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
}

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

const DJ_UPSAMPLE_HALF_BAND: [f32; 8] = [
    0.626753745,
    -0.184296972,
    0.08548591,
    -0.04074841,
    0.017733465,
    -0.006422798,
    0.001653314,
    -0.000158253,
];

fn apply_biquad_in_place(samples: &mut [f32], b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
    let inv_a0 = 1.0 / a0;
    let nb0 = (b0 * inv_a0) as f32;
    let nb1 = (b1 * inv_a0) as f32;
    let nb2 = (b2 * inv_a0) as f32;
    let na1 = (a1 * inv_a0) as f32;
    let na2 = (a2 * inv_a0) as f32;
    let mut z1 = 0.0_f32;
    let mut z2 = 0.0_f32;
    for s in samples.iter_mut() {
        let x = *s;
        let y = nb0 * x + z1;
        z1 = nb1 * x - na1 * y + z2;
        z2 = nb2 * x - na2 * y;
        *s = y;
    }
}

fn apply_peaking(samples: &mut [f32], sr: f64, freq_hz: f64, gain_db: f64, q: f64) {
    let w0 = std::f64::consts::TAU * freq_hz / sr;
    let c = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let a = 10.0_f64.powf(gain_db / 40.0);
    apply_biquad_in_place(
        samples,
        1.0 + alpha * a,
        -2.0 * c,
        1.0 - alpha * a,
        1.0 + alpha / a,
        -2.0 * c,
        1.0 - alpha / a,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceDspProfile {
    Standard,
    WarmRadio,
}

fn apply_studio_vocal_eq(samples: &mut [f32], sample_rate: u32, profile: VoiceDspProfile) {
    if samples.is_empty() || sample_rate < 16_000 {
        return;
    }
    let sr = sample_rate as f64;
    match profile {
        VoiceDspProfile::Standard => {
            // 1. 80 Hz Butterworth highpass: removes sub-bass & plosive rumble.
            {
                let w0 = std::f64::consts::TAU * 80.0 / sr;
                let c = w0.cos();
                let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
                apply_biquad_in_place(
                    samples,
                    (1.0 + c) * 0.5,
                    -(1.0 + c),
                    (1.0 + c) * 0.5,
                    1.0 + alpha,
                    -2.0 * c,
                    1.0 - alpha,
                );
            }
            // 2. 185 Hz +1.8 dB peaking (Q=0.85): broadcast chest warmth.
            apply_peaking(samples, sr, 185.0, 1.8, 0.85);
            // 3. 350 Hz -1.4 dB peaking (Q=1.25): carves out boxy low-mid muddiness.
            apply_peaking(samples, sr, 350.0, -1.4, 1.25);
            // 4. 3100 Hz +1.8 dB peaking (Q=0.90): vocal presence & intelligibility.
            apply_peaking(samples, sr, 3100.0, 1.8, 0.90);
            // 5. 8600 Hz +1.2 dB air + 13800 Hz Butterworth lowpass.
            if sample_rate > 24_000 {
                apply_peaking(samples, sr, 8600.0, 1.2, 0.75);
                let w0 = std::f64::consts::TAU * 13_800.0 / sr;
                let c = w0.cos();
                let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
                apply_biquad_in_place(
                    samples,
                    (1.0 - c) * 0.5,
                    1.0 - c,
                    (1.0 - c) * 0.5,
                    1.0 + alpha,
                    -2.0 * c,
                    1.0 - alpha,
                );
            }
        }
        VoiceDspProfile::WarmRadio => {
            // 1. 80 Hz Butterworth highpass: tight broadcast low-end, zero rumble.
            {
                let w0 = std::f64::consts::TAU * 80.0 / sr;
                let c = w0.cos();
                let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
                apply_biquad_in_place(
                    samples,
                    (1.0 + c) * 0.5,
                    -(1.0 + c),
                    (1.0 + c) * 0.5,
                    1.0 + alpha,
                    -2.0 * c,
                    1.0 - alpha,
                );
            }
            // 2. 125 Hz +3.4 dB peaking (Q=0.85): deep close-mic RE20/SM7B proximity chest resonance.
            apply_peaking(samples, sr, 125.0, 3.4, 0.85);
            // 3. 340 Hz -3.1 dB peaking (Q=1.15): scoops out boxy/cardboard low-mids.
            apply_peaking(samples, sr, 340.0, -3.1, 1.15);
            // 4. 3500 Hz +3.1 dB peaking (Q=0.88): crisp, balanced studio mic presence.
            apply_peaking(samples, sr, 3500.0, 3.1, 0.88);
            // 5. 7200 Hz -0.8 dB peaking (Q=2.20): surgical narrow sibilance control.
            apply_peaking(samples, sr, 7200.0, -0.8, 2.20);
            // 6. 10500 Hz +2.4 dB glossy studio air + 15500 Hz Butterworth lowpass.
            if sample_rate > 24_000 {
                apply_peaking(samples, sr, 10_500.0, 2.4, 0.70);
                let w0 = std::f64::consts::TAU * 15_500.0 / sr;
                let c = w0.cos();
                let alpha = w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
                apply_biquad_in_place(
                    samples,
                    (1.0 - c) * 0.5,
                    1.0 - c,
                    (1.0 - c) * 0.5,
                    1.0 + alpha,
                    -2.0 * c,
                    1.0 - alpha,
                );
            }
        }
    }
}

/// Broadcast-grade studio voice processor matching `prepareDjVoiceSamples` in `SC Trueshuffle.js`.
/// Trims silence, removes DC offset, Kaiser 2x upsamples 24 kHz -> 48 kHz, applies 5-stage vocal EQ,
/// runs a vocal leveler with gated active-speech RMS makeup, soft limits, and adds cosine fades.
#[cfg_attr(not(test), allow(dead_code))]
pub fn prepare_dj_voice_samples(raw_samples: &[f32], sample_rate: u32) -> Option<(Vec<f32>, u32)> {
    prepare_dj_voice_samples_with_profile(raw_samples, sample_rate, VoiceDspProfile::Standard)
}

pub fn prepare_dj_voice_samples_with_profile(
    raw_samples: &[f32],
    sample_rate: u32,
    profile: VoiceDspProfile,
) -> Option<(Vec<f32>, u32)> {
    if raw_samples.len() < 64 {
        return None;
    }
    let rate = sample_rate.clamp(8_000, 96_000);
    let threshold = 0.0022_f32;
    let mut first = 0usize;
    let mut last = raw_samples.len() - 1;
    while first < last && raw_samples[first].abs() < threshold {
        first += 1;
    }
    while last > first && raw_samples[last].abs() < threshold {
        last -= 1;
    }
    let pad = (rate as usize * 38) / 1000;
    first = first.saturating_sub(pad);
    last = (last + pad).min(raw_samples.len() - 1);
    let len = (last + 1).saturating_sub(first).max(1);

    let mut base = Vec::with_capacity(len);
    let mut dc_sum = 0.0_f64;
    for &s in &raw_samples[first..first + len] {
        let v = if s.is_finite() { s } else { 0.0 };
        base.push(v);
        dc_sum += v as f64;
    }
    let dc_mean = (dc_sum / len as f64) as f32;

    let mut raw_peak = 0.0_f32;
    for s in &mut base {
        *s -= dc_mean;
        let a = s.abs();
        if a > raw_peak {
            raw_peak = a;
        }
    }
    if raw_peak < 0.003 {
        return None;
    }

    let (mut out, out_rate) = if rate <= 28_000 {
        // 31-tap Kaiser-windowed polyphase 2x half-band upsampler (24 kHz -> 48 kHz).
        let mut up = vec![0.0_f32; len * 2];
        let at = |idx: isize| -> f32 {
            if idx >= 0 && (idx as usize) < len {
                base[idx as usize]
            } else {
                0.0
            }
        };
        for k in 0..len {
            let ki = k as isize;
            up[2 * k] = base[k];
            let mut acc = 0.0_f32;
            for (t, &coeff) in DJ_UPSAMPLE_HALF_BAND.iter().enumerate() {
                let ti = t as isize;
                acc += coeff * (at(ki - ti) + at(ki + 1 + ti));
            }
            up[2 * k + 1] = acc;
        }
        (up, rate * 2)
    } else {
        (base, rate)
    };

    apply_studio_vocal_eq(&mut out, out_rate, profile);

    let mut eq_peak = 0.0_f32;
    for &s in &out {
        let a = s.abs();
        if a > eq_peak {
            eq_peak = a;
        }
    }
    if eq_peak < 0.002 || !eq_peak.is_finite() {
        return None;
    }

    let pre_gain = if eq_peak > 0.015 {
        (0.85 / eq_peak).min(4.0)
    } else {
        1.0
    };
    let (att_secs, rel_secs, comp_thresh, comp_ratio, target_rms) = match profile {
        VoiceDspProfile::Standard => (0.004_f32, 0.085_f32, 0.20_f32, 2.8_f32, 0.27_f32),
        VoiceDspProfile::WarmRadio => (0.0025_f32, 0.060_f32, 0.145_f32, 3.8_f32, 0.295_f32),
    };
    let att_coeff = (-1.0_f32 / ((out_rate as f32 * att_secs).max(1.0))).exp();
    let rel_coeff = (-1.0_f32 / ((out_rate as f32 * rel_secs).max(1.0))).exp();
    let comp_slope = 1.0 - (1.0 / comp_ratio);
    let mut env = 0.0_f32;
    let mut active_sq = 0.0_f64;
    let mut active_cnt = 0usize;
    let mut total_sq = 0.0_f64;

    for s in &mut out {
        let x = *s * pre_gain;
        let ax = x.abs();
        env = if ax > env {
            att_coeff * env + (1.0 - att_coeff) * ax
        } else {
            rel_coeff * env + (1.0 - rel_coeff) * ax
        };
        let gr = if env > comp_thresh {
            (-comp_slope * (env / comp_thresh).ln()).exp()
        } else {
            1.0
        };
        let y = x * gr;
        *s = y;
        let y2 = (y as f64) * (y as f64);
        total_sq += y2;
        if y.abs() > 0.025 {
            active_sq += y2;
            active_cnt += 1;
        }
    }

    let out_len = out.len();
    let measured_rms = if active_cnt >= 256.min(out_len / 12) {
        (active_sq / active_cnt.max(1) as f64).sqrt() as f32
    } else {
        (total_sq / out_len.max(1) as f64).sqrt() as f32
    };
    let makeup_gain = if measured_rms > 0.01 {
        (target_rms / measured_rms).clamp(0.85, 2.85)
    } else {
        1.0
    };

    for s in &mut out {
        let mut v = *s * makeup_gain;
        if profile == VoiceDspProfile::WarmRadio {
            let sat = (v * 1.45_f32).tanh() / 1.45_f32.tanh();
            v = 0.75 * v + 0.25 * sat;
        }
        let abs = v.abs();
        if abs > 0.80 {
            let sign = if v < 0.0 { -1.0 } else { 1.0 };
            v = sign * (0.80 + 0.16 * ((abs - 0.80) / 0.16).tanh());
        }
        *s = if v.is_finite() { v.clamp(-0.98, 0.98) } else { 0.0 };
    }

    let fade_in_len = (out_len / 4).min(((out_rate as usize * 20) / 1000).max(48));
    let fade_out_len = (out_len / 4).min(((out_rate as usize * 28) / 1000).max(64));
    for (i, s) in out.iter_mut().take(fade_in_len).enumerate() {
        let w = 0.5 * (1.0 - (std::f32::consts::PI * i as f32 / fade_in_len as f32).cos());
        *s *= w;
    }
    for i in 0..fade_out_len {
        let w = 0.5 * (1.0 - (std::f32::consts::PI * i as f32 / fade_out_len as f32).cos());
        out[out_len - 1 - i] *= w;
    }
    out[0] = 0.0;
    out[out_len - 1] = 0.0;

    Some((out, out_rate))
}

pub fn encode_i16_b64(samples: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = (clamped * i16::MAX as f32).round() as i16;
        bytes.extend_from_slice(&pcm.to_le_bytes());
    }
    STANDARD.encode(&bytes)
}

#[cfg(test)]
pub fn decode_i16_b64(b64: &str) -> Vec<f32> {
    let Ok(bytes) = STANDARD.decode(b64) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let v = i16::from_le_bytes([chunk[0], chunk[1]]);
        out.push(v as f32 / i16::MAX as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_upsamples_24k_to_48k_bounds_peak_and_roundtrips_b64() {
        let sr = 24_000;
        let len = sr as usize / 2;
        let mut raw = Vec::with_capacity(len);
        for i in 0..len {
            let s = (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin() * 0.65;
            raw.push(s + 0.05); // include DC offset
        }
        let (proc_pcm, out_sr) = prepare_dj_voice_samples(&raw, sr).expect("processed audio");
        assert_eq!(out_sr, 48_000);
        assert!(proc_pcm.len() >= len * 2 - 4);
        assert!(proc_pcm.iter().all(|s| s.is_finite() && s.abs() <= 0.98));
        assert_eq!(proc_pcm[0], 0.0);
        assert_eq!(*proc_pcm.last().unwrap(), 0.0);

        let b64 = encode_i16_b64(&proc_pcm[..64]);
        let decoded = decode_i16_b64(&b64);
        assert_eq!(decoded.len(), 64);
        for (a, b) in proc_pcm[..64].iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 0.001);
        }
    }

    #[test]
    fn dsp_rejects_silence() {
        let silent = vec![0.0_f32; 2048];
        assert!(prepare_dj_voice_samples(&silent, 24_000).is_none());
    }

    #[test]
    fn warm_radio_profile_processes_24k_and_44k_cleanly_with_low_warmth() {
        let sine = |sr: u32, freq_hz: f32, amp: f32, secs: f32| -> Vec<f32> {
            let n = (sr as f32 * secs) as usize;
            (0..n)
                .map(|i| (std::f32::consts::TAU * freq_hz * i as f32 / sr as f32).sin() * amp)
                .collect()
        };
        let rms_mid = |samples: &[f32]| -> f64 {
            let start = samples.len() / 4;
            let end = samples.len() * 3 / 4;
            let slice = &samples[start..end];
            (slice.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / slice.len().max(1) as f64)
                .sqrt()
        };

        let raw_24k = sine(24_000, 155.0, 0.5, 0.4);
        let (out_48k, sr_48k) =
            prepare_dj_voice_samples_with_profile(&raw_24k, 24_000, VoiceDspProfile::WarmRadio)
                .expect("24k WarmRadio output");
        assert_eq!(sr_48k, 48_000);
        assert!(out_48k.iter().all(|s| s.is_finite() && s.abs() <= 0.98));
        assert_eq!(out_48k[0], 0.0);
        assert_eq!(*out_48k.last().unwrap(), 0.0);

        let raw_44k = sine(44_100, 155.0, 0.5, 0.4);
        let (out_44k, sr_44k) =
            prepare_dj_voice_samples_with_profile(&raw_44k, 44_100, VoiceDspProfile::WarmRadio)
                .expect("44.1k WarmRadio output");
        assert_eq!(sr_44k, 44_100);
        assert!(out_44k.iter().all(|s| s.is_finite() && s.abs() <= 0.98));
        assert_eq!(out_44k[0], 0.0);
        assert_eq!(*out_44k.last().unwrap(), 0.0);

        // Verify studio EQ shape: proximity boost at 125 Hz & presence at 3.5 kHz vs scooped 340 Hz.
        let mut eq_125 = sine(44_100, 125.0, 0.3, 0.4);
        let mut eq_340 = sine(44_100, 340.0, 0.3, 0.4);
        let mut eq_3500 = sine(44_100, 3500.0, 0.3, 0.4);
        apply_studio_vocal_eq(&mut eq_125, 44_100, VoiceDspProfile::WarmRadio);
        apply_studio_vocal_eq(&mut eq_340, 44_100, VoiceDspProfile::WarmRadio);
        apply_studio_vocal_eq(&mut eq_3500, 44_100, VoiceDspProfile::WarmRadio);
        let low_ratio = rms_mid(&eq_125) / rms_mid(&eq_340).max(1e-9);
        let pres_ratio = rms_mid(&eq_3500) / rms_mid(&eq_340).max(1e-9);
        assert!(
            low_ratio > 1.5,
            "expected WarmRadio 125Hz/340Hz energy ratio > 1.5, got {low_ratio:.3}"
        );
        assert!(
            pres_ratio > 1.5,
            "expected WarmRadio 3500Hz/340Hz energy ratio > 1.5, got {pres_ratio:.3}"
        );
    }
}

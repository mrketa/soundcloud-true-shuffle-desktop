use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use cpal::Sample;
use rtrb::RingBuffer;
use sc_audio::{
    DEFAULT_TARGET_LUFS, DualDeckMixer, MixerCommand, MixerSharedTelemetry, RunningLevelMeter,
    SAFETY_LIMITER_CEILING, SafetyLimiter, compute_auto_level_gain,
    compute_provisional_auto_level_gain, evaluate_crossfade_gains, soft_clip,
};
use sc_model::{AutoLevelStats, CrossfadeCurve, DeckId};

struct CountingAlloc;

thread_local! {
    static COUNT_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
}

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT_THIS_THREAD.with(Cell::get) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNT_THIS_THREAD.with(Cell::get) {
            DEALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAlloc = CountingAlloc;

fn fill_sine(sr: u32, freq_hz: f32, amp: f32, frames: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (std::f32::consts::TAU * freq_hz * i as f32 / sr as f32).sin() * amp;
        out.push(s);
        out.push(s);
    }
    out
}

fn push_all(prod: &mut rtrb::Producer<f32>, samples: &[f32]) {
    for &s in samples {
        prod.push(s).expect("ring buffer should have space");
    }
}

fn max_adjacent_delta(interleaved: &[f32]) -> f32 {
    let mut max_d = 0.0_f32;
    let mut prev_l = interleaved[0];
    for frame in interleaved.chunks(2).skip(1) {
        let d = (frame[0] - prev_l).abs();
        if d > max_d {
            max_d = d;
        }
        prev_l = frame[0];
    }
    max_d
}

fn rms(interleaved: &[f32]) -> f32 {
    let sum: f64 = interleaved.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / interleaved.len().max(1) as f64).sqrt() as f32
}

fn setup_mixer(
    sr: u32,
) -> (
    DualDeckMixer,
    rtrb::Producer<MixerCommand>,
    rtrb::Consumer<rtrb::Consumer<f32>>,
    std::sync::Arc<MixerSharedTelemetry>,
) {
    let (cmd_tx, cmd_rx) = RingBuffer::new(128);
    let (garb_tx, garb_rx) = RingBuffer::new(128);
    let tel = MixerSharedTelemetry::new();
    let mixer = DualDeckMixer::new(sr, 2, 0.8, false, cmd_rx, garb_tx, std::sync::Arc::clone(&tel));
    (mixer, cmd_tx, garb_rx, tel)
}

#[test]
fn zero_allocations_and_zero_deallocations_in_audio_callback() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, _tel) = setup_mixer(sr);

    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.5, sr as usize * 2));
    push_all(&mut pb, &fill_sine(sr, 660.0, 0.5, sr as usize * 2));

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 0.9,
            make_active: false,
            generation: 2,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::SetEq {
            enabled: true,
            bands_db: [3.0, -1.5, 0.5, 2.0, -1.0],
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::SetVolume(0.65))
        .unwrap();
    cmd_tx
        .push(MixerCommand::StartCrossfade {
            duration_secs: 0.5,
            curve: CrossfadeCurve::CustomBezier {
                linked: false,
                out_p1: (0.25, 0.8),
                out_p2: (0.65, 0.1),
                in_p1: (0.2, 0.15),
                in_p2: (0.7, 0.95),
            },
            fx: sc_model::TransitionDspFx::GainOnly,
        })
        .unwrap();

    let mut out = vec![0.0_f32; 512 * 2];

    ALLOCS.store(0, Ordering::SeqCst);
    DEALLOCS.store(0, Ordering::SeqCst);
    COUNT_THIS_THREAD.with(|c| c.set(true));

    for _ in 0..(sr / 512) {
        mixer.render_stereo_f32(&mut out);
    }

    COUNT_THIS_THREAD.with(|c| c.set(false));
    let allocs = ALLOCS.load(Ordering::SeqCst);
    let deallocs = DEALLOCS.load(Ordering::SeqCst);

    // Drain retired consumers off the RT thread.
    while let Ok(retired) = garb_rx.pop() {
        drop(retired);
    }

    assert_eq!(allocs, 0, "expected 0 heap allocations in render_stereo_f32");
    assert_eq!(deallocs, 0, "expected 0 heap deallocations in render_stereo_f32");
}

#[test]
fn exact_crossfade_lengths_and_zero_clicks_all_curves() {
    let sr = 48_000;
    let curves = [
        CrossfadeCurve::Smooth,
        CrossfadeCurve::Clean,
        CrossfadeCurve::Dj,
        CrossfadeCurve::CustomBezier {
            linked: true,
            out_p1: (0.4, 0.0),
            out_p2: (0.6, 1.0),
            in_p1: (0.4, 0.0),
            in_p2: (0.6, 1.0),
        },
        CrossfadeCurve::CustomBezier {
            linked: false,
            out_p1: (0.2, 0.8),
            out_p2: (0.8, 0.2),
            in_p1: (0.1, 0.3),
            in_p2: (0.7, 1.0),
        },
    ];

    for curve in &curves {
        let (g_out_0, g_in_0) = evaluate_crossfade_gains(curve, 0.0);
        let (g_out_1, g_in_1) = evaluate_crossfade_gains(curve, 1.0);
        assert!((g_out_0 - 1.0).abs() < 1e-5 && g_in_0.abs() < 1e-5);
        assert!(g_out_1.abs() < 1e-5 && (g_in_1 - 1.0).abs() < 1e-5);

        let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
        let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
        let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
        push_all(&mut pa, &fill_sine(sr, 440.0, 0.4, sr as usize * 2));
        push_all(&mut pb, &fill_sine(sr, 660.0, 0.4, sr as usize * 2));

        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: ca,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: cb,
                auto_level_gain: 1.0,
                make_active: false,
                generation: 2,
            })
            .unwrap();

        let mut warmup = vec![0.0_f32; 2048 * 2];
        mixer.render_stereo_f32(&mut warmup);

        // Exact 0.25s crossfade = 12,000 frames.
        cmd_tx
            .push(MixerCommand::StartCrossfade {
                duration_secs: 0.25,
                curve: curve.clone(),
                fx: sc_model::TransitionDspFx::GainOnly,
            })
            .unwrap();
        let mut xfade_buf = vec![0.0_f32; 12_000 * 2];
        mixer.render_stereo_f32(&mut xfade_buf);

        assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 1);
        assert_eq!(tel.active_deck.load(Ordering::Relaxed), 1);
        assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
        assert!(
            max_adjacent_delta(&xfade_buf) < 0.12,
            "curve {curve:?} had click: max_delta={}",
            max_adjacent_delta(&xfade_buf)
        );
        while let Ok(r) = garb_rx.pop() {
            drop(r);
        }
    }
}

#[test]
fn pause_resume_seek_and_skip_preempt_click_free_and_fast() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);

    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
    let (mut ps, cs) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.5, sr as usize * 2));
    push_all(&mut pb, &fill_sine(sr, 550.0, 0.5, sr as usize * 2));
    push_all(&mut ps, &fill_sine(sr, 330.0, 0.5, sr as usize * 2));

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();

    let mut buf = vec![0.0_f32; 4096 * 2];
    mixer.render_stereo_f32(&mut buf);
    assert!(max_adjacent_delta(&buf) < 0.08);

    // Pause -> must fade smoothly to silence.
    cmd_tx.push(MixerCommand::Pause).unwrap();
    mixer.render_stereo_f32(&mut buf);
    assert!(max_adjacent_delta(&buf) < 0.08);
    assert!(buf[buf.len() - 1].abs() < 1e-6);

    // Resume -> smooth fade back up.
    cmd_tx.push(MixerCommand::Resume).unwrap();
    mixer.render_stereo_f32(&mut buf);
    assert!(max_adjacent_delta(&buf) < 0.08);

    // Seek swap -> zero click.
    cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
    let mut fade_buf = vec![0.0_f32; 512 * 2];
    mixer.render_stereo_f32(&mut fade_buf);
    cmd_tx
        .push(MixerCommand::SwapDeckConsumer {
            deck: DeckId::A,
            consumer: cs,
            generation: 1,
        })
        .unwrap();
    mixer.render_stereo_f32(&mut buf);
    assert!(max_adjacent_delta(&buf) < 0.08);

    // Manual skip preempt must complete inside 15 ms (720 frames @ 48 kHz << 50 ms budget).
    cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();
    let mut skip_buf = vec![0.0_f32; 720 * 2];
    mixer.render_stereo_f32(&mut skip_buf);
    assert_eq!(tel.active_deck.load(Ordering::Relaxed), 1);
    assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 1);
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
    assert!(max_adjacent_delta(&skip_buf) < 0.08);

    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn five_band_eq_frequency_response_and_bypass() {
    let sr = 48_000;
    let frames = 24_000;

    let run_eq = |enabled: bool, bands: [f32; 5], freq: f32| -> f32 {
        let (mut mixer, mut cmd_tx, _garb, _tel) = setup_mixer(sr);
        let (mut pa, ca) = RingBuffer::new(frames * 2 + 16);
        push_all(&mut pa, &fill_sine(sr, freq, 0.25, frames));
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: ca,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::SetEq {
                enabled,
                bands_db: bands,
            })
            .unwrap();
        let mut out = vec![0.0_f32; frames * 2];
        mixer.render_stereo_f32(&mut out);
        // Skip first 4,000 frames to measure steady-state response.
        rms(&out[8_000..])
    };

    // For an RBJ low-shelf at f0=80 Hz with +9 dB gain:
    // - at the corner frequency (80 Hz), gain is ~half the shelf dB (~+4.5 dB)
    // - in the passband (30 Hz), gain approaches the full +9 dB (> +7.5 dB)
    let corner_flat = run_eq(false, [0.0; 5], 80.0);
    let corner_boost = run_eq(true, [9.0, 0.0, 0.0, 0.0, 0.0], 80.0);
    let corner_delta_db = 20.0 * (corner_boost / corner_flat).log10();
    assert!(
        (corner_delta_db - 4.5).abs() < 0.8,
        "expected ~+4.5 dB at 80 Hz shelf corner, got {corner_delta_db:.2} dB"
    );

    let sub_flat = run_eq(false, [0.0; 5], 30.0);
    let sub_boost = run_eq(true, [9.0, 0.0, 0.0, 0.0, 0.0], 30.0);
    let sub_delta_db = 20.0 * (sub_boost / sub_flat).log10();
    assert!(
        sub_delta_db > 7.5,
        "expected > +7.5 dB in 30 Hz passband, got {sub_delta_db:.2} dB"
    );

    let hi_flat = run_eq(false, [0.0; 5], 12_000.0);
    let hi_with_low_boost = run_eq(true, [9.0, 0.0, 0.0, 0.0, 0.0], 12_000.0);
    let hi_delta_db = 20.0 * (hi_with_low_boost / hi_flat).log10();
    assert!(
        hi_delta_db.abs() < 1.0,
        "expected 12 kHz untouched by 80 Hz shelf, got {hi_delta_db:.2} dB"
    );
}

#[test]
fn auto_level_and_safety_clipper_bounds() {
    let quiet = AutoLevelStats {
        track_id: 1,
        integrated_lufs: -20.0,
        rms_db: -23.0,
        peak_db: -8.0,
        updated_at_unix: 1,
    };
    let gain_quiet = compute_auto_level_gain(&quiet, -14.0);
    assert!(gain_quiet > 1.8 && gain_quiet < 2.1); // ~+6 dB

    let hot_peak = AutoLevelStats {
        track_id: 2,
        integrated_lufs: -20.0,
        rms_db: -23.0,
        peak_db: -1.0,
        updated_at_unix: 1,
    };
    let gain_limited = compute_auto_level_gain(&hot_peak, -14.0);
    // Limiter-backed headroom: (-0.5 + 3.0 - (-1.0)) = +3.5 dB => ~1.496
    assert!(
        gain_limited > 1.2 && gain_limited < 1.6,
        "expected limiter-backed boost ~1.496, got {gain_limited}"
    );

    // Lossy MP3/Opus overshoot peak (+2.5 dBFS) must NOT steal boost or over-cut loudness matching.
    let mp3_overshoot = AutoLevelStats {
        track_id: 3,
        integrated_lufs: -15.3,
        rms_db: -18.3,
        peak_db: 2.5,
        updated_at_unix: 1,
    };
    let gain_os = compute_auto_level_gain(&mp3_overshoot, DEFAULT_TARGET_LUFS);
    let gain_os_db = 20.0 * gain_os.log10();
    assert!(
        (gain_os_db - 1.3).abs() < 0.05,
        "expected +1.3 dB despite +2.5 dBFS overshoot, got {gain_os_db:+.2} dB"
    );

    let loud_os = AutoLevelStats {
        track_id: 4,
        integrated_lufs: -4.0,
        rms_db: -7.0,
        peak_db: 4.5,
        updated_at_unix: 1,
    };
    let gain_loud_db = 20.0 * compute_auto_level_gain(&loud_os, DEFAULT_TARGET_LUFS).log10();
    assert!(
        (gain_loud_db - (-10.0)).abs() < 0.05,
        "expected -10.0 dB loudness cut, got {gain_loud_db:+.2} dB"
    );

    // Provisional gain caps boosts at +2.0 dB (strict peak cap) while allowing full cuts down to -12 dB.
    let prov_quiet = compute_provisional_auto_level_gain(&quiet, -14.0);
    let prov_quiet_db = 20.0 * prov_quiet.log10();
    assert!(
        (prov_quiet_db - 2.0).abs() < 0.05,
        "expected provisional +2.0 dB cap, got {prov_quiet_db:+.2} dB"
    );
    let prov_hot = compute_provisional_auto_level_gain(&hot_peak, -14.0);
    let prov_hot_db = 20.0 * prov_hot.log10();
    assert!(
        (prov_hot_db - 0.5).abs() < 0.05,
        "expected strict provisional +0.5 dB peak cap, got {prov_hot_db:+.2} dB"
    );
    let prov_loud_db = 20.0 * compute_provisional_auto_level_gain(&loud_os, -14.0).log10();
    assert!((prov_loud_db - (-10.0)).abs() < 0.05);

    assert!(soft_clip(10.0) <= 1.0 && soft_clip(10.0) > 0.95);
    assert!(soft_clip(-10.0) >= -1.0 && soft_clip(-10.0) < -0.95);
    assert_eq!(soft_clip(f32::INFINITY), 0.0);
    assert_eq!(soft_clip(f32::NAN), 0.0);
}

#[test]
fn hundred_track_switch_soak_zero_underruns_zero_rt_allocs() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);

    let (mut pa0, ca0) = RingBuffer::new(sr as usize * 2);
    let sine = fill_sine(sr, 440.0, 0.3, 4096);
    push_all(&mut pa0, &sine);
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca0,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();

    let mut active = DeckId::A;
    let mut render_buf = vec![0.0_f32; 512 * 2];
    let mut total_rt_allocs = 0usize;
    let mut total_rt_deallocs = 0usize;

    for i in 0..100usize {
        let standby = match active {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        };
        let (mut p_next, c_next) = RingBuffer::new(sr as usize * 2);
        let freq = 300.0 + (i % 10) as f32 * 45.0;
        let next_samples = fill_sine(sr, freq, 0.3, 4096);
        push_all(&mut p_next, &next_samples);

        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: standby,
                consumer: c_next,
                auto_level_gain: 1.0,
                make_active: false,
                generation: (i + 2) as u64,
            })
            .unwrap();
        cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();

        ALLOCS.store(0, Ordering::SeqCst);
        DEALLOCS.store(0, Ordering::SeqCst);
        COUNT_THIS_THREAD.with(|c| c.set(true));
        mixer.render_stereo_f32(&mut render_buf);
        COUNT_THIS_THREAD.with(|c| c.set(false));
        total_rt_allocs += ALLOCS.load(Ordering::SeqCst);
        total_rt_deallocs += DEALLOCS.load(Ordering::SeqCst);

        while let Ok(retired) = garb_rx.pop() {
            drop(retired);
        }
        active = standby;
    }

    assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 100);
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
    assert_eq!(total_rt_allocs, 0);
    assert_eq!(total_rt_deallocs, 0);
}

#[test]
fn solo_fade_out_and_standby_fade_in_are_click_free_and_exact() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.4, sr as usize * 2));
    push_all(&mut pb, &fill_sine(sr, 660.0, 0.4, sr as usize * 2));

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();

    let mut warmup = vec![0.0_f32; 1024 * 2];
    mixer.render_stereo_f32(&mut warmup);

    // Solo fade-out over 0.25s = 12,000 frames must smoothly hit 0 and pause Deck A.
    cmd_tx
        .push(MixerCommand::StartFadeOut {
            duration_secs: 0.25,
            curve: CrossfadeCurve::Smooth,
        })
        .unwrap();
    let mut fade_out_buf = vec![0.0_f32; 12_000 * 2];
    mixer.render_stereo_f32(&mut fade_out_buf);

    assert!(!tel.playing.load(Ordering::Relaxed));
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
    assert!(
        max_adjacent_delta(&fade_out_buf) < 0.12,
        "solo fade-out click: {}",
        max_adjacent_delta(&fade_out_buf)
    );
    let tail_peak = fade_out_buf[fade_out_buf.len() - 200..]
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(tail_peak < 0.02, "expected silent tail, got {tail_peak}");

    // Standby fade-in swap to Deck B over 0.25s must resume cleanly with 0 underruns and no click.
    cmd_tx
        .push(MixerCommand::PreemptToStandbyWithFadeIn {
            duration_secs: 0.25,
            curve: CrossfadeCurve::Smooth,
        })
        .unwrap();
    let mut fade_in_buf = vec![0.0_f32; 12_000 * 2];
    mixer.render_stereo_f32(&mut fade_in_buf);

    assert!(tel.playing.load(Ordering::Relaxed));
    assert_eq!(tel.active_deck.load(Ordering::Relaxed), 1);
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
    assert!(
        max_adjacent_delta(&fade_in_buf) < 0.12,
        "standby fade-in click: {}",
        max_adjacent_delta(&fade_in_buf)
    );
    let start_peak = fade_in_buf[..100]
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    let end_peak = fade_in_buf[fade_in_buf.len() - 400..]
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(start_peak < 0.05 && end_peak > 0.25);

    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn voice_overlay_ducks_music_plays_while_paused_and_allocates_zero_in_rt_callback() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);

    // 1. Verify voice overlay plays cleanly while music decks are paused.
    let voice_len = sr as usize / 2; // 0.5s
    let (mut pv1, cv1) = RingBuffer::new(voice_len);
    for i in 0..voice_len {
        let s = (std::f32::consts::TAU * 300.0 * i as f32 / sr as f32).sin() * 0.4;
        pv1.push(s).unwrap();
    }
    cmd_tx
        .push(MixerCommand::PlayVoiceOverlay {
            consumer: cv1,
            voice_gain: 1.0,
            duck_gain: 0.24,
            attack_secs: 0.05,
            release_secs: 0.05,
        })
        .unwrap();

    let mut paused_buf = vec![0.0_f32; 4096 * 2];
    let mut finish_buf = vec![0.0_f32; voice_len * 2];

    ALLOCS.store(0, Ordering::Relaxed);
    DEALLOCS.store(0, Ordering::Relaxed);
    COUNT_THIS_THREAD.with(|c| c.set(true));
    mixer.render_stereo_f32(&mut paused_buf);
    mixer.render_stereo_f32(&mut finish_buf);
    COUNT_THIS_THREAD.with(|c| c.set(false));

    assert_eq!(ALLOCS.load(Ordering::Relaxed), 0, "voice render allocated");
    assert_eq!(DEALLOCS.load(Ordering::Relaxed), 0, "voice render deallocated");
    assert!(rms(&paused_buf) > 0.1, "expected audible voice while paused");
    assert!(!tel.voice_playing.load(Ordering::Relaxed));

    // Reap retired consumer off the RT thread.
    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }

    // 2. Verify music ducking when playing + cancel restores level with zero RT allocs.
    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.5, sr as usize * 2));
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    let mut before_buf = vec![0.0_f32; 4096 * 2];
    mixer.render_stereo_f32(&mut before_buf);
    let rms_before = rms(&before_buf);

    let (mut pv2, cv2) = RingBuffer::new(sr as usize);
    for _ in 0..sr as usize {
        pv2.push(0.0).unwrap();
    }
    cmd_tx
        .push(MixerCommand::PlayVoiceOverlay {
            consumer: cv2,
            voice_gain: 1.0,
            duck_gain: 0.24,
            attack_secs: 0.02,
            release_secs: 0.02,
        })
        .unwrap();
    let mut duck_attack = vec![0.0_f32; 4096 * 2];
    let mut ducked_buf = vec![0.0_f32; 4096 * 2];
    let mut cancel_buf = vec![0.0_f32; 4096 * 2];
    let mut recovered_buf = vec![0.0_f32; 4096 * 2];

    ALLOCS.store(0, Ordering::Relaxed);
    DEALLOCS.store(0, Ordering::Relaxed);
    COUNT_THIS_THREAD.with(|c| c.set(true));
    mixer.render_stereo_f32(&mut duck_attack);
    mixer.render_stereo_f32(&mut ducked_buf);
    COUNT_THIS_THREAD.with(|c| c.set(false));
    cmd_tx.push(MixerCommand::CancelVoiceOverlay).unwrap();
    COUNT_THIS_THREAD.with(|c| c.set(true));
    mixer.render_stereo_f32(&mut cancel_buf);
    mixer.render_stereo_f32(&mut recovered_buf);
    COUNT_THIS_THREAD.with(|c| c.set(false));

    assert_eq!(ALLOCS.load(Ordering::Relaxed), 0, "duck render allocated");
    assert_eq!(DEALLOCS.load(Ordering::Relaxed), 0, "duck render deallocated");

    let rms_ducked = rms(&ducked_buf);
    let rms_recovered = rms(&recovered_buf);
    assert!(
        rms_ducked < rms_before * 0.35,
        "expected ducked RMS < 35% of before: before={rms_before}, ducked={rms_ducked}"
    );
    assert!(
        rms_recovered > rms_before * 0.85,
        "expected recovered RMS > 85% of before: before={rms_before}, recovered={rms_recovered}"
    );
    assert!(!tel.voice_playing.load(Ordering::Relaxed));

    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn begin_seek_fade_without_swap_recovers_on_crossfade_and_preempt() {
    let sr = 48_000;
    // 1. Recovery via StartCrossfade
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.5, sr as usize * 2));
    push_all(&mut pb, &fill_sine(sr, 660.0, 0.5, sr as usize * 2));
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();

    let mut buf = vec![0.0_f32; 1_024 * 2];
    mixer.render_stereo_f32(&mut buf);
    cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
    mixer.render_stereo_f32(&mut buf);
    assert!(rms(&buf[buf.len() - 200..]) < 1e-4);

    cmd_tx
        .push(MixerCommand::StartCrossfade {
            duration_secs: 0.1,
            curve: CrossfadeCurve::Smooth,
            fx: sc_model::TransitionDspFx::GainOnly,
        })
        .unwrap();
    let mut xfade_buf = vec![0.0_f32; 6_000 * 2];
    mixer.render_stereo_f32(&mut xfade_buf);
    assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 1);
    assert!(rms(&xfade_buf[xfade_buf.len() - 2_000..]) > 0.15);
    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }

    // 2. Recovery via PreemptToStandby
    let (mut mixer2, mut cmd_tx2, mut garb_rx2, tel2) = setup_mixer(sr);
    let (mut pa2, ca2) = RingBuffer::new(sr as usize * 4);
    let (mut pb2, cb2) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa2, &fill_sine(sr, 440.0, 0.5, sr as usize * 2));
    push_all(&mut pb2, &fill_sine(sr, 660.0, 0.5, sr as usize * 2));
    cmd_tx2
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca2,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx2
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb2,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();
    mixer2.render_stereo_f32(&mut buf);
    cmd_tx2.push(MixerCommand::BeginSeekFade).unwrap();
    mixer2.render_stereo_f32(&mut buf);
    assert!(rms(&buf[buf.len() - 200..]) < 1e-4);

    cmd_tx2.push(MixerCommand::PreemptToStandby).unwrap();
    let mut after_preempt = vec![0.0_f32; 2_048 * 2];
    mixer2.render_stereo_f32(&mut after_preempt);
    assert_eq!(tel2.preempt_swaps.load(Ordering::Relaxed), 1);
    assert!(rms(&after_preempt[after_preempt.len() - 1_000..]) > 0.15);
    while let Ok(r) = garb_rx2.pop() {
        drop(r);
    }
}

#[test]
fn start_crossfade_while_paused_resumes_and_completes_without_deadlock() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.5, sr as usize * 2));
    push_all(&mut pb, &fill_sine(sr, 660.0, 0.5, sr as usize * 2));

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();
    let mut warmup = vec![0.0_f32; 1_024 * 2];
    mixer.render_stereo_f32(&mut warmup);
    cmd_tx.push(MixerCommand::Pause).unwrap();
    mixer.render_stereo_f32(&mut warmup);
    assert!(!tel.playing.load(Ordering::Relaxed));

    cmd_tx
        .push(MixerCommand::StartCrossfade {
            duration_secs: 0.1,
            curve: CrossfadeCurve::Clean,
            fx: sc_model::TransitionDspFx::GainOnly,
        })
        .unwrap();
    let mut out = vec![0.0_f32; 6_000 * 2];
    mixer.render_stereo_f32(&mut out);
    assert!(tel.playing.load(Ordering::Relaxed));
    assert!(!tel.crossfade_active.load(Ordering::Relaxed));
    assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 1);
    assert_eq!(tel.active_deck.load(Ordering::Relaxed), 1);
    assert!(rms(&out[out.len() - 1_000..]) > 0.15);

    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn preempt_followed_immediately_by_pause_completes_swap_while_paused() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let (mut pa, ca) = RingBuffer::new(sr as usize * 4);
    let (mut pb, cb) = RingBuffer::new(sr as usize * 4);
    push_all(&mut pa, &fill_sine(sr, 440.0, 0.5, sr as usize));
    push_all(&mut pb, &fill_sine(sr, 660.0, 0.5, sr as usize));

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();
    let mut buf = vec![0.0_f32; 512 * 2];
    mixer.render_stereo_f32(&mut buf);

    cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();
    cmd_tx.push(MixerCommand::Pause).unwrap();
    mixer.render_stereo_f32(&mut buf);

    assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 1);
    assert_eq!(tel.active_deck.load(Ordering::Relaxed), 1);
    assert!(!tel.playing.load(Ordering::Relaxed));
    assert!(!tel.active_deck_drained.load(Ordering::Relaxed));

    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn stale_swap_deck_consumer_generation_is_ignored() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, _tel) = setup_mixer(sr);
    let (mut p_old, c_old) = RingBuffer::new(4_096);
    let (mut p_new, c_new) = RingBuffer::new(4_096);
    let (mut p_stale, c_stale) = RingBuffer::new(4_096);
    for _ in 0..1_024 {
        p_old.push(0.1).unwrap();
        p_old.push(0.1).unwrap();
        p_new.push(0.6).unwrap();
        p_new.push(0.6).unwrap();
        p_stale.push(-0.6).unwrap();
        p_stale.push(-0.6).unwrap();
    }

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: c_old,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: c_new,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 2,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::SwapDeckConsumer {
            deck: DeckId::A,
            consumer: c_stale,
            generation: 1,
        })
        .unwrap();

    let mut buf = vec![0.0_f32; 800 * 2];
    mixer.render_stereo_f32(&mut buf);
    let tail_avg = buf[buf.len() - 200..].iter().sum::<f32>() / 200.0;
    assert!(
        tail_avg > 0.3,
        "stale gen-1 consumer overwrote gen-2 consumer: tail_avg={tail_avg}"
    );
    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn single_sample_orphan_is_not_popped_and_channels_never_swap() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let (mut prod, cons) = RingBuffer::new(16);
    // Push ONLY a single orphan L sample.
    prod.push(0.9).unwrap();

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: cons,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();

    let mut first = [0.0_f32; 2];
    mixer.render_stereo_f32(&mut first);
    assert_eq!(first, [0.0, 0.0]);
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 1);
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 0);

    // Completing the pair yields distinct L=0.9, R=-0.4 without channel swap.
    let mut warmup = vec![0.0_f32; 500 * 2];
    let (mut p2, c2) = RingBuffer::new(2_048);
    p2.push(0.7).unwrap();
    cmd_tx
        .push(MixerCommand::SwapDeckConsumer {
            deck: DeckId::A,
            consumer: c2,
            generation: 1,
        })
        .unwrap();
    let mut one_frame = [0.0_f32; 2];
    mixer.render_stereo_f32(&mut one_frame);
    assert_eq!(one_frame, [0.0, 0.0]);
    p2.push(-0.5).unwrap();
    for _ in 0..499 {
        p2.push(0.7).unwrap();
        p2.push(-0.5).unwrap();
    }
    mixer.render_stereo_f32(&mut warmup);
    let last_l = warmup[warmup.len() - 2];
    let last_r = warmup[warmup.len() - 1];
    assert!(
        last_l > 0.4 && last_r < -0.2,
        "channels swapped: L={last_l}, R={last_r}"
    );

    while let Ok(r) = garb_rx.pop() {
        drop(r);
    }
}

#[test]
fn empty_live_producer_does_not_advance_active_frames_played() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, _garb_rx, tel) = setup_mixer(sr);
    let (mut prod, cons) = RingBuffer::new(16_384);

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: cons,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();

    // Render 48,000 frames while producer is alive and empty.
    let mut buf = vec![0.0_f32; 1_024 * 2];
    let mut rendered = 0usize;
    while rendered < 48_000 {
        let take = (48_000 - rendered).min(1_024);
        mixer.render_stereo_f32(&mut buf[..take * 2]);
        rendered += take;
    }
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 0);

    // Push 4,800 stereo frames and render 8,000 frames -> played count must be exactly 4,800.
    for _ in 0..4_800 {
        prod.push(0.25).unwrap();
        prod.push(0.25).unwrap();
    }
    let mut out = vec![0.0_f32; 8_000 * 2];
    mixer.render_stereo_f32(&mut out);
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 4_800);
}

#[test]
fn fill_output_i24_f64_u8_convert_samples_and_extra_channels_cleanly() {
    let sr = 48_000;
    let (mut cmd_tx, cmd_rx) = RingBuffer::new(16);
    let (garb_tx, _garb_rx) = RingBuffer::new(16);
    let tel = MixerSharedTelemetry::new();
    let mut mixer = DualDeckMixer::new(sr, 4, 1.0, false, cmd_rx, garb_tx, tel);

    let (mut prod, cons) = RingBuffer::new(4_096);
    for _ in 0..1_024 {
        prod.push(0.5).unwrap();
        prod.push(-0.5).unwrap();
    }
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: cons,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();

    // Warm past micro-fade using f64.
    let mut buf_f64 = vec![0.0_f64; 300 * 4];
    mixer.fill_output_f64(&mut buf_f64);
    let last_f64 = &buf_f64[buf_f64.len() - 4..];
    assert!((last_f64[0] - 0.5).abs() < 1e-4);
    assert!((last_f64[1] + 0.5).abs() < 1e-4);
    assert_eq!(last_f64[2], 0.0);
    assert_eq!(last_f64[3], 0.0);

    let mut buf_i24 = vec![cpal::I24::EQUILIBRIUM; 16 * 4];
    mixer.fill_output_i24(&mut buf_i24);
    let last_i24 = &buf_i24[buf_i24.len() - 4..];
    assert!((last_i24[0].inner() - 4_194_304).abs() < 200);
    assert!((last_i24[1].inner() + 4_194_304).abs() < 200);
    assert_eq!(last_i24[2], cpal::I24::EQUILIBRIUM);
    assert_eq!(last_i24[3], cpal::I24::EQUILIBRIUM);

    let mut buf_u8 = vec![128_u8; 16 * 4];
    mixer.fill_output_u8(&mut buf_u8);
    let last_u8 = &buf_u8[buf_u8.len() - 4..];
    assert!((last_u8[0] as i32 - 191).abs() <= 1);
    assert!((last_u8[1] as i32 - 64).abs() <= 1);
    assert_eq!(last_u8[2], 128);
    assert_eq!(last_u8[3], 128);
}

#[test]
fn mpeg_ts_interleaved_second_audio_pid_preserves_primary_continuation() {
    let make_pkt = |pid: u16, pusi: bool, payload: &[u8]| -> [u8; 188] {
        let mut pkt = [0xFF_u8; 188];
        pkt[0] = 0x47;
        pkt[1] = (if pusi { 0x40 } else { 0x00 }) | ((pid >> 8) as u8 & 0x1F);
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = 0x10; // payload only
        let n = payload.len().min(184);
        pkt[4..4 + n].copy_from_slice(&payload[..n]);
        pkt
    };

    // Primary audio PID 0x0100 starts a PES packet.
    let mut pes1 = vec![0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x00, 0x00];
    pes1.extend_from_slice(&[0xAA; 175]);
    let p1 = make_pkt(0x0100, true, &pes1);

    // Interleaved secondary audio PID 0x0101 emits PUSI.
    let mut pes2 = vec![0x00, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x80, 0x00, 0x00];
    pes2.extend_from_slice(&[0xBB; 175]);
    let p2 = make_pkt(0x0101, true, &pes2);

    // Continuation packet for primary audio PID 0x0100 MUST NOT be dropped.
    let cont = [0xCC; 184];
    let p3 = make_pkt(0x0100, false, &cont);

    let mut ts = Vec::with_capacity(188 * 3);
    ts.extend_from_slice(&p1);
    ts.extend_from_slice(&p2);
    ts.extend_from_slice(&p3);

    let extracted = sc_audio::mpeg_ts::extract_audio_pes(&ts);
    assert_eq!(extracted.len(), 175 + 184);
    assert!(extracted[..175].iter().all(|&b| b == 0xAA));
    assert!(extracted[175..].iter().all(|&b| b == 0xCC));
}

#[test]
fn abandoned_single_sample_standby_counts_as_drained_and_rejects_swap() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, _garb_rx, tel) = setup_mixer(sr);
    let (mut pa, ca) = RingBuffer::new(4_096);
    for _ in 0..512 {
        pa.push(0.3).unwrap();
        pa.push(0.3).unwrap();
    }
    let (mut pb, cb) = RingBuffer::new(16);
    // Single orphan sample then producer drops -> cannot form a stereo frame, must be drained.
    pb.push(0.9).unwrap();
    drop(pb);

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 2,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::StartCrossfade {
            duration_secs: 0.1,
            curve: CrossfadeCurve::Smooth,
            fx: sc_model::TransitionDspFx::GainOnly,
        })
        .unwrap();
    cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();
    cmd_tx
        .push(MixerCommand::PreemptToStandbyWithFadeIn {
            duration_secs: 0.1,
            curve: CrossfadeCurve::Smooth,
        })
        .unwrap();

    let mut out = vec![0.0_f32; 512 * 2];
    mixer.render_stereo_f32(&mut out);

    assert_eq!(tel.standby_rejected.load(Ordering::Relaxed), 3);
    assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 0);
    assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 0);
    assert_eq!(tel.active_deck.load(Ordering::Relaxed), 0);
}

#[test]
fn itu_r_bs1770_meter_accuracy_k_weighting_and_gating() {
    for sr in [44_100u32, 48_000, 96_000] {
        let mut meter = RunningLevelMeter::new(sr);
        for i in 0..(sr as usize * 2) {
            let s = (std::f32::consts::TAU * 1_000.0 * i as f32 / sr as f32).sin();
            meter.observe_stereo(s, s);
        }
        let lufs = meter.integrated_lufs().expect("1kHz sine LUFS");
        assert!(
            (lufs - (-0.04)).abs() < 0.2,
            "sr={sr}: expected ~-0.04 LUFS for 1kHz stereo 0 dBFS, got {lufs:.3}"
        );
    }

    // 50 Hz sub-bass must be attenuated > 4 dB compared to unweighted stereo RMS (~0 dBFS).
    let mut sub_meter = RunningLevelMeter::new(48_000);
    for i in 0..(48_000 * 2) {
        let s = (std::f32::consts::TAU * 50.0 * i as f32 / 48_000.0).sin();
        sub_meter.observe_stereo(s, s);
    }
    let sub_lufs = sub_meter.integrated_lufs().expect("50Hz sine LUFS");
    assert!(
        sub_lufs < -4.0,
        "expected 50 Hz sub-bass K-weighted attenuation > 4 dB, got {sub_lufs:.3} LUFS"
    );

    // 50% silence + 50% ~-10 LUFS tone must gate out the silence (within +-0.5 dB of -10 LUFS).
    let mut gated = RunningLevelMeter::new(48_000);
    let amp = 10.0_f32.powf((-10.0 + 0.04) / 20.0);
    for _ in 0..(48_000 * 3) {
        gated.observe_stereo(0.0, 0.0);
    }
    for i in 0..(48_000 * 3) {
        let s = amp * (std::f32::consts::TAU * 1_000.0 * i as f32 / 48_000.0).sin();
        gated.observe_stereo(s, s);
    }
    let gated_lufs = gated.integrated_lufs().expect("gated LUFS");
    assert!(
        (gated_lufs - (-10.0)).abs() < 0.5,
        "expected silence gated out (~-10.0 LUFS), got {gated_lufs:.3}"
    );
}

#[test]
fn safety_limiter_is_identity_below_ceiling_and_smoothly_limits_overs() {
    let mut lim = SafetyLimiter::new(48_000);
    assert_eq!(lim.process_stereo(0.5, -0.75), (0.5, -0.75));
    assert_eq!(
        lim.process_stereo(SAFETY_LIMITER_CEILING, -SAFETY_LIMITER_CEILING),
        (SAFETY_LIMITER_CEILING, -SAFETY_LIMITER_CEILING)
    );

    let mut max_out = 0.0_f32;
    for _ in 0..4_800 {
        let (l, r) = lim.process_stereo(1.5, -1.5);
        assert!(l.is_finite() && r.is_finite());
        max_out = max_out.max(l.abs()).max(r.abs());
    }
    let (tail_l, tail_r) = lim.process_stereo(1.5, -1.5);
    assert!(
        tail_l.abs() <= SAFETY_LIMITER_CEILING + 0.01
            && tail_r.abs() <= SAFETY_LIMITER_CEILING + 0.01,
        "expected limiter steady output <= ceiling, got ({tail_l}, {tail_r})"
    );
    assert!(max_out >= SAFETY_LIMITER_CEILING);
}

#[test]
fn set_deck_auto_level_gain_ramps_honors_generation_and_zero_rt_allocs() {
    let sr = 48_000;
    let (mut mixer, mut cmd_tx, mut _garb_rx, _tel) = setup_mixer(sr);
    let (mut prod, cons) = RingBuffer::<f32>::new(sr as usize * 4);
    for _ in 0..(sr as usize * 2) {
        prod.push(0.5).unwrap();
        prod.push(0.5).unwrap();
    }
    cmd_tx.push(MixerCommand::SetVolume(1.0)).unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: cons,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 7,
        })
        .unwrap();
    let mut warmup = vec![0.0_f32; 512 * 2];
    mixer.render_stereo_f32(&mut warmup);

    // Wrong generation MUST be ignored.
    cmd_tx
        .push(MixerCommand::SetDeckAutoLevelGain {
            deck: DeckId::A,
            generation: 99,
            gain: 0.2,
            ramp_ms: 0,
        })
        .unwrap();
    let mut same = vec![0.0_f32; 256 * 2];
    mixer.render_stereo_f32(&mut same);
    let avg_same = same[same.len() - 64..].iter().sum::<f32>() / 64.0;
    assert!((avg_same - 0.5).abs() < 0.02, "wrong gen altered gain: {avg_same}");

    // Matching generation ramps smoothly with 0 RT allocations (including under varispeed).
    cmd_tx
        .push(MixerCommand::SetPlaybackSpeed(1.25))
        .unwrap();
    cmd_tx
        .push(MixerCommand::SetDeckAutoLevelGain {
            deck: DeckId::A,
            generation: 7,
            gain: 0.4,
            ramp_ms: 20,
        })
        .unwrap();
    let mut out = vec![0.0_f32; 4_800 * 2];
    let a0 = ALLOCS.load(Ordering::SeqCst);
    let d0 = DEALLOCS.load(Ordering::SeqCst);
    COUNT_THIS_THREAD.with(|c| c.set(true));
    mixer.render_stereo_f32(&mut out);
    COUNT_THIS_THREAD.with(|c| c.set(false));
    let allocs = ALLOCS.load(Ordering::SeqCst).saturating_sub(a0);
    let deallocs = DEALLOCS.load(Ordering::SeqCst).saturating_sub(d0);
    assert_eq!(allocs, 0, "expected 0 RT allocs");
    assert_eq!(deallocs, 0, "expected 0 RT deallocs");
    let head_avg = out[..64].iter().sum::<f32>() / 64.0;
    let tail_avg = out[out.len() - 64..].iter().sum::<f32>() / 64.0;
    assert!(head_avg > 0.42, "expected smooth ramp start near 0.5, got {head_avg}");
    assert!((tail_avg - 0.2).abs() < 0.02, "expected settled gain 0.2, got {tail_avg}");
}

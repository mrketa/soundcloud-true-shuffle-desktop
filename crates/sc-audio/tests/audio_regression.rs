use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use rtrb::RingBuffer;
use sc_audio::{
    DualDeckMixer, MixerCommand, MixerSharedTelemetry, compute_auto_level_gain,
    evaluate_crossfade_gains, soft_clip,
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
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 0.9,
            make_active: false,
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
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: cb,
                auto_level_gain: 1.0,
                make_active: false,
            })
            .unwrap();

        let mut warmup = vec![0.0_f32; 2048 * 2];
        mixer.render_stereo_f32(&mut warmup);

        // Exact 0.25s crossfade = 12,000 frames.
        cmd_tx
            .push(MixerCommand::StartCrossfade {
                duration_secs: 0.25,
                curve: curve.clone(),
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
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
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
    assert!(gain_limited < 1.1); // headroom clamped to <= -0.5 dB peak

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
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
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

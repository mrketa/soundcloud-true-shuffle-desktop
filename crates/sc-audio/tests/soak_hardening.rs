use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rtrb::RingBuffer;
use sc_audio::{DualDeckMixer, MixerCommand, MixerSharedTelemetry};
use sc_model::{CrossfadeCurve, DeckId};

struct CountingAlloc;

thread_local! {
    static COUNT_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
    static TL_ALLOCS: Cell<usize> = const { Cell::new(0) };
    static TL_DEALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT_THIS_THREAD.with(Cell::get) {
            TL_ALLOCS.with(|c| c.set(c.get() + 1));
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNT_THIS_THREAD.with(Cell::get) {
            TL_DEALLOCS.with(|c| c.set(c.get() + 1));
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL_ALLOC: CountingAlloc = CountingAlloc;

fn measure_rt_allocs<F: FnOnce()>(f: F) -> (usize, usize) {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            COUNT_THIS_THREAD.with(|c| c.set(false));
        }
    }

    TL_ALLOCS.with(|c| c.set(0));
    TL_DEALLOCS.with(|c| c.set(0));
    COUNT_THIS_THREAD.with(|c| c.set(true));
    let _guard = ResetGuard;
    f();
    drop(_guard);
    (TL_ALLOCS.with(Cell::get), TL_DEALLOCS.with(Cell::get))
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
    Arc<MixerSharedTelemetry>,
) {
    let (cmd_tx, cmd_rx) = RingBuffer::new(128);
    let (garb_tx, garb_rx) = RingBuffer::new(128);
    let tel = MixerSharedTelemetry::new();
    let mixer = DualDeckMixer::new(sr, 2, 0.8, false, cmd_rx, garb_tx, Arc::clone(&tel));
    (mixer, cmd_tx, garb_rx, tel)
}

fn drain_garbage(garb_rx: &mut rtrb::Consumer<rtrb::Consumer<f32>>) {
    while let Ok(retired) = garb_rx.pop() {
        drop(retired);
    }
}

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

#[cfg(windows)]
fn process_memory_and_handles() -> (f64, u32) {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

    let mut private_mb = 0.0_f64;
    let mut handles = 0_u32;
    unsafe {
        let proc_handle = GetCurrentProcess();
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(
            proc_handle,
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        )
        .is_ok()
        {
            private_mb = pmc.PrivateUsage as f64 / (1024.0 * 1024.0);
        }
        let _ = GetProcessHandleCount(proc_handle, &mut handles);
    }
    (private_mb, handles)
}

#[cfg(target_os = "linux")]
fn process_memory_and_handles() -> (f64, u32) {
    let mut rss_anon_kb: Option<u64> = None;
    let mut vm_rss_kb: Option<u64> = None;
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("RssAnon:") {
                rss_anon_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
            } else if let Some(rest) = line.strip_prefix("VmRSS:") {
                vm_rss_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
            }
        }
    }
    let kb = rss_anon_kb.or(vm_rss_kb).unwrap_or(0);
    let handles = std::fs::read_dir("/proc/self/fd")
        .map(|iter| iter.filter_map(Result::ok).count() as u32)
        .unwrap_or(0);
    (kb as f64 / 1024.0, handles)
}

#[cfg(target_os = "macos")]
fn process_memory_and_handles() -> (f64, u32) {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let expected = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            expected,
        )
    };
    let mem_mb = if ret == expected {
        let info = unsafe { info.assume_init() };
        info.pti_resident_size as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    };
    let handles = std::fs::read_dir("/dev/fd")
        .map(|iter| iter.filter_map(Result::ok).count() as u32)
        .unwrap_or(0);
    (mem_mb, handles)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn process_memory_and_handles() -> (f64, u32) {
    (0.0, 0)
}

#[test]
fn soak_500_switches_crossfades_eq_seeks_zero_leaks() {
    let sr = 48_000;
    let ring_cap = sr as usize * 2;
    let (mut cmd_tx, cmd_rx) = RingBuffer::new(128);
    let (garb_tx, mut garb_rx) = RingBuffer::new(128);
    let tel = MixerSharedTelemetry::new();
    let mut mixer = DualDeckMixer::new(sr, 2, 0.8, false, cmd_rx, garb_tx, std::sync::Arc::clone(&tel));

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
            out_p1: (0.2, 0.85),
            out_p2: (0.8, 0.15),
            in_p1: (0.15, 0.2),
            in_p2: (0.75, 0.95),
        },
    ];

    let short_tone = fill_sine(sr, 440.0, 0.25, 2048);
    let xfade_tone = fill_sine(sr, 520.0, 0.25, 16_384);
    let seek_tone = fill_sine(sr, 330.0, 0.25, 2048);

    let (mut pa0, ca0) = RingBuffer::new(ring_cap);
    push_all(&mut pa0, &short_tone);
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca0,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 0,
        })
        .unwrap();

    let mut active = DeckId::A;
    let mut render_512 = vec![0.0_f32; 512 * 2];
    let mut render_xfade = vec![0.0_f32; 12_000 * 2]; // 0.25s exact crossfade
    let mut total_rt_allocs = 0usize;
    let mut total_rt_deallocs = 0usize;
    let mut xfade_count = 0usize;
    let mut preempt_count = 0usize;
    let mut eq_updates = 0usize;
    let mut seek_swaps = 0usize;

    let mut baseline_mem_mb = 0.0_f64;
    let mut baseline_handles = 0_u32;

    for cycle in 0..500usize {
        let is_xfade = cycle % 10 == 9; // 50 full crossfades + 450 preempt switches
        let standby = match active {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        };
        let (mut p_next, c_next) = RingBuffer::new(ring_cap);
        if is_xfade {
            push_all(&mut p_next, &xfade_tone);
        } else {
            push_all(&mut p_next, &short_tone);
        }

        // Keep active deck topped up before a full crossfade so neither deck underruns.
        if is_xfade {
            let (mut p_cur, c_cur) = RingBuffer::new(ring_cap);
            push_all(&mut p_cur, &xfade_tone);
            cmd_tx
                .push(MixerCommand::SwapDeckConsumer {
                    deck: active,
                    consumer: c_cur,
                    generation: cycle as u64,
                })
                .unwrap();
        }

        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: standby,
                consumer: c_next,
                auto_level_gain: 0.95,
                make_active: false,
                generation: (cycle + 1) as u64,
            })
            .unwrap();

        if eq_updates < 200 && cycle % 2 == 0 {
            let b = ((cycle % 7) as f32 - 3.0) * 1.5;
            cmd_tx
                .push(MixerCommand::SetEq {
                    enabled: cycle % 4 != 0,
                    bands_db: [b, -b * 0.5, 0.5, b * 0.3, -b * 0.25],
                })
                .unwrap();
            eq_updates += 1;
        }

        if is_xfade {
            let curve = curves[xfade_count % curves.len()].clone();
            cmd_tx
                .push(MixerCommand::StartCrossfade {
                    duration_secs: 0.25,
                    curve,
                    fx: sc_model::TransitionDspFx::GainOnly,
                })
                .unwrap();
            xfade_count += 1;
        } else {
            cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();
            preempt_count += 1;
        }

        let (a, d) = measure_rt_allocs(|| {
            if is_xfade {
                mixer.render_stereo_f32(&mut render_xfade);
            } else {
                mixer.render_stereo_f32(&mut render_512);
            }
        });
        total_rt_allocs += a;
        total_rt_deallocs += d;

        drain_garbage(&mut garb_rx);

        active = standby;

        if seek_swaps < 100 && cycle % 5 == 0 {
            let (mut p_seek, c_seek) = RingBuffer::new(ring_cap);
            push_all(&mut p_seek, &seek_tone);
            cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
            cmd_tx
                .push(MixerCommand::SwapDeckConsumer {
                    deck: active,
                    consumer: c_seek,
                    generation: (cycle + 1) as u64,
                })
                .unwrap();

            let (a, d) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut render_512));
            total_rt_allocs += a;
            total_rt_deallocs += d;

            drain_garbage(&mut garb_rx);
            seek_swaps += 1;
        }

        if cycle == 99 {
            let (m, h) = process_memory_and_handles();
            baseline_mem_mb = m;
            baseline_handles = h;
        }
    }

    let (end_mem_mb, end_handles) = process_memory_and_handles();
    let mem_delta_mb = end_mem_mb - baseline_mem_mb;
    let handle_delta = end_handles as i64 - baseline_handles as i64;

    println!(
        "soak_500: preempts={preempt_count} crossfades={xfade_count} eq_updates={eq_updates} \
         seeks={seek_swaps} underruns={} rt_allocs={total_rt_allocs} rt_deallocs={total_rt_deallocs} \
         mem_delta_mb={mem_delta_mb:.3} (baseline={baseline_mem_mb:.2}MB -> end={end_mem_mb:.2}MB) \
         handle_delta={handle_delta} (baseline={baseline_handles} -> end={end_handles})",
        tel.underruns.load(Ordering::Relaxed)
    );

    assert_eq!(preempt_count, 450);
    assert_eq!(xfade_count, 50);
    assert_eq!(eq_updates, 200);
    assert_eq!(seek_swaps, 100);
    assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 450);
    assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 50);
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
    assert_eq!(total_rt_allocs, 0, "unexpected RT heap allocations");
    assert_eq!(total_rt_deallocs, 0, "unexpected RT heap deallocations");
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        assert!(
            mem_delta_mb < 8.0,
            "steady-state Private Bytes grew by {mem_delta_mb:.3} MB (limit < 8.0 MB)"
        );
        assert!(
            handle_delta <= 4,
            "handle count grew by {handle_delta} (limit <= 4)"
        );
    }
}

#[test]
fn begin_seek_fade_without_swap_recovers_within_10ms_all_branches() {
    let sr = 48_000_u32;
    let frames_10ms = (sr / 100) as usize; // 480 frames = 10 ms at 48 kHz
    assert_eq!(frames_10ms, 480);
    let tone_a = fill_sine(sr, 440.0, 0.5, sr as usize);
    let tone_b = fill_sine(sr, 660.0, 0.5, sr as usize);

    // 0 = StartCrossfade, 1 = PreemptToStandby, 2 = PreemptToStandbyWithFadeIn
    for branch in 0..3u8 {
        for cycle in 0..10usize {
            let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
            let (mut pa, ca) = RingBuffer::new(sr as usize * 3);
            let (mut pb, cb) = RingBuffer::new(sr as usize * 3);
            push_all(&mut pa, &tone_a);
            push_all(&mut pb, &tone_b);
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
            let (a0, d0) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut warmup));
            assert_eq!((a0, d0), (0, 0));

            // BeginSeekFade without SwapDeckConsumer must mute down cleanly.
            cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
            let mut fade_buf = vec![0.0_f32; 512 * 2];
            let (a1, d1) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut fade_buf));
            assert_eq!((a1, d1), (0, 0));
            assert!(
                rms(&fade_buf[fade_buf.len() - 200..]) < 1e-4,
                "branch={branch} cycle={cycle}: seek fade did not silence output"
            );

            match branch {
                0 => cmd_tx
                    .push(MixerCommand::StartCrossfade {
                        duration_secs: 0.1,
                        curve: CrossfadeCurve::Smooth,
                        fx: sc_model::TransitionDspFx::GainOnly,
                    })
                    .unwrap(),
                1 => cmd_tx.push(MixerCommand::PreemptToStandby).unwrap(),
                _ => cmd_tx
                    .push(MixerCommand::PreemptToStandbyWithFadeIn {
                        duration_secs: 0.05,
                        curve: CrossfadeCurve::Smooth,
                    })
                    .unwrap(),
            }

            let mut recover_10ms = vec![0.0_f32; frames_10ms * 2];
            let (a2, d2) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut recover_10ms));
            assert_eq!((a2, d2), (0, 0), "RT allocation during 10 ms seek-fade recovery");
            assert!(recover_10ms.iter().all(|s| s.is_finite()));

            // Second half of the 10 ms window (frames 240..480) must carry non-zero recovered signal.
            let tail_rms = rms(&recover_10ms[frames_10ms..]);
            assert!(
                tail_rms > 0.05,
                "branch={branch} cycle={cycle}: RMS did not recover within 10 ms (tail_rms={tail_rms})"
            );

            // Render follow-up frames so crossfade/fade-in completes cleanly with zero underruns.
            let mut follow_up = vec![0.0_f32; 6_000 * 2];
            let (a3, d3) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut follow_up));
            assert_eq!((a3, d3), (0, 0));
            assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
            assert_eq!(tel.active_deck.load(Ordering::Relaxed), 1);
            if branch == 0 {
                assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 1);
            } else {
                assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 1);
            }
            assert!(rms(&follow_up[follow_up.len() - 1_000..]) > 0.15);

            drain_garbage(&mut garb_rx);
        }
    }
}

#[test]
fn pause_during_preempt_pending_completes_swap_and_stays_paused() {
    let sr = 48_000_u32;
    let ring_cap = sr as usize * 2;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let tone = fill_sine(sr, 440.0, 0.4, 8_192);

    let (mut pa0, ca0) = RingBuffer::new(ring_cap);
    push_all(&mut pa0, &tone);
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
    let mut mid_buf = vec![0.0_f32; 100 * 2]; // < 240-frame micro-fade so preempt_pending stays true
    let mut pause_buf = vec![0.0_f32; 512 * 2];

    for cycle in 0..20usize {
        let standby = match active {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        };
        let (mut p_next, c_next) = RingBuffer::new(ring_cap);
        push_all(&mut p_next, &tone);
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: standby,
                consumer: c_next,
                auto_level_gain: 1.0,
                make_active: false,
                generation: (cycle + 2) as u64,
            })
            .unwrap();

        let (aw, dw) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut pause_buf));
        assert_eq!((aw, dw), (0, 0));

        // Start preempt and render strictly less than 5 ms (240 frames) so preempt_pending is active.
        cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();
        let (a1, d1) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut mid_buf));
        assert_eq!((a1, d1), (0, 0));
        assert_eq!(
            tel.preempt_swaps.load(Ordering::Relaxed),
            cycle as u64,
            "cycle={cycle}: preempt finished before mid-fade Pause"
        );
        assert!(tel.playing.load(Ordering::Relaxed));

        // Pause during preempt_pending must finalize the swap while remaining paused.
        cmd_tx.push(MixerCommand::Pause).unwrap();
        let (a2, d2) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut pause_buf));
        assert_eq!((a2, d2), (0, 0));

        assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), (cycle + 1) as u64);
        assert_eq!(
            tel.active_deck.load(Ordering::Relaxed),
            match standby {
                DeckId::A => 0,
                DeckId::B => 1,
            }
        );
        assert!(!tel.playing.load(Ordering::Relaxed));
        assert!(!tel.active_deck_drained.load(Ordering::Relaxed));
        assert!(pause_buf[pause_buf.len() - 1].abs() < 1e-5);

        drain_garbage(&mut garb_rx);
        active = standby;

        if cycle + 1 < 20 {
            cmd_tx.push(MixerCommand::Resume).unwrap();
            let (ar, dr) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut pause_buf));
            assert_eq!((ar, dr), (0, 0));
        }
    }
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
}

#[test]
fn start_crossfade_while_paused_completes_without_deadlock() {
    let sr = 48_000_u32;
    let ring_cap = sr as usize * 2;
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
            out_p1: (0.2, 0.85),
            out_p2: (0.8, 0.15),
            in_p1: (0.15, 0.2),
            in_p2: (0.75, 0.95),
        },
    ];
    let tone = fill_sine(sr, 520.0, 0.45, 8_192);
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);

    let (mut pa0, ca0) = RingBuffer::new(ring_cap);
    push_all(&mut pa0, &tone);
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
    let mut warmup = vec![0.0_f32; 512 * 2];
    let mut xfade_buf = vec![0.0_f32; 4_800 * 2]; // exact 0.1s crossfade

    for (i, curve) in curves.iter().enumerate() {
        let standby = match active {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        };
        let (mut p_cur, c_cur) = RingBuffer::new(ring_cap);
        let (mut p_next, c_next) = RingBuffer::new(ring_cap);
        push_all(&mut p_cur, &tone);
        push_all(&mut p_next, &tone);
        cmd_tx
            .push(MixerCommand::SwapDeckConsumer {
                deck: active,
                consumer: c_cur,
                generation: (i + 1) as u64,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: standby,
                consumer: c_next,
                auto_level_gain: 1.0,
                make_active: false,
                generation: (i + 2) as u64,
            })
            .unwrap();

        let (ap, dp) = measure_rt_allocs(|| {
            mixer.render_stereo_f32(&mut warmup);
        });
        assert_eq!((ap, dp), (0, 0));

        cmd_tx.push(MixerCommand::Pause).unwrap();
        let (ap2, dp2) = measure_rt_allocs(|| {
            mixer.render_stereo_f32(&mut warmup);
        });
        assert_eq!((ap2, dp2), (0, 0));
        assert!(!tel.playing.load(Ordering::Relaxed));

        cmd_tx
            .push(MixerCommand::StartCrossfade {
                duration_secs: 0.1,
                curve: curve.clone(),
                fx: sc_model::TransitionDspFx::GainOnly,
            })
            .unwrap();
        let (ax, dx) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut xfade_buf));
        assert_eq!((ax, dx), (0, 0), "RT allocation in paused-start crossfade");

        assert!(tel.playing.load(Ordering::Relaxed));
        assert!(!tel.crossfade_active.load(Ordering::Relaxed));
        assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), (i + 1) as u64);
        assert_eq!(
            tel.active_deck.load(Ordering::Relaxed),
            match standby {
                DeckId::A => 0,
                DeckId::B => 1,
            }
        );
        assert!(rms(&xfade_buf[xfade_buf.len() - 1_000..]) > 0.15);

        drain_garbage(&mut garb_rx);
        active = standby;
    }
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
}

#[test]
fn atomic_stereo_alignment_under_single_sample_underruns_never_swaps_lr() {
    let sr = 48_000_u32;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    // Odd-capacity (15-slot) ringbuffer forces every wraparound to hit index 14 -> 0
    // with split slices (s1.len() == 1, s2.len() == 1) in pop_stereo.
    let (mut prod, cons) = RingBuffer::new(15);

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: cons,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();

    let mut three_frames = [0.0_f32; 6];
    let mut one_frame = [0.0_f32; 2];
    let mut frames_played_expected = 0u64;
    let mut underruns_expected = 0u64;

    for cycle in 0..500u64 {
        // Push only Left (+0.7) -> mixer must refuse to pop orphan sample.
        prod.push(0.7).unwrap();
        let (a1, d1) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut three_frames));
        assert_eq!((a1, d1), (0, 0));
        assert_eq!(three_frames, [0.0; 6], "cycle={cycle}: orphan L sample leaked");
        underruns_expected += 3;
        assert_eq!(tel.underruns.load(Ordering::Relaxed), underruns_expected);
        assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), frames_played_expected);

        // Push Right (-0.4) -> atomic stereo pair completes and pops with exact L/R polarity.
        prod.push(-0.4).unwrap();
        let (a2, d2) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut one_frame));
        assert_eq!((a2, d2), (0, 0));
        frames_played_expected += 1;
        assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), frames_played_expected);
        assert!(one_frame[0].is_finite() && one_frame[1].is_finite());

        // Past the 240-frame (5 ms) micro-fade ramp, verify strong L > 0 and R < 0 polarity (never swapped).
        if cycle >= 240 {
            assert!(
                one_frame[0] > 0.25 && one_frame[1] < -0.15,
                "cycle={cycle}: L/R swapped or attenuated: L={}, R={}",
                one_frame[0],
                one_frame[1]
            );
        }
    }

    // Also stream 128 back-to-back pairs across the odd 15-slot ringbuffer with periodic 1-sample delays.
    let mut pair_buf = [0.0_f32; 2];
    for i in 0..128usize {
        if i % 7 == 0 {
            prod.push(0.7).unwrap();
            let (au, du) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut pair_buf));
            assert_eq!((au, du), (0, 0));
            assert_eq!(pair_buf, [0.0, 0.0]);
            prod.push(-0.4).unwrap();
        } else {
            prod.push(0.7).unwrap();
            prod.push(-0.4).unwrap();
        }
        let (ar, dr) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut pair_buf));
        assert_eq!((ar, dr), (0, 0));
        assert!(
            pair_buf[0] > 0.25 && pair_buf[1] < -0.15,
            "burst i={i}: L/R swapped: L={}, R={}",
            pair_buf[0],
            pair_buf[1]
        );
    }

    drain_garbage(&mut garb_rx);
}

#[test]
fn stale_swap_deck_consumer_generation_rejected_uninterrupted() {
    let sr = 48_000_u32;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);

    // Scenario 1: older generation and mismatched future generation rejected while gen 2 plays.
    let (mut p_old, c_old) = RingBuffer::new(4_096);
    let (mut p_cur, c_cur) = RingBuffer::new(65_536);
    let (mut p_stale_low, c_stale_low) = RingBuffer::new(4_096);
    let (mut p_stale_high, c_stale_high) = RingBuffer::new(4_096);
    for _ in 0..1_024 {
        p_old.push(0.1).unwrap();
        p_old.push(0.1).unwrap();
        p_stale_low.push(-0.7).unwrap();
        p_stale_low.push(-0.7).unwrap();
        p_stale_high.push(-0.7).unwrap();
        p_stale_high.push(-0.7).unwrap();
    }
    for _ in 0..24_000 {
        p_cur.push(0.6).unwrap();
        p_cur.push(0.6).unwrap();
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
            consumer: c_cur,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 2,
        })
        .unwrap();

    let mut warmup = vec![0.0_f32; 512 * 2];
    let (aw, dw) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut warmup));
    assert_eq!((aw, dw), (0, 0));

    cmd_tx
        .push(MixerCommand::SwapDeckConsumer {
            deck: DeckId::A,
            consumer: c_stale_low,
            generation: 1,
        })
        .unwrap();
    cmd_tx
        .push(MixerCommand::SwapDeckConsumer {
            deck: DeckId::A,
            consumer: c_stale_high,
            generation: 99,
        })
        .unwrap();

    let mut block = vec![0.0_f32; 512 * 2];
    let (a1, d1) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut block));
    assert_eq!((a1, d1), (0, 0));
    assert!(
        block.iter().all(|&s| s > 0.3),
        "stale SwapDeckConsumer interrupted active gen-2 audio"
    );
    let mut scenario1_retired = 0usize;
    while let Ok(retired) = garb_rx.pop() {
        scenario1_retired += 1;
        drop(retired);
    }
    assert_eq!(
        scenario1_retired, 3,
        "Scenario 1 should retire c_old plus 2 rejected stale consumers"
    );

    // Scenario 2: ClearDeck bumps generation (2 -> 3); pre-clear SwapDeckConsumer(gen=2) is rejected.
    let (mut p_pre_clear, c_pre_clear) = RingBuffer::new(64);
    for _ in 0..16 {
        p_pre_clear.push(-0.7).unwrap();
        p_pre_clear.push(-0.7).unwrap();
    }
    cmd_tx.push(MixerCommand::ClearDeck(DeckId::A)).unwrap();
    cmd_tx
        .push(MixerCommand::SwapDeckConsumer {
            deck: DeckId::A,
            consumer: c_pre_clear,
            generation: 2,
        })
        .unwrap();
    let (ac, dc) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut block));
    assert_eq!((ac, dc), (0, 0));
    assert!(
        block.iter().all(|&s| s == 0.0),
        "pre-clear SwapDeckConsumer(gen=2) should be ignored after ClearDeck"
    );
    assert!(tel.active_deck_drained.load(Ordering::Relaxed));
    let mut cleared_retired = 0usize;
    while let Ok(retired) = garb_rx.pop() {
        cleared_retired += 1;
        drop(retired);
    }
    assert_eq!(
        cleared_retired, 2,
        "ClearDeck should retire previous active consumer and reject pre-clear SwapDeckConsumer"
    );

    let (mut p_after_clear, c_after_clear) = RingBuffer::new(65_536);
    for _ in 0..24_000 {
        p_after_clear.push(0.6).unwrap();
        p_after_clear.push(0.6).unwrap();
    }
    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: c_after_clear,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 10,
        })
        .unwrap();
    let (aw2, dw2) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut warmup));
    assert_eq!((aw2, dw2), (0, 0));
    drain_garbage(&mut garb_rx);

    // Stream 50 stale SwapDeckConsumer commands (generations 0..10 and 20..60).
    let mut retired_count = 0usize;
    for batch in 0..5u64 {
        for offset in 0..10u64 {
            let bad_gen = if batch == 0 { offset } else { 10 + batch * 10 + offset };
            let (mut ps, cs) = RingBuffer::new(64);
            for _ in 0..16 {
                ps.push(-0.7).unwrap();
                ps.push(-0.7).unwrap();
            }
            cmd_tx
                .push(MixerCommand::SwapDeckConsumer {
                    deck: DeckId::A,
                    consumer: cs,
                    generation: bad_gen,
                })
                .unwrap();
        }
        let (ab, db) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut block));
        assert_eq!((ab, db), (0, 0));
        assert!(
            block.iter().all(|&s| s > 0.3),
            "batch={batch}: stale SwapDeckConsumer interrupted active gen-10 audio"
        );
        while let Ok(retired) = garb_rx.pop() {
            retired_count += 1;
            drop(retired);
        }
    }
    assert_eq!(retired_count, 50);
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
}

#[test]
fn active_frames_played_stable_during_buffering_and_underruns() {
    let sr = 48_000_u32;
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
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

    // Render exactly 48,000 frames while producer is alive and empty.
    let mut buf = vec![0.0_f32; 1_024 * 2];
    let mut rendered = 0usize;
    let mut total_allocs = 0usize;
    let mut total_deallocs = 0usize;
    while rendered < 48_000 {
        let take = (48_000 - rendered).min(1_024);
        let (a, d) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut buf[..take * 2]));
        total_allocs += a;
        total_deallocs += d;
        rendered += take;
    }
    assert_eq!((total_allocs, total_deallocs), (0, 0));
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 0);
    assert!(!tel.active_deck_drained.load(Ordering::Relaxed));
    assert_eq!(tel.underruns.load(Ordering::Relaxed), 48_000);

    // A single orphan sample must not advance active_frames_played.
    prod.push(0.25).unwrap();
    let mut orphan_buf = vec![0.0_f32; 256 * 2];
    let (ao, do_) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut orphan_buf));
    assert_eq!((ao, do_), (0, 0));
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 0);

    // Complete that frame + push 4,799 more stereo frames (= 4,800 frames total), render 8,000 frames.
    prod.push(0.25).unwrap();
    for _ in 0..4_799 {
        prod.push(0.25).unwrap();
        prod.push(0.25).unwrap();
    }
    let mut out = vec![0.0_f32; 8_000 * 2];
    let (a2, d2) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out));
    assert_eq!((a2, d2), (0, 0));
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 4_800);

    // Push another 1,200 stereo frames and render 1,200 frames -> exact cumulative 6,000.
    for _ in 0..1_200 {
        prod.push(0.25).unwrap();
        prod.push(0.25).unwrap();
    }
    let mut out2 = vec![0.0_f32; 1_200 * 2];
    let (a3, d3) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out2));
    assert_eq!((a3, d3), (0, 0));
    assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 6_000);

    drain_garbage(&mut garb_rx);
}

#[test]
fn abandoned_consumer_with_orphan_sample_is_drained_active_and_standby() {
    let sr = 48_000_u32;

    // 1. Active deck: abandoned consumer with 1 orphan leftover sample is immediately drained.
    {
        let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
        let (mut prod, cons) = RingBuffer::new(16);
        prod.push(0.8).unwrap();
        drop(prod);

        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: cons,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        let mut out = vec![0.0_f32; 512 * 2];
        let (a, d) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out));
        assert_eq!((a, d), (0, 0));
        assert!(tel.active_deck_drained.load(Ordering::Relaxed));
        assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 0);
        assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
        assert!(out.iter().all(|&s| s == 0.0));
        drain_garbage(&mut garb_rx);
    }

    // 2. Active deck: 1 valid stereo frame + 1 orphan leftover sample -> plays 1 frame, then drained.
    {
        let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
        let (mut prod, cons) = RingBuffer::new(16);
        prod.push(0.5).unwrap();
        prod.push(-0.5).unwrap();
        prod.push(0.9).unwrap();
        drop(prod);

        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: cons,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        let mut out = vec![0.0_f32; 16 * 2];
        let (a, d) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out));
        assert_eq!((a, d), (0, 0));
        assert!(tel.active_deck_drained.load(Ordering::Relaxed));
        assert_eq!(tel.active_frames_played.load(Ordering::Relaxed), 1);
        assert_eq!(tel.underruns.load(Ordering::Relaxed), 0);
        drain_garbage(&mut garb_rx);
    }

    // 3. Standby deck: abandoned consumer with 1 orphan leftover sample rejects all swap commands.
    {
        let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
        let (mut pa, ca) = RingBuffer::new(4_096);
        for _ in 0..1_024 {
            pa.push(0.35).unwrap();
            pa.push(0.35).unwrap();
        }
        let (mut pb, cb) = RingBuffer::new(16);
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
        let (a, d) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out));
        assert_eq!((a, d), (0, 0));
        assert_eq!(tel.standby_rejected.load(Ordering::Relaxed), 3);
        assert_eq!(tel.crossfades_completed.load(Ordering::Relaxed), 0);
        assert_eq!(tel.preempt_swaps.load(Ordering::Relaxed), 0);
        assert_eq!(tel.active_deck.load(Ordering::Relaxed), 0);
        assert!(rms(&out[out.len() - 200..]) > 0.15);
        drain_garbage(&mut garb_rx);
    }
}

#[test]
fn varispeed_and_reverb_zero_rt_allocs_and_accurate_frame_rate() {
    let sr = 48_000_u32;
    let frames_per_pass = 24_000_usize; // 0.5 s rendered
    let (mut mixer, mut cmd_tx, mut garb_rx, tel) = setup_mixer(sr);
    let tone = fill_sine(sr, 440.0, 0.5, sr as usize * 3);
    let (mut prod, cons) = RingBuffer::new(sr as usize * 6);
    push_all(&mut prod, &tone);

    cmd_tx
        .push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: cons,
            auto_level_gain: 1.0,
            make_active: true,
            generation: 1,
        })
        .unwrap();
    cmd_tx.push(MixerCommand::SetPlaybackSpeed(0.84)).unwrap();
    cmd_tx
        .push(MixerCommand::SetReverb {
            mix: 0.35,
            room: 0.78,
        })
        .unwrap();

    let mut out = vec![0.0_f32; frames_per_pass * 2];
    let (a1, d1) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out));
    assert_eq!((a1, d1), (0, 0), "varispeed 0.84 + reverb must not alloc/dealloc");
    assert!(out.iter().all(|s| s.is_finite()));
    assert!(rms(&out[out.len() - 4000..]) > 0.05);
    let played_slow = tel.active_frames_played.load(Ordering::Relaxed) as f64;
    let expected_slow = frames_per_pass as f64 * 0.84;
    assert!(
        (played_slow - expected_slow).abs() < 800.0,
        "expected ~{expected_slow:.0} consumed frames at 0.84x, got {played_slow:.0}"
    );

    let before_fast = tel.active_frames_played.load(Ordering::Relaxed);
    cmd_tx.push(MixerCommand::SetPlaybackSpeed(1.25)).unwrap();
    let (a2, d2) = measure_rt_allocs(|| mixer.render_stereo_f32(&mut out));
    assert_eq!((a2, d2), (0, 0), "varispeed 1.25 + reverb must not alloc/dealloc");
    assert!(out.iter().all(|s| s.is_finite()));
    let delta_fast = (tel.active_frames_played.load(Ordering::Relaxed) - before_fast) as f64;
    let expected_fast = frames_per_pass as f64 * 1.25;
    assert!(
        (delta_fast - expected_fast).abs() < 800.0,
        "expected ~{expected_fast:.0} consumed frames at 1.25x, got {delta_fast:.0}"
    );

    drain_garbage(&mut garb_rx);
}

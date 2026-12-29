use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use rtrb::RingBuffer;
use sc_audio::{DualDeckMixer, MixerCommand, MixerSharedTelemetry};
use sc_model::{CrossfadeCurve, DeckId};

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

#[cfg(not(windows))]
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
                })
                .unwrap();
            xfade_count += 1;
        } else {
            cmd_tx.push(MixerCommand::PreemptToStandby).unwrap();
            preempt_count += 1;
        }

        ALLOCS.store(0, Ordering::SeqCst);
        DEALLOCS.store(0, Ordering::SeqCst);
        COUNT_THIS_THREAD.with(|c| c.set(true));
        if is_xfade {
            mixer.render_stereo_f32(&mut render_xfade);
        } else {
            mixer.render_stereo_f32(&mut render_512);
        }
        COUNT_THIS_THREAD.with(|c| c.set(false));
        total_rt_allocs += ALLOCS.load(Ordering::SeqCst);
        total_rt_deallocs += DEALLOCS.load(Ordering::SeqCst);

        while let Ok(retired) = garb_rx.pop() {
            drop(retired);
        }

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

            ALLOCS.store(0, Ordering::SeqCst);
            DEALLOCS.store(0, Ordering::SeqCst);
            COUNT_THIS_THREAD.with(|c| c.set(true));
            mixer.render_stereo_f32(&mut render_512);
            COUNT_THIS_THREAD.with(|c| c.set(false));
            total_rt_allocs += ALLOCS.load(Ordering::SeqCst);
            total_rt_deallocs += DEALLOCS.load(Ordering::SeqCst);

            while let Ok(retired) = garb_rx.pop() {
                drop(retired);
            }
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
    #[cfg(windows)]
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

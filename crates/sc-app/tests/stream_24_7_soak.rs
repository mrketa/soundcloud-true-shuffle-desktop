use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rtrb::RingBuffer;
use sc_api::client_id::{ClientIdPool, DiscoveredClientId};
use sc_api::stream_cache::{
    DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS, SignedStreamCache,
};
use sc_audio::decoder::{AudioSource, spawn_decoder_worker};
use sc_audio::{DualDeckMixer, MixerCommand, MixerSharedTelemetry};
use sc_model::{
    AutoLevelStats, CrossfadeCurve, DeckId, DrmPolicy, ResolvedStream, StreamEncryption,
    StreamPreference, Track, TrackMedia, TrackUser, Transcoding, TranscodingFormat,
};
use sc_scripts::protocol::{
    CompanionLookupRequest, CompanionSearchRequest, ScriptAudioLevels, ScriptEvent,
    ScriptStateSnapshot, ScriptTrackInfo,
};
use sc_scripts::runtime::{ScriptManagerHandle, install_example_scripts};
use sc_scripts::server::{
    CompanionServerExtras, CompanionServerHandle, MAX_CMD_QUEUE_CAPACITY,
    MAX_LOOKUP_QUEUE_CAPACITY, MAX_SEARCH_QUEUE_CAPACITY, generate_api_token,
};
use sc_shuffle::{MAX_QUEUE_TRACKS, SourceId, TrueShuffleQueue};
use sc_storage::AppStorage;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Clone, Copy)]
struct ProcMetrics {
    private_mb: f64,
    handles: u32,
    threads: u32,
}

#[cfg(windows)]
fn sample_metrics() -> ProcMetrics {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

    let mut private_mb = 0.0_f64;
    let mut handles = 0_u32;
    let mut threads = 0_u32;
    let my_pid = std::process::id();

    unsafe {
        let proc_h = GetCurrentProcess();
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(
            proc_h,
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        )
        .is_ok()
        {
            private_mb = pmc.PrivateUsage as f64 / (1024.0 * 1024.0);
        }
        let _ = GetProcessHandleCount(proc_h, &mut handles);

        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            let mut te = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            if Thread32First(snap, &mut te).is_ok() {
                loop {
                    if te.th32OwnerProcessID == my_pid {
                        threads += 1;
                    }
                    if Thread32Next(snap, &mut te).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }
    ProcMetrics {
        private_mb,
        handles,
        threads,
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_status_kb_and_threads(status: &str) -> (f64, u32) {
    let mut rss_anon_kb: Option<u64> = None;
    let mut vm_rss_kb: Option<u64> = None;
    let mut threads: u32 = 0;

    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("RssAnon:") {
            rss_anon_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            vm_rss_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }

    let kb = rss_anon_kb.or(vm_rss_kb).unwrap_or(0);
    (kb as f64 / 1024.0, threads)
}

#[cfg(target_os = "linux")]
fn sample_metrics() -> ProcMetrics {
    let (private_mb, threads) = std::fs::read_to_string("/proc/self/status")
        .map(|s| parse_proc_status_kb_and_threads(&s))
        .unwrap_or((0.0, 0));
    let handles = std::fs::read_dir("/proc/self/fd")
        .map(|iter| iter.filter_map(Result::ok).count() as u32)
        .unwrap_or(0);
    ProcMetrics {
        private_mb,
        handles,
        threads,
    }
}

#[cfg(target_os = "macos")]
fn sample_metrics() -> ProcMetrics {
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
    let (private_mb, threads) = if ret == expected {
        let info = unsafe { info.assume_init() };
        (
            info.pti_resident_size as f64 / (1024.0 * 1024.0),
            info.pti_threadnum.max(0) as u32,
        )
    } else {
        (0.0, 0)
    };
    let handles = std::fs::read_dir("/dev/fd")
        .map(|iter| iter.filter_map(Result::ok).count() as u32)
        .unwrap_or(0);
    ProcMetrics {
        private_mb,
        handles,
        threads,
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn sample_metrics() -> ProcMetrics {
    ProcMetrics {
        private_mb: 0.0,
        handles: 0,
        threads: 0,
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("sc_24_7_soak_{tag}_{}_{stamp}", std::process::id()))
}

fn make_track(id: u64) -> Track {
    Track {
        id,
        title: format!("Artist {id} - Soak Track {id} (Original Mix)"),
        duration: 180_000 + (id % 120) * 1_000,
        genre: Some("Electronic".to_string()),
        permalink_url: format!("https://soundcloud.com/soak-artist/track-{id}"),
        artwork_url: Some(format!("https://i1.sndcdn.com/artworks-{id}-large.jpg")),
        waveform_url: Some(format!("https://wave.sndcdn.com/wf-{id}.json")),
        user: Some(TrackUser {
            id: 1000 + (id % 50),
            username: format!("Artist {}", id % 50),
            permalink_url: format!("https://soundcloud.com/artist-{}", id % 50),
            avatar_url: None,
        }),
        media: Some(TrackMedia {
            transcodings: vec![Transcoding {
                url: format!("https://api-v2.soundcloud.com/media/{id}"),
                format: Some(TranscodingFormat {
                    protocol: "hls".to_string(),
                    mime_type: "audio/mp4".to_string(),
                }),
                ..Default::default()
            }],
        }),
        ..Default::default()
    }
}

fn populated_snapshot(track_id: u64) -> ScriptStateSnapshot {
    let tracks: Vec<ScriptTrackInfo> = (1..=200)
        .map(|i| ScriptTrackInfo {
            id: i,
            title: format!("Track {i}"),
            artist: format!("Artist {}", i % 25),
            clean_title: format!("Track {i}"),
            clean_artist: format!("Artist {}", i % 25),
            duration_ms: 210_000,
            permalink_url: format!("https://soundcloud.com/a/t-{i}"),
            tags: vec!["electronic".to_string(), "synthwave".to_string()],
            ..Default::default()
        })
        .collect();
    ScriptStateSnapshot {
        playing: true,
        position_secs: 42.5,
        duration_secs: 210.0,
        volume: 0.8,
        current_track: Some(tracks[(track_id as usize) % tracks.len()].clone()),
        queue: tracks.clone(),
        likes: tracks,
        waveform: vec![0.4; 128],
        ..Default::default()
    }
}

fn dir_size_bytes(dir: &std::path::Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut tmp_count = 0usize;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                bytes += std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
                    tmp_count += 1;
                }
            }
        }
    }
    (bytes, tmp_count)
}

#[test]
fn soak_24_7_audio_engine_mixer_decoders_and_seeks() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build rt");

    let sr = 48_000u32;
    let ring_cap = sr as usize * 2 * 4;
    let (mut cmd_tx, cmd_rx) = RingBuffer::new(64);
    let (garb_tx, mut garb_rx) = RingBuffer::new(64);
    let tel = MixerSharedTelemetry::new();
    let mut mixer = DualDeckMixer::new(sr, 2, 0.75, false, cmd_rx, garb_tx, Arc::clone(&tel));
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let (al_tx, al_rx) = std::sync::mpsc::sync_channel::<AutoLevelStats>(64);
    let pcm_1s: Vec<f32> = (0..(sr as usize * 2))
        .map(|i| ((i as f32 * 0.015).sin()) * 0.25)
        .collect();
    let mut render_buf = vec![0.0_f32; 512 * 2];

    let mut run_cycle = |cycle: u64| {
        let (prod_a, cons_a) = RingBuffer::new(ring_cap);
        let al_a = al_tx.clone();
        let h_a = spawn_decoder_worker(
            rt.handle().clone(),
            http.clone(),
            cycle * 2 + 1,
            AudioSource::SyntheticPcm {
                sample_rate: sr,
                samples_stereo: pcm_1s.clone(),
            },
            sr,
            ring_cap,
            prod_a,
            Box::new(|_| {}),
            Some(Box::new(move |s| {
                let _ = al_a.try_send(s);
            })),
        );
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: cons_a,
                auto_level_gain: 1.0,
                make_active: true,
                generation: cycle * 2 + 1,
            })
            .unwrap();
        let (prod_b, cons_b) = RingBuffer::new(ring_cap);
        let al_b = al_tx.clone();
        let h_b = spawn_decoder_worker(
            rt.handle().clone(),
            http.clone(),
            cycle * 2 + 2,
            AudioSource::SyntheticPcm {
                sample_rate: sr,
                samples_stereo: pcm_1s.clone(),
            },
            sr,
            ring_cap,
            prod_b,
            Box::new(|_| {}),
            Some(Box::new(move |s| {
                let _ = al_b.try_send(s);
            })),
        );
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: cons_b,
                auto_level_gain: 1.0,
                make_active: false,
                generation: cycle * 2 + 2,
            })
            .unwrap();
        mixer.render_stereo_f32(&mut render_buf);

        if cycle % 3 == 0 {
            let rej_before = tel.standby_rejected.load(Ordering::Relaxed);
            cmd_tx
                .push(MixerCommand::StartCrossfade {
                    duration_secs: 2.0,
                    curve: CrossfadeCurve::Smooth,
                    fx: sc_model::TransitionDspFx::GainOnly,
                })
                .unwrap();
            mixer.render_stereo_f32(&mut render_buf);
            cmd_tx
                .push(MixerCommand::StartFadeOut {
                    duration_secs: 0.2,
                    curve: CrossfadeCurve::Clean,
                })
                .unwrap();
            mixer.render_stereo_f32(&mut render_buf);
            let rej_after = tel.standby_rejected.load(Ordering::Relaxed);
            assert!(
                rej_after > rej_before,
                "StartFadeOut mid-crossfade must bump standby_rejected"
            );
        } else {
            let _ = h_a.request_seek(0.25);
            mixer.render_stereo_f32(&mut render_buf);
            cmd_tx
                .push(MixerCommand::PreemptToStandby)
                .unwrap();
            mixer.render_stereo_f32(&mut render_buf);
        }

        // Verify no NaN/Inf.
        assert!(
            render_buf.iter().all(|s| s.is_finite()),
            "non-finite sample at cycle {cycle}"
        );

        drop(h_a);
        drop(h_b);
        while let Ok(retired) = garb_rx.pop() {
            drop(retired);
        }
    };

    // Warmup
    for c in 0..30 {
        run_cycle(c);
    }
    let m_warm = sample_metrics();
    let mut peak_mb = m_warm.private_mb;
    let mut m_mid = m_warm;

    // 1,000+ track cycles (simulate weeks of transitions & mid-crossfade cancels)
    let total_cycles = 1_000u64;
    for c in 30..(30 + total_cycles) {
        run_cycle(c);
        if c == 30 + total_cycles / 2 {
            m_mid = sample_metrics();
            peak_mb = peak_mb.max(m_mid.private_mb);
        }
    }
    // Verify auto_level_rx stayed bounded even without draining!
    let mut drained = 0usize;
    while al_rx.try_recv().is_ok() {
        drained += 1;
    }
    assert!(drained <= 64, "auto_level_rx exceeded cap 64: {drained}");

    // Test DecoderHandle Drop cancellation against a stalled mock HTTP server.
    let stall_listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let stall_addr = stall_listener.local_addr().unwrap();
    let stall_accepted = Arc::new(AtomicBool::new(false));
    let stall_accepted_srv = Arc::clone(&stall_accepted);
    let stall_done = Arc::new(AtomicBool::new(false));
    let stall_done_srv = Arc::clone(&stall_done);
    rt.spawn(async move {
        if let Ok((mut sock, _)) = stall_listener.accept().await {
            let mut req_buf = [0u8; 512];
            let _ = sock.read(&mut req_buf).await;
            stall_accepted_srv.store(true, Ordering::Release);
            // Hold connection open silently without sending HTTP headers.
            while !stall_done_srv.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let (p_stall, _c_stall) = RingBuffer::new(ring_cap);
    let mut stall_handle = spawn_decoder_worker(
        rt.handle().clone(),
        http.clone(),
        999_999,
        AudioSource::Resolved(ResolvedStream {
            url: format!("http://{stall_addr}/stall.mp3"),
            encryption: StreamEncryption::Progressive,
            protocol: "progressive".to_string(),
            mime_type: "audio/mpeg".to_string(),
            preset: "mp3_1_0".to_string(),
            expires_at_ms: None,
            priority: 1,
        }),
        sr,
        ring_cap,
        p_stall,
        Box::new(|_| {}),
        None,
    );
    let accept_deadline = Instant::now() + Duration::from_secs(2);
    while !stall_accepted.load(Ordering::Acquire) && Instant::now() < accept_deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let join_stall = stall_handle.join.take().expect("stall join handle");
    let cancel_t0 = Instant::now();
    drop(stall_handle); // Must trigger signal_stop via Drop!
    let _ = join_stall.join();
    let cancel_elapsed = cancel_t0.elapsed();
    stall_done.store(true, Ordering::Relaxed);
    // HTTP client read_timeout is 10s (plus retries); < 3s proves Drop cancelled the stalled request
    // while tolerating thread-join scheduling jitter on loaded CI VMs after 2,000+ thread cycles.
    assert!(
        cancel_elapsed < Duration::from_secs(3),
        "DecoderHandle drop took too long to cancel stalled HTTP: {cancel_elapsed:?}"
    );

    // Wait briefly for detached worker OS threads to exit cleanly.
    std::thread::sleep(Duration::from_millis(200));
    let m_end = sample_metrics();
    peak_mb = peak_mb.max(m_end.private_mb);
    let delta_mb = m_end.private_mb - m_warm.private_mb;

    println!(
        "[SOAK audio] cycles={total_cycles} warm={:.2}MB mid={:.2}MB end={:.2}MB delta={:+.2}MB peak={:.2}MB handles={}->{} threads={}->{} drained_al={} stall_cancel={}ms",
        m_warm.private_mb,
        m_mid.private_mb,
        m_end.private_mb,
        delta_mb,
        peak_mb,
        m_warm.handles,
        m_end.handles,
        m_warm.threads,
        m_end.threads,
        drained,
        cancel_elapsed.as_millis()
    );
    assert!(delta_mb < 30.0, "audio memory drift too high: {delta_mb:+.2} MB");
    assert!(
        m_end.threads <= m_warm.threads + 6,
        "thread leak detected: warm={} end={}",
        m_warm.threads,
        m_end.threads
    );
}

#[test]
fn soak_24_7_queue_stream_cache_client_pool_sqlite_and_artwork() {
    let root = temp_dir("storage_queue");
    let storage = AppStorage::open_at(&root, 4 * 1024 * 1024).expect("open storage");

    let m_warm = sample_metrics();
    let mut peak_mb = m_warm.private_mb;

    // 1. TrueShuffleQueue 10,000-track / 168h DJ Discovery soak
    let mut q = TrueShuffleQueue::new(true);
    let base_tracks: Vec<Track> = (1..=300).map(make_track).collect();
    q.replace_source(SourceId::Likes, "Likes".to_string(), base_tracks, None);
    for step in 0..10_000u64 {
        let _ = q.advance_next(DrmPolicy::SkipInShuffle);
        if step % 10 == 0 {
            let related: Vec<Track> = (0..15)
                .map(|j| make_track(100_000 + step * 15 + j))
                .collect();
            q.merge_source(SourceId::Search("DJ Related".to_string()), "DJ Related", related);
        }
        if step % 7 == 0 {
            let _ = q.play_next(make_track(500_000 + step));
        }
        if step % 13 == 0 {
            let _ = q.append_tracks(vec![make_track(800_000 + step)]);
        }
        assert!(
            q.order().len() <= MAX_QUEUE_TRACKS,
            "queue exceeded MAX_QUEUE_TRACKS at step {step}: {}",
            q.order().len()
        );
        assert!(q.history().len() <= 500, "history exceeded 500");
    }
    let peak_q_len = q.order().len();
    q.clear();
    assert_eq!(q.order().len(), 0);

    // 2. SignedStreamCache 100k churn
    let mut scache = SignedStreamCache::new(DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS);
    for i in 0..100_000i64 {
        scache.insert_at(
            i as u64,
            StreamPreference::Auto,
            vec![ResolvedStream {
                url: format!("https://cf-hls-media.sndcdn.com/s/{i}"),
                encryption: StreamEncryption::HlsPlain,
                protocol: "hls".to_string(),
                mime_type: "audio/mp4".to_string(),
                preset: "aac_160k".to_string(),
                expires_at_ms: Some(1_000_000 + i * 1_000),
                priority: 1,
            }],
            1_000_000 + i * 500,
        );
        if i % 1000 == 0 {
            assert!(scache.len() <= 1024, "stream cache exceeded 1024");
        }
    }
    let stream_cache_len = scache.len();
    drop(scache);

    // 3. ClientIdPool 1,000 rotations
    let mut pool = ClientIdPool::new(None, None);
    for i in 0..1_000u64 {
        let cid = format!("validClientId_{i:010}");
        pool.mark_global_failure(&cid, true);
        pool.enqueue_candidates(
            (0..5)
                .map(|j| DiscoveredClientId {
                    client_id: format!("candClientId_{i:06}_{j:03}"),
                    app_version: Some("1797597402".to_string()),
                    bundle_url: "https://a-v2.sndcdn.com/assets/1.js".to_string(),
                    bundles_scanned: 1,
                })
                .collect(),
        );
        assert!(
            pool.rejected().len() <= 64,
            "ClientIdPool rejected leaked: {}",
            pool.rejected().len()
        );
    }
    let rejected_len = pool.rejected().len();
    drop(pool);

    let m_mid = sample_metrics();
    peak_mb = peak_mb.max(m_mid.private_mb);

    // 4. SQLite 22,000 writes + WAL checkpoint + ranking query latency
    let wal_path = root.join("library.sqlite3-wal");
    let mut max_wal_bytes = 0u64;
    for i in 1..=22_000u64 {
        storage
            .db
            .upsert_track_meta(i, &format!("Track {i}"), &format!("Artist {}", i % 50), 1_000 + i)
            .unwrap();
        storage
            .db
            .save_auto_level(&AutoLevelStats {
                track_id: i,
                integrated_lufs: -11.0,
                rms_db: -13.0,
                peak_db: -0.5,
                updated_at_unix: 1_000 + i,
            })
            .unwrap();
        if i <= 1_000 {
            storage.db.record_track_play(i, 180_000, 1_000 + i).unwrap();
        }
        if i % 2_000 == 0 {
            let wal = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
            max_wal_bytes = max_wal_bytes.max(wal);
        }
    }
    let t_rank = Instant::now();
    let top = storage.db.top_played_tracks_with_meta(50).unwrap();
    let rank_ms = t_rank.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(top.len(), 50);
    assert!(rank_ms < 50.0, "ranking query too slow: {rank_ms:.2} ms");
    assert!(
        max_wal_bytes <= 16 * 1024 * 1024,
        "WAL exceeded 16 MiB: {max_wal_bytes}"
    );
    storage.db.checkpoint().unwrap();
    let wal_after_ckpt = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

    let al_rows: i64 = storage
        .db
        .conn()
        .query_row("SELECT COUNT(*) FROM auto_level_cache", [], |r| r.get(0))
        .unwrap();
    let meta_rows: i64 = storage
        .db
        .conn()
        .query_row("SELECT COUNT(*) FROM track_meta_cache", [], |r| r.get(0))
        .unwrap();
    assert!(al_rows <= 21_000, "auto_level_cache unbounded: {al_rows}");
    assert!(meta_rows <= 21_000, "track_meta_cache unbounded: {meta_rows}");

    // 5. ArtworkCache 5,000-image disk churn + 0-byte adversarial rejections
    let art_blob = vec![0xFFu8; 4096];
    let mut empty_rejected = 0usize;
    for i in 0..5_000u64 {
        let url = format!("https://i1.sndcdn.com/artworks-{i}-t200x200.jpg");
        if i % 250 == 0 && storage.artwork.put(&storage.db, &url, &[], 10_000 + i).is_err() {
            empty_rejected += 1;
            continue;
        }
        storage
            .artwork
            .put(&storage.db, &url, &art_blob, 10_000 + i)
            .unwrap();
    }
    assert_eq!(empty_rejected, 20);
    let art_total = storage.artwork.total_bytes(&storage.db).unwrap();
    let (disk_bytes, tmp_orphans) = dir_size_bytes(storage.artwork.dir());
    assert!(art_total <= 4 * 1024 * 1024, "artwork budget exceeded");
    assert_eq!(tmp_orphans, 0, "leftover .tmp files found");

    drop(storage);
    let m_end = sample_metrics();
    peak_mb = peak_mb.max(m_end.private_mb);
    let _ = std::fs::remove_dir_all(&root);

    println!(
        "[SOAK state/db] warm={:.2}MB mid={:.2}MB end={:.2}MB delta={:+.2}MB peak={:.2}MB handles={}->{} threads={}->{} q_peak={} scache={} cid_rej={} al_rows={} meta_rows={} rank={:.2}ms wal_max={}KB wal_ckpt={}KB art_disk={}KB tmp={}",
        m_warm.private_mb,
        m_mid.private_mb,
        m_end.private_mb,
        m_end.private_mb - m_warm.private_mb,
        peak_mb,
        m_warm.handles,
        m_end.handles,
        m_warm.threads,
        m_end.threads,
        peak_q_len,
        stream_cache_len,
        rejected_len,
        al_rows,
        meta_rows,
        rank_ms,
        max_wal_bytes / 1024,
        wal_after_ckpt / 1024,
        disk_bytes / 1024,
        tmp_orphans
    );
}

#[test]
fn soak_24_7_scripts_boa_gc_companion_ws_and_metadata() {
    let root = temp_dir("scripts_ws");
    let scripts_dir = root.join("scripts");
    std::fs::create_dir_all(&scripts_dir).unwrap();
    install_example_scripts(&scripts_dir).unwrap();

    // Stress script exercising WeakRef, timers, sc.once/off, scalar getters, callback eviction, and bogus event rejection.
    let stress_src = r#"// @name Soak Stress
// @version 1.0.0
// @author Soak
// @description Exercises WeakRef, timers, callbacks, getters, and event hygiene.
// @permissions playback:read, library:read, ui:actions
let count = 0;
let lastRef = null;
sc.on("track_progress", (d) => {
  count += 1;
  const _p = sc.playback.isPlaying();
  const _pos = sc.playback.getPosition();
  const _lvl = sc.audio.getLevels();
  const obj = { n: d.position_secs, pad: "x".repeat(64) };
  lastRef = new WeakRef(obj);
  lastRef.deref();
  if (count % 50 === 0) {
    setTimeout(() => { sc.log("tick " + count); }, 10);
  }
});
sc.on("audio_levels", () => {
  const _v = sc.playback.getVolume();
});
sc.on("track_changed", () => {
  for (let i = 0; i < 4; i++) {
    sc.library.search("soak-" + i, () => {});
  }
  try { sc.on("bogus_event_name", () => {}); } catch (_) {}
});
"#;
    std::fs::write(scripts_dir.join("soak-stress.js"), stress_src).unwrap();

    let mut enabled: HashMap<String, String> = HashMap::new();
    for manifest in sc_scripts::runtime::discover_scripts(&scripts_dir) {
        enabled.insert(manifest.id, manifest.permissions_fingerprint);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let mut mgr = ScriptManagerHandle::new(scripts_dir.clone(), Some(rt.handle().clone()));
    mgr.sync_config(true, &enabled);
    mgr.push_snapshot(populated_snapshot(1));

    // Wait for initial load
    std::thread::sleep(Duration::from_millis(250));
    let ui_init = mgr.ui_snapshot();
    assert!(
        ui_init.scripts.iter().all(|s| s.running && s.error.is_none()),
        "script failed to boot: {ui_init:?}"
    );

    // Warmup burst
    for i in 0..5_000u64 {
        mgr.emit_event(ScriptEvent::AudioLevels {
            levels: ScriptAudioLevels {
                peak_left: (i % 100) as f32 / 100.0,
                peak_right: 0.5,
                rms_left: 0.25,
                rms_right: 0.25,
                integrated_lufs: Some(-11.0),
                auto_level_gain_db: Some(-1.0),
            },
        });
        if i % 2 == 0 {
            mgr.emit_event(ScriptEvent::TrackProgress {
                position_secs: i as f64 * 0.25,
                duration_secs: 210.0,
            });
        }
    }
    std::thread::sleep(Duration::from_millis(150));
    let m_warm = sample_metrics();
    let mut peak_mb = m_warm.private_mb;
    let mut m_mid = m_warm;

    // 150,000 audio_levels + 100,000 track_progress + 500 track_changed + 30 reloads
    for i in 0..150_000u64 {
        mgr.emit_event(ScriptEvent::AudioLevels {
            levels: ScriptAudioLevels {
                peak_left: (i % 100) as f32 / 100.0,
                peak_right: 0.4,
                rms_left: 0.2,
                rms_right: 0.2,
                integrated_lufs: Some(-10.5),
                auto_level_gain_db: Some(-0.5),
            },
        });
        if i < 100_000 {
            mgr.emit_event(ScriptEvent::TrackProgress {
                position_secs: (i % 800) as f64 * 0.25,
                duration_secs: 210.0,
            });
        }
        if i % 300 == 0 {
            mgr.emit_event(ScriptEvent::TrackChanged {
                track: Some(populated_snapshot(i).current_track.unwrap()),
            });
            let _ = mgr.drain_commands();
        }
        if i == 75_000 {
            m_mid = sample_metrics();
            peak_mb = peak_mb.max(m_mid.private_mb);
        }
    }
    for _ in 0..30 {
        mgr.force_reload(true, &enabled);
        let _ = mgr.drain_commands();
    }
    std::thread::sleep(Duration::from_millis(250));
    let ui_after = mgr.ui_snapshot();
    for s in &ui_after.scripts {
        assert!(s.logs.len() <= 50, "logs exceeded cap 50 for {}", s.manifest.id);
    }

    // Companion API: 250 HTTP + WS cycles + hanging upstream saturation
    let token = generate_api_token();
    let shared_state = Arc::new(std::sync::RwLock::new(populated_snapshot(1)));
    let (cmd_tx, mut cmd_rx) = mpsc::channel(MAX_CMD_QUEUE_CAPACITY);
    let (event_tx, _event_rx) = broadcast::channel(128);
    let (search_tx, mut search_rx) = mpsc::channel::<CompanionSearchRequest>(MAX_SEARCH_QUEUE_CAPACITY);
    let (lookup_tx, mut lookup_rx) = mpsc::channel::<CompanionLookupRequest>(MAX_LOOKUP_QUEUE_CAPACITY);

    let hang_stop = Arc::new(AtomicBool::new(false));
    let hs1 = Arc::clone(&hang_stop);
    rt.spawn(async move {
        while let Some(req) = search_rx.recv().await {
            let hs = Arc::clone(&hs1);
            tokio::spawn(async move {
                while !hs.load(Ordering::Relaxed) && !req.reply_tx.is_closed() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
        }
    });
    let hs2 = Arc::clone(&hang_stop);
    rt.spawn(async move {
        while let Some(req) = lookup_rx.recv().await {
            let hs = Arc::clone(&hs2);
            tokio::spawn(async move {
                while !hs.load(Ordering::Relaxed) && !req.reply_tx.is_closed() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
        }
    });
    rt.spawn(async move {
        while cmd_rx.recv().await.is_some() {}
    });

    let mut srv = CompanionServerHandle::start_with_extras(
        rt.handle(),
        0,
        token.clone(),
        shared_state,
        cmd_tx,
        event_tx.clone(),
        CompanionServerExtras {
            search_tx: Some(search_tx),
            lookup_tx: Some(lookup_tx),
            ..Default::default()
        },
    )
    .expect("start companion server");
    let addr = srv.bound_addr();
    let port = addr.port();

    rt.block_on(async {
        for i in 0..250u64 {
            let mut s = TcpStream::connect(addr).await.unwrap();
            let req = format!(
                "GET /api/v1/now-playing HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
            );
            s.write_all(req.as_bytes()).await.unwrap();
            let mut buf = Vec::new();
            s.read_to_end(&mut buf).await.unwrap();
            assert!(buf.starts_with(b"HTTP/1.1 200 OK"), "req {i} failed");
            if i % 5 == 0 {
                let _ = event_tx.send(ScriptEvent::TrackProgress {
                    position_secs: i as f64,
                    duration_secs: 210.0,
                });
            }
        }
        // Saturate hanging search channel: verify 503/504 fast-fail rather than unbounded queuing.
        let mut statuses = HashSet::new();
        let mut futs = Vec::new();
        for i in 0..40usize {
            let tok = token.clone();
            futs.push(tokio::spawn(async move {
                let mut s = TcpStream::connect(addr).await.unwrap();
                let req = format!(
                    "GET /api/v1/search?q=hang-{i} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {tok}\r\n\r\n"
                );
                let _ = s.write_all(req.as_bytes()).await;
                let mut buf = vec![0u8; 64];
                let n = s.read(&mut buf).await.unwrap_or(0);
                String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string()
            }));
        }
        for f in futs {
            let line = f.await.unwrap();
            statuses.insert(line);
        }
        assert!(
            statuses.iter().any(|l| l.contains("503") || l.contains("504") || l.contains("429")),
            "expected bounded backpressure status, got {statuses:?}"
        );
    });

    hang_stop.store(true, Ordering::Relaxed);
    srv.shutdown();
    mgr.shutdown();
    std::thread::sleep(Duration::from_millis(150));

    let m_end = sample_metrics();
    peak_mb = peak_mb.max(m_end.private_mb);
    let _ = std::fs::remove_dir_all(&root);

    let delta_mb = m_end.private_mb - m_warm.private_mb;
    println!(
        "[SOAK scripts/ws] warm={:.2}MB mid={:.2}MB end={:.2}MB delta={:+.2}MB peak={:.2}MB handles={}->{} threads={}->{}",
        m_warm.private_mb,
        m_mid.private_mb,
        m_end.private_mb,
        delta_mb,
        peak_mb,
        m_warm.handles,
        m_end.handles,
        m_warm.threads,
        m_end.threads
    );
    assert!(
        delta_mb < 40.0,
        "scripts/ws memory delta too high: {delta_mb:+.2} MB"
    );
    assert!(
        m_end.threads <= m_warm.threads + 4,
        "thread leak in scripts/ws soak: warm={} end={}",
        m_warm.threads,
        m_end.threads
    );
}

#[test]
fn parses_linux_proc_self_status_metrics() {
    let with_anon = "\
Name:\tsc-test
VmRSS:\t   40960 kB
RssAnon:\t   12288 kB
Threads:\t14
";
    let (mb, threads) = parse_proc_status_kb_and_threads(with_anon);
    assert!((mb - 12.0).abs() < 1e-6);
    assert_eq!(threads, 14);

    let fallback_vmrss = "\
Name:\tsc-test
VmRSS:\t   20480 kB
Threads:\t7
";
    let (mb2, threads2) = parse_proc_status_kb_and_threads(fallback_vmrss);
    assert!((mb2 - 20.0).abs() < 1e-6);
    assert_eq!(threads2, 7);
}

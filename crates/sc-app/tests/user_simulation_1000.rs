use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};
use rtrb::RingBuffer;
use sc_api::client_id::ClientIdPool;
use sc_api::stream_cache::{
    DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_FALLBACK_MAX_AGE_MS, DEFAULT_MAX_AGE_MS, SignedStreamCache,
    now_ms,
};
use sc_api::{ScClient, build_api_v2_url, is_datadome_challenge};
use sc_audio::{DualDeckMixer, MixerCommand, MixerSharedTelemetry};
use sc_auth::{
    AuthSession, CredentialStore, MemoryCredentialStore, SessionMeta, extract_jwt_client_id,
    parse_set_cookie_pairs,
};
use sc_model::track::classify_transcoding_format;
use sc_model::{
    AppLanguage, AppSettings, AutoLevelStats, CrossfadeCurve, DeckId, DjArchetype, DjVoiceId,
    DrmPolicy, ResolvedStream, StreamEncryption, StreamPreference, ThemeMode, Track, TrackMedia,
    TrackUser, Transcoding, TranscodingFormat, builtin_crossfade_presets, classify_transcoding,
    extract_secret_token, extract_system_playlist_urn, parse_signed_stream_expiry_ms,
};
use sc_platform::{default_hotkey_specs, validate_external_https_url};
use sc_shuffle::{
    DjAnnounceReason, DjScriptGenerator, SourceId, TrueShuffleQueue, clean_artist_for_dj_speech,
    clean_title_for_dj_speech, normalize_for_speech,
};
use sc_storage::{AppStorage, resolve_data_dir};

struct SimRng(u64);

impl SimRng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn f32_01(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("sc_sim1000_{tag}_{}_{stamp}", std::process::id()))
}

fn make_track(id: u64, title: &str, artist: &str, genre: &str, drm: bool) -> Track {
    let protocol = if drm { "ctr-encrypted-hls" } else { "hls" };
    Track {
        id,
        title: title.to_string(),
        duration: 120_000 + (id % 180) * 1_000,
        genre: Some(genre.to_string()),
        permalink_url: format!("https://soundcloud.com/sim-artist/{id}"),
        user: if artist.is_empty() {
            None
        } else {
            Some(TrackUser {
                username: artist.to_string(),
                ..Default::default()
            })
        },
        media: Some(TrackMedia {
            transcodings: vec![Transcoding {
                url: format!("https://api-v2.soundcloud.com/media/{id}"),
                format: Some(TranscodingFormat {
                    protocol: protocol.to_string(),
                    mime_type: "audio/mp4".to_string(),
                }),
                ..Default::default()
            }],
        }),
        ..Default::default()
    }
}

fn make_fake_jwt(client_id_key: &str, client_id_val: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(format!(r#"{{"{client_id_key}":"{client_id_val}","sub":"1"}}"#));
    format!("{header}.{payload}.sig")
}

#[test]
fn simulates_1000_diverse_users_end_to_end() {
    let root = temp_root("all");
    std::fs::create_dir_all(&root).expect("create sim root");
    let mut failures: Vec<String> = Vec::new();
    let mut rng = SimRng::new(0x5C_1000_2026);

    // -------------------------------------------------------------------------
    // Cohort 1 (Users 0..100): Fresh first-run, Unicode paths, legacy/corrupt JSON & extreme settings
    // -------------------------------------------------------------------------
    let path_names = [
        "AppData",
        "Jürgen Müller Music",
        "音楽フォルダ",
        "Музыка Пользователя",
        "My Cool Folder (2026) [v1]",
        "headphones-🎧-dir",
        "café_de_nuit",
        "O'Brien's Drive",
    ];
    for user_id in 0..100usize {
        let dir_name = path_names[user_id % path_names.len()];
        let base = root.join(format!("u{user_id}_{dir_name}"));
        let exe_dir = base.join("bin");
        let appdata = base.join("localappdata");
        if std::fs::create_dir_all(&exe_dir).is_err() {
            failures.push(format!("U{user_id}[C1]: failed to create dir {dir_name}"));
            continue;
        }
        if user_id % 2 == 0 {
            let _ = std::fs::write(exe_dir.join("portable.mode"), b"");
            let resolved = resolve_data_dir(Some(&exe_dir), appdata.clone());
            if resolved != exe_dir.join("data") {
                failures.push(format!("U{user_id}[C1]: portable mode did not redirect"));
            }
        } else {
            let resolved = resolve_data_dir(Some(&exe_dir), appdata.clone());
            if resolved != appdata.join("sc-desktop-player") {
                failures.push(format!("U{user_id}[C1]: standard appdata path mismatch"));
            }
        }

        let storage = match AppStorage::open_at(&base.join("store"), 16 * 1024 * 1024) {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!("U{user_id}[C1]: AppStorage::open_at failed: {e}"));
                continue;
            }
        };

        // Feed corrupt, partial, legacy, or extreme settings.
        let mut settings = match user_id % 4 {
            0 => AppSettings::default(),
            1 => {
                let legacy = r#"{"theme":"TrueShuffleDark","volume":0.6}"#;
                serde_json::from_str::<AppSettings>(legacy).unwrap_or_default()
            }
            2 => {
                // Directly write invalid JSON into SQLite settings key via save/load roundtrip check.
                let mut s = AppSettings::default();
                s.volume = if user_id % 8 == 2 { f32::NAN } else { 99.0 };
                s.dj_voice_volume = if user_id % 8 == 2 { f32::INFINITY } else { -5.0 };
                s.crossfade_duration_secs = if user_id % 8 == 2 { f32::NEG_INFINITY } else { 999.0 };
                s.eq.bands_db = [f32::NAN, -99.0, 99.0, f32::INFINITY, -0.5];
                s.artwork_cache_max_mb = if user_id % 8 == 2 { 0 } else { u64::MAX };
                s
            }
            _ => {
                let mut s = AppSettings::default();
                s.crossfade_curve = CrossfadeCurve::CustomBezier {
                    linked: user_id % 2 == 0,
                    out_p1: (f32::NAN, 2.5),
                    out_p2: (-1.0, f32::INFINITY),
                    in_p1: (0.2, 0.8),
                    in_p2: (1.5, -0.5),
                };
                s
            }
        };

        if let Err(e) = storage.db.save_settings(&settings, user_id as u64 + 1) {
            failures.push(format!("U{user_id}[C1]: save_settings failed: {e}"));
            continue;
        }
        let loaded = match storage.db.load_settings() {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!("U{user_id}[C1]: load_settings failed: {e}"));
                continue;
            }
        };
        settings.sanitize();
        if !(0.0..=1.0).contains(&loaded.volume)
            || !loaded.volume.is_finite()
            || !(0.20..=1.40).contains(&loaded.dj_voice_volume)
            || !(1.0..=15.0).contains(&loaded.crossfade_duration_secs)
            || loaded.eq.bands_db.iter().any(|b| !b.is_finite() || !(-12.0..=12.0).contains(b))
            || !(10..=2048).contains(&loaded.artwork_cache_max_mb)
        {
            failures.push(format!("U{user_id}[C1]: sanitized settings out of bounds: {loaded:?}"));
        }

        // NaN auto-level must not corrupt SQLite reads.
        let al = AutoLevelStats {
            track_id: user_id as u64 + 1,
            integrated_lufs: if user_id % 3 == 0 { f32::NAN } else { -12.4 },
            rms_db: -10.0,
            peak_db: -0.5,
            updated_at_unix: 1000,
        };
        let _ = storage.db.save_auto_level(&al);
        if let Err(e) = storage.db.load_auto_level(user_id as u64 + 1) {
            failures.push(format!("U{user_id}[C1]: load_auto_level failed: {e}"));
        }
    }

    // -------------------------------------------------------------------------
    // Cohort 2 (Users 100..250): Auth, API guards, cookies, playlists & signed URLs
    // -------------------------------------------------------------------------
    for user_id in 100..250usize {
        let store = MemoryCredentialStore::default();
        let oversized = "x".repeat(1300); // > 2400 UTF-16 bytes!
        if user_id % 5 == 0 {
            let mut s = AuthSession::default();
            s.oauth_token = Some(oversized.clone());
            if store.save(&s).is_ok() {
                failures.push(format!("U{user_id}[C2]: oversized UTF-16 token was accepted"));
            }
        } else {
            let cid = format!("cid{user_id:06}");
            let jwt = make_fake_jwt(
                if user_id % 2 == 0 { "client_id" } else { "clientId" },
                &cid,
            );
            if extract_jwt_client_id(&jwt).as_deref() != Some(cid.as_str()) {
                failures.push(format!("U{user_id}[C2]: JWT client_id extraction mismatch"));
            }
            let mut s = AuthSession::default();
            s.oauth_token = Some(jwt);
            s.datadome_cookie = Some(format!("dd_{user_id}"));
            if let Err(e) = store.save(&s) {
                failures.push(format!("U{user_id}[C2]: valid session save failed: {e}"));
            }
        }

        // Cookie deletion & control-char rejection.
        let mut headers = HeaderMap::new();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("oauth_token=abc123; Path=/; HttpOnly"),
        );
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("oauth_token=; Max-Age=0; Path=/"),
        );
        let parsed = parse_set_cookie_pairs(&headers);
        if !parsed.iter().any(|(k, v)| k == "oauth_token" && v.is_empty()) {
            failures.push(format!("U{user_id}[C2]: Max-Age=0 deletion missing"));
        }

        // Challenge guard & SSRF guard.
        if !is_datadome_challenge(403, Some("2"), Some(""))
            || is_datadome_challenge(403, Some("  "), Some("ok"))
        {
            failures.push(format!("U{user_id}[C2]: DataDome challenge detection wrong"));
        }
        if build_api_v2_url("https://evil.example/me", "good_cid", None, "en", &[]).is_ok()
            || build_api_v2_url("https://api-v2.soundcloud.com/me", "good_cid", None, "en", &[]).is_err()
        {
            failures.push(format!("U{user_id}[C2]: api-v2 URL guard wrong"));
        }
        if validate_external_https_url("https://127.0.0.1/").is_ok()
            || validate_external_https_url("https://2130706433/").is_ok()
            || validate_external_https_url("https://localhost:8080/").is_ok()
            || validate_external_https_url("https://github.com/mrketa/soundcloud-true-shuffle-desktop").is_err()
        {
            failures.push(format!("U{user_id}[C2]: external HTTPS URL validator failed"));
        }

        // Playlist secret tokens & system playlists.
        if extract_secret_token("https://soundcloud.com/u/sets/s-tier-mix").is_some() {
            failures.push(format!("U{user_id}[C2]: false positive secret token on s-tier-mix"));
        }
        if extract_secret_token("https://soundcloud.com/u/track/s-AbCd12_34").as_deref() != Some("s-AbCd12_34") {
            failures.push(format!("U{user_id}[C2]: failed valid secret token extraction"));
        }
        if extract_system_playlist_urn("https://evil.com/discover/sets/personalized-tracks").is_some() {
            failures.push(format!("U{user_id}[C2]: system playlist accepted non-SoundCloud host"));
        }

        // Stream cache cap & expiry + ClientIdPool safety.
        let mut cache = SignedStreamCache::default().with_max_entries(8);
        for k in 0..16u64 {
            cache.insert_at(
                k,
                StreamPreference::Auto,
                vec![ResolvedStream {
                    url: format!("https://cf-hls.sndcdn.com/{k}?Expires=9999999999"),
                    protocol: "hls".to_string(),
                    encryption: sc_model::StreamEncryption::HlsPlain,
                    mime_type: "audio/mp4".to_string(),
                    preset: "aac_160".to_string(),
                    priority: 0,
                    expires_at_ms: Some(9_999_999_999_000),
                }],
                1_000,
            );
        }
        if cache.len() > 8 {
            failures.push(format!("U{user_id}[C2]: SignedStreamCache exceeded max entries"));
        }
        let _ = parse_signed_stream_expiry_ms("https://cf-hls.sndcdn.com/x?Expires=1800000000");
        let mut pool = ClientIdPool::new(Some("good_cid_123456".to_string()), None);
        pool.mark_global_failure("good_cid_123456", false);
        if pool.active() != Some("good_cid_123456") {
            failures.push(format!("U{user_id}[C2]: pool blacklisted cid on non-global failure"));
        }
    }

    // -------------------------------------------------------------------------
    // Cohort 3 (Users 250..450): DualDeckMixer, sample rates, channels, curves, NaN & voice ducking
    // -------------------------------------------------------------------------
    let sample_rates = [22_050u32, 44_100, 48_000, 88_200, 96_000, 192_000];
    let channels_list = [1usize, 2, 6, 8];
    let presets = builtin_crossfade_presets();

    for user_id in 250..450usize {
        let sr = sample_rates[user_id % sample_rates.len()];
        let ch = channels_list[(user_id / sample_rates.len()) % channels_list.len()];
        let curve = presets[user_id % presets.len()].curve.clone();
        let init_vol = match user_id % 7 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => 0.0,
            3 => 1.5,
            _ => rng.f32_01(),
        };

        let (mut cmd_tx, cmd_rx) = RingBuffer::new(64);
        let (garb_tx, mut garb_rx) = RingBuffer::new(64);
        let tel = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(sr, ch, init_vol, false, cmd_rx, garb_tx, Arc::clone(&tel));

        let frames = 1024usize;
        let (mut pa, ca) = RingBuffer::new(frames * 4);
        let (mut pb, cb) = RingBuffer::new(frames * 4);
        for i in 0..frames * 2 {
            let s = if user_id % 11 == 0 && i == 10 {
                f32::NAN
            } else if user_id % 13 == 0 && i == 20 {
                f32::INFINITY
            } else {
                (std::f32::consts::TAU * 440.0 * (i as f32) / sr as f32).sin() * 0.6
            };
            let _ = pa.push(s);
            let _ = pa.push(s);
            let _ = pb.push(s * 0.8);
            let _ = pb.push(s * 0.8);
        }

        let _ = cmd_tx.push(MixerCommand::LoadDeck {
            deck: DeckId::A,
            consumer: ca,
            auto_level_gain: if user_id % 9 == 0 { f32::NAN } else { 1.0 },
            make_active: true,
            generation: 1,
        });
        let _ = cmd_tx.push(MixerCommand::LoadDeck {
            deck: DeckId::B,
            consumer: cb,
            auto_level_gain: 1.0,
            make_active: false,
            generation: 1,
        });
        let _ = cmd_tx.push(MixerCommand::SetEq {
            enabled: user_id % 2 == 0,
            bands_db: if user_id % 10 == 0 {
                [f32::NAN, 12.0, -12.0, f32::INFINITY, 0.0]
            } else {
                [4.0, -2.0, 1.0, 3.0, -1.0]
            },
        });
        let _ = cmd_tx.push(MixerCommand::StartCrossfade {
            duration_secs: if user_id % 17 == 0 { f32::INFINITY } else { 0.05 },
            curve,
            fx: sc_model::TransitionDspFx::GainOnly,
        });

        let (mut pv, cv) = RingBuffer::new(512);
        for i in 0..256 {
            let _ = pv.push((i as f32 * 0.05).sin() * 0.5);
        }
        let _ = cmd_tx.push(MixerCommand::PlayVoiceOverlay {
            consumer: cv,
            voice_gain: if user_id % 15 == 0 { f32::NAN } else { 0.9 },
            duck_gain: 0.24,
            attack_secs: 0.01,
            release_secs: 0.01,
        });

        let mut out = vec![0.0_f32; frames * ch];
        mixer.fill_output_f32(&mut out);
        if out.iter().any(|s| !s.is_finite() || s.abs() > 1.001) {
            failures.push(format!("U{user_id}[C3]: mixer output NaN/Inf/unbounded (sr={sr}, ch={ch})"));
        }
        while let Ok(r) = garb_rx.pop() {
            drop(r);
        }
    }

    // -------------------------------------------------------------------------
    // Cohort 4 (Users 450..700): Queue, shuffle, merge, live-sync, DRM & True DJ invariants
    // -------------------------------------------------------------------------
    let sizes = [0usize, 1, 2, 3, 25, 250, 1500];
    let archetypes = DjArchetype::all();

    for user_id in 450..700usize {
        let size = sizes[user_id % sizes.len()];
        let all_drm = user_id % 19 == 0;
        let same_artist = user_id % 13 == 0;
        let shuffle = user_id % 2 == 0;
        let mut q = TrueShuffleQueue::new(shuffle);

        let mut tracks = Vec::with_capacity(size + 3);
        for i in 0..size {
            let id = if i == 0 && user_id % 23 == 0 { 0 } else { (i as u64) + 1 };
            let drm = all_drm || (user_id % 5 == 0 && i % 4 == 0);
            let artist = if same_artist { "SameArtist" } else { "Artist" };
            let bpm = 90 + (i % 90);
            let key = format!("{}A", (i % 12) + 1);
            tracks.push(make_track(id, &format!("Track {i} ({key}) {bpm} BPM"), artist, "Electronic", drm));
        }
        if size > 0 && user_id % 7 == 0 {
            // Duplicate incoming IDs must never duplicate inside order.
            tracks.push(tracks[0].clone());
        }

        let mut all_tracks_drm = all_drm;
        q.replace_source(SourceId::Likes, "Likes", tracks, None);
        if size > 0 && user_id % 3 == 0 {
            let extra = vec![
                make_track(1, "Stub", "", "", false), // stub must not overwrite hydrated track 1
                make_track(90001, "Merged A", "M1", "House", false),
                make_track(90001, "Merged A Dup", "M1", "House", false),
            ];
            all_tracks_drm = false;
            let _ = q.merge_source(SourceId::Playlist(77), "Mix", extra);
        }

        // Verify order uniqueness invariant.
        let unique: HashSet<u64> = q.order().iter().copied().collect();
        if unique.len() != q.order().len() {
            failures.push(format!("U{user_id}[C4]: duplicate IDs found in queue order"));
        }
        if let Some(ci) = q.current_index()
            && ci >= q.len()
        {
            failures.push(format!("U{user_id}[C4]: invalid current_index {ci} >= {}", q.len()));
        }

        let arch = archetypes[user_id % archetypes.len()];
        let _ = q.optimize_upcoming_for_dj(arch);

        if q.len() > 2 {
            let next_is_drm = user_id % 11 == 0;
            if !next_is_drm {
                all_tracks_drm = false;
            }
            let _ = q.play_next(make_track(95000, "VIP Next", "Pin", "DnB", next_is_drm));
            let _ = q.move_slot(1, q.len() - 1);
        }
        let policy = if user_id % 4 == 0 {
            DrmPolicy::PlayPreview
        } else {
            DrmPolicy::SkipInShuffle
        };
        if all_tracks_drm && shuffle && policy == DrmPolicy::SkipInShuffle {
            let before_hist = q.history().len();
            let before_round = q.round();
            if q.advance_next(policy).is_some() {
                failures.push(format!("U{user_id}[C4]: all-DRM queue unexpectedly returned track"));
            }
            if q.history().len() != before_hist || q.round() != before_round {
                failures.push(format!("U{user_id}[C4]: all-DRM advance_next mutated state"));
            }
        } else if !q.is_empty() {
            let _ = q.advance_next(policy);
            let _ = q.go_prev();
        }
        let unique_after: HashSet<u64> = q.order().iter().copied().collect();
        if unique_after.len() != q.order().len() {
            failures.push(format!("U{user_id}[C4]: duplicate IDs after DJ/advance/prev"));
        }
    }

    // -------------------------------------------------------------------------
    // Cohort 5 (Users 700..900): AI DJ Voice scripts & international metadata torture
    // -------------------------------------------------------------------------
    let long_title = "Very Long Title ".repeat(25);
    let messy_titles = [
        "Sub Focus - Desire (Official Audio) [FREE DL] (174 BPM)",
        "Midnight Drive [FREE [HD] DL] | https://evil.example/promo",
        "Dreams. Drums. Soft. Defeat. (Endless Edit) (Birthday Mix)",
        "東京ナイト 🌙 (Freedom Mix) [8A]",
        "Трек ночи [320 kbps] www.spam.example",
        "أغنية الليل FREE DL bit.ly/abc",
        "🔥🔥🔥",
        "",
        "01 - Track_Name.mp3",
        long_title.as_str(),
    ];
    let messy_artists = [
        "LXST CXNTURY",
        "Lärm",
        "Björk",
        "Süd",
        "21 Savage",
        "U2",
        "Unknown",
        "sxythx",
        "東京アーティスト",
        "",
    ];
    let voices = DjVoiceId::all();
    let reasons = [
        DjAnnounceReason::ColdOpen,
        DjAnnounceReason::SetTransition,
        DjAnnounceReason::VibeSwitch,
        DjAnnounceReason::SkipRecalibrate,
        DjAnnounceReason::DiscoveryExpand,
        DjAnnounceReason::VoicePreview,
    ];
    let mut script_gen = DjScriptGenerator::new();

    for user_id in 700..900usize {
        let title = messy_titles[user_id % messy_titles.len()];
        let artist = messy_artists[(user_id / messy_titles.len()) % messy_artists.len()];
        let track = make_track(user_id as u64, title, artist, "Electronic", false);
        let voice = voices[user_id % voices.len()];
        let arch = archetypes[user_id % archetypes.len()];
        let reason = reasons[user_id % reasons.len()];
        let hour = (user_id % 24) as u8;

        let line = script_gen.build_line(reason, arch, voice, Some(&track), hour);
        if line.speech_text.trim().is_empty() {
            failures.push(format!("U{user_id}[C5]: empty speech_text"));
        }
        let lower_speech = line.speech_text.to_lowercase();
        if lower_speech.contains("http://")
            || lower_speech.contains("https://")
            || lower_speech.contains("www.spam.example")
            || lower_speech.contains("bit.ly/abc")
            || lower_speech.contains("free dl")
        {
            failures.push(format!("U{user_id}[C5]: leaked URL/FREE DL in speech: {}", line.speech_text));
        }
        if line.subtitle.chars().count() > 145 {
            failures.push(format!("U{user_id}[C5]: subtitle too long ({} chars)", line.subtitle.chars().count()));
        }
        let _ = clean_artist_for_dj_speech(artist);
        let _ = clean_title_for_dj_speech(title, artist);
        let _ = normalize_for_speech("Dr. Bass 2026 & 2000 — 100%");
    }

    // -------------------------------------------------------------------------
    // Cohort 6 (Users 900..1000): Storage, artwork LRU, themes & platform specs
    // -------------------------------------------------------------------------
    let fake_jpeg: Vec<u8> = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4].to_vec();
    let specs = default_hotkey_specs();
    let unique_hotkeys: HashSet<&str> = specs.iter().map(|s| s.shortcut_display).collect();
    if unique_hotkeys.len() != specs.len() {
        failures.push("C6: duplicate default hotkey specs".to_string());
    }
    for user_id in 900..1000usize {
        let base = root.join(format!("u{user_id}_c6"));
        let storage = match AppStorage::open_at(&base, 256) {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!("U{user_id}[C6]: storage open failed: {e}"));
                continue;
            }
        };
        let url = format!("https://i1.sndcdn.com/art-{user_id}-t200x200.jpg");
        let _ = storage.artwork.put(&storage.db, &url, &fake_jpeg, user_id as u64);
        let _ = storage.artwork.get(&storage.db, &url, user_id as u64 + 1);
        let _ = storage.artwork.clear(&storage.db);

        let theme = ThemeMode::all()[user_id % ThemeMode::all().len()];
        let json = serde_json::to_string(&theme).unwrap_or_default();
        if serde_json::from_str::<ThemeMode>(&json).ok() != Some(theme) {
            failures.push(format!("U{user_id}[C6]: ThemeMode serde roundtrip failed for {theme:?}"));
        }
        let lang = AppLanguage::all()[user_id % AppLanguage::all().len()];
        let ljson = serde_json::to_string(&lang).unwrap_or_default();
        if serde_json::from_str::<AppLanguage>(&ljson).ok() != Some(lang) {
            failures.push(format!("U{user_id}[C6]: AppLanguage serde roundtrip failed for {lang:?}"));
        }
        let _ = storage.db.record_track_play(user_id as u64, 30_000, user_id as u64);
    }

    let _ = std::fs::remove_dir_all(&root);
    assert!(
        failures.is_empty(),
        "1000-user simulation found {} failures:\n{}",
        failures.len(),
        failures.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn heavy_drm_shuffle_round_wraparounds_match_peek_and_never_emit_drm() {
    let policy = DrmPolicy::SkipInShuffle;
    // (total_tracks, drm_tracks) -> covers N=3 (2 DRM), N=5 (3 DRM), N=20 (12 DRM).
    let configs = [(3usize, 2usize), (5, 3), (20, 12)];

    for (total, drm_count) in configs {
        let playable_count = total - drm_count;
        let playable_ids: HashSet<u64> = (1..=playable_count as u64).collect();
        let make_tracks = || -> Vec<Track> {
            (1..=total as u64)
                .map(|id| {
                    let is_drm = id > playable_count as u64;
                    make_track(id, &format!("T{id}"), "Artist", "Electronic", is_drm)
                })
                .collect()
        };

        // Pass 1: start on playable track 1, run 60 full round wraparounds.
        let mut q = TrueShuffleQueue::new(true);
        q.replace_source(SourceId::Likes, "Likes", make_tracks(), Some(1));
        let mut wraps = 0u64;
        let mut steps = 0usize;
        let mut prev_id = q.current_track().expect("initial current track").id;
        let mut seen_playable = HashSet::new();
        seen_playable.insert(prev_id);

        while wraps < 60 {
            let prev_round = q.round();
            let peeked = q
                .peek_next_playable(policy)
                .unwrap_or_else(|| {
                    panic!("N={total}/drm={drm_count}: peek returned None at step {steps}, round {prev_round}")
                })
                .id;
            let advanced = q
                .advance_next(policy)
                .unwrap_or_else(|| {
                    panic!("N={total}/drm={drm_count}: advance returned None at step {steps}, round {prev_round}")
                })
                .id;

            assert_eq!(
                peeked, advanced,
                "N={total}/drm={drm_count}: peek/advance mismatch at step {steps}, round {prev_round}"
            );
            assert!(
                playable_ids.contains(&advanced),
                "N={total}/drm={drm_count}: emitted DRM track {advanced} at step {steps}, round {prev_round}"
            );
            if playable_count >= 2 && q.round() > prev_round {
                assert_ne!(
                    advanced, prev_id,
                    "N={total}/drm={drm_count}: immediate repeat {advanced} across wraparound {prev_round} -> {}",
                    q.round()
                );
            }
            if q.round() > prev_round {
                wraps += 1;
                let unique: HashSet<u64> = q.order().iter().copied().collect();
                assert_eq!(unique.len(), total, "N={total}: duplicate IDs in order after wrap");
            }
            seen_playable.insert(advanced);
            prev_id = advanced;
            steps += 1;
            assert!(steps < 5_000, "N={total}: failed to reach 60 wraparounds");
        }
        assert!(q.round() >= 61);
        assert_eq!(seen_playable.len(), playable_count);

        // Pass 2: start on a DRM track so the very first transition must skip DRM cleanly.
        let drm_start_id = playable_count as u64 + 1;
        let mut q_drm_start = TrueShuffleQueue::new(true);
        q_drm_start.replace_source(SourceId::Likes, "Likes", make_tracks(), Some(drm_start_id));
        let mut drm_wraps = 0u64;
        let mut drm_steps = 0usize;
        let mut prev_was_playable = false;
        let mut last_id = drm_start_id;
        while drm_wraps < 10 {
            let prev_round = q_drm_start.round();
            let peeked = q_drm_start
                .peek_next_playable(policy)
                .unwrap_or_else(|| {
                    panic!("N={total} (drm start): peek returned None at step {drm_steps}")
                })
                .id;
            let advanced = q_drm_start
                .advance_next(policy)
                .unwrap_or_else(|| {
                    panic!("N={total} (drm start): advance returned None at step {drm_steps}")
                })
                .id;
            assert_eq!(peeked, advanced, "N={total} (drm start): peek/advance mismatch");
            assert!(
                playable_ids.contains(&advanced),
                "N={total} (drm start): emitted DRM track {advanced}"
            );
            if playable_count >= 2 && prev_was_playable && q_drm_start.round() > prev_round {
                assert_ne!(advanced, last_id, "N={total} (drm start): immediate repeat on wrap");
            }
            if q_drm_start.round() > prev_round {
                drm_wraps += 1;
            }
            prev_was_playable = true;
            last_id = advanced;
            drm_steps += 1;
            assert!(drm_steps < 1_000, "N={total} (drm start): failed to reach 10 wraparounds");
        }
    }
}

#[test]
fn active_track_removal_with_play_next_items_stress() {
    #[derive(Clone, Copy, Debug)]
    enum RemovalKind {
        RemoveAt,
        SyncSource,
        RemoveSource,
    }

    let policy = DrmPolicy::SkipInShuffle;
    let kinds = [
        RemovalKind::RemoveAt,
        RemovalKind::SyncSource,
        RemovalKind::RemoveSource,
    ];

    let build_queue = |kind: RemovalKind, shuffle: bool, pn_count: usize| -> (TrueShuffleQueue, u64, Vec<u64>) {
        let mut q = TrueShuffleQueue::new(shuffle);
        let cur_id = 200u64;
        let base_ids = [100u64, cur_id, 300, 400];
        match kind {
            RemovalKind::RemoveAt | RemovalKind::SyncSource => {
                let tracks: Vec<Track> = base_ids
                    .iter()
                    .map(|&id| make_track(id, &format!("T{id}"), "Artist", "House", false))
                    .collect();
                q.replace_source(SourceId::Likes, "Likes", tracks, Some(100));
                if shuffle {
                    let cur_pos = q.order().iter().position(|&id| id == cur_id).unwrap();
                    let next = q.jump_to(cur_pos).unwrap().id;
                    assert_eq!(next, cur_id);
                } else {
                    assert_eq!(q.advance_next(policy).unwrap().id, cur_id);
                }
            }
            RemovalKind::RemoveSource => {
                q.replace_source(
                    SourceId::Playlist(1),
                    "ActiveSource",
                    vec![make_track(cur_id, "Cur", "Artist", "House", false)],
                    Some(cur_id),
                );
                q.merge_source(
                    SourceId::Playlist(2),
                    "OtherSource",
                    vec![
                        make_track(100, "T100", "Artist", "House", false),
                        make_track(300, "T300", "Artist", "House", false),
                        make_track(400, "T400", "Artist", "House", false),
                    ],
                );
            }
        }
        let mut pn_ids = Vec::with_capacity(pn_count);
        for i in 0..pn_count {
            let id = 500 + i as u64;
            assert!(q.play_next(make_track(id, &format!("PN{i}"), "Pin", "DnB", false)));
            pn_ids.push(id);
        }
        (q, cur_id, pn_ids)
    };

    let remove_active = |q: &mut TrueShuffleQueue, kind: RemovalKind, cur_id: u64| {
        match kind {
            RemovalKind::RemoveAt => {
                let cur_idx = q.current_index().expect("active index");
                assert_eq!(q.remove_at(cur_idx).expect("removed active").id, cur_id);
            }
            RemovalKind::SyncSource => {
                let kept: Vec<Track> = [100u64, 300, 400]
                    .iter()
                    .map(|&id| make_track(id, &format!("T{id}"), "Artist", "House", false))
                    .collect();
                let diff = q.sync_source(&SourceId::Likes, kept);
                assert_eq!(diff.removed, 1);
            }
            RemovalKind::RemoveSource => {
                assert_eq!(q.remove_source(&SourceId::Playlist(1)), 1);
            }
        }
        assert!(q.track_by_id(cur_id).is_none());
    };

    for shuffle in [false, true] {
        for kind in kinds {
            for pn_count in [1usize, 2, 3] {
                // Case A: remove active track, then consume all Play-Next items -> zero skips, exact FIFO.
                let (mut q, cur_id, pn_ids) = build_queue(kind, shuffle, pn_count);
                let history_before = q.history().to_vec();
                remove_active(&mut q, kind, cur_id);

                assert_eq!(
                    q.peek_next_playable(policy).unwrap().id,
                    pn_ids[0],
                    "{kind:?} shuffle={shuffle} pn={pn_count}: wrong first peek after active removal"
                );
                for (step, &expected_id) in pn_ids.iter().enumerate() {
                    let peeked = q.peek_next_playable(policy).unwrap().id;
                    let advanced = q.advance_next(policy).unwrap().id;
                    assert_eq!(peeked, expected_id, "{kind:?} shuffle={shuffle} pn={pn_count} step={step}");
                    assert_eq!(advanced, expected_id, "{kind:?} shuffle={shuffle} pn={pn_count} step={step}");
                    if step == 0 {
                        // Entering unplayed PN1 after removing active track must not add cur_id or PN1 to history.
                        assert_eq!(q.history(), history_before.as_slice());
                    }
                }

                // Case B: remove active track, call play_now(hero), add trailing play_next(950),
                // verifying play_now preserves ALL remaining Play-Next items and exact play_next_count.
                let (mut qp, cur_id_p, pn_ids_p) = build_queue(kind, shuffle, pn_count);
                remove_active(&mut qp, kind, cur_id_p);

                assert_eq!(
                    qp.play_now(make_track(900, "Hero", "DJ", "House", false))
                        .unwrap()
                        .id,
                    900
                );
                assert_eq!(qp.current_track().unwrap().id, 900);
                assert!(qp.play_next(make_track(950, "PNTail", "Pin", "DnB", false)));

                let mut expected_fifo = pn_ids_p.clone();
                expected_fifo.push(950);
                for (step, &expected_id) in expected_fifo.iter().enumerate() {
                    let peeked = qp.peek_next_playable(policy).unwrap().id;
                    let advanced = qp.advance_next(policy).unwrap().id;
                    assert_eq!(
                        peeked, expected_id,
                        "{kind:?} play_now shuffle={shuffle} pn={pn_count} step={step}"
                    );
                    assert_eq!(
                        advanced, expected_id,
                        "{kind:?} play_now shuffle={shuffle} pn={pn_count} step={step}"
                    );
                }
            }
        }

        // Case C: removing the active LAST track when play_next_count == 0 wraps cleanly.
        for kind in kinds {
            let mut q = TrueShuffleQueue::new(shuffle);
            match kind {
                RemovalKind::RemoveAt | RemovalKind::SyncSource => {
                    let tracks: Vec<Track> = (1..=4u64)
                        .map(|id| make_track(id, &format!("T{id}"), "Artist", "House", false))
                        .collect();
                    q.replace_source(SourceId::Likes, "Likes", tracks, Some(1));
                }
                RemovalKind::RemoveSource => {
                    q.replace_source(
                        SourceId::Playlist(1),
                        "Keep",
                        (1..=3u64)
                            .map(|id| make_track(id, &format!("T{id}"), "Artist", "House", false))
                            .collect(),
                        Some(1),
                    );
                    // Jump to the tail before merging so track 4 is inserted at the final index.
                    let keep_tail = q.len() - 1;
                    assert!(q.jump_to(keep_tail).is_some());
                    q.merge_source(
                        SourceId::Playlist(2),
                        "TailOnly",
                        vec![make_track(4, "Tail", "Artist", "House", false)],
                    );
                }
            }
            let last_idx = q.len() - 1;
            let last_id = q.jump_to(last_idx).unwrap().id;
            if matches!(kind, RemovalKind::RemoveSource) {
                assert_eq!(last_id, 4);
            }
            assert_eq!(q.current_index(), Some(last_idx));
            let prev_round = q.round();

            match kind {
                RemovalKind::RemoveAt => {
                    assert_eq!(q.remove_at(last_idx).unwrap().id, last_id);
                }
                RemovalKind::SyncSource => {
                    let kept: Vec<Track> = q
                        .order()
                        .iter()
                        .copied()
                        .filter(|&id| id != last_id)
                        .map(|id| make_track(id, &format!("T{id}"), "Artist", "House", false))
                        .collect();
                    assert_eq!(q.sync_source(&SourceId::Likes, kept).removed, 1);
                }
                RemovalKind::RemoveSource => {
                    assert_eq!(q.remove_source(&SourceId::Playlist(2)), 1);
                }
            }

            assert_eq!(q.len(), 3);
            assert_eq!(q.current_index(), Some(q.len() - 1));
            let new_tail_id = q.current_track().unwrap().id;
            let peeked = q.peek_next_playable(policy).unwrap().id;
            let wrapped = q.advance_next(policy).unwrap().id;
            assert_eq!(peeked, wrapped, "{kind:?} last-removal shuffle={shuffle}: peek/advance mismatch");
            assert_eq!(q.round(), prev_round + 1, "{kind:?} last-removal shuffle={shuffle}: did not wrap round");
            assert_ne!(
                wrapped, new_tail_id,
                "{kind:?} last-removal shuffle={shuffle}: replayed new tail predecessor {new_tail_id}"
            );
            if !shuffle {
                assert_eq!(wrapped, q.order()[0]);
            }
        }
    }
}

#[test]
fn stream_cache_and_track_classification_stress() {
    let make_stream = |id: u64, exp: Option<i64>| ResolvedStream {
        url: format!("https://cf-hls.sndcdn.com/{id}.m3u8"),
        protocol: "hls".to_string(),
        encryption: StreamEncryption::HlsPlain,
        mime_type: "audio/mp4".to_string(),
        preset: "aac_160k".to_string(),
        priority: 0,
        expires_at_ms: exp,
    };

    let all_prefs = [
        StreamPreference::Auto,
        StreamPreference::Progressive,
        StreamPreference::HlsAac,
        StreamPreference::HlsMp3,
        StreamPreference::EncryptedHls,
    ];

    // 1. invalidate_track removes ALL preferences for one track without touching others.
    let mut cache = SignedStreamCache::new(DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS);
    let t0 = 10_000_000_i64;
    for track_id in 0..25u64 {
        for pref in all_prefs {
            cache.insert_at(track_id, pref, vec![make_stream(track_id, Some(t0 + 5_000_000))], t0);
        }
    }
    assert_eq!(cache.len(), 25 * all_prefs.len());
    let mut expected_remaining = cache.len();
    for track_id in (0..25u64).step_by(2) {
        cache.invalidate_track(track_id);
        expected_remaining -= all_prefs.len();
        assert_eq!(cache.len(), expected_remaining);
        for pref in all_prefs {
            assert!(cache.get_fresh_at(track_id, pref, t0 + 100).is_none());
        }
    }
    for track_id in (1..25u64).step_by(2) {
        for pref in all_prefs {
            assert!(cache.get_fresh_at(track_id, pref, t0 + 100).is_some());
        }
    }

    // 2. Clock rollback (now_ms < fetched_at_ms) evicts immediately.
    let mut rb_cache = SignedStreamCache::new(DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS);
    for id in 0..4u64 {
        rb_cache.insert_at(id, StreamPreference::Auto, vec![make_stream(id, Some(t0 + 5_000_000))], t0);
    }
    for (id, back_ts) in [(0u64, t0 - 1), (1, t0 - 60_000), (2, 0), (3, -1)] {
        assert!(rb_cache.get_fresh_at(id, StreamPreference::Auto, back_ts).is_none());
        assert_eq!(rb_cache.len(), (3 - id) as usize);
    }
    assert!(rb_cache.is_empty());

    // 3. 5-minute fallback TTL when earliest_expires_at_ms is None.
    let mut ttl_cache = SignedStreamCache::new(DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS);
    assert_eq!(DEFAULT_FALLBACK_MAX_AGE_MS, 5 * 60 * 1000);
    ttl_cache.insert_at(1, StreamPreference::Auto, vec![make_stream(1, None)], t0);
    ttl_cache.insert_at(2, StreamPreference::Auto, vec![make_stream(2, Some(t0 + 5_000_000))], t0);
    assert!(
        ttl_cache
            .get_fresh_at(1, StreamPreference::Auto, t0 + DEFAULT_FALLBACK_MAX_AGE_MS - 1)
            .is_some()
    );
    assert!(
        ttl_cache
            .get_fresh_at(1, StreamPreference::Auto, t0 + DEFAULT_FALLBACK_MAX_AGE_MS)
            .is_none()
    );
    // Entry with explicit far expiry remains fresh past the 5-minute fallback TTL.
    assert!(
        ttl_cache
            .get_fresh_at(2, StreamPreference::Auto, t0 + DEFAULT_FALLBACK_MAX_AGE_MS)
            .is_some()
    );

    // 4. Expired streams / direct URLs are refused by cache and ignored during resolution.
    let mut exp_cache = SignedStreamCache::new(DEFAULT_EXPIRY_MARGIN_MS, DEFAULT_MAX_AGE_MS);
    exp_cache.insert_at(1, StreamPreference::Auto, vec![make_stream(1, Some(t0))], t0);
    exp_cache.insert_at(
        2,
        StreamPreference::Auto,
        vec![make_stream(2, Some(t0 + DEFAULT_EXPIRY_MARGIN_MS))],
        t0,
    );
    exp_cache.insert_at(
        3,
        StreamPreference::Auto,
        vec![
            make_stream(3, Some(t0 + 5_000_000)),
            make_stream(30, Some(t0 + 1_000)),
        ],
        t0,
    );
    assert!(exp_cache.is_empty());

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("build tokio runtime");
    rt.block_on(async {
        let store = MemoryCredentialStore::with_session(AuthSession {
            meta: SessionMeta {
                client_id: Some("sim_client_id_123456".to_string()),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut client = ScClient::new(store).expect("create ScClient");
        let future_exp_sec = (now_ms() / 1000) + 3600;
        let fresh_url = format!("https://cf.sndcdn.com/fresh.m3u8?Expires={future_exp_sec}");
        let expired_url = "https://cf.sndcdn.com/expired.m3u8?Expires=1600000000".to_string();

        let mixed = Track {
            id: 901,
            title: "Mixed Direct URLs".to_string(),
            hls_aac_160_url: Some(expired_url.clone()),
            hls_aac_96_url: Some(fresh_url.clone()),
            ..Default::default()
        };
        let resolved = client
            .resolve_playable_streams(&mixed, StreamPreference::Auto)
            .await
            .expect("resolve mixed direct URLs");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].url, fresh_url);

        let all_expired_or_blank = Track {
            id: 902,
            title: "Expired Direct Only".to_string(),
            hls_aac_160_url: Some(expired_url),
            hls_aac_96_url: Some("   ".to_string()),
            ..Default::default()
        };
        let empty = client
            .resolve_playable_streams(&all_expired_or_blank, StreamPreference::Auto)
            .await
            .expect("resolve expired direct only");
        assert!(empty.is_empty());
    });

    // 5. Track::transcoding_summary & classify_transcoding_format stress.
    for (mime, preset) in [
        ("audio/ogg; codecs=\"opus\"", "aac_160k"),
        ("audio/ogg; codecs=\"OPUS\"", "opus_0_0"),
        ("audio/webm; codecs=\"opus\"", "abr_sq"),
        ("audio/ogg", "OPUS_160"),
    ] {
        assert_eq!(
            classify_transcoding_format(
                "hls",
                mime,
                preset,
                "https://api-v2.soundcloud.com/media/1/stream/hls",
            ),
            StreamEncryption::UnsupportedDrm
        );
        let opus_track = Track {
            id: 1001,
            title: "Opus Only".to_string(),
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/media/1001/stream/hls".to_string(),
                    preset: preset.to_string(),
                    format: Some(TranscodingFormat {
                        protocol: "hls".to_string(),
                        mime_type: mime.to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let summary = opus_track.transcoding_summary();
        assert!(!summary.has_native_playable);
        assert_eq!(summary.hls_plain, 0);
        assert_eq!(summary.unsupported_drm, 1);
    }

    // Protocol-less encrypted-hls -> HlsAes128; cbc/ctr stay non-native.
    assert_eq!(
        classify_transcoding("", "https://api-v2.soundcloud.com/media/7/stream/encrypted-hls"),
        StreamEncryption::HlsAes128
    );
    assert_eq!(
        classify_transcoding_format(
            "",
            "audio/mpegurl",
            "abr_sq",
            "https://api-v2.soundcloud.com/media/7/stream/encrypted-hls",
        ),
        StreamEncryption::HlsAes128
    );
    assert_eq!(
        classify_transcoding_format(
            "",
            "audio/mp4",
            "aac_160k",
            "https://api-v2.soundcloud.com/media/8/stream/ctr-encrypted-hls",
        ),
        StreamEncryption::WidevineDrm
    );
    assert_eq!(
        classify_transcoding_format(
            "",
            "audio/mp4",
            "aac_160k",
            "https://api-v2.soundcloud.com/media/9/stream/cbc-encrypted-hls",
        ),
        StreamEncryption::UnsupportedDrm
    );

    let aes_track = Track {
        id: 1002,
        title: "Protocol-less AES-128".to_string(),
        media: Some(TrackMedia {
            transcodings: vec![Transcoding {
                url: "https://api-v2.soundcloud.com/media/1002/stream/encrypted-hls".to_string(),
                format: None,
                ..Default::default()
            }],
        }),
        ..Default::default()
    };
    let aes_summary = aes_track.transcoding_summary();
    assert!(aes_summary.has_native_playable);
    assert_eq!(aes_summary.hls_aes128, 1);

    // Empty / whitespace / non-http hls_aac_160_url must be ignored.
    for blank_direct in [Some(String::new()), Some("   \t\n".to_string()), Some("ftp://bad.example/a.m3u8".to_string())] {
        let t = Track {
            id: 1003,
            title: "Blank Direct".to_string(),
            hls_aac_160_url: blank_direct,
            media: Some(TrackMedia {
                transcodings: vec![Transcoding {
                    url: "https://api-v2.soundcloud.com/media/1003/stream/ctr-encrypted-hls".to_string(),
                    format: Some(TranscodingFormat {
                        protocol: "ctr-encrypted-hls".to_string(),
                        mime_type: "audio/mp4".to_string(),
                    }),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let s = t.transcoding_summary();
        assert!(!s.has_native_playable);
        assert_eq!(s.hls_plain, 0);
        assert_eq!(s.widevine_drm, 1);
    }

    // 200-track mixed classification sweep.
    for i in 0..200u64 {
        let track = match i % 5 {
            0 => make_track(i + 1, "AAC", "A", "House", false),
            1 => Track {
                id: i + 1,
                title: "Opus".to_string(),
                media: Some(TrackMedia {
                    transcodings: vec![Transcoding {
                        url: format!("https://api-v2.soundcloud.com/media/{i}"),
                        preset: "opus_0_0".to_string(),
                        format: Some(TranscodingFormat {
                            protocol: "hls".to_string(),
                            mime_type: "audio/ogg; codecs=\"opus\"".to_string(),
                        }),
                        ..Default::default()
                    }],
                }),
                ..Default::default()
            },
            2 => Track {
                id: i + 1,
                title: "AesNoProto".to_string(),
                media: Some(TrackMedia {
                    transcodings: vec![Transcoding {
                        url: format!("https://api-v2.soundcloud.com/media/{i}/encrypted-hls"),
                        format: None,
                        ..Default::default()
                    }],
                }),
                ..Default::default()
            },
            3 => Track {
                id: i + 1,
                title: "EmptyDirect".to_string(),
                hls_aac_160_url: Some(String::new()),
                ..Default::default()
            },
            _ => make_track(i + 1, "Widevine", "A", "House", true),
        };
        let summary = track.transcoding_summary();
        let expected_native = matches!(i % 5, 0 | 2);
        assert_eq!(summary.has_native_playable, expected_native, "track i={i}");
    }
}

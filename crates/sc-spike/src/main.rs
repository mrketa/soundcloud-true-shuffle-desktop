mod api;
mod audio;
mod auth;
mod hls;
mod metrics;
mod mpeg_ts;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};

use crate::api::{ScApiClient, StreamPreference, Track, truncate_str};
use crate::audio::{open_dual_deck_output, spawn_deck_decoder};
use crate::auth::{clear_session, load_session, mask_secret, run_login_helper};
use crate::hls::{fetch_and_parse_hls, fetch_segment_bytes, sniff_container_from_extracted};
use crate::metrics::{compute_cpu_usage, list_webview2_pids, sample_process_metrics};

#[derive(Parser, Debug)]
#[command(
    name = "sc-spike",
    about = "Phase-0 feasibility spike for SoundCloud True Shuffle Desktop"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PreferArg {
    Auto,
    Progressive,
    HlsAac,
    HlsMp3,
    EncryptedHls,
}

impl From<PreferArg> for StreamPreference {
    fn from(v: PreferArg) -> Self {
        match v {
            PreferArg::Auto => StreamPreference::Auto,
            PreferArg::Progressive => StreamPreference::Progressive,
            PreferArg::HlsAac => StreamPreference::HlsAac,
            PreferArg::HlsMp3 => StreamPreference::HlsMp3,
            PreferArg::EncryptedHls => StreamPreference::EncryptedHls,
        }
    }
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Launch ephemeral WebView2 login helper and verify 0 residual processes
    Login {
        #[arg(long, default_value_t = 300)]
        timeout_secs: u64,
        #[arg(long)]
        keep_profile: bool,
    },
    /// Clear stored credentials from Windows Credential Manager
    Logout,
    /// Show stored credential status and optionally run live client_id bundle discovery
    Status {
        #[arg(long)]
        discover: bool,
    },
    /// Verify authenticated Read (and optional reversible Write like/unlike) API calls against DataDome
    VerifyApi {
        #[arg(long)]
        write_test: bool,
        #[arg(long)]
        write_track_id: Option<u64>,
        #[arg(long)]
        no_datadome_header: bool,
    },
    /// Inspect resolved transcodings, HLS manifest structure, and first segment container magic
    InspectTrack {
        target: Option<String>,
        #[arg(long)]
        from_likes: bool,
    },
    /// Play a single SoundCloud track via pure-Rust symphonia + rubato + WASAPI
    Play {
        target: Option<String>,
        #[arg(long)]
        from_likes: bool,
        #[arg(long, value_enum, default_value_t = PreferArg::Auto)]
        prefer: PreferArg,
        #[arg(long, default_value_t = 15)]
        duration_secs: u64,
        #[arg(long, default_value_t = 0.5)]
        volume: f32,
        #[arg(long)]
        mute: bool,
    },
    /// Play two SoundCloud tracks with a real dual-deck WASAPI equal-power crossfade and RAM/CPU report
    Crossfade {
        track_a: Option<String>,
        track_b: Option<String>,
        #[arg(long)]
        from_likes: bool,
        #[arg(long, value_enum, default_value_t = PreferArg::Auto)]
        prefer: PreferArg,
        #[arg(long, default_value_t = 12)]
        track_a_secs: u64,
        #[arg(long, default_value_t = 5)]
        crossfade_secs: u64,
        #[arg(long, default_value_t = 10)]
        track_b_secs: u64,
        #[arg(long, default_value_t = 0.5)]
        volume: f32,
        #[arg(long)]
        mute: bool,
    },
    /// Open a visible user-controlled SoundCloud WebView2 action window (Option B)
    OpenAction {
        url: String,
        #[arg(long, default_value = "SoundCloud True Shuffle — SoundCloud Action")]
        title: String,
        #[arg(long, default_value_t = 300)]
        timeout_secs: u64,
    },
    /// Run a read-only Phase-1 integration smoke test for sc-api and sc-storage
    Phase1Smoke,
    /// Exercise the production Phase-2 sc-audio::AudioEngine live against 2 SoundCloud tracks
    EngineSmoke {
        #[arg(long)]
        mute: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to build tokio runtime")?;

    match cli.command {
        Commands::Login {
            timeout_secs,
            keep_profile,
        } => run_login_helper(timeout_secs, keep_profile),
        Commands::Logout => {
            clear_session();
            println!("Cleared stored SoundCloud credentials from Windows Credential Manager.");
            Ok(())
        }
        Commands::Status { discover } => rt.block_on(cmd_status(discover)),
        Commands::VerifyApi {
            write_test,
            write_track_id,
            no_datadome_header,
        } => rt.block_on(cmd_verify_api(write_test, write_track_id, no_datadome_header)),
        Commands::InspectTrack { target, from_likes } => {
            rt.block_on(cmd_inspect_track(target, from_likes))
        }
        Commands::Play {
            target,
            from_likes,
            prefer,
            duration_secs,
            volume,
            mute,
        } => rt.block_on(cmd_play(
            target,
            from_likes,
            prefer.into(),
            duration_secs,
            volume,
            mute,
        )),
        Commands::Crossfade {
            track_a,
            track_b,
            from_likes,
            prefer,
            track_a_secs,
            crossfade_secs,
            track_b_secs,
            volume,
            mute,
        } => rt.block_on(cmd_crossfade(
            track_a,
            track_b,
            from_likes,
            prefer.into(),
            track_a_secs,
            crossfade_secs,
            track_b_secs,
            volume,
            mute,
        )),
        Commands::OpenAction {
            url,
            title,
            timeout_secs,
        } => cmd_open_action(&url, &title, timeout_secs),
        Commands::Phase1Smoke => rt.block_on(cmd_phase1_smoke()),
        Commands::EngineSmoke { mute } => rt.block_on(cmd_engine_smoke(mute)),
    }
}

async fn cmd_engine_smoke(mute: bool) -> Result<()> {
    use sc_audio::{AudioEngine, AudioSource};
    use sc_model::{CrossfadeCurve, EqSettings, StreamPreference};

    println!("=== Phase-2 AudioEngine Live Smoke Test ===");
    let store = sc_auth::KeyringCredentialStore::default();
    let mut client = sc_api::ScClient::new(store)?;
    let me = client.get_me().await?;
    let likes = client.fetch_likes_page(me.id, None, 10).await?;
    let playable: Vec<_> = likes.items.into_iter().filter(|t| !t.is_preview()).take(2).collect();
    if playable.len() < 2 {
        bail!("Need at least 2 full liked tracks for engine-smoke");
    }
    let streams_a = client
        .resolve_playable_streams(&playable[0], StreamPreference::Auto)
        .await?;
    let streams_b = client
        .resolve_playable_streams(&playable[1], StreamPreference::Auto)
        .await?;
    let s_a = streams_a.into_iter().next().context("no stream for track A")?;
    let s_b = streams_b.into_iter().next().context("no stream for track B")?;

    let m_start = sample_process_metrics();
    let t_start = Instant::now();
    let rt_handle = tokio::runtime::Handle::current();
    let mut engine = AudioEngine::start(rt_handle, client.http().clone(), 0.4, mute, None)?;
    println!(
        "Engine started: '{}' ({} Hz, mute={mute})",
        engine.device_name(),
        engine.sample_rate()
    );
    println!("Track A: {} — {}", playable[0].artist_name(), playable[0].title);
    println!("Track B: {} — {}", playable[1].artist_name(), playable[1].title);

    engine.load_active(playable[0].id, AudioSource::Resolved(s_a), None)?;
    tokio::time::sleep(Duration::from_secs(3)).await;

    // Preload warm standby Deck B.
    engine.preload_standby(playable[1].id, AudioSource::Resolved(s_b.clone()), None)?;
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Measure instant manual skip preempt latency.
    let before_deck = engine.active_deck();
    let skip_t0 = Instant::now();
    engine.preempt_to_standby()?;
    let skip_ms = loop {
        if engine.active_deck() != before_deck {
            break skip_t0.elapsed().as_secs_f64() * 1000.0;
        }
        if skip_t0.elapsed() > Duration::from_secs(1) {
            bail!("preempt_to_standby did not swap decks within 1s");
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    println!("preempt_to_standby latency: {skip_ms:.2} ms (budget < 50 ms)");

    // Test pause/resume + EQ toggle + crossfade back to track B instance.
    engine.set_eq(&EqSettings {
        enabled: true,
        bands_db: [2.0, 0.0, 0.0, 1.0, 0.0],
        preset_name: "Smoke".to_string(),
    })?;
    engine.pause()?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    engine.resume()?;
    engine.preload_standby(playable[1].id, AudioSource::Resolved(s_b), None)?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    engine.start_crossfade(2.0, CrossfadeCurve::Smooth)?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    engine.reap_retired_consumers();

    let tel = engine.telemetry();
    let wall_secs = t_start.elapsed().as_secs_f64();
    let m_end = sample_process_metrics();
    let cpu = compute_cpu_usage(m_start, m_end, wall_secs);
    println!("\n=== Engine Smoke Report ===");
    println!("Telemetry: {tel:?}");
    println!(
        "RAM: WorkingSet {:.2} -> {:.2} MB | Private {:.2} -> {:.2} MB",
        m_start.working_set_mb, m_end.working_set_mb, m_start.private_bytes_mb, m_end.private_bytes_mb
    );
    println!(
        "CPU: {:.2}% total system | {:.2}% single core (over {:.2}s)",
        cpu.cpu_percent_total, cpu.cpu_percent_single_core, wall_secs
    );
    Ok(())
}

fn cmd_open_action(url: &str, title: &str, timeout_secs: u64) -> Result<()> {
    use sc_auth::helper::{InteractiveAuthLauncher, WindowsWebViewHelperLauncher};
    let store = sc_auth::KeyringCredentialStore::default();
    let launcher = WindowsWebViewHelperLauncher::new(store);
    println!("Opening visible SoundCloud action window (Option B): {url}");
    let result = launcher.open_user_action(url, title, timeout_secs)?;
    if !result.summary_json.is_empty() {
        println!("{}", result.summary_json);
    }
    println!(
        "Action window closed | peak_wv2={} | residual_wv2={} | profile_cleaned={}",
        result.peak_webview2_procs, result.residual_webview2_procs, result.profile_cleaned
    );
    Ok(())
}

async fn cmd_phase1_smoke() -> Result<()> {
    println!("=== Phase-1 Read-Only Smoke Test (sc-api + sc-storage) ===");
    let store = sc_auth::KeyringCredentialStore::default();
    let mut client = sc_api::ScClient::new(store)?;

    let me = client.get_me().await?;
    println!("get_me => {} (id={})", me.username, me.id);

    let likes_page = client.fetch_likes_page(me.id, None, 25).await?;
    println!(
        "fetch_likes_page => {} tracks (next_href={})",
        likes_page.items.len(),
        likes_page.next_href.is_some()
    );

    let pls_page = client.fetch_user_playlists_page(me.id, None, 25).await?;
    println!("fetch_user_playlists_page => {} playlists", pls_page.items.len());
    if let Some(private_pl) = pls_page.items.iter().find(|p| p.is_private()) {
        let full = client
            .fetch_playlist_full(private_pl.id, private_pl.secret_token.as_deref())
            .await?;
        let remaining_stubs = full.tracks.iter().filter(|t| t.is_stub()).count();
        println!(
            "fetch_playlist_full (private id={}) => '{}' tracks={} remaining_stubs={}",
            full.id,
            full.title,
            full.tracks.len(),
            remaining_stubs
        );
    }

    let feed = client.fetch_feed_page(None, 10).await?;
    println!("fetch_feed_page => {} tracks", feed.items.len());

    let search = client.search_tracks("ambient", 5).await?;
    println!("search_tracks('ambient') => {} tracks", search.items.len());

    if let Some(sample) = likes_page.items.first().or_else(|| search.items.first()) {
        let resolved = client.resolve_url(&sample.permalink_url).await?;
        let kind_label = match resolved {
            sc_model::ResolvedResource::Track(_) => "Track",
            sc_model::ResolvedResource::Playlist(_) => "Playlist",
            sc_model::ResolvedResource::SystemPlaylist(_) => "SystemPlaylist",
            sc_model::ResolvedResource::User(_) => "User",
        };
        println!("resolve_url => {kind_label} ({})", sample.permalink_url);

        let streams1 = client
            .resolve_playable_streams(sample, sc_model::StreamPreference::Auto)
            .await?;
        let cache_len = client.stream_cache_mut().len();
        let streams2 = client
            .resolve_playable_streams(sample, sc_model::StreamPreference::Auto)
            .await?;
        println!(
            "resolve_playable_streams => {} streams (cache_entries={cache_len}, cache_hit_same_len={})",
            streams1.len(),
            streams1.len() == streams2.len()
        );
    }

    let db = sc_storage::Database::open_in_memory()?;
    let settings = sc_model::AppSettings::default();
    db.save_settings(&settings, 1_798_448_000)?;
    let loaded = db.load_settings()?;
    db.record_track_play(1234, 45_000, 1_798_448_001)?;
    let temp_art = std::env::temp_dir().join(format!(
        "sc-phase1-smoke-art-{}",
        std::process::id()
    ));
    let art = sc_storage::ArtworkCache::new(temp_art.clone(), 1024)?;
    art.put(&db, "https://i1.sndcdn.com/smoke.jpg", &[7u8; 64], 1_798_448_002)?;
    let hit = art.get(&db, "https://i1.sndcdn.com/smoke.jpg", 1_798_448_003)?;
    art.clear(&db)?;
    let _ = std::fs::remove_dir_all(&temp_art);
    println!(
        "sc-storage => user_version={} settings_ok={} stats_ok={} artwork_hit_len={}",
        db.user_version()?,
        loaded == settings,
        db.get_track_stats(1234)?.is_some(),
        hit.map_or(0, |b| b.len())
    );

    let snap = sample_process_metrics();
    println!(
        "RAM: WorkingSet={:.2} MB | Private={:.2} MB",
        snap.working_set_mb, snap.private_bytes_mb
    );
    Ok(())
}

async fn cmd_status(discover: bool) -> Result<()> {
    let session = load_session()?;
    let wv2_count = list_webview2_pids().len();
    println!("=== SoundCloud Desktop Phase-0 Status ===");
    println!("Logged in: {}", session.is_logged_in());
    println!(
        "oauth_token: {}",
        session
            .oauth_token
            .as_deref()
            .map(mask_secret)
            .unwrap_or_else(|| "<none>".to_string())
    );
    println!(
        "datadome cookie: {}",
        session
            .datadome_cookie
            .as_deref()
            .map(mask_secret)
            .unwrap_or_else(|| "<none>".to_string())
    );
    println!(
        "stored client_id: {}",
        session
            .effective_client_id()
            .unwrap_or_else(|| "<none>".to_string())
    );
    println!(
        "stored app_version: {}",
        session.meta.app_version.as_deref().unwrap_or("<none>")
    );
    println!("stored app_locale: {}", session.meta.app_locale);
    println!(
        "x-datadome-clientid: {}",
        if session.meta.x_datadome_clientid.is_some() {
            "present"
        } else {
            "<none>"
        }
    );
    println!(
        "refresh_cookies: {} bytes",
        session.refresh_cookies.as_deref().map_or(0, str::len)
    );
    println!("Active msedgewebview2.exe processes (system-wide): {wv2_count}");

    if discover {
        println!("\n=== Live Bundle Discovery ===");
        let client = ScApiClient::new(Some(&session), true)?;
        let discovered = client.discover_client_id_from_bundles(&HashSet::new()).await?;
        println!("discovered client_id: {}", discovered.client_id);
        println!(
            "discovered app_version (__sc_version): {}",
            discovered.app_version.as_deref().unwrap_or("<not found in HTML>")
        );
        println!("source bundle: {}", discovered.bundle_url);
        println!("bundles scanned: {}", discovered.bundles_scanned);
    }

    let snap = sample_process_metrics();
    println!(
        "\nProcess RAM: WorkingSet={:.2} MB, Private={:.2} MB",
        snap.working_set_mb, snap.private_bytes_mb
    );
    Ok(())
}

async fn cmd_verify_api(
    write_test: bool,
    write_track_id: Option<u64>,
    no_datadome_header: bool,
) -> Result<()> {
    let session = load_session()?;
    if !session.is_logged_in() {
        bail!("No stored session found. Run `sc-spike login` first.");
    }
    let mut client = ScApiClient::new(Some(&session), !no_datadome_header)?;
    let cid = client.ensure_client_id().await?;
    println!("=== api-v2 Verification (send_datadome_header={}) ===", !no_datadome_header);
    println!("Using client_id: {cid}");
    println!(
        "Using app_version: {}",
        client.app_version.as_deref().unwrap_or("<none>")
    );

    let (me_info, me_json) = client.get_me().await?;
    print_api_result("GET /me", &me_info);
    if me_info.datadome_challenge {
        bail!("Stopped immediately on DataDome challenge (never blind-retrying).");
    }
    let me_id = me_json
        .as_ref()
        .and_then(|v| v.get("id"))
        .and_then(|v| v.as_u64());
    let me_name = me_json
        .as_ref()
        .and_then(|v| v.get("username"))
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let Some(user_id) = me_id else {
        bail!("Could not read user id from GET /me response.");
    };
    println!("Authenticated user: {me_name} (id={user_id})");

    let (likes_info, likes) = client.get_track_likes(user_id, 25).await?;
    print_api_result("GET /users/{me}/track_likes?limit=25", &likes_info);
    println!("Likes returned: {}", likes.len());

    let mut proto_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut preview_count = 0usize;
    let mut drm_only_count = 0usize;
    for t in &likes {
        if t.is_preview() {
            preview_count += 1;
        }
        let mut has_native = false;
        if let Some(media) = &t.media {
            for tr in &media.transcodings {
                let proto = tr
                    .format
                    .as_ref()
                    .map(|f| f.protocol.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("unknown");
                *proto_counts.entry(proto.to_string()).or_insert(0) += 1;
                let enc = api::classify_transcoding(proto, &tr.url);
                if matches!(
                    enc,
                    api::StreamEncryption::Progressive
                        | api::StreamEncryption::HlsPlain
                        | api::StreamEncryption::HlsAes128
                ) {
                    has_native = true;
                }
            }
        }
        if !has_native {
            drm_only_count += 1;
        }
    }
    println!(
        "Likes transcoding tally (across {} tracks): {:?} | previews={preview_count} | drm_or_no_native={drm_only_count}",
        likes.len(),
        proto_counts
    );

    let pl_info = client.get_playlists(user_id, 25).await?;
    print_api_result("GET /users/{me}/playlists_without_albums?limit=25", &pl_info);
    if pl_info.status.is_success()
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&pl_info.body_text)
        && let Some(arr) = val.get("collection").and_then(|v| v.as_array())
    {
        let mut public_count = 0usize;
        let mut private_count = 0usize;
        let mut first_private: Option<(u64, Option<String>)> = None;
        for pl in arr {
            let sharing = pl.get("sharing").and_then(|v| v.as_str()).unwrap_or("");
            if sharing.eq_ignore_ascii_case("private") {
                private_count += 1;
                if first_private.is_none()
                    && let Some(pid) = pl.get("id").and_then(|v| v.as_u64())
                {
                    let secret = pl
                        .get("secret_token")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    first_private = Some((pid, secret));
                }
            } else {
                public_count += 1;
            }
        }
        println!("Playlists summary: total={} public={public_count} private={private_count}", arr.len());
        if let Some((pid, secret_tok)) = first_private {
            let full_info = client.get_playlist_full(pid, secret_tok.as_deref()).await?;
            let track_count = serde_json::from_str::<serde_json::Value>(&full_info.body_text)
                .ok()
                .and_then(|v| v.get("tracks").and_then(|t| t.as_array()).map(|a| a.len()));
            print_api_result(
                &format!(
                    "GET /playlists/{pid}?representation=full (private, has_secret={})",
                    secret_tok.is_some()
                ),
                &full_info,
            );
            println!("Private playlist track count: {track_count:?}");
        }
    }

    let stream_info = client.get_stream(5).await?;
    print_api_result("GET /stream?limit=5", &stream_info);

    if write_test {
        println!("\n=== Reversible Write Test (DataDome Check) ===");
        let (ids_info, liked_ids) = client.get_track_like_ids(user_id).await?;
        print_api_result("GET /users/{me}/track_likes/ids", &ids_info);

        let candidate_id = if let Some(explicit) = write_track_id {
            explicit
        } else {
            let seed = likes
                .first()
                .map(|t| t.id)
                .context("Need at least one liked track or --write-track-id to pick an unliked track")?;
            let related = client.get_related_tracks(seed, 14).await?;
            related
                .into_iter()
                .find(|t| !liked_ids.contains(&t.id))
                .map(|t| t.id)
                .context("Could not find an unliked related track; pass --write-track-id <ID>")?
        };

        let already_liked = liked_ids.contains(&candidate_id);
        println!(
            "Target track_id={candidate_id} (already_liked={already_liked})"
        );

        if already_liked {
            let del_res = client.delete_like(user_id, candidate_id).await?;
            print_api_result(&format!("DELETE /track_likes/{candidate_id}"), &del_res);
            if del_res.datadome_challenge {
                bail!("DataDome challenge on DELETE like — stopped without retrying.");
            }
            if del_res.status.is_success() {
                let put_res = client.put_like(user_id, candidate_id).await?;
                print_api_result(&format!("PUT /track_likes/{candidate_id} (restore)"), &put_res);
                if put_res.datadome_challenge {
                    eprintln!("WARNING: restore PUT hit DataDome challenge; track {candidate_id} was unliked!");
                }
            }
        } else {
            let put_res = client.put_like(user_id, candidate_id).await?;
            print_api_result(&format!("PUT /track_likes/{candidate_id}"), &put_res);
            if put_res.datadome_challenge {
                bail!("DataDome challenge on PUT like — stopped without retrying.");
            }
            if put_res.status.is_success() {
                let del_res = client.delete_like(user_id, candidate_id).await?;
                print_api_result(&format!("DELETE /track_likes/{candidate_id} (cleanup)"), &del_res);
                if del_res.datadome_challenge {
                    eprintln!("WARNING: cleanup DELETE hit DataDome challenge; track {candidate_id} remains liked!");
                }
            }
        }
    }

    Ok(())
}

fn print_api_result(label: &str, info: &api::ApiResponseInfo) {
    println!(
        "{label} => HTTP {} | datadome_challenge={} | x-dd-b={:?} | body_len={}",
        info.status,
        info.datadome_challenge,
        info.x_dd_b,
        info.body_text.len()
    );
    if !info.status.is_success() {
        println!("   body snippet: {}", truncate_str(&info.body_text, 220));
    }
}

async fn resolve_tracks_from_args(
    client: &mut ScApiClient,
    targets: &[Option<String>],
    from_likes: bool,
) -> Result<Vec<Track>> {
    if from_likes {
        let (_, me_json) = client.get_me().await?;
        let user_id = me_json
            .as_ref()
            .and_then(|v| v.get("id"))
            .and_then(|v| v.as_u64())
            .context("Failed to fetch /me user id for --from-likes (run `sc-spike login` first)")?;
        let (_, likes) = client.get_track_likes(user_id, 20).await?;
        let usable: Vec<Track> = likes
            .into_iter()
            .filter(|t| !t.is_preview())
            .take(targets.len())
            .collect();
        if usable.len() < targets.len() {
            bail!(
                "Found only {} full non-preview liked track(s), needed {}",
                usable.len(),
                targets.len()
            );
        }
        return Ok(usable);
    }

    let mut out = Vec::new();
    for target in targets {
        let t = target
            .as_deref()
            .context("Provide track URL/ID or pass --from-likes")?;
        out.push(client.resolve_track(t).await?);
    }
    Ok(out)
}

async fn cmd_inspect_track(target: Option<String>, from_likes: bool) -> Result<()> {
    let session = load_session()?;
    let mut client = ScApiClient::new(Some(&session), true)?;
    let tracks = resolve_tracks_from_args(&mut client, &[target], from_likes).await?;
    let track = &tracks[0];

    println!("=== Track Inspection ===");
    println!("ID: {}", track.id);
    println!("Title: {}", track.title);
    println!("Artist: {}", track.artist_name());
    println!("Duration: {:.2}s", track.duration as f64 / 1000.0);
    println!("Policy: {} (is_preview={})", track.policy, track.is_preview());
    println!("Permalink: {}", track.permalink_url);

    let transcodings = track
        .media
        .as_ref()
        .map(|m| m.transcodings.as_slice())
        .unwrap_or(&[]);
    println!("\nTranscodings ({}):", transcodings.len());
    for (i, t) in transcodings.iter().enumerate() {
        let proto = t.format.as_ref().map(|f| f.protocol.as_str()).unwrap_or("");
        let mime = t.format.as_ref().map(|f| f.mime_type.as_str()).unwrap_or("");
        let enc = api::classify_transcoding(proto, &t.url);
        let prio = api::codec_priority(mime, &t.preset, &t.quality, &t.url);
        println!(
            "  [{i}] proto={proto} mime={mime} preset={} snipped={} class={enc:?} prio={prio}",
            t.preset, t.snipped
        );
    }

    let streams = client.resolve_streams(track, StreamPreference::Auto).await?;
    println!("\nResolved Playable Streams ({}):", streams.len());
    for (i, s) in streams.iter().enumerate() {
        println!(
            "  [{i}] {:?} proto={} mime={} preset={} expires_at_ms={:?}",
            s.encryption, s.protocol, s.mime_type, s.preset, s.expires_at_ms
        );
        if matches!(
            s.encryption,
            api::StreamEncryption::HlsPlain | api::StreamEncryption::HlsAes128
        ) {
            match fetch_and_parse_hls(client.http(), &s.url).await {
                Ok(plan) => {
                    println!(
                        "       HLS: segments={} total={:.1}s init_map={} aes128={}",
                        plan.segments.len(),
                        plan.total_duration_secs,
                        plan.init_map_url.is_some(),
                        plan.is_encrypted_aes128
                    );
                    if let Some(first_seg) = plan.segments.first() {
                        let mut key_cache = std::collections::HashMap::new();
                        match fetch_segment_bytes(client.http(), first_seg, &mut key_cache).await {
                            Ok(seg_bytes) => {
                                let magic: Vec<String> = seg_bytes
                                    .iter()
                                    .take(12)
                                    .map(|b| format!("{b:02X}"))
                                    .collect();
                                let (kind, _) = sniff_container_from_extracted(&seg_bytes);
                                println!(
                                    "       seg[0]: {} bytes, sniffed={kind:?}, magic=[{}]",
                                    seg_bytes.len(),
                                    magic.join(" ")
                                );
                            }
                            Err(err) => println!("       seg[0] fetch error: {err:#}"),
                        }
                    }
                }
                Err(err) => println!("       HLS parse error: {err:#}"),
            }
        }
    }

    Ok(())
}

async fn cmd_play(
    target: Option<String>,
    from_likes: bool,
    prefer: StreamPreference,
    duration_secs: u64,
    volume: f32,
    mute: bool,
) -> Result<()> {
    let session = load_session()?;
    let mut client = ScApiClient::new(Some(&session), true)?;
    let tracks = resolve_tracks_from_args(&mut client, &[target], from_likes).await?;
    let track = &tracks[0];
    let streams = client.resolve_streams(track, prefer).await?;
    let stream = streams
        .into_iter()
        .next()
        .with_context(|| format!("No playable stream matching {prefer:?} for track {}", track.id))?;

    println!(
        "Playing: {} — {} ({:?}, {}, {})",
        track.artist_name(),
        track.title,
        stream.encryption,
        stream.protocol,
        stream.mime_type
    );

    let (engine, prod_a, _prod_b) = open_dual_deck_output(volume, mute)?;
    println!(
        "WASAPI Output: '{}' ({} Hz, {} ch, {:?}, mute={})",
        engine.device_name, engine.sample_rate, engine.channels, engine.sample_format, mute
    );

    let stop = Arc::new(AtomicBool::new(false));
    let m_start = sample_process_metrics();
    let t_start = Instant::now();

    let rt_handle = tokio::runtime::Handle::current();
    let decoder_a = spawn_deck_decoder(
        rt_handle,
        client.http().clone(),
        stream,
        engine.sample_rate,
        prod_a,
        Arc::clone(&stop),
        duration_secs as f32 + 2.0,
    );

    tokio::time::sleep(Duration::from_secs(duration_secs)).await;
    stop.store(true, Ordering::Relaxed);

    let stats_a = decoder_a
        .join()
        .map_err(|_| anyhow::anyhow!("decoder thread panicked"))??;

    let wall_secs = t_start.elapsed().as_secs_f64();
    let m_end = sample_process_metrics();
    let cpu = compute_cpu_usage(m_start, m_end, wall_secs);

    println!("\n=== Playback Report ===");
    println!("Deck A decode: {stats_a:?}");
    println!(
        "Frames rendered: {} | Underruns A: {} | Stream errors: {}",
        engine.shared.output_frames.load(Ordering::Relaxed),
        engine.shared.underruns_a.load(Ordering::Relaxed),
        engine.shared.stream_errors.load(Ordering::Relaxed)
    );
    println!(
        "Process RAM: WorkingSet={:.2} MB | Private={:.2} MB",
        m_end.working_set_mb, m_end.private_bytes_mb
    );
    println!(
        "CPU: {:.2}% total system | {:.2}% single core (over {:.2}s)",
        cpu.cpu_percent_total, cpu.cpu_percent_single_core, wall_secs
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn cmd_crossfade(
    track_a: Option<String>,
    track_b: Option<String>,
    from_likes: bool,
    prefer: StreamPreference,
    track_a_secs: u64,
    crossfade_secs: u64,
    track_b_secs: u64,
    volume: f32,
    mute: bool,
) -> Result<()> {
    let session = load_session()?;
    let mut client = ScApiClient::new(Some(&session), true)?;
    let tracks = resolve_tracks_from_args(&mut client, &[track_a, track_b], from_likes).await?;
    let ta = &tracks[0];
    let tb = &tracks[1];

    let stream_a = client
        .resolve_streams(ta, prefer)
        .await?
        .into_iter()
        .next()
        .with_context(|| format!("No playable stream matching {prefer:?} for track A {}", ta.id))?;
    let stream_b = client
        .resolve_streams(tb, prefer)
        .await?
        .into_iter()
        .next()
        .with_context(|| format!("No playable stream matching {prefer:?} for track B {}", tb.id))?;

    println!("=== Dual-Deck Crossfade Benchmark ===");
    println!(
        "Deck A: {} — {} ({:?}, {}, {})",
        ta.artist_name(),
        ta.title,
        stream_a.encryption,
        stream_a.protocol,
        stream_a.mime_type
    );
    println!(
        "Deck B: {} — {} ({:?}, {}, {})",
        tb.artist_name(),
        tb.title,
        stream_b.encryption,
        stream_b.protocol,
        stream_b.mime_type
    );

    let (engine, prod_a, prod_b) = open_dual_deck_output(volume, mute)?;
    println!(
        "WASAPI Output: '{}' ({} Hz, {} ch, {:?}, mute={})",
        engine.device_name, engine.sample_rate, engine.channels, engine.sample_format, mute
    );

    let stop_a = Arc::new(AtomicBool::new(false));
    let stop_b = Arc::new(AtomicBool::new(false));
    let m_start = sample_process_metrics();
    let t_start = Instant::now();

    let rt_handle = tokio::runtime::Handle::current();
    let dec_a = spawn_deck_decoder(
        rt_handle.clone(),
        client.http().clone(),
        stream_a,
        engine.sample_rate,
        prod_a,
        Arc::clone(&stop_a),
        (track_a_secs + crossfade_secs + 3) as f32,
    );

    // Pre-warm Deck B 3 seconds before crossfade starts (or immediately for short clips).
    let prewarm_wait = track_a_secs.saturating_sub(3);
    if prewarm_wait > 0 {
        tokio::time::sleep(Duration::from_secs(prewarm_wait)).await;
    }
    let dec_b = spawn_deck_decoder(
        rt_handle,
        client.http().clone(),
        stream_b,
        engine.sample_rate,
        prod_b,
        Arc::clone(&stop_b),
        (crossfade_secs + track_b_secs + 3) as f32,
    );

    let remaining_a = track_a_secs - prewarm_wait;
    if remaining_a > 0 {
        tokio::time::sleep(Duration::from_secs(remaining_a)).await;
    }
    println!("-> Triggering {crossfade_secs}s equal-power crossfade (Deck A -> Deck B)");
    engine
        .shared
        .trigger_crossfade(crossfade_secs as f32, engine.sample_rate);

    tokio::time::sleep(Duration::from_secs(crossfade_secs)).await;
    stop_a.store(true, Ordering::Relaxed);
    println!(
        "-> Crossfade complete (done={}), continuing Deck B for {track_b_secs}s",
        engine.shared.crossfade_done.load(Ordering::Acquire)
    );

    tokio::time::sleep(Duration::from_secs(track_b_secs)).await;
    stop_b.store(true, Ordering::Relaxed);

    let stats_a = dec_a
        .join()
        .map_err(|_| anyhow::anyhow!("deck A decoder panicked"))??;
    let stats_b = dec_b
        .join()
        .map_err(|_| anyhow::anyhow!("deck B decoder panicked"))??;

    let wall_secs = t_start.elapsed().as_secs_f64();
    let m_end = sample_process_metrics();
    let cpu = compute_cpu_usage(m_start, m_end, wall_secs);

    let underruns_a = engine.shared.underruns_a.load(Ordering::Relaxed);
    let underruns_b = engine.shared.underruns_b.load(Ordering::Relaxed);
    println!("\n=== Crossfade Report ===");
    println!("Deck A: {stats_a:?}");
    println!("Deck B: {stats_b:?}");
    println!(
        "Frames rendered: A={} B={} total={} | Underruns: A={underruns_a} B={underruns_b} | Stream errors: {}",
        engine.shared.deck_a_frames_rendered.load(Ordering::Relaxed),
        engine.shared.deck_b_frames_rendered.load(Ordering::Relaxed),
        engine.shared.output_frames.load(Ordering::Relaxed),
        engine.shared.stream_errors.load(Ordering::Relaxed)
    );
    println!(
        "RAM start -> end: WorkingSet {:.2} -> {:.2} MB | Private {:.2} -> {:.2} MB",
        m_start.working_set_mb, m_end.working_set_mb, m_start.private_bytes_mb, m_end.private_bytes_mb
    );
    println!(
        "CPU: {:.2}% total system | {:.2}% single core (over {:.2}s)",
        cpu.cpu_percent_total, cpu.cpu_percent_single_core, wall_secs
    );
    Ok(())
}

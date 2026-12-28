use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iced::futures::stream;
use iced::widget::scrollable::Viewport;
use iced::widget::{
    Space, button, canvas, column, container, image, row, scrollable, slider, text, text_input,
};
use iced::{
    Alignment, Element, Length, Size, Subscription, Task, Theme, event, keyboard, time, window,
};
use sc_api::ScClient;
use sc_audio::{AudioEngine, AudioSource};
use sc_auth::KeyringCredentialStore;
use sc_auth::helper::{InteractiveAuthLauncher, WindowsWebViewHelperLauncher};
use sc_model::{
    AppSettings, AutoLevelStats, CrossfadeCurve, CrossfadePreset, DjArchetype, DrmPolicy,
    EqSettings, ListeningSummary, Playlist, ResolvedResource, SavedEqPreset, StreamPreference,
    ThemeMode, TopTrackStat, Track, UserProfile, builtin_crossfade_presets, builtin_eq_presets,
};
use sc_platform::{MediaNowPlaying, PlatformEvent, PlatformHandle};
use sc_shuffle::{SourceId, TrueShuffleQueue};
use sc_storage::AppStorage;

use crate::artwork::{ArtworkMemoryCache, thumbnail_url};
use crate::bezier_editor::{BezierEditor, handles_for_curve};
use crate::icons::{BrandMark, IconKind, TransportIcon};
use crate::theme::{
    self, ACCENT_SC_ORANGE, ACCENT_TRUE_SHUFFLE, BORDER_SUBTLE, COLOR_DANGER, COLOR_SUCCESS,
    COLOR_WARNING, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::updater::{
    APP_VERSION, RELEASES_PAGE_URL, ReleaseInfo, UPDATE_CHECK_INTERVAL_SECS, UpdateCheckOutcome,
    check_latest_release,
};
use crate::waveform::{
    WAVEFORM_BARS, WaveformScrubber, default_waveform, parse_and_downsample_waveform,
};

const TRACK_ROW_HEIGHT: f32 = 54.0;
const QUEUE_ROW_HEIGHT: f32 = 46.0;
const OVERSCAN_ROWS: usize = 6;
const DEFAULT_VIEWPORT_HEIGHT: f32 = 620.0;
const MAX_CUSTOM_PRESETS: usize = 20;
const LIVE_SYNC_INTERVAL_SECS: u64 = 300;
const EQ_BAND_LABELS: [&str; 5] = ["80 Hz", "250 Hz", "1 kHz", "4 kHz", "12 kHz"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveNav {
    Feed,
    Likes,
    Playlist(u64),
    Search,
    PasteUrl,
    Studio,
    Stats,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepTimerChoice {
    Off,
    Minutes(u64),
    EndOfTrack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTab {
    Queue,
    History,
}

#[derive(Debug, Clone)]
pub enum Message {
    RuntimeReady(tokio::runtime::Handle),
    Tick,
    MainWindowOpened(window::Id),
    MiniWindowOpened(window::Id),
    WindowCloseRequested(window::Id),
    Platform(PlatformEvent),

    // Auth & Option B
    SignInPressed,
    SignInFinished(Result<Option<UserProfile>, String>),
    SignOutPressed,
    OpenActionWindow(String, String),
    ActionWindowFinished(Result<String, String>),

    // Navigation & Data loading
    SelectNav(ActiveNav),
    RefreshActiveSource,
    InitialDataLoaded {
        me: Option<UserProfile>,
        playlists: Vec<Playlist>,
        likes: Vec<Track>,
        feed: Vec<Track>,
        error: Option<String>,
    },
    PlaylistLoaded {
        playlist: Playlist,
        merge: bool,
    },
    SearchInputChanged(String),
    SearchSubmitted,
    SearchFinished(Result<Vec<Track>, String>),
    UrlInputChanged(String),
    UrlSubmitted,
    UrlResolved(Result<ResolvedResource, String>),
    MergePlaylistPressed(u64),
    ApiError(String),

    // Playback & Audio
    PlayFromActiveSource(Option<u64>, bool),
    MergeActiveSource,
    PlayTrackInQueue(usize),
    PlayNextTrack(Track),
    TogglePlayPause,
    PrevPressed,
    NextPressed,
    SeekFraction(f32),
    StreamResolved {
        track: Track,
        stream: sc_model::ResolvedStream,
        for_standby: bool,
        generation: u64,
    },
    WaveformLoaded {
        track_id: u64,
        bars: Vec<f32>,
    },
    ArtworkLoaded {
        url: String,
        bytes: Option<Vec<u8>>,
    },
    VolumeChanged(f32),
    ToggleMute,
    ToggleCrossfade,
    CycleCrossfadeCurve,
    CycleEqPreset,

    // Audio Studio (Phase 5)
    CrossfadeDurationChanged(f32),
    SelectCrossfadeCurve(CrossfadeCurve),
    ToggleBezierLinked,
    BezierHandleDragged {
        handle_idx: usize,
        x: f32,
        y: f32,
    },
    CrossfadePresetNameChanged(String),
    SaveCrossfadePreset,
    DeleteCrossfadePreset(String),
    ToggleEqEnabled,
    EqBandChanged(usize, f32),
    ApplyEqPreset(SavedEqPreset),
    EqPresetNameChanged(String),
    SaveEqPreset,
    DeleteEqPreset(String),
    ToggleAutoLevel,
    SetSleepTimer(SleepTimerChoice),

    // Silent True DJ & Live-Sync (Phase 5)
    ToggleTrueDj,
    SelectDjArchetype(DjArchetype),
    OptimizeQueueDjNow,
    DjExpandRelated,
    DjExpandFinished(Result<Vec<Track>, String>),
    ToggleLiveSync,
    SyncQueueNow,
    LiveSyncFinished {
        source: SourceId,
        result: Result<Vec<Track>, String>,
    },

    // Listening Stats (Phase 5)
    RefreshStats,
    PlayStatTrack {
        track_id: u64,
        play_next: bool,
    },
    StatTrackResolved {
        track: Track,
        play_next: bool,
    },

    // Queue Panel
    ToggleQueuePanel,
    SetQueueTab(QueueTab),
    ToggleShuffle,
    ReshuffleQueue,
    QueueSearchChanged(String),
    RemoveMergedSource(SourceId),
    StartSlotEdit(usize),
    SlotEditChanged(String),
    CommitSlotEdit,
    CancelSlotEdit,
    MoveQueueItem(usize, usize),
    RemoveQueueItem(usize),
    ExportQueuePermalinks,

    // Shortcuts & Updates (Phase 6)
    SeekRelative(f64),
    VolumeStep(f32),
    ToggleUpdateCheck,
    CheckUpdatesNow,
    UpdateCheckFinished(Result<UpdateCheckOutcome, String>),
    OpenExternalUrl(String),

    // Virtualization scroll offsets
    MainListScrolled(Viewport),
    QueueListScrolled(Viewport),

    // Settings & Platform Controls
    ToggleTheme,
    ToggleTrayOnClose,
    ToggleGlobalHotkeys,
    ToggleAutostart,
    ToggleDiscordRpc,
    ToggleDrmPolicy,
    SelectOutputDevice(Option<String>),
    RefreshOutputDevices,
    ClearArtworkCache,
    ToggleMiniPlayer,
    ShowMainFromMini,
    QuitApp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleWindow {
    pub start: usize,
    pub end: usize,
    pub top_spacer: f32,
    pub bottom_spacer: f32,
}

pub fn compute_visible_window(
    total_items: usize,
    row_height: f32,
    scroll_offset_y: f32,
    viewport_height: f32,
    overscan: usize,
) -> VisibleWindow {
    if total_items == 0 || row_height <= 0.0 {
        return VisibleWindow {
            start: 0,
            end: 0,
            top_spacer: 0.0,
            bottom_spacer: 0.0,
        };
    }
    let vp = viewport_height.max(row_height);
    let first_visible = (scroll_offset_y.max(0.0) / row_height).floor() as usize;
    let visible_count = (vp / row_height).ceil() as usize + 1;
    let start = first_visible.saturating_sub(overscan).min(total_items);
    let end = (first_visible + visible_count + overscan).min(total_items);
    let top_spacer = start as f32 * row_height;
    let bottom_spacer = (total_items.saturating_sub(end)) as f32 * row_height;
    VisibleWindow {
        start,
        end,
        top_spacer,
        bottom_spacer,
    }
}

fn main_window_settings() -> window::Settings {
    let icon = window::icon::from_rgba(sc_platform::generate_tray_rgba_icon(32), 32, 32).ok();
    window::Settings {
        size: Size::new(1260.0, 820.0),
        min_size: Some(Size::new(920.0, 620.0)),
        exit_on_close_request: false,
        icon,
        ..Default::default()
    }
}

fn mini_window_settings() -> window::Settings {
    let icon = window::icon::from_rgba(sc_platform::generate_tray_rgba_icon(32), 32, 32).ok();
    window::Settings {
        size: Size::new(380.0, 128.0),
        min_size: Some(Size::new(340.0, 118.0)),
        resizable: false,
        level: window::Level::AlwaysOnTop,
        exit_on_close_request: false,
        icon,
        ..Default::default()
    }
}

fn handle_keyboard_event(
    ev: iced::Event,
    status: event::Status,
    _window_id: window::Id,
) -> Option<Message> {
    if status != event::Status::Ignored {
        return None;
    }
    let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = ev else {
        return None;
    };
    let ctrl = modifiers.control();
    let alt = modifiers.alt();
    match key {
        keyboard::Key::Named(keyboard::key::Named::Space) if !ctrl && !alt => {
            Some(Message::TogglePlayPause)
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowRight) if ctrl && !alt => {
            Some(Message::NextPressed)
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowRight) if !alt => {
            Some(Message::SeekRelative(5.0))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowLeft) if ctrl && !alt => {
            Some(Message::PrevPressed)
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowLeft) if !alt => {
            Some(Message::SeekRelative(-5.0))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowUp) if ctrl && !alt => {
            Some(Message::VolumeStep(0.05))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowDown) if ctrl && !alt => {
            Some(Message::VolumeStep(-0.05))
        }
        keyboard::Key::Named(keyboard::key::Named::Escape) => Some(Message::CancelSlotEdit),
        keyboard::Key::Character(ref c)
            if ctrl && !alt && (c.eq_ignore_ascii_case("f") || c.eq_ignore_ascii_case("k")) =>
        {
            Some(Message::SelectNav(ActiveNav::Search))
        }
        keyboard::Key::Character(ref c) if !ctrl && !alt && c.eq_ignore_ascii_case("m") => {
            Some(Message::ToggleMute)
        }
        _ => None,
    }
}

fn platform_event_subscription() -> Subscription<Message> {
    Subscription::run(|| {
        stream::unfold(crate::take_platform_events(), |rx_opt| async move {
            let mut rx = rx_opt?;
            let ev = rx.recv().await?;
            Some((Message::Platform(ev), Some(rx)))
        })
    })
}

pub struct App {
    settings: AppSettings,
    storage: Option<Arc<Mutex<AppStorage>>>,
    platform: Option<PlatformHandle>,
    rt_handle: Option<tokio::runtime::Handle>,
    http: reqwest::Client,
    engine: Option<AudioEngine>,
    main_window: Option<window::Id>,
    mini_window: Option<window::Id>,

    // Auth & Library
    me: Option<UserProfile>,
    playlists: Vec<Playlist>,
    likes: Vec<Track>,
    feed: Vec<Track>,
    search_query: String,
    search_results: Vec<Track>,
    url_input: String,
    resolved_tracks: Vec<Track>,
    resolved_title: String,
    resolved_url: Option<String>,
    loaded_playlists: std::collections::HashMap<u64, Playlist>,
    output_devices: Vec<String>,
    artwork_disk_mb: f64,
    artwork_disk_entries: usize,

    // Navigation & UI state
    active_nav: ActiveNav,
    show_queue: bool,
    queue_tab: QueueTab,
    queue_search: String,
    editing_slot: Option<usize>,
    slot_edit_value: String,
    main_scroll_y: f32,
    main_viewport_h: f32,
    queue_scroll_y: f32,
    queue_viewport_h: f32,
    status_line: String,
    loading: bool,

    // Playback & Queue
    queue: TrueShuffleQueue,
    current_track: Option<Track>,
    current_waveform: Vec<f32>,
    playback_generation: u64,
    standby_track_id: Option<u64>,
    standby_loading: bool,
    crossfade_triggered_for_gen: Option<u64>,
    seek_base_secs: f64,
    engine_pos_at_seek: f64,
    muted: bool,
    last_persisted_secs: u64,
    last_smtc_push: Option<(Option<u64>, bool, u64)>,
    artwork_cache: ArtworkMemoryCache,

    // Phase 5 Power-Features
    xfade_preset_name: String,
    eq_preset_name: String,
    sleep_timer_choice: SleepTimerChoice,
    sleep_deadline: Option<Instant>,
    last_live_sync: Instant,
    live_sync_pending: usize,
    dj_expand_in_flight: bool,
    stats_summary: ListeningSummary,
    stats_top_tracks: Vec<TopTrackStat>,
    current_auto_level: Option<AutoLevelStats>,
    last_dj_status: Option<String>,

    // Phase 6 Updates
    update_info: Option<ReleaseInfo>,
    update_status: String,
    update_checking: bool,
}

fn bezier_drag_msg(handle_idx: usize, x: f32, y: f32) -> Message {
    Message::BezierHandleDragged { handle_idx, x, y }
}

impl App {
    pub fn boot() -> (Self, Task<Message>) {
        let storage = AppStorage::open_default()
            .ok()
            .map(|s| Arc::new(Mutex::new(s)));
        let mut settings = storage
            .as_ref()
            .and_then(|st| st.lock().ok()?.db.load_settings().ok())
            .unwrap_or_default();
        settings.autostart_enabled = sc_platform::is_autostart_enabled();

        let (art_bytes, art_entries) = storage
            .as_ref()
            .and_then(|st| {
                let g = st.lock().ok()?;
                Some((
                    g.artwork.total_bytes(&g.db).unwrap_or(0),
                    g.artwork.entry_count(&g.db).unwrap_or(0),
                ))
            })
            .unwrap_or((0, 0));

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();

        let (main_id, open_main_task) = window::open(main_window_settings());
        let output_devices = sc_audio::list_output_devices();

        let app = Self {
            settings,
            storage,
            platform: crate::take_platform_handle(),
            rt_handle: None,
            http,
            engine: None,
            main_window: Some(main_id),
            mini_window: None,
            me: None,
            playlists: Vec::new(),
            likes: Vec::new(),
            feed: Vec::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            url_input: String::new(),
            resolved_tracks: Vec::new(),
            resolved_title: "Paste a SoundCloud URL".to_string(),
            resolved_url: None,
            loaded_playlists: std::collections::HashMap::new(),
            output_devices,
            artwork_disk_mb: art_bytes as f64 / (1024.0 * 1024.0),
            artwork_disk_entries: art_entries,
            active_nav: ActiveNav::Likes,
            show_queue: true,
            queue_tab: QueueTab::Queue,
            queue_search: String::new(),
            editing_slot: None,
            slot_edit_value: String::new(),
            main_scroll_y: 0.0,
            main_viewport_h: DEFAULT_VIEWPORT_HEIGHT,
            queue_scroll_y: 0.0,
            queue_viewport_h: DEFAULT_VIEWPORT_HEIGHT,
            status_line: "Initializing audio & SoundCloud session...".to_string(),
            loading: true,
            queue: TrueShuffleQueue::new(true),
            current_track: None,
            current_waveform: default_waveform(),
            playback_generation: 0,
            standby_track_id: None,
            standby_loading: false,
            crossfade_triggered_for_gen: None,
            seek_base_secs: 0.0,
            engine_pos_at_seek: 0.0,
            muted: false,
            last_persisted_secs: 0,
            last_smtc_push: None,
            artwork_cache: ArtworkMemoryCache::default(),
            xfade_preset_name: String::new(),
            eq_preset_name: String::new(),
            sleep_timer_choice: SleepTimerChoice::Off,
            sleep_deadline: None,
            last_live_sync: Instant::now(),
            live_sync_pending: 0,
            dj_expand_in_flight: false,
            stats_summary: ListeningSummary::default(),
            stats_top_tracks: Vec::new(),
            current_auto_level: None,
            last_dj_status: None,
            update_info: None,
            update_status: format!("Running v{APP_VERSION}"),
            update_checking: false,
        };

        let init_rt =
            Task::perform(async { tokio::runtime::Handle::current() }, Message::RuntimeReady);
        let load_initial =
            Task::perform(fetch_initial_data(), |(me, playlists, likes, feed, error)| {
                Message::InitialDataLoaded {
                    me,
                    playlists,
                    likes,
                    feed,
                    error,
                }
            });

        (
            app,
            Task::batch([
                open_main_task.map(Message::MainWindowOpened),
                init_rt,
                load_initial,
            ]),
        )
    }

    pub fn title(&self, window_id: window::Id) -> String {
        if Some(window_id) == self.mini_window {
            return "True Shuffle Mini".to_string();
        }
        if let Some(track) = &self.current_track {
            format!(
                "{} — {} · SoundCloud True Shuffle Desktop",
                track.title,
                track.artist_name()
            )
        } else {
            "SoundCloud True Shuffle Desktop".to_string()
        }
    }

    pub fn theme(&self, _window_id: window::Id) -> Theme {
        theme::build_theme(self.settings.theme)
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let is_playing = self
            .engine
            .as_ref()
            .is_some_and(|e| e.telemetry().playing);
        let tick_ms = if self.main_window.is_some() || self.mini_window.is_some() || is_playing {
            250
        } else {
            1000
        };
        Subscription::batch([
            time::every(Duration::from_millis(tick_ms)).map(|_| Message::Tick),
            window::close_requests().map(Message::WindowCloseRequested),
            event::listen_with(handle_keyboard_event),
            platform_event_subscription(),
        ])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::MainWindowOpened(id) => {
                self.main_window = Some(id);
                Task::none()
            }
            Message::MiniWindowOpened(id) => {
                self.mini_window = Some(id);
                Task::none()
            }
            Message::WindowCloseRequested(id) => {
                if Some(id) == self.main_window {
                    if self.settings.tray_on_close {
                        self.main_window = None;
                        return window::close(id);
                    }
                    return self.shutdown_and_exit();
                }
                if Some(id) == self.mini_window {
                    self.mini_window = None;
                    return window::close(id);
                }
                Task::none()
            }
            Message::Platform(ev) => self.handle_platform_event(ev),
            Message::RuntimeReady(handle) => {
                self.rt_handle = Some(handle.clone());
                match AudioEngine::start(
                    handle,
                    self.http.clone(),
                    self.settings.volume,
                    self.muted,
                    self.settings.preferred_output_device.clone(),
                ) {
                    Ok(engine) => {
                        let _ = engine.set_eq(&self.settings.eq);
                        self.status_line = format!("Audio ready ({})", engine.device_name());
                        self.engine = Some(engine);
                    }
                    Err(err) => {
                        self.status_line = format!("Audio init error: {err}");
                    }
                }
                if self.settings.update_check_enabled
                    && now_unix().saturating_sub(self.settings.last_update_check_unix)
                        >= UPDATE_CHECK_INTERVAL_SECS
                {
                    return self.start_update_check(false);
                }
                Task::none()
            }
            Message::Tick => self.handle_tick(),
            Message::SignInPressed => {
                self.status_line = "Opening SoundCloud sign-in window...".to_string();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(|| {
                            let store = KeyringCredentialStore::default();
                            let launcher = WindowsWebViewHelperLauncher::new(store);
                            launcher.sign_in(300).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())??;
                        let store = KeyringCredentialStore::default();
                        let mut client = ScClient::new(store).map_err(|e| e.to_string())?;
                        let me = client.get_me().await.map_err(|e| e.to_string())?;
                        Ok(Some(me))
                    },
                    Message::SignInFinished,
                )
            }
            Message::SignInFinished(res) => match res {
                Ok(Some(me)) => {
                    self.status_line = format!("Signed in as {}", me.username);
                    self.me = Some(me);
                    self.loading = true;
                    Task::perform(fetch_initial_data(), |(me, playlists, likes, feed, error)| {
                        Message::InitialDataLoaded {
                            me,
                            playlists,
                            likes,
                            feed,
                            error,
                        }
                    })
                }
                Ok(None) => Task::none(),
                Err(err) => {
                    self.status_line = format!("Sign-in failed: {err}");
                    Task::none()
                }
            },
            Message::SignOutPressed => {
                let _ = sc_auth::CredentialStore::clear(&KeyringCredentialStore::default());
                self.me = None;
                self.likes.clear();
                self.playlists.clear();
                self.feed.clear();
                self.status_line =
                    "Signed out (credentials removed from Credential Manager)".to_string();
                Task::none()
            }
            Message::OpenActionWindow(url, title) => {
                self.status_line = "Opening SoundCloud window...".to_string();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let store = KeyringCredentialStore::default();
                            let launcher = WindowsWebViewHelperLauncher::new(store);
                            launcher
                                .open_user_action(&url, &title, 300)
                                .map(|_| "SoundCloud action window closed".to_string())
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    Message::ActionWindowFinished,
                )
            }
            Message::ActionWindowFinished(res) => {
                match res {
                    Ok(msg) => self.status_line = msg,
                    Err(err) => self.status_line = format!("Action window: {err}"),
                }
                Task::none()
            }
            Message::InitialDataLoaded {
                me,
                playlists,
                likes,
                feed,
                error,
            } => {
                self.loading = false;
                if let Some(err) = error {
                    self.status_line = err;
                } else if let Some(ref user) = me {
                    self.status_line = format!(
                        "Loaded {} likes, {} playlists ({})",
                        likes.len(),
                        playlists.len(),
                        user.username
                    );
                } else {
                    self.status_line =
                        "Not signed in — click Sign In or use Search / Paste URL".to_string();
                }
                self.me = me;
                self.playlists = playlists;
                self.likes = likes;
                self.feed = feed;
                self.queue_visible_artwork_fetches()
            }
            Message::SelectNav(nav) => {
                self.active_nav = nav.clone();
                self.main_scroll_y = 0.0;
                if nav == ActiveNav::Settings {
                    self.refresh_storage_stats();
                    return Task::none();
                }
                if nav == ActiveNav::Stats {
                    self.refresh_listening_stats();
                    return Task::none();
                }
                if nav == ActiveNav::Studio {
                    self.refresh_current_auto_level();
                    return Task::none();
                }
                if let ActiveNav::Playlist(pid) = nav
                    && !self.loaded_playlists.contains_key(&pid)
                {
                    let secret = self
                        .playlists
                        .iter()
                        .find(|p| p.id == pid)
                        .and_then(|p| p.secret_token.clone());
                    self.loading = true;
                    return Task::perform(
                        async move {
                            let mut client = ScClient::new(KeyringCredentialStore::default())
                                .map_err(|e| e.to_string())?;
                            client
                                .fetch_playlist_full(pid, secret.as_deref())
                                .await
                                .map_err(|e| e.to_string())
                        },
                        |res| match res {
                            Ok(playlist) => Message::PlaylistLoaded {
                                playlist,
                                merge: false,
                            },
                            Err(err) => Message::ApiError(err),
                        },
                    );
                }
                self.queue_visible_artwork_fetches()
            }
            Message::RefreshActiveSource => match self.active_nav.clone() {
                ActiveNav::Playlist(pid) => {
                    let secret = self
                        .playlists
                        .iter()
                        .find(|p| p.id == pid)
                        .and_then(|p| p.secret_token.clone());
                    self.loading = true;
                    Task::perform(
                        async move {
                            let mut client = ScClient::new(KeyringCredentialStore::default())
                                .map_err(|e| e.to_string())?;
                            client
                                .fetch_playlist_full(pid, secret.as_deref())
                                .await
                                .map_err(|e| e.to_string())
                        },
                        |res| match res {
                            Ok(playlist) => Message::PlaylistLoaded {
                                playlist,
                                merge: false,
                            },
                            Err(err) => Message::ApiError(err),
                        },
                    )
                }
                _ => {
                    self.loading = true;
                    Task::perform(fetch_initial_data(), |(me, playlists, likes, feed, error)| {
                        Message::InitialDataLoaded {
                            me,
                            playlists,
                            likes,
                            feed,
                            error,
                        }
                    })
                }
            },
            Message::PlaylistLoaded { playlist, merge } => {
                self.loading = false;
                let pid = playlist.id;
                let title = playlist.title.clone();
                let tracks = playlist.tracks.clone();
                self.loaded_playlists.insert(pid, playlist);
                if merge {
                    let added =
                        self.queue
                            .merge_source(SourceId::Playlist(pid), title.clone(), tracks);
                    self.status_line = format!("Merged '{title}' (+{added} new tracks)");
                    self.persist_queue();
                } else {
                    self.status_line =
                        format!("Loaded playlist '{title}' ({} tracks)", tracks.len());
                }
                self.queue_visible_artwork_fetches()
            }
            Message::MergePlaylistPressed(pid) => {
                if let Some(pl) = self.loaded_playlists.get(&pid) {
                    let added = self.queue.merge_source(
                        SourceId::Playlist(pid),
                        pl.title.clone(),
                        pl.tracks.clone(),
                    );
                    self.status_line = format!("Merged '{}' (+{added} new tracks)", pl.title);
                    self.persist_queue();
                    return Task::none();
                }
                let secret = self
                    .playlists
                    .iter()
                    .find(|p| p.id == pid)
                    .and_then(|p| p.secret_token.clone());
                Task::perform(
                    async move {
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .fetch_playlist_full(pid, secret.as_deref())
                            .await
                            .map_err(|e| e.to_string())
                    },
                    |res| match res {
                        Ok(playlist) => Message::PlaylistLoaded {
                            playlist,
                            merge: true,
                        },
                        Err(err) => Message::ApiError(err),
                    },
                )
            }
            Message::SearchInputChanged(val) => {
                self.search_query = val;
                Task::none()
            }
            Message::SearchSubmitted => {
                let q = self.search_query.trim().to_string();
                if q.is_empty() {
                    return Task::none();
                }
                self.active_nav = ActiveNav::Search;
                self.loading = true;
                Task::perform(
                    async move {
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .search_tracks(&q, 50)
                            .await
                            .map(|p| p.items)
                            .map_err(|e| e.to_string())
                    },
                    Message::SearchFinished,
                )
            }
            Message::SearchFinished(res) => {
                self.loading = false;
                match res {
                    Ok(items) => {
                        self.status_line = format!("Found {} tracks", items.len());
                        self.search_results = items;
                        self.main_scroll_y = 0.0;
                        return self.queue_visible_artwork_fetches();
                    }
                    Err(err) => self.status_line = format!("Search error: {err}"),
                }
                Task::none()
            }
            Message::UrlInputChanged(val) => {
                self.url_input = val;
                Task::none()
            }
            Message::UrlSubmitted => {
                let raw = self.url_input.trim().to_string();
                if raw.is_empty() {
                    return Task::none();
                }
                self.active_nav = ActiveNav::PasteUrl;
                self.loading = true;
                Task::perform(
                    async move {
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client.resolve_url(&raw).await.map_err(|e| e.to_string())
                    },
                    Message::UrlResolved,
                )
            }
            Message::UrlResolved(res) => {
                self.loading = false;
                match res {
                    Ok(ResolvedResource::Track(t)) => {
                        self.resolved_title = t.title.clone();
                        self.resolved_url = Some(t.permalink_url.clone());
                        self.resolved_tracks = vec![t];
                        self.status_line = "Resolved track".to_string();
                    }
                    Ok(ResolvedResource::Playlist(p)) | Ok(ResolvedResource::SystemPlaylist(p)) => {
                        self.resolved_title = p.title.clone();
                        self.resolved_url = Some(p.permalink_url.clone());
                        self.resolved_tracks = p.tracks;
                        self.status_line = format!(
                            "Resolved '{}' ({} tracks)",
                            self.resolved_title,
                            self.resolved_tracks.len()
                        );
                    }
                    Ok(ResolvedResource::User(u)) => {
                        self.status_line = format!(
                            "Resolved user '{}' — paste a track or playlist URL",
                            u.username
                        );
                    }
                    Err(err) => self.status_line = format!("Resolve error: {err}"),
                }
                self.queue_visible_artwork_fetches()
            }
            Message::ApiError(err) => {
                self.loading = false;
                self.status_line = format!("API error: {err}");
                Task::none()
            }
            Message::PlayFromActiveSource(start_id, force_shuffle) => {
                let (source_id, label, tracks) = self.current_source_snapshot();
                if tracks.is_empty() {
                    self.status_line = "Nothing to play in this view".to_string();
                    return Task::none();
                }
                if force_shuffle {
                    self.queue.set_shuffle_enabled(true);
                }
                self.queue
                    .replace_source(source_id, label, tracks, start_id);
                if self.settings.true_dj_enabled {
                    let moved = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                    if moved > 0 {
                        self.last_dj_status = Some(format!(
                            "Auto-optimized {moved} slots ({})",
                            self.settings.dj_archetype.label()
                        ));
                    }
                }
                self.persist_queue();
                if let Some(track) = self.queue.current_track().cloned() {
                    return self.start_playing_track(track);
                }
                Task::none()
            }
            Message::MergeActiveSource => {
                let (source_id, label, tracks) = self.current_source_snapshot();
                if tracks.is_empty() {
                    return Task::none();
                }
                let added = self.queue.merge_source(source_id, label.clone(), tracks);
                if self.settings.true_dj_enabled {
                    let _ = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                }
                self.status_line = format!("Merged '{label}' (+{added} tracks)");
                self.persist_queue();
                self.maybe_preload_standby()
            }
            Message::PlayTrackInQueue(idx) => {
                if let Some(track) = self.queue.jump_to(idx).cloned() {
                    self.persist_queue();
                    return self.start_playing_track(track);
                }
                Task::none()
            }
            Message::PlayNextTrack(track) => {
                let title = track.title.clone();
                if self.queue.play_next(track) {
                    self.status_line = format!("Queued next: {title}");
                    self.persist_queue();
                    return self.maybe_preload_standby();
                }
                Task::none()
            }
            Message::TogglePlayPause => {
                if let Some(engine) = &self.engine {
                    if engine.telemetry().playing {
                        let _ = engine.pause();
                        self.status_line = "Paused".to_string();
                    } else if self.current_track.is_some() {
                        let _ = engine.resume();
                        self.status_line = "Playing".to_string();
                    } else if let Some(track) = self.queue.current_track().cloned() {
                        return self.start_playing_track(track);
                    }
                    self.push_platform_now_playing(true);
                }
                Task::none()
            }
            Message::PrevPressed => {
                if let Some(track) = self.queue.go_prev().cloned() {
                    self.persist_queue();
                    return self.start_playing_track(track);
                }
                Task::none()
            }
            Message::NextPressed => {
                let drm_policy = self.settings.drm_policy;
                let Some(next) = self.queue.advance_next(drm_policy).cloned() else {
                    return Task::none();
                };
                self.persist_queue();
                if self.standby_track_id == Some(next.id)
                    && let Some(engine) = self.engine.as_mut()
                {
                    let _ = engine.preempt_to_standby();
                    let new_pos = engine.telemetry().active_position_secs;
                    self.on_track_became_active(next, new_pos)
                } else {
                    self.start_playing_track(next)
                }
            }
            Message::SeekFraction(frac) => {
                let Some(track) = &self.current_track else {
                    return Task::none();
                };
                let dur_secs = track.duration as f64 / 1000.0;
                if dur_secs <= 0.0 {
                    return Task::none();
                }
                let target_secs = (frac.clamp(0.0, 1.0) as f64) * dur_secs;
                if let Some(engine) = &self.engine {
                    let _ = engine.seek(target_secs);
                    self.seek_base_secs = target_secs;
                    self.engine_pos_at_seek = engine.telemetry().active_position_secs;
                    self.push_platform_now_playing(true);
                }
                Task::none()
            }
            Message::StreamResolved {
                track,
                stream,
                for_standby,
                generation,
            } => {
                if for_standby {
                    self.standby_loading = false;
                    if generation != self.playback_generation {
                        return Task::none();
                    }
                    let al_stats = self.load_auto_level_for(track.id);
                    if let Some(engine) = self.engine.as_mut() {
                        if let Err(err) = engine.preload_standby(
                            track.id,
                            AudioSource::Resolved(stream),
                            al_stats.as_ref(),
                        ) {
                            self.status_line = format!("Standby error: {err}");
                        } else {
                            self.standby_track_id = Some(track.id);
                        }
                    }
                    return Task::none();
                }

                if generation != self.playback_generation {
                    return Task::none();
                }
                let al_stats = self.load_auto_level_for(track.id);
                self.current_auto_level = al_stats;
                if let Some(engine) = self.engine.as_mut() {
                    if let Err(err) = engine.load_active(
                        track.id,
                        AudioSource::Resolved(stream),
                        al_stats.as_ref(),
                    ) {
                        self.status_line = format!("Playback error: {err}");
                    } else {
                        self.status_line =
                            format!("Playing: {} — {}", track.artist_name(), track.title);
                        self.seek_base_secs = 0.0;
                        self.engine_pos_at_seek = 0.0;
                        self.push_platform_now_playing(true);
                    }
                }
                self.maybe_preload_standby()
            }
            Message::WaveformLoaded { track_id, bars } => {
                if self.current_track.as_ref().is_some_and(|t| t.id == track_id) {
                    self.current_waveform = bars;
                }
                Task::none()
            }
            Message::ArtworkLoaded { url, bytes } => {
                self.artwork_cache.mark_finished(&url, bytes);
                Task::none()
            }
            Message::VolumeChanged(v) => {
                self.settings.volume = v.clamp(0.0, 1.0);
                if let Some(engine) = &self.engine {
                    let _ = engine.set_volume(self.settings.volume);
                }
                self.persist_settings();
                Task::none()
            }
            Message::ToggleMute => {
                self.muted = !self.muted;
                if let Some(engine) = &self.engine {
                    let _ = engine.set_muted(self.muted);
                }
                Task::none()
            }
            Message::ToggleCrossfade => {
                self.settings.crossfade_enabled = !self.settings.crossfade_enabled;
                self.persist_settings();
                Task::none()
            }
            Message::CycleCrossfadeCurve => {
                self.settings.crossfade_curve = match self.settings.crossfade_curve {
                    CrossfadeCurve::Smooth => CrossfadeCurve::Clean,
                    CrossfadeCurve::Clean => CrossfadeCurve::Dj,
                    CrossfadeCurve::Dj | CrossfadeCurve::CustomBezier { .. } => {
                        CrossfadeCurve::Smooth
                    }
                };
                self.persist_settings();
                Task::none()
            }
            Message::CycleEqPreset => {
                let presets = builtin_eq_presets();
                let cur_idx = presets
                    .iter()
                    .position(|p| p.name == self.settings.eq.preset_name)
                    .unwrap_or(0);
                let next = &presets[(cur_idx + 1) % presets.len()];
                self.settings.eq = EqSettings {
                    enabled: next.name != "Flat",
                    bands_db: next.bands_db,
                    preset_name: next.name.clone(),
                };
                if let Some(engine) = &self.engine {
                    let _ = engine.set_eq(&self.settings.eq);
                }
                self.persist_settings();
                Task::none()
            }
            Message::CrossfadeDurationChanged(secs) => {
                self.settings.crossfade_duration_secs = secs.clamp(1.0, 15.0);
                self.persist_settings();
                Task::none()
            }
            Message::SelectCrossfadeCurve(curve) => {
                self.settings.crossfade_curve = curve;
                self.persist_settings();
                Task::none()
            }
            Message::ToggleBezierLinked => {
                let mut h = handles_for_curve(&self.settings.crossfade_curve);
                h.linked = !h.linked;
                self.settings.crossfade_curve = CrossfadeCurve::CustomBezier {
                    linked: h.linked,
                    out_p1: h.out_p1,
                    out_p2: h.out_p2,
                    in_p1: h.in_p1,
                    in_p2: h.in_p2,
                };
                self.persist_settings();
                Task::none()
            }
            Message::BezierHandleDragged { handle_idx, x, y } => {
                let mut h = handles_for_curve(&self.settings.crossfade_curve);
                let pt = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
                match handle_idx {
                    0 => {
                        h.in_p1 = pt;
                        if h.linked {
                            h.out_p1 = pt;
                        }
                    }
                    1 => {
                        h.in_p2 = pt;
                        if h.linked {
                            h.out_p2 = pt;
                        }
                    }
                    2 => h.out_p1 = pt,
                    3 => h.out_p2 = pt,
                    _ => {}
                }
                self.settings.crossfade_curve = CrossfadeCurve::CustomBezier {
                    linked: h.linked,
                    out_p1: h.out_p1,
                    out_p2: h.out_p2,
                    in_p1: h.in_p1,
                    in_p2: h.in_p2,
                };
                self.persist_settings();
                Task::none()
            }
            Message::CrossfadePresetNameChanged(val) => {
                self.xfade_preset_name = val;
                Task::none()
            }
            Message::SaveCrossfadePreset => {
                let name = self.xfade_preset_name.trim().to_string();
                if name.is_empty() {
                    self.status_line = "Enter a crossfade preset name first".to_string();
                    return Task::none();
                }
                if let Some(existing) = self
                    .settings
                    .custom_crossfade_presets
                    .iter_mut()
                    .find(|p| p.name.eq_ignore_ascii_case(&name))
                {
                    existing.curve = self.settings.crossfade_curve.clone();
                } else if self.settings.custom_crossfade_presets.len() >= MAX_CUSTOM_PRESETS {
                    self.status_line =
                        format!("Crossfade preset limit reached ({MAX_CUSTOM_PRESETS} max)");
                    return Task::none();
                } else {
                    self.settings.custom_crossfade_presets.push(CrossfadePreset {
                        name: name.clone(),
                        curve: self.settings.crossfade_curve.clone(),
                    });
                }
                self.xfade_preset_name.clear();
                self.status_line = format!("Saved crossfade preset '{name}'");
                self.persist_settings();
                Task::none()
            }
            Message::DeleteCrossfadePreset(name) => {
                self.settings
                    .custom_crossfade_presets
                    .retain(|p| p.name != name);
                self.status_line = format!("Deleted crossfade preset '{name}'");
                self.persist_settings();
                Task::none()
            }
            Message::ToggleEqEnabled => {
                self.settings.eq.enabled = !self.settings.eq.enabled;
                if let Some(engine) = &self.engine {
                    let _ = engine.set_eq(&self.settings.eq);
                }
                self.persist_settings();
                Task::none()
            }
            Message::EqBandChanged(band_idx, db) => {
                if band_idx < 5 {
                    self.settings.eq.bands_db[band_idx] = db.clamp(-12.0, 12.0);
                    self.settings.eq.enabled = true;
                    self.settings.eq.preset_name = "Custom".to_string();
                    if let Some(engine) = &self.engine {
                        let _ = engine.set_eq(&self.settings.eq);
                    }
                    self.persist_settings();
                }
                Task::none()
            }
            Message::ApplyEqPreset(preset) => {
                self.settings.eq = EqSettings {
                    enabled: preset.name != "Flat",
                    bands_db: preset.bands_db,
                    preset_name: preset.name.clone(),
                };
                if let Some(engine) = &self.engine {
                    let _ = engine.set_eq(&self.settings.eq);
                }
                self.status_line = format!("EQ preset: {}", preset.name);
                self.persist_settings();
                Task::none()
            }
            Message::EqPresetNameChanged(val) => {
                self.eq_preset_name = val;
                Task::none()
            }
            Message::SaveEqPreset => {
                let name = self.eq_preset_name.trim().to_string();
                if name.is_empty() {
                    self.status_line = "Enter an EQ preset name first".to_string();
                    return Task::none();
                }
                if let Some(existing) = self
                    .settings
                    .custom_eq_presets
                    .iter_mut()
                    .find(|p| p.name.eq_ignore_ascii_case(&name))
                {
                    existing.bands_db = self.settings.eq.bands_db;
                } else if self.settings.custom_eq_presets.len() >= MAX_CUSTOM_PRESETS {
                    self.status_line =
                        format!("EQ preset limit reached ({MAX_CUSTOM_PRESETS} max)");
                    return Task::none();
                } else {
                    self.settings.custom_eq_presets.push(SavedEqPreset {
                        name: name.clone(),
                        bands_db: self.settings.eq.bands_db,
                    });
                }
                self.settings.eq.preset_name = name.clone();
                self.eq_preset_name.clear();
                self.status_line = format!("Saved EQ preset '{name}'");
                self.persist_settings();
                Task::none()
            }
            Message::DeleteEqPreset(name) => {
                self.settings.custom_eq_presets.retain(|p| p.name != name);
                self.status_line = format!("Deleted EQ preset '{name}'");
                self.persist_settings();
                Task::none()
            }
            Message::ToggleAutoLevel => {
                self.settings.auto_level_enabled = !self.settings.auto_level_enabled;
                self.status_line = if self.settings.auto_level_enabled {
                    "Auto-Level enabled (applies to next/preloaded tracks)".to_string()
                } else {
                    "Auto-Level disabled".to_string()
                };
                self.persist_settings();
                Task::none()
            }
            Message::SetSleepTimer(choice) => {
                self.sleep_timer_choice = choice;
                self.sleep_deadline = match choice {
                    SleepTimerChoice::Off | SleepTimerChoice::EndOfTrack => None,
                    SleepTimerChoice::Minutes(mins) => {
                        Some(Instant::now() + Duration::from_secs(mins * 60))
                    }
                };
                self.status_line = match choice {
                    SleepTimerChoice::Off => "Sleep timer off".to_string(),
                    SleepTimerChoice::Minutes(m) => format!("Sleep timer set for {m}m"),
                    SleepTimerChoice::EndOfTrack => {
                        "Sleep timer: pause at end of track".to_string()
                    }
                };
                Task::none()
            }
            Message::ToggleTrueDj => {
                self.settings.true_dj_enabled = !self.settings.true_dj_enabled;
                self.persist_settings();
                if self.settings.true_dj_enabled {
                    let moved = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                    self.standby_track_id = None;
                    let msg = format!(
                        "True DJ ON ({}, reordered {moved} slots)",
                        self.settings.dj_archetype.label()
                    );
                    self.last_dj_status = Some(msg.clone());
                    self.status_line = msg;
                    self.persist_queue();
                    return self.maybe_preload_standby();
                }
                self.last_dj_status = Some("True DJ OFF".to_string());
                self.status_line = "Silent True DJ disabled".to_string();
                Task::none()
            }
            Message::SelectDjArchetype(arch) => {
                self.settings.dj_archetype = arch;
                self.persist_settings();
                if self.settings.true_dj_enabled {
                    let moved = self.queue.optimize_upcoming_for_dj(arch);
                    self.standby_track_id = None;
                    let msg = format!("DJ Archetype: {} (reordered {moved})", arch.label());
                    self.last_dj_status = Some(msg.clone());
                    self.status_line = msg;
                    self.persist_queue();
                    return self.maybe_preload_standby();
                }
                self.last_dj_status = Some(format!("Selected DJ archetype: {}", arch.label()));
                Task::none()
            }
            Message::OptimizeQueueDjNow => {
                let moved = self
                    .queue
                    .optimize_upcoming_for_dj(self.settings.dj_archetype);
                self.standby_track_id = None;
                let msg = format!(
                    "Optimized queue ({}, moved {moved} slots)",
                    self.settings.dj_archetype.label()
                );
                self.last_dj_status = Some(msg.clone());
                self.status_line = msg;
                self.persist_queue();
                self.maybe_preload_standby()
            }
            Message::DjExpandRelated => {
                if self.dj_expand_in_flight {
                    return Task::none();
                }
                let seed_id = self
                    .current_track
                    .as_ref()
                    .or_else(|| self.queue.track_at(0))
                    .map(|t| t.id);
                let Some(seed) = seed_id else {
                    self.status_line = "Play or queue a track first to expand with related".to_string();
                    return Task::none();
                };
                self.dj_expand_in_flight = true;
                self.status_line = "Fetching related tracks for DJ Expand...".to_string();
                Task::perform(
                    async move {
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .fetch_related_tracks(seed, 15)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    Message::DjExpandFinished,
                )
            }
            Message::DjExpandFinished(res) => {
                self.dj_expand_in_flight = false;
                match res {
                    Ok(tracks) => {
                        let added = self.queue.merge_source(
                            SourceId::Search("DJ Related".to_string()),
                            "DJ Related".to_string(),
                            tracks,
                        );
                        let moved = if self.settings.true_dj_enabled {
                            self.queue
                                .optimize_upcoming_for_dj(self.settings.dj_archetype)
                        } else {
                            0
                        };
                        let msg = if moved > 0 {
                            format!("DJ Expand: +{added} tracks, optimized {moved} slots")
                        } else {
                            format!("DJ Expand: +{added} related tracks")
                        };
                        self.last_dj_status = Some(msg.clone());
                        self.status_line = msg;
                        self.persist_queue();
                        return self.maybe_preload_standby();
                    }
                    Err(err) => {
                        self.last_dj_status = Some(format!("DJ Expand error: {err}"));
                        self.status_line = format!("DJ Expand error: {err}");
                    }
                }
                Task::none()
            }
            Message::ToggleLiveSync => {
                self.settings.live_sync_enabled = !self.settings.live_sync_enabled;
                self.persist_settings();
                self.status_line = if self.settings.live_sync_enabled {
                    "Background Live-Sync enabled (every 5 min)".to_string()
                } else {
                    "Background Live-Sync disabled".to_string()
                };
                Task::none()
            }
            Message::SyncQueueNow => self.trigger_live_sync(true),
            Message::LiveSyncFinished { source, result } => {
                self.live_sync_pending = self.live_sync_pending.saturating_sub(1);
                match result {
                    Ok(tracks) => {
                        let diff = self.queue.sync_source(&source, tracks);
                        if self.settings.true_dj_enabled && (diff.added > 0 || diff.removed > 0) {
                            let _ = self
                                .queue
                                .optimize_upcoming_for_dj(self.settings.dj_archetype);
                        }
                        if diff.added > 0 || diff.removed > 0 || diff.updated > 0 {
                            self.standby_track_id = None;
                            self.persist_queue();
                        }
                        self.status_line = format!(
                            "Synced {}: +{} -{} ~{}",
                            source.label(),
                            diff.added,
                            diff.removed,
                            diff.updated
                        );
                        return self.maybe_preload_standby();
                    }
                    Err(err) => {
                        self.status_line = format!("Sync {} error: {err}", source.label());
                    }
                }
                Task::none()
            }
            Message::RefreshStats => {
                self.refresh_listening_stats();
                Task::none()
            }
            Message::PlayStatTrack {
                track_id,
                play_next,
            } => {
                if let Some(track) = self.find_known_track(track_id) {
                    if play_next {
                        return self.update(Message::PlayNextTrack(track));
                    }
                    let _ = self.queue.play_next(track.clone());
                    if let Some(next) = self.queue.advance_next(self.settings.drm_policy).cloned() {
                        self.persist_queue();
                        return self.start_playing_track(next);
                    }
                    return self.start_playing_track(track);
                }
                self.status_line = format!("Loading track #{track_id}...");
                Task::perform(
                    async move {
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        let mut batch = client
                            .fetch_tracks_batch(&[track_id])
                            .await
                            .map_err(|e| e.to_string())?;
                        batch
                            .pop()
                            .ok_or_else(|| format!("Track #{track_id} unavailable"))
                    },
                    move |res| match res {
                        Ok(track) => Message::StatTrackResolved { track, play_next },
                        Err(err) => Message::ApiError(err),
                    },
                )
            }
            Message::StatTrackResolved { track, play_next } => {
                if play_next {
                    self.update(Message::PlayNextTrack(track))
                } else {
                    let _ = self.queue.play_next(track.clone());
                    if let Some(next) = self.queue.advance_next(self.settings.drm_policy).cloned() {
                        self.persist_queue();
                        self.start_playing_track(next)
                    } else {
                        self.start_playing_track(track)
                    }
                }
            }
            Message::ToggleQueuePanel => {
                self.show_queue = !self.show_queue;
                Task::none()
            }
            Message::SetQueueTab(tab) => {
                self.queue_tab = tab;
                Task::none()
            }
            Message::ToggleShuffle => {
                let next = !self.queue.shuffle_enabled();
                self.queue.set_shuffle_enabled(next);
                if next {
                    self.queue.reshuffle();
                }
                self.standby_track_id = None;
                self.persist_queue();
                self.maybe_preload_standby()
            }
            Message::ReshuffleQueue => {
                self.queue.reshuffle();
                self.standby_track_id = None;
                self.status_line = format!("Queue reshuffled (Round #{})", self.queue.round());
                self.persist_queue();
                self.maybe_preload_standby()
            }
            Message::QueueSearchChanged(val) => {
                self.queue_search = val;
                self.queue_scroll_y = 0.0;
                Task::none()
            }
            Message::RemoveMergedSource(src) => {
                let removed = self.queue.remove_source(&src);
                self.status_line = format!("Removed source (-{removed} tracks)");
                self.standby_track_id = None;
                self.persist_queue();
                self.maybe_preload_standby()
            }
            Message::StartSlotEdit(idx) => {
                self.editing_slot = Some(idx);
                self.slot_edit_value = (idx + 1).to_string();
                Task::none()
            }
            Message::SlotEditChanged(val) => {
                self.slot_edit_value = val;
                Task::none()
            }
            Message::CommitSlotEdit => {
                if let Some(from) = self.editing_slot.take()
                    && let Ok(one_based) = self.slot_edit_value.trim().parse::<usize>()
                    && !self.queue.is_empty()
                {
                    let to = one_based.saturating_sub(1).min(self.queue.len() - 1);
                    if self.queue.move_slot(from, to) {
                        self.status_line = format!("Moved track #{} -> #{}", from + 1, to + 1);
                        self.standby_track_id = None;
                        self.persist_queue();
                        return self.maybe_preload_standby();
                    }
                }
                Task::none()
            }
            Message::MoveQueueItem(from, to) => {
                if self.queue.move_slot(from, to) {
                    self.standby_track_id = None;
                    self.persist_queue();
                    return self.maybe_preload_standby();
                }
                Task::none()
            }
            Message::RemoveQueueItem(idx) => {
                self.queue.remove_at(idx);
                self.standby_track_id = None;
                self.persist_queue();
                self.maybe_preload_standby()
            }
            Message::MainListScrolled(vp) => {
                self.main_scroll_y = vp.absolute_offset().y;
                self.main_viewport_h = vp.bounds().height.max(120.0);
                self.queue_visible_artwork_fetches()
            }
            Message::QueueListScrolled(vp) => {
                self.queue_scroll_y = vp.absolute_offset().y;
                self.queue_viewport_h = vp.bounds().height.max(120.0);
                Task::none()
            }
            Message::ToggleTheme => {
                self.settings.theme = match self.settings.theme {
                    ThemeMode::TrueShuffleDark => ThemeMode::SoundCloudOrange,
                    ThemeMode::SoundCloudOrange => ThemeMode::TrueShuffleDark,
                };
                self.persist_settings();
                Task::none()
            }
            Message::ToggleTrayOnClose => {
                self.settings.tray_on_close = !self.settings.tray_on_close;
                self.persist_settings();
                Task::none()
            }
            Message::ToggleGlobalHotkeys => {
                self.settings.global_hotkeys_enabled = !self.settings.global_hotkeys_enabled;
                if let Some(p) = &self.platform {
                    p.set_hotkeys_enabled(self.settings.global_hotkeys_enabled);
                }
                self.persist_settings();
                Task::none()
            }
            Message::ToggleAutostart => {
                let next = !self.settings.autostart_enabled;
                match sc_platform::set_autostart(next) {
                    Ok(()) => {
                        self.settings.autostart_enabled = next;
                        self.status_line = if next {
                            "Enabled Start with Windows".to_string()
                        } else {
                            "Disabled Start with Windows".to_string()
                        };
                        self.persist_settings();
                    }
                    Err(err) => {
                        self.status_line = format!("Autostart error: {err}");
                    }
                }
                Task::none()
            }
            Message::ToggleDiscordRpc => {
                self.settings.discord_rpc_enabled = !self.settings.discord_rpc_enabled;
                if let Some(p) = &self.platform {
                    p.set_discord_enabled(self.settings.discord_rpc_enabled);
                }
                self.push_platform_now_playing(true);
                self.persist_settings();
                Task::none()
            }
            Message::ToggleDrmPolicy => {
                self.settings.drm_policy = match self.settings.drm_policy {
                    DrmPolicy::SkipInShuffle => DrmPolicy::PlayPreview,
                    DrmPolicy::PlayPreview => DrmPolicy::SkipInShuffle,
                };
                self.persist_settings();
                Task::none()
            }
            Message::SelectOutputDevice(dev) => {
                self.settings.preferred_output_device = dev.clone();
                self.persist_settings();
                if let Some(handle) = self.rt_handle.clone() {
                    // Restart AudioEngine cleanly onto chosen output device.
                    self.engine = None;
                    match AudioEngine::start(
                        handle,
                        self.http.clone(),
                        self.settings.volume,
                        self.muted,
                        dev,
                    ) {
                        Ok(engine) => {
                            let _ = engine.set_eq(&self.settings.eq);
                            self.status_line = format!("Audio output: {}", engine.device_name());
                            self.engine = Some(engine);
                            if let Some(track) = self.current_track.clone() {
                                return self.start_playing_track(track);
                            }
                        }
                        Err(err) => self.status_line = format!("Audio switch error: {err}"),
                    }
                }
                Task::none()
            }
            Message::RefreshOutputDevices => {
                self.output_devices = sc_audio::list_output_devices();
                self.refresh_storage_stats();
                Task::none()
            }
            Message::ClearArtworkCache => {
                if let Some(storage) = &self.storage
                    && let Ok(st) = storage.lock()
                {
                    let _ = st.artwork.clear(&st.db);
                }
                self.artwork_cache = ArtworkMemoryCache::default();
                self.refresh_storage_stats();
                self.status_line = "Artwork cache cleared".to_string();
                Task::none()
            }
            Message::ToggleMiniPlayer => {
                if let Some(id) = self.mini_window.take() {
                    window::close(id)
                } else {
                    let (id, task) = window::open(mini_window_settings());
                    self.mini_window = Some(id);
                    task.map(Message::MiniWindowOpened)
                }
            }
            Message::CancelSlotEdit => {
                self.editing_slot = None;
                self.slot_edit_value.clear();
                Task::none()
            }
            Message::SeekRelative(delta_secs) => {
                let Some(track) = &self.current_track else {
                    return Task::none();
                };
                let dur_secs = track.duration as f64 / 1000.0;
                if dur_secs <= 0.0 {
                    return Task::none();
                }
                let cur_pos = self
                    .engine
                    .as_ref()
                    .map(|e| self.current_position_secs(e.telemetry().active_position_secs))
                    .unwrap_or(self.seek_base_secs);
                let target = (cur_pos + delta_secs).clamp(0.0, dur_secs);
                if let Some(engine) = &self.engine {
                    let _ = engine.seek(target);
                    self.seek_base_secs = target;
                    self.engine_pos_at_seek = engine.telemetry().active_position_secs;
                    self.push_platform_now_playing(true);
                }
                Task::none()
            }
            Message::VolumeStep(delta) => {
                self.update(Message::VolumeChanged(self.settings.volume + delta))
            }
            Message::ExportQueuePermalinks => {
                if self.queue.is_empty() {
                    self.status_line = "Queue is empty — nothing to export".to_string();
                    return Task::none();
                }
                let content = self.queue.export_permalink_list();
                let base_dir = self
                    .storage
                    .as_ref()
                    .and_then(|st| st.lock().ok().map(|g| g.base_dir().to_path_buf()))
                    .unwrap_or_else(sc_storage::default_data_dir);
                let exports_dir = base_dir.join("exports");
                let out_path = exports_dir.join(format!("queue-{}.txt", now_unix()));
                match std::fs::create_dir_all(&exports_dir)
                    .and_then(|()| std::fs::write(&out_path, content))
                {
                    Ok(()) => {
                        self.status_line = format!(
                            "Exported {} tracks to {}",
                            self.queue.len(),
                            out_path.display()
                        );
                    }
                    Err(err) => {
                        self.status_line = format!("Export failed: {err}");
                    }
                }
                Task::none()
            }
            Message::ToggleUpdateCheck => {
                self.settings.update_check_enabled = !self.settings.update_check_enabled;
                self.persist_settings();
                Task::none()
            }
            Message::CheckUpdatesNow => self.start_update_check(true),
            Message::UpdateCheckFinished(res) => {
                self.update_checking = false;
                self.settings.last_update_check_unix = now_unix();
                self.persist_settings();
                match res {
                    Ok(UpdateCheckOutcome::UpToDate { current }) => {
                        self.update_info = None;
                        self.update_status = format!("Up to date (v{current})");
                    }
                    Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                        self.update_status = format!("Update available: {}", info.tag_name);
                        self.status_line = format!("New release available: {}", info.tag_name);
                        self.update_info = Some(info);
                    }
                    Err(err) => {
                        self.update_status = format!("Update check failed: {err}");
                    }
                }
                Task::none()
            }
            Message::OpenExternalUrl(url) => {
                if let Err(err) = sc_platform::open_external_url(&url) {
                    self.status_line = format!("Could not open URL: {err}");
                }
                Task::none()
            }
            Message::ShowMainFromMini => self.show_or_focus_main(),
            Message::QuitApp => self.shutdown_and_exit(),
        }
    }

    fn start_update_check(&mut self, manual: bool) -> Task<Message> {
        if self.update_checking {
            return Task::none();
        }
        self.update_checking = true;
        if manual {
            self.update_status = "Checking GitHub Releases...".to_string();
        }
        let http = self.http.clone();
        Task::perform(
            async move { check_latest_release(&http).await },
            Message::UpdateCheckFinished,
        )
    }

    fn handle_platform_event(&mut self, ev: PlatformEvent) -> Task<Message> {
        match ev {
            PlatformEvent::ShowOrFocusMain => self.show_or_focus_main(),
            PlatformEvent::ToggleMiniPlayer => self.update(Message::ToggleMiniPlayer),
            PlatformEvent::PlayPause => self.update(Message::TogglePlayPause),
            PlatformEvent::Play => {
                if let Some(engine) = &self.engine
                    && !engine.telemetry().playing
                {
                    return self.update(Message::TogglePlayPause);
                }
                Task::none()
            }
            PlatformEvent::Pause => {
                if let Some(engine) = &self.engine
                    && engine.telemetry().playing
                {
                    return self.update(Message::TogglePlayPause);
                }
                Task::none()
            }
            PlatformEvent::NextTrack => self.update(Message::NextPressed),
            PlatformEvent::PrevTrack => self.update(Message::PrevPressed),
            PlatformEvent::VolumeUp => self.update(Message::VolumeChanged(self.settings.volume + 0.05)),
            PlatformEvent::VolumeDown => self.update(Message::VolumeChanged(self.settings.volume - 0.05)),
            PlatformEvent::ToggleMute => self.update(Message::ToggleMute),
            PlatformEvent::OpenLikeAction => {
                let url = self
                    .current_track
                    .as_ref()
                    .map(safe_track_url)
                    .unwrap_or_else(|| "https://soundcloud.com".to_string());
                let title = self
                    .current_track
                    .as_ref()
                    .map(|t| format!("SoundCloud — {}", t.title))
                    .unwrap_or_else(|| "SoundCloud True Shuffle".to_string());
                self.update(Message::OpenActionWindow(url, title))
            }
            PlatformEvent::Quit => self.shutdown_and_exit(),
        }
    }

    fn show_or_focus_main(&mut self) -> Task<Message> {
        if let Some(id) = self.main_window {
            window::gain_focus(id)
        } else {
            let (id, task) = window::open(main_window_settings());
            self.main_window = Some(id);
            task.map(Message::MainWindowOpened)
        }
    }

    fn shutdown_and_exit(&mut self) -> Task<Message> {
        self.engine = None;
        if let Some(p) = self.platform.take() {
            p.shutdown();
        }
        iced::exit()
    }

    fn push_platform_now_playing(&mut self, force: bool) {
        let Some(platform) = &self.platform else {
            return;
        };
        let playing = self
            .engine
            .as_ref()
            .is_some_and(|e| e.telemetry().playing);
        let engine_pos = self
            .engine
            .as_ref()
            .map_or(0.0, |e| e.telemetry().active_position_secs);
        let pos_ms = (self.current_position_secs(engine_pos) * 1000.0).round() as u64;
        let track_id = self.current_track.as_ref().map(|t| t.id);
        let bucket = pos_ms / 2000;
        let key = (track_id, playing, bucket);
        if !force && self.last_smtc_push == Some(key) {
            return;
        }
        self.last_smtc_push = Some(key);

        let now = if let Some(t) = &self.current_track {
            MediaNowPlaying {
                title: t.title.clone(),
                artist: t.artist_name().to_string(),
                album: "SoundCloud True Shuffle".to_string(),
                cover_url: t.artwork_url.as_deref().map(thumbnail_url),
                duration_ms: t.duration,
                playing,
                position_ms: pos_ms,
            }
        } else {
            MediaNowPlaying::default()
        };
        platform.update_now_playing(now);
    }

    fn refresh_storage_stats(&mut self) {
        if let Some(storage) = &self.storage
            && let Ok(g) = storage.lock()
        {
            let bytes = g.artwork.total_bytes(&g.db).unwrap_or(0);
            self.artwork_disk_mb = bytes as f64 / (1024.0 * 1024.0);
            self.artwork_disk_entries = g.artwork.entry_count(&g.db).unwrap_or(0);
        }
    }

    fn handle_tick(&mut self) -> Task<Message> {
        let Some((tel, al_reports)) = self.engine.as_mut().map(|engine| {
            engine.reap_retired_consumers();
            (engine.telemetry(), engine.drain_auto_level_reports())
        }) else {
            return Task::none();
        };

        if !al_reports.is_empty()
            && let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            for report in al_reports {
                let _ = st.db.save_auto_level(&report);
                if self
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == report.track_id)
                {
                    self.current_auto_level = Some(report);
                }
            }
        }

        // Sleep timer (wall-clock deadline check)
        if let Some(deadline) = self.sleep_deadline
            && Instant::now() >= deadline
        {
            self.sleep_timer_choice = SleepTimerChoice::Off;
            self.sleep_deadline = None;
            if let Some(engine) = &self.engine {
                let _ = engine.pause();
            }
            self.status_line = "Sleep timer paused playback".to_string();
            self.push_platform_now_playing(true);
            return Task::none();
        }

        let pos_secs = self.current_position_secs(tel.active_position_secs);
        self.push_platform_now_playing(false);

        if tel.playing {
            let secs_u = pos_secs as u64;
            if secs_u >= self.last_persisted_secs + 15 {
                self.last_persisted_secs = secs_u;
                if let (Some(track), Some(storage)) = (&self.current_track, &self.storage)
                    && let Ok(st) = storage.lock()
                {
                    let now = now_unix();
                    let _ = st.db.record_track_play(track.id, 15_000, now);
                    let _ = st
                        .db
                        .upsert_track_meta(track.id, &track.title, track.artist_name(), now);
                }
                if self.active_nav == ActiveNav::Stats {
                    self.refresh_listening_stats();
                }
            }
        }

        // Background Live-Sync (300 s cadence)
        let sync_task = if self.settings.live_sync_enabled
            && self.live_sync_pending == 0
            && self.me.is_some()
            && self.last_live_sync.elapsed() >= Duration::from_secs(LIVE_SYNC_INTERVAL_SECS)
        {
            self.trigger_live_sync(false)
        } else {
            Task::none()
        };

        if !tel.playing || tel.crossfade_active {
            return sync_task;
        }
        let Some(track) = self.current_track.clone() else {
            return sync_task;
        };
        let dur_secs = track.duration as f64 / 1000.0;
        if dur_secs <= 0.0 {
            return sync_task;
        }
        let remaining = dur_secs - pos_secs;

        if self.sleep_timer_choice == SleepTimerChoice::EndOfTrack && remaining <= 0.25 {
            self.sleep_timer_choice = SleepTimerChoice::Off;
            self.sleep_deadline = None;
            if let Some(engine) = &self.engine {
                let _ = engine.pause();
            }
            self.status_line = "Sleep timer ended after track".to_string();
            self.push_platform_now_playing(true);
            return sync_task;
        }

        if self.settings.crossfade_enabled
            && remaining <= self.settings.crossfade_duration_secs as f64
            && remaining > 0.25
            && self.standby_track_id.is_some()
            && self.crossfade_triggered_for_gen != Some(self.playback_generation)
        {
            self.crossfade_triggered_for_gen = Some(self.playback_generation);
            let dur = self.settings.crossfade_duration_secs;
            let curve = self.settings.crossfade_curve.clone();
            if let Some(engine) = self.engine.as_mut() {
                let _ = engine.start_crossfade(dur, curve);
            }
            if let Some(next) = self.queue.advance_next(self.settings.drm_policy).cloned() {
                self.persist_queue();
                let new_pos = self
                    .engine
                    .as_ref()
                    .map_or(0.0, |e| e.telemetry().active_position_secs);
                return Task::batch([sync_task, self.on_track_became_active(next, new_pos)]);
            }
        } else if remaining <= 0.05
            && let Some(next) = self.queue.advance_next(self.settings.drm_policy).cloned()
        {
            self.persist_queue();
            if self.standby_track_id == Some(next.id)
                && let Some(engine) = self.engine.as_mut()
            {
                let _ = engine.preempt_to_standby();
                let new_pos = engine.telemetry().active_position_secs;
                return Task::batch([sync_task, self.on_track_became_active(next, new_pos)]);
            }
            return Task::batch([sync_task, self.start_playing_track(next)]);
        }

        if self.standby_track_id.is_none() && !self.standby_loading {
            return Task::batch([sync_task, self.maybe_preload_standby()]);
        }
        sync_task
    }

    fn load_auto_level_for(&self, track_id: u64) -> Option<AutoLevelStats> {
        if !self.settings.auto_level_enabled {
            return None;
        }
        self.storage
            .as_ref()
            .and_then(|st| st.lock().ok()?.db.load_auto_level(track_id).ok()?)
    }

    fn refresh_current_auto_level(&mut self) {
        self.current_auto_level = self.current_track.as_ref().and_then(|t| {
            self.storage
                .as_ref()
                .and_then(|st| st.lock().ok()?.db.load_auto_level(t.id).ok()?)
        });
    }

    fn refresh_listening_stats(&mut self) {
        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            self.stats_summary = st.db.total_listening_summary().unwrap_or_default();
            self.stats_top_tracks = st.db.top_played_tracks_with_meta(25).unwrap_or_default();
        }
    }

    fn find_known_track(&self, track_id: u64) -> Option<Track> {
        if let Some(t) = self.queue.track_by_id(track_id) {
            return Some(t.clone());
        }
        if let Some(t) = self.likes.iter().find(|t| t.id == track_id) {
            return Some(t.clone());
        }
        if let Some(t) = self.feed.iter().find(|t| t.id == track_id) {
            return Some(t.clone());
        }
        for pl in self.loaded_playlists.values() {
            if let Some(t) = pl.tracks.iter().find(|t| t.id == track_id) {
                return Some(t.clone());
            }
        }
        self.search_results
            .iter()
            .chain(self.resolved_tracks.iter())
            .find(|t| t.id == track_id)
            .cloned()
    }

    fn trigger_live_sync(&mut self, manual: bool) -> Task<Message> {
        let Some(me_id) = self.me.as_ref().map(|u| u.id) else {
            if manual {
                self.status_line = "Sign in to sync SoundCloud sources".to_string();
            }
            return Task::none();
        };
        let mut tasks = Vec::new();
        for (src, _) in self.queue.active_sources() {
            let task = match src {
                SourceId::Likes => Some(sync_source_task(SourceId::Likes, me_id, None)),
                SourceId::Feed => Some(sync_source_task(SourceId::Feed, me_id, None)),
                SourceId::Playlist(pid) => {
                    let secret = self
                        .playlists
                        .iter()
                        .find(|p| p.id == *pid)
                        .and_then(|p| p.secret_token.clone())
                        .or_else(|| {
                            self.loaded_playlists
                                .get(pid)
                                .and_then(|p| p.secret_token.clone())
                        });
                    Some(sync_source_task(SourceId::Playlist(*pid), me_id, secret))
                }
                _ => None,
            };
            if let Some(t) = task {
                tasks.push(t);
            }
        }
        self.last_live_sync = Instant::now();
        if tasks.is_empty() {
            if manual {
                self.status_line = "No syncable active sources (Likes, Playlists, or Feed)".to_string();
            }
            return Task::none();
        }
        self.live_sync_pending += tasks.len();
        if manual {
            self.status_line = format!("Syncing {} source(s)...", tasks.len());
        }
        Task::batch(tasks)
    }

    fn sleep_badge_text(&self) -> Option<String> {
        match self.sleep_timer_choice {
            SleepTimerChoice::Off => None,
            SleepTimerChoice::EndOfTrack => Some("Sleep EoT".to_string()),
            SleepTimerChoice::Minutes(_) => {
                let rem = self
                    .sleep_deadline
                    .map(|d| d.saturating_duration_since(Instant::now()).as_secs())
                    .unwrap_or(0);
                Some(format!("Sleep {}:{:02}", rem / 60, rem % 60))
            }
        }
    }

    fn current_position_secs(&self, engine_pos: f64) -> f64 {
        (self.seek_base_secs + (engine_pos - self.engine_pos_at_seek)).max(0.0)
    }

    fn start_playing_track(&mut self, track: Track) -> Task<Message> {
        let next_gen = self.playback_generation.wrapping_add(1);
        self.playback_generation = next_gen;
        self.current_track = Some(track.clone());
        self.current_waveform = default_waveform();
        self.standby_track_id = None;
        self.standby_loading = false;
        self.crossfade_triggered_for_gen = None;
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = 0.0;
        self.last_persisted_secs = 0;
        self.refresh_current_auto_level();
        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            let _ = st
                .db
                .upsert_track_meta(track.id, &track.title, track.artist_name(), now_unix());
        }
        self.status_line = format!("Loading: {} — {}", track.artist_name(), track.title);
        self.push_platform_now_playing(true);

        let resolve_task = resolve_stream_task(track.clone(), false, next_gen);
        let wf_task = fetch_waveform_task(self.http.clone(), track.clone());
        let art_task = self.fetch_artwork_if_needed(track.artwork_url.as_deref());
        Task::batch([resolve_task, wf_task, art_task])
    }

    fn on_track_became_active(&mut self, track: Track, engine_pos: f64) -> Task<Message> {
        let next_gen = self.playback_generation.wrapping_add(1);
        self.playback_generation = next_gen;
        self.current_track = Some(track.clone());
        self.current_waveform = default_waveform();
        self.standby_track_id = None;
        self.standby_loading = false;
        self.crossfade_triggered_for_gen = None;
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = engine_pos;
        self.last_persisted_secs = 0;
        self.refresh_current_auto_level();
        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            let _ = st
                .db
                .upsert_track_meta(track.id, &track.title, track.artist_name(), now_unix());
        }
        self.status_line = format!("Playing: {} — {}", track.artist_name(), track.title);
        self.push_platform_now_playing(true);

        let wf_task = fetch_waveform_task(self.http.clone(), track.clone());
        let art_task = self.fetch_artwork_if_needed(track.artwork_url.as_deref());
        let preload_task = self.maybe_preload_standby();
        Task::batch([wf_task, art_task, preload_task])
    }

    fn maybe_preload_standby(&mut self) -> Task<Message> {
        if self.standby_loading {
            return Task::none();
        }
        let Some(next) = self
            .queue
            .peek_next_playable(self.settings.drm_policy)
            .cloned()
        else {
            return Task::none();
        };
        if self.current_track.as_ref().is_some_and(|c| c.id == next.id)
            || self.standby_track_id == Some(next.id)
        {
            return Task::none();
        }
        self.standby_loading = true;
        resolve_stream_task(next, true, self.playback_generation)
    }

    fn current_source_snapshot(&self) -> (SourceId, String, Vec<Track>) {
        match &self.active_nav {
            ActiveNav::Feed => (SourceId::Feed, "Feed".to_string(), self.feed.clone()),
            ActiveNav::Likes | ActiveNav::Studio | ActiveNav::Stats | ActiveNav::Settings => {
                (SourceId::Likes, "Likes".to_string(), self.likes.clone())
            }
            ActiveNav::Playlist(pid) => {
                if let Some(pl) = self.loaded_playlists.get(pid) {
                    (
                        SourceId::Playlist(*pid),
                        pl.title.clone(),
                        pl.tracks.clone(),
                    )
                } else {
                    (
                        SourceId::Playlist(*pid),
                        format!("Playlist #{pid}"),
                        Vec::new(),
                    )
                }
            }
            ActiveNav::Search => (
                SourceId::Search(self.search_query.clone()),
                format!("Search: {}", self.search_query),
                self.search_results.clone(),
            ),
            ActiveNav::PasteUrl => (
                SourceId::Search(self.resolved_title.clone()),
                self.resolved_title.clone(),
                self.resolved_tracks.clone(),
            ),
        }
    }

    fn current_source_tracks(&self) -> &[Track] {
        match &self.active_nav {
            ActiveNav::Feed => &self.feed,
            ActiveNav::Likes | ActiveNav::Studio | ActiveNav::Stats | ActiveNav::Settings => {
                &self.likes
            }
            ActiveNav::Playlist(pid) => self
                .loaded_playlists
                .get(pid)
                .map(|p| p.tracks.as_slice())
                .unwrap_or(&[]),
            ActiveNav::Search => &self.search_results,
            ActiveNav::PasteUrl => &self.resolved_tracks,
        }
    }

    fn current_source_action_url(&self) -> String {
        match &self.active_nav {
            ActiveNav::Feed => "https://soundcloud.com/feed".to_string(),
            ActiveNav::Likes | ActiveNav::Studio | ActiveNav::Stats | ActiveNav::Settings => {
                "https://soundcloud.com/you/likes".to_string()
            }
            ActiveNav::Playlist(pid) => self
                .loaded_playlists
                .get(pid)
                .map(|p| p.permalink_url.clone())
                .filter(|u| u.starts_with("https://soundcloud.com"))
                .unwrap_or_else(|| "https://soundcloud.com/you/sets".to_string()),
            ActiveNav::Search => "https://soundcloud.com/search".to_string(),
            ActiveNav::PasteUrl => self
                .resolved_url
                .clone()
                .filter(|u| u.starts_with("https://soundcloud.com"))
                .unwrap_or_else(|| "https://soundcloud.com".to_string()),
        }
    }

    fn queue_visible_artwork_fetches(&mut self) -> Task<Message> {
        let tracks = self.current_source_tracks();
        let win = compute_visible_window(
            tracks.len(),
            TRACK_ROW_HEIGHT,
            self.main_scroll_y,
            self.main_viewport_h,
            OVERSCAN_ROWS,
        );
        let urls: Vec<String> = tracks[win.start..win.end]
            .iter()
            .filter_map(|t| t.artwork_url.as_deref())
            .map(thumbnail_url)
            .collect();
        let mut tasks = Vec::new();
        for url in urls {
            if self.artwork_cache.should_fetch(&url) {
                tasks.push(fetch_artwork_task(
                    self.http.clone(),
                    self.storage.clone(),
                    url,
                ));
            }
        }
        Task::batch(tasks)
    }

    fn fetch_artwork_if_needed(&mut self, raw_url: Option<&str>) -> Task<Message> {
        let Some(raw) = raw_url else {
            return Task::none();
        };
        let url = thumbnail_url(raw);
        if !self.artwork_cache.should_fetch(&url) {
            return Task::none();
        }
        fetch_artwork_task(self.http.clone(), self.storage.clone(), url)
    }

    fn persist_settings(&self) {
        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            let _ = st.db.save_settings(&self.settings, now_unix());
        }
    }

    fn persist_queue(&self) {
        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            let _ = st.db.save_queue(&self.queue.to_snapshot(now_unix()));
        }
    }

    pub fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        if Some(window_id) == self.mini_window {
            return self.view_mini_player();
        }
        let main_area = match self.active_nav {
            ActiveNav::Studio => self.view_studio(),
            ActiveNav::Stats => self.view_stats(),
            ActiveNav::Settings => self.view_settings(),
            _ => self.view_main(),
        };
        let body = row![self.view_sidebar(), main_area];
        let body = if self.show_queue {
            body.push(self.view_queue_panel())
        } else {
            body
        };

        column![body.height(Length::Fill), self.view_player_bar()]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_mini_player(&self) -> Element<'_, Message> {
        let tel = self.engine.as_ref().map(AudioEngine::telemetry);
        let playing = tel.is_some_and(|t| t.playing);
        let pos_secs = tel
            .map(|t| self.current_position_secs(t.active_position_secs))
            .unwrap_or(0.0);
        let dur_secs = self
            .current_track
            .as_ref()
            .map(|t| t.duration as f64 / 1000.0)
            .unwrap_or(0.0);
        let progress = if dur_secs > 0.0 {
            (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let accent = theme::accent_color(self.settings.theme);
        let art: Element<'_, Message> = if let Some(track) = &self.current_track
            && let Some(raw) = track.artwork_url.as_deref()
            && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
        {
            image(handle.clone()).width(56).height(56).into()
        } else {
            let label = self
                .current_track
                .as_ref()
                .map(|t| artwork_monogram(&t.title))
                .unwrap_or_else(|| "SC".to_string());
            container(text(label).size(16).color(TEXT_MUTED))
                .width(Length::Fixed(56.0))
                .height(Length::Fixed(56.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
        };

        let wave = canvas(WaveformScrubber {
            bars: &self.current_waveform,
            progress,
            on_seek: Message::SeekFraction,
        })
        .width(Length::Fill)
        .height(Length::Fixed(18.0));

        let controls = row![
            button(
                canvas(TransportIcon {
                    kind: IconKind::Prev,
                    color: TEXT_PRIMARY,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::PrevPressed)
            .style(theme::btn_subtle)
            .padding([5, 8]),
            button(
                canvas(TransportIcon {
                    kind: if playing {
                        IconKind::Pause
                    } else {
                        IconKind::Play
                    },
                    color: theme::BG_BASE,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::TogglePlayPause)
            .style(theme::btn_accent)
            .padding([5, 12]),
            button(
                canvas(TransportIcon {
                    kind: IconKind::Next,
                    color: TEXT_PRIMARY,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::NextPressed)
            .style(theme::btn_subtle)
            .padding([5, 8]),
            Space::new().width(Length::Fill),
            container(Space::new().width(6).height(6)).style(move |_| container::Style {
                background: Some(
                    (if self.standby_track_id.is_some() {
                        COLOR_SUCCESS
                    } else {
                        accent
                    })
                    .into(),
                ),
                border: iced::Border {
                    radius: 3.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
            button(text("Full").size(10))
                .on_press(Message::ShowMainFromMini)
                .style(theme::btn_subtle)
                .padding([4, 8]),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let mini_title = self
            .current_track
            .as_ref()
            .map(|t| truncate_chars(&t.title, 28))
            .unwrap_or_else(|| "Nothing playing".to_string());
        let mini_artist = self
            .current_track
            .as_ref()
            .map(|t| truncate_chars(t.artist_name(), 26))
            .unwrap_or_else(|| "True Shuffle".to_string());

        let body = row![
            art,
            column![
                text(mini_title).size(12).color(TEXT_PRIMARY),
                text(mini_artist).size(10).color(TEXT_MUTED),
                wave,
                controls,
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .spacing(10)
        .padding(10)
        .align_y(Alignment::Center);

        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::panel_sidebar)
            .into()
    }

    fn view_settings(&self) -> Element<'_, Message> {
        let toggle_row = |label: &'static str, detail: &'static str, on: bool, msg: Message| {
            container(
                row![
                    column![
                        text(label).size(13).color(TEXT_PRIMARY),
                        text(detail).size(11).color(TEXT_MUTED),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text(if on { "ON" } else { "OFF" }).size(11))
                        .on_press(msg)
                        .style(move |t, s| {
                            if on {
                                theme::btn_accent(t, s)
                            } else {
                                theme::btn_subtle(t, s)
                            }
                        })
                        .padding([6, 14]),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding(12)
            .width(Length::Fill)
            .style(theme::card_surface)
        };

        let mut hotkeys_col = column![text("Global Shortcuts").size(12).color(TEXT_MUTED)].spacing(4);
        for spec in sc_platform::default_hotkey_specs() {
            hotkeys_col = hotkeys_col.push(
                row![
                    text(spec.label).size(12).color(TEXT_PRIMARY).width(Length::Fill),
                    container(text(spec.shortcut_display).size(10))
                        .padding([2, 6])
                        .style(|_| theme::badge_style(theme::accent_color(self.settings.theme))),
                ]
                .align_y(Alignment::Center),
            );
        }

        let mut dev_col = column![
            row![
                text("Audio Output Device").size(13).color(TEXT_PRIMARY).width(Length::Fill),
                button(text("Refresh").size(11))
                    .on_press(Message::RefreshOutputDevices)
                    .style(theme::btn_subtle)
                    .padding([4, 8]),
            ]
            .align_y(Alignment::Center),
            button(text("System Default (auto-switch)").size(11))
                .on_press(Message::SelectOutputDevice(None))
                .style(move |t, s| {
                    theme::btn_ghost(t, self.settings.preferred_output_device.is_none(), s)
                })
                .padding([5, 8])
                .width(Length::Fill),
        ]
        .spacing(4);
        for dev in &self.output_devices {
            let selected = self.settings.preferred_output_device.as_deref() == Some(dev.as_str());
            let dev_clone = dev.clone();
            dev_col = dev_col.push(
                button(text(dev).size(11))
                    .on_press(Message::SelectOutputDevice(Some(dev_clone)))
                    .style(move |t, s| theme::btn_ghost(t, selected, s))
                    .padding([5, 8])
                    .width(Length::Fill),
            );
        }

        let content = column![
            row![
                text("Settings").size(22).color(TEXT_PRIMARY),
                Space::new().width(Length::Fill),
                button(text("Quit App").size(11))
                    .on_press(Message::QuitApp)
                    .style(|_, _| button::Style {
                        background: Some(COLOR_DANGER.into()),
                        text_color: theme::BG_BASE,
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .padding([6, 12]),
            ]
            .align_y(Alignment::Center),
            toggle_row(
                "Minimize to System Tray on Close (Gaming Mode)",
                "Closes the UI window and pauses rendering (0% GPU) while playback, SMTC & hotkeys stay active.",
                self.settings.tray_on_close,
                Message::ToggleTrayOnClose,
            ),
            toggle_row(
                "Global Hotkeys",
                "Control playback without Alt-Tabbing out of fullscreen games.",
                self.settings.global_hotkeys_enabled,
                Message::ToggleGlobalHotkeys,
            ),
            container(hotkeys_col).padding(12).width(Length::Fill).style(theme::card_surface),
            toggle_row(
                "Start with Windows",
                "Launch SoundCloud True Shuffle Desktop automatically at sign-in.",
                self.settings.autostart_enabled,
                Message::ToggleAutostart,
            ),
            toggle_row(
                "Discord Rich Presence",
                "Optional Discord activity status (uses SC_DISCORD_APP_ID if set).",
                self.settings.discord_rpc_enabled,
                Message::ToggleDiscordRpc,
            ),
            toggle_row(
                "Background Live-Sync (5 min)",
                "Automatically syncs active Likes, Playlists & Feed sources into the running queue.",
                self.settings.live_sync_enabled,
                Message::ToggleLiveSync,
            ),
            toggle_row(
                "Skip DRM / Go+ Tracks in Shuffle",
                if self.settings.drm_policy == DrmPolicy::SkipInShuffle {
                    "Currently skipping DRM-only tracks automatically."
                } else {
                    "Currently allowing 30s previews when available."
                },
                self.settings.drm_policy == DrmPolicy::SkipInShuffle,
                Message::ToggleDrmPolicy,
            ),
            container(
                row![
                    column![
                        text("Artwork Disk Cache").size(13).color(TEXT_PRIMARY),
                        text(format!(
                            "{:.2} MB ({} images, max {} MB LRU)",
                            self.artwork_disk_mb,
                            self.artwork_disk_entries,
                            self.settings.artwork_cache_max_mb
                        ))
                        .size(11)
                        .color(TEXT_MUTED),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text("Clear Cache").size(11))
                        .on_press(Message::ClearArtworkCache)
                        .style(theme::btn_subtle)
                        .padding([6, 12]),
                ]
                .align_y(Alignment::Center),
            )
            .padding(12)
            .width(Length::Fill)
            .style(theme::card_surface),
            container(dev_col).padding(12).width(Length::Fill).style(theme::card_surface),
            {
                let storage_mode = if sc_storage::is_portable_mode() {
                    "Portable (.\\data)"
                } else {
                    "AppData (%LOCALAPPDATA%)"
                };
                let upd_on = self.settings.update_check_enabled;
                let mut about_col = column![
                    row![
                        column![
                            text("About & Updates").size(13).color(TEXT_PRIMARY),
                            text(format!("Version v{APP_VERSION} · Storage: {storage_mode}"))
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(text(if upd_on { "Auto: ON" } else { "Auto: OFF" }).size(10))
                            .on_press(Message::ToggleUpdateCheck)
                            .style(move |t, s| {
                                if upd_on {
                                    theme::btn_accent(t, s)
                                } else {
                                    theme::btn_subtle(t, s)
                                }
                            })
                            .padding([5, 10]),
                        button(
                            text(if self.update_checking {
                                "Checking..."
                            } else {
                                "Check Now"
                            })
                            .size(10),
                        )
                        .on_press(Message::CheckUpdatesNow)
                        .style(theme::btn_subtle)
                        .padding([5, 10]),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    text(&self.update_status).size(11).color(TEXT_MUTED),
                ]
                .spacing(6);

                if let Some(info) = &self.update_info {
                    if !info.body_preview.is_empty() {
                        about_col = about_col.push(
                            text(&info.body_preview).size(11).color(TEXT_PRIMARY),
                        );
                    }
                    about_col = about_col.push(
                        button(text(format!("Open Release Page ({})", info.tag_name)).size(11))
                            .on_press(Message::OpenExternalUrl(info.html_url.clone()))
                            .style(theme::btn_accent)
                            .padding([5, 12]),
                    );
                } else {
                    about_col = about_col.push(
                        button(text("Open Releases on GitHub").size(10))
                            .on_press(Message::OpenExternalUrl(RELEASES_PAGE_URL.to_string()))
                            .style(theme::btn_subtle)
                            .padding([4, 10]),
                    );
                }

                container(about_col)
                    .padding(12)
                    .width(Length::Fill)
                    .style(theme::card_surface)
            },
        ]
        .spacing(10)
        .padding(16);

        container(scrollable(content).height(Length::Fill).style(theme::scrollable_style))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::panel_main)
            .into()
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let accent = theme::accent_color(self.settings.theme);
        let brand = row![
            canvas(BrandMark { accent })
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(22.0)),
            text("True Shuffle").size(15).color(TEXT_PRIMARY),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let account_block: Element<'_, Message> = if let Some(me) = &self.me {
            column![
                text(&me.username).size(13).color(TEXT_PRIMARY),
                button(text("Sign Out").size(11))
                    .on_press(Message::SignOutPressed)
                    .style(theme::btn_subtle)
                    .padding([4, 8]),
            ]
            .spacing(6)
            .into()
        } else {
            button(text("Sign In (SoundCloud)").size(12))
                .on_press(Message::SignInPressed)
                .style(theme::btn_accent)
                .padding([7, 10])
                .width(Length::Fill)
                .into()
        };

        let nav_btn = |label: &'static str, target: ActiveNav| {
            let active = self.active_nav == target;
            button(text(label).size(13))
                .on_press(Message::SelectNav(target))
                .style(move |t, s| theme::btn_ghost(t, active, s))
                .padding([7, 10])
                .width(Length::Fill)
        };

        let mut pl_col = column![].spacing(4);
        for pl in &self.playlists {
            let pid = pl.id;
            let active = self.active_nav == ActiveNav::Playlist(pid);
            let mut label_row = row![
                text(truncate_chars(&pl.title, 22))
                    .size(12)
                    .color(if active { accent } else { TEXT_PRIMARY })
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            if pl.is_private() {
                label_row = label_row.push(
                    container(text("P").size(10))
                        .padding([1, 4])
                        .style(|_| theme::badge_style(COLOR_WARNING)),
                );
            }
            let pl_row = row![
                button(label_row)
                    .on_press(Message::SelectNav(ActiveNav::Playlist(pid)))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([5, 6])
                    .width(Length::Fill),
                button(text("+").size(12))
                    .on_press(Message::MergePlaylistPressed(pid))
                    .style(theme::btn_subtle)
                    .padding([4, 7]),
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            pl_col = pl_col.push(pl_row);
        }

        let theme_label = match self.settings.theme {
            ThemeMode::TrueShuffleDark => "Theme: True Shuffle",
            ThemeMode::SoundCloudOrange => "Theme: SC Orange",
        };
        let theme_dot = match self.settings.theme {
            ThemeMode::TrueShuffleDark => ACCENT_TRUE_SHUFFLE,
            ThemeMode::SoundCloudOrange => ACCENT_SC_ORANGE,
        };

        let content = column![
            brand,
            container(account_block)
                .padding(10)
                .width(Length::Fill)
                .style(theme::card_surface),
            column![
                nav_btn("Feed", ActiveNav::Feed),
                nav_btn("Likes", ActiveNav::Likes),
                nav_btn("Search", ActiveNav::Search),
                nav_btn("Paste URL", ActiveNav::PasteUrl),
                nav_btn("Audio Studio", ActiveNav::Studio),
                nav_btn("Stats", ActiveNav::Stats),
                nav_btn("Settings", ActiveNav::Settings),
            ]
            .spacing(3),
            text("PLAYLISTS").size(10).color(TEXT_MUTED),
            scrollable(pl_col)
                .height(Length::Fill)
                .style(theme::scrollable_style),
            button(
                row![
                    container(Space::new().width(8).height(8)).style(move |_| container::Style {
                        background: Some(theme_dot.into()),
                        border: iced::Border {
                            radius: 4.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    text(theme_label).size(11),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleTheme)
            .style(theme::btn_subtle)
            .width(Length::Fill)
            .padding([6, 8]),
            {
                let footer: Element<'_, Message> = if let Some(info) = &self.update_info {
                    button(text(format!("Update {}", info.tag_name)).size(10))
                        .on_press(Message::OpenExternalUrl(info.html_url.clone()))
                        .style(theme::btn_accent)
                        .width(Length::Fill)
                        .padding([5, 8])
                        .into()
                } else {
                    Space::new().height(0).into()
                };
                footer
            },
            text(truncate_chars(&self.status_line, 48))
                .size(10)
                .color(TEXT_MUTED),
        ]
        .spacing(12)
        .padding(12)
        .height(Length::Fill);

        container(content)
            .width(Length::Fixed(220.0))
            .height(Length::Fill)
            .style(theme::panel_sidebar)
            .into()
    }

    fn view_studio(&self) -> Element<'_, Message> {
        let accent = theme::accent_color(self.settings.theme);
        let xfade_on = self.settings.crossfade_enabled;
        let handles = handles_for_curve(&self.settings.crossfade_curve);
        let linked = handles.linked;

        let mut xfade_builtins = row![].spacing(5);
        for preset in builtin_crossfade_presets() {
            let active = self.settings.crossfade_curve == preset.curve;
            xfade_builtins = xfade_builtins.push(
                button(text(preset.name).size(10))
                    .on_press(Message::SelectCrossfadeCurve(preset.curve))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([4, 8]),
            );
        }

        let mut xfade_customs = row![].spacing(5);
        for preset in &self.settings.custom_crossfade_presets {
            let active = self.settings.crossfade_curve == preset.curve;
            let del_name = preset.name.clone();
            let curve_clone = preset.curve.clone();
            xfade_customs = xfade_customs.push(
                row![
                    button(text(&preset.name).size(10))
                        .on_press(Message::SelectCrossfadeCurve(curve_clone))
                        .style(move |t, s| theme::btn_ghost(t, active, s))
                        .padding([4, 8]),
                    button(text("×").size(10))
                        .on_press(Message::DeleteCrossfadePreset(del_name))
                        .style(theme::btn_subtle)
                        .padding([4, 6]),
                ]
                .spacing(2),
            );
        }

        let bezier_plot = canvas(BezierEditor {
            curve: &self.settings.crossfade_curve,
            accent,
            on_drag: bezier_drag_msg,
        })
        .width(Length::Fill)
        .height(Length::Fixed(180.0));

        let xfade_card = container(
            column![
                row![
                    text("Crossfade & Bézier Curve Editor").size(15).color(TEXT_PRIMARY),
                    Space::new().width(Length::Fill),
                    button(text(if linked { "Linked" } else { "Split" }).size(10))
                        .on_press(Message::ToggleBezierLinked)
                        .style(move |t, s| theme::btn_ghost(t, !linked, s))
                        .padding([5, 10]),
                    button(text(if xfade_on { "ON" } else { "OFF" }).size(10))
                        .on_press(Message::ToggleCrossfade)
                        .style(move |t, s| {
                            if xfade_on {
                                theme::btn_accent(t, s)
                            } else {
                                theme::btn_subtle(t, s)
                            }
                        })
                        .padding([5, 12]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                row![
                    text(format!("Duration: {:.1} s", self.settings.crossfade_duration_secs))
                        .size(12)
                        .color(TEXT_MUTED)
                        .width(Length::Fixed(110.0)),
                    slider(
                        1.0_f32..=15.0_f32,
                        self.settings.crossfade_duration_secs,
                        Message::CrossfadeDurationChanged,
                    )
                    .step(0.5_f32)
                    .style(theme::slider_style)
                    .width(Length::Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                bezier_plot,
                scrollable(xfade_builtins)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::default()
                    ))
                    .style(theme::scrollable_style),
                row![
                    text_input("Custom curve name...", &self.xfade_preset_name)
                        .on_input(Message::CrossfadePresetNameChanged)
                        .on_submit(Message::SaveCrossfadePreset)
                        .style(theme::input_dark)
                        .padding([5, 8])
                        .width(Length::Fixed(220.0)),
                    button(text(format!(
                        "Save ({}/{MAX_CUSTOM_PRESETS})",
                        self.settings.custom_crossfade_presets.len()
                    ))
                    .size(10))
                    .on_press(Message::SaveCrossfadePreset)
                    .style(theme::btn_subtle)
                    .padding([5, 10]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                scrollable(xfade_customs)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::default()
                    ))
                    .style(theme::scrollable_style),
            ]
            .spacing(10),
        )
        .padding(14)
        .width(Length::Fill)
        .style(theme::card_surface);

        let eq_on = self.settings.eq.enabled;
        let mut eq_builtins = row![].spacing(5);
        for preset in builtin_eq_presets() {
            let active = self.settings.eq.preset_name == preset.name;
            let p_name = preset.name.clone();
            eq_builtins = eq_builtins.push(
                button(text(p_name).size(10))
                    .on_press(Message::ApplyEqPreset(preset))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([4, 8]),
            );
        }

        let mut eq_customs = row![].spacing(5);
        for preset in &self.settings.custom_eq_presets {
            let active = self.settings.eq.preset_name == preset.name;
            let del_name = preset.name.clone();
            let p_clone = preset.clone();
            eq_customs = eq_customs.push(
                row![
                    button(text(&preset.name).size(10))
                        .on_press(Message::ApplyEqPreset(p_clone))
                        .style(move |t, s| theme::btn_ghost(t, active, s))
                        .padding([4, 8]),
                    button(text("×").size(10))
                        .on_press(Message::DeleteEqPreset(del_name))
                        .style(theme::btn_subtle)
                        .padding([4, 6]),
                ]
                .spacing(2),
            );
        }

        let mut eq_sliders = column![].spacing(6);
        for (idx, label) in EQ_BAND_LABELS.iter().enumerate() {
            let val = self.settings.eq.bands_db[idx];
            eq_sliders = eq_sliders.push(
                row![
                    text(*label).size(11).color(TEXT_MUTED).width(Length::Fixed(58.0)),
                    slider(-12.0_f32..=12.0_f32, val, move |v| {
                        Message::EqBandChanged(idx, v)
                    })
                    .step(0.5_f32)
                    .style(theme::slider_style)
                    .width(Length::Fill),
                    text(format!("{val:+.1} dB"))
                        .size(11)
                        .color(TEXT_PRIMARY)
                        .width(Length::Fixed(58.0)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }

        let eq_card = container(
            column![
                row![
                    text("5-Band Equalizer").size(15).color(TEXT_PRIMARY),
                    container(text(&self.settings.eq.preset_name).size(10))
                        .padding([2, 6])
                        .style(move |_| theme::badge_style(accent)),
                    Space::new().width(Length::Fill),
                    button(text(if eq_on { "ON" } else { "OFF" }).size(10))
                        .on_press(Message::ToggleEqEnabled)
                        .style(move |t, s| {
                            if eq_on {
                                theme::btn_accent(t, s)
                            } else {
                                theme::btn_subtle(t, s)
                            }
                        })
                        .padding([5, 12]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                scrollable(eq_builtins)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::default()
                    ))
                    .style(theme::scrollable_style),
                eq_sliders,
                row![
                    text_input("Custom EQ preset name...", &self.eq_preset_name)
                        .on_input(Message::EqPresetNameChanged)
                        .on_submit(Message::SaveEqPreset)
                        .style(theme::input_dark)
                        .padding([5, 8])
                        .width(Length::Fixed(220.0)),
                    button(text(format!(
                        "Save ({}/{MAX_CUSTOM_PRESETS})",
                        self.settings.custom_eq_presets.len()
                    ))
                    .size(10))
                    .on_press(Message::SaveEqPreset)
                    .style(theme::btn_subtle)
                    .padding([5, 10]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                scrollable(eq_customs)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::default()
                    ))
                    .style(theme::scrollable_style),
            ]
            .spacing(10),
        )
        .padding(14)
        .width(Length::Fill)
        .style(theme::card_surface);

        let al_on = self.settings.auto_level_enabled;
        let al_info = if let Some(s) = self.current_auto_level {
            format!(
                "Current track: {:.1} LUFS · Peak {:.1} dBFS (cached)",
                s.integrated_lufs, s.peak_db
            )
        } else {
            "Normalizes track loudness to -14 LUFS as tracks finish decoding.".to_string()
        };

        let sleep_choices = [
            ("Off", SleepTimerChoice::Off),
            ("15m", SleepTimerChoice::Minutes(15)),
            ("30m", SleepTimerChoice::Minutes(30)),
            ("45m", SleepTimerChoice::Minutes(45)),
            ("60m", SleepTimerChoice::Minutes(60)),
            ("End of Track", SleepTimerChoice::EndOfTrack),
        ];
        let mut sleep_row = row![].spacing(6);
        for (lbl, ch) in sleep_choices {
            let active = self.sleep_timer_choice == ch;
            sleep_row = sleep_row.push(
                button(text(lbl).size(10))
                    .on_press(Message::SetSleepTimer(ch))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([5, 10]),
            );
        }

        let al_sleep_card = container(
            column![
                row![
                    column![
                        text("Auto-Level Persistence").size(14).color(TEXT_PRIMARY),
                        text(al_info).size(11).color(TEXT_MUTED),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text(if al_on { "ON" } else { "OFF" }).size(10))
                        .on_press(Message::ToggleAutoLevel)
                        .style(move |t, s| {
                            if al_on {
                                theme::btn_accent(t, s)
                            } else {
                                theme::btn_subtle(t, s)
                            }
                        })
                        .padding([5, 12]),
                ]
                .align_y(Alignment::Center),
                row![
                    text("Sleep Timer").size(14).color(TEXT_PRIMARY),
                    Space::new().width(Length::Fill),
                    text(
                        self.sleep_badge_text()
                            .unwrap_or_else(|| "Inactive".to_string())
                    )
                    .size(11)
                    .color(if self.sleep_timer_choice != SleepTimerChoice::Off {
                        COLOR_SUCCESS
                    } else {
                        TEXT_MUTED
                    }),
                ]
                .align_y(Alignment::Center),
                sleep_row,
            ]
            .spacing(10),
        )
        .padding(14)
        .width(Length::Fill)
        .style(theme::card_surface);

        let dj_on = self.settings.true_dj_enabled;
        let mut arch_row = row![].spacing(6);
        for &arch in DjArchetype::all() {
            let active = self.settings.dj_archetype == arch;
            arch_row = arch_row.push(
                button(text(arch.label()).size(10))
                    .on_press(Message::SelectDjArchetype(arch))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([5, 10]),
            );
        }

        let dj_card = container(
            column![
                row![
                    column![
                        text("Silent True DJ (Stage 1)").size(14).color(TEXT_PRIMARY),
                        text("Camelot key wheel, BPM flow, genre & artist-spacing optimizer using local metadata.")
                            .size(11)
                            .color(TEXT_MUTED),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text(if dj_on { "ON" } else { "OFF" }).size(10))
                        .on_press(Message::ToggleTrueDj)
                        .style(move |t, s| {
                            if dj_on {
                                theme::btn_accent(t, s)
                            } else {
                                theme::btn_subtle(t, s)
                            }
                        })
                        .padding([5, 12]),
                ]
                .align_y(Alignment::Center),
                arch_row,
                row![
                    button(text("Optimize Queue Now").size(11))
                        .on_press(Message::OptimizeQueueDjNow)
                        .style(theme::btn_accent)
                        .padding([6, 12]),
                    button(
                        text(if self.dj_expand_in_flight {
                            "Expanding..."
                        } else {
                            "DJ Expand (+Related)"
                        })
                        .size(11),
                    )
                    .on_press(Message::DjExpandRelated)
                    .style(theme::btn_subtle)
                    .padding([6, 12]),
                    text(self.last_dj_status.as_deref().unwrap_or(""))
                        .size(11)
                        .color(TEXT_MUTED),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(10),
        )
        .padding(14)
        .width(Length::Fill)
        .style(theme::card_surface);

        let content = column![
            text("Audio Studio").size(22).color(TEXT_PRIMARY),
            xfade_card,
            eq_card,
            al_sleep_card,
            dj_card,
        ]
        .spacing(12)
        .padding(16);

        container(scrollable(content).height(Length::Fill).style(theme::scrollable_style))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::panel_main)
            .into()
    }

    fn view_stats(&self) -> Element<'_, Message> {
        let total_mins = self.stats_summary.total_played_ms / 60_000;
        let hours = total_mins / 60;
        let mins = total_mins % 60;
        let accent = theme::accent_color(self.settings.theme);

        let stat_card = |label: &'static str, value: String| {
            container(
                column![
                    text(label).size(11).color(TEXT_MUTED),
                    text(value).size(20).color(TEXT_PRIMARY),
                ]
                .spacing(4),
            )
            .padding(14)
            .width(Length::Fill)
            .style(theme::card_surface)
        };

        let cards = row![
            stat_card("LISTENING TIME", format!("{hours}h {mins}m")),
            stat_card("TOTAL PLAYS", self.stats_summary.total_plays.to_string()),
            stat_card("UNIQUE TRACKS", self.stats_summary.unique_tracks.to_string()),
            stat_card("QUEUE ROUND", format!("R{}", self.queue.round())),
        ]
        .spacing(10);

        let mut list_col = column![].spacing(6);
        if self.stats_top_tracks.is_empty() {
            list_col = list_col.push(
                text("No listening stats recorded yet. Play tracks for at least 15s to build your history.")
                    .size(12)
                    .color(TEXT_MUTED),
            );
        } else {
            for (i, item) in self.stats_top_tracks.iter().enumerate() {
                let tid = item.stats.track_id;
                let title = item
                    .title
                    .clone()
                    .unwrap_or_else(|| format!("Track #{tid}"));
                let artist = item
                    .artist
                    .clone()
                    .unwrap_or_else(|| "Unknown Artist".to_string());
                let t_mins = item.stats.total_played_ms / 60_000;
                list_col = list_col.push(
                    container(
                        row![
                            text(format!("#{}", i + 1))
                                .size(12)
                                .color(if i < 3 { accent } else { TEXT_MUTED })
                                .width(Length::Fixed(34.0)),
                            column![
                                text(title).size(13).color(TEXT_PRIMARY),
                                text(artist).size(11).color(TEXT_MUTED),
                            ]
                            .spacing(1)
                            .width(Length::Fill),
                            text(format!("{} plays · {}m", item.stats.play_count, t_mins))
                                .size(11)
                                .color(TEXT_MUTED),
                            button(text("Play").size(10))
                                .on_press(Message::PlayStatTrack {
                                    track_id: tid,
                                    play_next: false,
                                })
                                .style(theme::btn_accent)
                                .padding([4, 10]),
                            button(text("Next").size(10))
                                .on_press(Message::PlayStatTrack {
                                    track_id: tid,
                                    play_next: true,
                                })
                                .style(theme::btn_subtle)
                                .padding([4, 8]),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([8, 12])
                    .width(Length::Fill)
                    .style(theme::card_surface),
                );
            }
        }

        let content = column![
            row![
                text("Listening Stats").size(22).color(TEXT_PRIMARY),
                Space::new().width(Length::Fill),
                button(text("Refresh").size(11))
                    .on_press(Message::RefreshStats)
                    .style(theme::btn_subtle)
                    .padding([6, 12]),
            ]
            .align_y(Alignment::Center),
            cards,
            text("TOP 25 TRACKS").size(11).color(TEXT_MUTED),
            list_col,
        ]
        .spacing(12)
        .padding(16);

        container(scrollable(content).height(Length::Fill).style(theme::scrollable_style))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::panel_main)
            .into()
    }

    fn view_main(&self) -> Element<'_, Message> {
        let header_title = match &self.active_nav {
            ActiveNav::Feed => "Feed".to_string(),
            ActiveNav::Likes | ActiveNav::Studio | ActiveNav::Stats | ActiveNav::Settings => {
                "Likes".to_string()
            }
            ActiveNav::Playlist(pid) => self
                .loaded_playlists
                .get(pid)
                .or_else(|| self.playlists.iter().find(|p| p.id == *pid))
                .map(|p| p.title.clone())
                .unwrap_or_else(|| format!("Playlist #{pid}")),
            ActiveNav::Search => "Search SoundCloud".to_string(),
            ActiveNav::PasteUrl => self.resolved_title.clone(),
        };
        let tracks = self.current_source_tracks();
        let action_url = self.current_source_action_url();

        let header = row![
            column![
                text(header_title).size(22).color(TEXT_PRIMARY),
                text(format!(
                    "{} tracks{}",
                    tracks.len(),
                    if self.loading { " · Loading..." } else { "" }
                ))
                .size(12)
                .color(TEXT_MUTED),
            ]
            .spacing(2),
            Space::new().width(Length::Fill),
            button(text("Play").size(12))
                .on_press(Message::PlayFromActiveSource(None, false))
                .style(theme::btn_accent)
                .padding([7, 14]),
            button(text("True Shuffle").size(12))
                .on_press(Message::PlayFromActiveSource(None, true))
                .style(theme::btn_subtle)
                .padding([7, 12]),
            button(text("Merge").size(12))
                .on_press(Message::MergeActiveSource)
                .style(theme::btn_subtle)
                .padding([7, 10]),
            button(text("Refresh").size(12))
                .on_press(Message::RefreshActiveSource)
                .style(theme::btn_subtle)
                .padding([7, 10]),
            button(text("Open on SC").size(12))
                .on_press(Message::OpenActionWindow(
                    action_url,
                    "SoundCloud True Shuffle — SoundCloud".to_string(),
                ))
                .style(theme::btn_subtle)
                .padding([7, 10]),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let mut top_section = column![header].spacing(10);
        match self.active_nav {
            ActiveNav::Search => {
                top_section = top_section.push(
                    row![
                        text_input("Search tracks...", &self.search_query)
                            .on_input(Message::SearchInputChanged)
                            .on_submit(Message::SearchSubmitted)
                            .style(theme::input_dark)
                            .padding([8, 12]),
                        button(text("Search").size(12))
                            .on_press(Message::SearchSubmitted)
                            .style(theme::btn_accent)
                            .padding([8, 14]),
                    ]
                    .spacing(8),
                );
            }
            ActiveNav::PasteUrl => {
                top_section = top_section.push(
                    row![
                        text_input(
                            "Paste track, playlist, /s-... secret link, or /discover/sets/...",
                            &self.url_input,
                        )
                        .on_input(Message::UrlInputChanged)
                        .on_submit(Message::UrlSubmitted)
                        .style(theme::input_dark)
                        .padding([8, 12]),
                        button(text("Resolve").size(12))
                            .on_press(Message::UrlSubmitted)
                            .style(theme::btn_accent)
                            .padding([8, 14]),
                    ]
                    .spacing(8),
                );
            }
            _ => {}
        }

        let win = compute_visible_window(
            tracks.len(),
            TRACK_ROW_HEIGHT,
            self.main_scroll_y,
            self.main_viewport_h,
            OVERSCAN_ROWS,
        );
        let playing_id = self.current_track.as_ref().map(|t| t.id);

        let accent = theme::accent_color(self.settings.theme);
        let mut list_col = column![Space::new().height(win.top_spacer)].spacing(0);
        for (idx, track) in tracks[win.start..win.end].iter().enumerate() {
            let abs_idx = win.start + idx;
            let is_playing = playing_id == Some(track.id);
            let thumb: Element<'_, Message> = if let Some(raw) = track.artwork_url.as_deref()
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone()).width(38).height(38).into()
            } else {
                container(text(artwork_monogram(&track.title)).size(12).color(TEXT_MUTED))
                    .width(Length::Fixed(38.0))
                    .height(Length::Fixed(38.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(theme::artwork_placeholder)
                    .into()
            };

            let summary = track.transcoding_summary();
            let mut badges = row![].spacing(4);
            if !summary.has_native_playable
                && (summary.widevine_drm > 0 || summary.unsupported_drm > 0)
            {
                badges = badges.push(
                    container(text("Go+ DRM").size(9))
                        .padding([2, 5])
                        .style(|_| theme::badge_style(COLOR_WARNING)),
                );
            } else if track.is_preview() {
                badges = badges.push(
                    container(text("30s").size(9))
                        .padding([2, 5])
                        .style(|_| theme::badge_style(COLOR_WARNING)),
                );
            }

            let active_bar: Element<'_, Message> = if is_playing {
                container(Space::new().width(3).height(34))
                    .style(move |_| theme::active_bar_style(accent))
                    .into()
            } else {
                Space::new().width(3).height(34).into()
            };

            let row_content = row![
                active_bar,
                text(format!("{}", abs_idx + 1))
                    .size(12)
                    .color(if is_playing { accent } else { TEXT_MUTED })
                    .width(Length::Fixed(28.0)),
                thumb,
                button(
                    column![
                        text(truncate_chars(&track.title, 58))
                            .size(13)
                            .color(if is_playing { accent } else { TEXT_PRIMARY }),
                        text(truncate_chars(track.artist_name(), 42))
                            .size(11)
                            .color(TEXT_MUTED),
                    ]
                    .spacing(1),
                )
                .on_press(Message::PlayFromActiveSource(Some(track.id), false))
                .style(move |t, s| theme::btn_ghost(t, false, s))
                .padding([2, 6])
                .width(Length::Fill),
                badges,
                text(format_duration_ms(track.duration))
                    .size(11)
                    .color(TEXT_MUTED)
                    .width(Length::Fixed(46.0)),
                button(text("Next").size(10))
                    .on_press(Message::PlayNextTrack(track.clone()))
                    .style(theme::btn_subtle)
                    .padding([4, 7]),
                button(text("♡").size(12))
                    .on_press(Message::OpenActionWindow(
                        safe_track_url(track),
                        format!("SoundCloud — {}", track.title),
                    ))
                    .style(theme::btn_subtle)
                    .padding([4, 7]),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .padding([6, 10]);

            list_col = list_col.push(
                container(row_content)
                    .height(Length::Fixed(TRACK_ROW_HEIGHT))
                    .width(Length::Fill)
                    .style(move |t| theme::row_style(is_playing, t)),
            );
        }
        list_col = list_col.push(Space::new().height(win.bottom_spacer));

        let list_view: Element<'_, Message> = if tracks.is_empty() {
            container(
                text(if self.loading {
                    "Loading tracks..."
                } else {
                    "No tracks loaded yet. Sign in, search, or paste a SoundCloud URL."
                })
                .size(13)
                .color(TEXT_MUTED),
            )
            .padding(24)
            .into()
        } else {
            scrollable(list_col)
                .height(Length::Fill)
                .style(theme::scrollable_style)
                .on_scroll(Message::MainListScrolled)
                .into()
        };

        container(column![top_section, list_view].spacing(14).padding(16))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::panel_main)
            .into()
    }

    fn view_queue_panel(&self) -> Element<'_, Message> {
        let mut source_chips = row![].spacing(4);
        for (src, label) in self.queue.active_sources() {
            source_chips = source_chips.push(
                button(text(format!("{label} ×")).size(10))
                    .on_press(Message::RemoveMergedSource(src.clone()))
                    .style(theme::btn_subtle)
                    .padding([2, 6]),
            );
        }

        let header = row![
            text("Queue").size(15).color(TEXT_PRIMARY),
            container(text(format!("R{}", self.queue.round())).size(10))
                .padding([2, 5])
                .style(|_| theme::badge_style(COLOR_SUCCESS)),
            Space::new().width(Length::Fill),
            button(text(if self.live_sync_pending > 0 { "Sync..." } else { "Sync" }).size(10))
                .on_press(Message::SyncQueueNow)
                .style(theme::btn_subtle)
                .padding([4, 7]),
            button(text("Reshuffle").size(10))
                .on_press(Message::ReshuffleQueue)
                .style(theme::btn_subtle)
                .padding([4, 7]),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let tabs = row![
            button(text(format!("Queue ({})", self.queue.len())).size(11))
                .on_press(Message::SetQueueTab(QueueTab::Queue))
                .style(move |t, s| theme::btn_ghost(t, self.queue_tab == QueueTab::Queue, s))
                .padding([5, 8]),
            button(text(format!("History ({})", self.queue.history().len())).size(11))
                .on_press(Message::SetQueueTab(QueueTab::History))
                .style(move |t, s| theme::btn_ghost(t, self.queue_tab == QueueTab::History, s))
                .padding([5, 8]),
        ]
        .spacing(6);

        let list_body: Element<'_, Message> = match self.queue_tab {
            QueueTab::Queue => {
                let filtered = self.queue.filtered_indices(&self.queue_search);
                let win = compute_visible_window(
                    filtered.len(),
                    QUEUE_ROW_HEIGHT,
                    self.queue_scroll_y,
                    self.queue_viewport_h,
                    OVERSCAN_ROWS,
                );
                let cur_idx = self.queue.current_index();
                let mut col = column![Space::new().height(win.top_spacer)].spacing(0);
                for &q_idx in &filtered[win.start..win.end] {
                    let Some(track) = self.queue.track_at(q_idx) else {
                        continue;
                    };
                    let is_current = cur_idx == Some(q_idx);
                    let slot_widget: Element<'_, Message> = if self.editing_slot == Some(q_idx) {
                        text_input("#", &self.slot_edit_value)
                            .on_input(Message::SlotEditChanged)
                            .on_submit(Message::CommitSlotEdit)
                            .width(Length::Fixed(42.0))
                            .padding([2, 4])
                            .style(theme::input_dark)
                            .into()
                    } else {
                        button(text(format!("#{}", q_idx + 1)).size(10).color(
                            if is_current {
                                theme::accent_color(self.settings.theme)
                            } else {
                                TEXT_MUTED
                            },
                        ))
                        .on_press(Message::StartSlotEdit(q_idx))
                        .style(move |t, s| theme::btn_ghost(t, is_current, s))
                        .padding([2, 4])
                        .width(Length::Fixed(42.0))
                        .into()
                    };

                    let up_target = q_idx.saturating_sub(1);
                    let down_target = (q_idx + 1).min(self.queue.len().saturating_sub(1));
                    let accent = theme::accent_color(self.settings.theme);
                    let q_bar: Element<'_, Message> = if is_current {
                        container(Space::new().width(3).height(28))
                            .style(move |_| theme::active_bar_style(accent))
                            .into()
                    } else {
                        Space::new().width(3).height(28).into()
                    };

                    let item_row = row![
                        q_bar,
                        slot_widget,
                        button(
                            column![
                                text(truncate_chars(&track.title, 28))
                                    .size(11)
                                    .color(if is_current { accent } else { TEXT_PRIMARY }),
                                text(truncate_chars(track.artist_name(), 24))
                                    .size(10)
                                    .color(TEXT_MUTED),
                            ]
                            .spacing(1),
                        )
                        .on_press(Message::PlayTrackInQueue(q_idx))
                        .style(move |t, s| theme::btn_ghost(t, false, s))
                        .padding([2, 4])
                        .width(Length::Fill),
                        button(text("↑").size(10))
                            .on_press(Message::MoveQueueItem(q_idx, up_target))
                            .style(theme::btn_subtle)
                            .padding([2, 5]),
                        button(text("↓").size(10))
                            .on_press(Message::MoveQueueItem(q_idx, down_target))
                            .style(theme::btn_subtle)
                            .padding([2, 5]),
                        button(text("×").size(10))
                            .on_press(Message::RemoveQueueItem(q_idx))
                            .style(theme::btn_subtle)
                            .padding([2, 5]),
                    ]
                    .spacing(3)
                    .align_y(Alignment::Center)
                    .padding([4, 6]);

                    col = col.push(
                        container(item_row)
                            .height(Length::Fixed(QUEUE_ROW_HEIGHT))
                            .width(Length::Fill)
                            .style(move |t| theme::row_style(is_current, t)),
                    );
                }
                col = col.push(Space::new().height(win.bottom_spacer));
                scrollable(col)
                    .height(Length::Fill)
                    .style(theme::scrollable_style)
                    .on_scroll(Message::QueueListScrolled)
                    .into()
            }
            QueueTab::History => {
                let mut col = column![].spacing(4);
                for &id in self.queue.history().iter().rev().take(80) {
                    if let Some(track) = self.queue.track_by_id(id) {
                        col = col.push(
                            container(
                                column![
                                    text(truncate_chars(&track.title, 30))
                                        .size(11)
                                        .color(TEXT_PRIMARY),
                                    text(truncate_chars(track.artist_name(), 26))
                                        .size(10)
                                        .color(TEXT_MUTED),
                                ]
                                .spacing(1),
                            )
                            .padding([5, 8])
                            .width(Length::Fill)
                            .style(theme::card_surface),
                        );
                    }
                }
                scrollable(col)
                    .height(Length::Fill)
                    .style(theme::scrollable_style)
                    .into()
            }
        };

        let content = column![
            header,
            source_chips,
            tabs,
            text_input("Filter queue...", &self.queue_search)
                .on_input(Message::QueueSearchChanged)
                .style(theme::input_dark)
                .padding([6, 8]),
            list_body,
            row![
                button(text("Save on SC").size(11))
                    .on_press(Message::OpenActionWindow(
                        "https://soundcloud.com/you/sets".to_string(),
                        "SoundCloud True Shuffle — Playlists".to_string(),
                    ))
                    .style(theme::btn_subtle)
                    .width(Length::Fill)
                    .padding([6, 8]),
                button(text("Export").size(11))
                    .on_press(Message::ExportQueuePermalinks)
                    .style(theme::btn_subtle)
                    .padding([6, 10]),
            ]
            .spacing(6),
        ]
        .spacing(8)
        .padding(12)
        .height(Length::Fill);

        container(content)
            .width(Length::Fixed(316.0))
            .height(Length::Fill)
            .style(theme::panel_sidebar)
            .into()
    }

    fn view_player_bar(&self) -> Element<'_, Message> {
        let tel = self.engine.as_ref().map(AudioEngine::telemetry);
        let playing = tel.is_some_and(|t| t.playing);
        let pos_secs = tel
            .map(|t| self.current_position_secs(t.active_position_secs))
            .unwrap_or(0.0);
        let dur_secs = self
            .current_track
            .as_ref()
            .map(|t| t.duration as f64 / 1000.0)
            .unwrap_or(0.0);
        let progress = if dur_secs > 0.0 {
            (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let accent = theme::accent_color(self.settings.theme);
        let now_art: Element<'_, Message> = if let Some(track) = &self.current_track
            && let Some(raw) = track.artwork_url.as_deref()
            && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
        {
            image(handle.clone()).width(56).height(56).into()
        } else {
            let label = self
                .current_track
                .as_ref()
                .map(|t| artwork_monogram(&t.title))
                .unwrap_or_else(|| "SC".to_string());
            container(text(label).size(16).color(TEXT_MUTED))
                .width(Length::Fixed(56.0))
                .height(Length::Fixed(56.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
        };

        let bar_title = self
            .current_track
            .as_ref()
            .map(|t| truncate_chars(&t.title, 26))
            .unwrap_or_else(|| "Nothing playing".to_string());
        let bar_artist = self
            .current_track
            .as_ref()
            .map(|t| truncate_chars(t.artist_name(), 24))
            .unwrap_or_else(|| "Select a track or playlist".to_string());

        let left = row![
            now_art,
            column![
                text(bar_title).size(13).color(TEXT_PRIMARY),
                text(bar_artist).size(11).color(TEXT_MUTED),
            ]
            .spacing(2)
            .width(Length::Fixed(180.0)),
            button(
                canvas(TransportIcon {
                    kind: IconKind::Heart,
                    color: TEXT_PRIMARY,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::OpenActionWindow(
                self.current_track
                    .as_ref()
                    .map(safe_track_url)
                    .unwrap_or_else(|| "https://soundcloud.com".to_string()),
                "SoundCloud True Shuffle — Like Track".to_string(),
            ))
            .style(theme::btn_subtle)
            .padding([7, 9]),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let curve_name = match self.settings.crossfade_curve {
            CrossfadeCurve::Smooth => "Smooth",
            CrossfadeCurve::Clean => "Clean",
            CrossfadeCurve::Dj => "DJ",
            CrossfadeCurve::CustomBezier { .. } => "Bezier",
        };
        let shuffle_on = self.queue.shuffle_enabled();
        let xfade_on = self.settings.crossfade_enabled;
        let standby_ready = self.standby_track_id.is_some();

        let standby_pill: Element<'_, Message> = if standby_ready {
            container(
                row![
                    container(Space::new().width(6).height(6)).style(|_| container::Style {
                        background: Some(COLOR_SUCCESS.into()),
                        border: iced::Border {
                            radius: 3.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                    text("Ready").size(9).color(COLOR_SUCCESS),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .padding([2, 6])
            .style(|_| theme::badge_style(COLOR_SUCCESS))
            .into()
        } else {
            Space::new().width(0).into()
        };

        let transport = row![
            button(
                canvas(TransportIcon {
                    kind: IconKind::Shuffle,
                    color: if shuffle_on { accent } else { TEXT_MUTED },
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::ToggleShuffle)
            .style(move |t, s| theme::btn_ghost(t, shuffle_on, s))
            .padding([6, 8]),
            button(
                canvas(TransportIcon {
                    kind: IconKind::Prev,
                    color: TEXT_PRIMARY,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::PrevPressed)
            .style(theme::btn_subtle)
            .padding([6, 10]),
            button(
                canvas(TransportIcon {
                    kind: if playing {
                        IconKind::Pause
                    } else {
                        IconKind::Play
                    },
                    color: theme::BG_BASE,
                })
                .width(Length::Fixed(16.0))
                .height(Length::Fixed(16.0)),
            )
            .on_press(Message::TogglePlayPause)
            .style(theme::btn_accent)
            .padding([7, 16]),
            button(
                canvas(TransportIcon {
                    kind: IconKind::Next,
                    color: TEXT_PRIMARY,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::NextPressed)
            .style(theme::btn_subtle)
            .padding([6, 10]),
            button(text(if xfade_on { "Xfade ON" } else { "Xfade OFF" }).size(10))
                .on_press(Message::ToggleCrossfade)
                .style(move |t, s| theme::btn_ghost(t, xfade_on, s))
                .padding([4, 8]),
            button(text(curve_name).size(10))
                .on_press(Message::CycleCrossfadeCurve)
                .style(theme::btn_subtle)
                .padding([4, 8]),
            standby_pill,
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let wave = canvas(WaveformScrubber {
            bars: &self.current_waveform,
            progress,
            on_seek: Message::SeekFraction,
        })
        .width(Length::Fill)
        .height(Length::Fixed(30.0));

        let center = column![
            transport,
            row![
                text(format_duration_secs(pos_secs))
                    .size(10)
                    .color(TEXT_MUTED)
                    .width(Length::Fixed(38.0)),
                wave,
                text(format_duration_secs(dur_secs))
                    .size(10)
                    .color(TEXT_MUTED)
                    .width(Length::Fixed(38.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        let eq_label = format!("EQ: {}", self.settings.eq.preset_name);
        let mini_open = self.mini_window.is_some();
        let mut right = row![].spacing(6).align_y(Alignment::Center);
        if let Some(sleep_txt) = self.sleep_badge_text() {
            right = right.push(
                button(text(sleep_txt).size(10))
                    .on_press(Message::SelectNav(ActiveNav::Studio))
                    .style(|_, _| button::Style {
                        background: Some(iced::Color { a: 0.18, ..COLOR_SUCCESS }.into()),
                        text_color: COLOR_SUCCESS,
                        border: iced::Border {
                            color: iced::Color { a: 0.45, ..COLOR_SUCCESS },
                            width: 1.0,
                            radius: 5.0.into(),
                        },
                        ..Default::default()
                    })
                    .padding([4, 7]),
            );
        }
        right = right
            .push(
                button(text(eq_label).size(10))
                    .on_press(Message::CycleEqPreset)
                    .style(theme::btn_subtle)
                    .padding([5, 8]),
            )
            .push(
                button(text(if self.muted { "Unmute" } else { "Mute" }).size(10))
                    .on_press(Message::ToggleMute)
                    .style(theme::btn_subtle)
                    .padding([5, 8]),
            )
            .push(
                slider(0.0..=1.0, self.settings.volume, Message::VolumeChanged)
                    .step(0.01_f32)
                    .style(theme::slider_style)
                    .width(Length::Fixed(80.0)),
            )
            .push(
                button(text("Mini").size(10))
                    .on_press(Message::ToggleMiniPlayer)
                    .style(move |t, s| theme::btn_ghost(t, mini_open, s))
                    .padding([5, 8]),
            )
            .push(
                button(text("Queue").size(10))
                    .on_press(Message::ToggleQueuePanel)
                    .style(move |t, s| theme::btn_ghost(t, self.show_queue, s))
                    .padding([5, 8]),
            );

        let bar = row![left, center, right]
            .spacing(16)
            .align_y(Alignment::Center)
            .padding([10, 14]);

        container(bar)
            .height(Length::Fixed(92.0))
            .width(Length::Fill)
            .style(move |t| {
                let mut st = theme::panel_player_bar(t);
                st.border.color = BORDER_SUBTLE;
                st
            })
            .into()
    }
}

async fn fetch_initial_data() -> (
    Option<UserProfile>,
    Vec<Playlist>,
    Vec<Track>,
    Vec<Track>,
    Option<String>,
) {
    let store = KeyringCredentialStore::default();
    let mut client = match ScClient::new(store) {
        Ok(c) => c,
        Err(err) => return (None, vec![], vec![], vec![], Some(err.to_string())),
    };
    if !client.session().is_logged_in() {
        return (None, vec![], vec![], vec![], None);
    }
    let me = match client.get_me().await {
        Ok(u) => u,
        Err(err) => return (None, vec![], vec![], vec![], Some(err.to_string())),
    };
    let playlists = client
        .fetch_user_playlists_page(me.id, None, 50)
        .await
        .map(|p| p.items)
        .unwrap_or_default();
    let likes = client.fetch_all_likes(me.id, 10).await.unwrap_or_default();
    let feed = client
        .fetch_feed_page(None, 50)
        .await
        .map(|p| p.items)
        .unwrap_or_default();
    (Some(me), playlists, likes, feed, None)
}

fn sync_source_task(source: SourceId, me_id: u64, secret: Option<String>) -> Task<Message> {
    let source_for_msg = source.clone();
    Task::perform(
        async move {
            let mut client = ScClient::new(KeyringCredentialStore::default())
                .map_err(|e| e.to_string())?;
            match source {
                SourceId::Likes => client
                    .fetch_all_likes(me_id, 10)
                    .await
                    .map_err(|e| e.to_string()),
                SourceId::Feed => client
                    .fetch_feed_page(None, 50)
                    .await
                    .map(|p| p.items)
                    .map_err(|e| e.to_string()),
                SourceId::Playlist(pid) => client
                    .fetch_playlist_full(pid, secret.as_deref())
                    .await
                    .map(|p| p.tracks)
                    .map_err(|e| e.to_string()),
                _ => Ok(Vec::new()),
            }
        },
        move |result| Message::LiveSyncFinished {
            source: source_for_msg,
            result,
        },
    )
}

fn resolve_stream_task(track: Track, for_standby: bool, generation: u64) -> Task<Message> {
    Task::perform(
        async move {
            let mut client = ScClient::new(KeyringCredentialStore::default())
                .map_err(|e| e.to_string())?;
            let streams = client
                .resolve_playable_streams(&track, StreamPreference::Auto)
                .await
                .map_err(|e| e.to_string())?;
            let stream = streams
                .into_iter()
                .next()
                .ok_or_else(|| format!("No native stream for '{}'", track.title))?;
            Ok::<_, String>((track, stream))
        },
        move |res| match res {
            Ok((track, stream)) => Message::StreamResolved {
                track,
                stream,
                for_standby,
                generation,
            },
            Err(err) => Message::ApiError(err),
        },
    )
}

fn fetch_waveform_task(http: reqwest::Client, track: Track) -> Task<Message> {
    let Some(wf_url) = track.waveform_url.clone() else {
        return Task::none();
    };
    let tid = track.id;
    Task::perform(
        async move {
            let text = http.get(&wf_url).send().await.ok()?.text().await.ok()?;
            parse_and_downsample_waveform(&text, WAVEFORM_BARS)
        },
        move |bars_opt| Message::WaveformLoaded {
            track_id: tid,
            bars: bars_opt.unwrap_or_else(default_waveform),
        },
    )
}

fn fetch_artwork_task(
    http: reqwest::Client,
    storage: Option<Arc<Mutex<AppStorage>>>,
    url: String,
) -> Task<Message> {
    Task::perform(
        async move {
            if let Some(st) = &storage
                && let Ok(guard) = st.lock()
                && let Ok(Some(bytes)) = guard.artwork.get(&guard.db, &url, now_unix())
            {
                return (url, Some(bytes));
            }
            let bytes = match http.get(&url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    resp.bytes().await.ok().map(|b| b.to_vec())
                }
                _ => None,
            };
            if let Some(data) = bytes.as_ref()
                && let Some(st) = &storage
                && let Ok(guard) = st.lock()
            {
                let _ = guard.artwork.put(&guard.db, &url, data, now_unix());
            }
            (url, bytes)
        },
        |(url, bytes)| Message::ArtworkLoaded { url, bytes },
    )
}

fn safe_track_url(track: &Track) -> String {
    if track.permalink_url.starts_with("https://soundcloud.com")
        || track.permalink_url.starts_with("https://www.soundcloud.com")
    {
        track.permalink_url.clone()
    } else {
        "https://soundcloud.com".to_string()
    }
}

fn format_duration_ms(ms: u64) -> String {
    format_duration_secs(ms as f64 / 1000.0)
}

fn format_duration_secs(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn artwork_monogram(s: &str) -> String {
    s.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "SC".to_string())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_utf8_strings_safely() {
        assert_eq!(truncate_chars("Hello", 10), "Hello");
        assert_eq!(truncate_chars("Hello", 5), "Hello");
        assert_eq!(truncate_chars("Hello World", 6), "Hello…");
        assert_eq!(truncate_chars("Übermäßige Lautstärke", 6), "Überm…");
        assert_eq!(truncate_chars("テスト曲名", 4), "テスト…");
        assert_eq!(truncate_chars("abc", 0), "");
    }

    #[test]
    fn virtualized_window_caps_rows_for_10000_tracks() {
        let total = 10_000usize;
        for scroll_y in [0.0, 27_000.0, 270_000.0, 540_000.0] {
            let win =
                compute_visible_window(total, TRACK_ROW_HEIGHT, scroll_y, 700.0, OVERSCAN_ROWS);
            let rendered = win.end - win.start;
            assert!(
                rendered <= 45,
                "scroll_y={scroll_y} rendered {rendered} rows (expected <= 45)"
            );
            let reconstructed =
                win.top_spacer + rendered as f32 * TRACK_ROW_HEIGHT + win.bottom_spacer;
            let expected = total as f32 * TRACK_ROW_HEIGHT;
            assert!((reconstructed - expected).abs() < 1.0);
        }
    }
}

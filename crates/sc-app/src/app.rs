use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iced::futures::stream;
use iced::widget::scrollable::Viewport;
use iced::widget::{
    Space, button, canvas, column, container, image, mouse_area, pick_list, row, scrollable,
    slider, stack, text, text_input, toggler, tooltip,
};
use iced::{
    Alignment, ContentFit, Element, Length, Size, Subscription, Task, Theme, event, keyboard,
    mouse, time, window,
};
use sc_api::ScClient;
use sc_audio::{AudioEngine, AudioSource};
use sc_auth::KeyringCredentialStore;
use sc_auth::helper::{InteractiveAuthLauncher, WindowsWebViewHelperLauncher};
use sc_model::{
    AppLanguage, AppSettings, AutoLevelStats, AutoLevelTarget, BlocklistEntry, BlocklistKind, CrossfadeCurve,
    CrossfadePreset, DjArchetype, DjTalkFrequency, DjVoiceId, DjVoiceModel, DrmPolicy,
    EqSettings, ListeningSummary, Playlist, ResolvedResource, SavedEqPreset, SavedMix,
    SavedMixSource, SavedMixSourceKind, StreamPreference, ThemeMode, TopTrackStat, Track,
    TrackPlayStats, UserProfile, builtin_crossfade_presets, builtin_eq_presets,
    parse_clean_track_metadata,
};
use sc_platform::{MediaNowPlaying, PlatformEvent, PlatformHandle};
use sc_scripts::protocol::{
    ActionLocation, CompanionArtwork, CompanionDiagnosticsSnapshot, CompanionLookupKind,
    CompanionLookupRequest, CompanionLookupResult, CompanionSearchRequest, ScriptAudioLevels,
    ScriptCommand, ScriptCrossfadeInfo, ScriptEqInfo, ScriptEqPresetInfo, ScriptEvent,
    ScriptManagerUiSnapshot, ScriptPlaylistInfo, ScriptSettingKind, ScriptSettingValue,
    ScriptStateSnapshot, ScriptStatsInfo, ScriptSyncedLyricLine, ScriptTopTrackStat,
    ScriptTrackEnrichment, ScriptTrackInfo, is_valid_soundcloud_resolve_url,
    validate_script_shortcut,
};
use sc_scripts::runtime::{ScriptManagerHandle, install_example_scripts};
use sc_scripts::server::{CompanionServerExtras, CompanionServerHandle, generate_api_token};
use sc_shuffle::{
    DjAnnounceReason, DjChapterKind, DjRadioLibrary, DjRadioSession, DjScriptGenerator, SourceId,
    TrueShuffleQueue,
};
use sc_storage::AppStorage;

use crate::anim::EasedValue;
use crate::artwork::{
    ArtworkMemoryCache, artwork_fallback_urls, extract_dominant_color, is_valid_image_bytes,
    large_artwork_url, thumbnail_url,
};
use crate::bezier_editor::{BezierEditor, handles_for_curve};
use crate::dj_voice_client::{DjVoiceClient, DjVoiceStatus};
use crate::drm_deck::{DrmDeck, DrmTelemetry};
use crate::eq_editor::EqCurveEditor;
use crate::i18n;
use crate::icons::{
    IconKind, NavIcon, NavIconKind, PlayingBarsIcon, TransportIcon, UiIcon, UiIconKind,
    brand_logo_handle,
};
use crate::theme::{self, FONT_BOLD, FONT_MEDIUM, FONT_REGULAR, FONT_SEMIBOLD};
use crate::updater::{
    APP_VERSION, ApplyOutcome, RELEASES_PAGE_URL, ReleaseInfo, StagedUpdate,
    UPDATE_CHECK_INTERVAL_SECS, UPDATE_PROGRESS_UNKNOWN, UPDATE_PROGRESS_VERIFYING,
    UpdateCheckOutcome, apply_staged_update, check_latest_release, download_and_verify_update,
};
use crate::waveform::{
    WAVEFORM_BARS, WaveformScrubber, default_waveform, parse_and_downsample_waveform,
};

const TRACK_ROW_HEIGHT: f32 = 50.0;
const QUEUE_ROW_HEIGHT: f32 = 50.0;
const COLLAPSED_SIDEBAR_W: f32 = 68.0;
const OVERSCAN_ROWS: usize = 6;
const DEFAULT_VIEWPORT_HEIGHT: f32 = 620.0;
const MAX_CUSTOM_PRESETS: usize = 20;
const LIVE_SYNC_INTERVAL_SECS: u64 = 300;
const MAX_SCRIPT_COMMANDS_PER_SOURCE_PER_TICK: usize = 32;
const MAX_PENDING_SCRIPT_CMDS: usize = 1024;
const MAX_SCRIPT_SNAPSHOT_QUEUE: usize = 500;
const MAX_SCRIPT_SNAPSHOT_HISTORY: usize = 100;
const MAX_SCRIPT_SNAPSHOT_LIKES: usize = 500;
const MAX_SCRIPT_SNAPSHOT_PLAYLISTS: usize = 200;
const MAX_SCRIPT_SNAPSHOT_FEED: usize = 200;
const MAX_SCRIPT_SNAPSHOT_WAVEFORM: usize = 256;
const MAX_SCRIPT_SNAPSHOT_TOP_TRACKS: usize = 50;
const MAX_SCRIPT_SNAPSHOT_PLAYLIST_TRACKS_MAP: usize = 20;
const MAX_SCRIPT_SNAPSHOT_TRACKS_PER_PLAYLIST: usize = 250;
const MAX_SCRIPT_QUEUE_APPEND: usize = 500;
const MAX_SCRIPT_SEARCH_CACHE: usize = 500;
const MAX_LOADED_PLAYLISTS: usize = 32;
const MAX_SCRIPT_LOADING_PLAYLISTS: usize = 8;
const MAX_WAVEFORM_BODY_BYTES: usize = 512 * 1024;
const MAX_ARTWORK_BODY_BYTES: usize = 8 * 1024 * 1024;
const DB_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30 * 60);
const MAX_SCRIPT_CLIPBOARD_BYTES: usize = 16 * 1024;
const SCRIPT_PROGRESS_PUSH_INTERVAL: Duration = Duration::from_secs(1);
const SCRIPT_AUDIO_LEVELS_INTERVAL: Duration = Duration::from_millis(180);
const COMPANION_DIAGNOSTICS_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const SCRIPT_UI_REFRESH_INTERVAL: Duration = Duration::from_millis(500);
const DEFAULT_SCRIPT_API_PORT: u16 = 38471;
const MAX_CONSECUTIVE_AUTO_SKIPS: u32 = 5;
const ACTIVE_LOAD_WATCHDOG: Duration = Duration::from_secs(25);
const DRM_STARTUP_WATCHDOG: Duration = Duration::from_secs(20);
const DRM_STALL_WATCHDOG: Duration = Duration::from_secs(15);

type PlaybackApiClient = Arc<tokio::sync::Mutex<Option<ScClient<KeyringCredentialStore>>>>;

fn new_playback_api_client() -> PlaybackApiClient {
    Arc::new(tokio::sync::Mutex::new(
        ScClient::new(KeyringCredentialStore::default()).ok(),
    ))
}

fn invalidate_playback_stream_cache(
    client: PlaybackApiClient,
    rt: Option<&tokio::runtime::Handle>,
    track_id: u64,
) {
    if let Ok(mut guard) = client.try_lock() {
        if let Some(c) = guard.as_mut() {
            c.invalidate_stream_cache(track_id);
        }
        return;
    }
    if let Some(handle) = rt {
        handle.spawn(async move {
            let mut guard = client.lock().await;
            if let Some(c) = guard.as_mut() {
                c.invalidate_stream_cache(track_id);
            }
        });
    }
}

fn is_native_load_pending(
    active_stream_loading_gen: Option<u64>,
    pending_load_baseline: Option<u64>,
) -> bool {
    active_stream_loading_gen.is_some() || pending_load_baseline.is_some()
}

fn can_auto_skip_on_error(auto_advance: bool, consecutive_errors: u32, queue_len: usize) -> bool {
    auto_advance && consecutive_errors < MAX_CONSECUTIVE_AUTO_SKIPS && queue_len > 1
}

fn should_mark_playback_progressed(playing: bool, pos_secs: f64) -> bool {
    playing && pos_secs > 1.5
}

fn should_restart_on_play(
    load_seq: u64,
    loaded_track_id: Option<u64>,
    current_track_id: u64,
    decoder_eof: bool,
    deck_drained: bool,
    decoder_failed: bool,
    near_end: bool,
) -> bool {
    load_seq == 0
        || loaded_track_id != Some(current_track_id)
        || (decoder_eof && deck_drained)
        || decoder_failed
        || near_end
}

fn varispeed_crossfade_check(
    configured_secs: f32,
    remaining_source_secs: f64,
    dur_source_secs: f64,
    playback_speed: f32,
) -> Option<f32> {
    let speed = playback_speed.clamp(0.5, 1.75) as f64;
    let remaining_wall = remaining_source_secs / speed;
    let dur_wall = dur_source_secs / speed;
    if remaining_wall > configured_secs as f64 || remaining_wall <= 0.25 {
        return None;
    }
    compute_effective_crossfade_secs(configured_secs, remaining_wall, dur_wall)
}

fn native_preload_window_secs(crossfade_duration_secs: f32, playback_speed: f32) -> f64 {
    let speed = (playback_speed.clamp(0.5, 1.75) as f64).max(1.0);
    (crossfade_duration_secs as f64 + 15.0).max(20.0) * speed
}

fn estimate_lyric_scroll_y(
    lines: &[ScriptSyncedLyricLine],
    active_idx: usize,
    large: bool,
    viewport_width: f32,
) -> f32 {
    let (font_sz, pad_v, spacing, anchor_offset, horiz_overhead) = if large {
        (17.0_f32, 16.0_f32, 6.0_f32, 140.0_f32, 48.0_f32)
    } else {
        (12.5_f32, 10.0_f32, 3.0_f32, 100.0_f32, 36.0_f32)
    };
    let usable_w = (viewport_width - horiz_overhead).max(120.0);
    let mut y = if large { 24.0_f32 } else { 8.0_f32 };
    for line in lines.iter().take(active_idx) {
        let chars_per_line = (usable_w / (font_sz * 0.56)).max(12.0);
        let char_count = line.text.trim().chars().count().max(1) as f32;
        let wrapped_lines = (char_count / chars_per_line).ceil().max(1.0);
        y += wrapped_lines * (font_sz * 1.35) + pad_v + spacing;
    }
    (y - anchor_offset).max(0.0)
}

fn is_stale_standby_response(
    for_standby: bool,
    request_id: u64,
    active_request_id: u64,
    generation: u64,
    active_generation: u64,
) -> bool {
    for_standby && (request_id != active_request_id || generation != active_generation)
}

fn is_preload_deferred_error(err: &sc_audio::AudioError) -> bool {
    matches!(err, sc_audio::AudioError::Device(msg) if msg.contains("transition active"))
}

fn compute_effective_crossfade_secs(
    configured_secs: f32,
    remaining_secs: f64,
    dur_secs: f64,
) -> Option<f32> {
    if dur_secs < 2.0 || !remaining_secs.is_finite() || !dur_secs.is_finite() {
        return None;
    }
    let eff = (configured_secs as f64)
        .min(remaining_secs - 0.1)
        .min(dur_secs * 0.5)
        .max(0.1) as f32;
    (eff >= 0.25).then_some(eff)
}

fn should_trigger_sleep_eot(
    sleep_choice: SleepTimerChoice,
    remaining_secs: f64,
    dur_secs: f64,
    decoder_eof_drained: bool,
) -> bool {
    sleep_choice == SleepTimerChoice::EndOfTrack
        && (decoder_eof_drained || (dur_secs > 0.0 && remaining_secs <= 0.25))
}

fn should_trigger_native_eof(
    remaining_secs: f64,
    dur_secs: f64,
    decoder_eof_drained: bool,
) -> bool {
    decoder_eof_drained || (dur_secs > 0.0 && remaining_secs <= 0.05)
}

fn is_swap_rejected(swap_baseline_rejected: Option<u64>, standby_rejected: u64) -> bool {
    swap_baseline_rejected.is_some_and(|b| standby_rejected > b)
}

fn is_swap_watchdog_tripped(
    expected_playing: bool,
    swap_baseline_xfades: Option<u64>,
    swap_baseline_preempts: Option<u64>,
    crossfade_active: bool,
    elapsed: Option<Duration>,
    xfade_duration_secs: f32,
) -> bool {
    if !expected_playing {
        return false;
    }
    let Some(elapsed) = elapsed else {
        return false;
    };
    let xfade_tripped = swap_baseline_xfades.is_some()
        && !crossfade_active
        && elapsed >= Duration::from_secs_f32(xfade_duration_secs + 3.0);
    let preempt_tripped = swap_baseline_preempts.is_some() && elapsed >= Duration::from_secs(2);
    xfade_tripped || preempt_tripped
}

enum UpdateStage {
    Idle,
    Downloading,
    ReadyToInstall(StagedUpdate),
    Installing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveNav {
    Feed,
    Likes,
    DjRadio,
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
    NowPlaying,
    Lyrics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingStep {
    Appearance,
    DjVoice,
    Account,
}

static QUEUE_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

fn lyrics_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("lyrics-panel-scroll")
}

fn fullscreen_lyrics_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("fullscreen-lyrics-scroll")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    Native,
    DrmWebView,
}

#[derive(Debug, Clone)]
enum PlaybackNotice {
    DrmProtected(Track),
    StreamError { track: Track, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistLoadAction {
    ViewOnly,
    Merge,
    Play { force_shuffle: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSort {
    Default,
    TitleAsc,
    TitleDesc,
    DurationAsc,
    DurationDesc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSortColumn {
    Default,
    Title,
    Duration,
}

fn omnibar_id() -> iced::widget::Id {
    iced::widget::Id::new("omnibar-input")
}

fn list_filter_id() -> iced::widget::Id {
    iced::widget::Id::new("list-filter-input")
}

fn main_list_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("main-track-scroll")
}

fn queue_list_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("queue-list-scroll")
}

#[derive(Debug, Clone)]
pub enum ContextMenuTarget {
    Track(Track),
    QueueItem {
        index: usize,
        track: Track,
        min_movable: usize,
        max_index: usize,
    },
    HistoryTrack(Track),
    Playlist {
        id: u64,
        title: String,
        url: String,
    },
    StatTrack {
        track_id: u64,
        title: String,
        url: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct ContextMenuState {
    target: ContextMenuTarget,
    pos: iced::Point,
}

static LAST_CURSOR_POS: AtomicU64 = AtomicU64::new(0);
static MAIN_WINDOW_ID: Mutex<Option<window::Id>> = Mutex::new(None);

fn store_cursor_pos(pos: iced::Point) {
    let packed = ((pos.x.to_bits() as u64) << 32) | (pos.y.to_bits() as u64);
    LAST_CURSOR_POS.store(packed, Ordering::Relaxed);
}

fn load_cursor_pos() -> iced::Point {
    let packed = LAST_CURSOR_POS.load(Ordering::Relaxed);
    let x = f32::from_bits((packed >> 32) as u32);
    let y = f32::from_bits(packed as u32);
    iced::Point::new(x, y)
}

#[derive(Debug, Clone)]
pub enum Message {
    RuntimeReady(tokio::runtime::Handle),
    Tick,
    AnimFrame(Instant),
    MainWindowOpened(window::Id),
    MiniWindowOpened(window::Id),
    MainWindowRawId(u64),
    MiniWindowRawId(u64),
    WindowCloseRequested(window::Id),
    WindowResized(window::Id, Size),
    MainMaximizedChanged(bool),
    DragWindow,
    DragResizeWindow(window::Direction),
    MinimizeWindow,
    ToggleMaximizeWindow,
    ToggleFullscreenWindow,
    CloseMainWindow,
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
        action: PlaylistLoadAction,
    },
    PlaylistLoadFailed {
        playlist_id: u64,
        error: String,
    },
    PlayPlaylistById(u64, bool),
    OpenContextMenu(ContextMenuTarget),
    CloseContextMenu,
    CopyToClipboard(String),
    SearchFinished(Result<Vec<Track>, String>),
    UrlResolved(Result<ResolvedResource, String>),
    OmnibarChanged(String),
    OmnibarSubmitted,
    FocusOmnibar,
    ToggleListFilter,
    ListFilterChanged(String),
    CycleTrackSort(TrackSortColumn),
    OpenNowPlayingPanel,
    ToggleXfadeSaveRow,
    DragMiniWindow,
    CloseMiniWindow,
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
        streams: Vec<sc_model::ResolvedStream>,
        for_standby: bool,
        generation: u64,
        request_id: u64,
    },
    StreamResolveFailed {
        track: Track,
        for_standby: bool,
        generation: u64,
        request_id: u64,
        drm_only: bool,
        error: String,
    },
    DismissPlaybackNotice,
    RetryTrack(Track),
    WaveformLoaded {
        track_id: u64,
        bars: Vec<f32>,
    },
    ArtworkLoaded {
        url: String,
        bytes: Option<Vec<u8>>,
        dominant_color: Option<[u8; 3]>,
    },
    LyricsLoaded {
        track_id: u64,
        result: Result<ScriptTrackEnrichment, String>,
    },
    LyricsScrolled {
        fullscreen: bool,
        y: f32,
        max_scroll: f32,
    },
    RetryLyricsFetch,
    SeekToSeconds(f64),
    PlaybackSpeedChanged(f32),
    ReverbMixChanged(f32),
    ReverbRoomChanged(f32),
    ApplyAudioFxPreset {
        speed: f32,
        mix: f32,
        room: f32,
    },
    ToggleFullscreenNowPlaying,
    CloseFullscreenNowPlaying,
    ToggleFullscreenLyrics,
    QueueDragStart(usize),
    QueueDragHover(usize),
    QueueDragEnd,
    CancelQueueDrag,
    BlockTrack(Track),
    BlockArtist {
        artist_id: u64,
        artist_name: String,
    },
    UnblockEntry {
        kind: BlocklistKind,
        target_id: u64,
    },
    ToggleSaveMixRow,
    SaveMixNameChanged(String),
    ConfirmSaveMix,
    LoadSavedMix(i64),
    DeleteSavedMix(i64),
    VolumeChanged(f32),
    ToggleMute,
    ToggleCrossfade,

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
    ToggleEqSaveRow,
    ResetEqFlat,
    EqBandChanged(usize, f32),
    ApplyEqPreset(SavedEqPreset),
    EqPresetNameChanged(String),
    SaveEqPreset,
    DeleteEqPreset(String),
    ToggleAutoLevel,
    SetAutoLevelTarget(AutoLevelTarget),
    SetSleepTimer(SleepTimerChoice),

    // True DJ & Live-Sync (Phase 5)
    ToggleTrueDj,
    SelectDjArchetype(DjArchetype),
    OptimizeQueueDjNow,
    DockDjPressed,
    DockDjRightPressed,
    DjExpandRelated,
    DjExpandFinished(Result<Vec<Track>, String>),
    StartDjRadio,
    StopDjRadio,
    DjRadioSkipVibe,
    DjRadioPickChapter(DjChapterKind),
    ToggleDjRadioDiscovery,
    DjRadioDiscoveryFetched {
        seed_artist: Option<String>,
        seed_title: String,
        result: Result<Vec<Track>, String>,
    },
    DjRadioGenreDiscoveryFetched {
        genre: String,
        result: Result<Vec<Track>, String>,
    },
    DjRadioPlaylistsPreloaded(Vec<Playlist>),
    DjRadioPlaySetTrack(u64),
    ToggleDjVoiceEnabled,
    SelectDjVoiceModel(DjVoiceModel),
    SelectDjVoiceId(DjVoiceId),
    SelectDjTalkFrequency(DjTalkFrequency),
    DjVoiceVolumeChanged(f32),
    PreviewDjVoice,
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
    ToggleSidebar,
    ToggleQueuePanel,
    SetQueueTab(QueueTab),
    ToggleShuffle,
    ReshuffleQueue,
    QueueSearchChanged(String),
    RemoveMergedSource(SourceId),
    PlayHistoryTrack(Track),
    ClearQueueSearchOrNotice,
    MoveQueueItem(usize, usize),
    RemoveQueueItem(usize),
    ExportQueuePermalinks,

    // Shortcuts & Updates (Phase 6)
    SeekRelative(f64),
    VolumeStep(f32),
    ToggleUpdateCheck,
    CheckUpdatesNow,
    UpdateCheckFinished(Result<UpdateCheckOutcome, String>),
    StartUpdateDownload,
    UpdateDownloadFinished(Result<StagedUpdate, String>),
    ApplyStagedUpdate,
    OpenExternalUrl(String),
    CopyDiagnosticReport,
    OpenLogsFolder,
    ReportBugOnGithub,
    ToggleErrorPopover,
    CloseErrorPopover,
    AcknowledgeErrors,
    IgnoreOverlayClick,

    // Virtualization scroll offsets
    MainListScrolled(Viewport),
    QueueListScrolled(Viewport),

    // Settings & Platform Controls
    SelectTheme(ThemeMode),
    SelectLanguage(AppLanguage),
    OpenOnboarding,
    OnboardingSetStep(OnboardingStep),
    OnboardingNext,
    OnboardingBack,
    OnboardingSelectDjModel(DjVoiceModel),
    OnboardingEnableDjVoice,
    OnboardingFinish,
    ToggleTrayOnClose,
    ToggleGlobalHotkeys,
    ToggleAutostart,
    ToggleDiscordRpc,
    ToggleDrmPolicy,
    ToggleDrmWebViewPlayback,
    ToggleKeepDrmEngineWarm,
    SelectOutputDevice(Option<String>),
    RefreshOutputDevices,
    ClearArtworkCache,
    ToggleMiniPlayer,
    ShowMainFromMini,
    ToggleScriptsEngine,
    ToggleScriptEnabled(String),
    ReloadScripts,
    OpenScriptsFolder,
    CopyAiScriptPrompt,
    InstallExampleScripts,
    ScriptSettingChanged {
        script_id: String,
        key: String,
        value: ScriptSettingValue,
    },
    TriggerScriptAction {
        script_id: String,
        action_id: String,
        track_id: Option<u64>,
    },
    ToggleCompanionApi,
    RegenerateCompanionToken,
    CopyCompanionToken,
    CopyCompanionApiDocs,
    CopyScriptLogs(String),
    ScriptPlayTrackResult(Result<Option<Track>, String>),
    ScriptPlayUrlResult(Result<ResolvedResource, String>),
    ScriptSearchFinished {
        request_id: String,
        query: String,
        result: Result<Vec<Track>, String>,
    },
    ScriptTrackInfoFinished {
        request_id: String,
        track_id: u64,
        result: Result<Track, String>,
    },
    ScriptUrlResolvedFinished {
        request_id: String,
        url: String,
        result: Result<(String, String, Vec<Track>), String>,
    },
    ScriptEnrichmentFinished {
        request_id: String,
        result: Result<ScriptTrackEnrichment, String>,
    },
    ScriptPlaylistLoaded {
        playlist_id: u64,
        result: Result<Playlist, String>,
    },
    ScriptShortcutPressed(String),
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

#[cfg(target_os = "linux")]
const LINUX_APP_ID: &str = "soundcloud-true-shuffle-desktop";

fn main_window_settings() -> window::Settings {
    let icon = window::icon::from_rgba(sc_platform::generate_tray_rgba_icon(64), 64, 64).ok();
    #[cfg(target_os = "windows")]
    let platform_specific = window::settings::PlatformSpecific {
        undecorated_shadow: false,
        corner_preference: window::settings::platform::CornerPreference::Round,
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    let platform_specific = window::settings::PlatformSpecific {
        application_id: LINUX_APP_ID.to_string(),
        ..Default::default()
    };
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let platform_specific = window::settings::PlatformSpecific::default();
    window::Settings {
        size: Size::new(1280.0, 840.0),
        min_size: Some(Size::new(840.0, 560.0)),
        decorations: false,
        transparent: true,
        blur: cfg!(not(target_os = "windows")),
        resizable: true,
        exit_on_close_request: false,
        icon,
        platform_specific,
        ..Default::default()
    }
}

fn mini_window_settings() -> window::Settings {
    let icon = window::icon::from_rgba(sc_platform::generate_tray_rgba_icon(64), 64, 64).ok();
    #[cfg(target_os = "windows")]
    let platform_specific = window::settings::PlatformSpecific {
        undecorated_shadow: false,
        corner_preference: window::settings::platform::CornerPreference::Round,
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    let platform_specific = window::settings::PlatformSpecific {
        application_id: LINUX_APP_ID.to_string(),
        ..Default::default()
    };
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let platform_specific = window::settings::PlatformSpecific::default();
    window::Settings {
        size: Size::new(388.0, 116.0),
        min_size: Some(Size::new(340.0, 112.0)),
        decorations: false,
        transparent: true,
        blur: cfg!(not(target_os = "windows")),
        resizable: false,
        level: window::Level::AlwaysOnTop,
        exit_on_close_request: false,
        icon,
        platform_specific,
        ..Default::default()
    }
}

fn handle_app_event(
    ev: iced::Event,
    status: event::Status,
    window_id: window::Id,
) -> Option<Message> {
    if let iced::Event::Window(window::Event::Unfocused) = ev
        && QUEUE_DRAG_ACTIVE.load(Ordering::Relaxed)
    {
        return Some(Message::CancelQueueDrag);
    }
    if let iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) = ev
        && QUEUE_DRAG_ACTIVE.load(Ordering::Relaxed)
    {
        return Some(Message::CancelQueueDrag);
    }
    if let iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) = ev
        && QUEUE_DRAG_ACTIVE.load(Ordering::Relaxed)
    {
        return Some(Message::QueueDragEnd);
    }
    if let iced::Event::Mouse(mouse::Event::CursorMoved { position }) = ev {
        let is_main = MAIN_WINDOW_ID
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_none_or(|id| id == window_id);
        if is_main {
            store_cursor_pos(position);
        }
        return None;
    }
    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        physical_key,
        modifiers,
        repeat,
        ..
    }) = ev
    else {
        return None;
    };
    if !cfg!(target_os = "macos") && modifiers.logo() {
        return None;
    }
    let primary = if cfg!(target_os = "macos") {
        modifiers.logo()
    } else {
        modifiers.control()
    };
    let alt = modifiers.alt();
    let no_extra_ctrl = !cfg!(target_os = "macos") || !modifiers.control();

    // Intercept critical window/fullscreen/escape shortcuts before checking `status`,
    // so focused text_inputs (especially on macOS) cannot swallow them.
    match key {
        keyboard::Key::Named(keyboard::key::Named::Escape) => {
            return Some(Message::ClearQueueSearchOrNotice);
        }
        keyboard::Key::Named(keyboard::key::Named::F11)
            if !primary && !modifiers.control() && !alt && !modifiers.shift() && !repeat =>
        {
            return Some(Message::ToggleFullscreenWindow);
        }
        keyboard::Key::Character(ref c)
            if cfg!(target_os = "macos")
                && primary
                && modifiers.control()
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("f") =>
        {
            return Some(Message::ToggleFullscreenWindow);
        }
        keyboard::Key::Character(ref c)
            if cfg!(target_os = "macos")
                && primary
                && no_extra_ctrl
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("q") =>
        {
            return Some(Message::QuitApp);
        }
        keyboard::Key::Character(ref c)
            if cfg!(target_os = "macos")
                && primary
                && no_extra_ctrl
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("w") =>
        {
            return Some(Message::WindowCloseRequested(window_id));
        }
        keyboard::Key::Character(ref c)
            if cfg!(target_os = "macos")
                && primary
                && no_extra_ctrl
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("m") =>
        {
            return Some(Message::MinimizeWindow);
        }
        _ => {}
    }

    if status != event::Status::Ignored {
        return None;
    }
    match key {
        keyboard::Key::Named(keyboard::key::Named::Space) if !primary && !alt && !repeat => {
            Some(Message::TogglePlayPause)
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowRight) if primary && !alt && !repeat => {
            Some(Message::NextPressed)
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowRight) if !alt => {
            Some(Message::SeekRelative(5.0))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowLeft) if primary && !alt && !repeat => {
            Some(Message::PrevPressed)
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowLeft) if !alt => {
            Some(Message::SeekRelative(-5.0))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowUp) if primary && !alt => {
            Some(Message::VolumeStep(0.05))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowDown) if primary && !alt => {
            Some(Message::VolumeStep(-0.05))
        }
        keyboard::Key::Character(ref c)
            if primary
                && no_extra_ctrl
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("b") =>
        {
            Some(Message::ToggleSidebar)
        }
        keyboard::Key::Character(ref c)
            if primary
                && no_extra_ctrl
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("k") =>
        {
            Some(Message::FocusOmnibar)
        }
        keyboard::Key::Character(ref c)
            if primary
                && no_extra_ctrl
                && !alt
                && !modifiers.shift()
                && !repeat
                && c.eq_ignore_ascii_case("f") =>
        {
            Some(Message::ToggleListFilter)
        }
        keyboard::Key::Character(ref c) if !primary && !alt && !repeat && c.eq_ignore_ascii_case("m") => {
            Some(Message::ToggleMute)
        }
        _ => canonicalize_iced_script_shortcut(&key, physical_key, modifiers, repeat)
            .map(Message::ScriptShortcutPressed),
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
    playback_api_client: PlaybackApiClient,
    engine: Option<AudioEngine>,
    active_backend: ActiveBackend,
    drm_deck: DrmDeck,
    drm_telemetry: DrmTelemetry,
    drm_standby_track_id: Option<u64>,
    drm_standby_gen: Option<u64>,
    drm_standby_cued: bool,
    drm_standby_duration: f64,
    drm_fade_out_gen: Option<u64>,
    drm_fade_out_deadline: Option<Instant>,
    next_playback_gen: u64,
    main_window: Option<window::Id>,
    mini_window: Option<window::Id>,
    main_window_raw_id: Option<u64>,
    mini_window_raw_id: Option<u64>,
    window_size: Size,
    is_maximized: bool,
    is_fullscreen: bool,
    settings_dirty_at: Option<Instant>,

    // Auth & Library
    me: Option<UserProfile>,
    playlists: Vec<Playlist>,
    likes: Vec<Track>,
    feed: Vec<Track>,
    search_query: String,
    search_results: Vec<Track>,
    omnibar_input: String,
    resolved_tracks: Vec<Track>,
    resolved_title: String,
    resolved_url: Option<String>,
    loaded_playlists: std::collections::HashMap<u64, Playlist>,
    loaded_playlist_order: VecDeque<u64>,
    last_db_checkpoint: Instant,
    output_devices: Vec<String>,
    artwork_disk_mb: f64,
    artwork_disk_entries: usize,

    // Navigation & UI state
    active_nav: ActiveNav,
    show_queue: bool,
    queue_tab: QueueTab,
    queue_search: String,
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
    standby_request_id: u64,
    standby_failed_for: Option<(u64, u64)>,
    active_stream_loading_gen: Option<u64>,
    pending_load_baseline: Option<u64>,
    active_load_started_at: Option<Instant>,
    active_fallback_streams: Vec<sc_model::ResolvedStream>,
    active_playback_progressed: bool,
    consecutive_playback_errors: u32,
    drm_load_started_at: Option<Instant>,
    drm_last_progress_pos: f64,
    drm_last_progress_at: Option<Instant>,
    drm_user_paused: bool,
    drm_cue_failed_for: Option<(u64, u64)>,
    expected_playing: bool,
    crossfade_triggered_for_gen: Option<u64>,
    seek_base_secs: f64,
    engine_pos_at_seek: f64,
    muted: bool,
    last_audio_sample_rate: Option<u32>,
    engine_loaded_track_id: Option<u64>,
    pending_reload_seek_secs: Option<(u64, f64, bool)>,
    last_persisted_secs: u64,
    last_logged_stream_errors: u64,
    last_logged_underruns: u64,
    last_smtc_push: Option<(Option<u64>, bool, u64)>,
    artwork_cache: ArtworkMemoryCache,

    // Phase 5 Power-Features
    xfade_preset_name: String,
    xfade_save_open: bool,
    eq_preset_name: String,
    eq_save_open: bool,
    list_filter: String,
    list_filter_open: bool,
    track_sort: TrackSort,
    eq_anim_tick: u64,
    toast: Option<(String, Instant)>,
    sleep_timer_choice: SleepTimerChoice,
    sleep_deadline: Option<Instant>,
    last_live_sync: Instant,
    live_sync_pending: usize,
    dj_expand_in_flight: bool,
    dj_voice_client: DjVoiceClient,
    dj_voice_status: DjVoiceStatus,
    dj_script_gen: DjScriptGenerator,
    dj_tracks_since_spoke: usize,
    dj_last_spoken_line: Option<String>,
    dj_pending_cold_open: bool,
    dj_pending_preview: bool,
    dj_pending_subtitle: Option<(u64, String, String, Option<u64>)>,
    dj_fast_skip_times: Vec<Instant>,
    dj_drm_ducked: bool,
    dj_radio: DjRadioSession,
    dj_radio_saved_shuffle: Option<bool>,
    dj_discovery_pool: Vec<Track>,
    dj_discovery_seed_info: Option<(Option<String>, String)>,
    dj_discovery_fetching: bool,
    dj_pending_discovery_start: bool,
    dj_discovery_needs_prefetch: bool,
    dj_play_stats_cache: std::collections::HashMap<u64, TrackPlayStats>,
    dj_pending_chapter_announce: Option<(DjChapterKind, bool)>,
    dj_genre_discovery: std::collections::HashMap<String, Vec<Track>>,
    dj_genre_discovery_inflight: HashSet<String>,
    dj_pending_genre_discovery: Option<String>,
    dj_genres_needing_prefetch: VecDeque<String>,
    dj_playlist_preload_inflight: bool,
    dj_playlists_preloaded: bool,
    swap_baseline_xfades: Option<u64>,
    swap_baseline_preempts: Option<u64>,
    swap_baseline_rejected: Option<u64>,
    swap_started_at: Option<Instant>,
    stats_summary: ListeningSummary,
    stats_top_tracks: Vec<TopTrackStat>,
    current_auto_level: Option<AutoLevelStats>,
    last_dj_status: Option<String>,
    playback_notice: Option<PlaybackNotice>,
    context_menu: Option<ContextMenuState>,

    // Phase 6 Updates
    update_info: Option<ReleaseInfo>,
    update_status: String,
    update_checking: bool,
    update_stage: UpdateStage,
    update_download_progress: Arc<AtomicU8>,

    // Easing Animations (on-demand 60 fps)
    dock_anim: EasedValue,
    sidebar_anim: EasedValue,
    right_panel_anim: EasedValue,
    view_enter_anim: EasedValue,
    waveform_reveal_anim: EasedValue,
    playhead_anim: EasedValue,
    volume_anim: EasedValue,
    toast_anim: EasedValue,

    // Scripts & Companion API
    script_manager: ScriptManagerHandle,
    script_shared_state: Arc<std::sync::RwLock<ScriptStateSnapshot>>,
    script_event_tx: tokio::sync::broadcast::Sender<ScriptEvent>,
    companion_cmd_tx: tokio::sync::mpsc::Sender<(String, ScriptCommand)>,
    companion_cmd_rx: tokio::sync::mpsc::Receiver<(String, ScriptCommand)>,
    companion_artwork: Arc<std::sync::RwLock<Option<CompanionArtwork>>>,
    companion_artwork_is_large: bool,
    companion_diagnostics: Arc<std::sync::RwLock<CompanionDiagnosticsSnapshot>>,
    companion_search_tx: tokio::sync::mpsc::Sender<CompanionSearchRequest>,
    companion_search_rx: Option<tokio::sync::mpsc::Receiver<CompanionSearchRequest>>,
    companion_lookup_tx: tokio::sync::mpsc::Sender<CompanionLookupRequest>,
    companion_lookup_rx: Option<tokio::sync::mpsc::Receiver<CompanionLookupRequest>>,
    enrichment_cache: Arc<tokio::sync::Mutex<crate::metadata::EnrichmentCache>>,
    external_http: reqwest::Client,
    script_search_cache: Arc<Mutex<VecDeque<Track>>>,
    script_loading_playlists: HashSet<u64>,
    companion_server: Option<CompanionServerHandle>,
    pending_script_cmds: VecDeque<(String, ScriptCommand)>,
    script_ui: ScriptManagerUiSnapshot,
    script_status_badge: Option<String>,
    script_palette_owner: Option<String>,
    script_fade_in_secs: Option<f32>,
    script_fade_out_secs: Option<f32>,
    last_ended_playback_gen: Option<u64>,
    track_listen_accum_secs: f64,
    track_listen_last_sample: Option<Instant>,
    last_script_track_id: Option<u64>,
    last_script_playing: bool,
    last_script_volume: f32,
    last_script_muted: bool,
    last_script_queue_rev: u64,
    last_script_eq: ScriptEqInfo,
    last_script_crossfade: ScriptCrossfadeInfo,
    last_script_auto_level: bool,
    last_script_progress_push: Instant,
    last_script_levels_push: Instant,
    last_companion_diag_refresh: Instant,
    last_script_ui_refresh: Instant,
    acknowledged_error_count: u64,
    error_popover_open: bool,
    last_logged_script_errors: std::collections::HashMap<String, String>,

    // Synced Lyrics, Fullscreen Now Playing & Smart Queue
    lyrics_track_id: Option<u64>,
    lyrics_loading: bool,
    lyrics_data: Option<ScriptTrackEnrichment>,
    lyrics_error: Option<String>,
    lyrics_last_active_idx: Option<usize>,
    lyrics_manual_scroll_until: Option<Instant>,
    lyrics_last_auto_scroll_panel: Option<(f32, Instant)>,
    lyrics_last_auto_scroll_fs: Option<(f32, Instant)>,
    fullscreen_now_playing: bool,
    fullscreen_show_lyrics: bool,
    queue_drag_from: Option<usize>,
    queue_drag_over: Option<usize>,
    queue_drag_track_id: Option<u64>,
    blocklist: Vec<BlocklistEntry>,
    saved_mixes: Vec<SavedMix>,
    mix_save_row_open: bool,
    mix_save_name: String,
    pending_mix_playlists: Vec<(u64, String)>,
    pending_mix_autoplay: bool,

    // First-Run Onboarding Wizard
    onboarding_open: bool,
    onboarding_step: OnboardingStep,
    sign_in_in_flight: bool,
    onboarding_auth_error: Option<String>,
}

fn bezier_drag_msg(handle_idx: usize, x: f32, y: f32) -> Message {
    Message::BezierHandleDragged { handle_idx, x, y }
}

impl App {
    pub fn boot() -> (Self, Task<Message>) {
        let storage = match AppStorage::open_default() {
            Ok(s) => Some(Arc::new(Mutex::new(s))),
            Err(err) => {
                crate::diagnostics::error("storage", format!("AppStorage::open_default failed: {err}"));
                None
            }
        };
        let (mut settings, has_saved_settings) = storage
            .as_ref()
            .and_then(|st| {
                let g = st.lock().ok()?;
                let has_saved = g.db.has_saved_settings().unwrap_or(true);
                let s = g.db.load_settings().ok()?;
                Some((s, has_saved))
            })
            .unwrap_or_else(|| (AppSettings::default(), true));
        if !has_saved_settings {
            settings.onboarding_completed = false;
            settings.dj_voice_id = DjVoiceId::Ben;
        }
        let onboarding_open = !settings.onboarding_completed;
        settings.autostart_enabled = sc_platform::is_autostart_enabled();

        let (art_bytes, art_entries, blocklist, saved_mixes) = storage
            .as_ref()
            .and_then(|st| {
                let mut g = st.lock().ok()?;
                g.artwork
                    .set_max_bytes(settings.artwork_cache_max_mb.saturating_mul(1024 * 1024));
                Some((
                    g.artwork.total_bytes(&g.db).unwrap_or(0),
                    g.artwork.entry_count(&g.db).unwrap_or(0),
                    g.db.load_blocklist().unwrap_or_default(),
                    g.db.load_saved_mixes().unwrap_or_default(),
                ))
            })
            .unwrap_or((0, 0, Vec::new(), Vec::new()));

        crate::drm_deck::sweep_stale_drm_temp_dirs();
        let http = reqwest::Client::builder()
            .user_agent(sc_api::DEFAULT_USER_AGENT)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();

        let (main_id, open_main_task) = window::open(main_window_settings());
        if let Ok(mut g) = MAIN_WINDOW_ID.lock() {
            *g = Some(main_id);
        }
        let output_devices = sc_audio::list_output_devices();

        let initial_vol = settings.volume;
        let initial_sidebar = if settings.sidebar_collapsed {
            0.0
        } else {
            1.0
        };
        let mut dj_voice_client = DjVoiceClient::new();
        let mut dj_voice_status = DjVoiceStatus::Off;
        let mut dj_pending_cold_open = false;
        if settings.true_dj_enabled && settings.dj_voice_enabled {
            let cache_dir = storage
                .as_ref()
                .and_then(|st| st.lock().ok().map(|g| g.base_dir().join("dj-voice")))
                .unwrap_or_else(|| sc_storage::default_data_dir().join("dj-voice"));
            match dj_voice_client.ensure_started(&cache_dir, settings.dj_voice_model) {
                Ok(()) => {
                    dj_voice_status = DjVoiceStatus::Starting;
                    dj_pending_cold_open = true;
                }
                Err(err) => {
                    crate::diagnostics::error("dj-voice", format!("boot start failed: {err}"));
                    dj_voice_status = DjVoiceStatus::Error(err);
                }
            }
        }
        #[cfg(target_os = "macos")]
        let platform = crate::init_macos_platform(
            settings.global_hotkeys_enabled,
            settings.discord_rpc_enabled,
        );
        #[cfg(not(target_os = "macos"))]
        let platform = crate::take_platform_handle();

        let scripts_dir = storage
            .as_ref()
            .and_then(|st| st.lock().ok().map(|g| g.base_dir().join("scripts")))
            .unwrap_or_else(|| sc_storage::default_data_dir().join("scripts"));
        let script_manager = ScriptManagerHandle::new(scripts_dir, None);
        let script_shared_state = Arc::new(std::sync::RwLock::new(ScriptStateSnapshot::default()));
        let (script_event_tx, _) = tokio::sync::broadcast::channel(128);
        let (companion_cmd_tx, companion_cmd_rx) =
            tokio::sync::mpsc::channel(sc_scripts::server::MAX_CMD_QUEUE_CAPACITY);
        let (companion_search_tx, companion_search_rx) =
            tokio::sync::mpsc::channel(sc_scripts::server::MAX_SEARCH_QUEUE_CAPACITY);
        let (companion_lookup_tx, companion_lookup_rx) =
            tokio::sync::mpsc::channel(sc_scripts::server::MAX_LOOKUP_QUEUE_CAPACITY);
        let enrichment_cache = Arc::new(tokio::sync::Mutex::new(
            crate::metadata::EnrichmentCache::default(),
        ));
        let external_http = crate::metadata::build_external_http_client();
        let companion_artwork = Arc::new(std::sync::RwLock::new(None));
        let companion_diagnostics = Arc::new(std::sync::RwLock::new(
            CompanionDiagnosticsSnapshot {
                app_version: APP_VERSION.to_string(),
                active_backend: "native".to_string(),
                ..Default::default()
            },
        ));
        let script_search_cache = Arc::new(Mutex::new(VecDeque::new()));
        let initial_script_eq = compute_script_eq_info(&settings);
        let initial_script_crossfade = compute_script_crossfade_info(&settings, None, None);
        let initial_script_auto_level = settings.auto_level_enabled;

        let mut app = Self {
            settings,
            storage,
            platform,
            rt_handle: None,
            http,
            playback_api_client: new_playback_api_client(),
            engine: None,
            active_backend: ActiveBackend::Native,
            drm_deck: DrmDeck::new(),
            drm_telemetry: DrmTelemetry::default(),
            drm_standby_track_id: None,
            drm_standby_gen: None,
            drm_standby_cued: false,
            drm_standby_duration: 0.0,
            drm_fade_out_gen: None,
            drm_fade_out_deadline: None,
            next_playback_gen: 0,
            main_window: Some(main_id),
            mini_window: None,
            main_window_raw_id: None,
            mini_window_raw_id: None,
            window_size: Size::new(1280.0, 840.0),
            is_maximized: false,
            is_fullscreen: false,
            settings_dirty_at: None,
            me: None,
            playlists: Vec::new(),
            likes: Vec::new(),
            feed: Vec::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            omnibar_input: String::new(),
            resolved_tracks: Vec::new(),
            resolved_title: "Paste a SoundCloud URL".to_string(),
            resolved_url: None,
            loaded_playlists: std::collections::HashMap::new(),
            loaded_playlist_order: VecDeque::new(),
            last_db_checkpoint: Instant::now(),
            output_devices,
            artwork_disk_mb: art_bytes as f64 / (1024.0 * 1024.0),
            artwork_disk_entries: art_entries,
            active_nav: ActiveNav::Likes,
            show_queue: true,
            queue_tab: QueueTab::Queue,
            queue_search: String::new(),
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
            standby_request_id: 0,
            standby_failed_for: None,
            active_stream_loading_gen: None,
            pending_load_baseline: None,
            active_load_started_at: None,
            active_fallback_streams: Vec::new(),
            active_playback_progressed: false,
            consecutive_playback_errors: 0,
            drm_load_started_at: None,
            drm_last_progress_pos: 0.0,
            drm_last_progress_at: None,
            drm_user_paused: false,
            drm_cue_failed_for: None,
            expected_playing: false,
            crossfade_triggered_for_gen: None,
            seek_base_secs: 0.0,
            engine_pos_at_seek: 0.0,
            muted: false,
            last_audio_sample_rate: None,
            engine_loaded_track_id: None,
            pending_reload_seek_secs: None,
            last_persisted_secs: 0,
            last_logged_stream_errors: 0,
            last_logged_underruns: 0,
            last_smtc_push: None,
            artwork_cache: ArtworkMemoryCache::default(),
            xfade_preset_name: String::new(),
            xfade_save_open: false,
            eq_preset_name: String::new(),
            eq_save_open: false,
            list_filter: String::new(),
            list_filter_open: false,
            track_sort: TrackSort::Default,
            eq_anim_tick: 0,
            toast: None,
            sleep_timer_choice: SleepTimerChoice::Off,
            sleep_deadline: None,
            last_live_sync: Instant::now(),
            live_sync_pending: 0,
            dj_expand_in_flight: false,
            dj_voice_client,
            dj_voice_status,
            dj_script_gen: DjScriptGenerator::new(),
            dj_tracks_since_spoke: 0,
            dj_last_spoken_line: None,
            dj_pending_cold_open,
            dj_pending_preview: false,
            dj_pending_subtitle: None,
            dj_fast_skip_times: Vec::new(),
            dj_drm_ducked: false,
            dj_radio: DjRadioSession::new(),
            dj_radio_saved_shuffle: None,
            dj_discovery_pool: Vec::new(),
            dj_discovery_seed_info: None,
            dj_discovery_fetching: false,
            dj_pending_discovery_start: false,
            dj_discovery_needs_prefetch: false,
            dj_play_stats_cache: std::collections::HashMap::new(),
            dj_pending_chapter_announce: None,
            dj_genre_discovery: std::collections::HashMap::new(),
            dj_genre_discovery_inflight: HashSet::new(),
            dj_pending_genre_discovery: None,
            dj_genres_needing_prefetch: VecDeque::new(),
            dj_playlist_preload_inflight: false,
            dj_playlists_preloaded: false,
            swap_baseline_xfades: None,
            swap_baseline_preempts: None,
            swap_baseline_rejected: None,
            swap_started_at: None,
            stats_summary: ListeningSummary::default(),
            stats_top_tracks: Vec::new(),
            current_auto_level: None,
            last_dj_status: None,
            playback_notice: None,
            context_menu: None,
            update_info: None,
            update_status: format!("Running v{APP_VERSION}"),
            update_checking: false,
            update_stage: UpdateStage::Idle,
            update_download_progress: Arc::new(AtomicU8::new(0)),
            dock_anim: EasedValue::new(0.0, 220),
            sidebar_anim: EasedValue::new(initial_sidebar, 180),
            right_panel_anim: EasedValue::new(1.0, 200),
            view_enter_anim: EasedValue::new(1.0, 180),
            waveform_reveal_anim: EasedValue::new(1.0, 220),
            playhead_anim: EasedValue::new(0.0, 140),
            volume_anim: EasedValue::new(initial_vol, 140),
            toast_anim: EasedValue::new(0.0, 160),
            script_manager,
            script_shared_state,
            script_event_tx,
            companion_cmd_tx,
            companion_cmd_rx,
            companion_artwork,
            companion_artwork_is_large: false,
            companion_diagnostics,
            companion_search_tx,
            companion_search_rx: Some(companion_search_rx),
            companion_lookup_tx,
            companion_lookup_rx: Some(companion_lookup_rx),
            enrichment_cache,
            external_http,
            script_search_cache,
            script_loading_playlists: HashSet::new(),
            companion_server: None,
            pending_script_cmds: VecDeque::new(),
            script_ui: ScriptManagerUiSnapshot::default(),
            script_status_badge: None,
            script_palette_owner: None,
            script_fade_in_secs: None,
            script_fade_out_secs: None,
            last_ended_playback_gen: None,
            track_listen_accum_secs: 0.0,
            track_listen_last_sample: None,
            last_script_track_id: None,
            last_script_playing: false,
            last_script_volume: sanitize_f32(initial_vol).clamp(0.0, 1.0),
            last_script_muted: false,
            last_script_queue_rev: 0,
            last_script_eq: initial_script_eq,
            last_script_crossfade: initial_script_crossfade,
            last_script_auto_level: initial_script_auto_level,
            last_script_progress_push: Instant::now(),
            last_script_levels_push: Instant::now(),
            last_companion_diag_refresh: Instant::now(),
            last_script_ui_refresh: Instant::now(),
            acknowledged_error_count: 0,
            error_popover_open: false,
            last_logged_script_errors: std::collections::HashMap::new(),
            lyrics_track_id: None,
            lyrics_loading: false,
            lyrics_data: None,
            lyrics_error: None,
            lyrics_last_active_idx: None,
            lyrics_manual_scroll_until: None,
            lyrics_last_auto_scroll_panel: None,
            lyrics_last_auto_scroll_fs: None,
            fullscreen_now_playing: false,
            fullscreen_show_lyrics: true,
            queue_drag_from: None,
            queue_drag_over: None,
            queue_drag_track_id: None,
            blocklist,
            saved_mixes,
            mix_save_row_open: false,
            mix_save_name: String::new(),
            pending_mix_playlists: Vec::new(),
            pending_mix_autoplay: false,
            onboarding_open,
            onboarding_step: OnboardingStep::Appearance,
            sign_in_in_flight: false,
            onboarding_auth_error: None,
        };
        app.apply_blocklist_to_queue();

        if let Some(platform) = &app.platform {
            platform.set_tray_labels(i18n::tray_labels(app.tr()));
        }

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

    pub fn style(&self, _theme: &Theme) -> iced::theme::Style {
        let p = theme::palette(self.settings.theme);
        iced::theme::Style {
            background_color: if p.is_glass {
                iced::Color::TRANSPARENT
            } else {
                p.bg_base
            },
            text_color: p.text_primary,
        }
    }

    fn has_active_animations(&self) -> bool {
        self.dock_anim.is_active()
            || self.sidebar_anim.is_active()
            || self.right_panel_anim.is_active()
            || self.view_enter_anim.is_active()
            || self.waveform_reveal_anim.is_active()
            || self.playhead_anim.is_active()
            || self.volume_anim.is_active()
            || self.toast_anim.is_active()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let is_playing = self.is_playing();
        let transition_active = self.is_swap_in_flight()
            || is_native_load_pending(self.active_stream_loading_gen, self.pending_load_baseline);
        let drm_active = self.active_backend == ActiveBackend::DrmWebView
            || self.drm_standby_track_id.is_some()
            || self.drm_fade_out_deadline.is_some();
        let updating = matches!(self.update_stage, UpdateStage::Downloading);
        let scripts_active =
            self.settings.scripts_enabled || self.companion_server.is_some();
        let has_active_timers = is_playing
            || transition_active
            || self.toast.is_some()
            || self.sleep_deadline.is_some()
            || self.settings_dirty_at.is_some()
            || drm_active
            || self.dj_voice_client.is_running()
            || updating
            || scripts_active
            || self.settings.live_sync_enabled;
        let tick_ms = if is_playing && scripts_active {
            200
        } else if is_playing
            || transition_active
            || self.toast.is_some()
            || self.sleep_deadline.is_some()
            || self.settings_dirty_at.is_some()
            || drm_active
            || self.dj_voice_client.is_running()
            || updating
            || scripts_active
        {
            250
        } else if self.main_window.is_some() || self.mini_window.is_some() {
            1000
        } else if has_active_timers {
            5000
        } else {
            60_000
        };
        let mut subs = vec![
            time::every(Duration::from_millis(tick_ms)).map(|_| Message::Tick),
            window::close_requests().map(Message::WindowCloseRequested),
            window::resize_events().map(|(id, size)| Message::WindowResized(id, size)),
            event::listen_with(handle_app_event),
            platform_event_subscription(),
        ];
        if self.has_active_animations() && (self.main_window.is_some() || self.mini_window.is_some()) {
            subs.push(window::frames().map(Message::AnimFrame));
        }
        Subscription::batch(subs)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::AnimFrame(now) => {
                self.dock_anim.tick(now);
                self.sidebar_anim.tick(now);
                self.right_panel_anim.tick(now);
                self.view_enter_anim.tick(now);
                self.waveform_reveal_anim.tick(now);
                self.playhead_anim.tick(now);
                self.volume_anim.tick(now);
                self.toast_anim.tick(now);
                Task::none()
            }
            Message::MainWindowOpened(id) => {
                self.main_window = Some(id);
                if let Ok(mut g) = MAIN_WINDOW_ID.lock() {
                    *g = Some(id);
                }
                self.main_scroll_y = 0.0;
                self.queue_scroll_y = 0.0;
                self.context_menu = None;
                self.error_popover_open = false;
                self.is_maximized = false;
                self.is_fullscreen = false;
                Task::batch([
                    window::size(id).map(move |size| Message::WindowResized(id, size)),
                    window::raw_id::<Message>(id).map(Message::MainWindowRawId),
                ])
            }
            Message::MiniWindowOpened(id) => {
                self.mini_window = Some(id);
                window::raw_id::<Message>(id).map(Message::MiniWindowRawId)
            }
            Message::MainWindowRawId(raw) => {
                self.main_window_raw_id = Some(raw);
                crate::backdrop::apply_window_backdrop(
                    raw,
                    self.settings.theme == ThemeMode::LiquidGlass,
                );
                Task::none()
            }
            Message::MiniWindowRawId(raw) => {
                self.mini_window_raw_id = Some(raw);
                crate::backdrop::apply_window_backdrop(
                    raw,
                    self.settings.theme == ThemeMode::LiquidGlass,
                );
                Task::none()
            }
            Message::WindowCloseRequested(id) => {
                if Some(id) == self.main_window {
                    self.cancel_queue_drag();
                    self.flush_dirty_settings();
                    if self.settings.tray_on_close {
                        self.main_window = None;
                        self.main_window_raw_id = None;
                        if let Ok(mut g) = MAIN_WINDOW_ID.lock() {
                            *g = None;
                        }
                        self.context_menu = None;
                        self.error_popover_open = false;
                        self.main_scroll_y = 0.0;
                        self.queue_scroll_y = 0.0;
                        return window::close(id);
                    }
                    return self.shutdown_and_exit();
                }
                if Some(id) == self.mini_window {
                    self.mini_window = None;
                    self.mini_window_raw_id = None;
                    if self.settings.scripts_enabled || self.companion_server.is_some() {
                        self.push_script_state_and_event(None);
                    }
                    return window::close(id);
                }
                Task::none()
            }
            Message::WindowResized(id, size) => {
                if Some(id) == self.main_window {
                    self.context_menu = None;
                    self.error_popover_open = false;
                    self.window_size = size;
                    self.main_viewport_h = (size.height - 230.0).max(200.0);
                    self.queue_viewport_h = (size.height - 290.0).max(200.0);
                    return Task::batch([
                        window::is_maximized(id).map(Message::MainMaximizedChanged),
                        self.ensure_pinned_and_hero_artwork(),
                        self.queue_visible_artwork_fetches(),
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
                }
                Task::none()
            }
            Message::MainMaximizedChanged(max) => {
                self.is_maximized = max;
                Task::none()
            }
            Message::DragWindow => {
                if let Some(id) = self.main_window {
                    window::drag(id)
                } else {
                    Task::none()
                }
            }
            Message::DragResizeWindow(dir) => {
                if !self.is_maximized
                    && !self.is_fullscreen
                    && let Some(id) = self.main_window
                {
                    window::drag_resize(id, dir)
                } else {
                    Task::none()
                }
            }
            Message::MinimizeWindow => {
                if let Some(id) = self.main_window {
                    window::minimize(id, true)
                } else {
                    Task::none()
                }
            }
            Message::ToggleMaximizeWindow => {
                if let Some(id) = self.main_window {
                    if self.is_fullscreen {
                        self.is_fullscreen = false;
                        window::set_mode(id, window::Mode::Windowed)
                    } else {
                        Task::batch([
                            window::toggle_maximize(id),
                            window::is_maximized(id).map(Message::MainMaximizedChanged),
                        ])
                    }
                } else {
                    Task::none()
                }
            }
            Message::ToggleFullscreenWindow => {
                if let Some(id) = self.main_window {
                    self.is_fullscreen = !self.is_fullscreen;
                    window::set_mode(
                        id,
                        if self.is_fullscreen {
                            window::Mode::Fullscreen
                        } else {
                            window::Mode::Windowed
                        },
                    )
                } else {
                    Task::none()
                }
            }
            Message::CloseMainWindow => {
                if let Some(id) = self.main_window {
                    self.update(Message::WindowCloseRequested(id))
                } else {
                    Task::none()
                }
            }
            Message::Platform(ev) => self.handle_platform_event(ev),
            Message::RuntimeReady(handle) => {
                self.rt_handle = Some(handle.clone());
                if let Some(mut search_rx) = self.companion_search_rx.take() {
                    let search_cache = Arc::clone(&self.script_search_cache);
                    handle.spawn(async move {
                        let sem = Arc::new(tokio::sync::Semaphore::new(4));
                        while let Some(mut req) = search_rx.recv().await {
                            if req.reply_tx.is_closed() {
                                continue;
                            }
                            let Ok(permit) = sem.clone().acquire_owned().await else {
                                break;
                            };
                            if req.reply_tx.is_closed() {
                                continue;
                            }
                            let cache_clone = Arc::clone(&search_cache);
                            tokio::spawn(async move {
                                let _permit = permit;
                                let limit = req.limit.clamp(1, 25);
                                let work = async {
                                    let mut client =
                                        ScClient::new(KeyringCredentialStore::default())
                                            .map_err(|e| crate::diagnostics::redact_secrets(&e.to_string()))?;
                                    let page = client
                                        .search_tracks(&req.query, limit)
                                        .await
                                        .map_err(|e| crate::diagnostics::redact_secrets(&e.to_string()))?;
                                    let items: Vec<Track> =
                                        page.items.into_iter().take(limit).collect();
                                    let infos: Vec<ScriptTrackInfo> =
                                        items.iter().map(track_to_script_info).collect();
                                    cache_script_search_tracks(&cache_clone, items);
                                    Ok(infos)
                                };
                                tokio::select! {
                                    _ = req.reply_tx.closed() => {}
                                    res = work => {
                                        let _ = req.reply_tx.send(res);
                                    }
                                }
                            });
                        }
                    });
                }
                if let Some(mut lookup_rx) = self.companion_lookup_rx.take() {
                    let search_cache = Arc::clone(&self.script_search_cache);
                    let enrichment_cache = Arc::clone(&self.enrichment_cache);
                    let external_http = self.external_http.clone();
                    handle.spawn(async move {
                        let sem = Arc::new(tokio::sync::Semaphore::new(4));
                        while let Some(mut req) = lookup_rx.recv().await {
                            if req.reply_tx.is_closed() {
                                continue;
                            }
                            let Ok(permit) = sem.clone().acquire_owned().await else {
                                break;
                            };
                            if req.reply_tx.is_closed() {
                                continue;
                            }
                            let cache_clone = Arc::clone(&search_cache);
                            let enrich_clone = Arc::clone(&enrichment_cache);
                            let http_clone = external_http.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                tokio::select! {
                                    _ = req.reply_tx.closed() => {}
                                    res = handle_companion_lookup(
                                        req.kind,
                                        &cache_clone,
                                        &enrich_clone,
                                        &http_clone,
                                    ) => {
                                        let _ = req.reply_tx.send(res);
                                    }
                                }
                            });
                        }
                    });
                }
                self.refresh_listening_stats();
                self.script_manager.set_rt_handle(handle.clone());
                self.script_manager
                    .sync_config(self.settings.scripts_enabled, &self.settings.enabled_scripts);
                self.sync_script_ui_snapshot();
                self.push_script_state_and_event(None);
                self.refresh_companion_diagnostics();
                if self.settings.script_api_server_enabled {
                    self.start_companion_server();
                }
                match AudioEngine::start(
                    handle,
                    self.http.clone(),
                    self.effective_volume_gain(),
                    self.muted,
                    self.settings.preferred_output_device.clone(),
                ) {
                    Ok(engine) => {
                        let _ = engine.set_eq(&self.settings.eq);
                        let _ = engine.set_playback_speed(self.settings.playback_speed);
                        let _ = engine.set_reverb(self.settings.reverb_mix, self.settings.reverb_room);
                        let _ = engine.set_auto_level_enabled(self.settings.auto_level_enabled);
                        let _ = engine.set_auto_level_target_lufs(
                            self.settings.auto_level_target.target_lufs(),
                        );
                        let dev_name = engine.device_name();
                        crate::diagnostics::info(
                            "audio",
                            format!("audio engine started: device='{dev_name}' rate={}Hz", engine.sample_rate()),
                        );
                        self.last_logged_stream_errors = 0;
                        self.last_logged_underruns = 0;
                        self.last_audio_sample_rate = Some(engine.sample_rate());
                        self.status_line = format!("Audio ready ({dev_name})");
                        self.engine = Some(engine);
                    }
                    Err(err) => {
                        crate::diagnostics::error("audio", format!("audio engine init failed: {err}"));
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
                crate::diagnostics::record_breadcrumb("sign-in requested");
                self.sign_in_in_flight = true;
                self.onboarding_auth_error = None;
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
                    crate::diagnostics::info("auth", "sign-in succeeded");
                    crate::diagnostics::record_breadcrumb("sign-in succeeded");
                    self.sign_in_in_flight = false;
                    self.onboarding_auth_error = None;
                    self.playback_api_client = new_playback_api_client();
                    self.refresh_drm_session_after_auth();
                    self.dj_radio_saved_shuffle = None;
        self.dj_discovery_pool.clear();
        self.dj_genre_discovery.clear();
        self.dj_genre_discovery_inflight.clear();
        self.dj_pending_genre_discovery = None;
        self.dj_genres_needing_prefetch.clear();
        self.dj_playlist_preload_inflight = false;
        self.dj_playlists_preloaded = false;
        self.loaded_playlists.clear();
                    self.loaded_playlist_order.clear();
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
                Ok(None) => {
                    self.sign_in_in_flight = false;
                    Task::none()
                }
                Err(err) => {
                    crate::diagnostics::error("auth", format!("sign-in failed: {err}"));
                    self.sign_in_in_flight = false;
                    self.onboarding_auth_error = Some(err.clone());
                    self.status_line = format!("Sign-in failed: {err}");
                    Task::none()
                }
            },
            Message::SignOutPressed => {
                crate::diagnostics::info("auth", "user signed out");
                crate::diagnostics::record_breadcrumb("sign-out");
                let _ = sc_auth::CredentialStore::clear(&KeyringCredentialStore::default());
                self.reset_session_state();
                self.status_line =
                    "Signed out (credentials removed from Credential Manager)".to_string();
                Task::none()
            }
            Message::OpenActionWindow(url, title) => {
                self.context_menu = None;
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
                    Ok(msg) => {
                        crate::diagnostics::info("auth", "action window closed");
                        self.playback_api_client = new_playback_api_client();
                        self.refresh_drm_session_after_auth();
                        self.status_line = msg;
                    }
                    Err(err) => {
                        crate::diagnostics::error("auth", format!("action window failed: {err}"));
                        self.status_line = format!("Action window: {err}");
                    }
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
                    crate::diagnostics::error("api", format!("initial load failed: {err}"));
                    self.status_line = err;
                } else if let Some(ref user) = me {
                    crate::diagnostics::info(
                        "library",
                        format!(
                            "initial data loaded: likes={} playlists={} feed={}",
                            likes.len(),
                            playlists.len(),
                            feed.len()
                        ),
                    );
                    self.status_line = format!(
                        "Loaded {} likes, {} playlists ({})",
                        likes.len(),
                        playlists.len(),
                        user.username
                    );
                } else {
                    crate::diagnostics::info("auth", "started without active session");
                    self.status_line =
                        "Not signed in — click Sign In or use Search / Paste URL".to_string();
                }
                self.me = me;
                self.playlists = playlists;
                self.likes = likes;
                self.feed = feed;
                self.dj_playlists_preloaded = false;
                self.refresh_listening_stats();
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.push_script_state_and_event(None);
                }
                let tasks = vec![
                    self.ensure_pinned_and_hero_artwork(),
                    self.queue_visible_artwork_fetches(),
                    self.queue_visible_queue_artwork_fetches(),
                ];
                if self.settings.drm_webview_playback_enabled
                    && self.settings.keep_drm_engine_warm
                    && self.me.is_some()
                {
                    let _ = self.drm_deck.ensure_warm();
                }
                Task::batch(tasks)
            }
            Message::SelectNav(nav) => {
                self.context_menu = None;
                self.error_popover_open = false;
                self.fullscreen_now_playing = false;
                self.list_filter.clear();
                self.list_filter_open = false;
                self.track_sort = TrackSort::Default;
                if self.active_nav != nav {
                    self.view_enter_anim.reset_and_animate(0.0, 1.0);
                }
                self.active_nav = nav.clone();
                self.main_scroll_y = 0.0;
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.push_script_state_and_event(None);
                }
                let reset_scroll = iced::widget::operation::scroll_to(
                    main_list_scroll_id(),
                    iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                );
                if nav == ActiveNav::Settings {
                    self.refresh_storage_stats();
                    return reset_scroll;
                }
                if nav == ActiveNav::Stats {
                    self.refresh_listening_stats();
                    return Task::batch([reset_scroll, self.queue_stats_artwork_fetches()]);
                }
                if nav == ActiveNav::Studio {
                    self.refresh_current_auto_level();
                    return reset_scroll;
                }
                if nav == ActiveNav::DjRadio {
                    self.refresh_dj_play_stats();
                    let preload = self.maybe_preload_playlists_for_dj();
                    return Task::batch([
                        reset_scroll,
                        preload,
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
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
                                action: PlaylistLoadAction::ViewOnly,
                            },
                            Err(err) => Message::ApiError(err),
                        },
                    );
                }
                Task::batch([
                    self.ensure_pinned_and_hero_artwork(),
                    self.queue_visible_artwork_fetches(),
                ])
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
                                action: PlaylistLoadAction::ViewOnly,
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
            Message::PlaylistLoaded { playlist, action } => {
                self.loading = false;
                let pid = playlist.id;
                let title = playlist.title.clone();
                let tracks = playlist.tracks.clone();
                self.insert_loaded_playlist(playlist);
                self.script_loading_playlists.remove(&pid);
                let was_mix_playlist = self.pending_mix_playlists.iter().any(|(id, _)| *id == pid);
                self.pending_mix_playlists.retain(|(id, _)| *id != pid);
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.push_script_state_and_event(None);
                }
                match action {
                    PlaylistLoadAction::ViewOnly => {
                        self.status_line =
                            format!("Loaded playlist '{title}' ({} tracks)", tracks.len());
                    }
                    PlaylistLoadAction::Merge => {
                        let added =
                            self.queue
                                .merge_source(SourceId::Playlist(pid), title.clone(), tracks);
                        self.invalidate_standby();
                        let msg = format!("Merged '{title}' (+{added} tracks)");
                        self.status_line = msg.clone();
                        self.show_toast(msg);
                        if was_mix_playlist {
                            if self.settings.true_dj_enabled {
                                let _ = self
                                    .queue
                                    .optimize_upcoming_for_dj(self.settings.dj_archetype);
                            }
                            self.persist_queue();
                            if self.pending_mix_autoplay {
                                if let Some(first) = self
                                    .pick_initial_playable_track()
                                    .filter(|t| !self.queue.is_blocked(t))
                                {
                                    self.pending_mix_autoplay = false;
                                    self.maybe_cold_open_on_start(&first);
                                    return Task::batch([
                                        self.start_playing_track(first),
                                        self.ensure_pinned_and_hero_artwork(),
                                        self.queue_visible_queue_artwork_fetches(),
                                    ]);
                                }
                                if self.pending_mix_playlists.is_empty() {
                                    self.pending_mix_autoplay = false;
                                }
                            }
                        } else {
                            self.persist_queue();
                        }
                    }
                    PlaylistLoadAction::Play { force_shuffle } => {
                        if tracks.is_empty() {
                            self.status_line = format!("Playlist '{title}' has no tracks");
                        } else {
                            self.cancel_dj_voice_overlay();
                            self.consecutive_playback_errors = 0;
                            if force_shuffle {
                                self.queue.set_shuffle_enabled(true);
                            }
                            self.queue.replace_source(
                                SourceId::Playlist(pid),
                                title.clone(),
                                tracks,
                                None,
                            );
                            if self.settings.true_dj_enabled {
                                let _ = self
                                    .queue
                                    .optimize_upcoming_for_dj(self.settings.dj_archetype);
                            }
                            self.persist_queue();
                            let play_task = self
                                .pick_initial_playable_track()
                                .filter(|t| !self.queue.is_blocked(t))
                                .map(|t| {
                                    self.maybe_cold_open_on_start(&t);
                                    self.start_playing_track(t)
                                })
                                .unwrap_or_else(|| {
                                    self.status_line =
                                        format!("No playable tracks in '{title}'");
                                    Task::none()
                                });
                            return Task::batch([
                                play_task,
                                self.ensure_pinned_and_hero_artwork(),
                                self.queue_visible_artwork_fetches(),
                                self.queue_visible_queue_artwork_fetches(),
                            ]);
                        }
                    }
                }
                Task::batch([
                    self.ensure_pinned_and_hero_artwork(),
                    self.queue_visible_artwork_fetches(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::PlaylistLoadFailed { playlist_id, error } => {
                self.loading = false;
                self.script_loading_playlists.remove(&playlist_id);
                let was_mix_playlist = self
                    .pending_mix_playlists
                    .iter()
                    .any(|(id, _)| *id == playlist_id);
                self.pending_mix_playlists
                    .retain(|(id, _)| *id != playlist_id);
                if was_mix_playlist && self.pending_mix_playlists.is_empty() {
                    self.pending_mix_autoplay = false;
                }
                let safe_error = crate::diagnostics::redact_secrets(&error);
                crate::diagnostics::error(
                    "api",
                    format!("playlist load failed (id={playlist_id}): {safe_error}"),
                );
                self.status_line = format!("Playlist load error: {safe_error}");
                self.show_toast(format!(
                    "Playlist load failed: {}",
                    truncate_chars(&safe_error, 40)
                ));
                Task::none()
            }
            Message::PlayPlaylistById(pid, force_shuffle) => {
                self.context_menu = None;
                if let Some(pl) = self.loaded_playlists.get(&pid) {
                    let tracks = pl.tracks.clone();
                    let title = pl.title.clone();
                    if tracks.is_empty() {
                        self.status_line = format!("Playlist '{title}' has no tracks");
                        return Task::none();
                    }
                    self.consecutive_playback_errors = 0;
                    if force_shuffle {
                        self.queue.set_shuffle_enabled(true);
                    }
                    self.queue
                        .replace_source(SourceId::Playlist(pid), title.clone(), tracks, None);
                    if self.settings.true_dj_enabled {
                        let _ = self
                            .queue
                            .optimize_upcoming_for_dj(self.settings.dj_archetype);
                    }
                    self.persist_queue();
                    let play_task = self
                        .pick_initial_playable_track()
                        .filter(|t| !self.queue.is_blocked(t))
                        .map(|t| self.start_playing_track(t))
                        .unwrap_or_else(|| {
                            self.status_line = format!("No playable tracks in '{title}'");
                            self.show_toast("No playable tracks");
                            Task::none()
                        });
                    return Task::batch([play_task, self.queue_visible_queue_artwork_fetches()]);
                }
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
                    move |res| match res {
                        Ok(playlist) => Message::PlaylistLoaded {
                            playlist,
                            action: PlaylistLoadAction::Play { force_shuffle },
                        },
                        Err(err) => Message::PlaylistLoadFailed {
                            playlist_id: pid,
                            error: err,
                        },
                    },
                )
            }
            Message::OpenContextMenu(target) => {
                self.cancel_queue_drag();
                self.error_popover_open = false;
                self.context_menu = Some(ContextMenuState {
                    target,
                    pos: load_cursor_pos(),
                });
                Task::none()
            }
            Message::CloseContextMenu => {
                self.context_menu = None;
                Task::none()
            }
            Message::CopyToClipboard(val) => {
                self.context_menu = None;
                self.status_line = "Copied link to clipboard".to_string();
                self.show_toast("Copied link");
                iced::clipboard::write(val)
            }
            Message::MergePlaylistPressed(pid) => {
                self.context_menu = None;
                if let Some(pl) = self.loaded_playlists.get(&pid) {
                    let title = pl.title.clone();
                    let tracks = pl.tracks.clone();
                    let added = self
                        .queue
                        .merge_source(SourceId::Playlist(pid), title.clone(), tracks);
                    self.invalidate_standby();
                    let msg = format!("Merged '{title}' (+{added} tracks)");
                    self.status_line = msg.clone();
                    self.show_toast(msg);
                    self.persist_queue();
                    return self.queue_visible_queue_artwork_fetches();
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
                            action: PlaylistLoadAction::Merge,
                        },
                        Err(err) => Message::ApiError(err),
                    },
                )
            }
            Message::OmnibarChanged(val) => {
                self.omnibar_input = val;
                Task::none()
            }
            Message::FocusOmnibar => {
                self.context_menu = None;
                self.fullscreen_now_playing = false;
                if theme::theme_layout(self.settings.theme) == theme::ThemeLayout::AppleMusic
                    && self.settings.sidebar_collapsed
                {
                    self.settings.sidebar_collapsed = false;
                    self.sidebar_anim.set_target(1.0);
                    self.persist_settings();
                }
                iced::widget::operation::focus(omnibar_id())
            }
            Message::ToggleListFilter => {
                self.context_menu = None;
                self.fullscreen_now_playing = false;
                if matches!(
                    self.active_nav,
                    ActiveNav::DjRadio
                        | ActiveNav::Studio
                        | ActiveNav::Stats
                        | ActiveNav::Settings
                ) {
                    return iced::widget::operation::focus(omnibar_id());
                }
                self.list_filter_open = !self.list_filter_open;
                if self.list_filter_open {
                    iced::widget::operation::focus(list_filter_id())
                } else {
                    self.list_filter.clear();
                    self.main_scroll_y = 0.0;
                    self.queue_visible_artwork_fetches()
                }
            }
            Message::ListFilterChanged(val) => {
                self.list_filter = val;
                self.main_scroll_y = 0.0;
                self.queue_visible_artwork_fetches()
            }
            Message::CycleTrackSort(col) => {
                self.track_sort = match col {
                    TrackSortColumn::Default => TrackSort::Default,
                    TrackSortColumn::Title => match self.track_sort {
                        TrackSort::TitleAsc => TrackSort::TitleDesc,
                        TrackSort::TitleDesc => TrackSort::Default,
                        _ => TrackSort::TitleAsc,
                    },
                    TrackSortColumn::Duration => match self.track_sort {
                        TrackSort::DurationAsc => TrackSort::DurationDesc,
                        TrackSort::DurationDesc => TrackSort::Default,
                        _ => TrackSort::DurationAsc,
                    },
                };
                self.main_scroll_y = 0.0;
                self.queue_visible_artwork_fetches()
            }
            Message::OpenNowPlayingPanel => {
                self.context_menu = None;
                self.queue_tab = QueueTab::NowPlaying;
                if !self.show_queue {
                    self.show_queue = true;
                    self.right_panel_anim.set_target(1.0);
                }
                self.queue_visible_queue_artwork_fetches()
            }
            Message::ToggleXfadeSaveRow => {
                self.xfade_save_open = !self.xfade_save_open;
                if !self.xfade_save_open {
                    self.xfade_preset_name.clear();
                }
                Task::none()
            }
            Message::DragMiniWindow => {
                if let Some(id) = self.mini_window {
                    window::drag(id)
                } else {
                    Task::none()
                }
            }
            Message::CloseMiniWindow => {
                if let Some(id) = self.mini_window.take() {
                    if self.settings.scripts_enabled || self.companion_server.is_some() {
                        self.push_script_state_and_event(None);
                    }
                    window::close(id)
                } else {
                    Task::none()
                }
            }
            Message::OmnibarSubmitted => {
                let q = self.omnibar_input.trim().to_string();
                if q.is_empty() {
                    return Task::none();
                }
                self.list_filter.clear();
                self.list_filter_open = false;
                self.track_sort = TrackSort::Default;
                self.main_scroll_y = 0.0;
                self.view_enter_anim.reset_and_animate(0.0, 1.0);
                let reset_scroll = iced::widget::operation::scroll_to(
                    main_list_scroll_id(),
                    iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                );
                if looks_like_soundcloud_url(&q) {
                    let normalized = if q.starts_with("http://") || q.starts_with("https://") {
                        q
                    } else {
                        format!("https://{q}")
                    };
                    self.active_nav = ActiveNav::PasteUrl;
                    self.loading = true;
                    Task::batch([
                        reset_scroll,
                        Task::perform(
                            async move {
                                let mut client = ScClient::new(KeyringCredentialStore::default())
                                    .map_err(|e| e.to_string())?;
                                client
                                    .resolve_url(&normalized)
                                    .await
                                    .map_err(|e| e.to_string())
                            },
                            Message::UrlResolved,
                        ),
                    ])
                } else {
                    self.search_query = q.clone();
                    self.active_nav = ActiveNav::Search;
                    self.loading = true;
                    Task::batch([
                        reset_scroll,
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
                        ),
                    ])
                }
            }
            Message::SearchFinished(res) => {
                self.loading = false;
                match res {
                    Ok(items) => {
                        self.status_line = format!("Found {} tracks", items.len());
                        self.search_results = items;
                        self.main_scroll_y = 0.0;
                        return Task::batch([
                            self.ensure_pinned_and_hero_artwork(),
                            self.queue_visible_artwork_fetches(),
                        ]);
                    }
                    Err(err) => self.status_line = format!("Search error: {err}"),
                }
                Task::none()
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
                Task::batch([
                    self.ensure_pinned_and_hero_artwork(),
                    self.queue_visible_artwork_fetches(),
                ])
            }
            Message::ApiError(err) => {
                crate::diagnostics::error("api", err.as_str());
                self.loading = false;
                self.status_line = format!("API error: {err}");
                Task::none()
            }
            Message::PlayFromActiveSource(start_id, force_shuffle) => {
                self.context_menu = None;
                self.deactivate_dj_radio();
                self.cancel_dj_voice_overlay();
                let (source_id, label, tracks) = self.current_source_snapshot();
                if tracks.is_empty() {
                    self.status_line = "Nothing to play in this view".to_string();
                    return Task::none();
                }
                if let Some(id) = start_id
                    && tracks
                        .iter()
                        .find(|t| t.id == id)
                        .is_some_and(|t| self.queue.is_blocked(t))
                {
                    let msg = self.tr().toast_track_blocked;
                    self.status_line = msg.to_string();
                    self.show_toast(msg);
                    return Task::none();
                }
                self.consecutive_playback_errors = 0;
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
                let start_track = if start_id.is_none() {
                    self.pick_initial_playable_track()
                } else {
                    self.queue.current_track().cloned()
                }
                .filter(|t| !self.queue.is_blocked(t));
                if let Some(track) = start_track {
                    self.maybe_cold_open_on_start(&track);
                    return self.start_playing_track(track);
                }
                self.status_line = "No playable tracks in this view".to_string();
                self.show_toast("No playable tracks");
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
                self.invalidate_standby();
                let msg = format!("Merged '{label}' (+{added} tracks)");
                self.status_line = msg.clone();
                self.show_toast(msg);
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::PlayTrackInQueue(idx) => {
                self.context_menu = None;
                self.cancel_dj_voice_overlay();
                self.consecutive_playback_errors = 0;
                if let Some(track) = self.queue.jump_to(idx).cloned() {
                    self.persist_queue();
                    return Task::batch([
                        self.start_playing_track(track),
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
                }
                Task::none()
            }
            Message::PlayNextTrack(track) => {
                self.context_menu = None;
                if self.queue.is_blocked(&track) {
                    let msg = self.tr().toast_track_blocked;
                    self.status_line = msg.to_string();
                    self.show_toast(msg);
                    return Task::none();
                }
                let title = track.title.clone();
                if self.queue.play_next(track) {
                    self.invalidate_standby();
                    self.status_line = format!("Queued next: {title}");
                    self.show_toast(format!("Play next: {}", truncate_chars(&title, 28)));
                    self.persist_queue();
                    return Task::batch([
                        self.maybe_preload_standby(),
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
                }
                let msg = self.tr().toast_track_blocked;
                self.status_line = msg.to_string();
                self.show_toast(msg);
                Task::none()
            }
            Message::TogglePlayPause => {
                if let Some(notice) = self.playback_notice.clone() {
                    self.consecutive_playback_errors = 0;
                    let retry_track = match notice {
                        PlaybackNotice::DrmProtected(t)
                        | PlaybackNotice::StreamError { track: t, .. } => t,
                    };
                    return self.start_playing_track(retry_track);
                }
                if self.active_backend == ActiveBackend::DrmWebView {
                    if self.drm_telemetry.playing {
                        self.expected_playing = false;
                        self.drm_user_paused = true;
                        self.drm_deck.pause();
                        self.drm_telemetry.playing = false;
                        if let Some(engine) = &self.engine {
                            let _ = engine.pause();
                        }
                        self.status_line = "Paused".to_string();
                    } else if let Some(track) = self.current_track.clone() {
                        self.consecutive_playback_errors = 0;
                        if !self.drm_deck.is_running() {
                            return self.start_playing_track(track);
                        }
                        self.expected_playing = true;
                        self.drm_user_paused = false;
                        self.drm_load_started_at = Some(Instant::now());
                        self.drm_last_progress_pos = self.drm_telemetry.position_secs;
                        self.drm_last_progress_at = Some(Instant::now());
                        self.drm_deck.play();
                        self.drm_telemetry.playing = true;
                        self.status_line = "Playing (DRM)".to_string();
                    } else if let Some(track) = self.queue.current_track().cloned() {
                        self.consecutive_playback_errors = 0;
                        return self.start_playing_track(track);
                    }
                    self.push_platform_now_playing(true);
                    return Task::none();
                }
                if let Some(engine) = &self.engine {
                    let tel = engine.telemetry();
                    if tel.playing {
                        self.expected_playing = false;
                        let _ = engine.pause();
                        if self.drm_fade_out_deadline.is_some() || self.drm_telemetry.playing {
                            self.drm_deck.pause();
                            self.drm_telemetry.playing = false;
                        }
                        self.status_line = "Paused".to_string();
                    } else if let Some(track) = self.current_track.clone() {
                        if is_native_load_pending(
                            self.active_stream_loading_gen,
                            self.pending_load_baseline,
                        ) {
                            return Task::none();
                        }
                        let dur_secs = track.duration as f64 / 1000.0;
                        let near_end =
                            dur_secs > 0.0 && self.active_position_secs() >= dur_secs - 0.3;
                        if should_restart_on_play(
                            tel.load_seq,
                            self.engine_loaded_track_id,
                            track.id,
                            engine.active_decoder_eof(),
                            tel.active_deck_drained,
                            engine.active_decoder_failed().is_some(),
                            near_end,
                        ) {
                            self.consecutive_playback_errors = 0;
                            return self.start_playing_track(track);
                        }
                        self.expected_playing = true;
                        let _ = engine.resume();
                        self.status_line = "Playing".to_string();
                    } else if let Some(track) = self.queue.current_track().cloned() {
                        self.consecutive_playback_errors = 0;
                        return self.start_playing_track(track);
                    }
                    self.push_platform_now_playing(true);
                }
                Task::none()
            }
            Message::PrevPressed => {
                self.cancel_dj_voice_overlay();
                self.consecutive_playback_errors = 0;
                if let Some(track) = self.queue.go_prev().cloned() {
                    self.persist_queue();
                    return self.start_playing_track(track);
                }
                Task::none()
            }
            Message::NextPressed => {
                self.cancel_dj_voice_overlay();
                self.consecutive_playback_errors = 0;
                if self.dj_radio.is_active() {
                    let now = Instant::now();
                    self.dj_fast_skip_times
                        .retain(|t| now.duration_since(*t) <= Duration::from_secs(20));
                    self.dj_fast_skip_times.push(now);
                    if self.dj_fast_skip_times.len() >= 3 {
                        self.dj_fast_skip_times.clear();
                        return self.start_or_switch_dj_radio(None, true);
                    }
                }
                let drm_policy = self.effective_shuffle_drm_policy();
                let prev_round = self.queue.round();
                let Some(next) = self.queue.advance_next(drm_policy).cloned() else {
                    return Task::none();
                };
                if self.queue.round() != prev_round {
                    self.cancel_queue_drag();
                }
                self.persist_queue();
                let mut dj_radio_task = Task::none();
                if self.dj_radio.is_active() {
                    dj_radio_task = self.on_dj_radio_track_advanced(&next);
                } else if self.settings.true_dj_enabled && self.settings.dj_voice_enabled {
                    let now = Instant::now();
                    self.dj_fast_skip_times
                        .retain(|t| now.duration_since(*t) <= Duration::from_secs(20));
                    self.dj_fast_skip_times.push(now);
                    if self.dj_fast_skip_times.len() >= 3 {
                        self.dj_fast_skip_times.clear();
                        self.queue
                            .optimize_upcoming_for_dj(self.settings.dj_archetype);
                        self.invalidate_standby();
                        self.persist_queue();
                        self.trigger_dj_announcement(
                            DjAnnounceReason::SkipRecalibrate,
                            Some(&next),
                        );
                    }
                }
                let play_task = if self.active_backend == ActiveBackend::Native
                    && self.standby_track_id == Some(next.id)
                    && self
                        .engine
                        .as_ref()
                        .is_some_and(|e| e.has_standby_decoder())
                {
                    if self.drm_fade_out_deadline.is_some() {
                        self.stop_drm_deck_per_policy();
                    }
                    self.cancel_drm_standby();
                    let preempt_ok = if let Some(engine) = self.engine.as_mut() {
                        let tel = engine.telemetry();
                        let was_playing = tel.playing;
                        let baseline_preempts = tel.preempt_swaps;
                        let baseline_rejected = tel.standby_rejected;
                        if engine.preempt_to_standby().is_ok() {
                            if !was_playing {
                                let _ = engine.resume();
                            }
                            self.swap_baseline_preempts = Some(baseline_preempts);
                            self.swap_baseline_xfades = None;
                            self.swap_baseline_rejected = Some(baseline_rejected);
                            self.swap_started_at = Some(Instant::now());
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if preempt_ok {
                        self.on_track_became_active(next, 0.0)
                    } else {
                        self.start_playing_track(next)
                    }
                } else {
                    self.start_playing_track(next)
                };
                Task::batch([dj_radio_task, play_task])
            }
            Message::SeekFraction(frac) => {
                let Some(_track) = &self.current_track else {
                    return Task::none();
                };
                let dur_secs = self.active_duration_secs();
                if dur_secs <= 0.0 {
                    return Task::none();
                }
                let clamped = frac.clamp(0.0, 1.0);
                let target_secs = (clamped as f64) * dur_secs;
                if self.active_backend == ActiveBackend::DrmWebView {
                    self.drm_deck.seek(target_secs);
                    self.drm_telemetry.position_secs = target_secs;
                    self.drm_last_progress_pos = target_secs;
                    self.drm_last_progress_at = Some(Instant::now());
                    self.playhead_anim.snap(clamped);
                    self.push_platform_now_playing(true);
                    return Task::none();
                }
                if self.is_swap_in_flight()
                    || is_native_load_pending(
                        self.active_stream_loading_gen,
                        self.pending_load_baseline,
                    )
                {
                    return Task::none();
                }
                if let Some(engine) = &self.engine {
                    match engine.try_seek(target_secs) {
                        Ok(true) => {
                            self.seek_base_secs = target_secs;
                            self.engine_pos_at_seek = engine.telemetry().active_position_secs;
                            self.last_persisted_secs = target_secs as u64;
                            self.playhead_anim.snap(clamped);
                            self.push_platform_now_playing(true);
                        }
                        Ok(false) => {
                            crate::diagnostics::record_breadcrumb(
                                "seek ignored: active decoder unavailable or at EOF",
                            );
                        }
                        Err(err) => {
                            crate::diagnostics::warn(
                                "audio",
                                format!(
                                    "seek failed: {}",
                                    crate::diagnostics::redact_secrets(&err.to_string())
                                ),
                            );
                        }
                    }
                }
                Task::none()
            }
            Message::StreamResolved {
                track,
                streams,
                for_standby,
                generation,
                request_id,
            } => {
                if is_stale_standby_response(
                    for_standby,
                    request_id,
                    self.standby_request_id,
                    generation,
                    self.playback_generation,
                ) {
                    return Task::none();
                }
                if for_standby {
                    self.standby_loading = false;
                    self.queue.update_track(track.clone());
                    let policy = self.effective_shuffle_drm_policy();
                    if !self
                        .queue
                        .peek_next_playable(policy)
                        .is_some_and(|n| n.id == track.id)
                    {
                        return Task::none();
                    }
                    if self.is_swap_in_flight()
                        || is_native_load_pending(
                            self.active_stream_loading_gen,
                            self.pending_load_baseline,
                        )
                    {
                        self.standby_track_id = None;
                        return Task::none();
                    }
                    let Some(stream) = streams.into_iter().next() else {
                        self.standby_failed_for = Some((self.playback_generation, track.id));
                        return Task::none();
                    };
                    let al_stats = self.load_auto_level_for(track.id);
                    if let Some(engine) = self.engine.as_mut() {
                        if let Err(err) = engine.preload_standby(
                            track.id,
                            AudioSource::Resolved(stream),
                            al_stats.as_ref(),
                        ) {
                            let safe = crate::diagnostics::redact_secrets(&err.to_string());
                            crate::diagnostics::warn(
                                "audio",
                                format!("standby preload failed (track_id={}): {safe}", track.id),
                            );
                            self.standby_track_id = None;
                            if !is_preload_deferred_error(&err) {
                                self.standby_failed_for =
                                    Some((self.playback_generation, track.id));
                            }
                        } else {
                            self.standby_track_id = Some(track.id);
                            self.standby_failed_for = None;
                        }
                    }
                    return Task::none();
                }

                if generation != self.playback_generation {
                    return Task::none();
                }
                self.active_stream_loading_gen = None;
                self.active_load_started_at = None;
                self.current_track = Some(track.clone());
                self.queue.update_track(track.clone());
                self.clear_swap_baselines();
                let al_stats = self.load_auto_level_for(track.id);
                self.current_auto_level = al_stats.clone();
                let mut iter = streams.into_iter();
                let mut last_err = None;
                let mut invalidated = false;
                let mut loaded = false;
                if let Some(engine) = self.engine.as_mut() {
                    while let Some(candidate) = iter.next() {
                        let load_baseline = engine.telemetry().load_seq;
                        match engine.load_active(
                            track.id,
                            AudioSource::Resolved(candidate),
                            al_stats.as_ref(),
                        ) {
                            Ok(()) => {
                                self.engine_loaded_track_id = Some(track.id);
                                self.pending_load_baseline = Some(load_baseline);
                                self.active_load_started_at = Some(Instant::now());
                                self.active_fallback_streams = iter.collect();
                                let pause_after_load = self.pending_reload_seek_secs.is_some_and(
                                    |(reload_gen, _, should_play)| {
                                        reload_gen == self.playback_generation && !should_play
                                    },
                                );
                                if pause_after_load {
                                    let _ = engine.pause();
                                    self.expected_playing = false;
                                }
                                crate::diagnostics::record_breadcrumb(format!(
                                    "native playback started (track_id={})",
                                    track.id
                                ));
                                self.status_line = if pause_after_load {
                                    format!("Paused: {} — {}", track.artist_name(), track.title)
                                } else {
                                    format!("Playing: {} — {}", track.artist_name(), track.title)
                                };
                                self.seek_base_secs = 0.0;
                                self.engine_pos_at_seek = 0.0;
                                self.push_platform_now_playing(true);
                                loaded = true;
                                break;
                            }
                            Err(err) => {
                                let queue_full =
                                    matches!(err, sc_audio::AudioError::CommandQueueFull);
                                if !queue_full && !invalidated {
                                    invalidate_playback_stream_cache(
                                        Arc::clone(&self.playback_api_client),
                                        self.rt_handle.as_ref(),
                                        track.id,
                                    );
                                    invalidated = true;
                                }
                                let safe = crate::diagnostics::redact_secrets(&err.to_string());
                                crate::diagnostics::error(
                                    "audio",
                                    format!("load_active failed (track_id={}): {safe}", track.id),
                                );
                                last_err = Some(safe);
                                if queue_full {
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    return self.handle_track_playback_failure(
                        track.clone(),
                        PlaybackNotice::StreamError {
                            track,
                            message: "Audio engine is not initialized".to_string(),
                        },
                        false,
                    );
                }
                if !loaded {
                    if !invalidated {
                        invalidate_playback_stream_cache(
                            Arc::clone(&self.playback_api_client),
                            self.rt_handle.as_ref(),
                            track.id,
                        );
                    }
                    let message =
                        last_err.unwrap_or_else(|| "No playable audio stream returned".to_string());
                    return self.handle_track_playback_failure(
                        track.clone(),
                        PlaybackNotice::StreamError { track, message },
                        true,
                    );
                }
                let dur_secs = track.duration as f64 / 1000.0;
                if dur_secs > 0.0
                    && dur_secs
                        <= native_preload_window_secs(
                            self.settings.crossfade_duration_secs,
                            self.settings.playback_speed,
                        )
                {
                    return self.maybe_preload_standby();
                }
                Task::none()
            }
            Message::StreamResolveFailed {
                track,
                for_standby,
                generation,
                request_id,
                drm_only,
                error,
            } => {
                if is_stale_standby_response(
                    for_standby,
                    request_id,
                    self.standby_request_id,
                    generation,
                    self.playback_generation,
                ) {
                    return Task::none();
                }
                if for_standby {
                    self.standby_loading = false;
                    self.standby_failed_for = Some((self.playback_generation, track.id));
                    if drm_only || !track.is_stub() {
                        self.queue.update_track(track);
                    }
                    return Task::none();
                }
                if generation != self.playback_generation {
                    return Task::none();
                }
                self.active_stream_loading_gen = None;
                self.active_load_started_at = None;
                if drm_only || !track.is_stub() {
                    self.queue.update_track(track.clone());
                }
                if drm_only {
                    crate::diagnostics::warn(
                        "stream",
                        format!(
                            "DRM-only track (track_id={}, webview_enabled={})",
                            track.id, self.settings.drm_webview_playback_enabled
                        ),
                    );
                    if self.settings.drm_webview_playback_enabled {
                        self.last_ended_playback_gen = Some(self.playback_generation);
                        return self.start_drm_track(track);
                    }
                    let auto_advance = self.settings.drm_policy == DrmPolicy::SkipInShuffle;
                    self.current_track = None;
                    self.fullscreen_now_playing = false;
                    return self.handle_track_playback_failure(
                        track.clone(),
                        PlaybackNotice::DrmProtected(track),
                        auto_advance,
                    );
                }
                let safe_error = crate::diagnostics::redact_secrets(&error);
                crate::diagnostics::error(
                    "stream",
                    format!(
                        "stream resolve failed (track_id={}): {safe_error}",
                        track.id
                    ),
                );
                self.handle_track_playback_failure(
                    track.clone(),
                    PlaybackNotice::StreamError {
                        track,
                        message: safe_error,
                    },
                    true,
                )
            }
            Message::DismissPlaybackNotice => {
                self.playback_notice = None;
                Task::none()
            }
            Message::RetryTrack(track) => {
                self.cancel_dj_voice_overlay();
                self.consecutive_playback_errors = 0;
                if self.playback_notice.is_some()
                    && self.current_track.as_ref().is_some_and(|t| t.id == track.id)
                {
                    self.last_ended_playback_gen = Some(self.playback_generation);
                }
                self.start_playing_track(track)
            }
            Message::WaveformLoaded { track_id, bars } => {
                if self.current_track.as_ref().is_some_and(|t| t.id == track_id) {
                    self.current_waveform = bars;
                    self.waveform_reveal_anim.reset_and_animate(0.0, 1.0);
                    if self.settings.scripts_enabled || self.companion_server.is_some() {
                        self.push_script_state_and_event(None);
                    }
                }
                Task::none()
            }
            Message::ArtworkLoaded {
                url,
                bytes,
                dominant_color,
            } => {
                if let Some(ref data) = bytes {
                    self.maybe_update_companion_artwork_for_url(&url, data);
                }
                self.artwork_cache
                    .mark_finished_with_color(&url, bytes, dominant_color);
                Task::none()
            }
            Message::LyricsLoaded { track_id, result } => {
                if self.lyrics_track_id == Some(track_id) {
                    self.lyrics_loading = false;
                    if self.current_track.as_ref().is_some_and(|t| t.id == track_id) {
                        self.lyrics_last_active_idx = None;
                        match result {
                            Ok(data) => {
                                self.lyrics_data = Some(data);
                                self.lyrics_error = None;
                            }
                            Err(err) => {
                                self.lyrics_data = None;
                                self.lyrics_error = Some(err);
                            }
                        }
                        return self.tick_lyrics_autoscroll();
                    }
                    self.lyrics_track_id = None;
                    self.lyrics_data = None;
                    self.lyrics_error = None;
                    self.lyrics_last_active_idx = None;
                }
                Task::none()
            }
            Message::LyricsScrolled {
                fullscreen,
                y,
                max_scroll,
            } => {
                let last_auto = if fullscreen {
                    self.lyrics_last_auto_scroll_fs
                } else {
                    self.lyrics_last_auto_scroll_panel
                };
                let clamped_max = max_scroll.max(0.0);
                let is_auto = last_auto.is_some_and(|(auto_y, at)| {
                    at.elapsed() <= Duration::from_millis(350)
                        && ((y - auto_y).abs() <= 2.5
                            || (auto_y >= clamped_max && (y - clamped_max).abs() <= 2.5))
                });
                if !is_auto {
                    self.lyrics_manual_scroll_until = Some(Instant::now() + Duration::from_secs(4));
                }
                Task::none()
            }
            Message::RetryLyricsFetch => {
                self.reset_lyrics_state();
                self.ensure_lyrics_for_current_track_inner(true)
            }
            Message::SeekToSeconds(secs) => self.seek_to_seconds(secs),
            Message::PlaybackSpeedChanged(speed) => {
                let clean = speed.clamp(0.5, 1.75);
                self.settings.playback_speed = clean;
                if let Some(engine) = &self.engine {
                    let _ = engine.set_playback_speed(clean);
                }
                self.mark_settings_dirty();
                Task::none()
            }
            Message::ReverbMixChanged(mix) => {
                let clean = mix.clamp(0.0, 0.85);
                self.settings.reverb_mix = clean;
                if let Some(engine) = &self.engine {
                    let _ = engine.set_reverb(clean, self.settings.reverb_room);
                }
                self.mark_settings_dirty();
                Task::none()
            }
            Message::ReverbRoomChanged(room) => {
                let clean = room.clamp(0.15, 0.95);
                self.settings.reverb_room = clean;
                if let Some(engine) = &self.engine {
                    let _ = engine.set_reverb(self.settings.reverb_mix, clean);
                }
                self.mark_settings_dirty();
                Task::none()
            }
            Message::ApplyAudioFxPreset { speed, mix, room } => {
                self.settings.playback_speed = speed.clamp(0.5, 1.75);
                self.settings.reverb_mix = mix.clamp(0.0, 0.85);
                self.settings.reverb_room = room.clamp(0.15, 0.95);
                if let Some(engine) = &self.engine {
                    let _ = engine.set_playback_speed(self.settings.playback_speed);
                    let _ = engine.set_reverb(self.settings.reverb_mix, self.settings.reverb_room);
                }
                self.persist_settings();
                Task::none()
            }
            Message::ToggleFullscreenNowPlaying => {
                if self.current_track.is_none() {
                    self.fullscreen_now_playing = false;
                    return Task::none();
                }
                self.fullscreen_now_playing = !self.fullscreen_now_playing;
                self.lyrics_last_active_idx = None;
                if self.fullscreen_now_playing {
                    return Task::batch([
                        self.ensure_lyrics_for_current_track(),
                        self.ensure_pinned_and_hero_artwork(),
                    ]);
                }
                Task::none()
            }
            Message::CloseFullscreenNowPlaying => {
                self.fullscreen_now_playing = false;
                Task::none()
            }
            Message::ToggleFullscreenLyrics => {
                self.fullscreen_show_lyrics = !self.fullscreen_show_lyrics;
                self.lyrics_last_active_idx = None;
                if self.fullscreen_show_lyrics {
                    return self.ensure_lyrics_for_current_track();
                }
                Task::none()
            }
            Message::QueueDragStart(idx) => {
                self.context_menu = None;
                let Some(track_id) = self.queue.track_at(idx).map(|t| t.id) else {
                    self.cancel_queue_drag();
                    return Task::none();
                };
                QUEUE_DRAG_ACTIVE.store(true, Ordering::Relaxed);
                self.queue_drag_from = Some(idx);
                self.queue_drag_over = Some(idx);
                self.queue_drag_track_id = Some(track_id);
                Task::none()
            }
            Message::QueueDragHover(idx) => {
                if self.queue_drag_from.is_some() {
                    self.queue_drag_over = Some(idx);
                }
                Task::none()
            }
            Message::QueueDragEnd => {
                QUEUE_DRAG_ACTIVE.store(false, Ordering::Relaxed);
                let from = self.queue_drag_from.take();
                let to = self.queue_drag_over.take();
                let drag_track_id = self.queue_drag_track_id.take();
                if let (Some(f), Some(t), Some(expected_id)) = (from, to, drag_track_id)
                    && f != t
                    && self.queue.track_at(f).map(|tr| tr.id) == Some(expected_id)
                {
                    let min_movable = self.queue_min_movable();
                    let max_idx = self.queue.len().saturating_sub(1);
                    let clamped_to = t.clamp(min_movable, max_idx);
                    if f >= min_movable && f != clamped_to && self.queue.move_slot(f, clamped_to) {
                        self.invalidate_standby();
                        self.persist_queue();
                        return Task::batch([
                            self.maybe_preload_standby(),
                            self.queue_visible_queue_artwork_fetches(),
                        ]);
                    }
                }
                Task::none()
            }
            Message::CancelQueueDrag => {
                self.cancel_queue_drag();
                Task::none()
            }
            Message::BlockTrack(track) => {
                self.context_menu = None;
                self.cancel_queue_drag();
                if track.id == 0 {
                    return Task::none();
                }
                let label = format!("{} — {}", track.artist_name(), track.title);
                if let Some(storage) = &self.storage
                    && let Ok(st) = storage.lock()
                {
                    let _ = st
                        .db
                        .add_blocklist_entry(BlocklistKind::Track, track.id, &label, now_unix());
                    self.blocklist = st.db.load_blocklist().unwrap_or_default();
                } else {
                    self.blocklist
                        .retain(|e| !(e.kind == BlocklistKind::Track && e.target_id == track.id));
                    self.blocklist.insert(
                        0,
                        BlocklistEntry {
                            kind: BlocklistKind::Track,
                            target_id: track.id,
                            label: label.clone(),
                            created_at: now_unix(),
                        },
                    );
                }
                let blocked_current = self.current_track.as_ref().is_some_and(|t| t.id == track.id);
                self.apply_blocklist_to_queue();
                self.invalidate_standby();
                self.persist_queue();
                self.show_toast(format!(
                    "{}: {}",
                    self.tr().toast_blocked_prefix,
                    truncate_chars(&track.title, 28)
                ));
                if blocked_current {
                    return self.advance_after_block();
                }
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::BlockArtist {
                artist_id,
                artist_name,
            } => {
                self.context_menu = None;
                self.cancel_queue_drag();
                if artist_id == 0 {
                    return Task::none();
                }
                if let Some(storage) = &self.storage
                    && let Ok(st) = storage.lock()
                {
                    let _ = st.db.add_blocklist_entry(
                        BlocklistKind::Artist,
                        artist_id,
                        &artist_name,
                        now_unix(),
                    );
                    self.blocklist = st.db.load_blocklist().unwrap_or_default();
                } else {
                    self.blocklist
                        .retain(|e| !(e.kind == BlocklistKind::Artist && e.target_id == artist_id));
                    self.blocklist.insert(
                        0,
                        BlocklistEntry {
                            kind: BlocklistKind::Artist,
                            target_id: artist_id,
                            label: artist_name.clone(),
                            created_at: now_unix(),
                        },
                    );
                }
                let blocked_current = self
                    .current_track
                    .as_ref()
                    .and_then(|t| t.user.as_ref())
                    .is_some_and(|u| u.id == artist_id);
                self.apply_blocklist_to_queue();
                self.invalidate_standby();
                self.persist_queue();
                self.show_toast(format!(
                    "{}: {}",
                    self.tr().toast_blocked_artist_prefix,
                    truncate_chars(&artist_name, 26)
                ));
                if blocked_current {
                    return self.advance_after_block();
                }
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::UnblockEntry { kind, target_id } => {
                if let Some(storage) = &self.storage
                    && let Ok(st) = storage.lock()
                {
                    let _ = st.db.remove_blocklist_entry(kind, target_id);
                    self.blocklist = st.db.load_blocklist().unwrap_or_default();
                } else {
                    self.blocklist
                        .retain(|e| !(e.kind == kind && e.target_id == target_id));
                }
                self.apply_blocklist_to_queue();
                let msg = self.tr().toast_unblocked;
                self.show_toast(msg);
                Task::none()
            }
            Message::ToggleSaveMixRow => {
                self.mix_save_row_open = !self.mix_save_row_open;
                if !self.mix_save_row_open {
                    self.mix_save_name.clear();
                } else if self.mix_save_name.is_empty() {
                    let labels: Vec<&str> = self
                        .queue
                        .active_sources()
                        .iter()
                        .filter(|(s, _)| {
                            matches!(s, SourceId::Likes | SourceId::Feed | SourceId::Playlist(_))
                        })
                        .take(2)
                        .map(|(_, l)| l.as_str())
                        .collect();
                    if !labels.is_empty() {
                        self.mix_save_name = labels.join(" + ");
                    }
                }
                Task::none()
            }
            Message::SaveMixNameChanged(val) => {
                self.mix_save_name = val.chars().take(80).collect();
                Task::none()
            }
            Message::ConfirmSaveMix => {
                let sources: Vec<SavedMixSource> = self
                    .queue
                    .active_sources()
                    .iter()
                    .filter_map(|(src, label)| match src {
                        SourceId::Likes => Some(SavedMixSource {
                            kind: SavedMixSourceKind::Likes,
                            playlist_id: None,
                            label: label.clone(),
                        }),
                        SourceId::Feed => Some(SavedMixSource {
                            kind: SavedMixSourceKind::Feed,
                            playlist_id: None,
                            label: label.clone(),
                        }),
                        SourceId::Playlist(pid) => Some(SavedMixSource {
                            kind: SavedMixSourceKind::Playlist,
                            playlist_id: Some(*pid),
                            label: label.clone(),
                        }),
                        _ => None,
                    })
                    .collect();
                let name = self.mix_save_name.trim().to_string();
                if name.is_empty() || sources.is_empty() {
                    return Task::none();
                }
                if let Some(storage) = &self.storage {
                    let save_out = match storage.lock() {
                        Ok(st) => st
                            .db
                            .save_mix(&name, &sources, now_unix())
                            .map(|saved| {
                                let mixes = st.db.load_saved_mixes().unwrap_or_default();
                                (mixes, saved.name)
                            })
                            .map_err(|e| e.to_string()),
                        Err(_) => Err("storage lock poisoned".to_string()),
                    };
                    match save_out {
                        Ok((mixes, saved_name)) => {
                            self.saved_mixes = mixes;
                            self.mix_save_row_open = false;
                            self.mix_save_name.clear();
                            let t = self.tr();
                            self.show_toast(format!("{}: {}", t.mix_saved_toast, saved_name));
                        }
                        Err(err) => {
                            let safe = crate::diagnostics::redact_secrets(&err);
                            crate::diagnostics::error("storage", format!("save_mix failed: {safe}"));
                            self.status_line = format!("Failed to save mix: {safe}");
                            self.show_toast(format!(
                                "Failed to save mix: {}",
                                truncate_chars(&safe, 40)
                            ));
                        }
                    }
                } else {
                    let next_id = self
                        .saved_mixes
                        .iter()
                        .map(|m| m.id)
                        .max()
                        .unwrap_or(0)
                        .saturating_add(1);
                    self.saved_mixes
                        .retain(|m| !m.name.eq_ignore_ascii_case(&name));
                    self.saved_mixes.insert(
                        0,
                        SavedMix {
                            id: next_id,
                            name: name.clone(),
                            sources,
                            created_at: now_unix(),
                        },
                    );
                    self.mix_save_row_open = false;
                    self.mix_save_name.clear();
                    let t = self.tr();
                    self.show_toast(format!("{}: {}", t.mix_saved_toast, name));
                }
                Task::none()
            }
            Message::LoadSavedMix(mix_id) => {
                self.context_menu = None;
                self.deactivate_dj_radio();
                self.cancel_queue_drag();
                let Some(mix) = self.saved_mixes.iter().find(|m| m.id == mix_id).cloned() else {
                    return Task::none();
                };
                self.cancel_dj_voice_overlay();
                self.invalidate_standby();
                self.consecutive_playback_errors = 0;
                self.queue.clear();
                self.queue.set_shuffle_enabled(true);
                self.pending_mix_playlists.clear();
                self.pending_mix_autoplay = false;
                let mut tasks = Vec::new();
                for src in &mix.sources {
                    match src.kind {
                        SavedMixSourceKind::Likes => {
                            if !self.likes.is_empty() {
                                self.queue.merge_source(
                                    SourceId::Likes,
                                    "Likes".to_string(),
                                    self.likes.clone(),
                                );
                            }
                        }
                        SavedMixSourceKind::Feed => {
                            if !self.feed.is_empty() {
                                self.queue.merge_source(
                                    SourceId::Feed,
                                    "Feed".to_string(),
                                    self.feed.clone(),
                                );
                            }
                        }
                        SavedMixSourceKind::Playlist => {
                            if let Some(pid) = src.playlist_id {
                                if let Some(pl) = self.loaded_playlists.get(&pid) {
                                    self.queue.merge_source(
                                        SourceId::Playlist(pid),
                                        pl.title.clone(),
                                        pl.tracks.clone(),
                                    );
                                } else {
                                    self.pending_mix_playlists.push((pid, src.label.clone()));
                                    let secret = self
                                        .playlists
                                        .iter()
                                        .find(|p| p.id == pid)
                                        .and_then(|p| p.secret_token.clone());
                                    tasks.push(Task::perform(
                                        async move {
                                            let mut client =
                                                ScClient::new(KeyringCredentialStore::default())
                                                    .map_err(|e| e.to_string())?;
                                            client
                                                .fetch_playlist_full(pid, secret.as_deref())
                                                .await
                                                .map_err(|e| e.to_string())
                                        },
                                        move |res| match res {
                                            Ok(playlist) => Message::PlaylistLoaded {
                                                playlist,
                                                action: PlaylistLoadAction::Merge,
                                            },
                                            Err(err) => Message::PlaylistLoadFailed {
                                                playlist_id: pid,
                                                error: err,
                                            },
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
                self.apply_blocklist_to_queue();
                if self.settings.true_dj_enabled {
                    let _ = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                }
                self.persist_queue();
                self.show_toast(format!(
                    "{}: {}",
                    self.tr().toast_loaded_mix_prefix,
                    mix.name
                ));
                if let Some(first) = self
                    .pick_initial_playable_track()
                    .filter(|t| !self.queue.is_blocked(t))
                {
                    self.pending_mix_autoplay = false;
                    self.maybe_cold_open_on_start(&first);
                    tasks.push(self.start_playing_track(first));
                } else {
                    if self.queue.is_empty() {
                        self.emit_track_ended_if_needed(false, true);
                        self.expected_playing = false;
                        self.playback_generation = self.alloc_generation();
                        self.active_stream_loading_gen = None;
                        self.pending_load_baseline = None;
                        self.active_load_started_at = None;
                        self.active_fallback_streams.clear();
                        self.pending_reload_seek_secs = None;
                        self.engine_loaded_track_id = None;
                        self.clear_swap_baselines();
                        if let Some(engine) = &self.engine {
                            let _ = engine.pause();
                        }
                        self.drm_last_progress_pos = 0.0;
                        self.drm_telemetry = DrmTelemetry::default();
                        self.stop_drm_deck_per_policy();
                        self.active_backend = ActiveBackend::Native;
                        self.current_track = None;
                        self.current_waveform = default_waveform();
                        self.fullscreen_now_playing = false;
                        self.reset_lyrics_state();
                        self.playback_notice = None;
                        self.track_listen_accum_secs = 0.0;
                        self.track_listen_last_sample = None;
                        self.refresh_companion_artwork_from_disk();
                        self.dock_anim.set_target(0.0);
                        self.push_platform_now_playing(true);
                    }
                    self.pending_mix_autoplay =
                        self.queue.is_empty() && !self.pending_mix_playlists.is_empty();
                }
                tasks.push(self.queue_visible_queue_artwork_fetches());
                Task::batch(tasks)
            }
            Message::DeleteSavedMix(mix_id) => {
                if let Some(storage) = &self.storage
                    && let Ok(st) = storage.lock()
                {
                    let _ = st.db.delete_saved_mix(mix_id);
                    self.saved_mixes = st.db.load_saved_mixes().unwrap_or_default();
                } else {
                    self.saved_mixes.retain(|m| m.id != mix_id);
                }
                Task::none()
            }
            Message::VolumeChanged(v) => {
                self.settings.volume = v.clamp(0.0, 1.0);
                if self.muted && self.settings.volume > 0.0 {
                    self.muted = false;
                    if let Some(engine) = &self.engine {
                        let _ = engine.set_muted(false);
                    }
                    if self.drm_deck.is_running() {
                        self.drm_deck.set_muted(false);
                    }
                }
                self.volume_anim.snap(self.settings.volume);
                let gain = self.effective_volume_gain();
                if let Some(engine) = &self.engine {
                    let _ = engine.set_volume(gain);
                }
                if self.drm_deck.is_running() {
                    self.drm_deck.set_volume(self.effective_drm_volume_gain());
                }
                self.mark_settings_dirty();
                Task::none()
            }
            Message::ToggleMute => {
                self.muted = !self.muted;
                self.volume_anim
                    .set_target(if self.muted { 0.0 } else { self.settings.volume });
                if let Some(engine) = &self.engine {
                    let _ = engine.set_muted(self.muted);
                }
                if self.drm_deck.is_running() {
                    self.drm_deck.set_muted(self.muted);
                }
                Task::none()
            }
            Message::ToggleCrossfade => {
                self.settings.crossfade_enabled = !self.settings.crossfade_enabled;
                self.persist_settings();
                Task::none()
            }
            Message::CrossfadeDurationChanged(secs) => {
                self.settings.crossfade_duration_secs = secs.clamp(1.0, 15.0);
                self.script_fade_in_secs = None;
                self.script_fade_out_secs = None;
                self.mark_settings_dirty();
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
                self.mark_settings_dirty();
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
                self.xfade_save_open = false;
                self.status_line = format!("Saved crossfade preset '{name}'");
                self.show_toast(format!("Saved preset '{name}'"));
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
            Message::ToggleEqSaveRow => {
                self.eq_save_open = !self.eq_save_open;
                if !self.eq_save_open {
                    self.eq_preset_name.clear();
                } else if self
                    .settings
                    .custom_eq_presets
                    .iter()
                    .any(|p| p.name == self.settings.eq.preset_name)
                {
                    self.eq_preset_name = self.settings.eq.preset_name.clone();
                }
                Task::none()
            }
            Message::ResetEqFlat => {
                self.settings.eq = EqSettings {
                    enabled: true,
                    bands_db: [0.0; 5],
                    preset_name: "Flat".to_string(),
                };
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
                    self.mark_settings_dirty();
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
                self.eq_save_open = false;
                self.status_line = format!("Saved EQ preset '{name}'");
                self.show_toast(format!("Saved EQ '{name}'"));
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
                if let Some(engine) = self.engine.as_ref() {
                    let _ = engine.set_auto_level_enabled(self.settings.auto_level_enabled);
                }
                self.status_line = if self.settings.auto_level_enabled {
                    "Auto-Level enabled".to_string()
                } else {
                    "Auto-Level disabled".to_string()
                };
                self.persist_settings();
                Task::none()
            }
            Message::SetAutoLevelTarget(target) => {
                self.settings.auto_level_target = target;
                if let Some(engine) = self.engine.as_ref() {
                    let _ = engine.set_auto_level_target_lufs(target.target_lufs());
                }
                self.status_line = format!("Auto-Level target: {}", target.label());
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
                    if self.settings.dj_voice_enabled {
                        self.start_dj_voice_sidecar(true);
                    }
                    let moved = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                    self.invalidate_standby();
                    let msg = format!(
                        "True DJ ON ({}, reordered {moved} slots)",
                        self.settings.dj_archetype.label()
                    );
                    self.last_dj_status = Some(msg.clone());
                    self.status_line = msg;
                    self.persist_queue();
                    return self.maybe_preload_standby();
                }
                self.cancel_dj_voice_overlay();
                self.dj_voice_client.shutdown();
                self.dj_voice_status = DjVoiceStatus::Off;
                self.dj_pending_cold_open = false;
                self.dj_pending_preview = false;
                self.dj_last_spoken_line = None;
                self.last_dj_status = Some("True DJ OFF".to_string());
                self.status_line = "True DJ disabled".to_string();
                Task::none()
            }
            Message::SelectDjArchetype(arch) => {
                self.settings.dj_archetype = arch;
                self.persist_settings();
                if self.settings.true_dj_enabled {
                    let moved = self.queue.optimize_upcoming_for_dj(arch);
                    self.invalidate_standby();
                    let msg = format!("DJ Archetype: {} (reordered {moved})", arch.label());
                    self.last_dj_status = Some(msg.clone());
                    self.status_line = msg;
                    if self.settings.dj_voice_enabled && self.is_playing() {
                        let cur = self.current_track.clone();
                        self.trigger_dj_announcement(DjAnnounceReason::VibeSwitch, cur.as_ref());
                    }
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
                self.invalidate_standby();
                let msg = format!(
                    "Optimized queue ({}, moved {moved} slots)",
                    self.settings.dj_archetype.label()
                );
                self.last_dj_status = Some(msg.clone());
                self.status_line = msg;
                self.show_toast(format!("Optimized {moved} queue slots"));
                if self.settings.true_dj_enabled
                    && self.settings.dj_voice_enabled
                    && self.is_playing()
                {
                    let cur = self.current_track.clone();
                    self.trigger_dj_announcement(DjAnnounceReason::VibeSwitch, cur.as_ref());
                }
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::DockDjPressed => {
                if self.dj_radio.is_active() {
                    return self.start_or_switch_dj_radio(None, true);
                }
                if !self.settings.true_dj_enabled {
                    self.settings.true_dj_enabled = true;
                    let moved = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                    self.invalidate_standby();
                    self.persist_settings();
                    self.persist_queue();
                    if self.settings.dj_voice_enabled {
                        self.start_dj_voice_sidecar(true);
                    }
                    let msg = format!("True DJ ON · {}", self.settings.dj_archetype.label());
                    self.last_dj_status = Some(format!(
                        "True DJ ON ({}, reordered {moved} slots)",
                        self.settings.dj_archetype.label()
                    ));
                    self.status_line = msg.clone();
                    self.show_toast(msg);
                    return self.maybe_preload_standby();
                }
                let next_arch = match self.settings.dj_archetype {
                    DjArchetype::DeepFlow => DjArchetype::PeakEnergy,
                    DjArchetype::PeakEnergy => DjArchetype::Discovery,
                    DjArchetype::Discovery => DjArchetype::Warmup,
                    DjArchetype::Warmup => DjArchetype::DeepFlow,
                };
                self.settings.dj_archetype = next_arch;
                let moved = self.queue.optimize_upcoming_for_dj(next_arch);
                self.invalidate_standby();
                self.persist_settings();
                self.persist_queue();
                let toast_msg = format!("Vibe switched · {}", next_arch.label());
                self.last_dj_status = Some(format!(
                    "DJ Archetype: {} (reordered {moved})",
                    next_arch.label()
                ));
                self.status_line = toast_msg.clone();
                self.show_toast(toast_msg);
                if self.settings.dj_voice_enabled && self.is_playing() {
                    let cur = self.current_track.clone();
                    self.trigger_dj_announcement(DjAnnounceReason::VibeSwitch, cur.as_ref());
                }
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::DockDjRightPressed => {
                if self.dj_radio.is_active() {
                    if self.active_nav == ActiveNav::DjRadio {
                        return self.update(Message::StopDjRadio);
                    }
                    return self.update(Message::SelectNav(ActiveNav::DjRadio));
                }
                if self.settings.true_dj_enabled {
                    self.settings.true_dj_enabled = false;
                    self.persist_settings();
                    self.cancel_dj_voice_overlay();
                    self.dj_voice_client.shutdown();
                    self.dj_voice_status = DjVoiceStatus::Off;
                    self.dj_pending_cold_open = false;
                    self.dj_pending_preview = false;
                    self.dj_last_spoken_line = None;
                    self.last_dj_status = Some("True DJ OFF".to_string());
                    self.status_line = "True DJ OFF".to_string();
                    self.show_toast("True DJ OFF");
                    return Task::none();
                }
                self.update(Message::SelectNav(ActiveNav::Studio))
            }
            Message::ToggleDjVoiceEnabled => {
                self.settings.dj_voice_enabled = !self.settings.dj_voice_enabled;
                if self.settings.dj_voice_enabled {
                    if !self.settings.true_dj_enabled {
                        self.settings.true_dj_enabled = true;
                        let _ = self
                            .queue
                            .optimize_upcoming_for_dj(self.settings.dj_archetype);
                        self.invalidate_standby();
                        self.persist_queue();
                    }
                    self.persist_settings();
                    self.start_dj_voice_sidecar(true);
                    self.show_toast("AI DJ Voice enabled");
                } else {
                    self.persist_settings();
                    self.cancel_dj_voice_overlay();
                    self.dj_voice_client.shutdown();
                    self.dj_voice_status = DjVoiceStatus::Off;
                    self.dj_pending_cold_open = false;
                    self.dj_pending_preview = false;
                    self.dj_last_spoken_line = None;
                    self.show_toast("AI DJ Voice unloaded");
                }
                Task::none()
            }
            Message::SelectDjVoiceModel(model) => {
                if self.settings.dj_voice_model == model {
                    return Task::none();
                }
                self.settings.dj_voice_model = model;
                self.persist_settings();
                if self.settings.true_dj_enabled && self.settings.dj_voice_enabled {
                    self.dj_pending_preview = false;
                    self.cancel_dj_voice_overlay();
                    self.start_dj_voice_sidecar(false);
                }
                Task::none()
            }
            Message::SelectDjVoiceId(voice) => {
                if self.settings.dj_voice_id == voice {
                    return Task::none();
                }
                self.settings.dj_voice_id = voice;
                self.persist_settings();
                self.cancel_dj_voice_overlay();
                Task::none()
            }
            Message::SelectDjTalkFrequency(freq) => {
                self.settings.dj_talk_frequency = freq;
                self.dj_tracks_since_spoke = 0;
                self.persist_settings();
                Task::none()
            }
            Message::DjVoiceVolumeChanged(v) => {
                let clamped = v.clamp(0.20, 1.40);
                self.settings.dj_voice_volume = clamped;
                if let Some(engine) = &self.engine {
                    let _ = engine.set_voice_gain(clamped);
                }
                self.mark_settings_dirty();
                Task::none()
            }
            Message::PreviewDjVoice => {
                self.cancel_dj_voice_overlay();
                if !self.settings.dj_voice_enabled || !self.settings.true_dj_enabled {
                    self.settings.true_dj_enabled = true;
                    self.settings.dj_voice_enabled = true;
                    let _ = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                    self.invalidate_standby();
                    self.persist_queue();
                    self.persist_settings();
                    self.dj_pending_preview = true;
                    self.start_dj_voice_sidecar(false);
                    return Task::none();
                }
                let can_dispatch = matches!(self.dj_voice_status, DjVoiceStatus::Ready { .. })
                    || (self.dj_voice_client.is_running()
                        && self.dj_voice_client.has_been_ready()
                        && matches!(self.dj_voice_status, DjVoiceStatus::Downloading { .. }));
                if !can_dispatch {
                    self.dj_pending_preview = true;
                    if !self.dj_voice_client.is_running()
                        || matches!(self.dj_voice_status, DjVoiceStatus::Error(_))
                    {
                        self.dj_voice_client.shutdown();
                        self.start_dj_voice_sidecar(false);
                    }
                    return Task::none();
                }
                self.dj_pending_preview = false;
                let cur = self.current_track.clone();
                self.trigger_dj_announcement(DjAnnounceReason::VoicePreview, cur.as_ref());
                Task::none()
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
                        if added > 0
                            && self.settings.true_dj_enabled
                            && self.settings.dj_voice_enabled
                        {
                            let seed_track = self.current_track.clone();
                            self.trigger_dj_announcement(
                                DjAnnounceReason::DiscoveryExpand,
                                seed_track.as_ref(),
                            );
                        }
                        self.invalidate_standby();
                        self.persist_queue();
                        return Task::batch([
                            self.maybe_preload_standby(),
                            self.queue_visible_queue_artwork_fetches(),
                        ]);
                    }
                    Err(err) => {
                        self.last_dj_status = Some(format!("DJ Expand error: {err}"));
                        self.status_line = format!("DJ Expand error: {err}");
                    }
                }
                Task::none()
            }
            Message::StartDjRadio => self.start_or_switch_dj_radio(None, false),
            Message::StopDjRadio => {
                self.deactivate_dj_radio();
                self.cancel_dj_voice_overlay();
                self.persist_queue();
                self.status_line = "DJ session stopped".to_string();
                self.show_toast("DJ stopped");
                Task::none()
            }
            Message::DjRadioSkipVibe => self.start_or_switch_dj_radio(None, true),
            Message::DjRadioPickChapter(kind) => self.start_or_switch_dj_radio(Some(kind), true),
            Message::ToggleDjRadioDiscovery => {
                self.settings.dj_radio_include_discovery =
                    !self.settings.dj_radio_include_discovery;
                self.persist_settings();
                if self.settings.dj_radio_include_discovery {
                    self.show_toast("SoundCloud Discovery ON");
                    return self.maybe_prefetch_dj_discovery();
                }
                self.dj_pending_discovery_start = false;
                self.show_toast("SoundCloud Discovery OFF");
                Task::none()
            }
            Message::DjRadioDiscoveryFetched {
                seed_artist,
                seed_title,
                result,
            } => {
                self.dj_discovery_fetching = false;
                match result {
                    Ok(tracks) => {
                        let mut existing_ids: HashSet<u64> =
                            self.likes.iter().chain(self.feed.iter()).map(|t| t.id).collect();
                        for pl in self.loaded_playlists.values() {
                            for tr in &pl.tracks {
                                existing_ids.insert(tr.id);
                            }
                        }
                        let mut seen = HashSet::new();
                        let fresh: Vec<Track> = tracks
                            .into_iter()
                            .filter(|t| {
                                t.id > 0
                                    && !self.queue.is_blocked(t)
                                    && !existing_ids.contains(&t.id)
                                    && seen.insert(t.id)
                            })
                            .collect();
                        self.dj_discovery_seed_info = Some((seed_artist.clone(), seed_title.clone()));
                        self.dj_discovery_pool.extend(fresh);
                        if self.dj_discovery_pool.len() > 60 {
                            let drop_n = self.dj_discovery_pool.len() - 60;
                            self.dj_discovery_pool.drain(..drop_n);
                        }
                        if self.dj_pending_discovery_start {
                            self.dj_pending_discovery_start = false;
                            if self.dj_discovery_pool.len() >= 2 {
                                return self.start_or_switch_dj_radio(
                                    Some(DjChapterKind::FreshDiscovery {
                                        seed_artist,
                                        seed_title,
                                    }),
                                    true,
                                );
                            }
                            self.show_toast("No fresh tracks found right now");
                        }
                    }
                    Err(err) => {
                        crate::diagnostics::warn("dj-radio", format!("discovery fetch failed: {err}"));
                        if self.dj_pending_discovery_start {
                            self.dj_pending_discovery_start = false;
                            self.show_toast("Discovery unavailable right now");
                        }
                    }
                }
                Task::none()
            }
            Message::DjRadioGenreDiscoveryFetched { genre, result } => {
                let key = genre.trim().to_ascii_lowercase();
                self.dj_genre_discovery_inflight.remove(&key);
                match result {
                    Ok(tracks) => {
                        let existing_ids: HashSet<u64> = self
                            .dj_genre_discovery
                            .get(&key)
                            .map(|v| v.iter().map(|t| t.id).collect())
                            .unwrap_or_default();
                        let mut seen = HashSet::new();
                        let fresh: Vec<Track> = tracks
                            .into_iter()
                            .filter(|t| {
                                t.id > 0
                                    && !self.queue.is_blocked(t)
                                    && !existing_ids.contains(&t.id)
                                    && seen.insert(t.id)
                            })
                            .collect();
                        if !fresh.is_empty() {
                            if !self.dj_genre_discovery.contains_key(&key)
                                && self.dj_genre_discovery.len() >= 16
                            {
                                let active_key = self
                                    .dj_radio
                                    .current_chapter()
                                    .map(|c| c.kind.key());
                                if let Some(drop_key) = self
                                    .dj_genre_discovery
                                    .keys()
                                    .find(|k| {
                                        active_key.as_deref()
                                            != Some(format!("genre:{k}").as_str())
                                    })
                                    .cloned()
                                {
                                    self.dj_genre_discovery.remove(&drop_key);
                                }
                            }
                            let entry = self.dj_genre_discovery.entry(key.clone()).or_default();
                            entry.extend(fresh);
                            if entry.len() > 40 {
                                let drop_n = entry.len() - 40;
                                entry.drain(..drop_n);
                            }
                        }
                        if self.dj_pending_genre_discovery.as_deref() == Some(key.as_str()) {
                            self.dj_pending_genre_discovery = None;
                            return self.start_or_switch_dj_radio(
                                Some(DjChapterKind::GenreSpotlight { genre }),
                                true,
                            );
                        }
                    }
                    Err(err) => {
                        crate::diagnostics::warn(
                            "dj-radio",
                            format!("genre discovery fetch failed for '{genre}': {err}"),
                        );
                        if self.dj_pending_genre_discovery.as_deref() == Some(key.as_str()) {
                            self.dj_pending_genre_discovery = None;
                            self.show_toast(format!("No new {genre} tracks found right now"));
                        }
                    }
                }
                Task::none()
            }
            Message::DjRadioPlaylistsPreloaded(playlists) => {
                self.dj_playlist_preload_inflight = false;
                self.dj_playlists_preloaded = true;
                for pl in playlists {
                    if pl.id == 0 || pl.tracks.is_empty() {
                        continue;
                    }
                    if !self.loaded_playlists.contains_key(&pl.id)
                        && self.loaded_playlists.len() >= MAX_LOADED_PLAYLISTS
                    {
                        break;
                    }
                    self.loaded_playlists.insert(pl.id, pl.clone());
                    if !self.loaded_playlist_order.contains(&pl.id) {
                        self.loaded_playlist_order.push_back(pl.id);
                    }
                }
                self.queue_visible_queue_artwork_fetches()
            }
            Message::DjRadioPlaySetTrack(track_id) => {
                if let Some(pos) = self.queue.order().iter().position(|&id| id == track_id)
                    && let Some(track) = self.queue.jump_to(pos).cloned()
                {
                    self.cancel_dj_voice_overlay();
                    let t_task = self.on_dj_radio_track_advanced(&track);
                    self.persist_queue();
                    return Task::batch([t_task, self.start_playing_track(track)]);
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
                            if diff.added > 0 || diff.removed > 0 {
                                self.cancel_queue_drag();
                            }
                            self.invalidate_standby();
                            self.persist_queue();
                        }
                        self.status_line = format!(
                            "Synced {}: +{} -{} ~{}",
                            source.label(),
                            diff.added,
                            diff.removed,
                            diff.updated
                        );
                        return Task::batch([
                            self.maybe_preload_standby(),
                            self.queue_visible_queue_artwork_fetches(),
                        ]);
                    }
                    Err(err) => {
                        self.status_line = format!("Sync {} error: {err}", source.label());
                    }
                }
                Task::none()
            }
            Message::RefreshStats => {
                self.refresh_listening_stats();
                self.queue_stats_artwork_fetches()
            }
            Message::PlayStatTrack {
                track_id,
                play_next,
            } => {
                self.context_menu = None;
                if let Some(track) = self.find_known_track(track_id) {
                    if play_next {
                        return self.update(Message::PlayNextTrack(track));
                    }
                    if self.queue.is_blocked(&track) {
                        let msg = self.tr().toast_track_blocked;
                        self.status_line = msg.to_string();
                        self.show_toast(msg);
                        return Task::none();
                    }
                    self.cancel_dj_voice_overlay();
                    self.consecutive_playback_errors = 0;
                    if self.current_track.as_ref().is_some_and(|t| t.id == track.id) {
                        return self.start_playing_track(track);
                    }
                    let Some(next) = self.queue.play_now(track).cloned() else {
                        let msg = self.tr().toast_track_blocked;
                        self.status_line = msg.to_string();
                        self.show_toast(msg);
                        return Task::none();
                    };
                    self.persist_queue();
                    return self.start_playing_track(next);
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
                    if self.queue.is_blocked(&track) {
                        let msg = self.tr().toast_track_blocked;
                        self.status_line = msg.to_string();
                        self.show_toast(msg);
                        return Task::none();
                    }
                    self.cancel_dj_voice_overlay();
                    self.consecutive_playback_errors = 0;
                    if self.current_track.as_ref().is_some_and(|t| t.id == track.id) {
                        return self.start_playing_track(track);
                    }
                    let Some(next) = self.queue.play_now(track).cloned() else {
                        let msg = self.tr().toast_track_blocked;
                        self.status_line = msg.to_string();
                        self.show_toast(msg);
                        return Task::none();
                    };
                    self.persist_queue();
                    self.start_playing_track(next)
                }
            }
            Message::ToggleSidebar => {
                self.context_menu = None;
                self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
                self.sidebar_anim
                    .set_target(if self.settings.sidebar_collapsed {
                        0.0
                    } else {
                        1.0
                    });
                self.persist_settings();
                Task::none()
            }
            Message::ToggleQueuePanel => {
                self.context_menu = None;
                self.cancel_queue_drag();
                self.show_queue = !self.show_queue;
                self.right_panel_anim
                    .set_target(if self.show_queue { 1.0 } else { 0.0 });
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.push_script_state_and_event(None);
                }
                let art_task = self.queue_visible_queue_artwork_fetches();
                if self.show_queue && self.queue_tab == QueueTab::Lyrics {
                    return Task::batch([art_task, self.ensure_lyrics_for_current_track()]);
                }
                art_task
            }
            Message::SetQueueTab(tab) => {
                self.cancel_queue_drag();
                self.queue_tab = tab;
                self.queue_scroll_y = 0.0;
                self.lyrics_last_active_idx = None;
                let art_task = self.queue_visible_queue_artwork_fetches();
                if tab == QueueTab::Lyrics {
                    return Task::batch([art_task, self.ensure_lyrics_for_current_track()]);
                }
                art_task
            }
            Message::ToggleShuffle => {
                let next = !self.queue.shuffle_enabled();
                self.queue.set_shuffle_enabled(next);
                if next {
                    self.queue.reshuffle();
                }
                self.invalidate_standby();
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::ReshuffleQueue => {
                self.cancel_queue_drag();
                self.queue.reshuffle();
                self.invalidate_standby();
                self.status_line = format!("Queue reshuffled (Round #{})", self.queue.round());
                self.show_toast(format!("Reshuffled (Round #{})", self.queue.round()));
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::QueueSearchChanged(val) => {
                self.queue_search = val;
                self.queue_scroll_y = 0.0;
                self.queue_visible_queue_artwork_fetches()
            }
            Message::RemoveMergedSource(src) => {
                self.cancel_queue_drag();
                let removed = self.queue.remove_source(&src);
                self.status_line = format!("Removed source (-{removed} tracks)");
                self.invalidate_standby();
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::PlayHistoryTrack(track) => {
                self.context_menu = None;
                self.deactivate_dj_radio();
                if self.queue.is_blocked(&track) {
                    let msg = self.tr().toast_track_blocked;
                    self.status_line = msg.to_string();
                    self.show_toast(msg);
                    return Task::none();
                }
                self.cancel_dj_voice_overlay();
                self.consecutive_playback_errors = 0;
                if self.current_track.as_ref().is_some_and(|t| t.id == track.id) {
                    return Task::batch([
                        self.start_playing_track(track),
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
                }
                let Some(next) = self.queue.play_now(track).cloned() else {
                    let msg = self.tr().toast_track_blocked;
                    self.status_line = msg.to_string();
                    self.show_toast(msg);
                    return Task::none();
                };
                self.persist_queue();
                Task::batch([
                    self.start_playing_track(next),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::MoveQueueItem(from, to) => {
                self.context_menu = None;
                if self.queue.move_slot(from, to) {
                    self.invalidate_standby();
                    self.persist_queue();
                    return Task::batch([
                        self.maybe_preload_standby(),
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
                }
                Task::none()
            }
            Message::RemoveQueueItem(idx) => {
                self.context_menu = None;
                self.cancel_queue_drag();
                self.queue.remove_at(idx);
                self.invalidate_standby();
                self.show_toast("Removed from queue");
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            Message::MainListScrolled(vp) => {
                self.context_menu = None;
                self.main_scroll_y = vp.absolute_offset().y;
                self.main_viewport_h = vp.bounds().height.max(120.0);
                self.queue_visible_artwork_fetches()
            }
            Message::QueueListScrolled(vp) => {
                self.context_menu = None;
                self.queue_scroll_y = vp.absolute_offset().y;
                self.queue_viewport_h = vp.bounds().height.max(120.0);
                self.queue_visible_queue_artwork_fetches()
            }
            Message::SelectTheme(mode) => {
                self.settings.theme = mode;
                theme::set_palette_override(None);
                self.script_palette_owner = None;
                let enable_glass = mode == ThemeMode::LiquidGlass;
                if let Some(raw) = self.main_window_raw_id {
                    crate::backdrop::apply_window_backdrop(raw, enable_glass);
                }
                if let Some(raw) = self.mini_window_raw_id {
                    crate::backdrop::apply_window_backdrop(raw, enable_glass);
                }
                self.show_toast(format!("{}: {}", self.tr().lbl_theme, mode.display_name()));
                self.persist_settings();
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.push_script_state_and_event(Some(ScriptEvent::ThemeChanged {
                        theme: format!("{mode:?}"),
                    }));
                }
                Task::none()
            }
            Message::SelectLanguage(lang) => {
                self.settings.language = lang;
                let t = self.tr();
                if let Some(platform) = &self.platform {
                    platform.set_tray_labels(i18n::tray_labels(t));
                }
                self.show_toast(format!("{}: {}", t.lbl_language, lang.display_name()));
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
                            "Enabled Launch at Login".to_string()
                        } else {
                            "Disabled Launch at Login".to_string()
                        };
                        self.persist_settings();
                    }
                    Err(err) => {
                        crate::diagnostics::error("platform", format!("autostart toggle failed: {err}"));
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
                self.invalidate_standby();
                self.persist_settings();
                Task::none()
            }
            Message::ToggleDrmWebViewPlayback => {
                self.settings.drm_webview_playback_enabled =
                    !self.settings.drm_webview_playback_enabled;
                self.invalidate_standby();
                if !self.settings.drm_webview_playback_enabled {
                    let was_drm_active = self.active_backend == ActiveBackend::DrmWebView;
                    self.drm_standby_track_id = None;
                    self.drm_standby_gen = None;
                    self.drm_standby_cued = false;
                    self.drm_standby_duration = 0.0;
                    self.drm_fade_out_gen = None;
                    self.drm_fade_out_deadline = None;
                    self.drm_load_started_at = None;
                    self.drm_last_progress_at = None;
                    self.drm_last_progress_pos = 0.0;
                    self.drm_user_paused = false;
                    self.dj_drm_ducked = false;
                    self.drm_deck.shutdown();
                    self.drm_telemetry = DrmTelemetry::default();
                    self.active_backend = ActiveBackend::Native;
                    self.persist_settings();
                    if was_drm_active {
                        let policy = self.effective_shuffle_drm_policy();
                        if let Some(next) = self.advance_queue_next(policy) {
                            self.persist_queue();
                            return self.start_playing_track(next);
                        }
                        self.expected_playing = false;
                        if let Some(engine) = &self.engine {
                            let _ = engine.pause();
                        }
                        self.current_track = None;
                        self.fullscreen_now_playing = false;
                        self.status_line = "DRM WebView playback disabled".to_string();
                        self.push_platform_now_playing(true);
                    }
                    return Task::none();
                } else if self.settings.keep_drm_engine_warm && self.me.is_some() {
                    let _ = self.drm_deck.ensure_warm();
                }
                self.persist_settings();
                Task::none()
            }
            Message::ToggleKeepDrmEngineWarm => {
                self.settings.keep_drm_engine_warm = !self.settings.keep_drm_engine_warm;
                if self.settings.keep_drm_engine_warm {
                    if self.settings.drm_webview_playback_enabled && self.me.is_some() {
                        let _ = self.drm_deck.ensure_warm();
                    }
                } else if self.active_backend != ActiveBackend::DrmWebView
                    && self.drm_standby_track_id.is_none()
                    && self.drm_fade_out_deadline.is_none()
                {
                    self.invalidate_standby();
                    self.drm_deck.shutdown();
                }
                self.persist_settings();
                Task::none()
            }
            Message::SelectOutputDevice(dev) => {
                crate::diagnostics::record_breadcrumb(format!(
                    "select output device: {}",
                    dev.as_deref().unwrap_or("system default")
                ));
                self.settings.preferred_output_device = dev.clone();
                self.persist_settings();
                if let Some(handle) = self.rt_handle.clone() {
                    // Restart AudioEngine cleanly onto chosen output device.
                    self.engine = None;
                    match AudioEngine::start(
                        handle,
                        self.http.clone(),
                        self.effective_volume_gain(),
                        self.muted,
                        dev,
                    ) {
                        Ok(engine) => {
                            let _ = engine.set_eq(&self.settings.eq);
                            let _ = engine.set_playback_speed(self.settings.playback_speed);
                            let _ = engine.set_reverb(self.settings.reverb_mix, self.settings.reverb_room);
                            let _ = engine.set_auto_level_enabled(self.settings.auto_level_enabled);
                            let _ = engine.set_auto_level_target_lufs(
                                self.settings.auto_level_target.target_lufs(),
                            );
                            let dev_name = engine.device_name();
                            crate::diagnostics::info(
                                "audio",
                                format!("switched output device: '{dev_name}' rate={}Hz", engine.sample_rate()),
                            );
                            self.last_logged_stream_errors = 0;
                            self.last_logged_underruns = 0;
                            self.last_audio_sample_rate = Some(engine.sample_rate());
                            self.engine_loaded_track_id = None;
                            self.status_line = format!("Audio output: {dev_name}");
                            self.engine = Some(engine);
                            if let Some(track) = self.current_track.clone() {
                                self.last_ended_playback_gen = Some(self.playback_generation);
                                return self.start_playing_track(track);
                            }
                        }
                        Err(err) => {
                            crate::diagnostics::error("audio", format!("output device switch failed: {err}"));
                            self.status_line = format!("Audio switch error: {err}");
                        }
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
                self.companion_artwork_is_large = false;
                {
                    let mut guard = self
                        .companion_artwork
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    *guard = None;
                }
                self.refresh_storage_stats();
                self.status_line = "Artwork cache cleared".to_string();
                Task::batch([
                    self.ensure_pinned_and_hero_artwork(),
                    self.queue_visible_artwork_fetches(),
                ])
            }
            Message::ToggleMiniPlayer => {
                if let Some(id) = self.mini_window.take() {
                    if self.settings.scripts_enabled || self.companion_server.is_some() {
                        self.push_script_state_and_event(None);
                    }
                    window::close(id)
                } else {
                    let (id, task) = window::open(mini_window_settings());
                    self.mini_window = Some(id);
                    if self.settings.scripts_enabled || self.companion_server.is_some() {
                        self.push_script_state_and_event(None);
                    }
                    task.map(Message::MiniWindowOpened)
                }
            }
            Message::ClearQueueSearchOrNotice => {
                if QUEUE_DRAG_ACTIVE.load(Ordering::Relaxed)
                    || self.queue_drag_from.is_some()
                    || self.queue_drag_track_id.is_some()
                {
                    self.cancel_queue_drag();
                    return Task::none();
                }
                if self.context_menu.take().is_some() {
                    return Task::none();
                }
                if self.error_popover_open {
                    self.error_popover_open = false;
                    return Task::none();
                }
                if self.onboarding_open {
                    if self.settings.onboarding_completed {
                        self.onboarding_open = false;
                    }
                    return Task::none();
                }
                if self.fullscreen_now_playing {
                    self.fullscreen_now_playing = false;
                    return Task::none();
                }
                if self.list_filter_open || !self.list_filter.is_empty() {
                    self.list_filter_open = false;
                    self.list_filter.clear();
                    self.main_scroll_y = 0.0;
                    return self.queue_visible_artwork_fetches();
                }
                if !self.queue_search.is_empty() {
                    self.queue_search.clear();
                    self.queue_scroll_y = 0.0;
                    return self.queue_visible_queue_artwork_fetches();
                } else {
                    self.playback_notice = None;
                }
                Task::none()
            }
            Message::SeekRelative(delta_secs) => {
                let Some(_track) = &self.current_track else {
                    return Task::none();
                };
                let dur_secs = self.active_duration_secs();
                if dur_secs <= 0.0 {
                    return Task::none();
                }
                let cur_pos = self.active_position_secs();
                let target = (cur_pos + delta_secs).clamp(0.0, dur_secs);
                let from_frac = (cur_pos / dur_secs).clamp(0.0, 1.0) as f32;
                let to_frac = (target / dur_secs).clamp(0.0, 1.0) as f32;
                if self.active_backend == ActiveBackend::DrmWebView {
                    self.drm_deck.seek(target);
                    self.drm_telemetry.position_secs = target;
                    self.drm_last_progress_pos = target;
                    self.drm_last_progress_at = Some(Instant::now());
                    self.playhead_anim.reset_and_animate(from_frac, to_frac);
                    self.push_platform_now_playing(true);
                    return Task::none();
                }
                if self.is_swap_in_flight()
                    || is_native_load_pending(
                        self.active_stream_loading_gen,
                        self.pending_load_baseline,
                    )
                {
                    return Task::none();
                }
                if let Some(engine) = &self.engine {
                    match engine.try_seek(target) {
                        Ok(true) => {
                            self.seek_base_secs = target;
                            self.engine_pos_at_seek = engine.telemetry().active_position_secs;
                            self.last_persisted_secs = target as u64;
                            self.playhead_anim.reset_and_animate(from_frac, to_frac);
                            self.push_platform_now_playing(true);
                        }
                        Ok(false) => {
                            crate::diagnostics::record_breadcrumb(
                                "relative seek ignored: active decoder unavailable or at EOF",
                            );
                        }
                        Err(err) => {
                            crate::diagnostics::warn(
                                "audio",
                                format!(
                                    "relative seek failed: {}",
                                    crate::diagnostics::redact_secrets(&err.to_string())
                                ),
                            );
                        }
                    }
                }
                Task::none()
            }
            Message::VolumeStep(delta) => {
                let next = (self.settings.volume + delta).clamp(0.0, 1.0);
                self.settings.volume = next;
                self.muted = false;
                self.volume_anim.set_target(next);
                let gain = self.effective_volume_gain();
                if let Some(engine) = &self.engine {
                    let _ = engine.set_muted(false);
                    let _ = engine.set_volume(gain);
                }
                if self.drm_deck.is_running() {
                    self.drm_deck.set_muted(false);
                    self.drm_deck.set_volume(self.effective_drm_volume_gain());
                }
                self.mark_settings_dirty();
                Task::none()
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
                        self.show_toast(format!("Exported {} tracks", self.queue.len()));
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
                match res {
                    Ok(UpdateCheckOutcome::UpToDate { current }) => {
                        self.settings.last_update_check_unix = now_unix();
                        self.persist_settings();
                        if matches!(self.update_stage, UpdateStage::Idle) {
                            self.update_info = None;
                            self.update_status = format!("Up to date (v{current})");
                        }
                    }
                    Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                        self.settings.last_update_check_unix = now_unix();
                        self.persist_settings();
                        crate::diagnostics::info(
                            "updater",
                            format!("update available: {}", info.tag_name),
                        );
                        if matches!(self.update_stage, UpdateStage::Idle) {
                            self.update_status = format!("Update available: {}", info.tag_name);
                            self.status_line = format!("New release available: {}", info.tag_name);
                            self.update_info = Some(info);
                        }
                    }
                    Err(err) => {
                        crate::diagnostics::warn("updater", format!("update check failed: {err}"));
                        if matches!(self.update_stage, UpdateStage::Idle) {
                            self.update_status = format!("Update check failed: {err}");
                        }
                    }
                }
                Task::none()
            }
            Message::StartUpdateDownload => {
                if matches!(
                    self.update_stage,
                    UpdateStage::Downloading | UpdateStage::Installing
                ) {
                    return Task::none();
                }
                let Some(info) = self.update_info.clone() else {
                    return Task::none();
                };
                if info.install_asset.is_none() || info.checksums_asset.is_none() {
                    if let Err(err) = sc_platform::open_external_url(&info.html_url) {
                        crate::diagnostics::warn(
                            "updater",
                            format!("fallback open_external_url failed: {err}"),
                        );
                        self.status_line = format!("Could not open URL: {err}");
                    }
                    return Task::none();
                }
                self.update_stage = UpdateStage::Downloading;
                self.update_download_progress.store(0, Ordering::Relaxed);
                self.update_status =
                    format!("{} {}...", self.tr().btn_downloading_update, info.tag_name);
                crate::diagnostics::record_breadcrumb(format!(
                    "update download started ({})",
                    info.tag_name
                ));
                crate::diagnostics::info(
                    "updater",
                    format!("starting download for {}", info.tag_name),
                );
                let http = self.http.clone();
                let progress = Arc::clone(&self.update_download_progress);
                Task::perform(
                    download_and_verify_update(http, info, progress),
                    Message::UpdateDownloadFinished,
                )
            }
            Message::UpdateDownloadFinished(res) => {
                match res {
                    Ok(staged) => {
                        let hash_prefix = &staged.sha256[..staged.sha256.len().min(12)];
                        crate::diagnostics::info(
                            "updater",
                            format!("verified {} sha256={hash_prefix}", staged.tag_name),
                        );
                        self.update_status = format!(
                            "{} ({})",
                            self.tr().toast_update_ready,
                            staged.tag_name
                        );
                        self.show_toast(self.tr().toast_update_ready.to_string());
                        self.update_stage = UpdateStage::ReadyToInstall(staged);
                    }
                    Err(err) => {
                        crate::diagnostics::error(
                            "updater",
                            format!("download/verify failed: {err}"),
                        );
                        self.update_stage = UpdateStage::Idle;
                        self.update_status = format!("Update failed: {err}");
                    }
                }
                Task::none()
            }
            Message::ApplyStagedUpdate => {
                let UpdateStage::ReadyToInstall(staged) =
                    std::mem::replace(&mut self.update_stage, UpdateStage::Idle)
                else {
                    return Task::none();
                };
                crate::diagnostics::record_breadcrumb(format!(
                    "applying staged update ({})",
                    staged.tag_name
                ));
                crate::diagnostics::info(
                    "updater",
                    format!(
                        "applying {} ({:?})",
                        staged.tag_name, staged.install_kind
                    ),
                );
                match apply_staged_update(&staged) {
                    Ok(ApplyOutcome::ExitNow) => {
                        self.update_stage = UpdateStage::Installing;
                        crate::diagnostics::flush();
                        return self.shutdown_and_exit();
                    }
                    Ok(ApplyOutcome::OpenedExternal(msg)) => {
                        self.update_status = msg.clone();
                        self.show_toast(msg);
                        self.update_stage = UpdateStage::Idle;
                    }
                    Err(err) => {
                        crate::diagnostics::error("updater", format!("apply failed: {err}"));
                        self.update_status = format!("Install failed: {err}");
                        self.update_stage = UpdateStage::ReadyToInstall(staged);
                    }
                }
                Task::none()
            }
            Message::OpenExternalUrl(url) => {
                if let Err(err) = sc_platform::open_external_url(&url) {
                    crate::diagnostics::warn("platform", format!("open_external_url failed: {err}"));
                    self.status_line = format!("Could not open URL: {err}");
                }
                Task::none()
            }
            Message::CopyDiagnosticReport => {
                let snap = self.diagnostic_snapshot();
                let report = crate::diagnostics::build_markdown_report(&snap);
                let _ = crate::diagnostics::export_report_file(&snap);
                self.show_toast(self.tr().toast_report_copied.to_string());
                self.status_line = self.tr().toast_report_copied.to_string();
                iced::clipboard::write(report)
            }
            Message::OpenLogsFolder => {
                let dir = crate::diagnostics::logs_dir()
                    .unwrap_or_else(|| sc_storage::default_data_dir().join("logs"));
                let _ = std::fs::create_dir_all(&dir);
                if let Err(err) = sc_platform::open_local_dir(&dir) {
                    crate::diagnostics::warn("platform", format!("open_local_dir failed: {err}"));
                    self.status_line = format!("Could not open logs folder: {err}");
                }
                Task::none()
            }
            Message::ReportBugOnGithub => {
                const BUG_ISSUE_URL: &str = "https://github.com/mrketa/soundcloud-true-shuffle-desktop/issues/new?template=bug_report.md";
                let snap = self.diagnostic_snapshot();
                let report = crate::diagnostics::build_markdown_report(&snap);
                let _ = crate::diagnostics::export_report_file(&snap);
                if let Err(err) = sc_platform::open_external_url(BUG_ISSUE_URL) {
                    crate::diagnostics::warn("platform", format!("open bug report URL failed: {err}"));
                    self.status_line = format!("Could not open URL: {err}");
                } else {
                    self.show_toast(self.tr().toast_report_copied.to_string());
                    self.status_line = self.tr().toast_report_copied.to_string();
                }
                iced::clipboard::write(report)
            }
            Message::ToggleErrorPopover => {
                self.context_menu = None;
                self.error_popover_open = !self.error_popover_open;
                Task::none()
            }
            Message::CloseErrorPopover => {
                self.error_popover_open = false;
                Task::none()
            }
            Message::AcknowledgeErrors => {
                self.acknowledged_error_count = crate::diagnostics::error_count();
                self.error_popover_open = false;
                if matches!(self.playback_notice, Some(PlaybackNotice::StreamError { .. })) {
                    self.playback_notice = None;
                }
                Task::none()
            }
            Message::IgnoreOverlayClick => Task::none(),
            Message::OpenOnboarding => {
                self.onboarding_open = true;
                self.onboarding_step = OnboardingStep::Appearance;
                self.onboarding_auth_error = None;
                Task::none()
            }
            Message::OnboardingSetStep(step) => {
                self.onboarding_step = step;
                Task::none()
            }
            Message::OnboardingNext => {
                match self.onboarding_step {
                    OnboardingStep::Appearance => {
                        self.onboarding_step = OnboardingStep::DjVoice;
                        Task::none()
                    }
                    OnboardingStep::DjVoice => {
                        self.onboarding_step = OnboardingStep::Account;
                        Task::none()
                    }
                    OnboardingStep::Account => self.update(Message::OnboardingFinish),
                }
            }
            Message::OnboardingBack => {
                self.onboarding_step = match self.onboarding_step {
                    OnboardingStep::Account => OnboardingStep::DjVoice,
                    OnboardingStep::DjVoice | OnboardingStep::Appearance => {
                        OnboardingStep::Appearance
                    }
                };
                Task::none()
            }
            Message::OnboardingSelectDjModel(model) => {
                if self.settings.dj_voice_model == model {
                    return Task::none();
                }
                self.settings.dj_voice_model = model;
                self.persist_settings();
                if self.settings.true_dj_enabled && self.settings.dj_voice_enabled {
                    self.dj_pending_preview = false;
                    self.cancel_dj_voice_overlay();
                    self.start_dj_voice_sidecar(false);
                }
                Task::none()
            }
            Message::OnboardingEnableDjVoice => {
                self.settings.true_dj_enabled = true;
                self.settings.dj_voice_enabled = true;
                self.persist_settings();
                self.start_dj_voice_sidecar(false);
                Task::none()
            }
            Message::OnboardingFinish => {
                self.settings.onboarding_completed = true;
                self.onboarding_open = false;
                self.onboarding_auth_error = None;
                self.persist_settings();
                Task::none()
            }
            Message::ShowMainFromMini => self.show_or_focus_main(),
            Message::ToggleScriptsEngine => {
                self.settings.scripts_enabled = !self.settings.scripts_enabled;
                self.persist_settings();
                self.script_manager
                    .sync_config(self.settings.scripts_enabled, &self.settings.enabled_scripts);
                if !self.settings.scripts_enabled {
                    if self.script_palette_owner.as_deref() != Some("companion-api") {
                        theme::set_palette_override(None);
                        self.script_palette_owner = None;
                    }
                    self.pending_script_cmds.clear();
                } else {
                    self.push_script_state_and_event(None);
                    self.last_script_ui_refresh = Instant::now() - SCRIPT_UI_REFRESH_INTERVAL;
                }
                self.sync_script_ui_snapshot();
                Task::none()
            }
            Message::ToggleScriptEnabled(script_id) => {
                if !self.settings.scripts_enabled {
                    return Task::none();
                }
                if let Some(info) = self
                    .script_ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == script_id)
                {
                    let id = info.manifest.id.clone();
                    let fp = info.manifest.permissions_fingerprint.clone();
                    let approved_and_matching = self
                        .settings
                        .enabled_scripts
                        .get(&id)
                        .is_some_and(|saved| saved == &fp);
                    if approved_and_matching {
                        self.settings.enabled_scripts.remove(&id);
                    } else {
                        self.settings.enabled_scripts.insert(id.clone(), fp);
                    }
                    let now_enabled = !approved_and_matching;
                    self.persist_settings();
                    self.script_manager
                        .sync_config(self.settings.scripts_enabled, &self.settings.enabled_scripts);
                    self.sync_script_ui_snapshot();
                    if self.settings.scripts_enabled {
                        if let Some(item) = self
                            .script_ui
                            .scripts
                            .iter_mut()
                            .find(|s| s.manifest.id == id)
                        {
                            item.enabled = now_enabled;
                            item.needs_reapproval = false;
                        }
                        self.last_script_ui_refresh = Instant::now() - SCRIPT_UI_REFRESH_INTERVAL;
                    }
                }
                Task::none()
            }
            Message::ReloadScripts => {
                self.script_manager
                    .force_reload(self.settings.scripts_enabled, &self.settings.enabled_scripts);
                self.sync_script_ui_snapshot();
                self.last_script_ui_refresh = Instant::now() - SCRIPT_UI_REFRESH_INTERVAL;
                self.status_line = "Scripts reloaded".to_string();
                self.show_toast("Scripts reloaded");
                Task::none()
            }
            Message::OpenScriptsFolder => {
                let dir = self.script_manager.scripts_dir().to_path_buf();
                if let Err(err) = std::fs::create_dir_all(&dir) {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("create_dir_all for scripts folder failed: {err}"),
                    );
                }
                if let Err(err) = sc_platform::open_local_dir(&dir) {
                    crate::diagnostics::warn("platform", format!("open_local_dir failed: {err}"));
                    self.status_line = format!("Could not open scripts folder: {err}");
                }
                Task::none()
            }
            Message::CopyAiScriptPrompt => {
                let msg = self.tr().toast_ai_prompt_copied.to_string();
                self.show_toast(msg.clone());
                self.status_line = msg;
                iced::clipboard::write(sc_scripts::spec::AI_VIBECODE_PROMPT.to_string())
            }
            Message::InstallExampleScripts => {
                match install_example_scripts(self.script_manager.scripts_dir()) {
                    Ok(count) => {
                        self.script_manager.force_reload(
                            self.settings.scripts_enabled,
                            &self.settings.enabled_scripts,
                        );
                        self.sync_script_ui_snapshot();
                        self.last_script_ui_refresh = Instant::now() - SCRIPT_UI_REFRESH_INTERVAL;
                        let msg = format!("{} (+{count})", self.tr().toast_examples_installed);
                        self.show_toast(msg.clone());
                        self.status_line = msg;
                    }
                    Err(err) => {
                        crate::diagnostics::warn(
                            "scripts",
                            format!("install_example_scripts failed: {err}"),
                        );
                        self.status_line = format!("Could not install examples: {err}");
                        self.show_toast(format!("Install failed: {err}"));
                    }
                }
                Task::none()
            }
            Message::ScriptSettingChanged {
                script_id,
                key,
                value,
            } => {
                let optimistic = if matches!(value, ScriptSettingValue::Trigger) {
                    None
                } else {
                    Some(value.clone())
                };
                self.script_manager
                    .update_setting(script_id.clone(), key.clone(), value);
                if let Some(val) = optimistic {
                    if let Some(info) = self
                        .script_ui
                        .scripts
                        .iter_mut()
                        .find(|s| s.manifest.id == script_id)
                        && let Some(setting) = info.settings.iter_mut().find(|st| st.key == key)
                    {
                        setting.value = val;
                    }
                    self.last_script_ui_refresh = Instant::now() - SCRIPT_UI_REFRESH_INTERVAL;
                } else {
                    self.sync_script_ui_snapshot();
                }
                Task::none()
            }
            Message::TriggerScriptAction {
                script_id,
                action_id,
                track_id,
            } => {
                self.context_menu = None;
                self.script_manager
                    .trigger_action(script_id, action_id, track_id);
                Task::none()
            }
            Message::ToggleCompanionApi => {
                self.settings.script_api_server_enabled = !self.settings.script_api_server_enabled;
                if self.settings.script_api_server_enabled {
                    self.start_companion_server();
                } else {
                    self.stop_companion_server();
                }
                self.persist_settings();
                Task::none()
            }
            Message::RegenerateCompanionToken => {
                self.settings.script_api_token = generate_api_token();
                self.persist_settings();
                if self.settings.script_api_server_enabled {
                    self.start_companion_server();
                }
                if !self.settings.script_api_server_enabled || self.companion_server.is_some() {
                    self.status_line = "Companion API token rotated".to_string();
                    self.show_toast("Companion API token rotated");
                }
                Task::none()
            }
            Message::CopyCompanionToken => {
                if self.settings.script_api_token.trim().is_empty() {
                    return Task::none();
                }
                let msg = self.tr().toast_token_copied.to_string();
                self.show_toast(msg.clone());
                self.status_line = msg;
                iced::clipboard::write(self.settings.script_api_token.clone())
            }
            Message::CopyCompanionApiDocs => {
                let msg = "API docs copied".to_string();
                self.show_toast(msg.clone());
                self.status_line = msg;
                iced::clipboard::write(sc_scripts::spec::COMPANION_API_DOC.to_string())
            }
            Message::CopyScriptLogs(script_id) => {
                let mut lines = Vec::new();
                if let Some(info) = self
                    .script_ui
                    .scripts
                    .iter()
                    .find(|s| s.manifest.id == script_id)
                {
                    if let Some(err) = &info.error {
                        lines.push(format!("ERROR: {err}"));
                    }
                    lines.extend(info.logs.iter().cloned());
                }
                if lines.is_empty() {
                    return Task::none();
                }
                let redacted = crate::diagnostics::redact_secrets(&lines.join("\n"));
                self.show_toast("Script logs copied");
                self.status_line = "Script logs copied".to_string();
                iced::clipboard::write(redacted)
            }
            Message::ScriptPlayTrackResult(res) => match res {
                Ok(Some(track)) => self.update(Message::StatTrackResolved {
                    track,
                    play_next: false,
                }),
                Ok(None) => {
                    self.status_line = "No matching track found".to_string();
                    Task::none()
                }
                Err(err) => {
                    crate::diagnostics::warn("scripts", format!("search_and_play failed: {err}"));
                    self.status_line = format!("Search error: {err}");
                    Task::none()
                }
            },
            Message::ScriptPlayUrlResult(res) => match res {
                Ok(ResolvedResource::Track(track)) => self.update(Message::StatTrackResolved {
                    track,
                    play_next: false,
                }),
                Ok(ResolvedResource::Playlist(playlist))
                | Ok(ResolvedResource::SystemPlaylist(playlist)) => {
                    let force_shuffle = self.queue.shuffle_enabled();
                    self.update(Message::PlaylistLoaded {
                        playlist,
                        action: PlaylistLoadAction::Play { force_shuffle },
                    })
                }
                Ok(ResolvedResource::User(u)) => {
                    self.status_line = format!(
                        "Resolved user '{}' — pass a track or playlist URL",
                        u.username
                    );
                    Task::none()
                }
                Err(err) => {
                    crate::diagnostics::warn("scripts", format!("play_url failed: {err}"));
                    self.status_line = format!("Resolve error: {err}");
                    Task::none()
                }
            },
            Message::ScriptSearchFinished {
                request_id,
                query,
                result,
            } => {
                let (tracks, error) = match result {
                    Ok(items) => {
                        let infos: Vec<ScriptTrackInfo> =
                            items.iter().map(track_to_script_info).collect();
                        cache_script_search_tracks(&self.script_search_cache, items);
                        (infos, None)
                    }
                    Err(err) => (Vec::new(), Some(crate::diagnostics::redact_secrets(&err))),
                };
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.emit_script_event_only(ScriptEvent::SearchResults {
                        request_id,
                        query,
                        tracks,
                        error,
                    });
                }
                Task::none()
            }
            Message::ScriptTrackInfoFinished {
                request_id,
                track_id,
                result,
            } => {
                let (track, error) = match result {
                    Ok(item) => {
                        let info = track_to_script_info(&item);
                        cache_script_search_tracks(&self.script_search_cache, vec![item]);
                        (Some(info), None)
                    }
                    Err(err) => {
                        let redacted = crate::diagnostics::redact_secrets(&err);
                        crate::diagnostics::warn(
                            "scripts",
                            format!("library_get_track id={track_id} failed: {redacted}"),
                        );
                        (None, Some(redacted))
                    }
                };
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.emit_script_event_only(ScriptEvent::TrackInfo {
                        request_id,
                        track,
                        error,
                    });
                }
                Task::none()
            }
            Message::ScriptUrlResolvedFinished {
                request_id,
                url,
                result,
            } => {
                let (resource_type, title, tracks, error) = match result {
                    Ok((res_type, res_title, items)) => {
                        let infos: Vec<ScriptTrackInfo> =
                            items.iter().map(track_to_script_info).collect();
                        cache_script_search_tracks(&self.script_search_cache, items);
                        (Some(res_type), Some(res_title), infos, None)
                    }
                    Err(err) => (
                        None,
                        None,
                        Vec::new(),
                        Some(crate::diagnostics::redact_secrets(&err)),
                    ),
                };
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.emit_script_event_only(ScriptEvent::UrlResolved {
                        request_id,
                        url,
                        resource_type,
                        title,
                        tracks,
                        error,
                    });
                }
                Task::none()
            }
            Message::ScriptEnrichmentFinished { request_id, result } => {
                let (enrichment, error) = match result {
                    Ok(info) => (Some(info), None),
                    Err(err) => (None, Some(crate::diagnostics::redact_secrets(&err))),
                };
                if self.settings.scripts_enabled || self.companion_server.is_some() {
                    self.emit_script_event_only(ScriptEvent::TrackEnrichment {
                        request_id,
                        enrichment,
                        error,
                    });
                }
                Task::none()
            }
            Message::ScriptPlaylistLoaded {
                playlist_id,
                result,
            } => {
                self.script_loading_playlists.remove(&playlist_id);
                match result {
                    Ok(playlist) => {
                        self.insert_loaded_playlist(playlist);
                        if self.settings.scripts_enabled || self.companion_server.is_some() {
                            self.push_script_state_and_event(None);
                        }
                    }
                    Err(err) => {
                        crate::diagnostics::warn(
                            "scripts",
                            format!("library_load_playlist id={playlist_id} failed: {err}"),
                        );
                    }
                }
                Task::none()
            }
            Message::ScriptShortcutPressed(shortcut) => {
                if !self.settings.scripts_enabled {
                    return Task::none();
                }
                let matched: Vec<(String, String)> = self
                    .script_ui
                    .actions
                    .iter()
                    .filter(|a| a.shortcut.as_deref() == Some(shortcut.as_str()))
                    .map(|a| (a.script_id.clone(), a.action_id.clone()))
                    .collect();
                if matched.is_empty() {
                    return Task::none();
                }
                let current_track_id = self.current_track.as_ref().map(|t| t.id);
                for (script_id, action_id) in matched {
                    self.script_manager.trigger_action(
                        script_id.clone(),
                        action_id.clone(),
                        current_track_id,
                    );
                    self.emit_script_event_only(ScriptEvent::HotkeyTriggered {
                        script_id,
                        action_id,
                        shortcut: shortcut.clone(),
                    });
                }
                Task::none()
            }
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
                if !self.is_playing() {
                    return self.update(Message::TogglePlayPause);
                }
                Task::none()
            }
            PlatformEvent::Pause => {
                if self.is_playing() {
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
            Task::batch([window::minimize(id, false), window::gain_focus(id)])
        } else {
            let (id, task) = window::open(main_window_settings());
            self.main_window = Some(id);
            task.map(Message::MainWindowOpened)
        }
    }

    fn shutdown_and_exit(&mut self) -> Task<Message> {
        crate::diagnostics::info("shutdown", "shutdown requested");
        crate::diagnostics::flush();
        self.flush_dirty_settings();
        self.stop_companion_server();
        self.script_manager.shutdown();
        self.pending_script_cmds.clear();
        theme::set_palette_override(None);
        self.script_palette_owner = None;
        self.dj_voice_client.shutdown();
        self.drm_deck.shutdown();
        self.engine = None;
        if let Some(st) = &self.storage
            && let Ok(guard) = st.lock()
        {
            let _ = guard.db.checkpoint();
        }
        if let Some(p) = self.platform.take() {
            p.shutdown();
        }
        iced::exit()
    }

    fn invalidate_standby(&mut self) {
        self.standby_request_id = self.standby_request_id.wrapping_add(1).max(1);
        self.standby_track_id = None;
        self.standby_loading = false;
        self.standby_failed_for = None;
        if let Some(engine) = self.engine.as_mut() {
            engine.clear_standby();
        }
        self.cancel_drm_standby();
    }

    fn refresh_drm_session_after_auth(&mut self) {
        if self.active_backend == ActiveBackend::DrmWebView
            || self.drm_standby_track_id.is_some()
            || self.drm_fade_out_deadline.is_some()
        {
            if let Err(err) = self.drm_deck.refresh_cookies() {
                crate::diagnostics::warn(
                    "drm",
                    format!(
                        "cookie refresh failed: {}",
                        crate::diagnostics::redact_secrets(&err)
                    ),
                );
            }
        } else {
            self.drm_deck.shutdown();
            if self.settings.drm_webview_playback_enabled && self.settings.keep_drm_engine_warm {
                let _ = self.drm_deck.ensure_warm();
            }
        }
    }

    fn reset_session_state(&mut self) {
        self.emit_track_ended_if_needed(false, true);
        self.deactivate_dj_radio();
        self.cancel_dj_voice_overlay();
        self.dj_voice_client.shutdown();
        self.dj_voice_status = DjVoiceStatus::Off;
        self.dj_pending_cold_open = false;
        self.dj_pending_preview = false;
        self.dj_last_spoken_line = None;
        self.playback_api_client = new_playback_api_client();
        self.drm_deck.shutdown();
        self.drm_telemetry = DrmTelemetry::default();
        self.drm_standby_track_id = None;
        self.drm_standby_gen = None;
        self.drm_standby_cued = false;
        self.drm_standby_duration = 0.0;
        self.drm_fade_out_gen = None;
        self.drm_fade_out_deadline = None;
        self.drm_load_started_at = None;
        self.drm_last_progress_pos = 0.0;
        self.drm_last_progress_at = None;
        self.drm_user_paused = false;
        self.drm_cue_failed_for = None;
        self.expected_playing = false;
        self.dj_drm_ducked = false;
        if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
        self.active_backend = ActiveBackend::Native;
        self.me = None;
        self.likes.clear();
        self.playlists.clear();
        self.feed.clear();
        self.dj_radio_saved_shuffle = None;
        self.dj_discovery_pool.clear();
        self.dj_genre_discovery.clear();
        self.dj_genre_discovery_inflight.clear();
        self.dj_pending_genre_discovery = None;
        self.dj_genres_needing_prefetch.clear();
        self.dj_playlist_preload_inflight = false;
        self.dj_playlists_preloaded = false;
        self.loaded_playlists.clear();
        self.loaded_playlist_order.clear();
        self.script_loading_playlists.clear();
        self.pending_mix_playlists.clear();
        self.pending_mix_autoplay = false;
        self.cancel_queue_drag();
        self.search_results.clear();
        self.resolved_tracks.clear();
        self.resolved_url = None;
        self.queue = TrueShuffleQueue::new(self.queue.shuffle_enabled());
        self.apply_blocklist_to_queue();
        self.current_track = None;
        self.current_waveform = default_waveform();
        self.fullscreen_now_playing = false;
        self.reset_lyrics_state();
        self.engine_loaded_track_id = None;
        self.pending_reload_seek_secs = None;
        self.track_listen_accum_secs = 0.0;
        self.track_listen_last_sample = None;
        self.refresh_companion_artwork_from_disk();
        self.invalidate_standby();
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.active_playback_progressed = false;
        self.consecutive_playback_errors = 0;
        self.crossfade_triggered_for_gen = None;
        self.clear_swap_baselines();
        self.playback_generation = self.alloc_generation();
        self.playback_notice = None;
        self.context_menu = None;
        self.list_filter.clear();
        self.list_filter_open = false;
        self.queue_search.clear();
        self.active_nav = ActiveNav::Likes;
        self.last_smtc_push = None;
        self.dock_anim.set_target(0.0);
        self.artwork_cache.set_pinned(HashSet::new());
        self.persist_queue();
        if let Some(platform) = &self.platform {
            platform.update_now_playing(MediaNowPlaying::default());
        }
    }

    fn maybe_cold_open_on_start(&mut self, track: &Track) {
        if !self.settings.true_dj_enabled || !self.settings.dj_voice_enabled {
            return;
        }
        self.dj_tracks_since_spoke = 0;
        if matches!(self.dj_voice_status, DjVoiceStatus::Ready { .. }) {
            self.trigger_dj_announcement(DjAnnounceReason::ColdOpen, Some(track));
        } else {
            self.dj_pending_cold_open = true;
        }
    }

    fn dj_voice_cache_dir(&self) -> std::path::PathBuf {
        self.storage
            .as_ref()
            .and_then(|st| st.lock().ok().map(|g| g.base_dir().join("dj-voice")))
            .unwrap_or_else(|| sc_storage::default_data_dir().join("dj-voice"))
    }

    fn start_dj_voice_sidecar(&mut self, cold_open: bool) {
        let cache_dir = self.dj_voice_cache_dir();
        match self
            .dj_voice_client
            .ensure_started(&cache_dir, self.settings.dj_voice_model)
        {
            Ok(()) => {
                self.dj_voice_status = DjVoiceStatus::Starting;
                self.dj_pending_cold_open = cold_open;
            }
            Err(err) => {
                self.dj_voice_status = DjVoiceStatus::Error(err);
                self.dj_pending_cold_open = false;
                self.dj_pending_preview = false;
            }
        }
    }

    fn cancel_dj_voice_overlay(&mut self) {
        self.dj_voice_client.cancel_pending();
        self.dj_pending_subtitle = None;
        if let Some(engine) = self.engine.as_mut() {
            let _ = engine.cancel_voice_overlay();
        }
        if self.dj_drm_ducked {
            self.dj_drm_ducked = false;
            if self.drm_deck.is_running() {
                self.drm_deck.set_volume(self.effective_drm_volume_gain());
            }
        }
    }

    fn trigger_dj_announcement(&mut self, reason: DjAnnounceReason, track: Option<&Track>) {
        if !self.settings.true_dj_enabled || !self.settings.dj_voice_enabled {
            return;
        }
        let can_dispatch = matches!(self.dj_voice_status, DjVoiceStatus::Ready { .. })
            || (self.dj_voice_client.is_running()
                && self.dj_voice_client.has_been_ready()
                && matches!(self.dj_voice_status, DjVoiceStatus::Downloading { .. }));
        if !can_dispatch {
            return;
        }
        let hour = ((now_unix() / 3600) % 24) as u8;
        let line = self.dj_script_gen.build_line(
            reason,
            self.settings.dj_archetype,
            self.settings.dj_voice_id,
            track,
            hour,
        );
        if let Some(id) = self
            .dj_voice_client
            .request_synthesis(&line.speech_text, self.settings.dj_voice_id)
        {
            self.dj_pending_subtitle = Some((
                id,
                line.subtitle,
                self.settings.dj_voice_id.id().to_string(),
                track.map(|t| t.id),
            ));
        }
    }

    fn maybe_announce_natural_transition(&mut self, incoming: &Track) {
        if self.dj_radio.is_active() {
            let _ = self.on_dj_radio_track_advanced(incoming);
            return;
        }
        if !self.settings.true_dj_enabled || !self.settings.dj_voice_enabled {
            return;
        }
        let Some(every) = self.settings.dj_talk_frequency.tracks_per_announcement() else {
            return;
        };
        self.dj_tracks_since_spoke = self.dj_tracks_since_spoke.saturating_add(1);
        if self.dj_tracks_since_spoke >= every {
            self.dj_tracks_since_spoke = 0;
            self.trigger_dj_announcement(DjAnnounceReason::SetTransition, Some(incoming));
        }
    }

    fn tr(&self) -> &'static i18n::Strings {
        i18n::strings(self.settings.language)
    }

    fn effective_volume_gain(&self) -> f32 {
        sc_audio::perceptual_volume_gain(self.settings.volume)
    }

    fn effective_drm_volume_gain(&self) -> f32 {
        let gain = self.effective_volume_gain();
        if self.dj_drm_ducked {
            gain * 0.24
        } else {
            gain
        }
    }

    fn is_playing(&self) -> bool {
        match self.active_backend {
            ActiveBackend::DrmWebView => self.drm_telemetry.playing,
            ActiveBackend::Native => self
                .engine
                .as_ref()
                .is_some_and(|e| e.telemetry().playing),
        }
    }

    fn active_position_secs(&self) -> f64 {
        match self.active_backend {
            ActiveBackend::DrmWebView => self.drm_telemetry.position_secs.max(0.0),
            ActiveBackend::Native => self
                .engine
                .as_ref()
                .map_or(0.0, |e| self.current_position_secs(e.telemetry().active_position_secs)),
        }
    }

    fn active_duration_secs(&self) -> f64 {
        if self.active_backend == ActiveBackend::DrmWebView
            && self.drm_telemetry.duration_secs > 0.0
        {
            return self.drm_telemetry.duration_secs;
        }
        self.current_track
            .as_ref()
            .map(|t| t.duration as f64 / 1000.0)
            .unwrap_or(0.0)
    }

    fn effective_shuffle_drm_policy(&self) -> DrmPolicy {
        if self.settings.drm_webview_playback_enabled {
            DrmPolicy::PlayPreview
        } else {
            self.settings.drm_policy
        }
    }

    fn alloc_generation(&mut self) -> u64 {
        self.next_playback_gen = self.next_playback_gen.wrapping_add(1).max(1);
        self.next_playback_gen
    }

    fn clear_swap_baselines(&mut self) {
        self.swap_baseline_xfades = None;
        self.swap_baseline_preempts = None;
        self.swap_baseline_rejected = None;
        self.swap_started_at = None;
    }

    fn expire_sleep_timer(&mut self, drm_active: bool) {
        self.sleep_timer_choice = SleepTimerChoice::Off;
        self.sleep_deadline = None;
        self.expected_playing = false;
        self.playback_generation = self.alloc_generation();
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.clear_swap_baselines();
        self.invalidate_standby();
        if drm_active {
            self.drm_load_started_at = None;
            self.drm_last_progress_at = None;
            self.drm_user_paused = true;
            self.drm_deck.pause();
            self.drm_telemetry.playing = false;
        } else if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
        self.status_line = "Sleep timer paused playback".to_string();
        self.push_platform_now_playing(true);
    }

    fn cancel_drm_standby(&mut self) {
        self.drm_standby_track_id = None;
        self.drm_standby_gen = None;
        self.drm_standby_cued = false;
        self.drm_standby_duration = 0.0;
        self.drm_cue_failed_for = None;
        if self.active_backend != ActiveBackend::DrmWebView
            && self.drm_fade_out_deadline.is_none()
            && self.drm_deck.is_running()
        {
            self.stop_drm_deck_per_policy();
        }
    }

    fn fail_drm_standby(&mut self) {
        let failed_track_id = self.drm_standby_track_id;
        self.cancel_drm_standby();
        self.drm_cue_failed_for = failed_track_id.map(|id| (self.playback_generation, id));
    }

    fn stop_drm_deck_per_policy(&mut self) {
        self.drm_fade_out_gen = None;
        self.drm_fade_out_deadline = None;
        self.drm_standby_track_id = None;
        self.drm_standby_gen = None;
        self.drm_standby_cued = false;
        self.drm_standby_duration = 0.0;
        self.drm_cue_failed_for = None;
        self.drm_load_started_at = None;
        self.drm_last_progress_at = None;
        self.drm_user_paused = true;
        if self.settings.keep_drm_engine_warm
            && self.settings.drm_webview_playback_enabled
            && !self.drm_deck.should_recycle_on_idle()
        {
            self.drm_deck.stop_idle();
        } else {
            self.drm_deck.shutdown();
        }
        self.drm_telemetry = DrmTelemetry::default();
        self.active_backend = ActiveBackend::Native;
    }

    fn push_platform_now_playing(&mut self, force: bool) {
        let Some(platform) = &self.platform else {
            return;
        };
        let playing = self.is_playing();
        let pos_ms = (self.active_position_secs() * 1000.0).round() as u64;
        let track_id = self.current_track.as_ref().map(|t| t.id);
        let bucket = pos_ms / 2000;
        let key = (track_id, playing, bucket);
        if !force && self.last_smtc_push == Some(key) {
            return;
        }
        self.last_smtc_push = Some(key);

        let dur_ms = (self.active_duration_secs() * 1000.0).round() as u64;
        let now = if let Some(t) = &self.current_track {
            MediaNowPlaying {
                title: t.title.clone(),
                artist: t.artist_name().to_string(),
                album: "SoundCloud True Shuffle".to_string(),
                cover_url: t.effective_artwork_url().map(thumbnail_url),
                duration_ms: if dur_ms > 0 { dur_ms } else { t.duration },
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

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_millis(2200)));
        self.toast_anim.reset_and_animate(0.0, 1.0);
    }

    fn handle_tick(&mut self) -> Task<Message> {
        let inner_task = self.handle_tick_inner();
        let script_task = self.tick_scripts();
        let lyrics_task = self.tick_lyrics_autoscroll();
        Task::batch([inner_task, script_task, lyrics_task])
    }

    fn tick_scripts(&mut self) -> Task<Message> {
        let scripts_active = self.settings.scripts_enabled;
        let api_active = self.companion_server.is_some();
        if !scripts_active && !api_active {
            return Task::none();
        }

        let mut tasks = Vec::new();
        let mut executed_any = false;

        if scripts_active {
            for item in self.script_manager.drain_commands() {
                if self.pending_script_cmds.len() >= MAX_PENDING_SCRIPT_CMDS {
                    self.pending_script_cmds.pop_front();
                }
                self.pending_script_cmds.push_back(item);
            }
            for _ in 0..MAX_SCRIPT_COMMANDS_PER_SOURCE_PER_TICK {
                let Some((source, cmd)) = self.pending_script_cmds.pop_front() else {
                    break;
                };
                executed_any = true;
                tasks.push(self.execute_script_command(&source, cmd));
            }
            if self.last_script_ui_refresh.elapsed() >= SCRIPT_UI_REFRESH_INTERVAL {
                self.last_script_ui_refresh = Instant::now();
                self.sync_script_ui_snapshot();
            }
        }

        for _ in 0..MAX_SCRIPT_COMMANDS_PER_SOURCE_PER_TICK {
            match self.companion_cmd_rx.try_recv() {
                Ok((source, cmd)) => {
                    executed_any = true;
                    tasks.push(self.execute_script_command(&source, cmd));
                }
                Err(_) => break,
            }
        }

        let cur_track_id = self.current_track.as_ref().map(|t| t.id);
        let cur_playing = self.is_playing();
        let cur_volume = sanitize_f32(self.settings.volume).clamp(0.0, 1.0);
        let cur_muted = self.muted;
        let cur_queue_len = self.queue.order().len();
        let cur_queue_index = bound_snapshot_index(
            self.queue.current_index(),
            cur_queue_len.min(MAX_SCRIPT_SNAPSHOT_QUEUE),
        );
        let cur_queue_rev = self.queue.revision();
        let cur_eq = compute_script_eq_info(&self.settings);
        let cur_crossfade = compute_script_crossfade_info(
            &self.settings,
            self.script_fade_in_secs,
            self.script_fade_out_secs,
        );
        let cur_auto_level = self.settings.auto_level_enabled;
        let mut events = Vec::new();

        if cur_track_id != self.last_script_track_id {
            self.last_script_track_id = cur_track_id;
            events.push(ScriptEvent::TrackChanged {
                track: self.current_track.as_ref().map(track_to_script_info),
            });
        }
        if cur_playing != self.last_script_playing {
            self.last_script_playing = cur_playing;
            events.push(ScriptEvent::PlaybackStateChanged {
                playing: cur_playing,
            });
        }
        if (cur_volume - self.last_script_volume).abs() > 1e-4 || cur_muted != self.last_script_muted
        {
            self.last_script_volume = cur_volume;
            self.last_script_muted = cur_muted;
            events.push(ScriptEvent::VolumeChanged {
                volume: cur_volume,
                muted: cur_muted,
            });
        }
        if cur_queue_rev != self.last_script_queue_rev {
            self.last_script_queue_rev = cur_queue_rev;
            events.push(ScriptEvent::QueueChanged {
                len: cur_queue_len,
                current_index: cur_queue_index,
            });
        }
        if cur_eq != self.last_script_eq
            || cur_crossfade != self.last_script_crossfade
            || cur_auto_level != self.last_script_auto_level
        {
            self.last_script_eq = cur_eq.clone();
            self.last_script_crossfade = cur_crossfade.clone();
            self.last_script_auto_level = cur_auto_level;
            events.push(ScriptEvent::AudioSettingsChanged {
                eq: cur_eq,
                crossfade: cur_crossfade,
                auto_level_enabled: cur_auto_level,
            });
        }

        let periodic_due = self.last_script_progress_push.elapsed() >= SCRIPT_PROGRESS_PUSH_INTERVAL;
        if periodic_due {
            self.last_script_progress_push = Instant::now();
            if cur_playing {
                events.push(ScriptEvent::TrackProgress {
                    position_secs: sanitize_f64(self.active_position_secs().max(0.0)),
                    duration_secs: sanitize_f64(self.active_duration_secs().max(0.0)),
                });
            }
        }

        if api_active
            && self.last_companion_diag_refresh.elapsed() >= COMPANION_DIAGNOSTICS_REFRESH_INTERVAL
        {
            self.last_companion_diag_refresh = Instant::now();
            self.refresh_companion_diagnostics();
        }

        if !events.is_empty() || executed_any || periodic_due {
            let mut ev_iter = events.into_iter();
            self.push_script_state_and_event(ev_iter.next());
            for ev in ev_iter {
                self.emit_script_event_only(ev);
            }
        }

        if cur_playing && self.last_script_levels_push.elapsed() >= SCRIPT_AUDIO_LEVELS_INTERVAL {
            self.last_script_levels_push = Instant::now();
            let levels = self.current_script_audio_levels();
            {
                let mut guard = self
                    .script_shared_state
                    .write()
                    .unwrap_or_else(|e| e.into_inner());
                guard.audio_levels = levels.clone();
            }
            if scripts_active {
                self.script_manager.update_audio_levels(levels.clone());
            }
            self.emit_script_event_only(ScriptEvent::AudioLevels { levels });
        }

        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    fn current_script_audio_levels(&self) -> ScriptAudioLevels {
        let (peak_left, peak_right, rms_left, rms_right) =
            if self.is_playing() && self.active_backend == ActiveBackend::Native {
                self.engine.as_ref().map_or((0.0, 0.0, 0.0, 0.0), |e| {
                    let tel = e.telemetry();
                    (
                        sanitize_f32(tel.peak_left).clamp(0.0, 1.0),
                        sanitize_f32(tel.peak_right).clamp(0.0, 1.0),
                        sanitize_f32(tel.rms_left).clamp(0.0, 1.0),
                        sanitize_f32(tel.rms_right).clamp(0.0, 1.0),
                    )
                })
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
        let effective_al = self
            .current_auto_level
            .map(|s| (s, true))
            .or_else(|| self.engine.as_ref().and_then(AudioEngine::active_deck_auto_level));
        let integrated_lufs = effective_al
            .map(|(s, _)| s.integrated_lufs)
            .filter(|v| v.is_finite());
        let auto_level_gain_db = effective_al.and_then(|(s, is_complete)| {
            if self.settings.auto_level_enabled {
                let target = self.settings.auto_level_target.target_lufs();
                let lin = if is_complete {
                    sc_audio::compute_auto_level_gain(&s, target)
                } else {
                    sc_audio::compute_provisional_auto_level_gain(&s, target)
                };
                if lin.is_finite() && lin > 0.0 {
                    let db = 20.0 * lin.log10();
                    db.is_finite().then_some(db)
                } else {
                    None
                }
            } else {
                Some(0.0)
            }
        });
        ScriptAudioLevels {
            peak_left,
            peak_right,
            rms_left,
            rms_right,
            integrated_lufs,
            auto_level_gain_db,
        }
    }

    fn emit_track_ended_if_needed(&mut self, completed: bool, skipped: bool) {
        let playback_gen = self.playback_generation;
        if playback_gen == 0 || self.last_ended_playback_gen == Some(playback_gen) {
            return;
        }
        let Some(track) = self.current_track.clone() else {
            return;
        };
        self.last_ended_playback_gen = Some(playback_gen);
        let mut listened = self.track_listen_accum_secs;
        if self.is_playing()
            && let Some(prev) = self.track_listen_last_sample.take()
        {
            listened += prev.elapsed().as_secs_f64().min(2.0);
        }
        let pos = self.active_position_secs().max(0.0);
        let listened_secs = sanitize_f64(if listened > 0.05 { listened } else { pos }.max(0.0));
        if self.settings.scripts_enabled || self.companion_server.is_some() {
            self.emit_script_event_only(ScriptEvent::TrackEnded {
                track: track_to_script_info(&track),
                completed,
                skipped,
                listened_secs,
            });
        }
    }

    fn maybe_update_companion_artwork_for_url(&mut self, url: &str, data: &[u8]) {
        let Some(track) = self.current_track.as_ref() else {
            return;
        };
        let Some(raw) = track.effective_artwork_url() else {
            return;
        };
        let large_key = large_artwork_url(raw);
        let thumb_key = thumbnail_url(raw);
        let is_large = url == large_key;
        let is_thumb = url == thumb_key;
        if !is_large && !is_thumb {
            return;
        }
        if is_thumb && self.companion_artwork_is_large {
            let same_track = self
                .companion_artwork
                .read()
                .ok()
                .and_then(|g| g.as_ref().and_then(|a| a.track_id))
                == Some(track.id);
            if same_track {
                return;
            }
        }
        let Some(content_type) = detect_companion_image_content_type(data) else {
            return;
        };
        let mut guard = self
            .companion_artwork
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(CompanionArtwork {
            track_id: Some(track.id),
            content_type: content_type.to_string(),
            bytes: data.to_vec(),
        });
        self.companion_artwork_is_large = is_large;
    }

    fn refresh_companion_artwork_from_disk(&mut self) {
        let Some(track) = self.current_track.as_ref() else {
            self.companion_artwork_is_large = false;
            let mut guard = self
                .companion_artwork
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *guard = None;
            return;
        };
        let tid = track.id;
        let already_loaded_large = self.companion_artwork_is_large
            && self
                .companion_artwork
                .read()
                .ok()
                .and_then(|g| g.as_ref().and_then(|a| a.track_id))
                == Some(tid);
        if already_loaded_large {
            return;
        }

        let mut found: Option<(CompanionArtwork, bool)> = None;
        if let Some(raw) = track.effective_artwork_url()
            && let Some(storage) = &self.storage
            && let Ok(guard) = storage.lock()
        {
            let now = now_unix();
            for (key, is_large) in [(large_artwork_url(raw), true), (thumbnail_url(raw), false)] {
                if let Ok(Some(bytes)) = guard.artwork.get(&guard.db, &key, now)
                    && let Some(ct) = detect_companion_image_content_type(&bytes)
                {
                    found = Some((
                        CompanionArtwork {
                            track_id: Some(tid),
                            content_type: ct.to_string(),
                            bytes,
                        },
                        is_large,
                    ));
                    break;
                }
            }
        }

        let mut guard = self
            .companion_artwork
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((art, is_large)) = found {
            *guard = Some(art);
            self.companion_artwork_is_large = is_large;
        } else if guard.as_ref().and_then(|a| a.track_id) != Some(tid) {
            *guard = None;
            self.companion_artwork_is_large = false;
        }
    }

    fn build_companion_diagnostics(&self) -> CompanionDiagnosticsSnapshot {
        let tel = self.engine.as_ref().map(|e| e.telemetry());
        CompanionDiagnosticsSnapshot {
            app_version: APP_VERSION.to_string(),
            active_backend: match self.active_backend {
                ActiveBackend::Native => "native".to_string(),
                ActiveBackend::DrmWebView => "drm_webview".to_string(),
            },
            sample_rate: tel.map(|t| t.sample_rate).unwrap_or(0),
            underruns: tel.map(|t| t.underruns).unwrap_or(0),
            stream_errors: tel.map(|t| t.stream_errors).unwrap_or(0),
            crossfades_completed: tel.map(|t| t.crossfades_completed).unwrap_or(0),
            warn_count: crate::diagnostics::warn_count(),
            error_count: crate::diagnostics::error_count(),
        }
    }

    fn refresh_companion_diagnostics(&self) {
        let snap = self.build_companion_diagnostics();
        let mut guard = self
            .companion_diagnostics
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = snap;
    }

    fn build_script_state_snapshot(&self) -> ScriptStateSnapshot {
        let eq = compute_script_eq_info(&self.settings);
        let crossfade = compute_script_crossfade_info(
            &self.settings,
            self.script_fade_in_secs,
            self.script_fade_out_secs,
        );

        let sleep_timer_minutes_left = match self.sleep_timer_choice {
            SleepTimerChoice::Off | SleepTimerChoice::EndOfTrack => None,
            SleepTimerChoice::Minutes(_) => self.sleep_deadline.map(|d| {
                let secs = d.saturating_duration_since(Instant::now()).as_secs();
                secs.div_ceil(60).min(u32::MAX as u64) as u32
            }),
        };

        let queue: Vec<ScriptTrackInfo> = self
            .queue
            .order()
            .iter()
            .take(MAX_SCRIPT_SNAPSHOT_QUEUE)
            .filter_map(|id| self.queue.track_by_id(*id))
            .map(track_to_script_info)
            .collect();
        let current_index = bound_snapshot_index(self.queue.current_index(), queue.len());

        let history = self
            .queue
            .history()
            .iter()
            .rev()
            .take(MAX_SCRIPT_SNAPSHOT_HISTORY)
            .filter_map(|id| self.queue.track_by_id(*id))
            .map(track_to_script_info)
            .collect();

        let likes = self
            .likes
            .iter()
            .take(MAX_SCRIPT_SNAPSHOT_LIKES)
            .map(track_to_script_info)
            .collect();

        let playlists = self
            .playlists
            .iter()
            .take(MAX_SCRIPT_SNAPSHOT_PLAYLISTS)
            .map(|pl| playlist_to_script_info(pl, self.loaded_playlists.get(&pl.id)))
            .collect();

        let feed = self
            .feed
            .iter()
            .take(MAX_SCRIPT_SNAPSHOT_FEED)
            .map(track_to_script_info)
            .collect();

        let waveform = if self.current_track.is_some() {
            self.current_waveform
                .iter()
                .take(MAX_SCRIPT_SNAPSHOT_WAVEFORM)
                .copied()
                .map(|v| sanitize_f32(v).clamp(0.0, 1.0))
                .collect()
        } else {
            Vec::new()
        };

        let audio_levels = self.current_script_audio_levels();

        let eq_presets: Vec<ScriptEqPresetInfo> = builtin_eq_presets()
            .into_iter()
            .map(|p| ScriptEqPresetInfo {
                name: p.name,
                bands_db: p.bands_db.map(sanitize_f32),
                builtin: true,
            })
            .chain(
                self.settings
                    .custom_eq_presets
                    .iter()
                    .map(|p| ScriptEqPresetInfo {
                        name: p.name.clone(),
                        bands_db: p.bands_db.map(sanitize_f32),
                        builtin: false,
                    }),
            )
            .collect();

        let top_tracks: Vec<ScriptTopTrackStat> = self
            .stats_top_tracks
            .iter()
            .take(MAX_SCRIPT_SNAPSHOT_TOP_TRACKS)
            .map(|item| {
                let known = self.find_known_track(item.stats.track_id);
                let title = item
                    .title
                    .clone()
                    .or_else(|| known.as_ref().map(|t| t.title.clone()))
                    .unwrap_or_else(|| format!("Track #{}", item.stats.track_id));
                let artist = item
                    .artist
                    .clone()
                    .or_else(|| known.as_ref().map(|t| t.artist_name().to_string()))
                    .unwrap_or_default();
                let permalink_url = known
                    .as_ref()
                    .map(|t| sanitize_public_url(&t.permalink_url))
                    .filter(|u| !u.is_empty());
                ScriptTopTrackStat {
                    track_id: item.stats.track_id,
                    title,
                    artist,
                    play_count: item.stats.play_count,
                    total_played_ms: item.stats.total_played_ms,
                    permalink_url,
                }
            })
            .collect();

        let mut playlist_tracks = std::collections::HashMap::new();
        for pl in &self.playlists {
            if playlist_tracks.len() >= MAX_SCRIPT_SNAPSHOT_PLAYLIST_TRACKS_MAP {
                break;
            }
            if let Some(loaded) = self.loaded_playlists.get(&pl.id) {
                playlist_tracks.insert(
                    pl.id,
                    loaded
                        .tracks
                        .iter()
                        .take(MAX_SCRIPT_SNAPSHOT_TRACKS_PER_PLAYLIST)
                        .map(track_to_script_info)
                        .collect(),
                );
            }
        }
        if playlist_tracks.len() < MAX_SCRIPT_SNAPSHOT_PLAYLIST_TRACKS_MAP {
            let mut extra_ids: Vec<u64> = self
                .loaded_playlists
                .keys()
                .copied()
                .filter(|id| !playlist_tracks.contains_key(id))
                .collect();
            extra_ids.sort_unstable();
            for pid in extra_ids {
                if playlist_tracks.len() >= MAX_SCRIPT_SNAPSHOT_PLAYLIST_TRACKS_MAP {
                    break;
                }
                if let Some(loaded) = self.loaded_playlists.get(&pid) {
                    playlist_tracks.insert(
                        pid,
                        loaded
                            .tracks
                            .iter()
                            .take(MAX_SCRIPT_SNAPSHOT_TRACKS_PER_PLAYLIST)
                            .map(track_to_script_info)
                            .collect(),
                    );
                }
            }
        }

        let dj_voices: Vec<String> = DjVoiceId::all()
            .iter()
            .map(|v| v.id().to_string())
            .collect();

        ScriptStateSnapshot {
            playing: self.is_playing(),
            position_secs: sanitize_f64(self.active_position_secs().max(0.0)),
            duration_secs: sanitize_f64(self.active_duration_secs().max(0.0)),
            volume: sanitize_f32(self.settings.volume).clamp(0.0, 1.0),
            muted: self.muted,
            shuffle_enabled: self.queue.shuffle_enabled(),
            theme: format!("{:?}", self.settings.theme),
            current_track: self.current_track.as_ref().map(track_to_script_info),
            queue,
            current_index,
            history,
            likes,
            playlists,
            feed,
            stats: ScriptStatsInfo {
                total_plays: self.stats_summary.total_plays,
                total_played_ms: self.stats_summary.total_played_ms,
                unique_tracks: self.stats_summary.unique_tracks,
            },
            eq,
            crossfade,
            auto_level_enabled: self.settings.auto_level_enabled,
            output_devices: self.output_devices.clone(),
            active_output_device: self
                .engine
                .as_ref()
                .map(|e| e.device_name())
                .or_else(|| self.settings.preferred_output_device.clone()),
            dj_enabled: self.settings.true_dj_enabled,
            dj_voice_enabled: self.settings.dj_voice_enabled,
            dj_archetype: self.settings.dj_archetype.label().to_string(),
            sleep_timer_minutes_left,
            waveform,
            audio_levels,
            eq_presets,
            top_tracks,
            playlist_tracks,
            dj_talk_frequency: self.settings.dj_talk_frequency.label().to_string(),
            dj_voice_volume: sanitize_f32(self.settings.dj_voice_volume).clamp(0.20, 1.40),
            dj_voices,
            active_nav: active_nav_key(&self.active_nav),
            mini_player_open: self.mini_window.is_some(),
            queue_panel_open: self.show_queue,
        }
    }

    fn push_script_state_and_event(&mut self, event: Option<ScriptEvent>) {
        let snap = self.build_script_state_snapshot();
        {
            let mut guard = self
                .script_shared_state
                .write()
                .unwrap_or_else(|e| e.into_inner());
            *guard = snap.clone();
        }
        if self.settings.scripts_enabled {
            self.script_manager.push_snapshot(snap);
        }
        if let Some(ev) = event {
            self.emit_script_event_only(ev);
        }
    }

    fn emit_script_event_only(&self, event: ScriptEvent) {
        let _ = self.script_event_tx.send(event.clone());
        if self.settings.scripts_enabled {
            self.script_manager.emit_event(event);
        }
    }

    fn start_companion_server(&mut self) {
        self.stop_companion_server();
        let token_invalid = self.settings.script_api_token.trim().len() < 16
            || self
                .settings
                .script_api_token
                .bytes()
                .any(|b| b <= b' ' || b == 0x7f);
        if token_invalid {
            self.settings.script_api_token = generate_api_token();
            self.persist_settings();
        }
        let port = if self.settings.script_api_port < 1024 {
            DEFAULT_SCRIPT_API_PORT
        } else {
            self.settings.script_api_port
        };
        let Some(rt) = self.rt_handle.clone() else {
            crate::diagnostics::warn(
                "scripts",
                "companion API server start deferred: runtime not ready",
            );
            return;
        };
        self.refresh_companion_artwork_from_disk();
        self.refresh_companion_diagnostics();
        self.push_script_state_and_event(None);
        let token = self.settings.script_api_token.clone();
        let extras = CompanionServerExtras {
            artwork: Arc::clone(&self.companion_artwork),
            diagnostics: Arc::clone(&self.companion_diagnostics),
            search_tx: Some(self.companion_search_tx.clone()),
            lookup_tx: Some(self.companion_lookup_tx.clone()),
        };
        let mut last_err = None;
        for attempt in 0..5 {
            match CompanionServerHandle::start_with_extras(
                &rt,
                port,
                token.clone(),
                Arc::clone(&self.script_shared_state),
                self.companion_cmd_tx.clone(),
                self.script_event_tx.clone(),
                extras.clone(),
            ) {
                Ok(handle) => {
                    crate::diagnostics::info(
                        "scripts",
                        format!("companion API server listening on {}", handle.bound_addr()),
                    );
                    self.companion_server = Some(handle);
                    return;
                }
                Err(err) => {
                    let is_addr_in_use = err.contains("AddrInUse")
                        || err.to_ascii_lowercase().contains("already in use")
                        || err.contains("10048");
                    last_err = Some(err);
                    if !is_addr_in_use || attempt == 4 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25 * (attempt + 1) as u64));
                }
            }
        }
        if let Some(err) = last_err {
            crate::diagnostics::error(
                "scripts",
                format!("companion API server start failed: {err}"),
            );
            self.status_line = format!("Companion API error: {err}");
        }
    }

    fn stop_companion_server(&mut self) {
        if let Some(mut srv) = self.companion_server.take() {
            let addr = srv.bound_addr();
            srv.shutdown();
            crate::diagnostics::info("scripts", format!("companion API server stopped ({addr})"));
        }
        while self.companion_cmd_rx.try_recv().is_ok() {}
        self.script_status_badge = None;
        if self.script_palette_owner.as_deref() == Some("companion-api") {
            theme::set_palette_override(None);
            self.script_palette_owner = None;
        }
    }

    fn execute_script_command(&mut self, source: &str, cmd: ScriptCommand) -> Task<Message> {
        match cmd {
            ScriptCommand::Play => {
                if !self.is_playing() {
                    self.update(Message::TogglePlayPause)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::Pause => {
                if self.is_playing() {
                    self.update(Message::TogglePlayPause)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::TogglePlayPause => self.update(Message::TogglePlayPause),
            ScriptCommand::Next => self.update(Message::NextPressed),
            ScriptCommand::Prev => self.update(Message::PrevPressed),
            ScriptCommand::Seek { position_secs } => {
                if !position_secs.is_finite() {
                    return Task::none();
                }
                self.seek_to_seconds(position_secs)
            }
            ScriptCommand::SetVolume { volume } => {
                if !volume.is_finite() {
                    return Task::none();
                }
                self.update(Message::VolumeChanged(volume.clamp(0.0, 1.0)))
            }
            ScriptCommand::SetMuted { muted } => {
                if self.muted != muted {
                    self.update(Message::ToggleMute)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::SetShuffle { enabled } => {
                if self.queue.shuffle_enabled() != enabled {
                    self.update(Message::ToggleShuffle)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::Reshuffle => self.update(Message::ReshuffleQueue),
            ScriptCommand::PlayTrack { track_id } => {
                if let Some(track) = self.find_known_track(track_id) {
                    crate::diagnostics::record_breadcrumb(format!(
                        "[{source}] play_track id={track_id}"
                    ));
                    self.update(Message::StatTrackResolved {
                        track,
                        play_next: false,
                    })
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] play_track: track_id={track_id} not found in memory"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::PlayPlaylist {
                playlist_id,
                shuffle,
            } => {
                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] play_playlist id={playlist_id} shuffle={shuffle}"
                ));
                if self.loaded_playlists.contains_key(&playlist_id) {
                    return self.update(Message::PlayPlaylistById(playlist_id, shuffle));
                }
                if self.script_loading_playlists.len() >= MAX_SCRIPT_LOADING_PLAYLISTS
                    || !self.script_loading_playlists.insert(playlist_id)
                {
                    return Task::none();
                }
                let secret = self
                    .playlists
                    .iter()
                    .find(|p| p.id == playlist_id)
                    .and_then(|p| p.secret_token.clone());
                self.loading = true;
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .fetch_playlist_full(playlist_id, secret.as_deref())
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |res| match res {
                        Ok(playlist) => Message::PlaylistLoaded {
                            playlist,
                            action: PlaylistLoadAction::Play {
                                force_shuffle: shuffle,
                            },
                        },
                        Err(err) => Message::PlaylistLoadFailed {
                            playlist_id,
                            error: err,
                        },
                    },
                )
            }
            ScriptCommand::PlayLikes { shuffle } => {
                if self.likes.is_empty() {
                    self.status_line = "No liked tracks loaded".to_string();
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] play_likes shuffle={shuffle}"
                ));
                self.cancel_dj_voice_overlay();
                if shuffle {
                    self.queue.set_shuffle_enabled(true);
                }
                self.queue
                    .replace_source(SourceId::Likes, "Likes".to_string(), self.likes.clone(), None);
                if self.settings.true_dj_enabled {
                    let _ = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                }
                self.persist_queue();
                let play_task = self
                    .pick_initial_playable_track()
                    .map(|t| {
                        self.maybe_cold_open_on_start(&t);
                        self.start_playing_track(t)
                    })
                    .unwrap_or_else(Task::none);
                Task::batch([play_task, self.queue_visible_queue_artwork_fetches()])
            }
            ScriptCommand::PlayFeed { shuffle } => {
                if self.feed.is_empty() {
                    self.status_line = "No feed tracks loaded".to_string();
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] play_feed shuffle={shuffle}"
                ));
                self.cancel_dj_voice_overlay();
                if shuffle {
                    self.queue.set_shuffle_enabled(true);
                }
                self.queue
                    .replace_source(SourceId::Feed, "Feed".to_string(), self.feed.clone(), None);
                if self.settings.true_dj_enabled {
                    let _ = self
                        .queue
                        .optimize_upcoming_for_dj(self.settings.dj_archetype);
                }
                self.persist_queue();
                let play_task = self
                    .pick_initial_playable_track()
                    .map(|t| {
                        self.maybe_cold_open_on_start(&t);
                        self.start_playing_track(t)
                    })
                    .unwrap_or_else(Task::none);
                Task::batch([play_task, self.queue_visible_queue_artwork_fetches()])
            }
            ScriptCommand::SearchAndPlay { query } => {
                let q = clip_chars(query.trim(), 200);
                if q.is_empty() {
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!("[{source}] search_and_play"));
                let blocked_tracks: HashSet<u64> = self
                    .blocklist
                    .iter()
                    .filter(|e| e.kind == BlocklistKind::Track)
                    .map(|e| e.target_id)
                    .collect();
                let blocked_artists: HashSet<u64> = self
                    .blocklist
                    .iter()
                    .filter(|e| e.kind == BlocklistKind::Artist)
                    .map(|e| e.target_id)
                    .collect();
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        let page = client
                            .search_tracks(&q, 25)
                            .await
                            .map_err(|e| e.to_string())?;
                        Ok(page.items.into_iter().find(|t| {
                            !blocked_tracks.contains(&t.id)
                                && !t
                                    .user
                                    .as_ref()
                                    .is_some_and(|u| u.id > 0 && blocked_artists.contains(&u.id))
                        }))
                    },
                    Message::ScriptPlayTrackResult,
                )
            }
            ScriptCommand::PlayUrl { url } => {
                let trimmed = url.trim().to_string();
                if !is_valid_soundcloud_https_url(&trimmed) {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] play_url rejected non-SoundCloud HTTPS URL"),
                    );
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!("[{source}] play_url"));
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .resolve_url(&trimmed)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    Message::ScriptPlayUrlResult,
                )
            }
            ScriptCommand::QueuePlayNext { track_id } => {
                if let Some(track) = self.find_known_track(track_id) {
                    self.update(Message::PlayNextTrack(track))
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] queue_play_next: track_id={track_id} not found"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::QueueAppend { track_ids } => {
                let mut tracks = Vec::new();
                let mut seen = HashSet::new();
                for id in track_ids.into_iter().take(MAX_SCRIPT_QUEUE_APPEND) {
                    if id == 0 || !seen.insert(id) {
                        continue;
                    }
                    if let Some(track) = self.find_known_track(id) {
                        tracks.push(track);
                    }
                }
                if tracks.is_empty() {
                    return Task::none();
                }
                let added = self.queue.append_tracks(tracks);
                if added > 0 {
                    crate::diagnostics::record_breadcrumb(format!(
                        "[{source}] queue_append +{added}"
                    ));
                    self.invalidate_standby();
                    self.persist_queue();
                    self.status_line = format!("Appended {added} track(s) to queue");
                    return Task::batch([
                        self.maybe_preload_standby(),
                        self.queue_visible_queue_artwork_fetches(),
                    ]);
                }
                Task::none()
            }
            ScriptCommand::QueueMergePlaylist { playlist_id } => {
                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] queue_merge_playlist id={playlist_id}"
                ));
                if self.loaded_playlists.contains_key(&playlist_id) {
                    return self.update(Message::MergePlaylistPressed(playlist_id));
                }
                if self.script_loading_playlists.len() >= MAX_SCRIPT_LOADING_PLAYLISTS
                    || !self.script_loading_playlists.insert(playlist_id)
                {
                    return Task::none();
                }
                let secret = self
                    .playlists
                    .iter()
                    .find(|p| p.id == playlist_id)
                    .and_then(|p| p.secret_token.clone());
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .fetch_playlist_full(playlist_id, secret.as_deref())
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |res| match res {
                        Ok(playlist) => Message::PlaylistLoaded {
                            playlist,
                            action: PlaylistLoadAction::Merge,
                        },
                        Err(err) => Message::PlaylistLoadFailed {
                            playlist_id,
                            error: err,
                        },
                    },
                )
            }
            ScriptCommand::QueueJumpTo { index } => {
                if index >= self.queue.order().len() {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] queue_jump_to: index {index} out of bounds"),
                    );
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] queue_jump_to idx={index}"
                ));
                self.update(Message::PlayTrackInQueue(index))
            }
            ScriptCommand::QueueMove { from, to } => self.update(Message::MoveQueueItem(from, to)),
            ScriptCommand::QueueRemove { index } => self.update(Message::RemoveQueueItem(index)),
            ScriptCommand::QueueClear => {
                crate::diagnostics::record_breadcrumb(format!("[{source}] queue_clear"));
                self.queue.clear();
                self.invalidate_standby();
                self.persist_queue();
                self.status_line = "Queue cleared".to_string();
                Task::none()
            }
            ScriptCommand::QueueSetOrder { track_ids } => {
                self.queue.reorder_by_ids(&track_ids);
                self.invalidate_standby();
                self.persist_queue();
                Task::batch([
                    self.maybe_preload_standby(),
                    self.queue_visible_queue_artwork_fetches(),
                ])
            }
            ScriptCommand::QueueOptimizeForDj => self.update(Message::OptimizeQueueDjNow),
            ScriptCommand::LibrarySearch {
                request_id,
                query,
                limit,
            } => {
                let req_id = clip_chars(request_id.trim(), 128);
                let q = clip_chars(query.trim(), 200);
                let lim = limit.unwrap_or(20).clamp(1, 50);
                if q.is_empty() {
                    self.emit_script_event_only(ScriptEvent::SearchResults {
                        request_id: req_id,
                        query: q,
                        tracks: Vec::new(),
                        error: Some("Search query must not be empty".to_string()),
                    });
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!("[{source}] library_search"));
                let q_for_task = q.clone();
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .search_tracks(&q_for_task, lim)
                            .await
                            .map(|p| p.items.into_iter().take(lim).collect())
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::ScriptSearchFinished {
                        request_id: req_id,
                        query: q,
                        result,
                    },
                )
            }
            ScriptCommand::LibraryLoadPlaylist { playlist_id } => {
                if self.loaded_playlists.contains_key(&playlist_id)
                    || self.script_loading_playlists.len() >= MAX_SCRIPT_LOADING_PLAYLISTS
                    || !self.script_loading_playlists.insert(playlist_id)
                {
                    return Task::none();
                }
                let secret = self
                    .playlists
                    .iter()
                    .find(|p| p.id == playlist_id)
                    .and_then(|p| p.secret_token.clone());
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let mut client = ScClient::new(KeyringCredentialStore::default())
                            .map_err(|e| e.to_string())?;
                        client
                            .fetch_playlist_full(playlist_id, secret.as_deref())
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::ScriptPlaylistLoaded {
                        playlist_id,
                        result,
                    },
                )
            }
            ScriptCommand::LibraryGetTrack {
                request_id,
                track_id,
            } => {
                let req_id = clip_chars(request_id.trim(), 128);
                if track_id == 0 {
                    self.emit_script_event_only(ScriptEvent::TrackInfo {
                        request_id: req_id,
                        track: None,
                        error: Some("track_id must be a positive integer".to_string()),
                    });
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] library_get_track id={track_id}"
                ));
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        fetch_sc_track_by_id(track_id).await
                    },
                    move |result| Message::ScriptTrackInfoFinished {
                        request_id: req_id,
                        track_id,
                        result,
                    },
                )
            }
            ScriptCommand::LibraryResolveUrl { request_id, url } => {
                let req_id = clip_chars(request_id.trim(), 128);
                let trimmed = clip_chars(url.trim(), 512);
                if !is_valid_soundcloud_resolve_url(&trimmed) {
                    self.emit_script_event_only(ScriptEvent::UrlResolved {
                        request_id: req_id,
                        url: trimmed,
                        resource_type: None,
                        title: None,
                        tracks: Vec::new(),
                        error: Some("invalid SoundCloud HTTPS URL".to_string()),
                    });
                    return Task::none();
                }
                crate::diagnostics::record_breadcrumb(format!("[{source}] library_resolve_url"));
                let url_for_task = trimmed.clone();
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        resolve_sc_url_summary(url_for_task).await
                    },
                    move |result| Message::ScriptUrlResolvedFinished {
                        request_id: req_id,
                        url: trimmed,
                        result,
                    },
                )
            }
            ScriptCommand::LibraryFetchMetadata {
                request_id,
                track_id,
                artist,
                title,
                duration_secs,
                include_lyrics,
            } => {
                let req_id = clip_chars(request_id.trim(), 128);
                let explicit_artist = artist
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| clip_chars(s, 200));
                let explicit_title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| clip_chars(s, 300));
                let explicit_dur =
                    duration_secs.filter(|d| d.is_finite() && *d > 0.0 && *d <= 86_400.0);

                let local_track = if explicit_title.is_none() {
                    if let Some(id) = track_id {
                        self.find_known_track(id)
                    } else {
                        self.current_track
                            .clone()
                            .or_else(|| self.queue.current_track().cloned())
                    }
                } else {
                    None
                };

                let needs_remote_track = explicit_title.is_none() && local_track.is_none();
                let resolved_track_id = track_id.or_else(|| local_track.as_ref().map(|t| t.id));
                let resolved_artist = explicit_artist.unwrap_or_else(|| {
                    local_track
                        .as_ref()
                        .map(|t| t.artist_name().to_string())
                        .unwrap_or_default()
                });
                let resolved_title = explicit_title.unwrap_or_else(|| {
                    local_track
                        .as_ref()
                        .map(|t| t.title.clone())
                        .unwrap_or_default()
                });
                let resolved_dur = explicit_dur.or_else(|| {
                    local_track
                        .as_ref()
                        .filter(|t| t.duration > 0)
                        .map(|t| t.duration as f64 / 1000.0)
                });

                if resolved_title.is_empty() && !(needs_remote_track && resolved_track_id.is_some())
                {
                    self.emit_script_event_only(ScriptEvent::TrackEnrichment {
                        request_id: req_id,
                        enrichment: None,
                        error: Some(
                            "no track playing and no title/track_id supplied".to_string(),
                        ),
                    });
                    return Task::none();
                }

                crate::diagnostics::record_breadcrumb(format!(
                    "[{source}] library_fetch_metadata lyrics={include_lyrics}"
                ));
                let external_http = self.external_http.clone();
                let enrichment_cache = Arc::clone(&self.enrichment_cache);
                let search_cache = Arc::clone(&self.script_search_cache);
                Task::perform(
                    async move {
                        let _permit = script_net_semaphore().acquire_owned().await.ok();
                        let (artist_q, title_q, dur_q) = if needs_remote_track {
                            let id = resolved_track_id.unwrap_or(0);
                            let track = fetch_sc_track_by_id(id).await?;
                            let a = if resolved_artist.is_empty() {
                                track.artist_name().to_string()
                            } else {
                                resolved_artist
                            };
                            let t = track.title.clone();
                            let d = resolved_dur.or_else(|| {
                                (track.duration > 0).then_some(track.duration as f64 / 1000.0)
                            });
                            cache_script_search_tracks(&search_cache, vec![track]);
                            (a, t, d)
                        } else {
                            (resolved_artist, resolved_title, resolved_dur)
                        };
                        fetch_enrichment_cached(
                            &external_http,
                            &enrichment_cache,
                            &artist_q,
                            &title_q,
                            dur_q,
                            include_lyrics,
                            resolved_track_id,
                        )
                        .await
                    },
                    move |result| Message::ScriptEnrichmentFinished {
                        request_id: req_id,
                        result,
                    },
                )
            }
            ScriptCommand::SetEqEnabled { enabled } => {
                if self.settings.eq.enabled != enabled {
                    self.update(Message::ToggleEqEnabled)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::SetEqBands { bands_db } => {
                let sanitized = bands_db.map(|b| sanitize_f32(b).clamp(-12.0, 12.0));
                self.settings.eq.bands_db = sanitized;
                self.settings.eq.enabled = true;
                self.settings.eq.preset_name = "Custom".to_string();
                if let Some(engine) = &self.engine {
                    let _ = engine.set_eq(&self.settings.eq);
                }
                self.mark_settings_dirty();
                Task::none()
            }
            ScriptCommand::SetEqPreset { name } => {
                let needle = name.trim();
                let found = builtin_eq_presets()
                    .into_iter()
                    .chain(self.settings.custom_eq_presets.iter().cloned())
                    .find(|p| p.name.eq_ignore_ascii_case(needle));
                if let Some(preset) = found {
                    self.update(Message::ApplyEqPreset(preset))
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] set_eq_preset: unknown preset '{needle}'"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::SaveEqPreset { name, bands_db } => {
                let clean_name: String = name
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(48)
                    .collect();
                let clean_name = clean_name.trim().to_string();
                if clean_name.is_empty() {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] save_eq_preset: empty preset name"),
                    );
                    return Task::none();
                }
                if builtin_eq_presets()
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&clean_name))
                {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] save_eq_preset: cannot overwrite built-in '{clean_name}'"),
                    );
                    return Task::none();
                }
                let sanitized = bands_db.map(|b| sanitize_f32(b).clamp(-12.0, 12.0));
                if let Some(existing) = self
                    .settings
                    .custom_eq_presets
                    .iter_mut()
                    .find(|p| p.name.eq_ignore_ascii_case(&clean_name))
                {
                    existing.bands_db = sanitized;
                } else if self.settings.custom_eq_presets.len() >= MAX_CUSTOM_PRESETS {
                    crate::diagnostics::warn(
                        "scripts",
                        format!(
                            "[{source}] save_eq_preset: custom preset limit reached ({MAX_CUSTOM_PRESETS})"
                        ),
                    );
                    return Task::none();
                } else {
                    self.settings.custom_eq_presets.push(SavedEqPreset {
                        name: clean_name.clone(),
                        bands_db: sanitized,
                    });
                }
                self.persist_settings();
                Task::none()
            }
            ScriptCommand::SetCrossfade {
                enabled,
                duration_secs,
            } => {
                self.settings.crossfade_enabled = enabled;
                if let Some(dur) = duration_secs
                    && dur.is_finite()
                {
                    self.settings.crossfade_duration_secs = dur.clamp(1.0, 15.0);
                    self.script_fade_in_secs = None;
                    self.script_fade_out_secs = None;
                }
                self.persist_settings();
                Task::none()
            }
            ScriptCommand::SetCrossfadeAdvanced {
                enabled,
                duration_secs,
                curve,
                split_enabled,
                fade_in_secs,
                fade_out_secs,
            } => {
                if let Some(en) = enabled {
                    self.settings.crossfade_enabled = en;
                }
                if let Some(dur) = duration_secs
                    && dur.is_finite()
                {
                    self.settings.crossfade_duration_secs = dur.clamp(1.0, 15.0);
                    if fade_in_secs.is_none() && fade_out_secs.is_none() && split_enabled != Some(true)
                    {
                        self.script_fade_in_secs = None;
                        self.script_fade_out_secs = None;
                    }
                }
                if let Some(raw_curve) = curve {
                    if let Some(parsed) =
                        parse_crossfade_curve(&raw_curve, &self.settings.custom_crossfade_presets)
                    {
                        self.settings.crossfade_curve = parsed;
                    } else {
                        crate::diagnostics::warn(
                            "scripts",
                            format!("[{source}] set_crossfade_advanced: unknown curve '{raw_curve}'"),
                        );
                    }
                }
                if let Some(split) = split_enabled {
                    let h = handles_for_curve(&self.settings.crossfade_curve);
                    let currently_split = !h.linked;
                    if split != currently_split {
                        self.settings.crossfade_curve = CrossfadeCurve::CustomBezier {
                            linked: !split,
                            out_p1: h.out_p1,
                            out_p2: h.out_p2,
                            in_p1: h.in_p1,
                            in_p2: h.in_p2,
                        };
                    }
                    if !split {
                        self.script_fade_in_secs = None;
                        self.script_fade_out_secs = None;
                    }
                }
                let mut updated_split_dur = false;
                if let Some(fi) = fade_in_secs
                    && fi.is_finite()
                {
                    self.script_fade_in_secs = Some(fi.clamp(0.5, 15.0));
                    updated_split_dur = true;
                }
                if let Some(fo) = fade_out_secs
                    && fo.is_finite()
                {
                    self.script_fade_out_secs = Some(fo.clamp(0.5, 15.0));
                    updated_split_dur = true;
                }
                if duration_secs.is_none() && updated_split_dur {
                    let fi = self
                        .script_fade_in_secs
                        .unwrap_or(self.settings.crossfade_duration_secs);
                    let fo = self
                        .script_fade_out_secs
                        .unwrap_or(self.settings.crossfade_duration_secs);
                    self.settings.crossfade_duration_secs = fi.max(fo).clamp(1.0, 15.0);
                }
                self.persist_settings();
                Task::none()
            }
            ScriptCommand::SetAutoLevel { enabled } => {
                if self.settings.auto_level_enabled != enabled {
                    self.update(Message::ToggleAutoLevel)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::SetSleepTimer { minutes } => {
                let choice = match minutes {
                    None | Some(0) => SleepTimerChoice::Off,
                    Some(m) => SleepTimerChoice::Minutes((m as u64).min(24 * 60)),
                };
                self.update(Message::SetSleepTimer(choice))
            }
            ScriptCommand::SelectOutputDevice { name } => match name {
                None => self.update(Message::SelectOutputDevice(None)),
                Some(raw) => {
                    let needle = raw.trim();
                    let found = self
                        .output_devices
                        .iter()
                        .find(|d| d.eq_ignore_ascii_case(needle))
                        .cloned();
                    if let Some(canonical) = found {
                        self.update(Message::SelectOutputDevice(Some(canonical)))
                    } else {
                        crate::diagnostics::warn(
                            "scripts",
                            format!("[{source}] select_output_device: unknown device '{needle}'"),
                        );
                        Task::none()
                    }
                }
            },
            ScriptCommand::SetDjEnabled { enabled } => {
                if self.settings.true_dj_enabled != enabled {
                    self.update(Message::ToggleTrueDj)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::SetDjArchetype { archetype } => {
                if let Some(arch) = parse_dj_archetype(&archetype) {
                    self.update(Message::SelectDjArchetype(arch))
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] set_dj_archetype: unknown '{archetype}'"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::DjSpeak { text, voice } => {
                let clipped = clip_chars(text.trim(), 320);
                if clipped.is_empty() {
                    return Task::none();
                }
                if !matches!(self.dj_voice_status, DjVoiceStatus::Ready { .. }) {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] dj_speak ignored: voice sidecar not ready"),
                    );
                    return Task::none();
                }
                let voice_id = voice
                    .as_deref()
                    .and_then(parse_dj_voice_id)
                    .unwrap_or(self.settings.dj_voice_id);
                if let Some(id) = self.dj_voice_client.request_synthesis(&clipped, voice_id) {
                    self.dj_pending_subtitle = Some((
                        id,
                        clipped,
                        voice_id.id().to_string(),
                        self.current_track.as_ref().map(|t| t.id),
                    ));
                }
                Task::none()
            }
            ScriptCommand::DjExpandQueue => self.update(Message::DjExpandRelated),
            ScriptCommand::SetDjVoiceEnabled { enabled } => {
                if self.settings.dj_voice_enabled != enabled {
                    self.update(Message::ToggleDjVoiceEnabled)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::SetDjTalkFrequency { frequency } => {
                if let Some(freq) = parse_dj_talk_frequency(&frequency) {
                    self.update(Message::SelectDjTalkFrequency(freq))
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] set_dj_talk_frequency: unknown '{frequency}'"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::SetDjVoiceVolume { volume } => {
                if !volume.is_finite() {
                    return Task::none();
                }
                self.update(Message::DjVoiceVolumeChanged(volume.clamp(0.20, 1.40)))
            }
            ScriptCommand::SetTheme { theme } => {
                if let Some(mode) = parse_theme_mode(&theme) {
                    self.update(Message::SelectTheme(mode))
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] set_theme: unknown theme '{theme}'"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::SetCustomPalette {
                bg_base,
                bg_island,
                bg_surface,
                bg_elevated,
                text_primary,
                text_muted,
                accent,
            } => {
                let mut had_non_empty = false;
                let mut parse_opt = |field: &str, raw: Option<String>| -> Option<iced::Color> {
                    let s = raw?;
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    had_non_empty = true;
                    let parsed = theme::parse_hex_color(trimmed);
                    if parsed.is_none() {
                        crate::diagnostics::warn(
                            "scripts",
                            format!("[{source}] invalid hex color for {field}: '{trimmed}'"),
                        );
                    }
                    parsed
                };
                let bg_base = parse_opt("bg_base", bg_base);
                let bg_island = parse_opt("bg_island", bg_island);
                let bg_surface = parse_opt("bg_surface", bg_surface);
                let bg_elevated = parse_opt("bg_elevated", bg_elevated);
                let text_primary = parse_opt("text_primary", text_primary);
                let text_muted = parse_opt("text_muted", text_muted);
                let accent = parse_opt("accent", accent);
                let ov = theme::PaletteOverride {
                    bg_base,
                    bg_island,
                    bg_surface,
                    bg_elevated,
                    text_primary,
                    text_muted,
                    accent,
                };
                if ov != theme::PaletteOverride::default() {
                    theme::set_palette_override(Some(ov));
                    self.script_palette_owner = Some(source.to_string());
                } else if !had_non_empty {
                    theme::set_palette_override(None);
                    self.script_palette_owner = None;
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] set_custom_palette had only invalid colors; keeping active override"),
                    );
                }
                Task::none()
            }
            ScriptCommand::ResetPalette => {
                theme::set_palette_override(None);
                self.script_palette_owner = None;
                Task::none()
            }
            ScriptCommand::ShowToast { message } => {
                let clipped = clip_chars(message.trim(), 120);
                if !clipped.is_empty() {
                    self.show_toast(clipped);
                }
                Task::none()
            }
            ScriptCommand::SetStatusBadge { text } => {
                if source == "companion-api" {
                    self.script_status_badge = text
                        .map(|t| clip_chars(t.trim(), 40))
                        .filter(|t| !t.is_empty());
                } else {
                    self.sync_script_ui_snapshot();
                }
                Task::none()
            }
            ScriptCommand::CopyToClipboard { text } => {
                let clipped = truncate_utf8_bytes(&text, MAX_SCRIPT_CLIPBOARD_BYTES);
                iced::clipboard::write(clipped)
            }
            ScriptCommand::Navigate { target } => {
                if let Some(nav) = parse_nav_target(&target) {
                    self.update(Message::SelectNav(nav))
                } else {
                    crate::diagnostics::warn(
                        "scripts",
                        format!("[{source}] navigate: unknown target '{target}'"),
                    );
                    Task::none()
                }
            }
            ScriptCommand::ToggleMiniPlayer => self.update(Message::ToggleMiniPlayer),
            ScriptCommand::SetMiniPlayer { open } => {
                if open && self.mini_window.is_none() {
                    self.update(Message::ToggleMiniPlayer)
                } else if !open && self.mini_window.is_some() {
                    self.update(Message::CloseMiniWindow)
                } else {
                    Task::none()
                }
            }
            ScriptCommand::ToggleQueuePanel => self.update(Message::ToggleQueuePanel),
            ScriptCommand::SetQueuePanel { open } => {
                if self.show_queue != open {
                    self.update(Message::ToggleQueuePanel)
                } else {
                    Task::none()
                }
            }
        }
    }

    fn handle_tick_inner(&mut self) -> Task<Message> {
        if self.is_playing() && self.main_window.is_some() {
            self.eq_anim_tick = self.eq_anim_tick.wrapping_add(1);
        }
        if let Some((_, deadline)) = self.toast
            && Instant::now() >= deadline
        {
            self.toast = None;
            self.toast_anim.set_target(0.0);
        }
        if self
            .settings_dirty_at
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(400))
        {
            self.flush_dirty_settings();
        }
        if self.last_db_checkpoint.elapsed() >= DB_CHECKPOINT_INTERVAL {
            self.last_db_checkpoint = Instant::now();
            if let Some(st) = &self.storage {
                let st_clone = Arc::clone(st);
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(guard) = st_clone.lock() {
                        let _ = guard.db.checkpoint();
                    }
                });
            }
        }

        let mut dj_tasks: Vec<Task<Message>> = Vec::new();
        if self.dj_discovery_needs_prefetch {
            self.dj_discovery_needs_prefetch = false;
            dj_tasks.push(self.maybe_prefetch_dj_discovery());
        }
        while let Some(genre) = self.dj_genres_needing_prefetch.pop_front() {
            dj_tasks.push(self.maybe_prefetch_dj_genre_discovery(&genre));
        }
        let mut dj_prefetch_task = if dj_tasks.is_empty() {
            None
        } else {
            Some(Task::batch(dj_tasks))
        };
        if let Some(err_msg) = self.dj_voice_client.take_utterance_error() {
            self.status_line = format!("AI DJ Voice: {err_msg}");
        }
        let (voice_status_ev, voice_clip) = self.dj_voice_client.poll();
        if let Some(new_status) = voice_status_ev {
            let became_ready = matches!(new_status, DjVoiceStatus::Ready { .. })
                && !matches!(self.dj_voice_status, DjVoiceStatus::Ready { .. });
            self.dj_voice_status = new_status;
            if became_ready {
                if self.dj_pending_preview {
                    self.dj_pending_preview = false;
                    self.dj_pending_cold_open = false;
                    self.dj_pending_chapter_announce = None;
                    let cur = self.current_track.clone();
                    self.trigger_dj_announcement(DjAnnounceReason::VoicePreview, cur.as_ref());
                } else if let Some((chapter, is_skip)) = self.dj_pending_chapter_announce.take() {
                    self.dj_pending_cold_open = false;
                    let cur = self.current_track.clone();
                    self.trigger_dj_chapter_announcement(&chapter, is_skip, cur.as_ref());
                } else if self.dj_pending_cold_open {
                    self.dj_pending_cold_open = false;
                    let cur = self.current_track.clone();
                    let reason = if self.is_playing() && cur.is_some() {
                        DjAnnounceReason::ColdOpen
                    } else {
                        DjAnnounceReason::VoicePreview
                    };
                    self.trigger_dj_announcement(reason, cur.as_ref());
                }
            }
        }
        if let Some(clip) = voice_clip {
            if matches!(self.dj_voice_status, DjVoiceStatus::Downloading { .. }) {
                self.dj_voice_status = DjVoiceStatus::Ready {
                    detail: format!("{} ready on device", self.settings.dj_voice_model.subtitle()),
                };
            }
            if let Some((pid, subtitle, voice, track_id)) = self.dj_pending_subtitle.take() {
                if pid == clip.id {
                    self.dj_last_spoken_line = Some(subtitle.clone());
                    if self.settings.scripts_enabled || self.companion_server.is_some() {
                        self.emit_script_event_only(ScriptEvent::DjSpoke {
                            text: subtitle,
                            voice,
                            track_id,
                        });
                    }
                } else {
                    self.dj_pending_subtitle = Some((pid, subtitle, voice, track_id));
                }
            }
            if let Some(engine) = self.engine.as_mut() {
                let _ = engine.play_voice_overlay(
                    &clip.mono_f32,
                    clip.sample_rate,
                    self.settings.dj_voice_volume,
                );
            }
        }
        if self.is_playing() && self.current_track.is_some() {
            let now = Instant::now();
            if let Some(prev) = self.track_listen_last_sample {
                self.track_listen_accum_secs += now.duration_since(prev).as_secs_f64().min(2.0);
            }
            self.track_listen_last_sample = Some(now);
        } else {
            self.track_listen_last_sample = None;
        }
        let mut swap_rejected = false;
        if let Some(engine) = self.engine.as_mut() {
            engine.reap_retired_consumers();
            let tel = engine.telemetry();
            if is_swap_rejected(self.swap_baseline_rejected, tel.standby_rejected) {
                swap_rejected = true;
            } else {
                let xfades_done = self
                    .swap_baseline_xfades
                    .is_some_and(|b| tel.crossfades_completed > b);
                let preempt_done = self
                    .swap_baseline_preempts
                    .is_some_and(|b| tel.preempt_swaps > b);
                if xfades_done || preempt_done {
                    self.clear_swap_baselines();
                    self.engine_pos_at_seek = 0.0;
                }
            }
        }
        if swap_rejected {
            crate::diagnostics::warn(
                "audio",
                "standby swap rejected by mixer — invalidating standby and recovering",
            );
            self.clear_swap_baselines();
            self.invalidate_standby();
            if self.expected_playing
                && let Some(track) = self.current_track.clone()
            {
                self.last_ended_playback_gen = Some(self.playback_generation);
                return self.start_playing_track(track);
            }
        }
        let drm_poll = self.drm_deck.poll();
        if let Some((err_gen, ref err_msg)) = drm_poll.error
            && self.active_backend == ActiveBackend::Native
        {
            let safe_err = crate::diagnostics::redact_secrets(err_msg);
            if err_gen == 0 || self.drm_standby_gen == Some(err_gen) {
                crate::diagnostics::warn(
                    "drm",
                    format!("standby/idle DRM error (gen={err_gen}): {safe_err}"),
                );
                self.fail_drm_standby();
            }
            if self.drm_fade_out_deadline.is_some()
                && (err_gen == 0 || self.drm_fade_out_gen == Some(err_gen))
            {
                crate::diagnostics::warn(
                    "drm",
                    format!("fade-out DRM error (gen={err_gen}): {safe_err}"),
                );
                self.stop_drm_deck_per_policy();
            }
        }
        let voice_playing = self
            .engine
            .as_ref()
            .is_some_and(|e| e.telemetry().voice_playing);
        let drm_should_duck = self.active_backend == ActiveBackend::DrmWebView
            || self.drm_fade_out_deadline.is_some();
        if drm_should_duck && self.drm_deck.is_running() {
            if voice_playing && !self.dj_drm_ducked {
                self.dj_drm_ducked = true;
                self.drm_deck.set_volume(self.effective_drm_volume_gain());
            } else if !voice_playing && self.dj_drm_ducked {
                self.dj_drm_ducked = false;
                self.drm_deck.set_volume(self.effective_drm_volume_gain());
            }
        } else if !voice_playing && self.dj_drm_ducked {
            self.dj_drm_ducked = false;
            if self.drm_deck.is_running() {
                self.drm_deck.set_volume(self.effective_drm_volume_gain());
            }
        }
        if let Some((cued_gen, cued_dur)) = drm_poll.cued
            && self.drm_standby_gen == Some(cued_gen)
        {
            self.drm_standby_cued = true;
            self.drm_standby_duration = cued_dur;
            self.status_line = "DRM track cued in background".to_string();
        }
        if let Some(deadline) = self.drm_fade_out_deadline
            && (Instant::now() >= deadline || drm_poll.fade_out_done_gen == self.drm_fade_out_gen)
        {
            self.drm_fade_out_deadline = None;
            self.drm_fade_out_gen = None;
            if self.active_backend == ActiveBackend::Native && self.drm_standby_track_id.is_none() {
                self.stop_drm_deck_per_policy();
            }
        }

        if self.active_backend == ActiveBackend::DrmWebView {
            self.drm_telemetry = drm_poll.telemetry;
            if let Some(deadline) = self.sleep_deadline
                && Instant::now() >= deadline
            {
                self.expire_sleep_timer(true);
                return Task::none();
            }

            let pos_secs = self.drm_telemetry.position_secs.max(0.0);
            if pos_secs > self.drm_last_progress_pos + 0.05 {
                self.drm_last_progress_pos = pos_secs;
                self.drm_last_progress_at = Some(Instant::now());
            }
            if self.drm_telemetry.playing && pos_secs > 0.1 {
                self.drm_load_started_at = None;
            }
            if should_mark_playback_progressed(self.drm_telemetry.playing, pos_secs)
                && !self.active_playback_progressed
            {
                self.active_playback_progressed = true;
                self.consecutive_playback_errors = 0;
            }
            self.push_platform_now_playing(false);

            if self.drm_telemetry.playing {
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

            let sync_task = {
                let live_sync = if self.settings.live_sync_enabled
                    && self.live_sync_pending == 0
                    && self.me.is_some()
                    && self.last_live_sync.elapsed() >= Duration::from_secs(LIVE_SYNC_INTERVAL_SECS)
                {
                    self.trigger_live_sync(false)
                } else {
                    Task::none()
                };
                match dj_prefetch_task.take() {
                    Some(pf) => Task::batch([live_sync, pf]),
                    None => live_sync,
                }
            };

            if let Some((err_gen, err_msg)) = drm_poll.error
                && (err_gen == 0 || err_gen == self.playback_generation)
            {
                let safe_err = crate::diagnostics::redact_secrets(&err_msg);
                crate::diagnostics::error("drm", format!("gen={err_gen}: {safe_err}"));
                if let Some(track) = self.current_track.clone() {
                    return Task::batch([
                        sync_task,
                        self.handle_track_playback_failure(
                            track.clone(),
                            PlaybackNotice::StreamError {
                                track,
                                message: safe_err,
                            },
                            true,
                        ),
                    ]);
                }
                self.status_line = format!("DRM playback error: {safe_err}");
                self.stop_drm_deck_per_policy();
                self.push_platform_now_playing(true);
                return sync_task;
            }

            if !self.drm_user_paused {
                if self
                    .drm_load_started_at
                    .is_some_and(|t| t.elapsed() >= DRM_STARTUP_WATCHDOG)
                {
                    self.drm_load_started_at = None;
                    if let Some(track) = self.current_track.clone() {
                        return Task::batch([
                            sync_task,
                            self.handle_track_playback_failure(
                                track.clone(),
                                PlaybackNotice::StreamError {
                                    track,
                                    message: "DRM track failed to start within 20 s".to_string(),
                                },
                                true,
                            ),
                        ]);
                    }
                }
                if self.drm_load_started_at.is_none()
                    && self
                        .drm_last_progress_at
                        .is_some_and(|t| t.elapsed() >= DRM_STALL_WATCHDOG)
                {
                    self.drm_last_progress_at = None;
                    if let Some(track) = self.current_track.clone() {
                        return Task::batch([
                            sync_task,
                            self.handle_track_playback_failure(
                                track.clone(),
                                PlaybackNotice::StreamError {
                                    track,
                                    message: "DRM playback stalled for 15 s".to_string(),
                                },
                                true,
                            ),
                        ]);
                    }
                }
            }

            let dur_secs = self.active_duration_secs();
            let track_ended = drm_poll.ended_gen == Some(self.playback_generation)
                || (self.sleep_timer_choice == SleepTimerChoice::EndOfTrack
                    && dur_secs > 0.0
                    && dur_secs - pos_secs <= 0.25);

            if track_ended {
                self.emit_track_ended_if_needed(true, false);
                if self.sleep_timer_choice == SleepTimerChoice::EndOfTrack {
                    self.sleep_timer_choice = SleepTimerChoice::Off;
                    self.sleep_deadline = None;
                    self.expected_playing = false;
                    self.drm_load_started_at = None;
                    self.drm_last_progress_at = None;
                    self.drm_user_paused = true;
                    self.drm_deck.pause();
                    self.drm_telemetry.playing = false;
                    self.status_line = "Sleep timer ended after track".to_string();
                    self.push_platform_now_playing(true);
                    return sync_task;
                }
                let policy = self.effective_shuffle_drm_policy();
                if let Some(next) = self.advance_queue_next(policy) {
                    self.persist_queue();
                    self.maybe_announce_natural_transition(&next);
                    if self.standby_track_id == Some(next.id)
                        && !is_drm_only_track(&next)
                        && self
                            .engine
                            .as_ref()
                            .is_some_and(|e| e.has_standby_decoder())
                    {
                        self.drm_deck.pause();
                        self.drm_telemetry.playing = false;
                        self.stop_drm_deck_per_policy();
                        let preempt_ok = if let Some(engine) = self.engine.as_mut() {
                            let tel = engine.telemetry();
                            let baseline_preempts = tel.preempt_swaps;
                            let baseline_rejected = tel.standby_rejected;
                            if engine
                                .preempt_to_standby_with_fade_in(0.05, CrossfadeCurve::Smooth)
                                .is_ok()
                            {
                                self.swap_baseline_preempts = Some(baseline_preempts);
                                self.swap_baseline_xfades = None;
                                self.swap_baseline_rejected = Some(baseline_rejected);
                                self.swap_started_at = Some(Instant::now());
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if preempt_ok {
                            return Task::batch([
                                sync_task,
                                self.on_track_became_active(next, 0.0),
                            ]);
                        }
                    }
                    return Task::batch([sync_task, self.start_playing_track(next)]);
                }
                self.expected_playing = false;
                self.stop_drm_deck_per_policy();
                self.status_line = "End of queue".to_string();
                self.push_platform_now_playing(true);
                return sync_task;
            }

            // DRM -> Native overlapping crossfade when a native standby track is preloaded!
            let policy = self.effective_shuffle_drm_policy();
            let remaining = if dur_secs > 0.0 {
                dur_secs - pos_secs
            } else {
                f64::MAX
            };
            let peeked_next = self.queue.peek_next_playable(policy).cloned();
            let has_standby_decoder = self
                .engine
                .as_ref()
                .is_some_and(|e| e.has_standby_decoder());
            let next_native_matches = has_standby_decoder
                && peeked_next
                    .as_ref()
                    .is_some_and(|n| !is_drm_only_track(n) && self.standby_track_id == Some(n.id));
            let eff_xfade = compute_effective_crossfade_secs(
                self.settings.crossfade_duration_secs,
                remaining,
                dur_secs,
            );
            if self.settings.crossfade_enabled
                && self.sleep_timer_choice != SleepTimerChoice::EndOfTrack
                && self.drm_telemetry.playing
                && dur_secs > 0.0
                && remaining <= self.settings.crossfade_duration_secs as f64
                && remaining > 0.25
                && next_native_matches
                && self.crossfade_triggered_for_gen != Some(self.playback_generation)
                && let Some(eff_dur) = eff_xfade
            {
                let out_gen = self.playback_generation;
                let expected_id = self.standby_track_id;
                self.crossfade_triggered_for_gen = Some(out_gen);
                let Some(next) = self.advance_queue_next(policy) else {
                    return sync_task;
                };
                self.emit_track_ended_if_needed(true, false);
                self.persist_queue();
                self.maybe_announce_natural_transition(&next);
                let curve = self.settings.crossfade_curve.clone();
                let swapped = expected_id == Some(next.id)
                    && self
                        .engine
                        .as_ref()
                        .is_some_and(|e| e.has_standby_decoder())
                    && if let Some(engine) = self.engine.as_mut() {
                        let tel = engine.telemetry();
                        let baseline_preempts = tel.preempt_swaps;
                        let baseline_rejected = tel.standby_rejected;
                        if engine
                            .preempt_to_standby_with_fade_in(eff_dur, curve.clone())
                            .is_ok()
                        {
                            self.swap_baseline_preempts = Some(baseline_preempts);
                            self.swap_baseline_xfades = None;
                            self.swap_baseline_rejected = Some(baseline_rejected);
                            self.swap_started_at = Some(Instant::now());
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                if swapped {
                    if let Err(err) = self.drm_deck.fade_out(out_gen, eff_dur, &curve) {
                        crate::diagnostics::warn(
                            "drm",
                            format!(
                                "fade_out failed (gen={out_gen}): {}",
                                crate::diagnostics::redact_secrets(&err)
                            ),
                        );
                        self.stop_drm_deck_per_policy();
                    } else {
                        self.drm_fade_out_gen = Some(out_gen);
                        self.drm_fade_out_deadline =
                            Some(Instant::now() + Duration::from_secs_f32(eff_dur + 0.4));
                        self.active_backend = ActiveBackend::Native;
                        self.drm_telemetry.playing = false;
                    }
                    return Task::batch([sync_task, self.on_track_became_active(next, 0.0)]);
                }
                return Task::batch([sync_task, self.start_playing_track(next)]);
            }

            let preload_window =
                native_preload_window_secs(self.settings.crossfade_duration_secs, 1.0);
            let needs_native_standby = peeked_next
                .as_ref()
                .is_some_and(|n| !is_drm_only_track(n) && self.standby_track_id != Some(n.id));
            if self.drm_telemetry.playing
                && dur_secs > 0.0
                && remaining <= preload_window
                && needs_native_standby
                && !self.standby_loading
            {
                return Task::batch([sync_task, self.maybe_preload_standby()]);
            }

            return sync_task;
        }

        let Some((tel, al_reports, decoder_failed)) = self.engine.as_mut().map(|engine| {
            engine.reap_retired_consumers();
            (
                engine.telemetry(),
                engine.drain_auto_level_reports(),
                engine.active_decoder_failed(),
            )
        }) else {
            return Task::none();
        };

        if let Some(baseline) = self.pending_load_baseline
            && tel.load_seq > baseline
        {
            self.pending_load_baseline = None;
            self.active_load_started_at = None;
            if let Some((reload_gen, target_secs, should_play)) =
                self.pending_reload_seek_secs.take()
                && reload_gen == self.playback_generation
                && let Some(engine) = &self.engine
            {
                if target_secs > 0.05 {
                    match engine.try_seek(target_secs) {
                        Ok(true) => {
                            self.seek_base_secs = target_secs;
                            self.engine_pos_at_seek = engine.telemetry().active_position_secs;
                            self.last_persisted_secs = target_secs as u64;
                        }
                        Ok(false) => {}
                        Err(err) => {
                            crate::diagnostics::warn(
                                "audio",
                                format!(
                                    "hot-swap re-seek failed: {}",
                                    crate::diagnostics::redact_secrets(&err.to_string())
                                ),
                            );
                        }
                    }
                }
                if !should_play {
                    let _ = engine.pause();
                    self.expected_playing = false;
                }
            }
        }

        if tel.stream_errors > self.last_logged_stream_errors {
            let delta = tel.stream_errors - self.last_logged_stream_errors;
            self.last_logged_stream_errors = tel.stream_errors;
            crate::diagnostics::warn(
                "audio",
                format!(
                    "stream errors +{delta} (total={})",
                    tel.stream_errors
                ),
            );
        }
        if tel.underruns > self.last_logged_underruns {
            let delta = tel.underruns - self.last_logged_underruns;
            self.last_logged_underruns = tel.underruns;
            if delta >= 3 || self.last_logged_underruns <= 5 {
                crate::diagnostics::warn(
                    "audio",
                    format!(
                        "audio buffer underruns +{delta} (total={})",
                        tel.underruns
                    ),
                );
            }
        }

        if !al_reports.is_empty()
            && let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            for report in al_reports {
                let _ = st.db.save_auto_level_checked(&report.stats, report.is_complete);
                if self
                    .current_track
                    .as_ref()
                    .is_some_and(|t| t.id == report.stats.track_id)
                {
                    self.current_auto_level = Some(report.stats);
                }
            }
        }

        // Sleep timer (wall-clock deadline check)
        if let Some(deadline) = self.sleep_deadline
            && Instant::now() >= deadline
        {
            self.expire_sleep_timer(false);
            return Task::none();
        }

        let load_pending =
            is_native_load_pending(self.active_stream_loading_gen, self.pending_load_baseline);
        let pos_secs = self.current_position_secs(tel.active_position_secs);
        if tel.sample_rate > 0 {
            if let Some(prev_rate) = self.last_audio_sample_rate
                && prev_rate != tel.sample_rate
            {
                if self.active_backend == ActiveBackend::Native
                    && !load_pending
                    && self.playback_notice.is_none()
                    && let Some(track) = self.current_track.clone()
                    && self.engine_loaded_track_id == Some(track.id)
                {
                    self.last_audio_sample_rate = Some(tel.sample_rate);
                    crate::diagnostics::warn(
                        "audio",
                        format!(
                            "audio sample rate changed ({prev_rate}Hz -> {}Hz); invalidating standby and reloading active track",
                            tel.sample_rate
                        ),
                    );
                    self.invalidate_standby();
                    let resume_pos = pos_secs.max(0.0);
                    let was_playing = self.expected_playing;
                    self.last_ended_playback_gen = Some(self.playback_generation);
                    let reload_task = self.start_playing_track(track);
                    self.pending_reload_seek_secs =
                        Some((self.playback_generation, resume_pos, was_playing));
                    if !was_playing {
                        self.expected_playing = false;
                    }
                    return reload_task;
                } else if !load_pending
                    && (self.active_backend != ActiveBackend::Native
                        || self.current_track.is_none()
                        || self.playback_notice.is_some()
                        || self
                            .current_track
                            .as_ref()
                            .is_some_and(|t| self.engine_loaded_track_id != Some(t.id)))
                {
                    self.last_audio_sample_rate = Some(tel.sample_rate);
                    self.invalidate_standby();
                }
            } else if self.last_audio_sample_rate.is_none() {
                self.last_audio_sample_rate = Some(tel.sample_rate);
            }
        }
        self.push_platform_now_playing(false);

        if !load_pending && tel.playing {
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
        let sync_task = {
            let live_sync = if self.settings.live_sync_enabled
                && self.live_sync_pending == 0
                && self.me.is_some()
                && self.last_live_sync.elapsed() >= Duration::from_secs(LIVE_SYNC_INTERVAL_SECS)
            {
                self.trigger_live_sync(false)
            } else {
                Task::none()
            };
            match dj_prefetch_task.take() {
                Some(pf) => Task::batch([live_sync, pf]),
                None => live_sync,
            }
        };

        if load_pending {
            if self
                .active_load_started_at
                .is_some_and(|t| t.elapsed() >= ACTIVE_LOAD_WATCHDOG)
            {
                self.active_stream_loading_gen = None;
                self.pending_load_baseline = None;
                self.active_load_started_at = None;
                if let Some(track) = self.current_track.clone() {
                    return Task::batch([
                        sync_task,
                        self.handle_track_playback_failure(
                            track.clone(),
                            PlaybackNotice::StreamError {
                                track,
                                message: "Timed out loading audio stream".to_string(),
                            },
                            true,
                        ),
                    ]);
                }
            }
            return sync_task;
        }

        if is_swap_watchdog_tripped(
            self.expected_playing,
            self.swap_baseline_xfades,
            self.swap_baseline_preempts,
            tel.crossfade_active,
            self.swap_started_at.map(|t| t.elapsed()),
            self.settings.crossfade_duration_secs,
        ) {
            crate::diagnostics::warn(
                "audio",
                "swap/crossfade watchdog triggered — reloading current track",
            );
            self.clear_swap_baselines();
            self.invalidate_standby();
            if let Some(track) = self.current_track.clone() {
                self.last_ended_playback_gen = Some(self.playback_generation);
                return Task::batch([sync_task, self.start_playing_track(track)]);
            }
            return sync_task;
        }

        if !tel.playing || tel.crossfade_active {
            return sync_task;
        }
        let Some(track) = self.current_track.clone() else {
            return sync_task;
        };

        if let Some(reason) = decoder_failed {
            let safe_reason = crate::diagnostics::redact_secrets(&reason);
            invalidate_playback_stream_cache(
                Arc::clone(&self.playback_api_client),
                self.rt_handle.as_ref(),
                track.id,
            );
            self.invalidate_standby();
            let al_stats = self.load_auto_level_for(track.id);
            while !self.active_fallback_streams.is_empty() {
                let candidate = self.active_fallback_streams.remove(0);
                if let Some(engine) = self.engine.as_mut() {
                    let load_baseline = engine.telemetry().load_seq;
                    match engine.load_active(
                        track.id,
                        AudioSource::Resolved(candidate),
                        al_stats.as_ref(),
                    ) {
                        Ok(()) => {
                            crate::diagnostics::warn(
                                "audio",
                                format!(
                                    "active decoder failed (track_id={}): {safe_reason}; retrying fallback stream",
                                    track.id
                                ),
                            );
                            self.pending_load_baseline = Some(load_baseline);
                            self.active_load_started_at = Some(Instant::now());
                            self.seek_base_secs = 0.0;
                            self.engine_pos_at_seek = 0.0;
                            return sync_task;
                        }
                        Err(err) => {
                            crate::diagnostics::warn(
                                "audio",
                                format!(
                                    "fallback load_active failed (track_id={}): {}",
                                    track.id,
                                    crate::diagnostics::redact_secrets(&err.to_string())
                                ),
                            );
                        }
                    }
                }
            }
            return Task::batch([
                sync_task,
                self.handle_track_playback_failure(
                    track.clone(),
                    PlaybackNotice::StreamError {
                        track,
                        message: safe_reason,
                    },
                    true,
                ),
            ]);
        }

        if should_mark_playback_progressed(tel.playing, pos_secs)
            && !self.active_playback_progressed
        {
            self.active_playback_progressed = true;
            self.consecutive_playback_errors = 0;
        }

        let dur_secs = track.duration as f64 / 1000.0;
        let has_dur = dur_secs > 0.0;
        let remaining = if has_dur {
            dur_secs - pos_secs
        } else {
            f64::MAX
        };
        let speed = self.settings.playback_speed.clamp(0.5, 1.75) as f64;
        let remaining_wall = if has_dur {
            remaining / speed
        } else {
            f64::MAX
        };
        let decoder_eof_drained = !load_pending
            && !self.is_swap_in_flight()
            && tel.active_deck_drained
            && self
                .engine
                .as_ref()
                .is_some_and(|e| e.active_decoder_eof());

        if should_trigger_sleep_eot(
            self.sleep_timer_choice,
            remaining,
            dur_secs,
            decoder_eof_drained,
        ) {
            self.emit_track_ended_if_needed(true, false);
            self.sleep_timer_choice = SleepTimerChoice::Off;
            self.sleep_deadline = None;
            self.expected_playing = false;
            if let Some(engine) = &self.engine {
                let _ = engine.pause();
            }
            self.status_line = "Sleep timer ended after track".to_string();
            self.push_platform_now_playing(true);
            return sync_task;
        }

        let policy = self.effective_shuffle_drm_policy();
        let peeked_next = self.queue.peek_next_playable(policy).cloned();
        let has_standby_decoder = self
            .engine
            .as_ref()
            .is_some_and(|e| e.has_standby_decoder());
        let next_matches_standby = has_standby_decoder
            && peeked_next
                .as_ref()
                .is_some_and(|n| self.standby_track_id == Some(n.id));
        let next_is_cued_drm = self.settings.drm_webview_playback_enabled
            && peeked_next.as_ref().is_some_and(|n| {
                is_drm_only_track(n)
                    && self.drm_standby_cued
                    && self.drm_standby_track_id == Some(n.id)
                    && self.drm_deck.is_running()
            });
        let preload_window = native_preload_window_secs(
            self.settings.crossfade_duration_secs,
            self.settings.playback_speed,
        );

        // JIT cue upcoming DRM track before crossfade starts (~0 ms overlap gap when transition fires!).
        if self.settings.drm_webview_playback_enabled
            && self.sleep_timer_choice != SleepTimerChoice::EndOfTrack
            && has_dur
            && remaining <= preload_window
            && remaining_wall > 1.0
            && self.drm_fade_out_deadline.is_none()
            && let Some(next) = peeked_next.as_ref()
            && is_drm_only_track(next)
            && self.drm_standby_track_id != Some(next.id)
            && self.drm_cue_failed_for != Some((self.playback_generation, next.id))
        {
            let cue_gen = self.alloc_generation();
            let url = drm_widget_url(next);
            let expected_dur = (next.duration > 0).then_some(next.duration);
            match self
                .drm_deck
                .cue_track_with_duration(&url, cue_gen, expected_dur)
            {
                Ok(()) => {
                    self.drm_standby_track_id = Some(next.id);
                    self.drm_standby_gen = Some(cue_gen);
                    self.drm_standby_cued = false;
                    self.drm_standby_duration = next.duration as f64 / 1000.0;
                    self.drm_cue_failed_for = None;
                }
                Err(err) => {
                    crate::diagnostics::warn(
                        "drm",
                        format!(
                            "cue_track failed (track_id={}): {}",
                            next.id,
                            crate::diagnostics::redact_secrets(&err)
                        ),
                    );
                    self.drm_cue_failed_for = Some((self.playback_generation, next.id));
                }
            }
        }

        let eff_xfade = varispeed_crossfade_check(
            self.settings.crossfade_duration_secs,
            remaining,
            dur_secs,
            self.settings.playback_speed,
        );
        if self.settings.crossfade_enabled
            && self.sleep_timer_choice != SleepTimerChoice::EndOfTrack
            && has_dur
            && next_matches_standby
            && self.crossfade_triggered_for_gen != Some(self.playback_generation)
            && let Some(eff_dur) = eff_xfade
        {
            let expected_id = self.standby_track_id;
            self.crossfade_triggered_for_gen = Some(self.playback_generation);
            let prev_round = self.queue.round();
            let Some(next) = self.queue.advance_next(policy).cloned() else {
                return sync_task;
            };
            if self.queue.round() != prev_round {
                self.cancel_queue_drag();
            }
            self.emit_track_ended_if_needed(true, false);
            self.persist_queue();
            self.maybe_announce_natural_transition(&next);
            if expected_id == Some(next.id)
                && self
                    .engine
                    .as_ref()
                    .is_some_and(|e| e.has_standby_decoder())
            {
                let curve = self.settings.crossfade_curve.clone();
                if let Some(engine) = self.engine.as_mut() {
                    let tel = engine.telemetry();
                    let baseline_xfades = tel.crossfades_completed;
                    let baseline_rejected = tel.standby_rejected;
                    if engine.start_crossfade(eff_dur, curve).is_ok() {
                        self.swap_baseline_xfades = Some(baseline_xfades);
                        self.swap_baseline_preempts = None;
                        self.swap_baseline_rejected = Some(baseline_rejected);
                        self.swap_started_at = Some(Instant::now());
                        return Task::batch([sync_task, self.on_track_became_active(next, 0.0)]);
                    }
                }
            }
            return Task::batch([sync_task, self.start_playing_track(next)]);
        } else if self.settings.crossfade_enabled
            && self.sleep_timer_choice != SleepTimerChoice::EndOfTrack
            && has_dur
            && next_is_cued_drm
            && self.crossfade_triggered_for_gen != Some(self.playback_generation)
            && let Some(eff_dur) = eff_xfade
        {
            // Native -> DRM true overlapping crossfade!
            let expected_id = self.drm_standby_track_id;
            let expected_cue_gen = self.drm_standby_gen;
            self.crossfade_triggered_for_gen = Some(self.playback_generation);
            let prev_round = self.queue.round();
            let Some(next) = self.queue.advance_next(policy).cloned() else {
                return sync_task;
            };
            if self.queue.round() != prev_round {
                self.cancel_queue_drag();
            }
            self.emit_track_ended_if_needed(true, false);
            self.persist_queue();
            self.maybe_announce_natural_transition(&next);
            if expected_id == Some(next.id)
                && self.drm_standby_cued
                && self.drm_deck.is_running()
                && let Some(cue_gen) = expected_cue_gen
            {
                let curve = self.settings.crossfade_curve.clone();
                if let Some(engine) = self.engine.as_mut()
                    && let Err(err) = engine.start_fade_out(eff_dur, curve.clone())
                {
                    crate::diagnostics::warn(
                        "audio",
                        format!(
                            "start_fade_out failed: {}",
                            crate::diagnostics::redact_secrets(&err.to_string())
                        ),
                    );
                    let _ = engine.pause();
                }
                return Task::batch([
                    sync_task,
                    self.promote_cued_drm_track(next, cue_gen, eff_dur, &curve),
                ]);
            }
            return Task::batch([sync_task, self.start_playing_track(next)]);
        } else if should_trigger_native_eof(remaining, dur_secs, decoder_eof_drained) {
            self.emit_track_ended_if_needed(true, false);
            let prev_round = self.queue.round();
            if let Some(next) = self.queue.advance_next(policy).cloned() {
                if self.queue.round() != prev_round {
                    self.cancel_queue_drag();
                }
                if !has_dur || remaining > 0.05 {
                    crate::diagnostics::record_breadcrumb(format!(
                        "eof-advance (track_id={})",
                        track.id
                    ));
                }
                self.persist_queue();
                self.maybe_announce_natural_transition(&next);
                if self.standby_track_id == Some(next.id)
                    && has_standby_decoder
                    && !is_drm_only_track(&next)
                {
                    let preempt_ok = if let Some(engine) = self.engine.as_mut() {
                        let tel = engine.telemetry();
                        let baseline_preempts = tel.preempt_swaps;
                        let baseline_rejected = tel.standby_rejected;
                        if engine.preempt_to_standby().is_ok() {
                            self.swap_baseline_preempts = Some(baseline_preempts);
                            self.swap_baseline_xfades = None;
                            self.swap_baseline_rejected = Some(baseline_rejected);
                            self.swap_started_at = Some(Instant::now());
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if preempt_ok {
                        return Task::batch([sync_task, self.on_track_became_active(next, 0.0)]);
                    }
                }
                return Task::batch([sync_task, self.start_playing_track(next)]);
            }
            self.expected_playing = false;
            if let Some(engine) = &self.engine {
                let _ = engine.pause();
            }
            self.invalidate_standby();
            self.status_line = "End of queue".to_string();
            self.push_platform_now_playing(true);
            return sync_task;
        }

        let needs_native_standby = peeked_next
            .as_ref()
            .is_some_and(|n| !is_drm_only_track(n) && self.standby_track_id != Some(n.id));
        if has_dur
            && remaining <= preload_window
            && needs_native_standby
            && !self.standby_loading
            && !self.is_swap_in_flight()
        {
            return Task::batch([sync_task, self.maybe_preload_standby()]);
        }
        sync_task
    }

    fn load_auto_level_for(&self, track_id: u64) -> Option<AutoLevelStats> {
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
            self.stats_top_tracks = st
                .db
                .top_played_tracks_with_meta(MAX_SCRIPT_SNAPSHOT_TOP_TRACKS)
                .unwrap_or_default();
        }
    }

    fn refresh_dj_play_stats(&mut self) {
        self.dj_play_stats_cache.clear();
        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
            && let Ok(rows) = st.db.top_played_tracks(2000)
        {
            for r in rows {
                self.dj_play_stats_cache.insert(r.track_id, r);
            }
        }
    }

    fn collect_playlist_tracks(&self) -> Vec<Track> {
        let mut out = Vec::new();
        for pl in self.loaded_playlists.values() {
            out.extend(pl.tracks.iter().cloned());
        }
        out
    }

    fn deactivate_dj_radio(&mut self) {
        if self.dj_radio.is_active() {
            self.dj_radio.stop();
            self.dj_pending_discovery_start = false;
            self.dj_pending_chapter_announce = None;
            self.dj_discovery_needs_prefetch = false;
            if let Some(prev_shuffle) = self.dj_radio_saved_shuffle.take() {
                self.queue.set_shuffle_enabled(prev_shuffle);
            }
        }
    }

    fn consume_discovery_ids(&mut self, tracks: &[Track]) {
        let ids: HashSet<u64> = tracks.iter().map(|t| t.id).collect();
        if !ids.is_empty() {
            self.dj_discovery_pool.retain(|t| !ids.contains(&t.id));
        }
    }

    fn maybe_prefetch_dj_discovery(&mut self) -> Task<Message> {
        if !self.settings.dj_radio_include_discovery
            || self.dj_discovery_fetching
            || self.dj_discovery_pool.len() >= 8
        {
            return Task::none();
        }
        let playlist_tracks = self.collect_playlist_tracks();
        let lib = DjRadioLibrary {
            likes: &self.likes,
            feed: &self.feed,
            playlist_tracks: &playlist_tracks,
            discovery_pool: &self.dj_discovery_pool,
            genre_discovery: &self.dj_genre_discovery,
            discovery_seed: self.dj_discovery_seed_info.clone(),
            play_stats: &self.dj_play_stats_cache,
            blocked_tracks: self.queue.blocked_tracks(),
            blocked_artists: self.queue.blocked_artists(),
            drm_policy: self.effective_shuffle_drm_policy(),
            include_discovery: true,
        };
        let Some(seed) = self.dj_radio.pick_discovery_seed(&lib) else {
            return Task::none();
        };
        let seed_id = seed.id;
        let seed_artist = {
            let a = seed.artist_name().trim();
            (!a.is_empty() && a != "—" && !a.eq_ignore_ascii_case("unknown"))
                .then(|| a.to_string())
        };
        let seed_title = seed.title.clone();
        self.dj_discovery_fetching = true;
        Task::perform(
            async move {
                let mut client = ScClient::new(KeyringCredentialStore::default())
                    .map_err(|e| e.to_string())?;
                client
                    .fetch_related_tracks(seed_id, 20)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::DjRadioDiscoveryFetched {
                seed_artist,
                seed_title,
                result,
            },
        )
    }

    fn maybe_prefetch_dj_genre_discovery(&mut self, genre: &str) -> Task<Message> {
        if !self.settings.dj_radio_include_discovery {
            return Task::none();
        }
        let trimmed = genre.trim();
        let key = trimmed.to_ascii_lowercase();
        if key.is_empty() || self.dj_genre_discovery_inflight.contains(&key) {
            return Task::none();
        }
        let playlist_tracks = self.collect_playlist_tracks();
        let lib = DjRadioLibrary {
            likes: &self.likes,
            feed: &self.feed,
            playlist_tracks: &playlist_tracks,
            discovery_pool: &self.dj_discovery_pool,
            genre_discovery: &self.dj_genre_discovery,
            discovery_seed: self.dj_discovery_seed_info.clone(),
            play_stats: &self.dj_play_stats_cache,
            blocked_tracks: self.queue.blocked_tracks(),
            blocked_artists: self.queue.blocked_artists(),
            drm_policy: self.effective_shuffle_drm_policy(),
            include_discovery: true,
        };
        let seed_id = self.dj_radio.pick_genre_seed(trimmed, &lib).map(|t| t.id);
        let genre_owned = trimmed.to_string();
        let query_genre = trimmed.to_string();
        self.dj_genre_discovery_inflight.insert(key);
        Task::perform(
            async move {
                let mut client = ScClient::new(KeyringCredentialStore::default())
                    .map_err(|e| e.to_string())?;
                let mut found: Vec<Track> = Vec::new();
                let mut last_err: Option<String> = None;
                if let Some(sid) = seed_id {
                    match client.fetch_related_tracks(sid, 20).await {
                        Ok(rel) => found.extend(rel),
                        Err(e) => last_err = Some(e.to_string()),
                    }
                }
                if found.len() < 12 {
                    match client.search_tracks(&query_genre, 25).await {
                        Ok(page) => found.extend(page.items),
                        Err(e) => last_err = Some(e.to_string()),
                    }
                }
                if found.is_empty()
                    && let Some(err) = last_err
                {
                    return Err(err);
                }
                Ok(found)
            },
            move |result| Message::DjRadioGenreDiscoveryFetched {
                genre: genre_owned,
                result,
            },
        )
    }

    fn maybe_preload_playlists_for_dj(&mut self) -> Task<Message> {
        if self.dj_playlist_preload_inflight
            || self.dj_playlists_preloaded
            || self.playlists.is_empty()
        {
            return Task::none();
        }
        let budget = MAX_LOADED_PLAYLISTS.saturating_sub(self.loaded_playlists.len());
        if budget == 0 {
            self.dj_playlists_preloaded = true;
            return Task::none();
        }
        let to_load: Vec<(u64, Option<String>)> = self
            .playlists
            .iter()
            .filter(|pl| pl.id > 0 && !self.loaded_playlists.contains_key(&pl.id))
            .take(budget)
            .map(|pl| (pl.id, pl.secret_token.clone()))
            .collect();
        if to_load.is_empty() {
            self.dj_playlists_preloaded = true;
            return Task::none();
        }
        self.dj_playlist_preload_inflight = true;
        Task::perform(
            async move {
                let Ok(mut client) = ScClient::new(KeyringCredentialStore::default()) else {
                    return Vec::new();
                };
                let mut loaded = Vec::with_capacity(to_load.len());
                for (pid, secret) in to_load {
                    if let Ok(pl) = client.fetch_playlist_full(pid, secret.as_deref()).await {
                        loaded.push(pl);
                    }
                }
                loaded
            },
            Message::DjRadioPlaylistsPreloaded,
        )
    }

    fn trigger_dj_chapter_announcement(
        &mut self,
        chapter: &DjChapterKind,
        is_user_skip: bool,
        track: Option<&Track>,
    ) {
        if !self.settings.dj_voice_enabled {
            return;
        }
        let can_dispatch = matches!(self.dj_voice_status, DjVoiceStatus::Ready { .. })
            || (self.dj_voice_client.is_running()
                && self.dj_voice_client.has_been_ready()
                && matches!(self.dj_voice_status, DjVoiceStatus::Downloading { .. }));
        if !can_dispatch {
            self.dj_pending_chapter_announce = Some((chapter.clone(), is_user_skip));
            return;
        }
        let hour = ((now_unix() / 3600) % 24) as u8;
        let line = self.dj_script_gen.build_chapter_line(
            chapter,
            is_user_skip,
            self.settings.dj_voice_id,
            track,
            hour,
        );
        if let Some(id) = self
            .dj_voice_client
            .request_synthesis(&line.speech_text, self.settings.dj_voice_id)
        {
            self.dj_pending_subtitle = Some((
                id,
                line.subtitle,
                self.settings.dj_voice_id.id().to_string(),
                track.map(|t| t.id),
            ));
        }
    }

    fn start_or_switch_dj_radio(
        &mut self,
        requested: Option<DjChapterKind>,
        is_user_skip: bool,
    ) -> Task<Message> {
        self.refresh_dj_play_stats();
        if matches!(requested, Some(DjChapterKind::FreshDiscovery { .. }))
            && self.dj_discovery_pool.len() < 2
        {
            if !self.settings.dj_radio_include_discovery {
                self.settings.dj_radio_include_discovery = true;
                self.persist_settings();
            }
            self.dj_pending_discovery_start = true;
            self.status_line = "Digging SoundCloud for fresh cuts...".to_string();
            self.show_toast("Finding fresh tracks...");
            return self.maybe_prefetch_dj_discovery();
        }
        let playlist_tracks = self.collect_playlist_tracks();
        let hour = ((now_unix() / 3600) % 24) as u8;
        let lib = DjRadioLibrary {
            likes: &self.likes,
            feed: &self.feed,
            playlist_tracks: &playlist_tracks,
            discovery_pool: &self.dj_discovery_pool,
            genre_discovery: &self.dj_genre_discovery,
            discovery_seed: self.dj_discovery_seed_info.clone(),
            play_stats: &self.dj_play_stats_cache,
            blocked_tracks: self.queue.blocked_tracks(),
            blocked_artists: self.queue.blocked_artists(),
            drm_policy: self.effective_shuffle_drm_policy(),
            include_discovery: self.settings.dj_radio_include_discovery,
        };
        let mut requested_genre_prefetch: Option<String> = None;
        if let Some(DjChapterKind::GenreSpotlight { ref genre }) = requested
            && self.settings.dj_radio_include_discovery
            && self.dj_radio.genre_needs_discovery(genre, &lib)
        {
            let g_key = genre.trim().to_ascii_lowercase();
            let already_tried = self.dj_genre_discovery.contains_key(&g_key);
            if !already_tried && !self.dj_genre_discovery_inflight.contains(&g_key) {
                requested_genre_prefetch = Some(genre.clone());
            }
        }
        let Some((primary, lookahead)) = self.dj_radio.start_or_switch(&lib, requested, hour)
        else {
            let msg = self.tr().dj_radio_empty_library;
            self.status_line = msg.to_string();
            self.show_toast(msg);
            return Task::none();
        };

        let mut extra_genre_prefetches: Vec<String> = Vec::new();
        if let Some(g) = requested_genre_prefetch {
            extra_genre_prefetches.push(g);
        }
        if let DjChapterKind::GenreSpotlight { ref genre } = primary.kind
            && self.dj_radio.genre_needs_discovery(genre, &lib)
            && !extra_genre_prefetches.iter().any(|g| g.eq_ignore_ascii_case(genre))
        {
            extra_genre_prefetches.push(genre.clone());
        }
        if let Some(ref lh) = lookahead
            && let DjChapterKind::GenreSpotlight { ref genre } = lh.kind
            && self.dj_radio.genre_needs_discovery(genre, &lib)
            && !extra_genre_prefetches.iter().any(|g| g.eq_ignore_ascii_case(genre))
        {
            extra_genre_prefetches.push(genre.clone());
        }

        if self.dj_radio_saved_shuffle.is_none() {
            self.dj_radio_saved_shuffle = Some(self.queue.shuffle_enabled());
        }
        self.settings.true_dj_enabled = true;
        self.settings.dj_archetype = primary.kind.archetype();
        if self.settings.dj_voice_enabled && !self.dj_voice_client.is_running() {
            self.start_dj_voice_sidecar(false);
        }

        let mut combined = primary.tracks.clone();
        if matches!(primary.kind, DjChapterKind::FreshDiscovery { .. }) {
            self.consume_discovery_ids(&primary.tracks);
        }
        if let Some(ref lh) = lookahead {
            if matches!(lh.kind, DjChapterKind::FreshDiscovery { .. }) {
                self.consume_discovery_ids(&lh.tracks);
            }
            combined.extend(lh.tracks.iter().cloned());
        }

        let label = format!("DJ · {}", primary.kind.display_title());
        self.cancel_dj_voice_overlay();
        self.dj_fast_skip_times.clear();
        self.queue.load_dj_radio_tracks(label.clone(), combined);
        self.invalidate_standby();
        self.persist_queue();
        self.persist_settings();
        self.last_dj_status = Some(label.clone());
        self.status_line = label.clone();
        self.show_toast(label);

        let first = primary.tracks[0].clone();
        self.trigger_dj_chapter_announcement(&primary.kind, is_user_skip, Some(&first));
        let mut batch = vec![
            self.start_playing_track(first),
            self.maybe_prefetch_dj_discovery(),
            self.maybe_preload_playlists_for_dj(),
            self.queue_visible_queue_artwork_fetches(),
        ];
        for g in extra_genre_prefetches {
            batch.push(self.maybe_prefetch_dj_genre_discovery(&g));
        }
        Task::batch(batch)
    }

    fn on_dj_radio_track_advanced(&mut self, incoming: &Track) -> Task<Message> {
        if !self.dj_radio.is_active() {
            return Task::none();
        }
        let playlist_tracks = self.collect_playlist_tracks();
        let hour = ((now_unix() / 3600) % 24) as u8;
        let lib = DjRadioLibrary {
            likes: &self.likes,
            feed: &self.feed,
            playlist_tracks: &playlist_tracks,
            discovery_pool: &self.dj_discovery_pool,
            genre_discovery: &self.dj_genre_discovery,
            discovery_seed: self.dj_discovery_seed_info.clone(),
            play_stats: &self.dj_play_stats_cache,
            blocked_tracks: self.queue.blocked_tracks(),
            blocked_artists: self.queue.blocked_artists(),
            drm_policy: self.effective_shuffle_drm_policy(),
            include_discovery: self.settings.dj_radio_include_discovery,
        };
        let Some((promoted_kind, new_lookahead)) =
            self.dj_radio.advance_to_track(incoming.id, &lib, hour)
        else {
            return Task::none();
        };
        let mut genres_to_prefetch = Vec::new();
        if let DjChapterKind::GenreSpotlight { ref genre } = promoted_kind
            && self.dj_radio.genre_needs_discovery(genre, &lib)
        {
            genres_to_prefetch.push(genre.clone());
        }
        if let Some(ref lh) = new_lookahead
            && let DjChapterKind::GenreSpotlight { ref genre } = lh.kind
            && self.dj_radio.genre_needs_discovery(genre, &lib)
            && !genres_to_prefetch.contains(genre)
        {
            genres_to_prefetch.push(genre.clone());
        }
        drop(lib);

        self.settings.dj_archetype = promoted_kind.archetype();
        let label = format!("DJ · {}", promoted_kind.display_title());
        if let Some(ref lh) = new_lookahead {
            if matches!(lh.kind, DjChapterKind::FreshDiscovery { .. }) {
                self.consume_discovery_ids(&lh.tracks);
            }
            self.queue
                .append_dj_radio_tracks(label.clone(), lh.tracks.clone(), 24);
        }
        self.last_dj_status = Some(label.clone());
        self.status_line = label;
        self.persist_queue();
        self.trigger_dj_chapter_announcement(&promoted_kind, false, Some(incoming));
        if self.settings.dj_radio_include_discovery && self.dj_discovery_pool.len() < 8 {
            self.dj_discovery_needs_prefetch = true;
        }
        for genre in genres_to_prefetch {
            if !self.dj_genres_needing_prefetch.contains(&genre) {
                self.dj_genres_needing_prefetch.push_back(genre);
            }
        }
        Task::none()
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
        if let Some(t) = self
            .search_results
            .iter()
            .chain(self.resolved_tracks.iter())
            .find(|t| t.id == track_id)
        {
            return Some(t.clone());
        }
        self.script_search_cache
            .lock()
            .ok()
            .and_then(|g| g.iter().find(|t| t.id == track_id).cloned())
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
            SleepTimerChoice::EndOfTrack => Some("EoT".to_string()),
            SleepTimerChoice::Minutes(_) => {
                let rem = self
                    .sleep_deadline
                    .map(|d| d.saturating_duration_since(Instant::now()).as_secs())
                    .unwrap_or(0);
                Some(format!("{}:{:02}", rem / 60, rem % 60))
            }
        }
    }

    fn pick_initial_playable_track(&mut self) -> Option<Track> {
        let cur = self.queue.current_track().cloned()?;
        if !self.settings.drm_webview_playback_enabled
            && self.settings.drm_policy == DrmPolicy::SkipInShuffle
            && is_drm_only_track(&cur)
            && let Some(next) = self.advance_queue_next(DrmPolicy::SkipInShuffle)
        {
            return Some(next);
        }
        Some(cur)
    }

    fn handle_track_playback_failure(
        &mut self,
        track: Track,
        notice: PlaybackNotice,
        auto_advance: bool,
    ) -> Task<Message> {
        let reason = match &notice {
            PlaybackNotice::DrmProtected(t) => {
                format!("DRM-protected track unavailable (track_id={})", t.id)
            }
            PlaybackNotice::StreamError { track: t, message } => format!(
                "playback failure (track_id={}): {}",
                t.id,
                crate::diagnostics::redact_secrets(message)
            ),
        };
        crate::diagnostics::error("playback", &reason);

        if can_auto_skip_on_error(auto_advance, self.consecutive_playback_errors, self.queue.len()) {
            self.consecutive_playback_errors += 1;
            let short_title = truncate_chars(&track.title, 32);
            let msg = format!("Skipping unplayable track: {short_title}");
            self.status_line = msg.clone();
            self.show_toast(msg);
            let policy = self.effective_shuffle_drm_policy();
            if let Some(next) = self.advance_queue_next(policy)
                && next.id != track.id
            {
                self.persist_queue();
                return self.start_playing_track(next);
            }
        }

        self.expected_playing = false;
        if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
        if self.active_backend == ActiveBackend::DrmWebView || self.drm_fade_out_deadline.is_some() {
            self.stop_drm_deck_per_policy();
        }
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.clear_swap_baselines();
        self.drm_load_started_at = None;
        self.drm_last_progress_at = None;
        self.drm_user_paused = true;
        self.invalidate_standby();
        self.status_line = match &notice {
            PlaybackNotice::DrmProtected(t) => format!("DRM-protected track paused: {}", t.title),
            PlaybackNotice::StreamError { message, .. } => {
                format!("Playback error: {}", crate::diagnostics::redact_secrets(message))
            }
        };
        self.playback_notice = Some(notice);
        self.push_platform_now_playing(true);
        Task::none()
    }

    fn current_position_secs(&self, engine_pos: f64) -> f64 {
        if is_native_load_pending(self.active_stream_loading_gen, self.pending_load_baseline) {
            return 0.0;
        }
        if self.swap_baseline_xfades.is_some() || self.swap_baseline_preempts.is_some() {
            return self.seek_base_secs.max(0.0);
        }
        let adj = if engine_pos + 0.25 < self.engine_pos_at_seek {
            self.seek_base_secs + engine_pos
        } else {
            self.seek_base_secs + (engine_pos - self.engine_pos_at_seek)
        };
        adj.max(0.0)
    }

    fn promote_cued_drm_track(
        &mut self,
        track: Track,
        cue_gen: u64,
        fade_in_secs: f32,
        curve: &CrossfadeCurve,
    ) -> Task<Message> {
        self.emit_track_ended_if_needed(false, true);
        let cued_dur = self.drm_standby_duration;
        self.drm_standby_track_id = None;
        self.drm_standby_gen = None;
        self.drm_standby_cued = false;
        self.drm_standby_duration = 0.0;
        self.drm_fade_out_gen = None;
        self.drm_fade_out_deadline = None;
        self.drm_cue_failed_for = None;
        self.drm_user_paused = false;
        self.expected_playing = true;
        self.drm_load_started_at = Some(Instant::now());
        self.drm_last_progress_pos = 0.0;
        self.drm_last_progress_at = Some(Instant::now());
        self.playback_generation = cue_gen;
        self.playback_notice = None;
        self.active_backend = ActiveBackend::DrmWebView;
        self.current_track = Some(track.clone());
        self.current_waveform = default_waveform();
        self.standby_request_id = self.standby_request_id.wrapping_add(1).max(1);
        self.standby_track_id = None;
        self.standby_loading = false;
        self.standby_failed_for = None;
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.pending_reload_seek_secs = None;
        self.engine_loaded_track_id = None;
        self.active_playback_progressed = false;
        self.crossfade_triggered_for_gen = None;
        self.clear_swap_baselines();
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = 0.0;
        self.last_persisted_secs = 0;
        self.track_listen_accum_secs = 0.0;
        self.track_listen_last_sample = None;
        self.refresh_companion_artwork_from_disk();
        self.drm_telemetry = DrmTelemetry {
            playback_gen: cue_gen,
            playing: true,
            position_secs: 0.0,
            duration_secs: if cued_dur > 0.0 {
                cued_dur
            } else {
                track.duration as f64 / 1000.0
            },
            buffering: false,
        };
        self.dock_anim.set_target(1.0);
        self.playhead_anim.snap(0.0);
        self.refresh_current_auto_level();

        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            let _ = st
                .db
                .upsert_track_meta(track.id, &track.title, track.artist_name(), now_unix());
        }

        if let Err(err) = self.drm_deck.play_from_cue(
            cue_gen,
            self.effective_drm_volume_gain(),
            self.muted,
            fade_in_secs,
            curve,
        ) {
            let safe_err = crate::diagnostics::redact_secrets(&err);
            crate::diagnostics::warn(
                "drm",
                format!(
                    "play_from_cue failed (track_id={}): {safe_err}; falling back to fresh load",
                    track.id
                ),
            );
            self.last_ended_playback_gen = Some(self.playback_generation);
            return self.start_drm_track(track);
        }

        self.status_line = format!("Playing (DRM): {} — {}", track.artist_name(), track.title);
        self.push_platform_now_playing(true);

        let wf_task = fetch_waveform_task(self.http.clone(), track.clone());
        self.pin_current_track_artwork(track.effective_artwork_url());
        let art_task = self.fetch_artwork_if_needed(track.effective_artwork_url(), false);
        let hero_task = self.fetch_large_artwork_if_needed(track.effective_artwork_url(), false);
        let q_art_task = self.queue_visible_queue_artwork_fetches();
        let lyrics_task = self.ensure_lyrics_for_current_track();
        Task::batch([wf_task, art_task, hero_task, q_art_task, lyrics_task])
    }

    fn start_drm_track(&mut self, track: Track) -> Task<Message> {
        self.pending_mix_autoplay = false;
        self.emit_track_ended_if_needed(false, true);
        if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
        if self.drm_standby_track_id == Some(track.id)
            && self.drm_standby_cued
            && self.drm_deck.is_running()
            && let Some(cue_gen) = self.drm_standby_gen
        {
            return self.promote_cued_drm_track(track, cue_gen, 0.0, &CrossfadeCurve::Smooth);
        }
        self.invalidate_standby();
        self.drm_fade_out_gen = None;
        self.drm_fade_out_deadline = None;
        self.drm_cue_failed_for = None;
        self.drm_user_paused = false;
        self.expected_playing = true;
        self.drm_load_started_at = Some(Instant::now());
        self.drm_last_progress_pos = 0.0;
        self.drm_last_progress_at = Some(Instant::now());

        let next_gen = self.alloc_generation();
        self.playback_generation = next_gen;
        self.playback_notice = None;
        self.active_backend = ActiveBackend::DrmWebView;
        self.current_track = Some(track.clone());
        self.current_waveform = default_waveform();
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.pending_reload_seek_secs = None;
        self.engine_loaded_track_id = None;
        self.active_playback_progressed = false;
        self.crossfade_triggered_for_gen = None;
        self.clear_swap_baselines();
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = 0.0;
        self.last_persisted_secs = 0;
        self.track_listen_accum_secs = 0.0;
        self.track_listen_last_sample = None;
        self.refresh_companion_artwork_from_disk();
        self.drm_telemetry = DrmTelemetry {
            playback_gen: next_gen,
            playing: false,
            position_secs: 0.0,
            duration_secs: track.duration as f64 / 1000.0,
            buffering: true,
        };
        self.dock_anim.set_target(1.0);
        self.playhead_anim.snap(0.0);
        self.refresh_current_auto_level();

        if let Some(storage) = &self.storage
            && let Ok(st) = storage.lock()
        {
            let _ = st
                .db
                .upsert_track_meta(track.id, &track.title, track.artist_name(), now_unix());
        }

        let url = drm_widget_url(&track);
        let expected_dur = (track.duration > 0).then_some(track.duration);
        if let Err(err) = self.drm_deck.load_track_with_duration(
            &url,
            next_gen,
            self.effective_drm_volume_gain(),
            self.muted,
            expected_dur,
        ) {
            let safe_err = crate::diagnostics::redact_secrets(&err);
            crate::diagnostics::error(
                "drm",
                format!("load_track failed (track_id={}): {safe_err}", track.id),
            );
            return self.handle_track_playback_failure(
                track.clone(),
                PlaybackNotice::StreamError {
                    track,
                    message: safe_err,
                },
                true,
            );
        }
        crate::diagnostics::record_breadcrumb(format!(
            "drm playback started (track_id={})",
            track.id
        ));

        self.status_line = format!("Loading (DRM): {} — {}", track.artist_name(), track.title);
        self.push_platform_now_playing(true);

        let wf_task = fetch_waveform_task(self.http.clone(), track.clone());
        self.pin_current_track_artwork(track.effective_artwork_url());
        let art_task = self.fetch_artwork_if_needed(track.effective_artwork_url(), false);
        let hero_task = self.fetch_large_artwork_if_needed(track.effective_artwork_url(), false);
        let lyrics_task = self.ensure_lyrics_for_current_track();
        Task::batch([wf_task, art_task, hero_task, lyrics_task])
    }

    fn start_playing_track(&mut self, track: Track) -> Task<Message> {
        self.pending_mix_autoplay = false;
        self.emit_track_ended_if_needed(false, true);
        if is_drm_only_track(&track) {
            if self.settings.drm_webview_playback_enabled {
                return self.start_drm_track(track);
            }
            if let Some(engine) = &self.engine {
                let _ = engine.pause();
            }
            if self.active_backend == ActiveBackend::DrmWebView
                || self.drm_fade_out_deadline.is_some()
            {
                self.stop_drm_deck_per_policy();
            }
            self.invalidate_standby();
            self.playback_generation = self.alloc_generation();
            self.current_track = None;
            self.fullscreen_now_playing = false;
            self.track_listen_accum_secs = 0.0;
            self.track_listen_last_sample = None;
            self.refresh_companion_artwork_from_disk();
            let auto_advance = self.settings.drm_policy == DrmPolicy::SkipInShuffle;
            return self.handle_track_playback_failure(
                track.clone(),
                PlaybackNotice::DrmProtected(track),
                auto_advance,
            );
        }
        if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
        if self.active_backend == ActiveBackend::DrmWebView
            || self.drm_fade_out_deadline.is_some()
        {
            self.stop_drm_deck_per_policy();
        }
        self.invalidate_standby();
        self.playback_notice = None;
        let next_gen = self.alloc_generation();
        self.playback_generation = next_gen;
        self.current_track = Some(track.clone());
        self.current_waveform = default_waveform();
        self.active_stream_loading_gen = Some(next_gen);
        self.pending_load_baseline = None;
        self.active_load_started_at = Some(Instant::now());
        self.active_fallback_streams.clear();
        self.pending_reload_seek_secs = None;
        self.active_playback_progressed = false;
        self.drm_load_started_at = None;
        self.drm_last_progress_pos = 0.0;
        self.drm_last_progress_at = None;
        self.drm_user_paused = false;
        self.drm_cue_failed_for = None;
        self.expected_playing = true;
        self.crossfade_triggered_for_gen = None;
        self.clear_swap_baselines();
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = 0.0;
        self.last_persisted_secs = 0;
        self.track_listen_accum_secs = 0.0;
        self.track_listen_last_sample = None;
        self.refresh_companion_artwork_from_disk();
        self.dock_anim.set_target(1.0);
        self.playhead_anim.snap(0.0);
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

        let resolve_task = resolve_stream_task(
            Arc::clone(&self.playback_api_client),
            track.clone(),
            false,
            next_gen,
            0,
        );
        let wf_task = fetch_waveform_task(self.http.clone(), track.clone());
        self.pin_current_track_artwork(track.effective_artwork_url());
        let art_task = self.fetch_artwork_if_needed(track.effective_artwork_url(), false);
        let hero_task = self.fetch_large_artwork_if_needed(track.effective_artwork_url(), false);
        let q_art_task = self.queue_visible_queue_artwork_fetches();
        let lyrics_task = self.ensure_lyrics_for_current_track();
        Task::batch([resolve_task, wf_task, art_task, hero_task, q_art_task, lyrics_task])
    }

    fn on_track_became_active(&mut self, track: Track, engine_pos: f64) -> Task<Message> {
        self.emit_track_ended_if_needed(false, true);
        self.playback_notice = None;
        let next_gen = self.alloc_generation();
        self.playback_generation = next_gen;
        self.current_track = Some(track.clone());
        self.current_waveform = default_waveform();
        self.standby_request_id = self.standby_request_id.wrapping_add(1).max(1);
        self.standby_track_id = None;
        self.standby_loading = false;
        self.standby_failed_for = None;
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.active_playback_progressed = false;
        self.drm_load_started_at = None;
        self.drm_last_progress_pos = 0.0;
        self.drm_last_progress_at = None;
        self.drm_user_paused = false;
        self.drm_cue_failed_for = None;
        self.expected_playing = true;
        self.crossfade_triggered_for_gen = None;
        self.pending_reload_seek_secs = None;
        self.engine_loaded_track_id = Some(track.id);
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = engine_pos;
        self.last_persisted_secs = 0;
        self.track_listen_accum_secs = 0.0;
        self.track_listen_last_sample = None;
        self.refresh_companion_artwork_from_disk();
        self.dock_anim.set_target(1.0);
        self.playhead_anim.snap(0.0);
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

        crate::diagnostics::record_breadcrumb(format!(
            "track active via swap (track_id={})",
            track.id
        ));
        let wf_task = fetch_waveform_task(self.http.clone(), track.clone());
        self.pin_current_track_artwork(track.effective_artwork_url());
        let art_task = self.fetch_artwork_if_needed(track.effective_artwork_url(), false);
        let hero_task = self.fetch_large_artwork_if_needed(track.effective_artwork_url(), false);
        let dur_secs = track.duration as f64 / 1000.0;
        let preload_task = if !self.is_swap_in_flight()
            && dur_secs > 0.0
            && dur_secs
                <= native_preload_window_secs(
                    self.settings.crossfade_duration_secs,
                    self.settings.playback_speed,
                )
        {
            self.maybe_preload_standby()
        } else {
            Task::none()
        };
        let q_art_task = self.queue_visible_queue_artwork_fetches();
        let lyrics_task = self.ensure_lyrics_for_current_track();
        Task::batch([wf_task, art_task, hero_task, preload_task, q_art_task, lyrics_task])
    }

    fn is_swap_in_flight(&self) -> bool {
        self.swap_baseline_xfades.is_some()
            || self.swap_baseline_preempts.is_some()
            || self
                .engine
                .as_ref()
                .is_some_and(|e| e.telemetry().crossfade_active)
    }

    fn maybe_preload_standby(&mut self) -> Task<Message> {
        if self.standby_loading
            || self.is_swap_in_flight()
            || is_native_load_pending(self.active_stream_loading_gen, self.pending_load_baseline)
        {
            return Task::none();
        }
        if self.current_track.is_none() {
            return Task::none();
        }
        let dur_secs = self.active_duration_secs();
        let remaining = dur_secs - self.active_position_secs();
        if dur_secs <= 0.0
            || remaining
                > native_preload_window_secs(
                    self.settings.crossfade_duration_secs,
                    self.settings.playback_speed,
                )
        {
            return Task::none();
        }
        let Some(next) = self
            .queue
            .peek_next_playable(self.effective_shuffle_drm_policy())
            .cloned()
        else {
            return Task::none();
        };
        if is_drm_only_track(&next) {
            return Task::none();
        }
        if self.current_track.as_ref().is_some_and(|c| c.id == next.id)
            || self.standby_track_id == Some(next.id)
            || self.standby_failed_for == Some((self.playback_generation, next.id))
        {
            return Task::none();
        }
        self.standby_loading = true;
        self.standby_request_id = self.standby_request_id.wrapping_add(1).max(1);
        let req_id = self.standby_request_id;
        resolve_stream_task(
            Arc::clone(&self.playback_api_client),
            next,
            true,
            self.playback_generation,
            req_id,
        )
    }

    fn current_source_snapshot(&self) -> (SourceId, String, Vec<Track>) {
        match &self.active_nav {
            ActiveNav::Feed => (SourceId::Feed, "Feed".to_string(), self.feed.clone()),
            ActiveNav::Likes
            | ActiveNav::DjRadio
            | ActiveNav::Studio
            | ActiveNav::Stats
            | ActiveNav::Settings => {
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
            ActiveNav::Likes
            | ActiveNav::DjRadio
            | ActiveNav::Studio
            | ActiveNav::Stats
            | ActiveNav::Settings => &self.likes,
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
            ActiveNav::Likes
            | ActiveNav::DjRadio
            | ActiveNav::Studio
            | ActiveNav::Stats
            | ActiveNav::Settings => "https://soundcloud.com/you/likes".to_string(),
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

    fn displayed_main_tracks(&self) -> Vec<Track> {
        let source = self.current_source_tracks();
        let needle = self.list_filter.trim().to_lowercase();
        let mut tracks: Vec<Track> = if needle.is_empty() {
            source.to_vec()
        } else {
            source
                .iter()
                .filter(|t| {
                    t.title.to_lowercase().contains(&needle)
                        || t.artist_name().to_lowercase().contains(&needle)
                })
                .cloned()
                .collect()
        };
        match self.track_sort {
            TrackSort::Default => {}
            TrackSort::TitleAsc => {
                tracks.sort_by_cached_key(|t| t.title.to_lowercase());
            }
            TrackSort::TitleDesc => {
                tracks.sort_by_cached_key(|t| std::cmp::Reverse(t.title.to_lowercase()));
            }
            TrackSort::DurationAsc => {
                tracks.sort_by_key(|t| t.duration);
            }
            TrackSort::DurationDesc => {
                tracks.sort_by_key(|t| std::cmp::Reverse(t.duration));
            }
        }
        tracks
    }

    fn queue_stats_artwork_fetches(&mut self) -> Task<Message> {
        let raw_urls: Vec<String> = self
            .stats_top_tracks
            .iter()
            .filter_map(|item| {
                self.find_known_track(item.stats.track_id)
                    .and_then(|t| t.effective_artwork_url().map(str::to_string))
            })
            .collect();
        let mut tasks = Vec::new();
        for raw in raw_urls {
            tasks.push(self.fetch_artwork_if_needed(Some(&raw), false));
        }
        Task::batch(tasks)
    }

    fn queue_visible_artwork_fetches(&mut self) -> Task<Message> {
        let tracks = self.displayed_main_tracks();
        let win = compute_visible_window(
            tracks.len(),
            TRACK_ROW_HEIGHT,
            self.main_scroll_y,
            self.main_viewport_h,
            OVERSCAN_ROWS + 6,
        );
        let raw_urls: Vec<String> = tracks[win.start..win.end]
            .iter()
            .filter_map(|t| t.effective_artwork_url().map(str::to_string))
            .collect();
        let mut tasks = Vec::new();
        for raw in raw_urls {
            tasks.push(self.fetch_artwork_if_needed(Some(&raw), false));
        }
        Task::batch(tasks)
    }

    fn visible_queue_indices(&self) -> Vec<usize> {
        let filtered = self.queue.filtered_indices(&self.queue_search);
        if self.queue_search.trim().is_empty()
            && self.current_track.is_some()
            && let Some(ci) = self.queue.current_index()
        {
            return if self.queue.is_current_removed() {
                filtered.into_iter().filter(|&idx| idx >= ci).collect()
            } else {
                filtered.into_iter().filter(|&idx| idx > ci).collect()
            };
        }
        filtered
    }

    fn queue_min_movable(&self) -> usize {
        self.queue
            .current_index()
            .map(|ci| {
                if self.queue.is_current_removed() {
                    ci
                } else if self.current_track.is_some() {
                    ci + 1
                } else {
                    0
                }
            })
            .unwrap_or(0)
    }

    fn cancel_queue_drag(&mut self) {
        QUEUE_DRAG_ACTIVE.store(false, Ordering::Relaxed);
        self.queue_drag_from = None;
        self.queue_drag_over = None;
        self.queue_drag_track_id = None;
    }

    fn advance_queue_next(&mut self, policy: DrmPolicy) -> Option<Track> {
        let prev_round = self.queue.round();
        let next = self.queue.advance_next(policy).cloned();
        if self.queue.round() != prev_round {
            self.cancel_queue_drag();
        }
        next
    }

    fn seek_to_seconds(&mut self, target_secs: f64) -> Task<Message> {
        if !target_secs.is_finite() || self.current_track.is_none() {
            return Task::none();
        }
        let dur_secs = self.active_duration_secs();
        let target = if dur_secs > 0.0 {
            target_secs.clamp(0.0, dur_secs)
        } else {
            target_secs.max(0.0)
        };
        let frac = if dur_secs > 0.0 {
            (target / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if self.active_backend == ActiveBackend::DrmWebView {
            self.drm_deck.seek(target);
            self.drm_telemetry.position_secs = target;
            self.drm_last_progress_pos = target;
            self.drm_last_progress_at = Some(Instant::now());
            if dur_secs > 0.0 {
                self.playhead_anim.snap(frac);
            }
            self.push_platform_now_playing(true);
            return Task::none();
        }
        if self.is_swap_in_flight()
            || is_native_load_pending(self.active_stream_loading_gen, self.pending_load_baseline)
        {
            return Task::none();
        }
        if let Some(engine) = &self.engine {
            match engine.try_seek(target) {
                Ok(true) => {
                    self.seek_base_secs = target;
                    self.engine_pos_at_seek = engine.telemetry().active_position_secs;
                    self.last_persisted_secs = target as u64;
                    if dur_secs > 0.0 {
                        self.playhead_anim.snap(frac);
                    }
                    self.push_platform_now_playing(true);
                }
                Ok(false) => {
                    crate::diagnostics::record_breadcrumb(
                        "direct seek ignored: active decoder unavailable or at EOF",
                    );
                }
                Err(err) => {
                    crate::diagnostics::warn(
                        "audio",
                        format!(
                            "direct seek failed: {}",
                            crate::diagnostics::redact_secrets(&err.to_string())
                        ),
                    );
                }
            }
        }
        Task::none()
    }

    fn queue_visible_queue_artwork_fetches(&mut self) -> Task<Message> {
        if !self.show_queue {
            return Task::none();
        }
        match self.queue_tab {
            QueueTab::Queue => {
                let indices = self.visible_queue_indices();
                let win = compute_visible_window(
                    indices.len(),
                    QUEUE_ROW_HEIGHT,
                    self.queue_scroll_y,
                    self.queue_viewport_h,
                    OVERSCAN_ROWS + 6,
                );
                let raw_urls: Vec<String> = indices[win.start..win.end]
                    .iter()
                    .filter_map(|&qi| {
                        self.queue
                            .track_at(qi)
                            .and_then(|t| t.effective_artwork_url())
                            .map(str::to_string)
                    })
                    .collect();
                let mut tasks = Vec::new();
                for raw in raw_urls {
                    tasks.push(self.fetch_artwork_if_needed(Some(&raw), false));
                }
                Task::batch(tasks)
            }
            QueueTab::History => {
                let raw_urls: Vec<String> = self
                    .queue
                    .history()
                    .iter()
                    .rev()
                    .take(80)
                    .filter_map(|&id| {
                        self.queue
                            .track_by_id(id)
                            .and_then(|t| t.effective_artwork_url())
                            .map(str::to_string)
                    })
                    .collect();
                let mut tasks = Vec::new();
                for raw in raw_urls {
                    tasks.push(self.fetch_artwork_if_needed(Some(&raw), false));
                }
                Task::batch(tasks)
            }
            QueueTab::NowPlaying | QueueTab::Lyrics => {
                let mut tasks = Vec::new();
                if let Some(raw) = self
                    .current_track
                    .as_ref()
                    .and_then(|t| t.effective_artwork_url())
                    .map(str::to_string)
                {
                    tasks.push(self.fetch_large_artwork_if_needed(Some(&raw), false));
                }
                if let Some(raw) = self
                    .queue
                    .peek_next_playable(self.effective_shuffle_drm_policy())
                    .and_then(|t| t.effective_artwork_url())
                    .map(str::to_string)
                {
                    tasks.push(self.fetch_artwork_if_needed(Some(&raw), false));
                }
                Task::batch(tasks)
            }
        }
    }

    fn ensure_pinned_and_hero_artwork(&mut self) -> Task<Message> {
        let mut pinned_keys = HashSet::new();
        let mut to_fetch_thumb = Vec::new();
        let mut to_fetch_large = Vec::new();

        if let Some(avatar) = self
            .me
            .as_ref()
            .and_then(|u| u.avatar_url.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pinned_keys.insert(thumbnail_url(avatar));
            to_fetch_thumb.push(avatar.to_string());
        }

        for pl in &self.playlists {
            if let Some(raw) = playlist_cover_url(pl, self.loaded_playlists.get(&pl.id)) {
                pinned_keys.insert(thumbnail_url(raw));
                to_fetch_thumb.push(raw.to_string());
            }
        }

        if let Some(raw) = self
            .current_track
            .as_ref()
            .and_then(|t| t.effective_artwork_url())
        {
            pinned_keys.insert(thumbnail_url(raw));
            pinned_keys.insert(large_artwork_url(raw));
            to_fetch_thumb.push(raw.to_string());
            to_fetch_large.push(raw.to_string());
        }

        let hero_raw: Option<String> = match &self.active_nav {
            ActiveNav::Playlist(pid) => self
                .playlists
                .iter()
                .find(|p| p.id == *pid)
                .and_then(|p| playlist_cover_url(p, self.loaded_playlists.get(pid)))
                .or_else(|| {
                    self.loaded_playlists
                        .get(pid)
                        .and_then(|p| playlist_cover_url(p, None))
                })
                .map(str::to_string),
            ActiveNav::Likes => None,
            _ => self
                .current_source_tracks()
                .first()
                .and_then(|t| t.effective_artwork_url())
                .map(str::to_string),
        };
        if let Some(raw) = hero_raw {
            pinned_keys.insert(thumbnail_url(&raw));
            pinned_keys.insert(large_artwork_url(&raw));
            to_fetch_thumb.push(raw.clone());
            to_fetch_large.push(raw);
        }

        self.artwork_cache.set_pinned(pinned_keys);

        let mut tasks = Vec::new();
        for raw in to_fetch_thumb {
            tasks.push(self.fetch_artwork_if_needed(Some(&raw), true));
        }
        for raw in to_fetch_large {
            tasks.push(self.fetch_large_artwork_if_needed(Some(&raw), true));
        }
        Task::batch(tasks)
    }

    fn insert_loaded_playlist(&mut self, playlist: Playlist) {
        let pid = playlist.id;
        self.loaded_playlist_order.retain(|&id| id != pid);
        self.loaded_playlist_order.push_back(pid);
        self.loaded_playlists.insert(pid, playlist);
        while self.loaded_playlists.len() > MAX_LOADED_PLAYLISTS {
            let Some(evict_idx) = self.loaded_playlist_order.iter().position(|&id| {
                !matches!(&self.active_nav, ActiveNav::Playlist(active_id) if *active_id == id)
            }) else {
                break;
            };
            if let Some(old_id) = self.loaded_playlist_order.remove(evict_idx) {
                self.loaded_playlists.remove(&old_id);
            } else {
                break;
            }
        }
    }

    fn pin_current_track_artwork(&mut self, raw_url: Option<&str>) {
        let mut pins = HashSet::new();
        if let Some(raw) = raw_url.map(str::trim).filter(|s| !s.is_empty()) {
            pins.insert(thumbnail_url(raw));
            pins.insert(large_artwork_url(raw));
        }
        self.artwork_cache.set_current_track_pinned(pins);
    }

    fn fetch_artwork_if_needed(&mut self, raw_url: Option<&str>, pin: bool) -> Task<Message> {
        let Some(raw) = raw_url.map(str::trim).filter(|s| !s.is_empty()) else {
            return Task::none();
        };
        let key = thumbnail_url(raw);
        if pin {
            self.artwork_cache.pin(&key);
        }
        if !self.artwork_cache.should_fetch(&key) {
            return Task::none();
        }
        let fallbacks = artwork_fallback_urls(raw, false);
        fetch_artwork_task(self.http.clone(), self.storage.clone(), key, fallbacks)
    }

    fn fetch_large_artwork_if_needed(&mut self, raw_url: Option<&str>, pin: bool) -> Task<Message> {
        let Some(raw) = raw_url.map(str::trim).filter(|s| !s.is_empty()) else {
            return Task::none();
        };
        let key = large_artwork_url(raw);
        if pin {
            self.artwork_cache.pin(&key);
        }
        if !self.artwork_cache.should_fetch(&key) {
            return Task::none();
        }
        let fallbacks = artwork_fallback_urls(raw, true);
        fetch_artwork_task(self.http.clone(), self.storage.clone(), key, fallbacks)
    }

    fn mark_settings_dirty(&mut self) {
        self.settings_dirty_at = Some(Instant::now());
    }

    fn flush_dirty_settings(&mut self) {
        if self.settings_dirty_at.take().is_some() {
            self.persist_settings();
        }
    }

    fn persist_settings(&self) {
        if let Some(storage) = &self.storage
            && let Ok(mut st) = storage.lock()
        {
            st.artwork
                .set_max_bytes(self.settings.artwork_cache_max_mb.saturating_mul(1024 * 1024));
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

    fn layout_metrics(&self) -> ResponsiveMetrics {
        let w = self.window_size.width.max(840.0);
        let h = self.window_size.height.max(560.0);
        let sidebar_t = self.sidebar_anim.value();
        let right_t = self.right_panel_anim.value();
        let expanded_sidebar_w = if w < 1040.0 {
            196.0
        } else if w < 1440.0 {
            214.0
        } else {
            228.0
        };
        let sidebar_w = COLLAPSED_SIDEBAR_W + (expanded_sidebar_w - COLLAPSED_SIDEBAR_W) * sidebar_t;
        let right_panel_w: f32 = if w < 1080.0 {
            276.0
        } else if w < 1440.0 {
            292.0
        } else {
            316.0
        };
        let main_stage_w = (w - sidebar_w - right_panel_w * right_t - 2.0).max(360.0);
        let main_pad_x = if main_stage_w < 680.0 {
            20.0
        } else if main_stage_w < 920.0 {
            26.0
        } else {
            32.0
        };
        let hero_cover_sz = if main_stage_w < 640.0 {
            96.0
        } else if main_stage_w < 860.0 {
            116.0
        } else {
            128.0
        };
        let now_playing_art = (right_panel_w - 32.0)
            .min((h - 340.0).max(150.0))
            .clamp(150.0, 248.0);
        let omnibar_w = (w * 0.23).clamp(180.0, 320.0);
        let show_titlebar_crumb = w >= 1040.0;
        let dock_left_w = (w * 0.22).clamp(200.0, 286.0);
        let vol_slider_w = if w < 1040.0 {
            64.0
        } else if w < 1440.0 {
            82.0
        } else {
            96.0
        };

        ResponsiveMetrics {
            sidebar_w,
            right_panel_w,
            now_playing_art,
            omnibar_w,
            show_titlebar_crumb,
            dock_left_w,
            vol_slider_w,
            hero_cover_sz,
            main_pad_x,
            track_text_px: (main_stage_w - main_pad_x * 2.0 - 166.0).max(150.0),
            hero_text_px: (main_stage_w - main_pad_x * 2.0 - hero_cover_sz - 34.0).max(180.0),
            sidebar_text_px: (expanded_sidebar_w - 38.0 - 40.0).max(88.0),
            dock_text_px: (dock_left_w - 96.0).max(80.0),
            queue_text_px: (right_panel_w - 118.0).max(96.0),
            now_playing_text_px: (right_panel_w - 86.0).max(96.0),
        }
    }

    pub fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        if Some(window_id) == self.mini_window {
            return self.view_mini_player();
        }
        let m = self.layout_metrics();
        let main_area = match self.active_nav {
            ActiveNav::DjRadio => self.view_dj_radio(),
            ActiveNav::Studio => self.view_studio(),
            ActiveNav::Stats => self.view_stats(),
            ActiveNav::Settings => self.view_settings(),
            _ => self.view_main(),
        };
        let center_body: Element<'_, Message> = if let Some(notice) = self.view_playback_notice() {
            column![
                main_area,
                container(notice)
                    .padding(iced::Padding {
                        top: 0.0,
                        right: 12.0,
                        bottom: 10.0,
                        left: 12.0,
                    })
                    .width(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            main_area
        };
        let layout = theme::theme_layout(self.settings.theme);
        let center_stage = container(center_body)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(matches!(
                layout,
                theme::ThemeLayout::LiquidGlass | theme::ThemeLayout::Spotify
            ))
            .style(theme::main_stage_surface);

        let right_t = self.right_panel_anim.value();
        let dock_t = self.dock_anim.value();

        let shell_col = match layout {
            theme::ThemeLayout::LiquidGlass => {
                let mut upper = row![self.view_sidebar(), center_stage].spacing(10);
                if right_t > 0.01 {
                    upper = upper
                        .push(self.view_queue_panel(m.right_panel_w * right_t, right_t >= 0.25));
                }
                let mut col = column![
                    self.view_title_bar(),
                    container(upper)
                        .padding(iced::Padding {
                            top: 4.0,
                            right: 10.0,
                            bottom: 10.0,
                            left: 10.0,
                        })
                        .width(Length::Fill)
                        .height(Length::Fill),
                ];
                if dock_t > 0.01 {
                    let dock_height = (72.0 * dock_t).max(1.0);
                    let dock_content: Element<'_, Message> = if dock_t >= 0.45 {
                        self.view_player_bar(dock_height)
                    } else {
                        container(Space::new().height(dock_height).width(Length::Fill))
                            .style(theme::floating_dock)
                            .into()
                    };
                    col = col.push(
                        container(dock_content)
                            .padding(iced::Padding {
                                top: 0.0,
                                right: 14.0,
                                bottom: 12.0,
                                left: 14.0,
                            })
                            .width(Length::Fill),
                    );
                }
                col
            }
            theme::ThemeLayout::AppleMusic => {
                let mut upper = row![
                    self.view_sidebar(),
                    container(Space::new().width(1).height(Length::Fill))
                        .style(theme::hairline_divider),
                    center_stage,
                ]
                .spacing(0);
                if right_t > 0.01 {
                    upper = upper
                        .push(
                            container(Space::new().width(1).height(Length::Fill))
                                .style(theme::hairline_divider),
                        )
                        .push(self.view_queue_panel(m.right_panel_w * right_t, right_t >= 0.25));
                }
                column![
                    self.view_apple_music_top_bar(),
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                    container(upper).width(Length::Fill).height(Length::Fill),
                ]
            }
            theme::ThemeLayout::Spotify => {
                let mut upper = row![self.view_sidebar(), center_stage].spacing(8);
                if right_t > 0.01 {
                    upper = upper
                        .push(self.view_queue_panel(m.right_panel_w * right_t, right_t >= 0.25));
                }
                let mut col = column![
                    self.view_title_bar(),
                    container(upper)
                        .padding(iced::Padding {
                            top: 2.0,
                            right: 8.0,
                            bottom: 8.0,
                            left: 8.0,
                        })
                        .width(Length::Fill)
                        .height(Length::Fill),
                ];
                if dock_t > 0.01 {
                    let dock_height = (72.0 * dock_t).max(1.0);
                    let dock_content: Element<'_, Message> = if dock_t >= 0.45 {
                        self.view_player_bar(dock_height)
                    } else {
                        container(Space::new().height(dock_height).width(Length::Fill))
                            .style(theme::floating_dock)
                            .into()
                    };
                    col = col.push(dock_content);
                }
                col
            }
            theme::ThemeLayout::StudioMatte => {
                let mut upper = row![
                    self.view_sidebar(),
                    container(Space::new().width(1).height(Length::Fill))
                        .style(theme::hairline_divider),
                    center_stage,
                ]
                .spacing(0);
                if right_t > 0.01 {
                    upper = upper
                        .push(
                            container(Space::new().width(1).height(Length::Fill))
                                .style(theme::hairline_divider),
                        )
                        .push(self.view_queue_panel(m.right_panel_w * right_t, right_t >= 0.25));
                }
                let mut col = column![
                    self.view_title_bar(),
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                    container(upper).width(Length::Fill).height(Length::Fill),
                ];
                if dock_t > 0.01 {
                    let dock_height = (72.0 * dock_t).max(1.0);
                    let dock_content: Element<'_, Message> = if dock_t >= 0.45 {
                        self.view_player_bar(dock_height)
                    } else {
                        container(Space::new().height(dock_height).width(Length::Fill))
                            .style(theme::floating_dock)
                            .into()
                    };
                    col = col
                        .push(
                            container(Space::new().height(1).width(Length::Fill))
                                .style(theme::hairline_divider),
                        )
                        .push(dock_content);
                }
                col
            }
        };

        let mode = self.settings.theme;
        let frameless_max = self.is_maximized || self.is_fullscreen;
        let shell = container(shell_col.width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| theme::obsidian_shell_window(mode, frameless_max));

        let fullscreen_overlay = (self.fullscreen_now_playing && self.current_track.is_some())
            .then(|| self.view_fullscreen_now_playing());
        let onboarding_overlay = self.view_onboarding();
        let error_popover = self.view_error_popover();
        let toast_overlay = self.view_toast();
        let ctx_menu = self.view_context_menu();

        if frameless_max {
            let mut s = stack![shell];
            if let Some(fs) = fullscreen_overlay {
                s = s.push(fs);
            }
            if let Some(onb) = onboarding_overlay {
                s = s.push(onb);
            }
            if let Some(ep) = error_popover {
                s = s.push(ep);
            }
            if let Some(t) = toast_overlay {
                s = s.push(t);
            }
            if let Some(menu) = ctx_menu {
                s = s.push(menu);
            }
            return s.into();
        }

        let edge_handle = |w: Length,
                           h: Length,
                           dir: window::Direction,
                           cursor: mouse::Interaction| {
            mouse_area(Space::new().width(w).height(h))
                .on_press(Message::DragResizeWindow(dir))
                .interaction(cursor)
        };

        let resize_overlay = column![
            row![
                edge_handle(
                    Length::Fixed(10.0),
                    Length::Fixed(4.0),
                    window::Direction::NorthWest,
                    mouse::Interaction::ResizingDiagonallyDown,
                ),
                edge_handle(
                    Length::Fill,
                    Length::Fixed(4.0),
                    window::Direction::North,
                    mouse::Interaction::ResizingVertically,
                ),
                edge_handle(
                    Length::Fixed(10.0),
                    Length::Fixed(4.0),
                    window::Direction::NorthEast,
                    mouse::Interaction::ResizingDiagonallyUp,
                ),
            ]
            .height(Length::Fixed(4.0)),
            row![
                edge_handle(
                    Length::Fixed(4.0),
                    Length::Fill,
                    window::Direction::West,
                    mouse::Interaction::ResizingHorizontally,
                ),
                Space::new().width(Length::Fill).height(Length::Fill),
                edge_handle(
                    Length::Fixed(4.0),
                    Length::Fill,
                    window::Direction::East,
                    mouse::Interaction::ResizingHorizontally,
                ),
            ]
            .height(Length::Fill),
            row![
                edge_handle(
                    Length::Fixed(10.0),
                    Length::Fixed(4.0),
                    window::Direction::SouthWest,
                    mouse::Interaction::ResizingDiagonallyUp,
                ),
                edge_handle(
                    Length::Fill,
                    Length::Fixed(4.0),
                    window::Direction::South,
                    mouse::Interaction::ResizingVertically,
                ),
                edge_handle(
                    Length::Fixed(10.0),
                    Length::Fixed(4.0),
                    window::Direction::SouthEast,
                    mouse::Interaction::ResizingDiagonallyDown,
                ),
            ]
            .height(Length::Fixed(4.0)),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let mut s = stack![shell];
        if let Some(fs) = fullscreen_overlay {
            s = s.push(fs);
        }
        if let Some(onb) = onboarding_overlay {
            s = s.push(onb);
        }
        s = s.push(resize_overlay);
        if let Some(ep) = error_popover {
            s = s.push(ep);
        }
        if let Some(t) = toast_overlay {
            s = s.push(t);
        }
        if let Some(menu) = ctx_menu {
            s = s.push(menu);
        }
        s.into()
    }

    fn view_toast(&self) -> Option<Element<'_, Message>> {
        let (msg, _) = self.toast.as_ref()?;
        let toast_t = self.toast_anim.value();
        if toast_t <= 0.02 {
            return None;
        }
        let p = theme::palette(self.settings.theme);
        let dock_t = self.dock_anim.value();
        let has_bottom_dock =
            theme::theme_layout(self.settings.theme) != theme::ThemeLayout::AppleMusic
                && dock_t > 0.01;
        let bottom_pad = (if has_bottom_dock { 112.0 } else { 22.0 }) + (1.0 - toast_t) * 10.0;
        let toast_card = container(
            text(msg.as_str())
                .size(12)
                .font(FONT_MEDIUM)
                .color(p.text_primary)
                .wrapping(text::Wrapping::None),
        )
        .padding([8, 14])
        .style(theme::toast_surface);

        Some(
            container(toast_card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::End)
                .padding(iced::Padding {
                    top: 0.0,
                    right: 16.0,
                    bottom: bottom_pad,
                    left: 16.0,
                })
                .into(),
        )
    }

    fn view_context_menu(&self) -> Option<Element<'_, Message>> {
        let cm = self.context_menu.as_ref()?;
        let p = theme::palette(self.settings.theme);
        let menu_w = 252.0_f32;
        let item_h = 32.0_f32;
        let div_h = 9.0_f32;
        let pad = 6.0_f32;

        let mut items_count = 0usize;
        let mut divs_count = 0usize;
        let mut menu_col = column![].spacing(0).width(Length::Fill);

        fn push_divider<'a>(
            col: iced::widget::Column<'a, Message>,
            divs: &mut usize,
        ) -> iced::widget::Column<'a, Message> {
            *divs += 1;
            col.push(
                container(
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                )
                .padding([4, 8])
                .width(Length::Fill),
            )
        }

        fn make_item<'a>(
            p: theme::ThemePalette,
            item_h: f32,
            icon: Element<'a, Message>,
            label: impl Into<String>,
            msg: Option<Message>,
            danger: bool,
        ) -> Element<'a, Message> {
            let enabled = msg.is_some();
            let text_col = if danger {
                p.danger
            } else if enabled {
                p.text_primary
            } else {
                p.text_muted
            };
            button(
                row![
                    container(icon)
                        .width(Length::Fixed(16.0))
                        .align_x(Alignment::Center),
                    container(
                        text(label.into())
                            .size(12)
                            .font(FONT_MEDIUM)
                            .color(text_col)
                            .wrapping(text::Wrapping::None),
                    )
                    .width(Length::Fill)
                    .clip(true),
                ]
                .spacing(10)
                .height(Length::Fill)
                .align_y(Alignment::Center),
            )
            .on_press_maybe(msg)
            .style(move |t, s| theme::btn_context_menu_item(t, danger, s))
            .padding([0, 10])
            .height(Length::Fixed(item_h))
            .width(Length::Fill)
            .into()
        }

        let t_icon = |kind: IconKind, color: iced::Color| -> Element<'_, Message> {
            canvas(TransportIcon { kind, color })
                .width(Length::Fixed(13.0))
                .height(Length::Fixed(13.0))
                .into()
        };
        let u_icon = |kind: UiIconKind, color: iced::Color| -> Element<'_, Message> {
            canvas(UiIcon { kind, color })
                .width(Length::Fixed(13.0))
                .height(Length::Fixed(13.0))
                .into()
        };

        fn push_script_actions<'a>(
            mut col: iced::widget::Column<'a, Message>,
            p: theme::ThemePalette,
            item_h: f32,
            actions: &[sc_scripts::protocol::ScriptActionSpec],
            items: &mut usize,
            divs: &mut usize,
            track_id: u64,
        ) -> iced::widget::Column<'a, Message> {
            let script_actions: Vec<_> = actions
                .iter()
                .filter(|a| a.location == ActionLocation::TrackContextMenu)
                .take(8)
                .collect();
            if !script_actions.is_empty() {
                col = push_divider(col, divs);
                for action in script_actions {
                    col = col.push(make_item(
                        p,
                        item_h,
                        text("›").size(12).color(p.text_muted).into(),
                        truncate_chars(&action.label, 24),
                        Some(Message::TriggerScriptAction {
                            script_id: action.script_id.clone(),
                            action_id: action.action_id.clone(),
                            track_id: Some(track_id),
                        }),
                        false,
                    ));
                    *items += 1;
                }
            }
            col
        }

        let t = self.tr();
        match &cm.target {
            ContextMenuTarget::Track(track) => {
                let url = safe_track_url(track);
                let title = format!("SoundCloud — {}", track.title);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Play, p.accent),
                    t.ctx_play,
                    Some(Message::PlayFromActiveSource(Some(track.id), false)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::PlayNext, p.text_muted),
                    t.ctx_play_next,
                    Some(Message::PlayNextTrack(track.clone())),
                    false,
                ));
                items_count += 2;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Heart, p.text_muted),
                    t.ctx_like_sc,
                    Some(Message::OpenActionWindow(url.clone(), title.clone())),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::ExternalLink, p.text_muted),
                    t.ctx_open_sc,
                    Some(Message::OpenActionWindow(url.clone(), title)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Copy, p.text_muted),
                    t.ctx_copy_link,
                    Some(Message::CopyToClipboard(url)),
                    false,
                ));
                items_count += 3;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Block, p.danger),
                    t.ctx_block_track,
                    Some(Message::BlockTrack(track.clone())),
                    true,
                ));
                items_count += 1;
                if let Some(artist) = track.user.as_ref().filter(|u| u.id > 0) {
                    menu_col = menu_col.push(make_item(
                        p,
                        item_h,
                        u_icon(UiIconKind::Block, p.danger),
                        t.ctx_block_artist,
                        Some(Message::BlockArtist {
                            artist_id: artist.id,
                            artist_name: artist.username.clone(),
                        }),
                        true,
                    ));
                    items_count += 1;
                }
                menu_col = push_script_actions(
                    menu_col,
                    p,
                    item_h,
                    &self.script_ui.actions,
                    &mut items_count,
                    &mut divs_count,
                    track.id,
                );
            }
            ContextMenuTarget::QueueItem {
                index,
                track,
                min_movable,
                max_index,
            } => {
                let url = safe_track_url(track);
                let title = format!("SoundCloud — {}", track.title);
                let can_up = *index > *min_movable;
                let can_down = *index < *max_index;
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Play, p.accent),
                    t.ctx_play_now,
                    Some(Message::PlayTrackInQueue(*index)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::ChevronUp, p.text_muted),
                    t.ctx_move_up,
                    can_up.then(|| Message::MoveQueueItem(*index, index - 1)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::ChevronDown, p.text_muted),
                    t.ctx_move_down,
                    can_down.then(|| Message::MoveQueueItem(*index, index + 1)),
                    false,
                ));
                items_count += 3;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Heart, p.text_muted),
                    t.ctx_like_sc,
                    Some(Message::OpenActionWindow(url.clone(), title)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Copy, p.text_muted),
                    t.ctx_copy_link,
                    Some(Message::CopyToClipboard(url)),
                    false,
                ));
                items_count += 2;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::CloseSmall, p.danger),
                    t.ctx_remove_queue,
                    Some(Message::RemoveQueueItem(*index)),
                    true,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Block, p.danger),
                    t.ctx_block_track,
                    Some(Message::BlockTrack(track.clone())),
                    true,
                ));
                items_count += 2;
                if let Some(artist) = track.user.as_ref().filter(|u| u.id > 0) {
                    menu_col = menu_col.push(make_item(
                        p,
                        item_h,
                        u_icon(UiIconKind::Block, p.danger),
                        t.ctx_block_artist,
                        Some(Message::BlockArtist {
                            artist_id: artist.id,
                            artist_name: artist.username.clone(),
                        }),
                        true,
                    ));
                    items_count += 1;
                }
                menu_col = push_script_actions(
                    menu_col,
                    p,
                    item_h,
                    &self.script_ui.actions,
                    &mut items_count,
                    &mut divs_count,
                    track.id,
                );
            }
            ContextMenuTarget::HistoryTrack(track) => {
                let url = safe_track_url(track);
                let title = format!("SoundCloud — {}", track.title);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Play, p.accent),
                    t.ctx_play_again,
                    Some(Message::PlayHistoryTrack(track.clone())),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::PlayNext, p.text_muted),
                    t.ctx_play_next,
                    Some(Message::PlayNextTrack(track.clone())),
                    false,
                ));
                items_count += 2;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Heart, p.text_muted),
                    t.ctx_like_sc,
                    Some(Message::OpenActionWindow(url.clone(), title)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Copy, p.text_muted),
                    t.ctx_copy_link,
                    Some(Message::CopyToClipboard(url)),
                    false,
                ));
                items_count += 2;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Block, p.danger),
                    t.ctx_block_track,
                    Some(Message::BlockTrack(track.clone())),
                    true,
                ));
                items_count += 1;
                if let Some(artist) = track.user.as_ref().filter(|u| u.id > 0) {
                    menu_col = menu_col.push(make_item(
                        p,
                        item_h,
                        u_icon(UiIconKind::Block, p.danger),
                        t.ctx_block_artist,
                        Some(Message::BlockArtist {
                            artist_id: artist.id,
                            artist_name: artist.username.clone(),
                        }),
                        true,
                    ));
                    items_count += 1;
                }
                menu_col = push_script_actions(
                    menu_col,
                    p,
                    item_h,
                    &self.script_ui.actions,
                    &mut items_count,
                    &mut divs_count,
                    track.id,
                );
            }
            ContextMenuTarget::Playlist { id, title, url } => {
                let win_title = format!("SoundCloud — {title}");
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Play, p.accent),
                    t.ctx_play,
                    Some(Message::PlayPlaylistById(*id, false)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Shuffle, p.text_muted),
                    t.tip_shuffle,
                    Some(Message::PlayPlaylistById(*id, true)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Merge, p.text_muted),
                    t.ctx_merge_queue,
                    Some(Message::MergePlaylistPressed(*id)),
                    false,
                ));
                items_count += 3;
                menu_col = push_divider(menu_col, &mut divs_count);
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::ExternalLink, p.text_muted),
                    t.ctx_open_sc,
                    Some(Message::OpenActionWindow(url.clone(), win_title)),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::Copy, p.text_muted),
                    t.ctx_copy_link,
                    Some(Message::CopyToClipboard(url.clone())),
                    false,
                ));
                items_count += 2;
            }
            ContextMenuTarget::StatTrack {
                track_id,
                title,
                url,
            } => {
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    t_icon(IconKind::Play, p.accent),
                    t.ctx_play_now,
                    Some(Message::PlayStatTrack {
                        track_id: *track_id,
                        play_next: false,
                    }),
                    false,
                ));
                menu_col = menu_col.push(make_item(
                    p,
                    item_h,
                    u_icon(UiIconKind::PlayNext, p.text_muted),
                    t.ctx_play_next,
                    Some(Message::PlayStatTrack {
                        track_id: *track_id,
                        play_next: true,
                    }),
                    false,
                ));
                items_count += 2;
                if let Some(u) = url {
                    let win_title = format!("SoundCloud — {title}");
                    menu_col = push_divider(menu_col, &mut divs_count);
                    menu_col = menu_col.push(make_item(
                        p,
                        item_h,
                        t_icon(IconKind::Heart, p.text_muted),
                        t.ctx_like_sc,
                        Some(Message::OpenActionWindow(u.clone(), win_title)),
                        false,
                    ));
                    menu_col = menu_col.push(make_item(
                        p,
                        item_h,
                        u_icon(UiIconKind::Copy, p.text_muted),
                        t.ctx_copy_link,
                        Some(Message::CopyToClipboard(u.clone())),
                        false,
                    ));
                    items_count += 2;
                }
            }
        }

        let menu_h = pad * 2.0 + items_count as f32 * item_h + divs_count as f32 * div_h;
        let x = cm
            .pos
            .x
            .clamp(10.0, (self.window_size.width - menu_w - 10.0).max(10.0));
        let y = cm
            .pos
            .y
            .clamp(10.0, (self.window_size.height - menu_h - 10.0).max(10.0));

        let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::CloseContextMenu)
            .on_right_press(Message::CloseContextMenu);

        let popover = container(
            container(menu_col)
                .width(Length::Fixed(menu_w))
                .padding(pad)
                .style(theme::context_menu_surface),
        )
        .padding(iced::Padding {
            top: y,
            left: x,
            right: 0.0,
            bottom: 0.0,
        })
        .width(Length::Fill)
        .height(Length::Fill);

        Some(stack![backdrop, popover].into())
    }

    fn sync_script_ui_snapshot(&mut self) {
        self.script_ui = self.script_manager.ui_snapshot();
        if let Some(owner) = self.script_palette_owner.as_deref()
            && owner != "companion-api"
            && (!self.settings.scripts_enabled
                || !self
                    .script_ui
                    .scripts
                    .iter()
                    .any(|s| s.manifest.id == owner && s.running))
        {
            theme::set_palette_override(None);
            self.script_palette_owner = None;
        }
        self.last_logged_script_errors.retain(|id, _| {
            self.script_ui
                .scripts
                .iter()
                .any(|s| s.manifest.id == *id && s.error.is_some())
        });
        for info in &self.script_ui.scripts {
            if let Some(err) = info.error.as_deref() {
                let already_logged = self
                    .last_logged_script_errors
                    .get(&info.manifest.id)
                    .map(String::as_str)
                    == Some(err);
                if !already_logged {
                    self.last_logged_script_errors
                        .insert(info.manifest.id.clone(), err.to_string());
                    crate::diagnostics::error("scripts", format!("{}: {err}", info.manifest.id));
                }
            }
        }
    }

    fn view_error_popover(&self) -> Option<Element<'_, Message>> {
        if !self.error_popover_open {
            return None;
        }
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let entries = crate::diagnostics::recent_errors_since(self.acknowledged_error_count, 12);
        let stream_notice_fallback = if entries.is_empty() {
            match &self.playback_notice {
                Some(PlaybackNotice::StreamError { track, message }) => {
                    Some((track.title.clone(), message.clone()))
                }
                _ => None,
            }
        } else {
            None
        };
        let unseen_count = crate::diagnostics::error_count()
            .saturating_sub(self.acknowledged_error_count)
            .max(u64::from(stream_notice_fallback.is_some()));
        let card_w = 368.0_f32.min((self.window_size.width - 24.0).max(240.0));
        let make_divider = || {
            container(Space::new().height(1).width(Length::Fill)).style(theme::hairline_divider)
        };

        let mut header_row = row![
            canvas(UiIcon {
                kind: UiIconKind::Alert,
                color: p.danger,
            })
            .width(Length::Fixed(14.0))
            .height(Length::Fixed(14.0)),
            text(t.tip_errors)
                .size(12)
                .font(FONT_SEMIBOLD)
                .color(p.text_primary),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if unseen_count > 0 {
            header_row = header_row.push(
                text(format!("· {unseen_count}"))
                    .size(11)
                    .color(p.text_muted),
            );
        }
        header_row = header_row
            .push(Space::new().width(Length::Fill))
            .push(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::CloseSmall,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .on_press(Message::CloseErrorPopover)
                .style(move |th, s| theme::btn_ghost(th, false, s))
                .padding([4, 5]),
            );
        let header = container(header_row)
            .padding([10, 12])
            .width(Length::Fill);

        let mut list_col = column![].spacing(0).width(Length::Fill);
        if !entries.is_empty() {
            for (i, entry) in entries.iter().enumerate() {
                if i > 0 {
                    list_col = list_col.push(make_divider());
                }
                list_col = list_col.push(
                    container(
                        column![
                            row![
                                text(format!("[{}]", entry.category))
                                    .size(10)
                                    .font(FONT_SEMIBOLD)
                                    .color(p.danger),
                                Space::new().width(Length::Fill),
                                text(format!("+{}", entry.elapsed))
                                    .size(10)
                                    .color(p.text_muted),
                            ]
                            .align_y(Alignment::Center),
                            text(truncate_chars(&entry.message, 220))
                                .size(11)
                                .color(p.text_primary),
                        ]
                        .spacing(3),
                    )
                    .padding([8, 12])
                    .width(Length::Fill),
                );
            }
        } else if let Some((title, msg)) = stream_notice_fallback {
            list_col = list_col.push(
                container(
                    column![
                        text("[playback]")
                            .size(10)
                            .font(FONT_SEMIBOLD)
                            .color(p.danger),
                        text(truncate_chars(&format!("{title}: {msg}"), 220))
                            .size(11)
                            .color(p.text_primary),
                    ]
                    .spacing(3),
                )
                .padding([8, 12])
                .width(Length::Fill),
            );
        } else {
            list_col = list_col.push(
                container(text(t.err_panel_empty).size(11).color(p.text_muted))
                    .padding([14, 12])
                    .width(Length::Fill),
            );
        }

        let body = container(scrollable(list_col).style(theme::scrollable_style))
            .max_height(220.0)
            .width(Length::Fill);

        let footer = container(
            row![
                button(text(t.btn_copy_report).size(11).font(FONT_MEDIUM))
                    .on_press(Message::CopyDiagnosticReport)
                    .style(theme::btn_subtle)
                    .padding([5, 10]),
                button(text(t.btn_open_logs).size(11).font(FONT_MEDIUM))
                    .on_press(Message::OpenLogsFolder)
                    .style(theme::btn_subtle)
                    .padding([5, 10]),
                Space::new().width(Length::Fill),
                button(text(t.btn_dismiss).size(11).font(FONT_MEDIUM))
                    .on_press(Message::AcknowledgeErrors)
                    .style(move |th, s| theme::btn_ghost(th, false, s))
                    .padding([5, 8]),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([8, 10])
        .width(Length::Fill);

        let card = mouse_area(
            container(column![header, make_divider(), body, make_divider(), footer])
                .width(Length::Fixed(card_w))
                .style(theme::context_menu_surface),
        )
        .on_press(Message::IgnoreOverlayClick);

        let backdrop = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::CloseErrorPopover)
            .on_right_press(Message::CloseErrorPopover);

        let top_chrome_h =
            if theme::theme_layout(self.settings.theme) == theme::ThemeLayout::AppleMusic {
                55.0
            } else {
                43.0
            };
        let popover = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::Start)
            .padding(iced::Padding {
                top: top_chrome_h + 5.0,
                right: 14.0,
                bottom: 14.0,
                left: 14.0,
            });

        Some(stack![backdrop, popover].into())
    }

    fn view_onboarding(&self) -> Option<Element<'_, Message>> {
        if !self.onboarding_open {
            return None;
        }
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let accent = theme::accent_color(self.settings.theme);
        let card_w = 760.0_f32.min((self.window_size.width - 36.0).max(460.0));
        let card_max_h = (self.window_size.height - 86.0).max(360.0);

        let make_divider = || {
            container(Space::new().height(1).width(Length::Fill)).style(theme::hairline_divider)
        };

        let step_tab = |step: OnboardingStep, num: &'static str, label: &'static str| {
            let active = self.onboarding_step == step;
            button(
                text(format!("{num} · {label}"))
                    .size(11)
                    .font(if active { FONT_SEMIBOLD } else { FONT_MEDIUM })
                    .wrapping(text::Wrapping::None),
            )
            .on_press(Message::OnboardingSetStep(step))
            .style(move |th, s| theme::btn_segment(th, active, s))
            .padding([5, 10])
        };

        let header = container(
            row![
                row![
                    image(brand_logo_handle())
                        .width(22)
                        .height(22)
                        .border_radius(5.0)
                        .content_fit(ContentFit::Contain),
                    text("True Shuffle")
                        .size(13)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_primary)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                Space::new().width(Length::Fill),
                container(
                    row![
                        step_tab(OnboardingStep::Appearance, "1", t.onb_step_appearance),
                        step_tab(OnboardingStep::DjVoice, "2", t.onb_step_dj),
                        step_tab(OnboardingStep::Account, "3", t.onb_step_account),
                    ]
                    .spacing(2),
                )
                .padding(3)
                .style(theme::segmented_track),
                Space::new().width(Length::Fill),
                button(
                    text(t.onb_skip_setup)
                        .size(11)
                        .font(FONT_MEDIUM)
                        .wrapping(text::Wrapping::None),
                )
                .on_press(Message::OnboardingFinish)
                .style(move |th, s| theme::btn_ghost(th, false, s))
                .padding([5, 10]),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([14, 22])
        .width(Length::Fill);

        let body_content: Element<'_, Message> = match self.onboarding_step {
            OnboardingStep::Appearance => {
                let mut theme_grid = row![].spacing(10).align_y(Alignment::Center);

                for &mode in ThemeMode::all() {
                    let tp = theme::preview_palette(mode);
                    let card_layout = theme::theme_layout(mode);
                    let selected = self.settings.theme == mode;

                    let mini_chrome: Element<'_, Message> = match card_layout {
                        theme::ThemeLayout::LiquidGlass => {
                            container(
                                column![
                                    row![
                                        container(
                                            column![
                                                container(Space::new().width(14).height(2.5))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.text_muted.into()),
                                                        border: iced::Border {
                                                            radius: 1.5.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                                container(Space::new().width(10).height(2.5))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.overlay(0.28).into()),
                                                        border: iced::Border {
                                                            radius: 1.5.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                            ]
                                            .spacing(3)
                                            .padding([5, 5]),
                                        )
                                        .width(Length::Fixed(26.0))
                                        .height(Length::Fill)
                                        .style(move |_| container::Style {
                                            background: Some(
                                                iced::Color { r: 0.14, g: 0.24, b: 0.42, a: 0.56 }
                                                    .into(),
                                            ),
                                            border: iced::Border {
                                                color: iced::Color {
                                                    r: 0.86,
                                                    g: 0.94,
                                                    b: 1.0,
                                                    a: 0.30,
                                                },
                                                width: 1.0,
                                                radius: 4.0.into(),
                                            },
                                            ..Default::default()
                                        }),
                                        container(
                                            column![
                                                container(Space::new().width(42).height(3.5))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.accent.into()),
                                                        border: iced::Border {
                                                            radius: 2.0.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                                container(Space::new().width(60).height(3))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.text_primary.into()),
                                                        border: iced::Border {
                                                            radius: 1.5.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                            ]
                                            .spacing(4)
                                            .padding([6, 7]),
                                        )
                                        .width(Length::Fill)
                                        .height(Length::Fill)
                                        .style(move |_| container::Style {
                                            background: Some(
                                                iced::Color { r: 0.10, g: 0.18, b: 0.32, a: 0.48 }
                                                    .into(),
                                            ),
                                            border: iced::Border {
                                                color: iced::Color {
                                                    r: 0.86,
                                                    g: 0.94,
                                                    b: 1.0,
                                                    a: 0.28,
                                                },
                                                width: 1.0,
                                                radius: 4.0.into(),
                                            },
                                            ..Default::default()
                                        }),
                                    ]
                                    .spacing(4)
                                    .height(Length::Fill),
                                    container(
                                        row![
                                            Space::new().width(Length::Fill),
                                            container(Space::new().width(6).height(6)).style(
                                                move |_| container::Style {
                                                    background: Some(tp.play_cta_bg.into()),
                                                    border: iced::Border {
                                                        radius: 3.0.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                },
                                            ),
                                            Space::new().width(Length::Fill),
                                        ]
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fixed(9.0))
                                    .style(move |_| container::Style {
                                        background: Some(
                                            iced::Color { r: 0.16, g: 0.26, b: 0.44, a: 0.70 }
                                                .into(),
                                        ),
                                        border: iced::Border {
                                            color: iced::Color {
                                                r: 0.88,
                                                g: 0.95,
                                                b: 1.0,
                                                a: 0.34,
                                            },
                                            width: 1.0,
                                            radius: 4.5.into(),
                                        },
                                        ..Default::default()
                                    }),
                                ]
                                .spacing(3)
                                .padding(3),
                            )
                            .width(Length::Fill)
                            .height(Length::Fixed(44.0))
                            .clip(true)
                            .style(move |_| container::Style {
                                background: Some(
                                    iced::Color { r: 0.05, g: 0.12, b: 0.24, a: 0.95 }.into(),
                                ),
                                border: iced::Border {
                                    color: tp.border_strong,
                                    width: 1.0,
                                    radius: 5.0.into(),
                                },
                                ..Default::default()
                            })
                            .into()
                        }
                        theme::ThemeLayout::AppleMusic => {
                            container(
                                column![
                                    container(
                                        row![
                                            container(Space::new().width(6).height(6)).style(
                                                move |_| container::Style {
                                                    background: Some(tp.text_muted.into()),
                                                    border: iced::Border {
                                                        radius: 3.0.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                },
                                            ),
                                            Space::new().width(Length::Fill),
                                            container(Space::new().width(54).height(6)).style(
                                                move |_| container::Style {
                                                    background: Some(
                                                        iced::Color::from_rgb8(0x2d, 0x2d, 0x32)
                                                            .into(),
                                                    ),
                                                    border: iced::Border {
                                                        color: iced::Color {
                                                            r: 1.0,
                                                            g: 1.0,
                                                            b: 1.0,
                                                            a: 0.14,
                                                        },
                                                        width: 1.0,
                                                        radius: 2.5.into(),
                                                    },
                                                    ..Default::default()
                                                },
                                            ),
                                            Space::new().width(Length::Fill),
                                            container(Space::new().width(10).height(3)).style(
                                                move |_| container::Style {
                                                    background: Some(tp.text_muted.into()),
                                                    border: iced::Border {
                                                        radius: 1.5.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                },
                                            ),
                                        ]
                                        .padding([0, 6])
                                        .align_y(Alignment::Center),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fixed(13.0))
                                    .style(move |_| container::Style {
                                        background: Some(tp.bg_island.into()),
                                        ..Default::default()
                                    }),
                                    row![
                                        container(
                                            column![
                                                container(Space::new().width(20).height(5))
                                                    .style(move |_| container::Style {
                                                        background: Some(
                                                            iced::Color { a: 0.25, ..tp.accent }
                                                                .into(),
                                                        ),
                                                        border: iced::Border {
                                                            radius: 2.0.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                                container(Space::new().width(16).height(3))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.overlay(0.22).into()),
                                                        border: iced::Border {
                                                            radius: 1.5.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                            ]
                                            .spacing(3)
                                            .padding([6, 5]),
                                        )
                                        .width(Length::Fixed(30.0))
                                        .height(Length::Fill)
                                        .style(move |_| container::Style {
                                            background: Some(tp.bg_surface.into()),
                                            ..Default::default()
                                        }),
                                        container(
                                            column![
                                                row![
                                                    container(Space::new().width(26).height(7))
                                                        .style(move |_| container::Style {
                                                            background: Some(tp.accent.into()),
                                                            border: iced::Border {
                                                                radius: 2.5.into(),
                                                                ..Default::default()
                                                            },
                                                            ..Default::default()
                                                        }),
                                                    container(Space::new().width(20).height(7))
                                                        .style(move |_| container::Style {
                                                            background: Some(
                                                                tp.bg_elevated.into(),
                                                            ),
                                                            border: iced::Border {
                                                                radius: 2.5.into(),
                                                                ..Default::default()
                                                            },
                                                            ..Default::default()
                                                        }),
                                                ]
                                                .spacing(4),
                                                container(Space::new().width(56).height(3))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.text_muted.into()),
                                                        border: iced::Border {
                                                            radius: 1.5.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                            ]
                                            .spacing(5)
                                            .padding([8, 7]),
                                        )
                                        .width(Length::Fill)
                                        .height(Length::Fill)
                                        .style(move |_| container::Style {
                                            background: Some(tp.bg_island.into()),
                                            ..Default::default()
                                        }),
                                    ]
                                    .spacing(1)
                                    .height(Length::Fill),
                                ]
                                .spacing(0),
                            )
                            .width(Length::Fill)
                            .height(Length::Fixed(44.0))
                            .clip(true)
                            .style(move |_| container::Style {
                                background: Some(tp.bg_base.into()),
                                border: iced::Border {
                                    color: tp.border_strong,
                                    width: 1.0,
                                    radius: 5.0.into(),
                                },
                                ..Default::default()
                            })
                            .into()
                        }
                        theme::ThemeLayout::Spotify => {
                            container(
                                row![
                                    container(
                                        column![
                                            container(Space::new().width(14).height(3))
                                                .style(move |_| container::Style {
                                                    background: Some(tp.text_muted.into()),
                                                    border: iced::Border {
                                                        radius: 1.5.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                }),
                                            container(Space::new().width(10).height(3))
                                                .style(move |_| container::Style {
                                                    background: Some(tp.overlay(0.28).into()),
                                                    border: iced::Border {
                                                        radius: 1.5.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                }),
                                        ]
                                        .spacing(4)
                                        .padding([7, 5]),
                                    )
                                    .width(Length::Fixed(26.0))
                                    .height(Length::Fill)
                                    .style(move |_| container::Style {
                                        background: Some(tp.bg_island.into()),
                                        border: iced::Border {
                                            radius: 4.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                                    container(
                                        column![
                                            row![
                                                container(Space::new().width(10).height(10)).style(
                                                    move |_| container::Style {
                                                        background: Some(tp.play_cta_bg.into()),
                                                        border: iced::Border {
                                                            radius: 5.0.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    },
                                                ),
                                                container(Space::new().width(36).height(4)).style(
                                                    move |_| container::Style {
                                                        background: Some(tp.text_primary.into()),
                                                        border: iced::Border {
                                                            radius: 2.0.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    },
                                                ),
                                            ]
                                            .spacing(5)
                                            .align_y(Alignment::Center),
                                            container(Space::new().width(54).height(3)).style(
                                                move |_| container::Style {
                                                    background: Some(tp.text_muted.into()),
                                                    border: iced::Border {
                                                        radius: 1.5.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                },
                                            ),
                                        ]
                                        .spacing(5)
                                        .padding([8, 7]),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fill)
                                    .style(move |_| container::Style {
                                        background: Some(tp.bg_island.into()),
                                        border: iced::Border {
                                            radius: 4.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                                ]
                                .spacing(3)
                                .padding(3),
                            )
                            .width(Length::Fill)
                            .height(Length::Fixed(44.0))
                            .clip(true)
                            .style(move |_| container::Style {
                                background: Some(tp.bg_base.into()),
                                border: iced::Border {
                                    color: tp.border_strong,
                                    width: 1.0,
                                    radius: 5.0.into(),
                                },
                                ..Default::default()
                            })
                            .into()
                        }
                        theme::ThemeLayout::StudioMatte => {
                            container(
                                row![
                                    container(
                                        column![
                                            container(Space::new().width(16).height(3))
                                                .style(move |_| container::Style {
                                                    background: Some(tp.text_muted.into()),
                                                    border: iced::Border {
                                                        radius: 1.5.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                }),
                                            container(Space::new().width(12).height(3))
                                                .style(move |_| container::Style {
                                                    background: Some(tp.overlay(0.28).into()),
                                                    border: iced::Border {
                                                        radius: 1.5.into(),
                                                        ..Default::default()
                                                    },
                                                    ..Default::default()
                                                }),
                                        ]
                                        .spacing(4)
                                        .padding([7, 6]),
                                    )
                                    .width(Length::Fixed(30.0))
                                    .height(Length::Fill)
                                    .style(move |_| container::Style {
                                        background: Some(tp.bg_surface.into()),
                                        ..Default::default()
                                    }),
                                    container(
                                        column![
                                            container(
                                                row![
                                                    container(Space::new().width(28).height(4))
                                                        .style(move |_| container::Style {
                                                            background: Some(tp.accent.into()),
                                                            border: iced::Border {
                                                                radius: 2.0.into(),
                                                                ..Default::default()
                                                            },
                                                            ..Default::default()
                                                        }),
                                                    Space::new().width(Length::Fill),
                                                    container(Space::new().width(10).height(10))
                                                        .style(move |_| container::Style {
                                                            background: Some(tp.play_cta_bg.into()),
                                                            border: iced::Border {
                                                                radius: 5.0.into(),
                                                                ..Default::default()
                                                            },
                                                            ..Default::default()
                                                        }),
                                                ]
                                                .padding([0, 7])
                                                .align_y(Alignment::Center),
                                            )
                                            .width(Length::Fill)
                                            .height(Length::Fixed(18.0))
                                            .style(move |_| container::Style {
                                                background: Some(tp.bg_top_tint.into()),
                                                ..Default::default()
                                            }),
                                            column![
                                                container(Space::new().width(64).height(4))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.text_primary.into()),
                                                        border: iced::Border {
                                                            radius: 2.0.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                                container(Space::new().width(42).height(3))
                                                    .style(move |_| container::Style {
                                                        background: Some(tp.text_muted.into()),
                                                        border: iced::Border {
                                                            radius: 1.5.into(),
                                                            ..Default::default()
                                                        },
                                                        ..Default::default()
                                                    }),
                                            ]
                                            .spacing(4)
                                            .padding([6, 7]),
                                        ]
                                        .spacing(0),
                                    )
                                    .width(Length::Fill)
                                    .height(Length::Fill)
                                    .style(move |_| container::Style {
                                        background: Some(tp.bg_island.into()),
                                        ..Default::default()
                                    }),
                                ]
                                .spacing(0),
                            )
                            .width(Length::Fill)
                            .height(Length::Fixed(44.0))
                            .clip(true)
                            .style(move |_| container::Style {
                                background: Some(tp.bg_base.into()),
                                border: iced::Border {
                                    color: tp.border_strong,
                                    width: 1.0,
                                    radius: 5.0.into(),
                                },
                                ..Default::default()
                            })
                            .into()
                        }
                    };

                    let mut meta_row = row![
                        text(mode.display_name())
                            .size(11.5)
                            .font(if selected { FONT_SEMIBOLD } else { FONT_MEDIUM })
                            .color(p.text_primary)
                            .wrapping(text::Wrapping::None),
                        Space::new().width(Length::Fill),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center);

                    if tp.is_glass {
                        meta_row = meta_row.push(
                            container(
                                text(t.onb_tag_glass)
                                    .size(9.5)
                                    .font(FONT_MEDIUM)
                                    .color(tp.accent),
                            )
                            .padding([1, 5])
                            .style(move |_| container::Style {
                                background: Some(iced::Color { a: 0.16, ..tp.accent }.into()),
                                border: iced::Border {
                                    color: iced::Color { a: 0.35, ..tp.accent },
                                    width: 1.0,
                                    radius: 999.0.into(),
                                },
                                ..Default::default()
                            }),
                        );
                    } else if tp.is_light {
                        meta_row = meta_row.push(
                            container(
                                text(t.onb_tag_light)
                                    .size(9.5)
                                    .font(FONT_MEDIUM)
                                    .color(p.text_muted),
                            )
                            .padding([1, 5])
                            .style(move |_| container::Style {
                                background: Some(p.overlay(0.08).into()),
                                border: iced::Border {
                                    color: p.border_subtle,
                                    width: 1.0,
                                    radius: 999.0.into(),
                                },
                                ..Default::default()
                            }),
                        );
                    }

                    if selected {
                        meta_row = meta_row.push(
                            container(Space::new().width(6).height(6)).style(move |_| {
                                container::Style {
                                    background: Some(accent.into()),
                                    border: iced::Border {
                                        radius: 3.0.into(),
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                }
                            }),
                        );
                    }

                    theme_grid = theme_grid.push(
                        button(column![mini_chrome, meta_row].spacing(7))
                            .on_press(Message::SelectTheme(mode))
                            .style(move |th, s| theme::btn_onboarding_card(th, selected, s))
                            .width(Length::Fixed(166.0))
                            .padding([8, 8]),
                    );
                }

                column![
                    column![
                        text(t.onb_welcome_title)
                            .size(22)
                            .font(FONT_BOLD)
                            .color(p.text_primary),
                        text(t.onb_welcome_subtitle)
                            .size(12.5)
                            .color(p.text_muted),
                    ]
                    .spacing(4),
                    container(
                        row![
                            text(t.lbl_language)
                                .size(12.5)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary)
                                .width(Length::Fill),
                            pick_list(
                                AppLanguage::all(),
                                Some(self.settings.language),
                                Message::SelectLanguage,
                            )
                            .width(Length::Fixed(210.0))
                            .padding([6, 12])
                            .text_size(12)
                            .style(theme::pick_list_style)
                            .menu_style(theme::pick_list_menu_style),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 14])
                    .width(Length::Fill)
                    .style(theme::settings_group),
                    column![
                        text(t.onb_choose_theme)
                            .size(11.5)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_muted),
                        theme_grid.wrap().vertical_spacing(10.0),
                    ]
                    .spacing(10),
                ]
                .spacing(18)
                .into()
            }
            OnboardingStep::DjVoice => {
                let mut tier_row = row![].spacing(10).width(Length::Fill);
                for &mdl in DjVoiceModel::all() {
                    let selected = self.settings.dj_voice_model == mdl;
                    let (short_title, tier_hint) = match mdl {
                        DjVoiceModel::UltraStudio => ("Ultra · 44kHz", t.onb_dj_tier_ultra),
                        DjVoiceModel::StudioHd => ("Balanced · HD", t.onb_dj_tier_balanced),
                        DjVoiceModel::FastLite => ("Lite · Fast", t.onb_dj_tier_lite),
                    };
                    tier_row = tier_row.push(
                        button(
                            column![
                                row![
                                    text(short_title)
                                        .size(13)
                                        .font(FONT_SEMIBOLD)
                                        .color(p.text_primary),
                                    Space::new().width(Length::Fill),
                                    container(Space::new().width(8).height(8)).style(move |_| {
                                        container::Style {
                                            background: Some(
                                                if selected {
                                                    accent
                                                } else {
                                                    p.overlay(0.14)
                                                }
                                                .into(),
                                            ),
                                            border: iced::Border {
                                                radius: 4.0.into(),
                                                ..Default::default()
                                            },
                                            ..Default::default()
                                        }
                                    }),
                                ]
                                .align_y(Alignment::Center),
                                text(tier_hint).size(11).color(p.text_muted),
                            ]
                            .spacing(5),
                        )
                        .on_press(Message::OnboardingSelectDjModel(mdl))
                        .style(move |th, s| theme::btn_onboarding_card(th, selected, s))
                        .width(Length::FillPortion(1))
                        .padding([12, 14]),
                    );
                }

                let status_card_content: Element<'_, Message> = if !self.settings.dj_voice_enabled {
                    row![
                        column![
                            text(self.settings.dj_voice_model.label())
                                .size(13)
                                .font(FONT_SEMIBOLD)
                                .color(p.text_primary),
                            text(self.settings.dj_voice_model.subtitle())
                                .size(11)
                                .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(
                            text(t.onb_dj_enable_download)
                                .size(12)
                                .font(FONT_SEMIBOLD),
                        )
                        .on_press(Message::OnboardingEnableDjVoice)
                        .style(theme::btn_pill_accent)
                        .padding([8, 16]),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .into()
                } else {
                    let detail_block: Element<'_, Message> = match &self.dj_voice_status {
                        DjVoiceStatus::Off => text(t.voice_stopped)
                            .size(12)
                            .color(p.text_muted)
                            .into(),
                        DjVoiceStatus::Starting => text(t.voice_starting)
                            .size(12)
                            .color(p.text_muted)
                            .into(),
                        DjVoiceStatus::Loading { detail } => {
                            text(detail.as_str()).size(12).color(p.text_muted).into()
                        }
                        DjVoiceStatus::Downloading { progress, detail } => {
                            let frac = (*progress as f32 / 100.0).clamp(0.0, 1.0);
                            let filled_pct = (frac * 100.0).round() as u16;
                            let empty_pct = 100_u16.saturating_sub(filled_pct);
                            let mut bar_row = row![
                                container(Space::new().height(4).width(Length::Fill))
                                    .width(Length::FillPortion(filled_pct.max(1)))
                                    .style(move |_| container::Style {
                                        background: Some(accent.into()),
                                        border: iced::Border {
                                            radius: 2.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                            ]
                            .width(Length::Fill);
                            if empty_pct > 0 {
                                bar_row = bar_row.push(
                                    Space::new()
                                        .height(4)
                                        .width(Length::FillPortion(empty_pct)),
                                );
                            }
                            column![
                                text(format!("{detail} ({progress}%)"))
                                    .size(12)
                                    .font(FONT_MEDIUM)
                                    .color(p.text_primary),
                                container(bar_row)
                                    .width(Length::Fill)
                                    .height(Length::Fixed(4.0))
                                    .style(move |_| container::Style {
                                        background: Some(p.bg_base.into()),
                                        border: iced::Border {
                                            radius: 2.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                                text(t.onb_dj_bg_hint).size(11).color(p.text_muted),
                            ]
                            .spacing(6)
                            .into()
                        }
                        DjVoiceStatus::Ready { detail } => row![
                            text(detail.as_str())
                                .size(12)
                                .font(FONT_MEDIUM)
                                .color(p.success)
                                .width(Length::Fill),
                            button(text(t.btn_test_voice).size(11.5).font(FONT_MEDIUM))
                                .on_press(Message::PreviewDjVoice)
                                .style(theme::btn_subtle)
                                .padding([6, 12]),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center)
                        .into(),
                        DjVoiceStatus::Error(err) => row![
                            text(err.as_str())
                                .size(11.5)
                                .color(p.danger)
                                .width(Length::Fill),
                            button(text(t.notice_retry).size(11.5).font(FONT_MEDIUM))
                                .on_press(Message::OnboardingEnableDjVoice)
                                .style(theme::btn_subtle)
                                .padding([6, 12]),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center)
                        .into(),
                    };

                    column![
                        detail_block,
                        row![
                            Space::new().width(Length::Fill),
                            button(text(t.onb_dj_disable).size(11).font(FONT_MEDIUM))
                                .on_press(Message::ToggleDjVoiceEnabled)
                                .style(move |th, s| theme::btn_ghost(th, false, s))
                                .padding([4, 9]),
                        ],
                    ]
                    .spacing(8)
                    .into()
                };

                column![
                    column![
                        text(t.onb_dj_title)
                            .size(22)
                            .font(FONT_BOLD)
                            .color(p.text_primary),
                        text(t.onb_dj_subtitle).size(12.5).color(p.text_muted),
                    ]
                    .spacing(4),
                    tier_row,
                    container(
                        row![
                            text(t.lbl_host_voice)
                                .size(12.5)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary)
                                .width(Length::Fill),
                            pick_list(
                                DjVoiceId::all(),
                                Some(self.settings.dj_voice_id),
                                Message::SelectDjVoiceId,
                            )
                            .width(Length::Fixed(240.0))
                            .padding([6, 12])
                            .text_size(12)
                            .style(theme::pick_list_style)
                            .menu_style(theme::pick_list_menu_style),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 14])
                    .width(Length::Fill)
                    .style(theme::settings_group),
                    container(status_card_content)
                        .padding([14, 16])
                        .width(Length::Fill)
                        .style(theme::settings_group),
                    text(t.onb_dj_skip_hint).size(11.5).color(p.text_muted),
                ]
                .spacing(16)
                .into()
            }
            OnboardingStep::Account => {
                let account_card: Element<'_, Message> = if let Some(me) = &self.me {
                    let avatar: Element<'_, Message> = if let Some(raw) = me.avatar_url.as_deref()
                        && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
                    {
                        image(handle.clone())
                            .width(50)
                            .height(50)
                            .border_radius(25.0)
                            .content_fit(ContentFit::Cover)
                            .into()
                    } else {
                        container(
                            text(artwork_monogram(&me.username))
                                .size(18)
                                .font(FONT_SEMIBOLD)
                                .color(p.on_accent),
                        )
                        .width(Length::Fixed(50.0))
                        .height(Length::Fixed(50.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_| container::Style {
                            background: Some(accent.into()),
                            border: iced::Border {
                                radius: 25.0.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        })
                        .into()
                    };
                    container(
                        row![
                            avatar,
                            column![
                                text(&me.username)
                                    .size(16)
                                    .font(FONT_SEMIBOLD)
                                    .color(p.text_primary),
                                text(t.account_connected)
                                    .size(12)
                                    .font(FONT_MEDIUM)
                                    .color(p.success),
                                text(t.onb_connected_syncing)
                                    .size(11.5)
                                    .color(p.text_muted),
                            ]
                            .spacing(3)
                            .width(Length::Fill),
                        ]
                        .spacing(14)
                        .align_y(Alignment::Center),
                    )
                    .padding([18, 20])
                    .width(Length::Fill)
                    .style(theme::settings_group)
                    .into()
                } else {
                    let sign_in_label = if self.sign_in_in_flight {
                        t.onb_signing_in
                    } else {
                        t.btn_sign_in
                    };
                    let mut card_col = column![
                        row![
                            container(
                                canvas(UiIcon {
                                    kind: UiIconKind::User,
                                    color: p.text_muted,
                                })
                                .width(Length::Fixed(22.0))
                                .height(Length::Fixed(22.0)),
                            )
                            .width(Length::Fixed(48.0))
                            .height(Length::Fixed(48.0))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(move |th| theme::avatar_ring(th, false)),
                            column![
                                text(t.account_sign_in_title)
                                    .size(15)
                                    .font(FONT_SEMIBOLD)
                                    .color(p.text_primary),
                                text(t.onb_account_benefits)
                                    .size(11.5)
                                    .color(p.text_muted),
                            ]
                            .spacing(3)
                            .width(Length::Fill),
                            button(text(sign_in_label).size(12).font(FONT_SEMIBOLD))
                                .on_press_maybe(
                                    (!self.sign_in_in_flight).then_some(Message::SignInPressed),
                                )
                                .style(theme::btn_pill_accent)
                                .padding([9, 18]),
                        ]
                        .spacing(14)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(10);
                    if let Some(err) = &self.onboarding_auth_error {
                        card_col = card_col.push(text(err.as_str()).size(11.5).color(p.danger));
                    }
                    container(card_col)
                        .padding([18, 20])
                        .width(Length::Fill)
                        .style(theme::settings_group)
                        .into()
                };

                column![
                    column![
                        text(t.onb_account_title)
                            .size(22)
                            .font(FONT_BOLD)
                            .color(p.text_primary),
                        text(t.onb_account_subtitle)
                            .size(12.5)
                            .color(p.text_muted),
                    ]
                    .spacing(4),
                    account_card,
                    text(t.onb_account_skip_hint)
                        .size(11.5)
                        .color(p.text_muted),
                ]
                .spacing(18)
                .into()
            }
        };

        let body = container(
            scrollable(
                container(body_content)
                    .padding([20, 24])
                    .width(Length::Fill),
            )
            .style(theme::scrollable_style),
        )
        .max_height((card_max_h - 118.0).max(200.0))
        .width(Length::Fill);

        let step_num_label = match self.onboarding_step {
            OnboardingStep::Appearance => "1 / 3",
            OnboardingStep::DjVoice => "2 / 3",
            OnboardingStep::Account => "3 / 3",
        };
        let back_btn: Element<'_, Message> = if self.onboarding_step != OnboardingStep::Appearance {
            button(text(t.onb_btn_back).size(12).font(FONT_MEDIUM))
                .on_press(Message::OnboardingBack)
                .style(theme::btn_subtle)
                .padding([7, 14])
                .into()
        } else {
            Space::new().width(64).into()
        };
        let primary_btn: Element<'_, Message> = match self.onboarding_step {
            OnboardingStep::Appearance => {
                button(text(t.onb_btn_next).size(12).font(FONT_SEMIBOLD))
                    .on_press(Message::OnboardingNext)
                    .style(theme::btn_pill_accent)
                    .padding([7, 18])
                    .into()
            }
            OnboardingStep::DjVoice => {
                if !self.settings.dj_voice_enabled {
                    button(text(t.onb_btn_skip_now).size(12).font(FONT_MEDIUM))
                        .on_press(Message::OnboardingNext)
                        .style(theme::btn_subtle)
                        .padding([7, 16])
                        .into()
                } else {
                    button(text(t.onb_btn_next).size(12).font(FONT_SEMIBOLD))
                        .on_press(Message::OnboardingNext)
                        .style(theme::btn_pill_accent)
                        .padding([7, 18])
                        .into()
                }
            }
            OnboardingStep::Account => {
                if self.me.is_some() {
                    button(text(t.onb_btn_start).size(12).font(FONT_SEMIBOLD))
                        .on_press(Message::OnboardingFinish)
                        .style(theme::btn_pill_accent)
                        .padding([7, 18])
                        .into()
                } else {
                    button(text(t.onb_btn_continue_guest).size(12).font(FONT_MEDIUM))
                        .on_press(Message::OnboardingFinish)
                        .style(theme::btn_subtle)
                        .padding([7, 16])
                        .into()
                }
            }
        };

        let footer = container(
            row![
                back_btn,
                Space::new().width(Length::Fill),
                text(step_num_label)
                    .size(11)
                    .font(FONT_MEDIUM)
                    .color(p.text_muted),
                Space::new().width(Length::Fill),
                primary_btn,
            ]
            .align_y(Alignment::Center),
        )
        .padding([12, 22])
        .width(Length::Fill);

        let card = mouse_area(
            container(column![header, make_divider(), body, make_divider(), footer])
                .width(Length::Fixed(card_w))
                .style(theme::onboarding_modal_surface),
        )
        .on_press(Message::IgnoreOverlayClick);

        let backdrop = mouse_area(
            container(Space::new().width(Length::Fill).height(Length::Fill))
                .style(theme::onboarding_backdrop),
        )
        .on_press(Message::IgnoreOverlayClick)
        .on_right_press(Message::IgnoreOverlayClick);

        let modal = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding([18, 18]);

        let top_chrome_h =
            if theme::theme_layout(self.settings.theme) == theme::ThemeLayout::AppleMusic {
                55.0
            } else {
                43.0
            };
        Some(
            container(stack![backdrop, modal])
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: top_chrome_h,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .into(),
        )
    }

    fn view_title_bar(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let m = self.layout_metrics();
        let crumb = match &self.active_nav {
            ActiveNav::Likes => t.nav_likes.to_string(),
            ActiveNav::Feed => t.nav_feed.to_string(),
            ActiveNav::Playlist(pid) => self
                .loaded_playlists
                .get(pid)
                .or_else(|| self.playlists.iter().find(|p| p.id == *pid))
                .map(|p| truncate_chars(&p.title, 28))
                .unwrap_or_else(|| format!("Playlist #{pid}")),
            ActiveNav::Search => t.nav_search.to_string(),
            ActiveNav::PasteUrl => t.nav_resolved_url.to_string(),
            ActiveNav::DjRadio => t.nav_dj_radio.to_string(),
            ActiveNav::Studio => t.nav_studio.to_string(),
            ActiveNav::Stats => t.nav_stats.to_string(),
            ActiveNav::Settings => t.nav_settings.to_string(),
        };

        let mut brand_row = row![
            image(brand_logo_handle())
                .width(20)
                .height(20)
                .border_radius(4.0)
                .content_fit(ContentFit::Contain),
            text("True Shuffle")
                .size(12)
                .font(FONT_SEMIBOLD)
                .color(p.text_primary)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if m.show_titlebar_crumb {
            brand_row = brand_row
                .push(text("/").size(12).color(p.text_muted))
                .push(
                    text(crumb)
                        .size(12)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                );
        }

        let left_drag = mouse_area(
            brand_row
                .padding(iced::Padding {
                    top: 0.0,
                    right: 12.0,
                    bottom: 0.0,
                    left: 18.0,
                })
                .height(Length::Fill),
        )
        .on_press(Message::DragWindow)
        .on_double_click(Message::ToggleMaximizeWindow);

        let left_spacer = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow);

        let search_ph = i18n::format_shortcut_hint(t.search_placeholder);
        let omnibar = container(
            row![
                canvas(NavIcon {
                    kind: NavIconKind::Search,
                    color: p.text_muted,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
                text_input(&search_ph, &self.omnibar_input)
                    .id(omnibar_id())
                    .on_input(Message::OmnibarChanged)
                    .on_submit(Message::OmnibarSubmitted)
                    .style(theme::omnibar_input)
                    .size(12)
                    .padding([4, 6])
                    .width(Length::Fixed(m.omnibar_w)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([2, 10])
        .style(theme::omnibar_container);

        let right_spacer = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow);

        let right_controls = self.view_top_right_controls(Vec::new());

        container(
            row![left_drag, left_spacer, omnibar, right_spacer, right_controls]
                .height(Length::Fixed(42.0))
                .width(Length::Fill)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .style(theme::titlebar_surface)
        .into()
    }

    fn view_top_right_controls<'a>(
        &'a self,
        leading: Vec<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let accent = theme::accent_color(self.settings.theme);
        let settings_active = self.active_nav == ActiveNav::Settings;

        let queue_btn = icon_tooltip(
            button(
                canvas(NavIcon {
                    kind: NavIconKind::Queue,
                    color: if self.show_queue { accent } else { p.text_muted },
                })
                .width(Length::Fixed(15.0))
                .height(Length::Fixed(15.0)),
            )
            .on_press(Message::ToggleQueuePanel)
            .style(theme::btn_icon_toggle)
            .padding([6, 7]),
            t.tip_queue_panel,
            tooltip::Position::Bottom,
        );

        let profile_btn: Element<'_, Message> = if let Some(me) = &self.me {
            let avatar_inner: Element<'_, Message> = if let Some(raw) = me.avatar_url.as_deref()
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone())
                    .width(24)
                    .height(24)
                    .border_radius(12.0)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(
                    text(artwork_monogram(&me.username))
                        .size(10)
                        .font(FONT_SEMIBOLD)
                        .color(p.on_accent),
                )
                .width(Length::Fixed(24.0))
                .height(Length::Fixed(24.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(accent.into()),
                    border: iced::Border {
                        radius: 12.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into()
            };
            let tip_label = format!("{} · {}", me.username, t.tip_account_settings);
            icon_tooltip(
                button(
                    container(avatar_inner)
                        .width(Length::Fixed(28.0))
                        .height(Length::Fixed(28.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |t| theme::avatar_ring(t, settings_active)),
                )
                .on_press(Message::SelectNav(ActiveNav::Settings))
                .style(move |t, s| theme::btn_ghost(t, false, s))
                .padding(0),
                tip_label,
                tooltip::Position::Bottom,
            )
        } else {
            icon_tooltip(
                button(
                    container(
                        canvas(UiIcon {
                            kind: UiIconKind::User,
                            color: p.text_primary,
                        })
                        .width(Length::Fixed(14.0))
                        .height(Length::Fixed(14.0)),
                    )
                    .width(Length::Fixed(28.0))
                    .height(Length::Fixed(28.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |t| theme::avatar_ring(t, false)),
                )
                .on_press(Message::SignInPressed)
                .style(move |t, s| theme::btn_ghost(t, false, s))
                .padding(0),
                t.tip_sign_in,
                tooltip::Position::Bottom,
            )
        };

        let settings_btn = icon_tooltip(
            button(
                canvas(NavIcon {
                    kind: NavIconKind::Settings,
                    color: if settings_active { accent } else { p.text_muted },
                })
                .width(Length::Fixed(16.0))
                .height(Length::Fixed(16.0)),
            )
            .on_press(Message::SelectNav(ActiveNav::Settings))
            .style(theme::btn_icon_toggle)
            .padding([6, 7]),
            t.nav_settings,
            tooltip::Position::Bottom,
        );

        let divider = container(Space::new().width(1).height(16)).style(theme::hairline_divider);

        let win_min = icon_tooltip(
            button(
                container(
                    canvas(UiIcon {
                        kind: UiIconKind::WinMinimize,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::MinimizeWindow)
            .style(theme::btn_window_control)
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(30.0))
            .padding(0),
            t.tip_minimize,
            tooltip::Position::Bottom,
        );

        let win_max = icon_tooltip(
            button(
                container(
                    canvas(UiIcon {
                        kind: if self.is_maximized {
                            UiIconKind::WinRestore
                        } else {
                            UiIconKind::WinMaximize
                        },
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleMaximizeWindow)
            .style(theme::btn_window_control)
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(30.0))
            .padding(0),
            if self.is_maximized {
                t.tip_restore
            } else {
                t.tip_maximize
            },
            tooltip::Position::Bottom,
        );

        let win_close = icon_tooltip(
            button(
                container(
                    canvas(UiIcon {
                        kind: UiIconKind::WinClose,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::CloseMainWindow)
            .style(theme::btn_window_close)
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(30.0))
            .padding(0),
            t.tip_close,
            tooltip::Position::Bottom,
        );

        let total_errors = crate::diagnostics::error_count();
        let unseen_errors = total_errors.saturating_sub(self.acknowledged_error_count);
        let stream_notice_err = match &self.playback_notice {
            Some(PlaybackNotice::StreamError { track, message }) => {
                Some(format!("{}: {}", track.title, message))
            }
            _ => None,
        };
        let show_error_indicator =
            unseen_errors > 0 || stream_notice_err.is_some() || self.error_popover_open;

        let mut right_controls = row![]
            .spacing(6)
            .align_y(Alignment::Center)
            .padding(iced::Padding {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 8.0,
            });
        for item in leading {
            right_controls = right_controls.push(item);
        }
        if show_error_indicator {
            let display_count = unseen_errors.max(u64::from(stream_notice_err.is_some()));
            let latest =
                crate::diagnostics::last_error_summary_since(self.acknowledged_error_count)
                    .or(stream_notice_err);
            let tip_text = if let Some(summary) = latest {
                format!(
                    "{display_count} {} — {}",
                    t.tip_errors,
                    truncate_chars(&summary, 84)
                )
            } else {
                t.tip_errors.to_string()
            };
            let error_btn = icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::Alert,
                        color: p.danger,
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::ToggleErrorPopover)
                .style(theme::btn_icon_toggle)
                .padding([6, 7]),
                tip_text,
                tooltip::Position::Bottom,
            );
            right_controls = right_controls.push(error_btn);
        }
        right_controls
            .push(queue_btn)
            .push(profile_btn)
            .push(settings_btn)
            .push(divider)
            .push(win_min)
            .push(win_max)
            .push(win_close)
            .into()
    }

    fn view_apple_music_top_bar(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let accent = theme::accent_color(self.settings.theme);
        let playing = self.is_playing();
        let pos_secs = self.active_position_secs();
        let dur_secs = self.active_duration_secs();
        let direct_progress = if dur_secs > 0.0 {
            (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let progress = if self.playhead_anim.is_active() {
            self.playhead_anim.value()
        } else {
            direct_progress
        };
        let shuffle_on = self.queue.shuffle_enabled();

        let left_transport = row![
            mouse_area(
                row![
                    image(brand_logo_handle())
                        .width(20)
                        .height(20)
                        .border_radius(4.0)
                        .content_fit(ContentFit::Contain),
                ]
                .padding(iced::Padding {
                    top: 0.0,
                    right: 6.0,
                    bottom: 0.0,
                    left: 14.0,
                })
                .height(Length::Fill)
                .align_y(Alignment::Center),
            )
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Shuffle,
                        color: if shuffle_on { accent } else { p.text_muted },
                    })
                    .width(Length::Fixed(13.0))
                    .height(Length::Fixed(13.0)),
                )
                .on_press(Message::ToggleShuffle)
                .style(theme::btn_icon_toggle)
                .padding([6, 6]),
                t.tip_shuffle,
                tooltip::Position::Bottom,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Prev,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(13.0))
                    .height(Length::Fixed(13.0)),
                )
                .on_press(Message::PrevPressed)
                .style(theme::btn_icon_toggle)
                .padding([6, 6]),
                t.tip_previous,
                tooltip::Position::Bottom,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: if playing {
                            IconKind::Pause
                        } else {
                            IconKind::Play
                        },
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::TogglePlayPause)
                .style(theme::btn_icon_toggle)
                .padding([6, 8]),
                if playing { t.tip_pause } else { t.tip_play },
                tooltip::Position::Bottom,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Next,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(13.0))
                    .height(Length::Fixed(13.0)),
                )
                .on_press(Message::NextPressed)
                .style(theme::btn_icon_toggle)
                .padding([6, 6]),
                t.tip_next,
                tooltip::Position::Bottom,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let left_spacer = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow);
        let right_spacer = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow);

        let lcd_w = (self.window_size.width - 520.0).clamp(220.0, 460.0);
        let lcd_inner: Element<'_, Message> = if let Some(track) = &self.current_track {
            let art: Element<'_, Message> = if let Some(raw) = track.effective_artwork_url()
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone())
                    .width(34)
                    .height(34)
                    .border_radius(4.0)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(
                    text(artwork_monogram(&track.title))
                        .size(11)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted),
                )
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
            };

            let title_max_px = (lcd_w - 140.0).max(80.0);
            let scrubber = canvas(WaveformScrubber {
                bars: &self.current_waveform,
                progress,
                reveal: self.waveform_reveal_anim.value(),
                edge_to_edge: true,
                on_seek: Message::SeekFraction,
            })
            .width(Length::Fill)
            .height(Length::Fixed(6.0));

            row![
                button(art)
                    .on_press(Message::OpenNowPlayingPanel)
                    .style(move |th, s| theme::btn_track_row(th, false, s))
                    .padding(3),
                column![
                    row![
                        text(format_duration_secs(pos_secs))
                            .size(9.5)
                            .color(p.text_muted),
                        Space::new().width(Length::Fill),
                        text(truncate_for_width(&track.title, title_max_px * 0.62, 11.5))
                            .size(11.5)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_primary)
                            .wrapping(text::Wrapping::None),
                        text("—").size(10.5).color(p.text_muted),
                        text(truncate_for_width(
                            track.artist_name(),
                            title_max_px * 0.38,
                            10.5,
                        ))
                        .size(10.5)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                        Space::new().width(Length::Fill),
                        text(format_duration_secs(dur_secs))
                            .size(9.5)
                            .color(p.text_muted),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .padding([0, 6]),
                    scrubber,
                ]
                .spacing(4)
                .width(Length::Fill),
                icon_tooltip(
                    button(
                        canvas(TransportIcon {
                            kind: IconKind::Heart,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(13.0))
                        .height(Length::Fixed(13.0)),
                    )
                    .on_press(Message::OpenActionWindow(
                        safe_track_url(track),
                        "SoundCloud True Shuffle — Like Track".to_string(),
                    ))
                    .style(move |th, s| theme::btn_ghost(th, false, s))
                    .padding([6, 7]),
                    t.tip_like_sc,
                    tooltip::Position::Bottom,
                ),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            mouse_area(
                row![
                    image(brand_logo_handle())
                        .width(16)
                        .height(16)
                        .border_radius(3.0)
                        .content_fit(ContentFit::Contain),
                    text("True Shuffle")
                        .size(12)
                        .font(FONT_MEDIUM)
                        .color(p.text_muted),
                ]
                .spacing(7)
                .align_y(Alignment::Center),
            )
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow)
            .into()
        };

        let lcd_capsule = container(lcd_inner)
            .width(Length::Fixed(lcd_w))
            .height(Length::Fixed(40.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .clip(true)
            .style(theme::apple_music_lcd_pill);

        let displayed_vol = if self.muted { 0.0 } else { self.volume_anim.value() };
        let vol_icon = if self.muted || displayed_vol <= 0.001 {
            UiIconKind::VolumeMuted
        } else if displayed_vol < 0.5 {
            UiIconKind::VolumeLow
        } else {
            UiIconKind::VolumeHigh
        };
        let mut leading: Vec<Element<'_, Message>> = vec![
            icon_tooltip(
                mouse_area(
                    button(
                        canvas(NavIcon {
                            kind: NavIconKind::Dj,
                            color: if self.settings.true_dj_enabled {
                                accent
                            } else {
                                p.text_muted
                            },
                        })
                        .width(Length::Fixed(15.0))
                        .height(Length::Fixed(15.0)),
                    )
                    .on_press(Message::DockDjPressed)
                    .style(theme::btn_icon_toggle)
                    .padding([6, 6]),
                )
                .on_right_press(Message::DockDjRightPressed),
                if self.dj_radio.is_active() {
                    format!(
                        "DJ · {} ({})",
                        self.dj_radio
                            .current_chapter()
                            .map(|c| c.kind.display_title())
                            .unwrap_or_else(|| "Live".to_string()),
                        t.dj_radio_btn_change_vibe
                    )
                } else if self.settings.true_dj_enabled {
                    format!(
                        "True DJ · {}",
                        i18n::dj_archetype_label(t, self.settings.dj_archetype)
                    )
                } else {
                    t.tip_enable_dj.to_string()
                },
                tooltip::Position::Bottom,
            )
            .into(),
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: vol_icon,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0)),
                )
                .on_press(Message::ToggleMute)
                .style(theme::btn_icon_toggle)
                .padding([6, 5]),
                if self.muted { t.tip_unmute } else { t.tip_mute },
                tooltip::Position::Bottom,
            )
            .into(),
        ];
        if self.window_size.width >= 980.0 {
            leading.push(
                slider(0.0_f32..=1.0_f32, displayed_vol, Message::VolumeChanged)
                    .step(0.01_f32)
                    .width(Length::Fixed(58.0))
                    .style(theme::slider_style)
                    .into(),
            );
        }
        let right_controls = self.view_top_right_controls(leading);

        container(
            row![
                left_transport,
                left_spacer,
                lcd_capsule,
                right_spacer,
                right_controls,
            ]
            .height(Length::Fixed(54.0))
            .width(Length::Fill)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .style(theme::apple_music_topbar_surface)
        .into()
    }

    fn view_mini_player(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let playing = self.is_playing();
        let pos_secs = self.active_position_secs();
        let dur_secs = self.active_duration_secs();
        let progress = if dur_secs > 0.0 {
            (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let art: Element<'_, Message> = if let Some(track) = &self.current_track
            && let Some(raw) = track.effective_artwork_url()
            && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
        {
            image(handle.clone())
                .width(56)
                .height(56)
                .border_radius(8.0)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            let label = self
                .current_track
                .as_ref()
                .map(|t| artwork_monogram(&t.title))
                .unwrap_or_else(|| "SC".to_string());
            container(text(label).size(16).color(p.text_muted))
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
            reveal: self.waveform_reveal_anim.value(),
            edge_to_edge: false,
            on_seek: Message::SeekFraction,
        })
        .width(Length::Fill)
        .height(Length::Fixed(18.0));

        let controls = row![
            button(
                canvas(TransportIcon {
                    kind: IconKind::Prev,
                    color: p.text_primary,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::PrevPressed)
            .style(move |t, s| theme::btn_ghost(t, false, s))
            .padding([5, 8]),
            button(
                container(
                    canvas(TransportIcon {
                        kind: if playing {
                            IconKind::Pause
                        } else {
                            IconKind::Play
                        },
                        color: p.play_cta_fg,
                    })
                    .width(Length::Fixed(13.0))
                    .height(Length::Fixed(13.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::TogglePlayPause)
            .style(theme::btn_play_primary)
            .padding(0)
            .width(Length::Fixed(28.0))
            .height(Length::Fixed(28.0)),
            button(
                canvas(TransportIcon {
                    kind: IconKind::Next,
                    color: p.text_primary,
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::NextPressed)
            .style(move |t, s| theme::btn_ghost(t, false, s))
            .padding([5, 8]),
            Space::new().width(Length::Fill),
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::Expand,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(13.0))
                    .height(Length::Fixed(13.0)),
                )
                .on_press(Message::ShowMainFromMini)
                .style(move |t, s| theme::btn_ghost(t, false, s))
                .padding([5, 6]),
                self.tr().open_main_window,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::CloseSmall,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .on_press(Message::CloseMiniWindow)
                .style(theme::btn_window_close)
                .padding([5, 6]),
                self.tr().close_mini_player,
                tooltip::Position::Top,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let mini_title = self
            .current_track
            .as_ref()
            .map(|t| truncate_for_width(&t.title, 220.0, 12.0))
            .unwrap_or_else(|| self.tr().nothing_playing.to_string());
        let mini_artist = self
            .current_track
            .as_ref()
            .map(|t| truncate_for_width(t.artist_name(), 220.0, 10.0))
            .unwrap_or_else(|| "True Shuffle".to_string());

        let body = row![
            art,
            container(
                column![
                    text(mini_title)
                        .size(12)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary)
                        .wrapping(text::Wrapping::None),
                    text(mini_artist)
                        .size(10)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                    wave,
                    controls,
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .clip(true),
        ]
        .spacing(10)
        .padding(10)
        .align_y(Alignment::Center);

        let mode = self.settings.theme;
        mouse_area(
            container(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| theme::mini_window_surface(mode)),
        )
        .on_press(Message::DragMiniWindow)
        .into()
    }

    fn view_settings(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let default_device_label = t.system_default_device.to_string();
        let accent = theme::accent_color(self.settings.theme);

        let section_header = |title: &'static str| {
            container(
                text(title)
                    .size(11)
                    .font(FONT_SEMIBOLD)
                    .color(p.text_muted)
                    .wrapping(text::Wrapping::None),
            )
            .padding(iced::Padding {
                top: 0.0,
                right: 4.0,
                bottom: 0.0,
                left: 4.0,
            })
        };

        let row_divider = || {
            container(Space::new().height(1).width(Length::Fill))
                .padding([0, 16])
                .style(theme::hairline_divider)
        };

        let switch_row = |label: &'static str, detail: &'static str, on: bool, msg: Message| {
            container(
                row![
                    column![
                        text(label)
                            .size(13)
                            .font(FONT_MEDIUM)
                            .color(p.text_primary),
                        text(detail).size(11).color(p.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    toggler(on)
                        .on_toggle(move |_| msg.clone())
                        .size(20.0)
                        .style(theme::toggler_style),
                ]
                .spacing(16)
                .align_y(Alignment::Center),
            )
            .padding([14, 18])
            .width(Length::Fill)
        };

        // Header
        let header = row![
            column![
                text(t.settings_title)
                    .size(24)
                    .font(FONT_BOLD)
                    .color(p.text_primary),
                text(t.settings_subtitle)
                    .size(12)
                    .color(p.text_muted),
            ]
            .spacing(3)
            .width(Length::Fill),
            button(text(t.btn_quit).size(12).font(FONT_MEDIUM))
                .on_press(Message::QuitApp)
                .style(theme::btn_danger)
                .padding([7, 14]),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        // Account banner
        let account_card: Element<'_, Message> = if let Some(me) = &self.me {
            let avatar: Element<'_, Message> = if let Some(raw) = me.avatar_url.as_deref()
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone())
                    .width(48)
                    .height(48)
                    .border_radius(24.0)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(
                    text(artwork_monogram(&me.username))
                        .size(18)
                        .font(FONT_SEMIBOLD)
                        .color(p.on_accent),
                )
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(accent.into()),
                    border: iced::Border {
                        radius: 24.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into()
            };
            container(
                row![
                    avatar,
                    column![
                        text(&me.username)
                            .size(15)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_primary),
                        text(t.account_connected)
                            .size(12)
                            .color(p.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(
                        row![
                            canvas(UiIcon {
                                kind: UiIconKind::SignOut,
                                color: p.text_primary,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                            text(t.btn_sign_out).size(12).font(FONT_MEDIUM),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::SignOutPressed)
                    .style(theme::btn_subtle)
                    .padding([7, 14]),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
            )
            .padding([14, 18])
            .width(Length::Fill)
            .style(theme::settings_group)
            .into()
        } else {
            container(
                row![
                    container(
                        canvas(UiIcon {
                            kind: UiIconKind::User,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(22.0))
                        .height(Length::Fixed(22.0)),
                    )
                    .width(Length::Fixed(48.0))
                    .height(Length::Fixed(48.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(move |t| theme::avatar_ring(t, false)),
                    column![
                        text(t.account_sign_in_title)
                            .size(15)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_primary),
                        text(t.account_sign_in_desc)
                            .size(12)
                            .color(p.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    button(text(t.btn_sign_in).size(12).font(FONT_SEMIBOLD))
                        .on_press(Message::SignInPressed)
                        .style(theme::btn_pill_accent)
                        .padding([8, 18]),
                ]
                .spacing(14)
                .align_y(Alignment::Center),
            )
            .padding([14, 18])
            .width(Length::Fill)
            .style(theme::settings_group)
            .into()
        };

        // Appearance group
        let tp = theme::palette(self.settings.theme);
        let active_swatches = row![
            container(Space::new().width(14).height(14)).style(move |_| container::Style {
                background: Some(tp.bg_base.into()),
                border: iced::Border {
                    color: tp.border_strong,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            }),
            container(Space::new().width(14).height(14)).style(move |_| container::Style {
                background: Some(tp.bg_island.into()),
                border: iced::Border {
                    color: tp.border_strong,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            }),
            container(Space::new().width(14).height(14)).style(move |_| container::Style {
                background: Some(tp.accent.into()),
                border: iced::Border {
                    radius: 4.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let appearance_group = container(
            column![
                container(
                    row![
                        column![
                            text(t.lbl_theme).size(13).font(FONT_MEDIUM).color(p.text_primary),
                            text(t.desc_theme).size(11).color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        active_swatches,
                        pick_list(
                            ThemeMode::all(),
                            Some(self.settings.theme),
                            Message::SelectTheme,
                        )
                        .width(Length::Fixed(220.0))
                        .padding([7, 12])
                        .text_size(12)
                        .style(theme::pick_list_style)
                        .menu_style(theme::pick_list_menu_style),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
                row_divider(),
                container(
                    row![
                        column![
                            text(t.lbl_language).size(13).font(FONT_MEDIUM).color(p.text_primary),
                            text(t.desc_language).size(11).color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        pick_list(
                            AppLanguage::all(),
                            Some(self.settings.language),
                            Message::SelectLanguage,
                        )
                        .width(Length::Fixed(220.0))
                        .padding([7, 12])
                        .text_size(12)
                        .style(theme::pick_list_style)
                        .menu_style(theme::pick_list_menu_style),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
                row_divider(),
                container(
                    row![
                        column![
                            text(t.lbl_setup_wizard)
                                .size(13)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(t.desc_setup_wizard)
                                .size(11)
                                .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(text(t.btn_open_setup).size(12).font(FONT_MEDIUM))
                            .on_press(Message::OpenOnboarding)
                            .style(theme::btn_subtle)
                            .padding([6, 14]),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
            ]
            .spacing(0),
        )
        .width(Length::Fill)
        .style(theme::settings_group);

        // Audio & Playback group
        let mut device_options = Vec::with_capacity(self.output_devices.len() + 1);
        device_options.push(default_device_label.clone());
        for d in &self.output_devices {
            device_options.push(d.clone());
        }
        let selected_device = self
            .settings
            .preferred_output_device
            .clone()
            .unwrap_or_else(|| default_device_label.clone());
        let default_device_cmp = default_device_label.clone();

        let output_row = container(
            row![
                column![
                    text(t.lbl_output_device)
                        .size(13)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary),
                    text(t.desc_output_device)
                        .size(11)
                        .color(p.text_muted),
                ]
                .spacing(2)
                .width(Length::Fill),
                pick_list(device_options, Some(selected_device), move |choice: String| {
                    if choice == default_device_cmp {
                        Message::SelectOutputDevice(None)
                    } else {
                        Message::SelectOutputDevice(Some(choice))
                    }
                })
                .width(Length::Fixed(220.0))
                .padding([7, 12])
                .text_size(12)
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style),
                icon_tooltip(
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::Refresh,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(14.0))
                        .height(Length::Fixed(14.0)),
                    )
                    .on_press(Message::RefreshOutputDevices)
                    .style(move |th, s| theme::btn_ghost(th, false, s))
                    .padding([7, 8]),
                    t.tip_refresh_devices,
                    tooltip::Position::Left,
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([14, 18])
        .width(Length::Fill);

        let xfade_on = self.settings.crossfade_enabled;
        let mut xfade_col = column![switch_row(
            t.lbl_crossfade,
            t.desc_crossfade,
            xfade_on,
            Message::ToggleCrossfade,
        )];
        if xfade_on {
            let mut seg_row = row![].spacing(2);
            for (label, curve) in [
                ("Smooth", CrossfadeCurve::Smooth),
                ("Clean", CrossfadeCurve::Clean),
                ("DJ", CrossfadeCurve::Dj),
            ] {
                let active = self.settings.crossfade_curve == curve;
                seg_row = seg_row.push(
                    button(text(label).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SelectCrossfadeCurve(curve))
                        .style(move |t, s| theme::btn_segment(t, active, s))
                        .padding([5, 12]),
                );
            }
            if matches!(
                self.settings.crossfade_curve,
                CrossfadeCurve::CustomBezier { .. }
            ) {
                seg_row = seg_row.push(
                    button(text(t.lbl_custom).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SelectNav(ActiveNav::Studio))
                        .style(move |th, s| theme::btn_segment(th, true, s))
                        .padding([5, 12]),
                );
            }
            xfade_col = xfade_col.push(
                container(
                    column![
                        row![
                            text(t.lbl_curve)
                                .size(12)
                                .color(p.text_muted)
                                .width(Length::Fixed(72.0)),
                            container(seg_row).padding(3).style(theme::segmented_track),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                        row![
                            text(t.lbl_duration)
                                .size(12)
                                .color(p.text_muted)
                                .width(Length::Fixed(72.0)),
                            slider(
                                1.0_f32..=15.0_f32,
                                self.settings.crossfade_duration_secs,
                                Message::CrossfadeDurationChanged,
                            )
                            .step(0.5_f32)
                            .style(theme::slider_style)
                            .width(Length::Fill),
                            text(format!("{:.1} s", self.settings.crossfade_duration_secs))
                                .size(12)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary)
                                .width(Length::Fixed(42.0)),
                        ]
                        .spacing(12)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(10),
                )
                .padding(iced::Padding {
                    top: 0.0,
                    right: 16.0,
                    bottom: 14.0,
                    left: 16.0,
                })
                .width(Length::Fill),
            );
        }

        let mut drm_col = column![switch_row(
            t.lbl_drm_playback,
            t.desc_drm_playback,
            self.settings.drm_webview_playback_enabled,
            Message::ToggleDrmWebViewPlayback,
        )];
        if self.settings.drm_webview_playback_enabled {
            drm_col = drm_col.push(
                container(
                    row![
                        column![
                            text(t.lbl_drm_warm)
                                .size(12)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(t.desc_drm_warm)
                                .size(11)
                                .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        toggler(self.settings.keep_drm_engine_warm)
                            .on_toggle(|_| Message::ToggleKeepDrmEngineWarm)
                            .size(20.0)
                            .style(theme::toggler_style),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding(iced::Padding {
                    top: 0.0,
                    right: 18.0,
                    bottom: 14.0,
                    left: 32.0,
                })
                .width(Length::Fill),
            );
        } else {
            drm_col = drm_col.push(
                container(
                    row![
                        column![
                            text(t.lbl_drm_skip)
                                .size(12)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(t.desc_drm_skip)
                                .size(11)
                                .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        toggler(self.settings.drm_policy == DrmPolicy::SkipInShuffle)
                            .on_toggle(|_| Message::ToggleDrmPolicy)
                            .size(20.0)
                            .style(theme::toggler_style),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding(iced::Padding {
                    top: 0.0,
                    right: 18.0,
                    bottom: 14.0,
                    left: 32.0,
                })
                .width(Length::Fill),
            );
        }

        let audio_group = container(
            column![
                output_row,
                row_divider(),
                xfade_col,
                row_divider(),
                switch_row(
                    t.lbl_vol_norm,
                    t.desc_vol_norm,
                    self.settings.auto_level_enabled,
                    Message::ToggleAutoLevel,
                ),
                row_divider(),
                drm_col,
                row_divider(),
                container(
                    row![
                        column![
                            text(t.nav_studio)
                                .size(13)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(t.desc_studio_row)
                                .size(11)
                                .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(text(t.btn_open_studio).size(12).font(FONT_MEDIUM))
                            .on_press(Message::SelectNav(ActiveNav::Studio))
                            .style(theme::btn_subtle)
                            .padding([6, 12]),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
            ]
            .spacing(0),
        )
        .width(Length::Fill)
        .style(theme::settings_group);

        // Desktop & Integrations group
        let mut hotkeys_section = column![switch_row(
            t.lbl_global_hotkeys,
            t.desc_global_hotkeys,
            self.settings.global_hotkeys_enabled,
            Message::ToggleGlobalHotkeys,
        )];
        if self.settings.global_hotkeys_enabled {
            let mut keycaps = column![].spacing(6);
            for (idx, spec) in sc_platform::default_hotkey_specs().into_iter().enumerate() {
                keycaps = keycaps.push(
                    row![
                        text(i18n::hotkey_label(t, idx))
                            .size(12)
                            .color(p.text_muted)
                            .width(Length::Fill),
                        text(spec.shortcut_display)
                            .size(12)
                            .font(FONT_MEDIUM)
                            .color(p.text_primary),
                    ]
                    .align_y(Alignment::Center),
                );
            }
            hotkeys_section = hotkeys_section.push(
                container(keycaps)
                    .padding(iced::Padding {
                        top: 0.0,
                        right: 16.0,
                        bottom: 14.0,
                        left: 16.0,
                    })
                    .width(Length::Fill),
            );
        }

        let desktop_group = container(
            column![
                switch_row(
                    t.lbl_tray_close,
                    t.desc_tray_close,
                    self.settings.tray_on_close,
                    Message::ToggleTrayOnClose,
                ),
                row_divider(),
                switch_row(
                    t.lbl_autostart,
                    t.desc_autostart,
                    self.settings.autostart_enabled,
                    Message::ToggleAutostart,
                ),
                row_divider(),
                switch_row(
                    t.lbl_discord_rpc,
                    t.desc_discord_rpc,
                    self.settings.discord_rpc_enabled,
                    Message::ToggleDiscordRpc,
                ),
                row_divider(),
                switch_row(
                    t.lbl_live_sync,
                    t.desc_live_sync,
                    self.settings.live_sync_enabled,
                    Message::ToggleLiveSync,
                ),
                row_divider(),
                hotkeys_section,
            ]
            .spacing(0),
        )
        .width(Length::Fill)
        .style(theme::settings_group);

        // Storage & About group
        let mut update_actions = row![].spacing(8).align_y(Alignment::Center);
        update_actions = update_actions.push(
            toggler(self.settings.update_check_enabled)
                .on_toggle(|_| Message::ToggleUpdateCheck)
                .size(20.0)
                .style(theme::toggler_style),
        );
        update_actions = update_actions.push(icon_tooltip(
            button(
                canvas(UiIcon {
                    kind: UiIconKind::Refresh,
                    color: if self.update_checking {
                        accent
                    } else {
                        p.text_muted
                    },
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
            )
            .on_press(Message::CheckUpdatesNow)
            .style(move |t, s| theme::btn_ghost(t, false, s))
            .padding([6, 7]),
            if self.update_checking {
                t.tip_checking_updates
            } else {
                t.tip_check_updates
            },
            tooltip::Position::Left,
        ));
        match &self.update_stage {
            UpdateStage::ReadyToInstall(_) => {
                update_actions = update_actions.push(
                    button(text(t.btn_restart_to_update).size(11).font(FONT_SEMIBOLD))
                        .on_press(Message::ApplyStagedUpdate)
                        .style(theme::btn_pill_accent)
                        .padding([6, 12]),
                );
            }
            UpdateStage::Downloading => {
                update_actions = update_actions.push(
                    text(self.format_update_download_label())
                        .size(11)
                        .font(FONT_MEDIUM)
                        .color(accent),
                );
            }
            UpdateStage::Installing => {
                update_actions = update_actions.push(
                    text("...").size(11).font(FONT_MEDIUM).color(p.text_muted),
                );
            }
            UpdateStage::Idle => {
                if let Some(info) = &self.update_info {
                    let can_auto = info.install_asset.is_some() && info.checksums_asset.is_some();
                    let label = if can_auto {
                        t.btn_install_update
                    } else {
                        t.btn_download
                    };
                    let msg = if can_auto {
                        Message::StartUpdateDownload
                    } else {
                        Message::OpenExternalUrl(info.html_url.clone())
                    };
                    update_actions = update_actions.push(
                        button(
                            text(format!("{label} {}", info.tag_name))
                                .size(11)
                                .font(FONT_SEMIBOLD),
                        )
                        .on_press(msg)
                        .style(theme::btn_pill_accent)
                        .padding([6, 12]),
                    );
                }
            }
        }

        let about_sub = if sc_storage::is_portable_mode() {
            format!("Version {APP_VERSION} · Portable")
        } else {
            format!("Version {APP_VERSION}")
        };

        let storage_group = container(
            column![
                container(
                    row![
                        column![
                            text(t.lbl_artwork_cache)
                                .size(13)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(format!(
                                "{:.1} MB · {}",
                                self.artwork_disk_mb, self.artwork_disk_entries
                            ))
                            .size(11)
                            .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(text(t.btn_clear).size(12).font(FONT_MEDIUM))
                            .on_press(Message::ClearArtworkCache)
                            .style(theme::btn_subtle)
                            .padding([6, 14]),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
                row_divider(),
                container(
                    row![
                        column![
                            text(t.lbl_diagnostics)
                                .size(13)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(format!(
                                "{} · {} E / {} W",
                                t.desc_diagnostics,
                                crate::diagnostics::error_count(),
                                crate::diagnostics::warn_count(),
                            ))
                            .size(11)
                            .color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        row![
                            button(text(t.btn_copy_report).size(11).font(FONT_MEDIUM))
                                .on_press(Message::CopyDiagnosticReport)
                                .style(theme::btn_subtle)
                                .padding([6, 11]),
                            button(text(t.btn_open_logs).size(11).font(FONT_MEDIUM))
                                .on_press(Message::OpenLogsFolder)
                                .style(theme::btn_subtle)
                                .padding([6, 11]),
                            button(text(t.btn_report_bug).size(11).font(FONT_MEDIUM))
                                .on_press(Message::ReportBugOnGithub)
                                .style(move |th, s| theme::btn_ghost(th, false, s))
                                .padding([6, 10]),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
                row_divider(),
                container(
                    row![
                        column![
                            text(t.lbl_auto_updates)
                                .size(13)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(&self.update_status).size(11).color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        update_actions,
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
                row_divider(),
                container(
                    row![
                        column![
                            text("SoundCloud True Shuffle Desktop")
                                .size(13)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                            text(about_sub).size(11).color(p.text_muted),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        button(
                            row![
                                canvas(UiIcon {
                                    kind: UiIconKind::ExternalLink,
                                    color: p.text_muted,
                                })
                                .width(Length::Fixed(13.0))
                                .height(Length::Fixed(13.0)),
                                text(t.btn_github_releases).size(11).color(p.text_muted),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::OpenExternalUrl(RELEASES_PAGE_URL.to_string()))
                        .style(move |th, s| theme::btn_ghost(th, false, s))
                        .padding([6, 10]),
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center),
                )
                .padding([14, 18])
                .width(Length::Fill),
            ]
            .spacing(0),
        )
        .width(Length::Fill)
        .style(theme::settings_group);

        // Scripts & Companion API groups
        let mut scripts_col = column![
            switch_row(
                t.lbl_scripts_engine,
                t.desc_scripts_engine,
                self.settings.scripts_enabled,
                Message::ToggleScriptsEngine,
            ),
            row_divider(),
            container(
                row![
                    button(text(t.btn_copy_ai_prompt).size(11).font(FONT_MEDIUM))
                        .on_press(Message::CopyAiScriptPrompt)
                        .style(theme::btn_subtle)
                        .padding([6, 11]),
                    button(text(t.btn_open_scripts).size(11).font(FONT_MEDIUM))
                        .on_press(Message::OpenScriptsFolder)
                        .style(theme::btn_subtle)
                        .padding([6, 11]),
                    button(text(t.btn_reload_scripts).size(11).font(FONT_MEDIUM))
                        .on_press(Message::ReloadScripts)
                        .style(theme::btn_subtle)
                        .padding([6, 11]),
                    button(text(t.btn_install_examples).size(11).font(FONT_MEDIUM))
                        .on_press(Message::InstallExampleScripts)
                        .style(move |th, s| theme::btn_ghost(th, false, s))
                        .padding([6, 10]),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .wrap()
                .vertical_spacing(6.0),
            )
            .padding([12, 18])
            .width(Length::Fill),
        ]
        .spacing(0);

        if self.script_ui.scripts.is_empty() {
            scripts_col = scripts_col.push(row_divider()).push(
                container(text(t.lbl_no_scripts_found).size(11).color(p.text_muted))
                    .padding([12, 18])
                    .width(Length::Fill),
            );
        } else {
            for info in &self.script_ui.scripts {
                let mut perm_parts: Vec<&'static str> = info
                    .manifest
                    .permissions
                    .iter()
                    .map(|perm| perm.display_label())
                    .collect();
                let perm_summary = if perm_parts.is_empty() && info.manifest.connect_domains.is_empty()
                {
                    format!("{}: —", t.lbl_script_permissions)
                } else {
                    let mut s = if perm_parts.is_empty() {
                        format!("{}: —", t.lbl_script_permissions)
                    } else {
                        let joined = perm_parts.drain(..).collect::<Vec<_>>().join(", ");
                        format!("{}: {joined}", t.lbl_script_permissions)
                    };
                    if !info.manifest.connect_domains.is_empty() {
                        s.push_str(&format!(" · {}", info.manifest.connect_domains.join(", ")));
                    }
                    s
                };

                let mut meta_col = column![
                    text(format!("{} v{}", info.manifest.name, info.manifest.version))
                        .size(13)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary),
                ]
                .spacing(3)
                .width(Length::Fill);
                if !info.manifest.description.is_empty() {
                    meta_col = meta_col.push(
                        text(&info.manifest.description)
                            .size(11)
                            .color(p.text_muted),
                    );
                }
                meta_col = meta_col.push(text(perm_summary).size(10).color(p.text_muted));
                if info.needs_reapproval {
                    meta_col = meta_col.push(
                        text(t.lbl_script_perm_changed)
                            .size(11)
                            .font(FONT_MEDIUM)
                            .color(p.warning),
                    );
                }

                let toggle_id = info.manifest.id.clone();
                let script_on = self
                    .settings
                    .enabled_scripts
                    .get(&toggle_id)
                    .is_some_and(|fp| fp == &info.manifest.permissions_fingerprint)
                    && !info.needs_reapproval;
                scripts_col = scripts_col.push(row_divider()).push(
                    container(
                        row![
                            meta_col,
                            toggler(script_on)
                                .on_toggle_maybe(
                                    self.settings.scripts_enabled.then_some(move |_| {
                                        Message::ToggleScriptEnabled(toggle_id.clone())
                                    }),
                                )
                                .size(20.0)
                                .style(theme::toggler_style),
                        ]
                        .spacing(16)
                        .align_y(Alignment::Center),
                    )
                    .padding([12, 18])
                    .width(Length::Fill),
                );

                if self.settings.scripts_enabled && script_on && !info.settings.is_empty() {
                    let mut settings_col = column![].spacing(8);
                    for setting in &info.settings {
                        let sid = setting.script_id.clone();
                        let skey = setting.key.clone();
                        let setting_row: Element<'_, Message> = match &setting.kind {
                            ScriptSettingKind::Toggle => {
                                let cur = matches!(setting.value, ScriptSettingValue::Bool(true));
                                row![
                                    text(&setting.label)
                                        .size(12)
                                        .color(p.text_muted)
                                        .width(Length::Fill),
                                    toggler(cur)
                                        .on_toggle(move |v| Message::ScriptSettingChanged {
                                            script_id: sid.clone(),
                                            key: skey.clone(),
                                            value: ScriptSettingValue::Bool(v),
                                        })
                                        .size(18.0)
                                        .style(theme::toggler_style),
                                ]
                                .spacing(12)
                                .align_y(Alignment::Center)
                                .into()
                            }
                            ScriptSettingKind::Slider { min, max, step } => {
                                let lo = if min.is_finite() { *min } else { 0.0 };
                                let hi = if max.is_finite() && *max > lo {
                                    *max
                                } else {
                                    lo + 1.0
                                };
                                let st = if step.is_finite() && *step > 0.0 {
                                    *step
                                } else {
                                    0.1
                                };
                                let cur = match setting.value {
                                    ScriptSettingValue::Number(n) if n.is_finite() => {
                                        (n as f32).clamp(lo, hi)
                                    }
                                    _ => lo,
                                };
                                let val_label = if st >= 1.0 {
                                    format!("{cur:.0}")
                                } else {
                                    format!("{cur:.1}")
                                };
                                row![
                                    text(&setting.label)
                                        .size(12)
                                        .color(p.text_muted)
                                        .width(Length::Fixed(160.0)),
                                    slider(lo..=hi, cur, move |v| Message::ScriptSettingChanged {
                                        script_id: sid.clone(),
                                        key: skey.clone(),
                                        value: ScriptSettingValue::Number(v as f64),
                                    })
                                    .step(st)
                                    .style(theme::slider_style)
                                    .width(Length::Fill),
                                    text(val_label)
                                        .size(11)
                                        .font(FONT_MEDIUM)
                                        .color(p.text_primary)
                                        .width(Length::Fixed(48.0))
                                        .align_x(Alignment::End),
                                ]
                                .spacing(12)
                                .align_y(Alignment::Center)
                                .into()
                            }
                            ScriptSettingKind::Select { options } => {
                                let selected = match &setting.value {
                                    ScriptSettingValue::String(s) => Some(s.clone()),
                                    _ => options.first().cloned(),
                                };
                                row![
                                    text(&setting.label)
                                        .size(12)
                                        .color(p.text_muted)
                                        .width(Length::Fill),
                                    pick_list(options.clone(), selected, move |v: String| {
                                        Message::ScriptSettingChanged {
                                            script_id: sid.clone(),
                                            key: skey.clone(),
                                            value: ScriptSettingValue::String(v),
                                        }
                                    })
                                    .width(Length::Fixed(200.0))
                                    .padding([5, 10])
                                    .text_size(11)
                                    .style(theme::pick_list_style)
                                    .menu_style(theme::pick_list_menu_style),
                                ]
                                .spacing(12)
                                .align_y(Alignment::Center)
                                .into()
                            }
                            ScriptSettingKind::Text => {
                                let cur = match &setting.value {
                                    ScriptSettingValue::String(s) => s.as_str(),
                                    _ => "",
                                };
                                row![
                                    text(&setting.label)
                                        .size(12)
                                        .color(p.text_muted)
                                        .width(Length::Fixed(160.0)),
                                    text_input("", cur)
                                        .on_input(move |v| Message::ScriptSettingChanged {
                                            script_id: sid.clone(),
                                            key: skey.clone(),
                                            value: ScriptSettingValue::String(v),
                                        })
                                        .padding([6, 10])
                                        .size(11)
                                        .style(theme::input_dark)
                                        .width(Length::Fill),
                                ]
                                .spacing(12)
                                .align_y(Alignment::Center)
                                .into()
                            }
                            ScriptSettingKind::Button => row![
                                button(text(&setting.label).size(11).font(FONT_MEDIUM))
                                    .on_press(Message::ScriptSettingChanged {
                                        script_id: sid,
                                        key: skey,
                                        value: ScriptSettingValue::Trigger,
                                    })
                                    .style(theme::btn_subtle)
                                    .padding([5, 12]),
                                Space::new().width(Length::Fill),
                            ]
                            .align_y(Alignment::Center)
                            .into(),
                        };
                        settings_col = settings_col.push(setting_row);
                    }
                    scripts_col = scripts_col.push(
                        container(settings_col)
                            .padding(iced::Padding {
                                top: 0.0,
                                right: 18.0,
                                bottom: 12.0,
                                left: 32.0,
                            })
                            .width(Length::Fill),
                    );
                }

                if info.error.is_some() || !info.logs.is_empty() {
                    let mut log_col = column![].spacing(3).width(Length::Fill);
                    if let Some(err) = &info.error {
                        log_col = log_col.push(
                            text(clip_chars(err, 260))
                                .size(10)
                                .color(p.danger),
                        );
                    }
                    let start_idx = info.logs.len().saturating_sub(3);
                    for line in &info.logs[start_idx..] {
                        log_col = log_col.push(
                            text(clip_chars(line, 180))
                                .size(10)
                                .color(p.text_muted),
                        );
                    }
                    let copy_id = info.manifest.id.clone();
                    scripts_col = scripts_col.push(
                        container(
                            row![
                                log_col,
                                button(text(t.btn_copy_logs).size(10).font(FONT_MEDIUM))
                                    .on_press(Message::CopyScriptLogs(copy_id))
                                    .style(move |th, s| theme::btn_ghost(th, false, s))
                                    .padding([4, 9]),
                            ]
                            .spacing(12)
                            .align_y(Alignment::Start),
                        )
                        .padding(iced::Padding {
                            top: 0.0,
                            right: 18.0,
                            bottom: 12.0,
                            left: 32.0,
                        })
                        .width(Length::Fill),
                    );
                }
            }
        }

        let scripts_group = container(scripts_col)
            .width(Length::Fill)
            .style(theme::settings_group);

        let api_port = if self.settings.script_api_port < 1024 {
            DEFAULT_SCRIPT_API_PORT
        } else {
            self.settings.script_api_port
        };
        let endpoint_line = match &self.companion_server {
            Some(srv) => {
                let addr = srv.bound_addr();
                format!("http://{addr} · ws://{addr}/api/v1/ws")
            }
            None => format!("http://127.0.0.1:{api_port} · ws://127.0.0.1:{api_port}/api/v1/ws"),
        };
        let has_token = !self.settings.script_api_token.trim().is_empty();
        let masked_token = mask_token(&self.settings.script_api_token);

        let companion_group = container(
            column![
                switch_row(
                    t.lbl_companion_api,
                    t.desc_companion_api,
                    self.settings.script_api_server_enabled,
                    Message::ToggleCompanionApi,
                ),
                row_divider(),
                container(
                    column![
                        column![
                            text(endpoint_line).size(11).color(p.text_muted),
                            text(format!("Token: {masked_token}"))
                                .size(11)
                                .font(FONT_MEDIUM)
                                .color(p.text_primary),
                        ]
                        .spacing(3),
                        row![
                            button(text(t.btn_copy_token).size(11).font(FONT_MEDIUM))
                                .on_press_maybe(has_token.then_some(Message::CopyCompanionToken))
                                .style(theme::btn_subtle)
                                .padding([6, 11]),
                            button(text(t.btn_regen_token).size(11).font(FONT_MEDIUM))
                                .on_press(Message::RegenerateCompanionToken)
                                .style(theme::btn_subtle)
                                .padding([6, 11]),
                            button(text(t.btn_copy_api_docs).size(11).font(FONT_MEDIUM))
                                .on_press(Message::CopyCompanionApiDocs)
                                .style(move |th, s| theme::btn_ghost(th, false, s))
                                .padding([6, 10]),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .wrap()
                        .vertical_spacing(6.0),
                    ]
                    .spacing(10),
                )
                .padding([12, 18])
                .width(Length::Fill),
            ]
            .spacing(0),
        )
        .width(Length::Fill)
        .style(theme::settings_group);

        let mut blocklist_col = column![
            container(text(t.desc_blocklist).size(11).color(p.text_muted))
                .padding([12, 18])
                .width(Length::Fill),
        ]
        .spacing(0);
        if self.blocklist.is_empty() {
            blocklist_col = blocklist_col
                .push(
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                )
                .push(
                    container(text(t.blocklist_empty).size(12).color(p.text_muted))
                        .padding([12, 18])
                        .width(Length::Fill),
                );
        } else {
            let mut entries_col = column![].spacing(0).width(Length::Fill);
            for (idx, entry) in self.blocklist.iter().enumerate() {
                let kind_lbl = match entry.kind {
                    BlocklistKind::Track => t.blocklist_kind_track,
                    BlocklistKind::Artist => t.blocklist_kind_artist,
                };
                if idx > 0 {
                    entries_col = entries_col.push(
                        container(Space::new().height(1).width(Length::Fill))
                            .style(theme::hairline_divider),
                    );
                }
                entries_col = entries_col.push(
                    container(
                        row![
                            container(
                                text(kind_lbl)
                                    .size(10)
                                    .font(FONT_SEMIBOLD)
                                    .color(p.text_muted),
                            )
                            .padding([3, 7])
                            .style(theme::segmented_track),
                            container(
                                text(truncate_chars(&entry.label, 52))
                                    .size(12)
                                    .font(FONT_MEDIUM)
                                    .color(p.text_primary)
                                    .wrapping(text::Wrapping::None),
                            )
                            .width(Length::Fill)
                            .clip(true),
                            button(text(t.btn_unblock).size(11).font(FONT_MEDIUM))
                                .on_press(Message::UnblockEntry {
                                    kind: entry.kind,
                                    target_id: entry.target_id,
                                })
                                .style(theme::btn_subtle)
                                .padding([5, 10]),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([10, 18])
                    .width(Length::Fill),
                );
            }
            blocklist_col = blocklist_col
                .push(
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                )
                .push(
                    container(scrollable(entries_col).style(theme::scrollable_style))
                        .max_height(260.0)
                        .width(Length::Fill),
                );
        }
        let blocklist_group = container(blocklist_col)
            .width(Length::Fill)
            .style(theme::settings_group);

        let content = column![
            header,
            account_card,
            column![section_header(t.sec_appearance), appearance_group].spacing(10),
            column![section_header(t.sec_audio_playback), audio_group].spacing(10),
            column![section_header(t.sec_desktop), desktop_group].spacing(10),
            column![section_header(t.sec_scripts), scripts_group, companion_group].spacing(10),
            column![section_header(t.sec_blocklist), blocklist_group].spacing(10),
            column![section_header(t.sec_storage_about), storage_group].spacing(10),
        ]
        .spacing(24)
        .padding(iced::Padding {
            top: 26.0,
            right: 32.0,
            bottom: 36.0,
            left: 32.0,
        });

        let enter_offset = (1.0 - self.view_enter_anim.value()) * 14.0;
        let centered = container(
            container(content)
                .max_width(780.0)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center);
        container(
            scrollable(centered)
                .height(Length::Fill)
                .style(theme::scrollable_style),
        )
        .padding(iced::Padding {
            top: enter_offset,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::panel_main)
        .into()
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let m = self.layout_metrics();
        let accent = theme::accent_color(self.settings.theme);
        let expanded = self.sidebar_anim.value() >= 0.55;

        if !expanded {
            let collapsed_nav_item =
                |label: &'static str, icon_kind: NavIconKind, target: ActiveNav| {
                    let active = self.active_nav == target;
                    let icon_color = if active { accent } else { p.text_muted };
                    icon_tooltip(
                        button(
                            container(
                                canvas(NavIcon {
                                    kind: icon_kind,
                                    color: icon_color,
                                })
                                .width(Length::Fixed(16.0))
                                .height(Length::Fixed(16.0)),
                            )
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::SelectNav(target))
                        .style(move |t, s| theme::btn_nav(t, active, s))
                        .width(Length::Fixed(44.0))
                        .height(Length::Fixed(38.0))
                        .padding(0),
                        label,
                        tooltip::Position::Right,
                    )
                };

            let mut pl_tiles = column![].spacing(6).align_x(Alignment::Center);
            for pl in &self.playlists {
                let pid = pl.id;
                let active = self.active_nav == ActiveNav::Playlist(pid);
                let is_playing_pl = self.current_track.is_some()
                    && self
                        .queue
                        .active_sources()
                        .iter()
                        .any(|(s, _)| *s == SourceId::Playlist(pid));
                let highlighted = active || is_playing_pl;
                let loaded = self.loaded_playlists.get(&pid);
                let count = loaded
                    .map(|p| p.tracks.len())
                    .filter(|&c| c > 0)
                    .unwrap_or(pl.track_count);
                let pl_thumb: Element<'_, Message> = if let Some(raw) =
                    playlist_cover_url(pl, loaded)
                    && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
                {
                    image(handle.clone())
                        .width(42)
                        .height(42)
                        .border_radius(7.0)
                        .content_fit(ContentFit::Cover)
                        .into()
                } else {
                    container(
                        text(artwork_monogram(&pl.title))
                            .size(14)
                            .font(FONT_SEMIBOLD)
                            .color(if highlighted { accent } else { p.text_muted }),
                    )
                    .width(Length::Fixed(42.0))
                    .height(Length::Fixed(42.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(theme::artwork_placeholder)
                    .into()
                };
                let tip = format!("{} · {} tracks", pl.title, count);
                let pl_url = if pl.permalink_url.starts_with("https://soundcloud.com")
                    || pl.permalink_url.starts_with("https://www.soundcloud.com")
                {
                    pl.permalink_url.clone()
                } else {
                    "https://soundcloud.com/you/sets".to_string()
                };
                pl_tiles = pl_tiles.push(icon_tooltip(
                    mouse_area(
                        button(pl_thumb)
                            .on_press(Message::SelectNav(ActiveNav::Playlist(pid)))
                            .style(move |t, s| theme::btn_collapsed_playlist_tile(t, highlighted, s))
                            .padding(3),
                    )
                    .on_right_press(Message::OpenContextMenu(ContextMenuTarget::Playlist {
                        id: pid,
                        title: pl.title.clone(),
                        url: pl_url,
                    })),
                    tip,
                    tooltip::Position::Right,
                ));
            }

            let expand_btn = icon_tooltip(
                button(
                    container(
                        canvas(UiIcon {
                            kind: UiIconKind::SidebarExpand,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(15.0))
                        .height(Length::Fixed(15.0)),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::ToggleSidebar)
                .style(theme::btn_icon_muted)
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(36.0))
                .padding(0),
                i18n::format_shortcut_hint(t.tip_sidebar_expand),
                tooltip::Position::Right,
            );

            let mut rail_nav = column![].spacing(4).align_x(Alignment::Center);
            if theme::theme_layout(self.settings.theme) == theme::ThemeLayout::AppleMusic {
                rail_nav = rail_nav.push(icon_tooltip(
                    button(
                        container(
                            canvas(NavIcon {
                                kind: NavIconKind::Search,
                                color: p.text_muted,
                            })
                            .width(Length::Fixed(15.0))
                            .height(Length::Fixed(15.0)),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::ToggleSidebar)
                    .style(theme::btn_icon_muted)
                    .width(Length::Fixed(44.0))
                    .height(Length::Fixed(34.0))
                    .padding(0),
                    t.nav_search,
                    tooltip::Position::Right,
                ));
            }
            rail_nav = rail_nav
                .push(collapsed_nav_item(t.nav_likes, NavIconKind::Likes, ActiveNav::Likes))
                .push(collapsed_nav_item(t.nav_feed, NavIconKind::Feed, ActiveNav::Feed))
                .push(collapsed_nav_item(t.nav_dj_radio, NavIconKind::Dj, ActiveNav::DjRadio))
                .push(collapsed_nav_item(t.nav_studio, NavIconKind::Studio, ActiveNav::Studio))
                .push(collapsed_nav_item(t.nav_stats, NavIconKind::Stats, ActiveNav::Stats));

            let rail = column![
                expand_btn,
                rail_nav,
                container(Space::new().height(1).width(30))
                    .style(theme::hairline_divider),
                scrollable(container(pl_tiles).width(Length::Fill).align_x(Alignment::Center))
                    .height(Length::Fill)
                    .style(theme::scrollable_style),
            ]
            .spacing(10)
            .align_x(Alignment::Center)
            .padding(iced::Padding {
                top: 8.0,
                right: 2.0,
                bottom: 8.0,
                left: 2.0,
            })
            .width(Length::Fill)
            .height(Length::Fill);

            return container(rail)
                .width(Length::Fixed(m.sidebar_w))
                .height(Length::Fill)
                .style(theme::sidebar_surface)
                .clip(true)
                .into();
        }

        let pl_art_sz: f32 = 32.0;

        let nav_item = |label: &'static str, icon_kind: NavIconKind, target: ActiveNav| {
            let active = self.active_nav == target;
            let icon_color = if active { accent } else { p.text_muted };
            button(
                row![
                    canvas(NavIcon {
                        kind: icon_kind,
                        color: icon_color,
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                    text(label)
                        .size(13)
                        .font(if active { FONT_MEDIUM } else { FONT_REGULAR })
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SelectNav(target))
            .style(move |t, s| theme::btn_nav(t, active, s))
            .padding([8, 12])
            .width(Length::Fill)
        };

        let mut pl_col = column![].spacing(4).padding(iced::Padding {
            top: 0.0,
            right: 6.0,
            bottom: 0.0,
            left: 0.0,
        });
        for pl in &self.playlists {
            let pid = pl.id;
            let active = self.active_nav == ActiveNav::Playlist(pid);
            let is_playing_pl = self.current_track.is_some()
                && self
                    .queue
                    .active_sources()
                    .iter()
                    .any(|(s, _)| *s == SourceId::Playlist(pid));
            let highlighted = active || is_playing_pl;
            let loaded = self.loaded_playlists.get(&pid);
            let pl_thumb: Element<'_, Message> = if let Some(raw) = playlist_cover_url(pl, loaded)
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone())
                    .width(pl_art_sz)
                    .height(pl_art_sz)
                    .border_radius(3.0)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(
                    text(artwork_monogram(&pl.title))
                        .size(13)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted),
                )
                .width(Length::Fixed(pl_art_sz))
                .height(Length::Fixed(pl_art_sz))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
            };

            let count = loaded
                .map(|p| p.tracks.len())
                .filter(|&c| c > 0)
                .unwrap_or(pl.track_count);
            let creator = pl
                .user
                .as_ref()
                .map(|u| u.username.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| self.me.as_ref().map(|m| m.username.as_str()))
                .filter(|s| !s.is_empty());
            let sub_px = if pl.is_private() {
                (m.sidebar_text_px - 16.0).max(52.0)
            } else {
                m.sidebar_text_px
            };
            let sub_raw = match creator {
                Some(name) => format!("Playlist · {name}"),
                None => format!("Playlist · {count} tracks"),
            };
            let sub_text = truncate_for_width(&sub_raw, sub_px, 11.0);

            let mut meta_row = row![].spacing(4).align_y(Alignment::Center);
            if pl.is_private() {
                meta_row = meta_row.push(
                    canvas(UiIcon {
                        kind: UiIconKind::Lock,
                        color: accent,
                    })
                    .width(Length::Fixed(10.0))
                    .height(Length::Fixed(10.0)),
                );
            }
            meta_row = meta_row.push(
                text(sub_text)
                    .size(11)
                    .color(p.text_muted)
                    .wrapping(text::Wrapping::None),
            );

            let pl_url = if pl.permalink_url.starts_with("https://soundcloud.com")
                || pl.permalink_url.starts_with("https://www.soundcloud.com")
            {
                pl.permalink_url.clone()
            } else {
                "https://soundcloud.com/you/sets".to_string()
            };
            let pl_btn = button(
                row![
                    pl_thumb,
                    container(
                        column![
                            text(truncate_for_width(&pl.title, m.sidebar_text_px, 13.0))
                                .size(12)
                                .font(if highlighted { FONT_SEMIBOLD } else { FONT_MEDIUM })
                                .color(if highlighted {
                                    p.text_primary
                                } else {
                                    p.text_muted
                                })
                                .wrapping(text::Wrapping::None),
                            meta_row,
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                    )
                    .width(Length::Fill)
                    .clip(true),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SelectNav(ActiveNav::Playlist(pid)))
            .style(move |t, s| theme::btn_playlist_card(t, active, s))
            .padding([6, 8])
            .width(Length::Fill);

            pl_col = pl_col.push(
                mouse_area(pl_btn).on_right_press(Message::OpenContextMenu(
                    ContextMenuTarget::Playlist {
                        id: pid,
                        title: pl.title.clone(),
                        url: pl_url,
                    },
                )),
            );
        }

        let update_footer: Element<'_, Message> = match &self.update_stage {
            UpdateStage::ReadyToInstall(_) => button(
                text(t.btn_restart_to_update)
                    .size(10)
                    .font(FONT_SEMIBOLD),
            )
            .on_press(Message::ApplyStagedUpdate)
            .style(theme::btn_pill_accent)
            .width(Length::Fill)
            .padding([5, 10])
            .into(),
            UpdateStage::Downloading => container(
                text(self.format_update_download_label())
                    .size(10)
                    .font(FONT_MEDIUM)
                    .color(accent)
                    .wrapping(text::Wrapping::None),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .into(),
            UpdateStage::Installing => container(
                text("...")
                    .size(10)
                    .font(FONT_MEDIUM)
                    .color(p.text_muted),
            )
            .width(Length::Fill)
            .padding([5, 10])
            .into(),
            UpdateStage::Idle => {
                if let Some(info) = &self.update_info {
                    let can_auto = info.install_asset.is_some() && info.checksums_asset.is_some();
                    let label = if can_auto {
                        t.btn_install_update
                    } else {
                        t.btn_download
                    };
                    let msg = if can_auto {
                        Message::StartUpdateDownload
                    } else {
                        Message::OpenExternalUrl(info.html_url.clone())
                    };
                    button(
                        text(format!("{label} {}", info.tag_name))
                            .size(10)
                            .font(FONT_MEDIUM),
                    )
                    .on_press(msg)
                    .style(theme::btn_subtle)
                    .width(Length::Fill)
                    .padding([5, 10])
                    .into()
                } else {
                    Space::new().height(0).into()
                }
            }
        };

        let status_lower = self.status_line.to_ascii_lowercase();
        let error_footer: Element<'_, Message> =
            if status_lower.contains("error") || status_lower.contains("failed") {
                container(
                    text(truncate_chars(&self.status_line, 32))
                        .size(10)
                        .color(p.danger)
                        .wrapping(text::Wrapping::None),
                )
                .padding([0, 6])
                .into()
            } else {
                Space::new().height(0).into()
            };

        let top_bar = row![
            text(t.nav_library_hdr)
                .size(10)
                .font(FONT_SEMIBOLD)
                .color(p.text_muted)
                .wrapping(text::Wrapping::None),
            Space::new().width(Length::Fill),
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::SidebarCollapse,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0)),
                )
                .on_press(Message::ToggleSidebar)
                .style(theme::btn_icon_muted)
                .padding([4, 5]),
                i18n::format_shortcut_hint(t.tip_sidebar_collapse),
                tooltip::Position::Right,
            ),
        ]
        .align_y(Alignment::Center)
        .padding(iced::Padding {
            top: 0.0,
            right: 4.0,
            bottom: 0.0,
            left: 10.0,
        });

        let pl_header = row![
            text(t.nav_playlists_hdr)
                .size(10)
                .font(FONT_SEMIBOLD)
                .color(p.text_muted),
            Space::new().width(Length::Fill),
            text(format!("{}", self.playlists.len()))
                .size(10)
                .color(p.text_muted),
        ]
        .align_y(Alignment::Center)
        .padding([0, 10]);

        let mut content = column![top_bar];
        if theme::theme_layout(self.settings.theme) == theme::ThemeLayout::AppleMusic {
            let search_ph = format!("{}...", t.nav_search);
            content = content.push(
                container(
                    container(
                        row![
                            canvas(NavIcon {
                                kind: NavIconKind::Search,
                                color: p.text_muted,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                            text_input(&search_ph, &self.omnibar_input)
                                .id(omnibar_id())
                                .on_input(Message::OmnibarChanged)
                                .on_submit(Message::OmnibarSubmitted)
                                .style(theme::omnibar_input)
                                .size(12)
                                .padding([4, 4])
                                .width(Length::Fill),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .padding([2, 8])
                    .width(Length::Fill)
                    .style(theme::omnibar_container),
                )
                .padding([0, 6]),
            );
        }
        content = content
            .push(
                column![
                    nav_item(t.nav_likes, NavIconKind::Likes, ActiveNav::Likes),
                    nav_item(t.nav_feed, NavIconKind::Feed, ActiveNav::Feed),
                    nav_item(t.nav_dj_radio, NavIconKind::Dj, ActiveNav::DjRadio),
                    nav_item(t.nav_studio, NavIconKind::Studio, ActiveNav::Studio),
                    nav_item(t.nav_stats, NavIconKind::Stats, ActiveNav::Stats),
                ]
                .spacing(3),
            )
            .push(
                container(Space::new().height(1).width(Length::Fill))
                    .style(theme::hairline_divider),
            )
            .spacing(10)
            .padding(iced::Padding { top: 8.0, right: 2.0, bottom: 8.0, left: 2.0 })
            .height(Length::Fill);

        if !self.saved_mixes.is_empty() {
            let mixes_header = row![
                text(t.nav_mixes_hdr)
                    .size(10)
                    .font(FONT_SEMIBOLD)
                    .color(p.text_muted),
                Space::new().width(Length::Fill),
                text(format!("{}", self.saved_mixes.len()))
                    .size(10)
                    .color(p.text_muted),
            ]
            .align_y(Alignment::Center)
            .padding([0, 10]);

            let mut mixes_col = column![].spacing(2).padding(iced::Padding {
                top: 0.0,
                right: 4.0,
                bottom: 0.0,
                left: 4.0,
            });
            for mix in &self.saved_mixes {
                let mix_id = mix.id;
                let mix_meta = format!("{} {}", mix.sources.len(), t.mix_sources_word);
                mixes_col = mixes_col.push(
                    row![
                        button(
                            row![
                                text(truncate_for_width(&mix.name, m.sidebar_text_px - 10.0, 12.0))
                                    .size(12)
                                    .font(FONT_MEDIUM)
                                    .color(p.text_primary)
                                    .width(Length::Fill)
                                    .wrapping(text::Wrapping::None),
                                text(mix_meta)
                                    .size(10)
                                    .color(p.text_muted)
                                    .wrapping(text::Wrapping::None),
                            ]
                            .spacing(6)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::LoadSavedMix(mix_id))
                        .style(move |th, s| theme::btn_ghost(th, false, s))
                        .padding([5, 6])
                        .width(Length::Fill),
                        icon_tooltip(
                            button(
                                canvas(UiIcon {
                                    kind: UiIconKind::CloseSmall,
                                    color: p.text_muted,
                                })
                                .width(Length::Fixed(10.0))
                                .height(Length::Fixed(10.0)),
                            )
                            .on_press(Message::DeleteSavedMix(mix_id))
                            .style(theme::btn_icon_muted)
                            .padding([4, 4]),
                            t.tip_delete_mix,
                            tooltip::Position::Right,
                        ),
                    ]
                    .spacing(2)
                    .align_y(Alignment::Center),
                );
            }
            content = content
                .push(mixes_header)
                .push(
                    container(
                        scrollable(mixes_col)
                            .height(Length::Shrink)
                            .style(theme::scrollable_style),
                    )
                    .max_height((self.window_size.height * 0.24).clamp(96.0, 180.0)),
                )
                .push(
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                );
        }

        content = content.push(pl_header).push(
            scrollable(pl_col)
                .height(Length::Fill)
                .style(theme::scrollable_style),
        );

        let sidebar_actions: Vec<_> = self
            .script_ui
            .actions
            .iter()
            .filter(|a| a.location == ActionLocation::Sidebar)
            .take(6)
            .collect();
        if !sidebar_actions.is_empty() {
            let cur_track_id = self.current_track.as_ref().map(|tr| tr.id);
            let mut action_col = column![].spacing(2);
            for action in sidebar_actions {
                action_col = action_col.push(
                    button(
                        text(truncate_for_width(&action.label, m.sidebar_text_px, 11.0))
                            .size(11)
                            .color(p.text_muted)
                            .wrapping(text::Wrapping::None),
                    )
                    .on_press(Message::TriggerScriptAction {
                        script_id: action.script_id.clone(),
                        action_id: action.action_id.clone(),
                        track_id: cur_track_id,
                    })
                    .style(move |th, s| theme::btn_ghost(th, false, s))
                    .padding([5, 10])
                    .width(Length::Fill),
                );
            }
            content = content
                .push(
                    container(Space::new().height(1).width(Length::Fill))
                        .style(theme::hairline_divider),
                )
                .push(action_col);
        }

        if let Some(badge) = self
            .script_ui
            .status_badge
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.script_status_badge
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
        {
            content = content.push(
                container(
                    text(truncate_for_width(badge, m.sidebar_text_px + 24.0, 10.0))
                        .size(10)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                )
                .padding([0, 10]),
            );
        }

        content = content.push(update_footer).push(error_footer);

        container(content)
            .width(Length::Fixed(m.sidebar_w))
            .height(Length::Fill)
            .style(theme::sidebar_surface)
            .clip(true)
            .into()
    }

    fn view_dj_radio(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let accent = theme::accent_color(self.settings.theme);
        let active = self.dj_radio.is_active();
        let cur_chapter = self.dj_radio.current_chapter();
        let next_chapter = self.dj_radio.next_chapter();

        let section_header = |label: &'static str| {
            text(label)
                .size(11)
                .font(FONT_SEMIBOLD)
                .color(p.text_muted)
        };

        let playlist_tracks = self.collect_playlist_tracks();
        let lib = DjRadioLibrary {
            likes: &self.likes,
            feed: &self.feed,
            playlist_tracks: &playlist_tracks,
            discovery_pool: &self.dj_discovery_pool,
            genre_discovery: &self.dj_genre_discovery,
            discovery_seed: self.dj_discovery_seed_info.clone(),
            play_stats: &self.dj_play_stats_cache,
            blocked_tracks: self.queue.blocked_tracks(),
            blocked_artists: self.queue.blocked_artists(),
            drm_policy: self.effective_shuffle_drm_policy(),
            include_discovery: self.settings.dj_radio_include_discovery,
        };
        let detected_genres = DjRadioSession::detected_genres(&lib, 8);
        let lib_count = {
            let mut seen = HashSet::new();
            self.likes
                .iter()
                .chain(playlist_tracks.iter())
                .chain(self.feed.iter())
                .filter(|tr| tr.id > 0 && seen.insert(tr.id))
                .count()
        };

        // Card 1 — Live DJ Deck
        let eyebrow_txt = if active {
            t.dj_radio_eyebrow_live
        } else {
            t.dj_radio_eyebrow_idle
        };
        let headline = match cur_chapter {
            Some(ch) => ch.kind.display_title(),
            None => t.dj_radio_idle_title.to_string(),
        };
        let host = self.settings.dj_voice_id.host_name();
        let sub_text = if let Some(ch) = cur_chapter {
            let pos = (self.dj_radio.current_track_pos() + 1).min(ch.tracks.len().max(1));
            format!("{host} · Track {pos}/{} · Set #{}", ch.tracks.len(), self.dj_radio.chapters_played())
        } else if lib_count > 0 {
            format!(
                "{host} · {lib_count} tracks across Likes, Playlists & Feed{}",
                if self.settings.dj_radio_include_discovery {
                    " + Discovery"
                } else {
                    ""
                }
            )
        } else {
            t.dj_radio_empty_library.to_string()
        };

        let mut action_row = row![].spacing(10).align_y(Alignment::Center);
        if active {
            action_row = action_row
                .push(
                    button(
                        row![
                            canvas(TransportIcon {
                                kind: IconKind::Next,
                                color: p.bg_base,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                            text(t.dj_radio_btn_change_vibe).size(13).font(FONT_SEMIBOLD),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::DjRadioSkipVibe)
                    .style(theme::btn_accent)
                    .padding([10, 18]),
                )
                .push(
                    button(text(t.dj_radio_btn_stop).size(12).font(FONT_MEDIUM))
                        .on_press(Message::StopDjRadio)
                        .style(theme::btn_subtle)
                        .padding([9, 14]),
                );
        } else {
            action_row = action_row.push(
                button(
                    row![
                        canvas(TransportIcon {
                            kind: IconKind::Play,
                            color: p.bg_base,
                        })
                        .width(Length::Fixed(13.0))
                        .height(Length::Fixed(13.0)),
                        text(t.dj_radio_btn_start).size(13).font(FONT_SEMIBOLD),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::StartDjRadio)
                .style(theme::btn_accent)
                .padding([10, 20]),
            );
        }
        if self.dj_discovery_fetching {
            action_row = action_row.push(
                text("Digging SoundCloud…")
                    .size(11)
                    .color(p.text_muted),
            );
        }

        let mut hero_col = column![
            row![
                canvas(NavIcon {
                    kind: NavIconKind::Dj,
                    color: if active { accent } else { p.text_muted },
                })
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0)),
                text(eyebrow_txt)
                    .size(10)
                    .font(FONT_SEMIBOLD)
                    .color(if active { accent } else { p.text_muted }),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text(headline)
                .size(28)
                .font(FONT_BOLD)
                .color(p.text_primary),
            text(sub_text).size(12).color(p.text_muted),
        ]
        .spacing(6);

        if active
            && let Some(line) = &self.dj_last_spoken_line
        {
            hero_col = hero_col.push(
                text(format!("“{line}”"))
                    .size(12)
                    .color(p.text_muted),
            );
        }

        hero_col = hero_col
            .push(Space::new().height(6))
            .push(action_row)
            .push(Space::new().height(6))
            .push(
                container(Space::new().height(1).width(Length::Fill))
                    .style(theme::hairline_divider),
            )
            .push(
                row![
                    column![
                        text(t.dj_radio_discovery_toggle)
                            .size(12)
                            .font(FONT_MEDIUM)
                            .color(p.text_primary),
                        text(t.dj_radio_discovery_desc)
                            .size(11)
                            .color(p.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    toggler(self.settings.dj_radio_include_discovery)
                        .on_toggle(|_| Message::ToggleDjRadioDiscovery)
                        .size(18.0)
                        .style(theme::toggler_style),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .push(
                row![
                    text(t.dj_voice_title)
                        .size(12)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary),
                    Space::new().width(Length::Fill),
                    pick_list(
                        DjVoiceId::all(),
                        Some(self.settings.dj_voice_id),
                        Message::SelectDjVoiceId,
                    )
                    .style(theme::pick_list_style)
                    .menu_style(theme::pick_list_menu_style)
                    .text_size(11.0)
                    .padding([5, 9])
                    .width(Length::Fixed(190.0)),
                    toggler(self.settings.dj_voice_enabled)
                        .on_toggle(|_| Message::ToggleDjVoiceEnabled)
                        .size(18.0)
                        .style(theme::toggler_style),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );

        let hero_card = container(hero_col.spacing(10))
            .padding([20, 22])
            .width(Length::Fill)
            .style(theme::settings_group);

        // Card 2 — Jump to Vibe or Genre
        let cur_key = cur_chapter.map(|c| c.kind.key());
        let chip = |label: String, kind: DjChapterKind| {
            let is_cur = cur_key.as_deref() == Some(kind.key().as_str());
            button(
                text(label)
                    .size(11)
                    .font(if is_cur { FONT_SEMIBOLD } else { FONT_MEDIUM })
                    .wrapping(text::Wrapping::None),
            )
            .on_press(Message::DjRadioPickChapter(kind))
            .style(move |th, s| theme::btn_segment(th, is_cur, s))
            .padding([7, 12])
        };

        let mut mood_row = row![].spacing(6).align_y(Alignment::Center);
        mood_row = mood_row
            .push(chip(
                t.dj_radio_chip_heavy.to_string(),
                DjChapterKind::HeavyRotation,
            ))
            .push(chip(
                t.dj_radio_chip_throwbacks.to_string(),
                DjChapterKind::Throwbacks,
            ));
        if self.settings.dj_radio_include_discovery {
            let (sa, st) = self
                .dj_discovery_seed_info
                .clone()
                .unwrap_or_else(|| (None, "your library".to_string()));
            mood_row = mood_row.push(chip(
                t.dj_radio_chip_discovery.to_string(),
                DjChapterKind::FreshDiscovery {
                    seed_artist: sa,
                    seed_title: st,
                },
            ));
        }
        if self.feed.len() >= 2 {
            mood_row = mood_row.push(chip(
                t.dj_radio_chip_feed.to_string(),
                DjChapterKind::FromYourFeed,
            ));
        }

        let mut vibe_col = column![
            scrollable(mood_row)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::default()
                ))
                .style(theme::scrollable_style),
        ]
        .spacing(8);

        if !detected_genres.is_empty() {
            let mut genre_row = row![].spacing(6).align_y(Alignment::Center);
            for (genre, count) in detected_genres {
                genre_row = genre_row.push(chip(
                    format!("{genre} ({count})"),
                    DjChapterKind::GenreSpotlight { genre },
                ));
            }
            vibe_col = vibe_col.push(
                scrollable(genre_row)
                    .direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::default()
                    ))
                    .style(theme::scrollable_style),
            );
        }

        let vibes_card = container(vibe_col)
            .padding([14, 16])
            .width(Length::Fill)
            .style(theme::settings_group);

        // Card 3 — Current Set Tracklist
        let playing_id = self.current_track.as_ref().map(|tr| tr.id);
        let mut set_col = column![].spacing(4);
        if let Some(ch) = cur_chapter {
            for (idx, tr) in ch.tracks.iter().enumerate() {
                let is_cur = playing_id == Some(tr.id);
                let thumb: Element<'_, Message> = if let Some(raw) = tr.effective_artwork_url()
                    && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
                {
                    image(handle.clone())
                        .width(36)
                        .height(36)
                        .border_radius(4.0)
                        .content_fit(ContentFit::Cover)
                        .into()
                } else {
                    container(
                        text(artwork_monogram(&tr.title))
                            .size(11)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_muted),
                    )
                    .width(Length::Fixed(36.0))
                    .height(Length::Fixed(36.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(theme::artwork_placeholder)
                    .into()
                };
                let index_el: Element<'_, Message> = if is_cur {
                    canvas(TransportIcon {
                        kind: IconKind::Play,
                        color: accent,
                    })
                    .width(Length::Fixed(10.0))
                    .height(Length::Fixed(10.0))
                    .into()
                } else {
                    text(format!("{}", idx + 1))
                        .size(11)
                        .color(p.text_muted)
                        .into()
                };
                let row_btn = button(
                    row![
                        container(index_el)
                            .width(Length::Fixed(18.0))
                            .align_x(Alignment::Center),
                        thumb,
                        column![
                            text(truncate_chars(&tr.title, 48))
                                .size(13)
                                .font(if is_cur { FONT_SEMIBOLD } else { FONT_MEDIUM })
                                .color(if is_cur { accent } else { p.text_primary })
                                .wrapping(text::Wrapping::None),
                            text(truncate_chars(tr.artist_name(), 44))
                                .size(11)
                                .color(p.text_muted)
                                .wrapping(text::Wrapping::None),
                        ]
                        .spacing(2)
                        .width(Length::Fill),
                        text(format_duration_ms(tr.duration))
                            .size(11)
                            .color(p.text_muted),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::DjRadioPlaySetTrack(tr.id))
                .style(move |th, s| theme::btn_track_row(th, is_cur, s))
                .padding([7, 10])
                .width(Length::Fill);
                set_col = set_col.push(row_btn);
            }
            if let Some(lh) = next_chapter {
                set_col = set_col
                    .push(Space::new().height(4))
                    .push(
                        container(Space::new().height(1).width(Length::Fill))
                            .style(theme::hairline_divider),
                    )
                    .push(Space::new().height(4))
                    .push(
                        text(format!(
                            "{}: {} · {} {}",
                            t.dj_radio_up_next_set,
                            lh.kind.display_title(),
                            lh.tracks.len(),
                            t.tracks_word
                        ))
                        .size(11)
                        .color(p.text_muted),
                    );
            }
        } else {
            set_col = set_col.push(
                text(t.dj_radio_empty_library)
                    .size(12)
                    .color(p.text_muted),
            );
        }

        let set_card = container(set_col)
            .padding([14, 16])
            .width(Length::Fill)
            .style(theme::settings_group);

        let content = column![
            hero_card,
            column![section_header(t.dj_radio_pick_vibe_hdr), vibes_card].spacing(10),
            column![section_header(t.dj_radio_in_this_set), set_card].spacing(10),
        ]
        .spacing(20)
        .padding(iced::Padding {
            top: 26.0,
            right: 32.0,
            bottom: 36.0,
            left: 32.0,
        });

        let enter_offset = (1.0 - self.view_enter_anim.value()) * 14.0;
        let centered = container(
            container(content)
                .max_width(820.0)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center);
        container(
            scrollable(centered)
                .height(Length::Fill)
                .style(theme::scrollable_style),
        )
        .padding(iced::Padding {
            top: enter_offset,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::panel_main)
        .into()
    }

    fn view_studio(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let accent = theme::accent_color(self.settings.theme);
        let xfade_on = self.settings.crossfade_enabled;
        let handles = handles_for_curve(&self.settings.crossfade_curve);
        let linked = handles.linked;

        let section_header = |title: &'static str| {
            container(
                text(title)
                    .size(11)
                    .font(FONT_SEMIBOLD)
                    .color(p.text_muted)
                    .wrapping(text::Wrapping::None),
            )
            .padding(iced::Padding {
                top: 0.0,
                right: 4.0,
                bottom: 0.0,
                left: 4.0,
            })
        };

        let mut xfade_builtins = row![].spacing(5).align_y(Alignment::Center);
        for preset in builtin_crossfade_presets() {
            let active = self.settings.crossfade_curve == preset.curve;
            xfade_builtins = xfade_builtins.push(
                button(text(preset.name).size(11).font(FONT_MEDIUM))
                    .on_press(Message::SelectCrossfadeCurve(preset.curve))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([5, 10]),
            );
        }
        for preset in &self.settings.custom_crossfade_presets {
            let active = self.settings.crossfade_curve == preset.curve;
            let del_name = preset.name.clone();
            let curve_clone = preset.curve.clone();
            xfade_builtins = xfade_builtins.push(
                row![
                    button(text(&preset.name).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SelectCrossfadeCurve(curve_clone))
                        .style(move |t, s| theme::btn_ghost(t, active, s))
                        .padding([5, 10]),
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::CloseSmall,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(10.0))
                        .height(Length::Fixed(10.0)),
                    )
                    .on_press(Message::DeleteCrossfadePreset(del_name))
                    .style(move |t, s| theme::btn_ghost(t, false, s))
                    .padding([5, 5]),
                ]
                .spacing(2)
                .align_y(Alignment::Center),
            );
        }
        xfade_builtins = xfade_builtins.push(
            button(
                row![
                    canvas(UiIcon {
                        kind: UiIconKind::Plus,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(11.0))
                    .height(Length::Fixed(11.0)),
                    text(t.btn_save_preset).size(11).font(FONT_MEDIUM),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleXfadeSaveRow)
            .style(theme::btn_subtle)
            .padding([5, 10]),
        );

        let bezier_plot = canvas(BezierEditor {
            curve: &self.settings.crossfade_curve,
            accent,
            on_drag: bezier_drag_msg,
        })
        .width(Length::Fill)
        .height(Length::Fixed(180.0));

        let linked_seg = container(
            row![
                button(text(t.seg_linked).size(11).font(FONT_MEDIUM))
                    .on_press_maybe((!linked).then_some(Message::ToggleBezierLinked))
                    .style(move |t, s| theme::btn_segment(t, linked, s))
                    .padding([4, 10]),
                button(text(t.seg_split).size(11).font(FONT_MEDIUM))
                    .on_press_maybe(linked.then_some(Message::ToggleBezierLinked))
                    .style(move |t, s| theme::btn_segment(t, !linked, s))
                    .padding([4, 10]),
            ]
            .spacing(2),
        )
        .padding(3)
        .style(theme::segmented_track);

        let mut xfade_col = column![
            row![
                column![
                    text(t.studio_xfade_title)
                        .size(14)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_primary),
                    text(t.studio_xfade_desc)
                        .size(11)
                        .color(p.text_muted),
                ]
                .spacing(2)
                .width(Length::Fill),
                linked_seg,
                toggler(xfade_on)
                    .on_toggle(|_| Message::ToggleCrossfade)
                    .size(20.0)
                    .style(theme::toggler_style),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            row![
                text(format!("{} · {:.1} s", t.lbl_duration, self.settings.crossfade_duration_secs))
                    .size(12)
                    .color(p.text_muted)
                    .width(Length::Fixed(104.0)),
                slider(
                    1.0_f32..=15.0_f32,
                    self.settings.crossfade_duration_secs,
                    Message::CrossfadeDurationChanged,
                )
                .step(0.5_f32)
                .style(theme::slider_style)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            bezier_plot,
            xfade_builtins.wrap().vertical_spacing(6.0),
        ]
        .spacing(12);

        if self.xfade_save_open {
            xfade_col = xfade_col.push(
                row![
                    text_input("Custom curve name...", &self.xfade_preset_name)
                        .on_input(Message::CrossfadePresetNameChanged)
                        .on_submit(Message::SaveCrossfadePreset)
                        .style(theme::input_dark)
                        .padding([6, 10])
                        .size(12)
                        .width(Length::Fixed(220.0)),
                    button(text(t.btn_save).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SaveCrossfadePreset)
                        .style(theme::btn_accent)
                        .padding([6, 12]),
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::CloseSmall,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(12.0))
                        .height(Length::Fixed(12.0)),
                    )
                    .on_press(Message::ToggleXfadeSaveRow)
                    .style(move |t, s| theme::btn_ghost(t, false, s))
                    .padding([6, 7]),
                    text(format!(
                        "{}/{MAX_CUSTOM_PRESETS}",
                        self.settings.custom_crossfade_presets.len()
                    ))
                    .size(11)
                    .color(p.text_muted),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }

        let xfade_card = container(xfade_col)
            .padding([16, 18])
            .width(Length::Fill)
            .style(theme::settings_group);

        let eq_on = self.settings.eq.enabled;
        let mut eq_presets_row = row![].spacing(6).align_y(Alignment::Center);
        for preset in builtin_eq_presets() {
            let active = self.settings.eq.preset_name == preset.name;
            let p_name = preset.name.clone();
            eq_presets_row = eq_presets_row.push(
                button(text(p_name).size(11).font(FONT_MEDIUM))
                    .on_press(Message::ApplyEqPreset(preset))
                    .style(move |t, s| theme::btn_ghost(t, active, s))
                    .padding([5, 10]),
            );
        }
        for preset in &self.settings.custom_eq_presets {
            let active = self.settings.eq.preset_name == preset.name;
            let del_name = preset.name.clone();
            let p_clone = preset.clone();
            eq_presets_row = eq_presets_row.push(
                row![
                    button(text(&preset.name).size(11).font(FONT_MEDIUM))
                        .on_press(Message::ApplyEqPreset(p_clone))
                        .style(move |t, s| theme::btn_ghost(t, active, s))
                        .padding([5, 10]),
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::CloseSmall,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(10.0))
                        .height(Length::Fixed(10.0)),
                    )
                    .on_press(Message::DeleteEqPreset(del_name))
                    .style(move |t, s| theme::btn_ghost(t, false, s))
                    .padding([5, 5]),
                ]
                .spacing(2)
                .align_y(Alignment::Center),
            );
        }
        eq_presets_row = eq_presets_row.push(
            button(
                row![
                    canvas(UiIcon {
                        kind: UiIconKind::Plus,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(11.0))
                    .height(Length::Fixed(11.0)),
                    text(t.btn_save_preset).size(11).font(FONT_MEDIUM),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleEqSaveRow)
            .style(theme::btn_subtle)
            .padding([5, 10]),
        );

        let eq_graph = container(
            canvas(EqCurveEditor {
                bands_db: self.settings.eq.bands_db,
                enabled: eq_on,
                accent,
                on_band_change: Message::EqBandChanged,
            })
            .width(Length::Fill)
            .height(Length::Fixed(230.0)),
        )
        .padding([4, 6])
        .width(Length::Fill)
        .style(theme::eq_graph_surface);

        let mut eq_col = column![
            row![
                text(t.studio_eq_title)
                    .size(15)
                    .font(FONT_SEMIBOLD)
                    .color(p.text_primary),
                Space::new().width(Length::Fill),
                toggler(eq_on)
                    .on_toggle(|_| Message::ToggleEqEnabled)
                    .size(20.0)
                    .style(theme::toggler_style),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            eq_presets_row.wrap().vertical_spacing(6.0),
        ]
        .spacing(10);

        if self.eq_save_open {
            eq_col = eq_col.push(
                row![
                    text_input("My sound", &self.eq_preset_name)
                        .on_input(Message::EqPresetNameChanged)
                        .on_submit(Message::SaveEqPreset)
                        .style(theme::input_dark)
                        .padding([6, 10])
                        .size(12)
                        .width(Length::Fixed(220.0)),
                    button(text(t.btn_save).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SaveEqPreset)
                        .style(theme::btn_accent)
                        .padding([6, 12]),
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::CloseSmall,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(12.0))
                        .height(Length::Fixed(12.0)),
                    )
                    .on_press(Message::ToggleEqSaveRow)
                    .style(move |t, s| theme::btn_ghost(t, false, s))
                    .padding([6, 7]),
                    text(format!(
                        "{}/{MAX_CUSTOM_PRESETS}",
                        self.settings.custom_eq_presets.len()
                    ))
                    .size(11)
                    .color(p.text_muted),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }

        eq_col = eq_col.push(eq_graph).push(
            row![
                text(t.studio_eq_hint)
                    .size(11)
                    .color(p.text_muted),
                Space::new().width(Length::Fill),
                button(text(t.btn_reset).size(11).font(FONT_MEDIUM))
                    .on_press(Message::ResetEqFlat)
                    .style(theme::btn_subtle)
                    .padding([5, 12]),
            ]
            .align_y(Alignment::Center),
        );

        let eq_card = container(eq_col)
            .padding([16, 18])
            .width(Length::Fill)
            .style(theme::settings_group);

        let al_on = self.settings.auto_level_enabled;
        let al_target = self.settings.auto_level_target;
        let effective_al = self
            .current_auto_level
            .map(|s| (s, true))
            .or_else(|| self.engine.as_ref().and_then(AudioEngine::active_deck_auto_level));
        let al_info = if let Some((s, is_complete)) = effective_al {
            let lin = if is_complete {
                sc_audio::compute_auto_level_gain(&s, al_target.target_lufs())
            } else {
                sc_audio::compute_provisional_auto_level_gain(&s, al_target.target_lufs())
            };
            let db = if lin.is_finite() && lin > 0.0 {
                20.0 * lin.log10()
            } else {
                0.0
            };
            if is_complete {
                format!(
                    "{:.1} LUFS · {:+.1} dB · Peak {:.1} dBFS",
                    s.integrated_lufs, db, s.peak_db
                )
            } else {
                format!("{:.1} LUFS (live) · {:+.1} dB", s.integrated_lufs, db)
            }
        } else {
            t.studio_autolevel_desc.to_string()
        };
        let mut al_target_row = row![].spacing(2);
        for target_opt in AutoLevelTarget::ALL {
            let active = al_target == target_opt;
            al_target_row = al_target_row.push(
                button(text(target_opt.label()).size(11).font(FONT_MEDIUM))
                    .on_press(Message::SetAutoLevelTarget(target_opt))
                    .style(move |t, s| theme::btn_segment(t, active, s))
                    .padding([4, 10]),
            );
        }

        let sleep_choices = [
            (t.sleep_off, SleepTimerChoice::Off),
            ("15m", SleepTimerChoice::Minutes(15)),
            ("30m", SleepTimerChoice::Minutes(30)),
            ("45m", SleepTimerChoice::Minutes(45)),
            ("60m", SleepTimerChoice::Minutes(60)),
            (t.sleep_end_of_track, SleepTimerChoice::EndOfTrack),
        ];
        let mut sleep_row = row![].spacing(2);
        for (lbl, ch) in sleep_choices {
            let active = self.sleep_timer_choice == ch;
            sleep_row = sleep_row.push(
                button(text(lbl).size(11).font(FONT_MEDIUM))
                    .on_press(Message::SetSleepTimer(ch))
                    .style(move |t, s| theme::btn_segment(t, active, s))
                    .padding([5, 10]),
            );
        }

        let al_sleep_card = container(
            column![
                row![
                    column![
                        text(t.studio_autolevel_title)
                            .size(14)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_primary),
                        text(al_info).size(11).color(p.text_muted),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    toggler(al_on)
                        .on_toggle(|_| Message::ToggleAutoLevel)
                        .size(20.0)
                        .style(theme::toggler_style),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                al_target_row,
                container(Space::new().height(1).width(Length::Fill))
                    .style(theme::hairline_divider),
                row![
                    text(t.studio_sleep_title)
                        .size(14)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_primary),
                    Space::new().width(Length::Fill),
                    text(
                        self.sleep_badge_text()
                            .unwrap_or_else(|| t.studio_sleep_inactive.to_string())
                    )
                    .size(11)
                    .color(if self.sleep_timer_choice != SleepTimerChoice::Off {
                        p.success
                    } else {
                        p.text_muted
                    }),
                ]
                .align_y(Alignment::Center),
                scrollable(
                    container(sleep_row)
                        .padding(3)
                        .style(theme::segmented_track),
                )
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::default()
                ))
                .style(theme::scrollable_style),
            ]
            .spacing(12),
        )
        .padding([16, 18])
        .width(Length::Fill)
        .style(theme::settings_group);

        let dj_on = self.settings.true_dj_enabled;
        let mut arch_row = row![].spacing(2);
        for &arch in DjArchetype::all() {
            let active = self.settings.dj_archetype == arch;
            arch_row = arch_row.push(
                button(text(i18n::dj_archetype_label(t, arch)).size(11).font(FONT_MEDIUM))
                    .on_press(Message::SelectDjArchetype(arch))
                    .style(move |t, s| theme::btn_segment(t, active, s))
                    .padding([5, 10]),
            );
        }

        let mut dj_col = column![
            row![
                column![
                    text("True DJ")
                        .size(14)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_primary),
                    text(t.studio_dj_desc)
                        .size(11)
                        .color(p.text_muted),
                ]
                .spacing(2)
                .width(Length::Fill),
                toggler(dj_on)
                    .on_toggle(|_| Message::ToggleTrueDj)
                    .size(20.0)
                    .style(theme::toggler_style),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            scrollable(
                container(arch_row)
                    .padding(3)
                    .style(theme::segmented_track),
            )
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::default()
            ))
            .style(theme::scrollable_style),
            row![
                button(text(t.btn_dj_optimize).size(11).font(FONT_MEDIUM))
                    .on_press(Message::OptimizeQueueDjNow)
                    .style(theme::btn_accent)
                    .padding([6, 12]),
                button(
                    text(if self.dj_expand_in_flight {
                        t.btn_dj_expanding
                    } else {
                        t.btn_dj_expand
                    })
                    .size(11)
                    .font(FONT_MEDIUM),
                )
                .on_press(Message::DjExpandRelated)
                .style(theme::btn_subtle)
                .padding([6, 12]),
                text(self.last_dj_status.as_deref().unwrap_or(""))
                    .size(11)
                    .color(p.text_muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            container(Space::new().height(1).width(Length::Fill))
                .style(theme::hairline_divider),
            row![
                column![
                    text(t.dj_voice_title)
                        .size(14)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_primary),
                    text(t.dj_voice_desc)
                        .size(11)
                        .color(p.text_muted),
                ]
                .spacing(2)
                .width(Length::Fill),
                toggler(self.settings.dj_voice_enabled)
                    .on_toggle(|_| Message::ToggleDjVoiceEnabled)
                    .size(20.0)
                    .style(theme::toggler_style),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        ]
        .spacing(12);

        if self.settings.dj_voice_enabled {
            let mut model_seg = row![].spacing(2);
            for &mdl in DjVoiceModel::all() {
                let active = self.settings.dj_voice_model == mdl;
                model_seg = model_seg.push(
                    button(text(mdl.label()).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SelectDjVoiceModel(mdl))
                        .style(move |t, s| theme::btn_segment(t, active, s))
                        .padding([5, 10]),
                );
            }
            let mut freq_seg = row![].spacing(2);
            for &fq in DjTalkFrequency::all() {
                let active = self.settings.dj_talk_frequency == fq;
                freq_seg = freq_seg.push(
                    button(text(i18n::dj_freq_label(t, fq)).size(11).font(FONT_MEDIUM))
                        .on_press(Message::SelectDjTalkFrequency(fq))
                        .style(move |t, s| theme::btn_segment(t, active, s))
                        .padding([5, 10]),
                );
            }

            dj_col = dj_col
                .push(
                    row![
                        text(t.lbl_host_voice)
                            .size(12)
                            .color(p.text_muted)
                            .width(Length::Fixed(110.0)),
                        pick_list(
                            DjVoiceId::all(),
                            Some(self.settings.dj_voice_id),
                            Message::SelectDjVoiceId,
                        )
                        .style(theme::pick_list_style)
                        .menu_style(theme::pick_list_menu_style)
                        .text_size(12.0)
                        .padding([6, 10])
                        .width(Length::Fixed(240.0)),
                        button(text(t.btn_test_voice).size(11).font(FONT_MEDIUM))
                            .on_press(Message::PreviewDjVoice)
                            .style(theme::btn_subtle)
                            .padding([6, 12]),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .push(
                    row![
                        text(t.lbl_voice_engine)
                            .size(12)
                            .color(p.text_muted)
                            .width(Length::Fixed(110.0)),
                        scrollable(
                            container(model_seg)
                                .padding(3)
                                .style(theme::segmented_track),
                        )
                        .direction(scrollable::Direction::Horizontal(
                            scrollable::Scrollbar::default()
                        ))
                        .style(theme::scrollable_style),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .push(
                    text(self.settings.dj_voice_model.subtitle())
                        .size(11)
                        .color(p.text_muted),
                )
                .push(
                    row![
                        text(t.lbl_commentary)
                            .size(12)
                            .color(p.text_muted)
                            .width(Length::Fixed(110.0)),
                        scrollable(
                            container(freq_seg)
                                .padding(3)
                                .style(theme::segmented_track),
                        )
                        .direction(scrollable::Direction::Horizontal(
                            scrollable::Scrollbar::default()
                        ))
                        .style(theme::scrollable_style),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .push(
                    row![
                        text(format!(
                            "{} · {}%",
                            t.lbl_voice_volume,
                            (self.settings.dj_voice_volume * 100.0).round() as u32
                        ))
                        .size(12)
                        .color(p.text_muted)
                        .width(Length::Fixed(118.0)),
                        slider(
                            0.20_f32..=1.40_f32,
                            self.settings.dj_voice_volume,
                            Message::DjVoiceVolumeChanged,
                        )
                        .step(0.05_f32)
                        .style(theme::slider_style)
                        .width(Length::Fill),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                );

            let status_el: Element<'_, Message> = match &self.dj_voice_status {
                DjVoiceStatus::Off => text(t.voice_stopped)
                    .size(11)
                    .color(p.text_muted)
                    .into(),
                DjVoiceStatus::Starting => text(t.voice_starting)
                    .size(11)
                    .color(p.text_muted)
                    .into(),
                DjVoiceStatus::Downloading { progress, detail } => {
                    let frac = (*progress as f32 / 100.0).clamp(0.0, 1.0);
                    let filled_pct = (frac * 100.0).round() as u16;
                    let empty_pct = 100_u16.saturating_sub(filled_pct);
                    let mut bar_row = row![
                        container(Space::new().height(3).width(Length::Fill))
                            .width(Length::FillPortion(filled_pct.max(1)))
                            .style(move |_| container::Style {
                                background: Some(accent.into()),
                                border: iced::Border {
                                    radius: 2.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                    ]
                    .width(Length::Fill);
                    if empty_pct > 0 {
                        bar_row = bar_row.push(
                            Space::new()
                                .height(3)
                                .width(Length::FillPortion(empty_pct)),
                        );
                    }
                    column![
                        text(format!("{detail} ({progress}%)"))
                            .size(11)
                            .color(p.text_muted),
                        container(bar_row)
                            .width(Length::Fill)
                            .height(Length::Fixed(3.0))
                            .style(move |_| container::Style {
                                background: Some(p.bg_base.into()),
                                border: iced::Border {
                                    radius: 2.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }),
                    ]
                    .spacing(6)
                    .into()
                }
                DjVoiceStatus::Loading { detail } => {
                    text(detail.as_str()).size(11).color(p.text_muted).into()
                }
                DjVoiceStatus::Ready { detail } => {
                    let mut col = column![text(detail.as_str()).size(11).color(p.text_muted)]
                        .spacing(3);
                    if let Some(line) = &self.dj_last_spoken_line {
                        col = col.push(
                            text(format!("“{line}”"))
                                .size(11)
                                .color(p.text_muted),
                        );
                    }
                    col.into()
                }
                DjVoiceStatus::Error(err) => {
                    text(err.as_str()).size(11).color(p.danger).into()
                }
            };
            dj_col = dj_col.push(status_el);
        }

        let dj_card = container(dj_col)
            .padding([16, 18])
            .width(Length::Fill)
            .style(theme::settings_group);

        let studio_header = column![
            text(t.studio_title)
                .size(24)
                .font(FONT_BOLD)
                .color(p.text_primary),
            text(t.studio_subtitle)
                .size(12)
                .color(p.text_muted),
        ]
        .spacing(3);

        let fx_presets: [(&'static str, f32, f32, f32); 5] = [
            (t.fx_preset_normal, 1.0, 0.0, 0.55),
            (t.fx_preset_slowed, 0.85, 0.0, 0.55),
            (t.fx_preset_slowed_reverb, 0.84, 0.35, 0.78),
            (t.fx_preset_nightcore, 1.24, 0.0, 0.50),
            (t.fx_preset_dreamy, 0.94, 0.48, 0.88),
        ];
        let mut fx_presets_row = row![].spacing(4);
        for (lbl, speed, mix, room) in fx_presets {
            let active = (self.settings.playback_speed - speed).abs() < 0.015
                && (self.settings.reverb_mix - mix).abs() < 0.015
                && (mix <= 0.005 || (self.settings.reverb_room - room).abs() < 0.02);
            fx_presets_row = fx_presets_row.push(
                button(text(lbl).size(11).font(FONT_MEDIUM))
                    .on_press(Message::ApplyAudioFxPreset { speed, mix, room })
                    .style(move |th, s| theme::btn_segment(th, active, s))
                    .padding([5, 10]),
            );
        }
        let fx_active_badge = if (self.settings.playback_speed - 1.0).abs() > 0.005
            && self.settings.reverb_mix > 0.005
        {
            format!(
                "{:.2}× · {}%",
                self.settings.playback_speed,
                (self.settings.reverb_mix * 100.0).round() as u32
            )
        } else if (self.settings.playback_speed - 1.0).abs() > 0.005 {
            format!("{:.2}×", self.settings.playback_speed)
        } else if self.settings.reverb_mix > 0.005 {
            format!(
                "{} {}%",
                t.fx_reverb_label,
                (self.settings.reverb_mix * 100.0).round() as u32
            )
        } else {
            t.fx_preset_normal.to_string()
        };
        let fx_card = container(
            column![
                row![
                    text(t.fx_section_title)
                        .size(15)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_primary),
                    container(text(fx_active_badge).size(10).font(FONT_SEMIBOLD))
                        .padding([3, 8])
                        .style(theme::fx_badge_pill),
                    Space::new().width(Length::Fill),
                    button(text(t.fx_reset).size(11).font(FONT_MEDIUM))
                        .on_press(Message::ApplyAudioFxPreset {
                            speed: 1.0,
                            mix: 0.0,
                            room: 0.55,
                        })
                        .style(theme::btn_subtle)
                        .padding([5, 12]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                fx_presets_row.wrap().vertical_spacing(6.0),
                row![
                    text(t.fx_speed_label)
                        .size(12)
                        .color(p.text_muted)
                        .width(Length::Fixed(118.0)),
                    slider(
                        0.65_f32..=1.50_f32,
                        self.settings.playback_speed,
                        Message::PlaybackSpeedChanged,
                    )
                    .step(0.01_f32)
                    .style(theme::slider_style)
                    .width(Length::Fill),
                    text(format!("{:.2}×", self.settings.playback_speed))
                        .size(12)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary)
                        .width(Length::Fixed(52.0)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                row![
                    text(t.fx_reverb_mix_label)
                        .size(12)
                        .color(p.text_muted)
                        .width(Length::Fixed(118.0)),
                    slider(
                        0.0_f32..=0.85_f32,
                        self.settings.reverb_mix,
                        Message::ReverbMixChanged,
                    )
                    .step(0.01_f32)
                    .style(theme::slider_style)
                    .width(Length::Fill),
                    text(format!("{}%", (self.settings.reverb_mix * 100.0).round() as u32))
                        .size(12)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary)
                        .width(Length::Fixed(52.0)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                row![
                    text(t.fx_reverb_room_label)
                        .size(12)
                        .color(p.text_muted)
                        .width(Length::Fixed(118.0)),
                    slider(
                        0.15_f32..=0.95_f32,
                        self.settings.reverb_room,
                        Message::ReverbRoomChanged,
                    )
                    .step(0.01_f32)
                    .style(theme::slider_style)
                    .width(Length::Fill),
                    text(format!(
                        "{}%",
                        (self.settings.reverb_room * 100.0).round() as u32
                    ))
                    .size(12)
                    .font(FONT_MEDIUM)
                    .color(p.text_primary)
                    .width(Length::Fixed(52.0)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
                text(t.fx_native_only_hint).size(11).color(p.text_muted),
            ]
            .spacing(12),
        )
        .padding([16, 18])
        .width(Length::Fill)
        .style(theme::settings_group);

        let content = column![
            studio_header,
            column![section_header(t.sec_crossfade), xfade_card].spacing(10),
            column![section_header(t.sec_equalizer), eq_card].spacing(10),
            column![section_header(t.fx_section_title), fx_card].spacing(10),
            column![section_header(t.sec_loudness_timer), al_sleep_card].spacing(10),
            column![section_header(t.sec_true_dj), dj_card].spacing(10),
        ]
        .spacing(22)
        .padding(iced::Padding {
            top: 26.0,
            right: 32.0,
            bottom: 36.0,
            left: 32.0,
        });

        let enter_offset = (1.0 - self.view_enter_anim.value()) * 14.0;
        let centered = container(
            container(content)
                .max_width(820.0)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center);
        container(
            scrollable(centered)
                .height(Length::Fill)
                .style(theme::scrollable_style),
        )
        .padding(iced::Padding {
            top: enter_offset,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::panel_main)
        .into()
    }

    fn view_stats(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let total_mins = self.stats_summary.total_played_ms / 60_000;
        let hours = total_mins / 60;
        let mins = total_mins % 60;
        let accent = theme::accent_color(self.settings.theme);
        let playing_id = self.current_track.as_ref().map(|t| t.id);

        let stat_card = |label: &'static str, value: String| {
            container(
                column![
                    text(label)
                        .size(10)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted),
                    text(value)
                        .size(22)
                        .font(FONT_BOLD)
                        .color(p.text_primary),
                ]
                .spacing(5),
            )
            .padding([14, 16])
            .width(Length::Fill)
            .style(theme::settings_group)
        };

        let cards = row![
            stat_card(t.stat_listening_time, format!("{hours}h {mins}m")),
            stat_card(t.stat_total_plays, self.stats_summary.total_plays.to_string()),
            stat_card(t.stat_unique_tracks, self.stats_summary.unique_tracks.to_string()),
            stat_card(t.stat_queue_round, format!("R{}", self.queue.round())),
        ]
        .spacing(12);

        let mut list_col = column![].spacing(4);
        if self.stats_top_tracks.is_empty() {
            list_col = list_col.push(
                container(
                    text(t.stats_empty)
                        .size(12)
                        .color(p.text_muted),
                )
                .padding([20, 16])
                .width(Length::Fill),
            );
        } else {
            for (i, item) in self.stats_top_tracks.iter().take(25).enumerate() {
                let tid = item.stats.track_id;
                let is_playing = playing_id == Some(tid);
                let title = item
                    .title
                    .clone()
                    .unwrap_or_else(|| format!("Track #{tid}"));
                let artist = item
                    .artist
                    .clone()
                    .unwrap_or_else(|| "Unknown Artist".to_string());
                let t_mins = item.stats.total_played_ms / 60_000;
                let known_track = self.find_known_track(tid);
                let url = known_track.as_ref().map(safe_track_url);

                let thumb: Element<'_, Message> = if let Some(raw) = known_track
                    .as_ref()
                    .and_then(|t| t.effective_artwork_url())
                    && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
                {
                    image(handle.clone())
                        .width(40)
                        .height(40)
                        .border_radius(7.0)
                        .content_fit(ContentFit::Cover)
                        .into()
                } else {
                    container(
                        text(artwork_monogram(&title))
                            .size(12)
                            .font(FONT_SEMIBOLD)
                            .color(p.text_muted),
                    )
                    .width(Length::Fixed(40.0))
                    .height(Length::Fixed(40.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(theme::artwork_placeholder)
                    .into()
                };

                let row_btn = button(
                    row![
                        text(format!("#{}", i + 1))
                            .size(12)
                            .font(FONT_MEDIUM)
                            .color(if i < 3 { accent } else { p.text_muted })
                            .width(Length::Fixed(28.0)),
                        thumb,
                        container(
                            column![
                                text(truncate_for_width(&title, 440.0, 13.0))
                                    .size(13)
                                    .font(FONT_MEDIUM)
                                    .color(if is_playing { accent } else { p.text_primary })
                                    .wrapping(text::Wrapping::None),
                                text(truncate_for_width(&artist, 440.0, 11.5))
                                    .size(11.5)
                                    .color(p.text_muted)
                                    .wrapping(text::Wrapping::None),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                        )
                        .width(Length::Fill)
                        .clip(true),
                        text(format!("{} {} · {}m", item.stats.play_count, t.plays_word, t_mins))
                            .size(11.5)
                            .color(p.text_muted)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(12)
                    .height(Length::Fill)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::PlayStatTrack {
                    track_id: tid,
                    play_next: false,
                })
                .style(move |t, s| theme::btn_track_row(t, is_playing, s))
                .padding([0, 14])
                .height(Length::Fixed(58.0))
                .width(Length::Fill);

                list_col = list_col.push(mouse_area(row_btn).on_right_press(
                    Message::OpenContextMenu(ContextMenuTarget::StatTrack {
                        track_id: tid,
                        title,
                        url,
                    }),
                ));
            }
        }

        let top_group = container(list_col)
            .padding(6)
            .width(Length::Fill)
            .style(theme::settings_group);

        let content = column![
            row![
                column![
                    text(t.stats_title)
                        .size(24)
                        .font(FONT_BOLD)
                        .color(p.text_primary),
                    text(t.stats_subtitle)
                        .size(12)
                        .color(p.text_muted),
                ]
                .spacing(3)
                .width(Length::Fill),
                icon_tooltip(
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::Refresh,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(15.0))
                        .height(Length::Fixed(15.0)),
                    )
                    .on_press(Message::RefreshStats)
                    .style(theme::btn_icon_muted)
                    .padding([7, 8]),
                    t.tip_refresh_stats,
                    tooltip::Position::Left,
                ),
            ]
            .align_y(Alignment::Center),
            cards,
            column![
                container(
                    text(t.stats_top_hdr)
                        .size(11)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted),
                )
                .padding([0, 4]),
                top_group,
            ]
            .spacing(10),
        ]
        .spacing(22)
        .padding(iced::Padding {
            top: 26.0,
            right: 32.0,
            bottom: 36.0,
            left: 32.0,
        });

        let enter_offset = (1.0 - self.view_enter_anim.value()) * 14.0;
        let centered = container(
            container(content)
                .max_width(820.0)
                .width(Length::Fill),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center);
        container(
            scrollable(centered)
                .height(Length::Fill)
                .style(theme::scrollable_style),
        )
        .padding(iced::Padding {
            top: enter_offset,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::panel_main)
        .into()
    }

    fn view_main(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let m = self.layout_metrics();
        let mode = self.settings.theme;
        let accent = theme::accent_color(mode);
        let header_title = match &self.active_nav {
            ActiveNav::Feed => t.nav_feed.to_string(),
            ActiveNav::Likes
            | ActiveNav::DjRadio
            | ActiveNav::Studio
            | ActiveNav::Stats
            | ActiveNav::Settings => t.liked_tracks_title.to_string(),
            ActiveNav::Playlist(pid) => self
                .loaded_playlists
                .get(pid)
                .or_else(|| self.playlists.iter().find(|p| p.id == *pid))
                .map(|p| p.title.clone())
                .unwrap_or_else(|| format!("Playlist #{pid}")),
            ActiveNav::Search => format!("{}: {}", t.nav_search, self.search_query),
            ActiveNav::PasteUrl => self.resolved_title.clone(),
        };
        let all_tracks = self.current_source_tracks();
        let all_count = all_tracks.len();
        let tracks = self.displayed_main_tracks();
        let action_url = self.current_source_action_url();

        let total_ms: u64 = all_tracks.iter().map(|t| t.duration).sum();
        let total_mins = total_ms / 60_000;
        let subtitle = if total_mins >= 60 {
            format!(
                "{} {} · {}h {}m{}",
                all_count,
                t.tracks_word,
                total_mins / 60,
                total_mins % 60,
                if self.loading { format!(" · {}", t.loading_tracks) } else { String::new() }
            )
        } else {
            format!(
                "{} {} · {}m{}",
                all_count,
                t.tracks_word,
                total_mins,
                if self.loading { format!(" · {}", t.loading_tracks) } else { String::new() }
            )
        };

        let hero_art_url = match &self.active_nav {
            ActiveNav::Playlist(pid) => self
                .playlists
                .iter()
                .find(|p| p.id == *pid)
                .and_then(|p| playlist_cover_url(p, self.loaded_playlists.get(pid)))
                .or_else(|| {
                    self.loaded_playlists
                        .get(pid)
                        .and_then(|p| playlist_cover_url(p, None))
                })
                .map(str::to_string),
            ActiveNav::Likes => None,
            _ => tracks
                .first()
                .and_then(|t| t.effective_artwork_url())
                .map(str::to_string),
        };

        let hero_layout = theme::theme_layout(mode);
        let hero_cover_radius = match hero_layout {
            theme::ThemeLayout::AppleMusic => 10.0,
            theme::ThemeLayout::LiquidGlass => 12.0,
            theme::ThemeLayout::Spotify => 6.0,
            theme::ThemeLayout::StudioMatte => 4.0,
        };
        let hero_cover: Element<'_, Message> = if self.active_nav == ActiveNav::Likes {
            container(
                canvas(TransportIcon {
                    kind: IconKind::Heart,
                    color: iced::Color::WHITE,
                })
                .width(Length::Fixed(if m.hero_cover_sz < 104.0 { 28.0 } else { 36.0 }))
                .height(Length::Fixed(if m.hero_cover_sz < 104.0 { 28.0 } else { 36.0 })),
            )
            .width(Length::Fixed(m.hero_cover_sz))
            .height(Length::Fixed(m.hero_cover_sz))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_| theme::likes_cover_art(mode))
            .into()
        } else if let Some(raw) = hero_art_url.as_deref()
            && let Some(handle) = self
                .artwork_cache
                .get(&large_artwork_url(raw))
                .or_else(|| self.artwork_cache.get(&thumbnail_url(raw)))
        {
            image(handle.clone())
                .width(m.hero_cover_sz)
                .height(m.hero_cover_sz)
                .border_radius(hero_cover_radius)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            container(
                text(artwork_monogram(&header_title))
                    .size(if m.hero_cover_sz < 104.0 { 22 } else { 28 })
                    .font(FONT_BOLD)
                    .color(p.text_muted),
            )
            .width(Length::Fixed(m.hero_cover_sz))
            .height(Length::Fixed(m.hero_cover_sz))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(theme::artwork_placeholder)
            .into()
        };

        let hero_eyebrow = match &self.active_nav {
            ActiveNav::Feed => t.eyebrow_feed,
            ActiveNav::Playlist(_) => t.eyebrow_playlist,
            ActiveNav::Search => t.eyebrow_search,
            ActiveNav::PasteUrl => t.eyebrow_url,
            _ => t.eyebrow_likes,
        };
        let hero_title_size: f32 = if m.hero_cover_sz < 108.0 { 28.0 } else { 36.0 };
        let playing_this_source = self.is_playing()
            && self.queue.active_sources().iter().any(|(s, _)| match &self.active_nav {
                ActiveNav::Likes => *s == SourceId::Likes,
                ActiveNav::Feed => *s == SourceId::Feed,
                ActiveNav::Playlist(pid) => *s == SourceId::Playlist(*pid),
                ActiveNav::Search => *s == SourceId::Search(self.search_query.clone()),
                ActiveNav::PasteUrl => *s == SourceId::Search(self.resolved_title.clone()),
                _ => false,
            });
        let play_msg = if playing_this_source {
            Message::TogglePlayPause
        } else {
            Message::PlayFromActiveSource(None, false)
        };
        let shuffle_on = self.queue.shuffle_enabled();
        let mut hero_actions = row![]
            .spacing(if hero_layout == theme::ThemeLayout::AppleMusic {
                8
            } else {
                6
            })
            .align_y(Alignment::Center);
        if hero_layout == theme::ThemeLayout::AppleMusic {
            hero_actions = hero_actions
                .push(
                    button(
                        row![
                            canvas(TransportIcon {
                                kind: if playing_this_source {
                                    IconKind::Pause
                                } else {
                                    IconKind::Play
                                },
                                color: p.on_accent,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                            text(if playing_this_source {
                                t.tip_pause
                            } else {
                                t.tip_play
                            })
                            .size(12.5)
                            .font(FONT_SEMIBOLD)
                            .color(p.on_accent),
                        ]
                        .spacing(7)
                        .align_y(Alignment::Center),
                    )
                    .on_press(play_msg)
                    .style(theme::btn_apple_play_pill)
                    .padding([8, 22]),
                )
                .push(
                    button(
                        row![
                            canvas(TransportIcon {
                                kind: IconKind::Shuffle,
                                color: accent,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                            text(t.tip_shuffle)
                                .size(12.5)
                                .font(FONT_SEMIBOLD)
                                .color(accent),
                        ]
                        .spacing(7)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::ToggleShuffle)
                    .style(theme::btn_apple_shuffle_pill)
                    .padding([8, 18]),
                );
        } else {
            let play_sz = if hero_layout == theme::ThemeLayout::Spotify {
                48.0
            } else {
                40.0
            };
            hero_actions = hero_actions
                .push(icon_tooltip(
                    button(
                        container(
                            canvas(TransportIcon {
                                kind: if playing_this_source {
                                    IconKind::Pause
                                } else {
                                    IconKind::Play
                                },
                                color: p.play_cta_fg,
                            })
                            .width(Length::Fixed(if play_sz > 44.0 { 18.0 } else { 16.0 }))
                            .height(Length::Fixed(if play_sz > 44.0 { 18.0 } else { 16.0 })),
                        )
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                    )
                    .on_press(play_msg)
                    .style(theme::btn_play_primary)
                    .width(Length::Fixed(play_sz))
                    .height(Length::Fixed(play_sz))
                    .padding(0),
                    if playing_this_source { t.tip_pause } else { t.tip_play },
                    tooltip::Position::Bottom,
                ))
                .push(icon_tooltip(
                    button(
                        canvas(TransportIcon {
                            kind: IconKind::Shuffle,
                            color: if shuffle_on { accent } else { p.text_muted },
                        })
                        .width(Length::Fixed(16.0))
                        .height(Length::Fixed(16.0)),
                    )
                    .on_press(Message::ToggleShuffle)
                    .style(theme::btn_icon_toggle)
                    .padding([8, 9]),
                    t.tip_shuffle,
                    tooltip::Position::Bottom,
                ));
        }
        hero_actions = hero_actions.push(
            icon_tooltip(
                mouse_area(
                    button(
                        canvas(NavIcon {
                            kind: NavIconKind::Dj,
                            color: if self.settings.true_dj_enabled {
                                accent
                            } else {
                                p.text_muted
                            },
                        })
                        .width(Length::Fixed(16.0))
                        .height(Length::Fixed(16.0)),
                    )
                    .on_press(Message::DockDjPressed)
                    .style(theme::btn_icon_toggle)
                    .padding([8, 9]),
                )
                .on_right_press(Message::DockDjRightPressed),
                if self.dj_radio.is_active() {
                    format!(
                        "DJ · {} ({})",
                        self.dj_radio
                            .current_chapter()
                            .map(|c| c.kind.display_title())
                            .unwrap_or_else(|| "Live".to_string()),
                        t.dj_radio_btn_change_vibe
                    )
                } else if self.settings.true_dj_enabled {
                    format!(
                        "True DJ · {}",
                        i18n::dj_archetype_label(t, self.settings.dj_archetype)
                    )
                } else {
                    t.tip_enable_dj.to_string()
                },
                tooltip::Position::Bottom,
            ),
        )
        .push(
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::Filter,
                        color: if self.list_filter_open || !self.list_filter.is_empty() {
                            accent
                        } else {
                            p.text_muted
                        },
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::ToggleListFilter)
                .style(theme::btn_icon_toggle)
                .padding([8, 9]),
                i18n::format_shortcut_hint(t.tip_filter_list),
                tooltip::Position::Bottom,
            ),
        )
        .push(
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::Merge,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::MergeActiveSource)
                .style(theme::btn_icon_toggle)
                .padding([8, 9]),
                t.tip_merge_queue,
                tooltip::Position::Bottom,
            ),
        )
        .push(
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::Refresh,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::RefreshActiveSource)
                .style(theme::btn_icon_toggle)
                .padding([8, 9]),
                t.tip_refresh,
                tooltip::Position::Bottom,
            ),
        )
        .push(
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::ExternalLink,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::OpenActionWindow(
                    action_url,
                    "SoundCloud True Shuffle — SoundCloud".to_string(),
                ))
                .style(theme::btn_icon_toggle)
                .padding([8, 9]),
                t.tip_open_soundcloud,
                tooltip::Position::Bottom,
            ),
        );

        let hero = row![
            hero_cover,
            container(
                column![
                    text(hero_eyebrow)
                        .size(10)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                    text(truncate_for_width(&header_title, m.hero_text_px, hero_title_size))
                        .size(hero_title_size)
                        .font(FONT_BOLD)
                        .color(p.text_primary)
                        .wrapping(text::Wrapping::None),
                    text(subtitle)
                        .size(12)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                    Space::new().height(6),
                    hero_actions,
                ]
                .spacing(3)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .clip(true),
        ]
        .spacing(20)
        .align_y(Alignment::End);

        let show_genre = m.track_text_px >= 340.0;
        let row_title_px = if show_genre {
            (m.track_text_px - 134.0).max(150.0)
        } else {
            m.track_text_px
        };

        let title_sorted = matches!(self.track_sort, TrackSort::TitleAsc | TrackSort::TitleDesc);
        let dur_sorted = matches!(
            self.track_sort,
            TrackSort::DurationAsc | TrackSort::DurationDesc
        );
        let title_hdr = match self.track_sort {
            TrackSort::TitleAsc => format!("{} ↑", t.col_title),
            TrackSort::TitleDesc => format!("{} ↓", t.col_title),
            _ => t.col_title.to_string(),
        };
        let dur_hdr = match self.track_sort {
            TrackSort::DurationAsc => format!("{} ↑", t.col_time),
            TrackSort::DurationDesc => format!("{} ↓", t.col_time),
            _ => t.col_time.to_string(),
        };

        let mut table_header_row = row![
            button(text("#").size(10).font(FONT_SEMIBOLD))
                .on_press(Message::CycleTrackSort(TrackSortColumn::Default))
                .style(move |t, s| theme::btn_table_header(t, false, s))
                .padding(0)
                .width(Length::Fixed(26.0)),
            Space::new().width(Length::Fixed(34.0)),
            button(text(title_hdr).size(10).font(FONT_SEMIBOLD))
                .on_press(Message::CycleTrackSort(TrackSortColumn::Title))
                .style(move |t, s| theme::btn_table_header(t, title_sorted, s))
                .padding(0)
                .width(Length::Fill),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if show_genre {
            table_header_row = table_header_row.push(
                text(t.col_genre)
                    .size(10)
                    .font(FONT_SEMIBOLD)
                    .color(p.text_muted)
                    .width(Length::Fixed(120.0))
                    .wrapping(text::Wrapping::None),
            );
        }
        table_header_row = table_header_row.push(
            button(
                container(text(dur_hdr).size(10).font(FONT_SEMIBOLD))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
            )
            .on_press(Message::CycleTrackSort(TrackSortColumn::Duration))
            .style(move |t, s| theme::btn_table_header(t, dur_sorted, s))
            .padding(0)
            .width(Length::Fixed(48.0)),
        );

        let table_header = table_header_row.padding(iced::Padding {
            top: 0.0,
            right: 22.0,
            bottom: 0.0,
            left: 10.0,
        });

        let mut top_section = column![hero].spacing(14);
        if self.list_filter_open || !self.list_filter.is_empty() {
            top_section = top_section.push(
                row![
                    text_input(t.filter_placeholder, &self.list_filter)
                        .id(list_filter_id())
                        .on_input(Message::ListFilterChanged)
                        .style(theme::queue_search_input)
                        .size(12)
                        .padding([7, 12])
                        .width(Length::Fill),
                    text(format!("{}/{} {}", tracks.len(), all_count, t.tracks_word))
                        .size(11)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                    icon_tooltip(
                        button(
                            canvas(UiIcon {
                                kind: UiIconKind::CloseSmall,
                                color: p.text_muted,
                            })
                            .width(Length::Fixed(12.0))
                            .height(Length::Fixed(12.0)),
                        )
                        .on_press(Message::ToggleListFilter)
                        .style(theme::btn_icon_muted)
                        .padding([6, 7]),
                        t.tip_clear_filter,
                        tooltip::Position::Left,
                    ),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }
        top_section = top_section
            .push(
                container(Space::new().height(1).width(Length::Fill))
                    .style(theme::hairline_divider),
            )
            .push(table_header);

        let win = compute_visible_window(
            tracks.len(),
            TRACK_ROW_HEIGHT,
            self.main_scroll_y,
            self.main_viewport_h,
            OVERSCAN_ROWS,
        );
        let playing_id = self.current_track.as_ref().map(|t| t.id);

        let mut list_col = column![Space::new().height(win.top_spacer)]
            .spacing(0)
            .padding(iced::Padding {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 0.0,
            });
        for (idx, track) in tracks[win.start..win.end].iter().enumerate() {
            let abs_idx = win.start + idx;
            let is_playing = playing_id == Some(track.id);
            let thumb: Element<'_, Message> = if let Some(raw) = track.effective_artwork_url()
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone())
                    .width(34)
                    .height(34)
                    .border_radius(3.0)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(text(artwork_monogram(&track.title)).size(11).color(p.text_muted))
                    .width(Length::Fixed(34.0))
                    .height(Length::Fixed(34.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(theme::artwork_placeholder)
                    .into()
            };

            let index_cell: Element<'_, Message> = if is_playing {
                if self.is_playing() {
                    container(
                        canvas(PlayingBarsIcon {
                            color: accent,
                            phase: self.eq_anim_tick,
                        })
                        .width(Length::Fixed(13.0))
                        .height(Length::Fixed(13.0)),
                    )
                    .width(Length::Fixed(26.0))
                    .align_x(Alignment::Start)
                    .into()
                } else {
                    container(
                        canvas(TransportIcon {
                            kind: IconKind::Play,
                            color: accent,
                        })
                        .width(Length::Fixed(10.0))
                        .height(Length::Fixed(10.0)),
                    )
                    .width(Length::Fixed(26.0))
                    .align_x(Alignment::Start)
                    .into()
                }
            } else {
                text(format!("{}", abs_idx + 1))
                    .size(12)
                    .color(p.text_muted)
                    .width(Length::Fixed(26.0))
                    .into()
            };

            let mut row_content = row![
                index_cell,
                thumb,
                container(
                    column![
                        text(truncate_for_width(&track.title, row_title_px, 13.0))
                            .size(13)
                            .font(FONT_MEDIUM)
                            .line_height(1.2)
                            .color(p.text_primary)
                            .wrapping(text::Wrapping::None),
                        text(truncate_for_width(track.artist_name(), row_title_px, 11.0))
                            .size(11)
                            .color(p.text_muted)
                            .wrapping(text::Wrapping::None),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                )
                .width(Length::Fill)
                .clip(true),
            ]
            .spacing(12)
            .height(Length::Fill)
            .align_y(Alignment::Center);
            if show_genre {
                let genre = track.genre.as_deref().unwrap_or("");
                row_content = row_content.push(
                    text(truncate_for_width(genre, 116.0, 11.0))
                        .size(11)
                        .color(p.text_muted)
                        .width(Length::Fixed(120.0))
                        .wrapping(text::Wrapping::None),
                );
            }
            row_content = row_content.push(
                container(
                    text(format_duration_ms(track.duration))
                        .size(12)
                        .color(if is_playing {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .wrapping(text::Wrapping::None),
                )
                .width(Length::Fixed(48.0))
                .align_x(Alignment::End),
            );

            let row_btn = button(row_content)
                .on_press(Message::PlayFromActiveSource(Some(track.id), false))
                .style(move |t, s| theme::btn_track_row(t, is_playing, s))
                .padding([0, 10])
                .height(Length::Fixed(TRACK_ROW_HEIGHT - 2.0))
                .width(Length::Fill);

            list_col = list_col.push(
                container(
                    mouse_area(row_btn).on_right_press(Message::OpenContextMenu(
                        ContextMenuTarget::Track(track.clone()),
                    )),
                )
                .padding([1, 0])
                .height(Length::Fixed(TRACK_ROW_HEIGHT))
                .width(Length::Fill),
            );
        }
        list_col = list_col.push(Space::new().height(win.bottom_spacer));

        let list_view: Element<'_, Message> = if tracks.is_empty() {
            container(
                text(if self.loading {
                    t.loading_tracks
                } else {
                    t.empty_tracks
                })
                .size(13)
                .color(p.text_muted),
            )
            .padding(24)
            .into()
        } else {
            scrollable(list_col)
                .id(main_list_scroll_id())
                .height(Length::Fill)
                .style(theme::scrollable_style)
                .on_scroll(Message::MainListScrolled)
                .into()
        };

        let enter_offset = (1.0 - self.view_enter_anim.value()) * 14.0;
        container(column![top_section, list_view].spacing(8).padding(iced::Padding {
            top: 22.0 + enter_offset,
            right: m.main_pad_x,
            bottom: 10.0,
            left: m.main_pad_x,
        }))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| theme::main_hero_wash(mode))
            .into()
    }

    fn view_queue_panel(&self, panel_width: f32, show_content: bool) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        if !show_content {
            return container(Space::new().width(panel_width).height(Length::Fill))
                .width(Length::Fixed(panel_width))
                .height(Length::Fill)
                .clip(true)
                .style(theme::queue_rail_surface)
                .into();
        }
        let t = self.tr();
        let m = self.layout_metrics();
        let accent = theme::accent_color(self.settings.theme);

        let make_thumb = |track: &Track, sz: f32, radius: f32| -> Element<'_, Message> {
            if let Some(raw) = track.effective_artwork_url()
                && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
            {
                image(handle.clone())
                    .width(sz)
                    .height(sz)
                    .border_radius(radius)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(
                    text(artwork_monogram(&track.title))
                        .size(if sz >= 44.0 { 13 } else { 11 })
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted),
                )
                .width(Length::Fixed(sz))
                .height(Length::Fixed(sz))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
            }
        };

        let seg_btn = |label: &'static str, tab: QueueTab, tip: &'static str| {
            let active = self.queue_tab == tab;
            icon_tooltip(
                button(
                    text(label)
                        .size(11)
                        .font(if active { FONT_SEMIBOLD } else { FONT_MEDIUM })
                        .wrapping(text::Wrapping::None),
                )
                .on_press(Message::SetQueueTab(tab))
                .style(move |t, s| theme::btn_segment(t, active, s))
                .padding([5, 5]),
                tip,
                tooltip::Position::Bottom,
            )
        };

        let header = row![
            container(
                row![
                    seg_btn(t.tab_queue, QueueTab::Queue, t.tab_queue),
                    seg_btn(t.tab_history, QueueTab::History, t.tab_history),
                    seg_btn(t.tab_now, QueueTab::NowPlaying, t.tip_open_now_playing),
                    seg_btn(t.tab_lyrics, QueueTab::Lyrics, t.tab_lyrics),
                ]
                .spacing(2)
                .align_y(Alignment::Center),
            )
            .padding(3)
            .style(theme::segmented_track),
            Space::new().width(Length::Fill),
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::CloseSmall,
                        color: p.text_muted,
                    })
                    .width(Length::Fixed(13.0))
                    .height(Length::Fixed(13.0)),
                )
                .on_press(Message::ToggleQueuePanel)
                .style(theme::btn_icon_muted)
                .padding([6, 6]),
                t.tip_close_panel,
                tooltip::Position::Bottom,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let body: Element<'_, Message> = match self.queue_tab {
            QueueTab::Queue => {
                let mut col_top = column![].spacing(10);

                if let Some(track) = &self.current_track {
                    let np_card = container(
                        row![
                            button(
                                row![
                                    make_thumb(track, 36.0, 3.0),
                                    container(
                                        column![
                                            text(truncate_for_width(
                                                &track.title,
                                                m.now_playing_text_px - 28.0,
                                                12.0,
                                            ))
                                            .size(12)
                                            .font(FONT_SEMIBOLD)
                                            .color(p.text_primary)
                                            .wrapping(text::Wrapping::None),
                                            text(truncate_for_width(
                                                track.artist_name(),
                                                m.now_playing_text_px - 28.0,
                                                11.0,
                                            ))
                                            .size(11)
                                            .color(p.text_muted)
                                            .wrapping(text::Wrapping::None),
                                        ]
                                        .spacing(2)
                                        .width(Length::Fill),
                                    )
                                    .width(Length::Fill)
                                    .clip(true),
                                ]
                                .spacing(10)
                                .align_y(Alignment::Center),
                            )
                            .on_press(Message::SetQueueTab(QueueTab::NowPlaying))
                            .style(move |t, s| theme::btn_track_row(t, false, s))
                            .padding([6, 6])
                            .width(Length::Fill),
                            icon_tooltip(
                                button(
                                    canvas(TransportIcon {
                                        kind: IconKind::Heart,
                                        color: p.text_muted,
                                    })
                                    .width(Length::Fixed(14.0))
                                    .height(Length::Fixed(14.0)),
                                )
                                .on_press(Message::OpenActionWindow(
                                    safe_track_url(track),
                                    format!("SoundCloud — {}", track.title),
                                ))
                                .style(theme::btn_icon_muted)
                                .padding([6, 6]),
                                t.tip_like_sc,
                                tooltip::Position::Left,
                            ),
                        ]
                        .spacing(2)
                        .align_y(Alignment::Center),
                    )
                    .padding(4)
                    .width(Length::Fill)
                    .style(theme::queue_now_playing_card);

                    col_top = col_top
                        .push(
                            text(t.hdr_now_playing)
                                .size(10)
                                .font(FONT_SEMIBOLD)
                                .color(p.text_muted),
                        )
                        .push(np_card);
                }

                if self.queue.active_sources().len() > 1 {
                    let mut source_chips = row![].spacing(4);
                    for (src, label) in self.queue.active_sources() {
                        source_chips = source_chips.push(
                            button(
                                text(format!("{} ×", truncate_chars(label, 14)))
                                    .size(10)
                                    .color(p.text_muted),
                            )
                            .on_press(Message::RemoveMergedSource(src.clone()))
                            .style(move |t, s| theme::btn_ghost(t, false, s))
                            .padding([2, 6]),
                        );
                    }
                    col_top = col_top.push(
                        scrollable(source_chips)
                            .direction(scrollable::Direction::Horizontal(
                                scrollable::Scrollbar::default(),
                            ))
                            .style(theme::scrollable_style),
                    );
                }

                let visible = self.visible_queue_indices();
                let section_label = if self.queue_search.trim().is_empty() {
                    format!("{} · {}", t.hdr_next_up, visible.len())
                } else {
                    format!("{} · {}", t.hdr_results, visible.len())
                };
                let has_saveable_source = self.queue.active_sources().iter().any(|(s, _)| {
                    matches!(s, SourceId::Likes | SourceId::Feed | SourceId::Playlist(_))
                });
                let mut toolbar = row![
                    text(section_label)
                        .size(10)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                    Space::new().width(Length::Fill),
                ]
                .spacing(2)
                .align_y(Alignment::Center);
                if has_saveable_source {
                    toolbar = toolbar.push(icon_tooltip(
                        button(
                            canvas(UiIcon {
                                kind: UiIconKind::Plus,
                                color: if self.mix_save_row_open {
                                    accent
                                } else {
                                    p.text_muted
                                },
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                        )
                        .on_press(Message::ToggleSaveMixRow)
                        .style(theme::btn_icon_muted)
                        .padding([4, 5]),
                        t.btn_save_mix,
                        tooltip::Position::Bottom,
                    ));
                }
                toolbar = toolbar
                    .push(icon_tooltip(
                        button(
                            canvas(UiIcon {
                                kind: UiIconKind::Refresh,
                                color: if self.live_sync_pending > 0 {
                                    accent
                                } else {
                                    p.text_muted
                                },
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                        )
                        .on_press(Message::SyncQueueNow)
                        .style(theme::btn_icon_muted)
                        .padding([4, 5]),
                        t.tip_sync_sources,
                        tooltip::Position::Bottom,
                    ))
                    .push(icon_tooltip(
                        mouse_area(
                            button(
                                canvas(NavIcon {
                                    kind: NavIconKind::Dj,
                                    color: if self.settings.true_dj_enabled {
                                        accent
                                    } else {
                                        p.text_muted
                                    },
                                })
                                .width(Length::Fixed(13.0))
                                .height(Length::Fixed(13.0)),
                            )
                            .on_press(Message::DockDjPressed)
                            .style(theme::btn_icon_toggle)
                            .padding([4, 5]),
                        )
                        .on_right_press(Message::DockDjRightPressed),
                        if self.settings.true_dj_enabled {
                            format!(
                                "True DJ · {}",
                                i18n::dj_archetype_label(t, self.settings.dj_archetype)
                            )
                        } else {
                            t.tip_enable_dj.to_string()
                        },
                        tooltip::Position::Bottom,
                    ))
                    .push(icon_tooltip(
                        button(
                            canvas(TransportIcon {
                                kind: IconKind::Shuffle,
                                color: p.text_muted,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                        )
                        .on_press(Message::ReshuffleQueue)
                        .style(theme::btn_icon_muted)
                        .padding([4, 5]),
                        t.tip_reshuffle,
                        tooltip::Position::Bottom,
                    ))
                    .push(icon_tooltip(
                        button(
                            canvas(UiIcon {
                                kind: UiIconKind::Export,
                                color: p.text_muted,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                        )
                        .on_press(Message::ExportQueuePermalinks)
                        .style(theme::btn_icon_muted)
                        .padding([4, 5]),
                        t.tip_export_links,
                        tooltip::Position::Bottom,
                    ))
                    .push(icon_tooltip(
                        button(
                            canvas(UiIcon {
                                kind: UiIconKind::ExternalLink,
                                color: p.text_muted,
                            })
                            .width(Length::Fixed(13.0))
                            .height(Length::Fixed(13.0)),
                        )
                        .on_press(Message::OpenActionWindow(
                            "https://soundcloud.com/you/sets".to_string(),
                            "SoundCloud True Shuffle — Playlists".to_string(),
                        ))
                        .style(theme::btn_icon_muted)
                        .padding([4, 5]),
                        t.tip_open_playlists,
                        tooltip::Position::Bottom,
                    ));

                col_top = col_top.push(toolbar);
                if self.mix_save_row_open && has_saveable_source {
                    col_top = col_top.push(
                        row![
                            text_input(t.mix_name_placeholder, &self.mix_save_name)
                                .on_input(Message::SaveMixNameChanged)
                                .on_submit(Message::ConfirmSaveMix)
                                .style(theme::queue_search_input)
                                .size(11)
                                .padding([5, 8])
                                .width(Length::Fill),
                            button(text(t.btn_save).size(11).font(FONT_MEDIUM))
                                .on_press(Message::ConfirmSaveMix)
                                .style(theme::btn_accent)
                                .padding([5, 9]),
                            button(
                                canvas(UiIcon {
                                    kind: UiIconKind::CloseSmall,
                                    color: p.text_muted,
                                })
                                .width(Length::Fixed(11.0))
                                .height(Length::Fixed(11.0)),
                            )
                            .on_press(Message::ToggleSaveMixRow)
                            .style(theme::btn_icon_muted)
                            .padding([4, 5]),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center),
                    );
                }
                col_top = col_top.push(
                    text_input(t.filter_queue_placeholder, &self.queue_search)
                        .on_input(Message::QueueSearchChanged)
                        .style(theme::queue_search_input)
                        .size(11)
                        .padding([6, 10]),
                );

                let queue_list: Element<'_, Message> = if visible.is_empty() {
                    let msg = if self.queue.is_empty() {
                        t.queue_empty
                    } else if !self.queue_search.trim().is_empty() {
                        t.queue_no_match
                    } else {
                        t.queue_end
                    };
                    container(text(msg).size(12).color(p.text_muted))
                        .padding([20, 8])
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                        .into()
                } else {
                    let win = compute_visible_window(
                        visible.len(),
                        QUEUE_ROW_HEIGHT,
                        self.queue_scroll_y,
                        self.queue_viewport_h,
                        OVERSCAN_ROWS,
                    );
                    let cur_idx = self.queue.current_index();
                    let min_movable = self.queue_min_movable();
                    let mut col = column![Space::new().height(win.top_spacer)]
                        .spacing(0)
                        .padding(iced::Padding {
                            top: 0.0,
                            right: 8.0,
                            bottom: 0.0,
                            left: 0.0,
                        });
                    let max_index = self.queue.len().saturating_sub(1);
                    for &q_idx in &visible[win.start..win.end] {
                        let Some(track) = self.queue.track_at(q_idx) else {
                            continue;
                        };
                        let is_current = cur_idx == Some(q_idx) && !self.queue.is_current_removed();
                        let can_drag = q_idx >= min_movable;
                        let is_drop_target = self.queue_drag_from.is_some()
                            && self.queue_drag_over == Some(q_idx)
                            && self.queue_drag_from != Some(q_idx)
                            && can_drag;
                        let drop_below = self
                            .queue_drag_from
                            .is_some_and(|from| q_idx > from);
                        let dur_str = format_duration_ms(track.duration);

                        let handle: Option<Element<'_, Message>> = can_drag.then(|| {
                            icon_tooltip(
                                mouse_area(
                                    container(
                                        text("⋮⋮")
                                            .size(11)
                                            .color(if self.queue_drag_from == Some(q_idx) {
                                                accent
                                            } else {
                                                p.text_muted
                                            }),
                                    )
                                    .height(Length::Fill)
                                    .align_y(Alignment::Center)
                                    .padding([0, 3]),
                                )
                                .on_press(Message::QueueDragStart(q_idx))
                                .interaction(mouse::Interaction::Grab),
                                t.tip_drag_reorder,
                                tooltip::Position::Left,
                            )
                        });
                        let inner_row = row![]
                            .spacing(8)
                            .height(Length::Fill)
                            .align_y(Alignment::Center)
                            .push(make_thumb(track, 34.0, 3.0))
                            .push(
                                container(
                                    column![
                                        text(truncate_for_width(
                                            &track.title,
                                            if can_drag {
                                                (m.queue_text_px - 18.0).max(60.0)
                                            } else {
                                                m.queue_text_px
                                            },
                                            12.0,
                                        ))
                                        .size(12)
                                        .font(if is_current {
                                            FONT_SEMIBOLD
                                        } else {
                                            FONT_MEDIUM
                                        })
                                        .color(p.text_primary)
                                        .wrapping(text::Wrapping::None),
                                        text(truncate_for_width(
                                            track.artist_name(),
                                            if can_drag {
                                                (m.queue_text_px - 18.0).max(60.0)
                                            } else {
                                                m.queue_text_px
                                            },
                                            11.0,
                                        ))
                                        .size(11)
                                        .color(p.text_muted)
                                        .wrapping(text::Wrapping::None),
                                    ]
                                    .spacing(2)
                                    .width(Length::Fill),
                                )
                                .width(Length::Fill)
                                .clip(true),
                            )
                            .push(
                                text(dur_str)
                                    .size(11)
                                    .color(p.text_muted)
                                    .wrapping(text::Wrapping::None),
                            );

                        let item_btn = button(inner_row)
                            .on_press(Message::PlayTrackInQueue(q_idx))
                            .style(move |t, s| theme::btn_track_row(t, is_current, s))
                            .padding([0, 8])
                            .height(Length::Fixed(QUEUE_ROW_HEIGHT - 4.0))
                            .width(Length::Fill);

                        let row_content: Element<'_, Message> = if let Some(h) = handle {
                            row![h, item_btn]
                                .spacing(2)
                                .height(Length::Fixed(QUEUE_ROW_HEIGHT - 4.0))
                                .width(Length::Fill)
                                .align_y(Alignment::Center)
                                .into()
                        } else {
                            item_btn.into()
                        };

                        let mut row_area = mouse_area(row_content).on_right_press(
                            Message::OpenContextMenu(ContextMenuTarget::QueueItem {
                                index: q_idx,
                                track: track.clone(),
                                min_movable,
                                max_index,
                            }),
                        );
                        if can_drag && self.queue_drag_from.is_some() {
                            row_area = row_area.on_enter(Message::QueueDragHover(q_idx));
                        }

                        let show_top_ind = is_drop_target && !drop_below;
                        let show_bot_ind = is_drop_target && drop_below;
                        let top_slot = container(Space::new().height(2).width(Length::Fill)).style(
                            move |th| {
                                if show_top_ind {
                                    theme::queue_drop_indicator(th)
                                } else {
                                    container::Style::default()
                                }
                            },
                        );
                        let bot_slot = container(Space::new().height(2).width(Length::Fill)).style(
                            move |th| {
                                if show_bot_ind {
                                    theme::queue_drop_indicator(th)
                                } else {
                                    container::Style::default()
                                }
                            },
                        );
                        col = col.push(
                            column![top_slot, row_area, bot_slot]
                                .spacing(0)
                                .height(Length::Fixed(QUEUE_ROW_HEIGHT))
                                .width(Length::Fill),
                        );
                    }
                    col = col.push(Space::new().height(win.bottom_spacer));
                    scrollable(col)
                        .id(queue_list_scroll_id())
                        .height(Length::Fill)
                        .style(theme::scrollable_style)
                        .on_scroll(Message::QueueListScrolled)
                        .into()
                };

                column![col_top, queue_list]
                    .spacing(10)
                    .height(Length::Fill)
                    .into()
            }
            QueueTab::History => {
                let hist = self.queue.history();
                let mut col = column![].spacing(4).padding(iced::Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 0.0,
                    left: 0.0,
                });
                let mut count = 0usize;
                for &id in hist.iter().rev().take(80) {
                    if let Some(track) = self.queue.track_by_id(id) {
                        count += 1;
                        let dur_str = format_duration_ms(track.duration);
                        let hist_btn = button(
                            row![
                                make_thumb(track, 40.0, 6.0),
                                container(
                                    column![
                                        text(truncate_for_width(
                                            &track.title,
                                            m.queue_text_px,
                                            13.0,
                                        ))
                                        .size(13)
                                        .font(FONT_MEDIUM)
                                        .color(p.text_primary)
                                        .wrapping(text::Wrapping::None),
                                        text(truncate_for_width(
                                            track.artist_name(),
                                            m.queue_text_px,
                                            11.0,
                                        ))
                                        .size(11)
                                        .color(p.text_muted)
                                        .wrapping(text::Wrapping::None),
                                    ]
                                    .spacing(2)
                                    .width(Length::Fill),
                                )
                                .width(Length::Fill)
                                .clip(true),
                                text(dur_str)
                                    .size(11)
                                    .color(p.text_muted)
                                    .wrapping(text::Wrapping::None),
                            ]
                            .spacing(10)
                            .align_y(Alignment::Center),
                        )
                        .on_press(Message::PlayHistoryTrack(track.clone()))
                        .style(move |t, s| theme::btn_track_row(t, false, s))
                        .padding([6, 8])
                        .width(Length::Fill);

                        col = col.push(mouse_area(hist_btn).on_right_press(
                            Message::OpenContextMenu(ContextMenuTarget::HistoryTrack(track.clone())),
                        ));
                    }
                }
                let list_view: Element<'_, Message> = if count == 0 {
                    container(text(t.select_track).size(12).color(p.text_muted))
                        .padding([24, 8])
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                        .into()
                } else {
                    scrollable(col)
                        .height(Length::Fill)
                        .style(theme::scrollable_style)
                        .into()
                };
                column![
                    text(format!("{} · {}", t.tab_history.to_uppercase(), hist.len()))
                        .size(10)
                        .font(FONT_SEMIBOLD)
                        .color(p.text_muted),
                    list_view,
                ]
                .spacing(10)
                .height(Length::Fill)
                .into()
            }
            QueueTab::NowPlaying => {
                if let Some(track) = &self.current_track {
                    let big_art: Element<'_, Message> =
                        if let Some(raw) = track.effective_artwork_url()
                            && let Some(handle) = self
                                .artwork_cache
                                .get(&large_artwork_url(raw))
                                .or_else(|| self.artwork_cache.get(&thumbnail_url(raw)))
                        {
                            image(handle.clone())
                                .width(m.now_playing_art)
                                .height(m.now_playing_art)
                                .border_radius(12.0)
                                .content_fit(ContentFit::Cover)
                                .into()
                        } else {
                            container(
                                text(artwork_monogram(&track.title))
                                    .size(if m.now_playing_art < 190.0 { 34 } else { 46 })
                                    .font(FONT_BOLD)
                                    .color(p.text_muted),
                            )
                            .width(Length::Fixed(m.now_playing_art))
                            .height(Length::Fixed(m.now_playing_art))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(theme::artwork_placeholder)
                            .into()
                        };

                    let mut showcase = column![
                        container(big_art).width(Length::Fill).align_x(Alignment::Center),
                        row![
                            container(
                                column![
                                    text(truncate_for_width(
                                        &track.title,
                                        m.now_playing_text_px,
                                        16.0,
                                    ))
                                    .size(16)
                                    .font(FONT_SEMIBOLD)
                                    .color(p.text_primary)
                                    .wrapping(text::Wrapping::None),
                                    text(truncate_for_width(
                                        track.artist_name(),
                                        m.now_playing_text_px,
                                        13.0,
                                    ))
                                    .size(13)
                                    .color(p.text_muted)
                                    .wrapping(text::Wrapping::None),
                                ]
                                .spacing(3)
                                .width(Length::Fill),
                            )
                            .width(Length::Fill)
                            .clip(true),
                            icon_tooltip(
                                button(
                                    canvas(UiIcon {
                                        kind: UiIconKind::Expand,
                                        color: p.text_muted,
                                    })
                                    .width(Length::Fixed(14.0))
                                    .height(Length::Fixed(14.0)),
                                )
                                .on_press(Message::ToggleFullscreenNowPlaying)
                                .style(theme::btn_icon_muted)
                                .padding([6, 6]),
                                t.tip_fullscreen_now_playing,
                                tooltip::Position::Left,
                            ),
                            icon_tooltip(
                                button(
                                    canvas(TransportIcon {
                                        kind: IconKind::Heart,
                                        color: p.text_muted,
                                    })
                                    .width(Length::Fixed(16.0))
                                    .height(Length::Fixed(16.0)),
                                )
                                .on_press(Message::OpenActionWindow(
                                    safe_track_url(track),
                                    format!("SoundCloud — {}", track.title),
                                ))
                                .style(theme::btn_icon_muted)
                                .padding([6, 6]),
                                t.tip_like_sc,
                                tooltip::Position::Left,
                            ),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(12)
                    .padding(iced::Padding {
                        top: 4.0,
                        right: 6.0,
                        bottom: 4.0,
                        left: 0.0,
                    });

                    if let Some(next) = self
                        .queue
                        .peek_next_playable(self.effective_shuffle_drm_policy())
                    {
                        showcase = showcase
                            .push(
                                container(Space::new().height(1).width(Length::Fill))
                                    .style(theme::hairline_divider),
                            )
                            .push(
                                text(t.hdr_next_up)
                                    .size(10)
                                    .font(FONT_SEMIBOLD)
                                    .color(p.text_muted),
                            )
                            .push(
                                container(
                                    button(
                                        row![
                                            make_thumb(next, 40.0, 6.0),
                                            container(
                                                column![
                                                    text(truncate_for_width(
                                                        &next.title,
                                                        m.now_playing_text_px - 16.0,
                                                        13.0,
                                                    ))
                                                    .size(13)
                                                    .font(FONT_MEDIUM)
                                                    .color(p.text_primary)
                                                    .wrapping(text::Wrapping::None),
                                                    text(truncate_for_width(
                                                        next.artist_name(),
                                                        m.now_playing_text_px - 16.0,
                                                        11.0,
                                                    ))
                                                    .size(11)
                                                    .color(p.text_muted)
                                                    .wrapping(text::Wrapping::None),
                                                ]
                                                .spacing(2)
                                                .width(Length::Fill),
                                            )
                                            .width(Length::Fill)
                                            .clip(true),
                                        ]
                                        .spacing(10)
                                        .align_y(Alignment::Center),
                                    )
                                    .on_press(Message::NextPressed)
                                    .style(move |t, s| theme::btn_track_row(t, false, s))
                                    .padding([6, 8])
                                    .width(Length::Fill),
                                )
                                .width(Length::Fill)
                                .style(theme::queue_next_preview_card),
                            );
                    }

                    scrollable(showcase)
                        .height(Length::Fill)
                        .style(theme::scrollable_style)
                        .into()
                } else {
                    container(
                        text(t.select_track)
                            .size(12)
                            .color(p.text_muted),
                    )
                    .padding([32, 12])
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .into()
                }
            }
            QueueTab::Lyrics => self.view_lyrics_content(false, lyrics_scroll_id()),
        };

        let content = column![header, body]
            .spacing(12)
            .padding(14)
            .height(Length::Fill);

        container(content)
            .width(Length::Fixed(panel_width))
            .height(Length::Fill)
            .clip(true)
            .style(theme::queue_rail_surface)
            .into()
    }

    fn apply_blocklist_to_queue(&mut self) {
        let mut tracks = HashSet::new();
        let mut artists = HashSet::new();
        for entry in &self.blocklist {
            match entry.kind {
                BlocklistKind::Track => {
                    tracks.insert(entry.target_id);
                }
                BlocklistKind::Artist => {
                    artists.insert(entry.target_id);
                }
            }
        }
        self.queue.set_blocklist(tracks, artists);
    }

    fn reset_lyrics_state(&mut self) {
        self.lyrics_track_id = None;
        self.lyrics_loading = false;
        self.lyrics_data = None;
        self.lyrics_error = None;
        self.lyrics_last_active_idx = None;
        self.lyrics_manual_scroll_until = None;
        self.lyrics_last_auto_scroll_panel = None;
        self.lyrics_last_auto_scroll_fs = None;
    }

    fn advance_after_block(&mut self) -> Task<Message> {
        self.emit_track_ended_if_needed(false, true);
        let policy = self.effective_shuffle_drm_policy();
        let was_playing = self.expected_playing;
        if let Some(next) = self.advance_queue_next(policy) {
            self.persist_queue();
            if was_playing {
                return self.start_playing_track(next);
            }
            self.cancel_dj_voice_overlay();
            self.invalidate_standby();
            self.playback_generation = self.alloc_generation();
            self.active_stream_loading_gen = None;
            self.pending_load_baseline = None;
            self.active_load_started_at = None;
            self.active_fallback_streams.clear();
            self.pending_reload_seek_secs = None;
            self.engine_loaded_track_id = None;
            self.active_playback_progressed = false;
            self.crossfade_triggered_for_gen = None;
            self.clear_swap_baselines();
            self.drm_fade_out_gen = None;
            self.drm_fade_out_deadline = None;
            self.drm_load_started_at = None;
            self.drm_last_progress_pos = 0.0;
            self.drm_last_progress_at = None;
            self.drm_telemetry = DrmTelemetry::default();
            self.stop_drm_deck_per_policy();
            self.expected_playing = false;
            self.active_backend = ActiveBackend::Native;
            if let Some(engine) = &self.engine {
                let _ = engine.pause();
            }
            self.current_track = Some(next.clone());
            self.current_waveform = default_waveform();
            self.seek_base_secs = 0.0;
            self.engine_pos_at_seek = 0.0;
            self.last_persisted_secs = 0;
            self.track_listen_accum_secs = 0.0;
            self.track_listen_last_sample = None;
            self.playback_notice = None;
            self.refresh_companion_artwork_from_disk();
            self.reset_lyrics_state();
            self.playhead_anim.snap(0.0);
            self.refresh_current_auto_level();
            self.status_line = format!("Paused: {} — {}", next.artist_name(), next.title);
            self.push_platform_now_playing(true);
            let wf_task = fetch_waveform_task(self.http.clone(), next.clone());
            self.pin_current_track_artwork(next.effective_artwork_url());
            let art_task = self.fetch_artwork_if_needed(next.effective_artwork_url(), false);
            let hero_task = self.fetch_large_artwork_if_needed(next.effective_artwork_url(), false);
            let q_art_task = self.queue_visible_queue_artwork_fetches();
            let lyrics_task = self.ensure_lyrics_for_current_track();
            return Task::batch([wf_task, art_task, hero_task, q_art_task, lyrics_task]);
        }
        self.cancel_dj_voice_overlay();
        self.invalidate_standby();
        self.playback_generation = self.alloc_generation();
        self.active_stream_loading_gen = None;
        self.pending_load_baseline = None;
        self.active_load_started_at = None;
        self.active_fallback_streams.clear();
        self.pending_reload_seek_secs = None;
        self.engine_loaded_track_id = None;
        self.active_playback_progressed = false;
        self.crossfade_triggered_for_gen = None;
        self.clear_swap_baselines();
        self.drm_fade_out_gen = None;
        self.drm_fade_out_deadline = None;
        self.drm_load_started_at = None;
        self.drm_last_progress_pos = 0.0;
        self.drm_last_progress_at = None;
        self.drm_telemetry = DrmTelemetry::default();
        self.stop_drm_deck_per_policy();
        self.expected_playing = false;
        self.active_backend = ActiveBackend::Native;
        if let Some(engine) = &self.engine {
            let _ = engine.pause();
        }
        self.current_track = None;
        self.current_waveform = default_waveform();
        self.seek_base_secs = 0.0;
        self.engine_pos_at_seek = 0.0;
        self.last_persisted_secs = 0;
        self.track_listen_accum_secs = 0.0;
        self.track_listen_last_sample = None;
        self.refresh_companion_artwork_from_disk();
        self.push_platform_now_playing(true);
        self.fullscreen_now_playing = false;
        self.reset_lyrics_state();
        self.playback_notice = None;
        self.dock_anim.set_target(0.0);
        Task::none()
    }

    fn ensure_lyrics_for_current_track(&mut self) -> Task<Message> {
        self.ensure_lyrics_for_current_track_inner(false)
    }

    fn ensure_lyrics_for_current_track_inner(&mut self, force_refresh: bool) -> Task<Message> {
        let cur_id = self.current_track.as_ref().map(|t| t.id);
        if cur_id != self.lyrics_track_id {
            self.reset_lyrics_state();
        }
        let visible = (self.show_queue && self.queue_tab == QueueTab::Lyrics)
            || (self.fullscreen_now_playing && self.fullscreen_show_lyrics);
        if !visible {
            return Task::none();
        }
        let Some(track) = self.current_track.clone() else {
            return Task::none();
        };
        if !force_refresh
            && self.lyrics_track_id == Some(track.id)
            && (self.lyrics_loading || self.lyrics_data.is_some() || self.lyrics_error.is_some())
        {
            return Task::none();
        }
        self.lyrics_track_id = Some(track.id);
        self.lyrics_loading = true;
        self.lyrics_data = None;
        self.lyrics_error = None;
        self.lyrics_last_active_idx = None;
        self.lyrics_manual_scroll_until = None;

        let track_id = track.id;
        let artist = track.artist_name().to_string();
        let title = track.title.clone();
        let dur_secs = (track.duration > 0).then(|| track.duration as f64 / 1000.0);
        let http = self.external_http.clone();
        let cache = self.enrichment_cache.clone();

        Task::perform(
            async move {
                fetch_enrichment_cached_with_mode(
                    &http,
                    &cache,
                    &artist,
                    &title,
                    dur_secs,
                    true,
                    Some(track_id),
                    force_refresh,
                )
                .await
            },
            move |result| Message::LyricsLoaded { track_id, result },
        )
    }

    fn tick_lyrics_autoscroll(&mut self) -> Task<Message> {
        let in_fullscreen = self.fullscreen_now_playing && self.fullscreen_show_lyrics;
        let in_panel = self.queue_tab == QueueTab::Lyrics && self.show_queue;
        if !in_fullscreen && !in_panel {
            return Task::none();
        }
        let Some(track) = &self.current_track else {
            return Task::none();
        };
        if self.lyrics_track_id != Some(track.id) {
            return Task::none();
        }
        if self
            .lyrics_manual_scroll_until
            .is_some_and(|until| Instant::now() < until)
        {
            return Task::none();
        }
        let Some(data) = &self.lyrics_data else {
            return Task::none();
        };
        if data.synced_lyrics.is_empty() {
            return Task::none();
        }
        let active = active_lyric_line_index(&data.synced_lyrics, self.active_position_secs());
        if active == self.lyrics_last_active_idx {
            return Task::none();
        }
        self.lyrics_last_active_idx = active;
        let mut tasks = Vec::new();
        let now = Instant::now();
        match active {
            Some(idx) => {
                if in_panel {
                    let panel_w = self.layout_metrics().right_panel_w;
                    let y = estimate_lyric_scroll_y(&data.synced_lyrics, idx, false, panel_w);
                    self.lyrics_last_auto_scroll_panel = Some((y, now));
                    tasks.push(iced::widget::operation::scroll_to(
                        lyrics_scroll_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                    ));
                }
                if in_fullscreen {
                    let fs_w = (self.window_size.width * 0.52).max(240.0);
                    let y = estimate_lyric_scroll_y(&data.synced_lyrics, idx, true, fs_w);
                    self.lyrics_last_auto_scroll_fs = Some((y, now));
                    tasks.push(iced::widget::operation::scroll_to(
                        fullscreen_lyrics_scroll_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                    ));
                }
            }
            None => {
                if in_panel {
                    self.lyrics_last_auto_scroll_panel = Some((0.0, now));
                    tasks.push(iced::widget::operation::scroll_to(
                        lyrics_scroll_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                    ));
                }
                if in_fullscreen {
                    self.lyrics_last_auto_scroll_fs = Some((0.0, now));
                    tasks.push(iced::widget::operation::scroll_to(
                        fullscreen_lyrics_scroll_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                    ));
                }
            }
        }
        Task::batch(tasks)
    }

    fn view_lyrics_content(
        &self,
        large: bool,
        scroll_id: iced::widget::Id,
    ) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let Some(track) = &self.current_track else {
            return container(text(t.select_track).size(12).color(p.text_muted))
                .padding([32, 12])
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .into();
        };
        let track_matches = self.lyrics_track_id == Some(track.id);
        if self.lyrics_loading && track_matches {
            return container(
                text(t.lyrics_loading)
                    .size(if large { 15 } else { 12 })
                    .color(p.text_muted),
            )
            .padding([32, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .into();
        }
        if track_matches && let Some(err) = &self.lyrics_error {
            return container(
                column![
                    text(truncate_chars(err, 96)).size(12).color(p.text_muted),
                    button(text(t.lyrics_retry).size(11).font(FONT_MEDIUM))
                        .on_press(Message::RetryLyricsFetch)
                        .style(theme::btn_subtle)
                        .padding([6, 12]),
                ]
                .spacing(10)
                .align_x(Alignment::Center),
            )
            .padding([32, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .into();
        }
        let Some(data) = self.lyrics_data.as_ref().filter(|_| track_matches) else {
            return container(
                column![
                    text(t.lyrics_empty)
                        .size(if large { 15 } else { 12 })
                        .color(p.text_muted),
                    button(text(t.lyrics_retry).size(11).font(FONT_MEDIUM))
                        .on_press(Message::RetryLyricsFetch)
                        .style(theme::btn_subtle)
                        .padding([6, 12]),
                ]
                .spacing(10)
                .align_x(Alignment::Center),
            )
            .padding([32, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .into();
        };
        if data.instrumental {
            return container(
                text(t.lyrics_instrumental)
                    .size(if large { 16 } else { 13 })
                    .color(p.text_muted),
            )
            .padding([36, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .into();
        }
        if !data.synced_lyrics.is_empty() {
            let active_idx =
                active_lyric_line_index(&data.synced_lyrics, self.active_position_secs());
            let mut col = column![]
                .spacing(if large { 6 } else { 3 })
                .padding(iced::Padding {
                    top: if large { 24.0 } else { 8.0 },
                    right: 10.0,
                    bottom: if large { 64.0 } else { 24.0 },
                    left: 0.0,
                });
            for (idx, line) in data.synced_lyrics.iter().enumerate() {
                let is_active = active_idx == Some(idx);
                let sz = if large {
                    if is_active { 22.0 } else { 17.0 }
                } else if is_active {
                    14.0
                } else {
                    12.5
                };
                let label = if line.text.trim().is_empty() {
                    "♪"
                } else {
                    line.text.as_str()
                };
                col = col.push(
                    button(
                        text(label)
                            .size(sz)
                            .font(if is_active { FONT_BOLD } else { FONT_MEDIUM }),
                    )
                    .on_press(Message::SeekToSeconds(line.time_secs))
                    .style(move |th, s| theme::btn_lyric_line(th, is_active, s))
                    .padding(if large { [8, 12] } else { [5, 8] })
                    .width(Length::Fill),
                );
            }
            return scrollable(col)
                .id(scroll_id)
                .height(Length::Fill)
                .style(theme::scrollable_style)
                .on_scroll(move |vp| Message::LyricsScrolled {
                    fullscreen: large,
                    y: vp.absolute_offset().y,
                    max_scroll: (vp.content_bounds().height - vp.bounds().height).max(0.0),
                })
                .into();
        }
        if let Some(plain) = data.plain_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
            let col = column![
                container(text(t.lyrics_plain_notice).size(10).color(p.text_muted))
                    .padding([3, 8])
                    .style(theme::segmented_track),
                text(plain)
                    .size(if large { 15 } else { 12 })
                    .color(p.text_primary),
            ]
            .spacing(12)
            .padding(iced::Padding {
                top: 8.0,
                right: 10.0,
                bottom: 24.0,
                left: 4.0,
            });
            return scrollable(col)
                .id(scroll_id)
                .height(Length::Fill)
                .style(theme::scrollable_style)
                .into();
        }
        container(
            column![
                text(t.lyrics_empty)
                    .size(if large { 15 } else { 12 })
                    .color(p.text_muted),
                button(text(t.lyrics_retry).size(11).font(FONT_MEDIUM))
                    .on_press(Message::RetryLyricsFetch)
                    .style(theme::btn_subtle)
                    .padding([6, 12]),
            ]
            .spacing(10)
            .align_x(Alignment::Center),
        )
        .padding([32, 12])
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .into()
    }

    fn view_fullscreen_now_playing(&self) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let accent = theme::accent_color(self.settings.theme);
        let Some(track) = &self.current_track else {
            return Space::new().width(0).height(0).into();
        };

        let dominant = track.effective_artwork_url().and_then(|raw| {
            self.artwork_cache
                .dominant_color(&large_artwork_url(raw))
                .or_else(|| self.artwork_cache.dominant_color(&thumbnail_url(raw)))
        });

        let speed_active = (self.settings.playback_speed - 1.0).abs() > 0.005;
        let reverb_active = self.settings.reverb_mix > 0.005;
        let fx_pill: Element<'_, Message> = if speed_active || reverb_active {
            let label = match (speed_active, reverb_active) {
                (true, true) => format!(
                    "{:.2}× · {} {}%",
                    self.settings.playback_speed,
                    t.fx_reverb_label,
                    (self.settings.reverb_mix * 100.0).round() as u32
                ),
                (true, false) => format!("{:.2}×", self.settings.playback_speed),
                (false, true) => format!(
                    "{} {}%",
                    t.fx_reverb_label,
                    (self.settings.reverb_mix * 100.0).round() as u32
                ),
                (false, false) => String::new(),
            };
            button(text(label).size(11).font(FONT_SEMIBOLD))
                .on_press(Message::SelectNav(ActiveNav::Studio))
                .style(move |th, _| {
                    let s = theme::fx_badge_pill(th);
                    button::Style {
                        background: s.background,
                        text_color: s.text_color.unwrap_or(accent),
                        border: s.border,
                        ..Default::default()
                    }
                })
                .padding([4, 10])
                .into()
        } else {
            Space::new().width(0).into()
        };

        let drag_spacer = mouse_area(Space::new().width(Length::Fill).height(Length::Fill))
            .on_press(Message::DragWindow)
            .on_double_click(Message::ToggleMaximizeWindow);

        let win_min = icon_tooltip(
            button(
                container(
                    canvas(UiIcon {
                        kind: UiIconKind::WinMinimize,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::MinimizeWindow)
            .style(theme::btn_window_control)
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(30.0))
            .padding(0),
            t.tip_minimize,
            tooltip::Position::Bottom,
        );
        let win_max = icon_tooltip(
            button(
                container(
                    canvas(UiIcon {
                        kind: if self.is_maximized {
                            UiIconKind::WinRestore
                        } else {
                            UiIconKind::WinMaximize
                        },
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleMaximizeWindow)
            .style(theme::btn_window_control)
            .width(Length::Fixed(36.0))
            .height(Length::Fixed(30.0))
            .padding(0),
            if self.is_maximized {
                t.tip_restore
            } else {
                t.tip_maximize
            },
            tooltip::Position::Bottom,
        );
        let win_close = icon_tooltip(
            button(
                container(
                    canvas(UiIcon {
                        kind: UiIconKind::WinClose,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(12.0))
                    .height(Length::Fixed(12.0)),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::CloseMainWindow)
            .style(theme::btn_window_close)
            .width(Length::Fixed(38.0))
            .height(Length::Fixed(30.0))
            .padding(0),
            t.tip_close,
            tooltip::Position::Bottom,
        );

        let top_bar = row![
            text(t.hdr_now_playing)
                .size(11)
                .font(FONT_SEMIBOLD)
                .color(p.text_muted),
            fx_pill,
            drag_spacer,
            button(text(t.btn_toggle_lyrics).size(11).font(FONT_MEDIUM))
                .on_press(Message::ToggleFullscreenLyrics)
                .style(move |th, s| theme::btn_segment(th, self.fullscreen_show_lyrics, s))
                .padding([6, 12]),
            button(text(t.btn_exit_fullscreen).size(11).font(FONT_MEDIUM))
                .on_press(Message::CloseFullscreenNowPlaying)
                .style(theme::btn_subtle)
                .padding([6, 12]),
            container(Space::new().width(1).height(16)).style(theme::hairline_divider),
            row![win_min, win_max, win_close].spacing(2).align_y(Alignment::Center),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .height(Length::Fixed(36.0))
        .padding(iced::Padding {
            top: 6.0,
            right: 12.0,
            bottom: 0.0,
            left: 32.0,
        })
        .width(Length::Fill);

        let art_sz = (self.window_size.height - 360.0).clamp(160.0, 340.0);
        let big_art: Element<'_, Message> = if let Some(raw) = track.effective_artwork_url()
            && let Some(handle) = self
                .artwork_cache
                .get(&large_artwork_url(raw))
                .or_else(|| self.artwork_cache.get(&thumbnail_url(raw)))
        {
            image(handle.clone())
                .width(art_sz)
                .height(art_sz)
                .border_radius(16.0)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            container(
                text(artwork_monogram(&track.title))
                    .size(56)
                    .font(FONT_BOLD)
                    .color(p.text_muted),
            )
            .width(Length::Fixed(art_sz))
            .height(Length::Fixed(art_sz))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(theme::artwork_placeholder)
            .into()
        };

        let meta_sub = self.lyrics_data.as_ref().and_then(|d| {
            if self.lyrics_track_id != Some(track.id) {
                return None;
            }
            match (d.album.as_deref().filter(|s| !s.trim().is_empty()), d.release_year) {
                (Some(album), Some(year)) => Some(format!("{album} · {year}")),
                (Some(album), None) => Some(album.to_string()),
                (None, Some(year)) => Some(year.to_string()),
                (None, None) => None,
            }
        });

        let mut left_col = column![
            container(big_art).width(Length::Fill).align_x(Alignment::Center),
            row![
                column![
                    text(truncate_chars(&track.title, 48))
                        .size(24)
                        .font(FONT_BOLD)
                        .color(p.text_primary),
                    text(track.artist_name()).size(15).color(p.text_muted),
                ]
                .spacing(4)
                .width(Length::Fill),
                icon_tooltip(
                    button(
                        canvas(TransportIcon {
                            kind: IconKind::Heart,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(18.0))
                        .height(Length::Fixed(18.0)),
                    )
                    .on_press(Message::OpenActionWindow(
                        safe_track_url(track),
                        format!("SoundCloud — {}", track.title),
                    ))
                    .style(theme::btn_icon_muted)
                    .padding([8, 8]),
                    t.tip_like_sc,
                    tooltip::Position::Top,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ]
        .spacing(16)
        .width(Length::FillPortion(5));

        if let Some(sub) = meta_sub.clone() {
            left_col = left_col.push(text(sub).size(12).color(p.text_muted));
        }

        let is_narrow = self.window_size.width < 860.0;
        let center_stage: Element<'_, Message> = if self.fullscreen_show_lyrics && !is_narrow {
            row![
                container(left_col)
                    .max_width(420.0)
                    .width(Length::FillPortion(5))
                    .align_y(Alignment::Center),
                container(self.view_lyrics_content(true, fullscreen_lyrics_scroll_id()))
                    .width(Length::FillPortion(6))
                    .height(Length::Fill)
                    .padding([4, 12]),
            ]
            .spacing(36)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else if self.fullscreen_show_lyrics {
            let mini_art: Element<'_, Message> = if let Some(raw) = track.effective_artwork_url()
                && let Some(handle) = self
                    .artwork_cache
                    .get(&large_artwork_url(raw))
                    .or_else(|| self.artwork_cache.get(&thumbnail_url(raw)))
            {
                image(handle.clone())
                    .width(48)
                    .height(48)
                    .border_radius(8.0)
                    .content_fit(ContentFit::Cover)
                    .into()
            } else {
                container(
                    text(artwork_monogram(&track.title))
                        .size(16)
                        .font(FONT_BOLD)
                        .color(p.text_muted),
                )
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
            };
            let mut compact_meta = column![
                text(truncate_chars(&track.title, 44))
                    .size(16)
                    .font(FONT_BOLD)
                    .color(p.text_primary)
                    .wrapping(text::Wrapping::None),
                text(track.artist_name())
                    .size(12)
                    .color(p.text_muted)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(2);
            if let Some(sub) = meta_sub {
                compact_meta = compact_meta.push(
                    text(sub)
                        .size(11)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                );
            }
            let compact_hdr = row![
                mini_art,
                container(compact_meta).width(Length::Fill).clip(true),
                icon_tooltip(
                    button(
                        canvas(TransportIcon {
                            kind: IconKind::Heart,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(16.0))
                        .height(Length::Fixed(16.0)),
                    )
                    .on_press(Message::OpenActionWindow(
                        safe_track_url(track),
                        format!("SoundCloud — {}", track.title),
                    ))
                    .style(theme::btn_icon_muted)
                    .padding([6, 6]),
                    t.tip_like_sc,
                    tooltip::Position::Bottom,
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Length::Fill);

            column![
                compact_hdr,
                container(self.view_lyrics_content(true, fullscreen_lyrics_scroll_id()))
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .spacing(16)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            container(container(left_col).max_width(460.0).width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        let playing = self.is_playing();
        let pos_secs = self.active_position_secs();
        let dur_secs = self.active_duration_secs();
        let direct_progress = if dur_secs > 0.0 {
            (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let progress = if self.playhead_anim.is_active() {
            self.playhead_anim.value()
        } else {
            direct_progress
        };
        let shuffle_on = self.queue.shuffle_enabled();
        let displayed_vol = if self.muted {
            0.0
        } else {
            self.volume_anim.value()
        };
        let vol_icon = if self.muted || displayed_vol <= 0.001 {
            UiIconKind::VolumeMuted
        } else if displayed_vol < 0.5 {
            UiIconKind::VolumeLow
        } else {
            UiIconKind::VolumeHigh
        };

        let scrubber_row = row![
            text(format_duration_secs(pos_secs))
                .size(12)
                .color(p.text_muted)
                .width(Length::Fixed(42.0)),
            canvas(WaveformScrubber {
                bars: &self.current_waveform,
                progress,
                reveal: self.waveform_reveal_anim.value(),
                edge_to_edge: false,
                on_seek: Message::SeekFraction,
            })
            .width(Length::Fill)
            .height(Length::Fixed(44.0)),
            text(format_duration_secs(dur_secs))
                .size(12)
                .color(p.text_muted)
                .width(Length::Fixed(42.0)),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let transport_row = row![
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Shuffle,
                        color: if shuffle_on { accent } else { p.text_muted },
                    })
                    .width(Length::Fixed(16.0))
                    .height(Length::Fixed(16.0)),
                )
                .on_press(Message::ToggleShuffle)
                .style(theme::btn_icon_toggle)
                .padding([8, 9]),
                t.tip_shuffle,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Prev,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(18.0))
                    .height(Length::Fixed(18.0)),
                )
                .on_press(Message::PrevPressed)
                .style(theme::btn_icon_toggle)
                .padding([8, 10]),
                t.tip_previous,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    container(
                        canvas(TransportIcon {
                            kind: if playing {
                                IconKind::Pause
                            } else {
                                IconKind::Play
                            },
                            color: p.play_cta_fg,
                        })
                        .width(Length::Fixed(17.0))
                        .height(Length::Fixed(17.0)),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::TogglePlayPause)
                .style(theme::btn_play_primary)
                .padding(0)
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(44.0)),
                if playing { t.tip_pause } else { t.tip_play },
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Next,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(18.0))
                    .height(Length::Fixed(18.0)),
                )
                .on_press(Message::NextPressed)
                .style(theme::btn_icon_toggle)
                .padding([8, 10]),
                t.tip_next,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: vol_icon,
                        color: if self.muted { p.text_muted } else { p.text_primary },
                    })
                    .width(Length::Fixed(16.0))
                    .height(Length::Fixed(16.0)),
                )
                .on_press(Message::ToggleMute)
                .style(theme::btn_icon_toggle)
                .padding([8, 9]),
                if self.muted { t.tip_unmute } else { t.tip_mute },
                tooltip::Position::Top,
            ),
            slider(0.0..=1.0, displayed_vol, Message::VolumeChanged)
                .step(0.01_f32)
                .style(theme::slider_style)
                .width(Length::Fixed(104.0)),
        ]
        .spacing(16)
        .align_y(Alignment::Center);

        let bottom_stage = column![
            scrubber_row,
            container(transport_row)
                .width(Length::Fill)
                .align_x(Alignment::Center),
        ]
        .spacing(14)
        .width(Length::Fill);

        let body_pad_x = if is_narrow { 24.0 } else { 40.0 };
        let fs_surface = container(
            column![
                top_bar,
                container(
                    column![center_stage, bottom_stage]
                        .spacing(18)
                        .width(Length::Fill)
                        .height(Length::Fill),
                )
                .padding(iced::Padding {
                    top: 12.0,
                    right: body_pad_x,
                    bottom: 24.0,
                    left: body_pad_x,
                })
                .width(Length::Fill)
                .height(Length::Fill),
            ]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |th| theme::fullscreen_ambient_surface(th, dominant));
        iced::widget::opaque(fs_surface).into()
    }

    fn view_player_bar(&self, dock_height: f32) -> Element<'_, Message> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let m = self.layout_metrics();
        let playing = self.is_playing();
        let pos_secs = self.active_position_secs();
        let dur_secs = self.active_duration_secs();
        let direct_progress = if dur_secs > 0.0 {
            (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let progress = if self.playhead_anim.is_active() {
            self.playhead_anim.value()
        } else {
            direct_progress
        };

        let accent = theme::accent_color(self.settings.theme);
        let now_art: Element<'_, Message> = if let Some(track) = &self.current_track
            && let Some(raw) = track.effective_artwork_url()
            && let Some(handle) = self.artwork_cache.get(&thumbnail_url(raw))
        {
            image(handle.clone())
                .width(44)
                .height(44)
                .border_radius(3.0)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            let label = self
                .current_track
                .as_ref()
                .map(|t| artwork_monogram(&t.title))
                .unwrap_or_else(|| "SC".to_string());
            container(text(label).size(12).font(FONT_SEMIBOLD).color(p.text_muted))
                .width(Length::Fixed(44.0))
                .height(Length::Fixed(44.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(theme::artwork_placeholder)
                .into()
        };

        let bar_title = self
            .current_track
            .as_ref()
            .map(|t| truncate_for_width(&t.title, m.dock_text_px, 13.0))
            .unwrap_or_else(|| t.nothing_playing.to_string());
        let bar_artist = self
            .current_track
            .as_ref()
            .map(|t| truncate_for_width(t.artist_name(), m.dock_text_px, 11.0))
            .unwrap_or_else(|| t.select_track.to_string());

        let left = row![
            icon_tooltip(
                button(
                    row![
                        now_art,
                        container(
                            column![
                                text(bar_title)
                                    .size(13)
                                    .font(FONT_MEDIUM)
                                    .color(p.text_primary)
                                    .wrapping(text::Wrapping::None),
                                text(bar_artist)
                                    .size(11)
                                    .color(p.text_muted)
                                    .wrapping(text::Wrapping::None),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                        )
                        .width(Length::Fill)
                        .clip(true),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::OpenNowPlayingPanel)
                .style(move |t, s| theme::btn_track_row(t, false, s))
                .padding([4, 6])
                .width(Length::Fill),
                t.tip_open_now_playing,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Heart,
                        color: p.text_muted,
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
                .style(move |t, s| theme::btn_ghost(t, false, s))
                .padding([6, 6]),
                t.tip_like_sc,
                tooltip::Position::Top,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .width(Length::Fixed(m.dock_left_w));

        let compact_bar = self.window_size.width < 960.0;
        let bar_btn_pad = if compact_bar { [4, 4] } else { [5, 6] };
        let shuffle_on = self.queue.shuffle_enabled();

        let transport = row![
            text(format_duration_secs(pos_secs))
                .size(11)
                .color(p.text_muted)
                .width(Length::Fixed(34.0)),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Shuffle,
                        color: if shuffle_on { accent } else { p.text_muted },
                    })
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0)),
                )
                .on_press(Message::ToggleShuffle)
                .style(theme::btn_icon_toggle)
                .padding(if compact_bar { [5, 5] } else { [6, 7] }),
                t.tip_shuffle,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Prev,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0)),
                )
                .on_press(Message::PrevPressed)
                .style(theme::btn_icon_toggle)
                .padding(if compact_bar { [5, 6] } else { [6, 8] }),
                t.tip_previous,
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    container(
                        canvas(TransportIcon {
                            kind: if playing {
                                IconKind::Pause
                            } else {
                                IconKind::Play
                            },
                            color: p.play_cta_fg,
                        })
                        .width(Length::Fixed(13.0))
                        .height(Length::Fixed(13.0)),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::TogglePlayPause)
                .style(theme::btn_play_primary)
                .padding(0)
                .width(Length::Fixed(34.0))
                .height(Length::Fixed(34.0)),
                if playing { t.tip_pause } else { t.tip_play },
                tooltip::Position::Top,
            ),
            icon_tooltip(
                button(
                    canvas(TransportIcon {
                        kind: IconKind::Next,
                        color: p.text_primary,
                    })
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0)),
                )
                .on_press(Message::NextPressed)
                .style(theme::btn_icon_toggle)
                .padding(if compact_bar { [5, 6] } else { [6, 8] }),
                t.tip_next,
                tooltip::Position::Top,
            ),
            text(format_duration_secs(dur_secs))
                .size(11)
                .color(p.text_muted)
                .width(Length::Fixed(34.0)),
        ]
        .spacing(if compact_bar { 6 } else { 12 })
        .align_y(Alignment::Center);

        let top_scrubber = canvas(WaveformScrubber {
            bars: &self.current_waveform,
            progress,
            reveal: self.waveform_reveal_anim.value(),
            edge_to_edge: true,
            on_seek: Message::SeekFraction,
        })
        .width(Length::Fill)
        .height(Length::Fixed(10.0));

        let center = container(transport)
            .width(Length::Fill)
            .align_x(Alignment::Center);

        let mini_open = self.mini_window.is_some();
        let studio_active = self.active_nav == ActiveNav::Studio;
        let displayed_vol = if self.muted { 0.0 } else { self.volume_anim.value() };
        let mut right = row![]
            .spacing(if compact_bar { 3 } else { 8 })
            .align_y(Alignment::Center);
        if let Some(sleep_txt) = self.sleep_badge_text() {
            right = right.push(
                button(
                    text(sleep_txt)
                        .size(10)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                )
                .on_press(Message::SelectNav(ActiveNav::Studio))
                .style(move |t, s| theme::btn_ghost(t, false, s))
                .padding(if compact_bar { [3, 4] } else { [4, 6] }),
            );
        }
        let vol_icon = if self.muted || displayed_vol <= 0.001 {
            UiIconKind::VolumeMuted
        } else if displayed_vol < 0.5 {
            UiIconKind::VolumeLow
        } else {
            UiIconKind::VolumeHigh
        };
        right = right
            .push(icon_tooltip(
                mouse_area(
                    button(
                        canvas(NavIcon {
                            kind: NavIconKind::Dj,
                            color: if self.settings.true_dj_enabled {
                                accent
                            } else {
                                p.text_muted
                            },
                        })
                        .width(Length::Fixed(15.0))
                        .height(Length::Fixed(15.0)),
                    )
                    .on_press(Message::DockDjPressed)
                    .style(theme::btn_icon_toggle)
                    .padding(bar_btn_pad),
                )
                .on_right_press(Message::DockDjRightPressed),
                if self.dj_radio.is_active() {
                    format!(
                        "DJ · {} ({})",
                        self.dj_radio
                            .current_chapter()
                            .map(|c| c.kind.display_title())
                            .unwrap_or_else(|| "Live".to_string()),
                        t.dj_radio_btn_change_vibe
                    )
                } else if self.settings.true_dj_enabled {
                    format!(
                        "True DJ · {}",
                        i18n::dj_archetype_label(t, self.settings.dj_archetype)
                    )
                } else {
                    t.tip_enable_dj.to_string()
                },
                tooltip::Position::Top,
            ))
            .push(icon_tooltip(
                button(
                    canvas(NavIcon {
                        kind: NavIconKind::Studio,
                        color: if studio_active { accent } else { p.text_muted },
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::SelectNav(ActiveNav::Studio))
                .style(theme::btn_icon_toggle)
                .padding(bar_btn_pad),
                t.nav_studio,
                tooltip::Position::Top,
            ))
            .push(icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: vol_icon,
                        color: if self.muted { p.text_muted } else { p.text_primary },
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::ToggleMute)
                .style(theme::btn_icon_toggle)
                .padding(bar_btn_pad),
                if self.muted {
                    t.tip_unmute.to_string()
                } else {
                    format!("{} ({}%)", t.tip_mute, (displayed_vol * 100.0).round() as u32)
                },
                tooltip::Position::Top,
            ))
            .push(
                slider(0.0..=1.0, displayed_vol, Message::VolumeChanged)
                    .step(0.01_f32)
                    .style(theme::slider_style)
                    .width(Length::Fixed(m.vol_slider_w)),
            )
            .push(icon_tooltip(
                button(
                    canvas(UiIcon {
                        kind: UiIconKind::Expand,
                        color: if self.fullscreen_now_playing {
                            accent
                        } else {
                            p.text_muted
                        },
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::ToggleFullscreenNowPlaying)
                .style(theme::btn_icon_toggle)
                .padding(bar_btn_pad),
                t.tip_fullscreen_now_playing,
                tooltip::Position::Top,
            ))
            .push(icon_tooltip(
                button(
                    canvas(NavIcon {
                        kind: NavIconKind::Mini,
                        color: if mini_open { accent } else { p.text_muted },
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::ToggleMiniPlayer)
                .style(theme::btn_icon_toggle)
                .padding(bar_btn_pad),
                t.tip_mini_player,
                tooltip::Position::Top,
            ))
            .push(icon_tooltip(
                button(
                    canvas(NavIcon {
                        kind: NavIconKind::Queue,
                        color: if self.show_queue { accent } else { p.text_muted },
                    })
                    .width(Length::Fixed(15.0))
                    .height(Length::Fixed(15.0)),
                )
                .on_press(Message::ToggleQueuePanel)
                .style(theme::btn_icon_toggle)
                .padding(bar_btn_pad),
                t.tip_queue_panel,
                tooltip::Position::Top,
            ));

        let bar_pad_x = if compact_bar { 10.0 } else { 18.0 };
        let bar = row![left, center, right.width(Length::Shrink)]
            .spacing(if compact_bar { 8 } else { 18 })
            .align_y(Alignment::Center)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: 0.0,
                right: bar_pad_x,
                bottom: 2.0,
                left: bar_pad_x,
            });

        container(column![top_scrubber, bar].width(Length::Fill).height(Length::Fill))
            .height(Length::Fixed(dock_height))
            .width(Length::Fill)
            .clip(true)
            .style(theme::floating_dock)
            .into()
    }

    fn view_playback_notice(&self) -> Option<Element<'_, Message>> {
        let p = theme::palette(self.settings.theme);
        let t = self.tr();
        let notice = self.playback_notice.as_ref()?;
        let body: Element<'_, Message> = match notice {
            PlaybackNotice::DrmProtected(track) => {
                let mut actions = row![
                    button(
                        row![
                            canvas(UiIcon {
                                kind: UiIconKind::ExternalLink,
                                color: p.text_primary,
                            })
                            .width(Length::Fixed(12.0))
                            .height(Length::Fixed(12.0)),
                            text(t.tip_open_soundcloud).size(11).font(FONT_MEDIUM),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    )
                    .on_press(Message::OpenActionWindow(
                        safe_track_url(track),
                        format!("SoundCloud — {}", track.title),
                    ))
                    .style(theme::btn_subtle)
                    .padding([5, 10]),
                ]
                .spacing(6)
                .align_y(Alignment::Center);

                if !self.queue.is_empty() {
                    actions = actions.push(
                        button(text(t.tip_next).size(11).font(FONT_MEDIUM))
                            .on_press(Message::NextPressed)
                            .style(move |t, s| theme::btn_ghost(t, false, s))
                            .padding([5, 8]),
                    );
                }

                actions = actions.push(
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::CloseSmall,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(12.0))
                        .height(Length::Fixed(12.0)),
                    )
                    .on_press(Message::DismissPlaybackNotice)
                    .style(move |t, s| theme::btn_ghost(t, false, s))
                    .padding([5, 6]),
                );

                row![
                    canvas(UiIcon {
                        kind: UiIconKind::Lock,
                        color: p.warning,
                    })
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0)),
                    container(
                        text(format!(
                            "'{}' {}",
                            truncate_for_width(&track.title, 340.0, 12.0),
                            t.notice_drm_suffix
                        ))
                        .size(12)
                        .font(FONT_MEDIUM)
                        .color(p.text_primary)
                        .wrapping(text::Wrapping::None),
                    )
                    .width(Length::Fill)
                    .clip(true),
                    actions,
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
            }
            PlaybackNotice::StreamError { track, message } => {
                row![
                    container(
                        text(format!(
                            "{} '{}' — {}",
                            t.notice_error_prefix,
                            truncate_for_width(&track.title, 220.0, 12.0),
                            truncate_for_width(message, 220.0, 11.0)
                        ))
                        .size(12)
                        .color(p.text_primary)
                        .wrapping(text::Wrapping::None),
                    )
                    .width(Length::Fill)
                    .clip(true),
                    button(text(t.btn_copy_report).size(11).font(FONT_MEDIUM))
                        .on_press(Message::CopyDiagnosticReport)
                        .style(theme::btn_subtle)
                        .padding([5, 10]),
                    button(text(t.notice_retry).size(11).font(FONT_MEDIUM))
                        .on_press(Message::RetryTrack(track.clone()))
                        .style(theme::btn_subtle)
                        .padding([5, 10]),
                    button(
                        canvas(UiIcon {
                            kind: UiIconKind::CloseSmall,
                            color: p.text_muted,
                        })
                        .width(Length::Fixed(12.0))
                        .height(Length::Fixed(12.0)),
                    )
                    .on_press(Message::DismissPlaybackNotice)
                    .style(move |t, s| theme::btn_ghost(t, false, s))
                    .padding([5, 6]),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
            }
        };

        Some(
            container(body)
                .padding([10, 14])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(p.bg_elevated.into()),
                    border: iced::Border {
                        color: p.border_strong,
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    shadow: iced::Shadow::default(),
                    text_color: Some(p.text_primary),
                    ..Default::default()
                })
                .into(),
        )
    }

    fn format_update_download_label(&self) -> String {
        let t = self.tr();
        match self.update_download_progress.load(Ordering::Relaxed) {
            UPDATE_PROGRESS_VERIFYING => t.btn_verifying_update.to_string(),
            UPDATE_PROGRESS_UNKNOWN => format!("{}...", t.btn_downloading_update),
            pct => format!("{} {}%", t.btn_downloading_update, pct.min(100)),
        }
    }

    fn diagnostic_snapshot(&self) -> crate::diagnostics::AppDiagnosticSnapshot {
        let tel = self.engine.as_ref().map(|e| e.telemetry());
        let last_error = match self.playback_notice.as_ref() {
            Some(PlaybackNotice::StreamError { track, message }) => {
                Some(format!("stream_error (track_id={}): {message}", track.id))
            }
            Some(PlaybackNotice::DrmProtected(track)) => {
                Some(format!("drm_protected (track_id={})", track.id))
            }
            None => {
                let s = self.status_line.to_ascii_lowercase();
                if s.contains("error") || s.contains("failed") {
                    Some(self.status_line.clone())
                } else {
                    None
                }
            }
        };
        let dj_voice_status = match &self.dj_voice_status {
            DjVoiceStatus::Off => "off".to_string(),
            DjVoiceStatus::Starting => "starting".to_string(),
            DjVoiceStatus::Downloading { progress, .. } => format!("downloading({progress}%)"),
            DjVoiceStatus::Loading { .. } => "loading".to_string(),
            DjVoiceStatus::Ready { .. } => "ready".to_string(),
            DjVoiceStatus::Error(e) => format!("error: {e}"),
        };
        crate::diagnostics::AppDiagnosticSnapshot {
            app_version: APP_VERSION.to_string(),
            portable_mode: sc_storage::is_portable_mode(),
            language: format!("{:?}", self.settings.language),
            theme: format!("{:?}", self.settings.theme),
            signed_in: self.me.is_some(),
            playback_backend: format!("{:?}", self.active_backend),
            playing: self.is_playing(),
            track_id: self.current_track.as_ref().map(|t| t.id),
            track_is_drm: self.current_track.as_ref().is_some_and(is_drm_only_track),
            audio_device_name: self
                .engine
                .as_ref()
                .map(|e| e.device_name())
                .or_else(|| self.settings.preferred_output_device.clone()),
            sample_rate: tel.map(|t| t.sample_rate).unwrap_or(0),
            active_deck: tel
                .map(|t| match t.active_deck {
                    sc_model::DeckId::A => 0,
                    sc_model::DeckId::B => 1,
                })
                .unwrap_or(0),
            position_secs: self.active_position_secs(),
            duration_secs: self.active_duration_secs(),
            crossfade_active: tel.is_some_and(|t| t.crossfade_active),
            swap_pending: self.swap_baseline_xfades.is_some()
                || self.swap_baseline_preempts.is_some(),
            underruns: tel.map(|t| t.underruns).unwrap_or(0),
            stream_errors: tel.map(|t| t.stream_errors).unwrap_or(0),
            crossfades_completed: tel.map(|t| t.crossfades_completed).unwrap_or(0),
            drm_running: self.drm_deck.has_child(),
            dj_voice_enabled: self.settings.dj_voice_enabled,
            dj_voice_status,
            eq_enabled: self.settings.eq.enabled,
            normalize_enabled: self.settings.auto_level_enabled,
            crossfade_enabled: self.settings.crossfade_enabled,
            crossfade_secs: self.settings.crossfade_duration_secs,
            queue_len: self.queue.len(),
            playlists_count: self.playlists.len(),
            likes_count: self.likes.len(),
            last_error,
            autostart_enabled: self.settings.autostart_enabled,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ResponsiveMetrics {
    sidebar_w: f32,
    right_panel_w: f32,
    now_playing_art: f32,
    omnibar_w: f32,
    show_titlebar_crumb: bool,
    dock_left_w: f32,
    vol_slider_w: f32,
    hero_cover_sz: f32,
    main_pad_x: f32,
    track_text_px: f32,
    hero_text_px: f32,
    sidebar_text_px: f32,
    dock_text_px: f32,
    queue_text_px: f32,
    now_playing_text_px: f32,
}

fn icon_tooltip<'a>(
    content: impl Into<Element<'a, Message>>,
    label: impl Into<String>,
    position: tooltip::Position,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(label.into()).size(11))
            .padding([5, 8])
            .style(theme::tooltip_surface),
        position,
    )
    .gap(6.0)
    .delay(Duration::from_millis(320))
    .into()
}

fn playlist_cover_url<'a>(pl: &'a Playlist, loaded: Option<&'a Playlist>) -> Option<&'a str> {
    pl.artwork_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            loaded
                .and_then(|p| p.artwork_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| pl.tracks.iter().find_map(Track::effective_artwork_url))
        .or_else(|| loaded.and_then(|p| p.tracks.iter().find_map(Track::effective_artwork_url)))
        .or_else(|| {
            pl.user
                .as_ref()
                .and_then(|u| u.avatar_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            loaded
                .and_then(|p| p.user.as_ref())
                .and_then(|u| u.avatar_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

fn looks_like_soundcloud_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("soundcloud.com/")
        || lower.starts_with("www.soundcloud.com/")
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
    let mut playlists = client
        .fetch_user_playlists_page(me.id, None, 50)
        .await
        .map(|p| p.items)
        .unwrap_or_default();

    // Hydrate first stub track for any playlist missing an artwork_url so sidebar covers appear immediately.
    let mut first_stub_ids: Vec<u64> = Vec::new();
    for pl in &playlists {
        if playlist_cover_url(pl, None).is_none()
            && let Some(first) = pl.tracks.first()
            && first.id > 0
            && first.is_stub()
            && !first_stub_ids.contains(&first.id)
        {
            first_stub_ids.push(first.id);
            if first_stub_ids.len() >= 30 {
                break;
            }
        }
    }
    if !first_stub_ids.is_empty()
        && let Ok(hydrated) = client.fetch_tracks_batch(&first_stub_ids).await
    {
        for pl in &mut playlists {
            sc_api::endpoints::apply_hydrated_tracks(&mut pl.tracks, hydrated.clone());
        }
    }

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

fn resolve_stream_task(
    api_client: PlaybackApiClient,
    track: Track,
    for_standby: bool,
    generation: u64,
    request_id: u64,
) -> Task<Message> {
    let fallback_track = track.clone();
    Task::perform(
        async move {
            let mut guard = api_client.lock().await;
            if guard.is_none() {
                let fresh = ScClient::new(KeyringCredentialStore::default()).map_err(|e| {
                    (
                        track.clone(),
                        false,
                        crate::diagnostics::redact_secrets(&e.to_string()),
                    )
                })?;
                *guard = Some(fresh);
            }
            let client = guard.as_mut().expect("playback ScClient initialized");
            let (working_track, streams) = client
                .resolve_playable_streams_with_rehydrate(&track, StreamPreference::Auto)
                .await
                .map_err(|e| {
                    (
                        track.clone(),
                        false,
                        crate::diagnostics::redact_secrets(&e.to_string()),
                    )
                })?;

            if streams.is_empty() {
                let summary = working_track.transcoding_summary();
                let drm_only = !summary.has_native_playable
                    && (summary.widevine_drm > 0 || summary.unsupported_drm > 0);
                let msg = if drm_only {
                    format!("'{}' is DRM-protected on SoundCloud", working_track.title)
                } else {
                    format!("No playable stream returned for '{}'", working_track.title)
                };
                return Err((working_track, drm_only, msg));
            }

            Ok::<_, (Track, bool, String)>((working_track, streams))
        },
        move |res| match res {
            Ok((track, streams)) => Message::StreamResolved {
                track,
                streams,
                for_standby,
                generation,
                request_id,
            },
            Err((track, drm_only, error)) => Message::StreamResolveFailed {
                track: if track.id > 0 { track } else { fallback_track },
                for_standby,
                generation,
                request_id,
                drm_only,
                error,
            },
        },
    )
}

fn script_net_semaphore() -> Arc<tokio::sync::Semaphore> {
    static SCRIPT_NET_SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    SCRIPT_NET_SEM
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(8)))
        .clone()
}

async fn read_reqwest_body_capped(mut resp: reqwest::Response, max_bytes: usize) -> Option<Vec<u8>> {
    if resp
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return None;
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return None;
        }
        out.extend_from_slice(&chunk);
    }
    Some(out)
}

fn fetch_waveform_task(http: reqwest::Client, track: Track) -> Task<Message> {
    let Some(wf_url) = track.waveform_url.clone() else {
        return Task::none();
    };
    let tid = track.id;
    Task::perform(
        async move {
            let resp = http
                .get(&wf_url)
                .timeout(Duration::from_secs(15))
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let bytes = read_reqwest_body_capped(resp, MAX_WAVEFORM_BODY_BYTES).await?;
            let text = String::from_utf8_lossy(&bytes);
            parse_and_downsample_waveform(&text, WAVEFORM_BARS)
        },
        move |bars_opt| Message::WaveformLoaded {
            track_id: tid,
            bars: bars_opt.unwrap_or_else(default_waveform),
        },
    )
}

fn artwork_semaphore() -> Arc<tokio::sync::Semaphore> {
    static ARTWORK_FETCH_SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    ARTWORK_FETCH_SEM
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(8)))
        .clone()
}

fn fetch_artwork_task(
    http: reqwest::Client,
    storage: Option<Arc<Mutex<AppStorage>>>,
    cache_key_url: String,
    fallback_urls: Vec<String>,
) -> Task<Message> {
    Task::perform(
        async move {
            if let Some(st) = storage.clone() {
                let key = cache_key_url.clone();
                let cached = tokio::task::spawn_blocking(move || {
                    let guard = st.lock().ok()?;
                    let bytes = guard.artwork.get(&guard.db, &key, now_unix()).ok().flatten()?;
                    if !is_valid_image_bytes(&bytes) {
                        return None;
                    }
                    let dom = extract_dominant_color(&bytes);
                    Some((bytes, dom))
                })
                .await
                .ok()
                .flatten();
                if let Some((bytes, dominant_color)) = cached {
                    return (cache_key_url, Some(bytes), dominant_color);
                }
            }

            let _permit = artwork_semaphore().acquire_owned().await.ok();
            let mut found_bytes: Option<Vec<u8>> = None;

            'candidates: for candidate in fallback_urls {
                for attempt in 0..2 {
                    match http
                        .get(&candidate)
                        .timeout(Duration::from_secs(15))
                        .send()
                        .await
                    {
                        Ok(resp) if resp.status().is_success() => {
                            if let Some(b) =
                                read_reqwest_body_capped(resp, MAX_ARTWORK_BODY_BYTES).await
                                && is_valid_image_bytes(&b)
                            {
                                found_bytes = Some(b);
                                break 'candidates;
                            }
                            break;
                        }
                        Ok(resp)
                            if attempt == 0
                                && (resp.status().as_u16() == 429
                                    || resp.status().is_server_error()) =>
                        {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                        Err(_) if attempt == 0 => {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                        _ => break,
                    }
                }
            }

            let dominant_color = if let Some(data) = found_bytes.clone() {
                let key = cache_key_url.clone();
                tokio::task::spawn_blocking(move || {
                    let dom = extract_dominant_color(&data);
                    if let Some(st) = storage
                        && let Ok(guard) = st.lock()
                    {
                        let _ = guard.artwork.put(&guard.db, &key, &data, now_unix());
                    }
                    dom
                })
                .await
                .ok()
                .flatten()
            } else {
                None
            };
            (cache_key_url, found_bytes, dominant_color)
        },
        |(url, bytes, dominant_color)| Message::ArtworkLoaded {
            url,
            bytes,
            dominant_color,
        },
    )
}

fn active_lyric_line_index(lines: &[ScriptSyncedLyricLine], pos_secs: f64) -> Option<usize> {
    if lines.is_empty() || !pos_secs.is_finite() {
        return None;
    }
    let target = pos_secs + 0.15;
    let idx = lines.partition_point(|l| l.time_secs <= target);
    if idx == 0 { None } else { Some(idx - 1) }
}

fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

fn sanitize_f64(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn mask_token(token: &str) -> String {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return "—".to_string();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 10 {
        return "••••••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••••••{tail}")
}

fn compute_script_eq_info(settings: &AppSettings) -> ScriptEqInfo {
    let active_preset = builtin_eq_presets()
        .into_iter()
        .chain(settings.custom_eq_presets.iter().cloned())
        .find(|p| {
            p.name.eq_ignore_ascii_case(&settings.eq.preset_name)
                || p.bands_db
                    .iter()
                    .zip(settings.eq.bands_db.iter())
                    .all(|(a, b)| (sanitize_f32(*a) - sanitize_f32(*b)).abs() < 1e-3)
        })
        .map(|p| p.name);
    ScriptEqInfo {
        enabled: settings.eq.enabled,
        bands_db: settings.eq.bands_db.map(sanitize_f32),
        active_preset,
    }
}

fn clip_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn cache_script_search_tracks(cache: &Arc<Mutex<VecDeque<Track>>>, tracks: Vec<Track>) {
    let Ok(mut guard) = cache.lock() else {
        return;
    };
    for track in tracks {
        if track.id == 0 {
            continue;
        }
        if let Some(pos) = guard.iter().position(|t| t.id == track.id) {
            guard.remove(pos);
        }
        if guard.len() >= MAX_SCRIPT_SEARCH_CACHE {
            guard.pop_front();
        }
        guard.push_back(track);
    }
}

async fn fetch_sc_track_by_id(track_id: u64) -> Result<Track, String> {
    if track_id == 0 {
        return Err("track_id must be a positive integer".to_string());
    }
    let mut client = ScClient::new(KeyringCredentialStore::default())
        .map_err(|e| crate::diagnostics::redact_secrets(&e.to_string()))?;
    let tracks = client
        .fetch_tracks_batch(&[track_id])
        .await
        .map_err(|e| crate::diagnostics::redact_secrets(&e.to_string()))?;
    tracks
        .into_iter()
        .find(|t| t.id == track_id)
        .ok_or_else(|| "track not found".to_string())
}

async fn resolve_sc_url_summary(url: String) -> Result<(String, String, Vec<Track>), String> {
    if !is_valid_soundcloud_resolve_url(&url) {
        return Err("invalid SoundCloud HTTPS URL".to_string());
    }
    let mut client = ScClient::new(KeyringCredentialStore::default())
        .map_err(|e| crate::diagnostics::redact_secrets(&e.to_string()))?;
    let resource = client
        .resolve_url(&url)
        .await
        .map_err(|e| crate::diagnostics::redact_secrets(&e.to_string()))?;
    let (resource_type, title, mut tracks) = match resource {
        ResolvedResource::Track(track) => ("track".to_string(), track.title.clone(), vec![track]),
        ResolvedResource::Playlist(pl) => ("playlist".to_string(), pl.title, pl.tracks),
        ResolvedResource::SystemPlaylist(pl) => {
            ("system_playlist".to_string(), pl.title, pl.tracks)
        }
        ResolvedResource::User(user) => {
            let tracks = client
                .fetch_user_tracks_page(user.id, None, 25)
                .await
                .map(|p| p.items)
                .unwrap_or_default();
            ("user".to_string(), user.username, tracks)
        }
    };
    tracks.truncate(100);
    Ok((resource_type, title, tracks))
}

async fn fetch_enrichment_cached(
    external_http: &reqwest::Client,
    cache: &Arc<tokio::sync::Mutex<crate::metadata::EnrichmentCache>>,
    artist: &str,
    title: &str,
    duration_secs: Option<f64>,
    include_lyrics: bool,
    track_id: Option<u64>,
) -> Result<ScriptTrackEnrichment, String> {
    fetch_enrichment_cached_with_mode(
        external_http,
        cache,
        artist,
        title,
        duration_secs,
        include_lyrics,
        track_id,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_enrichment_cached_with_mode(
    external_http: &reqwest::Client,
    cache: &Arc<tokio::sync::Mutex<crate::metadata::EnrichmentCache>>,
    artist: &str,
    title: &str,
    duration_secs: Option<f64>,
    include_lyrics: bool,
    track_id: Option<u64>,
    force_refresh: bool,
) -> Result<ScriptTrackEnrichment, String> {
    let key = crate::metadata::EnrichmentCache::cache_key(artist, title, include_lyrics);
    if force_refresh {
        cache.lock().await.remove(&key);
    } else if let Some(mut cached) = cache.lock().await.get(&key) {
        cached.track_id = track_id;
        return Ok(cached);
    }
    let enrichment = crate::metadata::fetch_external_enrichment(
        external_http,
        artist,
        title,
        duration_secs,
        include_lyrics,
        track_id,
    )
    .await?;
    if !enrichment.sources.is_empty() {
        cache.lock().await.insert(key, enrichment.clone());
    }
    Ok(enrichment)
}

async fn handle_companion_lookup(
    kind: CompanionLookupKind,
    search_cache: &Arc<Mutex<VecDeque<Track>>>,
    enrichment_cache: &Arc<tokio::sync::Mutex<crate::metadata::EnrichmentCache>>,
    external_http: &reqwest::Client,
) -> Result<CompanionLookupResult, String> {
    match kind {
        CompanionLookupKind::TrackById { track_id } => {
            let track = fetch_sc_track_by_id(track_id).await?;
            let info = track_to_script_info(&track);
            cache_script_search_tracks(search_cache, vec![track]);
            Ok(CompanionLookupResult::Track { track: info })
        }
        CompanionLookupKind::ResolveUrl { url } => {
            let (resource_type, title, tracks) = resolve_sc_url_summary(url).await?;
            let infos: Vec<ScriptTrackInfo> = tracks.iter().map(track_to_script_info).collect();
            cache_script_search_tracks(search_cache, tracks);
            Ok(CompanionLookupResult::Resolved {
                resource_type,
                title,
                tracks: infos,
            })
        }
        CompanionLookupKind::EnrichTrack {
            track_id,
            artist,
            title,
            duration_secs,
            include_lyrics,
        } => {
            let enrichment = fetch_enrichment_cached(
                external_http,
                enrichment_cache,
                &artist,
                &title,
                duration_secs,
                include_lyrics,
                track_id,
            )
            .await?;
            Ok(CompanionLookupResult::Enrichment { enrichment })
        }
    }
}

fn detect_companion_image_content_type(data: &[u8]) -> Option<&'static str> {
    if data.len() < 12 {
        return None;
    }
    if data[0] == 0xFF && data[1] == 0xD8 {
        return Some("image/jpeg");
    }
    if data[0..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn canonicalize_iced_script_shortcut(
    key: &keyboard::Key,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
    repeat: bool,
) -> Option<String> {
    if repeat || modifiers.logo() {
        return None;
    }
    let ctrl = modifiers.control();
    let alt = modifiers.alt();
    if !ctrl && !alt {
        return None;
    }
    let key_token: Option<String> = match key {
        keyboard::Key::Named(named) => match named {
            keyboard::key::Named::F1 => Some("F1".to_string()),
            keyboard::key::Named::F2 => Some("F2".to_string()),
            keyboard::key::Named::F3 => Some("F3".to_string()),
            keyboard::key::Named::F4 => Some("F4".to_string()),
            keyboard::key::Named::F5 => Some("F5".to_string()),
            keyboard::key::Named::F6 => Some("F6".to_string()),
            keyboard::key::Named::F7 => Some("F7".to_string()),
            keyboard::key::Named::F8 => Some("F8".to_string()),
            keyboard::key::Named::F9 => Some("F9".to_string()),
            keyboard::key::Named::F10 => Some("F10".to_string()),
            keyboard::key::Named::F11 => Some("F11".to_string()),
            keyboard::key::Named::F12 => Some("F12".to_string()),
            _ => None,
        },
        keyboard::Key::Character(c) => {
            if c.len() == 1 {
                let b = c.as_bytes()[0];
                if b.is_ascii_alphabetic() {
                    Some((b.to_ascii_uppercase() as char).to_string())
                } else if b.is_ascii_digit() {
                    Some((b as char).to_string())
                } else {
                    None
                }
            } else {
                None
            }
        }
        keyboard::Key::Unidentified => None,
    }
    .or_else(|| {
        let keyboard::key::Physical::Code(code) = physical_key else {
            return None;
        };
        let s = match code {
            keyboard::key::Code::KeyA => "A",
            keyboard::key::Code::KeyB => "B",
            keyboard::key::Code::KeyC => "C",
            keyboard::key::Code::KeyD => "D",
            keyboard::key::Code::KeyE => "E",
            keyboard::key::Code::KeyF => "F",
            keyboard::key::Code::KeyG => "G",
            keyboard::key::Code::KeyH => "H",
            keyboard::key::Code::KeyI => "I",
            keyboard::key::Code::KeyJ => "J",
            keyboard::key::Code::KeyK => "K",
            keyboard::key::Code::KeyL => "L",
            keyboard::key::Code::KeyM => "M",
            keyboard::key::Code::KeyN => "N",
            keyboard::key::Code::KeyO => "O",
            keyboard::key::Code::KeyP => "P",
            keyboard::key::Code::KeyQ => "Q",
            keyboard::key::Code::KeyR => "R",
            keyboard::key::Code::KeyS => "S",
            keyboard::key::Code::KeyT => "T",
            keyboard::key::Code::KeyU => "U",
            keyboard::key::Code::KeyV => "V",
            keyboard::key::Code::KeyW => "W",
            keyboard::key::Code::KeyX => "X",
            keyboard::key::Code::KeyY => "Y",
            keyboard::key::Code::KeyZ => "Z",
            keyboard::key::Code::Digit0 => "0",
            keyboard::key::Code::Digit1 => "1",
            keyboard::key::Code::Digit2 => "2",
            keyboard::key::Code::Digit3 => "3",
            keyboard::key::Code::Digit4 => "4",
            keyboard::key::Code::Digit5 => "5",
            keyboard::key::Code::Digit6 => "6",
            keyboard::key::Code::Digit7 => "7",
            keyboard::key::Code::Digit8 => "8",
            keyboard::key::Code::Digit9 => "9",
            keyboard::key::Code::F1 => "F1",
            keyboard::key::Code::F2 => "F2",
            keyboard::key::Code::F3 => "F3",
            keyboard::key::Code::F4 => "F4",
            keyboard::key::Code::F5 => "F5",
            keyboard::key::Code::F6 => "F6",
            keyboard::key::Code::F7 => "F7",
            keyboard::key::Code::F8 => "F8",
            keyboard::key::Code::F9 => "F9",
            keyboard::key::Code::F10 => "F10",
            keyboard::key::Code::F11 => "F11",
            keyboard::key::Code::F12 => "F12",
            _ => return None,
        };
        Some(s.to_string())
    });

    let key_token = key_token?;
    let mut raw = String::with_capacity(20);
    if ctrl {
        raw.push_str("Ctrl+");
    }
    if alt {
        raw.push_str("Alt+");
    }
    if modifiers.shift() {
        raw.push_str("Shift+");
    }
    raw.push_str(&key_token);
    validate_script_shortcut(&raw)
}

fn crossfade_curve_name(curve: &CrossfadeCurve, custom_presets: &[CrossfadePreset]) -> String {
    match curve {
        CrossfadeCurve::Smooth => "Smooth".to_string(),
        CrossfadeCurve::Clean => "Clean".to_string(),
        CrossfadeCurve::Dj => "DJ".to_string(),
        CrossfadeCurve::CustomBezier { .. } => builtin_crossfade_presets()
            .into_iter()
            .chain(custom_presets.iter().cloned())
            .find(|p| &p.curve == curve)
            .map(|p| p.name)
            .unwrap_or_else(|| "Custom".to_string()),
    }
}

fn parse_crossfade_curve(
    raw: &str,
    custom_presets: &[CrossfadePreset],
) -> Option<CrossfadeCurve> {
    let key = normalize_lookup_key(raw);
    if key.is_empty() {
        return None;
    }
    if let Some(preset) = builtin_crossfade_presets()
        .into_iter()
        .chain(custom_presets.iter().cloned())
        .find(|p| normalize_lookup_key(&p.name) == key)
    {
        return Some(preset.curve);
    }
    match key.as_str() {
        "smooth" | "equalpower" | "scurve" | "cosine" | "exponential" => {
            Some(CrossfadeCurve::Smooth)
        }
        "clean" | "linear" => Some(CrossfadeCurve::Clean),
        "dj" | "djcut" | "cut" => Some(CrossfadeCurve::Dj),
        _ => None,
    }
}

fn compute_script_crossfade_info(
    settings: &AppSettings,
    fade_in_override: Option<f32>,
    fade_out_override: Option<f32>,
) -> ScriptCrossfadeInfo {
    let handles = handles_for_curve(&settings.crossfade_curve);
    let split_enabled = !handles.linked;
    let dur = sanitize_f32(settings.crossfade_duration_secs).clamp(1.0, 15.0);
    let fade_in_secs = if split_enabled {
        fade_in_override
            .map(|v| sanitize_f32(v).clamp(0.5, 15.0))
            .unwrap_or(dur)
    } else {
        dur
    };
    let fade_out_secs = if split_enabled {
        fade_out_override
            .map(|v| sanitize_f32(v).clamp(0.5, 15.0))
            .unwrap_or(dur)
    } else {
        dur
    };
    ScriptCrossfadeInfo {
        enabled: settings.crossfade_enabled,
        duration_secs: dur,
        curve: crossfade_curve_name(&settings.crossfade_curve, &settings.custom_crossfade_presets),
        fade_in_secs,
        fade_out_secs,
        split_enabled,
    }
}

fn parse_dj_talk_frequency(raw: &str) -> Option<DjTalkFrequency> {
    let key = normalize_lookup_key(raw);
    if key.is_empty() {
        return None;
    }
    match key.as_str() {
        "everyset" | "often" | "frequent" | "high" | "active" => Some(DjTalkFrequency::EverySet),
        "relaxed" | "balanced" | "medium" | "normal" | "moderate" => Some(DjTalkFrequency::Relaxed),
        "minimal" | "rare" | "low" | "quiet" | "off" | "never" => Some(DjTalkFrequency::Minimal),
        _ => None,
    }
}

fn active_nav_key(nav: &ActiveNav) -> String {
    match nav {
        ActiveNav::Feed => "feed".to_string(),
        ActiveNav::Likes => "likes".to_string(),
        ActiveNav::DjRadio => "dj".to_string(),
        ActiveNav::Playlist(id) => format!("playlist:{id}"),
        ActiveNav::Search => "search".to_string(),
        ActiveNav::PasteUrl => "paste_url".to_string(),
        ActiveNav::Studio => "studio".to_string(),
        ActiveNav::Stats => "stats".to_string(),
        ActiveNav::Settings => "settings".to_string(),
    }
}

fn parse_nav_target(raw: &str) -> Option<ActiveNav> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("playlist:") {
        let id: u64 = rest.trim().parse().ok()?;
        return (id > 0).then_some(ActiveNav::Playlist(id));
    }
    match lower.as_str() {
        "likes" => Some(ActiveNav::Likes),
        "feed" => Some(ActiveNav::Feed),
        "dj" | "dj_radio" | "dj-radio" | "radio" => Some(ActiveNav::DjRadio),
        "studio" => Some(ActiveNav::Studio),
        "stats" => Some(ActiveNav::Stats),
        "settings" => Some(ActiveNav::Settings),
        "search" => Some(ActiveNav::Search),
        "paste_url" | "paste-url" | "url" => Some(ActiveNav::PasteUrl),
        _ => None,
    }
}

fn sanitize_https_url_strip_query(raw: &str) -> Option<String> {
    let clean = raw
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if clean.len() <= 512
        && clean
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        && !clean.bytes().any(|b| b <= b' ' || b == 0x7f)
    {
        Some(clean.to_string())
    } else {
        None
    }
}

fn bound_snapshot_index(current_index: Option<usize>, queue_len: usize) -> Option<usize> {
    current_index.filter(|&i| i < queue_len)
}

fn sanitize_public_url(raw: &str) -> String {
    let clean = raw
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if is_valid_soundcloud_https_url(clean) {
        clean.to_string()
    } else {
        String::new()
    }
}

fn is_valid_soundcloud_https_url(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 512 || s.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return false;
    }
    let Some(rest) = s
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .and_then(|_| s.get(8..))
    else {
        return false;
    };
    let host_part = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host_part.is_empty() || host_part.contains(['@', ':', '\\']) {
        return false;
    }
    matches!(
        host_part.to_ascii_lowercase().as_str(),
        "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com"
    )
}

fn track_to_script_info(track: &Track) -> ScriptTrackInfo {
    let artwork_url = track
        .effective_artwork_url()
        .and_then(sanitize_https_url_strip_query);
    let waveform_url = track
        .waveform_url
        .as_deref()
        .and_then(sanitize_https_url_strip_query);
    let artist = track.artist_name().to_string();
    let parsed = parse_clean_track_metadata(&track.title, &artist);
    let description = track
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| clip_chars(&crate::diagnostics::redact_secrets(s), 4_000));
    let label_name = track
        .label_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| clip_chars(s, 256));
    let release_date = track
        .release_date
        .as_deref()
        .or(track.display_date.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let artist_id = track.user.as_ref().map(|u| u.id).filter(|&id| id > 0);
    let artist_url = track
        .user
        .as_ref()
        .map(|u| sanitize_public_url(&u.permalink_url))
        .filter(|s| !s.is_empty());
    let artist_avatar_url = track
        .user
        .as_ref()
        .and_then(|u| u.avatar_url.as_deref())
        .and_then(sanitize_https_url_strip_query);
    ScriptTrackInfo {
        id: track.id,
        title: track.title.clone(),
        artist,
        duration_ms: track.duration,
        permalink_url: sanitize_public_url(&track.permalink_url),
        artwork_url,
        genre: track.genre.clone(),
        bpm: track.bpm.filter(|v| v.is_finite() && *v > 0.0),
        playback_count: track.playback_count,
        likes_count: track.likes_count,
        is_drm_only: is_drm_only_track(track),
        tags: track.parsed_tags(),
        created_at: track.created_at.clone(),
        waveform_url,
        clean_title: parsed.clean_title,
        clean_artist: parsed.clean_artist,
        description,
        reposts_count: track.reposts_count,
        comment_count: track.comment_count,
        label_name,
        release_date,
        artist_id,
        artist_url,
        artist_avatar_url,
    }
}

fn playlist_to_script_info(pl: &Playlist, loaded: Option<&Playlist>) -> ScriptPlaylistInfo {
    ScriptPlaylistInfo {
        id: pl.id,
        title: pl.title.clone(),
        creator: pl
            .user
            .as_ref()
            .map(|u| u.username.clone())
            .unwrap_or_default(),
        track_count: loaded.map(|p| p.tracks.len()).unwrap_or(pl.track_count),
        permalink_url: sanitize_public_url(&pl.permalink_url),
    }
}

fn normalize_lookup_key(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| if c == 'é' { 'e' } else { c })
        .collect()
}

fn parse_theme_mode(raw: &str) -> Option<ThemeMode> {
    let key = normalize_lookup_key(raw);
    if key.is_empty() {
        return None;
    }
    ThemeMode::all().iter().copied().find(|&mode| {
        normalize_lookup_key(mode.display_name()) == key
            || normalize_lookup_key(&format!("{mode:?}")) == key
    })
}

fn parse_dj_archetype(raw: &str) -> Option<DjArchetype> {
    let key = normalize_lookup_key(raw);
    if key.is_empty() {
        return None;
    }
    DjArchetype::all().iter().copied().find(|&arch| {
        normalize_lookup_key(arch.label()) == key
            || normalize_lookup_key(&format!("{arch:?}")) == key
    })
}

fn parse_dj_voice_id(raw: &str) -> Option<DjVoiceId> {
    let key = normalize_lookup_key(raw);
    if key.is_empty() {
        return None;
    }
    DjVoiceId::all().iter().copied().find(|&voice| {
        normalize_lookup_key(voice.id()) == key
            || normalize_lookup_key(voice.host_name()) == key
            || normalize_lookup_key(voice.label()) == key
            || normalize_lookup_key(&format!("{voice:?}")) == key
    })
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

/// Visual-width-aware truncation tailored to `Inter Medium/SemiBold` so wide
/// all-caps track titles never bleed into neighboring columns.
pub fn truncate_for_width(s: &str, max_px: f32, font_size: f32) -> String {
    let budget = (max_px - 6.0).max(0.0);
    if budget <= 0.0 || s.is_empty() {
        return String::new();
    }
    let glyph_px = |ch: char| -> f32 {
        match ch {
            'M' | 'W' | 'Q' | 'G' | 'O' | 'D' | 'Æ' | 'Œ' | '—' | '–' | '@' | '%' => {
                0.88 * font_size
            }
            'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '1' | '.' | ',' | ':' | ';' | '!'
            | '|' | '\'' | ' ' | '(' | ')' | '[' | ']' | '-' => 0.36 * font_size,
            'A'..='Z' => 0.74 * font_size,
            c if (c as u32) > 0x2E80 => 1.05 * font_size,
            _ => 0.58 * font_size,
        }
    };

    let total: f32 = s.chars().map(glyph_px).sum();
    if total <= budget {
        return s.to_string();
    }
    let ellipsis_w = 0.85 * font_size;
    let limit = (budget - ellipsis_w).max(0.0);
    let mut used = 0.0;
    let mut out = String::new();
    for ch in s.chars() {
        let w = glyph_px(ch);
        if used + w > limit {
            break;
        }
        used += w;
        out.push(ch);
    }
    while out.ends_with(' ') {
        out.pop();
    }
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

fn is_drm_only_track(track: &Track) -> bool {
    let summary = track.transcoding_summary();
    !summary.has_native_playable && (summary.widevine_drm > 0 || summary.unsupported_drm > 0)
}

fn drm_widget_url(track: &Track) -> String {
    if track.id == 0 {
        return safe_track_url(track);
    }
    format!(
        "https://w.soundcloud.com/player/?url=https%3A%2F%2Fapi.soundcloud.com%2Ftracks%2F{}&auto_play=true&visual=false&show_artwork=false&show_comments=false&show_user=false&show_reposts=false&show_teaser=false",
        track.id
    )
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
    fn truncates_wide_uppercase_titles_within_pixel_budget() {
        let caps = "TIEFBASSKOMMANDO — RABENVATER (DISTRICTRED RMX) SLOWED AND REVERBED";
        let lower = "tiefbasskommando - rabenvater (districtred rmx) slowed and reverbed";
        let tc = truncate_for_width(caps, 360.0, 14.0);
        let tl = truncate_for_width(lower, 360.0, 14.0);
        assert!(tc.ends_with('…'));
        assert!(tl.ends_with('…'));
        assert!(
            tc.chars().count() < tl.chars().count(),
            "expected uppercase '{tc}' ({}) shorter than lowercase '{tl}' ({})",
            tc.chars().count(),
            tl.chars().count()
        );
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

    #[test]
    fn builds_official_drm_widget_url_with_fallback() {
        let mut t = Track {
            id: 2273859110,
            permalink_url: "https://soundcloud.com/djtorke-music/weck-die-nachbarn-auf".to_string(),
            ..Default::default()
        };
        assert_eq!(
            drm_widget_url(&t),
            "https://w.soundcloud.com/player/?url=https%3A%2F%2Fapi.soundcloud.com%2Ftracks%2F2273859110&auto_play=true&visual=false&show_artwork=false&show_comments=false&show_user=false&show_reposts=false&show_teaser=false"
        );
        t.id = 0;
        assert_eq!(
            drm_widget_url(&t),
            "https://soundcloud.com/djtorke-music/weck-die-nachbarn-auf"
        );
    }

    #[test]
    fn script_helpers_sanitize_urls_floats_and_exclude_secrets() {
        assert_eq!(sanitize_f32(f32::NAN), 0.0);
        assert_eq!(sanitize_f32(f32::INFINITY), 0.0);
        assert_eq!(sanitize_f32(0.75), 0.75);
        assert_eq!(sanitize_f64(f64::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_f64(12.5), 12.5);

        assert!(is_valid_soundcloud_https_url("https://soundcloud.com/artist/track"));
        assert!(is_valid_soundcloud_https_url("https://on.soundcloud.com/abc123"));
        assert!(is_valid_soundcloud_https_url("HTTPS://www.soundcloud.com/a/sets/b"));
        assert!(!is_valid_soundcloud_https_url("http://soundcloud.com/artist/track"));
        assert!(!is_valid_soundcloud_https_url("https://evil.example/artist/track"));
        assert!(!is_valid_soundcloud_https_url("https://soundcloud.com@evil.example/a"));
        assert!(!is_valid_soundcloud_https_url("https://soundcloud.com:443/a"));
        assert!(!is_valid_soundcloud_https_url("https://soundcloud.com/a\nb"));
        assert!(!is_valid_soundcloud_https_url("aaaaaaaé"));
        assert!(!is_valid_soundcloud_https_url("https://soundcloud.com.evil.example/x"));

        assert_eq!(sanitize_public_url("https://soundcloud.com.evil.example/x"), "");
        assert_eq!(
            sanitize_public_url("https://soundcloud.com/u/track?secret_token=s-x"),
            "https://soundcloud.com/u/track"
        );

        assert_eq!(bound_snapshot_index(Some(0), 500), Some(0));
        assert_eq!(bound_snapshot_index(Some(499), 500), Some(499));
        assert_eq!(bound_snapshot_index(Some(500), 500), None);
        assert_eq!(bound_snapshot_index(Some(750), 500), None);
        assert_eq!(bound_snapshot_index(Some(0), 0), None);
        assert_eq!(bound_snapshot_index(None, 10), None);

        let track = Track {
            id: 42,
            title: "Night".to_string(),
            duration: 180_000,
            permalink_url: "https://soundcloud.com/u/night?secret_token=s-hidden".to_string(),
            artwork_url: Some("https://i1.sndcdn.com/artworks-1-large.jpg?Policy=sig".to_string()),
            track_authorization: "ta_secret_value".to_string(),
            hls_aac_160_url: Some("https://cf-hls-media.sndcdn.com/signed?Signature=sig".to_string()),
            ..Default::default()
        };
        let info = track_to_script_info(&track);
        assert_eq!(info.permalink_url, "https://soundcloud.com/u/night");
        assert_eq!(
            info.artwork_url.as_deref(),
            Some("https://i1.sndcdn.com/artworks-1-large.jpg")
        );
        let serialized = serde_json::to_string(&info).unwrap();
        assert!(!serialized.contains("s-hidden"));
        assert!(!serialized.contains("ta_secret_value"));
        assert!(!serialized.contains("Signature=sig"));
        assert!(!serialized.contains("Policy=sig"));

        let pl = Playlist {
            id: 7,
            title: "Mix".to_string(),
            permalink_url: "https://soundcloud.com/u/sets/mix?secret_token=s-plsecret".to_string(),
            secret_token: Some("s-plsecret".to_string()),
            track_count: 10,
            ..Default::default()
        };
        let pl_info = playlist_to_script_info(&pl, None);
        assert_eq!(pl_info.permalink_url, "https://soundcloud.com/u/sets/mix");
        assert!(!serde_json::to_string(&pl_info).unwrap().contains("s-plsecret"));

        assert_eq!(parse_theme_mode("obsidian"), Some(ThemeMode::TrueShuffleDark));
        assert_eq!(parse_theme_mode("TrueShuffleDark"), Some(ThemeMode::TrueShuffleDark));
        assert_eq!(parse_theme_mode("liquid glass"), Some(ThemeMode::LiquidGlass));
        assert_eq!(parse_theme_mode("LiquidGlass"), Some(ThemeMode::LiquidGlass));
        assert_eq!(parse_theme_mode("apple music"), Some(ThemeMode::AppleMusic));
        assert_eq!(parse_theme_mode("AppleMusic"), Some(ThemeMode::AppleMusic));
        assert_eq!(parse_theme_mode("spotify"), Some(ThemeMode::SpotifyDark));
        assert_eq!(parse_theme_mode("SpotifyDark"), Some(ThemeMode::SpotifyDark));
        assert_eq!(parse_theme_mode("rose pine"), Some(ThemeMode::RosePine));
        assert_eq!(parse_theme_mode("Rosé Pine"), Some(ThemeMode::RosePine));
        assert_eq!(parse_theme_mode("nonexistent"), None);

        assert_eq!(parse_dj_archetype("peak energy"), Some(DjArchetype::PeakEnergy));
        assert_eq!(parse_dj_archetype("DeepFlow"), Some(DjArchetype::DeepFlow));
        assert_eq!(parse_dj_archetype("bad"), None);

        assert_eq!(parse_dj_voice_id("af_heart"), Some(DjVoiceId::Maya));
        assert_eq!(parse_dj_voice_id("xavier"), Some(DjVoiceId::Xavier));
        assert_eq!(parse_dj_voice_id("ben"), Some(DjVoiceId::Ben));
        assert_eq!(parse_dj_voice_id("am_ben"), Some(DjVoiceId::Ben));
        assert_eq!(parse_dj_voice_id("unknown"), None);
    }

    #[test]
    fn masks_companion_tokens_without_exposing_secrets() {
        assert_eq!(mask_token(""), "—");
        assert_eq!(mask_token("   "), "—");
        assert_eq!(mask_token("short"), "••••••••");
        assert_eq!(mask_token("1234567890"), "••••••••");
        assert_eq!(mask_token("ab12secretvalueef90"), "ab12••••••••ef90");
        assert_eq!(mask_token("  αβγδsecretωψχφ  "), "αβγδ••••••••ωψχφ");
    }

    #[test]
    fn computes_script_eq_info_with_sanitized_bands() {
        let mut settings = AppSettings::default();
        settings.eq.enabled = true;
        settings.eq.bands_db = [f32::NAN, 1.5, 0.0, f32::INFINITY, -2.0];
        settings.eq.preset_name = "Custom".to_string();
        let info = compute_script_eq_info(&settings);
        assert!(info.enabled);
        assert_eq!(info.bands_db, [0.0, 1.5, 0.0, 0.0, -2.0]);
    }

    #[test]
    fn track_to_script_info_populates_v2_metadata_and_strips_query() {
        let track = Track {
            id: 99,
            title: "Artist X - Midnight Run (Free Download)".to_string(),
            duration: 215_000,
            permalink_url: "https://soundcloud.com/dj/midnight-run".to_string(),
            waveform_url: Some("https://wave.sndcdn.com/abc.json?token=secret".to_string()),
            tag_list: Some("synthwave \"deep house\" chill".to_string()),
            created_at: Some("2026-01-15T12:00:00Z".to_string()),
            bpm: Some(124.5),
            playback_count: Some(12_345),
            likes_count: Some(678),
            description: Some("Contact bearer supersecretvalue1234567890".to_string()),
            reposts_count: Some(42),
            comment_count: Some(19),
            label_name: Some("Nightwave Records".to_string()),
            release_date: Some("2026-01-10T00:00:00Z".to_string()),
            user: Some(sc_model::TrackUser {
                id: 777,
                username: "Uploader".to_string(),
                permalink_url: "https://soundcloud.com/uploader?utm=1".to_string(),
                avatar_url: Some("https://i1.sndcdn.com/avatars-abc.jpg?token=hide".to_string()),
            }),
            ..Default::default()
        };
        let info = track_to_script_info(&track);
        assert_eq!(info.tags, vec!["synthwave", "deep house", "chill"]);
        assert_eq!(info.created_at.as_deref(), Some("2026-01-15T12:00:00Z"));
        assert_eq!(
            info.waveform_url.as_deref(),
            Some("https://wave.sndcdn.com/abc.json")
        );
        assert_eq!(info.bpm, Some(124.5));
        assert_eq!(info.playback_count, Some(12_345));
        assert_eq!(info.likes_count, Some(678));
        assert_eq!(info.clean_artist, "Artist X");
        assert_eq!(info.clean_title, "Midnight Run");
        assert_eq!(info.reposts_count, Some(42));
        assert_eq!(info.comment_count, Some(19));
        assert_eq!(info.label_name.as_deref(), Some("Nightwave Records"));
        assert_eq!(info.release_date.as_deref(), Some("2026-01-10T00:00:00Z"));
        assert_eq!(info.artist_id, Some(777));
        assert_eq!(
            info.artist_url.as_deref(),
            Some("https://soundcloud.com/uploader")
        );
        assert_eq!(
            info.artist_avatar_url.as_deref(),
            Some("https://i1.sndcdn.com/avatars-abc.jpg")
        );
        let desc = info.description.as_deref().unwrap_or("");
        assert!(!desc.contains("supersecretvalue1234567890"));

        let bad_bpm = Track {
            bpm: Some(f32::NAN),
            waveform_url: Some("http://insecure.example/w.json".to_string()),
            ..Default::default()
        };
        let bad_info = track_to_script_info(&bad_bpm);
        assert_eq!(bad_info.bpm, None);
        assert_eq!(bad_info.waveform_url, None);
    }

    #[test]
    fn v2_script_helpers_parse_shortcuts_nav_curves_dj_and_artwork() {
        // Shortcut canonicalization (Ctrl+Shift+C allowed, Ctrl+C reserved, repeat ignored)
        let ctrl_shift = keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT;
        assert_eq!(
            canonicalize_iced_script_shortcut(
                &keyboard::Key::Character("c".into()),
                keyboard::key::Physical::Code(keyboard::key::Code::KeyC),
                ctrl_shift,
                false,
            ),
            Some("Ctrl+Shift+C".to_string())
        );
        assert_eq!(
            canonicalize_iced_script_shortcut(
                &keyboard::Key::Character("c".into()),
                keyboard::key::Physical::Code(keyboard::key::Code::KeyC),
                keyboard::Modifiers::CTRL,
                false,
            ),
            None
        );
        assert_eq!(
            canonicalize_iced_script_shortcut(
                &keyboard::Key::Character("!".into()),
                keyboard::key::Physical::Code(keyboard::key::Code::Digit1),
                ctrl_shift,
                false,
            ),
            Some("Ctrl+Shift+1".to_string())
        );
        assert_eq!(
            canonicalize_iced_script_shortcut(
                &keyboard::Key::Named(keyboard::key::Named::F9),
                keyboard::key::Physical::Code(keyboard::key::Code::F9),
                keyboard::Modifiers::ALT,
                false,
            ),
            Some("Alt+F9".to_string())
        );
        assert_eq!(
            canonicalize_iced_script_shortcut(
                &keyboard::Key::Named(keyboard::key::Named::F9),
                keyboard::key::Physical::Code(keyboard::key::Code::F9),
                keyboard::Modifiers::ALT,
                true,
            ),
            None
        );

        // Navigation targets
        assert_eq!(parse_nav_target("likes"), Some(ActiveNav::Likes));
        assert_eq!(parse_nav_target("dj"), Some(ActiveNav::DjRadio));
        assert_eq!(parse_nav_target("Studio"), Some(ActiveNav::Studio));
        assert_eq!(parse_nav_target("playlist:42"), Some(ActiveNav::Playlist(42)));
        assert_eq!(parse_nav_target("playlist:0"), None);
        assert_eq!(parse_nav_target("unknown"), None);
        assert_eq!(active_nav_key(&ActiveNav::Playlist(42)), "playlist:42");

        // Crossfade curve parsing & info
        assert_eq!(parse_crossfade_curve("equal_power", &[]), Some(CrossfadeCurve::Smooth));
        assert_eq!(parse_crossfade_curve("linear", &[]), Some(CrossfadeCurve::Clean));
        assert_eq!(parse_crossfade_curve("DJ", &[]), Some(CrossfadeCurve::Dj));
        assert!(parse_crossfade_curve("Fast Cut", &[]).is_some());
        assert_eq!(parse_crossfade_curve("nonexistent", &[]), None);

        let mut settings = AppSettings::default();
        settings.crossfade_duration_secs = 6.0;
        let cf = compute_script_crossfade_info(&settings, Some(3.0), Some(5.0));
        assert!(!cf.split_enabled);
        assert_eq!(cf.curve, "Smooth");
        assert_eq!(cf.fade_in_secs, 6.0);
        assert_eq!(cf.fade_out_secs, 6.0);

        settings.crossfade_curve = CrossfadeCurve::CustomBezier {
            linked: false,
            out_p1: (0.2, 0.2),
            out_p2: (0.8, 0.8),
            in_p1: (0.2, 0.2),
            in_p2: (0.8, 0.8),
        };
        let cf_split = compute_script_crossfade_info(&settings, Some(3.5), Some(5.5));
        assert!(cf_split.split_enabled);
        assert_eq!(cf_split.fade_in_secs, 3.5);
        assert_eq!(cf_split.fade_out_secs, 5.5);

        // DJ talk frequency
        assert_eq!(parse_dj_talk_frequency("Every set"), Some(DjTalkFrequency::EverySet));
        assert_eq!(parse_dj_talk_frequency("every_set"), Some(DjTalkFrequency::EverySet));
        assert_eq!(parse_dj_talk_frequency("often"), Some(DjTalkFrequency::EverySet));
        assert_eq!(parse_dj_talk_frequency("balanced"), Some(DjTalkFrequency::Relaxed));
        assert_eq!(parse_dj_talk_frequency("minimal"), Some(DjTalkFrequency::Minimal));
        assert_eq!(parse_dj_talk_frequency("bad"), None);
        assert_eq!(DjTalkFrequency::Relaxed.label(), "Relaxed");

        // Companion artwork content-type magic bytes
        assert_eq!(
            detect_companion_image_content_type(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Some("image/jpeg")
        );
        assert_eq!(
            detect_companion_image_content_type(&[
                0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0
            ]),
            Some("image/png")
        );
        assert_eq!(
            detect_companion_image_content_type(b"RIFF\x00\x00\x00\x00WEBP"),
            Some("image/webp")
        );
        assert_eq!(detect_companion_image_content_type(b"GIF89a000000"), None);
        assert_eq!(detect_companion_image_content_type(b"<svg></svg>123"), None);

        // UTF-8 safe byte truncation for clipboard
        let s = "é".repeat(10_000);
        let clipped = truncate_utf8_bytes(&s, MAX_SCRIPT_CLIPBOARD_BYTES);
        assert_eq!(clipped.len(), MAX_SCRIPT_CLIPBOARD_BYTES);
        assert!(clipped.chars().all(|c| c == 'é'));
    }

    #[test]
    fn handle_app_event_preserves_builtin_shortcuts_without_hijacking_script_hotkeys() {
        let make_key_event = |key: keyboard::Key,
                              physical_key: keyboard::key::Physical,
                              modifiers: keyboard::Modifiers| {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: key.clone(),
                modified_key: key,
                physical_key,
                location: keyboard::Location::Standard,
                modifiers,
                text: None,
                repeat: false,
            })
        };
        let win_id = window::Id::unique();
        let ctrl_shift = keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT;

        // Built-in F11 and Escape are intercepted even when a widget captured the event.
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Named(keyboard::key::Named::Escape),
                    keyboard::key::Physical::Code(keyboard::key::Code::Escape),
                    keyboard::Modifiers::empty(),
                ),
                event::Status::Captured,
                win_id,
            ),
            Some(Message::ClearQueueSearchOrNotice)
        ));
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Named(keyboard::key::Named::F11),
                    keyboard::key::Physical::Code(keyboard::key::Code::F11),
                    keyboard::Modifiers::empty(),
                ),
                event::Status::Captured,
                win_id,
            ),
            Some(Message::ToggleFullscreenWindow)
        ));
        // Built-in F11 and Ctrl+B/K/F still trigger built-in app actions.
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Named(keyboard::key::Named::F11),
                    keyboard::key::Physical::Code(keyboard::key::Code::F11),
                    keyboard::Modifiers::empty(),
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ToggleFullscreenWindow)
        ));
        let primary_mod = if cfg!(target_os = "macos") {
            keyboard::Modifiers::COMMAND
        } else {
            keyboard::Modifiers::CTRL
        };
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Character("b".into()),
                    keyboard::key::Physical::Code(keyboard::key::Code::KeyB),
                    primary_mod,
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ToggleSidebar)
        ));

        // Valid script hotkeys Ctrl+Shift+B/K/F and Ctrl+F11 / Alt+F11 are NOT hijacked.
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Character("b".into()),
                    keyboard::key::Physical::Code(keyboard::key::Code::KeyB),
                    ctrl_shift,
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ScriptShortcutPressed(ref s)) if s == "Ctrl+Shift+B"
        ));
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Character("k".into()),
                    keyboard::key::Physical::Code(keyboard::key::Code::KeyK),
                    ctrl_shift,
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ScriptShortcutPressed(ref s)) if s == "Ctrl+Shift+K"
        ));
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Character("f".into()),
                    keyboard::key::Physical::Code(keyboard::key::Code::KeyF),
                    ctrl_shift,
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ScriptShortcutPressed(ref s)) if s == "Ctrl+Shift+F"
        ));
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Named(keyboard::key::Named::F11),
                    keyboard::key::Physical::Code(keyboard::key::Code::F11),
                    keyboard::Modifiers::CTRL,
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ScriptShortcutPressed(ref s)) if s == "Ctrl+F11"
        ));
        assert!(matches!(
            handle_app_event(
                make_key_event(
                    keyboard::Key::Named(keyboard::key::Named::F11),
                    keyboard::key::Physical::Code(keyboard::key::Code::F11),
                    keyboard::Modifiers::ALT,
                ),
                event::Status::Ignored,
                win_id,
            ),
            Some(Message::ScriptShortcutPressed(ref s)) if s == "Alt+F11"
        ));
    }

    #[test]
    fn macos_standard_shortcuts_dispatch_correctly() {
        let make_key_event = |key: keyboard::Key,
                              physical_key: keyboard::key::Physical,
                              modifiers: keyboard::Modifiers| {
            iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key: key.clone(),
                modified_key: key,
                physical_key,
                location: keyboard::Location::Standard,
                modifiers,
                text: None,
                repeat: false,
            })
        };
        let win_id = window::Id::unique();

        #[cfg(target_os = "macos")]
        {
            assert!(matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("q".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyQ),
                        keyboard::Modifiers::COMMAND,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::QuitApp)
            ));
            assert!(matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("w".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyW),
                        keyboard::Modifiers::COMMAND,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::WindowCloseRequested(id)) if id == win_id
            ));
            assert!(matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("m".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyM),
                        keyboard::Modifiers::COMMAND,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::MinimizeWindow)
            ));
            assert!(matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("f".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyF),
                        keyboard::Modifiers::COMMAND | keyboard::Modifiers::CTRL,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::ToggleFullscreenWindow)
            ));
            assert!(matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("f".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyF),
                        keyboard::Modifiers::COMMAND,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::ToggleListFilter)
            ));
        }

        #[cfg(not(target_os = "macos"))]
        {
            assert!(!matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("q".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyQ),
                        keyboard::Modifiers::CTRL,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::QuitApp)
            ));
            assert!(!matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("w".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyW),
                        keyboard::Modifiers::CTRL,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::WindowCloseRequested(_))
            ));
            assert!(!matches!(
                handle_app_event(
                    make_key_event(
                        keyboard::Key::Character("m".into()),
                        keyboard::key::Physical::Code(keyboard::key::Code::KeyM),
                        keyboard::Modifiers::CTRL,
                    ),
                    event::Status::Ignored,
                    win_id,
                ),
                Some(Message::MinimizeWindow)
            ));
        }
    }

    fn test_track(id: u64, duration_ms: u64) -> Track {
        Track {
            id,
            title: format!("Track {id}"),
            duration: duration_ms,
            ..Default::default()
        }
    }

    fn test_drm_track(id: u64, duration_ms: u64) -> Track {
        Track {
            id,
            title: format!("DRM Track {id}"),
            duration: duration_ms,
            media: Some(sc_model::TrackMedia {
                transcodings: vec![sc_model::Transcoding {
                    url: "https://api-v2.soundcloud.com/media/drm/stream/encrypted".to_string(),
                    preset: "abr_sq".to_string(),
                    quality: "sq".to_string(),
                    snipped: false,
                    format: Some(sc_model::TranscodingFormat {
                        protocol: "ctr-encrypted-hls".to_string(),
                        mime_type: "audio/mpegurl".to_string(),
                    }),
                }],
            }),
            ..Default::default()
        }
    }

    fn test_app() -> App {
        let mut settings = AppSettings::default();
        settings.drm_webview_playback_enabled = false;
        settings.drm_policy = DrmPolicy::SkipInShuffle;
        let scripts_dir = std::env::temp_dir().join(format!(
            "sc-app-test-scripts-{}",
            std::process::id()
        ));
        let (script_event_tx, _) = tokio::sync::broadcast::channel(16);
        let (companion_cmd_tx, companion_cmd_rx) =
            tokio::sync::mpsc::channel(sc_scripts::server::MAX_CMD_QUEUE_CAPACITY);
        let (companion_search_tx, companion_search_rx) =
            tokio::sync::mpsc::channel(sc_scripts::server::MAX_SEARCH_QUEUE_CAPACITY);
        let (companion_lookup_tx, companion_lookup_rx) =
            tokio::sync::mpsc::channel(sc_scripts::server::MAX_LOOKUP_QUEUE_CAPACITY);
        let initial_script_eq = compute_script_eq_info(&settings);
        let initial_script_crossfade = compute_script_crossfade_info(&settings, None, None);
        let initial_script_auto_level = settings.auto_level_enabled;
        App {
            settings,
            storage: None,
            platform: None,
            rt_handle: None,
            http: reqwest::Client::new(),
            playback_api_client: Arc::new(tokio::sync::Mutex::new(None)),
            engine: None,
            active_backend: ActiveBackend::Native,
            drm_deck: DrmDeck::new(),
            drm_telemetry: DrmTelemetry::default(),
            drm_standby_track_id: None,
            drm_standby_gen: None,
            drm_standby_cued: false,
            drm_standby_duration: 0.0,
            drm_fade_out_gen: None,
            drm_fade_out_deadline: None,
            next_playback_gen: 0,
            main_window: None,
            mini_window: None,
            main_window_raw_id: None,
            mini_window_raw_id: None,
            window_size: Size::new(1280.0, 840.0),
            is_maximized: false,
            is_fullscreen: false,
            settings_dirty_at: None,
            me: None,
            playlists: Vec::new(),
            likes: Vec::new(),
            feed: Vec::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            omnibar_input: String::new(),
            resolved_tracks: Vec::new(),
            resolved_title: String::new(),
            resolved_url: None,
            loaded_playlists: std::collections::HashMap::new(),
            loaded_playlist_order: VecDeque::new(),
            last_db_checkpoint: Instant::now(),
            output_devices: Vec::new(),
            artwork_disk_mb: 0.0,
            artwork_disk_entries: 0,
            active_nav: ActiveNav::Likes,
            show_queue: true,
            queue_tab: QueueTab::Queue,
            queue_search: String::new(),
            main_scroll_y: 0.0,
            main_viewport_h: DEFAULT_VIEWPORT_HEIGHT,
            queue_scroll_y: 0.0,
            queue_viewport_h: DEFAULT_VIEWPORT_HEIGHT,
            status_line: String::new(),
            loading: false,
            queue: TrueShuffleQueue::new(false),
            current_track: None,
            current_waveform: default_waveform(),
            playback_generation: 0,
            standby_track_id: None,
            standby_loading: false,
            standby_request_id: 0,
            standby_failed_for: None,
            active_stream_loading_gen: None,
            pending_load_baseline: None,
            active_load_started_at: None,
            active_fallback_streams: Vec::new(),
            active_playback_progressed: false,
            consecutive_playback_errors: 0,
            drm_load_started_at: None,
            drm_last_progress_pos: 0.0,
            drm_last_progress_at: None,
            drm_user_paused: false,
            drm_cue_failed_for: None,
            expected_playing: false,
            crossfade_triggered_for_gen: None,
            seek_base_secs: 0.0,
            engine_pos_at_seek: 0.0,
            muted: false,
            last_audio_sample_rate: None,
            engine_loaded_track_id: None,
            pending_reload_seek_secs: None,
            last_persisted_secs: 0,
            last_logged_stream_errors: 0,
            last_logged_underruns: 0,
            last_smtc_push: None,
            artwork_cache: ArtworkMemoryCache::default(),
            xfade_preset_name: String::new(),
            xfade_save_open: false,
            eq_preset_name: String::new(),
            eq_save_open: false,
            list_filter: String::new(),
            list_filter_open: false,
            track_sort: TrackSort::Default,
            eq_anim_tick: 0,
            toast: None,
            sleep_timer_choice: SleepTimerChoice::Off,
            sleep_deadline: None,
            last_live_sync: Instant::now(),
            live_sync_pending: 0,
            dj_expand_in_flight: false,
            dj_voice_client: DjVoiceClient::new(),
            dj_voice_status: DjVoiceStatus::Off,
            dj_script_gen: DjScriptGenerator::new(),
            dj_tracks_since_spoke: 0,
            dj_last_spoken_line: None,
            dj_pending_cold_open: false,
            dj_pending_preview: false,
            dj_pending_subtitle: None,
            dj_fast_skip_times: Vec::new(),
            dj_drm_ducked: false,
            dj_radio: DjRadioSession::new(),
            dj_radio_saved_shuffle: None,
            dj_discovery_pool: Vec::new(),
            dj_discovery_seed_info: None,
            dj_discovery_fetching: false,
            dj_pending_discovery_start: false,
            dj_discovery_needs_prefetch: false,
            dj_play_stats_cache: std::collections::HashMap::new(),
            dj_pending_chapter_announce: None,
            dj_genre_discovery: std::collections::HashMap::new(),
            dj_genre_discovery_inflight: HashSet::new(),
            dj_pending_genre_discovery: None,
            dj_genres_needing_prefetch: VecDeque::new(),
            dj_playlist_preload_inflight: false,
            dj_playlists_preloaded: false,
            swap_baseline_xfades: None,
            swap_baseline_preempts: None,
            swap_baseline_rejected: None,
            swap_started_at: None,
            stats_summary: ListeningSummary::default(),
            stats_top_tracks: Vec::new(),
            current_auto_level: None,
            last_dj_status: None,
            playback_notice: None,
            context_menu: None,
            update_info: None,
            update_status: String::new(),
            update_checking: false,
            update_stage: UpdateStage::Idle,
            update_download_progress: Arc::new(AtomicU8::new(0)),
            dock_anim: EasedValue::new(0.0, 220),
            sidebar_anim: EasedValue::new(1.0, 180),
            right_panel_anim: EasedValue::new(1.0, 200),
            view_enter_anim: EasedValue::new(1.0, 180),
            waveform_reveal_anim: EasedValue::new(1.0, 220),
            playhead_anim: EasedValue::new(0.0, 140),
            volume_anim: EasedValue::new(1.0, 140),
            toast_anim: EasedValue::new(0.0, 160),
            script_manager: ScriptManagerHandle::new(scripts_dir, None),
            script_shared_state: Arc::new(std::sync::RwLock::new(ScriptStateSnapshot::default())),
            script_event_tx,
            companion_cmd_tx,
            companion_cmd_rx,
            companion_artwork: Arc::new(std::sync::RwLock::new(None)),
            companion_artwork_is_large: false,
            companion_diagnostics: Arc::new(std::sync::RwLock::new(
                CompanionDiagnosticsSnapshot::default(),
            )),
            companion_search_tx,
            companion_search_rx: Some(companion_search_rx),
            companion_lookup_tx,
            companion_lookup_rx: Some(companion_lookup_rx),
            enrichment_cache: Arc::new(tokio::sync::Mutex::new(
                crate::metadata::EnrichmentCache::default(),
            )),
            external_http: crate::metadata::build_external_http_client(),
            script_search_cache: Arc::new(Mutex::new(VecDeque::new())),
            script_loading_playlists: HashSet::new(),
            companion_server: None,
            pending_script_cmds: VecDeque::new(),
            script_ui: ScriptManagerUiSnapshot::default(),
            script_status_badge: None,
            script_palette_owner: None,
            script_fade_in_secs: None,
            script_fade_out_secs: None,
            last_ended_playback_gen: None,
            track_listen_accum_secs: 0.0,
            track_listen_last_sample: None,
            last_script_track_id: None,
            last_script_playing: false,
            last_script_volume: 1.0,
            last_script_muted: false,
            last_script_queue_rev: 0,
            last_script_eq: initial_script_eq,
            last_script_crossfade: initial_script_crossfade,
            last_script_auto_level: initial_script_auto_level,
            last_script_progress_push: Instant::now(),
            last_script_levels_push: Instant::now(),
            last_companion_diag_refresh: Instant::now(),
            last_script_ui_refresh: Instant::now(),
            acknowledged_error_count: 0,
            error_popover_open: false,
            last_logged_script_errors: std::collections::HashMap::new(),
            lyrics_track_id: None,
            lyrics_loading: false,
            lyrics_data: None,
            lyrics_error: None,
            lyrics_last_active_idx: None,
            lyrics_manual_scroll_until: None,
            lyrics_last_auto_scroll_panel: None,
            lyrics_last_auto_scroll_fs: None,
            fullscreen_now_playing: false,
            fullscreen_show_lyrics: true,
            queue_drag_from: None,
            queue_drag_over: None,
            queue_drag_track_id: None,
            blocklist: Vec::new(),
            saved_mixes: Vec::new(),
            mix_save_row_open: false,
            mix_save_name: String::new(),
            pending_mix_playlists: Vec::new(),
            pending_mix_autoplay: false,
            onboarding_open: false,
            onboarding_step: OnboardingStep::Appearance,
            sign_in_in_flight: false,
            onboarding_auth_error: None,
        }
    }

    #[test]
    fn false_eof_cascade_blocked_while_load_is_pending() {
        let mut app = test_app();
        let track_a = test_track(1, 180_000);
        let track_b = test_track(2, 12_000);
        let track_c = test_track(3, 180_000);
        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![track_a, track_b.clone(), track_c],
            Some(2),
        );
        app.seek_base_secs = 0.0;
        app.engine_pos_at_seek = 0.0;

        // Track B starts loading while Track A's outgoing deck still reports pos=180.0 / drained / EOF.
        let _ = app.start_playing_track(track_b.clone());
        assert_eq!(app.active_stream_loading_gen, Some(app.playback_generation));
        assert!(app.active_load_started_at.is_some());

        for _ in 0..10 {
            let load_pending = is_native_load_pending(
                app.active_stream_loading_gen,
                app.pending_load_baseline,
            );
            assert!(load_pending);
            let pos = app.current_position_secs(180.0);
            assert_eq!(pos, 0.0);
            let dur_secs = track_b.duration as f64 / 1000.0;
            let remaining = dur_secs - pos;
            let decoder_eof_drained = !load_pending && pos >= 1.0;
            assert!(!should_trigger_native_eof(
                remaining,
                dur_secs,
                decoder_eof_drained
            ));
            assert_eq!(app.current_track.as_ref().map(|t| t.id), Some(2));
        }

        // After StreamResolved commits LoadDeck, pending_load_baseline keeps pos=0.0 until load_seq advances.
        app.active_stream_loading_gen = None;
        app.pending_load_baseline = Some(4);
        assert!(is_native_load_pending(
            app.active_stream_loading_gen,
            app.pending_load_baseline
        ));
        assert_eq!(app.current_position_secs(180.0), 0.0);
    }

    #[test]
    fn consecutive_playback_errors_circuit_breaker_caps_and_resets() {
        let mut app = test_app();
        let tracks: Vec<Track> = (1..=8).map(|i| test_track(i, 120_000)).collect();
        app.queue
            .replace_source(SourceId::Likes, "Likes".to_string(), tracks, Some(1));

        for expected in 1..=MAX_CONSECUTIVE_AUTO_SKIPS {
            let cur = app.queue.current_track().cloned().unwrap();
            let _ = app.handle_track_playback_failure(
                cur.clone(),
                PlaybackNotice::StreamError {
                    track: cur,
                    message: "boom".to_string(),
                },
                true,
            );
            assert_eq!(app.consecutive_playback_errors, expected);
            assert!(app.playback_notice.is_none());
        }

        // At cap: stops auto-skipping and preserves the notice.
        let cur = app.queue.current_track().cloned().unwrap();
        let _ = app.handle_track_playback_failure(
            cur.clone(),
            PlaybackNotice::StreamError {
                track: cur.clone(),
                message: "still broken".to_string(),
            },
            true,
        );
        assert_eq!(app.consecutive_playback_errors, MAX_CONSECUTIVE_AUTO_SKIPS);
        assert!(matches!(
            app.playback_notice,
            Some(PlaybackNotice::StreamError { ref track, .. }) if track.id == cur.id
        ));

        // Real playback progress (> 1.5 s while playing) resets the breaker.
        assert!(!should_mark_playback_progressed(true, 1.5));
        assert!(!should_mark_playback_progressed(false, 2.0));
        assert!(should_mark_playback_progressed(true, 1.6));
        if should_mark_playback_progressed(true, 1.6) {
            app.consecutive_playback_errors = 0;
        }
        assert!(can_auto_skip_on_error(
            true,
            app.consecutive_playback_errors,
            app.queue.len()
        ));
    }

    #[test]
    fn unknown_duration_advances_on_eof_and_sleep_eot_suppresses_crossfade() {
        // dur_secs <= 0.0 still advances when decoder_eof_drained is true.
        assert!(should_trigger_native_eof(f64::MAX, 0.0, true));
        assert!(!should_trigger_native_eof(f64::MAX, 0.0, false));

        // SleepTimerChoice::EndOfTrack triggers on both near-end and early decoder_eof_drained.
        assert!(should_trigger_sleep_eot(
            SleepTimerChoice::EndOfTrack,
            0.2,
            120.0,
            false
        ));
        assert!(should_trigger_sleep_eot(
            SleepTimerChoice::EndOfTrack,
            45.0,
            120.0,
            true
        ));
        assert!(should_trigger_sleep_eot(
            SleepTimerChoice::EndOfTrack,
            f64::MAX,
            0.0,
            true
        ));
        assert!(!should_trigger_sleep_eot(
            SleepTimerChoice::Off,
            0.1,
            120.0,
            true
        ));

        // Crossfade clamping on short tracks & tiny remaining times.
        assert_eq!(compute_effective_crossfade_secs(6.0, 4.0, 1.5), None);
        assert_eq!(compute_effective_crossfade_secs(6.0, 0.2, 60.0), None);
        assert_eq!(compute_effective_crossfade_secs(6.0, 1.0, 10.0), Some(0.9));
        assert_eq!(compute_effective_crossfade_secs(10.0, 8.0, 6.0), Some(3.0));
    }

    #[test]
    fn standby_request_id_rejects_stale_responses_and_failure_prevents_retry_storm() {
        let mut app = test_app();
        let cur = test_track(1, 25_000);
        let next = test_track(2, 180_000);
        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![cur.clone(), next.clone()],
            Some(1),
        );
        app.current_track = Some(cur);
        app.playback_generation = 7;
        app.standby_request_id = 3;
        app.standby_loading = true;
        app.seek_base_secs = 15.0;

        // Stale request_id from earlier queue order must NOT clear standby_loading or fail next.
        let _ = app.update(Message::StreamResolveFailed {
            track: next.clone(),
            for_standby: true,
            generation: 7,
            request_id: 2,
            drm_only: false,
            error: "stale".to_string(),
        });
        assert!(app.standby_loading);
        assert_eq!(app.standby_failed_for, None);

        // Stale generation also rejected.
        let _ = app.update(Message::StreamResolved {
            track: next.clone(),
            streams: Vec::new(),
            for_standby: true,
            generation: 6,
            request_id: 3,
        });
        assert!(app.standby_loading);

        // Matching standby failure records standby_failed_for and updates DRM-only metadata in queue.
        let drm_next = test_drm_track(2, 180_000);
        let _ = app.update(Message::StreamResolveFailed {
            track: drm_next,
            for_standby: true,
            generation: 7,
            request_id: 3,
            drm_only: true,
            error: "drm".to_string(),
        });
        assert!(!app.standby_loading);
        assert_eq!(app.standby_failed_for, Some((7, 2)));
        assert!(is_drm_only_track(app.queue.track_by_id(2).unwrap()));

        // Subsequent preload call does not loop/bump request_id for the failed track in this gen.
        let prev_req = app.standby_request_id;
        let _ = app.maybe_preload_standby();
        assert!(!app.standby_loading);
        assert_eq!(app.standby_request_id, prev_req);
    }

    #[test]
    fn initial_source_start_skips_drm_only_track_and_history_preserves_play_next() {
        let mut app = test_app();
        let drm0 = test_drm_track(10, 180_000);
        let ok1 = test_track(11, 180_000);
        let queued = test_track(12, 180_000);
        let hist = test_track(13, 180_000);

        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![drm0, ok1.clone(), queued.clone()],
            None,
        );
        let initial = app.pick_initial_playable_track().unwrap();
        assert_eq!(initial.id, ok1.id);

        assert!(app.queue.play_next(queued.clone()));
        let _ = app.update(Message::PlayHistoryTrack(hist.clone()));
        assert_eq!(app.current_track.as_ref().map(|t| t.id), Some(hist.id));
        assert_eq!(
            app.queue
                .peek_next_playable(DrmPolicy::PlayPreview)
                .map(|t| t.id),
            Some(queued.id)
        );
    }

    #[test]
    fn rejected_standby_and_preempt_watchdog_recover_even_when_native_playing_is_false() {
        let mut app = test_app();
        let cur = test_track(21, 180_000);
        app.current_track = Some(cur.clone());
        app.next_playback_gen = 4;
        app.playback_generation = 4;
        app.expected_playing = true;
        app.standby_track_id = Some(22);
        app.drm_cue_failed_for = Some((4, 23));
        app.swap_baseline_preempts = Some(1);
        app.swap_baseline_rejected = Some(3);
        app.swap_started_at = Some(Instant::now() - Duration::from_secs(3));

        // Rejected standby counter advances above baseline -> must detect immediately and recover.
        assert!(!is_swap_rejected(app.swap_baseline_rejected, 3));
        assert!(is_swap_rejected(app.swap_baseline_rejected, 4));

        // Preempt watchdog fires on expected_playing=true even if native tel.playing is still false (DRM -> Native swap).
        assert!(!is_swap_watchdog_tripped(
            false,
            None,
            app.swap_baseline_preempts,
            false,
            Some(Duration::from_secs(3)),
            6.0,
        ));
        assert!(is_swap_watchdog_tripped(
            true,
            None,
            app.swap_baseline_preempts,
            false,
            Some(Duration::from_secs(3)),
            6.0,
        ));
        assert!(!is_swap_watchdog_tripped(
            true,
            None,
            app.swap_baseline_preempts,
            false,
            Some(Duration::from_secs(1)),
            6.0,
        ));

        // Clearing swap baselines + invalidating standby resets all swap and cue markers cleanly.
        app.clear_swap_baselines();
        app.invalidate_standby();
        assert_eq!(app.swap_baseline_xfades, None);
        assert_eq!(app.swap_baseline_preempts, None);
        assert_eq!(app.swap_baseline_rejected, None);
        assert_eq!(app.swap_started_at, None);
        assert_eq!(app.standby_track_id, None);
        assert_eq!(app.drm_cue_failed_for, None);

        // Sleep timer expiry clears pending load and bumps playback generation so late resolves cannot wake playback.
        let prev_gen = app.playback_generation;
        app.active_stream_loading_gen = Some(prev_gen);
        app.pending_load_baseline = Some(2);
        app.active_load_started_at = Some(Instant::now());
        app.sleep_deadline = Some(Instant::now() - Duration::from_secs(1));
        app.expected_playing = true;
        app.expire_sleep_timer(false);
        assert!(!app.expected_playing);
        assert!(app.playback_generation > prev_gen);
        assert!(!is_native_load_pending(
            app.active_stream_loading_gen,
            app.pending_load_baseline
        ));
        let late_id = cur.id;
        let _ = app.update(Message::StreamResolved {
            track: cur,
            streams: Vec::new(),
            for_standby: false,
            generation: prev_gen,
            request_id: 0,
        });
        assert!(!app.expected_playing);
        assert!(app.playback_notice.is_none());
        assert_eq!(app.current_track.as_ref().map(|t| t.id), Some(late_id));
    }

    #[test]
    fn fail_drm_standby_preserves_cue_failed_marker_for_failed_track() {
        let mut app = test_app();
        app.playback_generation = 7;
        app.drm_standby_track_id = Some(42);
        app.drm_standby_gen = Some(9);
        app.drm_standby_cued = true;
        app.drm_standby_duration = 120.0;

        app.fail_drm_standby();
        assert_eq!(app.drm_standby_track_id, None);
        assert_eq!(app.drm_standby_gen, None);
        assert!(!app.drm_standby_cued);
        assert_eq!(app.drm_standby_duration, 0.0);
        assert_eq!(app.drm_cue_failed_for, Some((7, 42)));

        // When no standby track was active, the failed marker clears to None.
        app.fail_drm_standby();
        assert_eq!(app.drm_cue_failed_for, None);
    }

    #[test]
    fn active_lyric_line_index_tracks_playback_position() {
        assert_eq!(active_lyric_line_index(&[], 10.0), None);
        let lines = vec![
            ScriptSyncedLyricLine {
                time_secs: 5.0,
                text: "First".to_string(),
            },
            ScriptSyncedLyricLine {
                time_secs: 12.5,
                text: "Second".to_string(),
            },
            ScriptSyncedLyricLine {
                time_secs: 20.0,
                text: "Third".to_string(),
            },
        ];
        assert_eq!(active_lyric_line_index(&lines, 0.0), None);
        assert_eq!(active_lyric_line_index(&lines, 4.84), None);
        // +0.15s tolerance triggers just ahead of the exact timestamp.
        assert_eq!(active_lyric_line_index(&lines, 4.86), Some(0));
        assert_eq!(active_lyric_line_index(&lines, 12.40), Some(1));
        assert_eq!(active_lyric_line_index(&lines, 18.0), Some(1));
        assert_eq!(active_lyric_line_index(&lines, 99.0), Some(2));
    }

    #[test]
    fn load_saved_mix_defers_autoplay_and_handles_playlist_failure() {
        let mut app = test_app();
        app.saved_mixes.push(SavedMix {
            id: 1,
            name: "Late Night".to_string(),
            sources: vec![SavedMixSource {
                kind: SavedMixSourceKind::Playlist,
                playlist_id: Some(901),
                label: "Night PL".to_string(),
            }],
            created_at: 100,
        });
        app.current_track = Some(test_track(55, 180_000));
        app.expected_playing = true;
        app.fullscreen_now_playing = true;

        let _ = app.update(Message::LoadSavedMix(1));
        assert!(app.pending_mix_autoplay);
        assert_eq!(app.pending_mix_playlists.len(), 1);
        assert!(app.current_track.is_none());
        assert!(!app.expected_playing);
        assert!(!app.fullscreen_now_playing);

        let pl = Playlist {
            id: 901,
            title: "Night PL".to_string(),
            tracks: vec![test_track(10, 180_000), test_track(11, 180_000)],
            ..Default::default()
        };
        let _ = app.update(Message::PlaylistLoaded {
            playlist: pl,
            action: PlaylistLoadAction::Merge,
        });
        assert!(!app.pending_mix_autoplay);
        assert!(app.pending_mix_playlists.is_empty());
        assert!(app.current_track.is_some());
        assert!(app.expected_playing);

        // Failure path clears pending_mix_playlists and pending_mix_autoplay.
        let mut app2 = test_app();
        app2.pending_mix_playlists
            .push((902, "Broken PL".to_string()));
        app2.pending_mix_autoplay = true;
        let _ = app2.update(Message::PlaylistLoadFailed {
            playlist_id: 902,
            error: "network timeout".to_string(),
        });
        assert!(app2.pending_mix_playlists.is_empty());
        assert!(!app2.pending_mix_autoplay);
        assert!(app2.status_line.contains("Playlist load error"));
    }

    #[test]
    fn confirm_save_mix_falls_back_in_memory_without_storage() {
        let mut app = test_app();
        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![test_track(1, 120_000)],
            Some(1),
        );
        app.mix_save_row_open = true;
        app.mix_save_name = "Favorites".to_string();

        let _ = app.update(Message::ConfirmSaveMix);
        assert_eq!(app.saved_mixes.len(), 1);
        assert_eq!(app.saved_mixes[0].name, "Favorites");
        assert!(!app.mix_save_row_open);
        assert!(app.mix_save_name.is_empty());
    }

    #[test]
    fn advance_after_block_clears_state_and_respects_paused() {
        let mut app = test_app();
        let cur = test_track(1, 180_000);
        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![cur.clone()],
            Some(1),
        );
        app.current_track = Some(cur);
        app.playback_generation = 3;
        app.next_playback_gen = 3;
        app.active_stream_loading_gen = Some(3);
        app.pending_load_baseline = Some(9);
        app.active_load_started_at = Some(Instant::now());
        app.fullscreen_now_playing = true;
        app.lyrics_track_id = Some(1);
        app.lyrics_loading = true;
        app.blocklist.push(BlocklistEntry {
            kind: BlocklistKind::Track,
            target_id: 1,
            label: "Blocked".to_string(),
            created_at: 1,
        });
        app.apply_blocklist_to_queue();

        let _ = app.advance_after_block();
        assert!(app.playback_generation > 3);
        assert_eq!(app.active_stream_loading_gen, None);
        assert_eq!(app.pending_load_baseline, None);
        assert!(app.active_load_started_at.is_none());
        assert!(!app.fullscreen_now_playing);
        assert_eq!(app.lyrics_track_id, None);
        assert!(!app.lyrics_loading);
        assert!(app.current_track.is_none());

        // Paused user blocking track advances queue without blasting playback.
        let mut app2 = test_app();
        let t1 = test_track(10, 180_000);
        let t2 = test_track(11, 180_000);
        app2.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![t1.clone(), t2.clone()],
            Some(10),
        );
        app2.current_track = Some(t1);
        app2.expected_playing = false;
        app2.engine_loaded_track_id = Some(10);
        app2.blocklist.push(BlocklistEntry {
            kind: BlocklistKind::Track,
            target_id: 10,
            label: "T10".to_string(),
            created_at: 1,
        });
        app2.apply_blocklist_to_queue();
        let _ = app2.advance_after_block();
        assert!(!app2.expected_playing);
        assert_eq!(app2.current_track.as_ref().map(|t| t.id), Some(11));
        assert_eq!(app2.engine_loaded_track_id, None);
    }

    #[test]
    fn reset_session_state_preserves_blocklist_and_clears_mix_and_lyrics() {
        let mut app = test_app();
        app.blocklist.push(BlocklistEntry {
            kind: BlocklistKind::Track,
            target_id: 42,
            label: "No Play".to_string(),
            created_at: 1,
        });
        app.pending_mix_playlists.push((7, "MixPL".to_string()));
        app.pending_mix_autoplay = true;
        app.fullscreen_now_playing = true;
        app.lyrics_track_id = Some(42);
        app.lyrics_loading = true;
        app.reset_session_state();

        let blocked = test_track(42, 120_000);
        assert!(app.queue.is_blocked(&blocked));
        assert!(app.pending_mix_playlists.is_empty());
        assert!(!app.pending_mix_autoplay);
        assert!(!app.fullscreen_now_playing);
        assert_eq!(app.lyrics_track_id, None);
        assert!(!app.lyrics_loading);
    }

    #[test]
    fn lyrics_loaded_clears_loading_when_track_changed_mid_flight() {
        let mut app = test_app();
        app.current_track = Some(test_track(20, 180_000));
        app.lyrics_track_id = Some(10);
        app.lyrics_loading = true;

        let _ = app.update(Message::LyricsLoaded {
            track_id: 10,
            result: Ok(ScriptTrackEnrichment {
                track_id: Some(10),
                query_artist: "A".to_string(),
                query_title: "Old".to_string(),
                sources: vec!["lrclib".to_string()],
                ..Default::default()
            }),
        });
        assert!(!app.lyrics_loading);
        assert_eq!(app.lyrics_track_id, None);
        assert!(app.lyrics_data.is_none());
    }

    #[test]
    fn retry_lyrics_evicts_cached_entry() {
        let mut app = test_app();
        let track = test_track(77, 180_000);
        let key = crate::metadata::EnrichmentCache::cache_key(
            track.artist_name(),
            &track.title,
            true,
        );
        app.queue_tab = QueueTab::Lyrics;
        app.show_queue = true;
        app.current_track = Some(track.clone());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            app.enrichment_cache.lock().await.insert(
                key.clone(),
                ScriptTrackEnrichment {
                    query_artist: track.artist_name().to_string(),
                    query_title: track.title.clone(),
                    sources: vec!["lrclib".to_string()],
                    ..Default::default()
                },
            );
            assert!(app.enrichment_cache.lock().await.get(&key).is_some());
            // force_refresh=true must evict before hitting the network (use empty title so it fails fast offline).
            let err = fetch_enrichment_cached_with_mode(
                &app.external_http,
                &app.enrichment_cache,
                track.artist_name(),
                "",
                None,
                true,
                Some(track.id),
                true,
            )
            .await;
            let empty_key =
                crate::metadata::EnrichmentCache::cache_key(track.artist_name(), "", true);
            assert!(err.is_err());
            assert!(app.enrichment_cache.lock().await.get(&empty_key).is_none());

            // Pre-seed the empty key and confirm force_refresh=true removes it even on fast error.
            app.enrichment_cache.lock().await.insert(
                empty_key.clone(),
                ScriptTrackEnrichment {
                    query_artist: track.artist_name().to_string(),
                    query_title: "".to_string(),
                    sources: vec!["lrclib".to_string()],
                    ..Default::default()
                },
            );
            assert!(app.enrichment_cache.lock().await.get(&empty_key).is_some());
            let _ = fetch_enrichment_cached_with_mode(
                &app.external_http,
                &app.enrichment_cache,
                track.artist_name(),
                "",
                None,
                true,
                Some(track.id),
                true,
            )
            .await;
            assert!(app.enrichment_cache.lock().await.get(&empty_key).is_none());
        });

        // Calling Message::RetryLyricsFetch resets state and enters loading cleanly.
        app.lyrics_track_id = Some(track.id);
        app.lyrics_error = Some("transient".to_string());
        let _ = app.update(Message::RetryLyricsFetch);
        assert!(app.lyrics_loading);
        assert!(app.lyrics_error.is_none());
        assert_eq!(app.lyrics_track_id, Some(track.id));
    }

    #[test]
    fn varispeed_crossfade_uses_wall_clock_seconds() {
        // Remaining 5.0 source secs, duration 100.0 source secs, configured xfade 4.0 wall secs:
        // At 0.50x: 10.0s wall left (> 4.0s) -> must NOT trigger yet.
        assert_eq!(varispeed_crossfade_check(4.0, 5.0, 100.0, 0.50), None);
        // At 0.50x with 2.0 source secs left (4.0s wall left) -> triggers!
        assert_eq!(varispeed_crossfade_check(4.0, 2.0, 100.0, 0.50), Some(3.9));
        // At 0.84x: 5.0 / 0.84 = 5.95s wall left (> 4.0s) -> not yet; 3.0 / 0.84 = 3.57s -> triggers.
        assert_eq!(varispeed_crossfade_check(4.0, 5.0, 100.0, 0.84), None);
        let xf_084 = varispeed_crossfade_check(4.0, 3.0, 100.0, 0.84).unwrap();
        assert!((xf_084 - ((3.0_f64 / 0.84) - 0.1) as f32).abs() < 1e-3);
        // At 1.24x: 5.0 / 1.24 = 4.03s (> 4.0s); 4.5 / 1.24 = 3.63s -> triggers.
        assert_eq!(varispeed_crossfade_check(4.0, 5.0, 100.0, 1.24), None);
        let xf_124 = varispeed_crossfade_check(4.0, 4.5, 100.0, 1.24).unwrap();
        assert!((xf_124 - ((4.5_f64 / 1.24) - 0.1) as f32).abs() < 1e-3);
        // At 1.75x: 5.0 / 1.75 = 2.86s (<= 4.0s) -> triggers immediately with clamped duration!
        let xf_175 = varispeed_crossfade_check(4.0, 5.0, 100.0, 1.75).unwrap();
        assert!((xf_175 - ((5.0_f64 / 1.75) - 0.1) as f32).abs() < 1e-3);

        // Preload window scales up by speed.max(1.0).
        assert!((native_preload_window_secs(4.0, 0.50) - 20.0).abs() < 1e-6);
        assert!((native_preload_window_secs(4.0, 0.84) - 20.0).abs() < 1e-6);
        assert!((native_preload_window_secs(4.0, 1.24) - 24.8).abs() < 1e-6);
        assert!((native_preload_window_secs(4.0, 1.75) - 35.0).abs() < 1e-6);
    }

    #[test]
    fn toggle_play_pause_does_not_restart_when_eof_but_undrained() {
        assert!(!should_restart_on_play(5, Some(10), 10, true, false, false, false));
        assert!(should_restart_on_play(5, Some(10), 10, true, true, false, false));
        assert!(should_restart_on_play(5, Some(9), 10, false, false, false, false));
    }

    #[test]
    fn queue_drag_checks_track_id_and_current_removed_bounds() {
        let mut app = test_app();
        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![
                test_track(1, 180_000),
                test_track(2, 180_000),
                test_track(3, 180_000),
            ],
            Some(1),
        );
        app.current_track = Some(test_track(1, 180_000));
        // Even with queue_search active, min_movable stays anchored at ci + 1.
        app.queue_search = "track".to_string();
        assert_eq!(app.queue_min_movable(), 1);
        app.queue_search.clear();

        // Removing the current slot shifts visible indices and min_movable to ci (0).
        app.queue.remove_at(0);
        assert!(app.queue.is_current_removed());
        assert_eq!(app.queue_min_movable(), 0);
        assert_eq!(app.visible_queue_indices(), vec![0, 1]);

        // Mismatched queue_drag_track_id aborts drop cleanly.
        let _ = app.update(Message::QueueDragStart(0));
        app.queue_drag_over = Some(1);
        app.queue_drag_track_id = Some(999);
        let _ = app.update(Message::QueueDragEnd);
        assert_eq!(app.queue.track_at(0).map(|t| t.id), Some(2));
        assert!(!QUEUE_DRAG_ACTIVE.load(Ordering::Relaxed));
    }

    #[test]
    fn tick_scripts_emits_queue_changed_on_equal_length_reorder() {
        let mut app = test_app();
        app.settings.scripts_enabled = true;
        app.queue.replace_source(
            SourceId::Likes,
            "Likes".to_string(),
            vec![
                test_track(1, 180_000),
                test_track(2, 180_000),
                test_track(3, 180_000),
            ],
            Some(1),
        );
        let mut rx = app.script_event_tx.subscribe();
        let _ = app.tick_scripts();
        let mut saw_initial = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, ScriptEvent::QueueChanged { len: 3, current_index: Some(0) }) {
                saw_initial = true;
            }
        }
        assert!(saw_initial);

        // Equal-length reorder keeps len=3 and current_index=0, only revision changes.
        assert!(app.queue.move_slot(1, 2));
        let _ = app.tick_scripts();
        let mut saw_reorder = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, ScriptEvent::QueueChanged { len: 3, current_index: Some(0) }) {
                saw_reorder = true;
            }
        }
        assert!(saw_reorder);
    }

    #[test]
    fn lyrics_scrolled_handles_clamped_max_scroll_vs_manual_scroll() {
        let mut app = test_app();
        // Auto-scroll aimed past max_scroll (900.0 > 420.0) and viewport clamped to 420.0 within 350 ms.
        app.lyrics_last_auto_scroll_panel = Some((900.0, Instant::now()));
        let _ = app.update(Message::LyricsScrolled {
            fullscreen: false,
            y: 420.0,
            max_scroll: 420.0,
        });
        assert!(app.lyrics_manual_scroll_until.is_none());

        // Real manual scroll away from max_scroll pauses auto-scroll for 4 seconds.
        let _ = app.update(Message::LyricsScrolled {
            fullscreen: false,
            y: 120.0,
            max_scroll: 420.0,
        });
        assert!(
            app.lyrics_manual_scroll_until
                .is_some_and(|until| until > Instant::now())
        );

        // Even at clamped max_scroll, scrolling after the 350 ms window counts as manual.
        app.lyrics_manual_scroll_until = None;
        app.lyrics_last_auto_scroll_fs =
            Some((900.0, Instant::now() - Duration::from_millis(500)));
        let _ = app.update(Message::LyricsScrolled {
            fullscreen: true,
            y: 420.0,
            max_scroll: 420.0,
        });
        assert!(
            app.lyrics_manual_scroll_until
                .is_some_and(|until| until > Instant::now())
        );
    }

    #[test]
    fn manual_playback_clears_pending_mix_autoplay_so_late_merge_does_not_hijack() {
        let mut app = test_app();
        app.pending_mix_playlists.push((901, "Night PL".to_string()));
        app.pending_mix_autoplay = true;

        // User manually plays another track while the mix playlist is still loading.
        let manual = test_track(77, 180_000);
        app.likes = vec![manual.clone()];
        app.active_nav = ActiveNav::Likes;
        let _ = app.update(Message::PlayFromActiveSource(Some(77), false));
        assert!(!app.pending_mix_autoplay);
        assert_eq!(app.current_track.as_ref().map(|t| t.id), Some(77));

        // Late PlaylistLoaded { Merge } merges tracks but must NOT hijack current playback.
        let pl = Playlist {
            id: 901,
            title: "Night PL".to_string(),
            tracks: vec![test_track(10, 180_000), test_track(11, 180_000)],
            ..Default::default()
        };
        let _ = app.update(Message::PlaylistLoaded {
            playlist: pl,
            action: PlaylistLoadAction::Merge,
        });
        assert!(!app.pending_mix_autoplay);
        assert!(app.pending_mix_playlists.is_empty());
        assert_eq!(app.current_track.as_ref().map(|t| t.id), Some(77));
    }
}

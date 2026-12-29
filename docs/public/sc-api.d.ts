// SoundCloud True Shuffle Desktop Player — Script API TypeScript Definitions (v2.1)
//
// Declare metadata and permissions in leading `// @tag` comments (first 80 lines):
//   // @name My Script
//   // @version 2.1.0
//   // @author Your Name
//   // @description What this script does.
//   // @permissions playback:read, playback:control, ui:actions
//   // @connect api.example.com
//
// Valid permission keys:
//   "playback:read"    - Read playback state, waveform, audio levels, EQ presets, and current track
//   "playback:control" - Play, pause, seek, volume, shuffle, play tracks/playlists/URLs
//   "queue:read"       - Read queue and play history
//   "queue:write"      - Modify and reorder the queue, append tracks, merge playlists, optimize for DJ
//   "audio:write"      - Control EQ, custom presets, crossfade, auto-level, sleep timer, output device
//   "library:read"     - Read likes, playlists, playlist tracks, feed, stats, top tracks, and search
//   "dj:speak"         - Control True DJ, voice settings, queue expansion, and trigger DJ voice speech
//   "theme:write"      - Switch theme or set custom palette colors
//   "ui:actions"       - Register sidebar/context actions, hotkeys, settings, toasts, badge, and navigation
//   "ui:clipboard"     - Copy text to the system clipboard (write-only, max 16 KB)
//   "storage"          - Persistent per-script JSON key/value store
//   "net:fetch"        - HTTPS requests to explicitly approved @connect domains only

type ScriptPermissionKey =
  | "playback:read"
  | "playback:control"
  | "queue:read"
  | "queue:write"
  | "audio:write"
  | "library:read"
  | "dj:speak"
  | "theme:write"
  | "ui:actions"
  | "ui:clipboard"
  | "storage"
  | "net:fetch";

interface ScriptTrackInfo {
  id: number;
  title: string;
  artist: string;
  duration_ms: number;
  permalink_url: string;
  artwork_url: string | null;
  genre: string | null;
  bpm: number | null;
  playback_count: number | null;
  likes_count: number | null;
  is_drm_only: boolean;
  tags: string[];
  created_at: string | null;
  waveform_url: string | null;
  clean_title: string;
  clean_artist: string;
  description: string | null;
  reposts_count: number | null;
  comment_count: number | null;
  label_name: string | null;
  release_date: string | null;
  artist_id: number | null;
  artist_url: string | null;
  artist_avatar_url: string | null;
}

interface ScriptSyncedLyricLine {
  time_secs: number;
  text: string;
}

interface ScriptTrackEnrichment {
  track_id: number | null;
  query_artist: string;
  query_title: string;
  matched_artist: string | null;
  matched_title: string | null;
  album: string | null;
  release_year: number | null;
  genre: string | null;
  artwork_url: string | null;
  plain_lyrics: string | null;
  synced_lyrics: ScriptSyncedLyricLine[];
  instrumental: boolean;
  sources: string[];
}

interface ScriptMetadataOptions {
  trackId?: number;
  artist?: string;
  title?: string;
  durationSecs?: number;
  lyrics?: boolean;
}

interface ScriptPlaylistInfo {
  id: number;
  title: string;
  creator: string;
  track_count: number;
  permalink_url: string;
}

interface ScriptStatsInfo {
  total_plays: number;
  total_played_ms: number;
  unique_tracks: number;
}

interface ScriptTopTrackStat {
  track_id: number;
  title: string;
  artist: string;
  play_count: number;
  total_played_ms: number;
  permalink_url: string | null;
}

interface ScriptAudioLevels {
  peak_left: number;
  peak_right: number;
  rms_left: number;
  rms_right: number;
  integrated_lufs: number | null;
  auto_level_gain_db: number | null;
}

interface ScriptEqPresetInfo {
  name: string;
  bands_db: [number, number, number, number, number];
  builtin: boolean;
}

interface ScriptEqInfo {
  enabled: boolean;
  bands_db: [number, number, number, number, number];
  active_preset: string | null;
}

interface ScriptCrossfadeInfo {
  enabled: boolean;
  duration_secs: number;
  curve: string;
  fade_in_secs: number;
  fade_out_secs: number;
  split_enabled: boolean;
}

interface ScriptCrossfadeOptions {
  curve?: string;
  split_enabled?: boolean;
  fade_in_secs?: number;
  fade_out_secs?: number;
}

interface ScriptStateSnapshot {
  playing: boolean;
  position_secs: number;
  duration_secs: number;
  volume: number;
  muted: boolean;
  shuffle_enabled: boolean;
  theme: string;
  current_track: ScriptTrackInfo | null;
  queue: ScriptTrackInfo[];
  current_index: number | null;
  history: ScriptTrackInfo[];
  likes: ScriptTrackInfo[];
  playlists: ScriptPlaylistInfo[];
  feed: ScriptTrackInfo[];
  stats: ScriptStatsInfo;
  eq: ScriptEqInfo;
  crossfade: ScriptCrossfadeInfo;
  auto_level_enabled: boolean;
  output_devices: string[];
  active_output_device: string | null;
  dj_enabled: boolean;
  dj_voice_enabled: boolean;
  dj_archetype: string;
  sleep_timer_minutes_left: number | null;
  waveform: number[];
  audio_levels: ScriptAudioLevels;
  eq_presets: ScriptEqPresetInfo[];
  top_tracks: ScriptTopTrackStat[];
  playlist_tracks: Record<string, ScriptTrackInfo[]>;
  dj_talk_frequency: string;
  dj_voice_volume: number;
  dj_voices: string[];
  active_nav: string;
  mini_player_open: boolean;
  queue_panel_open: boolean;
}

type ScriptSettingKind =
  | { type: "toggle" }
  | { type: "slider"; min: number; max: number; step: number }
  | { type: "select"; options: string[] }
  | { type: "text" }
  | { type: "button" };

type ScriptSettingValue =
  | { type: "bool"; value: boolean }
  | { type: "number"; value: number }
  | { type: "string"; value: string }
  | { type: "trigger" };

type ActionLocation = "sidebar" | "track_context_menu";

interface ScriptEventMap {
  track_changed: { track: ScriptTrackInfo | null };
  track_ended: {
    track: ScriptTrackInfo;
    completed: boolean;
    skipped: boolean;
    listened_secs: number;
  };
  playback_state_changed: { playing: boolean };
  track_progress: { position_secs: number; duration_secs: number };
  queue_changed: { len: number; current_index: number | null };
  volume_changed: { volume: number; muted: boolean };
  audio_settings_changed: {
    eq: ScriptEqInfo;
    crossfade: ScriptCrossfadeInfo;
    auto_level_enabled: boolean;
  };
  audio_levels: { levels: ScriptAudioLevels };
  dj_spoke: { text: string; voice: string; track_id: number | null };
  search_results: {
    request_id: string;
    query: string;
    tracks: ScriptTrackInfo[];
    error: string | null;
  };
  track_info: {
    request_id: string;
    track: ScriptTrackInfo | null;
    error: string | null;
  };
  url_resolved: {
    request_id: string;
    url: string;
    resource_type: string | null;
    title: string | null;
    tracks: ScriptTrackInfo[];
    error: string | null;
  };
  track_enrichment: {
    request_id: string;
    enrichment: ScriptTrackEnrichment | null;
    error: string | null;
  };
  theme_changed: { theme: string };
  action_triggered: {
    script_id: string;
    action_id: string;
    track_id: number | null;
  };
  hotkey_triggered: {
    script_id: string;
    action_id: string;
    shortcut: string;
  };
  setting_changed: {
    script_id: string;
    key: string;
    value: ScriptSettingValue;
  };
}

interface CustomPaletteInput {
  bg_base?: string | null;
  bg_island?: string | null;
  bg_surface?: string | null;
  bg_elevated?: string | null;
  text_primary?: string | null;
  text_muted?: string | null;
  accent?: string | null;
}

interface ScriptNetRequestOptions {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  headers?: Record<string, string>;
  body?: string;
}

interface ScriptNetResponse {
  status: number;
  ok: boolean;
  headers: Record<string, string>;
  body: string;
  text: string;
  json(): unknown;
}

declare const sc: {
  readonly apiVersion: string;
  readonly appVersion: string;
  readonly scriptId: string;

  log(...args: unknown[]): void;
  warn(...args: unknown[]): void;
  error(...args: unknown[]): void;

  on<K extends keyof ScriptEventMap>(
    event: K,
    handler: (data: ScriptEventMap[K]) => void,
  ): void;
  off<K extends keyof ScriptEventMap>(
    event: K,
    handler: (data: ScriptEventMap[K]) => void,
  ): void;
  once<K extends keyof ScriptEventMap>(
    event: K,
    handler: (data: ScriptEventMap[K]) => void,
  ): void;

  playback: {
    /** Requires "playback:read" */
    getState(): ScriptStateSnapshot;
    getCurrentTrack(): ScriptTrackInfo | null;
    getWaveform(): number[];
    isPlaying(): boolean;
    getPosition(): number;
    getDuration(): number;
    getVolume(): number;
    isMuted(): boolean;
    isShuffleEnabled(): boolean;
    /** Requires "playback:control" */
    play(): void;
    pause(): void;
    togglePlayPause(): void;
    next(): void;
    prev(): void;
    seek(positionSecs: number): void;
    setVolume(volume: number): void;
    setMuted(muted: boolean): void;
    setShuffle(enabled: boolean): void;
    reshuffle(): void;
    playTrack(trackId: number): void;
    playPlaylist(playlistId: number, shuffle?: boolean): void;
    playLikes(shuffle?: boolean): void;
    playFeed(shuffle?: boolean): void;
    searchAndPlay(query: string): void;
    playUrl(url: string): void;
  };

  queue: {
    /** Requires "queue:read" */
    get(): ScriptTrackInfo[];
    getCurrentIndex(): number | null;
    getHistory(): ScriptTrackInfo[];
    /** Requires "queue:write" */
    playNext(trackId: number): void;
    append(trackId: number): void;
    addTracks(trackIds: number[]): void;
    mergePlaylist(playlistId: number): void;
    jumpTo(index: number): void;
    move(from: number, to: number): void;
    remove(index: number): void;
    clear(): void;
    setOrder(trackIds: number[]): void;
    optimizeForDj(): void;
  };

  audio: {
    /** Requires "playback:read" */
    getEq(): ScriptEqInfo;
    getEqPresets(): ScriptEqPresetInfo[];
    getLevels(): ScriptAudioLevels;
    getCrossfade(): ScriptCrossfadeInfo;
    isAutoLevelEnabled(): boolean;
    getOutputDevices(): string[];
    getActiveOutputDevice(): string | null;
    getSleepTimerMinutesLeft(): number | null;
    /** Requires "audio:write" */
    setEqEnabled(enabled: boolean): void;
    setEqBands(bandsDb: [number, number, number, number, number]): void;
    setEqPreset(name: string): void;
    saveEqPreset(
      name: string,
      bandsDb: [number, number, number, number, number],
    ): void;
    setCrossfade(
      enabled: boolean,
      durationSecs?: number,
      opts?: ScriptCrossfadeOptions,
    ): void;
    setCrossfadeCurve(curve: string): void;
    setAutoLevel(enabled: boolean): void;
    setSleepTimer(minutes: number | null): void;
    selectOutputDevice(name: string | null): void;
  };

  library: {
    /** Requires "library:read" */
    getLikes(): ScriptTrackInfo[];
    getPlaylists(): ScriptPlaylistInfo[];
    getPlaylistTracks(playlistId: number): ScriptTrackInfo[] | null;
    getFeed(): ScriptTrackInfo[];
    getStats(): ScriptStatsInfo;
    getTopTracks(limit?: number): ScriptTopTrackStat[];
    search(
      query: string,
      callback?: (result: ScriptEventMap["search_results"]) => void,
    ): string;
    getTrack(
      trackId: number,
      callback?: (result: ScriptEventMap["track_info"]) => void,
    ): string;
    resolveUrl(
      url: string,
      callback?: (result: ScriptEventMap["url_resolved"]) => void,
    ): string;
    /** Requires BOTH "library:read" AND "net:fetch" (no @connect needed: uses iTunes + LRCLIB). */
    fetchMetadata(
      optionsOrTrackId?:
        | number
        | ScriptMetadataOptions
        | ((result: ScriptEventMap["track_enrichment"]) => void),
      callback?: (result: ScriptEventMap["track_enrichment"]) => void,
    ): string;
  };

  dj: {
    /** Requires "playback:read" */
    isEnabled(): boolean;
    isVoiceEnabled(): boolean;
    getArchetype(): string;
    getTalkFrequency(): string;
    getVoiceVolume(): number;
    getVoices(): string[];
    /** Requires "dj:speak" */
    setEnabled(enabled: boolean): void;
    setArchetype(archetype: string): void;
    speak(text: string, voice?: string): void;
    expandQueue(): void;
    setVoiceEnabled(enabled: boolean): void;
    setTalkFrequency(frequency: string): void;
    setVoiceVolume(volume: number): void;
  };

  theme: {
    /** Requires "playback:read" */
    get(): string;
    /** Requires "theme:write" */
    set(theme: string): void;
    setCustomPalette(palette: CustomPaletteInput): void;
    resetPalette(): void;
  };

  ui: {
    /** Requires "ui:actions" */
    registerAction(
      id: string,
      label: string,
      location?: ActionLocation,
      shortcut?: string | null,
    ): void;
    unregisterAction(id: string): void;
    registerHotkey(shortcut: string, actionId: string): string;
    registerSetting(
      key: string,
      label: string,
      kind: ScriptSettingKind,
      defaultValue?: boolean | number | string | null,
    ): void;
    getSetting(key: string): boolean | number | string | null;
    toast(message: string): void;
    setStatusBadge(text: string | null): void;
    navigate(target: string): void;
    toggleMiniPlayer(): void;
    setMiniPlayer(open: boolean): void;
    toggleQueuePanel(): void;
    setQueuePanel(open: boolean): void;
    /** Requires "ui:clipboard" (write-only, max 16 KB) */
    copyText(text: string): void;
  };

  storage: {
    /** Requires "storage" */
    get(key: string): unknown;
    set(key: string, value: unknown): void;
    remove(key: string): void;
    keys(): string[];
  };

  net: {
    /** Requires "net:fetch" and domain listed in `// @connect` */
    fetch(url: string, options?: ScriptNetRequestOptions): ScriptNetResponse;
  };
};

declare function setTimeout(callback: () => void, delayMs: number): number;
declare function clearTimeout(timerId: number): void;
declare function setInterval(callback: () => void, intervalMs: number): number;
declare function clearInterval(timerId: number): void;

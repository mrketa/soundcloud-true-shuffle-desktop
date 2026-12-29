// SoundCloud True Shuffle Desktop Player — Script API TypeScript Definitions
//
// Declare metadata and permissions in leading `// @tag` comments (first 80 lines):
//   // @name My Script
//   // @version 1.0.0
//   // @author Your Name
//   // @description What this script does.
//   // @permissions playback:read, playback:control, ui:actions
//   // @connect api.example.com
//
// Valid permission keys:
//   "playback:read"    - Read playback state and current track
//   "playback:control" - Play, pause, seek, volume, shuffle, play tracks/playlists/URLs
//   "queue:read"       - Read queue and play history
//   "queue:write"      - Modify and reorder the queue, optimize for DJ
//   "audio:write"      - Control EQ, crossfade, auto-level, sleep timer, output device
//   "library:read"     - Read likes, playlists, feed, and listening stats
//   "dj:speak"         - Toggle True DJ, pick archetype, speak via DJ voice
//   "theme:write"      - Switch theme or set custom palette colors
//   "ui:actions"       - Register sidebar/context actions, settings, toasts, status badge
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

interface ScriptEqInfo {
  enabled: boolean;
  bands_db: [number, number, number, number, number];
  active_preset: string | null;
}

interface ScriptCrossfadeInfo {
  enabled: boolean;
  duration_secs: number;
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
  playback_state_changed: { playing: boolean };
  track_progress: { position_secs: number; duration_secs: number };
  queue_changed: { len: number; current_index: number | null };
  volume_changed: { volume: number; muted: boolean };
  audio_settings_changed: {
    eq: ScriptEqInfo;
    crossfade: ScriptCrossfadeInfo;
    auto_level_enabled: boolean;
  };
  theme_changed: { theme: string };
  action_triggered: {
    script_id: string;
    action_id: string;
    track_id: number | null;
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
}

declare const sc: {
  log(...args: unknown[]): void;

  on<K extends keyof ScriptEventMap>(
    event: K,
    handler: (data: ScriptEventMap[K]) => void,
  ): void;

  playback: {
    /** Requires "playback:read" */
    getState(): ScriptStateSnapshot;
    getCurrentTrack(): ScriptTrackInfo | null;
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
    move(from: number, to: number): void;
    remove(index: number): void;
    clear(): void;
    setOrder(trackIds: number[]): void;
    optimizeForDj(): void;
  };

  audio: {
    /** Requires "playback:read" */
    getEq(): ScriptEqInfo;
    getCrossfade(): ScriptCrossfadeInfo;
    isAutoLevelEnabled(): boolean;
    getOutputDevices(): string[];
    getActiveOutputDevice(): string | null;
    getSleepTimerMinutesLeft(): number | null;
    /** Requires "audio:write" */
    setEqEnabled(enabled: boolean): void;
    setEqBands(bandsDb: [number, number, number, number, number]): void;
    setEqPreset(name: string): void;
    setCrossfade(enabled: boolean, durationSecs?: number): void;
    setAutoLevel(enabled: boolean): void;
    setSleepTimer(minutes: number | null): void;
    selectOutputDevice(name: string | null): void;
  };

  library: {
    /** Requires "library:read" */
    getLikes(): ScriptTrackInfo[];
    getPlaylists(): ScriptPlaylistInfo[];
    getFeed(): ScriptTrackInfo[];
    getStats(): ScriptStatsInfo;
  };

  dj: {
    /** Requires "playback:read" */
    isEnabled(): boolean;
    isVoiceEnabled(): boolean;
    getArchetype(): string;
    /** Requires "dj:speak" */
    setEnabled(enabled: boolean): void;
    setArchetype(archetype: string): void;
    speak(text: string, voice?: string): void;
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
    registerAction(id: string, label: string, location?: ActionLocation): void;
    registerSetting(
      key: string,
      label: string,
      kind: ScriptSettingKind,
      defaultValue?: boolean | number | string | null,
    ): void;
    getSetting(key: string): boolean | number | string | null;
    toast(message: string): void;
    setStatusBadge(text: string | null): void;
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

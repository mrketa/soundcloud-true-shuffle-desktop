macro_rules! script_api_dts {
    () => {
        r#"// SoundCloud True Shuffle Desktop Player — Script API TypeScript Definitions (v2.1)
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
"#
    };
}

pub const SCRIPT_API_DTS: &str = script_api_dts!();

pub const AI_VIBECODE_PROMPT: &str = concat!(
    r#"You are writing a single JavaScript plugin file for the SoundCloud True Shuffle Desktop Player (Script API v2.1).

Rules:
1. Output ONLY valid, self-contained ES2022 JavaScript — no TypeScript syntax, no imports/exports, no Node.js APIs (`require`, `fs`, `process`, `Buffer`), and no browser DOM APIs (`window`, `document`, `localStorage`, global `fetch`).
2. Start the file with a metadata comment header using `// @tag value`:
   - `// @name ...`
   - `// @version 2.0.0`
   - `// @author ...`
   - `// @description ...`
   - `// @permissions ...` (comma-separated minimal set of required permission keys; `ui:clipboard` is write-only)
   - `// @connect ...` (ONLY if using `net:fetch`; exact lowercase HTTPS hostnames only — never `*`, wildcards, schemes, paths, IPs, or `localhost`)
3. Use `sc.*` APIs strictly within the declared permissions. Keep handlers fast and non-blocking. Use `sc.off(...)` / `sc.once(...)` to clean up temporary listeners.
4. For persistent user preferences, prefer `sc.ui.registerSetting(...)` + `sc.ui.getSetting(...)` and listen to `"setting_changed"`. For in-app hotkeys, register an action and bind a non-reserved `Ctrl`/`Alt` shortcut with `sc.ui.registerHotkey(...)`.
5. No secrets, tokens, cookies, or stream URLs are exposed by the runtime. Do not try to bypass the sandbox.
6. Available timers: `setTimeout`, `clearTimeout`, `setInterval`, `clearInterval`.

Full Script API Definition:
```ts
"#,
    script_api_dts!(),
    "```\n"
);

pub const COMPANION_API_DOC: &str = r#"# True Shuffle Companion API (Localhost Only)

The optional Companion API binds strictly to `127.0.0.1:<port>` (default port `38471`). It is disabled by default.

## Security & Authentication
Every endpoint (including `/api/v1/health`) requires the bearer token configured in Settings:

```
Authorization: Bearer <token>
```

WebSocket upgrades (`/api/v1/ws`) also accept `?token=<token>` for browser and OBS clients that cannot send custom headers. Normal HTTP routes do **not** accept `?token=`.

Requests must carry a matching `Host` header (`127.0.0.1:<port>` or `localhost:<port>`). If an `Origin` header is present, only `null`, `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]` are allowed.

## Endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/api/v1/health` | Authenticated liveness check (`{ "ok": true, "version": "1" }`). |
| `GET` | `/api/v1/state` | Current `ScriptStateSnapshot` JSON (v2.1 fields included). |
| `GET` | `/api/v1/now-playing` | Lightweight current track & playback status (`playing`, `position_secs`, `duration_secs`, `muted`, `volume`, `track`). |
| `GET` | `/api/v1/tracks/<id>` | Live-fetch full `ScriptTrackInfo` by numeric SoundCloud track ID (rate-limited, 6s timeout, `404` if not found). |
| `GET` | `/api/v1/resolve?url=<url>` | Resolve an HTTPS `soundcloud.com` / `on.soundcloud.com` URL (rate-limited, 6s timeout, `400` on invalid/non-SoundCloud URL). |
| `GET` | `/api/v1/metadata/current?lyrics=0\|1` | Enrich the currently playing track via iTunes Search + LRCLIB (clean title/artist, album, year, artwork, plain & synced lyrics; `404` if idle, 8s timeout). |
| `GET` | `/api/v1/metadata?artist=<a>&title=<t>&duration=<s>&lyrics=0\|1` | Enrich an arbitrary track via iTunes Search + LRCLIB (`title` required 1..=200 chars, 8s timeout). |
| `GET` | `/api/v1/queue` | Current `queue`, `current_index`, `history`, and `shuffle_enabled`. |
| `GET` | `/api/v1/library` | Likes, playlists, and feed. |
| `GET` | `/api/v1/stats` | Listening summary stats (`ScriptStatsInfo`). |
| `GET` | `/api/v1/waveform` | Current track waveform (`{ "track_id": number \| null, "samples": number[] }`). |
| `GET` | `/api/v1/levels` | Live post-EQ audio metering (`ScriptAudioLevels`). |
| `GET` | `/api/v1/artwork/current` | Cached cover art bytes (`image/jpeg`, `image/png`, or `image/webp`; `Cache-Control: no-store`; `X-Content-Type-Options: nosniff`; `404` JSON if uncached). |
| `GET` | `/api/v1/now-playing.txt` | Plain-text now playing (`text/plain; charset=utf-8`, `Cache-Control: no-store`). Optional `?fmt=...` (max 160 chars, CR/LF stripped) with `{artist}`, `{title}`, `{genre}`, `{status}` (`playing`/`paused`/`idle`). Defaults to `"{artist} — {title}"` (empty body when idle). |
| `GET` | `/api/v1/search?q=<q>&limit=<n>` | Live SoundCloud search (`q` 1..=200 chars, `limit` 1..=25 default 10, rate-limited, 5s timeout). Returns `{ "query": ..., "tracks": [...] }` (`503` if unavailable, `504` on timeout). |
| `GET` | `/api/v1/diagnostics` | Redacted numeric audio/runtime health (`CompanionDiagnosticsSnapshot`). |
| `GET` | `/api/v1/spec` | Script API TypeScript definitions (`v2.1`) and Companion docs. |
| `POST` | `/api/v1/command` | Execute a single `ScriptCommand` JSON body (`{ "cmd": "..." }`); returns `{ "ok": true }`. |
| `POST` | `/api/v1/commands` | Batch-execute up to 16 `ScriptCommand` objects (`[{ "id"?: "...", "cmd": "..." }]`); rate-limited per command; returns `{ "ok": true, "results": [{ "id"?: "...", "ok": boolean, "error"?: string }] }` (`400` if >16 commands). |
| `GET` | `/api/v1/ws` | WebSocket stream sending `{ "type": "hello", "state": ... }` and `{ "type": "event", "payload": ScriptEvent }`. By default forwards all events except `audio_levels`. Send `{ "type": "subscribe", "events": ["track_changed", "audio_levels"] }` (or `["*"]`) to customize filters (replies `{ "type": "subscribed", "events": [...] }`). Incoming `ScriptCommand` frames accept an optional `"id"` (max 64 chars) echoed in `ack` / `error` replies. |

## Examples

### curl
```bash
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/state

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/now-playing

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/metadata/current

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  "http://127.0.0.1:38471/api/v1/resolve?url=https%3A%2F%2Fsoundcloud.com%2Fartist%2Ftrack"

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  "http://127.0.0.1:38471/api/v1/now-playing.txt?fmt=%7Bartist%7D%20-%20%7Btitle%7D"

curl -sS -X POST \
  -H "Authorization: Bearer YOUR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '[{"id":"1","cmd":"set_eq_enabled","enabled":true},{"id":"2","cmd":"set_eq_preset","name":"Late Night"}]' \
  http://127.0.0.1:38471/api/v1/commands
```

### JavaScript WebSocket
```js
const ws = new WebSocket("ws://127.0.0.1:38471/api/v1/ws?token=YOUR_TOKEN");
ws.onopen = () => {
  ws.send(JSON.stringify({ type: "subscribe", events: ["track_changed", "dj_spoke", "audio_levels"] }));
  ws.send(JSON.stringify({ id: "req-1", cmd: "next" }));
};
ws.onmessage = (evt) => {
  const msg = JSON.parse(evt.data);
  if (msg.type === "hello") console.log("state", msg.state);
  if (msg.type === "event") console.log(msg.payload.event, msg.payload.data);
  if (msg.type === "ack") console.log("ack", msg.id, msg.ok);
};
```
"#;

pub const EXAMPLE_SCRIPTS: &[(&str, &str)] = &[
    (
        "night-mode-eq.js",
        r#"// @name Night Mode EQ
// @version 1.0.0
// @author True Shuffle
// @description Automatically switches to the Late Night EQ preset after your chosen hour.
// @permissions audio:write, playback:read, ui:actions

sc.ui.registerSetting("enabled", "Enable Night Mode EQ", { type: "toggle" }, true);
sc.ui.registerSetting(
  "start_hour",
  "Start Hour (24h)",
  { type: "slider", min: 18, max: 23, step: 1 },
  22,
);

let nightModeApplied = false;

function checkNightMode() {
  const enabled = sc.ui.getSetting("enabled") !== false;
  if (!enabled) {
    nightModeApplied = false;
    sc.ui.setStatusBadge(null);
    return;
  }

  const rawHour = Number(sc.ui.getSetting("start_hour"));
  const startHour = Number.isFinite(rawHour) ? rawHour : 22;
  const hour = new Date().getHours();
  const isNight = hour >= startHour || hour < 6;

  if (isNight && !nightModeApplied) {
    sc.audio.setEqEnabled(true);
    sc.audio.setEqPreset("Late Night");
    sc.ui.setStatusBadge("Night EQ");
    sc.ui.toast("Night Mode EQ enabled (Late Night preset)");
    nightModeApplied = true;
  } else if (!isNight && nightModeApplied) {
    sc.audio.setEqPreset("Flat");
    sc.ui.setStatusBadge(null);
    nightModeApplied = false;
  }
}

sc.on("setting_changed", (data) => {
  if (data.key === "enabled" || data.key === "start_hour") {
    nightModeApplied = false;
    checkNightMode();
  }
});

checkNightMode();
setInterval(checkNightMode, 60000);
"#,
    ),
    (
        "auto-skip-short-tracks.js",
        r#"// @name Auto-Skip Short Tracks
// @version 1.0.0
// @author True Shuffle
// @description Skips tracks shorter than a configurable duration in seconds.
// @permissions playback:control, playback:read, ui:actions

sc.ui.registerSetting("enabled", "Enable Auto-Skip", { type: "toggle" }, true);
sc.ui.registerSetting(
  "min_seconds",
  "Minimum Track Length (s)",
  { type: "slider", min: 5, max: 90, step: 5 },
  30,
);

let lastSkippedId = null;

sc.on("track_changed", (data) => {
  if (sc.ui.getSetting("enabled") === false) return;
  const track = data && data.track;
  if (!track || track.id === lastSkippedId) return;

  const rawMin = Number(sc.ui.getSetting("min_seconds"));
  const minSeconds = Number.isFinite(rawMin) ? rawMin : 30;
  if (track.duration_ms > 0 && track.duration_ms < minSeconds * 1000) {
    lastSkippedId = track.id;
    const secs = Math.round(track.duration_ms / 1000);
    sc.ui.toast("Skipping short track (" + secs + "s): " + track.title);
    sc.playback.next();
  }
});
"#,
    ),
    (
        "custom-dj-announcer.js",
        r#"// @name Custom DJ Announcer
// @version 1.0.0
// @author True Shuffle
// @description Adds a sidebar button that asks the DJ voice to announce the current track.
// @permissions dj:speak, playback:read, ui:actions

sc.ui.registerAction("announce_track", "Announce Current Track", "sidebar");

sc.on("action_triggered", (data) => {
  if (!data || data.action_id !== "announce_track") return;
  const track = sc.playback.getCurrentTrack();
  if (!track) {
    sc.ui.toast("Nothing is playing right now.");
    return;
  }
  const line = "You're listening to " + track.title + " by " + track.artist + ".";
  sc.dj.speak(line);
});
"#,
    ),
    (
        "smart-scrobble-and-copy.js",
        r#"// @name Smart Scrobble & Copy
// @version 2.0.0
// @author True Shuffle
// @description Logs completed listens on track_ended and copies the current track with Ctrl+Shift+C.
// @permissions playback:read, ui:actions, ui:clipboard

sc.ui.registerSetting(
  "min_listen_secs",
  "Minimum Listen Time (s)",
  { type: "slider", min: 10, max: 120, step: 5 },
  30,
);
sc.ui.registerAction("copy_now_playing", "Copy Now Playing", "sidebar");
sc.ui.registerHotkey("Ctrl+Shift+C", "copy_now_playing");

function copyCurrentTrack() {
  const track = sc.playback.getCurrentTrack();
  if (!track) {
    sc.ui.toast("Nothing is playing right now.");
    return;
  }
  const urlSuffix = track.permalink_url ? " (" + track.permalink_url + ")" : "";
  const text = track.artist + " - " + track.title + urlSuffix;
  sc.ui.copyText(text);
  sc.ui.toast("Copied: " + track.artist + " - " + track.title);
}

sc.on("action_triggered", (data) => {
  if (data && data.action_id === "copy_now_playing") {
    copyCurrentTrack();
  }
});

sc.on("track_ended", (data) => {
  if (!data || !data.track) return;
  const rawMin = Number(sc.ui.getSetting("min_listen_secs"));
  const minSecs = Number.isFinite(rawMin) ? rawMin : 30;
  if (data.completed && !data.skipped && data.listened_secs >= minSecs) {
    sc.log(
      "Scrobble-ready (" +
        Math.round(data.listened_secs) +
        "s): " +
        data.track.artist +
        " - " +
        data.track.title,
    );
  }
});
"#,
    ),
    (
        "live-lyrics-and-info.js",
        r#"// @name Live Lyrics & Clean Info
// @version 1.0.0
// @author True Shuffle
// @description Fetches clean album metadata and synced lyrics from iTunes and LRCLIB and shows the active line in the sidebar badge.
// @permissions playback:read, library:read, net:fetch, ui:actions

sc.ui.registerSetting("show_badge", "Show synced lyric line in sidebar", { type: "toggle" }, true);
sc.ui.registerAction("refresh_metadata", "Fetch Track Info & Lyrics", "sidebar");

let currentLines = [];
let currentTrackId = null;

function loadMetadataForCurrent() {
  const track = sc.playback.getCurrentTrack();
  if (!track) {
    currentLines = [];
    currentTrackId = null;
    sc.ui.setStatusBadge(null);
    return;
  }
  currentTrackId = track.id;
  currentLines = [];
  sc.library.fetchMetadata(
    {
      trackId: track.id,
      artist: track.clean_artist || track.artist,
      title: track.clean_title || track.title,
      durationSecs: track.duration_ms > 0 ? track.duration_ms / 1000 : undefined,
      lyrics: true,
    },
    (res) => {
      if (!res || !res.enrichment || track.id !== currentTrackId) return;
      const e = res.enrichment;
      currentLines = Array.isArray(e.synced_lyrics) ? e.synced_lyrics : [];
      const summary = [
        e.matched_artist || e.query_artist,
        e.matched_title || e.query_title,
        e.album ? "(" + e.album + (e.release_year ? ", " + e.release_year : "") + ")" : null,
      ]
        .filter(Boolean)
        .join(" - ");
      if (summary) sc.ui.toast(summary);
      if (currentLines.length === 0) {
        sc.ui.setStatusBadge(e.instrumental ? "Instrumental" : null);
      }
    },
  );
}

sc.on("track_changed", () => loadMetadataForCurrent());

sc.on("track_progress", (data) => {
  if (sc.ui.getSetting("show_badge") === false || currentLines.length === 0) {
    return;
  }
  const pos = data.position_secs || 0;
  let active = null;
  for (let i = 0; i < currentLines.length; i++) {
    if (currentLines[i].time_secs <= pos) active = currentLines[i].text;
    else break;
  }
  sc.ui.setStatusBadge(active ? active.slice(0, 48) : null);
});

sc.on("action_triggered", (data) => {
  if (data && data.action_id === "refresh_metadata") loadMetadataForCurrent();
});

loadMetadataForCurrent();
"#,
    ),
];

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::protocol::{ScriptPermission, parse_manifest};

    #[test]
    fn spec_constants_are_populated_and_consistent() {
        assert!(SCRIPT_API_DTS.contains("playback:read"));
        assert!(SCRIPT_API_DTS.contains("ui:clipboard"));
        assert!(SCRIPT_API_DTS.contains("net:fetch"));
        assert!(SCRIPT_API_DTS.contains("apiVersion"));
        assert!(SCRIPT_API_DTS.contains("registerHotkey"));
        assert!(SCRIPT_API_DTS.contains("track_ended"));
        assert!(SCRIPT_API_DTS.contains("setInterval"));
        assert!(AI_VIBECODE_PROMPT.contains(SCRIPT_API_DTS));
        assert!(COMPANION_API_DOC.contains("/api/v1/ws"));
        assert!(COMPANION_API_DOC.contains("/api/v1/artwork/current"));
        assert!(COMPANION_API_DOC.contains("/api/v1/now-playing.txt"));
        assert!(COMPANION_API_DOC.contains("/api/v1/commands"));
        assert!(COMPANION_API_DOC.contains("/api/v1/now-playing"));
        assert!(COMPANION_API_DOC.contains("/api/v1/tracks/<id>"));
        assert!(COMPANION_API_DOC.contains("/api/v1/resolve"));
        assert!(COMPANION_API_DOC.contains("/api/v1/metadata/current"));
        assert!(COMPANION_API_DOC.contains("/api/v1/metadata"));
        assert!(COMPANION_API_DOC.contains("Authorization: Bearer"));
        assert_eq!(EXAMPLE_SCRIPTS.len(), 5);
    }

    #[test]
    fn example_scripts_parse_clean_manifests() {
        for (file_name, source) in EXAMPLE_SCRIPTS {
            let id = file_name.strip_suffix(".js").unwrap_or(file_name);
            let manifest = parse_manifest(id, source, PathBuf::from(file_name));
            assert_eq!(manifest.id, id);
            assert!(!manifest.name.is_empty());
            assert!(!manifest.version.is_empty());
            assert!(!manifest.description.is_empty());
            assert!(manifest.permissions.contains(&ScriptPermission::PlaybackRead));
            assert!(manifest.permissions.contains(&ScriptPermission::UiActions));
            assert_eq!(manifest.permissions_fingerprint.len(), 64);
        }
    }
}

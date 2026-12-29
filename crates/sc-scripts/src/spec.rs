macro_rules! script_api_dts {
    () => {
        r#"// SoundCloud True Shuffle Desktop Player — Script API TypeScript Definitions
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
"#
    };
}

pub const SCRIPT_API_DTS: &str = script_api_dts!();

pub const AI_VIBECODE_PROMPT: &str = concat!(
    r#"You are writing a single JavaScript plugin file for the SoundCloud True Shuffle Desktop Player.

Rules:
1. Output ONLY valid, self-contained ES2022 JavaScript — no TypeScript syntax, no imports/exports, no Node.js APIs (`require`, `fs`, `process`, `Buffer`), and no browser DOM APIs (`window`, `document`, `localStorage`, global `fetch`).
2. Start the file with a metadata comment header using `// @tag value`:
   - `// @name ...`
   - `// @version 1.0.0`
   - `// @author ...`
   - `// @description ...`
   - `// @permissions ...` (comma-separated minimal set of required permission keys)
   - `// @connect ...` (ONLY if using `net:fetch`; exact lowercase HTTPS hostnames only — never `*`, wildcards, schemes, paths, IPs, or `localhost`)
3. Use `sc.*` APIs strictly within the declared permissions. Keep handlers fast and non-blocking.
4. For persistent user preferences, prefer `sc.ui.registerSetting(...)` + `sc.ui.getSetting(...)` and listen to `"setting_changed"`.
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
| `GET` | `/api/v1/state` | Current `ScriptStateSnapshot` JSON. |
| `GET` | `/api/v1/queue` | Current `queue`, `current_index`, `history`, and `shuffle_enabled`. |
| `GET` | `/api/v1/library` | Likes, playlists, and feed. |
| `GET` | `/api/v1/stats` | Listening summary stats (`ScriptStatsInfo`). |
| `GET` | `/api/v1/spec` | Script API TypeScript definitions and Companion docs. |
| `POST` | `/api/v1/command` | Execute a `ScriptCommand` JSON body (`{ "cmd": "..." }`); returns `{ "ok": true }`. |
| `GET` | `/api/v1/ws` | WebSocket stream sending `{ "type": "hello", "state": ... }`, `{ "type": "event", "payload": ScriptEvent }`, and accepting `ScriptCommand` JSON frames (`ack` / `error` replies). |

## Examples

### curl
```bash
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/state

curl -sS -X POST \
  -H "Authorization: Bearer YOUR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"cmd":"set_eq_preset","name":"Late Night"}' \
  http://127.0.0.1:38471/api/v1/command
```

### JavaScript WebSocket
```js
const ws = new WebSocket("ws://127.0.0.1:38471/api/v1/ws?token=YOUR_TOKEN");
ws.onmessage = (evt) => {
  const msg = JSON.parse(evt.data);
  if (msg.type === "hello") console.log("state", msg.state);
  if (msg.type === "event") console.log(msg.payload.event, msg.payload.data);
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
];

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::protocol::{ScriptPermission, parse_manifest};

    #[test]
    fn spec_constants_are_populated_and_consistent() {
        assert!(SCRIPT_API_DTS.contains("playback:read"));
        assert!(SCRIPT_API_DTS.contains("net:fetch"));
        assert!(SCRIPT_API_DTS.contains("setInterval"));
        assert!(AI_VIBECODE_PROMPT.contains(SCRIPT_API_DTS));
        assert!(COMPANION_API_DOC.contains("/api/v1/ws"));
        assert!(COMPANION_API_DOC.contains("Authorization: Bearer"));
        assert_eq!(EXAMPLE_SCRIPTS.len(), 3);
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

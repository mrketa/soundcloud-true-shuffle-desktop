# Localhost Companion API

Control SoundCloud True Shuffle Desktop and receive real-time events from **OBS Studio**, **Stream Deck**, **Twitch bots**, **Python**, **PowerShell**, or any local tool.

- **Default bind address:** `http://127.0.0.1:38471`
- **WebSocket endpoint:** `ws://127.0.0.1:38471/api/v1/ws`
- **Default state:** Disabled (enable in **Settings → Scripts & API → Localhost Companion API**)

## Authentication & Security Headers

Every HTTP endpoint — including `/api/v1/health`, `/api/v1/artwork/current`, and `/api/v1/now-playing.txt` — requires the 256-bit Bearer token shown (masked) in Settings:

```http
Authorization: Bearer YOUR_TOKEN
```

- **WebSocket only:** `/api/v1/ws` also accepts `?token=YOUR_TOKEN` for browser/OBS clients that cannot set custom headers. Normal HTTP routes do **not** accept `?token=`.
- **Host header:** Must match `127.0.0.1:<port>` or `localhost:<port>`.
- **Origin header:** If present, only `null`, `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]` are allowed.
- **Response headers:** All HTTP responses set `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`. Unsupported HTTP methods on known paths return `405 Method Not Allowed`.
- **Limits:** **32** concurrent connections, **5 s** read/write/search timeout, **256 KB** HTTP body, **64 KB** WS frame/message size, **60 commands / sec** rate limit (shared across `/api/v1/command`, `/api/v1/commands` per command, `/api/v1/search`, and WebSocket commands), max **16** commands per `/api/v1/commands` batch.

## HTTP Endpoints

| Method | Path | Response |
| --- | --- | --- |
| `GET` | `/api/v1/health` | `{ "ok": true, "version": "1" }` |
| `GET` | `/api/v1/state` | Full zero-secret `ScriptStateSnapshot` JSON (including v2.0 fields) |
| `GET` | `/api/v1/queue` | `{ "queue": [...], "current_index": ..., "history": [...], "shuffle_enabled": ... }` |
| `GET` | `/api/v1/library` | `{ "likes": [...], "playlists": [...], "feed": [...] }` |
| `GET` | `/api/v1/stats` | `{ "total_plays": ..., "total_played_ms": ..., "unique_tracks": ... }` |
| `GET` | `/api/v1/waveform` | `{ "track_id": number \| null, "samples": number[] }` |
| `GET` | `/api/v1/levels` | Live post-EQ `ScriptAudioLevels` (`peak_left`, `peak_right`, `rms_left`, `rms_right`, `integrated_lufs`, `auto_level_gain_db`) |
| `GET` | `/api/v1/artwork/current` | Raw cover art image bytes (`image/jpeg`, `image/png`, or `image/webp`); `404` JSON if no cover is cached |
| `GET` | `/api/v1/now-playing.txt` | `text/plain; charset=utf-8` now-playing string (supports optional `?fmt=...`) |
| `GET` | `/api/v1/search?q=<q>&limit=<n>` | Live SoundCloud search: `{ "query": "...", "tracks": [ScriptTrackInfo, ...] }` |
| `GET` | `/api/v1/diagnostics` | Redacted numeric engine health (`CompanionDiagnosticsSnapshot`) |
| `GET` | `/api/v1/spec` | `{ "dts": "...", "companion_api_doc": "..." }` (Script API v2.0 spec) |
| `POST` | `/api/v1/command` | Body: single `ScriptCommand` JSON (`{ "cmd": "..." }`). Returns `{ "ok": true }`. |
| `POST` | `/api/v1/commands` | Body: JSON array of up to **16** commands (`[{ "id"?: "...", "cmd": "..." }]`). Returns `{ "ok": true, "results": [...] }`. |
| `GET` | `/api/v1/ws` | WebSocket upgrade (real-time events, subscriptions, and commands). |

### Endpoint Details (v2.0)

#### `GET /api/v1/artwork/current`
Returns the cached cover art bytes for the currently playing track with `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`. Only `image/jpeg`, `image/png`, and `image/webp` content types are served; returns `404 Not Found` JSON if no cover art is cached or if the cached entry is empty/unsupported. Because HTTP routes require `Authorization: Bearer`, browser overlays should `fetch()` it with the Bearer header and create a `URL.createObjectURL(blob)`.

#### `GET /api/v1/now-playing.txt`
Returns `text/plain; charset=utf-8` formatted for OBS Text sources, chatbots, and status scripts.
- **Default format:** `"{artist} — {title}"` (returns an empty body `""` when idle with no custom `fmt`).
- **Custom template:** Pass URL-encoded `?fmt=...` (max **160** characters; duplicate or oversized `fmt` returns `400`).
- **Placeholders** (single-pass substitution):
  - `{artist}` — Current track artist
  - `{title}` — Current track title
  - `{genre}` — Current track genre (empty if none)
  - `{status}` — `"playing"`, `"paused"`, or `"idle"`
- **Hardening:** CR (`\r`), LF (`\n`), and NUL (`\0`) characters are stripped from both the template and track metadata to prevent header/log/file injection.

#### `GET /api/v1/search?q=<query>&limit=<n>`
Executes a live SoundCloud search through the desktop host.
- `q` (required): `1..=200` characters, trimmed, no control characters (`400` otherwise).
- `limit` (optional): Clamped to `1..=25` (default `10`).
- Consumes **1** rate-limit token (`429` if exceeded) and enforces a **5 s** timeout.
- Responses: `200` `{ "query": "...", "tracks": [...] }`, `502` on upstream failure (redacted), `503` if search bridge is unavailable, `504` on timeout.

#### `GET /api/v1/diagnostics`
Returns strictly redacted numeric audio/runtime telemetry (`CompanionDiagnosticsSnapshot`; `active_backend` is `"native"` or `"drm_webview"`):
```json
{
  "app_version": "0.2.0",
  "active_backend": "native",
  "sample_rate": 48000,
  "underruns": 0,
  "stream_errors": 0,
  "crossfades_completed": 12,
  "warn_count": 0,
  "error_count": 0
}
```

#### `POST /api/v1/commands`
Executes a batch of up to **16** (`MAX_BATCH_COMMANDS`) `ScriptCommand` objects in order.
- Body must be a JSON array; non-array payloads or batches with `> 16` items are rejected with `400 Bad Request`.
- Rate limiting is atomic across the entire batch (`allow_n(items.len())` against the 60/sec window; returns `429` without executing if the batch would exceed the limit).
- Each item may include an optional `"id"` string (`1..=64` chars, no control chars), which is echoed back in its result entry:
  ```json
  [
    { "id": "eq-on", "cmd": "set_eq_enabled", "enabled": true },
    { "id": "eq-preset", "cmd": "set_eq_preset", "name": "Late Night" }
  ]
  ```
- Response (`200 OK`):
  ```json
  {
    "ok": true,
    "results": [
      { "id": "eq-on", "ok": true },
      { "id": "eq-preset", "ok": true }
    ]
  }
  ```
  Failed items return `{ "id"?: "...", "ok": false, "error": "..." }` without aborting valid commands in the batch.

---

## WebSocket Protocol

1. **On connect**, the server immediately sends:
   ```json
   { "type": "hello", "state": { "...": "ScriptStateSnapshot" } }
   ```
2. **Default event filter:** To keep existing integrations lightweight, the server forwards all `ScriptEvent` broadcasts **except `audio_levels`** until you explicitly subscribe.
3. **Customizing subscriptions:** Send a `subscribe` control frame (up to 64 event names; optional `"id"` echoed in the reply):
   ```json
   { "type": "subscribe", "id": "sub-1", "events": ["track_changed", "dj_spoke", "audio_levels"] }
   ```
   - Pass `"events": ["*"]` to receive **all** events including `audio_levels`.
   - Pass `"events": []` to mute all event pushes (command-only connection).
   - Server replies:
     ```json
     { "type": "subscribed", "id": "sub-1", "events": ["track_changed", "dj_spoke", "audio_levels"] }
     ```
4. **On every matching player event**, the server broadcasts:
   ```json
   {
     "type": "event",
     "payload": {
       "event": "track_changed",
       "data": { "track": { "id": 123, "title": "...", "artist": "..." } }
     }
   }
   ```
   Supported event names: `track_changed`, `track_ended`, `playback_state_changed`, `track_progress`, `queue_changed`, `volume_changed`, `audio_settings_changed`, `audio_levels`, `dj_spoke`, `search_results`, `theme_changed`, `action_triggered`, `hotkey_triggered`, `setting_changed`.
5. **To execute a command**, send any `ScriptCommand` JSON text frame (with an optional `"id"` of `1..=64` chars):
   ```json
   { "id": "req-1", "cmd": "next" }
   ```
   The server replies with:
   ```json
   { "type": "ack", "id": "req-1", "ok": true }
   ```
   or on invalid JSON / rate limit:
   ```json
   { "type": "error", "id": "req-1", "error": "rate limit exceeded", "message": "rate limit exceeded" }
   ```
   *(Frames without `"id"` omit `"id"` from the reply and preserve `"message"` for full v1 compatibility.)*

---

## Complete `ScriptCommand` JSON Reference (All 54 Commands)

### Transport & Playback (16)
| Command | JSON Payload |
| --- | --- |
| Play | `{ "cmd": "play" }` |
| Pause | `{ "cmd": "pause" }` |
| Toggle Play/Pause | `{ "cmd": "toggle_play_pause" }` |
| Next | `{ "cmd": "next" }` |
| Previous | `{ "cmd": "prev" }` |
| Seek | `{ "cmd": "seek", "position_secs": 42.5 }` |
| Set Volume | `{ "cmd": "set_volume", "volume": 0.65 }` |
| Set Muted | `{ "cmd": "set_muted", "muted": true }` |
| Set Shuffle | `{ "cmd": "set_shuffle", "enabled": true }` |
| Reshuffle | `{ "cmd": "reshuffle" }` |
| Play Track | `{ "cmd": "play_track", "track_id": 123456 }` |
| Play Playlist | `{ "cmd": "play_playlist", "playlist_id": 789, "shuffle": true }` |
| Play Likes | `{ "cmd": "play_likes", "shuffle": true }` |
| Play Feed | `{ "cmd": "play_feed", "shuffle": false }` |
| Search & Play | `{ "cmd": "search_and_play", "query": "synthwave" }` |
| Play URL | `{ "cmd": "play_url", "url": "https://soundcloud.com/..." }` |

### Queue (9)
| Command | JSON Payload |
| --- | --- |
| Play Next | `{ "cmd": "queue_play_next", "track_id": 123456 }` |
| Append Tracks | `{ "cmd": "queue_append", "track_ids": [123456, 789012] }` |
| Merge Playlist | `{ "cmd": "queue_merge_playlist", "playlist_id": 789 }` |
| Jump to Index | `{ "cmd": "queue_jump_to", "index": 4 }` |
| Move Slot | `{ "cmd": "queue_move", "from": 5, "to": 1 }` |
| Remove Slot | `{ "cmd": "queue_remove", "index": 3 }` |
| Clear Queue | `{ "cmd": "queue_clear" }` |
| Set Order | `{ "cmd": "queue_set_order", "track_ids": [1, 2, 3] }` |
| Optimize for DJ | `{ "cmd": "queue_optimize_for_dj" }` |

### Library (2)
| Command | JSON Payload |
| --- | --- |
| Search Library / SoundCloud | `{ "cmd": "library_search", "request_id": "req-1", "query": "synthwave", "limit": 10 }` *(`limit` optional)* |
| Load Playlist Tracks | `{ "cmd": "library_load_playlist", "playlist_id": 789 }` |

### Audio Studio (9)
| Command | JSON Payload |
| --- | --- |
| Set EQ Enabled | `{ "cmd": "set_eq_enabled", "enabled": true }` |
| Set EQ Bands | `{ "cmd": "set_eq_bands", "bands_db": [3.0, 1.5, 0.0, 0.5, 1.0] }` |
| Set EQ Preset | `{ "cmd": "set_eq_preset", "name": "Late Night" }` |
| Save Custom EQ Preset | `{ "cmd": "save_eq_preset", "name": "Club", "bands_db": [3.5, 1.5, 0.0, 1.0, 2.0] }` |
| Set Crossfade | `{ "cmd": "set_crossfade", "enabled": true, "duration_secs": 4.0 }` |
| Set Crossfade (Advanced) | `{ "cmd": "set_crossfade_advanced", "enabled": true, "duration_secs": 6.0, "curve": "Smooth", "split_enabled": true, "fade_in_secs": 4.0, "fade_out_secs": 6.0 }` *(all fields optional)* |
| Set Auto-Level | `{ "cmd": "set_auto_level", "enabled": true }` |
| Set Sleep Timer | `{ "cmd": "set_sleep_timer", "minutes": 30 }` *(or `null`)* |
| Select Output Device | `{ "cmd": "select_output_device", "name": "Headphones" }` *(or `null`)* |

### True DJ & Voice (7)
| Command | JSON Payload |
| --- | --- |
| Set DJ Enabled | `{ "cmd": "set_dj_enabled", "enabled": true }` |
| Set DJ Archetype | `{ "cmd": "set_dj_archetype", "archetype": "Deep Flow" }` |
| Speak | `{ "cmd": "dj_speak", "text": "Coming up next!", "voice": "af_heart" }` *(`voice` optional)* |
| Expand Queue | `{ "cmd": "dj_expand_queue" }` |
| Set Voice Enabled | `{ "cmd": "set_dj_voice_enabled", "enabled": true }` |
| Set Talk Frequency | `{ "cmd": "set_dj_talk_frequency", "frequency": "Relaxed" }` *(`"Every set"`, `"Relaxed"`, `"Minimal"`)* |
| Set Voice Volume | `{ "cmd": "set_dj_voice_volume", "volume": 0.9 }` *(host clamps effective volume to `0.20..1.40`)* |

### Theme & UI (11)
| Command | JSON Payload |
| --- | --- |
| Set Theme | `{ "cmd": "set_theme", "theme": "Catppuccin Mocha" }` |
| Set Custom Palette | `{ "cmd": "set_custom_palette", "bg_base": "#090909", "accent": "#ff5500" }` |
| Reset Palette | `{ "cmd": "reset_palette" }` |
| Show Toast | `{ "cmd": "show_toast", "message": "Hello from OBS!" }` |
| Set Status Badge | `{ "cmd": "set_status_badge", "text": "LIVE" }` *(or `null`)* |
| Copy to Clipboard | `{ "cmd": "copy_to_clipboard", "text": "Artist — Title" }` *(write-only, max 16 KB)* |
| Navigate View | `{ "cmd": "navigate", "target": "studio" }` *(`"likes"`, `"feed"`, `"studio"`, `"stats"`, `"settings"`, `"search"`, `"playlist:<id>"`)* |
| Toggle Mini-Player | `{ "cmd": "toggle_mini_player" }` |
| Set Mini-Player | `{ "cmd": "set_mini_player", "open": true }` |
| Toggle Queue Panel | `{ "cmd": "toggle_queue_panel" }` |
| Set Queue Panel | `{ "cmd": "set_queue_panel", "open": false }` |

# JavaScript Script API (v2.1)

Complete reference for sandboxed ES2022 plugin scripts (`*.js`) executed by the `boa_engine` runtime.

- Download raw TypeScript definitions: [`/sc-api.d.ts`](/sc-api.d.ts)
- Single-file AI context: [`/llms-full.txt`](/llms-full.txt)

## Metadata Header

Declare metadata and permissions in leading `// @tag` comments (within the first 80 lines):

```js
// @name My Script
// @version 2.0.0
// @author Your Name
// @description Short description of what this script does.
// @permissions playback:read, playback:control, ui:actions
// @connect api.example.com
```

| Tag | Required | Notes |
| --- | --- | --- |
| `@name` | Recommended | Display name in **Settings → Scripts & API**. |
| `@version` | Recommended | Semantic version string (e.g. `2.0.0`). |
| `@author` | Optional | Author handle. |
| `@description` | Optional | Shown under the script name in Settings. |
| `@permissions` | Yes (for privileged APIs) | Comma-separated [permission keys](/guide/security#permission-keys) (12 keys). |
| `@connect` | Only with `net:fetch` | Comma-separated exact lowercase HTTPS hostnames (never `*`, schemes, paths, IPs, or `localhost`). |

---

## Runtime Constants, Logging & Events

### Read-Only Metadata Constants
- `sc.apiVersion: string` — Script API version (`"2.1"`).
- `sc.appVersion: string` — Desktop player version (e.g. `"0.2.0"`).
- `sc.scriptId: string` — Sanitized script ID derived from the filename.

### Logging
- `sc.log(...args)` — Appends a `[LOG]` line to the script's bounded 50-line log ring buffer (512 chars max per line, viewable under **Settings → Scripts & API**).
- `sc.warn(...args)` — Appends a `[WARN]` line to the script's log ring buffer.
- `sc.error(...args)` — Appends an `[ERROR]` line to the script's log ring buffer.

### Event Subscriptions
- `sc.on(event, handler)` — Subscribes to a player event (up to **64** listeners per event per script).
- `sc.off(event, handler)` — Unsubscribes a previously registered handler matching the exact function reference.
- `sc.once(event, handler)` — Subscribes for a single firing (automatically removed before the callback executes).

| Event Name | Permission | Payload Type |
| --- | --- | --- |
| `track_changed` | `playback:read` | `{ track: ScriptTrackInfo \| null }` |
| `track_ended` | `playback:read` | `{ track: ScriptTrackInfo; completed: boolean; skipped: boolean; listened_secs: number }` |
| `playback_state_changed` | `playback:read` | `{ playing: boolean }` |
| `track_progress` | `playback:read` | `{ position_secs: number; duration_secs: number }` |
| `queue_changed` | `queue:read` | `{ len: number; current_index: number \| null }` |
| `volume_changed` | `playback:read` | `{ volume: number; muted: boolean }` |
| `audio_settings_changed` | `playback:read` | `{ eq: ScriptEqInfo; crossfade: ScriptCrossfadeInfo; auto_level_enabled: boolean }` |
| `audio_levels` | `playback:read` | `{ levels: ScriptAudioLevels }` *(throttled ~5 Hz while playing)* |
| `dj_spoke` | `playback:read` | `{ text: string; voice: string; track_id: number \| null }` |
| `search_results` | `library:read` | `{ request_id: string; query: string; tracks: ScriptTrackInfo[]; error: string \| null }` |
| `track_info` | `library:read` | `{ request_id: string; track: ScriptTrackInfo \| null; error: string \| null }` |
| `url_resolved` | `library:read` | `{ request_id: string; url: string; resource_type: string \| null; title: string \| null; tracks: ScriptTrackInfo[]; error: string \| null }` |
| `track_enrichment` | `library:read` + `net:fetch` | `{ request_id: string; enrichment: ScriptTrackEnrichment \| null; error: string \| null }` |
| `theme_changed` | `playback:read` | `{ theme: string }` |
| `action_triggered` | `ui:actions` | `{ script_id: string; action_id: string; track_id: number \| null }` *(scoped to owning script)* |
| `hotkey_triggered` | `ui:actions` | `{ script_id: string; action_id: string; shortcut: string }` *(scoped to owning script)* |
| `setting_changed` | `ui:actions` | `{ script_id: string; key: string; value: ScriptSettingValue }` *(scoped to owning script)* |

---

## `sc.playback`

**Read methods** (require `playback:read`):
- `getState(): ScriptStateSnapshot` — Returns a permission-filtered state snapshot. *(Redacts `queue`/`current_index`/`history` without `queue:read`; redacts `likes`/`playlists`/`feed`/`stats`/`top_tracks`/`playlist_tracks` without `library:read`; `waveform` and `audio_levels` require `playback:read`.)*
- `getCurrentTrack(): ScriptTrackInfo | null` — Includes v2.0/v2.1 metadata fields: `clean_title`, `clean_artist`, `description` (redacted, capped at 4,000 chars), `reposts_count`, `comment_count`, `label_name`, `release_date`, `artist_id`, `artist_url`, `artist_avatar_url`, `tags: string[]` (up to 32 parsed SoundCloud tags), `created_at: string | null`, and `waveform_url: string | null` alongside `id`, `title`, `artist`, `duration_ms`, `permalink_url`, `artwork_url`, `genre`, `bpm`, `playback_count`, `likes_count`, and `is_drm_only`.
- `getWaveform(): number[]` — Returns normalized waveform peak samples for the active track (capped at 256 samples).
- `isPlaying(): boolean`
- `getPosition(): number` (seconds)
- `getDuration(): number` (seconds)
- `getVolume(): number` (`0.0` – `1.0`)
- `isMuted(): boolean`
- `isShuffleEnabled(): boolean`

**Control methods** (require `playback:control`):
- `play(): void`
- `pause(): void`
- `togglePlayPause(): void`
- `next(): void`
- `prev(): void`
- `seek(positionSecs: number): void`
- `setVolume(volume: number): void` (`0.0` – `1.0`)
- `setMuted(muted: boolean): void`
- `setShuffle(enabled: boolean): void`
- `reshuffle(): void`
- `playTrack(trackId: number): void`
- `playPlaylist(playlistId: number, shuffle?: boolean): void`
- `playLikes(shuffle?: boolean): void`
- `playFeed(shuffle?: boolean): void`
- `searchAndPlay(query: string): void`
- `playUrl(url: string): void` *(valid SoundCloud `https://` URLs only)*

---

## `sc.queue`

**Read methods** (require `queue:read`):
- `get(): ScriptTrackInfo[]`
- `getCurrentIndex(): number | null`
- `getHistory(): ScriptTrackInfo[]`

**Write methods** (require `queue:write`):
- `playNext(trackId: number): void`
- `append(trackId: number): void` — Appends a single known track ID to the end of the queue without disturbing the current track.
- `addTracks(trackIds: number[]): void` — Appends up to **500** track IDs to the end of the queue (deduplicated, sparse-array safe).
- `mergePlaylist(playlistId: number): void` — Merges all tracks from a playlist into the active queue (triggers a load if the playlist is not yet cached).
- `jumpTo(index: number): void` — Jumps to and plays the track at the given 0-based queue index.
- `move(from: number, to: number): void`
- `remove(index: number): void`
- `clear(): void`
- `setOrder(trackIds: number[]): void` *(max 10,000 IDs; partial lists preserve remaining tracks)*
- `optimizeForDj(): void`

---

## `sc.audio`

**Read methods** (require `playback:read`):
- `getEq(): ScriptEqInfo` — `{ enabled, bands_db: [number; 5], active_preset }`
- `getEqPresets(): ScriptEqPresetInfo[]` — Lists all built-in and saved custom EQ presets (`{ name, bands_db, builtin }`).
- `getLevels(): ScriptAudioLevels` — Live post-EQ stereo metering (`{ peak_left, peak_right, rms_left, rms_right, integrated_lufs, auto_level_gain_db }`).
- `getCrossfade(): ScriptCrossfadeInfo` — `{ enabled, duration_secs, curve, fade_in_secs, fade_out_secs, split_enabled }`
- `isAutoLevelEnabled(): boolean`
- `getOutputDevices(): string[]`
- `getActiveOutputDevice(): string | null`
- `getSleepTimerMinutesLeft(): number | null`

**Write methods** (require `audio:write`):
- `setEqEnabled(enabled: boolean): void`
- `setEqBands(bandsDb: [number, number, number, number, number]): void` *(80 Hz, 250 Hz, 1 kHz, 4 kHz, 12 kHz; clamped to `-12..+12 dB`)*
- `setEqPreset(name: string): void` *(matches built-in or custom preset names case-insensitively, e.g. `"Flat"`, `"Bass Boost"`, `"Vocal"`, `"Late Night"`, `"Electronic"`, `"Acoustic"`)*
- `saveEqPreset(name: string, bandsDb: [number, number, number, number, number]): void` *(saves or updates a custom 5-band preset; name non-empty, host truncates to max 48 chars with control characters stripped and rejects overwriting built-in preset names; bands clamped `-12..+12 dB`)*
- `setCrossfade(enabled: boolean, durationSecs?: number, opts?: ScriptCrossfadeOptions): void`
  - 2-argument calls remain 100% backwards compatible.
  - Optional 3rd `opts` object supports `{ curve?: string; split_enabled?: boolean; fade_in_secs?: number; fade_out_secs?: number }`.
  - Durations are clamped by the player host: `durationSecs` to `1.0..15.0 s`, and `fade_in_secs` / `fade_out_secs` to `0.5..15.0 s`.
- `setCrossfadeCurve(curve: string): void` *(built-in curve presets: `"Smooth"`, `"Clean"`, `"DJ"`, `"Fast Cut"`, `"Slow Blend"`, `"Early Drop"`, `"Late Hold"`, `"Punchy"`, `"Vinyl"`)*
- `setAutoLevel(enabled: boolean): void`
- `setSleepTimer(minutes: number | null): void` *(clamped `1..1440`, or `null` to cancel)*
- `selectOutputDevice(name: string | null): void` *(`null` = system default)*

---

## `sc.library`

Requires `library:read`:
- `getLikes(): ScriptTrackInfo[]`
- `getPlaylists(): ScriptPlaylistInfo[]`
- `getPlaylistTracks(playlistId: number): ScriptTrackInfo[] | null` — Returns cached tracks for `playlistId`, or `null` while automatically requesting a background load so subsequent calls receive the tracks.
- `getFeed(): ScriptTrackInfo[]`
- `getStats(): ScriptStatsInfo` — `{ total_plays, total_played_ms, unique_tracks }`
- `getTopTracks(limit?: number): ScriptTopTrackStat[]` — Top played tracks (`{ track_id, title, artist, play_count, total_played_ms, permalink_url }`).
- `search(query: string, callback?: (result: ScriptEventMap["search_results"]) => void): string` — Runs a live SoundCloud search (query trimmed, max 200 chars), returns a unique `request_id`, delivers results to the optional one-shot `callback` (up to 64 pending callbacks per script), and also emits `search_results`. *(Runtime also accepts an optional numeric limit as the 2nd argument: `search(query, limit, callback?)`, clamped `1..25`.)*
- `getTrack(trackId: number, callback?: (result: ScriptEventMap["track_info"]) => void): string` — Live-fetches full `ScriptTrackInfo` (including description, repost/comment counts, label, release date, and artist details) for a SoundCloud track ID, returns `request_id`, invokes `callback`, and emits `track_info`.
- `resolveUrl(url: string, callback?: (result: ScriptEventMap["url_resolved"]) => void): string` — Resolves an HTTPS `soundcloud.com` / `on.soundcloud.com` track, playlist, system playlist, or user URL (rejects non-SoundCloud/insecure URLs), returns `request_id`, invokes `callback`, and emits `url_resolved`.
- `fetchMetadata(optionsOrTrackId?: ScriptMetadataOptions | number | null, callback?: (result: ScriptEventMap["track_enrichment"]) => void): string` — Enriches the current track, a specified `trackId`, or explicit `{ artist, title, durationSecs, lyrics }` via **iTunes Search** + **LRCLIB** (clean title/artist, album, release year, genre, 600 px `mzstatic.com` artwork URL, plain lyrics, parsed LRC `synced_lyrics: ScriptSyncedLyricLine[]`, `instrumental`, and `sources`). **Requires BOTH `library:read` AND `net:fetch`** (no `@connect` domain needed — the desktop host uses a dedicated cookie-less, auth-less HTTP client with 256 KB body cap and caching). Returns `request_id`, invokes `callback`, and emits `track_enrichment`.

```ts
interface ScriptMetadataOptions {
  trackId?: number;
  artist?: string;
  title?: string;
  durationSecs?: number;
  lyrics?: boolean; // default true
}
```

---

## `sc.dj`

**Read methods** (require `playback:read`):
- `isEnabled(): boolean`
- `isVoiceEnabled(): boolean`
- `getArchetype(): string`
- `getTalkFrequency(): string` — Current host talk cadence (e.g. `"Every set"`, `"Relaxed"`, `"Minimal"`).
- `getVoiceVolume(): number` — AI DJ voice gain multiplier.
- `getVoices(): string[]` — Available local TTS voice IDs.

**Control methods** (require `dj:speak`):
- `setEnabled(enabled: boolean): void`
- `setArchetype(archetype: string): void` *(`"Warmup"`, `"Peak Energy"`, `"Deep Flow"`, `"Discovery"`)*
- `speak(text: string, voice?: string): void` *(uses local AI DJ voice if enabled and ready; triggers `dj_spoke` when spoken)*
- `expandQueue(): void` — Asks True DJ to expand the active queue with related tracks.
- `setVoiceEnabled(enabled: boolean): void`
- `setTalkFrequency(frequency: string): void` *(`"Every set"`, `"Relaxed"`, `"Minimal"`)*
- `setVoiceVolume(volume: number): void` *(host clamps effective volume to `0.20..1.40`)*

---

## `sc.theme`

**Read** (requires `playback:read`):
- `get(): string`

**Write** (requires `theme:write`):
- `set(theme: string): void` *(built-in themes: `"Obsidian"`, `"SoundCloud"`, `"Catppuccin Mocha"`, `"Catppuccin Macchiato"`, `"Catppuccin Latte"`, `"Tokyo Night"`, `"Dracula"`, `"Nord"`, `"Gruvbox Dark"`, `"Rosé Pine"`, or enum names like `"TrueShuffleDark"`)*
- `setCustomPalette(palette: CustomPaletteInput): void` — overlays any subset of `{ bg_base, bg_island, bg_surface, bg_elevated, text_primary, text_muted, accent }` (`#RRGGBB`) on top of the active base theme, preserving un-overridden slots.
- `resetPalette(): void`

---

## `sc.ui`

**Actions, Settings & Navigation** (require `ui:actions`):
- `registerAction(id: string, label: string, location?: "sidebar" | "track_context_menu", shortcut?: string | null): void`
  - Max **32** actions per script. Calling `registerAction` with an existing `id` updates its `label`, `location`, and optional `shortcut` in place.
  - Passing a `shortcut` validates and canonicalizes it identically to `registerHotkey` (throws on invalid or reserved shortcuts).
- `unregisterAction(id: string): void` — Removes a previously registered action (and any bound hotkey).
- `registerHotkey(shortcut: string, actionId: string): string` — Validates and canonicalizes an in-app keyboard shortcut (e.g. `"ctrl+shift+c"` → `"Ctrl+Shift+C"`), binds it to `actionId` (creating a sidebar action if `actionId` is not yet registered), and returns the canonical shortcut string. Pressing the shortcut dispatches `action_triggered` and `hotkey_triggered` to the owning script. See [In-App Script Hotkeys](/guide/security#in-app-script-hotkeys) for allowed and reserved keys.
- `registerSetting(key: string, label: string, kind: ScriptSettingKind, defaultValue?: boolean | number | string | null): void` *(max 64 settings per script)*
  - `kind` values:
    - `{ type: "toggle" }`
    - `{ type: "slider", min: number, max: number, step: number }`
    - `{ type: "select", options: string[] }` *(max 128 options)*
    - `{ type: "text" }`
    - `{ type: "button" }`
- `getSetting(key: string): boolean | number | string | null`
- `toast(message: string): void`
- `setStatusBadge(text: string | null): void` *(subtle sidebar label, max 64 chars)*
- `navigate(target: string): void` — Switches the active view (`"likes"`, `"feed"`, `"studio"`, `"stats"`, `"settings"`, `"search"`, or `"playlist:<id>"`).
- `toggleMiniPlayer(): void`
- `setMiniPlayer(open: boolean): void`
- `toggleQueuePanel(): void`
- `setQueuePanel(open: boolean): void`

**Clipboard** (requires `ui:clipboard` — **write-only**):
- `copyText(text: string): void` — Copies text to the OS clipboard (UTF-8-safe **16 KB** cap). No clipboard read API exists.

---

## `sc.storage`

Requires `storage` (isolated per-script JSON KV store, max 500 keys / 1 MB):
- `get(key: string): unknown`
- `set(key: string, value: unknown): void`
- `remove(key: string): void`
- `keys(): string[]`

---

## `sc.net`

Requires `net:fetch` AND domain listed in `// @connect`:
- `fetch(url: string, options?: { method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE"; headers?: Record<string, string>; body?: string }): ScriptNetResponse`
  - Returns `{ status: number; ok: boolean; headers: Record<string, string>; body: string; text: string; json(): unknown }`.
  - `res.json()` parses the response body as JSON (throws `SyntaxError` on invalid JSON). `res.text` aliases `res.body` for backwards compatibility.

> Synchronous call with a 10 s timeout, aborted immediately on app shutdown. See [Permissions & Security](/guide/security#sc-net-fetch-ssrf-dns-rebinding-protection) for SSRF and rate limits.

---

## Timers

- `setTimeout(callback: () => void, delayMs: number): number`
- `clearTimeout(timerId: number): void`
- `setInterval(callback: () => void, intervalMs: number): number` *(minimum `100 ms`)*
- `clearInterval(timerId: number): void`

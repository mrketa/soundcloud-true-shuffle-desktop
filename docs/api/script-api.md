# JavaScript Script API

Complete reference for sandboxed ES2022 plugin scripts (`*.js`) executed by the `boa_engine` runtime.

- Download raw TypeScript definitions: [`/sc-api.d.ts`](/sc-api.d.ts)
- Single-file AI context: [`/llms-full.txt`](/llms-full.txt)

## Metadata Header

Declare metadata and permissions in leading `// @tag` comments (within the first 80 lines):

```js
// @name My Script
// @version 1.0.0
// @author Your Name
// @description Short description of what this script does.
// @permissions playback:read, playback:control, ui:actions
// @connect api.example.com
```

| Tag | Required | Notes |
| --- | --- | --- |
| `@name` | Recommended | Display name in **Settings → Scripts & API**. |
| `@version` | Recommended | Semantic version string (e.g. `1.0.0`). |
| `@author` | Optional | Author handle. |
| `@description` | Optional | Shown under the script name in Settings. |
| `@permissions` | Yes (for privileged APIs) | Comma-separated [permission keys](/guide/security#permission-keys). |
| `@connect` | Only with `net:fetch` | Comma-separated exact lowercase HTTPS hostnames (never `*`, schemes, paths, IPs, or `localhost`). |

---

## Logging & Events

### `sc.log(...args)`
Writes a line to the script's bounded 50-line log ring buffer (viewable under **Settings → Scripts & API**).

### `sc.on(event, handler)`
Subscribes to player events (up to 64 listeners per event per script).

| Event Name | Payload Type |
| --- | --- |
| `track_changed` | `{ track: ScriptTrackInfo \| null }` |
| `playback_state_changed` | `{ playing: boolean }` |
| `track_progress` | `{ position_secs: number; duration_secs: number }` |
| `queue_changed` | `{ len: number; current_index: number \| null }` |
| `volume_changed` | `{ volume: number; muted: boolean }` |
| `audio_settings_changed` | `{ eq: ScriptEqInfo; crossfade: ScriptCrossfadeInfo; auto_level_enabled: boolean }` |
| `theme_changed` | `{ theme: string }` |
| `action_triggered` | `{ script_id: string; action_id: string; track_id: number \| null }` |
| `setting_changed` | `{ script_id: string; key: string; value: ScriptSettingValue }` |

---

## `sc.playback`

**Read methods** (require `playback:read`):
- `getState(): ScriptStateSnapshot` — Returns safe state snapshot. *(Redacts `queue`/`current_index`/`history` without `queue:read` and `likes`/`playlists`/`feed`/`stats` without `library:read`.)*
- `getCurrentTrack(): ScriptTrackInfo | null`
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
- `move(from: number, to: number): void`
- `remove(index: number): void`
- `clear(): void`
- `setOrder(trackIds: number[]): void` *(max 10,000 IDs; partial lists preserve remaining tracks)*
- `optimizeForDj(): void`

---

## `sc.audio`

**Read methods** (require `playback:read`):
- `getEq(): ScriptEqInfo` — `{ enabled, bands_db: [f32; 5], active_preset }`
- `getCrossfade(): ScriptCrossfadeInfo` — `{ enabled, duration_secs }`
- `isAutoLevelEnabled(): boolean`
- `getOutputDevices(): string[]`
- `getActiveOutputDevice(): string | null`
- `getSleepTimerMinutesLeft(): number | null`

**Write methods** (require `audio:write`):
- `setEqEnabled(enabled: boolean): void`
- `setEqBands(bandsDb: [number, number, number, number, number]): void` *(80 Hz, 250 Hz, 1 kHz, 4 kHz, 12 kHz; clamped to `-12..+12 dB`)*
- `setEqPreset(name: string): void` *(matches built-in or custom preset names case-insensitively, e.g. `"Flat"`, `"Bass Boost"`, `"Vocal"`, `"Late Night"`, `"Electronic"`, `"Acoustic"`)*
- `setCrossfade(enabled: boolean, durationSecs?: number): void` *(duration clamped `1.0..15.0 s`)*
- `setAutoLevel(enabled: boolean): void`
- `setSleepTimer(minutes: number | null): void`
- `selectOutputDevice(name: string | null): void` *(`null` = system default)*

---

## `sc.library`

Requires `library:read`:
- `getLikes(): ScriptTrackInfo[]`
- `getPlaylists(): ScriptPlaylistInfo[]`
- `getFeed(): ScriptTrackInfo[]`
- `getStats(): ScriptStatsInfo` — `{ total_plays, total_played_ms, unique_tracks }`

---

## `sc.dj`

**Read methods** (require `playback:read`):
- `isEnabled(): boolean`
- `isVoiceEnabled(): boolean`
- `getArchetype(): string`

**Control methods** (require `dj:speak`):
- `setEnabled(enabled: boolean): void`
- `setArchetype(archetype: string): void` *(`"Warmup"`, `"Peak Energy"`, `"Deep Flow"`, `"Discovery"`)*
- `speak(text: string, voice?: string): void` *(max 320 chars; uses local AI DJ voice if enabled and ready)*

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

Requires `ui:actions`:
- `registerAction(id: string, label: string, location?: "sidebar" | "track_context_menu"): void`
- `registerSetting(key: string, label: string, kind: ScriptSettingKind, defaultValue?: boolean | number | string | null): void`
  - `kind` values:
    - `{ type: "toggle" }`
    - `{ type: "slider", min: number, max: number, step: number }`
    - `{ type: "select", options: string[] }` *(max 128 options)*
    - `{ type: "text" }`
    - `{ type: "button" }`
- `getSetting(key: string): boolean | number | string | null`
- `toast(message: string): void` *(max 120 chars)*
- `setStatusBadge(text: string | null): void` *(subtle sidebar label, max 40 chars)*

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
- `fetch(url: string, options?: { method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE"; headers?: Record<string, string>; body?: string }): { status: number; ok: boolean; headers: Record<string, string>; body: string }`

> Synchronous call with a 10 s timeout, aborted immediately on app shutdown. See [Permissions & Security](/guide/security#sc-net-fetch-ssrf-dns-rebinding-protection) for SSRF and rate limits.

---

## Timers

- `setTimeout(callback: () => void, delayMs: number): number`
- `clearTimeout(timerId: number): void`
- `setInterval(callback: () => void, intervalMs: number): number` *(minimum `100 ms`)*
- `clearInterval(timerId: number): void`

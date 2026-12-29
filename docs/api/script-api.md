# JavaScript Script API (v2.1)

Overview of sandboxed ES2022 plugin scripts (`*.js`) executed by the pure-Rust `boa_engine` runtime.

::: info Reference Map
- **This page:** Script header, runtime constants, logging, timers, and all **17 events**.
- **[Playback, Queue, Audio & DJ →](/api/script-playback-audio)** — `sc.playback`, `sc.queue`, `sc.audio`, `sc.dj`
- **[Library, UI, Theme, Storage & Net →](/api/script-library-ui)** — `sc.library`, `sc.ui`, `sc.theme`, `sc.storage`, `sc.net`
- **Raw files:** [`/sc-api.d.ts`](/sc-api.d.ts) · [`/llms-full.txt`](/llms-full.txt)
:::

## Script Metadata Header

Place metadata and permissions in leading `// @tag` comments within the first **80 lines**:

```js
// @name My Script
// @version 2.1.0
// @author Your Name
// @description Short description shown in Settings.
// @permissions playback:read, playback:control, ui:actions
// @connect api.example.com
```

| Tag | Required | Notes |
| --- | --- | --- |
| `@name` | Recommended | Display name under **Settings → Scripts & API**. |
| `@version` | Recommended | Semantic version string (e.g. `2.1.0`). |
| `@author` | Optional | Author name or handle. |
| `@description` | Optional | Subtitle shown under the script name. |
| `@permissions` | For privileged APIs | Comma-separated keys from the [12 permissions](/guide/security#permission-keys-12). |
| `@connect` | Only with `net:fetch` | Comma-separated exact lowercase HTTPS hostnames (never `*`, schemes, paths, IPs, or `localhost`). |

---

## Constants, Logging & Timers

### Read-Only Constants
| Property | Type | Value |
| --- | --- | --- |
| `sc.apiVersion` | `string` | Script API version (`"2.1"`). |
| `sc.appVersion` | `string` | Desktop player version (e.g. `"0.2.5"`). |
| `sc.scriptId` | `string` | Sanitized ID derived from the script filename. |

### Logging
Output appears inline beneath the script row in **Settings → Scripts & API** (bounded **50-line** ring buffer, **512 chars / line**):

- `sc.log(...args)` — Appends a `[LOG]` line.
- `sc.warn(...args)` — Appends a `[WARN]` line.
- `sc.error(...args)` — Appends an `[ERROR]` line.

### Timers
- `setTimeout(callback: () => void, delayMs: number): number` / `clearTimeout(timerId: number): void`
- `setInterval(callback: () => void, intervalMs: number): number` *(minimum `100 ms`)* / `clearInterval(timerId: number): void`

---

## Event Subscriptions

- `sc.on(event, handler)` — Subscribe to an event (max **64** listeners per event per script).
- `sc.off(event, handler)` — Remove a listener by exact function reference.
- `sc.once(event, handler)` — Fire once, then auto-remove before invoking the callback.

### Playback & Queue Events
| Event | Permission | Payload |
| --- | --- | --- |
| `track_changed` | `playback:read` | `{ track: ScriptTrackInfo \| null }` |
| `track_ended` | `playback:read` | `{ track: ScriptTrackInfo; completed: boolean; skipped: boolean; listened_secs: number }` |
| `playback_state_changed` | `playback:read` | `{ playing: boolean }` |
| `track_progress` | `playback:read` | `{ position_secs: number; duration_secs: number }` |
| `queue_changed` | `queue:read` | `{ len: number; current_index: number \| null }` |
| `volume_changed` | `playback:read` | `{ volume: number; muted: boolean }` |

### Audio, DJ & Theme Events
| Event | Permission | Payload |
| --- | --- | --- |
| `audio_settings_changed` | `playback:read` | `{ eq: ScriptEqInfo; crossfade: ScriptCrossfadeInfo; auto_level_enabled: boolean }` |
| `audio_levels` | `playback:read` | `{ levels: ScriptAudioLevels }` *(throttled ~5 Hz while playing)* |
| `dj_spoke` | `playback:read` | `{ text: string; voice: string; track_id: number \| null }` |
| `theme_changed` | `playback:read` | `{ theme: string }` |

### Async Library Lookup Events
| Event | Permission | Payload |
| --- | --- | --- |
| `search_results` | `library:read` | `{ request_id: string; query: string; tracks: ScriptTrackInfo[]; error: string \| null }` |
| `track_info` | `library:read` | `{ request_id: string; track: ScriptTrackInfo \| null; error: string \| null }` |
| `url_resolved` | `library:read` | `{ request_id: string; url: string; resource_type: string \| null; title: string \| null; tracks: ScriptTrackInfo[]; error: string \| null }` |
| `track_enrichment` | `library:read` + `net:fetch` | `{ request_id: string; enrichment: ScriptTrackEnrichment \| null; error: string \| null }` |

### UI & Settings Events *(scoped to owning script)*
| Event | Permission | Payload |
| --- | --- | --- |
| `action_triggered` | `ui:actions` | `{ script_id: string; action_id: string; track_id: number \| null }` |
| `hotkey_triggered` | `ui:actions` | `{ script_id: string; action_id: string; shortcut: string }` |
| `setting_changed` | `ui:actions` | `{ script_id: string; key: string; value: ScriptSettingValue }` |

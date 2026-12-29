# Library, UI, Theme, Storage & Net

Method reference for `sc.library`, `sc.ui`, `sc.theme`, `sc.storage`, and `sc.net`. Back to [Overview & Events](/api/script-api).

## `sc.library` <Badge type="info" text="library:read" />

| Method | Notes |
| --- | --- |
| `getLikes()` / `getFeed()` | Returns cached `ScriptTrackInfo[]`. |
| `getPlaylists()` | Returns `ScriptPlaylistInfo[]`. |
| `getPlaylistTracks(playlistId)` | Returns cached `ScriptTrackInfo[]`, or `null` while triggering a background fetch. |
| `getStats()` | `{ total_plays, total_played_ms, unique_tracks }` |
| `getTopTracks(limit?)` | `{ track_id, title, artist, play_count, total_played_ms, permalink_url }[]` |
| `search(query, callback?)` | Live search (max 200 chars, max 64 pending callbacks). Also accepts `search(query, limit, callback?)` (`limit` `1..25`). Returns `request_id` and emits `search_results`. |
| `getTrack(trackId, callback?)` | Live-fetches full `ScriptTrackInfo` (description, counts, label, release date, artist info). Emits `track_info`. |
| `resolveUrl(url, callback?)` | Resolves HTTPS `soundcloud.com` / `on.soundcloud.com` URLs. Emits `url_resolved`. |
| `fetchMetadata(optionsOrTrackId?, callback?)` | **Requires `library:read` + `net:fetch`** (no `@connect` needed — uses a dedicated cookie-less host client for iTunes Search + LRCLIB). Returns clean metadata, album/year, 600 px `mzstatic.com` artwork, plain lyrics, and LRC-parsed `synced_lyrics`. Emits `track_enrichment`. |

```ts
interface ScriptMetadataOptions {
  trackId?: number;
  artist?: string;
  title?: string;
  durationSecs?: number;
  lyrics?: boolean; // default true
}
```

```js
sc.library.fetchMetadata({ lyrics: true }, (res) => {
  if (!res || !res.enrichment) return;
  sc.log(res.enrichment.album, res.enrichment.release_year, res.enrichment.synced_lyrics.length);
});
```

---

## `sc.ui`

### Actions, Hotkeys, Settings & Navigation <Badge type="tip" text="ui:actions" />
| Method | Notes |
| --- | --- |
| `registerAction(id, label, location?, shortcut?)` | `location`: `"sidebar"` or `"track_context_menu"` (max 32 actions). Re-registering an existing `id` updates it in place. |
| `unregisterAction(id)` | Removes action and any bound hotkey. |
| `registerHotkey(shortcut, actionId)` | Validates/canonicalizes a non-reserved shortcut (e.g. `"ctrl+shift+c"` → `"Ctrl+Shift+C"`). See [hotkey rules](/guide/security#in-app-script-hotkeys). |
| `registerSetting(key, label, kind, defaultValue?)` | Renders native controls in Settings (max 64 settings). |
| `getSetting(key)` | Reads `boolean \| number \| string \| null`. |
| `toast(message)` | Shows a non-blocking toast notification. |
| `setStatusBadge(text)` | Sets subtle sidebar badge (max 64 chars, or `null` to clear). |
| `navigate(target)` | `"likes"`, `"feed"`, `"studio"`, `"stats"`, `"settings"`, `"search"`, or `"playlist:<id>"`. |
| `toggleMiniPlayer()` / `setMiniPlayer(open)` | Controls Always-on-Top Mini-Player. |
| `toggleQueuePanel()` / `setQueuePanel(open)` | Controls right Queue/Lyrics panel. |

**`ScriptSettingKind` variants:**
- `{ type: "toggle" }`
- `{ type: "slider", min: number, max: number, step: number }`
- `{ type: "select", options: string[] }` *(max 128 options)*
- `{ type: "text" }`
- `{ type: "button" }`

```js
sc.ui.registerSetting("min_secs", "Skip below (s)", { type: "slider", min: 5, max: 90, step: 5 }, 20);
sc.on("setting_changed", (e) => sc.log(e.key, "=", e.value));
```

### Clipboard <Badge type="warning" text="ui:clipboard (write-only)" />
| Method | Notes |
| --- | --- |
| `copyText(text)` | Copies UTF-8 text to the OS clipboard (capped at **16 KB**). No clipboard read API exists. |

---

## `sc.theme`

| Method | Permission | Notes |
| --- | --- | --- |
| `get()` | `playback:read` | Returns active theme name. |
| `set(theme)` | `theme:write` | `"Obsidian"`, `"SoundCloud"`, `"Catppuccin Mocha"`, `"Catppuccin Macchiato"`, `"Catppuccin Latte"`, `"Tokyo Night"`, `"Dracula"`, `"Nord"`, `"Gruvbox Dark"`, `"Rosé Pine"`, or enum names. |
| `setCustomPalette(palette)` | `theme:write` | Subset of `{ bg_base, bg_island, bg_surface, bg_elevated, text_primary, text_muted, accent }` (`#RRGGBB`) overlaid on the active base theme. |
| `resetPalette()` | `theme:write` | Clears custom palette overrides (automatically cleared when script unloads). |

---

## `sc.storage` <Badge type="tip" text="storage" />

Isolated per-script JSON KV store (`<scripts_dir>/.storage/<safe_id>.json`, max **500 keys** / **1 MB** serialized JSON, depth `<= 64`, no sparse arrays).

| Method | Notes |
| --- | --- |
| `get(key)` | Returns parsed JSON value or `undefined`. |
| `set(key, value)` | Atomically persists a JSON-serializable value. Permission is checked before serialization. |
| `remove(key)` | Deletes a key. |
| `keys()` | Returns `string[]` (excludes internal `__setting:*` keys). |

---

## `sc.net` <Badge type="warning" text="net:fetch + @connect" />

- `sc.net.fetch(url, options?)` — Synchronous HTTPS (port `443`) request to a domain listed in `// @connect`.
  - `options`: `{ method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE"; headers?: Record<string, string>; body?: string }`
  - Returns: `{ status: number; ok: boolean; headers: Record<string, string>; body: string; text: string; json(): unknown }`

::: warning Limits & Cancellation
`10 s` timeout (cancelled immediately on script reload, disable, or app shutdown), `20 req / 60 s` per script, `256 KB` request body, `1 MB` response body, max `32` headers, no redirects. See [SSRF Defenses](/guide/security#sandbox-storage-sc-net-fetch-limits).
:::

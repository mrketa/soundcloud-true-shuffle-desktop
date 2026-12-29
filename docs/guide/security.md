# Permissions & Security

Scripts and external tools get broad control over **player features**, while a hard security boundary protects your **SoundCloud account** and **operating system**.

::: tip Security at a Glance
- **Zero Credential Access:** `sc-scripts` has no dependency on `sc-auth` or the OS keyring — tokens, cookies, `track_authorization`, signed CDN stream URLs, and `script_api_token` are never exposed.
- **Zero OS / Filesystem Access:** Pure-Rust `boa_engine` with `IdleModuleLoader` — no shell, no Node.js modules, no DOM, no filesystem reads/writes, and no dynamic `import()`.
- **Zero Overhead When Off:** Disabling **Script Engine** immediately terminates `sc-scripts-vm`; disabling **Localhost Companion API** immediately closes the TCP listener.
- **Write-Only Clipboard:** `ui:clipboard` can copy UTF-8 text (max 16 KB) via `sc.ui.copyText(...)`, never read clipboard contents.
:::

---

## Permission Keys (12)

Declare the minimal set needed in your script header (`// @permissions ...`):

| Category | Permission Key | Grants Access To |
| --- | --- | --- |
| **Playback** | `playback:read` | State, current track, waveform, live audio levels, EQ/crossfade info, DJ state/voices, and active theme name. *(Omits queue/history/library/stats without `queue:read`/`library:read`.)* |
| **Playback** | `playback:control` | Play, pause, toggle, next, prev, seek, volume, mute, shuffle, reshuffle, and playing tracks/playlists/likes/feed/search/URLs. |
| **Queue** | `queue:read` | Read queue tracks, `current_index`, and play history. |
| **Queue** | `queue:write` | Play next, append/add tracks, merge playlists, jump, move, remove, clear, `setOrder`, and `optimizeForDj`. |
| **Audio** | `audio:write` | EQ toggle/bands/presets, save custom EQ presets, crossfade (curves & split fades), auto-level, sleep timer, and output device selection. |
| **Library** | `library:read` | Likes, playlists, cached playlist tracks, feed, stats, top tracks, and live SoundCloud search (`sc.library.search`). |
| **True DJ** | `dj:speak` | Toggle True DJ, archetype, queue expansion, voice settings, and local AI DJ speech (`sc.dj.speak`). |
| **Appearance** | `theme:write` | Switch built-in themes, apply hex `PaletteOverride` colors, and reset palette. |
| **UI** | `ui:actions` | Register sidebar/context-menu actions, non-reserved hotkeys, native settings, toasts, status badge, navigation, and mini-player/queue toggles. |
| **UI** | `ui:clipboard` | **Write-only** clipboard copy (`sc.ui.copyText`, max 16 KB UTF-8). No read API exists. |
| **Data** | `storage` | Isolated per-script JSON key/value store (`sc.storage.*`). |
| **Network** | `net:fetch` | Synchronous `https://` requests restricted strictly to hostnames listed in `// @connect`. |

### SHA-256 Permission Re-Approval

Every script gets a deterministic SHA-256 `permissions_fingerprint` computed from its sorted `@permissions` and sorted `@connect` domains. If an edited file adds a new permission or domain, it is automatically paused with **Permissions changed — review and re-enable**.

---

## In-App Script Hotkeys

Scripts with `ui:actions` can bind shortcuts via `sc.ui.registerHotkey(shortcut, actionId)` or the 4th argument of `sc.ui.registerAction(...)`:

- **Allowed:** At least `Ctrl` or `Alt` (plus optional `Shift`) + one key in `A-Z`, `0-9`, or `F1`–`F12`. Canonicalized to `Ctrl+Alt+Shift+<Key>` (e.g. `"shift + alt + f9"` → `"Alt+Shift+F9"`).
- **Blocked inputs:** Single unmodified keys, `Shift`-only, `Meta`/`Super`, duplicate modifiers, non-alphanumeric keys (`Space`, …), and strings over 64 chars.
- **Reserved OS & app shortcuts (always rejected):** `Ctrl+A`, `Ctrl+B`, `Ctrl+C`, `Ctrl+F`, `Ctrl+K`, `Ctrl+Q`, `Ctrl+V`, `Ctrl+W`, `Ctrl+X`, `Ctrl+Y`, `Ctrl+Z`, `Alt+F4`.
- **Window-scoped:** Evaluated only while focused, **after** built-in app shortcuts, ignoring key repeats, and delivered solely to the owning `script_id`.

---

## Companion API Hardening (`127.0.0.1`)

- **Disabled by default;** binds strictly to `127.0.0.1:<port>` (never `0.0.0.0` or `[::]`).
- **Authentication:** Every HTTP route (including `/health`, `/artwork/current`, and `/now-playing.txt`) requires constant-time `Authorization: Bearer <token>`. Query `?token=` is accepted **only** on `GET /api/v1/ws` upgrades.
- **Auth Failure Rate Limiting (`v0.2.5`):** Repeated failed authentication attempts are throttled and locked out with `429 Too Many Requests` (exponential backoff).
- **Strict `Host` & `Origin` (`v0.2.5`):**
  - `Host` must match `127.0.0.1:<port>` or `localhost:<port>`.
  - `Origin`, if present, allows only `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]`. **`Origin: null` is rejected by default** to block sandboxed-iframe CORS / CSWSH attacks.
  - `401 Unauthorized` and `429 Too Many Requests` omit `Access-Control-Allow-Origin`.
- **Response headers:** All HTTP responses set `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`.
- **Safe route boundaries:**
  - `GET /api/v1/resolve`: HTTPS `soundcloud.com` / `www.` / `m.` / `on.soundcloud.com` only, no userinfo (max 512 chars), 6 s timeout, 100-track cap.
  - `GET /api/v1/metadata*` & `sc.library.fetchMetadata`: Dedicated cookie-less, auth-less client (iTunes + LRCLIB), 256 KB body cap, 6 s upstream / 8 s route timeout, 128-entry cache, `https://*.mzstatic.com` artwork only. In JS scripts, requires **both** `library:read` and `net:fetch`.
  - `GET /api/v1/artwork/current`: Strictly `image/jpeg`, `image/png`, or `image/webp`.
  - `GET /api/v1/now-playing.txt`: `?fmt=` max 160 chars, strips `\r`, `\n`, `\0` from templates and metadata, single-pass substitution.
  - `GET /api/v1/search`: `q` 1–200 chars, `limit` 1–25, 5 s timeout, redacted upstream errors.
  - `POST /api/v1/commands`: Max 16 items per batch, atomic rate-limit debit across all items, optional `id` 1–64 chars.
  - `GET /api/v1/ws`: `audio_levels` excluded until explicitly subscribed (max 64 event names).
- `script_api_token` is masked in Settings and automatically scrubbed by the diagnostic logger.

---

## Sandbox, Storage & `sc.net.fetch` Limits

::: details View Sandbox & Runtime Limits (`boa_engine`)

| Limit | Value |
| --- | --- |
| Script file size | `512 KB` max |
| Loop iteration limit | `200,000` per turn |
| Recursion limit | `128` calls |
| Stack size limit | `10,000` slots |
| Microtask / Promise jobs | `1,000` per turn (`2,000` queued max) |
| Command rate limit | `60` commands / second per script |
| Active timers (`setTimeout` / `setInterval`) | `16` per script (`100 ms` minimum interval) |
| Event listeners per event | `64` per script (stored in null-prototype registries against `Array.prototype` pollution) |
| Registered UI actions / settings | `32` actions, `64` settings (`128` select options max) |
| `queue.addTracks` / `queue.setOrder` length | `500` / `10,000` max (sparse-array safe) |
| Pending `library.search` callbacks | `64` per script |
| `ui.copyText` payload | `16 KB` max (UTF-8-safe truncation, write-only) |
| Log ring buffer | `50` lines per script (`512` chars / line) |
| Storage location & caps | `<scripts_dir>/.storage/<safe_id>.json`, atomic writes, `500` keys / `1 MB` JSON, bounded depth (`64`) & permission checked before serialization |
| Script ID rules | ASCII `[a-zA-Z0-9_-]`, max 64 chars; Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1–9`, `LPT1–9`) prefixed/rejected safely |
| Companion API limits | `32` concurrent connections, `5 s` read/write timeouts, `256 KB` HTTP body, `64 KB` WS frame, `60 cmd/s` shared rate limit |

:::

::: details View `sc.net.fetch` SSRF & DNS-Rebinding Defenses

- Requires **both** `net:fetch` permission **and** an exact hostname in `// @connect`.
- **Allowed `@connect` values:** Lowercase ASCII domains with at least one dot (subdomains match `.domain`). Rejects `*`, wildcards (`*.example.com`), schemes, paths, ports, IP literals, `localhost`, `.local`, and `.internal`.
- **HTTPS port 443 only** — no credentials, no redirects (`Policy::none()`), no cookies, no proxies.
- Validates all resolved IPv4/IPv6 addresses before connecting (blocks loopback, private, link-local, CGNAT `100.64.0.0/10`, multicast, broadcast, unspecified, reserved IPv4, and IPv4-embedding IPv6 ranges such as `::ffff:0:0/96`, `6to4`, `Teredo`, `NAT64`, `fec0::/10`, `2001:db8::/32`).
- Pins the validated `SocketAddr` into the request client to defeat DNS-rebinding TOCTOU.
- **Limits:** `10 s` timeout (cancelled immediately on reload or shutdown), `20` requests / `60 s` per script, `256 KB` request body, `1 MB` response body, max `32` headers, bounded header name/value/method checks before allocation.

:::

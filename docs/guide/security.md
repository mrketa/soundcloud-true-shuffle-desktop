# Permissions & Security

Scripts and external tools get broad control over **player features**, while a hard security boundary protects your **SoundCloud account** and your **operating system**.

## Hard Guarantees

- **Zero Credential Access:** The `sc-scripts` crate has **no** dependency on `sc-auth` or the OS keyring. Scripts and Companion API clients can never read `oauth_token`, `oauth_refresh_token`, `datadome`, `sc_session`, `track_authorization`, signed CDN stream URLs, or `script_api_token`.
- **Zero OS Access:** Scripts run in pure-Rust `boa_engine` with `IdleModuleLoader` enabled — no filesystem access, no shell/process spawning, no Node.js modules, no DOM, and no dynamic `import()`.
- **Write-Only Clipboard Boundary:** `ui:clipboard` permits writing UTF-8 text (capped at 16 KB) via `sc.ui.copyText(...)` only. There is **no** API for scripts or Companion clients to read the OS clipboard, preventing secret/password exfiltration.
- **Real-Time Audio & UI Isolation:** Scripts execute strictly on a dedicated background thread (`sc-scripts-vm`). Audio callbacks (including lock-free peak/RMS metering atomics) and the Iced UI thread never run JavaScript or allocate on the real-time audio path.
- **Zero Overhead When Off:** Disabling **Script Engine** immediately terminates `sc-scripts-vm` and clears pending commands. Disabling **Localhost Companion API** closes the TCP listener immediately.

## Permission Keys

Declare the minimal required set of the **12 permission keys** in your script header (`// @permissions ...`):

| Permission Key | Grants Access To |
| --- | --- |
| `playback:read` | Read playback state, current track, waveform, live audio levels, EQ/presets/crossfade state, DJ state/voices, and theme name. *(Without `queue:read` or `library:read`, `getState()` omits queue/history/library/stats/top_tracks/playlist_tracks.)* |
| `playback:control` | Play, pause, toggle, next, prev, seek, volume, mute, shuffle, reshuffle, play track/playlist/likes/feed/search/URL. |
| `queue:read` | Read queue tracks, `current_index`, and play history. |
| `queue:write` | Play next, append/add tracks, merge playlists, jump to index, move, remove, clear, reorder (`setOrder`), and `optimizeForDj`. |
| `audio:write` | Toggle/set 5-band EQ, load/save EQ presets, crossfade (including curves & split fades), auto-level, sleep timer, and output device selection. |
| `library:read` | Read likes, playlists, cached/loaded playlist tracks, feed, listening stats, top tracks, and run live SoundCloud search (`sc.library.search`). |
| `dj:speak` | Toggle True DJ, pick archetype, expand queue, configure DJ voice enablement/frequency/volume, and trigger local AI DJ speech (`sc.dj.speak`). |
| `theme:write` | Switch built-in themes, apply custom hex `PaletteOverride`, and reset palette. |
| `ui:actions` | Register/unregister sidebar & context-menu actions, bind non-reserved in-app hotkeys, register declarative settings, show toasts, set status badge, navigate views, and toggle mini-player/queue panel. |
| `ui:clipboard` | **Write-only** system clipboard copy (`sc.ui.copyText`, max 16 KB UTF-8). Cannot read clipboard contents. |
| `storage` | Persistent per-script JSON key/value store (`sc.storage.*`). |
| `net:fetch` | Synchronous `https://` requests restricted strictly to domains listed in `// @connect`. |

## SHA-256 Permission Re-Approval

Every script receives a deterministic SHA-256 `permissions_fingerprint` computed from its sorted `@permissions` and sorted `@connect` domains. When you enable a script, the player stores `script_id -> fingerprint`. If the script file is later modified to request any new permission (such as adding `ui:clipboard` or `net:fetch`) or domain, it is automatically paused with **Permissions changed — review and re-enable**.

## In-App Script Hotkeys

Scripts with `ui:actions` can bind keyboard shortcuts via `sc.ui.registerHotkey(shortcut, actionId)` or the 4th argument of `sc.ui.registerAction(...)`, guarded by `validate_script_shortcut`:

- **Allowlist:** Must include at least `Ctrl` or `Alt` (with optional `Shift`) plus a single `A-Z`, `0-9`, or `F1`–`F12` key. Shortcuts are canonicalized to `Ctrl+Alt+Shift+<Key>` (e.g. `"shift + alt + f9"` → `"Alt+Shift+F9"`).
- **Rejected inputs:** Single unmodified keys, `Shift`-only shortcuts, `Meta`/`Super` modifiers, duplicate modifiers, non-alphanumeric keys (`Space`, etc.), and shortcuts longer than 64 characters.
- **Reserved OS & App Shortcuts (always blocked):**
  `Ctrl+A`, `Ctrl+B`, `Ctrl+C`, `Ctrl+F`, `Ctrl+K`, `Ctrl+Q`, `Ctrl+V`, `Ctrl+W`, `Ctrl+X`, `Ctrl+Y`, `Ctrl+Z`, and `Alt+F4`.
- **No Native Hijacking:** Script hotkeys are only active while the player window is focused, are evaluated **after** built-in app shortcuts, ignore key-repeat events, and deliver `hotkey_triggered` strictly to the owning `script_id`.

## Sandbox Limits (`boa_engine`)

| Limit | Value |
| --- | --- |
| Script file size | `512 KB` max |
| Loop iteration limit | `200,000` per turn |
| Recursion limit | `128` calls |
| Stack size limit | `10,000` slots |
| Microtask / Promise jobs per turn | `1,000` (`2,000` queued max) |
| Command rate limit | `60` commands / second per script |
| Active timers (`setTimeout` / `setInterval`) | `16` per script (`100 ms` minimum interval) |
| Event listeners per event | `64` per script |
| Registered UI actions / settings | `32` actions, `64` settings per script |
| Select dropdown options | `128` max |
| `queue.addTracks` / `queue.setOrder` array length | `500` / `10,000` max (sparse-array safe) |
| Pending `library.search` callbacks | `64` per script |
| `ui.copyText` clipboard payload | `16 KB` max (UTF-8-safe truncation, write-only) |
| Log ring buffer | `50` lines per script (`512` chars / line) |

## Per-Script Storage Limits

- Stored under `<scripts_dir>/.storage/<safe_id>.json` using atomic temp-write + rename.
- Script IDs are restricted to ASCII `[a-zA-Z0-9_-]` (max 64 chars); Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`) are rejected.
- Max **500 keys** and **1 MB** serialized JSON per script.
- User setting keys (`__setting:*`) are isolated from `sc.storage.*`.

## `sc.net.fetch` SSRF & DNS-Rebinding Protection

- Requires both `net:fetch` permission and an explicit hostname in `// @connect`.
- **Allowed `@connect` values:** lowercase ASCII domains with at least one dot (subdomains match `.domain`). Rejects `*`, wildcards (`*.example.com`), schemes, paths, ports, IP literals, `localhost`, `.local`, and `.internal`.
- **HTTPS port 443 only** (no credentials, no redirects `Policy::none()`, no cookies).
- Resolves DNS before connecting and rejects loopback, private, link-local, CGNAT (`100.64.0.0/10`), benchmarking, multicast, broadcast, unspecified, reserved IPv4, and IPv4-embedding IPv6 ranges (`6to4`, `Teredo`, `NAT64`, `::ffff:0:0:0/96`, `fec0::/10`, `2001:db8::/32`).
- Pins the validated `SocketAddr` into the request client to defeat DNS-rebinding TOCTOU.
- Limits: **10 s** timeout (aborted immediately on shutdown), **20 requests / 60 s** per script, **256 KB** request body, **1 MB** response body, max **32** request headers.

## Companion API Security (`127.0.0.1`)

- Disabled by default; binds strictly to `127.0.0.1:<port>` (never `0.0.0.0` or `[::]`).
- Every HTTP endpoint (including `/api/v1/health`, `/api/v1/artwork/current`, `/api/v1/now-playing.txt`, `/api/v1/search`, `/api/v1/diagnostics`, and `/api/v1/commands`) requires constant-time `Authorization: Bearer <token>` matching the 256-bit hex token.
- `?token=<token>` is accepted **only** on `GET /api/v1/ws` upgrades (for browser/OBS clients that cannot send custom headers).
- Strict `Host` validation (`127.0.0.1:<port>` or `localhost:<port>`) blocks DNS-rebinding attacks.
- Strict `Origin` validation allows only absent, `null`, `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]` (no wildcard `*` CORS).
- All HTTP responses enforce `Cache-Control: no-store` and `X-Content-Type-Options: nosniff`.
- **Endpoint-specific v2.0 / v2.1 hardening:**
  - `GET /api/v1/tracks/<id>` & `GET /api/v1/resolve`: `resolve` accepts only HTTPS `soundcloud.com` / `www.soundcloud.com` / `m.soundcloud.com` / `on.soundcloud.com` URLs without userinfo (max 512 chars) to block SSRF; both enforce the rate limiter, a **6 s** timeout, track list capping (100), and error redaction.
  - `GET /api/v1/metadata/current` & `GET /api/v1/metadata` (and `sc.library.fetchMetadata`): Uses a dedicated **cookie-less, auth-less** `reqwest::Client` (no SoundCloud headers or tokens ever sent to iTunes/LRCLIB), enforces a **256 KB** response body cap, **6 s** upstream / **8 s** route timeout, 128-entry FIFO cache, and upgrades artwork strictly on `https://*.mzstatic.com`. In JS scripts, `fetchMetadata` requires **both** `library:read` and `net:fetch`.
  - `GET /api/v1/artwork/current`: Validates the cached MIME type strictly against `image/jpeg`, `image/png`, and `image/webp` (rejecting all other types with `404`), served with `X-Content-Type-Options: nosniff` and `Cache-Control: no-store`.
  - `GET /api/v1/now-playing.txt`: Bounds `?fmt=` to **160** characters (rejecting duplicates), strips CR (`\r`), LF (`\n`), and NUL (`\0`) from both the template and track metadata to prevent header/log/text-file injection, and performs single-pass token replacement.
  - `GET /api/v1/search`: Bounds `q` to `1..=200` non-control chars, clamps `limit` to `1..=25`, enforces the command rate limiter and a **5 s** timeout, and redacts upstream errors (`502`).
  - `GET /api/v1/diagnostics`: Exposes strictly numeric/redacted engine health metrics (zero paths, usernames, or tokens).
  - `POST /api/v1/commands`: Caps batches at **16** commands, debits the rate limiter atomically for every item (`allow_n`), and validates optional request `id`s (`1..=64` non-control chars).
  - `GET /api/v1/ws`: Defaults to excluding high-frequency `audio_levels` events until explicitly subscribed (`subscribe` capped at 64 event names matching `[a-z0-9_]` or `*`).
- Limits: **32** concurrent connections, **5 s** read/write timeouts, **256 KB** HTTP body, **64 KB** WS frame/message size, **60 commands / sec** rate limit, `Transfer-Encoding` and duplicate security headers rejected.
- `script_api_token` is masked in the UI and automatically redacted by the diagnostic logger.

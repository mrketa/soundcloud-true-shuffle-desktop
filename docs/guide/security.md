# Permissions & Security

Scripts and external tools get broad control over **player features**, while a hard security boundary protects your **SoundCloud account** and your **operating system**.

## Hard Guarantees

- **Zero Credential Access:** The `sc-scripts` crate has **no** dependency on `sc-auth` or the OS keyring. Scripts and Companion API clients can never read `oauth_token`, `oauth_refresh_token`, `datadome`, `sc_session`, `track_authorization`, signed CDN stream URLs, or `script_api_token`.
- **Zero OS Access:** Scripts run in pure-Rust `boa_engine` with `IdleModuleLoader` enabled — no filesystem access, no shell/process spawning, no Node.js modules, no DOM, and no dynamic `import()`.
- **Real-Time Audio & UI Isolation:** Scripts execute strictly on a dedicated background thread (`sc-scripts-vm`). Audio callbacks and the Iced UI thread never run JavaScript.
- **Zero Overhead When Off:** Disabling **Script Engine** immediately terminates `sc-scripts-vm` and clears pending commands. Disabling **Localhost Companion API** closes the TCP listener immediately.

## Permission Keys

Declare the minimal required set in your script header (`// @permissions ...`):

| Permission Key | Grants Access To |
| --- | --- |
| `playback:read` | Read playback state, current track, audio/EQ/crossfade state, DJ state, and theme name. *(Without `queue:read` or `library:read`, `getState()` omits queue/history/library/stats.)* |
| `playback:control` | Play, pause, toggle, next, prev, seek, volume, mute, shuffle, reshuffle, play track/playlist/likes/feed/search/URL. |
| `queue:read` | Read queue tracks, `current_index`, and play history. |
| `queue:write` | Play next, move, remove, clear, reorder (`setOrder`), and `optimizeForDj`. |
| `audio:write` | Toggle/set 5-band EQ & presets, crossfade, auto-level, sleep timer, and output device selection. |
| `library:read` | Read likes, playlists, feed, and listening stats. |
| `dj:speak` | Toggle True DJ, pick DJ archetype, and trigger local AI DJ voice speech (`sc.dj.speak`). |
| `theme:write` | Switch built-in themes, apply custom hex `PaletteOverride`, and reset palette. |
| `ui:actions` | Register sidebar/context-menu actions, register declarative settings, show toasts, and set status badge. |
| `storage` | Persistent per-script JSON key/value store (`sc.storage.*`). |
| `net:fetch` | Synchronous `https://` requests restricted strictly to domains listed in `// @connect`. |

## SHA-256 Permission Re-Approval

Every script receives a deterministic SHA-256 `permissions_fingerprint` computed from its sorted `@permissions` and sorted `@connect` domains. When you enable a script, the player stores `script_id -> fingerprint`. If the script file is later modified to request any new permission or domain, it is automatically paused with **Permissions changed — review and re-enable**.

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
| Select dropdown options | `128` max |
| `queue.setOrder` array length | `10,000` max |
| Log ring buffer | `50` lines per script |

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
- Every HTTP endpoint (including `/api/v1/health`) requires constant-time `Authorization: Bearer <token>` matching the 256-bit hex token.
- `?token=<token>` is accepted **only** on `GET /api/v1/ws` upgrades (for browser/OBS clients that cannot send custom headers).
- Strict `Host` validation (`127.0.0.1:<port>` or `localhost:<port>`) blocks DNS-rebinding attacks.
- Strict `Origin` validation allows only absent, `null`, `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]` (no wildcard `*` CORS).
- Limits: **32** concurrent connections, **5 s** read/write timeouts, **256 KB** HTTP body, **64 KB** WS frame/message size, **60 commands / sec** rate limit, `Transfer-Encoding` and duplicate security headers rejected.
- `script_api_token` is masked in the UI and automatically redacted by the diagnostic logger.

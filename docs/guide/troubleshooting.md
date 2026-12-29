# Troubleshooting & Logs

Quick fixes for common script, Companion API, and playback-diagnostic issues.

## 1. Script Issues

| Symptom | Cause & Fix |
| --- | --- |
| Script does not appear | File must end in `.js`, sit directly inside `scripts/` (not a subfolder or dotfile), and be under **512 KB**. Click **Reload** in **Settings → Scripts & API**. |
| **"Permissions changed — review and re-enable"** | Happens automatically when `// @permissions` or `// @connect` changes (SHA-256 fingerprint). Review the updated list and toggle the script back **ON**. |
| Script halts with a limit error | Infinite loop (**200,000** iterations), Promise microtask loop (**1,000** jobs/turn), or deep recursion (**128** calls). Fix the loop or recursion condition and click **Reload**. |
| `Invalid or reserved shortcut` | Use `Ctrl` or `Alt` (+ optional `Shift`) and one `A-Z`, `0-9`, or `F1`–`F12` key. Reserved combos (`Ctrl+A/B/C/F/K/Q/V/W/X/Y/Z`, `Alt+F4`) are blocked — try `Ctrl+Shift+C` or `Alt+Shift+D`. |
| `sc.net.fetch` fails | Confirm **both** `net:fetch` in `@permissions` and the exact hostname in `@connect`. Only `https://` port `443` to public IPs is allowed (no redirects, no `http://`, max **20 req / 60 s**). |
| `sc.storage.set` rejected | Requires `storage` permission, max `500` keys / `1 MB` JSON, nesting depth `<= 64`, and no sparse/oversized arrays. |

## 2. Companion API Issues

| Status / Symptom | Cause & Fix |
| --- | --- |
| `400 Bad Request` | Invalid JSON payload, `/api/v1/commands` batch `> 16` items, `?fmt=` `> 160` chars, invalid/oversized `?q=` on `/api/v1/search`, or unsupported `Transfer-Encoding` header. |
| `401 Unauthorized` | Missing or wrong token. Copy the current token from **Settings → Scripts & API → Copy Token**. HTTP routes require `Authorization: Bearer <token>`; `?token=` works only on `/api/v1/ws`. |
| `403 Forbidden` | Invalid `Host` or `Origin` header. Connect via `127.0.0.1:<port>` or `localhost:<port>`. Omitted `Origin`, `file://`, and loopback HTTP origins are allowed; **`Origin: null` and external websites are blocked** (`v0.2.5`). |
| `404 Not Found` | Unknown route, missing track/metadata, or `GET /api/v1/artwork/current` when no cover art is cached. |
| `405 Method Not Allowed` | Wrong HTTP verb for an existing route (e.g. `GET` on `/api/v1/command` or `POST` on `/api/v1/state`). |
| `429 Too Many Requests` | Hit either the **60 commands / sec** rate limit (shared across HTTP & WS commands/search) **or** the auth-failure brute-force throttle after repeated `401` attempts. Debounce calls and verify your token. |
| `502` / `503` / `504` | Upstream failure (`502`, redacted), host bridge still starting (`503`), or lookup timeout (`504`: 5 s search, 6 s track/resolve, 8 s metadata). |
| No `audio_levels` on WebSocket | `audio_levels` is opt-in (5 Hz). Send `{ "type": "subscribe", "events": ["audio_levels"] }` (or `["*"]`) after connecting. |
| Port already in use | Another process is bound to `38471`. Stop it or change `script_api_port` in settings. |
| OBS overlay stays blank | Confirm **Localhost Companion API** is enabled, the token matches **Copy Token**, and the URL is `ws://127.0.0.1:38471/api/v1/ws?token=...`. Check browser-source console for `403` if hosted from a sandboxed iframe (`Origin: null`). |

## 3. Logs, Crash Reports & Bug Reports

Rolling privacy-redacted logs (`5 × 2 MB`) are saved under:

::: code-group

```text [Windows]
%LOCALAPPDATA%\sc-desktop-player\logs\
```

```text [macOS]
~/Library/Application Support/sc-desktop-player/logs/
```

```text [Linux]
~/.local/share/sc-desktop-player/logs/
```

```text [Portable Mode]
<app-folder>/data/logs/
```

:::

- **1-click bug report:** Open **Settings → Storage & About → Diagnostics & Logs** and click **Copy Report** (or **Report Bug** to open the GitHub Issue template).
- **Titlebar indicator:** If errors occurred during the session, an exclamation icon (`!`) appears in the title bar with a quick-inspect popover.
- **Automatic redaction:** JWTs, `Authorization` / `Cookie` / `x-datadome-clientid` headers, `oauth_token`, `datadome`, `datadome_cookie`, `refresh_cookies`, `client_id`, `token`, private SoundCloud `/s-<token>` path segments, escaped JSON key/value secrets, signed stream URL parameters, and OS home usernames (including Windows usernames with spaces) are scrubbed automatically.
- **Crash backtraces & sidecars:** Uncaught panics write timestamped `crash-YYYYMMDD-HHMMSS-*.log` files with full backtraces; `stderr` from `sc-login-helper`, the DRM helper, and `sc-dj-voice` is captured into the main log.

# Troubleshooting & Diagnostics

## Script Issues

### Script does not show up
- Make sure the file ends with `.js`, sits directly in the `scripts/` folder (not a subfolder or dotfile), and is under **512 KB**.
- Click **Reload** under **Settings → Scripts & API**.

### "Permissions changed — review and re-enable"
This happens automatically whenever you add/remove a permission in `// @permissions` or a domain in `// @connect`. Verify the updated permissions and flip the toggle back **ON**.

### Script halts with a limit error
- Infinite loops trip the **200,000** loop iteration limit.
- Infinite `Promise.resolve().then(...)` chains trip the **1,000** microtask jobs-per-turn limit.
- Deep recursion trips the **128** call recursion limit.

### `sc.ui.registerHotkey` throws "Invalid or reserved shortcut"
- Shortcuts must include `Ctrl` or `Alt` (plus optional `Shift`) and a single `A-Z`, `0-9`, or `F1`–`F12` key.
- Reserved shortcuts (`Ctrl+A`, `Ctrl+B`, `Ctrl+C`, `Ctrl+F`, `Ctrl+K`, `Ctrl+Q`, `Ctrl+V`, `Ctrl+W`, `Ctrl+X`, `Ctrl+Y`, `Ctrl+Z`, `Alt+F4`) cannot be registered by scripts. Try a shifted combo such as `Ctrl+Shift+C` or `Alt+Shift+D`.

### `sc.net.fetch` returns an error
- Confirm both `net:fetch` is in `// @permissions` **and** the exact hostname is in `// @connect`.
- Only `https://` on port `443` to public IPs is permitted (no `http://`, `localhost`, LAN IPs, or redirects).
- Check the **20 requests / 60 s** rate limit.

## Companion API Issues

| Symptom | Cause & Fix |
| --- | --- |
| `400 Bad Request` | Invalid JSON payload, `/api/v1/commands` batch > 16 items, `?fmt=` > 160 chars, missing/oversized `?q=` on `/api/v1/search`, or unsupported `Transfer-Encoding` header. |
| `401 Unauthorized` | Missing or mismatched token. Copy the current token from **Settings → Scripts & API → Copy Token**. For HTTP (including `/api/v1/artwork/current` and `/api/v1/now-playing.txt`) use `Authorization: Bearer <token>`; `?token=` works only on `/api/v1/ws`. |
| `403 Forbidden` | Invalid `Host` or `Origin` header. Connect via `127.0.0.1:<port>` or `localhost:<port>`. Local HTML files (`file://` / `null`) are allowed; external `https://` sites are blocked. |
| `404 Not Found` | Unknown route, or `GET /api/v1/artwork/current` when no cover art is cached for the active track. |
| `405 Method Not Allowed` | Wrong HTTP verb for an existing endpoint (e.g. `GET` on `/api/v1/command` or `POST` on `/api/v1/state`). |
| `429 Too Many Requests` | Exceeded **60 commands / second** rate limit (shared across `/api/v1/command`, `/api/v1/commands` per command, `/api/v1/search`, and WebSocket commands). Debounce rapid sliders or volume calls. |
| `502` / `503` / `504` on `/api/v1/search`, `/tracks/<id>`, `/resolve`, or `/metadata*` | Upstream failure (`502`, redacted), host bridge not yet active (`503`), or lookup/metadata timeout (`504`: 5 s search, 6 s track/resolve, 8 s metadata). |
| No `audio_levels` events on WebSocket | `audio_levels` is opt-in by default to prevent 5 Hz floods. Send `{ "type": "subscribe", "events": ["audio_levels", ...] }` (or `["*"]`) after connecting. |
| Port already in use | Another process is using port `38471`. Check what is listening locally or change `script_api_port` in settings. |
| OBS overlay shows blank | Enable **Localhost Companion API**, verify the token inside the HTML file matches **Copy Token**, and confirm `ws://127.0.0.1:38471/api/v1/ws?token=...`. |

## Logs, Crash Reports & Bug Reports

SoundCloud True Shuffle Desktop keeps privacy-redacted rolling logs (`5 × 2 MB`) under:

| Platform / Mode | Logs Directory |
| --- | --- |
| **Windows** | `%LOCALAPPDATA%\sc-desktop-player\logs\` |
| **macOS** | `~/Library/Application Support/sc-desktop-player/logs/` |
| **Linux** | `~/.local/share/sc-desktop-player/logs/` |
| **Portable Mode** | `<app-folder>/data/logs/` |

- **One-click bug report:** Open **Settings → Storage & About → Diagnostics & Logs** and click **Copy Report** (or **Report Bug** to open the GitHub Issue template).
- **Automatic redaction:** JWTs, `Authorization`/`Cookie`/`x-datadome-clientid` headers, `oauth_token`, `datadome`, `sc_session`, `script_api_token`, signed stream URL parameters, and OS home usernames (`<USER>`) are automatically scrubbed.
- **Crash backtraces:** Uncaught panics write `crash-YYYYMMDD-HHMMSS.log` with a full backtrace and are included automatically in the next report.
- **Sidecar logs:** Errors from `sc-login-helper`, the DRM WebView helper, and `sc-dj-voice` are captured into the main log file.

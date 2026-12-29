# Localhost Companion API

Control SoundCloud True Shuffle Desktop and receive real-time events from **OBS Studio**, **Stream Deck**, **Twitch bots**, **Python**, or **PowerShell**.

::: info Connection Basics
- **HTTP Base:** `http://127.0.0.1:38471`
- **WebSocket:** `ws://127.0.0.1:38471/api/v1/ws`
- **Enable:** **Settings → Scripts & API → Localhost Companion API** (disabled by default) → **Copy Token**
- **More:** [WebSocket & Live Events →](/api/companion-websocket) · [All 57 Commands →](/api/companion-commands)
:::

## Authentication & Security

- **Bearer token required on every HTTP route** (including `/health`, `/artwork/current`, and `/now-playing.txt`): `Authorization: Bearer YOUR_TOKEN`.
- **WebSocket only:** `/api/v1/ws` also accepts `?token=YOUR_TOKEN` for OBS/browser clients that cannot set custom headers.
- **`Host` header:** Must be `127.0.0.1:<port>` or `localhost:<port>`.
- **`Origin` header (`v0.2.5`):** Allows omitted `Origin`, `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]`. **`Origin: null` is rejected by default** to block sandboxed-iframe CORS/CSWSH bypasses.
- **Brute-force & rate limits:** `401`/`429` responses omit `Access-Control-Allow-Origin`; repeated auth failures trigger exponential `429` backoff; commands/search share **60 req/s** (max **16** commands per batch).

## Quick Test

::: code-group

```bash [curl]
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/now-playing
```

```powershell [PowerShell]
$h = @{ Authorization = "Bearer YOUR_TOKEN" }
Invoke-RestMethod -Uri "http://127.0.0.1:38471/api/v1/now-playing" -Headers $h
```

```python [Python]
import json, urllib.request
req = urllib.request.Request(
    "http://127.0.0.1:38471/api/v1/now-playing",
    headers={"Authorization": "Bearer YOUR_TOKEN"},
)
print(json.loads(urllib.request.urlopen(req, timeout=5).read()))
```

:::

---

## HTTP & WebSocket Endpoints (20)

### Playback, Queue & State
| Method | Path | Returns |
| --- | --- | --- |
| <Badge type="tip" text="GET" /> | `/api/v1/health` | `{ "ok": true, "version": "1" }` |
| <Badge type="tip" text="GET" /> | `/api/v1/state` | Full zero-secret `ScriptStateSnapshot` |
| <Badge type="tip" text="GET" /> | `/api/v1/now-playing` | Compact `{ playing, position_secs, duration_secs, muted, volume, track }` |
| <Badge type="tip" text="GET" /> | `/api/v1/queue` | `{ queue, current_index, history, shuffle_enabled }` |
| <Badge type="tip" text="GET" /> | `/api/v1/library` | `{ likes, playlists, feed }` |
| <Badge type="tip" text="GET" /> | `/api/v1/stats` | `{ total_plays, total_played_ms, unique_tracks }` |

### Library, Search & Metadata Enrichment
| Method | Path | Returns |
| --- | --- | --- |
| <Badge type="tip" text="GET" /> | `/api/v1/tracks/<id>` | Live full `ScriptTrackInfo` (`404` if missing, `6 s` timeout) |
| <Badge type="tip" text="GET" /> | `/api/v1/resolve?url=<url>` | Resolves HTTPS SoundCloud URL (`400` invalid host, cap 100 tracks, `6 s` timeout) |
| <Badge type="tip" text="GET" /> | `/api/v1/search?q=<q>&limit=<n>` | Live SoundCloud search (`q` 1–200 chars, `limit` 1–25, `5 s` timeout) |
| <Badge type="tip" text="GET" /> | `/api/v1/metadata/current?lyrics=0\|1` | Active track enrichment via iTunes + LRCLIB (album, year, 600 px cover, plain & synced lyrics, `8 s` timeout) |
| <Badge type="tip" text="GET" /> | `/api/v1/metadata?artist=<a>&title=<t>&duration=<s>&lyrics=0\|1` | Arbitrary track enrichment (`title` 1–200 chars, `lyrics` defaults to `1`) |

### Media, Waveform & Plaintext Outputs
| Method | Path | Returns |
| --- | --- | --- |
| <Badge type="tip" text="GET" /> | `/api/v1/waveform` | `{ track_id, samples: number[] }` |
| <Badge type="tip" text="GET" /> | `/api/v1/levels` | Live post-EQ `ScriptAudioLevels` (`peak_*`, `rms_*`, `integrated_lufs`, `auto_level_gain_db`) |
| <Badge type="tip" text="GET" /> | `/api/v1/artwork/current` | Cached cover bytes (`image/jpeg`, `image/png`, or `image/webp`; `404` if none) |
| <Badge type="tip" text="GET" /> | `/api/v1/now-playing.txt` | `text/plain` string; default `"{artist} — {title}"`, custom `?fmt=` (max 160 chars) |

### Commands, Diagnostics, Spec & WebSocket
| Method | Path | Returns |
| --- | --- | --- |
| <Badge type="warning" text="POST" /> | `/api/v1/command` | Execute one `ScriptCommand` JSON object → `{ "ok": true }` |
| <Badge type="warning" text="POST" /> | `/api/v1/commands` | Execute batch array of up to **16** commands → `{ "ok": true, "results": [...] }` |
| <Badge type="tip" text="GET" /> | `/api/v1/diagnostics` | Redacted numeric engine health metrics |
| <Badge type="tip" text="GET" /> | `/api/v1/spec` | `{ "dts": "...", "companion_api_doc": "..." }` |
| <Badge type="info" text="WS" /> | `/api/v1/ws` | Live event stream & command channel — see [WebSocket & Live Events](/api/companion-websocket) |

---

## Key Endpoint Notes & Sample Payloads

### Plaintext Template (`/api/v1/now-playing.txt`)
Supports single-pass placeholders `{artist}`, `{title}`, `{genre}`, and `{status}` (`"playing"`, `"paused"`, `"idle"`). CR (`\r`), LF (`\n`), and NUL (`\0`) are stripped automatically from both templates and metadata.

### Local Cover Art (`/api/v1/artwork/current`)
Because HTTP routes require `Authorization: Bearer`, browser overlays should load cover art with `fetch(..., { headers: { Authorization: "Bearer ..." } })` and assign `URL.createObjectURL(blob)` to `<img>`.

::: details Sample: `GET /api/v1/diagnostics`
```json
{
  "app_version": "0.2.5",
  "active_backend": "native",
  "sample_rate": 48000,
  "underruns": 0,
  "stream_errors": 0,
  "crossfades_completed": 12,
  "warn_count": 0,
  "error_count": 0
}
```
:::

::: details Sample: `POST /api/v1/commands` (Batch with Optional `id`)
Request (max 16 items, atomic rate-limit debit across all items; optional `id` 1–64 non-control chars):
```json
[
  { "id": "eq-on", "cmd": "set_eq_enabled", "enabled": true },
  { "id": "eq-preset", "cmd": "set_eq_preset", "name": "Late Night" }
]
```
Response (`200 OK` — failed items return `{ "ok": false, "error": "..." }` without aborting valid siblings):
```json
{
  "ok": true,
  "results": [
    { "id": "eq-on", "ok": true },
    { "id": "eq-preset", "ok": true }
  ]
}
```
:::

# OBS Overlays & Bots

Enable **Settings → Scripts & API → Localhost Companion API** and grab your token with **Copy Token**.

::: info Local HTML & `Origin` Header (`v0.2.5`)
Omitted `Origin`, `file://` (OBS *Local file* Browser Sources), and loopback origins (`http://127.0.0.1[:port]` / `http://localhost[:port]`) are allowed. **`Origin: null` is rejected by default** — do not load overlays inside sandboxed iframes or `data:` URLs.
:::

## Integration Directory

| # | Integration | Uses | Size / Setup |
| --- | --- | --- | --- |
| 1 | [Now-Playing Card](#_1-now-playing-card) | WebSocket `track_changed` / `track_progress` | OBS Browser Source `460 × 104` |
| 2 | [Waveform + Cover + VU Meter](#_2-waveform-local-cover-vu-meter) | `/artwork/current`, `/waveform`, `audio_levels` | OBS Browser Source `520 × 124` |
| 3 | [AI DJ Live Subtitles](#_3-ai-dj-live-subtitles) | WebSocket `dj_spoke` | OBS Browser Source `900 × 120` |
| 4 | [Plaintext, Search & Batch](#_4-plaintext-search-batch-commands) | `/now-playing.txt`, `/search`, `/commands` | curl / PowerShell / Python |
| 5 | [Live Metadata & Synced Lyrics](#_5-live-metadata-synced-lyrics) | `/now-playing`, `/metadata/current`, `/tracks`, `/resolve` | curl / Python |

---

## 1. Now-Playing Card

Minimal transparent dark card with artwork, title, artist, progress bar, and auto-reconnect. Save as `now-playing.html`, replace `YOUR_TOKEN`, and add in OBS as a **Browser Source** (`460 × 104`, check *Local file*).

::: details Full HTML file (`now-playing.html`)
```html
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body {
      background: transparent;
      font-family: Inter, system-ui, -apple-system, sans-serif;
      color: #f5f5f5;
      overflow: hidden;
    }
    .card {
      display: flex;
      align-items: center;
      gap: 12px;
      width: 440px;
      padding: 10px 14px;
      border-radius: 12px;
      background: rgba(17, 17, 17, 0.92);
      border: 1px solid rgba(255, 255, 255, 0.08);
      transition: opacity 0.25s ease;
    }
    .card.hidden { opacity: 0; }
    img {
      width: 58px;
      height: 58px;
      border-radius: 8px;
      object-fit: cover;
      background: #1c1c1c;
      flex-shrink: 0;
    }
    .meta { min-width: 0; flex: 1; }
    .title {
      font-size: 14px;
      font-weight: 600;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .artist {
      font-size: 12px;
      color: #9e9e9e;
      margin-top: 2px;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .bar {
      height: 3px;
      background: rgba(255, 255, 255, 0.12);
      border-radius: 2px;
      margin-top: 8px;
      overflow: hidden;
    }
    .fill {
      height: 100%;
      width: 0%;
      background: #ff5500;
      transition: width 0.25s linear;
    }
  </style>
</head>
<body>
  <div id="card" class="card hidden">
    <img id="art" alt="" />
    <div class="meta">
      <div id="title" class="title"></div>
      <div id="artist" class="artist"></div>
      <div class="bar"><div id="fill" class="fill"></div></div>
    </div>
  </div>
  <script>
    const TOKEN = "YOUR_TOKEN";
    const WS_URL = `ws://127.0.0.1:38471/api/v1/ws?token=${encodeURIComponent(TOKEN)}`;
    const card = document.getElementById("card");
    const art = document.getElementById("art");
    const title = document.getElementById("title");
    const artist = document.getElementById("artist");
    const fill = document.getElementById("fill");

    function renderTrack(track) {
      if (!track) {
        card.classList.add("hidden");
        return;
      }
      title.textContent = track.title || "";
      artist.textContent = track.artist || "";
      if (track.artwork_url) art.src = track.artwork_url;
      card.classList.remove("hidden");
    }

    function renderProgress(pos, dur) {
      const pct = dur > 0 ? Math.min(100, Math.max(0, (pos / dur) * 100)) : 0;
      fill.style.width = `${pct.toFixed(1)}%`;
    }

    function connect() {
      const ws = new WebSocket(WS_URL);
      ws.onmessage = (evt) => {
        const msg = JSON.parse(evt.data);
        if (msg.type === "hello") {
          renderTrack(msg.state.current_track);
          renderProgress(msg.state.position_secs, msg.state.duration_secs);
        } else if (msg.type === "event") {
          const { event, data } = msg.payload;
          if (event === "track_changed") renderTrack(data.track);
          if (event === "track_progress") renderProgress(data.position_secs, data.duration_secs);
        }
      };
      ws.onclose = () => setTimeout(connect, 2000);
      ws.onerror = () => ws.close();
    }
    connect();
  </script>
</body>
</html>
```
:::

## 2. Waveform + Local Cover + VU Meter

Fetches cached cover art from `GET /api/v1/artwork/current` (no external CDN requests in OBS), renders the track waveform from `GET /api/v1/waveform`, and opts into 5 Hz stereo `audio_levels`. Add as an OBS **Browser Source** (`520 × 124`, *Local file*).

::: details Full HTML file (`obs-waveform-cover.html`)
```html
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body {
      background: transparent;
      font-family: Inter, system-ui, -apple-system, sans-serif;
      color: #f5f5f5;
      overflow: hidden;
    }
    .card {
      display: flex;
      align-items: center;
      gap: 14px;
      width: 500px;
      padding: 12px 14px;
      border-radius: 12px;
      background: rgba(14, 14, 14, 0.94);
      border: 1px solid rgba(255, 255, 255, 0.08);
      transition: opacity 0.25s ease;
    }
    .card.hidden { opacity: 0; }
    .cover {
      width: 72px;
      height: 72px;
      border-radius: 8px;
      object-fit: cover;
      background: #1c1c1c;
      flex-shrink: 0;
    }
    .meta { min-width: 0; flex: 1; }
    .title { font-size: 14px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    .artist { font-size: 12px; color: #a0a0a0; margin-top: 2px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
    canvas { display: block; width: 100%; height: 28px; margin-top: 8px; }
    .meters { display: flex; flex-direction: column; gap: 4px; width: 10px; height: 72px; justify-content: flex-end; }
    .vu { width: 10px; height: 100%; background: rgba(255, 255, 255, 0.08); border-radius: 3px; display: flex; align-items: flex-end; overflow: hidden; }
    .vu-fill { width: 100%; height: 0%; background: linear-gradient(to top, #ff5500, #ff9966); transition: height 0.12s ease-out; }
  </style>
</head>
<body>
  <div id="card" class="card hidden">
    <img id="cover" class="cover" alt="" />
    <div class="meta">
      <div id="title" class="title"></div>
      <div id="artist" class="artist"></div>
      <canvas id="wave" width="350" height="28"></canvas>
    </div>
    <div class="meters">
      <div class="vu"><div id="vu-l" class="vu-fill"></div></div>
    </div>
    <div class="meters">
      <div class="vu"><div id="vu-r" class="vu-fill"></div></div>
    </div>
  </div>
  <script>
    const BASE = "http://127.0.0.1:38471";
    const TOKEN = "YOUR_TOKEN";
    const AUTH = { Authorization: `Bearer ${TOKEN}` };

    const card = document.getElementById("card");
    const cover = document.getElementById("cover");
    const titleEl = document.getElementById("title");
    const artistEl = document.getElementById("artist");
    const vuL = document.getElementById("vu-l");
    const vuR = document.getElementById("vu-r");
    const canvas = document.getElementById("wave");
    const ctx = canvas.getContext("2d");

    let samples = [];
    let progress = 0;
    let coverObjectUrl = null;

    function drawWaveform() {
      const w = canvas.width, h = canvas.height;
      ctx.clearRect(0, 0, w, h);
      const bars = samples.length ? Math.min(samples.length, 70) : 70;
      const step = samples.length ? samples.length / bars : 1;
      const barW = w / bars;
      for (let i = 0; i < bars; i++) {
        const amp = samples.length ? Math.max(0.08, samples[Math.floor(i * step)] || 0) : 0.12;
        const barH = amp * (h - 2);
        const x = i * barW;
        const ratio = i / bars;
        ctx.fillStyle = ratio <= progress ? "#ff5500" : "rgba(255,255,255,0.22)";
        ctx.fillRect(x + 1, h - barH, Math.max(1, barW - 2), barH);
      }
    }

    async function loadCoverAndWaveform(track) {
      if (!track) {
        card.classList.add("hidden");
        return;
      }
      titleEl.textContent = track.title || "";
      artistEl.textContent = track.artist || "";
      card.classList.remove("hidden");

      try {
        const artRes = await fetch(`${BASE}/api/v1/artwork/current`, { headers: AUTH });
        if (artRes.ok) {
          const blob = await artRes.blob();
          if (coverObjectUrl) URL.revokeObjectURL(coverObjectUrl);
          coverObjectUrl = URL.createObjectURL(blob);
          cover.src = coverObjectUrl;
        } else if (track.artwork_url) {
          cover.src = track.artwork_url;
        }
      } catch (_) {}

      try {
        const wfRes = await fetch(`${BASE}/api/v1/waveform`, { headers: AUTH });
        if (wfRes.ok) {
          const data = await wfRes.json();
          samples = Array.isArray(data.samples) ? data.samples : [];
          drawWaveform();
        }
      } catch (_) {}
    }

    function connect() {
      const ws = new WebSocket(`ws://127.0.0.1:38471/api/v1/ws?token=${encodeURIComponent(TOKEN)}`);
      ws.onopen = () => {
        ws.send(JSON.stringify({
          type: "subscribe",
          events: ["track_changed", "track_progress", "audio_levels"],
        }));
      };
      ws.onmessage = (evt) => {
        const msg = JSON.parse(evt.data);
        if (msg.type === "hello") {
          samples = Array.isArray(msg.state.waveform) ? msg.state.waveform : [];
          progress = msg.state.duration_secs > 0 ? msg.state.position_secs / msg.state.duration_secs : 0;
          loadCoverAndWaveform(msg.state.current_track);
          drawWaveform();
        } else if (msg.type === "event") {
          const { event, data } = msg.payload;
          if (event === "track_changed") {
            progress = 0;
            loadCoverAndWaveform(data.track);
          } else if (event === "track_progress") {
            progress = data.duration_secs > 0 ? Math.min(1, data.position_secs / data.duration_secs) : 0;
            drawWaveform();
          } else if (event === "audio_levels" && data.levels) {
            vuL.style.height = `${Math.round(Math.min(1, data.levels.peak_left) * 100)}%`;
            vuR.style.height = `${Math.round(Math.min(1, data.levels.peak_right) * 100)}%`;
          }
        }
      };
      ws.onclose = () => setTimeout(connect, 2000);
      ws.onerror = () => ws.close();
    }
    connect();
  </script>
</body>
</html>
```
:::

## 3. AI DJ Live Subtitles

Subscribes strictly to `dj_spoke` events and renders lower-third captions whenever the local AI DJ speaks. Add as an OBS **Browser Source** (`900 × 120`, *Local file*).

::: details Full HTML file (`obs-dj-subtitles.html`)
```html
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body {
      background: transparent;
      font-family: Inter, system-ui, -apple-system, sans-serif;
      display: flex;
      justify-content: center;
      align-items: flex-end;
      height: 100vh;
      padding: 16px;
      overflow: hidden;
    }
    .caption {
      max-width: 840px;
      padding: 10px 18px;
      border-radius: 10px;
      background: rgba(12, 12, 12, 0.92);
      border: 1px solid rgba(255, 85, 0, 0.35);
      color: #f5f5f5;
      font-size: 16px;
      line-height: 1.4;
      opacity: 0;
      transform: translateY(8px);
      transition: opacity 0.25s ease, transform 0.25s ease;
    }
    .caption.visible { opacity: 1; transform: translateY(0); }
    .tag { color: #ff5500; font-weight: 700; margin-right: 8px; font-size: 13px; text-transform: uppercase; letter-spacing: 0.04em; }
  </style>
</head>
<body>
  <div id="caption" class="caption"><span class="tag">AI DJ</span><span id="line"></span></div>
  <script>
    const TOKEN = "YOUR_TOKEN";
    const box = document.getElementById("caption");
    const line = document.getElementById("line");
    let hideTimer = null;

    function showCaption(text) {
      line.textContent = text;
      box.classList.add("visible");
      clearTimeout(hideTimer);
      const durationMs = Math.min(12000, Math.max(4000, text.length * 65));
      hideTimer = setTimeout(() => box.classList.remove("visible"), durationMs);
    }

    function connect() {
      const ws = new WebSocket(`ws://127.0.0.1:38471/api/v1/ws?token=${encodeURIComponent(TOKEN)}`);
      ws.onopen = () => {
        ws.send(JSON.stringify({ type: "subscribe", events: ["dj_spoke"] }));
      };
      ws.onmessage = (evt) => {
        const msg = JSON.parse(evt.data);
        if (msg.type === "event" && msg.payload.event === "dj_spoke") {
          const text = msg.payload.data && msg.payload.data.text;
          if (text) showCaption(text);
        }
      };
      ws.onclose = () => setTimeout(connect, 2000);
      ws.onerror = () => ws.close();
    }
    connect();
  </script>
</body>
</html>
```
:::

## 4. Plaintext, Search & Batch Commands

Feed OBS **Text (GDI+)** sources, Streamer.bot, Twitch `!song` commands, or Stream Deck buttons:

::: code-group

```bash [curl]
# Default plaintext ("Artist — Title", empty when idle)
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/now-playing.txt

# Custom format string ({artist}, {title}, {genre}, {status})
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  "http://127.0.0.1:38471/api/v1/now-playing.txt?fmt=%5B%7Bstatus%7D%5D%20%7Bartist%7D%20-%20%7Btitle%7D"

# Live SoundCloud search (limit 1..=25)
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  "http://127.0.0.1:38471/api/v1/search?q=synthwave&limit=5"

# Batch up to 16 commands atomically
curl -sS -X POST \
  -H "Authorization: Bearer YOUR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '[{"id":"1","cmd":"set_eq_enabled","enabled":true},{"id":"2","cmd":"set_eq_preset","name":"Late Night"}]' \
  http://127.0.0.1:38471/api/v1/commands
```

```powershell [PowerShell]
$headers = @{ Authorization = "Bearer YOUR_TOKEN" }

# Toggle play/pause
Invoke-RestMethod -Method Post `
  -Uri "http://127.0.0.1:38471/api/v1/command" `
  -Headers $headers `
  -ContentType "application/json" `
  -Body '{"cmd":"toggle_play_pause"}'

# Sync plaintext file for OBS Text (GDI+)
$line = Invoke-RestMethod `
  -Uri "http://127.0.0.1:38471/api/v1/now-playing.txt?fmt={artist} - {title} [{status}]" `
  -Headers $headers
Set-Content -Path "$env:TEMP\now-playing.txt" -Value $line -Encoding UTF8
```

```python [Python (stdlib)]
import json, urllib.parse, urllib.request

BASE = "http://127.0.0.1:38471"
TOKEN = "YOUR_TOKEN"
HEADERS = {"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"}

def get_json(path: str):
    req = urllib.request.Request(f"{BASE}{path}", headers=HEADERS)
    with urllib.request.urlopen(req, timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))

def get_now_playing_text(fmt: str = "{artist} — {title} ({status})") -> str:
    qs = urllib.parse.urlencode({"fmt": fmt})
    req = urllib.request.Request(f"{BASE}/api/v1/now-playing.txt?{qs}", headers=HEADERS)
    with urllib.request.urlopen(req, timeout=5) as resp:
        return resp.read().decode("utf-8")

def send_batch(commands: list[dict]):
    req = urllib.request.Request(
        f"{BASE}/api/v1/commands",
        data=json.dumps(commands).encode("utf-8"),
        headers=HEADERS,
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))

print("Now playing:", get_now_playing_text())
print("Diagnostics:", get_json("/api/v1/diagnostics"))
print(send_batch([
    {"id": "toast", "cmd": "show_toast", "message": "Connected from Python"},
    {"id": "badge", "cmd": "set_status_badge", "text": "PY"},
]))
```

:::

## 5. Live Metadata & Synced Lyrics

Fetch clean track metadata, album/year, 600 px cover art, and LRC-parsed synced lyrics without external API keys:

::: code-group

```bash [curl]
curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/now-playing

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/metadata/current

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  http://127.0.0.1:38471/api/v1/tracks/123456789

curl -sS -H "Authorization: Bearer YOUR_TOKEN" \
  "http://127.0.0.1:38471/api/v1/resolve?url=https%3A%2F%2Fsoundcloud.com%2Fartist%2Ftrack"
```

```python [Python Ticker]
np = get_json("/api/v1/now-playing")
meta = get_json("/api/v1/metadata/current?lyrics=1")
pos = np.get("position_secs", 0.0)
lines = meta.get("synced_lyrics", [])
active = ""
for entry in lines:
    if entry["time_secs"] <= pos:
        active = entry["text"]
    else:
        break
print(f"{meta.get('matched_artist') or meta['query_artist']} — {meta.get('matched_title') or meta['query_title']}")
print("Album:", meta.get("album"), meta.get("release_year"))
print("Current line:", active or ("(Instrumental)" if meta.get("instrumental") else "(No synced lyrics)"))
```

:::

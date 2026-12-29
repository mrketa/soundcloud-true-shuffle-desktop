# OBS Overlay & External Bots

Enable **Settings → Scripts & API → Localhost Companion API** and copy your token with **Copy Token**.

## 1. Standalone OBS Now-Playing Overlay

Save this as `now-playing.html`, replace `YOUR_TOKEN`, and add it in OBS Studio as a **Browser Source** (recommended: `460 × 104`, check *Local file*).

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

## 2. Python Remote / Event Listener

Zero external deps for polling/control (or add `websockets` for live push events):

```python
import json, urllib.request

BASE = "http://127.0.0.1:38471"
TOKEN = "YOUR_TOKEN"
HEADERS = {"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"}

def get_state():
    req = urllib.request.Request(f"{BASE}/api/v1/state", headers=HEADERS)
    with urllib.request.urlopen(req, timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))

def send_cmd(payload: dict):
    req = urllib.request.Request(
        f"{BASE}/api/v1/command",
        data=json.dumps(payload).encode("utf-8"),
        headers=HEADERS,
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=5) as resp:
        return json.loads(resp.read().decode("utf-8"))

state = get_state()
cur = state.get("current_track")
print("Now playing:", f"{cur['artist']} — {cur['title']}" if cur else "Nothing")
send_cmd({"cmd": "show_toast", "message": "Connected from Python"})
```

## 3. curl & PowerShell (Stream Deck / Hotkeys)

### curl
```bash
# Get current track
curl -sS -H "Authorization: Bearer YOUR_TOKEN" http://127.0.0.1:38471/api/v1/state

# Skip to next track
curl -sS -X POST \
  -H "Authorization: Bearer YOUR_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"cmd":"next"}' \
  http://127.0.0.1:38471/api/v1/command
```

### Windows PowerShell
```powershell
$headers = @{ Authorization = "Bearer YOUR_TOKEN" }
Invoke-RestMethod -Method Post `
  -Uri "http://127.0.0.1:38471/api/v1/command" `
  -Headers $headers `
  -ContentType "application/json" `
  -Body '{"cmd":"toggle_play_pause"}'
```

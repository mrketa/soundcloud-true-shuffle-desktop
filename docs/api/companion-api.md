# Localhost Companion API

Control SoundCloud True Shuffle Desktop and receive real-time events from **OBS Studio**, **Stream Deck**, **Twitch bots**, **Python**, **PowerShell**, or any local tool.

- **Default bind address:** `http://127.0.0.1:38471`
- **WebSocket endpoint:** `ws://127.0.0.1:38471/api/v1/ws`
- **Default state:** Disabled (enable in **Settings → Scripts & API → Localhost Companion API**)

## Authentication & Security Headers

Every HTTP endpoint — including `/api/v1/health` — requires the 256-bit Bearer token shown (masked) in Settings:

```http
Authorization: Bearer YOUR_TOKEN
```

- **WebSocket only:** `/api/v1/ws` also accepts `?token=YOUR_TOKEN` for browser/OBS clients that cannot set custom headers. Normal HTTP routes do **not** accept `?token=`.
- **Host header:** Must match `127.0.0.1:<port>` or `localhost:<port>`.
- **Origin header:** If present, only `null`, `file://`, `http://127.0.0.1[:port]`, and `http://localhost[:port]` are allowed.
- **Limits:** 32 concurrent connections, 5 s read/write timeout, 256 KB HTTP body, 64 KB WS frame/message size, **60 commands / sec** rate limit.

## HTTP Endpoints

| Method | Path | Response |
| --- | --- | --- |
| `GET` | `/api/v1/health` | `{ "ok": true, "version": "1" }` |
| `GET` | `/api/v1/state` | Full zero-secret `ScriptStateSnapshot` JSON |
| `GET` | `/api/v1/queue` | `{ "queue": [...], "current_index": ..., "history": [...], "shuffle_enabled": ... }` |
| `GET` | `/api/v1/library` | `{ "likes": [...], "playlists": [...], "feed": [...] }` |
| `GET` | `/api/v1/stats` | `{ "total_plays": ..., "total_played_ms": ..., "unique_tracks": ... }` |
| `GET` | `/api/v1/spec` | `{ "dts": "...", "companion_api_doc": "..." }` |
| `POST` | `/api/v1/command` | Body: `ScriptCommand` JSON (`{ "cmd": "..." }`). Returns `{ "ok": true }`. |
| `GET` | `/api/v1/ws` | WebSocket upgrade (real-time events + commands). |

## WebSocket Protocol

1. **On connect**, the server immediately sends:
   ```json
   { "type": "hello", "state": { "...": "ScriptStateSnapshot" } }
   ```
2. **On every player event**, the server broadcasts:
   ```json
   {
     "type": "event",
     "payload": {
       "event": "track_changed",
       "data": { "track": { "id": 123, "title": "...", "artist": "..." } }
     }
   }
   ```
3. **To execute a command**, send any `ScriptCommand` JSON text frame. The server replies with:
   ```json
   { "type": "ack", "ok": true }
   ```
   or on invalid JSON / rate limit:
   ```json
   { "type": "error", "message": "..." }
   ```

---

## Complete `ScriptCommand` JSON Reference (All 37 Commands)

### Transport & Playback
| Command | JSON Payload |
| --- | --- |
| Play | `{ "cmd": "play" }` |
| Pause | `{ "cmd": "pause" }` |
| Toggle Play/Pause | `{ "cmd": "toggle_play_pause" }` |
| Next | `{ "cmd": "next" }` |
| Previous | `{ "cmd": "prev" }` |
| Seek | `{ "cmd": "seek", "position_secs": 42.5 }` |
| Set Volume | `{ "cmd": "set_volume", "volume": 0.65 }` |
| Set Muted | `{ "cmd": "set_muted", "muted": true }` |
| Set Shuffle | `{ "cmd": "set_shuffle", "enabled": true }` |
| Reshuffle | `{ "cmd": "reshuffle" }` |
| Play Track | `{ "cmd": "play_track", "track_id": 123456 }` |
| Play Playlist | `{ "cmd": "play_playlist", "playlist_id": 789, "shuffle": true }` |
| Play Likes | `{ "cmd": "play_likes", "shuffle": true }` |
| Play Feed | `{ "cmd": "play_feed", "shuffle": false }` |
| Search & Play | `{ "cmd": "search_and_play", "query": "synthwave" }` |
| Play URL | `{ "cmd": "play_url", "url": "https://soundcloud.com/..." }` |

### Queue
| Command | JSON Payload |
| --- | --- |
| Play Next | `{ "cmd": "queue_play_next", "track_id": 123456 }` |
| Move Slot | `{ "cmd": "queue_move", "from": 5, "to": 1 }` |
| Remove Slot | `{ "cmd": "queue_remove", "index": 3 }` |
| Clear Queue | `{ "cmd": "queue_clear" }` |
| Set Order | `{ "cmd": "queue_set_order", "track_ids": [1, 2, 3] }` |
| Optimize for DJ | `{ "cmd": "queue_optimize_for_dj" }` |

### Audio Studio
| Command | JSON Payload |
| --- | --- |
| Set EQ Enabled | `{ "cmd": "set_eq_enabled", "enabled": true }` |
| Set EQ Bands | `{ "cmd": "set_eq_bands", "bands_db": [3.0, 1.5, 0.0, 0.5, 1.0] }` |
| Set EQ Preset | `{ "cmd": "set_eq_preset", "name": "Late Night" }` |
| Set Crossfade | `{ "cmd": "set_crossfade", "enabled": true, "duration_secs": 4.0 }` |
| Set Auto-Level | `{ "cmd": "set_auto_level", "enabled": true }` |
| Set Sleep Timer | `{ "cmd": "set_sleep_timer", "minutes": 30 }` *(or `null`)* |
| Select Output Device | `{ "cmd": "select_output_device", "name": "Headphones" }` *(or `null`)* |

### True DJ & Voice
| Command | JSON Payload |
| --- | --- |
| Set DJ Enabled | `{ "cmd": "set_dj_enabled", "enabled": true }` |
| Set DJ Archetype | `{ "cmd": "set_dj_archetype", "archetype": "Deep Flow" }` |
| Speak | `{ "cmd": "dj_speak", "text": "Coming up next!", "voice": "af_heart" }` *(`voice` optional)* |

### Theme & UI
| Command | JSON Payload |
| --- | --- |
| Set Theme | `{ "cmd": "set_theme", "theme": "Catppuccin Mocha" }` |
| Set Custom Palette | `{ "cmd": "set_custom_palette", "bg_base": "#090909", "accent": "#ff5500" }` |
| Reset Palette | `{ "cmd": "reset_palette" }` |
| Show Toast | `{ "cmd": "show_toast", "message": "Hello from OBS!" }` |
| Set Status Badge | `{ "cmd": "set_status_badge", "text": "LIVE" }` *(or `null`)* |

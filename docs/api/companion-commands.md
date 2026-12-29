# Command Reference (All 57 Commands)

Every `ScriptCommand` JSON payload works identically across:
- **`POST /api/v1/command`** — single command object
- **`POST /api/v1/commands`** — batch array (up to **16** items, optional `"id"` per item)
- **`ws://127.0.0.1:38471/api/v1/ws`** — text frame (optional `"id"`)

Back to [Overview & HTTP Endpoints](/api/companion-api).

---

## Transport & Playback (16)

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

## Queue (9)

| Command | JSON Payload |
| --- | --- |
| Play Next | `{ "cmd": "queue_play_next", "track_id": 123456 }` |
| Append Tracks | `{ "cmd": "queue_append", "track_ids": [123456, 789012] }` |
| Merge Playlist | `{ "cmd": "queue_merge_playlist", "playlist_id": 789 }` |
| Jump to Index | `{ "cmd": "queue_jump_to", "index": 4 }` |
| Move Slot | `{ "cmd": "queue_move", "from": 5, "to": 1 }` |
| Remove Slot | `{ "cmd": "queue_remove", "index": 3 }` |
| Clear Queue | `{ "cmd": "queue_clear" }` |
| Set Order | `{ "cmd": "queue_set_order", "track_ids": [1, 2, 3] }` |
| Optimize for DJ | `{ "cmd": "queue_optimize_for_dj" }` |

## Library (5)

| Command | JSON Payload |
| --- | --- |
| Search Library / SoundCloud | `{ "cmd": "library_search", "request_id": "req-1", "query": "synthwave", "limit": 10 }` *(`limit` optional)* |
| Load Playlist Tracks | `{ "cmd": "library_load_playlist", "playlist_id": 789 }` |
| Get Full Track Info | `{ "cmd": "library_get_track", "request_id": "req-2", "track_id": 123456 }` |
| Resolve SoundCloud URL | `{ "cmd": "library_resolve_url", "request_id": "req-3", "url": "https://soundcloud.com/artist/track" }` |
| Fetch Metadata & Lyrics | `{ "cmd": "library_fetch_metadata", "request_id": "req-4", "track_id": 123456, "artist": "Artist", "title": "Title", "duration_secs": 215, "include_lyrics": true }` *(optional fields fall back to active track)* |

## Audio Studio (9)

| Command | JSON Payload |
| --- | --- |
| Set EQ Enabled | `{ "cmd": "set_eq_enabled", "enabled": true }` |
| Set EQ Bands | `{ "cmd": "set_eq_bands", "bands_db": [3.0, 1.5, 0.0, 0.5, 1.0] }` |
| Set EQ Preset | `{ "cmd": "set_eq_preset", "name": "Late Night" }` |
| Save Custom EQ Preset | `{ "cmd": "save_eq_preset", "name": "Club", "bands_db": [3.5, 1.5, 0.0, 1.0, 2.0] }` |
| Set Crossfade | `{ "cmd": "set_crossfade", "enabled": true, "duration_secs": 4.0 }` |
| Set Crossfade (Advanced) | `{ "cmd": "set_crossfade_advanced", "enabled": true, "duration_secs": 6.0, "curve": "Smooth", "split_enabled": true, "fade_in_secs": 4.0, "fade_out_secs": 6.0 }` *(all fields optional)* |
| Set Auto-Level | `{ "cmd": "set_auto_level", "enabled": true }` |
| Set Sleep Timer | `{ "cmd": "set_sleep_timer", "minutes": 30 }` *(or `null`)* |
| Select Output Device | `{ "cmd": "select_output_device", "name": "Headphones" }` *(or `null`)* |

## True DJ & Voice (7)

| Command | JSON Payload |
| --- | --- |
| Set DJ Enabled | `{ "cmd": "set_dj_enabled", "enabled": true }` |
| Set DJ Archetype | `{ "cmd": "set_dj_archetype", "archetype": "Deep Flow" }` |
| Speak | `{ "cmd": "dj_speak", "text": "Coming up next!", "voice": "af_heart" }` *(`voice` optional)* |
| Expand Queue | `{ "cmd": "dj_expand_queue" }` |
| Set Voice Enabled | `{ "cmd": "set_dj_voice_enabled", "enabled": true }` |
| Set Talk Frequency | `{ "cmd": "set_dj_talk_frequency", "frequency": "Relaxed" }` *(`"Every set"`, `"Relaxed"`, `"Minimal"`)* |
| Set Voice Volume | `{ "cmd": "set_dj_voice_volume", "volume": 0.9 }` *(clamped `0.20..1.40`)* |

## Theme & UI (11)

| Command | JSON Payload |
| --- | --- |
| Set Theme | `{ "cmd": "set_theme", "theme": "Catppuccin Mocha" }` |
| Set Custom Palette | `{ "cmd": "set_custom_palette", "bg_base": "#090909", "accent": "#ff5500" }` |
| Reset Palette | `{ "cmd": "reset_palette" }` |
| Show Toast | `{ "cmd": "show_toast", "message": "Hello from OBS!" }` |
| Set Status Badge | `{ "cmd": "set_status_badge", "text": "LIVE" }` *(or `null`)* |
| Copy to Clipboard | `{ "cmd": "copy_to_clipboard", "text": "Artist — Title" }` *(write-only, max 16 KB)* |
| Navigate View | `{ "cmd": "navigate", "target": "studio" }` *(`"likes"`, `"feed"`, `"studio"`, `"stats"`, `"settings"`, `"search"`, `"playlist:<id>"`)* |
| Toggle Mini-Player | `{ "cmd": "toggle_mini_player" }` |
| Set Mini-Player | `{ "cmd": "set_mini_player", "open": true }` |
| Toggle Queue Panel | `{ "cmd": "toggle_queue_panel" }` |
| Set Queue Panel | `{ "cmd": "set_queue_panel", "open": false }` |

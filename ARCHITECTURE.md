# Architecture Decisions — SoundCloud True Shuffle Desktop

## Locked-In Decisions

1. **App Name & Repository:** `SoundCloud True Shuffle Desktop` (`soundcloud-true-shuffle-desktop`).
   - Completely separate from the browser extension repo (`soundcloud-true-shuffle`, kept on `v6.4.4`).
2. **UI Toolkit (Phase 3+):** **`iced`** (100% Rust, MIT license, Elm/MVU architecture, custom widget control for waveform scrubbers, virtualized queues, and Bézier crossfade editor; GPU surface can be dropped while minimized to system tray).
3. **Write Strategy (v1 — Option B):** Normal playback and all authenticated Reads run 100% natively in Rust (`0 MB` WebView2). For user-initiated Write actions (Like/Unlike, Save Playlist, or SoundCloud verification when DataDome returns `403`), the app launches a **visible, user-facing WebView2 action window** (`sc-login-helper --action-url ...`) seeded with stored cookies on the real `https://soundcloud.com/...` page. The user performs/confirms the action directly and closes the window; refreshed cookies are persisted back to Windows Credential Manager and WebView2 exits cleanly (`0 MB` residual RAM). Zero hidden automation, zero anti-bot/CAPTCHA bypass.
4. **Visual Theme (Phase 3+):** True-Shuffle Dark (`#090a0c` background + `#aebaf3` accent) as default, with a theme toggle to classic SoundCloud Orange (`#ff5500`).

## Verified Phase-0 Results (2026-12-28)

1. **Ephemeral WebView2 Login (PASS):** Google SSO OAuth popup works in `sc-login-helper` (`with_new_window_req_handler` + `with_clipboard(true)`). Extracted `oauth_token` (862 B), `oauth_refresh_token` + `sc_session` (317 B), `datadome` (128 B), `x-datadome-clientid`, `client_id` (matching JWT), and `__sc_version` (`1797597402`) into split Windows Credential Manager entries. Temp profile deleted; peak `16` → **`0` residual `msedgewebview2.exe` processes**.
2. **Authenticated `api-v2` Reads (PASS):** All passed with `reqwest 0.13` (`native-tls` / Windows SChannel), `HTTP 200 OK`, `datadome_challenge=false`:
   - `GET /me`
   - `GET /users/{me}/track_likes?limit=25` (22 likes returned; transcodings: `{"hls": 66}`, `0` previews, `0` DRM — 100% native HLS)
   - `GET /users/{me}/playlists_without_albums?limit=25` (public + private)
   - `GET /playlists/{id}?representation=full` (private playlist with `secret_token` + tracks)
   - `GET /stream?limit=5` (Home Feed)
   - **Endpoint note:** `GET /users/{me}/track_likes/ids` returned `HTTP 404 Not Found` on `api-v2` → collect liked track IDs via `/users/{me}/track_likes` pagination instead.
3. **Authenticated `api-v2` Write (DataDome `403` confirmed):** Direct non-browser `PUT /users/{me}/track_likes/{id}` returned `HTTP 403 Forbidden` with `x-dd-b: 2` (`geo.captcha-delivery.com`). Guard halted immediately without retrying → resolved architecturally via **Option B**.
4. **Native Audio, Crossfade & RAM/CPU (PASS):** HLS AAC-160 fMP4 (`init.mp4` + `.m4s`), Progressive MP3, and HLS MP3 decode and play cleanly via `symphonia 0.5` + `rubato 0.16` + lock-free `rtrb 0.4` + `cpal 0.18` WASAPI (`fallback_used=false`, `0` stream errors, warm Deck B `0` underruns). Dual-deck crossfade release benchmark: **25.34 MB Working Set / 8.67 MB Private Bytes** (budget `< 55 MB`, ideal `< 35 MB`), **0.08% system CPU** (`1.30%` single core).

## Phase-1 Crate Map

- `sc-model` — Pure platform-independent data types, transcoding classification, codec priority, signed URL expiry parser, secret-token / system-playlist URN helpers.
- `sc-auth` — `CredentialStore` trait (`KeyringCredentialStore` split entries `<= 2,000` B + `MemoryCredentialStore`), JWT `client_id` extractor, `/n/api/refresh-token` refresh flow, `InteractiveAuthLauncher` trait + `WindowsWebViewHelperLauncher` (Sign-In & Option B Action Window).
- `sc-api` — `api-v2` client (`reqwest` `native-tls`), bundle `client_id` discovery & `ClientIdPool`, strict DataDome `403` guard (never blind-retries), bounded 4-attempt `401` recovery, `SignedStreamCache` with proactive expiry renewal, playlist stub hydration, Likes / Playlists / System Playlists / Feed / User Tracks / Reposts / Search / Resolve / Related.
- `sc-storage` — Bundled SQLite (`rusqlite 0.44`, WAL, versioned `PRAGMA user_version = 2` migrations including `track_meta_cache` for listening stats) for settings, queue snapshot, listening stats, auto-level cache, and cached `client_id`, plus SHA-256 disk `ArtworkCache` with configurable LRU eviction (default 150 MB).
- `sc-audio` — Production lock-free Dual-Deck audio engine (`symphonia 0.5` + `rubato 0.16` + `rtrb 0.4` + `cpal 0.18` WASAPI): HLS seeking (`fMP4`/`.m4s`, `MPEG-TS`/`.ts`, AES-128-CBC), 45 ms EOF anti-click guard, 5 ms micro-ramps, Smooth/Clean/DJ/Custom-Bézier crossfades, 5-band stereo RBJ biquad EQ, auto-level metering & persistence reporting (`drain_auto_level_reports`), soft-clipper, automatic WASAPI device-change recovery, and zero-alloc/zero-dealloc real-time callback (garbage-return ringbuffer for retired consumers; 500-cycle soak-tested).
- `sc-shuffle` — Fisher–Yates collection-wide shuffle with round tracking, multi-source deduplicated merge/remove, live-sync diffing, FIFO Play-Next, Direct-Slot-Move, history navigation, DRM-aware skip policy, and Silent True DJ Stage 1 (`dj.rs`: Camelot wheel & BPM heuristic parsing + harmonic/BPM/genre/artist-spacing queue optimizer).
- `sc-platform` — Cross-platform OS integration layer (`windows.rs` + `fallback.rs`): Win32 single-instance mutex + wake event, hidden top-level platform HWND, system tray icon & menu (`tray-icon 0.29`), Windows SMTC hardware media keys & overlay (`souvlaki 0.9`), gaming-safe global hotkeys (`global-hotkey 0.11`, `Ctrl+Alt+P/Left/Right/Up/Down/M/L`), autostart registry helper, and optional Discord Rich Presence (`discord-rich-presence 1.2`, off by default).
- `sc-app` (`sc-desktop-player.exe`) — Native `iced 0.14` (`iced::daemon` + `tiny-skia` software renderer for 0% GPU usage and minimal RAM) desktop player UI with Tray-First Gaming Mode (closing main window destroys the render surface while audio/SMTC/hotkeys keep running), Always-on-Top Mini-Player, Audio Studio (Custom-Bézier Crossfade Editor + 9 built-in/20 custom presets, 5-Band EQ Editor + 6 built-in/20 custom presets, Auto-Level persistence, Sleep Timer, Silent True DJ + Related Expand), Listening Stats dashboard, Background Live-Sync (5 min cadence), Settings view, True-Shuffle Dark (`#090a0c` + `#aebaf3`) & SoundCloud Orange (`#ff5500`) themes, virtualized track/queue lists (10,000+ tracks), real SoundCloud waveform scrubber canvas, Direct-Slot-Move queue editor, and Option B action triggers.
- `sc-login-helper` — Ephemeral WebView2 subprocess supporting Sign-In mode and Option B `--action-url` mode.
- `sc-spike` — CLI verification harness (`login`, `logout`, `status`, `verify-api`, `inspect-track`, `play`, `crossfade`, `open-action`, `phase1-smoke`).

## Platform & Build Notes

- **Windows-first** (`x86_64-pc-windows-msvc`), core crates kept platform-independent behind traits for later Linux/macOS support.
- **No `cmake`/`nasm`/`perl`/`clang`/`ninja` required:** `reqwest 0.13` uses `native-tls` (SChannel), `rusqlite 0.44` uses `bundled` (`cc` only).
- **Windows Credential Manager limit:** `CRED_MAX_CREDENTIAL_BLOB_SIZE` is 2,560 bytes; split entries stay `<= 2,000` bytes under service `sc-desktop-player`.

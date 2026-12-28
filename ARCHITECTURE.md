# Architecture Decisions — SoundCloud True Shuffle Desktop

## Locked-In Decisions

1. **App Name & Repository:** `SoundCloud True Shuffle Desktop` (`soundcloud-true-shuffle-desktop`).
   - Completely separate from the browser extension repo (`soundcloud-true-shuffle`, kept on `v6.4.4`).
2. **UI Toolkit:** **`iced 0.14`** (100% Rust, MIT license, Elm/MVU architecture, `iced::daemon` + `tiny-skia` software renderer for minimal RAM and 0% GPU usage in tray). Frameless Obsidian shell with custom vector chrome, Inter font family, custom waveform scrubber, virtualized queues, context menus, collapsible sidebar, and Bézier/EQ canvas editors.
3. **Write Strategy (Option B):** Normal playback and all authenticated Reads run 100% natively in Rust (`0 MB` WebView2). For user-initiated Write actions (Like/Unlike, Save Playlist, or SoundCloud verification when DataDome returns `403`), the app launches a **visible, user-facing WebView2 action window** (`sc-login-helper --action-url ...`) seeded with stored cookies on the real `https://soundcloud.com/...` page. The user performs/confirms the action directly and closes the window; refreshed cookies are persisted back to Windows Credential Manager and WebView2 exits cleanly (`0 MB` residual RAM). Zero hidden automation, zero anti-bot/CAPTCHA bypass.
4. **Visual Theme System:** **10 themes** (`ThemeMode` in `sc-model`, styled in `crates/sc-app/src/theme.rs`): Obsidian (default `#090a0e` + `#aebaf3`), SoundCloud (`#ff5500`), Catppuccin Mocha, Catppuccin Macchiato, Catppuccin Latte (Light), Tokyo Night, Dracula, Nord, Gruvbox Dark, and Rosé Pine. Brand identity uses the Concept B waveform cloud logo (`packaging/logo.png`, `packaging/icon.ico`, `crates/sc-app/assets/logo.png`).
5. **On-Demand DRM Playback:** Widevine `ctr-encrypted-hls` Go+ tracks are handled legally via a stripped, hidden WebView2 sidecar (`crates/sc-app/src/drm_deck.rs` driving `sc-login-helper.exe`) launched only when needed, with overlapping crossfade back into the native dual-deck engine and optional idle shutdown (`keep_drm_engine_warm` off by default).
6. **Opt-In Local AI DJ Voice:** Voice synthesis runs strictly out-of-process in `sc-dj-voice.exe` (`crates/sc-app/src/dj_voice_client.rs`) with `0 MB` RAM when disabled. Models are downloaded on demand from HuggingFace only when enabled (never bundled in repo or installers), with smooth mixer-level music ducking over the active dual-deck bus.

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

## Workspace Crate Map (11 Crates)

- `sc-model` — Pure platform-independent data types, transcoding classification, codec priority, signed URL expiry parser, secret-token / system-playlist URN helpers, 10 `ThemeMode` variants, `AppSettings`, and AI DJ Voice enums (`DjArchetype`, `DjVoiceModel`, `DjVoiceId`, `DjTalkFrequency`).
- `sc-auth` — `CredentialStore` trait (`KeyringCredentialStore` split entries `<= 2,000` B + `MemoryCredentialStore`), JWT `client_id` extractor, `/n/api/refresh-token` refresh flow, `InteractiveAuthLauncher` trait + `WindowsWebViewHelperLauncher` (Sign-In & Option B Action Window).
- `sc-api` — `api-v2` client (`reqwest` `native-tls`), bundle `client_id` discovery & `ClientIdPool`, strict DataDome `403` guard (never blind-retries), bounded 4-attempt `401` recovery, `SignedStreamCache` with proactive expiry renewal, playlist stub hydration, Likes / Playlists / System Playlists / Feed / User Tracks / Reposts / Search / Resolve / Related.
- `sc-audio` — Lock-free zero-alloc/zero-dealloc Dual-Deck audio engine (`symphonia`, `rubato`, `rtrb`, `cpal` WASAPI): HLS AAC fMP4 / MP3 / AES-128-CBC decoding, Smooth/Clean/DJ/Custom-Bézier crossfade, 5-band RBJ biquad EQ, auto-level metering, soft-clipper, cubic perceptual volume mapping (`perceptual_volume_gain`, `v³`), voice overlay with smooth ducking (`play_voice_overlay` / `cancel_voice_overlay`), and automatic WASAPI device-change recovery.
- `sc-shuffle` — Fisher–Yates collection-wide `TrueShuffleQueue` with multi-source deduplicated merge, live-sync diffing, Play-Next FIFO, Direct-Slot-Move, history, DRM skip policy, **True DJ** transition optimizer (Camelot/BPM/genre/artist spacing in `dj.rs`), and DJ announcement script generator (`dj_voice.rs`).
- `sc-storage` — Bundled SQLite (`rusqlite 0.44`, WAL, versioned `PRAGMA user_version = 2` migrations including `track_meta_cache` for listening stats) + SHA-256 disk `ArtworkCache` with LRU eviction (default 150 MB) + Portable Mode (`portable.mode` / `portable.txt` → `<exe_dir>/data/`).
- `sc-platform` — Cross-platform OS integration layer (`windows.rs` + `fallback.rs`): Win32 single-instance mutex + wake event, hidden top-level platform HWND, system tray icon & menu (`tray-icon 0.29`), Windows SMTC hardware media keys & overlay (`souvlaki 0.9`), gaming-safe global hotkeys (`global-hotkey 0.11`, `Ctrl+Alt+P/Left/Right/Up/Down/M/L`), autostart registry helper, validated HTTPS external URL launcher (`open_external_url`), and optional Discord Rich Presence (`discord-rich-presence 1.2`, off by default).
- `sc-dj-voice` (`sc-dj-voice.exe`) — Opt-in out-of-process neural TTS sidecar (`ort 2.0.0-rc.15`, `misaki-rs 0.12`, JSON-lines stdio protocol) supporting **Kokoro 82M Studio HD** (~88 MB quantized ONNX) and **KittenTTS Nano Fast Lite** (~26 MB int8 ONNX), 7 US/UK hosts (`Xavier`, `Maya`, `Bella`, `Cole`, `Puck`, `Emma`, `George`), on-demand HuggingFace downloads into `dj-voice/`, and an in-memory utterance cache.
- `sc-login-helper` (`sc-login-helper.exe`) — Ephemeral WebView2 subprocess supporting Sign-In mode, Option B `--action-url` mode, and on-demand hidden DRM playback sidecar mode.
- `sc-app` (`sc-desktop-player.exe`) — Console-free Windows release `iced 0.14` (`iced::daemon` + `tiny-skia`) desktop player UI featuring:
  - Obsidian frameless shell (`theme.rs`), **10 themes** (incl. Catppuccin Latte light mode), Concept B waveform cloud logo, collapsible sidebar (`Ctrl+B`), right-click context menus, virtualized track/queue lists (10,000+ tracks), vector icons (`icons.rs`), real SoundCloud waveform scrubber (`waveform.rs`), and custom Bézier/EQ canvas editors (`bezier_editor.rs`, `eq_editor.rs`).
  - `drm_deck.rs` — On-demand Low-RAM DRM Deck client coordinating `sc-login-helper.exe` with pre-cueing and overlapping curve-shaped crossfade transitions to/from native audio.
  - `dj_voice_client.rs` — Sidecar lifecycle, stdout event polling, and PCM decoding client for `sc-dj-voice.exe` (0 MB RAM when disabled).
  - Tray-First Gaming Mode, Always-on-Top Mini-Player, Sleep Timer, True DJ + `/related` expand + 1-click Dock/Queue Vibe Switch, Listening Stats, Background Live-Sync (`300 s`), daily GitHub Releases update check (`updater.rs`), queue permalink export, and in-window shortcuts (`Space`, arrows, `M`, `Ctrl+B`, `Ctrl+F`, `Ctrl+K`, `F11`, `Esc`).
- `sc-spike` — CLI verification harness (`login`, `logout`, `status`, `verify-api`, `inspect-track`, `play`, `crossfade`, `open-action`, `phase1-smoke`).

## Platform & Build Notes

- **Windows-first** (`x86_64-pc-windows-msvc`), core crates kept platform-independent behind traits for later Linux/macOS support.
- **No `cmake`/`nasm`/`perl`/`clang`/`ninja` required:** `reqwest 0.13` uses `native-tls` (SChannel), `rusqlite 0.44` uses `bundled` (`cc` only).
- **Windows Credential Manager limit:** `CRED_MAX_CREDENTIAL_BLOB_SIZE` is 2,560 bytes; split entries stay `<= 2,000` bytes under service `sc-desktop-player`.
- **ONNX Runtime `DirectML.dll` symlink:** `ort` places `target\release\DirectML.dll` as a symbolic link into the local `ort.pyke.io` cache. `packaging/build-release.ps1` dereferences the symlink, asserts size `> 1 MB`, stages a real copy for both ZIP archives and Inno Setup (`installer.iss`), and cleans up temporary staging before hashing `SHA256SUMS.txt`.

## Future Roadmap (Beyond v0.1.0)

- **Cross-Platform `sc-platform` Backends:** Linux (`PipeWire`/`ALSA`, `MPRIS2`, `Secret Service`, `WebKitGTK` ephemeral login) and macOS (`CoreAudio`, `MPNowPlayingInfoCenter`, `Keychain`). Core crates (`sc-model`, `sc-shuffle`, `sc-storage`, `sc-platform`) are already CI-verified on `ubuntu-latest` and `macos-latest`.

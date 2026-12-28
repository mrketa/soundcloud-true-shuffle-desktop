# SoundCloud True Shuffle Desktop

Native Pure-Rust SoundCloud Desktop Player (**Windows-first**, Gaming / Low-RAM, logged-in features, subtle True-Shuffle branding).

## Workspace Crates (Phase 0 – Phase 6)

- `sc-model` — Pure data types, transcoding classification, codec priority, signed URL expiry parser, secret-token / system-playlist URN helpers.
- `sc-auth` — `CredentialStore` (`KeyringCredentialStore` split entries `<= 2,000` B + `MemoryCredentialStore`), JWT `client_id` extraction, `/n/api/refresh-token`, `InteractiveAuthLauncher` (ephemeral Sign-In + Option B visible action window).
- `sc-api` — `api-v2` client (`reqwest 0.13` / Windows SChannel `native-tls`), bundle `client_id` discovery & `ClientIdPool`, strict DataDome `403` guard, bounded 4-attempt `401` recovery, `SignedStreamCache`, playlist stub hydration.
- `sc-audio` — Lock-free zero-alloc Dual-Deck audio engine (`symphonia`, `rubato`, `rtrb`, `cpal` WASAPI, HLS/MP3/AES-128, Smooth/Clean/DJ/Custom-Bézier crossfade, 5-band biquad EQ, auto-level reporting, soft-clipper, device-change recovery, 500-cycle soak test).
- `sc-shuffle` — Fisher–Yates collection-wide shuffle, multi-source deduplicated merge, live-sync diffing, Play-Next FIFO, Direct-Slot-Move, history, DRM skip policy, Silent True DJ Stage 1 (Camelot/BPM/genre/artist-spacing optimizer).
- `sc-platform` — Windows single-instance lock, system tray icon & menu, Windows SMTC media controls, global hotkeys (`Ctrl+Alt+P/Left/Right/Up/Down/M/L`), autostart registry toggle, validated HTTPS external URL opener, optional Discord Rich Presence.
- `sc-storage` — Bundled SQLite (`rusqlite 0.44`, WAL, `user_version = 2` with listening stats metadata cache) + SHA-256 disk `ArtworkCache` with LRU eviction (default 150 MB) + Portable Mode (`portable.mode` / `portable.txt`).
- `sc-app` (`sc-desktop-player.exe`) — Console-free Windows tray-first `iced::daemon` (`tiny-skia`) desktop player UI with Gaming Mode (0% GPU in tray), Always-on-Top Mini-Player, Audio Studio (Custom-Bézier Crossfade Editor, 5-Band EQ Editor & custom presets, Auto-Level, Sleep Timer, Silent True DJ + Related Expand), Listening Stats, Background Live-Sync, daily GitHub Releases update check, queue permalink export, in-window shortcuts, Settings view, True-Shuffle Dark & SoundCloud Orange themes, virtualized lists, vector icons, styled sliders/scrollbars, waveform scrubber, queue panel, and Option B integration.
- `sc-login-helper` — Ephemeral WebView2 subprocess for Google/Apple/email sign-in and Option B `--action-url` user-controlled SoundCloud actions (`0 MB` residual RAM after close; spawned with `CREATE_NO_WINDOW` from GUI).
- `sc-spike` — CLI verification harness for audio, auth, API, and storage checks.

## Packaging & Release

```powershell
# Generate multi-resolution icon.ico (stdlib-only Python)
python packaging\generate_icon.py

# Build portable & standard ZIPs (plus Inno Setup installer if ISCC.exe is installed) + SHA256SUMS.txt
powershell -ExecutionPolicy Bypass -File packaging\build-release.ps1
```

## In-Window Keyboard Shortcuts

- `Space` — Play / Pause
- `Left` / `Right` — Seek `-5 s` / `+5 s`
- `Ctrl+Left` / `Ctrl+Right` — Previous / Next Track
- `Ctrl+Up` / `Ctrl+Down` — Volume `+5%` / `-5%`
- `M` — Mute / Unmute
- `Ctrl+F` / `Ctrl+K` — Search
- `Esc` — Cancel inline queue slot edit

Global shortcuts (`Ctrl+Alt+P/Left/Right/Up/Down/M/L`) remain active while minimized to tray or playing fullscreen games.

## Common Commands

```powershell
# Run tests and build release binaries
cargo test --workspace
cargo build --release --workspace

# Unauthenticated client_id & __sc_version discovery
.\target\release\sc-spike.exe status --discover

# Interactive ephemeral WebView2 sign-in
.\target\release\sc-spike.exe login

# Phase-1 read-only smoke test (sc-api + sc-storage)
.\target\release\sc-spike.exe phase1-smoke

# Option B: visible user-controlled SoundCloud action window (seeded with session cookies)
.\target\release\sc-spike.exe open-action https://soundcloud.com/you/likes

# Dual-deck WASAPI crossfade from your liked tracks
.\target\release\sc-spike.exe crossfade --from-likes --track-a-secs 10 --crossfade-secs 4 --track-b-secs 8
```

See [ARCHITECTURE.md](./ARCHITECTURE.md) and [CHANGELOG.md](./CHANGELOG.md) for locked-in design decisions, roadmap, and version history.

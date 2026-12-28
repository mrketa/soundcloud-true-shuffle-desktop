# Changelog

## [Unreleased]

### Added
- **Obsidian Redesign & 10 Themes:** Frameless Obsidian shell with Inter typography, Concept B waveform cloud logo (`packaging/logo.png`, `packaging/icon.ico`), collapsible sidebar (`Ctrl+B`), omnibar focus (`Ctrl+K`), list filter (`Ctrl+F`), fullscreen toggle (`F11`), and right-click context menus across track/queue lists. Expanded themes from 2 to **10**: Obsidian, SoundCloud, Catppuccin Mocha, Catppuccin Macchiato, Catppuccin Latte (Light), Tokyo Night, Dracula, Nord, Gruvbox Dark, and Rosé Pine.
- **On-Demand Low-RAM DRM Deck (`drm_deck.rs`):** Plays Widevine `ctr-encrypted-hls` Go+ tracks legally via a stripped, hidden WebView2 sidecar (`sc-login-helper.exe`) only when needed, with pre-cueing, overlapping curve-shaped crossfade transitions to/from native audio, and optional idle shutdown.
- **True DJ & Opt-In Local AI DJ Voice (`sc-dj-voice`):** Renamed "Silent True DJ" to **True DJ**, added 1-click Dock/Queue **Vibe Switch** (`Warmup`, `Peak Energy`, `Deep Flow`, `Discovery`), and added opt-in local neural voice announcements (`sc-dj-voice.exe` + `dj_voice_client.rs` + `sc-shuffle/src/dj_voice.rs`) supporting **Kokoro 82M Studio HD** (~88 MB quantized ONNX) and **KittenTTS Nano Fast Lite** (~26 MB int8 ONNX), 7 US/UK hosts (Xavier, Maya, Bella, Cole, Puck, Emma, George), on-demand HuggingFace downloads (no models bundled), mixer-level music ducking, and `0 MB` residual RAM when disabled.
- **Cubic Perceptual Volume:** Added `perceptual_volume_gain` (`v³`) in `sc-audio` for natural loudness control across the slider range.
- **Packaging, CI & Notices:** Added `sc-dj-voice.exe` and dereferenced `DirectML.dll` (> 1 MB validation) to `packaging/build-release.ps1` and `packaging/installer.iss`, fixed `portable.mode` / `portable.txt` backtick escaping in release `README.txt`, added ZIP entry verification in `.github/workflows/release.yml`, added release binary checks in `.github/workflows/ci.yml`, updated `.gitignore` (`portable.mode`, `data/`, `dj-voice/`, `*.onnx`, `*.npz`), and added `THIRD_PARTY_NOTICES.md`.

## v0.1.0 (Pre-Release Build — Phase 0 – Phase 6)

### Added
- **Phase 0 & 1 (Core & Option B):** Pure-Rust SoundCloud client (`sc-api`, `native-tls`), ephemeral WebView2 login & user-controlled Option B action helper (`sc-login-helper`), split Windows Credential Manager storage (`sc-auth`), bundled SQLite & LRU disk artwork cache (`sc-storage`), and data models (`sc-model`).
- **Phase 2 (Audio Engine):** Lock-free zero-alloc/zero-dealloc Dual-Deck audio engine (`sc-audio`) with HLS AAC fMP4 / MP3 / AES-128-CBC decoding, Smooth/Clean/DJ/Custom-Bézier crossfades, 5-band RBJ biquad EQ, auto-level metering, soft-clipper, and automatic WASAPI device-change recovery.
- **Phase 3 (Shuffle & Native UI):** Fisher–Yates collection-wide `TrueShuffleQueue` (`sc-shuffle`) with multi-source merge, live-sync diffing, FIFO Play-Next, Direct-Slot-Move, history, and DRM skip policy; `iced 0.14` (`tiny-skia`) desktop player with virtualized 10,000+ track lists and interactive SoundCloud waveform scrubber.
- **Phase 4 (Windows Gaming-First):** Single-instance mutex & wake event, system tray gaming mode (`0% GPU` when minimized to tray), Windows SMTC controls, global hotkeys (`Ctrl+Alt+P/Left/Right/Up/Down/M/L`), autostart toggle, optional Discord Rich Presence, and Always-on-Top Mini-Player (`sc-platform`).
- **Phase 5 (Power-Features & Hardening):** Interactive Custom-Bézier crossfade editor (Linked/Split, 9 built-in + 20 custom presets), 5-band EQ editor (6 built-in + 20 custom presets), Auto-Level persistence, Sleep Timer (incl. End of Track), True DJ harmonic/BPM/genre/artist-spacing optimizer + `/related` expand, Background Live-Sync (`300 s`), Listening Stats (`SQLite v2`), and 500-cycle zero-leak soak test.
- **Phase 6 (Distribution, Updates & UI Polish):**
  - Console-free Windows release launch (`windows_subsystem = "windows"`) + `CREATE_NO_WINDOW` when spawning helper processes.
  - Portable mode (`portable.mode` / `portable.txt` switches data dir to `<exe_dir>\data\`).
  - Daily GitHub Releases update checker with Settings UI and strict HTTPS URL launcher (`open_external_url`).
  - UI polish: custom slider & scrollbar themes, vector brand mark & transport icons, UTF-8 safe truncation, active accent row indicators, standby-deck ready dot, queue permalink export, and non-intrusive in-window keyboard shortcuts.
  - Multi-resolution `packaging/icon.ico`, `packaging/build-release.ps1`, Inno Setup `packaging/installer.iss`, and GitHub Actions CI/Release workflows.

# Changelog

## v0.1.0 (Phase 0 – Phase 6)

### Added
- **Phase 0 & 1 (Core & Option B):** Pure-Rust SoundCloud client (`sc-api`, `native-tls`), ephemeral WebView2 login & user-controlled Option B action helper (`sc-login-helper`), split Windows Credential Manager storage (`sc-auth`), bundled SQLite & LRU disk artwork cache (`sc-storage`), and data models (`sc-model`).
- **Phase 2 (Audio Engine):** Lock-free zero-alloc/zero-dealloc Dual-Deck audio engine (`sc-audio`) with HLS AAC fMP4 / MP3 / AES-128-CBC decoding, Smooth/Clean/DJ/Custom-Bézier crossfades, 5-band RBJ biquad EQ, auto-level metering, soft-clipper, and automatic WASAPI device-change recovery.
- **Phase 3 (Shuffle & Native UI):** Fisher–Yates collection-wide `TrueShuffleQueue` (`sc-shuffle`) with multi-source merge, live-sync diffing, FIFO Play-Next, Direct-Slot-Move, history, and DRM skip policy; `iced 0.14` (`tiny-skia`) desktop player with True-Shuffle Dark & SoundCloud Orange themes, virtualized 10,000+ track lists, and interactive SoundCloud waveform scrubber.
- **Phase 4 (Windows Gaming-First):** Single-instance mutex & wake event, system tray gaming mode (`0% GPU` when minimized to tray), Windows SMTC controls, global hotkeys (`Ctrl+Alt+P/Left/Right/Up/Down/M/L`), autostart toggle, optional Discord Rich Presence, and Always-on-Top Mini-Player (`sc-platform`).
- **Phase 5 (Power-Features & Hardening):** Interactive Custom-Bézier crossfade editor (Linked/Split, 9 built-in + 20 custom presets), 5-band EQ editor (6 built-in + 20 custom presets), Auto-Level persistence, Sleep Timer (incl. End of Track), Silent True DJ Stage 1 (Camelot/BPM/genre/artist spacing + Related Expand), Background Live-Sync (`300 s`), Listening Stats (`SQLite v2`), and 500-cycle zero-leak soak test.
- **Phase 6 (Distribution, Updates & UI Polish):**
  - Console-free Windows release launch (`windows_subsystem = "windows"`) + `CREATE_NO_WINDOW` when spawning `sc-login-helper.exe`.
  - Portable mode (`portable.mode` / `portable.txt` switches data dir to `<exe_dir>\data\`).
  - Daily GitHub Releases update checker with Settings UI and strict HTTPS URL launcher (`open_external_url`).
  - UI polish: custom slider & scrollbar themes, vector brand mark & transport icons, UTF-8 safe truncation, active accent row indicators, standby-deck ready dot, queue permalink export, and non-intrusive in-window keyboard shortcuts.
  - Multi-resolution `packaging/icon.ico`, `packaging/build-release.ps1`, Inno Setup `packaging/installer.iss`, and GitHub Actions CI/Release workflows.

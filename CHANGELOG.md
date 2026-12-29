# Changelog

## v0.2.0 (2026-12-29)

Adds the sandboxed **Script API & Localhost Companion API**, a **1-click SHA-256 verified In-App Auto-Updater**, and **privacy-redacted diagnostics & crash reporting** across Windows, macOS, and Linux.

### Highlights
- **Sandboxed Script API & Localhost Companion API (`sc-scripts`):**
  - Pure-Rust `boa_engine` JavaScript sandbox running on a lazy background thread (`0` threads / `0 MB` RAM when disabled) with `RuntimeLimits`, `BoundedJobExecutor` (blocks infinite Promise microtask loops), `IdleModuleLoader` (no filesystem module imports), sparse `JsArray` bounds checks, and `60 cmds/sec` per-script rate limiting.
  - 11 granular permissions (`playback:read/control`, `queue:read/write`, `audio:write`, `library:read`, `dj:speak`, `theme:write`, `ui:actions`, `storage`, `net:fetch`) with deterministic SHA-256 `permissions_fingerprint` auto-reapproval when a script changes its declared permissions or `@connect` domains.
  - Full control over playback, queue reordering, 5-band EQ, crossfade, auto-level, sleep timer, output device switching, local AI DJ voice announcements (`sc.dj.speak`), custom hex `PaletteOverride` themes (preserving active base theme slots), toasts, status badges, and declarative settings (`Toggle`, `Slider`, `Select`, `Text`, `Button`).
  - Isolated per-script KV storage (500 keys / 1 MB max, atomic writes, Windows reserved device names blocked) and SSRF/DNS-rebinding-hardened `sc.net.fetch` (`https://` port 443, explicit `@connect` domains, resolved IPv4/IPv6 filter, pinned socket address, no redirects/cookies, shutdown cancellation, 20 req/min, 256 KB req / 1 MB resp caps).
  - Opt-in Localhost Companion API (`127.0.0.1:38471` HTTP + WebSocket) with constant-time 256-bit Bearer authentication, strict `Host`/`Origin` validation, 32 max connections, 256 KB HTTP / 64 KB WS limits, and `?token=` WebSocket query support for OBS, Stream Deck, and bots.
  - Studio Matte **Scripts & API** Settings section across all 10 languages with **Copy AI Spec** (`sc-api.d.ts` + vibecoding prompt), **Scripts Folder**, **Reload**, **3 starter scripts**, Track context-menu & Sidebar script actions, inline redacted logs, and masked Companion token controls.
- **1-Click In-App Auto-Updater (`updater.rs`):**
  - Downloads the matching platform/mode release package (`win64-setup.exe`, `win64-portable.zip`, `macos-*.dmg`, `linux-*.AppImage/.deb/.tar.gz`) with live progress percentage.
  - Verifies `SHA256SUMS.txt` first (64 KB limit, fail-fast) and checks the streaming SHA-256 digest before accepting the file (256 MB cap, deleted immediately on mismatch).
  - Safe handoff: silent Inno Setup upgrade + relaunch on Windows Installer, zip-slip-protected extraction preserving `data`/`portable.mode`/`portable.txt` on Windows Portable, atomic in-place swap on writable Linux `.AppImage`, and verified file reveal/open on macOS `.dmg` and Linux `.deb`/`.tar.gz`.
- **Privacy-Redacted Error Logging, Crash Backtraces & 1-Click Bug Reports (`diagnostics.rs`):**
  - Rolling `5 × 2 MB` logs under `<data_dir>/logs/sc-desktop-player.log`, forced-backtrace panic hook (`crash-*.log`), 400-line log ring buffer, 40 breadcrumbs, and automatic secret/PII redaction (JWTs, headers, cookies, signed URLs, `script_api_token`, and home usernames).
  - Bounded `stderr` capture for `sc-login-helper`, DRM WebView sidecar, and `sc-dj-voice`, plus rate-limited audio underrun/stream-error telemetry.
  - **Diagnostics & Logs** row in Settings (*Copy Report*, *Logs*, *Report Bug*), *Copy Report* action on `StreamError` banners, and `.github/ISSUE_TEMPLATE/bug_report.md`.

## v0.1.0 (2026-12-28)

First public multi-platform release for **Windows (x64)**, **macOS (arm64 & x86_64)**, and **Linux (x86_64)**.

### Highlights
- **Studio Matte Frameless UI & 10 Themes:** Pure carbon matte shell (`#090909`/`#111111`/`#0C0C0C`) with `#FF5500` ember accent, `1px` hairline dividers, edge-to-edge top scrubber, Inter typography, Concept B waveform cloud logo (`packaging/logo.png`, `packaging/icon.ico`), collapsible sidebar (`Ctrl+B` / `Cmd+B`), omnibar focus (`Ctrl+K` / `Cmd+K`), list filter (`Ctrl+F` / `Cmd+F`), fullscreen toggle (`F11`), and right-click context menus across track/queue lists. Themes: Obsidian, SoundCloud, Catppuccin Mocha, Catppuccin Macchiato, Catppuccin Latte (Light), Tokyo Night, Dracula, Nord, Gruvbox Dark, and Rosé Pine.
- **10 Languages + OS Auto-Detect:** Live zero-restart UI and system tray localization across `English`, `Deutsch`, `Español`, `Français`, `Português`, `Italiano`, `Polski`, `Русский`, `Türkçe`, and `日本語` (`crates/sc-app/src/i18n.rs`), plus OS locale detection (`GetUserDefaultUILanguage`, `AppleLanguages`, `LC_ALL`/`LC_MESSAGES`/`LANG`).
- **Full macOS & Linux Support:**
  - `keyring` backends for Windows Credential Manager, macOS Keychain, and Linux Secret Service (pure-Rust `async-secret-service` + `crypto-rust`, with `0600` JSON session fallback on minimal Linux WMs without Secret Service).
  - Native desktop integration (`sc-platform`): single-instance Unix socket/mutex wake signaling, `ksni` StatusNotifierItem tray on Linux (Wayland & X11), main-thread AppKit tray & hotkeys on macOS, MPRIS2 / Now Playing / SMTC media controls, Launch-at-Login (`.desktop`, LaunchAgent `.plist`, Windows Registry), and optional Discord Rich Presence.
  - Cross-platform `sc-login-helper` (WebView2 on Windows, WKWebView with leading-dot cookie matching & incognito data store on macOS, WebKitGTK via `build_gtk` on Linux Wayland & X11).
- **Lock-Free Dual-Deck Audio Engine (`sc-audio`):** Zero-alloc/zero-dealloc mixer built on `symphonia`, `rubato`, `rtrb`, and `cpal` (WASAPI / CoreAudio / ALSA-PulseAudio-PipeWire). Plays HLS AAC fMP4, Progressive/HLS MP3, and AES-128-CBC streams with **Custom-Bézier Crossfade** (Linked/Split, 9 built-in + 20 custom presets), **5-Band RBJ biquad EQ** (6 built-in + 20 custom presets), Auto-Level persistence, soft-clipping, **cubic perceptual volume** (`v³`), Sleep Timer, and automatic device-change recovery.
- **True Shuffle, True DJ & Opt-In AI DJ Voice (`sc-dj-voice`):** Fisher–Yates collection-wide shuffle, multi-source deduplicated merge, background live-sync (`300 s`), Play-Next FIFO, Direct-Slot-Move, History, Listening Stats (SQLite v2), 1-click Dock/Queue **Vibe Switch** (`Warmup`, `Peak Energy`, `Deep Flow`, `Discovery`), `/related` expansion, and opt-in local neural voice announcements using **Kokoro 82M Studio HD** (~88 MB) or **KittenTTS Nano Fast Lite** (~26 MB) with 7 US/UK hosts, music ducking, and `0 MB` idle RAM. *(Local AI DJ Voice is available on Windows x64, Linux x86_64, and Apple Silicon macOS `arm64`; ONNX Runtime does not ship Intel macOS `x86_64` binaries.)*
- **On-Demand Low-RAM DRM Deck (`drm_deck.rs`):** Plays Widevine `ctr-encrypted-hls` Go+ tracks through a stripped, hidden WebView sidecar only when needed, with overlapping curve-shaped crossfades back to native audio (full WebView2 support on Windows; best-effort on macOS/Linux depending on system CDM support).
- **Native Multi-Platform Packaging & Installers:**
  - **Windows x64:** 11-language Inno Setup 6 installer (`win64-setup.exe`, UTF-8 BOM, WebView2 check, autostart task, clean uninstall) + portable & standard `.zip` archives with dereferenced `DirectML.dll`.
  - **macOS (`arm64` & `x86_64`):** `.app` bundle with `AppIcon.icns`, ad-hoc `codesign`, and drag-and-drop `.dmg` disk image.
  - **Linux (`x86_64`):** `.deb`, `.AppImage`, and portable `.tar.gz`.
  - Unified `SHA256SUMS.txt` generated for every release.
- **Privacy, Hardening & Distribution:** Split OS keyring storage, transparent user-controlled Option B writes, strict DataDome `403` guard, zero telemetry, Portable Mode (`portable.mode` / `portable.txt`), daily GitHub Releases update checker, console-free Windows release launch (`CREATE_NO_WINDOW`), 1,000-user simulation harness, and 500-cycle zero-leak soak test.

<p align="center">
  <img src="packaging/logo.png" width="112" alt="SoundCloud True Shuffle Desktop logo" />
</p>

<h1 align="center">SoundCloud True Shuffle Desktop</h1>

<p align="center">
  A lightweight, native Rust SoundCloud player for Windows — built for true collection-wide shuffle, gapless dual-deck audio, low RAM while gaming, and optional local AI DJ transitions.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-Edition_2024-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust Edition 2024" />
  <img src="https://img.shields.io/badge/Platform-Windows_x64-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows x64" />
  <img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="License: MIT" />
</p>

<p align="center">
  <img src="docs/screenshots/main-obsidian.png" alt="SoundCloud True Shuffle Desktop — Obsidian Main View" width="100%" />
</p>

---

## Highlights

- **Studio Matte Frameless UI, 10 Themes & 10 Languages** — Custom-drawn native `iced` interface with pure carbon surfaces, crisp `1px` hairline dividers, edge-to-edge top scrubber, collapsible sidebar, crisp Inter typography, virtualized 10,000+ track lists, **10 themes** (Obsidian, SoundCloud, Catppuccin Mocha/Macchiato/Latte, Tokyo Night, Dracula, Nord, Gruvbox Dark, Rosé Pine), and **10 languages + OS auto-detect** (`English`, `Deutsch`, `Español`, `Français`, `Português`, `Italiano`, `Polski`, `Русский`, `Türkçe`, `日本語`) with live UI & tray switching.
- **Gaming / Low-RAM Tray Mode** — ~25–55 MB RAM during native playback and **0% GPU** when closed to the system tray (the render surface is torn down while audio, SMTC, and global hotkeys keep running).
- **Lock-Free Dual-Deck WASAPI Audio** — Zero-alloc/zero-dealloc mixer built on `symphonia`, `rubato`, `rtrb`, and `cpal` WASAPI. Plays HLS AAC fMP4, Progressive/HLS MP3, and AES-128 streams with **Custom-Bézier Crossfade** (Linked/Split, 9 built-in + 20 custom presets), **5-Band biquad EQ** (6 built-in + 20 custom presets), **Auto-Level**, soft-clipping, **cubic perceptual volume** (`v³`), Sleep Timer, and automatic device-change recovery.
- **True Shuffle & Queue Power** — Fisher–Yates collection-wide shuffle without repeat loops, multi-source deduplicated merge, background live-sync (`300 s`), Play-Next FIFO, Direct-Slot-Move, right-click context menus, History, Listening Stats (SQLite v2), and queue permalink export.
- **True DJ + Opt-In Local AI DJ Voice** — Harmonic/energy transition optimizer (Camelot key, BPM, genre, artist spacing) with `/related` expansion and 1-click Dock/Queue **Vibe Switch** (Warmup, Peak Energy, Deep Flow, Discovery). Optionally enable local CPU-synthesized DJ voice announcements via `sc-dj-voice.exe` using **Kokoro 82M Studio HD** (~88 MB) or **KittenTTS Nano Fast Lite** (~26 MB) with **7 US/UK hosts** (Xavier, Maya, Bella, Cole, Puck, Emma, George), smooth music ducking, and **0 MB RAM when turned off**.
- **On-Demand Low-RAM DRM Deck** — Plays SoundCloud Go+ Widevine tracks legally through a stripped, hidden WebView2 sidecar only when needed, with overlapping crossfade back to the native engine.
- **Windows Integration** — Single-instance launch with wake signaling, Windows SMTC media keys & overlay, gaming-safe global hotkeys, Always-on-Top Mini-Player, autostart toggle, optional Discord Rich Presence (off by default), daily GitHub Releases update check, and Portable Mode (`portable.mode` / `portable.txt`).

---

## Screenshots

<p align="center">
  <img src="docs/screenshots/audio-studio.png" alt="Audio Studio — Custom Bézier Crossfade and 5-Band Equalizer" width="100%" />
  <br />
  <sub><strong>Audio Studio</strong> — Custom Bézier crossfade editor (Linked/Split) and 5-band biquad equalizer</sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/settings-catppuccin.png" alt="Settings — Catppuccin Mocha Theme" width="100%" />
      <br />
      <sub><strong>Settings</strong> — Catppuccin Mocha theme</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/light-now-playing.png" alt="Catppuccin Latte (Light) — Now Playing Showcase" width="100%" />
      <br />
      <sub><strong>Catppuccin Latte (Light)</strong> — Now Playing showcase</sub>
    </td>
  </tr>
</table>

---

## Quick Start & Build from Source

### Prerequisites

- **Windows 10/11 (x64)** with [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (preinstalled on modern Windows 10/11)
- **Rust stable** (`x86_64-pc-windows-msvc`) — no `cmake`, `nasm`, `perl`, `clang`, or `ninja` required (`reqwest` uses Windows SChannel via `native-tls`, and `rusqlite` uses `bundled`)
- Optional: **Inno Setup 6** (`ISCC.exe`) for building the `.exe` installer
- Optional (on clean Windows machines): **Microsoft Visual C++ Redistributable (x64)** if a runtime DLL (`VCRUNTIME140.dll` / `MSVCP140.dll`) is reported missing

### Build, Test & Package

```powershell
# Run workspace unit and regression tests
cargo test --workspace

# Build optimized release binaries
cargo build --release --workspace

# Optional: regenerate multi-resolution packaging/icon.ico (stdlib-only Python)
python packaging\generate_icon.py

# Build portable & standard ZIPs (+ Inno Setup installer if ISCC.exe is installed) and SHA256SUMS.txt
powershell -ExecutionPolicy Bypass -File packaging\build-release.ps1
```

> **Portable Mode:** Place an empty `portable.mode` (or `portable.txt`) file next to `sc-desktop-player.exe` to store settings, SQLite library, stats, exports, artwork cache, and optional AI DJ Voice models under `.\data\`. Otherwise data lives in `%LOCALAPPDATA%\sc-desktop-player\`.

---

## Keyboard Shortcuts

### In-Window

| Shortcut | Action |
| --- | --- |
| `Space` | Play / Pause |
| `Left` / `Right` | Seek `-5 s` / `+5 s` |
| `Ctrl+Left` / `Ctrl+Right` | Previous / Next Track |
| `Ctrl+Up` / `Ctrl+Down` | Volume `+5%` / `-5%` |
| `M` | Mute / Unmute |
| `Ctrl+B` | Collapse / Expand Sidebar |
| `Ctrl+F` | Filter Current List |
| `Ctrl+K` | Focus Omnibar Search |
| `F11` | Toggle Fullscreen |
| `Esc` | Cancel Inline Edit / Close Search or Notice |

### Global (Active in Tray & Fullscreen Games)

| Shortcut | Action |
| --- | --- |
| `Ctrl+Alt+P` | Play / Pause |
| `Ctrl+Alt+Left` / `Ctrl+Alt+Right` | Previous / Next Track |
| `Ctrl+Alt+Up` / `Ctrl+Alt+Down` | Volume `+5%` / `-5%` |
| `Ctrl+Alt+M` | Mute / Unmute |
| `Ctrl+Alt+L` | Open Option B Like Window |

---

## Privacy & Security

- **Encrypted Credential Storage:** SoundCloud session tokens are stored exclusively in Windows Credential Manager (service: `sc-desktop-player`) split into `<= 2,000`-byte entries.
- **Transparent Option B Writes:** All reads and normal playback run natively in Rust. User-initiated write actions (Like/Unlike, Save Playlist, or verification prompts) open a visible, user-controlled WebView2 window seeded with your session on `soundcloud.com`. No hidden browser automation, no CAPTCHA or anti-bot bypass.
- **Strict DataDome `403` Guard:** Any `403` anti-bot challenge halts immediately without retrying and lets the user resolve it directly.
- **Zero Telemetry:** No analytics, tracking beacons, or external reporting.
- **Opt-In Voice Models:** No AI voice models are bundled in the repository or installers. Models are downloaded from HuggingFace only when you enable AI DJ Voice, and run locally on your device.

---

## Workspace Overview

All 11 crates in `crates/`:

| Crate | Purpose |
| --- | --- |
| `sc-model` | Platform-independent domain models, transcoding classification, theme modes, settings, and AI DJ Voice enums |
| `sc-auth` | Split Windows Credential Manager store, JWT `client_id` extraction, token refresh, and WebView helper launcher |
| `sc-api` | `api-v2` client (`reqwest` + SChannel), `ClientIdPool`, DataDome `403` guard, `401` recovery, signed stream cache |
| `sc-audio` | Lock-free dual-deck WASAPI mixer, HLS/MP3/AES-128 decoding, Bézier crossfade, 5-band EQ, auto-level, cubic volume, voice ducking |
| `sc-shuffle` | `TrueShuffleQueue`, multi-source merge, live-sync diffing, Play-Next FIFO, Direct-Slot-Move, True DJ optimizer & script generator |
| `sc-storage` | Bundled SQLite (`WAL`, `user_version = 2`), SHA-256 LRU artwork cache (150 MB default), Portable Mode |
| `sc-platform` | Single-instance mutex/wake event, system tray, Windows SMTC, global hotkeys, autostart, HTTPS URL opener, optional Discord RPC |
| `sc-dj-voice` | Opt-in local neural TTS sidecar (`ort` + `misaki-rs`) supporting Kokoro 82M Studio HD & KittenTTS Nano Fast Lite |
| `sc-login-helper` | Ephemeral WebView2 helper for sign-in, Option B actions, and on-demand DRM playback |
| `sc-app` | Console-free `sc-desktop-player.exe` (`iced::daemon`, `tiny-skia`), 10 themes, Audio Studio, Mini-Player, DRM Deck & DJ Voice clients |
| `sc-spike` | CLI harness for unauthenticated discovery, auth smoke tests, Option B action launches, and audio crossfade checks |

### Useful `sc-spike` Commands

```powershell
.\target\release\sc-spike.exe status --discover
.\target\release\sc-spike.exe login
.\target\release\sc-spike.exe phase1-smoke
.\target\release\sc-spike.exe open-action https://soundcloud.com/you/likes
.\target\release\sc-spike.exe crossfade --from-likes --track-a-secs 10 --crossfade-secs 4 --track-b-secs 8
```

---

## License

MIT — see [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

See [ARCHITECTURE.md](ARCHITECTURE.md) and [CHANGELOG.md](CHANGELOG.md) for design decisions and change history.

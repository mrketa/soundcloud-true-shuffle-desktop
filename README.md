<p align="center">
  <img src="packaging/logo.png" width="112" alt="SoundCloud True Shuffle Desktop logo" />
</p>

<h1 align="center">SoundCloud True Shuffle Desktop</h1>

<p align="center">
  A lightweight, native Rust SoundCloud player for Windows, macOS, and Linux — built for true collection-wide shuffle, gapless dual-deck audio, low RAM while gaming, and optional local AI DJ transitions.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-Edition_2024-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust Edition 2024" />
  <img src="https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows x64" />
  <img src="https://img.shields.io/badge/macOS-arm64%20%7C%20x64-000000?style=flat-square&logo=apple&logoColor=white" alt="macOS arm64 and x64" />
  <img src="https://img.shields.io/badge/Linux-x86__64-FCC624?style=flat-square&logo=linux&logoColor=black" alt="Linux x86_64" />
  <a href="https://mrketa.github.io/soundcloud-true-shuffle-desktop/"><img src="https://img.shields.io/badge/Docs-Script_%26_Companion_API-FF5500?style=flat-square" alt="API Documentation" /></a>
  <img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="License: MIT" />
</p>

<p align="center">
  <img src="docs/screenshots/main-obsidian.png" alt="SoundCloud True Shuffle Desktop — Obsidian Main View" width="100%" />
</p>

---

## Highlights

- **4 Distinct Layouts, 13 Themes, First-Run Setup Wizard & 10 Languages** — Custom-drawn native `iced` interface with **Studio Matte** (`10px` Bento islands), **Liquid Glass (Windows 11 DWM Acrylic Hyperglass)** with floating frosted islands and detached capsule dock, **Apple Music** (`54px` top LCD Now-Playing toolbar, sidebar search, crimson Play/Shuffle pills, no bottom dock), and **Spotify** (`#000000` shell with rounded `#121212` islands, pill search, and artwork-tinted hero wash), plus a guided **3-step First-Run Onboarding Wizard** (Language & live Theme picker, optional AI DJ voice download, SoundCloud sign-in — re-openable anytime in Settings). Includes **13 themes** (Obsidian, Liquid Glass, Apple Music, Spotify, SoundCloud, Catppuccin Mocha/Macchiato/Latte, Tokyo Night, Dracula, Nord, Gruvbox Dark, Rosé Pine) and **10 languages + OS auto-detect** (`English`, `Deutsch`, `Español`, `Français`, `Português`, `Italiano`, `Polski`, `Русский`, `Türkçe`, `日本語`) with live UI & tray switching.
- **Repeat Modes, Artist Pages, Track Radio & Dock Device Switcher (`v0.4.0`)** — Full **Repeat (`Off` / `All` / `One`)** support in the dock, Apple Music toolbar, and fullscreen view (including gapless single-track looping). Click any artist name anywhere in the app to open a dedicated **Artist Page** (avatar, followers, playlists strip, tracks), start **Track Radio** (`fetch_related_tracks`) from context menus or the Now Playing panel, and switch audio outputs instantly from the **Output-Device Switcher popover** in the dock.
- **Gaming / Low-RAM Tray Mode & Tuned Performance** — Native playback with ~0% GPU in tray mode (render surface torn down while audio, SMTC, and global hotkeys stay active), throttled background ticks (`500–1000 ms` active, `60 s` idle), single-decode `96×96` RGBA list thumbnails (`~11.9×` less RGBA texture RAM on real caches), zero-copy track/queue views, `canvas::Cache` for static icons/editors, lock-free theme lookups, and a coalescing async SQLite writer (`sc-persist-writer`).
- **Lock-Free Dual-Deck Audio & Studio FX** — Zero-alloc/zero-dealloc mixer built on `symphonia`, `rubato`, `rtrb`, and `cpal` (WASAPI / CoreAudio / ALSA-PulseAudio-PipeWire). Plays HLS AAC fMP4, Progressive/HLS MP3, and AES-128 streams with **Custom-Bézier Crossfade** (Linked/Split, 9 built-in + 20 custom presets), **5-Band biquad EQ** (6 built-in + 20 custom presets), **Varispeed / Slowed + Reverb / Nightcore FX** (cubic Hermite resampling + Freeverb-style stereo reverb, 5 presets, up to `384 kHz` DACs), **ITU-R BS.1770-4 Auto-Level Loudness Normalization** (`-16 / -14 / -11 LUFS` targets + zero-alloc safety limiter), soft-clipping, **cubic perceptual volume** (`v³`), Sleep Timer, and automatic device-change recovery.
- **Live Synced Lyrics** — Dedicated `Lyrics` tab in the Queue panel and side-by-side Fullscreen view powered by LRCLIB / iTunes enrichment, auto-scroll with manual-scroll pause, click-to-seek lines, instrumental & plain-lyrics fallback, and cache-bypassing retry.
- **Smart Queue & True Shuffle** — Fisher–Yates collection-wide shuffle without repeat loops, multi-source deduplicated merge, **Saved Multi-Source Mixes**, **Drag & Drop reordering**, persistent **Track & Artist Blocklist** (SQLite v4), background live-sync (`300 s`), Play-Next FIFO, Direct-Slot-Move, right-click context menus, History, Listening Stats, and queue permalink export.
- **Floating DJ Chat, Autonomous DJ Radio & 3-Tier Local AI DJ Voice** — Click the animated **DJ Orb** in the dock (or top bar on Apple Music) to open the floating iMessage-style DJ chat with spring-eased bubbles, typing dots, and quick chapter chips (7 chapter kinds: Genre Spotlight, Heavy Rotation, Throwbacks, Artist Spotlight, Fresh Discovery, From Your Feed, Energy Set) with 1-click **Vibe Skip**, automatic genre-targeted SoundCloud discovery, and harmonic/energy transition optimization (Camelot key, BPM, genre, artist spacing). Optionally enable local CPU-synthesized DJ voice announcements via `sc-dj-voice` in 3 tiers — **Ultra · 44kHz** (Supertonic 3, ~380 MB), **Balanced · HD** (Kokoro 82M, ~88 MB), or **Lite · Fast** (KittenTTS Nano, ~26 MB) — with **8 US/UK hosts** including **`Ben · US Studio Radio`**, broadcast studio-mic DSP, seamless multi-voice auditioning, smooth music ducking, and **0 MB RAM when turned off**.
- **On-Demand Low-RAM DRM Deck** — Plays SoundCloud Go+ Widevine tracks legally through an on-demand sidecar only when needed: stripped hidden WebView2 on Windows, or an installed Chromium browser (Chrome / Brave / Edge / Vivaldi) driven via headless CDP on macOS & Linux for Widevine support (falling back to WKWebView / WebKitGTK if none is installed), with overlapping crossfade back to the native engine.
- **Native Desktop Integration & Customizable Global Hotkeys (Windows / macOS / Linux)** — Single-instance launch with wake signaling (Named Mutex/Event on Windows, Unix socket on macOS/Linux), system media controls (SMTC / Now Playing / MPRIS2), tray icon (`ksni` StatusNotifierItem on Linux, AppKit on macOS, Win32 on Windows), **freely rebindable Global Hotkeys** (with per-action disable, duplicate/OS conflict detection, and 1-click reset; best-effort on X11; pure Wayland restricts global grabs), Always-on-Top Mini-Player, Launch-at-Login toggle, optional Discord Rich Presence (off by default), and Portable Mode (`portable.mode` / `portable.txt`).
- **Sandboxed Script API & Localhost Companion API** — Pure-Rust `boa_engine` JS sandbox (0 MB RAM when off) with 11 granular permissions, SHA-256 re-approval, isolated KV storage, SSRF-hardened `sc.net.fetch`, opt-in `127.0.0.1` HTTP + WebSocket API for OBS/Stream Deck/bots, 3 starter scripts, and a 1-click **Copy AI Spec** button so anyone can vibecode scripts safely. Full docs: **[Script & Companion API Documentation](https://mrketa.github.io/soundcloud-true-shuffle-desktop/)** (`llms-full.txt` available for AI assistants).
- **1-Click SHA-256 Auto-Updater & Redacted Diagnostics** — In-app release downloader with streaming `SHA256SUMS.txt` verification and silent/portable/AppImage handoff, plus rolling `5 × 2 MB` redacted logs, forced-backtrace crash reports, sidecar `stderr` capture, and 1-click Markdown bug reports.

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

## Installation & Build from Source

### Pre-Built Packages (on Releases)

- **Windows (x64):** `win64-setup.exe` (11-language Inno Setup installer), `win64-portable.zip`, or `win64.zip`.
- **macOS (arm64 / x86_64, CI-built / Community-tested):** `.dmg` disk image (drag into `/Applications`). Because builds are ad-hoc signed without an Apple Developer ID, run `xattr -cr "/Applications/SoundCloud True Shuffle Desktop.app"` once (or right-click → Open) if Gatekeeper blocks first launch. Local AI DJ Voice runs on Apple Silicon (`arm64`); Intel macOS (`x86_64`) supports full native audio playback, EQ, crossfade, True Shuffle, and True DJ queue optimization (ONNX Runtime no longer ships Intel macOS binaries).
- **Linux (x86_64):** `.deb` (Debian/Ubuntu/Mint), `.AppImage`, or portable `.tar.gz`. Requires `libasound2`, `libgtk-3-0`, `libwebkit2gtk-4.1-0`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libwayland-client0`, and `libssl3`. On minimal window managers without a D-Bus Secret Service daemon, session tokens fall back to a `0600` file under `~/.local/share/sc-desktop-player/session.json`.

> **DRM Note across OSes:** Non-DRM tracks (HLS AAC, MP3, AES-128) play natively on Windows, macOS, and Linux with full EQ/Crossfade/Auto-Level. For Widevine-protected SoundCloud Go+ tracks, Windows uses WebView2 out of the box, while macOS and Linux automatically reuse an installed Chromium browser (Chrome, Brave, Edge, Vivaldi, or Chromium) on-demand via headless CDP for full Widevine CDM support (falling back to WKWebView / WebKitGTK if none is installed). You can override backend selection with `SC_DRM_BACKEND=cdp|webview` and `SC_DRM_CHROME_PATH`.

### Package Managers

Ready-to-use manifests are maintained under [`packaging/`](packaging/) and generated with verified release SHA-256 checksums on every release as `SoundCloud-True-Shuffle-Desktop-v<version>-package-manifests.zip`:

- **WinGet (Windows):** [`packaging/winget/`](packaging/winget/) (`mrketa.SoundCloudTrueShuffleDesktop` v1.6.0 multi-file Inno manifest)
- **Scoop (Windows):** [`packaging/scoop/soundcloud-true-shuffle-desktop.json`](packaging/scoop/soundcloud-true-shuffle-desktop.json) (portable ZIP with persistent `data/` directory and `autoupdate`)
- **Homebrew Cask (macOS arm64 & Intel):** [`packaging/homebrew/soundcloud-true-shuffle-desktop.rb`](packaging/homebrew/soundcloud-true-shuffle-desktop.rb)
- **AUR (Arch Linux):** [`packaging/aur/PKGBUILD`](packaging/aur/PKGBUILD) & [`.SRCINFO`](packaging/aur/.SRCINFO) (`soundcloud-true-shuffle-desktop-bin`)

Regenerate manifests for any release checksums file:

```bash
python3 packaging/generate-package-manifests.py --version 0.4.0 --checksums dist/SHA256SUMS.txt --out-dir dist/manifests
```

### Build Prerequisites

- **Windows 10/11 (x64):** [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (preinstalled on modern Windows 10/11), Rust stable (`x86_64-pc-windows-msvc`), optional **Inno Setup 6** (`ISCC.exe`).
- **macOS 12+ (arm64 / x86_64):** Xcode Command Line Tools (`xcode-select --install`), Rust stable. Uses system WKWebView, Keychain, CoreAudio, and `sips`/`iconutil`/`hdiutil`.
- **Linux (Ubuntu/Debian example):**
  ```bash
  sudo apt-get install -y libasound2-dev libgtk-3-dev libwebkit2gtk-4.1-dev \
    libxdo-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libssl-dev pkg-config
  ```

### Build, Test & Package

```powershell
# Windows: test, build & package
cargo test --workspace
cargo build --release --workspace
python packaging\generate_icon.py
powershell -ExecutionPolicy Bypass -File packaging\build-release.ps1
```

```bash
# macOS: build .app + .dmg
bash packaging/build-macos.sh

# Linux: build .deb + .tar.gz (+ .AppImage if appimagetool is installed)
bash packaging/build-linux.sh
```

> **Portable Mode:** Place an empty `portable.mode` (or `portable.txt`) file next to `sc-desktop-player` to store settings, SQLite library, stats, exports, artwork cache, and optional AI DJ Voice models under `./data/`.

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

### Global (Defaults — Rebindable in Settings, Active in Tray & Fullscreen Games)

| Shortcut | Action |
| --- | --- |
| `Ctrl+Alt+P` | Play / Pause |
| `Ctrl+Alt+Left` / `Ctrl+Alt+Right` | Previous / Next Track |
| `Ctrl+Alt+Up` / `Ctrl+Alt+Down` | Volume `+5%` / `-5%` |
| `Ctrl+Alt+M` | Mute / Unmute |
| `Ctrl+Alt+L` | Open Option B Like Window |

---

## Privacy & Security

- **Encrypted Credential Storage:** SoundCloud session tokens are stored in Windows Credential Manager, macOS Keychain, or Linux Secret Service (service: `sc-desktop-player`, split into `<= 2,000`-byte entries; minimal Linux WMs without Secret Service fall back to a `0600` JSON file).
- **Transparent Option B Writes:** All reads and normal playback run natively in Rust. User-initiated write actions (Like/Unlike, Save Playlist, or verification prompts) open a visible, user-controlled WebView2 window seeded with your session on `soundcloud.com`. No hidden browser automation, no CAPTCHA or anti-bot bypass.
- **Strict DataDome `403` Guard:** Any `403` anti-bot challenge halts immediately without retrying and lets the user resolve it directly.
- **Zero Telemetry:** No analytics, tracking beacons, or external reporting.
- **Opt-In Voice Models:** No AI voice models are bundled in the repository or installers. Models are downloaded from HuggingFace only when you enable AI DJ Voice, and run locally on your device.

---

## Workspace Overview

All 12 crates in `crates/`:

| Crate | Purpose |
| --- | --- |
| `sc-model` | Platform-independent domain models, transcoding classification, theme/layout modes, settings (`RepeatMode`, `HotkeyAction`, `GlobalHotkeyBindings`), and AI DJ Voice enums |
| `sc-auth` | Encrypted credential store (Windows Credential Manager / macOS Keychain / Linux Secret Service with `0600` fallback), JWT `client_id` extraction, token refresh, and helper launcher |
| `sc-api` | `api-v2` client (`reqwest`), `ClientIdPool`, DataDome `403` guard, `401` recovery, artist/related-track endpoints, and signed stream cache |
| `sc-audio` | Lock-free dual-deck mixer (`WASAPI` / `CoreAudio` / `ALSA`-`Pulse`-`PipeWire`), HLS/MP3/AES-128 decoding, Bézier crossfade, 5-band EQ, Varispeed + Reverb FX, ITU-R BS.1770-4 auto-level, cubic volume, voice ducking |
| `sc-shuffle` | `TrueShuffleQueue`, `RepeatMode` (`Off`/`All`/`One`), multi-source merge, `TrackRadio`, live-sync diffing, Play-Next FIFO, Direct-Slot-Move, True DJ / DJ Radio optimizer & script generator |
| `sc-storage` | Bundled SQLite (`WAL`, `user_version = 4`), SHA-256 LRU artwork cache (150 MB default), blocklist, saved mixes, stats, and Portable Mode |
| `sc-platform` | Single-instance mutex/socket wake, system tray, SMTC / Now Playing / MPRIS2, customizable cross-platform global hotkeys, autostart, HTTPS URL opener, optional Discord RPC |
| `sc-scripts` | Pure-Rust `boa_engine` sandboxed JS Script API (11 permissions, SSRF-hardened fetch, isolated KV) and opt-in `127.0.0.1` HTTP + WebSocket Companion API |
| `sc-dj-voice` | Opt-in local neural TTS sidecar (`ort` + `misaki-rs`) in 3 tiers: Supertonic 3 (`Ultra · 44kHz`), Kokoro 82M (`Balanced · HD`), and KittenTTS Nano (`Lite · Fast`) |
| `sc-login-helper` | Ephemeral WebView/CDP helper for sign-in, Option B actions, and on-demand DRM playback |
| `sc-app` | Console-free `sc-desktop-player` (`iced::daemon`, `tiny-skia`), 4 layouts / 13 themes, 10 languages, floating DJ chat, Artist pages, Audio Studio, Mini-Player, DRM Deck, Auto-Updater & Diagnostics |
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

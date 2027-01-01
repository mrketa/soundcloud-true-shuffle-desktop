<p align="center">
  <img src="packaging/logo.png" width="112" alt="SoundCloud True Shuffle Desktop logo" />
</p>

<h1 align="center">SoundCloud True Shuffle Desktop</h1>

<p align="center">
  <strong>The native SoundCloud desktop app that actually shuffles your entire library.</strong><br />
  Gapless audio, Studio EQ &amp; Crossfade, synced lyrics, local AI DJ, 4 native layouts, and ~0% GPU in tray mode. Available for Windows, macOS, and Linux.
</p>

<p align="center">
  <a href="https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/latest"><img src="https://img.shields.io/github/v/release/mrketa/soundcloud-true-shuffle-desktop?style=flat-square&color=FF5500&label=Release" alt="Latest Release" /></a>
  <img src="https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows x64" />
  <img src="https://img.shields.io/badge/macOS-arm64%20%7C%20x64-000000?style=flat-square&logo=apple&logoColor=white" alt="macOS arm64 and x64" />
  <img src="https://img.shields.io/badge/Linux-x86__64-FCC624?style=flat-square&logo=linux&logoColor=black" alt="Linux x86_64" />
  <a href="https://mrketa.github.io/soundcloud-true-shuffle-desktop/"><img src="https://img.shields.io/badge/Docs-Script_%26_API-FF5500?style=flat-square" alt="Script & Companion API Documentation" /></a>
  <img src="https://img.shields.io/badge/License-MIT-green?style=flat-square" alt="License: MIT" />
</p>

<p align="center">
  <a href="https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/latest"><strong>Download Latest</strong></a>
  &nbsp;&middot;&nbsp;
  <a href="#why-switch-from-the-browser">Why Switch?</a>
  &nbsp;&middot;&nbsp;
  <a href="#performance-vs-browser">Performance</a>
  &nbsp;&middot;&nbsp;
  <a href="#features">Features</a>
  &nbsp;&middot;&nbsp;
  <a href="#screenshots">Screenshots</a>
  &nbsp;&middot;&nbsp;
  <a href="https://mrketa.github.io/soundcloud-true-shuffle-desktop/">Script &amp; API Docs</a>
</p>

<p align="center">
  <img src="docs/screenshots/main-obsidian.png" alt="SoundCloud True Shuffle Desktop: Obsidian Main View" width="100%" />
</p>

---

## Why switch from the browser?

SoundCloud's web player only shuffles the few dozen tracks currently loaded in your tab, while keeping RAM and GPU busy in the background as you game or work. **SoundCloud True Shuffle Desktop** replaces that browser tab with a fast, native desktop player.

| | SoundCloud in Browser | SoundCloud True Shuffle Desktop |
| --- | --- | --- |
| **Shuffle** | Loops the ~50 tracks currently loaded | **True shuffle** across your entire library & merged playlists |
| **While Gaming** | Heavy browser tab eats RAM & GPU | **Tray mode (~0% GPU):** music, media keys & hotkeys stay active |
| **Sound & Transitions** | Plain playback, uneven track loudness | **Gapless crossfade**, 5-band EQ, Auto-Level & Slowed / Nightcore |
| **Look & Feel** | One fixed web interface | **4 native layouts** (Studio Matte, Liquid Glass, Apple Music, Spotify) & **13 themes** |
| **Discovery & Vibes** | Manual queue skipping | **Floating AI DJ** (vibe chapters, 1-click skip, optional local voice) & **Track Radio** |
| **Lyrics & Controls** | None | **Synced live lyrics**, Artist pages, dock output switcher & Mini-Player |
| **Privacy** | Web trackers & bloat | **Zero telemetry**, OS keychain login, 100% open source |

---

## Performance vs. Browser

Because the app is written in native Rust instead of wrapping a Chromium browser (Electron), it uses a fraction of the resources and stays completely out of the way during games or heavy workloads.

| Metric | SoundCloud in Chromium Browser *(typical)* | SoundCloud True Shuffle Desktop *(v0.4.2)* | Advantage |
| --- | --- | --- | --- |
| **Background / Tray RAM** | ~450 - 900 MB *(browser + renderer + GPU)* | **~57 MB Private** *(~7 MB Working Set)* | **~7 - 15x less RAM** |
| **GPU Usage in Tray** | Active browser compositor & animations | **0% GPU** *(window surface destroyed)* | **Zero GPU contention** |
| **Idle CPU (Window / Tray)** | ~1 - 5% CPU *(JS timers & DOM updates)* | **0.01% total CPU** *(15.6 ms over 10 s)* | **Virtually zero CPU** |
| **Heavy Library Scrolling** | DOM reflows & infinite-scroll stutter | **0.23% total CPU** *(virtualized 10,000+ tracks)* | **Instant, jitter-free** |
| **Core Audio Engine** | Web Audio + JS garbage collection | **~8.7 MB Private / 0.08% CPU** *(lock-free native)* | **No GC audio glitches** |
| **Unused Optional Features** | Bundled scripts stay resident in memory | **0 MB RAM** *(AI DJ Voice, Scripts, DRM helper)* | **Spawned only on demand** |

<sub>Measured on Windows 11 x64 (16-thread CPU) in `v0.4.1` release builds: default DX12 low-power GPU mode `~162 MB` active idle Working Set (`0.01%` total CPU, `44` threads), optional Ultra-Low-RAM software renderer (`tiny-skia`) `~72 MB` Working Set / `~67 MB` Private RAM idle, rapid scrolling `0.23%` total CPU, tray mode `~57 MB` Private / `~7 MB` Working Set with `0` visible windows. Core dual-deck crossfade benchmark: `8.67 MB` Private / `25.34 MB` Working Set and `0.08%` system CPU.</sub>

---

## Features

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>True Shuffle &amp; Smart Queue</strong><br />
      Shuffle thousands of Likes and multiple playlists together without repeat loops. Save multi-source mixes, drag-and-drop reorder, block tracks or artists, and switch between <code>Repeat Off / All / One</code>.
    </td>
    <td width="50%" valign="top">
      <strong>Audio Studio &amp; FX</strong><br />
      Gapless dual-deck playback with a visual Bézier crossfade editor, 5-band equalizer, Slowed + Reverb / Nightcore varispeed, and Auto-Level loudness normalization so every track hits the same volume.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>Floating AI DJ &amp; Track Radio</strong><br />
      Click the animated DJ orb for Spotify-style radio chapters, 1-click Vibe Skip, and genre discovery, or launch Track Radio from any song. Optionally enable 100% local AI voice hosts (3 quality tiers, 0 MB RAM when off).
    </td>
    <td width="50%" valign="top">
      <strong>4 Native Layouts &amp; 13 Themes</strong><br />
      Pick <strong>Studio Matte</strong>, <strong>Windows 11 Liquid Glass</strong>, <strong>Apple Music</strong>, or <strong>Spotify</strong> right inside the guided first-run setup wizard. Available in <strong>10 languages</strong> with instant live switching.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>Synced Lyrics &amp; Artist Pages</strong><br />
      Follow click-to-seek lyrics in the queue panel or fullscreen view, click any artist name to browse their profile &amp; playlists, and switch audio output devices right from the dock.
    </td>
    <td width="50%" valign="top">
      <strong>Built for Gaming &amp; Multitasking</strong><br />
      Close to the system tray for ~0% GPU usage while keeping media keys, customizable global hotkeys, Always-on-Top Mini-Player, Sleep Timer, and optional Discord Rich Presence active.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>Scriptable &amp; OBS-Ready</strong><br />
      Run sandboxed JS scripts or connect OBS, Stream Deck, and bots via the opt-in localhost Companion API, with a 1-click <em>Copy AI Spec</em> button to vibecode custom plugins. <a href="https://mrketa.github.io/soundcloud-true-shuffle-desktop/">Read the Docs &rarr;</a>
    </td>
    <td width="50%" valign="top">
      <strong>Auto-Updates &amp; Portable Mode</strong><br />
      Built-in 1-click SHA-256 verified updates, redacted diagnostic bug reports, and full Portable Mode simply by placing an empty <code>portable.mode</code> file next to the app.
    </td>
  </tr>
</table>

---

## Screenshots

<p align="center">
  <img src="docs/screenshots/audio-studio.png" alt="Audio Studio: Custom Bézier Crossfade and 5-Band Equalizer" width="100%" />
  <br />
  <sub><strong>Audio Studio:</strong> Custom Bézier crossfade editor (Linked/Split) and 5-band equalizer</sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/settings-catppuccin.png" alt="Settings: Catppuccin Mocha Theme" width="100%" />
      <br />
      <sub><strong>Settings:</strong> Catppuccin Mocha theme</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/light-now-playing.png" alt="Catppuccin Latte (Light): Now Playing Showcase" width="100%" />
      <br />
      <sub><strong>Catppuccin Latte (Light):</strong> Now Playing showcase</sub>
    </td>
  </tr>
</table>

---

## Download & Install

Grab the latest release for your platform from the **[Releases page](https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/latest)**:

| Platform | Recommended Download | Notes |
| --- | --- | --- |
| **Windows** (`x64`) | `win64-setup.exe` or `win64-portable.zip` | 11-language installer & built-in auto-updater |
| **macOS** (`arm64` / `x64`) | `macos-arm64.dmg` or `macos-x86_64.dmg` | Drag to `/Applications` *(see macOS note below)* |
| **Linux** (`x86_64`) | `.AppImage`, `.deb`, or `.tar.gz` | Ubuntu/Debian, Arch (AUR), and portable builds |

<details>
<summary><strong>Package Managers (WinGet, Scoop, Homebrew, AUR) &amp; Portable Mode</strong></summary>

Ready-to-use manifests are maintained under [`packaging/`](packaging/) and attached to every release as `SoundCloud-True-Shuffle-Desktop-v<version>-package-manifests.zip` with verified SHA-256 checksums:

- **WinGet (Windows):** [`packaging/winget/`](packaging/winget/) (`mrketa.SoundCloudTrueShuffleDesktop`)
- **Scoop (Windows):** [`packaging/scoop/soundcloud-true-shuffle-desktop.json`](packaging/scoop/soundcloud-true-shuffle-desktop.json)
- **Homebrew Cask (macOS):** [`packaging/homebrew/soundcloud-true-shuffle-desktop.rb`](packaging/homebrew/soundcloud-true-shuffle-desktop.rb)
- **AUR (Arch Linux):** [`packaging/aur/PKGBUILD`](packaging/aur/PKGBUILD) & [`.SRCINFO`](packaging/aur/.SRCINFO) (`soundcloud-true-shuffle-desktop-bin`)

**Portable Mode:** Place an empty `portable.mode` (or `portable.txt`) file next to `sc-desktop-player` to store settings, library database, stats, exports, artwork cache, and optional AI DJ Voice models under `./data/`.

</details>

<details>
<summary><strong>Platform Notes (macOS Gatekeeper, Linux Libraries &amp; SoundCloud Go+ DRM)</strong></summary>

- **macOS Gatekeeper & Intel Macs:** Releases are ad-hoc signed (no Apple Developer ID). If Gatekeeper blocks first launch, run `xattr -cr "/Applications/SoundCloud True Shuffle Desktop.app"` once (or right-click → Open). Local AI DJ Voice runs on Apple Silicon (`arm64`); Intel (`x86_64`) supports all playback, EQ, crossfade, True Shuffle, and DJ queue features (ONNX Runtime no longer ships Intel macOS binaries).
- **Linux Runtime Libraries:** Requires `libasound2`, `libgtk-3-0`, `libwebkit2gtk-4.1-0`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libwayland-client0`, and `libssl3`. On minimal window managers without a D-Bus Secret Service daemon, session tokens fall back to a `0600` file at `~/.local/share/sc-desktop-player/session.json`.
- **SoundCloud Go+ (Widevine DRM):** Non-DRM tracks play natively on all OSes with full Studio FX. Widevine-protected Go+ tracks spin up an on-demand DRM sidecar only when needed: hidden WebView2 on Windows, or an installed Chromium browser (Chrome, Brave, Edge, Vivaldi, Chromium) via headless CDP on macOS & Linux (falling back to WKWebView / WebKitGTK). Override with `SC_DRM_BACKEND=cdp|webview` and `SC_DRM_CHROME_PATH`.

</details>

<details>
<summary><strong>Keyboard Shortcuts (In-Window &amp; Customizable Global Hotkeys)</strong></summary>

#### In-Window

| Shortcut | Action |
| --- | --- |
| `Space` | Play / Pause |
| `Left` / `Right` | Seek `-5 s` / `+5 s` |
| `Ctrl+Left` / `Ctrl+Right` | Previous / Next Track |
| `Ctrl+Up` / `Ctrl+Down` | Volume `+5%` / `-5%` |
| `M` | Mute / Unmute |
| `Ctrl+B` | Collapse / Expand Sidebar |
| `Ctrl+F` | Filter Current List |
| `Ctrl+K` | Focus Search / Paste URL |
| `F11` | Toggle Fullscreen |
| `Esc` | Cancel Edit / Close Popover |

#### Global Defaults *(fully rebindable in Settings, active in Tray & Fullscreen Games)*

| Shortcut | Action |
| --- | --- |
| `Ctrl+Alt+P` | Play / Pause |
| `Ctrl+Alt+Left` / `Ctrl+Alt+Right` | Previous / Next Track |
| `Ctrl+Alt+Up` / `Ctrl+Alt+Down` | Volume `+5%` / `-5%` |
| `Ctrl+Alt+M` | Mute / Unmute |
| `Ctrl+Alt+L` | Open SoundCloud Like Window |

</details>

---

## Privacy & Security

- **OS-Encrypted Login:** Session tokens are stored in Windows Credential Manager, macOS Keychain, or Linux Secret Service (with a `0600` fallback on minimal Linux setups).
- **Safe Account Actions:** Likes, unlikes, and playlist saves open a visible, user-controlled `soundcloud.com` window, with no hidden browser automation and no anti-bot or CAPTCHA bypassing.
- **Zero Telemetry:** No analytics, tracking beacons, or background reporting.
- **Opt-In Local AI:** No voice models are bundled with the app or installers. They download from HuggingFace only if you turn on AI DJ Voice, and run 100% locally on your CPU.

---

## For Developers

Built in **Rust (Edition 2024)** as a modular 12-crate workspace. Check out [ARCHITECTURE.md](ARCHITECTURE.md), [CHANGELOG.md](CHANGELOG.md), and the [Script & Companion API Docs](https://mrketa.github.io/soundcloud-true-shuffle-desktop/) (`llms-full.txt` included for AI coding assistants).

<details>
<summary><strong>Build &amp; Package from Source (Windows, macOS, Linux)</strong></summary>

#### Prerequisites
- **Windows 10/11 (x64):** [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/), Rust stable (`x86_64-pc-windows-msvc`), optional **Inno Setup 6** (`ISCC.exe`).
- **macOS 12+ (`arm64` / `x64`):** Xcode Command Line Tools (`xcode-select --install`), Rust stable.
- **Linux (Ubuntu/Debian):**
  ```bash
  sudo apt-get install -y libasound2-dev libgtk-3-dev libwebkit2gtk-4.1-dev \
    libxdo-dev libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libssl-dev pkg-config
  ```

#### Commands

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

# Regenerate package manager manifests from checksums
python3 packaging/generate-package-manifests.py --version 0.4.2 --checksums dist/SHA256SUMS.txt --out-dir dist/manifests
```

</details>

<details>
<summary><strong>Workspace Crates (12) &amp; Dev CLI</strong></summary>

| Crate | Purpose |
| --- | --- |
| `sc-model` | Domain models, theme/layout modes, settings (`RepeatMode`, `GlobalHotkeyBindings`), AI DJ Voice enums |
| `sc-auth` | OS keychain credential store, JWT `client_id` extraction, token refresh, login helper launcher |
| `sc-api` | `api-v2` HTTP client (`reqwest`), `ClientIdPool`, DataDome `403` guard, artist/related-track endpoints, stream cache |
| `sc-audio` | Lock-free dual-deck mixer (`symphonia`, `rubato`, `rtrb`, `cpal`), Bézier crossfade, 5-band EQ, Varispeed + Reverb, ITU-R BS.1770-4 auto-level, voice ducking |
| `sc-shuffle` | `TrueShuffleQueue`, `RepeatMode`, multi-source merge, `TrackRadio`, live-sync diffing, DJ Radio optimizer & script generator |
| `sc-storage` | Bundled SQLite (`WAL`), SHA-256 LRU artwork cache, blocklist, saved mixes, stats, Portable Mode |
| `sc-platform` | Single-instance wake, system tray, SMTC / Now Playing / MPRIS2, rebindable cross-platform global hotkeys, autostart, optional Discord RPC |
| `sc-scripts` | Pure-Rust `boa_engine` sandboxed JS Script API (11 permissions, SSRF-hardened fetch, isolated KV) & opt-in `127.0.0.1` HTTP/WebSocket Companion API |
| `sc-dj-voice` | Opt-in local neural TTS sidecar (`ort` + `misaki-rs`): Supertonic 3 (`Ultra`), Kokoro 82M (`Balanced`), KittenTTS Nano (`Lite`) |
| `sc-login-helper` | Ephemeral WebView/CDP helper for sign-in, Option B actions, and on-demand DRM playback |
| `sc-app` | `sc-desktop-player` (`iced::daemon`, `tiny-skia`), 4 layouts / 13 themes, 10 languages, floating DJ chat, Artist pages, Audio Studio, Mini-Player, Auto-Updater |
| `sc-spike` | Dev CLI harness for discovery, auth smoke tests, Option B launches, and crossfade checks |

```powershell
# Useful sc-spike dev commands
.\target\release\sc-spike.exe status --discover
.\target\release\sc-spike.exe login
.\target\release\sc-spike.exe phase1-smoke
.\target\release\sc-spike.exe crossfade --from-likes --track-a-secs 10 --crossfade-secs 4 --track-b-secs 8
```

</details>

---

<p align="center">
  MIT License &middot; <a href="LICENSE">LICENSE</a> &middot; <a href="THIRD_PARTY_NOTICES.md">Third-Party Notices</a> &middot; <a href="ARCHITECTURE.md">Architecture</a> &middot; <a href="CHANGELOG.md">Changelog</a>
</p>

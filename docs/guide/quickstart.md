# Quickstart

Get your first sandboxed JavaScript plugin running in under a minute — no Node.js, Python, or compiler required.

## 1. Enable the Script Engine

1. Open **SoundCloud True Shuffle Desktop** (`v0.2.0` or later).
2. Click the **Settings** gear icon in the top-right title bar.
3. Scroll to **Scripts & API** and turn on **Script Engine**.

> When **Script Engine** is turned off, zero script threads or JS runtimes are spawned (**0 MB RAM overhead**).

## 2. Find Your Scripts Folder

Click **Scripts Folder** inside **Settings → Scripts & API**, or open it directly:

| Platform / Mode | Scripts Folder Path |
| --- | --- |
| **Windows** | `%LOCALAPPDATA%\sc-desktop-player\scripts\` |
| **macOS** | `~/Library/Application Support/sc-desktop-player/scripts/` |
| **Linux** | `~/.local/share/sc-desktop-player/scripts/` |
| **Portable Mode** | `<app-folder>/data/scripts/` |

Only top-level `*.js` files up to **512 KB** are loaded. Dotfiles and subdirectories (such as `.storage/`) are ignored.

## 3. Install the Starter Scripts

Click **Examples** inside **Settings → Scripts & API** to write 5 ready-made starter scripts into your scripts folder (existing files are never overwritten):

- `night-mode-eq.js` — Automatically enables the **Late Night** EQ preset after your chosen hour.
- `auto-skip-short-tracks.js` — Skips intros/skits shorter than a configurable threshold in seconds.
- `custom-dj-announcer.js` — Adds a **Sidebar** button that makes the local AI DJ voice announce the current track.
- `smart-scrobble-and-copy.js` — Logs scrobble-ready listens on `track_ended` and binds `Ctrl+Shift+C` to copy the active track using write-only `ui:clipboard`.
- `live-lyrics-and-info.js` — Fetches clean album metadata and synced lyrics from iTunes Search + LRCLIB and displays the active lyric line in the sidebar status badge.

## 4. Review Permissions & Enable

Every new script starts **disabled** by default. Under **Settings → Scripts & API**:

1. Review the script's human-readable **Permissions** list (and any `@connect` HTTPS domains).
2. Flip the script's toggle **ON**.
3. If the script calls `sc.ui.registerSetting(...)`, its controls render natively right below the row (`toggle`, `slider`, `select`, `text`, or `button`).

::: warning Permission Changes Auto-Pause Scripts
If you edit a script file on disk and change its `// @permissions` or `// @connect` header, its SHA-256 fingerprint changes and the app automatically pauses it until you review and re-enable it.
:::

## 5. Reload & Inspect Logs

After editing a `.js` file, click **Reload**. Any `sc.log(...)`, `sc.warn(...)`, `sc.error(...)` output or runtime errors appear inline beneath the script row with a **Copy Logs** button.

Next steps:
- Let an LLM write custom plugins with the [Vibecoding Guide](/guide/vibecoding).
- Explore every method and event in the [JavaScript Script API](/api/script-api).
- Connect OBS Studio, Twitch bots, or Stream Deck with the [Localhost Companion API](/api/companion-api).

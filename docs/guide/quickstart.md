# Quickstart

Run your first sandboxed JavaScript plugin in under a minute — no Node.js, Python, or compiler required.

## In-App Script vs Companion API

Not sure which integration style fits your idea?

| | In-App JS Script | Companion API (HTTP / WS) |
| --- | --- | --- |
| **Runs where** | Inside the desktop app (`boa_engine`) | External tool, OBS, bot, or Stream Deck |
| **External runtime needed?** | No — just drop in a `.js` file | Whatever your tool uses (HTML, Python, curl, …) |
| **Best for** | EQ automation, custom hotkeys, DJ announcements, badges | OBS overlays, Twitch commands, Stream Deck buttons |
| **Setup** | Toggle **Script Engine** ON | Toggle **Localhost Companion API** ON + copy token |

This page walks through **In-App JS Scripts**. For external apps, jump to the [Companion API](/api/companion-api).

---

## 1. Enable the Script Engine

1. Open **SoundCloud True Shuffle Desktop** (`v0.2.5` or `v0.2.0+`).
2. Click the **Settings** gear icon in the top-right title bar.
3. Scroll to **Scripts & API** and switch **Script Engine** **ON**.

::: tip Zero Idle Overhead
When **Script Engine** is turned off, no background VM thread or JS runtime is spawned (**0 MB RAM overhead**).
:::

## 2. Open Your Scripts Folder

Click **Scripts Folder** inside **Settings → Scripts & API**, or open the path for your platform:

::: code-group

```text [Windows]
%LOCALAPPDATA%\sc-desktop-player\scripts\
```

```text [macOS]
~/Library/Application Support/sc-desktop-player/scripts/
```

```text [Linux]
~/.local/share/sc-desktop-player/scripts/
```

```text [Portable Mode]
<app-folder>/data/scripts/
```

:::

Only top-level `*.js` files up to **512 KB** are loaded. Dotfiles and subdirectories (such as `.storage/`) are ignored.

## 3. Install Starter Scripts (Optional)

Click **Examples** inside **Settings → Scripts & API** to copy 5 starter scripts into your folder (existing files are never overwritten):

| File | What it does |
| --- | --- |
| `night-mode-eq.js` | Switches to the **Late Night** EQ preset after your chosen hour. |
| `auto-skip-short-tracks.js` | Skips intros/skits shorter than a configurable threshold in seconds. |
| `custom-dj-announcer.js` | Adds a **Sidebar** button to announce the current track via local AI DJ voice. |
| `smart-scrobble-and-copy.js` | Logs scrobble-ready listens on `track_ended` and binds `Ctrl+Shift+C` (`ui:clipboard`). |
| `live-lyrics-and-info.js` | Fetches clean album metadata & synced lyrics (iTunes + LRCLIB) into the sidebar badge. |

## 4. Review Permissions & Enable

Every newly added script starts **disabled** until you approve it:

1. Check the script's **Permissions** list (and any `@connect` HTTPS domains) under **Settings → Scripts & API**.
2. Toggle the script **ON**.
3. If the script registers settings via `sc.ui.registerSetting(...)`, native controls appear right underneath its row.

::: warning Permission Changes Auto-Pause Scripts
Editing a script's `// @permissions` or `// @connect` header changes its SHA-256 fingerprint, automatically pausing it until you review and re-enable it.
:::

---

## Hello World (`hello-toast.js`)

Save this 10-line file into your `scripts/` folder, click **Reload**, approve permissions, and turn it **ON**:

```js
// @name Hello Toast
// @version 1.0.0
// @description Shows a toast whenever a new track starts playing.
// @permissions playback:read, ui:actions

sc.on("track_changed", (data) => {
  if (data && data.track) {
    sc.ui.toast("Now playing: " + data.track.artist + " — " + data.track.title);
  }
});

sc.log("Hello Toast loaded (API v" + sc.apiVersion + ")");
```

After editing any script, click **Reload** in Settings. Any `sc.log` / `sc.warn` / `sc.error` output appears inline below the script row with a **Copy Logs** button.

## Next Steps

- **Let AI write plugins for you:** [Vibecoding with AI](/guide/vibecoding)
- **Explore the JS API:** [Overview & Events](/api/script-api) · [Playback, Queue, Audio & DJ](/api/script-playback-audio) · [Library, UI, Theme & Net](/api/script-library-ui)
- **Connect OBS or bots:** [Localhost Companion API](/api/companion-api) · [OBS Overlays & Bots](/recipes/obs-and-bots)

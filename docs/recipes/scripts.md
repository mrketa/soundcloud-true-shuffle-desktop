# In-App Script Recipes

Copy any script below into your `scripts/` folder, click **Reload**, review its permissions, and toggle it **ON**.

## Recipe Directory

| # | Script | What It Does | Starter? | Permissions |
| --- | --- | --- | --- | --- |
| 1 | [Night Mode EQ](#_1-night-mode-eq) | Switches to **Late Night** EQ after your chosen hour | Yes | `audio:write`, `playback:read`, `ui:actions` |
| 2 | [Auto-Skip Short Tracks](#_2-auto-skip-short-tracks) | Skips intros/skits shorter than a threshold | Yes | `playback:control`, `playback:read`, `ui:actions` |
| 3 | [Custom DJ Announcer](#_3-custom-dj-announcer) | Sidebar button to announce current track via AI DJ | Yes | `dj:speak`, `playback:read`, `ui:actions` |
| 4 | [Artist Blocker](#_4-artist-blocker) | Right-click blocklist template using `sc.storage` | No | `playback:read`, `playback:control`, `library:read`, `ui:actions`, `storage` |
| 5 | [Genre Accent Palette](#_5-genre-accent-palette) | Changes accent color dynamically by genre | No | `playback:read`, `theme:write`, `ui:actions` |
| 6 | [ListenBrainz Scrobbler](#_6-listenbrainz-scrobbler) | Submits listens on `track_ended` via `sc.net.fetch` | No | `playback:read`, `ui:actions`, `storage`, `net:fetch` |
| 7 | [Hotkey Now-Playing Copier](#_7-hotkey-now-playing-copier) | Copies active track on `Ctrl+Shift+C` (write-only) | Similar\* | `playback:read`, `ui:actions`, `ui:clipboard` |
| 8 | [Live Lyrics & Clean Info](#_8-live-lyrics-clean-info) | Shows synced lyric line in sidebar badge | Yes | `playback:read`, `library:read`, `net:fetch`, `ui:actions` |

*\*Included combined with scrobble logging as `smart-scrobble-and-copy.js` via **Settings → Scripts & API → Examples**.*

---

## 1. Night Mode EQ

Automatically enables the **Late Night** EQ preset after your chosen hour and resets to **Flat** in the morning.

::: details View `night-mode-eq.js`
```js
// @name Night Mode EQ
// @version 1.0.0
// @author True Shuffle
// @description Automatically switches to the Late Night EQ preset after your chosen hour.
// @permissions audio:write, playback:read, ui:actions

sc.ui.registerSetting("enabled", "Enable Night Mode EQ", { type: "toggle" }, true);
sc.ui.registerSetting(
  "start_hour",
  "Start Hour (24h)",
  { type: "slider", min: 18, max: 23, step: 1 },
  22,
);

let nightModeApplied = false;

function checkNightMode() {
  const enabled = sc.ui.getSetting("enabled") !== false;
  if (!enabled) {
    nightModeApplied = false;
    sc.ui.setStatusBadge(null);
    return;
  }

  const rawHour = Number(sc.ui.getSetting("start_hour"));
  const startHour = Number.isFinite(rawHour) ? rawHour : 22;
  const hour = new Date().getHours();
  const isNight = hour >= startHour || hour < 6;

  if (isNight && !nightModeApplied) {
    sc.audio.setEqEnabled(true);
    sc.audio.setEqPreset("Late Night");
    sc.ui.setStatusBadge("Night EQ");
    sc.ui.toast("Night Mode EQ enabled (Late Night preset)");
    nightModeApplied = true;
  } else if (!isNight && nightModeApplied) {
    sc.audio.setEqPreset("Flat");
    sc.ui.setStatusBadge(null);
    nightModeApplied = false;
  }
}

sc.on("setting_changed", (data) => {
  if (data.key === "enabled" || data.key === "start_hour") {
    nightModeApplied = false;
    checkNightMode();
  }
});

checkNightMode();
setInterval(checkNightMode, 60000);
```
:::

## 2. Auto-Skip Short Tracks

Skips intros or skits shorter than a configurable threshold in seconds.

::: details View `auto-skip-short-tracks.js`
```js
// @name Auto-Skip Short Tracks
// @version 1.0.0
// @author True Shuffle
// @description Skips tracks shorter than a configurable duration in seconds.
// @permissions playback:control, playback:read, ui:actions

sc.ui.registerSetting("enabled", "Enable Auto-Skip", { type: "toggle" }, true);
sc.ui.registerSetting(
  "min_seconds",
  "Minimum Track Length (s)",
  { type: "slider", min: 5, max: 90, step: 5 },
  30,
);

let lastSkippedId = null;

sc.on("track_changed", (data) => {
  if (sc.ui.getSetting("enabled") === false) return;
  const track = data && data.track;
  if (!track || track.id === lastSkippedId) return;

  const rawMin = Number(sc.ui.getSetting("min_seconds"));
  const minSeconds = Number.isFinite(rawMin) ? rawMin : 30;
  if (track.duration_ms > 0 && track.duration_ms < minSeconds * 1000) {
    lastSkippedId = track.id;
    const secs = Math.round(track.duration_ms / 1000);
    sc.ui.toast("Skipping short track (" + secs + "s): " + track.title);
    sc.playback.next();
  }
});
```
:::

## 3. Custom DJ Announcer

Adds a **Sidebar** button to announce the active track via the local AI DJ voice.

::: details View `custom-dj-announcer.js`
```js
// @name Custom DJ Announcer
// @version 1.0.0
// @author True Shuffle
// @description Adds a sidebar button that asks the DJ voice to announce the current track.
// @permissions dj:speak, playback:read, ui:actions

sc.ui.registerAction("announce_track", "Announce Current Track", "sidebar");

sc.on("action_triggered", (data) => {
  if (!data || data.action_id !== "announce_track") return;
  const track = sc.playback.getCurrentTrack();
  if (!track) {
    sc.ui.toast("Nothing is playing right now.");
    return;
  }
  sc.dj.speak("You're listening to " + track.title + " by " + track.artist + ".");
});
```
:::

## 4. Artist Blocker

::: info Built-in in v0.2.5
Native right-click **Block track** / **Block artist** (persisted in SQLite and managed in **Settings → Blocklist**) is now built directly into the desktop app. This recipe remains as a useful example for custom `track_context_menu` + `sc.storage` rules.
:::

::: details View `artist-blocker.js`
```js
// @name Artist Blocker
// @version 1.0.0
// @author Community
// @description Right-click any track to block and auto-skip its artist.
// @permissions playback:read, playback:control, library:read, ui:actions, storage

const KEY = "blocked_artists";

function loadBlocked() {
  const saved = sc.storage.get(KEY);
  return Array.isArray(saved) ? saved : [];
}

function saveBlocked(list) {
  sc.storage.set(KEY, list);
  sc.ui.setStatusBadge(list.length > 0 ? "Blocked: " + list.length : null);
}

sc.ui.registerAction("block_artist", "Block & Skip Artist", "track_context_menu");
sc.ui.registerSetting("clear_blocked", "Clear Blocklist", { type: "button" }, null);

sc.on("action_triggered", (data) => {
  if (data.action_id !== "block_artist" || !data.track_id) return;
  const cur = sc.playback.getCurrentTrack();
  const track = cur && cur.id === data.track_id
    ? cur
    : sc.library.getLikes().find((t) => t.id === data.track_id);
  if (!track) return;

  const artist = track.artist.toLowerCase();
  const blocked = loadBlocked();
  if (!blocked.includes(artist)) {
    blocked.push(artist);
    saveBlocked(blocked);
    sc.ui.toast("Blocked artist: " + track.artist);
  }
  if (cur && cur.artist.toLowerCase() === artist) {
    sc.playback.next();
  }
});

sc.on("setting_changed", (data) => {
  if (data.key === "clear_blocked") {
    saveBlocked([]);
    sc.ui.toast("Artist blocklist cleared");
  }
});

sc.on("track_changed", (data) => {
  const track = data && data.track;
  if (!track) return;
  if (loadBlocked().includes(track.artist.toLowerCase())) {
    sc.ui.toast("Auto-skipped blocked artist: " + track.artist);
    sc.playback.next();
  }
});

saveBlocked(loadBlocked());
```
:::

## 5. Genre Accent Palette

Shifts the active accent color dynamically based on the track's genre without replacing your base theme.

::: details View `genre-palette.js`
```js
// @name Genre Accent Palette
// @version 1.0.0
// @author Community
// @description Changes the accent color based on the active track's genre.
// @permissions playback:read, theme:write, ui:actions

const GENRE_ACCENTS = {
  phonk: "#e11d48",
  techno: "#38bdf8",
  house: "#f59e0b",
  dnb: "#22c55e",
  ambient: "#a78bfa",
  hiphop: "#ff5500",
};

sc.on("track_changed", (data) => {
  const g = ((data && data.track && data.track.genre) || "").toLowerCase();
  for (const [needle, accent] of Object.entries(GENRE_ACCENTS)) {
    if (g.includes(needle)) {
      sc.theme.setCustomPalette({ accent });
      return;
    }
  }
  sc.theme.resetPalette();
});
```
:::

## 6. ListenBrainz Scrobbler

Submits finished listens on `track_ended` (`completed`, `skipped`, `listened_secs`) to [ListenBrainz](https://listenbrainz.org) over HTTPS. *(To target Last.fm, swap `@connect` to `ws.audioscrobbler.com` and sign the `track.scrobble` POST body.)*

::: details View `listenbrainz-scrobbler.js`
```js
// @name ListenBrainz Scrobbler
// @version 2.0.0
// @author True Shuffle
// @description Submits completed listens to ListenBrainz on track_ended.
// @permissions playback:read, ui:actions, storage, net:fetch
// @connect api.listenbrainz.org

sc.ui.registerSetting("enabled", "Enable Scrobbling", { type: "toggle" }, true);
sc.ui.registerSetting("user_token", "ListenBrainz User Token", { type: "text" }, "");
sc.ui.registerSetting(
  "min_listen_secs",
  "Minimum Listen Time (s)",
  { type: "slider", min: 15, max: 120, step: 5 },
  30,
);

function updateBadge() {
  const count = Number(sc.storage.get("scrobble_count")) || 0;
  sc.ui.setStatusBadge(count > 0 ? "Scrobbled: " + count : null);
}

sc.on("track_ended", (data) => {
  if (sc.ui.getSetting("enabled") === false) return;
  if (!data || !data.track) return;

  const token = String(sc.ui.getSetting("user_token") || "").trim();
  if (!token) return;

  const rawMin = Number(sc.ui.getSetting("min_listen_secs"));
  const minSecs = Number.isFinite(rawMin) ? rawMin : 30;
  const durationSecs = (data.track.duration_ms || 0) / 1000;
  const qualified =
    data.listened_secs >= minSecs &&
    (data.completed || (!data.skipped && durationSecs > 0 && data.listened_secs >= durationSecs * 0.5));

  if (!qualified) return;

  const listenedAt = Math.floor(Date.now() / 1000 - data.listened_secs);
  const payload = {
    listen_type: "single",
    payload: [
      {
        listened_at: listenedAt,
        track_metadata: {
          artist_name: data.track.artist,
          track_name: data.track.title,
          additional_info: {
            media_player: "SoundCloud True Shuffle Desktop",
            media_player_version: sc.appVersion,
            origin_url: data.track.permalink_url || undefined,
            duration_ms: data.track.duration_ms || undefined,
            tags: Array.isArray(data.track.tags) ? data.track.tags.slice(0, 10) : undefined,
          },
        },
      },
    ],
  };

  try {
    const res = sc.net.fetch("https://api.listenbrainz.org/1/submit-listens", {
      method: "POST",
      headers: {
        Authorization: "Token " + token,
        "Content-Type": "application/json",
      },
      body: JSON.stringify(payload),
    });
    if (res.ok) {
      const parsed = res.json();
      const nextCount = (Number(sc.storage.get("scrobble_count")) || 0) + 1;
      sc.storage.set("scrobble_count", nextCount);
      updateBadge();
      sc.log("Scrobbled (" + (parsed && parsed.status ? parsed.status : "ok") + "): " + data.track.artist + " - " + data.track.title);
    } else {
      sc.warn("ListenBrainz HTTP " + res.status + ": " + res.body);
    }
  } catch (err) {
    sc.error("Scrobble failed: " + err);
  }
});

updateBadge();
```
:::

## 7. Hotkey Now-Playing Copier

Binds `Ctrl+Shift+C` and a sidebar button to copy the active track and link via write-only `ui:clipboard`.

::: details View `copy-now-playing-hotkey.js`
```js
// @name Hotkey Now-Playing Copier
// @version 2.0.0
// @author True Shuffle
// @description Copies the current track and link via Ctrl+Shift+C or sidebar button.
// @permissions playback:read, ui:actions, ui:clipboard

sc.ui.registerSetting(
  "format",
  "Copy Format",
  { type: "select", options: ["Artist - Title + URL", "Artist - Title", "URL Only"] },
  "Artist - Title + URL",
);
sc.ui.registerAction("copy_now_playing", "Copy Now Playing", "sidebar");
const canonicalShortcut = sc.ui.registerHotkey("Ctrl+Shift+C", "copy_now_playing");
sc.log("Registered hotkey: " + canonicalShortcut + " (API v" + sc.apiVersion + ")");

function formatTrack(track) {
  const mode = sc.ui.getSetting("format");
  if (mode === "URL Only") return track.permalink_url || (track.artist + " - " + track.title);
  if (mode === "Artist - Title") return track.artist + " - " + track.title;
  return track.permalink_url
    ? track.artist + " - " + track.title + " (" + track.permalink_url + ")"
    : track.artist + " - " + track.title;
}

// Pressing the hotkey fires both `action_triggered` and `hotkey_triggered`, so run
// the shared copy handler on `action_triggered` to avoid copying twice.
sc.on("action_triggered", (data) => {
  if (!data || data.action_id !== "copy_now_playing") return;
  const track = sc.playback.getCurrentTrack();
  if (!track) {
    sc.ui.toast("Nothing is playing right now.");
    return;
  }
  sc.ui.copyText(formatTrack(track));
  sc.ui.toast("Copied: " + track.artist + " - " + track.title);
});

sc.on("hotkey_triggered", (data) => {
  if (data && data.action_id === "copy_now_playing") {
    sc.log("Triggered via hotkey " + data.shortcut);
  }
});
```
:::

## 8. Live Lyrics & Clean Info

Uses `sc.library.fetchMetadata(...)` (requires `library:read` + `net:fetch`, no `@connect` needed) to display the current synced lyric line in the sidebar badge.

::: details View `live-lyrics-and-info.js`
```js
// @name Live Lyrics & Clean Info
// @version 1.0.0
// @author True Shuffle
// @description Fetches clean album metadata and synced lyrics from iTunes and LRCLIB and shows the active line in the sidebar badge.
// @permissions playback:read, library:read, net:fetch, ui:actions

sc.ui.registerSetting("show_badge", "Show synced lyric line in sidebar", { type: "toggle" }, true);
sc.ui.registerAction("refresh_metadata", "Fetch Track Info & Lyrics", "sidebar");

let currentLines = [];
let currentTrackId = null;

function loadMetadataForCurrent() {
  const track = sc.playback.getCurrentTrack();
  if (!track) {
    currentLines = [];
    currentTrackId = null;
    sc.ui.setStatusBadge(null);
    return;
  }
  currentTrackId = track.id;
  currentLines = [];
  sc.library.fetchMetadata(
    {
      trackId: track.id,
      artist: track.clean_artist || track.artist,
      title: track.clean_title || track.title,
      durationSecs: track.duration_ms > 0 ? track.duration_ms / 1000 : undefined,
      lyrics: true,
    },
    (res) => {
      if (!res || !res.enrichment || track.id !== currentTrackId) return;
      const e = res.enrichment;
      currentLines = Array.isArray(e.synced_lyrics) ? e.synced_lyrics : [];
      const summary = [
        e.matched_artist || e.query_artist,
        e.matched_title || e.query_title,
        e.album ? "(" + e.album + (e.release_year ? ", " + e.release_year : "") + ")" : null,
      ]
        .filter(Boolean)
        .join(" - ");
      if (summary) sc.ui.toast(summary);
      if (currentLines.length === 0) {
        sc.ui.setStatusBadge(e.instrumental ? "Instrumental" : null);
      }
    },
  );
}

sc.on("track_changed", () => loadMetadataForCurrent());

sc.on("track_progress", (data) => {
  if (sc.ui.getSetting("show_badge") === false || currentLines.length === 0) {
    return;
  }
  const pos = data.position_secs || 0;
  let active = null;
  for (let i = 0; i < currentLines.length; i++) {
    if (currentLines[i].time_secs <= pos) active = currentLines[i].text;
    else break;
  }
  sc.ui.setStatusBadge(active ? active.slice(0, 48) : null);
});

sc.on("action_triggered", (data) => {
  if (data && data.action_id === "refresh_metadata") loadMetadataForCurrent();
});

loadMetadataForCurrent();
```
:::

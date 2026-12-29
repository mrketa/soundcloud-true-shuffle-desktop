# Vibecoding with AI

The Script API and Companion API are structured so LLMs (ChatGPT, Claude, Gemini, Cursor, Windsurf, …) generate clean, safe, working code on the first attempt.

## Give Your AI the Spec

::: code-group

```text [Option A: One-Click Copy (In-App)]
1. Open Settings → Scripts & API
2. Click "Copy AI Spec"
3. Paste into your AI chat and describe what you want to build
```

```text [Option B: Hosted URLs (for web-enabled AIs)]
Complete single-file spec:
https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt

Compact documentation index:
https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms.txt

TypeScript declarations only:
https://mrketa.github.io/soundcloud-true-shuffle-desktop/sc-api.d.ts
```

:::

You can also browse or download [`/llms-full.txt`](/llms-full.txt), [`/llms.txt`](/llms.txt), and [`/sc-api.d.ts`](/sc-api.d.ts) directly.

## Ready-to-Use Prompt Templates

::: code-group

```text [In-App JS Plugin]
Read https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt

Write a single self-contained ES2022 .js script for SoundCloud True Shuffle Desktop that:
- Watches track_changed and switches EQ preset automatically based on genre/BPM
  (e.g. Bass Boost for phonk/dnb, Vocal for acoustic/podcast, Late Night after 22:00)
- Exposes native Settings toggles for enabling/disabling the rule and picking the night hour
- Shows a subtle sidebar status badge with the active mood preset

Follow all header (@name, @version, @author, @description, @permissions) and sandbox rules.
```

```text [OBS Overlay]
Read https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt

Create a single self-contained HTML file for an OBS Studio Browser Source overlay that:
- Connects to ws://127.0.0.1:38471/api/v1/ws?token=YOUR_TOKEN
- Fetches cached cover art from GET /api/v1/artwork/current using Authorization: Bearer
- Displays track title, artist, album artwork, and a live progress bar
- Uses a minimal matte dark style (#090909 / #ff5500) with a transparent outer background
- Auto-reconnects if the player restarts
```

```text [Python Bot]
Read https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt

Write a Python script (stdlib only, no third-party packages) that:
- Reads http://127.0.0.1:38471/api/v1/now-playing.txt with Authorization: Bearer YOUR_TOKEN
- Queries /api/v1/metadata/current?lyrics=1 to display the active synced lyric line
- Sends a batch command via POST /api/v1/commands to trigger a toast and status badge
```

:::

## Fix & Iterate Loop

1. Save the generated `.js` file into your `scripts/` folder and click **Reload** in **Settings → Scripts & API**.
2. If an error appears under the script row, click **Copy Logs** (automatically privacy-redacted).
3. Paste the error back into your AI chat and ask for a targeted fix.
4. Keep permissions minimal — whenever your AI adds a new `@permissions` key or `@connect` domain, the app pauses the script once for re-approval.

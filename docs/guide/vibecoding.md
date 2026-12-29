# Vibecoding with AI

The Script API was designed so LLMs (ChatGPT, Claude, Gemini, Cursor, Windsurf, etc.) generate clean, safe, working plugins on the first attempt.

## Option A: One-Click Copy inside the App

1. Go to **Settings → Scripts & API**.
2. Click **Copy AI Spec**.
3. Paste into your favorite AI chat, then add your idea at the bottom.

That copies the full TypeScript definition (`sc-api.d.ts`) together with the sandbox rules and header format.

## Option B: Point Your AI to Hosted Docs

Share one of these URLs with an AI assistant that can fetch web pages:

- **Single-file complete spec:** [`/llms-full.txt`](/llms-full.txt) (`https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt`)
- **Documentation index:** [`/llms.txt`](/llms.txt) (`https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms.txt`)
- **TypeScript declarations only:** [`/sc-api.d.ts`](/sc-api.d.ts) (`https://mrketa.github.io/soundcloud-true-shuffle-desktop/sc-api.d.ts`)

## Prompt Template: In-App JS Script

```text
Read https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt

Write a single self-contained ES2022 .js script for SoundCloud True Shuffle Desktop that:
- Adds a right-click track menu item called "Skip this artist next time"
- Saves blocked artists in sc.storage
- Automatically skips blocked artists on track_changed with a toast

Follow all header (@name, @version, @author, @description, @permissions) and sandbox rules.
```

## Prompt Template: Standalone OBS Overlay

```text
Read https://mrketa.github.io/soundcloud-true-shuffle-desktop/llms-full.txt

Create a single self-contained HTML file for an OBS Studio Browser Source overlay that:
- Connects to ws://127.0.0.1:38471/api/v1/ws?token=YOUR_TOKEN
- Displays album artwork, track title, artist, and a live progress bar
- Uses a minimal matte dark style (#090909 / #ff5500) with transparent outer background
- Auto-reconnects if the player restarts
```

## Iterating When Something Breaks

1. Save your `.js` file into the scripts folder and click **Reload** in **Settings → Scripts & API**.
2. If an error appears under the script, click **Copy Logs** (automatically redacted for privacy).
3. Paste the error back into your AI chat and ask it to fix the issue.
4. Keep permissions minimal — if your AI adds a new permission or `@connect` domain, you will need to re-enable the script once.

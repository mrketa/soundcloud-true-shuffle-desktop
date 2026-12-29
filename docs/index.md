---
layout: home

hero:
  name: SoundCloud True Shuffle Desktop
  text: Script & Companion API Docs
  tagline: Build sandboxed JavaScript plugins and local HTTP/WebSocket integrations for OBS, Stream Deck, and bots — with zero access to your SoundCloud account.
  image:
    src: /logo.png
    alt: SoundCloud True Shuffle Desktop
  actions:
    - theme: brand
      text: Get Started
      link: /guide/quickstart
    - theme: alt
      text: Vibecode with AI
      link: /guide/vibecoding
    - theme: alt
      text: Download v0.2.5
      link: https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases

features:
  - title: In-App JS Plugins
    details: Drop-in ES2022 scripts powered by boa_engine (API v2.1) on an isolated background thread — 0 MB RAM when disabled.
  - title: Localhost HTTP & WebSocket API
    details: Opt-in 127.0.0.1 API with Bearer auth, live cover art, plaintext now-playing, synced lyrics, waveforms, and 57 commands.
  - title: Zero Account Access
    details: 12 granular permissions, SHA-256 auto-reapproval, write-only clipboard, hardened Origin/CORS rules, and zero access to tokens or cookies.
  - title: Built for AI Vibecoding
    details: One-click Copy AI Spec in Settings plus hosted llms-full.txt and sc-api.d.ts so LLMs write working plugins on the first try.
---

<div class="vp-home-routes vp-doc">

## Choose Your Path

| Goal | Recommended Path | Start Here |
| --- | --- | --- |
| Automate EQ, playback, DJ speech, or sidebar buttons inside the app | **In-App JavaScript Script** (no runtime needed) | [Quickstart](/guide/quickstart) |
| Connect OBS overlays, Stream Deck, Twitch bots, Python, or PowerShell | **Localhost Companion API** (`127.0.0.1:38471`) | [Companion API](/api/companion-api) |
| Let ChatGPT, Claude, Gemini, or Cursor write a script or overlay for you | **Vibecoding Spec** (`llms-full.txt` / `sc-api.d.ts`) | [Vibecoding with AI](/guide/vibecoding) |
| Understand permissions, sandbox limits, or debug errors & logs | **Security & Diagnostics** | [Permissions & Security](/guide/security) · [Troubleshooting](/guide/troubleshooting) |

</div>

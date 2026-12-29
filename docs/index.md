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
      text: Quickstart
      link: /guide/quickstart
    - theme: alt
      text: Vibecoding with AI
      link: /guide/vibecoding
    - theme: alt
      text: Releases on GitHub
      link: https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases

features:
  - title: Pure-Rust JS Sandbox (API v2.0)
    details: Drop-in ES2022 scripts powered by boa_engine on a dedicated background thread — 0 threads and 0 MB RAM when disabled.
  - title: Hard Security Boundary
    details: 12 granular permissions (including write-only ui:clipboard) with SHA-256 auto-reapproval. Zero access to SoundCloud tokens, cookies, Keyring, shell, or filesystem.
  - title: Full Player & Studio Control
    details: Playback, waveforms, live audio levels, queue merging, custom EQ presets, split crossfade curves, AI DJ voice & subtitles, hotkeys, and custom hex palettes.
  - title: Localhost Companion API
    details: Opt-in 127.0.0.1 HTTP & WebSocket API with Bearer auth, live cover art, plaintext now-playing, search, batch commands, and WS event filtering for OBS, bots, and Stream Deck.
  - title: Built for Vibecoding
    details: One-click Copy AI Spec inside Settings plus hosted llms-full.txt and sc-api.d.ts so LLMs generate working v2.0 scripts on the first try.
  - title: Ready-to-Use Recipes
    details: Copy-paste scripts for scrobbling, hotkey clipboard copying, Night Mode EQ, OBS waveform & AI DJ subtitle overlays, and Python bots.
---

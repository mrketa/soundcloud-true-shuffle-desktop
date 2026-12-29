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
  - title: Pure-Rust JS Sandbox
    details: Drop-in ES2022 scripts powered by boa_engine on a dedicated background thread — 0 threads and 0 MB RAM when disabled.
  - title: Hard Security Boundary
    details: 11 granular permissions with SHA-256 auto-reapproval. Zero access to SoundCloud tokens, cookies, Keyring, shell, or filesystem.
  - title: Full Player Control
    details: Playback, queue reordering, 5-band EQ, crossfade, auto-level, sleep timer, AI DJ voice announcements, themes, and custom hex palettes.
  - title: Localhost Companion API
    details: Opt-in 127.0.0.1 HTTP & WebSocket API with constant-time 256-bit Bearer auth for OBS overlays, Twitch bots, and Stream Deck.
  - title: Built for Vibecoding
    details: One-click Copy AI Spec inside Settings plus hosted llms-full.txt and sc-api.d.ts so LLMs generate working scripts on the first try.
  - title: Ready-to-Use Recipes
    details: Copy-paste scripts for Night Mode EQ, auto-skip, artist blocking, custom DJ hosts, standalone OBS browser overlays, and Python bots.
---

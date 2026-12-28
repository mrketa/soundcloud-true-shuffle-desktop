# Third-Party Notices

SoundCloud True Shuffle Desktop is licensed under the [MIT License](LICENSE). This project incorporates or relies on the following third-party software, fonts, runtime libraries, and optional downloadable models.

## Core Rust Dependencies

Key dependencies declared in the workspace (`Cargo.toml`):

| Crate | Version | License | Role |
| --- | --- | --- | --- |
| [`iced`](https://github.com/iced-rs/iced) | `0.14` | MIT | Native GUI framework (`tiny-skia` / `wgpu` rendering) |
| [`symphonia`](https://github.com/pdeljanov/Symphonia) | `0.5` | MPL-2.0 | Audio container demuxing & codec decoding (AAC, MP3, Ogg/Vorbis, WAV) |
| [`rubato`](https://github.com/HEnquist/rubato) | `0.16` | MIT | Sample-rate conversion for the dual-deck audio engine |
| [`cpal`](https://github.com/RustAudio/cpal) | `0.18` | Apache-2.0 | Cross-platform audio output (WASAPI on Windows) |
| [`rusqlite`](https://github.com/rusqlite/rusqlite) | `0.44` | MIT | Bundled SQLite library, settings, stats, and cache metadata |
| [`ort`](https://github.com/pykeio/ort) | `2.0.0-rc.15` | MIT OR Apache-2.0 | ONNX Runtime bindings for the opt-in `sc-dj-voice` sidecar |
| [`misaki-rs`](https://crates.io/crates/misaki-rs) | `0.12` | MIT | English grapheme-to-phoneme conversion for AI DJ Voice |
| [`rtrb`](https://github.com/mgeier/rtrb) | `0.4` | MIT OR Apache-2.0 | Lock-free ring buffers for the real-time audio mixer |
| [`tao`](https://github.com/tauri-apps/tao) / [`wry`](https://github.com/tauri-apps/wry) | `0.38` / `0.58` | Apache-2.0 / Apache-2.0 OR MIT | Ephemeral WebView2 helper windowing (`sc-login-helper`) |
| [`tray-icon`](https://github.com/tauri-apps/tray-icon) | `0.29` | MIT OR Apache-2.0 | Windows system tray icon & menu |
| [`souvlaki`](https://github.com/Sinono3/souvlaki) | `0.9` | MIT | Windows SMTC media transport controls |
| [`global-hotkey`](https://github.com/tauri-apps/global-hotkey) | `0.11` | Apache-2.0 OR MIT | System-wide gaming-safe keyboard shortcuts |
| [`discord-rich-presence`](https://github.com/vionya/discord-rich-presence) | `1.2` | MIT | Optional Discord Rich Presence integration |

Additional transitive crates remain subject to their respective licenses recorded in `Cargo.lock`.

## Bundled Fonts

- **Inter (v3.019)** by Rasmus Andersson — bundled under `crates/sc-app/assets/fonts/` (`Inter-Regular.ttf`, `Inter-Medium.ttf`, `Inter-SemiBold.ttf`, `Inter-Bold.ttf`).
- Licensed under the **SIL Open Font License, Version 1.1**. See `crates/sc-app/assets/fonts/LICENSE-INTER-OFL.txt` for attribution and https://openfontlicense.org for the full license text.

## Windows Runtime Dependencies

- **Microsoft `DirectML.dll` & ONNX Runtime:** Prebuilt ONNX Runtime Windows binaries downloaded by `ort` at build time include Microsoft's `DirectML.dll`, which is packaged alongside `sc-dj-voice.exe` for Windows builds. `DirectML.dll` is subject to Microsoft's redistribution terms for DirectML.
- **Microsoft Visual C++ Redistributable (x64):** Clean Windows systems may require installing the Microsoft Visual C++ Redistributable (x64) to satisfy native runtime libraries (`VCRUNTIME140.dll`, `MSVCP140.dll`).

## Opt-In AI DJ Voice Models (Not Bundled)

**No neural TTS model weights are bundled in this repository, ZIP archives, or installer.** Models are downloaded directly from HuggingFace to the user's local `dj-voice\` cache folder only if the user explicitly turns on AI DJ Voice:

- **Studio HD — [`onnx-community/Kokoro-82M-v1.0-ONNX`](https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX)** (~88 MB quantized ONNX model, tokenizer, and per-voice embeddings).
- **Fast Lite — [`KittenML/kitten-tts-nano-0.8-int8`](https://huggingface.co/KittenML/kitten-tts-nano-0.8-int8)** (~26 MB int8 ONNX model and `voices.npz`, paired with the tokenizer from [`onnx-community/kitten-tts-nano-0.1-ONNX`](https://huggingface.co/onnx-community/kitten-tts-nano-0.1-ONNX)).

Please review each model repository's license and terms on HuggingFace before redistribution or commercial use.

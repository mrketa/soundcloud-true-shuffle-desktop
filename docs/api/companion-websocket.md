# WebSocket & Live Events

Real-time push events and bidirectional commands over `ws://127.0.0.1:38471/api/v1/ws`. Back to [Overview & HTTP Endpoints](/api/companion-api).

## 4-Step Lifecycle

### 1. Connect
Authenticate via `?token=YOUR_TOKEN` (for OBS / browser sources) or an `Authorization: Bearer YOUR_TOKEN` header:

```text
ws://127.0.0.1:38471/api/v1/ws?token=YOUR_TOKEN
```

### 2. Receive Initial State (`hello`)
Immediately after connecting, the server sends the full zero-secret state snapshot:

```json
{ "type": "hello", "state": { "...": "ScriptStateSnapshot" } }
```

### 3. Subscribe to Events *(Optional)*
By default, **all events except `audio_levels`** are streamed (to avoid 5 Hz metering floods). Send a `subscribe` frame (max 64 event names) to customize your filter:

```json
{ "type": "subscribe", "id": "sub-1", "events": ["track_changed", "dj_spoke", "audio_levels"] }
```

- Use `"events": ["*"]` to receive **all 17 events** including `audio_levels`.
- Use `"events": []` for a command-only connection.

Server confirmation:
```json
{ "type": "subscribed", "id": "sub-1", "events": ["track_changed", "dj_spoke", "audio_levels"] }
```

### 4. Receive Events & Send Commands

**Incoming event frame:**
```json
{
  "type": "event",
  "payload": {
    "event": "track_changed",
    "data": { "track": { "id": 123, "title": "...", "artist": "..." } }
  }
}
```

**Outgoing command frame** (optional `"id"` `1..=64` chars, any command from [Command Reference](/api/companion-commands)):
```json
{ "id": "req-1", "cmd": "next" }
```

**Command replies:**
```json
{ "type": "ack", "id": "req-1", "ok": true }
```
```json
{ "type": "error", "id": "req-1", "error": "rate limit exceeded", "message": "rate limit exceeded" }
```

*(Frames without `"id"` omit `"id"` in the reply and retain `"message"` for v1 compatibility.)*

---

## Supported Event Names (17)

| Group | Events |
| --- | --- |
| **Playback & Queue** | `track_changed`, `track_ended`, `playback_state_changed`, `track_progress`, `queue_changed`, `volume_changed` |
| **Audio, DJ & Theme** | `audio_settings_changed`, `audio_levels` *(opt-in, ~5 Hz)*, `dj_spoke`, `theme_changed` |
| **Async Lookups** | `search_results`, `track_info`, `url_resolved`, `track_enrichment` |
| **UI & Settings** | `action_triggered`, `hotkey_triggered`, `setting_changed` |

See exact payload schemas in [JavaScript Script API → Events](/api/script-api#event-subscriptions).

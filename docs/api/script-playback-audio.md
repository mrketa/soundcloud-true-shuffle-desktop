# Playback, Queue, Audio & DJ

Method reference for `sc.playback`, `sc.queue`, `sc.audio`, and `sc.dj`. Back to [Overview & Events](/api/script-api).

## `sc.playback`

### Read Methods <Badge type="info" text="playback:read" />
| Method | Return / Notes |
| --- | --- |
| `getState()` | Permission-filtered `ScriptStateSnapshot` (omits queue/history without `queue:read`, omits library/stats without `library:read`). |
| `getCurrentTrack()` | `ScriptTrackInfo \| null` — includes `clean_title`, `clean_artist`, redacted `description` (4,000 chars), `tags` (max 32), `reposts_count`, `comment_count`, `label_name`, `release_date`, `artist_id`, `artist_url`, `artist_avatar_url`, `created_at`, `waveform_url`, `bpm`, `genre`, `artwork_url`, `is_drm_only`. |
| `getWaveform()` | `number[]` — normalized peak samples for the active track (max 256). |
| `isPlaying()` | `boolean` |
| `getPosition()` / `getDuration()` | `number` (seconds) |
| `getVolume()` | `number` (`0.0` – `1.0`) |
| `isMuted()` / `isShuffleEnabled()` | `boolean` |

### Control Methods <Badge type="tip" text="playback:control" />
| Method | Notes |
| --- | --- |
| `play()` / `pause()` / `togglePlayPause()` | Transport state control. |
| `next()` / `prev()` | Skip forward / backward. |
| `seek(positionSecs)` | Seek active track to `positionSecs`. |
| `setVolume(volume)` / `setMuted(muted)` | `volume` clamped `0.0` – `1.0`. |
| `setShuffle(enabled)` / `reshuffle()` | Toggle True Shuffle or reshuffle the upcoming queue. |
| `playTrack(trackId)` | Play a specific SoundCloud track ID (respects user blocklist). |
| `playPlaylist(playlistId, shuffle?)` | Play a playlist by ID. |
| `playLikes(shuffle?)` / `playFeed(shuffle?)` | Play your Likes or Feed. |
| `searchAndPlay(query)` | Search SoundCloud and start playing the top unblocked result. |
| `playUrl(url)` | Valid HTTPS `soundcloud.com` / `on.soundcloud.com` URLs only. |

```js
const cur = sc.playback.getCurrentTrack();
if (cur && !sc.playback.isMuted()) {
  sc.log("Playing:", cur.clean_artist, "-", cur.clean_title);
}
```

---

## `sc.queue`

### Read Methods <Badge type="info" text="queue:read" />
| Method | Return / Notes |
| --- | --- |
| `get()` | `ScriptTrackInfo[]` — active queue slots. |
| `getCurrentIndex()` | `number \| null` — 0-based active slot index. |
| `getHistory()` | `ScriptTrackInfo[]` — recently played tracks. |

### Write Methods <Badge type="tip" text="queue:write" />
| Method | Notes |
| --- | --- |
| `playNext(trackId)` | Insert a track right after the active slot (respects user blocklist). |
| `append(trackId)` | Append one known track ID to the end of the queue. |
| `addTracks(trackIds)` | Append up to **500** deduplicated track IDs (sparse-array safe). |
| `mergePlaylist(playlistId)` | Merge a playlist into the active queue (auto-loads if uncached). |
| `jumpTo(index)` | Jump to and play 0-based queue slot `index`. |
| `move(from, to)` / `remove(index)` | Reorder or remove a slot by index. |
| `clear()` | Clear the queue. |
| `setOrder(trackIds)` | Reorder using up to **10,000** IDs; partial lists keep remaining tracks. |
| `optimizeForDj()` | Run True DJ harmonic / energy ordering on upcoming tracks. |

::: info Queue Change Events
In `v0.2.5`, `queue_changed` is driven by a monotonic queue `revision` counter — equal-length reorders, reshuffles, and DJ optimizations emit events reliably.
:::

---

## `sc.audio`

### Read Methods <Badge type="info" text="playback:read" />
| Method | Return / Notes |
| --- | --- |
| `getEq()` | `{ enabled, bands_db: [number; 5], active_preset }` |
| `getEqPresets()` | `{ name, bands_db, builtin }[]` (built-in + custom). |
| `getLevels()` | Live post-EQ stereo metering: `{ peak_left, peak_right, rms_left, rms_right, integrated_lufs, auto_level_gain_db }`. |
| `getCrossfade()` | `{ enabled, duration_secs, curve, fade_in_secs, fade_out_secs, split_enabled }` |
| `isAutoLevelEnabled()` | `boolean` |
| `getOutputDevices()` / `getActiveOutputDevice()` | `string[]` / `string \| null` |
| `getSleepTimerMinutesLeft()` | `number \| null` |

### Write Methods <Badge type="tip" text="audio:write" />
| Method | Notes |
| --- | --- |
| `setEqEnabled(enabled)` | Toggle the 5-band EQ. |
| `setEqBands(bandsDb)` | `[80Hz, 250Hz, 1kHz, 4kHz, 12kHz]`, clamped `-12..+12 dB`. |
| `setEqPreset(name)` | Case-insensitive match (`"Flat"`, `"Bass Boost"`, `"Vocal"`, `"Late Night"`, `"Electronic"`, `"Acoustic"`, or custom). |
| `saveEqPreset(name, bandsDb)` | Saves/updates a custom preset (max 48 chars, cannot overwrite built-in names). |
| `setCrossfade(enabled, durationSecs?, opts?)` | Backwards-compatible 2-arg form, or 3rd `opts`: `{ curve?, split_enabled?, fade_in_secs?, fade_out_secs? }`. Clamped `durationSecs` `1.0..15.0 s`, fades `0.5..15.0 s`. |
| `setCrossfadeCurve(curve)` | `"Smooth"`, `"Clean"`, `"DJ"`, `"Fast Cut"`, `"Slow Blend"`, `"Early Drop"`, `"Late Hold"`, `"Punchy"`, `"Vinyl"`. |
| `setAutoLevel(enabled)` | Toggle automatic loudness normalization. |
| `setSleepTimer(minutes)` | Clamped `1..1440`, or `null` to cancel. |
| `selectOutputDevice(name)` | Switch output device (`null` = system default). |

```js
sc.audio.setEqEnabled(true);
sc.audio.setEqPreset("Late Night");
sc.audio.setCrossfade(true, 6.0, { curve: "Smooth", split_enabled: true, fade_in_secs: 4.0, fade_out_secs: 6.0 });
```

---

## `sc.dj`

### Read Methods <Badge type="info" text="playback:read" />
| Method | Return / Notes |
| --- | --- |
| `isEnabled()` / `isVoiceEnabled()` | `boolean` |
| `getArchetype()` | `"Warmup"`, `"Peak Energy"`, `"Deep Flow"`, or `"Discovery"`. |
| `getTalkFrequency()` | `"Every set"`, `"Relaxed"`, or `"Minimal"`. |
| `getVoiceVolume()` | `number` |
| `getVoices()` | `string[]` — available local AI DJ voice IDs. |

### Control Methods <Badge type="tip" text="dj:speak" />
| Method | Notes |
| --- | --- |
| `setEnabled(enabled)` | Toggle True DJ queue optimizer. |
| `setArchetype(archetype)` | Pick DJ vibe archetype. |
| `speak(text, voice?)` | Synthesize speech via local AI DJ (emits `dj_spoke` when spoken). |
| `expandQueue()` | Expand the active queue with related tracks. |
| `setVoiceEnabled(enabled)` | Enable/disable local AI DJ voice. |
| `setTalkFrequency(frequency)` | `"Every set"`, `"Relaxed"`, or `"Minimal"`. |
| `setVoiceVolume(volume)` | Clamped `0.20..1.40`. |

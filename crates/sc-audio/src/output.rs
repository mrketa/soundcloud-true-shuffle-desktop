use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig, SupportedStreamConfig, SupportedStreamConfigRange};

use crate::AudioError;
use crate::mixer::{DualDeckMixer, MixerSharedTelemetry};

const STALL_TICKS_THRESHOLD: u32 = 4; // 4 * 500 ms = 2.0 s
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RebuildReason {
    RetryMissingStream,
    StreamError,
    OutputStalled,
    DeviceChanged,
}

#[derive(Debug)]
struct SupervisorWatchdog {
    last_errors: u64,
    last_output_frames: u64,
    stalled_ticks: u32,
}

impl SupervisorWatchdog {
    fn new(errors_before_build: u64, output_frames_now: u64) -> Self {
        Self {
            last_errors: errors_before_build,
            last_output_frames: output_frames_now,
            stalled_ticks: 0,
        }
    }

    fn on_rebuilt(&mut self, errors_before_build: u64, output_frames_now: u64) {
        self.last_errors = errors_before_build;
        self.last_output_frames = output_frames_now;
        self.stalled_ticks = 0;
    }

    fn on_build_failed(&mut self, errors_now: u64, output_frames_now: u64) {
        self.last_errors = errors_now;
        self.last_output_frames = output_frames_now;
        self.stalled_ticks = 0;
    }

    fn evaluate(
        &mut self,
        has_stream: bool,
        errors_now: u64,
        output_frames_now: u64,
        device_changed: bool,
    ) -> Option<RebuildReason> {
        if !has_stream {
            self.stalled_ticks = 0;
            self.last_output_frames = output_frames_now;
            return Some(RebuildReason::RetryMissingStream);
        }
        if errors_now > self.last_errors {
            return Some(RebuildReason::StreamError);
        }
        if output_frames_now == self.last_output_frames {
            self.stalled_ticks = self.stalled_ticks.saturating_add(1);
            if self.stalled_ticks >= STALL_TICKS_THRESHOLD {
                return Some(RebuildReason::OutputStalled);
            }
        } else {
            self.last_output_frames = output_frames_now;
            self.stalled_ticks = 0;
        }
        if device_changed {
            return Some(RebuildReason::DeviceChanged);
        }
        None
    }
}

fn should_switch_device(
    preferred: Option<&str>,
    using_fallback_default: bool,
    current_name: Option<&str>,
    default_name: Option<&str>,
    preferred_present: bool,
) -> bool {
    if preferred.is_none() {
        default_name != current_name
    } else if using_fallback_default {
        preferred_present || default_name != current_name
    } else {
        false
    }
}

fn is_supported_sample_format(fmt: SampleFormat) -> bool {
    matches!(
        fmt,
        SampleFormat::F32
            | SampleFormat::I32
            | SampleFormat::I16
            | SampleFormat::U16
            | SampleFormat::I24
            | SampleFormat::F64
            | SampleFormat::U8
    )
}

fn select_fallback_config(
    ranges: &[SupportedStreamConfigRange],
) -> Option<SupportedStreamConfig> {
    const FORMAT_PRIORITY: &[SampleFormat] = &[
        SampleFormat::F32,
        SampleFormat::I32,
        SampleFormat::I16,
        SampleFormat::U16,
        SampleFormat::I24,
        SampleFormat::F64,
        SampleFormat::U8,
    ];
    for &target_fmt in FORMAT_PRIORITY {
        let mut best: Option<(u8, SupportedStreamConfig)> = None;
        for &r in ranges {
            if r.sample_format() != target_fmt || r.channels() == 0 {
                continue;
            }
            let ch_score = if r.channels() == 2 {
                2
            } else if r.channels() >= 2 {
                1
            } else {
                0
            };
            let cfg = r
                .try_with_standard_sample_rate()
                .unwrap_or_else(|| r.with_max_sample_rate());
            if best.as_ref().is_none_or(|(s, _)| ch_score > *s) {
                best = Some((ch_score, cfg));
            }
        }
        if let Some((_, cfg)) = best {
            return Some(cfg);
        }
    }
    None
}

pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| d.description().ok().map(|desc| desc.name().to_string()))
        .collect()
}

/// Moves `DualDeckMixer` directly into the CPAL real-time closure (zero mutex while streaming!)
/// and returns it to `slot` ONLY when the stream is dropped during device rebuild or shutdown.
struct ReturnMixerOnDrop {
    mixer: Option<DualDeckMixer>,
    slot: Arc<Mutex<Option<DualDeckMixer>>>,
}

impl Drop for ReturnMixerOnDrop {
    fn drop(&mut self) {
        if let Some(m) = self.mixer.take()
            && let Ok(mut guard) = self.slot.lock()
        {
            *guard = Some(m);
        }
    }
}

struct ActiveStream {
    _stream: Stream,
    device_name: String,
    using_fallback_default: bool,
}

pub struct OutputSupervisor {
    sample_rate: Arc<AtomicU32>,
    device_name: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl OutputSupervisor {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed)
    }

    pub fn device_name(&self) -> String {
        self.device_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "Default Output".to_string())
    }

    pub fn start(
        mut mixer: DualDeckMixer,
        preferred_device: Option<String>,
        telemetry: Arc<MixerSharedTelemetry>,
    ) -> Result<Self, AudioError> {
        let return_slot = Arc::new(Mutex::new(None::<DualDeckMixer>));
        let (device, device_name, sample_rate, channels, format, config, using_fallback_default) =
            pick_output_device(preferred_device.as_deref())?;
        mixer.set_output_format(sample_rate, channels);

        let errors_before_build = telemetry.stream_errors.load(Ordering::Relaxed);
        let initial_stream = build_stream(
            &device,
            config,
            format,
            mixer,
            Arc::clone(&return_slot),
            Arc::clone(&telemetry),
        )?;
        let initial_frames = telemetry.output_frames.load(Ordering::Relaxed);
        let active = ActiveStream {
            _stream: initial_stream,
            device_name: device_name.clone(),
            using_fallback_default,
        };

        let sample_rate_shared = Arc::new(AtomicU32::new(sample_rate));
        let device_name_shared = Arc::new(Mutex::new(device_name));
        let sr_t = Arc::clone(&sample_rate_shared);
        let name_t = Arc::clone(&device_name_shared);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = Arc::clone(&stop);

        let join = std::thread::spawn(move || {
            let mut current = Some(active);
            let mut watchdog = SupervisorWatchdog::new(errors_before_build, initial_frames);
            let mut last_default_poll = Instant::now();
            while !stop_t.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if stop_t.load(Ordering::Relaxed) {
                    break;
                }
                let errors_now = telemetry.stream_errors.load(Ordering::Relaxed);
                let frames_now = telemetry.output_frames.load(Ordering::Relaxed);
                let should_poll_devices = current.as_ref().is_some_and(|a| {
                    preferred_device.is_none() || a.using_fallback_default
                });
                let device_changed = if should_poll_devices
                    && last_default_poll.elapsed() >= DEFAULT_POLL_INTERVAL
                {
                    last_default_poll = Instant::now();
                    let cur_name = current.as_ref().map(|a| a.device_name.as_str());
                    let fallback = current
                        .as_ref()
                        .is_some_and(|a| a.using_fallback_default);
                    let default_name = default_device_name();
                    let preferred_present = preferred_device
                        .as_deref()
                        .is_some_and(has_output_device);
                    should_switch_device(
                        preferred_device.as_deref(),
                        fallback,
                        cur_name,
                        default_name.as_deref(),
                        preferred_present,
                    )
                } else {
                    false
                };

                if watchdog
                    .evaluate(current.is_some(), errors_now, frames_now, device_changed)
                    .is_none()
                {
                    continue;
                }

                // Drop existing stream so `ReturnMixerOnDrop` hands back `DualDeckMixer`.
                drop(current.take());
                let returned = return_slot.lock().ok().and_then(|mut g| g.take());
                let Some(mut mixer_back) = returned else {
                    telemetry.voice_playing.store(false, Ordering::Relaxed);
                    telemetry.playing.store(false, Ordering::Relaxed);
                    telemetry.crossfade_active.store(false, Ordering::Relaxed);
                    break;
                };

                match pick_output_device(preferred_device.as_deref()) {
                    Ok((dev, name, sr, ch, fmt, cfg, fallback)) => {
                        mixer_back.set_output_format(sr, ch);
                        let errors_before_rebuild =
                            telemetry.stream_errors.load(Ordering::Relaxed);
                        match build_stream(
                            &dev,
                            cfg,
                            fmt,
                            mixer_back,
                            Arc::clone(&return_slot),
                            Arc::clone(&telemetry),
                        ) {
                            Ok(new_stream) => {
                                sr_t.store(sr, Ordering::Relaxed);
                                if let Ok(mut g) = name_t.lock() {
                                    *g = name.clone();
                                }
                                current = Some(ActiveStream {
                                    _stream: new_stream,
                                    device_name: name,
                                    using_fallback_default: fallback,
                                });
                                watchdog.on_rebuilt(
                                    errors_before_rebuild,
                                    telemetry.output_frames.load(Ordering::Relaxed),
                                );
                                last_default_poll = Instant::now();
                            }
                            Err(_) => {
                                // `ReturnMixerOnDrop` already returned `mixer_back` into `return_slot`.
                                watchdog.on_build_failed(
                                    telemetry.stream_errors.load(Ordering::Relaxed),
                                    telemetry.output_frames.load(Ordering::Relaxed),
                                );
                            }
                        }
                    }
                    Err(_) => {
                        // Restore `mixer_back` into `return_slot` so subsequent retries keep working.
                        if let Ok(mut g) = return_slot.lock() {
                            *g = Some(mixer_back);
                        }
                        watchdog.on_build_failed(
                            telemetry.stream_errors.load(Ordering::Relaxed),
                            telemetry.output_frames.load(Ordering::Relaxed),
                        );
                    }
                }
            }
            drop(current);
            telemetry.voice_playing.store(false, Ordering::Relaxed);
        });

        Ok(Self {
            sample_rate: sample_rate_shared,
            device_name: device_name_shared,
            stop,
            join: Some(join),
        })
    }
}

impl Drop for OutputSupervisor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn default_device_name() -> Option<String> {
    let host = cpal::default_host();
    let dev = host.default_output_device()?;
    dev.description().ok().map(|d| d.name().to_string())
}

fn has_output_device(target: &str) -> bool {
    let host = cpal::default_host();
    host.output_devices().ok().is_some_and(|mut devs| {
        devs.any(|d| {
            d.description()
                .ok()
                .is_some_and(|desc| desc.name().eq_ignore_ascii_case(target))
        })
    })
}

fn pick_output_device(
    preferred_name: Option<&str>,
) -> Result<(cpal::Device, String, u32, usize, SampleFormat, StreamConfig, bool), AudioError> {
    let host = cpal::default_host();
    let (device, using_fallback_default) = if let Some(target) = preferred_name {
        let preferred_dev = host.output_devices().ok().and_then(|mut devs| {
            devs.find(|d| {
                d.description()
                    .ok()
                    .is_some_and(|desc| desc.name().eq_ignore_ascii_case(target))
            })
        });
        match preferred_dev {
            Some(dev) => (Some(dev), false),
            None => (host.default_output_device(), true),
        }
    } else {
        (host.default_output_device(), false)
    };
    let device = device
        .ok_or_else(|| AudioError::Device("no audio output device found".to_string()))?;

    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Output".to_string());
    let supported = match device.default_output_config() {
        Ok(cfg) if is_supported_sample_format(cfg.sample_format()) => cfg,
        Ok(unsupported) => {
            let ranges: Vec<_> = device
                .supported_output_configs()
                .map_err(|e| AudioError::Device(e.to_string()))?
                .collect();
            select_fallback_config(&ranges).ok_or_else(|| {
                AudioError::Device(format!(
                    "unsupported audio sample format: {:?}",
                    unsupported.sample_format()
                ))
            })?
        }
        Err(default_err) => {
            let ranges: Vec<_> = device
                .supported_output_configs()
                .map_err(|_| AudioError::Device(default_err.to_string()))?
                .collect();
            select_fallback_config(&ranges)
                .ok_or_else(|| AudioError::Device(default_err.to_string()))?
        }
    };
    let format = supported.sample_format();
    let sample_rate = supported.sample_rate().max(8_000);
    let channels = supported.channels() as usize;
    let config: StreamConfig = supported.into();
    Ok((
        device,
        name,
        sample_rate,
        channels,
        format,
        config,
        using_fallback_default,
    ))
}

fn build_stream(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    mixer: DualDeckMixer,
    return_slot: Arc<Mutex<Option<DualDeckMixer>>>,
    telemetry: Arc<MixerSharedTelemetry>,
) -> Result<Stream, AudioError> {
    let err_tel = Arc::clone(&telemetry);
    let err_fn = move |_err| {
        err_tel.stream_errors.fetch_add(1, Ordering::Relaxed);
    };

    let mut guard = ReturnMixerOnDrop {
        mixer: Some(mixer),
        slot: return_slot,
    };

    let stream = match format {
        SampleFormat::F32 => device
            .build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_f32(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        SampleFormat::F64 => device
            .build_output_stream(
                config,
                move |data: &mut [f64], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_f64(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        SampleFormat::I32 => device
            .build_output_stream(
                config,
                move |data: &mut [i32], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_i32(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        SampleFormat::I24 => device
            .build_output_stream(
                config,
                move |data: &mut [cpal::I24], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_i24(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        SampleFormat::I16 => device
            .build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_i16(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        SampleFormat::U16 => device
            .build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_u16(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        SampleFormat::U8 => device
            .build_output_stream(
                config,
                move |data: &mut [u8], _| {
                    if let Some(m) = guard.mixer.as_mut() {
                        m.fill_output_u8(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| AudioError::Device(e.to_string()))?,
        other => {
            return Err(AudioError::Device(format!(
                "unsupported audio sample format: {other:?}"
            )));
        }
    };
    stream
        .play()
        .map_err(|e| AudioError::Device(e.to_string()))?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::SupportedBufferSize;

    #[test]
    fn watchdog_triggers_rebuild_after_four_stalled_ticks() {
        let mut wd = SupervisorWatchdog::new(0, 100);
        assert_eq!(wd.evaluate(true, 0, 100, false), None);
        assert_eq!(wd.evaluate(true, 0, 100, false), None);
        assert_eq!(wd.evaluate(true, 0, 100, false), None);
        assert_eq!(
            wd.evaluate(true, 0, 100, false),
            Some(RebuildReason::OutputStalled)
        );

        // Progress resets stall counter.
        wd.on_rebuilt(0, 100);
        assert_eq!(wd.evaluate(true, 0, 100, false), None);
        assert_eq!(wd.evaluate(true, 0, 100, false), None);
        assert_eq!(wd.evaluate(true, 0, 100, false), None);
        assert_eq!(wd.evaluate(true, 0, 250, false), None);
        assert_eq!(wd.evaluate(true, 0, 250, false), None);
        assert_eq!(wd.evaluate(true, 0, 250, false), None);
        assert_eq!(wd.evaluate(true, 0, 250, false), None);
        assert_eq!(
            wd.evaluate(true, 0, 250, false),
            Some(RebuildReason::OutputStalled)
        );
    }

    #[test]
    fn watchdog_catches_error_fired_during_build_via_pre_build_snapshot() {
        // Suppose stream_errors was 3 before build_stream(), and stream.play() bumped it to 4.
        let errors_before_build = 3;
        let mut wd = SupervisorWatchdog::new(errors_before_build, 0);
        assert_eq!(
            wd.evaluate(true, 4, 0, false),
            Some(RebuildReason::StreamError)
        );

        // After rebuild succeeds with snapshot=4 and errors immediately jumps to 5 inside play().
        wd.on_rebuilt(4, 128);
        assert_eq!(
            wd.evaluate(true, 5, 256, false),
            Some(RebuildReason::StreamError)
        );
    }

    #[test]
    fn fallback_config_selector_prefers_supported_format_order_and_stereo() {
        let unsupported_only = [SupportedStreamConfigRange::new(
            2,
            48_000,
            48_000,
            SupportedBufferSize::Unknown,
            SampleFormat::DsdU8,
        )];
        assert!(select_fallback_config(&unsupported_only).is_none());

        let mixed = [
            SupportedStreamConfigRange::new(
                2,
                44_100,
                96_000,
                SupportedBufferSize::Unknown,
                SampleFormat::I24,
            ),
            SupportedStreamConfigRange::new(
                1,
                44_100,
                48_000,
                SupportedBufferSize::Unknown,
                SampleFormat::I16,
            ),
            SupportedStreamConfigRange::new(
                2,
                44_100,
                48_000,
                SupportedBufferSize::Unknown,
                SampleFormat::I16,
            ),
        ];
        let picked = select_fallback_config(&mixed).expect("expected fallback config");
        assert_eq!(picked.sample_format(), SampleFormat::I16);
        assert_eq!(picked.channels(), 2);
        assert_eq!(picked.sample_rate(), 48_000);

        let i24_only = [SupportedStreamConfigRange::new(
            2,
            44_100,
            96_000,
            SupportedBufferSize::Unknown,
            SampleFormat::I24,
        )];
        let picked_i24 = select_fallback_config(&i24_only).expect("expected I24 fallback");
        assert_eq!(picked_i24.sample_format(), SampleFormat::I24);
        assert_eq!(picked_i24.sample_rate(), 48_000);
    }

    #[test]
    fn fallback_default_device_polling_tracks_both_default_change_and_preferred_return() {
        assert!(!should_switch_device(
            None,
            false,
            Some("Speakers"),
            Some("Speakers"),
            false
        ));
        assert!(should_switch_device(
            None,
            false,
            Some("Speakers"),
            Some("Headphones"),
            false
        ));
        // Preferred active -> do not switch on default change.
        assert!(!should_switch_device(
            Some("DAC"),
            false,
            Some("DAC"),
            Some("Speakers"),
            true
        ));
        // Using fallback default -> switch on either default change or preferred re-insertion.
        assert!(should_switch_device(
            Some("DAC"),
            true,
            Some("Speakers"),
            Some("Headphones"),
            false
        ));
        assert!(should_switch_device(
            Some("DAC"),
            true,
            Some("Speakers"),
            Some("Speakers"),
            true
        ));
        assert!(!should_switch_device(
            Some("DAC"),
            true,
            Some("Speakers"),
            Some("Speakers"),
            false
        ));
    }
}

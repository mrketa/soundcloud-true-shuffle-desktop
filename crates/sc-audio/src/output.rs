use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};

use crate::AudioError;
use crate::mixer::{DualDeckMixer, MixerSharedTelemetry};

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
}

pub struct OutputSupervisor {
    pub sample_rate: u32,
    pub device_name: String,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl OutputSupervisor {
    pub fn start(
        mut mixer: DualDeckMixer,
        preferred_device: Option<String>,
        telemetry: Arc<MixerSharedTelemetry>,
    ) -> Result<Self, AudioError> {
        let return_slot = Arc::new(Mutex::new(None::<DualDeckMixer>));
        let (device, device_name, sample_rate, channels, format, config) =
            pick_output_device(preferred_device.as_deref())?;
        mixer.set_output_format(sample_rate, channels);

        let initial_stream = build_stream(
            &device,
            config,
            format,
            mixer,
            Arc::clone(&return_slot),
            Arc::clone(&telemetry),
        )?;
        let active = ActiveStream {
            _stream: initial_stream,
            device_name: device_name.clone(),
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = Arc::clone(&stop);
        let initial_errors = telemetry.stream_errors.load(Ordering::Relaxed);

        let join = std::thread::spawn(move || {
            let mut current = Some(active);
            let mut last_errors = initial_errors;
            while !stop_t.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if stop_t.load(Ordering::Relaxed) {
                    break;
                }
                let errors_now = telemetry.stream_errors.load(Ordering::Relaxed);
                let error_tripped = errors_now > last_errors;
                let default_changed = if preferred_device.is_none() {
                    let cur_name = current.as_ref().map(|a| a.device_name.as_str());
                    default_device_name().as_deref() != cur_name
                } else {
                    false
                };

                if !error_tripped && !default_changed {
                    continue;
                }

                // Drop existing stream so `ReturnMixerOnDrop` hands back `DualDeckMixer`.
                drop(current.take());
                let returned = return_slot.lock().ok().and_then(|mut g| g.take());
                let Some(mut mixer_back) = returned else {
                    break;
                };

                if let Ok((dev, name, sr, ch, fmt, cfg)) =
                    pick_output_device(preferred_device.as_deref())
                {
                    mixer_back.set_output_format(sr, ch);
                    if let Ok(new_stream) = build_stream(
                        &dev,
                        cfg,
                        fmt,
                        mixer_back,
                        Arc::clone(&return_slot),
                        Arc::clone(&telemetry),
                    ) {
                        current = Some(ActiveStream {
                            _stream: new_stream,
                            device_name: name,
                        });
                        last_errors = telemetry.stream_errors.load(Ordering::Relaxed);
                    }
                }
            }
            drop(current);
        });

        Ok(Self {
            sample_rate,
            device_name,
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

fn pick_output_device(
    preferred_name: Option<&str>,
) -> Result<(cpal::Device, String, u32, usize, SampleFormat, StreamConfig), AudioError> {
    let host = cpal::default_host();
    let device = if let Some(target) = preferred_name {
        host.output_devices()
            .ok()
            .and_then(|mut devs| {
                devs.find(|d| {
                    d.description()
                        .ok()
                        .is_some_and(|desc| desc.name().eq_ignore_ascii_case(target))
                })
            })
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| AudioError::Device("no Windows WASAPI output device found".to_string()))?;

    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Output".to_string());
    let supported = device
        .default_output_config()
        .map_err(|e| AudioError::Device(e.to_string()))?;
    let format = supported.sample_format();
    let sample_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let config: StreamConfig = supported.into();
    Ok((device, name, sample_rate, channels, format, config))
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
        other => {
            return Err(AudioError::Device(format!(
                "unsupported WASAPI sample format: {other:?}"
            )));
        }
    };
    stream
        .play()
        .map_err(|e| AudioError::Device(e.to_string()))?;
    Ok(stream)
}

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use reqwest::Client;
use rtrb::{Consumer, Producer, RingBuffer};
use rubato::{FftFixedIn, Resampler};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::api::{ResolvedStream, StreamEncryption};
use crate::hls::{
    ChannelMediaSource, ContainerKind, fetch_and_parse_hls, fetch_segment_bytes,
    sniff_container_from_extracted,
};

const CHANNELS: usize = 2;
const RING_SECONDS: usize = 4;
const RESAMPLER_CHUNK_FRAMES: usize = 1024;
const SOFT_CLIP_KNEE: f32 = 0.95;

#[derive(Debug, Clone, Copy)]
pub struct EqualPowerGains {
    pub outgoing: f32,
    pub incoming: f32,
}

/// Equal-power crossfade gains for normalized progress t in [0.0, 1.0].
pub fn equal_power_gains(t: f32) -> EqualPowerGains {
    let clamped = t.clamp(0.0, 1.0);
    let angle = clamped * std::f32::consts::FRAC_PI_2;
    EqualPowerGains {
        outgoing: angle.cos(),
        incoming: angle.sin(),
    }
}

/// Smooth soft-clipper: linear below 0.95, tanh saturation approaching +-1.0.
pub fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= SOFT_CLIP_KNEE {
        x
    } else {
        let excess = (ax - SOFT_CLIP_KNEE) / (1.0 - SOFT_CLIP_KNEE);
        let shaped = SOFT_CLIP_KNEE + (1.0 - SOFT_CLIP_KNEE) * excess.tanh();
        shaped.copysign(x)
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DecodeStats {
    pub container_hint: &'static str,
    pub source_sample_rate: u32,
    pub output_sample_rate: u32,
    pub source_channels: usize,
    pub decoded_frames: u64,
    pub resampled_frames: u64,
    pub segments_fetched: usize,
    pub fallback_used: bool,
    pub is_encrypted_aes128: bool,
}

pub struct SharedAudioState {
    pub volume_bits: AtomicU32,
    pub muted: AtomicBool,
    pub crossfade_active: AtomicBool,
    pub crossfade_done: AtomicBool,
    pub crossfade_cursor_frames: AtomicU64,
    pub crossfade_total_frames: AtomicU64,
    pub deck_a_active: AtomicBool,
    pub deck_b_active: AtomicBool,
    pub deck_a_frames_rendered: AtomicU64,
    pub deck_b_frames_rendered: AtomicU64,
    pub underruns_a: AtomicU64,
    pub underruns_b: AtomicU64,
    pub output_frames: AtomicU64,
    pub stream_errors: AtomicU64,
}

impl SharedAudioState {
    pub fn new(volume: f32, muted: bool) -> Arc<Self> {
        Arc::new(Self {
            volume_bits: AtomicU32::new(volume.clamp(0.0, 1.5).to_bits()),
            muted: AtomicBool::new(muted),
            crossfade_active: AtomicBool::new(false),
            crossfade_done: AtomicBool::new(false),
            crossfade_cursor_frames: AtomicU64::new(0),
            crossfade_total_frames: AtomicU64::new(0),
            deck_a_active: AtomicBool::new(true),
            deck_b_active: AtomicBool::new(false),
            deck_a_frames_rendered: AtomicU64::new(0),
            deck_b_frames_rendered: AtomicU64::new(0),
            underruns_a: AtomicU64::new(0),
            underruns_b: AtomicU64::new(0),
            output_frames: AtomicU64::new(0),
            stream_errors: AtomicU64::new(0),
        })
    }

    pub fn trigger_crossfade(&self, duration_secs: f32, output_sample_rate: u32) {
        let total = (duration_secs.max(0.05) * output_sample_rate as f32).round() as u64;
        self.crossfade_cursor_frames.store(0, Ordering::Release);
        self.crossfade_total_frames.store(total.max(1), Ordering::Release);
        self.crossfade_done.store(false, Ordering::Release);
        self.deck_b_active.store(true, Ordering::Release);
        self.crossfade_active.store(true, Ordering::Release);
    }

    #[inline]
    fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }
}

pub struct OutputEngine {
    pub sample_rate: u32,
    pub channels: usize,
    pub device_name: String,
    pub sample_format: SampleFormat,
    pub shared: Arc<SharedAudioState>,
    _stream: Stream,
}

pub fn open_dual_deck_output(
    volume: f32,
    muted: bool,
) -> Result<(OutputEngine, Producer<f32>, Producer<f32>)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("no default Windows WASAPI output device found")?;
    let device_name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Output".to_string());
    let supported = device
        .default_output_config()
        .context("failed to query default output stream config")?;
    let sample_format = supported.sample_format();
    let sample_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let config: StreamConfig = supported.into();

    let ring_samples = sample_rate as usize * CHANNELS * RING_SECONDS;
    let (prod_a, cons_a) = RingBuffer::<f32>::new(ring_samples);
    let (prod_b, cons_b) = RingBuffer::<f32>::new(ring_samples);

    let shared = SharedAudioState::new(volume, muted);
    let shared_err = Arc::clone(&shared);
    let err_fn = move |err| {
        shared_err.stream_errors.fetch_add(1, Ordering::Relaxed);
        eprintln!("WASAPI output stream error: {err}");
    };

    let shared_cb = Arc::clone(&shared);
    let stream = match sample_format {
        SampleFormat::F32 => {
            let mut mixer = MixerState::new(cons_a, cons_b, shared_cb, channels);
            device.build_output_stream(
                config,
                move |data: &mut [f32], _| mixer.fill_f32(data),
                err_fn,
                None,
            )?
        }
        SampleFormat::I16 => {
            let mut mixer = MixerState::new(cons_a, cons_b, shared_cb, channels);
            device.build_output_stream(
                config,
                move |data: &mut [i16], _| mixer.fill_i16(data),
                err_fn,
                None,
            )?
        }
        SampleFormat::U16 => {
            let mut mixer = MixerState::new(cons_a, cons_b, shared_cb, channels);
            device.build_output_stream(
                config,
                move |data: &mut [u16], _| mixer.fill_u16(data),
                err_fn,
                None,
            )?
        }
        other => bail!("Unsupported WASAPI sample format: {other:?}"),
    };
    stream.play().context("failed to start WASAPI output stream")?;

    Ok((
        OutputEngine {
            sample_rate,
            channels,
            device_name,
            sample_format,
            shared,
            _stream: stream,
        },
        prod_a,
        prod_b,
    ))
}

struct MixerState {
    cons_a: Consumer<f32>,
    cons_b: Consumer<f32>,
    shared: Arc<SharedAudioState>,
    out_channels: usize,
}

impl MixerState {
    fn new(
        cons_a: Consumer<f32>,
        cons_b: Consumer<f32>,
        shared: Arc<SharedAudioState>,
        out_channels: usize,
    ) -> Self {
        Self {
            cons_a,
            cons_b,
            shared,
            out_channels: out_channels.max(1),
        }
    }

    #[inline]
    fn pop_stereo_frame(
        cons: &mut Consumer<f32>,
        underrun_counter: &AtomicU64,
    ) -> (f32, f32) {
        let l = cons.pop();
        let r = cons.pop();
        match (l, r) {
            (Ok(lv), Ok(rv)) => (lv, rv),
            (Ok(lv), Err(_)) => {
                underrun_counter.fetch_add(1, Ordering::Relaxed);
                (lv, lv)
            }
            _ => {
                underrun_counter.fetch_add(1, Ordering::Relaxed);
                (0.0, 0.0)
            }
        }
    }

    /// Allocation-free, lock-free, I/O-free single stereo frame mixer.
    #[inline]
    fn next_frame(&mut self) -> (f32, f32) {
        let a_active = self.shared.deck_a_active.load(Ordering::Relaxed);
        let b_active = self.shared.deck_b_active.load(Ordering::Relaxed);
        let xfade_active = self.shared.crossfade_active.load(Ordering::Acquire);
        let vol = if self.shared.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            self.shared.volume()
        };

        let (mut out_l, mut out_r) = (0.0f32, 0.0f32);

        if xfade_active {
            let cursor = self.shared.crossfade_cursor_frames.load(Ordering::Relaxed);
            let total = self.shared.crossfade_total_frames.load(Ordering::Relaxed).max(1);
            let progress = (cursor as f32 / total as f32).min(1.0);
            let gains = equal_power_gains(progress);

            let (al, ar) = if a_active {
                self.shared.deck_a_frames_rendered.fetch_add(1, Ordering::Relaxed);
                Self::pop_stereo_frame(&mut self.cons_a, &self.shared.underruns_a)
            } else {
                (0.0, 0.0)
            };
            let (bl, br) = if b_active {
                self.shared.deck_b_frames_rendered.fetch_add(1, Ordering::Relaxed);
                Self::pop_stereo_frame(&mut self.cons_b, &self.shared.underruns_b)
            } else {
                (0.0, 0.0)
            };

            out_l = al * gains.outgoing + bl * gains.incoming;
            out_r = ar * gains.outgoing + br * gains.incoming;

            let next_cursor = cursor + 1;
            self.shared
                .crossfade_cursor_frames
                .store(next_cursor, Ordering::Relaxed);
            if next_cursor >= total {
                self.shared.crossfade_active.store(false, Ordering::Release);
                self.shared.deck_a_active.store(false, Ordering::Release);
                self.shared.crossfade_done.store(true, Ordering::Release);
            }
        } else if a_active {
            self.shared.deck_a_frames_rendered.fetch_add(1, Ordering::Relaxed);
            let (al, ar) = Self::pop_stereo_frame(&mut self.cons_a, &self.shared.underruns_a);
            out_l = al;
            out_r = ar;
        } else if b_active {
            self.shared.deck_b_frames_rendered.fetch_add(1, Ordering::Relaxed);
            let (bl, br) = Self::pop_stereo_frame(&mut self.cons_b, &self.shared.underruns_b);
            out_l = bl;
            out_r = br;
        }

        self.shared.output_frames.fetch_add(1, Ordering::Relaxed);
        (soft_clip(out_l * vol), soft_clip(out_r * vol))
    }

    fn fill_f32(&mut self, data: &mut [f32]) {
        let ch = self.out_channels;
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_frame();
            if ch == 1 {
                frame[0] = 0.5 * (l + r);
            } else {
                frame[0] = l;
                frame[1] = r;
                for extra in &mut frame[2..] {
                    *extra = 0.0;
                }
            }
        }
    }

    fn fill_i16(&mut self, data: &mut [i16]) {
        let ch = self.out_channels;
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_frame();
            if ch == 1 {
                frame[0] = (0.5 * (l + r) * i16::MAX as f32) as i16;
            } else {
                frame[0] = (l * i16::MAX as f32) as i16;
                frame[1] = (r * i16::MAX as f32) as i16;
                for extra in &mut frame[2..] {
                    *extra = 0;
                }
            }
        }
    }

    fn fill_u16(&mut self, data: &mut [u16]) {
        let ch = self.out_channels;
        let to_u16 = |v: f32| -> u16 {
            ((v * 0.5 + 0.5).clamp(0.0, 1.0) * u16::MAX as f32) as u16
        };
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_frame();
            if ch == 1 {
                frame[0] = to_u16(0.5 * (l + r));
            } else {
                frame[0] = to_u16(l);
                frame[1] = to_u16(r);
                for extra in &mut frame[2..] {
                    *extra = 32768;
                }
            }
        }
    }
}

pub fn spawn_deck_decoder(
    rt_handle: tokio::runtime::Handle,
    http: Client,
    stream: ResolvedStream,
    output_sample_rate: u32,
    mut producer: Producer<f32>,
    stop_flag: Arc<AtomicBool>,
    max_output_secs: f32,
) -> JoinHandle<Result<DecodeStats>> {
    std::thread::spawn(move || {
        let max_output_frames = (max_output_secs.max(1.0) * output_sample_rate as f32).ceil() as u64;

        match stream.encryption {
            StreamEncryption::Progressive => {
                let bytes = rt_handle.block_on(async {
                    let resp = http.get(&stream.url).send().await?;
                    if !resp.status().is_success() {
                        bail!("Progressive stream returned HTTP {}", resp.status());
                    }
                    Ok::<Vec<u8>, anyhow::Error>(resp.bytes().await?.to_vec())
                })?;
                let (kind, clean) = sniff_container_from_extracted(&bytes);
                let hint = kind.symphonia_hint();
                let mut stats = decode_source_to_ring(
                    Box::new(Cursor::new(clean)),
                    hint,
                    output_sample_rate,
                    &mut producer,
                    &stop_flag,
                    max_output_frames,
                )?;
                stats.segments_fetched = 1;
                stats.is_encrypted_aes128 = false;
                Ok(stats)
            }
            StreamEncryption::HlsPlain | StreamEncryption::HlsAes128 => {
                let plan = rt_handle.block_on(fetch_and_parse_hls(&http, &stream.url))?;
                if plan.segments.is_empty() {
                    bail!("HLS media playlist has 0 segments");
                }
                let mut key_cache = HashMap::new();
                let init_bytes = if let Some(ref map_url) = plan.init_map_url {
                    rt_handle.block_on(async {
                        let resp = http.get(map_url).send().await?;
                        if !resp.status().is_success() {
                            bail!("HLS init segment returned HTTP {}", resp.status());
                        }
                        Ok::<Vec<u8>, anyhow::Error>(resp.bytes().await?.to_vec())
                    })?
                } else {
                    Vec::new()
                };

                // Fetch first segment synchronously so we can sniff container reliably.
                let first_plain =
                    rt_handle.block_on(fetch_segment_bytes(&http, &plan.segments[0], &mut key_cache))?;
                let (first_kind, first_payload) = if !init_bytes.is_empty() {
                    (ContainerKind::Fmp4, first_payload_for_init(&first_plain))
                } else {
                    sniff_container_from_extracted(&first_plain)
                };
                let hint = first_kind.symphonia_hint();

                let mut prefix = Vec::with_capacity(init_bytes.len() + first_payload.len());
                prefix.extend_from_slice(&init_bytes);
                prefix.extend_from_slice(&first_payload);

                // Estimate how many segments we need (plus 2 extra for safety headroom).
                let needed_secs = max_output_secs + 12.0;
                let mut acc_secs = plan.segments[0].duration_secs;
                let mut seg_limit = 1usize;
                for seg in plan.segments.iter().skip(1) {
                    if acc_secs >= needed_secs {
                        break;
                    }
                    acc_secs += seg.duration_secs;
                    seg_limit += 1;
                }
                let segments_to_fetch: Vec<_> = plan.segments.iter().take(seg_limit).cloned().collect();

                let (tx, rx) = sync_channel::<Vec<u8>>(4);
                let stop_fetch = Arc::clone(&stop_flag);
                let http_fetch = http.clone();
                let rt_fetch = rt_handle.clone();
                let need_ts_strip = init_bytes.is_empty() && crate::mpeg_ts::is_mpeg_ts(&first_plain);
                let segments_rest = segments_to_fetch[1..].to_vec();
                let total_segments_planned = segments_to_fetch.len();

                let fetcher = std::thread::spawn(move || -> usize {
                    let mut fetched = 1usize;
                    for seg in &segments_rest {
                        if stop_fetch.load(Ordering::Relaxed) {
                            break;
                        }
                        match rt_fetch.block_on(fetch_segment_bytes(&http_fetch, seg, &mut key_cache)) {
                            Ok(raw) => {
                                let payload = if need_ts_strip {
                                    crate::mpeg_ts::extract_audio_pes(&raw)
                                } else {
                                    raw
                                };
                                fetched += 1;
                                if tx.send(payload).is_err() {
                                    break;
                                }
                            }
                            Err(err) => {
                                eprintln!("HLS segment fetch error: {err:#}");
                                break;
                            }
                        }
                    }
                    fetched
                });

                let source = ChannelMediaSource::from_prefix_and_receiver(prefix, rx);
                let stream_res = decode_source_to_ring(
                    Box::new(source),
                    hint,
                    output_sample_rate,
                    &mut producer,
                    &stop_flag,
                    max_output_frames,
                );

                match stream_res {
                    Ok(mut stats) => {
                        let fetched = fetcher.join().unwrap_or(total_segments_planned);
                        stats.segments_fetched = fetched;
                        stats.is_encrypted_aes128 = plan.is_encrypted_aes128;
                        Ok(stats)
                    }
                    Err(stream_err) => {
                        let _ = fetcher.join();
                        // Fallback for non-seekable isomp4 probing edge cases: fetch the bounded
                        // segment window into memory and decode via seekable Cursor<Vec<u8>>.
                        eprintln!(
                            "Streaming decode failed ({stream_err:#}); retrying with seekable buffer fallback..."
                        );
                        let mut key_cache_fb = HashMap::new();
                        let mut full = Vec::with_capacity(init_bytes.len() + first_payload.len());
                        full.extend_from_slice(&init_bytes);
                        full.extend_from_slice(&first_payload);
                        let mut fetched = 1usize;
                        for seg in &segments_to_fetch[1..] {
                            if stop_flag.load(Ordering::Relaxed) {
                                break;
                            }
                            let raw = rt_handle.block_on(fetch_segment_bytes(&http, seg, &mut key_cache_fb))?;
                            let payload = if need_ts_strip {
                                crate::mpeg_ts::extract_audio_pes(&raw)
                            } else {
                                raw
                            };
                            full.extend_from_slice(&payload);
                            fetched += 1;
                        }
                        let mut stats = decode_source_to_ring(
                            Box::new(Cursor::new(full)),
                            hint,
                            output_sample_rate,
                            &mut producer,
                            &stop_flag,
                            max_output_frames,
                        )?;
                        stats.segments_fetched = fetched;
                        stats.fallback_used = true;
                        stats.is_encrypted_aes128 = plan.is_encrypted_aes128;
                        Ok(stats)
                    }
                }
            }
            other => bail!("Cannot play DRM-protected stream natively: {other:?}"),
        }
    })
}

fn first_payload_for_init(seg0: &[u8]) -> Vec<u8> {
    seg0.to_vec()
}

fn decode_source_to_ring(
    source: Box<dyn MediaSource>,
    hint_ext: &'static str,
    output_sample_rate: u32,
    producer: &mut Producer<f32>,
    stop_flag: &AtomicBool,
    max_output_frames: u64,
) -> Result<DecodeStats> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    hint.with_extension(hint_ext);

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .with_context(|| format!("symphonia probe failed for hint '{hint_ext}'"))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .context("no supported audio track found in media container")?;
    let track_id = track.id;
    let source_sample_rate = track
        .codec_params
        .sample_rate
        .context("audio track missing sample rate")?;
    let source_channels = track
        .codec_params
        .channels
        .map(|c| c.count())
        .unwrap_or(2)
        .max(1);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("failed to instantiate symphonia audio decoder")?;

    let mut resampler = if source_sample_rate != output_sample_rate {
        Some(
            FftFixedIn::<f32>::new(
                source_sample_rate as usize,
                output_sample_rate as usize,
                RESAMPLER_CHUNK_FRAMES,
                2,
                CHANNELS,
            )
            .context("failed to initialize rubato FftFixedIn resampler")?,
        )
    } else {
        None
    };

    let mut pending_l: Vec<f32> = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 4);
    let mut pending_r: Vec<f32> = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 4);
    let mut decoded_frames = 0u64;
    let mut resampled_frames = 0u64;
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        if stop_flag.load(Ordering::Relaxed) || resampled_frames >= max_output_frames {
            break;
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        let audio_buf = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(err) => return Err(err.into()),
        };

        let spec = *audio_buf.spec();
        let ch = spec.channels.count().max(1);
        let frames = audio_buf.frames();
        if sample_buf
            .as_ref()
            .is_none_or(|b| b.capacity() < audio_buf.capacity())
        {
            sample_buf = Some(SampleBuffer::<f32>::new(audio_buf.capacity() as u64, spec));
        }
        let sb = sample_buf.as_mut().unwrap();
        sb.copy_interleaved_ref(audio_buf);
        let samples = sb.samples();
        decoded_frames += frames as u64;

        if let Some(rs) = resampler.as_mut() {
            for frame_idx in 0..frames {
                let base = frame_idx * ch;
                let l = samples[base];
                let r = if ch >= 2 { samples[base + 1] } else { l };
                pending_l.push(l);
                pending_r.push(r);
            }
            while pending_l.len() >= RESAMPLER_CHUNK_FRAMES
                && !stop_flag.load(Ordering::Relaxed)
                && resampled_frames < max_output_frames
            {
                let in_l = pending_l.drain(..RESAMPLER_CHUNK_FRAMES).collect::<Vec<_>>();
                let in_r = pending_r.drain(..RESAMPLER_CHUNK_FRAMES).collect::<Vec<_>>();
                let out = rs.process(&[in_l, in_r], None)?;
                let out_frames = out[0].len();
                push_stereo_to_ring(producer, &out[0], &out[1], stop_flag);
                resampled_frames += out_frames as u64;
            }
        } else {
            for frame_idx in 0..frames {
                let base = frame_idx * ch;
                let l = samples[base];
                let r = if ch >= 2 { samples[base + 1] } else { l };
                push_single_frame(producer, l, r, stop_flag);
                resampled_frames += 1;
                if resampled_frames >= max_output_frames || stop_flag.load(Ordering::Relaxed) {
                    break;
                }
            }
        }
    }

    // Flush resampler EOF tail cleanly.
    if let Some(rs) = resampler.as_mut()
        && !pending_l.is_empty()
        && !stop_flag.load(Ordering::Relaxed)
        && resampled_frames < max_output_frames
    {
        let pad = RESAMPLER_CHUNK_FRAMES - pending_l.len();
        pending_l.resize(RESAMPLER_CHUNK_FRAMES, 0.0);
        pending_r.resize(RESAMPLER_CHUNK_FRAMES, 0.0);
        if let Ok(out) = rs.process_partial(Some(&[pending_l, pending_r]), None) {
            let valid = (out[0].len() * (RESAMPLER_CHUNK_FRAMES - pad)) / RESAMPLER_CHUNK_FRAMES;
            let count = valid.min(out[0].len());
            push_stereo_to_ring(producer, &out[0][..count], &out[1][..count], stop_flag);
            resampled_frames += count as u64;
        }
    }

    Ok(DecodeStats {
        container_hint: hint_ext,
        source_sample_rate,
        output_sample_rate,
        source_channels,
        decoded_frames,
        resampled_frames,
        segments_fetched: 0,
        fallback_used: false,
        is_encrypted_aes128: false,
    })
}

fn push_stereo_to_ring(
    producer: &mut Producer<f32>,
    left: &[f32],
    right: &[f32],
    stop_flag: &AtomicBool,
) {
    for (&l, &r) in left.iter().zip(right.iter()) {
        push_single_frame(producer, l, r, stop_flag);
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
    }
}

fn push_single_frame(producer: &mut Producer<f32>, l: f32, r: f32, stop_flag: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while producer.slots() < 2 {
        if stop_flag.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = producer.push(l);
    let _ = producer.push(r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_power_crossfade_preserves_endpoints_and_power() {
        let start = equal_power_gains(0.0);
        assert!((start.outgoing - 1.0).abs() < 1e-6);
        assert!(start.incoming.abs() < 1e-6);

        let end = equal_power_gains(1.0);
        assert!(end.outgoing.abs() < 1e-6);
        assert!((end.incoming - 1.0).abs() < 1e-6);

        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let g = equal_power_gains(t);
            let power = g.outgoing * g.outgoing + g.incoming * g.incoming;
            assert!((power - 1.0).abs() < 1e-5, "t={t} power={power}");
        }
    }

    #[test]
    fn soft_clipper_stays_bounded_and_linear_below_knee() {
        assert!((soft_clip(0.5) - 0.5).abs() < 1e-6);
        assert!((soft_clip(-0.8) + 0.8).abs() < 1e-6);
        assert!(soft_clip(5.0) <= 1.0 && soft_clip(5.0) > 0.95);
        assert!(soft_clip(-5.0) >= -1.0 && soft_clip(-5.0) < -0.95);
        assert_eq!(soft_clip(f32::NAN), 0.0);
    }
}

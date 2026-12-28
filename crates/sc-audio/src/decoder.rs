use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use rtrb::Producer;
use rubato::{FftFixedIn, Resampler};
use sc_model::{AutoLevelStats, ResolvedStream, StreamEncryption};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::AudioError;
use crate::dsp::RunningLevelMeter;
use crate::hls::{
    ChannelMediaSource, ContainerKind, HlsPlan, fetch_and_parse_hls, fetch_segment_bytes,
    sniff_container_from_extracted,
};
use crate::mpeg_ts::is_mpeg_ts;

const STEREO_CHANNELS: usize = 2;
const RESAMPLER_CHUNK_FRAMES: usize = 1024;
/// Container-EOF anti-click fade-out window (~45 ms).
const EOF_FADE_MS: u64 = 45;

#[derive(Debug, Clone)]
pub enum AudioSource {
    Resolved(ResolvedStream),
    SyntheticPcm {
        sample_rate: u32,
        samples_stereo: Vec<f32>,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum DecoderCommand {
    Seek(f64),
    Stop,
}

#[derive(Debug, Clone)]
pub struct DecodeReport {
    pub track_id: u64,
    pub decoded_frames: u64,
    pub resampled_frames: u64,
    pub source_sample_rate: u32,
    pub output_sample_rate: u32,
    pub segments_fetched: usize,
    pub auto_level: Option<AutoLevelStats>,
    pub eof_reached: bool,
}

pub struct DecoderHandle {
    pub cmd_tx: Sender<DecoderCommand>,
    pub stop_flag: Arc<AtomicBool>,
    pub eof_flag: Arc<AtomicBool>,
    pub played_frames_hint: Arc<AtomicU64>,
    pub join: Option<JoinHandle<Result<DecodeReport, AudioError>>>,
}

impl DecoderHandle {
    pub fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.cmd_tx.send(DecoderCommand::Stop);
    }

    pub fn join_quiet(mut self) -> Option<Result<DecodeReport, AudioError>> {
        self.signal_stop();
        self.join.take().and_then(|h| h.join().ok())
    }
}

/// Callback used when a seek completes inside the decoder worker and produces a fresh producer/consumer pair.
pub type SeekSwapCallback = Box<dyn Fn(rtrb::Consumer<f32>) + Send + 'static>;

#[allow(clippy::too_many_arguments)]
pub fn spawn_decoder_worker(
    rt_handle: tokio::runtime::Handle,
    http: Client,
    track_id: u64,
    source: AudioSource,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    mut producer: Producer<f32>,
    on_seek_swap: SeekSwapCallback,
    on_auto_level: Option<Box<dyn FnOnce(AutoLevelStats) + Send + 'static>>,
) -> DecoderHandle {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let eof_flag = Arc::new(AtomicBool::new(false));
    let played_frames_hint = Arc::new(AtomicU64::new(0));

    let stop_t = Arc::clone(&stop_flag);
    let eof_t = Arc::clone(&eof_flag);
    let frames_t = Arc::clone(&played_frames_hint);

    let join = std::thread::spawn(move || {
        let mut meter = RunningLevelMeter::default();
        let res = match source {
            AudioSource::SyntheticPcm {
                sample_rate,
                samples_stereo,
            } => run_synthetic_pcm(
                track_id,
                sample_rate,
                samples_stereo,
                output_sample_rate,
                ring_capacity_samples,
                &mut producer,
                &cmd_rx,
                &stop_t,
                &frames_t,
                &mut meter,
                &on_seek_swap,
            ),
            AudioSource::Resolved(stream) => match stream.encryption {
                StreamEncryption::Progressive => run_progressive(
                    &rt_handle,
                    &http,
                    track_id,
                    &stream.url,
                    output_sample_rate,
                    ring_capacity_samples,
                    &mut producer,
                    &cmd_rx,
                    &stop_t,
                    &frames_t,
                    &mut meter,
                    &on_seek_swap,
                ),
                StreamEncryption::HlsPlain | StreamEncryption::HlsAes128 => run_hls(
                    &rt_handle,
                    &http,
                    track_id,
                    &stream.url,
                    output_sample_rate,
                    ring_capacity_samples,
                    &mut producer,
                    &cmd_rx,
                    &stop_t,
                    &frames_t,
                    &mut meter,
                    &on_seek_swap,
                ),
                other => Err(AudioError::UnsupportedDrm(format!("{other:?}"))),
            },
        };

        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Some(cb) = on_auto_level
            && let Some(stats) = meter.finalize(track_id, now_unix)
        {
            cb(stats);
        }
        eof_t.store(true, Ordering::Release);
        res
    });

    DecoderHandle {
        cmd_tx,
        stop_flag,
        eof_flag,
        played_frames_hint,
        join: Some(join),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_synthetic_pcm(
    track_id: u64,
    source_sample_rate: u32,
    samples_stereo: Vec<f32>,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    producer: &mut Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &AtomicBool,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    validate_sample_rate(source_sample_rate)?;
    let total_frames = samples_stereo.len() / 2;
    let mut start_frame = 0usize;
    let mut decoded_frames = 0u64;
    let mut resampled_frames = 0u64;
    let mut active_prod: Option<Producer<f32>>;
    let mut cur_prod = &mut *producer;

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let mut seek_req = None;
        let eof_fade_frames =
            ((output_sample_rate as u64 * EOF_FADE_MS) / 1000).max(1) as usize;
        let ratio = output_sample_rate as f64 / source_sample_rate.max(1) as f64;
        let mut resampler = build_resampler(source_sample_rate, output_sample_rate)?;
        let mut pending_l = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2);
        let mut pending_r = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2);

        let mut i = start_frame;
        let mut frames_since_cmd = 0usize;
        while i < total_frames {
            if frames_since_cmd == 0 {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        DecoderCommand::Stop => {
                            stop_flag.store(true, Ordering::Release);
                            break;
                        }
                        DecoderCommand::Seek(secs) => {
                            if secs.is_finite() {
                                seek_req = Some(secs);
                                break;
                            }
                        }
                    }
                }
                frames_since_cmd = 256;
            }
            frames_since_cmd -= 1;
            let l = samples_stereo[i * 2];
            let r = samples_stereo[i * 2 + 1];
            meter.observe_stereo(l, r);
            decoded_frames += 1;
            i += 1;

            if let Some(rs) = resampler.as_mut() {
                pending_l.push(l);
                pending_r.push(r);
                if pending_l.len() >= RESAMPLER_CHUNK_FRAMES {
                    let out = rs
                        .process(&[&pending_l[..RESAMPLER_CHUNK_FRAMES], &pending_r[..RESAMPLER_CHUNK_FRAMES]], None)
                        .map_err(|e| AudioError::Decode(e.to_string()))?;
                    pending_l.clear();
                    pending_r.clear();
                    push_stereo_slice(cur_prod, &out[0], &out[1], stop_flag, cmd_rx, &mut seek_req);
                    resampled_frames += out[0].len() as u64;
                    frames_out.store(resampled_frames, Ordering::Relaxed);
                    if seek_req.is_some() {
                        break;
                    }
                }
            } else {
                let remaining = total_frames - i;
                let gain = if remaining < eof_fade_frames {
                    remaining as f32 / eof_fade_frames as f32
                } else {
                    1.0
                };
                if !push_single_frame(cur_prod, l * gain, r * gain, stop_flag) {
                    break;
                }
                resampled_frames += 1;
                frames_out.store(resampled_frames, Ordering::Relaxed);
            }
        }

        if let Some(secs) = seek_req {
            let clamped = secs.max(0.0);
            let target_frame = (clamped * source_sample_rate as f64).round() as usize;
            start_frame = target_frame.min(total_frames);
            if let Some(rs) = resampler.as_mut() {
                rs.reset();
            }
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            active_prod = Some(new_p);
            cur_prod = active_prod.as_mut().unwrap();
            on_seek_swap(new_c);
            resampled_frames = (clamped * output_sample_rate as f64).round() as u64;
            continue;
        }

        // Flush resampler EOF tail with anti-click fade.
        if let Some(rs) = resampler.as_mut()
            && !pending_l.is_empty()
            && !stop_flag.load(Ordering::Relaxed)
        {
            let valid_in = pending_l.len();
            pending_l.resize(RESAMPLER_CHUNK_FRAMES, 0.0);
            pending_r.resize(RESAMPLER_CHUNK_FRAMES, 0.0);
            if let Ok(out) = rs.process_partial(Some(&[&pending_l[..], &pending_r[..]]), None) {
                let valid_out = ((valid_in as f64 * ratio).round() as usize).min(out[0].len());
                let fade = eof_fade_frames.min(valid_out.max(1));
                for k in 0..valid_out {
                    let g = if valid_out - k <= fade {
                        (valid_out - k) as f32 / fade as f32
                    } else {
                        1.0
                    };
                    if !push_single_frame(cur_prod, out[0][k] * g, out[1][k] * g, stop_flag) {
                        break;
                    }
                    resampled_frames += 1;
                }
            }
        }
        break;
    }

    Ok(DecodeReport {
        track_id,
        decoded_frames,
        resampled_frames,
        source_sample_rate,
        output_sample_rate,
        segments_fetched: 1,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: !stop_flag.load(Ordering::Relaxed),
    })
}

#[allow(clippy::too_many_arguments)]
fn run_progressive(
    rt_handle: &tokio::runtime::Handle,
    http: &Client,
    track_id: u64,
    url: &str,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    producer: &mut Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &AtomicBool,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    let bytes = rt_handle.block_on(async {
        let resp = http
            .get(url)
            .send()
            .await
            .map_err(|e| AudioError::Network(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(AudioError::Network(format!(
                "progressive stream returned HTTP {}",
                resp.status()
            )));
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| AudioError::Network(e.to_string()))
    })?;
    let (kind, clean) = sniff_container_from_extracted(&bytes);
    decode_media_loop(
        track_id,
        Box::new(Cursor::new(clean)),
        kind.symphonia_hint(),
        true,
        output_sample_rate,
        ring_capacity_samples,
        producer,
        cmd_rx,
        stop_flag,
        frames_out,
        meter,
        on_seek_swap,
        0.0,
        1,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_hls(
    rt_handle: &tokio::runtime::Handle,
    http: &Client,
    track_id: u64,
    manifest_url: &str,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    producer: &mut Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &Arc<AtomicBool>,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    let plan: HlsPlan = rt_handle.block_on(fetch_and_parse_hls(http, manifest_url))?;
    if plan.segments.is_empty() {
        return Err(AudioError::Hls("media playlist has 0 segments".to_string()));
    }
    let mut key_cache = HashMap::new();
    let mut init_cache: HashMap<String, Vec<u8>> = HashMap::new();
    let mut start_seg = 0usize;
    let mut skip_in_seg_secs = 0.0_f64;
    let mut active_prod = None::<Producer<f32>>;
    let mut total_segments_fetched = 0usize;

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let first_seg = &plan.segments[start_seg];
        let first_init_url = first_seg.init_map_url.clone();
        let init_bytes = if let Some(ref map_url) = first_init_url {
            if let Some(cached) = init_cache.get(map_url) {
                cached.clone()
            } else {
                let fetched = rt_handle.block_on(async {
                    let resp = http
                        .get(map_url)
                        .send()
                        .await
                        .map_err(|e| AudioError::Network(e.to_string()))?;
                    if !resp.status().is_success() {
                        return Err(AudioError::Network(format!(
                            "init segment returned HTTP {}",
                            resp.status()
                        )));
                    }
                    resp.bytes()
                        .await
                        .map(|b| b.to_vec())
                        .map_err(|e| AudioError::Network(e.to_string()))
                })?;
                init_cache.insert(map_url.clone(), fetched.clone());
                fetched
            }
        } else {
            Vec::new()
        };

        let first_plain =
            rt_handle.block_on(fetch_segment_bytes(http, first_seg, &mut key_cache))?;
        total_segments_fetched += 1;

        let need_ts_strip = init_bytes.is_empty() && is_mpeg_ts(&first_plain);
        let (first_kind, first_payload) = if !init_bytes.is_empty() {
            (ContainerKind::Fmp4, first_plain)
        } else {
            sniff_container_from_extracted(&first_plain)
        };
        let hint = first_kind.symphonia_hint();

        let mut prefix = Vec::with_capacity(init_bytes.len() + first_payload.len());
        prefix.extend_from_slice(&init_bytes);
        prefix.extend_from_slice(&first_payload);

        let (tx, rx) = sync_channel::<Vec<u8>>(4);
        let seg_stop = Arc::new(AtomicBool::new(false));
        let seg_stop_f = Arc::clone(&seg_stop);
        let global_stop_f = Arc::clone(stop_flag);
        let http_f = http.clone();
        let rt_f = rt_handle.clone();
        let rest = plan.segments[start_seg + 1..].to_vec();
        let mut key_cache_f = key_cache.clone();
        let mut init_cache_f = init_cache.clone();
        let mut prev_init_url = first_init_url;

        let fetcher = std::thread::spawn(move || -> usize {
            let mut count = 0usize;
            for seg in &rest {
                if seg_stop_f.load(Ordering::Relaxed) || global_stop_f.load(Ordering::Relaxed) {
                    break;
                }
                if seg.init_map_url != prev_init_url {
                    if let Some(ref map_url) = seg.init_map_url {
                        let map_bytes = if let Some(cached) = init_cache_f.get(map_url) {
                            Some(cached.clone())
                        } else {
                            rt_f.block_on(async {
                                let resp = http_f.get(map_url).send().await.ok()?;
                                if !resp.status().is_success() {
                                    return None;
                                }
                                resp.bytes().await.ok().map(|b| b.to_vec())
                            })
                            .map(|b| {
                                init_cache_f.insert(map_url.clone(), b.clone());
                                b
                            })
                        };
                        if let Some(bytes) = map_bytes {
                            if tx.send(bytes).is_err() {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    prev_init_url = seg.init_map_url.clone();
                }
                match rt_f.block_on(fetch_segment_bytes(&http_f, seg, &mut key_cache_f)) {
                    Ok(raw) => {
                        let payload = if need_ts_strip {
                            crate::mpeg_ts::extract_audio_pes(&raw)
                        } else {
                            raw
                        };
                        count += 1;
                        if tx.send(payload).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            count
        });

        let cur_prod = active_prod.as_mut().unwrap_or(producer);
        let source = ChannelMediaSource::from_prefix_and_receiver(prefix, rx);
        let outcome = decode_media_inner(
            track_id,
            Box::new(source),
            hint,
            false,
            output_sample_rate,
            cur_prod,
            cmd_rx,
            stop_flag,
            frames_out,
            meter,
            skip_in_seg_secs,
        );

        seg_stop.store(true, Ordering::Release);
        total_segments_fetched += fetcher.join().unwrap_or(0);

        match outcome {
            Ok(InnerOutcome::Seek(target_secs)) => {
                let (next_seg, offset_secs) = plan.seek_target(target_secs);
                start_seg = next_seg;
                skip_in_seg_secs = offset_secs;
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                active_prod = Some(new_p);
                on_seek_swap(new_c);
                continue;
            }
            Ok(InnerOutcome::Done(mut report)) => {
                report.segments_fetched = total_segments_fetched;
                return Ok(report);
            }
            Err(err) => return Err(err),
        }
    }

    Ok(DecodeReport {
        track_id,
        decoded_frames: 0,
        resampled_frames: frames_out.load(Ordering::Relaxed),
        source_sample_rate: output_sample_rate,
        output_sample_rate,
        segments_fetched: total_segments_fetched,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: false,
    })
}

enum InnerOutcome {
    Seek(f64),
    Done(DecodeReport),
}

#[allow(clippy::too_many_arguments)]
fn decode_media_loop(
    track_id: u64,
    source: Box<dyn MediaSource>,
    hint_ext: &'static str,
    seekable: bool,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    producer: &mut Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &AtomicBool,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    on_seek_swap: &SeekSwapCallback,
    initial_skip_secs: f64,
    segments_fetched: usize,
) -> Result<DecodeReport, AudioError> {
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
        .map_err(|e| AudioError::Decode(format!("probe failed: {e}")))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::Decode("no supported audio track".to_string()))?;
    let track_id_sym = track.id;
    let source_sr = track
        .codec_params
        .sample_rate
        .ok_or_else(|| AudioError::Decode("missing sample rate".to_string()))?;
    validate_sample_rate(source_sr)?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::Decode(e.to_string()))?;

    let mut resampler = build_resampler(source_sr, output_sample_rate)?;
    let mut pending_l = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2);
    let mut pending_r = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut sample_buf_spec: Option<SignalSpec> = None;
    let mut decoded_frames = 0u64;
    let mut resampled_frames = 0u64;
    let mut skip_frames = if initial_skip_secs.is_finite() {
        (initial_skip_secs.max(0.0) * source_sr as f64).round() as u64
    } else {
        0
    };
    let mut active_prod = None::<Producer<f32>>;

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let mut seek_req = None;
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DecoderCommand::Stop => {
                    stop_flag.store(true, Ordering::Release);
                    break;
                }
                DecoderCommand::Seek(secs) => seek_req = Some(secs),
            }
        }
        if let Some(secs) = seek_req
            && seekable
            && let Some(time) = safe_seek_time(secs)
        {
            let _ = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time,
                    track_id: Some(track_id_sym),
                },
            );
            decoder.reset();
            if let Some(rs) = resampler.as_mut() {
                rs.reset();
            }
            pending_l.clear();
            pending_r.clear();
            skip_frames = 0;
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            active_prod = Some(new_p);
            on_seek_swap(new_c);
            continue;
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
        if packet.track_id() != track_id_sym {
            continue;
        }
        let audio_buf = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(err) => return Err(AudioError::Decode(err.to_string())),
        };
        let spec = *audio_buf.spec();
        let ch = spec.channels.count();
        if ch == 0 {
            continue;
        }
        let frames = audio_buf.frames();
        if sample_buf_spec != Some(spec)
            || sample_buf
                .as_ref()
                .is_none_or(|b| b.capacity() < audio_buf.capacity())
        {
            sample_buf = Some(SampleBuffer::<f32>::new(audio_buf.capacity() as u64, spec));
            sample_buf_spec = Some(spec);
        }
        let sb = sample_buf.as_mut().unwrap();
        sb.copy_interleaved_ref(audio_buf);
        let samples = sb.samples();
        let cur_prod = active_prod.as_mut().unwrap_or(producer);

        process_decoded_chunk(
            samples,
            frames,
            ch,
            &mut skip_frames,
            &mut decoded_frames,
            &mut resampled_frames,
            &mut resampler,
            &mut pending_l,
            &mut pending_r,
            cur_prod,
            stop_flag,
            cmd_rx,
            frames_out,
            meter,
            &mut seek_req,
        )?;
        if let Some(secs) = seek_req
            && seekable
            && let Some(time) = safe_seek_time(secs)
        {
            let _ = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time,
                    track_id: Some(track_id_sym),
                },
            );
            decoder.reset();
            if let Some(rs) = resampler.as_mut() {
                rs.reset();
            }
            pending_l.clear();
            pending_r.clear();
            skip_frames = 0;
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            active_prod = Some(new_p);
            on_seek_swap(new_c);
        }
    }

    let cur_prod = active_prod.as_mut().unwrap_or(producer);
    flush_resampler_with_eof_fade(
        resampler.as_mut(),
        &mut pending_l,
        &mut pending_r,
        source_sr,
        output_sample_rate,
        cur_prod,
        stop_flag,
        &mut resampled_frames,
    );

    Ok(DecodeReport {
        track_id,
        decoded_frames,
        resampled_frames,
        source_sample_rate: source_sr,
        output_sample_rate,
        segments_fetched,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: !stop_flag.load(Ordering::Relaxed),
    })
}

#[allow(clippy::too_many_arguments)]
fn decode_media_inner(
    track_id: u64,
    source: Box<dyn MediaSource>,
    hint_ext: &'static str,
    _seekable: bool,
    output_sample_rate: u32,
    producer: &mut Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &AtomicBool,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    initial_skip_secs: f64,
) -> Result<InnerOutcome, AudioError> {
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
        .map_err(|e| AudioError::Decode(format!("probe failed: {e}")))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::Decode("no supported audio track".to_string()))?;
    let track_id_sym = track.id;
    let source_sr = track
        .codec_params
        .sample_rate
        .ok_or_else(|| AudioError::Decode("missing sample rate".to_string()))?;
    validate_sample_rate(source_sr)?;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::Decode(e.to_string()))?;

    let mut resampler = build_resampler(source_sr, output_sample_rate)?;
    let mut pending_l = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2);
    let mut pending_r = Vec::with_capacity(RESAMPLER_CHUNK_FRAMES * 2);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut sample_buf_spec: Option<SignalSpec> = None;
    let mut decoded_frames = 0u64;
    let mut resampled_frames = 0u64;
    let mut skip_frames = if initial_skip_secs.is_finite() {
        (initial_skip_secs.max(0.0) * source_sr as f64).round() as u64
    } else {
        0
    };

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DecoderCommand::Stop => {
                    stop_flag.store(true, Ordering::Release);
                    break;
                }
                DecoderCommand::Seek(secs) => return Ok(InnerOutcome::Seek(secs)),
            }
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
        if packet.track_id() != track_id_sym {
            continue;
        }
        let audio_buf = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => break,
            Err(err) => return Err(AudioError::Decode(err.to_string())),
        };
        let spec = *audio_buf.spec();
        let ch = spec.channels.count();
        if ch == 0 {
            continue;
        }
        let frames = audio_buf.frames();
        if sample_buf_spec != Some(spec)
            || sample_buf
                .as_ref()
                .is_none_or(|b| b.capacity() < audio_buf.capacity())
        {
            sample_buf = Some(SampleBuffer::<f32>::new(audio_buf.capacity() as u64, spec));
            sample_buf_spec = Some(spec);
        }
        let sb = sample_buf.as_mut().unwrap();
        sb.copy_interleaved_ref(audio_buf);
        let samples = sb.samples();
        let mut seek_req = None;

        process_decoded_chunk(
            samples,
            frames,
            ch,
            &mut skip_frames,
            &mut decoded_frames,
            &mut resampled_frames,
            &mut resampler,
            &mut pending_l,
            &mut pending_r,
            producer,
            stop_flag,
            cmd_rx,
            frames_out,
            meter,
            &mut seek_req,
        )?;
        if let Some(secs) = seek_req {
            return Ok(InnerOutcome::Seek(secs));
        }
    }

    flush_resampler_with_eof_fade(
        resampler.as_mut(),
        &mut pending_l,
        &mut pending_r,
        source_sr,
        output_sample_rate,
        producer,
        stop_flag,
        &mut resampled_frames,
    );

    Ok(InnerOutcome::Done(DecodeReport {
        track_id,
        decoded_frames,
        resampled_frames,
        source_sample_rate: source_sr,
        output_sample_rate,
        segments_fetched: 0,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: !stop_flag.load(Ordering::Relaxed),
    }))
}

#[allow(clippy::too_many_arguments)]
fn process_decoded_chunk(
    samples: &[f32],
    frames: usize,
    ch: usize,
    skip_frames: &mut u64,
    decoded_frames: &mut u64,
    resampled_frames: &mut u64,
    resampler: &mut Option<FftFixedIn<f32>>,
    pending_l: &mut Vec<f32>,
    pending_r: &mut Vec<f32>,
    producer: &mut Producer<f32>,
    stop_flag: &AtomicBool,
    cmd_rx: &Receiver<DecoderCommand>,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    seek_req: &mut Option<f64>,
) -> Result<(), AudioError> {
    if ch == 0 {
        return Ok(());
    }
    for frame_idx in 0..frames {
        if *skip_frames > 0 {
            *skip_frames -= 1;
            continue;
        }
        let base = match frame_idx.checked_mul(ch) {
            Some(b) if b.checked_add(ch).is_some_and(|end| end <= samples.len()) => b,
            _ => break,
        };
        let (l, r) = downmix_to_stereo(&samples[base..base + ch]);
        meter.observe_stereo(l, r);
        *decoded_frames += 1;

        if let Some(rs) = resampler.as_mut() {
            pending_l.push(l);
            pending_r.push(r);
            if pending_l.len() >= RESAMPLER_CHUNK_FRAMES {
                let out = rs
                    .process(
                        &[
                            &pending_l[..RESAMPLER_CHUNK_FRAMES],
                            &pending_r[..RESAMPLER_CHUNK_FRAMES],
                        ],
                        None,
                    )
                    .map_err(|e| AudioError::Decode(e.to_string()))?;
                pending_l.clear();
                pending_r.clear();
                push_stereo_slice(producer, &out[0], &out[1], stop_flag, cmd_rx, seek_req);
                *resampled_frames += out[0].len() as u64;
                frames_out.store(*resampled_frames, Ordering::Relaxed);
                if seek_req.is_some() || stop_flag.load(Ordering::Relaxed) {
                    return Ok(());
                }
            }
        } else {
            if !push_single_frame(producer, l, r, stop_flag) {
                return Ok(());
            }
            *resampled_frames += 1;
            frames_out.store(*resampled_frames, Ordering::Relaxed);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn flush_resampler_with_eof_fade(
    resampler: Option<&mut FftFixedIn<f32>>,
    pending_l: &mut Vec<f32>,
    pending_r: &mut Vec<f32>,
    source_sr: u32,
    output_sr: u32,
    producer: &mut Producer<f32>,
    stop_flag: &AtomicBool,
    resampled_frames: &mut u64,
) {
    let Some(rs) = resampler else {
        return;
    };
    if pending_l.is_empty() || stop_flag.load(Ordering::Relaxed) {
        return;
    }
    let valid_in = pending_l.len();
    pending_l.resize(RESAMPLER_CHUNK_FRAMES, 0.0);
    pending_r.resize(RESAMPLER_CHUNK_FRAMES, 0.0);
    if let Ok(out) = rs.process_partial(Some(&[&pending_l[..], &pending_r[..]]), None) {
        let ratio = output_sr as f64 / source_sr.max(1) as f64;
        let valid_out = ((valid_in as f64 * ratio).round() as usize).min(out[0].len());
        let fade = (((output_sr as u64 * EOF_FADE_MS) / 1000) as usize).min(valid_out.max(1));
        for k in 0..valid_out {
            let g = if valid_out - k <= fade {
                (valid_out - k) as f32 / fade as f32
            } else {
                1.0
            };
            if !push_single_frame(producer, out[0][k] * g, out[1][k] * g, stop_flag) {
                break;
            }
            *resampled_frames += 1;
        }
    }
}

fn build_resampler(source_sr: u32, output_sr: u32) -> Result<Option<FftFixedIn<f32>>, AudioError> {
    if source_sr == output_sr {
        return Ok(None);
    }
    let rs = FftFixedIn::<f32>::new(
        source_sr as usize,
        output_sr as usize,
        RESAMPLER_CHUNK_FRAMES,
        2,
        STEREO_CHANNELS,
    )
    .map_err(|e| AudioError::Decode(format!("resampler init failed: {e}")))?;
    Ok(Some(rs))
}

fn validate_sample_rate(source_sr: u32) -> Result<(), AudioError> {
    if !(8_000..=384_000).contains(&source_sr) {
        return Err(AudioError::Decode(format!(
            "unsupported source sample rate: {source_sr} Hz"
        )));
    }
    Ok(())
}

fn safe_seek_time(secs: f64) -> Option<Time> {
    if !secs.is_finite() {
        return None;
    }
    let clamped = secs.max(0.0);
    if clamped >= u64::MAX as f64 {
        return None;
    }
    let sec_int = clamped.floor() as u64;
    let frac = (clamped - sec_int as f64).clamp(0.0, 0.999_999_999);
    Some(Time::new(sec_int, frac))
}

#[inline]
fn downmix_to_stereo(frame: &[f32]) -> (f32, f32) {
    const SQRT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match frame.len() {
        0 => (0.0, 0.0),
        1 => (frame[0], frame[0]),
        2 => (frame[0], frame[1]),
        3 => (
            (frame[0] + SQRT_HALF * frame[2]) * 0.7,
            (frame[1] + SQRT_HALF * frame[2]) * 0.7,
        ),
        4 => (
            (frame[0] + SQRT_HALF * frame[2]) * 0.65,
            (frame[1] + SQRT_HALF * frame[3]) * 0.65,
        ),
        5 => (
            (frame[0] + SQRT_HALF * frame[2] + 0.5 * frame[3]) * 0.55,
            (frame[1] + SQRT_HALF * frame[2] + 0.5 * frame[4]) * 0.55,
        ),
        n => {
            // Standard 5.1+ order: FL, FR, FC, LFE, BL, BR, extras...
            let mut l = frame[0] + SQRT_HALF * frame[2] + SQRT_HALF * frame[4];
            let mut r = frame[1] + SQRT_HALF * frame[2] + SQRT_HALF * frame[5];
            let mut weight = 1.0 + SQRT_HALF + SQRT_HALF;
            for (idx, &s) in frame[6..n].iter().enumerate() {
                if idx % 2 == 0 {
                    l += 0.5 * s;
                    weight += 0.5;
                } else {
                    r += 0.5 * s;
                }
            }
            let norm = 1.0 / weight;
            (l * norm, r * norm)
        }
    }
}

fn push_stereo_slice(
    producer: &mut Producer<f32>,
    left: &[f32],
    right: &[f32],
    stop_flag: &AtomicBool,
    cmd_rx: &Receiver<DecoderCommand>,
    seek_req: &mut Option<f64>,
) {
    if let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            DecoderCommand::Stop => {
                stop_flag.store(true, Ordering::Release);
                return;
            }
            DecoderCommand::Seek(secs) => {
                if secs.is_finite() {
                    *seek_req = Some(secs);
                    return;
                }
            }
        }
    }
    for (&l, &r) in left.iter().zip(right.iter()) {
        if !push_single_frame(producer, l, r, stop_flag) {
            return;
        }
    }
}

fn push_single_frame(producer: &mut Producer<f32>, l: f32, r: f32, stop_flag: &AtomicBool) -> bool {
    if producer.slots() < 2 {
        let deadline = Instant::now() + Duration::from_secs(30);
        while producer.slots() < 2 {
            if stop_flag.load(Ordering::Relaxed)
                || producer.is_abandoned()
                || Instant::now() >= deadline
            {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    let _ = producer.push(l);
    let _ = producer.push(r);
    true
}

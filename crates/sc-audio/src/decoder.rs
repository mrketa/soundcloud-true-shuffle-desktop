use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use rtrb::Producer;
use rubato::{FftFixedIn, Resampler};
use sc_model::{AutoLevelStats, ResolvedStream, StreamEncryption};
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use tokio::sync::watch;

use crate::AudioError;
use crate::dsp::RunningLevelMeter;
use crate::hls::{
    ChannelMediaSource, ContainerKind, HlsPlan, MAX_HLS_INIT_BYTES,
    fetch_and_parse_hls_cancellable, fetch_bytes_with_retry, fetch_segment_bytes_cancellable,
    send_get_with_retry, sniff_container, sniff_container_from_extracted, wait_any_cancel,
};
use crate::mpeg_ts::{TS_PACKET_SIZE, extract_audio_pes, is_mpeg_ts};

const STEREO_CHANNELS: usize = 2;
const RESAMPLER_CHUNK_FRAMES: usize = 1024;
/// Container-EOF anti-click fade-out window (~45 ms).
const EOF_FADE_MS: u64 = 45;
const MAX_CONSECUTIVE_DEMUX_ERRORS: u32 = 8;
const MAX_CONSECUTIVE_RESETS: u32 = 4;
const MAX_HLS_INIT_CACHE_ENTRIES: usize = 8;
const AUTO_LEVEL_MIN_SECS: u64 = 15;
const PROGRESSIVE_CHUNK_TIMEOUT: Duration = Duration::from_secs(20);
const PROGRESSIVE_SNIFF_BYTES: usize = TS_PACKET_SIZE * 3;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderState {
    Running = 0,
    Eof = 1,
    Stopped = 2,
    Failed = 3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PushStatus {
    Pushed,
    Seek(f64),
    StoppedOrAbandoned,
}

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
    pub seek_seq: Arc<AtomicU64>,
    pub state: Arc<AtomicU8>,
    pub error_msg: Arc<Mutex<Option<String>>>,
    pub played_frames_hint: Arc<AtomicU64>,
    cancel_tx: watch::Sender<bool>,
    pub join: Option<JoinHandle<Result<DecodeReport, AudioError>>>,
}

impl DecoderHandle {
    pub fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.cancel_tx.send(true);
        let _ = self.cmd_tx.send(DecoderCommand::Stop);
    }

    pub fn request_seek(&self, target_secs: f64) -> bool {
        if !target_secs.is_finite()
            || self.state.load(Ordering::Acquire) != DecoderState::Running as u8
            || self.stop_flag.load(Ordering::Acquire)
        {
            return false;
        }
        if self.cmd_tx.send(DecoderCommand::Seek(target_secs.max(0.0))).is_ok() {
            // Bump `seek_seq` strictly AFTER enqueueing `Seek` so any reader observing the bump sees the command.
            self.seek_seq.fetch_add(1, Ordering::Release);
            true
        } else {
            false
        }
    }

    pub fn is_eof(&self) -> bool {
        self.state.load(Ordering::Acquire) == DecoderState::Eof as u8
    }

    pub fn is_failed(&self) -> bool {
        self.state.load(Ordering::Acquire) == DecoderState::Failed as u8
    }

    pub fn is_stopped(&self) -> bool {
        self.state.load(Ordering::Acquire) == DecoderState::Stopped as u8
    }

    pub fn failed_reason(&self) -> Option<String> {
        if !self.is_failed() {
            return None;
        }
        self.error_msg.lock().ok().and_then(|g| g.clone())
    }

    pub fn join_quiet(mut self) -> Option<Result<DecodeReport, AudioError>> {
        self.signal_stop();
        self.join.take().and_then(|h| h.join().ok())
    }
}

impl Drop for DecoderHandle {
    fn drop(&mut self) {
        self.signal_stop();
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
    producer: Producer<f32>,
    on_seek_swap: SeekSwapCallback,
    on_auto_level: Option<Box<dyn FnOnce(AutoLevelStats) + Send + 'static>>,
) -> DecoderHandle {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let seek_seq = Arc::new(AtomicU64::new(0));
    let state = Arc::new(AtomicU8::new(DecoderState::Running as u8));
    let error_msg = Arc::new(Mutex::new(None));
    let played_frames_hint = Arc::new(AtomicU64::new(0));

    let stop_t = Arc::clone(&stop_flag);
    let seek_seq_t = Arc::clone(&seek_seq);
    let state_t = Arc::clone(&state);
    let err_t = Arc::clone(&error_msg);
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
                producer,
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
                    producer,
                    &cmd_rx,
                    &stop_t,
                    &seek_seq_t,
                    &mut cancel_rx,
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
                    producer,
                    &cmd_rx,
                    &stop_t,
                    &seek_seq_t,
                    &mut cancel_rx,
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
        let enough_audio = res.as_ref().is_ok_and(|r| {
            r.eof_reached || r.decoded_frames >= output_sample_rate as u64 * AUTO_LEVEL_MIN_SECS
        });
        if enough_audio
            && let Some(cb) = on_auto_level
            && let Some(stats) = meter.finalize(track_id, now_unix)
        {
            cb(stats);
        }
        match &res {
            Ok(report) if report.eof_reached && !stop_t.load(Ordering::Acquire) => {
                state_t.store(DecoderState::Eof as u8, Ordering::Release);
            }
            Ok(_) => {
                state_t.store(DecoderState::Stopped as u8, Ordering::Release);
            }
            Err(err) => {
                if stop_t.load(Ordering::Acquire) {
                    state_t.store(DecoderState::Stopped as u8, Ordering::Release);
                } else {
                    let redacted = crate::redact_error_string(&err.to_string());
                    if let Ok(mut g) = err_t.lock() {
                        *g = Some(redacted);
                    }
                    state_t.store(DecoderState::Failed as u8, Ordering::Release);
                }
            }
        }
        res
    });

    DecoderHandle {
        cmd_tx,
        stop_flag,
        seek_seq,
        state,
        error_msg,
        played_frames_hint,
        cancel_tx,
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
    mut producer: Producer<f32>,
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
    let mut stopped_or_abandoned = false;

    loop {
        if stop_flag.load(Ordering::Acquire) {
            stopped_or_abandoned = true;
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
                if stop_flag.load(Ordering::Acquire) {
                    stopped_or_abandoned = true;
                    break;
                }
                if let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        DecoderCommand::Stop => {
                            stop_flag.store(true, Ordering::Release);
                            stopped_or_abandoned = true;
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
                    match push_stereo_slice(&mut producer, &out[0], &out[1], stop_flag, cmd_rx) {
                        PushStatus::Pushed => {
                            resampled_frames += out[0].len() as u64;
                            frames_out.store(resampled_frames, Ordering::Relaxed);
                        }
                        PushStatus::Seek(secs) => {
                            seek_req = Some(secs);
                            break;
                        }
                        PushStatus::StoppedOrAbandoned => {
                            stopped_or_abandoned = true;
                            break;
                        }
                    }
                }
            } else {
                let remaining = total_frames - i;
                let gain = if remaining < eof_fade_frames {
                    remaining as f32 / eof_fade_frames as f32
                } else {
                    1.0
                };
                match push_single_frame(&mut producer, l * gain, r * gain, stop_flag, cmd_rx) {
                    PushStatus::Pushed => {
                        resampled_frames += 1;
                        frames_out.store(resampled_frames, Ordering::Relaxed);
                    }
                    PushStatus::Seek(secs) => {
                        seek_req = Some(secs);
                        break;
                    }
                    PushStatus::StoppedOrAbandoned => {
                        stopped_or_abandoned = true;
                        break;
                    }
                }
            }
        }

        if let Some(secs) = seek_req {
            if stop_flag.load(Ordering::Acquire) {
                stopped_or_abandoned = true;
                break;
            }
            let clamped = secs.max(0.0);
            let target_frame = (clamped * source_sample_rate as f64).round() as usize;
            start_frame = target_frame.min(total_frames);
            if let Some(rs) = resampler.as_mut() {
                rs.reset();
            }
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            producer = new_p;
            on_seek_swap(new_c);
            resampled_frames = (clamped * output_sample_rate as f64).round() as u64;
            continue;
        }

        if stopped_or_abandoned {
            break;
        }

        // Flush resampler EOF tail with anti-click fade.
        if let Some(rs) = resampler.as_mut()
            && !pending_l.is_empty()
            && !stop_flag.load(Ordering::Acquire)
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
                    match push_single_frame(&mut producer, out[0][k] * g, out[1][k] * g, stop_flag, cmd_rx)
                    {
                        PushStatus::Pushed => {
                            resampled_frames += 1;
                            frames_out.store(resampled_frames, Ordering::Relaxed);
                        }
                        PushStatus::Seek(secs) => {
                            seek_req = Some(secs);
                            break;
                        }
                        PushStatus::StoppedOrAbandoned => {
                            stopped_or_abandoned = true;
                            break;
                        }
                    }
                }
            }
        }
        if let Some(secs) = seek_req {
            if stop_flag.load(Ordering::Acquire) {
                stopped_or_abandoned = true;
                break;
            }
            let clamped = secs.max(0.0);
            let target_frame = (clamped * source_sample_rate as f64).round() as usize;
            start_frame = target_frame.min(total_frames);
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            producer = new_p;
            on_seek_swap(new_c);
            resampled_frames = (clamped * output_sample_rate as f64).round() as u64;
            continue;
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
        eof_reached: !stopped_or_abandoned && !stop_flag.load(Ordering::Acquire),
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
    mut producer: Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &Arc<AtomicBool>,
    seek_seq: &Arc<AtomicU64>,
    global_cancel: &mut watch::Receiver<bool>,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    let mut skip_in_secs = 0.0_f64;

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        // Snapshot `seek_seq` BEFORE draining `cmd_rx` so no seek can slip between snapshot and read.
        let iter_seek_seq = seek_seq.load(Ordering::Acquire);
        match drain_pending_cmd(cmd_rx, stop_flag) {
            PendingCmd::Stop => break,
            PendingCmd::Seek(target_secs) => {
                skip_in_secs = target_secs.max(0.0);
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                producer = new_p;
                on_seek_swap(new_c);
                continue;
            }
            PendingCmd::None => {}
        }
        let (iter_cancel_tx, mut iter_cancel_rx) = watch::channel(false);
        let mut resp = rt_handle.block_on(send_get_with_retry(
            http,
            url,
            "progressive stream",
            global_cancel,
            &mut iter_cancel_rx,
        ))?;

        let mut raw_prefix = Vec::with_capacity(PROGRESSIVE_SNIFF_BYTES * 2);
        let mut hit_eof = false;
        while raw_prefix.len() < PROGRESSIVE_SNIFF_BYTES {
            let chunk_res = rt_handle.block_on(async {
                tokio::select! {
                    res = tokio::time::timeout(PROGRESSIVE_CHUNK_TIMEOUT, resp.chunk()) => Some(res),
                    _ = wait_any_cancel(global_cancel, &mut iter_cancel_rx) => None,
                }
            });
            match chunk_res {
                None => {
                    return Ok(DecodeReport {
                        track_id,
                        decoded_frames: 0,
                        resampled_frames: frames_out.load(Ordering::Relaxed),
                        source_sample_rate: output_sample_rate,
                        output_sample_rate,
                        segments_fetched: 1,
                        auto_level: meter.finalize(track_id, 0),
                        eof_reached: false,
                    });
                }
                Some(Ok(Ok(Some(bytes)))) => {
                    raw_prefix.extend_from_slice(&bytes);
                }
                Some(Ok(Ok(None))) => {
                    hit_eof = true;
                    break;
                }
                Some(Ok(Err(e))) => {
                    return Err(AudioError::Network(crate::redact_reqwest_error(&e)));
                }
                Some(Err(_)) => {
                    return Err(AudioError::Network(
                        "progressive stream chunk timed out".to_string(),
                    ));
                }
            }
        }

        let need_ts_strip = is_mpeg_ts(&raw_prefix);
        let (kind, prefix, ts_rem) = if need_ts_strip {
            let aligned = (raw_prefix.len() / TS_PACKET_SIZE) * TS_PACKET_SIZE;
            let es = extract_audio_pes(&raw_prefix[..aligned]);
            let inner = sniff_container(&es);
            let out_kind = if inner == ContainerKind::Unknown {
                ContainerKind::Mp3
            } else {
                inner
            };
            (out_kind, es, raw_prefix[aligned..].to_vec())
        } else {
            (sniff_container(&raw_prefix), raw_prefix, Vec::new())
        };
        let hint = kind.symphonia_hint();

        let (tx, rx) = sync_channel::<Result<Vec<u8>, AudioError>>(16);
        let seg_stop = Arc::new(AtomicBool::new(false));
        let seg_stop_f = Arc::clone(&seg_stop);
        let global_stop_f = Arc::clone(stop_flag);
        let rt_f = rt_handle.clone();
        let mut g_cancel_f = global_cancel.clone();
        let mut l_cancel_f = iter_cancel_rx;

        let fetcher = if hit_eof {
            drop(tx);
            None
        } else {
            Some(std::thread::spawn(move || {
                let mut remainder = ts_rem;
                loop {
                    if seg_stop_f.load(Ordering::Acquire) || global_stop_f.load(Ordering::Acquire) {
                        break;
                    }
                    let chunk_res = rt_f.block_on(async {
                        tokio::select! {
                            res = tokio::time::timeout(PROGRESSIVE_CHUNK_TIMEOUT, resp.chunk()) => Some(res),
                            _ = wait_any_cancel(&mut g_cancel_f, &mut l_cancel_f) => None,
                        }
                    });
                    match chunk_res {
                        None => break,
                        Some(Ok(Ok(Some(bytes)))) => {
                            if bytes.is_empty() {
                                continue;
                            }
                            let payload = if need_ts_strip {
                                remainder.extend_from_slice(&bytes);
                                let aligned = (remainder.len() / TS_PACKET_SIZE) * TS_PACKET_SIZE;
                                if aligned == 0 {
                                    continue;
                                }
                                let es = extract_audio_pes(&remainder[..aligned]);
                                remainder.drain(..aligned);
                                es
                            } else {
                                bytes.to_vec()
                            };
                            if !payload.is_empty() && tx.send(Ok(payload)).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Ok(None))) => {
                            if need_ts_strip && !remainder.is_empty() {
                                let es = extract_audio_pes(&remainder);
                                if !es.is_empty() {
                                    let _ = tx.send(Ok(es));
                                }
                            }
                            break;
                        }
                        Some(Ok(Err(e))) => {
                            if !seg_stop_f.load(Ordering::Acquire)
                                && !global_stop_f.load(Ordering::Acquire)
                            {
                                let _ = tx.send(Err(AudioError::Network(
                                    crate::redact_reqwest_error(&e),
                                )));
                            }
                            break;
                        }
                        Some(Err(_)) => {
                            if !seg_stop_f.load(Ordering::Acquire)
                                && !global_stop_f.load(Ordering::Acquire)
                            {
                                let _ = tx.send(Err(AudioError::Network(
                                    "progressive stream chunk timed out".to_string(),
                                )));
                            }
                            break;
                        }
                    }
                }
            }))
        };

        let source = ChannelMediaSource::from_prefix_and_receiver_with_seek_seq(
            prefix,
            rx,
            Arc::clone(stop_flag),
            Arc::clone(seek_seq),
            iter_seek_seq,
        );
        let outcome = decode_media_inner(
            track_id,
            Box::new(source),
            hint,
            output_sample_rate,
            &mut producer,
            cmd_rx,
            stop_flag,
            seek_seq,
            iter_seek_seq,
            frames_out,
            meter,
            skip_in_secs,
        );

        seg_stop.store(true, Ordering::Release);
        let _ = iter_cancel_tx.send(true);
        if let Some(f) = fetcher {
            let _ = f.join();
        }

        match outcome {
            Ok(InnerOutcome::Seek(target_secs)) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                skip_in_secs = target_secs.max(0.0);
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                producer = new_p;
                on_seek_swap(new_c);
                continue;
            }
            Ok(InnerOutcome::Done(mut report)) => {
                report.segments_fetched = 1;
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
        segments_fetched: 1,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_hls(
    rt_handle: &tokio::runtime::Handle,
    http: &Client,
    track_id: u64,
    manifest_url: &str,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    mut producer: Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &Arc<AtomicBool>,
    seek_seq: &Arc<AtomicU64>,
    global_cancel: &mut watch::Receiver<bool>,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    let plan: HlsPlan =
        rt_handle.block_on(fetch_and_parse_hls_cancellable(http, manifest_url, global_cancel))?;
    if plan.segments.is_empty() {
        return Err(AudioError::Hls("media playlist has 0 segments".to_string()));
    }
    let mut key_cache = HashMap::new();
    let mut init_cache: HashMap<Arc<str>, Vec<u8>> = HashMap::new();
    let mut start_seg = 0usize;
    let mut skip_in_seg_secs = 0.0_f64;
    let mut total_segments_fetched = 0usize;

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        // Snapshot `seek_seq` BEFORE draining `cmd_rx` so no seek can slip between snapshot and read.
        let iter_seek_seq = seek_seq.load(Ordering::Acquire);
        match drain_pending_cmd(cmd_rx, stop_flag) {
            PendingCmd::Stop => break,
            PendingCmd::Seek(target_secs) => {
                let (next_seg, offset_secs) = plan.seek_target(target_secs);
                start_seg = next_seg;
                skip_in_seg_secs = offset_secs;
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                producer = new_p;
                on_seek_swap(new_c);
                continue;
            }
            PendingCmd::None => {}
        }
        let (iter_cancel_tx, mut iter_cancel_rx) = watch::channel(false);
        let first_seg = &plan.segments[start_seg];
        let first_init_url = first_seg.init_map_url.clone();
        let init_bytes = if let Some(ref map_url) = first_init_url {
            if let Some(cached) = init_cache.get(map_url) {
                cached.clone()
            } else {
                let fetched = rt_handle.block_on(fetch_bytes_with_retry(
                    http,
                    map_url,
                    "init segment",
                    MAX_HLS_INIT_BYTES,
                    global_cancel,
                    &mut iter_cancel_rx,
                ))?;
                if init_cache.len() >= MAX_HLS_INIT_CACHE_ENTRIES {
                    init_cache.clear();
                }
                init_cache.insert(Arc::clone(map_url), fetched.clone());
                fetched
            }
        } else {
            Vec::new()
        };

        let first_plain = rt_handle.block_on(fetch_segment_bytes_cancellable(
            http,
            first_seg,
            &mut key_cache,
            global_cancel,
            &mut iter_cancel_rx,
        ))?;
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

        let (tx, rx) = sync_channel::<Result<Vec<u8>, AudioError>>(4);
        let seg_stop = Arc::new(AtomicBool::new(false));
        let seg_stop_f = Arc::clone(&seg_stop);
        let global_stop_f = Arc::clone(stop_flag);
        let http_f = http.clone();
        let rt_f = rt_handle.clone();
        let mut g_cancel_f = global_cancel.clone();
        let mut l_cancel_f = iter_cancel_rx;
        let rest = plan.segments[start_seg + 1..].to_vec();
        let mut key_cache_f = key_cache.clone();
        let mut init_cache_f = init_cache.clone();
        let mut prev_init_url = first_init_url;

        let fetcher = std::thread::spawn(move || -> usize {
            let mut count = 0usize;
            for seg in &rest {
                if seg_stop_f.load(Ordering::Acquire) || global_stop_f.load(Ordering::Acquire) {
                    break;
                }
                if seg.init_map_url != prev_init_url {
                    if let Some(ref map_url) = seg.init_map_url {
                        let map_res = if let Some(cached) = init_cache_f.get(map_url) {
                            Ok(cached.clone())
                        } else {
                            rt_f.block_on(fetch_bytes_with_retry(
                                &http_f,
                                map_url,
                                "init segment",
                                MAX_HLS_INIT_BYTES,
                                &mut g_cancel_f,
                                &mut l_cancel_f,
                            ))
                            .map(|b| {
                                if init_cache_f.len() >= MAX_HLS_INIT_CACHE_ENTRIES {
                                    init_cache_f.clear();
                                }
                                init_cache_f.insert(Arc::clone(map_url), b.clone());
                                b
                            })
                        };
                        match map_res {
                            Ok(bytes) => {
                                if tx.send(Ok(bytes)).is_err() {
                                    break;
                                }
                            }
                            Err(err) => {
                                if !seg_stop_f.load(Ordering::Acquire)
                                    && !global_stop_f.load(Ordering::Acquire)
                                {
                                    let _ = tx.send(Err(err));
                                }
                                break;
                            }
                        }
                    }
                    prev_init_url = seg.init_map_url.clone();
                }
                match rt_f.block_on(fetch_segment_bytes_cancellable(
                    &http_f,
                    seg,
                    &mut key_cache_f,
                    &mut g_cancel_f,
                    &mut l_cancel_f,
                )) {
                    Ok(raw) => {
                        let payload = if need_ts_strip {
                            crate::mpeg_ts::extract_audio_pes(&raw)
                        } else {
                            raw
                        };
                        count += 1;
                        if tx.send(Ok(payload)).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        if !seg_stop_f.load(Ordering::Acquire)
                            && !global_stop_f.load(Ordering::Acquire)
                        {
                            let _ = tx.send(Err(err));
                        }
                        break;
                    }
                }
            }
            count
        });

        let source = ChannelMediaSource::from_prefix_and_receiver_with_seek_seq(
            prefix,
            rx,
            Arc::clone(stop_flag),
            Arc::clone(seek_seq),
            iter_seek_seq,
        );
        let outcome = decode_media_inner(
            track_id,
            Box::new(source),
            hint,
            output_sample_rate,
            &mut producer,
            cmd_rx,
            stop_flag,
            seek_seq,
            iter_seek_seq,
            frames_out,
            meter,
            skip_in_seg_secs,
        );

        seg_stop.store(true, Ordering::Release);
        let _ = iter_cancel_tx.send(true);
        total_segments_fetched += fetcher.join().unwrap_or(0);

        match outcome {
            Ok(InnerOutcome::Seek(target_secs)) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let (next_seg, offset_secs) = plan.seek_target(target_secs);
                start_seg = next_seg;
                skip_in_seg_secs = offset_secs;
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                producer = new_p;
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

#[derive(Debug)]
enum InnerOutcome {
    Seek(f64),
    Done(DecodeReport),
}

enum PendingCmd {
    None,
    Stop,
    Seek(f64),
}

fn drain_pending_cmd(cmd_rx: &Receiver<DecoderCommand>, stop_flag: &AtomicBool) -> PendingCmd {
    let mut latest_seek = None;
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            DecoderCommand::Stop => {
                stop_flag.store(true, Ordering::Release);
                return PendingCmd::Stop;
            }
            DecoderCommand::Seek(secs) if secs.is_finite() => {
                latest_seek = Some(secs.max(0.0));
            }
            DecoderCommand::Seek(_) => {}
        }
    }
    match latest_seek {
        Some(secs) => PendingCmd::Seek(secs),
        None => PendingCmd::None,
    }
}

fn stopped_report(
    track_id: u64,
    frames_out: &AtomicU64,
    source_sample_rate: u32,
    output_sample_rate: u32,
    meter: &RunningLevelMeter,
) -> DecodeReport {
    DecodeReport {
        track_id,
        decoded_frames: 0,
        resampled_frames: frames_out.load(Ordering::Relaxed),
        source_sample_rate,
        output_sample_rate,
        segments_fetched: 0,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: false,
    }
}

fn check_stop_or_seek(
    track_id: u64,
    output_sample_rate: u32,
    stop_flag: &AtomicBool,
    seek_seq: &AtomicU64,
    iter_seek_seq: u64,
    cmd_rx: &Receiver<DecoderCommand>,
    frames_out: &AtomicU64,
    meter: &RunningLevelMeter,
) -> Option<InnerOutcome> {
    if stop_flag.load(Ordering::Acquire) {
        return Some(InnerOutcome::Done(stopped_report(
            track_id,
            frames_out,
            output_sample_rate,
            output_sample_rate,
            meter,
        )));
    }
    match drain_pending_cmd(cmd_rx, stop_flag) {
        PendingCmd::Stop => Some(InnerOutcome::Done(stopped_report(
            track_id,
            frames_out,
            output_sample_rate,
            output_sample_rate,
            meter,
        ))),
        PendingCmd::Seek(secs) => Some(InnerOutcome::Seek(secs)),
        PendingCmd::None if seek_seq.load(Ordering::Acquire) != iter_seek_seq => {
            for _ in 0..8 {
                if stop_flag.load(Ordering::Acquire) {
                    return Some(InnerOutcome::Done(stopped_report(
                        track_id,
                        frames_out,
                        output_sample_rate,
                        output_sample_rate,
                        meter,
                    )));
                }
                match drain_pending_cmd(cmd_rx, stop_flag) {
                    PendingCmd::Stop => {
                        return Some(InnerOutcome::Done(stopped_report(
                            track_id,
                            frames_out,
                            output_sample_rate,
                            output_sample_rate,
                            meter,
                        )));
                    }
                    PendingCmd::Seek(secs) => return Some(InnerOutcome::Seek(secs)),
                    PendingCmd::None => std::thread::yield_now(),
                }
            }
            None
        }
        PendingCmd::None => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_media_inner(
    track_id: u64,
    source: Box<dyn MediaSource>,
    hint_ext: &'static str,
    output_sample_rate: u32,
    producer: &mut Producer<f32>,
    cmd_rx: &Receiver<DecoderCommand>,
    stop_flag: &AtomicBool,
    seek_seq: &AtomicU64,
    iter_seek_seq: u64,
    frames_out: &AtomicU64,
    meter: &mut RunningLevelMeter,
    initial_skip_secs: f64,
) -> Result<InnerOutcome, AudioError> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    hint.with_extension(hint_ext);
    let probed = match symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) {
        Ok(p) => p,
        Err(e) => {
            if let Some(outcome) = check_stop_or_seek(
                track_id,
                output_sample_rate,
                stop_flag,
                seek_seq,
                iter_seek_seq,
                cmd_rx,
                frames_out,
                meter,
            ) {
                return Ok(outcome);
            }
            return Err(AudioError::Decode(format!(
                "probe failed: {}",
                crate::redact_error_string(&e.to_string())
            )));
        }
    };

    if let Some(outcome) = check_stop_or_seek(
        track_id,
        output_sample_rate,
        stop_flag,
        seek_seq,
        iter_seek_seq,
        cmd_rx,
        frames_out,
        meter,
    ) {
        return Ok(outcome);
    }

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
    let mut consecutive_demux_errors = 0u32;
    let mut consecutive_resets = 0u32;
    let mut stopped_or_abandoned = false;
    let mut skip_frames = if initial_skip_secs.is_finite() {
        (initial_skip_secs.max(0.0) * source_sr as f64).round() as u64
    } else {
        0
    };

    loop {
        if let Some(outcome) = check_stop_or_seek(
            track_id,
            output_sample_rate,
            stop_flag,
            seek_seq,
            iter_seek_seq,
            cmd_rx,
            frames_out,
            meter,
        ) {
            return Ok(outcome);
        }
        let packet = match format.next_packet() {
            Ok(p) => {
                consecutive_demux_errors = 0;
                consecutive_resets = 0;
                p
            }
            Err(SymphoniaError::IoError(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                break;
            }
            Err(SymphoniaError::IoError(err)) => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                return Err(AudioError::Decode(crate::redact_error_string(
                    &err.to_string(),
                )));
            }
            Err(SymphoniaError::ResetRequired) => {
                consecutive_resets += 1;
                if consecutive_resets > MAX_CONSECUTIVE_RESETS {
                    return Err(AudioError::Decode(format!(
                        "demux exceeded {MAX_CONSECUTIVE_RESETS} consecutive resets"
                    )));
                }
                decoder.reset();
                continue;
            }
            Err(SymphoniaError::DecodeError(msg)) => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                consecutive_demux_errors += 1;
                if consecutive_demux_errors > MAX_CONSECUTIVE_DEMUX_ERRORS {
                    return Err(AudioError::Decode(format!(
                        "demux failed after {consecutive_demux_errors} consecutive errors: {msg}"
                    )));
                }
                continue;
            }
            Err(err) => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                return Err(AudioError::Decode(crate::redact_error_string(
                    &err.to_string(),
                )));
            }
        };
        if packet.track_id() != track_id_sym {
            continue;
        }
        let audio_buf = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                consecutive_resets += 1;
                if consecutive_resets > MAX_CONSECUTIVE_RESETS {
                    return Err(AudioError::Decode(format!(
                        "decoder exceeded {MAX_CONSECUTIVE_RESETS} consecutive resets"
                    )));
                }
                decoder.reset();
                continue;
            }
            Err(SymphoniaError::IoError(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                break;
            }
            Err(SymphoniaError::IoError(err)) => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                return Err(AudioError::Decode(crate::redact_error_string(
                    &err.to_string(),
                )));
            }
            Err(err) => {
                if let Some(outcome) = check_stop_or_seek(
                    track_id,
                    output_sample_rate,
                    stop_flag,
                    seek_seq,
                    iter_seek_seq,
                    cmd_rx,
                    frames_out,
                    meter,
                ) {
                    return Ok(outcome);
                }
                return Err(AudioError::Decode(crate::redact_error_string(
                    &err.to_string(),
                )));
            }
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

        match process_decoded_chunk(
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
        )? {
            PushStatus::Pushed => {}
            PushStatus::Seek(secs) => return Ok(InnerOutcome::Seek(secs)),
            PushStatus::StoppedOrAbandoned => {
                stopped_or_abandoned = true;
                break;
            }
        }
    }

    if !stopped_or_abandoned && !stop_flag.load(Ordering::Acquire) {
        match flush_resampler_with_eof_fade(
            resampler.as_mut(),
            &mut pending_l,
            &mut pending_r,
            source_sr,
            output_sample_rate,
            producer,
            stop_flag,
            cmd_rx,
            &mut resampled_frames,
            frames_out,
        ) {
            PushStatus::Pushed => {}
            PushStatus::Seek(secs) => return Ok(InnerOutcome::Seek(secs)),
            PushStatus::StoppedOrAbandoned => stopped_or_abandoned = true,
        }
    }

    Ok(InnerOutcome::Done(DecodeReport {
        track_id,
        decoded_frames,
        resampled_frames,
        source_sample_rate: source_sr,
        output_sample_rate,
        segments_fetched: 0,
        auto_level: meter.finalize(track_id, 0),
        eof_reached: !stopped_or_abandoned && !stop_flag.load(Ordering::Acquire),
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
) -> Result<PushStatus, AudioError> {
    if ch == 0 {
        return Ok(PushStatus::Pushed);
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
                match push_stereo_slice(producer, &out[0], &out[1], stop_flag, cmd_rx) {
                    PushStatus::Pushed => {
                        *resampled_frames += out[0].len() as u64;
                        frames_out.store(*resampled_frames, Ordering::Relaxed);
                    }
                    other => return Ok(other),
                }
            }
        } else {
            match push_single_frame(producer, l, r, stop_flag, cmd_rx) {
                PushStatus::Pushed => {
                    *resampled_frames += 1;
                    frames_out.store(*resampled_frames, Ordering::Relaxed);
                }
                other => return Ok(other),
            }
        }
    }
    Ok(PushStatus::Pushed)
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
    cmd_rx: &Receiver<DecoderCommand>,
    resampled_frames: &mut u64,
    frames_out: &AtomicU64,
) -> PushStatus {
    let Some(rs) = resampler else {
        return PushStatus::Pushed;
    };
    if pending_l.is_empty() || stop_flag.load(Ordering::Acquire) {
        return PushStatus::Pushed;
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
            match push_single_frame(producer, out[0][k] * g, out[1][k] * g, stop_flag, cmd_rx) {
                PushStatus::Pushed => {
                    *resampled_frames += 1;
                    frames_out.store(*resampled_frames, Ordering::Relaxed);
                }
                other => return other,
            }
        }
    }
    PushStatus::Pushed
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
) -> PushStatus {
    if let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            DecoderCommand::Stop => {
                stop_flag.store(true, Ordering::Release);
                return PushStatus::StoppedOrAbandoned;
            }
            DecoderCommand::Seek(secs) if secs.is_finite() => {
                return PushStatus::Seek(secs);
            }
            DecoderCommand::Seek(_) => {}
        }
    }
    for (&l, &r) in left.iter().zip(right.iter()) {
        let st = push_single_frame(producer, l, r, stop_flag, cmd_rx);
        if st != PushStatus::Pushed {
            return st;
        }
    }
    PushStatus::Pushed
}

fn push_single_frame(
    producer: &mut Producer<f32>,
    l: f32,
    r: f32,
    stop_flag: &AtomicBool,
    cmd_rx: &Receiver<DecoderCommand>,
) -> PushStatus {
    while producer.slots() < 2 {
        if stop_flag.load(Ordering::Acquire) || producer.is_abandoned() {
            return PushStatus::StoppedOrAbandoned;
        }
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DecoderCommand::Stop => {
                    stop_flag.store(true, Ordering::Release);
                    return PushStatus::StoppedOrAbandoned;
                }
                DecoderCommand::Seek(secs) if secs.is_finite() => {
                    return PushStatus::Seek(secs);
                }
                DecoderCommand::Seek(_) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    if stop_flag.load(Ordering::Acquire) || producer.is_abandoned() {
        return PushStatus::StoppedOrAbandoned;
    }
    match producer.write_chunk(2) {
        Ok(mut chunk) => {
            let (s1, s2) = chunk.as_mut_slices();
            if s1.len() >= 2 {
                s1[0] = l;
                s1[1] = r;
            } else {
                s1[0] = l;
                s2[0] = r;
            }
            chunk.commit_all();
            PushStatus::Pushed
        }
        Err(_) => PushStatus::StoppedOrAbandoned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_wav_bytes(sample_rate: u32, frames: usize) -> Vec<u8> {
        let channels: u16 = 2;
        let bits_per_sample: u16 = 16;
        let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
        let block_align = channels * (bits_per_sample / 8);
        let data_len = (frames * block_align as usize) as u32;
        let mut buf = Vec::with_capacity(44 + data_len as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_len).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let s = ((std::f32::consts::TAU * 440.0 * i as f32 / sample_rate as f32).sin()
                * 12000.0) as i16;
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&s.to_le_bytes());
        }
        buf
    }

    #[test]
    fn blocked_consumer_wakes_on_seek_and_abandoned_consumer_exits_fast() {
        // 1. Blocked consumer + Seek wakes in < 100 ms.
        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(4);
        let stop = AtomicBool::new(false);
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        assert_eq!(
            push_single_frame(&mut prod, 0.1, 0.2, &stop, &cmd_rx),
            PushStatus::Pushed
        );
        assert_eq!(
            push_single_frame(&mut prod, 0.3, 0.4, &stop, &cmd_rx),
            PushStatus::Pushed
        );
        let start = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            push_single_frame(&mut prod, 0.5, 0.6, &stop, &cmd_rx)
        });
        std::thread::sleep(Duration::from_millis(10));
        cmd_tx.send(DecoderCommand::Seek(12.5)).unwrap();
        let status = handle.join().unwrap();
        assert_eq!(status, PushStatus::Seek(12.5));
        assert!(start.elapsed() < Duration::from_millis(100));
        // Ringbuffer remains intact with complete stereo pairs.
        assert_eq!(cons.slots(), 4);
        let _ = cons.pop();

        // 2. Abandoned consumer exits immediately (< 100 ms).
        let (mut prod2, cons2) = rtrb::RingBuffer::<f32>::new(2);
        let stop2 = AtomicBool::new(false);
        let (_cmd_tx2, cmd_rx2) = std::sync::mpsc::channel();
        assert_eq!(
            push_single_frame(&mut prod2, 0.1, 0.2, &stop2, &cmd_rx2),
            PushStatus::Pushed
        );
        let start2 = std::time::Instant::now();
        let handle2 = std::thread::spawn(move || {
            push_single_frame(&mut prod2, 0.3, 0.4, &stop2, &cmd_rx2)
        });
        std::thread::sleep(Duration::from_millis(10));
        drop(cons2);
        let status2 = handle2.join().unwrap();
        assert_eq!(status2, PushStatus::StoppedOrAbandoned);
        assert!(start2.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn hls_retries_transient_503_and_marks_permanent_errors_failed_not_eof() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();

        let wav = make_wav_bytes(48_000, 4800);
        let mid = wav.len() / 2;
        let seg1 = wav[..mid].to_vec();
        let seg2 = wav[mid..].to_vec();

        // Scenario A: seg2 returns 503 once then 200 -> clean decode & Eof.
        let (addr_ok, _srv_ok) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let seg2_hits = Arc::new(AtomicUsize::new(0));
            let s1 = seg1.clone();
            let s2 = seg2.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    let seg2_hits = Arc::clone(&seg2_hits);
                    let s1 = s1.clone();
                    let s2 = s2.clone();
                    tokio::spawn(async move {
                        let mut req_buf = [0u8; 1024];
                        let n = sock.read(&mut req_buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&req_buf[..n]);
                        let (status, ctype, body): (&str, &str, Vec<u8>) =
                            if req.contains("GET /ok.m3u8") {
                                let m = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:0.05,\n/seg1.wav\n#EXTINF:0.05,\n/seg2.wav\n#EXT-X-ENDLIST\n";
                                ("200 OK", "application/vnd.apple.mpegurl", m.as_bytes().to_vec())
                            } else if req.contains("GET /seg1.wav") {
                                ("200 OK", "audio/wav", s1)
                            } else if req.contains("GET /seg2.wav") {
                                let hit = seg2_hits.fetch_add(1, Ordering::Relaxed);
                                if hit == 0 {
                                    ("503 Service Unavailable", "text/plain", b"busy".to_vec())
                                } else {
                                    ("200 OK", "audio/wav", s2)
                                }
                            } else {
                                ("404 Not Found", "text/plain", b"nope".to_vec())
                            };
                        let hdr = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&body).await;
                    });
                }
            });
            (addr, task)
        });

        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(48_000 * 2);
        let h_ok = spawn_decoder_worker(
            rt.handle().clone(),
            http.clone(),
            1,
            AudioSource::Resolved(ResolvedStream {
                url: format!("http://{addr_ok}/ok.m3u8?client_id=SECRET"),
                encryption: StreamEncryption::HlsPlain,
                protocol: "hls".to_string(),
                mime_type: "audio/wav".to_string(),
                preset: String::new(),
                expires_at_ms: None,
                priority: 0,
            }),
            48_000,
            48_000 * 2,
            prod,
            Box::new(|_| {}),
            None,
        );
        // Drain buffer so decoder finishes cleanly.
        let mut drained = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !h_ok.is_eof() && !h_ok.is_failed() && std::time::Instant::now() < deadline {
            while cons.pop().is_ok() {
                drained += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(h_ok.is_eof(), "expected EOF after transient 503 retry; failed={:?}", h_ok.failed_reason());
        assert!(!h_ok.is_failed());
        assert!(drained > 0 || !cons.is_empty());

        // Scenario B: seg2 permanently returns 403 -> Failed (NOT Eof), no secret query leak.
        let (addr_403, _srv_403) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let s1 = seg1.clone();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    let s1 = s1.clone();
                    tokio::spawn(async move {
                        let mut req_buf = [0u8; 1024];
                        let n = sock.read(&mut req_buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&req_buf[..n]);
                        let (status, ctype, body): (&str, &str, Vec<u8>) =
                            if req.contains("GET /fail403.m3u8") {
                                let m = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:0.05,\n/seg1.wav\n#EXTINF:0.05,\n/seg2.wav?sig=TOPSECRET\n#EXT-X-ENDLIST\n";
                                ("200 OK", "application/vnd.apple.mpegurl", m.as_bytes().to_vec())
                            } else if req.contains("GET /seg1.wav") {
                                ("200 OK", "audio/wav", s1)
                            } else if req.contains("GET /seg2.wav") {
                                ("403 Forbidden", "text/plain", b"denied".to_vec())
                            } else {
                                ("500 Internal Server Error", "text/plain", b"err".to_vec())
                            };
                        let hdr = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&body).await;
                    });
                }
            });
            (addr, task)
        });

        let (prod_f, mut cons_f) = rtrb::RingBuffer::<f32>::new(48_000 * 2);
        let h_fail = spawn_decoder_worker(
            rt.handle().clone(),
            http.clone(),
            2,
            AudioSource::Resolved(ResolvedStream {
                url: format!("http://{addr_403}/fail403.m3u8?token=TOPSECRET"),
                encryption: StreamEncryption::HlsPlain,
                protocol: "hls".to_string(),
                mime_type: "audio/wav".to_string(),
                preset: String::new(),
                expires_at_ms: None,
                priority: 0,
            }),
            48_000,
            48_000 * 2,
            prod_f,
            Box::new(|_| {}),
            None,
        );
        let deadline_f = std::time::Instant::now() + Duration::from_secs(5);
        while !h_fail.is_eof() && !h_fail.is_failed() && std::time::Instant::now() < deadline_f {
            while cons_f.pop().is_ok() {}
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(h_fail.is_failed(), "expected Failed on permanent 403, got eof={}", h_fail.is_eof());
        assert!(!h_fail.is_eof());
        let reason = h_fail.failed_reason().unwrap_or_default();
        assert!(!reason.contains("TOPSECRET"), "leaked secret in failed_reason: {reason}");

        // Scenario C: permanent 500 on manifest -> Failed after retries (not Eof).
        let (prod_500, _cons_500) = rtrb::RingBuffer::<f32>::new(48_000);
        let h_500 = spawn_decoder_worker(
            rt.handle().clone(),
            http,
            3,
            AudioSource::Resolved(ResolvedStream {
                url: format!("http://{addr_403}/manifest500.m3u8?token=SECRET500"),
                encryption: StreamEncryption::HlsPlain,
                protocol: "hls".to_string(),
                mime_type: String::new(),
                preset: String::new(),
                expires_at_ms: None,
                priority: 0,
            }),
            48_000,
            48_000,
            prod_500,
            Box::new(|_| {}),
            None,
        );
        let deadline_500 = std::time::Instant::now() + Duration::from_secs(10);
        while !h_500.is_eof() && !h_500.is_failed() && std::time::Instant::now() < deadline_500 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(h_500.is_failed(), "expected Failed on permanent 500");
        assert!(!h_500.is_eof());
        assert!(!h_500.failed_reason().unwrap_or_default().contains("SECRET500"));
    }

    #[test]
    fn demuxer_resyncs_after_corrupt_mp3_frame_and_fails_on_non_eof_io_error() {
        // Build a minimal valid MPEG-1 Layer III (128 kbps, 44.1 kHz, stereo, 417 bytes/frame)
        // prefixed with garbage bytes to trigger demux resync / DecodeError tolerance.
        let mut mp3_frame = vec![0u8; 417];
        mp3_frame[0] = 0xFF;
        mp3_frame[1] = 0xFB;
        mp3_frame[2] = 0x90;
        mp3_frame[3] = 0x00;
        let mut stream = Vec::new();
        stream.extend_from_slice(&mp3_frame);
        stream.extend_from_slice(b"CORRUPT_HEADER_BYTES");
        for _ in 0..4 {
            stream.extend_from_slice(&mp3_frame);
        }

        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(48_000 * 2);
        let (_cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let stop = AtomicBool::new(false);
        let seek_seq = AtomicU64::new(0);
        let frames_out = AtomicU64::new(0);
        let mut meter = RunningLevelMeter::default();
        let reader_thread = std::thread::spawn(move || {
            let mut count = 0usize;
            for _ in 0..200 {
                while cons.pop().is_ok() {
                    count += 1;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            count
        });

        let res = decode_media_inner(
            99,
            Box::new(Cursor::new(stream)),
            "mp3",
            44_100,
            &mut prod,
            &cmd_rx,
            &stop,
            &seek_seq,
            0,
            &frames_out,
            &mut meter,
            0.0,
        );
        let _ = reader_thread.join();
        assert!(res.is_ok(), "expected resync success, got {res:?}");
        if let Ok(InnerOutcome::Done(report)) = res {
            assert!(report.eof_reached);
            assert!(report.decoded_frames > 0);
        } else {
            panic!("expected Done outcome");
        }

        // Non-UnexpectedEof IO error after valid bytes must return Err, not clean EOF.
        struct FailingSource {
            data: Vec<u8>,
            pos: usize,
        }
        impl Read for FailingSource {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos < self.data.len() {
                    let n = (self.data.len() - self.pos).min(buf.len());
                    buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                    self.pos += n;
                    Ok(n)
                } else {
                    Err(std::io::Error::other("simulated network reset"))
                }
            }
        }
        impl std::io::Seek for FailingSource {
            fn seek(&mut self, _: std::io::SeekFrom) -> std::io::Result<u64> {
                Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no seek"))
            }
        }
        impl MediaSource for FailingSource {
            fn is_seekable(&self) -> bool {
                false
            }
            fn byte_len(&self) -> Option<u64> {
                None
            }
        }

        let mut short_mp3 = Vec::new();
        for _ in 0..3 {
            short_mp3.extend_from_slice(&mp3_frame);
        }
        let (mut prod2, _cons2) = rtrb::RingBuffer::<f32>::new(48_000 * 2);
        let (_cmd_tx2, cmd_rx2) = std::sync::mpsc::channel();
        let stop2 = AtomicBool::new(false);
        let seek_seq2 = AtomicU64::new(0);
        let frames_out2 = AtomicU64::new(0);
        let mut meter2 = RunningLevelMeter::default();
        let err_res = decode_media_inner(
            100,
            Box::new(FailingSource {
                data: short_mp3,
                pos: 0,
            }),
            "mp3",
            44_100,
            &mut prod2,
            &cmd_rx2,
            &stop2,
            &seek_seq2,
            0,
            &frames_out2,
            &mut meter2,
            0.0,
        );
        assert!(err_res.is_err(), "expected Err on non-EOF IoError");
    }

    #[test]
    fn seek_and_stop_during_header_probe_exit_cleanly_without_spin_or_failure() {
        // 1. Seek while `get_probe().format()` is blocked inside `read_buf_exact` waiting for header bytes.
        let (_tx, rx) = sync_channel::<Result<Vec<u8>, AudioError>>(1);
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let seek_seq = Arc::new(AtomicU64::new(0));
        let source = ChannelMediaSource::from_prefix_and_receiver_with_seek_seq(
            Vec::new(),
            rx,
            Arc::clone(&stop),
            Arc::clone(&seek_seq),
            0,
        );
        let seek_seq_t = Arc::clone(&seek_seq);
        let start = std::time::Instant::now();
        let join = std::thread::spawn(move || {
            let (mut prod, _cons) = rtrb::RingBuffer::<f32>::new(1024);
            let frames_out = AtomicU64::new(0);
            let mut meter = RunningLevelMeter::default();
            decode_media_inner(
                7,
                Box::new(source),
                "mp3",
                48_000,
                &mut prod,
                &cmd_rx,
                &stop,
                &seek_seq_t,
                0,
                &frames_out,
                &mut meter,
                0.0,
            )
        });
        std::thread::sleep(Duration::from_millis(20));
        cmd_tx.send(DecoderCommand::Seek(5.0)).unwrap();
        seek_seq.fetch_add(1, Ordering::Release);
        let outcome = join.join().unwrap().expect("seek abort must not fail");
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "seek abort took too long: {:?}",
            start.elapsed()
        );
        match outcome {
            InnerOutcome::Seek(secs) => assert!((secs - 5.0).abs() < 1e-6),
            other => panic!("expected Seek(5.0), got {other:?}"),
        }

        // 2. Stop while `get_probe().format()` is blocked returns Done { eof_reached: false }, not Failed or Eof.
        let (_tx2, rx2) = sync_channel::<Result<Vec<u8>, AudioError>>(1);
        let (cmd_tx2, cmd_rx2) = std::sync::mpsc::channel();
        let stop2 = Arc::new(AtomicBool::new(false));
        let seek_seq2 = Arc::new(AtomicU64::new(0));
        let source2 = ChannelMediaSource::from_prefix_and_receiver_with_seek_seq(
            Vec::new(),
            rx2,
            Arc::clone(&stop2),
            Arc::clone(&seek_seq2),
            0,
        );
        let stop2_t = Arc::clone(&stop2);
        let start2 = std::time::Instant::now();
        let join2 = std::thread::spawn(move || {
            let (mut prod, _cons) = rtrb::RingBuffer::<f32>::new(1024);
            let frames_out = AtomicU64::new(0);
            let mut meter = RunningLevelMeter::default();
            decode_media_inner(
                8,
                Box::new(source2),
                "mp3",
                48_000,
                &mut prod,
                &cmd_rx2,
                &stop2_t,
                &seek_seq2,
                0,
                &frames_out,
                &mut meter,
                0.0,
            )
        });
        std::thread::sleep(Duration::from_millis(20));
        stop2.store(true, Ordering::Release);
        let _ = cmd_tx2.send(DecoderCommand::Stop);
        let outcome2 = join2.join().unwrap().expect("stop abort must not fail");
        assert!(start2.elapsed() < Duration::from_millis(250));
        match outcome2 {
            InnerOutcome::Done(report) => assert!(!report.eof_reached),
            other => panic!("expected Done(eof=false), got {other:?}"),
        }
    }
}

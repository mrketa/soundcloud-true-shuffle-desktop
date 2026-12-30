use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
use crate::dsp::{RunningLevelMeter, compute_provisional_auto_level_gain};
use crate::hls::{
    ChannelMediaSource, ContainerKind, HlsPlan, MAX_HLS_INIT_BYTES,
    fetch_and_parse_hls_cancellable, fetch_bytes_with_retry, fetch_segment_bytes_cancellable,
    send_get_with_retry, sniff_container, sniff_container_from_extracted, wait_any_cancel,
};
use crate::mpeg_ts::{MpegTsAudioExtractor, is_mpeg_ts};

const STEREO_CHANNELS: usize = 2;
const RESAMPLER_CHUNK_FRAMES: usize = 1024;
/// Container-EOF anti-click fade-out window (~45 ms).
const EOF_FADE_MS: u64 = 45;
const MAX_CONSECUTIVE_DEMUX_ERRORS: u32 = 8;
const MAX_CONSECUTIVE_DECODE_ERRORS: u32 = 8;
const MAX_CONSECUTIVE_RESETS: u32 = 4;
const MAX_HLS_INIT_CACHE_ENTRIES: usize = 8;
const AUTO_LEVEL_COMPLETE_MIN_BLOCKS: u64 = 20;
const AUTO_LEVEL_PARTIAL_MIN_BLOCKS: u64 = 450;
const AUTO_LEVEL_MIN_VALID_LUFS: f32 = -45.0;
const AUTO_LEVEL_MAX_VALID_LUFS: f32 = 3.0;
const LIVE_STAGING_TRIGGER_BLOCKS: u64 = 8;
const LIVE_UPDATE_INTERVAL_BLOCKS: u64 = 10;
const LIVE_DOWNSLOPE_RATIO: f32 = 0.92;
const LIVE_INITIAL_RAMP_MS: u32 = 350;
const LIVE_REFINE_RAMP_MS: u32 = 1500;
const PROGRESSIVE_CHUNK_TIMEOUT: Duration = Duration::from_secs(20);
const PROGRESSIVE_SNIFF_BYTES: usize = crate::mpeg_ts::TS_PACKET_SIZE * 3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoLevelReport {
    pub stats: AutoLevelStats,
    pub is_complete: bool,
}

pub struct LiveAutoLevelConfig {
    pub enabled: Arc<AtomicBool>,
    pub target_lufs_bits: Arc<AtomicU32>,
    pub is_uncached: bool,
    pub prebuffer_secs: f32,
    pub prebuffer_timeout: Duration,
    /// Called on the decoder thread: `(stats, provisional_linear_gain, ramp_ms, is_gain_update)`.
    pub on_live_update: Box<dyn Fn(AutoLevelStats, f32, u32, bool) + Send + 'static>,
}

#[inline]
fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

struct LiveLevelTracker {
    cfg: Option<LiveAutoLevelConfig>,
    track_id: u64,
    staging: Vec<f32>,
    staged_frames: usize,
    prebuffer_target_frames: usize,
    staging_started: Option<Instant>,
    flushed: bool,
    locked_gain: Option<f32>,
    last_live_blocks: u64,
    last_target_lufs_bits: u32,
    did_seek: bool,
}

impl LiveLevelTracker {
    fn new(track_id: u64, output_sample_rate: u32, cfg: Option<LiveAutoLevelConfig>) -> Self {
        let last_target_lufs_bits = cfg
            .as_ref()
            .map(|c| c.target_lufs_bits.load(Ordering::Relaxed))
            .unwrap_or(0);
        let (flushed, prebuffer_target_frames) = match &cfg {
            Some(c) => {
                let target = ((c.prebuffer_secs.max(0.0) * output_sample_rate as f32).round()
                    as usize)
                    .max(1);
                let skip_stage = !c.is_uncached
                    || !c.enabled.load(Ordering::Acquire)
                    || c.prebuffer_secs <= 0.0;
                (skip_stage, target)
            }
            None => (true, 0),
        };
        let staging = if flushed {
            Vec::new()
        } else {
            Vec::with_capacity(prebuffer_target_frames.saturating_mul(2))
        };
        Self {
            cfg,
            track_id,
            staging,
            staged_frames: 0,
            prebuffer_target_frames,
            staging_started: None,
            flushed,
            locked_gain: None,
            last_live_blocks: 0,
            last_target_lufs_bits,
            did_seek: false,
        }
    }

    #[cfg(test)]
    fn disabled(track_id: u64) -> Self {
        Self::new(track_id, 48_000, None)
    }

    fn on_seek(&mut self) {
        self.did_seek = true;
        self.flushed = true;
        self.staging.clear();
        self.staging.shrink_to_fit();
        self.staged_frames = 0;
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_staging(
        &mut self,
        meter: &RunningLevelMeter,
        producer: &mut Producer<f32>,
        resampled_frames: &mut u64,
        frames_out: &AtomicU64,
        stop_flag: &AtomicBool,
        cmd_rx: &Receiver<DecoderCommand>,
        pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
        on_seek_swap: &SeekSwapCallback,
    ) -> PushStatus {
        if self.flushed {
            return PushStatus::Pushed;
        }
        let staged = std::mem::take(&mut self.staging);
        self.staged_frames = 0;
        self.flushed = true;
        if staged.is_empty() {
            return PushStatus::Pushed;
        }
        if let Some(cfg) = &self.cfg
            && !self.did_seek
            && !stop_flag.load(Ordering::Acquire)
            && let Some(stats) = meter.snapshot(self.track_id, now_unix_secs())
        {
            let target_bits = cfg.target_lufs_bits.load(Ordering::Relaxed);
            let target = f32::from_bits(target_bits);
            self.last_target_lufs_bits = target_bits;
            let gain = compute_provisional_auto_level_gain(&stats, target);
            let enabled = cfg.enabled.load(Ordering::Acquire);
            if enabled {
                self.locked_gain = Some(gain);
                self.last_live_blocks = meter.gated_blocks();
            }
            (cfg.on_live_update)(stats, gain, 0, enabled);
        }
        for pair in staged.chunks_exact(2) {
            match push_single_frame(
                producer,
                pair[0],
                pair[1],
                stop_flag,
                cmd_rx,
                pending_seek_swap,
                on_seek_swap,
            ) {
                PushStatus::Pushed => {
                    *resampled_frames += 1;
                    frames_out.store(*resampled_frames, Ordering::Relaxed);
                }
                other => return other,
            }
        }
        PushStatus::Pushed
    }

    fn maybe_emit_live_update(&mut self, meter: &RunningLevelMeter) {
        let blocks = meter.gated_blocks();
        if blocks < self.last_live_blocks.saturating_add(LIVE_UPDATE_INTERVAL_BLOCKS) {
            return;
        }
        let Some(cfg) = &self.cfg else {
            return;
        };
        self.last_live_blocks = blocks;
        let Some(stats) = meter.snapshot(self.track_id, now_unix_secs()) else {
            return;
        };
        let target_bits = cfg.target_lufs_bits.load(Ordering::Relaxed);
        let target = f32::from_bits(target_bits);
        let candidate = compute_provisional_auto_level_gain(&stats, target);
        let enabled = cfg.enabled.load(Ordering::Acquire);
        if target_bits != self.last_target_lufs_bits {
            self.last_target_lufs_bits = target_bits;
            if self.locked_gain.is_some() {
                self.locked_gain = Some(candidate);
            }
        }
        if enabled && cfg.is_uncached && !self.did_seek {
            match self.locked_gain {
                None => {
                    self.locked_gain = Some(candidate);
                    (cfg.on_live_update)(stats, candidate, LIVE_INITIAL_RAMP_MS, true);
                }
                Some(prev) if candidate < prev * LIVE_DOWNSLOPE_RATIO => {
                    self.locked_gain = Some(candidate);
                    (cfg.on_live_update)(stats, candidate, LIVE_REFINE_RAMP_MS, true);
                }
                Some(prev) => {
                    (cfg.on_live_update)(stats, prev, 0, false);
                }
            }
        } else {
            (cfg.on_live_update)(stats, candidate, 0, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_output_frame(
        &mut self,
        l: f32,
        r: f32,
        meter: &RunningLevelMeter,
        producer: &mut Producer<f32>,
        resampled_frames: &mut u64,
        frames_out: &AtomicU64,
        stop_flag: &AtomicBool,
        cmd_rx: &Receiver<DecoderCommand>,
        pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
        on_seek_swap: &SeekSwapCallback,
    ) -> PushStatus {
        if !self.flushed {
            if stop_flag.load(Ordering::Acquire) {
                return PushStatus::StoppedOrAbandoned;
            }
            let started = *self.staging_started.get_or_insert_with(Instant::now);
            self.staging.push(l);
            self.staging.push(r);
            self.staged_frames += 1;
            let check_cmd = self.staged_frames & 31 == 0;
            if check_cmd && let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    DecoderCommand::Stop => {
                        stop_flag.store(true, Ordering::Release);
                        return PushStatus::StoppedOrAbandoned;
                    }
                    DecoderCommand::Seek { target_secs, seq } if target_secs.is_finite() => {
                        return PushStatus::Seek { target_secs, seq };
                    }
                    DecoderCommand::Seek { .. } => {}
                }
            }
            let hit_frames = self.staged_frames >= self.prebuffer_target_frames;
            let hit_blocks = meter.gated_blocks() >= LIVE_STAGING_TRIGGER_BLOCKS;
            let hit_timeout = check_cmd
                && self
                    .cfg
                    .as_ref()
                    .is_some_and(|c| started.elapsed() >= c.prebuffer_timeout);
            if hit_frames || hit_blocks || hit_timeout {
                return self.flush_staging(
                    meter,
                    producer,
                    resampled_frames,
                    frames_out,
                    stop_flag,
                    cmd_rx,
                    pending_seek_swap,
                    on_seek_swap,
                );
            }
            return PushStatus::Pushed;
        }
        let st = push_single_frame(
            producer,
            l,
            r,
            stop_flag,
            cmd_rx,
            pending_seek_swap,
            on_seek_swap,
        );
        if st == PushStatus::Pushed {
            *resampled_frames += 1;
            frames_out.store(*resampled_frames, Ordering::Relaxed);
            self.maybe_emit_live_update(meter);
        }
        st
    }
}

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
    Seek { target_secs: f64, seq: u64 },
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
    Seek { target_secs: f64, seq: u64 },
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
    #[cfg(test)]
    pub(crate) fn new_for_test(cmd_tx: Sender<DecoderCommand>, state: DecoderState) -> Self {
        let (cancel_tx, _cancel_rx) = watch::channel(false);
        Self {
            cmd_tx,
            stop_flag: Arc::new(AtomicBool::new(false)),
            seek_seq: Arc::new(AtomicU64::new(0)),
            state: Arc::new(AtomicU8::new(state as u8)),
            error_msg: Arc::new(Mutex::new(None)),
            played_frames_hint: Arc::new(AtomicU64::new(0)),
            cancel_tx,
            join: None,
        }
    }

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
        // Increment `seek_seq` BEFORE enqueueing `Seek { target_secs, seq }` so `iter_seek_seq`
        // adopts the exact `seq` carried by the command and never aborts a fresh post-seek read.
        let seq = self.seek_seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        self.cmd_tx
            .send(DecoderCommand::Seek {
                target_secs: target_secs.max(0.0),
                seq,
            })
            .is_ok()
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
    let wrapped = on_auto_level
        .map(|cb| Box::new(move |report: AutoLevelReport| cb(report.stats)) as _);
    spawn_decoder_worker_with_live(
        rt_handle,
        http,
        track_id,
        source,
        output_sample_rate,
        ring_capacity_samples,
        producer,
        on_seek_swap,
        wrapped,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_decoder_worker_with_live(
    rt_handle: tokio::runtime::Handle,
    http: Client,
    track_id: u64,
    source: AudioSource,
    output_sample_rate: u32,
    ring_capacity_samples: usize,
    producer: Producer<f32>,
    on_seek_swap: SeekSwapCallback,
    on_auto_level: Option<Box<dyn FnOnce(AutoLevelReport) + Send + 'static>>,
    live_auto_level: Option<LiveAutoLevelConfig>,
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
        let mut meter = RunningLevelMeter::new(output_sample_rate);
        let mut tracker = LiveLevelTracker::new(track_id, output_sample_rate, live_auto_level);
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
                &mut tracker,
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
                    &mut tracker,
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
                    &mut tracker,
                    &on_seek_swap,
                ),
                other => Err(AudioError::UnsupportedDrm(format!("{other:?}"))),
            },
        };

        let now_unix = now_unix_secs();
        let gated_blocks = meter.gated_blocks();
        let is_complete = !tracker.did_seek
            && res.as_ref().is_ok_and(|r| r.eof_reached)
            && gated_blocks >= AUTO_LEVEL_COMPLETE_MIN_BLOCKS;
        let is_partial_ok = !tracker.did_seek
            && res.is_ok()
            && gated_blocks >= AUTO_LEVEL_PARTIAL_MIN_BLOCKS;
        if (is_complete || is_partial_ok)
            && let Some(cb) = on_auto_level
            && let Some(stats) = meter.snapshot(track_id, now_unix)
            && (AUTO_LEVEL_MIN_VALID_LUFS..=AUTO_LEVEL_MAX_VALID_LUFS)
                .contains(&stats.integrated_lufs)
        {
            cb(AutoLevelReport { stats, is_complete });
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
    tracker: &mut LiveLevelTracker,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    validate_sample_rate(source_sample_rate)?;
    meter.configure_sample_rate(source_sample_rate);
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
                        DecoderCommand::Seek { target_secs, .. } => {
                            if target_secs.is_finite() {
                                seek_req = Some(target_secs);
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
                    let mut st = PushStatus::Pushed;
                    for (&ol, &or) in out[0].iter().zip(out[1].iter()) {
                        st = tracker.push_output_frame(
                            ol,
                            or,
                            meter,
                            &mut producer,
                            &mut resampled_frames,
                            frames_out,
                            stop_flag,
                            cmd_rx,
                            &mut None,
                            on_seek_swap,
                        );
                        if st != PushStatus::Pushed {
                            break;
                        }
                    }
                    match st {
                        PushStatus::Pushed => {}
                        PushStatus::Seek { target_secs, .. } => {
                            seek_req = Some(target_secs);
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
                match tracker.push_output_frame(
                    l * gain,
                    r * gain,
                    meter,
                    &mut producer,
                    &mut resampled_frames,
                    frames_out,
                    stop_flag,
                    cmd_rx,
                    &mut None,
                    on_seek_swap,
                ) {
                    PushStatus::Pushed => {}
                    PushStatus::Seek { target_secs, .. } => {
                        seek_req = Some(target_secs);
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
            tracker.on_seek();
            let clamped = secs.max(0.0);
            let target_frame = (clamped * source_sample_rate as f64).round() as usize;
            start_frame = target_frame.min(total_frames);
            if let Some(rs) = resampler.as_mut() {
                rs.reset();
            }
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            let old_producer = std::mem::replace(&mut producer, new_p);
            on_seek_swap(new_c);
            drop(old_producer);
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
                    match tracker.push_output_frame(
                        out[0][k] * g,
                        out[1][k] * g,
                        meter,
                        &mut producer,
                        &mut resampled_frames,
                        frames_out,
                        stop_flag,
                        cmd_rx,
                        &mut None,
                        on_seek_swap,
                    ) {
                        PushStatus::Pushed => {}
                        PushStatus::Seek { target_secs, .. } => {
                            seek_req = Some(target_secs);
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
            tracker.on_seek();
            let clamped = secs.max(0.0);
            let target_frame = (clamped * source_sample_rate as f64).round() as usize;
            start_frame = target_frame.min(total_frames);
            let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
            let old_producer = std::mem::replace(&mut producer, new_p);
            on_seek_swap(new_c);
            drop(old_producer);
            resampled_frames = (clamped * output_sample_rate as f64).round() as u64;
            continue;
        }
        if !stopped_or_abandoned && !stop_flag.load(Ordering::Acquire) {
            match tracker.flush_staging(
                meter,
                &mut producer,
                &mut resampled_frames,
                frames_out,
                stop_flag,
                cmd_rx,
                &mut None,
                on_seek_swap,
            ) {
                PushStatus::Pushed => {}
                PushStatus::Seek { target_secs, .. } => {
                    if !stop_flag.load(Ordering::Acquire) {
                        tracker.on_seek();
                        let clamped = target_secs.max(0.0);
                        let target_frame = (clamped * source_sample_rate as f64).round() as usize;
                        start_frame = target_frame.min(total_frames);
                        let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                        let old_producer = std::mem::replace(&mut producer, new_p);
                        on_seek_swap(new_c);
                        drop(old_producer);
                        resampled_frames = (clamped * output_sample_rate as f64).round() as u64;
                        continue;
                    }
                    stopped_or_abandoned = true;
                }
                PushStatus::StoppedOrAbandoned => stopped_or_abandoned = true,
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
    tracker: &mut LiveLevelTracker,
    on_seek_swap: &SeekSwapCallback,
) -> Result<DecodeReport, AudioError> {
    let mut skip_in_secs = 0.0_f64;
    let mut iter_seek_seq = 0u64;
    let mut pending_seek_swap: Option<rtrb::Consumer<f32>> = None;
    let mut held_old_producer: Option<Producer<f32>> = None;

    let flush_pending_swap = |pending: &mut Option<rtrb::Consumer<f32>>,
                              old_prod: &mut Option<Producer<f32>>,
                              stop: &AtomicBool| {
        if !stop.load(Ordering::Acquire)
            && let Some(new_c) = pending.take()
        {
            on_seek_swap(new_c);
        }
        *old_prod = None;
    };

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        match drain_pending_cmd(cmd_rx, stop_flag) {
            PendingCmd::Stop => break,
            PendingCmd::Seek { target_secs, seq } => {
                tracker.on_seek();
                iter_seek_seq = iter_seek_seq.max(seq);
                skip_in_secs = target_secs.max(0.0);
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                let prev = std::mem::replace(&mut producer, new_p);
                if held_old_producer.is_none() {
                    held_old_producer = Some(prev);
                }
                pending_seek_swap = Some(new_c);
                continue;
            }
            PendingCmd::None => {}
        }
        let (iter_cancel_tx, mut iter_cancel_rx) = watch::channel(false);
        let mut resp = match rt_handle.block_on(send_get_with_retry(
            http,
            url,
            "progressive stream",
            global_cancel,
            &mut iter_cancel_rx,
        )) {
            Ok(r) => r,
            Err(err) => {
                flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                return Err(err);
            }
        };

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
                    flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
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
                    flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                    return Err(AudioError::Network(crate::redact_reqwest_error(&e)));
                }
                Some(Err(_)) => {
                    flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                    return Err(AudioError::Network(
                        "progressive stream chunk timed out".to_string(),
                    ));
                }
            }
        }

        let need_ts_strip = is_mpeg_ts(&raw_prefix);
        let mut ts_extractor = MpegTsAudioExtractor::new();
        let (kind, prefix) = if need_ts_strip {
            let es = ts_extractor.push(&raw_prefix);
            let inner = sniff_container(&es);
            let out_kind = if inner == ContainerKind::Unknown {
                ContainerKind::Mp3
            } else {
                inner
            };
            (out_kind, es)
        } else {
            (sniff_container(&raw_prefix), raw_prefix)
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
                                ts_extractor.push(&bytes)
                            } else {
                                bytes.to_vec()
                            };
                            if !payload.is_empty() && tx.send(Ok(payload)).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Ok(None))) => {
                            if need_ts_strip {
                                let es = ts_extractor.flush();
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
            tracker,
            skip_in_secs,
            &mut pending_seek_swap,
            &mut held_old_producer,
            on_seek_swap,
        );

        seg_stop.store(true, Ordering::Release);
        let _ = iter_cancel_tx.send(true);
        if let Some(f) = fetcher {
            let _ = f.join();
        }

        match outcome {
            Ok(InnerOutcome::Seek { target_secs, seq }) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                tracker.on_seek();
                iter_seek_seq = iter_seek_seq.max(seq);
                skip_in_secs = target_secs.max(0.0);
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                let prev = std::mem::replace(&mut producer, new_p);
                if held_old_producer.is_none() {
                    held_old_producer = Some(prev);
                }
                pending_seek_swap = Some(new_c);
                continue;
            }
            Ok(InnerOutcome::Done(mut report)) => {
                flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                report.segments_fetched = 1;
                return Ok(report);
            }
            Err(err) => {
                flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                return Err(err);
            }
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
    tracker: &mut LiveLevelTracker,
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
    let mut iter_seek_seq = 0u64;
    let mut pending_seek_swap: Option<rtrb::Consumer<f32>> = None;
    let mut held_old_producer: Option<Producer<f32>> = None;

    let flush_pending_swap = |pending: &mut Option<rtrb::Consumer<f32>>,
                              old_prod: &mut Option<Producer<f32>>,
                              stop: &AtomicBool| {
        if !stop.load(Ordering::Acquire)
            && let Some(new_c) = pending.take()
        {
            on_seek_swap(new_c);
        }
        *old_prod = None;
    };

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        match drain_pending_cmd(cmd_rx, stop_flag) {
            PendingCmd::Stop => break,
            PendingCmd::Seek { target_secs, seq } => {
                tracker.on_seek();
                iter_seek_seq = iter_seek_seq.max(seq);
                let (next_seg, offset_secs) = plan.seek_target(target_secs);
                start_seg = next_seg;
                skip_in_seg_secs = offset_secs;
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                let prev = std::mem::replace(&mut producer, new_p);
                if held_old_producer.is_none() {
                    held_old_producer = Some(prev);
                }
                pending_seek_swap = Some(new_c);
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
                let fetched = match rt_handle.block_on(fetch_bytes_with_retry(
                    http,
                    map_url,
                    "init segment",
                    MAX_HLS_INIT_BYTES,
                    global_cancel,
                    &mut iter_cancel_rx,
                )) {
                    Ok(b) => b,
                    Err(err) => {
                        flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                        return Err(err);
                    }
                };
                if init_cache.len() >= MAX_HLS_INIT_CACHE_ENTRIES {
                    init_cache.clear();
                }
                init_cache.insert(Arc::clone(map_url), fetched.clone());
                fetched
            }
        } else {
            Vec::new()
        };

        let first_plain = match rt_handle.block_on(fetch_segment_bytes_cancellable(
            http,
            first_seg,
            &mut key_cache,
            global_cancel,
            &mut iter_cancel_rx,
        )) {
            Ok(b) => b,
            Err(err) => {
                flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                return Err(err);
            }
        };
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
            tracker,
            skip_in_seg_secs,
            &mut pending_seek_swap,
            &mut held_old_producer,
            on_seek_swap,
        );

        seg_stop.store(true, Ordering::Release);
        let _ = iter_cancel_tx.send(true);
        total_segments_fetched += fetcher.join().unwrap_or(0);

        match outcome {
            Ok(InnerOutcome::Seek { target_secs, seq }) => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                tracker.on_seek();
                iter_seek_seq = iter_seek_seq.max(seq);
                let (next_seg, offset_secs) = plan.seek_target(target_secs);
                start_seg = next_seg;
                skip_in_seg_secs = offset_secs;
                let (new_p, new_c) = rtrb::RingBuffer::new(ring_capacity_samples);
                let prev = std::mem::replace(&mut producer, new_p);
                if held_old_producer.is_none() {
                    held_old_producer = Some(prev);
                }
                pending_seek_swap = Some(new_c);
                continue;
            }
            Ok(InnerOutcome::Done(mut report)) => {
                flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                report.segments_fetched = total_segments_fetched;
                return Ok(report);
            }
            Err(err) => {
                flush_pending_swap(&mut pending_seek_swap, &mut held_old_producer, stop_flag);
                return Err(err);
            }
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
    Seek { target_secs: f64, seq: u64 },
    Done(DecodeReport),
}

enum PendingCmd {
    None,
    Stop,
    Seek { target_secs: f64, seq: u64 },
}

fn drain_pending_cmd(cmd_rx: &Receiver<DecoderCommand>, stop_flag: &AtomicBool) -> PendingCmd {
    let mut latest_seek: Option<(f64, u64)> = None;
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            DecoderCommand::Stop => {
                stop_flag.store(true, Ordering::Release);
                return PendingCmd::Stop;
            }
            DecoderCommand::Seek { target_secs, seq } if target_secs.is_finite() => {
                if latest_seek.is_none_or(|(_, prev_seq)| seq >= prev_seq) {
                    latest_seek = Some((target_secs.max(0.0), seq));
                }
            }
            DecoderCommand::Seek { .. } => {}
        }
    }
    match latest_seek {
        Some((target_secs, seq)) => PendingCmd::Seek { target_secs, seq },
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
        PendingCmd::Seek { target_secs, seq } => Some(InnerOutcome::Seek { target_secs, seq }),
        PendingCmd::None if seek_seq.load(Ordering::Acquire) != iter_seek_seq => {
            for attempt in 0..58u32 {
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
                    PendingCmd::Seek { target_secs, seq } => {
                        return Some(InnerOutcome::Seek { target_secs, seq });
                    }
                    PendingCmd::None => {
                        if attempt < 8 {
                            std::thread::yield_now();
                        } else {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
            }
            None
        }
        PendingCmd::None => None,
    }
}

#[derive(Debug, Default)]
struct DecodeErrorGuards {
    consecutive_demux_errors: u32,
    consecutive_demux_resets: u32,
    consecutive_decode_errors: u32,
    consecutive_decode_resets: u32,
}

impl DecodeErrorGuards {
    fn on_demux_ok(&mut self) {
        self.consecutive_demux_errors = 0;
        self.consecutive_demux_resets = 0;
    }

    fn on_demux_reset(&mut self) -> Result<(), AudioError> {
        self.consecutive_demux_resets += 1;
        if self.consecutive_demux_resets > MAX_CONSECUTIVE_RESETS {
            return Err(AudioError::Decode(format!(
                "demux exceeded {MAX_CONSECUTIVE_RESETS} consecutive resets"
            )));
        }
        Ok(())
    }

    fn on_demux_error(&mut self, msg: &str) -> Result<(), AudioError> {
        self.consecutive_demux_errors += 1;
        if self.consecutive_demux_errors > MAX_CONSECUTIVE_DEMUX_ERRORS {
            return Err(AudioError::Decode(format!(
                "demux failed after {} consecutive errors: {msg}",
                self.consecutive_demux_errors
            )));
        }
        Ok(())
    }

    fn on_decode_ok(&mut self) {
        self.consecutive_decode_errors = 0;
        self.consecutive_decode_resets = 0;
    }

    fn on_decode_reset(&mut self) -> Result<(), AudioError> {
        self.consecutive_decode_resets += 1;
        if self.consecutive_decode_resets > MAX_CONSECUTIVE_RESETS {
            return Err(AudioError::Decode(format!(
                "decoder exceeded {MAX_CONSECUTIVE_RESETS} consecutive resets"
            )));
        }
        Ok(())
    }

    fn on_decode_error(&mut self, msg: &str) -> Result<(), AudioError> {
        self.consecutive_decode_errors += 1;
        if self.consecutive_decode_errors > MAX_CONSECUTIVE_DECODE_ERRORS {
            return Err(AudioError::Decode(format!(
                "decoder failed after {} consecutive errors: {msg}",
                self.consecutive_decode_errors
            )));
        }
        Ok(())
    }
}

fn ensure_sample_buffer<'a>(
    sample_buf: &'a mut Option<SampleBuffer<f32>>,
    sample_buf_spec: &mut Option<SignalSpec>,
    frame_capacity: usize,
    frames: usize,
    spec: SignalSpec,
) -> &'a mut SampleBuffer<f32> {
    let ch = spec.channels.count();
    let required_frames = frame_capacity.max(frames);
    let required_samples = required_frames.saturating_mul(ch);
    if *sample_buf_spec != Some(spec)
        || sample_buf
            .as_ref()
            .is_none_or(|b| b.capacity() < required_samples)
    {
        *sample_buf = Some(SampleBuffer::<f32>::new(required_frames as u64, spec));
        *sample_buf_spec = Some(spec);
    }
    sample_buf.as_mut().unwrap()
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
    tracker: &mut LiveLevelTracker,
    initial_skip_secs: f64,
    pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
    held_old_producer: &mut Option<Producer<f32>>,
    on_seek_swap: &SeekSwapCallback,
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
    meter.configure_sample_rate(source_sr);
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
    let mut guards = DecodeErrorGuards::default();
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
                guards.on_demux_ok();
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
                guards.on_demux_reset()?;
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
                guards.on_demux_error(msg)?;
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
            Ok(buf) => {
                guards.on_decode_ok();
                buf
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
                guards.on_decode_error(msg)?;
                continue;
            }
            Err(SymphoniaError::ResetRequired) => {
                guards.on_decode_reset()?;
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
        let sb = ensure_sample_buffer(
            &mut sample_buf,
            &mut sample_buf_spec,
            audio_buf.capacity(),
            frames,
            spec,
        );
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
            tracker,
            pending_seek_swap,
            on_seek_swap,
        )? {
            PushStatus::Pushed => {
                if resampled_frames > 0
                    && !stop_flag.load(Ordering::Acquire)
                    && let Some(new_c) = pending_seek_swap.take()
                {
                    on_seek_swap(new_c);
                }
                if pending_seek_swap.is_none() {
                    *held_old_producer = None;
                }
            }
            PushStatus::Seek { target_secs, seq } => {
                return Ok(InnerOutcome::Seek { target_secs, seq });
            }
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
            meter,
            tracker,
            pending_seek_swap,
            on_seek_swap,
        ) {
            PushStatus::Pushed => {}
            PushStatus::Seek { target_secs, seq } => {
                return Ok(InnerOutcome::Seek { target_secs, seq });
            }
            PushStatus::StoppedOrAbandoned => stopped_or_abandoned = true,
        }
    }

    if !stopped_or_abandoned && !stop_flag.load(Ordering::Acquire) {
        match tracker.flush_staging(
            meter,
            producer,
            &mut resampled_frames,
            frames_out,
            stop_flag,
            cmd_rx,
            pending_seek_swap,
            on_seek_swap,
        ) {
            PushStatus::Pushed => {}
            PushStatus::Seek { target_secs, seq } => {
                return Ok(InnerOutcome::Seek { target_secs, seq });
            }
            PushStatus::StoppedOrAbandoned => stopped_or_abandoned = true,
        }
    }

    let eof_reached = !stopped_or_abandoned && !stop_flag.load(Ordering::Acquire);
    if eof_reached && decoded_frames == 0 && (!initial_skip_secs.is_finite() || initial_skip_secs <= 0.0) {
        return Err(AudioError::Decode(
            "stream ended with 0 decoded audio frames".to_string(),
        ));
    }

    Ok(InnerOutcome::Done(DecodeReport {
        track_id,
        decoded_frames,
        resampled_frames,
        source_sample_rate: source_sr,
        output_sample_rate,
        segments_fetched: 0,
        auto_level: meter.finalize(track_id, 0),
        eof_reached,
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
    tracker: &mut LiveLevelTracker,
    pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
    on_seek_swap: &SeekSwapCallback,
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
                for (&ol, &or) in out[0].iter().zip(out[1].iter()) {
                    let st = tracker.push_output_frame(
                        ol,
                        or,
                        meter,
                        producer,
                        resampled_frames,
                        frames_out,
                        stop_flag,
                        cmd_rx,
                        pending_seek_swap,
                        on_seek_swap,
                    );
                    if st != PushStatus::Pushed {
                        return Ok(st);
                    }
                }
            }
        } else {
            let st = tracker.push_output_frame(
                l,
                r,
                meter,
                producer,
                resampled_frames,
                frames_out,
                stop_flag,
                cmd_rx,
                pending_seek_swap,
                on_seek_swap,
            );
            if st != PushStatus::Pushed {
                return Ok(st);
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
    meter: &RunningLevelMeter,
    tracker: &mut LiveLevelTracker,
    pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
    on_seek_swap: &SeekSwapCallback,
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
            let st = tracker.push_output_frame(
                out[0][k] * g,
                out[1][k] * g,
                meter,
                producer,
                resampled_frames,
                frames_out,
                stop_flag,
                cmd_rx,
                pending_seek_swap,
                on_seek_swap,
            );
            if st != PushStatus::Pushed {
                return st;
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

#[allow(dead_code)]
fn push_stereo_slice(
    producer: &mut Producer<f32>,
    left: &[f32],
    right: &[f32],
    stop_flag: &AtomicBool,
    cmd_rx: &Receiver<DecoderCommand>,
    pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
    on_seek_swap: &SeekSwapCallback,
) -> PushStatus {
    if let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            DecoderCommand::Stop => {
                stop_flag.store(true, Ordering::Release);
                return PushStatus::StoppedOrAbandoned;
            }
            DecoderCommand::Seek { target_secs, seq } if target_secs.is_finite() => {
                return PushStatus::Seek { target_secs, seq };
            }
            DecoderCommand::Seek { .. } => {}
        }
    }
    for (&l, &r) in left.iter().zip(right.iter()) {
        let st = push_single_frame(
            producer,
            l,
            r,
            stop_flag,
            cmd_rx,
            pending_seek_swap,
            on_seek_swap,
        );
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
    pending_seek_swap: &mut Option<rtrb::Consumer<f32>>,
    on_seek_swap: &SeekSwapCallback,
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
                DecoderCommand::Seek { target_secs, seq } if target_secs.is_finite() => {
                    return PushStatus::Seek { target_secs, seq };
                }
                DecoderCommand::Seek { .. } => {}
            }
        }
        if let Some(new_c) = pending_seek_swap.take() {
            on_seek_swap(new_c);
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
        let noop_swap: SeekSwapCallback = Box::new(|_| {});
        assert_eq!(
            push_single_frame(&mut prod, 0.1, 0.2, &stop, &cmd_rx, &mut None, &noop_swap),
            PushStatus::Pushed
        );
        assert_eq!(
            push_single_frame(&mut prod, 0.3, 0.4, &stop, &cmd_rx, &mut None, &noop_swap),
            PushStatus::Pushed
        );
        let start = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            let noop: SeekSwapCallback = Box::new(|_| {});
            push_single_frame(&mut prod, 0.5, 0.6, &stop, &cmd_rx, &mut None, &noop)
        });
        std::thread::sleep(Duration::from_millis(10));
        cmd_tx
            .send(DecoderCommand::Seek {
                target_secs: 12.5,
                seq: 1,
            })
            .unwrap();
        let status = handle.join().unwrap();
        assert_eq!(
            status,
            PushStatus::Seek {
                target_secs: 12.5,
                seq: 1,
            }
        );
        assert!(start.elapsed() < Duration::from_millis(100));
        // Ringbuffer remains intact with complete stereo pairs.
        assert_eq!(cons.slots(), 4);
        let _ = cons.pop();

        // 2. Abandoned consumer exits immediately (< 100 ms).
        let (mut prod2, cons2) = rtrb::RingBuffer::<f32>::new(2);
        let stop2 = AtomicBool::new(false);
        let (_cmd_tx2, cmd_rx2) = std::sync::mpsc::channel();
        assert_eq!(
            push_single_frame(&mut prod2, 0.1, 0.2, &stop2, &cmd_rx2, &mut None, &noop_swap),
            PushStatus::Pushed
        );
        let start2 = std::time::Instant::now();
        let handle2 = std::thread::spawn(move || {
            let noop: SeekSwapCallback = Box::new(|_| {});
            push_single_frame(&mut prod2, 0.3, 0.4, &stop2, &cmd_rx2, &mut None, &noop)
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

        let noop_swap: SeekSwapCallback = Box::new(|_| {});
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
            &mut LiveLevelTracker::disabled(99),
            0.0,
            &mut None,
            &mut None,
            &noop_swap,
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
            &mut LiveLevelTracker::disabled(100),
            0.0,
            &mut None,
            &mut None,
            &noop_swap,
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
            let noop_swap: SeekSwapCallback = Box::new(|_| {});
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
                &mut LiveLevelTracker::disabled(7),
                0.0,
                &mut None,
                &mut None,
                &noop_swap,
            )
        });
        std::thread::sleep(Duration::from_millis(20));
        let seq = seek_seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        cmd_tx
            .send(DecoderCommand::Seek {
                target_secs: 5.0,
                seq,
            })
            .unwrap();
        let outcome = join.join().unwrap().expect("seek abort must not fail");
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "seek abort took too long: {:?}",
            start.elapsed()
        );
        match outcome {
            InnerOutcome::Seek {
                target_secs,
                seq: got_seq,
            } => {
                assert!((target_secs - 5.0).abs() < 1e-6);
                assert_eq!(got_seq, seq);
            }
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
            let noop_swap: SeekSwapCallback = Box::new(|_| {});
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
                &mut LiveLevelTracker::disabled(8),
                0.0,
                &mut None,
                &mut None,
                &noop_swap,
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

    #[test]
    fn sample_buffer_grows_by_interleaved_sample_capacity_for_variable_blocks() {
        use std::borrow::Cow;
        use symphonia::core::audio::{AudioBuffer, AudioBufferRef, Channels, Signal};

        let stereo = SignalSpec::new(48_000, Channels::FRONT_LEFT | Channels::FRONT_RIGHT);
        let mut sb: Option<SampleBuffer<f32>> = None;
        let mut sb_spec: Option<SignalSpec> = None;

        // First block: 576 frames stereo -> 1152 interleaved samples.
        let small_buf = AudioBuffer::<f32>::new(576, stereo);
        let first = ensure_sample_buffer(&mut sb, &mut sb_spec, small_buf.capacity(), small_buf.frames(), stereo);
        assert_eq!(first.capacity(), 576 * 2);

        // Second block: 1152 frames stereo (frame capacity == old sample capacity 1152!).
        // Must reallocate to 2304 samples instead of panicking inside copy_interleaved_ref.
        let mut large_buf = AudioBuffer::<f32>::new(1152, stereo);
        large_buf.render_reserved(Some(1152));
        let grown = ensure_sample_buffer(&mut sb, &mut sb_spec, large_buf.capacity(), large_buf.frames(), stereo);
        assert_eq!(grown.capacity(), 1152 * 2);
        grown.copy_interleaved_ref(AudioBufferRef::F32(Cow::Borrowed(&large_buf)));
        assert_eq!(grown.samples().len(), 1152 * 2);
    }

    #[test]
    fn decode_error_and_reset_guards_are_independent_of_demux_ok_and_zero_frame_eof_fails() {
        let mut guards = DecodeErrorGuards::default();

        // Demux Ok packets MUST NOT reset consecutive_decode_errors or consecutive_decode_resets.
        for _ in 0..MAX_CONSECUTIVE_DECODE_ERRORS {
            guards.on_demux_ok();
            assert!(guards.on_decode_error("bad frame").is_ok());
        }
        guards.on_demux_ok();
        assert!(guards.on_decode_error("bad frame").is_err());

        let mut guards_reset = DecodeErrorGuards::default();
        for _ in 0..MAX_CONSECUTIVE_RESETS {
            guards_reset.on_demux_ok();
            assert!(guards_reset.on_decode_reset().is_ok());
        }
        guards_reset.on_demux_ok();
        assert!(guards_reset.on_decode_reset().is_err());

        // Only decoder.decode() returning Ok resets BOTH decode counters.
        let mut guards_recover = DecodeErrorGuards::default();
        for _ in 0..MAX_CONSECUTIVE_DECODE_ERRORS {
            assert!(guards_recover.on_decode_error("bad").is_ok());
        }
        for _ in 0..MAX_CONSECUTIVE_RESETS {
            assert!(guards_recover.on_decode_reset().is_ok());
        }
        guards_recover.on_decode_ok();
        assert!(guards_recover.on_decode_error("transient").is_ok());
        assert!(guards_recover.on_decode_reset().is_ok());

        // 0-frame WAV hitting EOF at initial_skip_secs == 0.0 must return Err (Failed), not Eof.
        let empty_wav = make_wav_bytes(48_000, 0);
        let (mut prod, _cons) = rtrb::RingBuffer::<f32>::new(1024);
        let (_cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let stop = AtomicBool::new(false);
        let seek_seq = AtomicU64::new(0);
        let frames_out = AtomicU64::new(0);
        let mut meter = RunningLevelMeter::default();
        let noop_swap: SeekSwapCallback = Box::new(|_| {});
        let res = decode_media_inner(
            42,
            Box::new(Cursor::new(empty_wav)),
            "wav",
            48_000,
            &mut prod,
            &cmd_rx,
            &stop,
            &seek_seq,
            0,
            &frames_out,
            &mut meter,
            &mut LiveLevelTracker::disabled(42),
            0.0,
            &mut None,
            &mut None,
            &noop_swap,
        );
        assert!(res.is_err(), "expected 0-frame EOF to fail, got {res:?}");
    }

    #[test]
    fn request_seek_increments_seek_seq_before_send_and_carries_seq() {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (cancel_tx, _cancel_rx) = watch::channel(false);
        let handle = DecoderHandle {
            cmd_tx,
            stop_flag: Arc::new(AtomicBool::new(false)),
            seek_seq: Arc::new(AtomicU64::new(0)),
            state: Arc::new(AtomicU8::new(DecoderState::Running as u8)),
            error_msg: Arc::new(Mutex::new(None)),
            played_frames_hint: Arc::new(AtomicU64::new(0)),
            cancel_tx,
            join: None,
        };
        assert!(handle.request_seek(15.25));
        assert_eq!(handle.seek_seq.load(Ordering::Acquire), 1);
        match cmd_rx.try_recv().unwrap() {
            DecoderCommand::Seek { target_secs, seq } => {
                assert!((target_secs - 15.25).abs() < 1e-6);
                assert_eq!(seq, 1);
            }
            DecoderCommand::Stop => panic!("expected Seek"),
        }

        // Second seek produces seq=2 and drain_pending_cmd keeps latest seq=2.
        assert!(handle.request_seek(20.0));
        assert!(handle.request_seek(25.0));
        let stop = AtomicBool::new(false);
        match drain_pending_cmd(&cmd_rx, &stop) {
            PendingCmd::Seek { target_secs, seq } => {
                assert!((target_secs - 25.0).abs() < 1e-6);
                assert_eq!(seq, 3);
            }
            _ => panic!("expected Seek(25.0, seq=3)"),
        }
    }

    #[test]
    fn mpeg_ts_extractor_preserves_state_across_unaligned_http_chunks() {
        let make_pkt = |pid: u16, pusi: bool, payload: &[u8]| -> [u8; 188] {
            let mut pkt = [0xFF_u8; 188];
            pkt[0] = 0x47;
            pkt[1] = (if pusi { 0x40 } else { 0x00 }) | ((pid >> 8) as u8 & 0x1F);
            pkt[2] = (pid & 0xFF) as u8;
            pkt[3] = 0x10;
            let n = payload.len().min(184);
            pkt[4..4 + n].copy_from_slice(&payload[..n]);
            pkt
        };

        let mut pes = vec![0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x00, 0x00];
        pes.extend_from_slice(&[0x11; 175]);
        let p1 = make_pkt(0x0100, true, &pes);
        let p2 = make_pkt(0x0100, false, &[0x22; 184]);
        let p3 = make_pkt(0x0100, false, &[0x33; 184]);

        let mut stream = Vec::with_capacity(188 * 3);
        stream.extend_from_slice(&p1);
        stream.extend_from_slice(&p2);
        stream.extend_from_slice(&p3);

        // Split mid-PES AND mid-packet across multiple arbitrary HTTP chunks.
        let mut ext = MpegTsAudioExtractor::new();
        let mut out = Vec::new();
        for chunk in [&stream[..200], &stream[200..350], &stream[350..410], &stream[410..]] {
            out.extend_from_slice(&ext.push(chunk));
        }
        out.extend_from_slice(&ext.flush());

        assert_eq!(out.len(), 175 + 184 + 184);
        assert!(out[..175].iter().all(|&b| b == 0x11));
        assert!(out[175..175 + 184].iter().all(|&b| b == 0x22));
        assert!(out[175 + 184..].iter().all(|&b| b == 0x33));
    }

    #[test]
    fn progressive_seek_defers_swap_until_first_audio_frames_ready() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let wav = make_wav_bytes(48_000, 48_000);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_s = Arc::clone(&hits);
        let seek_release = Arc::new(tokio::sync::Notify::new());
        let seek_release_accept = Arc::clone(&seek_release);

        let (addr, _srv) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    let wav = wav.clone();
                    let hits_s = Arc::clone(&hits_s);
                    let seek_release_s = Arc::clone(&seek_release_accept);
                    tokio::spawn(async move {
                        let mut req_buf = [0u8; 512];
                        let _ = sock.read(&mut req_buf).await;
                        let hit = hits_s.fetch_add(1, Ordering::AcqRel);
                        if hit >= 1 {
                            seek_release_s.notified().await;
                        }
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            wav.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&wav).await;
                    });
                }
            });
            (addr, task)
        });

        const RING_CAP: usize = 16_384;
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(RING_CAP);
        let swapped = Arc::new(Mutex::new(Vec::<usize>::new()));
        let swapped_cb = Arc::clone(&swapped);
        let handle = spawn_decoder_worker(
            rt.handle().clone(),
            http,
            77,
            AudioSource::Resolved(ResolvedStream {
                url: format!("http://{addr}/track.wav"),
                encryption: StreamEncryption::Progressive,
                protocol: "progressive".to_string(),
                mime_type: "audio/wav".to_string(),
                preset: String::new(),
                expires_at_ms: None,
                priority: 0,
            }),
            48_000,
            RING_CAP,
            prod,
            Box::new(move |new_c| {
                swapped_cb.lock().unwrap().push(new_c.slots());
            }),
            None,
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while cons.slots() == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(cons.slots() > 0);
        assert!(handle.request_seek(0.05));

        let seek_req_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while hits.load(Ordering::Acquire) < 2 && std::time::Instant::now() < seek_req_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(hits.load(Ordering::Acquire) >= 2);
        assert!(
            swapped.lock().unwrap().is_empty(),
            "on_seek_swap must not fire before seek response delivers audio frames"
        );
        assert!(
            !cons.is_abandoned(),
            "old producer must stay alive while seek response is pending"
        );
        seek_release.notify_one();

        let deadline2 = std::time::Instant::now() + Duration::from_secs(3);
        while swapped.lock().unwrap().is_empty() && std::time::Instant::now() < deadline2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let slots_on_swap = *swapped.lock().unwrap().first().expect("expected deferred seek swap");
        assert!(
            slots_on_swap > 0,
            "expected deferred on_seek_swap to fire only after audio frames were pushed, got {slots_on_swap}"
        );
        handle.signal_stop();
    }

    #[test]
    fn uncached_loud_progressive_wav_levels_before_first_sample() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let wav = make_wav_bytes(48_000, 48_000 * 2);
        let (addr, _srv) = rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    let wav = wav.clone();
                    tokio::spawn(async move {
                        let mut req_buf = [0u8; 512];
                        let _ = sock.read(&mut req_buf).await;
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            wav.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&wav).await;
                    });
                }
            });
            (addr, task)
        });

        let cap = 48_000 * 2 * 4;
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(cap);
        let (cb_tx, cb_rx) = std::sync::mpsc::channel::<(f32, u32, bool)>();
        let gate_open = Arc::new(AtomicBool::new(false));
        let gate_cb = Arc::clone(&gate_open);
        let sent_first = Arc::new(AtomicBool::new(false));
        let sent_first_cb = Arc::clone(&sent_first);

        let handle = spawn_decoder_worker_with_live(
            rt.handle().clone(),
            http,
            501,
            AudioSource::Resolved(ResolvedStream {
                url: format!("http://{addr}/loud.wav"),
                encryption: StreamEncryption::Progressive,
                protocol: "progressive".to_string(),
                mime_type: "audio/wav".to_string(),
                preset: String::new(),
                expires_at_ms: None,
                priority: 0,
            }),
            48_000,
            cap,
            prod,
            Box::new(|_| {}),
            None,
            Some(LiveAutoLevelConfig {
                enabled: Arc::new(AtomicBool::new(true)),
                target_lufs_bits: Arc::new(AtomicU32::new((-14.0_f32).to_bits())),
                is_uncached: true,
                prebuffer_secs: 1.5,
                prebuffer_timeout: Duration::from_secs(5),
                on_live_update: Box::new(move |_stats, gain, ramp_ms, send_gain| {
                    if !sent_first_cb.swap(true, Ordering::AcqRel) {
                        let _ = cb_tx.send((gain, ramp_ms, send_gain));
                        let deadline = std::time::Instant::now() + Duration::from_millis(500);
                        while !gate_cb.load(Ordering::Acquire)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    }
                }),
            }),
        );

        let (gain, ramp_ms, send_gain) = cb_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("expected pre-play live auto-level callback");
        assert_eq!(ramp_ms, 0, "first pre-play gain must snap before sample 0");
        assert!(send_gain, "expected gain update on uncached loud track");
        assert!(gain < 0.85, "expected loud WAV to be attenuated, got gain={gain}");
        assert_eq!(
            cons.slots(),
            0,
            "ring buffer must still be empty when pre-play auto-level callback fires"
        );
        gate_open.store(true, Ordering::Release);

        let mut total_samples = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while (!handle.is_eof() || cons.slots() > 0) && std::time::Instant::now() < deadline {
            while cons.pop().is_ok() {
                total_samples += 1;
            }
            if !handle.is_eof() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(handle.is_eof());
        assert_eq!(total_samples, 48_000 * 2 * 2, "expected full 2.0s WAV flushed");
    }

    #[test]
    fn uncached_quiet_intro_loud_drop_quiet_outro_only_refines_downward() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let sr = 48_000usize;
        let mut pcm = Vec::with_capacity((sr * 15 / 2) * 2);
        let push_tone = |out: &mut Vec<f32>, frames: usize, amp: f32| {
            for i in 0..frames {
                let s = amp * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin();
                out.push(s);
                out.push(s);
            }
        };
        push_tone(&mut pcm, sr * 3 / 2, 0.05); // 1.5s quiet intro
        push_tone(&mut pcm, sr * 3, 0.80); // 3.0s loud drop
        push_tone(&mut pcm, sr * 3, 0.05); // 3.0s quiet outro

        let cap = sr * 2 * 2;
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(cap);
        let updates = Arc::new(Mutex::new(Vec::<(f32, u32)>::new()));
        let updates_cb = Arc::clone(&updates);

        let handle = spawn_decoder_worker_with_live(
            rt.handle().clone(),
            Client::new(),
            502,
            AudioSource::SyntheticPcm {
                sample_rate: 48_000,
                samples_stereo: pcm,
            },
            48_000,
            cap,
            prod,
            Box::new(|_| {}),
            None,
            Some(LiveAutoLevelConfig {
                enabled: Arc::new(AtomicBool::new(true)),
                target_lufs_bits: Arc::new(AtomicU32::new((-14.0_f32).to_bits())),
                is_uncached: true,
                prebuffer_secs: 1.5,
                prebuffer_timeout: Duration::from_secs(5),
                on_live_update: Box::new(move |_stats, gain, ramp_ms, send_gain| {
                    if send_gain {
                        updates_cb.lock().unwrap().push((gain, ramp_ms));
                    }
                }),
            }),
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (!handle.is_eof() || cons.slots() > 0) && std::time::Instant::now() < deadline {
            while cons.pop().is_ok() {}
            if !handle.is_eof() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(handle.is_eof());
        let recorded = updates.lock().unwrap().clone();
        assert!(
            recorded.len() >= 2,
            "expected initial + downward refinement updates, got {recorded:?}"
        );
        let (g0, r0) = recorded[0];
        assert_eq!(r0, 0);
        assert!(g0 >= 1.0 && g0 <= 1.27, "expected quiet intro near unity/capped boost, got {g0}");
        assert!(
            recorded.iter().any(|&(g, r)| r == 1500 && g < 0.6),
            "expected 1500ms downward refinement on loud drop, got {recorded:?}"
        );
        for w in recorded.windows(2) {
            assert!(
                w[1].0 <= w[0].0 + 1e-6,
                "live auto-level must never pump upward: {recorded:?}"
            );
        }
    }

    #[test]
    fn short_uncached_wav_flushes_all_frames_on_eof() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let frames = 24_000usize; // 0.5 s < 1.5 s prebuffer
        let cap = 48_000 * 2 * 2;
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(cap);
        let handle = spawn_decoder_worker_with_live(
            rt.handle().clone(),
            Client::new(),
            503,
            AudioSource::SyntheticPcm {
                sample_rate: 48_000,
                samples_stereo: vec![0.25; frames * 2],
            },
            48_000,
            cap,
            prod,
            Box::new(|_| {}),
            None,
            Some(LiveAutoLevelConfig {
                enabled: Arc::new(AtomicBool::new(true)),
                target_lufs_bits: Arc::new(AtomicU32::new((-14.0_f32).to_bits())),
                is_uncached: true,
                prebuffer_secs: 1.5,
                prebuffer_timeout: Duration::from_secs(5),
                on_live_update: Box::new(|_, _, _, _| {}),
            }),
        );

        let mut total_samples = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while (!handle.is_eof() || cons.slots() > 0) && std::time::Instant::now() < deadline {
            while cons.pop().is_ok() {
                total_samples += 1;
            }
            if !handle.is_eof() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(handle.is_eof());
        assert_eq!(total_samples, frames * 2, "expected all 0.5s frames flushed on EOF");
    }

    #[test]
    fn seeked_playback_does_not_emit_auto_level_cache() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cap = 16_384usize;
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(cap);
        let emitted = Arc::new(AtomicBool::new(false));
        let emitted_cb = Arc::clone(&emitted);
        let swap_slot = Arc::new(Mutex::new(None::<rtrb::Consumer<f32>>));
        let swap_cb = Arc::clone(&swap_slot);

        let sr = 48_000usize;
        let mut pcm = Vec::with_capacity(sr * 5 * 2);
        for i in 0..(sr * 5) {
            let s = 0.4 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin();
            pcm.push(s);
            pcm.push(s);
        }
        let handle = spawn_decoder_worker_with_live(
            rt.handle().clone(),
            Client::new(),
            504,
            AudioSource::SyntheticPcm {
                sample_rate: 48_000,
                samples_stereo: pcm,
            },
            48_000,
            cap,
            prod,
            Box::new(move |new_c| {
                *swap_cb.lock().unwrap() = Some(new_c);
            }),
            Some(Box::new(move |_report| {
                emitted_cb.store(true, Ordering::Release);
            })),
            None,
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while cons.slots() == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(cons.slots() > 0);
        assert!(handle.request_seek(1.0));

        let swap_deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut active_cons = loop {
            if let Some(c) = swap_slot.lock().unwrap().take() {
                break c;
            }
            assert!(std::time::Instant::now() < swap_deadline, "expected seek swap");
            std::thread::sleep(Duration::from_millis(5));
        };
        drop(cons);
        let eof_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (!handle.is_eof() || active_cons.slots() > 0)
            && std::time::Instant::now() < eof_deadline
        {
            while active_cons.pop().is_ok() {}
            if !handle.is_eof() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(handle.is_eof());
        assert!(
            !emitted.load(Ordering::Acquire),
            "seeked playback must never emit auto-level cache entry"
        );
    }
}

pub mod decoder;
pub mod dsp;
pub mod hls;
pub mod mixer;
pub mod mpeg_ts;
pub mod output;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use reqwest::Client;
use rtrb::{Consumer, Producer, RingBuffer};
use sc_model::{AutoLevelStats, CrossfadeCurve, DeckId, EqSettings, TransitionDspFx};
use thiserror::Error;

pub use decoder::{
    AudioSource, AutoLevelReport, DecodeReport, DecoderCommand, DecoderHandle, DecoderState,
    LiveAutoLevelConfig, spawn_decoder_worker, spawn_decoder_worker_with_live,
};
pub use dsp::{
    AUTO_LEVEL_PROVISIONAL_MAX_DB, AntiClickRamp, DEFAULT_TARGET_LUFS, FiveBandEq,
    RunningLevelMeter, SAFETY_LIMITER_CEILING, SafetyLimiter, TransitionDsp, clamp_finite,
    compute_auto_level_gain, compute_provisional_auto_level_gain, evaluate_crossfade_gains,
    perceptual_volume_gain, soft_clip,
};
pub use mixer::{DualDeckMixer, MixerCommand, MixerSharedTelemetry};
pub use output::{OutputSupervisor, list_output_devices};

/// Strips userinfo, query strings, and fragments from a URL before including it in errors.
pub(crate) fn redact_url_for_error(raw: &str) -> String {
    if let Ok(url) = url::Url::parse(raw) {
        if let Some(host) = url.host_str() {
            return if let Some(port) = url.port() {
                format!("{}://{}:{}{}", url.scheme(), host, port, url.path())
            } else {
                format!("{}://{}{}", url.scheme(), host, url.path())
            };
        }
        return url.path().to_string();
    }
    raw.split(['?', '#'])
        .next()
        .map(|base| {
            if let Some(scheme_end) = base.find("://") {
                let after_scheme = &base[scheme_end + 3..];
                let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
                let authority = &after_scheme[..authority_end];
                if let Some(at_pos) = authority.rfind('@') {
                    return format!("{}{}", &base[..scheme_end + 3], &after_scheme[at_pos + 1..]);
                }
            }
            base.to_string()
        })
        .unwrap_or_else(|| raw.to_string())
}

pub(crate) fn redact_error_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let idx = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => {
                out.push_str(rest);
                break;
            }
        };
        out.push_str(&rest[..idx]);
        let url_part = &rest[idx..];
        let end = url_part
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | ','))
            .unwrap_or(url_part.len());
        out.push_str(&redact_url_for_error(&url_part[..end]));
        rest = &url_part[end..];
    }
    out
}

pub(crate) fn redact_reqwest_error(err: &reqwest::Error) -> String {
    let mut msg = err.to_string();
    if let Some(url) = err.url() {
        let safe = redact_url_for_error(url.as_str());
        msg = msg.replace(url.as_str(), &safe);
    }
    redact_error_string(&msg)
}

const RING_SECONDS: usize = 4;
const CMD_QUEUE_CAPACITY: usize = 64;
const GARBAGE_QUEUE_CAPACITY: usize = 64;
const AUTO_LEVEL_CHANNEL_CAPACITY: usize = 64;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio device error: {0}")]
    Device(String),
    #[error("HLS error: {0}")]
    Hls(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("DRM stream cannot be played natively: {0}")]
    UnsupportedDrm(String),
    #[error("audio command queue full")]
    CommandQueueFull,
}

#[derive(Debug, Clone, Copy)]
pub struct EngineTelemetry {
    pub active_deck: DeckId,
    pub playing: bool,
    pub voice_playing: bool,
    pub crossfade_active: bool,
    pub crossfade_progress: f32,
    pub crossfade_in_position_secs: f64,
    pub active_position_secs: f64,
    pub active_deck_drained: bool,
    pub underruns: u64,
    pub output_frames: u64,
    pub stream_errors: u64,
    pub crossfades_completed: u64,
    pub preempt_swaps: u64,
    pub standby_rejected: u64,
    pub load_seq: u64,
    pub sample_rate: u32,
    pub peak_left: f32,
    pub peak_right: f32,
    pub rms_left: f32,
    pub rms_right: f32,
}

impl EngineTelemetry {
    pub fn from_shared(shared: &MixerSharedTelemetry, sample_rate: u32) -> Self {
        let crossfades_completed = shared.crossfades_completed.load(Ordering::Acquire);
        let crossfade_active = shared.crossfade_active.load(Ordering::Acquire);
        let frames = shared.active_frames_played.load(Ordering::Relaxed);
        let cf_in_frames = shared.crossfade_in_frames.load(Ordering::Relaxed);
        let sr = sample_rate.max(1);
        let active_deck = if shared.active_deck.load(Ordering::Relaxed) == 0 {
            DeckId::A
        } else {
            DeckId::B
        };
        let playing = shared.playing.load(Ordering::Relaxed);
        let voice_playing = shared.voice_playing.load(Ordering::Relaxed);
        let (peak_left, peak_right, rms_left, rms_right) = if playing || voice_playing {
            (
                clamp_finite(
                    f32::from_bits(shared.peak_left_bits.load(Ordering::Relaxed)),
                    0.0,
                    1.0,
                    0.0,
                ),
                clamp_finite(
                    f32::from_bits(shared.peak_right_bits.load(Ordering::Relaxed)),
                    0.0,
                    1.0,
                    0.0,
                ),
                clamp_finite(
                    f32::from_bits(shared.rms_left_bits.load(Ordering::Relaxed)),
                    0.0,
                    1.0,
                    0.0,
                ),
                clamp_finite(
                    f32::from_bits(shared.rms_right_bits.load(Ordering::Relaxed)),
                    0.0,
                    1.0,
                    0.0,
                ),
            )
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        Self {
            active_deck,
            playing,
            voice_playing,
            crossfade_active,
            crossfade_progress: f32::from_bits(
                shared.crossfade_progress_bits.load(Ordering::Relaxed),
            ),
            crossfade_in_position_secs: cf_in_frames as f64 / sr as f64,
            active_position_secs: frames as f64 / sr as f64,
            active_deck_drained: shared.active_deck_drained.load(Ordering::Relaxed),
            underruns: shared.underruns.load(Ordering::Relaxed),
            output_frames: shared.output_frames.load(Ordering::Relaxed),
            stream_errors: shared.stream_errors.load(Ordering::Relaxed),
            crossfades_completed,
            preempt_swaps: shared.preempt_swaps.load(Ordering::Relaxed),
            standby_rejected: shared.standby_rejected.load(Ordering::Relaxed),
            load_seq: shared.load_seq.load(Ordering::Relaxed),
            sample_rate: sr,
            peak_left,
            peak_right,
            rms_left,
            rms_right,
        }
    }
}

enum EngineOutput {
    Live(OutputSupervisor),
    #[cfg(test)]
    Headless { sample_rate: u32 },
}

impl EngineOutput {
    fn sample_rate(&self) -> u32 {
        match self {
            EngineOutput::Live(out) => out.sample_rate(),
            #[cfg(test)]
            EngineOutput::Headless { sample_rate } => *sample_rate,
        }
    }

    fn device_name(&self) -> String {
        match self {
            EngineOutput::Live(out) => out.device_name(),
            #[cfg(test)]
            EngineOutput::Headless { .. } => "Headless Test Output".to_string(),
        }
    }
}

enum RetireWhen {
    CrossfadeCompleted {
        deck: DeckId,
        target: u64,
        reject_target: u64,
    },
    PreemptCompleted {
        deck: DeckId,
        target: u64,
        reject_target: u64,
    },
}

struct RetiringDecoder {
    handle: Option<DecoderHandle>,
    when: RetireWhen,
}

pub struct AudioEngine {
    rt_handle: tokio::runtime::Handle,
    http: Client,
    output: EngineOutput,
    cmd_tx: Arc<Mutex<Producer<MixerCommand>>>,
    garbage_rx: Consumer<Consumer<f32>>,
    auto_level_tx: mpsc::SyncSender<AutoLevelReport>,
    auto_level_rx: mpsc::Receiver<AutoLevelReport>,
    auto_level_enabled: Arc<AtomicBool>,
    auto_level_target_lufs_bits: Arc<AtomicU32>,
    deck_a_level: Arc<Mutex<Option<(u64, AutoLevelStats, bool)>>>,
    deck_b_level: Arc<Mutex<Option<(u64, AutoLevelStats, bool)>>>,
    telemetry: Arc<MixerSharedTelemetry>,
    deck_a: Option<DecoderHandle>,
    deck_b: Option<DecoderHandle>,
    standby_deck: Option<DeckId>,
    logical_active_deck: DeckId,
    next_deck_gen: u64,
    retiring_decoders: Vec<RetiringDecoder>,
    detached_joins: Vec<std::thread::JoinHandle<Result<DecodeReport, AudioError>>>,
}

impl AudioEngine {
    pub fn start(
        rt_handle: tokio::runtime::Handle,
        http: Client,
        initial_volume: f32,
        muted: bool,
        preferred_device: Option<String>,
    ) -> Result<Self, AudioError> {
        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) = mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();

        let mixer = DualDeckMixer::new(
            48_000,
            2,
            initial_volume,
            muted,
            cmd_rx,
            garbage_tx,
            Arc::clone(&telemetry),
        );
        let output = OutputSupervisor::start(mixer, preferred_device, Arc::clone(&telemetry))?;
        Ok(Self {
            rt_handle,
            http,
            output: EngineOutput::Live(output),
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(true)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry,
            deck_a: None,
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        })
    }

    pub fn drain_auto_level_reports(&self) -> Vec<AutoLevelReport> {
        let mut out = Vec::new();
        while let Ok(report) = self.auto_level_rx.try_recv() {
            out.push(report);
        }
        out
    }

    fn auto_level_target_lufs(&self) -> f32 {
        clamp_finite(
            f32::from_bits(self.auto_level_target_lufs_bits.load(Ordering::Relaxed)),
            -23.0,
            -8.0,
            DEFAULT_TARGET_LUFS,
        )
    }

    fn deck_level_slot(&self, deck: DeckId) -> &Arc<Mutex<Option<(u64, AutoLevelStats, bool)>>> {
        match deck {
            DeckId::A => &self.deck_a_level,
            DeckId::B => &self.deck_b_level,
        }
    }

    fn reapply_deck_auto_levels(&self, ramp_ms: u32) -> Result<(), AudioError> {
        let enabled = self.auto_level_enabled.load(Ordering::Acquire);
        let target = self.auto_level_target_lufs();
        for deck in [DeckId::A, DeckId::B] {
            if enabled {
                if let Some((generation, stats, is_complete)) =
                    self.deck_level_slot(deck).lock().ok().and_then(|g| *g)
                {
                    let gain = if is_complete {
                        compute_auto_level_gain(&stats, target)
                    } else {
                        compute_provisional_auto_level_gain(&stats, target)
                    };
                    self.send_cmd(MixerCommand::SetDeckAutoLevelGain {
                        deck,
                        generation,
                        gain,
                        ramp_ms,
                    })?;
                }
            } else {
                self.send_cmd(MixerCommand::SetDeckAutoLevelGain {
                    deck,
                    generation: 0,
                    gain: 1.0,
                    ramp_ms,
                })?;
            }
        }
        Ok(())
    }

    pub fn set_auto_level_enabled(&self, enabled: bool) -> Result<(), AudioError> {
        self.auto_level_enabled.store(enabled, Ordering::Release);
        self.reapply_deck_auto_levels(180)
    }

    pub fn set_auto_level_target_lufs(&self, target_lufs: f32) -> Result<(), AudioError> {
        let clean = clamp_finite(target_lufs, -23.0, -8.0, DEFAULT_TARGET_LUFS);
        self.auto_level_target_lufs_bits
            .store(clean.to_bits(), Ordering::Relaxed);
        if self.auto_level_enabled.load(Ordering::Acquire) {
            self.reapply_deck_auto_levels(180)
        } else {
            Ok(())
        }
    }

    pub fn active_deck_auto_level(&self) -> Option<(AutoLevelStats, bool)> {
        self.deck_level_slot(self.logical_active_deck)
            .lock()
            .ok()
            .and_then(|g| g.map(|(_, s, c)| (s, c)))
    }

    pub fn device_name(&self) -> String {
        self.output.device_name()
    }

    pub fn sample_rate(&self) -> u32 {
        self.output.sample_rate()
    }

    pub fn ring_capacity_samples(&self) -> usize {
        self.output.sample_rate() as usize * 2 * RING_SECONDS
    }

    /// Drops retired `rtrb::Consumer<f32>` buffers on the control thread so the audio callback never frees heap memory,
    /// stops outgoing decoders whose transition completed, and restores active decoders if a standby swap was rejected.
    pub fn reap_retired_consumers(&mut self) {
        while let Ok(retired) = self.garbage_rx.pop() {
            drop(retired);
        }
        let xfades = self.telemetry.crossfades_completed.load(Ordering::Relaxed);
        let preempts = self.telemetry.preempt_swaps.load(Ordering::Relaxed);
        let rejected = self.telemetry.standby_rejected.load(Ordering::Relaxed);
        let mut to_stop = Vec::new();
        let mut to_restore = Vec::new();
        let mut remaining = Vec::new();
        for ret in self.retiring_decoders.drain(..) {
            let (deck, completed, was_rejected) = match ret.when {
                RetireWhen::CrossfadeCompleted {
                    deck,
                    target,
                    reject_target,
                } => (deck, xfades >= target, rejected >= reject_target),
                RetireWhen::PreemptCompleted {
                    deck,
                    target,
                    reject_target,
                } => (deck, preempts >= target, rejected >= reject_target),
            };
            if completed {
                if let Some(h) = ret.handle {
                    to_stop.push(h);
                }
            } else if was_rejected {
                to_restore.push((deck, ret.handle));
            } else {
                remaining.push(ret);
            }
        }
        self.retiring_decoders = remaining;
        for h in to_stop {
            self.stop_and_track_decoder(h);
        }
        for (deck, maybe_handle) in to_restore {
            let slot = match deck {
                DeckId::A => &mut self.deck_a,
                DeckId::B => &mut self.deck_b,
            };
            if slot.is_none() {
                *slot = maybe_handle;
                self.logical_active_deck = deck;
            } else if let Some(h) = maybe_handle {
                self.stop_and_track_decoder(h);
            }
        }
        self.reap_detached_joins();
    }

    fn stop_and_track_decoder(&mut self, mut h: DecoderHandle) {
        h.signal_stop();
        if let Some(j) = h.join.take() {
            if j.is_finished() {
                let _ = j.join();
            } else if self.detached_joins.len() < 32 {
                self.detached_joins.push(j);
            }
        }
    }

    fn reap_detached_joins(&mut self) {
        let mut i = 0;
        while i < self.detached_joins.len() {
            if self.detached_joins[i].is_finished() {
                let j = self.detached_joins.swap_remove(i);
                let _ = j.join();
            } else {
                i += 1;
            }
        }
    }

    pub fn active_deck(&self) -> DeckId {
        if self.telemetry.active_deck.load(Ordering::Relaxed) == 0 {
            DeckId::A
        } else {
            DeckId::B
        }
    }

    pub fn standby_deck_id(&self) -> DeckId {
        Self::other_deck(self.logical_active_deck)
    }

    #[inline]
    fn other_deck(deck: DeckId) -> DeckId {
        match deck {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        }
    }

    fn deck_handle(&self, deck: DeckId) -> Option<&DecoderHandle> {
        match deck {
            DeckId::A => self.deck_a.as_ref(),
            DeckId::B => self.deck_b.as_ref(),
        }
    }

    fn take_deck_handle(&mut self, deck: DeckId) -> Option<DecoderHandle> {
        match deck {
            DeckId::A => self.deck_a.take(),
            DeckId::B => self.deck_b.take(),
        }
    }

    pub fn has_standby_decoder(&self) -> bool {
        let Some(deck) = self.standby_deck else {
            return false;
        };
        let Some(h) = self.deck_handle(deck) else {
            return false;
        };
        if h.is_failed() || h.is_stopped() {
            return false;
        }
        if h.is_eof() && h.played_frames_hint.load(Ordering::Relaxed) == 0 {
            return false;
        }
        true
    }

    pub fn active_decoder_eof(&self) -> bool {
        self.deck_handle(self.logical_active_deck)
            .is_some_and(DecoderHandle::is_eof)
    }

    pub fn active_decoder_failed(&self) -> Option<String> {
        self.deck_handle(self.logical_active_deck)
            .and_then(DecoderHandle::failed_reason)
    }

    pub fn clear_standby(&mut self) {
        self.reap_retired_consumers();
        if let Some(deck) = self.standby_deck.take()
            && deck != self.logical_active_deck
        {
            if let Some(prev) = self.take_deck_handle(deck) {
                prev.signal_stop();
            }
            if let Ok(mut g) = self.deck_level_slot(deck).lock() {
                *g = None;
            }
            let _ = self.send_cmd(MixerCommand::ClearDeck(deck));
        }
    }

    fn send_cmd(&self, cmd: MixerCommand) -> Result<(), AudioError> {
        let mut tx = self
            .cmd_tx
            .lock()
            .map_err(|_| AudioError::Device("command mutex poisoned".to_string()))?;
        tx.push(cmd).map_err(|_| AudioError::CommandQueueFull)
    }

    fn replace_decoder(&mut self, deck: DeckId, handle: DecoderHandle) {
        let old = match deck {
            DeckId::A => self.deck_a.replace(handle),
            DeckId::B => self.deck_b.replace(handle),
        };
        if let Some(prev) = old {
            self.stop_and_track_decoder(prev);
        }
    }

    fn stop_retiring_decoders(&mut self) {
        let retiring: Vec<RetiringDecoder> = self.retiring_decoders.drain(..).collect();
        for ret in retiring {
            if let Some(h) = ret.handle {
                self.stop_and_track_decoder(h);
            }
        }
    }

    pub fn load_active(
        &mut self,
        track_id: u64,
        source: AudioSource,
        auto_level_stats: Option<&AutoLevelStats>,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        {
            let tx = self
                .cmd_tx
                .lock()
                .map_err(|_| AudioError::Device("command mutex poisoned".to_string()))?;
            if tx.slots() < 2 {
                return Err(AudioError::CommandQueueFull);
            }
        }
        let target_deck = self.logical_active_deck;
        let other_deck = Self::other_deck(target_deck);
        let generation = self.next_deck_gen.wrapping_add(1);
        let target_lufs = self.auto_level_target_lufs();
        let al_enabled = self.auto_level_enabled.load(Ordering::Acquire);
        let gain = if al_enabled {
            auto_level_stats
                .map(|s| compute_auto_level_gain(s, target_lufs))
                .unwrap_or(1.0)
        } else {
            1.0
        };
        let cap = self.ring_capacity_samples();
        let (prod, cons) = RingBuffer::<f32>::new(cap);

        {
            let mut tx = self
                .cmd_tx
                .lock()
                .map_err(|_| AudioError::Device("command mutex poisoned".to_string()))?;
            if tx.slots() < 2 {
                return Err(AudioError::CommandQueueFull);
            }
            tx.push(MixerCommand::ClearDeck(other_deck))
                .map_err(|_| AudioError::CommandQueueFull)?;
            tx.push(MixerCommand::LoadDeck {
                deck: target_deck,
                consumer: cons,
                auto_level_gain: gain,
                make_active: true,
                generation,
            })
            .map_err(|_| AudioError::CommandQueueFull)?;
        }

        if let Ok(mut g) = self.deck_level_slot(target_deck).lock() {
            *g = auto_level_stats.map(|s| (generation, *s, true));
        }
        if let Ok(mut g) = self.deck_level_slot(other_deck).lock() {
            *g = None;
        }

        let cmd_tx_seek = Arc::clone(&self.cmd_tx);
        let cmd_tx_live = Arc::clone(&self.cmd_tx);
        let deck_level_live = Arc::clone(self.deck_level_slot(target_deck));
        let al_tx = self.auto_level_tx.clone();
        let live_cfg = LiveAutoLevelConfig {
            enabled: Arc::clone(&self.auto_level_enabled),
            target_lufs_bits: Arc::clone(&self.auto_level_target_lufs_bits),
            is_uncached: auto_level_stats.is_none(),
            prebuffer_secs: 1.5,
            prebuffer_timeout: Duration::from_millis(250),
            on_live_update: Box::new(move |stats, live_gain, ramp_ms, send_gain| {
                if let Ok(mut g) = deck_level_live.lock() {
                    let can_update = match *g {
                        None => true,
                        Some((cur_gen, _, cur_complete)) => cur_gen == generation && !cur_complete,
                    };
                    if can_update {
                        *g = Some((generation, stats, false));
                    }
                }
                if send_gain && let Ok(mut tx) = cmd_tx_live.lock() {
                    let _ = tx.push(MixerCommand::SetDeckAutoLevelGain {
                        deck: target_deck,
                        generation,
                        gain: live_gain,
                        ramp_ms,
                    });
                }
            }),
        };
        let handle = spawn_decoder_worker_with_live(
            self.rt_handle.clone(),
            self.http.clone(),
            track_id,
            source,
            self.output.sample_rate(),
            cap,
            prod,
            Box::new(move |new_cons| {
                if let Ok(mut tx) = cmd_tx_seek.lock() {
                    let _ = tx.push(MixerCommand::SwapDeckConsumer {
                        deck: target_deck,
                        consumer: new_cons,
                        generation,
                    });
                }
            }),
            Some(Box::new(move |report| {
                let _ = al_tx.try_send(report);
            })),
            Some(live_cfg),
        );

        self.next_deck_gen = generation;
        self.stop_retiring_decoders();
        self.replace_decoder(target_deck, handle);
        if let Some(stale) = self.take_deck_handle(other_deck) {
            self.stop_and_track_decoder(stale);
        }
        self.standby_deck = None;
        self.logical_active_deck = target_deck;
        Ok(())
    }

    pub fn preload_standby(
        &mut self,
        track_id: u64,
        source: AudioSource,
        auto_level_stats: Option<&AutoLevelStats>,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        ensure_no_transition_active(
            self.telemetry.crossfade_active.load(Ordering::Relaxed),
            !self.retiring_decoders.is_empty(),
        )?;
        {
            let tx = self
                .cmd_tx
                .lock()
                .map_err(|_| AudioError::Device("command mutex poisoned".to_string()))?;
            if tx.slots() < 1 {
                return Err(AudioError::CommandQueueFull);
            }
        }
        let target_deck = Self::other_deck(self.logical_active_deck);
        let generation = self.next_deck_gen.wrapping_add(1);
        let target_lufs = self.auto_level_target_lufs();
        let al_enabled = self.auto_level_enabled.load(Ordering::Acquire);
        let gain = if al_enabled {
            auto_level_stats
                .map(|s| compute_auto_level_gain(s, target_lufs))
                .unwrap_or(1.0)
        } else {
            1.0
        };
        let cap = self.ring_capacity_samples();
        let (prod, cons) = RingBuffer::<f32>::new(cap);

        self.send_cmd(MixerCommand::LoadDeck {
            deck: target_deck,
            consumer: cons,
            auto_level_gain: gain,
            make_active: false,
            generation,
        })?;

        if let Ok(mut g) = self.deck_level_slot(target_deck).lock() {
            *g = auto_level_stats.map(|s| (generation, *s, true));
        }

        let cmd_tx_seek = Arc::clone(&self.cmd_tx);
        let cmd_tx_live = Arc::clone(&self.cmd_tx);
        let deck_level_live = Arc::clone(self.deck_level_slot(target_deck));
        let al_tx = self.auto_level_tx.clone();
        let live_cfg = LiveAutoLevelConfig {
            enabled: Arc::clone(&self.auto_level_enabled),
            target_lufs_bits: Arc::clone(&self.auto_level_target_lufs_bits),
            is_uncached: auto_level_stats.is_none(),
            prebuffer_secs: 3.0,
            prebuffer_timeout: Duration::from_millis(1500),
            on_live_update: Box::new(move |stats, live_gain, ramp_ms, send_gain| {
                if let Ok(mut g) = deck_level_live.lock() {
                    let can_update = match *g {
                        None => true,
                        Some((cur_gen, _, cur_complete)) => cur_gen == generation && !cur_complete,
                    };
                    if can_update {
                        *g = Some((generation, stats, false));
                    }
                }
                if send_gain && let Ok(mut tx) = cmd_tx_live.lock() {
                    let _ = tx.push(MixerCommand::SetDeckAutoLevelGain {
                        deck: target_deck,
                        generation,
                        gain: live_gain,
                        ramp_ms,
                    });
                }
            }),
        };
        let handle = spawn_decoder_worker_with_live(
            self.rt_handle.clone(),
            self.http.clone(),
            track_id,
            source,
            self.output.sample_rate(),
            cap,
            prod,
            Box::new(move |new_cons| {
                if let Ok(mut tx) = cmd_tx_seek.lock() {
                    let _ = tx.push(MixerCommand::SwapDeckConsumer {
                        deck: target_deck,
                        consumer: new_cons,
                        generation,
                    });
                }
            }),
            Some(Box::new(move |report| {
                let _ = al_tx.try_send(report);
            })),
            Some(live_cfg),
        );

        self.next_deck_gen = generation;
        self.replace_decoder(target_deck, handle);
        self.standby_deck = Some(target_deck);
        Ok(())
    }

    pub fn start_crossfade_with_fx(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
        fx: TransitionDspFx,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        if !self.has_standby_decoder() {
            return Ok(());
        }
        let baseline_xfades = self.telemetry.crossfades_completed.load(Ordering::Relaxed);
        let baseline_rejected = self.telemetry.standby_rejected.load(Ordering::Relaxed);
        let old_active = self.logical_active_deck;
        self.send_cmd(MixerCommand::StartCrossfade {
            duration_secs,
            curve,
            fx,
        })?;
        self.stop_retiring_decoders();
        let h = self.take_deck_handle(old_active);
        self.retiring_decoders.push(RetiringDecoder {
            handle: h,
            when: RetireWhen::CrossfadeCompleted {
                deck: old_active,
                target: baseline_xfades + 1,
                reject_target: baseline_rejected + 1,
            },
        });
        self.logical_active_deck = Self::other_deck(old_active);
        self.standby_deck = None;
        Ok(())
    }

    pub fn start_crossfade(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
    ) -> Result<(), AudioError> {
        self.start_crossfade_with_fx(duration_secs, curve, TransitionDspFx::GainOnly)
    }

    pub fn start_fade_out(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        let res = self.send_cmd(MixerCommand::StartFadeOut {
            duration_secs,
            curve,
        });
        if res.is_ok() {
            if let Some(standby) = self.standby_deck.take()
                && let Some(h) = self.take_deck_handle(standby)
            {
                self.stop_and_track_decoder(h);
            }
            self.stop_retiring_decoders();
        }
        res
    }

    /// Instant swap to warm standby deck with curve-shaped fade-in (for DRM -> Native crossfade).
    pub fn preempt_to_standby_with_fade_in(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        if !self.has_standby_decoder() {
            return Ok(());
        }
        let old_active = self.logical_active_deck;
        self.send_cmd(MixerCommand::PreemptToStandbyWithFadeIn {
            duration_secs,
            curve,
        })?;
        self.stop_retiring_decoders();
        if let Some(h) = self.take_deck_handle(old_active) {
            h.signal_stop();
        }
        self.logical_active_deck = Self::other_deck(old_active);
        self.standby_deck = None;
        Ok(())
    }

    /// Instant manual skip to warm standby deck with 5 ms anti-click micro-fade (< 50 ms perceived latency).
    pub fn preempt_to_standby(&mut self) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        if !self.has_standby_decoder() {
            return Ok(());
        }
        let baseline_preempts = self.telemetry.preempt_swaps.load(Ordering::Relaxed);
        let baseline_rejected = self.telemetry.standby_rejected.load(Ordering::Relaxed);
        let old_active = self.logical_active_deck;
        self.send_cmd(MixerCommand::PreemptToStandby)?;
        self.stop_retiring_decoders();
        let h = self.take_deck_handle(old_active);
        self.retiring_decoders.push(RetiringDecoder {
            handle: h,
            when: RetireWhen::PreemptCompleted {
                deck: old_active,
                target: baseline_preempts + 1,
                reject_target: baseline_rejected + 1,
            },
        });
        self.logical_active_deck = Self::other_deck(old_active);
        self.standby_deck = None;
        Ok(())
    }

    pub fn pause(&self) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::Pause)
    }

    pub fn resume(&self) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::Resume)
    }

    /// Attempts to seek the logical active decoder. Returns `Ok(false)` (leaving `master_ramp` untouched)
    /// when no live decoder is available or the target is non-finite.
    pub fn try_seek(&self, target_secs: f64) -> Result<bool, AudioError> {
        if !target_secs.is_finite() {
            return Ok(false);
        }
        let Some(h) = self.deck_handle(self.logical_active_deck) else {
            return Ok(false);
        };
        if h.state.load(Ordering::Acquire) != DecoderState::Running as u8
            || h.stop_flag.load(Ordering::Acquire)
        {
            return Ok(false);
        }
        // Enqueue `BeginSeekFade` BEFORE `request_seek` so a fast seek's `SwapDeckConsumer`
        // can never land ahead of `BeginSeekFade` in the mixer command queue.
        self.send_cmd(MixerCommand::BeginSeekFade)?;
        if !h.request_seek(target_secs.max(0.0)) {
            let _ = self.send_cmd(MixerCommand::CancelSeekFade);
            return Ok(false);
        }
        Ok(true)
    }

    pub fn seek(&self, target_secs: f64) -> Result<(), AudioError> {
        self.try_seek(target_secs).map(|_| ())
    }

    pub fn cancel_seek_fade(&self) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::CancelSeekFade)
    }

    pub fn set_volume(&self, volume: f32) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::SetVolume(volume))
    }

    pub fn set_muted(&self, muted: bool) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::SetMuted(muted))
    }

    pub fn set_eq(&self, settings: &EqSettings) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::SetEq {
            enabled: settings.enabled,
            bands_db: settings.bands_db,
        })
    }

    pub fn set_playback_speed(&self, speed: f32) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::SetPlaybackSpeed(speed))
    }

    pub fn set_reverb(&self, mix: f32, room: f32) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::SetReverb { mix, room })
    }

    /// Plays a mono DJ voice clip over the output bus while smoothly ducking active music.
    pub fn play_voice_overlay(
        &mut self,
        mono_samples: &[f32],
        src_sample_rate: u32,
        voice_gain: f32,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        if mono_samples.is_empty() {
            return Ok(());
        }
        let dst_sr = self.output.sample_rate().max(8_000);
        let src_sr = src_sample_rate.max(8_000);
        let resampled: std::borrow::Cow<'_, [f32]> = if src_sr == dst_sr {
            std::borrow::Cow::Borrowed(mono_samples)
        } else {
            let ratio = src_sr as f64 / dst_sr as f64;
            let out_len = ((mono_samples.len() as f64 / ratio).ceil() as usize).max(1);
            let mut out = Vec::with_capacity(out_len);
            for i in 0..out_len {
                let pos = i as f64 * ratio;
                let idx = pos.floor() as usize;
                if idx + 1 < mono_samples.len() {
                    let frac = (pos - idx as f64) as f32;
                    out.push(mono_samples[idx] * (1.0 - frac) + mono_samples[idx + 1] * frac);
                } else {
                    out.push(*mono_samples.last().unwrap_or(&0.0));
                }
            }
            std::borrow::Cow::Owned(out)
        };
        let (mut prod, cons) = RingBuffer::<f32>::new(resampled.len().max(64));
        if let Ok(mut chunk) = prod.write_chunk(resampled.len()) {
            let (s1, s2) = chunk.as_mut_slices();
            s1.copy_from_slice(&resampled[..s1.len()]);
            if !s2.is_empty() {
                s2.copy_from_slice(&resampled[s1.len()..]);
            }
            chunk.commit_all();
        }
        self.send_cmd(MixerCommand::PlayVoiceOverlay {
            consumer: cons,
            voice_gain: clamp_finite(voice_gain, 0.0, 2.0, 0.95),
            duck_gain: 0.24,
            attack_secs: 0.24,
            release_secs: 0.44,
        })
    }

    pub fn cancel_voice_overlay(&mut self) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        self.send_cmd(MixerCommand::CancelVoiceOverlay)
    }

    pub fn set_voice_gain(&self, voice_gain: f32) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::SetVoiceGain(voice_gain))
    }

    pub fn telemetry(&self) -> EngineTelemetry {
        EngineTelemetry::from_shared(&self.telemetry, self.output.sample_rate())
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop_retiring_decoders();
        if let Some(h) = self.deck_a.take() {
            self.stop_and_track_decoder(h);
        }
        if let Some(h) = self.deck_b.take() {
            self.stop_and_track_decoder(h);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while !self.detached_joins.is_empty() && std::time::Instant::now() < deadline {
            self.reap_detached_joins();
            if !self.detached_joins.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        self.reap_retired_consumers();
    }
}

fn ensure_no_transition_active(
    crossfade_active: bool,
    transition_pending: bool,
) -> Result<(), AudioError> {
    if crossfade_active || transition_pending {
        return Err(AudioError::Device(
            "transition active; defer standby preload".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn preload_guard_rejects_when_transition_active() {
        assert!(ensure_no_transition_active(false, false).is_ok());
        assert!(ensure_no_transition_active(true, false).is_err());
        assert!(ensure_no_transition_active(false, true).is_err());
    }

    #[test]
    fn redact_url_for_error_strips_userinfo_in_unparseable_url() {
        assert_eq!(
            redact_url_for_error("https://alice:secret@bad host/stream?token=123#frag"),
            "https://bad host/stream"
        );
        assert_eq!(
            redact_url_for_error("https://user:pw@bad host"),
            "https://bad host"
        );
    }

    #[test]
    fn engine_telemetry_exposes_clamped_peak_and_rms_and_zeros_when_paused() {
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(16);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(16);
        let shared = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(48_000, 2, 1.0, false, cmd_rx, garbage_tx, Arc::clone(&shared));

        // Feed stereo DC after micro-fade so expected post-soft-clip peak == RMS.
        let (mut prod, cons) = RingBuffer::<f32>::new(4_096);
        for _ in 0..1_024 {
            prod.push(0.6).unwrap();
            prod.push(-0.3).unwrap();
        }
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: cons,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();

        let mut warmup = vec![0.0_f32; 400 * 2];
        mixer.render_stereo_f32(&mut warmup);
        let mut block = vec![0.0_f32; 256 * 2];
        mixer.render_stereo_f32(&mut block);

        let tel = EngineTelemetry::from_shared(&shared, 48_000);
        assert!(tel.playing);
        assert!((tel.peak_left - 0.6).abs() < 1e-4, "peak_left={}", tel.peak_left);
        assert!((tel.peak_right - 0.3).abs() < 1e-4, "peak_right={}", tel.peak_right);
        assert!((tel.rms_left - 0.6).abs() < 1e-4, "rms_left={}", tel.rms_left);
        assert!((tel.rms_right - 0.3).abs() < 1e-4, "rms_right={}", tel.rms_right);

        // Non-finite or out-of-range bits are sanitized/clamped into 0.0..=1.0.
        shared.peak_left_bits.store(f32::NAN.to_bits(), Ordering::Relaxed);
        shared.peak_right_bits.store(2.5_f32.to_bits(), Ordering::Relaxed);
        shared.rms_left_bits.store((-0.5_f32).to_bits(), Ordering::Relaxed);
        shared.rms_right_bits.store(f32::INFINITY.to_bits(), Ordering::Relaxed);
        let clamped = EngineTelemetry::from_shared(&shared, 48_000);
        assert_eq!(clamped.peak_left, 0.0);
        assert_eq!(clamped.peak_right, 1.0);
        assert_eq!(clamped.rms_left, 0.0);
        assert_eq!(clamped.rms_right, 0.0);

        // Paused resets EngineTelemetry levels to 0.0.
        cmd_tx.push(MixerCommand::Pause).unwrap();
        mixer.render_stereo_f32(&mut block);
        let paused = EngineTelemetry::from_shared(&shared, 48_000);
        assert!(!paused.playing);
        assert_eq!(paused.peak_left, 0.0);
        assert_eq!(paused.peak_right, 0.0);
        assert_eq!(paused.rms_left, 0.0);
        assert_eq!(paused.rms_right, 0.0);
    }

    #[test]
    fn preempt_with_fade_in_then_immediate_preload_places_c_on_deck_a_and_preserves_b() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) = mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(
            48_000,
            2,
            1.0,
            false,
            cmd_rx,
            garbage_tx,
            Arc::clone(&telemetry),
        );
        let mut engine = AudioEngine {
            rt_handle: rt.handle().clone(),
            http: Client::new(),
            output: EngineOutput::Headless {
                sample_rate: 48_000,
            },
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(false)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry: Arc::clone(&telemetry),
            deck_a: None,
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        };

        let make_const_source = |val: f32| AudioSource::SyntheticPcm {
            sample_rate: 48_000,
            samples_stereo: vec![val; 48_000 * 2],
        };

        // Load A (0.2), preload B (0.5), preempt to B with fade-in, then IMMEDIATELY preload C (0.8) before rendering!
        engine.load_active(1, make_const_source(0.2), None).unwrap();
        engine
            .preload_standby(2, make_const_source(0.5), None)
            .unwrap();
        engine
            .preempt_to_standby_with_fade_in(0.05, CrossfadeCurve::Smooth)
            .unwrap();
        engine
            .preload_standby(3, make_const_source(0.8), None)
            .unwrap();

        assert_eq!(engine.logical_active_deck, DeckId::B);
        assert_eq!(engine.standby_deck, Some(DeckId::A));
        assert!(engine.has_standby_decoder());

        // Wait briefly for synthetic decoders to populate ringbuffers.
        std::thread::sleep(std::time::Duration::from_millis(50));

        // Now render past the 50 ms fade-in: B (0.5) MUST be playing on Deck B uninterrupted!
        let mut buf = vec![0.0_f32; 4_800 * 2];
        mixer.render_stereo_f32(&mut buf);
        let tel = engine.telemetry();
        assert_eq!(tel.active_deck, DeckId::B);
        assert_eq!(tel.load_seq, 1);
        let tail_avg: f32 =
            buf[buf.len() - 400..].iter().sum::<f32>() / 400.0;
        assert!(
            (tail_avg - 0.5).abs() < 0.05,
            "expected Deck B (0.5) uninterrupted, got tail_avg={tail_avg}"
        );

        // Preempting again swaps to C (0.8) which landed on Deck A!
        engine.preempt_to_standby().unwrap();
        let mut skip_buf = vec![0.0_f32; 1_024 * 2];
        mixer.render_stereo_f32(&mut skip_buf);
        assert_eq!(engine.telemetry().active_deck, DeckId::A);
        let c_tail: f32 =
            skip_buf[skip_buf.len() - 400..].iter().sum::<f32>() / 400.0;
        assert!(
            (c_tail - 0.8).abs() < 0.05,
            "expected Deck A to hold track C (0.8), got c_tail={c_tail}"
        );
    }

    #[test]
    fn try_seek_returns_false_after_eof_without_muting_master_ramp() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) = mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(
            48_000,
            2,
            1.0,
            false,
            cmd_rx,
            garbage_tx,
            Arc::clone(&telemetry),
        );
        let mut engine = AudioEngine {
            rt_handle: rt.handle().clone(),
            http: Client::new(),
            output: EngineOutput::Headless {
                sample_rate: 48_000,
            },
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(true)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry: Arc::clone(&telemetry),
            deck_a: None,
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        };

        // Short 4,800-frame (100 ms) track reaches EOF cleanly while exceeding the 45 ms EOF fade.
        engine
            .load_active(
                10,
                AudioSource::SyntheticPcm {
                    sample_rate: 48_000,
                    samples_stereo: vec![0.4; 4_800 * 2],
                },
                None,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !engine.active_decoder_eof() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(engine.active_decoder_eof());
        let mut warmup = vec![0.0_f32; 500 * 2];
        mixer.render_stereo_f32(&mut warmup);
        assert!(!engine.try_seek(0.0).unwrap());

        // Render next 1,000 frames -> must remain full amplitude (BeginSeekFade was NOT sent!).
        let mut buf = vec![0.0_f32; 1_000 * 2];
        mixer.render_stereo_f32(&mut buf);
        let tail_avg: f32 = buf[buf.len() - 400..].iter().sum::<f32>() / 400.0;
        assert!(
            tail_avg > 0.35,
            "expected unmuted output after rejected try_seek, got tail_avg={tail_avg}"
        );
    }

    #[test]
    fn try_seek_enqueues_begin_seek_fade_before_request_seek_and_cancels_on_failure() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (cmd_tx, mut cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (_garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) =
            mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();

        let (dec_tx, dec_rx) = mpsc::channel();
        drop(dec_rx); // Simulate decoder thread exiting after state check but before send.
        let dead_running = DecoderHandle::new_for_test(dec_tx, DecoderState::Running);
        let engine = AudioEngine {
            rt_handle: rt.handle().clone(),
            http: Client::new(),
            output: EngineOutput::Headless {
                sample_rate: 48_000,
            },
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(true)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry,
            deck_a: Some(dead_running),
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        };

        assert!(!engine.try_seek(5.0).unwrap());
        assert!(matches!(cmd_rx.pop(), Ok(MixerCommand::BeginSeekFade)));
        assert!(matches!(cmd_rx.pop(), Ok(MixerCommand::CancelSeekFade)));
        assert!(cmd_rx.pop().is_err());

        // Also verify successful seek enqueues BeginSeekFade before request_seek sends Seek.
        let (dec_tx2, dec_rx2) = mpsc::channel();
        let live_handle = DecoderHandle::new_for_test(dec_tx2, DecoderState::Running);
        let mut engine2 = engine;
        engine2.deck_a = Some(live_handle);
        assert!(engine2.try_seek(12.0).unwrap());
        assert!(matches!(cmd_rx.pop(), Ok(MixerCommand::BeginSeekFade)));
        assert!(matches!(
            dec_rx2.try_recv(),
            Ok(DecoderCommand::Seek {
                target_secs,
                seq: 1
            }) if (target_secs - 12.0).abs() < 1e-6
        ));
    }

    #[test]
    fn manual_preempt_blocks_immediate_preload_until_swap_finishes() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) = mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(
            48_000,
            2,
            1.0,
            false,
            cmd_rx,
            garbage_tx,
            Arc::clone(&telemetry),
        );
        let mut engine = AudioEngine {
            rt_handle: rt.handle().clone(),
            http: Client::new(),
            output: EngineOutput::Headless {
                sample_rate: 48_000,
            },
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(true)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry: Arc::clone(&telemetry),
            deck_a: None,
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        };

        let src = |v: f32| AudioSource::SyntheticPcm {
            sample_rate: 48_000,
            samples_stereo: vec![v; 48_000 * 2],
        };
        engine.load_active(1, src(0.2), None).unwrap();
        engine.preload_standby(2, src(0.6), None).unwrap();
        engine.preempt_to_standby().unwrap();

        // Immediate preload before the 5 ms preempt micro-fade finishes MUST be rejected without mutating state.
        let err = engine.preload_standby(3, src(0.9), None);
        assert!(err.is_err(), "expected defer error while preempt is pending");
        assert!(!engine.has_standby_decoder());
        assert_eq!(engine.standby_deck, None);

        // Once the mixer renders past the 5 ms micro-fade, preempt completes and preload succeeds on Deck A.
        let mut buf = vec![0.0_f32; 512 * 2];
        mixer.render_stereo_f32(&mut buf);
        assert_eq!(engine.telemetry().preempt_swaps, 1);
        engine.preload_standby(3, src(0.9), None).unwrap();
        assert_eq!(engine.standby_deck, Some(DeckId::A));
        assert!(engine.has_standby_decoder());
    }

    #[test]
    fn rejected_standby_swap_increments_telemetry_and_restores_active_decoder_without_stopping() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) = mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(
            48_000,
            2,
            1.0,
            false,
            cmd_rx,
            garbage_tx,
            Arc::clone(&telemetry),
        );
        let mut engine = AudioEngine {
            rt_handle: rt.handle().clone(),
            http: Client::new(),
            output: EngineOutput::Headless {
                sample_rate: 48_000,
            },
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(true)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry: Arc::clone(&telemetry),
            deck_a: None,
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        };

        engine
            .load_active(
                1,
                AudioSource::SyntheticPcm {
                    sample_rate: 48_000,
                    samples_stereo: vec![0.4; 48_000 * 2],
                },
                None,
            )
            .unwrap();
        // Preload a standby whose producer drops immediately with 0 frames (simulates standby dying before swap).
        let (dead_prod, dead_cons) = RingBuffer::<f32>::new(16);
        drop(dead_prod);
        let (dummy_prod, _dummy_cons) = RingBuffer::<f32>::new(16);
        let dummy_handle = spawn_decoder_worker(
            rt.handle().clone(),
            Client::new(),
            2,
            AudioSource::SyntheticPcm {
                sample_rate: 48_000,
                samples_stereo: vec![0.8; 4_800 * 2],
            },
            48_000,
            16,
            dummy_prod,
            Box::new(|_| {}),
            None,
        );
        engine.deck_b = Some(dummy_handle);
        engine.standby_deck = Some(DeckId::B);
        engine
            .send_cmd(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: dead_cons,
                auto_level_gain: 1.0,
                make_active: false,
                generation: 99,
            })
            .unwrap();

        engine.preempt_to_standby().unwrap();
        let mut buf = vec![0.0_f32; 512 * 2];
        mixer.render_stereo_f32(&mut buf);

        assert_eq!(engine.telemetry().standby_rejected, 1);
        assert_eq!(engine.telemetry().preempt_swaps, 0);
        engine.reap_retired_consumers();
        assert_eq!(engine.logical_active_deck, DeckId::A);
        let active_h = engine.deck_a.as_ref().expect("Deck A handle restored");
        assert!(
            !active_h.stop_flag.load(Ordering::Acquire),
            "still-live active decoder must NOT be stopped on standby rejection"
        );
        assert!(engine.retiring_decoders.is_empty());
    }

    #[test]
    fn auto_level_preplay_toggle_and_target_switch_apply_immediately() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(CMD_QUEUE_CAPACITY);
        let (garbage_tx, garbage_rx) = RingBuffer::<Consumer<f32>>::new(GARBAGE_QUEUE_CAPACITY);
        let (auto_level_tx, auto_level_rx) =
            mpsc::sync_channel::<AutoLevelReport>(AUTO_LEVEL_CHANNEL_CAPACITY);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(
            48_000,
            2,
            1.0,
            false,
            cmd_rx,
            garbage_tx,
            Arc::clone(&telemetry),
        );
        let mut engine = AudioEngine {
            rt_handle: rt.handle().clone(),
            http: Client::new(),
            output: EngineOutput::Headless {
                sample_rate: 48_000,
            },
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            auto_level_enabled: Arc::new(AtomicBool::new(true)),
            auto_level_target_lufs_bits: Arc::new(AtomicU32::new(DEFAULT_TARGET_LUFS.to_bits())),
            deck_a_level: Arc::new(Mutex::new(None)),
            deck_b_level: Arc::new(Mutex::new(None)),
            telemetry: Arc::clone(&telemetry),
            deck_a: None,
            deck_b: None,
            standby_deck: None,
            logical_active_deck: DeckId::A,
            next_deck_gen: 0,
            retiring_decoders: Vec::new(),
            detached_joins: Vec::new(),
        };

        let sr = 48_000usize;
        let mut pcm = Vec::with_capacity(sr * 2 * 2);
        for i in 0..(sr * 2) {
            let s = 0.7 * (std::f32::consts::TAU * 1_000.0 * i as f32 / sr as f32).sin();
            pcm.push(s);
            pcm.push(s);
        }
        engine
            .load_active(
                1,
                AudioSource::SyntheticPcm {
                    sample_rate: 48_000,
                    samples_stereo: pcm,
                },
                None,
            )
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while (engine.active_deck_auto_level().is_none() || !engine.active_decoder_eof())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(engine.active_deck_auto_level().is_some());
        assert!(
            engine.active_decoder_eof(),
            "decoder must finish buffering 2s synthetic PCM into 4s ring before synchronous render"
        );

        let rms_of = |slice: &[f32]| -> f32 {
            let sum: f64 = slice.iter().map(|&v| (v as f64) * (v as f64)).sum();
            (sum / slice.len().max(1) as f64).sqrt() as f32
        };
        let raw_rms = 0.7 / std::f32::consts::SQRT_2;

        // First 512 frames: micro-fade finishes by frame 240; tail must already be attenuated (~-11 dB).
        let mut buf0 = vec![0.0_f32; 512 * 2];
        mixer.render_stereo_f32(&mut buf0);
        let rms_normal = rms_of(&buf0[256 * 2..]);
        assert!(
            rms_normal < raw_rms * 0.45 && rms_normal > raw_rms * 0.15,
            "expected pre-play attenuation from sample 0 (raw={raw_rms:.3}), got {rms_normal:.3}"
        );

        // Switching target from -14 to -11 LUFS raises output by ~+3 dB (~1.41x).
        engine.set_auto_level_target_lufs(-11.0).unwrap();
        let mut buf_loud = vec![0.0_f32; 12_000 * 2];
        mixer.render_stereo_f32(&mut buf_loud);
        let rms_loud = rms_of(&buf_loud[buf_loud.len() - 2_400 * 2..]);
        let ratio = rms_loud / rms_normal;
        assert!(
            (ratio - 1.41).abs() < 0.12,
            "expected ~+3 dB (1.41x) increase on -11 LUFS switch, got {ratio:.3}x"
        );

        // Disabling Auto-Level restores unity output immediately.
        engine.set_auto_level_enabled(false).unwrap();
        let mut buf_off = vec![0.0_f32; 12_000 * 2];
        mixer.render_stereo_f32(&mut buf_off);
        let rms_off = rms_of(&buf_off[buf_off.len() - 2_400 * 2..]);
        assert!(
            (rms_off - raw_rms).abs() < 0.03,
            "expected unity RMS ({raw_rms:.3}) when disabled, got {rms_off:.3}"
        );
        assert_eq!(
            engine.telemetry().underruns,
            0,
            "synchronous render must not starve the pre-buffered 2s ring"
        );
    }
}

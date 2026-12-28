pub mod decoder;
pub mod dsp;
pub mod hls;
pub mod mixer;
pub mod mpeg_ts;
pub mod output;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};

use reqwest::Client;
use rtrb::{Consumer, Producer, RingBuffer};
use sc_model::{AutoLevelStats, CrossfadeCurve, DeckId, EqSettings};
use thiserror::Error;

pub use decoder::{AudioSource, DecodeReport, DecoderCommand, DecoderHandle, spawn_decoder_worker};
pub use dsp::{
    AntiClickRamp, DEFAULT_TARGET_LUFS, FiveBandEq, RunningLevelMeter, compute_auto_level_gain,
    evaluate_crossfade_gains, perceptual_volume_gain, soft_clip,
};
pub use mixer::{DualDeckMixer, MixerCommand, MixerSharedTelemetry};
pub use output::{OutputSupervisor, list_output_devices};

const RING_SECONDS: usize = 4;
const CMD_QUEUE_CAPACITY: usize = 64;
const GARBAGE_QUEUE_CAPACITY: usize = 64;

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
    pub crossfade_active: bool,
    pub crossfade_progress: f32,
    pub active_position_secs: f64,
    pub underruns: u64,
    pub output_frames: u64,
    pub stream_errors: u64,
    pub crossfades_completed: u64,
    pub preempt_swaps: u64,
    pub sample_rate: u32,
}

pub struct AudioEngine {
    rt_handle: tokio::runtime::Handle,
    http: Client,
    output: OutputSupervisor,
    cmd_tx: Arc<Mutex<Producer<MixerCommand>>>,
    garbage_rx: Consumer<Consumer<f32>>,
    auto_level_tx: mpsc::Sender<AutoLevelStats>,
    auto_level_rx: mpsc::Receiver<AutoLevelStats>,
    telemetry: Arc<MixerSharedTelemetry>,
    deck_a: Option<DecoderHandle>,
    deck_b: Option<DecoderHandle>,
    standby_deck: Option<DeckId>,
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
        let (auto_level_tx, auto_level_rx) = mpsc::channel::<AutoLevelStats>();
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
            output,
            cmd_tx: Arc::new(Mutex::new(cmd_tx)),
            garbage_rx,
            auto_level_tx,
            auto_level_rx,
            telemetry,
            deck_a: None,
            deck_b: None,
            standby_deck: None,
        })
    }

    pub fn drain_auto_level_reports(&self) -> Vec<AutoLevelStats> {
        let mut out = Vec::new();
        while let Ok(stats) = self.auto_level_rx.try_recv() {
            out.push(stats);
        }
        out
    }

    pub fn device_name(&self) -> &str {
        &self.output.device_name
    }

    pub fn sample_rate(&self) -> u32 {
        self.output.sample_rate
    }

    pub fn ring_capacity_samples(&self) -> usize {
        self.output.sample_rate as usize * 2 * RING_SECONDS
    }

    /// Drops retired `rtrb::Consumer<f32>` buffers on the control thread so the audio callback never frees heap memory.
    pub fn reap_retired_consumers(&mut self) {
        while let Ok(retired) = self.garbage_rx.pop() {
            drop(retired);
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
        match self.active_deck() {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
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
            prev.signal_stop();
        }
    }

    pub fn load_active(
        &mut self,
        track_id: u64,
        source: AudioSource,
        auto_level_stats: Option<&AutoLevelStats>,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        let target_deck = self.active_deck();
        let gain = auto_level_stats
            .map(|s| compute_auto_level_gain(s, DEFAULT_TARGET_LUFS))
            .unwrap_or(1.0);
        let cap = self.ring_capacity_samples();
        let (prod, cons) = RingBuffer::<f32>::new(cap);

        let cmd_tx_seek = Arc::clone(&self.cmd_tx);
        let al_tx = self.auto_level_tx.clone();
        let handle = spawn_decoder_worker(
            self.rt_handle.clone(),
            self.http.clone(),
            track_id,
            source,
            self.output.sample_rate,
            cap,
            prod,
            Box::new(move |new_cons| {
                if let Ok(mut tx) = cmd_tx_seek.lock() {
                    let _ = tx.push(MixerCommand::SwapDeckConsumer {
                        deck: target_deck,
                        consumer: new_cons,
                    });
                }
            }),
            Some(Box::new(move |stats| {
                let _ = al_tx.send(stats);
            })),
        );

        self.replace_decoder(target_deck, handle);
        self.send_cmd(MixerCommand::LoadDeck {
            deck: target_deck,
            consumer: cons,
            auto_level_gain: gain,
            make_active: true,
        })
    }

    pub fn preload_standby(
        &mut self,
        track_id: u64,
        source: AudioSource,
        auto_level_stats: Option<&AutoLevelStats>,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        let target_deck = self.standby_deck_id();
        let gain = auto_level_stats
            .map(|s| compute_auto_level_gain(s, DEFAULT_TARGET_LUFS))
            .unwrap_or(1.0);
        let cap = self.ring_capacity_samples();
        let (prod, cons) = RingBuffer::<f32>::new(cap);

        let cmd_tx_seek = Arc::clone(&self.cmd_tx);
        let al_tx = self.auto_level_tx.clone();
        let handle = spawn_decoder_worker(
            self.rt_handle.clone(),
            self.http.clone(),
            track_id,
            source,
            self.output.sample_rate,
            cap,
            prod,
            Box::new(move |new_cons| {
                if let Ok(mut tx) = cmd_tx_seek.lock() {
                    let _ = tx.push(MixerCommand::SwapDeckConsumer {
                        deck: target_deck,
                        consumer: new_cons,
                    });
                }
            }),
            Some(Box::new(move |stats| {
                let _ = al_tx.send(stats);
            })),
        );

        self.replace_decoder(target_deck, handle);
        self.standby_deck = Some(target_deck);
        self.send_cmd(MixerCommand::LoadDeck {
            deck: target_deck,
            consumer: cons,
            auto_level_gain: gain,
            make_active: false,
        })
    }

    pub fn start_crossfade(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        self.standby_deck = None;
        self.send_cmd(MixerCommand::StartCrossfade {
            duration_secs,
            curve,
        })
    }

    pub fn start_fade_out(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        self.send_cmd(MixerCommand::StartFadeOut {
            duration_secs,
            curve,
        })
    }

    /// Instant swap to warm standby deck with curve-shaped fade-in (for DRM -> Native crossfade).
    pub fn preempt_to_standby_with_fade_in(
        &mut self,
        duration_secs: f32,
        curve: CrossfadeCurve,
    ) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        let old_active = self.active_deck();
        self.send_cmd(MixerCommand::PreemptToStandbyWithFadeIn {
            duration_secs,
            curve,
        })?;
        match old_active {
            DeckId::A => {
                if let Some(h) = self.deck_a.take() {
                    h.signal_stop();
                }
            }
            DeckId::B => {
                if let Some(h) = self.deck_b.take() {
                    h.signal_stop();
                }
            }
        }
        self.standby_deck = None;
        Ok(())
    }

    /// Instant manual skip to warm standby deck with 5 ms anti-click micro-fade (< 50 ms perceived latency).
    pub fn preempt_to_standby(&mut self) -> Result<(), AudioError> {
        self.reap_retired_consumers();
        let old_active = self.active_deck();
        self.send_cmd(MixerCommand::PreemptToStandby)?;
        match old_active {
            DeckId::A => {
                if let Some(h) = self.deck_a.take() {
                    h.signal_stop();
                }
            }
            DeckId::B => {
                if let Some(h) = self.deck_b.take() {
                    h.signal_stop();
                }
            }
        }
        self.standby_deck = None;
        Ok(())
    }

    pub fn pause(&self) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::Pause)
    }

    pub fn resume(&self) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::Resume)
    }

    pub fn seek(&self, target_secs: f64) -> Result<(), AudioError> {
        self.send_cmd(MixerCommand::BeginSeekFade)?;
        let active = match self.active_deck() {
            DeckId::A => self.deck_a.as_ref(),
            DeckId::B => self.deck_b.as_ref(),
        };
        if let Some(h) = active {
            let _ = h.cmd_tx.send(DecoderCommand::Seek(target_secs.max(0.0)));
        }
        Ok(())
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

    pub fn telemetry(&self) -> EngineTelemetry {
        let frames = self.telemetry.active_frames_played.load(Ordering::Relaxed);
        let sr = self.output.sample_rate.max(1);
        EngineTelemetry {
            active_deck: self.active_deck(),
            playing: self.telemetry.playing.load(Ordering::Relaxed),
            crossfade_active: self.telemetry.crossfade_active.load(Ordering::Relaxed),
            crossfade_progress: f32::from_bits(
                self.telemetry.crossfade_progress_bits.load(Ordering::Relaxed),
            ),
            active_position_secs: frames as f64 / sr as f64,
            underruns: self.telemetry.underruns.load(Ordering::Relaxed),
            output_frames: self.telemetry.output_frames.load(Ordering::Relaxed),
            stream_errors: self.telemetry.stream_errors.load(Ordering::Relaxed),
            crossfades_completed: self.telemetry.crossfades_completed.load(Ordering::Relaxed),
            preempt_swaps: self.telemetry.preempt_swaps.load(Ordering::Relaxed),
            sample_rate: sr,
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Some(h) = self.deck_a.take() {
            h.signal_stop();
        }
        if let Some(h) = self.deck_b.take() {
            h.signal_stop();
        }
        self.reap_retired_consumers();
    }
}

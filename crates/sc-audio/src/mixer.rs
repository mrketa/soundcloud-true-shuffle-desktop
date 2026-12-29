use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use rtrb::{Consumer, Producer};
use sc_model::{CrossfadeCurve, DeckId};

use crate::dsp::{AntiClickRamp, FiveBandEq, clamp_finite, evaluate_crossfade_gains, soft_clip};

const MICRO_FADE_MS: u32 = 5;

/// Commands pushed from the control thread to the real-time audio callback over a lock-free ringbuffer.
/// Contains ZERO heap-allocated fields (no `String`/`Vec`) so processing and dropping commands never allocates.
pub enum MixerCommand {
    LoadDeck {
        deck: DeckId,
        consumer: Consumer<f32>,
        auto_level_gain: f32,
        make_active: bool,
    },
    SwapDeckConsumer {
        deck: DeckId,
        consumer: Consumer<f32>,
    },
    ClearDeck(DeckId),
    StartCrossfade {
        duration_secs: f32,
        curve: CrossfadeCurve,
    },
    StartFadeOut {
        duration_secs: f32,
        curve: CrossfadeCurve,
    },
    PreemptToStandby,
    PreemptToStandbyWithFadeIn {
        duration_secs: f32,
        curve: CrossfadeCurve,
    },
    Pause,
    Resume,
    BeginSeekFade,
    SetVolume(f32),
    SetMuted(bool),
    SetEq {
        enabled: bool,
        bands_db: [f32; 5],
    },
    SetDeckGain {
        deck: DeckId,
        gain: f32,
    },
    PlayVoiceOverlay {
        consumer: Consumer<f32>,
        voice_gain: f32,
        duck_gain: f32,
        attack_secs: f32,
        release_secs: f32,
    },
    CancelVoiceOverlay,
    SetVoiceGain(f32),
}

#[derive(Debug)]
pub struct MixerSharedTelemetry {
    pub active_deck: AtomicU8, // 0 = A, 1 = B
    pub playing: AtomicBool,
    pub voice_playing: AtomicBool,
    pub crossfade_active: AtomicBool,
    pub crossfade_progress_bits: AtomicU32,
    pub active_frames_played: AtomicU64,
    pub active_deck_drained: AtomicBool,
    pub underruns: AtomicU64,
    pub output_frames: AtomicU64,
    pub stream_errors: AtomicU64,
    pub crossfades_completed: AtomicU64,
    pub preempt_swaps: AtomicU64,
}

impl MixerSharedTelemetry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active_deck: AtomicU8::new(0),
            playing: AtomicBool::new(false),
            voice_playing: AtomicBool::new(false),
            crossfade_active: AtomicBool::new(false),
            crossfade_progress_bits: AtomicU32::new(0.0_f32.to_bits()),
            active_frames_played: AtomicU64::new(0),
            active_deck_drained: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            output_frames: AtomicU64::new(0),
            stream_errors: AtomicU64::new(0),
            crossfades_completed: AtomicU64::new(0),
            preempt_swaps: AtomicU64::new(0),
        })
    }
}

struct DeckSlot {
    consumer: Option<Consumer<f32>>,
    gain_multiplier: f32,
    env: AntiClickRamp,
}

impl DeckSlot {
    fn empty() -> Self {
        Self {
            consumer: None,
            gain_multiplier: 1.0,
            env: AntiClickRamp::new(0.0),
        }
    }

    #[inline]
    fn has_audio(&self) -> bool {
        self.consumer.is_some()
    }

    #[inline]
    fn is_drained(&self) -> bool {
        self.consumer
            .as_ref()
            .is_none_or(|c| c.is_abandoned() && c.is_empty())
    }

    #[inline]
    fn pop_stereo(&mut self, underruns: &mut u64) -> (f32, f32) {
        let Some(cons) = self.consumer.as_mut() else {
            return (0.0, 0.0);
        };
        match (cons.pop(), cons.pop()) {
            (Ok(l), Ok(r)) => (l * self.gain_multiplier, r * self.gain_multiplier),
            (Ok(l), Err(_)) => {
                if !cons.is_abandoned() {
                    *underruns += 1;
                }
                let v = l * self.gain_multiplier;
                (v, v)
            }
            _ => {
                if !cons.is_abandoned() {
                    *underruns += 1;
                }
                (0.0, 0.0)
            }
        }
    }
}

#[derive(Default)]
struct RenderBatch {
    output_frames: u64,
    underruns: u64,
    active_frames_delta: u64,
    active_frames_reset: Option<u64>,
    active_deck_drained: Option<bool>,
    crossfade_progress_bits: Option<u32>,
}

enum SoloFade {
    None,
    FadeOut {
        curve: CrossfadeCurve,
        cursor: u64,
        total: u64,
    },
    FadeIn {
        curve: CrossfadeCurve,
        cursor: u64,
        total: u64,
    },
}

/// Real-time dual-deck mixer.
/// Guarantees ZERO heap allocations and ZERO heap deallocations during `render_stereo_f32` / `fill_output_*`:
/// retired `rtrb::Consumer<f32>` buffers are pushed to `garbage_tx` for dropping on the control thread.
pub struct DualDeckMixer {
    sample_rate: u32,
    out_channels: usize,
    micro_fade_frames: usize,
    deck_a: DeckSlot,
    deck_b: DeckSlot,
    active_deck: DeckId,
    playing: bool,
    master_ramp: AntiClickRamp,
    volume: f32,
    muted: bool,
    volume_ramp: AntiClickRamp,
    eq: FiveBandEq,
    crossfade_active: bool,
    crossfade_curve: CrossfadeCurve,
    crossfade_cursor: u64,
    crossfade_total: u64,
    solo_fade: SoloFade,
    preempt_pending: bool,
    preempt_fade: AntiClickRamp,
    voice_consumer: Option<Consumer<f32>>,
    voice_gain: f32,
    voice_env: AntiClickRamp,
    voice_cancelling: bool,
    duck_ramp: AntiClickRamp,
    duck_release_frames: usize,
    cmd_rx: Consumer<MixerCommand>,
    garbage_tx: Producer<Consumer<f32>>,
    pub telemetry: Arc<MixerSharedTelemetry>,
}

impl DualDeckMixer {
    pub fn new(
        sample_rate: u32,
        out_channels: usize,
        initial_volume: f32,
        muted: bool,
        cmd_rx: Consumer<MixerCommand>,
        garbage_tx: Producer<Consumer<f32>>,
        telemetry: Arc<MixerSharedTelemetry>,
    ) -> Self {
        let sr = sample_rate.max(8_000);
        let micro_fade_frames = ((sr * MICRO_FADE_MS) / 1000).max(16) as usize;
        let vol = clamp_finite(initial_volume, 0.0, 1.5, 0.8);
        Self {
            sample_rate: sr,
            out_channels: out_channels.max(1),
            micro_fade_frames,
            deck_a: DeckSlot::empty(),
            deck_b: DeckSlot::empty(),
            active_deck: DeckId::A,
            playing: false,
            master_ramp: AntiClickRamp::new(0.0),
            volume: vol,
            muted,
            volume_ramp: AntiClickRamp::new(if muted { 0.0 } else { vol }),
            eq: FiveBandEq::new(sr),
            crossfade_active: false,
            crossfade_curve: CrossfadeCurve::Smooth,
            crossfade_cursor: 0,
            crossfade_total: 1,
            solo_fade: SoloFade::None,
            preempt_pending: false,
            preempt_fade: AntiClickRamp::new(1.0),
            voice_consumer: None,
            voice_gain: 0.95,
            voice_env: AntiClickRamp::new(0.0),
            voice_cancelling: false,
            duck_ramp: AntiClickRamp::new(1.0),
            duck_release_frames: ((sr as f32) * 0.44).round() as usize,
            cmd_rx,
            garbage_tx,
            telemetry,
        }
    }

    pub fn set_output_format(&mut self, sample_rate: u32, out_channels: usize) {
        self.sample_rate = sample_rate.max(8_000);
        self.out_channels = out_channels.max(1);
        self.micro_fade_frames = ((self.sample_rate * MICRO_FADE_MS) / 1000).max(16) as usize;
        self.eq.set_sample_rate(self.sample_rate);
    }

    #[inline]
    fn retire_consumer(&mut self, old: Option<Consumer<f32>>) {
        if let Some(cons) = old {
            // Best-effort push onto lock-free garbage queue so drop happens off the RT thread.
            let _ = self.garbage_tx.push(cons);
        }
    }

    #[inline]
    fn slot_mut(&mut self, deck: DeckId) -> &mut DeckSlot {
        match deck {
            DeckId::A => &mut self.deck_a,
            DeckId::B => &mut self.deck_b,
        }
    }

    #[inline]
    fn other(deck: DeckId) -> DeckId {
        match deck {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                MixerCommand::LoadDeck {
                    deck,
                    consumer,
                    auto_level_gain,
                    make_active,
                } => {
                    let micro = self.micro_fade_frames;
                    let old = self.slot_mut(deck).consumer.replace(consumer);
                    self.retire_consumer(old);
                    self.slot_mut(deck).gain_multiplier =
                        clamp_finite(auto_level_gain, 0.1, 4.0, 1.0);
                    if make_active {
                        self.active_deck = deck;
                        self.crossfade_active = false;
                        self.solo_fade = SoloFade::None;
                        self.preempt_pending = false;
                        self.preempt_fade.set_immediate(1.0);
                        let slot = self.slot_mut(deck);
                        slot.env.set_immediate(0.0);
                        slot.env.ramp_to(1.0, micro);
                        self.playing = true;
                        self.master_ramp.ramp_to(1.0, micro);
                        self.telemetry
                            .active_deck
                            .store(deck_code(deck), Ordering::Relaxed);
                        self.telemetry.playing.store(true, Ordering::Relaxed);
                        self.telemetry
                            .crossfade_active
                            .store(false, Ordering::Relaxed);
                        self.telemetry
                            .active_frames_played
                            .store(0, Ordering::Relaxed);
                        self.telemetry
                            .active_deck_drained
                            .store(false, Ordering::Relaxed);
                    } else {
                        self.slot_mut(deck).env.set_immediate(1.0);
                    }
                }
                MixerCommand::SwapDeckConsumer { deck, consumer } => {
                    let micro = self.micro_fade_frames;
                    let old = self.slot_mut(deck).consumer.replace(consumer);
                    self.retire_consumer(old);
                    self.slot_mut(deck).env.set_immediate(0.0);
                    self.slot_mut(deck).env.ramp_to(1.0, micro);
                    if deck == self.active_deck {
                        self.telemetry
                            .active_deck_drained
                            .store(false, Ordering::Relaxed);
                    }
                    if self.playing {
                        self.master_ramp.ramp_to(1.0, micro);
                    }
                }
                MixerCommand::ClearDeck(deck) => {
                    let old = self.slot_mut(deck).consumer.take();
                    self.retire_consumer(old);
                    self.slot_mut(deck).env.set_immediate(0.0);
                }
                MixerCommand::StartCrossfade {
                    duration_secs,
                    curve,
                } => {
                    let standby = Self::other(self.active_deck);
                    let standby_ready = match standby {
                        DeckId::A => self.deck_a.has_audio(),
                        DeckId::B => self.deck_b.has_audio(),
                    };
                    if standby_ready {
                        let dur = clamp_finite(duration_secs, 0.05, 300.0, 2.0);
                        self.crossfade_curve = curve;
                        self.crossfade_cursor = 0;
                        self.crossfade_total =
                            ((dur * self.sample_rate as f32).round() as u64).max(1);
                        self.crossfade_active = true;
                        self.solo_fade = SoloFade::None;
                        self.preempt_pending = false;
                        self.telemetry
                            .crossfade_active
                            .store(true, Ordering::Relaxed);
                        self.telemetry
                            .crossfade_progress_bits
                            .store(0.0_f32.to_bits(), Ordering::Relaxed);
                    }
                }
                MixerCommand::StartFadeOut {
                    duration_secs,
                    curve,
                } => {
                    if self.playing {
                        self.crossfade_active = false;
                        self.preempt_pending = false;
                        self.telemetry
                            .crossfade_active
                            .store(false, Ordering::Relaxed);
                        let dur = clamp_finite(duration_secs, 0.05, 300.0, 2.0);
                        let total = ((dur * self.sample_rate as f32).round() as u64).max(1);
                        self.solo_fade = SoloFade::FadeOut {
                            curve,
                            cursor: 0,
                            total,
                        };
                    }
                }
                MixerCommand::PreemptToStandby => {
                    let standby = Self::other(self.active_deck);
                    let standby_ready = match standby {
                        DeckId::A => self.deck_a.has_audio(),
                        DeckId::B => self.deck_b.has_audio(),
                    };
                    if standby_ready {
                        self.crossfade_active = false;
                        self.solo_fade = SoloFade::None;
                        self.telemetry
                            .crossfade_active
                            .store(false, Ordering::Relaxed);
                        if !self.playing {
                            self.finish_preempt_swap(None);
                        } else {
                            self.preempt_pending = true;
                            self.preempt_fade.ramp_to(0.0, self.micro_fade_frames);
                        }
                    }
                }
                MixerCommand::PreemptToStandbyWithFadeIn {
                    duration_secs,
                    curve,
                } => {
                    let old_active = self.active_deck;
                    let new_active = Self::other(old_active);
                    let standby_ready = match new_active {
                        DeckId::A => self.deck_a.has_audio(),
                        DeckId::B => self.deck_b.has_audio(),
                    };
                    if standby_ready {
                        let old_cons = self.slot_mut(old_active).consumer.take();
                        self.retire_consumer(old_cons);
                        self.active_deck = new_active;
                        self.slot_mut(new_active).env.set_immediate(1.0);
                        self.playing = true;
                        self.master_ramp.set_immediate(1.0);
                        self.crossfade_active = false;
                        self.preempt_pending = false;
                        self.preempt_fade.set_immediate(1.0);
                        let dur = clamp_finite(duration_secs, 0.05, 300.0, 2.0);
                        let total = ((dur * self.sample_rate as f32).round() as u64).max(1);
                        self.solo_fade = SoloFade::FadeIn {
                            curve,
                            cursor: 0,
                            total,
                        };
                        self.telemetry
                            .active_deck
                            .store(deck_code(new_active), Ordering::Relaxed);
                        self.telemetry.playing.store(true, Ordering::Relaxed);
                        self.telemetry
                            .crossfade_active
                            .store(false, Ordering::Relaxed);
                        self.telemetry
                            .active_frames_played
                            .store(0, Ordering::Relaxed);
                        self.telemetry
                            .active_deck_drained
                            .store(false, Ordering::Relaxed);
                        self.telemetry.preempt_swaps.fetch_add(1, Ordering::Relaxed);
                    }
                }
                MixerCommand::Pause => {
                    self.playing = false;
                    self.solo_fade = SoloFade::None;
                    self.master_ramp.ramp_to(0.0, self.micro_fade_frames);
                    self.telemetry.playing.store(false, Ordering::Relaxed);
                }
                MixerCommand::Resume => {
                    self.playing = true;
                    self.solo_fade = SoloFade::None;
                    self.master_ramp.ramp_to(1.0, self.micro_fade_frames);
                    self.telemetry.playing.store(true, Ordering::Relaxed);
                }
                MixerCommand::BeginSeekFade => {
                    self.master_ramp.ramp_to(0.0, self.micro_fade_frames);
                }
                MixerCommand::SetVolume(vol) => {
                    self.volume = clamp_finite(vol, 0.0, 1.5, self.volume);
                    if !self.muted {
                        self.volume_ramp.ramp_to(self.volume, self.micro_fade_frames);
                    }
                }
                MixerCommand::SetMuted(muted) => {
                    self.muted = muted;
                    let target = if muted { 0.0 } else { self.volume };
                    self.volume_ramp.ramp_to(target, self.micro_fade_frames);
                }
                MixerCommand::SetEq { enabled, bands_db } => {
                    self.eq.apply_raw(enabled, bands_db);
                }
                MixerCommand::SetDeckGain { deck, gain } => {
                    self.slot_mut(deck).gain_multiplier = clamp_finite(gain, 0.1, 4.0, 1.0);
                }
                MixerCommand::PlayVoiceOverlay {
                    consumer,
                    voice_gain,
                    duck_gain,
                    attack_secs,
                    release_secs,
                } => {
                    let old = self.voice_consumer.replace(consumer);
                    self.retire_consumer(old);
                    self.voice_gain = clamp_finite(voice_gain, 0.0, 2.0, 0.95);
                    self.voice_cancelling = false;
                    self.voice_env.set_immediate(0.0);
                    self.voice_env.ramp_to(1.0, self.micro_fade_frames);
                    let att_s = clamp_finite(attack_secs, 0.01, 10.0, 0.24);
                    let rel_s = clamp_finite(release_secs, 0.02, 10.0, 0.44);
                    let attack_frames = ((att_s * self.sample_rate as f32).round() as usize).max(16);
                    self.duck_release_frames =
                        ((rel_s * self.sample_rate as f32).round() as usize).max(16);
                    self.duck_ramp
                        .ramp_to(clamp_finite(duck_gain, 0.05, 1.0, 0.24), attack_frames);
                    self.telemetry.voice_playing.store(true, Ordering::Relaxed);
                }
                MixerCommand::CancelVoiceOverlay => {
                    if self.voice_consumer.is_some() {
                        self.voice_cancelling = true;
                        self.voice_env.ramp_to(0.0, self.micro_fade_frames);
                        self.duck_ramp.ramp_to(1.0, self.duck_release_frames);
                    }
                }
                MixerCommand::SetVoiceGain(g) => {
                    self.voice_gain = clamp_finite(g, 0.0, 2.0, self.voice_gain);
                }
            }
        }
    }

    #[inline]
    fn finish_preempt_swap(&mut self, batch: Option<&mut RenderBatch>) {
        let old_active = self.active_deck;
        let new_active = Self::other(old_active);
        let old_cons = self.slot_mut(old_active).consumer.take();
        self.retire_consumer(old_cons);
        self.active_deck = new_active;
        if self.playing {
            let micro = self.micro_fade_frames;
            self.slot_mut(new_active).env.set_immediate(0.0);
            self.slot_mut(new_active).env.ramp_to(1.0, micro);
        } else {
            self.slot_mut(new_active).env.set_immediate(1.0);
        }
        self.preempt_pending = false;
        self.preempt_fade.set_immediate(1.0);
        self.telemetry
            .active_deck
            .store(deck_code(new_active), Ordering::Relaxed);
        if let Some(b) = batch {
            b.active_frames_reset = Some(0);
            b.active_frames_delta = 0;
        } else {
            self.telemetry
                .active_frames_played
                .store(0, Ordering::Relaxed);
        }
        self.telemetry
            .active_deck_drained
            .store(false, Ordering::Relaxed);
        self.telemetry.preempt_swaps.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    fn flush_batch(&self, batch: &RenderBatch) {
        if let Some(drained) = batch.active_deck_drained {
            self.telemetry
                .active_deck_drained
                .store(drained, Ordering::Relaxed);
        }
        if let Some(reset_val) = batch.active_frames_reset {
            self.telemetry
                .active_frames_played
                .store(reset_val + batch.active_frames_delta, Ordering::Relaxed);
        } else if batch.active_frames_delta > 0 {
            self.telemetry
                .active_frames_played
                .fetch_add(batch.active_frames_delta, Ordering::Relaxed);
        }
        if batch.output_frames > 0 {
            self.telemetry
                .output_frames
                .fetch_add(batch.output_frames, Ordering::Relaxed);
        }
        if batch.underruns > 0 {
            self.telemetry
                .underruns
                .fetch_add(batch.underruns, Ordering::Relaxed);
        }
        if let Some(bits) = batch.crossfade_progress_bits {
            self.telemetry
                .crossfade_progress_bits
                .store(bits, Ordering::Relaxed);
        }
    }

    #[inline]
    fn next_stereo_frame(&mut self, batch: &mut RenderBatch) -> (f32, f32) {
        let master = self.master_ramp.next_value();
        let vol = self.volume_ramp.next_value();
        let duck = self.duck_ramp.next_value();

        let mut voice_sample = 0.0_f32;
        if let Some(cons) = self.voice_consumer.as_mut() {
            match cons.pop() {
                Ok(s) => {
                    voice_sample = s * self.voice_env.next_value() * self.voice_gain;
                    if self.voice_cancelling && !self.voice_env.is_ramping() {
                        let old = self.voice_consumer.take();
                        self.retire_consumer(old);
                        self.voice_cancelling = false;
                        self.telemetry.voice_playing.store(false, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    let old = self.voice_consumer.take();
                    self.retire_consumer(old);
                    self.voice_cancelling = false;
                    self.duck_ramp.ramp_to(1.0, self.duck_release_frames);
                    self.telemetry.voice_playing.store(false, Ordering::Relaxed);
                }
            }
        }

        // When paused and fade-out finished, output silence (unless a DJ voice overlay is active).
        if !self.playing && master <= 1e-6 {
            batch.output_frames += 1;
            if self.voice_consumer.is_none() && voice_sample == 0.0 {
                return (0.0, 0.0);
            }
            let v_out = soft_clip(voice_sample * vol);
            return (v_out, v_out);
        }

        let (mut l, mut r) = if self.crossfade_active {
            let progress = (self.crossfade_cursor as f32 / self.crossfade_total.max(1) as f32).min(1.0);
            let (g_out, g_in) = evaluate_crossfade_gains(&self.crossfade_curve, progress);
            let (out_l, out_r, in_l, in_r) = match self.active_deck {
                DeckId::A => {
                    let (al, ar) = self.deck_a.pop_stereo(&mut batch.underruns);
                    let (bl, br) = self.deck_b.pop_stereo(&mut batch.underruns);
                    (al, ar, bl, br)
                }
                DeckId::B => {
                    let (bl, br) = self.deck_b.pop_stereo(&mut batch.underruns);
                    let (al, ar) = self.deck_a.pop_stereo(&mut batch.underruns);
                    (bl, br, al, ar)
                }
            };
            self.crossfade_cursor += 1;
            batch.crossfade_progress_bits = Some(progress.to_bits());
            if self.crossfade_cursor >= self.crossfade_total {
                let old_active = self.active_deck;
                let new_active = Self::other(old_active);
                let old_cons = self.slot_mut(old_active).consumer.take();
                self.retire_consumer(old_cons);
                self.active_deck = new_active;
                self.crossfade_active = false;
                self.telemetry
                    .active_deck
                    .store(deck_code(new_active), Ordering::Relaxed);
                self.telemetry
                    .crossfade_active
                    .store(false, Ordering::Relaxed);
                self.telemetry
                    .crossfades_completed
                    .fetch_add(1, Ordering::Relaxed);
                batch.active_frames_reset = Some(self.crossfade_cursor);
                batch.active_frames_delta = 0;
                batch.active_deck_drained = Some(false);
            }
            (out_l * g_out + in_l * g_in, out_r * g_out + in_r * g_in)
        } else {
            let (mut al, mut ar, env_g, is_drained) = match self.active_deck {
                DeckId::A => {
                    let (x, y) = self.deck_a.pop_stereo(&mut batch.underruns);
                    (x, y, self.deck_a.env.next_value(), self.deck_a.is_drained())
                }
                DeckId::B => {
                    let (x, y) = self.deck_b.pop_stereo(&mut batch.underruns);
                    (x, y, self.deck_b.env.next_value(), self.deck_b.is_drained())
                }
            };
            if self.playing && matches!(self.solo_fade, SoloFade::None) && !self.preempt_pending {
                batch.active_deck_drained = Some(is_drained);
            }
            al *= env_g;
            ar *= env_g;
            let mut finished_fade_out = false;
            match &mut self.solo_fade {
                SoloFade::None => {}
                SoloFade::FadeOut {
                    curve,
                    cursor,
                    total,
                } => {
                    let t = (*cursor as f32 / (*total).max(1) as f32).min(1.0);
                    let (g_out, _) = evaluate_crossfade_gains(curve, t);
                    al *= g_out;
                    ar *= g_out;
                    *cursor += 1;
                    if *cursor >= *total {
                        finished_fade_out = true;
                    }
                }
                SoloFade::FadeIn {
                    curve,
                    cursor,
                    total,
                } => {
                    let t = (*cursor as f32 / (*total).max(1) as f32).min(1.0);
                    let (_, g_in) = evaluate_crossfade_gains(curve, t);
                    al *= g_in;
                    ar *= g_in;
                    *cursor += 1;
                    if *cursor >= *total {
                        self.solo_fade = SoloFade::None;
                    }
                }
            }
            if finished_fade_out {
                self.solo_fade = SoloFade::None;
                self.playing = false;
                self.master_ramp.set_immediate(0.0);
                self.telemetry.playing.store(false, Ordering::Relaxed);
                let active = self.active_deck;
                let old_cons = self.slot_mut(active).consumer.take();
                self.retire_consumer(old_cons);
            } else if self.preempt_pending {
                let pf = self.preempt_fade.next_value();
                al *= pf;
                ar *= pf;
                if !self.preempt_fade.is_ramping() {
                    self.finish_preempt_swap(Some(batch));
                }
            }
            batch.active_frames_delta += 1;
            (al, ar)
        };

        (l, r) = self.eq.process_stereo(l, r);
        let music_gain = master * duck;
        batch.output_frames += 1;
        (
            soft_clip((l * music_gain + voice_sample) * vol),
            soft_clip((r * music_gain + voice_sample) * vol),
        )
    }

    /// Render interleaved stereo `f32` frames (`interleaved_out.len()` must be even).
    /// Guaranteed 0 allocations and 0 deallocations.
    pub fn render_stereo_f32(&mut self, interleaved_out: &mut [f32]) {
        self.drain_commands();
        let mut batch = RenderBatch::default();
        for frame in interleaved_out.chunks_mut(2) {
            let (l, r) = self.next_stereo_frame(&mut batch);
            frame[0] = l;
            if frame.len() > 1 {
                frame[1] = r;
            }
        }
        self.flush_batch(&batch);
    }

    pub fn fill_output_f32(&mut self, data: &mut [f32]) {
        self.drain_commands();
        let ch = self.out_channels;
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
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
        self.flush_batch(&batch);
    }

    pub fn fill_output_i32(&mut self, data: &mut [i32]) {
        self.drain_commands();
        let ch = self.out_channels;
        let scale = i32::MAX as f64;
        let to_i32 = |v: f32| -> i32 {
            ((v as f64) * scale)
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32
        };
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
            if ch == 1 {
                frame[0] = to_i32(0.5 * (l + r));
            } else {
                frame[0] = to_i32(l);
                frame[1] = to_i32(r);
                for extra in &mut frame[2..] {
                    *extra = 0;
                }
            }
        }
        self.flush_batch(&batch);
    }

    pub fn fill_output_i16(&mut self, data: &mut [i16]) {
        self.drain_commands();
        let ch = self.out_channels;
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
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
        self.flush_batch(&batch);
    }

    pub fn fill_output_u16(&mut self, data: &mut [u16]) {
        self.drain_commands();
        let ch = self.out_channels;
        let to_u16 = |v: f32| -> u16 { ((v * 0.5 + 0.5).clamp(0.0, 1.0) * u16::MAX as f32) as u16 };
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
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
        self.flush_batch(&batch);
    }
}

#[inline]
fn deck_code(deck: DeckId) -> u8 {
    match deck {
        DeckId::A => 0,
        DeckId::B => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::RingBuffer;

    #[test]
    fn active_deck_drained_tracks_abandoned_empty_consumer() {
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(16);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(16);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(48_000, 2, 0.8, false, cmd_rx, garbage_tx, Arc::clone(&telemetry));

        let (mut prod, cons) = RingBuffer::<f32>::new(16);
        prod.push(0.25).unwrap();
        prod.push(0.25).unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: cons,
                auto_level_gain: 1.0,
                make_active: true,
            })
            .unwrap();

        let mut out = [0.0_f32; 4];
        mixer.render_stereo_f32(&mut out);
        assert!(!telemetry.active_deck_drained.load(Ordering::Relaxed));

        drop(prod);
        mixer.render_stereo_f32(&mut out);
        assert!(telemetry.active_deck_drained.load(Ordering::Relaxed));
    }
}

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use cpal::Sample;
use rtrb::{Consumer, Producer};
use sc_model::{CrossfadeCurve, DeckId};

use crate::dsp::{
    AntiClickRamp, FiveBandEq, StereoReverb, clamp_finite, cubic_hermite,
    evaluate_crossfade_gains, soft_clip,
};

const MICRO_FADE_MS: u32 = 5;

/// Commands pushed from the control thread to the real-time audio callback over a lock-free ringbuffer.
/// Contains ZERO heap-allocated fields (no `String`/`Vec`) so processing and dropping commands never allocates.
pub enum MixerCommand {
    LoadDeck {
        deck: DeckId,
        consumer: Consumer<f32>,
        auto_level_gain: f32,
        make_active: bool,
        generation: u64,
    },
    SwapDeckConsumer {
        deck: DeckId,
        consumer: Consumer<f32>,
        generation: u64,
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
    SetPlaybackSpeed(f32),
    SetReverb {
        mix: f32,
        room: f32,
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
    pub standby_rejected: AtomicU64,
    pub load_seq: AtomicU64,
    pub peak_left_bits: AtomicU32,
    pub peak_right_bits: AtomicU32,
    pub rms_left_bits: AtomicU32,
    pub rms_right_bits: AtomicU32,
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
            standby_rejected: AtomicU64::new(0),
            load_seq: AtomicU64::new(0),
            peak_left_bits: AtomicU32::new(0.0_f32.to_bits()),
            peak_right_bits: AtomicU32::new(0.0_f32.to_bits()),
            rms_left_bits: AtomicU32::new(0.0_f32.to_bits()),
            rms_right_bits: AtomicU32::new(0.0_f32.to_bits()),
        })
    }
}

struct DeckSlot {
    consumer: Option<Consumer<f32>>,
    gain_multiplier: f32,
    env: AntiClickRamp,
    generation: u64,
    hist_l: [f32; 4],
    hist_r: [f32; 4],
    frac_pos: f64,
    primed: bool,
}

impl DeckSlot {
    fn empty() -> Self {
        Self {
            consumer: None,
            gain_multiplier: 1.0,
            env: AntiClickRamp::new(0.0),
            generation: 0,
            hist_l: [0.0; 4],
            hist_r: [0.0; 4],
            frac_pos: 0.0,
            primed: false,
        }
    }

    #[inline]
    fn reset_varispeed(&mut self) {
        self.hist_l = [0.0; 4];
        self.hist_r = [0.0; 4];
        self.frac_pos = 0.0;
        self.primed = false;
    }

    #[inline]
    fn has_audio(&self) -> bool {
        !self.is_drained()
    }

    #[inline]
    fn is_drained(&self) -> bool {
        self.consumer
            .as_ref()
            .is_none_or(|c| c.is_abandoned() && c.slots() < 2)
    }

    #[inline]
    fn pop_stereo(&mut self, underruns: &mut u64) -> (f32, f32, bool) {
        let Some(cons) = self.consumer.as_mut() else {
            return (0.0, 0.0, false);
        };
        if cons.slots() < 2 {
            if !cons.is_abandoned() {
                *underruns += 1;
            }
            return (0.0, 0.0, false);
        }
        match cons.read_chunk(2) {
            Ok(chunk) => {
                let (s1, s2) = chunk.as_slices();
                let (l, r) = if s1.len() >= 2 {
                    (s1[0], s1[1])
                } else {
                    (s1[0], s2[0])
                };
                chunk.commit_all();
                (l * self.gain_multiplier, r * self.gain_multiplier, true)
            }
            Err(_) => {
                if !cons.is_abandoned() {
                    *underruns += 1;
                }
                (0.0, 0.0, false)
            }
        }
    }

    #[inline]
    fn pop_stereo_varispeed(&mut self, speed: f32, underruns: &mut u64) -> (f32, f32, u64) {
        if (speed - 1.0).abs() < 1e-4 && (!self.primed || self.frac_pos < 1e-3) {
            if self.primed {
                self.primed = false;
                self.frac_pos = 0.0;
            }
            let (l, r, ok) = self.pop_stereo(underruns);
            return (l, r, u64::from(ok));
        }

        let mut consumed = 0u64;
        if !self.primed {
            let (l0, r0, ok0) = self.pop_stereo(underruns);
            if ok0 {
                consumed += 1;
            }
            let (l1, r1, ok1) = self.pop_stereo(underruns);
            if ok1 {
                consumed += 1;
            }
            let (l2, r2, ok2) = self.pop_stereo(underruns);
            if ok2 {
                consumed += 1;
            }
            let (l3, r3, ok3) = self.pop_stereo(underruns);
            if ok3 {
                consumed += 1;
            }
            self.hist_l = [
                l0,
                if ok1 { l1 } else { l0 },
                if ok2 { l2 } else { l0 },
                if ok3 { l3 } else { l0 },
            ];
            self.hist_r = [
                r0,
                if ok1 { r1 } else { r0 },
                if ok2 { r2 } else { r0 },
                if ok3 { r3 } else { r0 },
            ];
            self.frac_pos = 0.0;
            self.primed = true;
        }

        self.frac_pos += speed as f64;
        while self.frac_pos >= 1.0 {
            let (nl, nr, ok) = self.pop_stereo(underruns);
            self.hist_l[0] = self.hist_l[1];
            self.hist_l[1] = self.hist_l[2];
            self.hist_l[2] = self.hist_l[3];
            self.hist_l[3] = if ok { nl } else { 0.0 };
            self.hist_r[0] = self.hist_r[1];
            self.hist_r[1] = self.hist_r[2];
            self.hist_r[2] = self.hist_r[3];
            self.hist_r[3] = if ok { nr } else { 0.0 };
            if ok {
                consumed += 1;
            }
            self.frac_pos -= 1.0;
        }

        let frac = self.frac_pos as f32;
        let out_l = cubic_hermite(
            self.hist_l[0],
            self.hist_l[1],
            self.hist_l[2],
            self.hist_l[3],
            frac,
        );
        let out_r = cubic_hermite(
            self.hist_r[0],
            self.hist_r[1],
            self.hist_r[2],
            self.hist_r[3],
            frac,
        );
        (out_l, out_r, consumed)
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
    peak_left: f32,
    peak_right: f32,
    sum_sq_left: f64,
    sum_sq_right: f64,
    meter_frames: u64,
}

impl RenderBatch {
    #[inline]
    fn observe_output(&mut self, l: f32, r: f32) {
        let al = if l.is_finite() { l.abs() } else { 0.0 };
        let ar = if r.is_finite() { r.abs() } else { 0.0 };
        if al > self.peak_left {
            self.peak_left = al;
        }
        if ar > self.peak_right {
            self.peak_right = ar;
        }
        self.sum_sq_left += (al as f64) * (al as f64);
        self.sum_sq_right += (ar as f64) * (ar as f64);
        self.meter_frames += 1;
    }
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
    speed_ramp: AntiClickRamp,
    eq: FiveBandEq,
    reverb: StereoReverb,
    crossfade_active: bool,
    crossfade_curve: CrossfadeCurve,
    crossfade_cursor: u64,
    crossfade_total: u64,
    crossfade_in_frames: u64,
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
            speed_ramp: AntiClickRamp::new(1.0),
            eq: FiveBandEq::new(sr),
            reverb: StereoReverb::new(sr),
            crossfade_active: false,
            crossfade_curve: CrossfadeCurve::Smooth,
            crossfade_cursor: 0,
            crossfade_total: 1,
            crossfade_in_frames: 0,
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
        self.reverb.set_sample_rate(self.sample_rate);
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
                    generation,
                } => {
                    let micro = self.micro_fade_frames;
                    let old = self.slot_mut(deck).consumer.replace(consumer);
                    self.retire_consumer(old);
                    let slot = self.slot_mut(deck);
                    slot.reset_varispeed();
                    slot.gain_multiplier = clamp_finite(auto_level_gain, 0.1, 4.0, 1.0);
                    slot.generation = generation;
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
                        self.telemetry.load_seq.fetch_add(1, Ordering::Relaxed);
                    } else {
                        slot.env.set_immediate(1.0);
                    }
                }
                MixerCommand::SwapDeckConsumer {
                    deck,
                    consumer,
                    generation,
                } => {
                    if self.slot_mut(deck).generation != generation {
                        self.retire_consumer(Some(consumer));
                        continue;
                    }
                    let micro = self.micro_fade_frames;
                    let old = self.slot_mut(deck).consumer.replace(consumer);
                    self.retire_consumer(old);
                    self.slot_mut(deck).reset_varispeed();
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
                    let slot = self.slot_mut(deck);
                    slot.reset_varispeed();
                    slot.env.set_immediate(0.0);
                    slot.generation = slot.generation.wrapping_add(1);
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
                        let micro = self.micro_fade_frames;
                        if !self.playing {
                            self.playing = true;
                            self.telemetry.playing.store(true, Ordering::Relaxed);
                        }
                        self.master_ramp.ramp_to(1.0, micro);
                        self.preempt_fade.set_immediate(1.0);
                        let dur = clamp_finite(duration_secs, 0.05, 300.0, 2.0);
                        self.crossfade_curve = curve;
                        self.crossfade_cursor = 0;
                        self.crossfade_in_frames = 0;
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
                    } else {
                        self.telemetry
                            .standby_rejected
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }
                MixerCommand::StartFadeOut {
                    duration_secs,
                    curve,
                } => {
                    if self.playing {
                        if self.crossfade_active || self.preempt_pending {
                            let inactive = Self::other(self.active_deck);
                            let old_cons = self.slot_mut(inactive).consumer.take();
                            self.retire_consumer(old_cons);
                            self.telemetry
                                .standby_rejected
                                .fetch_add(1, Ordering::Relaxed);
                        }
                        self.crossfade_active = false;
                        self.preempt_pending = false;
                        self.preempt_fade.set_immediate(1.0);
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
                    } else {
                        self.telemetry
                            .standby_rejected
                            .fetch_add(1, Ordering::Relaxed);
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
                    } else {
                        self.telemetry
                            .standby_rejected
                            .fetch_add(1, Ordering::Relaxed);
                    }
                }
                MixerCommand::Pause => {
                    self.playing = false;
                    self.solo_fade = SoloFade::None;
                    if self.preempt_pending {
                        self.finish_preempt_swap(None);
                    }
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
                MixerCommand::SetPlaybackSpeed(speed) => {
                    let clean = clamp_finite(speed, 0.5, 1.75, 1.0);
                    self.speed_ramp.ramp_to(clean, self.micro_fade_frames * 4);
                }
                MixerCommand::SetReverb { mix, room } => {
                    self.reverb.set_params(mix, room);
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
            self.master_ramp.ramp_to(1.0, micro);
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
        if !self.playing && self.voice_consumer.is_none() {
            let zero = 0.0_f32.to_bits();
            self.telemetry.peak_left_bits.store(zero, Ordering::Relaxed);
            self.telemetry.peak_right_bits.store(zero, Ordering::Relaxed);
            self.telemetry.rms_left_bits.store(zero, Ordering::Relaxed);
            self.telemetry.rms_right_bits.store(zero, Ordering::Relaxed);
        } else if batch.meter_frames > 0 {
            let inv_n = 1.0 / (batch.meter_frames as f64);
            let peak_l = clamp_finite(batch.peak_left, 0.0, 1.0, 0.0);
            let peak_r = clamp_finite(batch.peak_right, 0.0, 1.0, 0.0);
            let rms_l = clamp_finite((batch.sum_sq_left * inv_n).sqrt() as f32, 0.0, 1.0, 0.0);
            let rms_r = clamp_finite((batch.sum_sq_right * inv_n).sqrt() as f32, 0.0, 1.0, 0.0);
            self.telemetry
                .peak_left_bits
                .store(peak_l.to_bits(), Ordering::Relaxed);
            self.telemetry
                .peak_right_bits
                .store(peak_r.to_bits(), Ordering::Relaxed);
            self.telemetry
                .rms_left_bits
                .store(rms_l.to_bits(), Ordering::Relaxed);
            self.telemetry
                .rms_right_bits
                .store(rms_r.to_bits(), Ordering::Relaxed);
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
                batch.observe_output(0.0, 0.0);
                return (0.0, 0.0);
            }
            let v_out = soft_clip(voice_sample * vol);
            batch.observe_output(v_out, v_out);
            return (v_out, v_out);
        }

        let speed = self.speed_ramp.next_value();
        let (mut l, mut r) = if self.crossfade_active {
            let progress = (self.crossfade_cursor as f32 / self.crossfade_total.max(1) as f32).min(1.0);
            let (g_out, g_in) = evaluate_crossfade_gains(&self.crossfade_curve, progress);
            let (out_l, out_r, in_l, in_r, in_consumed) = match self.active_deck {
                DeckId::A => {
                    let (al, ar, _) = self.deck_a.pop_stereo_varispeed(speed, &mut batch.underruns);
                    let (bl, br, bc) =
                        self.deck_b.pop_stereo_varispeed(speed, &mut batch.underruns);
                    (al, ar, bl, br, bc)
                }
                DeckId::B => {
                    let (bl, br, _) = self.deck_b.pop_stereo_varispeed(speed, &mut batch.underruns);
                    let (al, ar, ac) =
                        self.deck_a.pop_stereo_varispeed(speed, &mut batch.underruns);
                    (bl, br, al, ar, ac)
                }
            };
            self.crossfade_cursor += 1;
            self.crossfade_in_frames += in_consumed;
            batch.crossfade_progress_bits = Some(progress.to_bits());
            if self.crossfade_cursor >= self.crossfade_total {
                let old_active = self.active_deck;
                let new_active = Self::other(old_active);
                let old_cons = self.slot_mut(old_active).consumer.take();
                self.retire_consumer(old_cons);
                self.active_deck = new_active;
                self.crossfade_active = false;
                if self.playing {
                    self.master_ramp.ramp_to(1.0, self.micro_fade_frames);
                }
                self.telemetry
                    .active_deck
                    .store(deck_code(new_active), Ordering::Relaxed);
                self.telemetry
                    .crossfade_active
                    .store(false, Ordering::Relaxed);
                self.telemetry
                    .crossfades_completed
                    .fetch_add(1, Ordering::Relaxed);
                batch.active_frames_reset = Some(self.crossfade_in_frames);
                batch.active_frames_delta = 0;
                batch.active_deck_drained = Some(false);
            }
            (out_l * g_out + in_l * g_in, out_r * g_out + in_r * g_in)
        } else {
            let (mut al, mut ar, consumed, env_g, is_drained) = match self.active_deck {
                DeckId::A => {
                    let (x, y, c) = self.deck_a.pop_stereo_varispeed(speed, &mut batch.underruns);
                    (x, y, c, self.deck_a.env.next_value(), self.deck_a.is_drained())
                }
                DeckId::B => {
                    let (x, y, c) = self.deck_b.pop_stereo_varispeed(speed, &mut batch.underruns);
                    (x, y, c, self.deck_b.env.next_value(), self.deck_b.is_drained())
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
            if consumed > 0 {
                batch.active_frames_delta += consumed;
            }
            (al, ar)
        };

        (l, r) = self.eq.process_stereo(l, r);
        (l, r) = self.reverb.process_stereo(l, r);
        let music_gain = master * duck;
        batch.output_frames += 1;
        let out_l = soft_clip((l * music_gain + voice_sample) * vol);
        let out_r = soft_clip((r * music_gain + voice_sample) * vol);
        batch.observe_output(out_l, out_r);
        (out_l, out_r)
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

    pub fn fill_output_i24(&mut self, data: &mut [cpal::I24]) {
        self.drain_commands();
        let ch = self.out_channels;
        let to_i24 = |v: f32| -> cpal::I24 {
            let scaled = (v as f64) * 8_388_607.0_f64;
            let clamped = if scaled.is_finite() {
                scaled.round().clamp(-8_388_608.0_f64, 8_388_607.0_f64) as i32
            } else {
                0
            };
            cpal::I24::new(clamped).unwrap_or(cpal::I24::EQUILIBRIUM)
        };
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
            if ch == 1 {
                frame[0] = to_i24(0.5 * (l + r));
            } else {
                frame[0] = to_i24(l);
                frame[1] = to_i24(r);
                for extra in &mut frame[2..] {
                    *extra = cpal::I24::EQUILIBRIUM;
                }
            }
        }
        self.flush_batch(&batch);
    }

    pub fn fill_output_f64(&mut self, data: &mut [f64]) {
        self.drain_commands();
        let ch = self.out_channels;
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
            if ch == 1 {
                frame[0] = 0.5 * (l as f64 + r as f64);
            } else {
                frame[0] = l as f64;
                frame[1] = r as f64;
                for extra in &mut frame[2..] {
                    *extra = 0.0;
                }
            }
        }
        self.flush_batch(&batch);
    }

    pub fn fill_output_u8(&mut self, data: &mut [u8]) {
        self.drain_commands();
        let ch = self.out_channels;
        let to_u8 = |v: f32| -> u8 {
            if v.is_finite() {
                ((v * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                128
            }
        };
        let mut batch = RenderBatch::default();
        for frame in data.chunks_mut(ch) {
            let (l, r) = self.next_stereo_frame(&mut batch);
            if ch == 1 {
                frame[0] = to_u8(0.5 * (l + r));
            } else {
                frame[0] = to_u8(l);
                frame[1] = to_u8(r);
                for extra in &mut frame[2..] {
                    *extra = 128;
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
                generation: 1,
            })
            .unwrap();

        let mut out = [0.0_f32; 4];
        mixer.render_stereo_f32(&mut out);
        assert!(!telemetry.active_deck_drained.load(Ordering::Relaxed));

        drop(prod);
        mixer.render_stereo_f32(&mut out);
        assert!(telemetry.active_deck_drained.load(Ordering::Relaxed));
    }

    #[test]
    fn peak_and_rms_telemetry_tracks_rendered_audio_and_resets_when_paused_or_silent() {
        let sr = 48_000_u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(32);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(32);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(sr, 2, 1.0, false, cmd_rx, garbage_tx, Arc::clone(&telemetry));

        let read_levels = |tel: &MixerSharedTelemetry| -> (f32, f32, f32, f32) {
            (
                f32::from_bits(tel.peak_left_bits.load(Ordering::Relaxed)),
                f32::from_bits(tel.peak_right_bits.load(Ordering::Relaxed)),
                f32::from_bits(tel.rms_left_bits.load(Ordering::Relaxed)),
                f32::from_bits(tel.rms_right_bits.load(Ordering::Relaxed)),
            )
        };

        // Initially paused -> levels are 0.0.
        assert_eq!(read_levels(&telemetry), (0.0, 0.0, 0.0, 0.0));

        // Feed stereo sine wave: 480 Hz (100 samples/cycle at 48 kHz), L amp = 0.8, R amp = 0.4.
        let frames = 2_000;
        let (mut prod, cons) = RingBuffer::<f32>::new(frames * 4);
        for i in 0..frames {
            let phase = std::f32::consts::TAU * 480.0 * (i as f32) / (sr as f32);
            prod.push(phase.sin() * 0.8).unwrap();
            prod.push(phase.sin() * 0.4).unwrap();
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

        // Warm past the 5 ms (240 frame) anti-click micro-fade.
        let mut warmup = vec![0.0_f32; 500 * 2];
        mixer.render_stereo_f32(&mut warmup);

        // Render 1000 frames (exact 10 cycles of 480 Hz) at unity volume.
        let mut out = vec![0.0_f32; 1_000 * 2];
        mixer.render_stereo_f32(&mut out);
        let (pl, pr, rl, rr) = read_levels(&telemetry);
        let expected_rms_l = 0.8 / std::f32::consts::SQRT_2;
        let expected_rms_r = 0.4 / std::f32::consts::SQRT_2;
        assert!((pl - 0.8).abs() < 0.01, "peak_left={pl}");
        assert!((pr - 0.4).abs() < 0.01, "peak_right={pr}");
        assert!((rl - expected_rms_l).abs() < 0.01, "rms_left={rl}");
        assert!((rr - expected_rms_r).abs() < 0.01, "rms_right={rr}");

        // Volume scaling affects metered levels (post-volume).
        for i in 0..1_500 {
            let phase = std::f32::consts::TAU * 480.0 * (i as f32) / (sr as f32);
            prod.push(phase.sin() * 0.8).unwrap();
            prod.push(phase.sin() * 0.4).unwrap();
        }
        cmd_tx.push(MixerCommand::SetVolume(0.5)).unwrap();
        mixer.render_stereo_f32(&mut warmup);
        mixer.render_stereo_f32(&mut out);
        let (pl2, pr2, rl2, rr2) = read_levels(&telemetry);
        assert!((pl2 - 0.4).abs() < 0.01, "post-volume peak_left={pl2}");
        assert!((pr2 - 0.2).abs() < 0.01, "post-volume peak_right={pr2}");
        assert!((rl2 - expected_rms_l * 0.5).abs() < 0.01, "post-volume rms_left={rl2}");
        assert!((rr2 - expected_rms_r * 0.5).abs() < 0.01, "post-volume rms_right={rr2}");

        // EQ boost affects metered levels (post-EQ) and fill_output_f32 updates telemetry too.
        for i in 0..1_500 {
            let phase = std::f32::consts::TAU * 1000.0 * (i as f32) / (sr as f32);
            prod.push(phase.sin() * 0.4).unwrap();
            prod.push(phase.sin() * 0.2).unwrap();
        }
        cmd_tx.push(MixerCommand::SetVolume(1.0)).unwrap();
        cmd_tx
            .push(MixerCommand::SetEq {
                enabled: true,
                bands_db: [0.0, 0.0, 6.0, 0.0, 0.0],
            })
            .unwrap();
        mixer.fill_output_f32(&mut warmup);
        mixer.fill_output_f32(&mut out);
        let (pl_eq, pr_eq, rl_eq, rr_eq) = read_levels(&telemetry);
        // +6 dB (~2x) at 1 kHz boosts 0.4 -> ~0.8 and 0.2 -> ~0.4.
        assert!(pl_eq > 0.7 && pl_eq <= 1.0, "post-EQ peak_left={pl_eq}");
        assert!(pr_eq > 0.35 && pr_eq <= 1.0, "post-EQ peak_right={pr_eq}");
        assert!(rl_eq > 0.45 && rl_eq <= 1.0, "post-EQ rms_left={rl_eq}");
        assert!(rr_eq > 0.22 && rr_eq <= 1.0, "post-EQ rms_right={rr_eq}");

        // Pause immediately resets all four level meters to 0.0.
        cmd_tx.push(MixerCommand::Pause).unwrap();
        mixer.render_stereo_f32(&mut warmup);
        assert_eq!(read_levels(&telemetry), (0.0, 0.0, 0.0, 0.0));

        // Resume with flat EQ and silent (zero) samples keeps all four level meters at 0.0.
        let (mut silent_prod, silent_cons) = RingBuffer::<f32>::new(2_048);
        for _ in 0..1_024 {
            silent_prod.push(0.0).unwrap();
            silent_prod.push(0.0).unwrap();
        }
        cmd_tx
            .push(MixerCommand::SetEq {
                enabled: false,
                bands_db: [0.0; 5],
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: silent_cons,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 2,
            })
            .unwrap();
        mixer.render_stereo_f32(&mut warmup);
        assert_eq!(read_levels(&telemetry), (0.0, 0.0, 0.0, 0.0));
    }
}

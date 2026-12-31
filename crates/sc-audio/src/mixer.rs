use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use cpal::Sample;
use rtrb::{Consumer, Producer};
use sc_model::{CrossfadeCurve, DeckId, TransitionDspFx};

use crate::dsp::{
    AntiClickRamp, FiveBandEq, SafetyLimiter, StereoReverb, TransitionDsp, clamp_finite,
    cubic_hermite, evaluate_crossfade_gains, soft_clip,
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
    /// Swaps the ringbuffer consumer for `deck` (only if `generation` matches).
    ///
    /// For the active deck, this clears `seek_pending`, resumes `master_ramp` over 5 ms if playing,
    /// and preserves `active_frames_played` without resetting it so `sc-app`'s
    /// `seek_base_secs + (engine_pos - engine_pos_at_seek)` position math remains monotonic.
    SwapDeckConsumer {
        deck: DeckId,
        consumer: Consumer<f32>,
        generation: u64,
    },
    ClearDeck(DeckId),
    StartCrossfade {
        duration_secs: f32,
        curve: CrossfadeCurve,
        fx: TransitionDspFx,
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
    /// Fades `master_ramp` to `0.0` and sets `seek_pending` so once silence is reached the mixer
    /// stops popping the pre-seek deck, freezes `active_frames_played`, and suppresses underruns
    /// until the active-deck `SwapDeckConsumer` arrives or recovery clears `seek_pending`.
    BeginSeekFade,
    /// Clears `seek_pending` and restores `master_ramp` to `1.0` if playing.
    CancelSeekFade,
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
    SetDeckAutoLevelGain {
        deck: DeckId,
        generation: u64,
        gain: f32,
        ramp_ms: u32,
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
    pub crossfade_in_frames: AtomicU64,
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
            crossfade_in_frames: AtomicU64::new(0),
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

const UNITY_FRAC_SLEW: f64 = 0.002;

struct DeckSlot {
    consumer: Option<Consumer<f32>>,
    auto_level_ramp: AntiClickRamp,
    env: AntiClickRamp,
    generation: u64,
    hist_l: [f32; 4],
    hist_r: [f32; 4],
    last_l: f32,
    last_r: f32,
    drain_l: [f32; 2],
    drain_r: [f32; 2],
    drain_len: u8,
    frac_pos: f64,
    primed: bool,
    prime_filled: u8,
}

impl DeckSlot {
    fn empty() -> Self {
        Self {
            consumer: None,
            auto_level_ramp: AntiClickRamp::new(1.0),
            env: AntiClickRamp::new(0.0),
            generation: 0,
            hist_l: [0.0; 4],
            hist_r: [0.0; 4],
            last_l: 0.0,
            last_r: 0.0,
            drain_l: [0.0; 2],
            drain_r: [0.0; 2],
            drain_len: 0,
            frac_pos: 0.0,
            primed: false,
            prime_filled: 0,
        }
    }

    #[inline]
    fn reset_varispeed(&mut self) {
        self.hist_l = [0.0; 4];
        self.hist_r = [0.0; 4];
        self.last_l = 0.0;
        self.last_r = 0.0;
        self.drain_l = [0.0; 2];
        self.drain_r = [0.0; 2];
        self.drain_len = 0;
        self.frac_pos = 0.0;
        self.primed = false;
        self.prime_filled = 0;
    }

    #[inline]
    fn has_audio(&self) -> bool {
        !self.is_drained()
    }

    #[inline]
    fn is_abandoned(&self) -> bool {
        self.consumer.as_ref().is_none_or(Consumer::is_abandoned)
    }

    #[inline]
    fn is_drained(&self) -> bool {
        self.drain_len == 0
            && self
                .consumer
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
                (l, r, true)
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
    fn pop_buffered_or_ring(&mut self, underruns: &mut u64) -> (f32, f32, bool, bool) {
        if self.drain_len > 0 {
            let l = self.drain_l[0];
            let r = self.drain_r[0];
            self.drain_l[0] = self.drain_l[1];
            self.drain_r[0] = self.drain_r[1];
            self.drain_len -= 1;
            return (l, r, true, false);
        }
        let (l, r, ok) = self.pop_stereo(underruns);
        (l, r, ok, true)
    }

    #[inline]
    fn pop_stereo_varispeed(&mut self, speed: f32, underruns: &mut u64) -> (f32, f32, u64) {
        let at_unity = (speed - 1.0).abs() < 1e-4;
        if at_unity && !self.primed {
            let (l, r, ok, from_ring) = self.pop_buffered_or_ring(underruns);
            if ok {
                self.last_l = l;
                self.last_r = r;
                return (l, r, u64::from(from_ring));
            }
            return (0.0, 0.0, 0);
        }

        let mut consumed = 0u64;
        if !self.primed {
            if self.prime_filled == 0 {
                let mut u = 0u64;
                let (l0, r0, ok0, from_ring0) = self.pop_buffered_or_ring(&mut u);
                if !ok0 {
                    if self.is_abandoned() {
                        return (0.0, 0.0, 0);
                    }
                    if u > 0 {
                        *underruns += 1;
                    }
                    return (0.0, 0.0, 0);
                }
                if from_ring0 {
                    consumed += 1;
                }
                self.hist_l = [self.last_l, self.last_l, l0, l0];
                self.hist_r = [self.last_r, self.last_r, r0, r0];
                self.prime_filled = 1;
            }
            if self.prime_filled == 1 {
                let mut u = 0u64;
                let (l1, r1, ok1, from_ring1) = self.pop_buffered_or_ring(&mut u);
                if ok1 {
                    if from_ring1 {
                        consumed += 1;
                    }
                    self.hist_l[3] = l1;
                    self.hist_r[3] = r1;
                    self.prime_filled = 2;
                    self.frac_pos = 0.0;
                    self.primed = true;
                } else if self.is_abandoned() {
                    self.prime_filled = 2;
                    self.frac_pos = 0.0;
                    self.primed = true;
                } else {
                    if u > 0 {
                        *underruns += 1;
                    }
                    return (self.last_l, self.last_r, consumed);
                }
            }
        }

        if at_unity && self.frac_pos < 1e-3 {
            // Re-engage unity bypass without discarding the two buffered lookahead samples.
            let out_l = self.hist_l[1];
            let out_r = self.hist_r[1];
            self.drain_l = [self.hist_l[2], self.hist_l[3]];
            self.drain_r = [self.hist_r[2], self.hist_r[3]];
            self.drain_len = 2;
            self.last_l = out_l;
            self.last_r = out_r;
            self.primed = false;
            self.prime_filled = 0;
            self.frac_pos = 0.0;
            return (out_l, out_r, consumed);
        }

        // Interpolate BEFORE advancing `frac_pos` so entering varispeed starts continuously at `last`.
        let frac = clamp_finite(self.frac_pos as f32, 0.0, 1.0, 0.0);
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
        self.last_l = out_l;
        self.last_r = out_r;

        let step = if at_unity {
            if self.frac_pos <= 0.5 {
                1.0 - self.frac_pos.min(UNITY_FRAC_SLEW)
            } else {
                1.0 + (1.0 - self.frac_pos).min(UNITY_FRAC_SLEW)
            }
        } else {
            speed as f64
        };
        let prev_frac = self.frac_pos;
        let mut shifted = 0u64;
        self.frac_pos += step;
        while self.frac_pos >= 1.0 {
            let mut u = 0u64;
            let (nl, nr, ok, from_ring) = self.pop_buffered_or_ring(&mut u);
            if ok {
                self.hist_l = [self.hist_l[1], self.hist_l[2], self.hist_l[3], nl];
                self.hist_r = [self.hist_r[1], self.hist_r[2], self.hist_r[3], nr];
                if from_ring {
                    consumed += 1;
                }
                shifted += 1;
                self.frac_pos -= 1.0;
            } else if self.is_abandoned() {
                self.hist_l = [self.hist_l[1], self.hist_l[2], self.hist_l[3], 0.0];
                self.hist_r = [self.hist_r[1], self.hist_r[2], self.hist_r[3], 0.0];
                shifted += 1;
                self.frac_pos -= 1.0;
            } else {
                // Transient underrun: hold `frac_pos` without shifting `0.0` into `hist[3]`,
                // counting at most 1 underrun per output frame.
                if u > 0 {
                    *underruns += 1;
                }
                self.frac_pos = if shifted == 0 {
                    prev_frac
                } else {
                    self.frac_pos.min(1.0)
                };
                break;
            }
        }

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
    crossfade_in_frames: Option<u64>,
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
    seek_pending: bool,
    reverb_cleared_while_paused: bool,
    master_ramp: AntiClickRamp,
    volume: f32,
    muted: bool,
    volume_ramp: AntiClickRamp,
    speed_ramp: AntiClickRamp,
    eq: FiveBandEq,
    reverb: StereoReverb,
    transition_dsp: TransitionDsp,
    limiter: SafetyLimiter,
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
    duck_release_secs: f32,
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
            seek_pending: false,
            reverb_cleared_while_paused: true,
            master_ramp: AntiClickRamp::new(0.0),
            volume: vol,
            muted,
            volume_ramp: AntiClickRamp::new(if muted { 0.0 } else { vol }),
            speed_ramp: AntiClickRamp::new(1.0),
            eq: FiveBandEq::new(sr),
            reverb: StereoReverb::new(sr),
            transition_dsp: TransitionDsp::new(sr),
            limiter: SafetyLimiter::new(sr),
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
            duck_release_secs: 0.44,
            duck_release_frames: ((sr as f32) * 0.44).round() as usize,
            cmd_rx,
            garbage_tx,
            telemetry,
        }
    }

    pub fn set_output_format(&mut self, sample_rate: u32, out_channels: usize) {
        let new_sr = sample_rate.max(8_000);
        self.sample_rate = new_sr;
        self.out_channels = out_channels.max(1);
        self.micro_fade_frames = ((self.sample_rate * MICRO_FADE_MS) / 1000).max(16) as usize;
        self.duck_release_frames =
            ((self.duck_release_secs * self.sample_rate as f32).round() as usize).max(16);
        self.eq.set_sample_rate(self.sample_rate);
        self.reverb.set_sample_rate(self.sample_rate);
        self.transition_dsp.set_sample_rate(self.sample_rate);
        self.limiter.set_sample_rate(self.sample_rate);
    }

    #[inline]
    fn reset_dsp_states(&mut self) {
        self.reverb.clear();
        self.eq.reset_state();
        self.limiter.reset();
        self.transition_dsp.reset();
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
                    slot.auto_level_ramp
                        .set_immediate(clamp_finite(auto_level_gain, 0.1, 4.0, 1.0));
                    slot.generation = generation;
                    if make_active {
                        self.active_deck = deck;
                        self.crossfade_active = false;
                        self.solo_fade = SoloFade::None;
                        self.preempt_pending = false;
                        self.preempt_fade.set_immediate(1.0);
                        self.seek_pending = false;
                        self.reverb_cleared_while_paused = false;
                        self.reset_dsp_states();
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
                        self.seek_pending = false;
                        self.reset_dsp_states();
                        self.telemetry
                            .active_deck_drained
                            .store(false, Ordering::Relaxed);
                        if self.playing {
                            self.reverb_cleared_while_paused = false;
                            self.master_ramp.ramp_to(1.0, micro);
                        }
                    }
                }
                MixerCommand::ClearDeck(deck) => {
                    let old = self.slot_mut(deck).consumer.take();
                    self.retire_consumer(old);
                    let slot = self.slot_mut(deck);
                    slot.reset_varispeed();
                    slot.env.set_immediate(0.0);
                    slot.generation = slot.generation.wrapping_add(1);
                    if deck == self.active_deck {
                        self.seek_pending = false;
                        self.reset_dsp_states();
                    }
                }
                MixerCommand::StartCrossfade {
                    duration_secs,
                    curve,
                    fx,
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
                        self.seek_pending = false;
                        self.reverb_cleared_while_paused = false;
                        self.master_ramp.ramp_to(1.0, micro);
                        self.preempt_fade.set_immediate(1.0);
                        let dur = clamp_finite(duration_secs, 0.05, 300.0, 2.0);
                        self.crossfade_curve = curve;
                        self.crossfade_cursor = 0;
                        self.crossfade_in_frames = 0;
                        self.crossfade_total =
                            ((dur * self.sample_rate as f32).round() as u64).max(1);
                        self.crossfade_active = true;
                        self.transition_dsp.start(fx);
                        self.solo_fade = SoloFade::None;
                        self.preempt_pending = false;
                        self.telemetry
                            .crossfade_in_frames
                            .store(0, Ordering::Relaxed);
                        self.telemetry
                            .crossfade_progress_bits
                            .store(0.0_f32.to_bits(), Ordering::Relaxed);
                        self.telemetry
                            .crossfade_active
                            .store(true, Ordering::Release);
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
                        if self.crossfade_active {
                            self.transition_dsp.reset();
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
                        if !self.playing || (self.seek_pending && self.master_ramp.current() <= 1e-6) {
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
                        self.seek_pending = false;
                        self.reverb_cleared_while_paused = false;
                        self.reset_dsp_states();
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
                    self.seek_pending = false;
                    self.reverb_cleared_while_paused = false;
                    self.solo_fade = SoloFade::None;
                    self.master_ramp.ramp_to(1.0, self.micro_fade_frames);
                    self.telemetry.playing.store(true, Ordering::Relaxed);
                }
                MixerCommand::BeginSeekFade => {
                    self.seek_pending = true;
                    self.master_ramp.ramp_to(0.0, self.micro_fade_frames);
                }
                MixerCommand::CancelSeekFade => {
                    self.seek_pending = false;
                    if self.playing {
                        self.reverb_cleared_while_paused = false;
                        self.master_ramp.ramp_to(1.0, self.micro_fade_frames);
                    }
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
                    self.slot_mut(deck)
                        .auto_level_ramp
                        .set_immediate(clamp_finite(gain, 0.1, 4.0, 1.0));
                }
                MixerCommand::SetDeckAutoLevelGain {
                    deck,
                    generation,
                    gain,
                    ramp_ms,
                } => {
                    let sr = self.sample_rate;
                    let slot = self.slot_mut(deck);
                    if generation == 0 || slot.generation == generation {
                        let target = clamp_finite(gain, 0.1, 4.0, 1.0);
                        let frames = ((sr as u64 * ramp_ms as u64) / 1000) as usize;
                        if frames == 0 {
                            slot.auto_level_ramp.set_immediate(target);
                        } else {
                            slot.auto_level_ramp.ramp_to(target, frames);
                        }
                    }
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
                    self.duck_release_secs = rel_s;
                    self.duck_release_frames =
                        ((self.duck_release_secs * self.sample_rate as f32).round() as usize)
                            .max(16);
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
        self.seek_pending = false;
        self.reset_dsp_states();
        if self.playing {
            let micro = self.micro_fade_frames;
            self.reverb_cleared_while_paused = false;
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
        if let Some(cf_in) = batch.crossfade_in_frames {
            self.telemetry
                .crossfade_in_frames
                .store(cf_in, Ordering::Relaxed);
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
            if !self.reverb_cleared_while_paused {
                self.reset_dsp_states();
                self.reverb_cleared_while_paused = true;
            }
            batch.output_frames += 1;
            if self.voice_consumer.is_none() && voice_sample == 0.0 {
                batch.observe_output(0.0, 0.0);
                return (0.0, 0.0);
            }
            let v_out = soft_clip(voice_sample * vol);
            batch.observe_output(v_out, v_out);
            return (v_out, v_out);
        }

        // Once seek fade hits silence, stop popping the old deck, freeze `active_frames_played`,
        // and suppress underruns until active-deck `SwapDeckConsumer` arrives or recovery fires.
        // Recover on `is_abandoned()` (not `is_drained()`) because we stopped popping while muted,
        // so `slots()` would never drain below 2 if the producer exited with buffered samples left.
        if self.seek_pending && master <= 1e-6 && !self.crossfade_active && !self.preempt_pending {
            let active_abandoned = match self.active_deck {
                DeckId::A => self.deck_a.is_abandoned(),
                DeckId::B => self.deck_b.is_abandoned(),
            };
            if active_abandoned {
                self.seek_pending = false;
                if self.playing {
                    self.reverb_cleared_while_paused = false;
                    self.master_ramp.ramp_to(1.0, self.micro_fade_frames);
                }
            } else {
                batch.output_frames += 1;
                if self.voice_consumer.is_none() && voice_sample == 0.0 {
                    batch.observe_output(0.0, 0.0);
                    return (0.0, 0.0);
                }
                let v_out = soft_clip(voice_sample * vol);
                batch.observe_output(v_out, v_out);
                return (v_out, v_out);
            }
        }

        let speed = self.speed_ramp.next_value();
        let (mut l, mut r) = if self.crossfade_active {
            let progress = (self.crossfade_cursor as f32 / self.crossfade_total.max(1) as f32).min(1.0);
            let (g_out, g_in) = evaluate_crossfade_gains(&self.crossfade_curve, progress);
            let (out_l, out_r, out_ag, in_l, in_r, in_ag, in_consumed) = match self.active_deck {
                DeckId::A => {
                    let (al, ar, _) = self.deck_a.pop_stereo_varispeed(speed, &mut batch.underruns);
                    let a_ag = self.deck_a.auto_level_ramp.next_value();
                    let (bl, br, bc) =
                        self.deck_b.pop_stereo_varispeed(speed, &mut batch.underruns);
                    let b_ag = self.deck_b.auto_level_ramp.next_value();
                    (al, ar, a_ag, bl, br, b_ag, bc)
                }
                DeckId::B => {
                    let (bl, br, _) = self.deck_b.pop_stereo_varispeed(speed, &mut batch.underruns);
                    let b_ag = self.deck_b.auto_level_ramp.next_value();
                    let (al, ar, ac) =
                        self.deck_a.pop_stereo_varispeed(speed, &mut batch.underruns);
                    let a_ag = self.deck_a.auto_level_ramp.next_value();
                    (bl, br, b_ag, al, ar, a_ag, ac)
                }
            };
            let (mix_l, mix_r) = self.transition_dsp.process_crossfade_frame(
                progress,
                out_l * out_ag,
                out_r * out_ag,
                in_l * in_ag,
                in_r * in_ag,
                g_out,
                g_in,
            );
            self.crossfade_cursor += 1;
            self.crossfade_in_frames += in_consumed;
            batch.crossfade_in_frames = Some(self.crossfade_in_frames);
            batch.crossfade_progress_bits = Some(progress.to_bits());
            if self.crossfade_cursor >= self.crossfade_total {
                self.transition_dsp.finish_crossfade();
                let old_active = self.active_deck;
                let new_active = Self::other(old_active);
                let old_cons = self.slot_mut(old_active).consumer.take();
                self.retire_consumer(old_cons);
                self.active_deck = new_active;
                self.crossfade_active = false;
                if self.playing {
                    self.master_ramp.ramp_to(1.0, self.micro_fade_frames);
                }
                // Publish incoming frame count BEFORE clearing crossfade_active / incrementing
                // crossfades_completed so concurrent telemetry reads hand off seamlessly.
                self.telemetry
                    .active_frames_played
                    .store(self.crossfade_in_frames, Ordering::Release);
                batch.active_frames_reset = Some(self.crossfade_in_frames);
                batch.active_frames_delta = 0;
                batch.active_deck_drained = Some(false);
                self.telemetry
                    .active_deck
                    .store(deck_code(new_active), Ordering::Relaxed);
                self.telemetry
                    .crossfade_active
                    .store(false, Ordering::Release);
                self.telemetry
                    .crossfades_completed
                    .fetch_add(1, Ordering::Release);
            }
            (mix_l, mix_r)
        } else {
            let (mut al, mut ar, consumed, env_g, auto_g, is_drained) = match self.active_deck {
                DeckId::A => {
                    let (x, y, c) = self.deck_a.pop_stereo_varispeed(speed, &mut batch.underruns);
                    (
                        x,
                        y,
                        c,
                        self.deck_a.env.next_value(),
                        self.deck_a.auto_level_ramp.next_value(),
                        self.deck_a.is_drained(),
                    )
                }
                DeckId::B => {
                    let (x, y, c) = self.deck_b.pop_stereo_varispeed(speed, &mut batch.underruns);
                    (
                        x,
                        y,
                        c,
                        self.deck_b.env.next_value(),
                        self.deck_b.auto_level_ramp.next_value(),
                        self.deck_b.is_drained(),
                    )
                }
            };
            if self.playing && matches!(self.solo_fade, SoloFade::None) && !self.preempt_pending {
                batch.active_deck_drained = Some(is_drained);
            }
            let combined_g = env_g * auto_g;
            al *= combined_g;
            ar *= combined_g;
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
                self.seek_pending = false;
                self.reset_dsp_states();
                self.reverb_cleared_while_paused = true;
                self.master_ramp.set_immediate(0.0);
                self.telemetry.playing.store(false, Ordering::Relaxed);
                let active = self.active_deck;
                let old_cons = self.slot_mut(active).consumer.take();
                self.retire_consumer(old_cons);
                batch.output_frames += 1;
                if self.voice_consumer.is_none() && voice_sample == 0.0 {
                    batch.observe_output(0.0, 0.0);
                    return (0.0, 0.0);
                }
                let v_out = soft_clip(voice_sample * vol);
                batch.observe_output(v_out, v_out);
                return (v_out, v_out);
            } else if self.preempt_pending {
                let pf = self.preempt_fade.next_value();
                al *= pf;
                ar *= pf;
                if !self.preempt_fade.is_ramping() {
                    self.finish_preempt_swap(Some(batch));
                    batch.output_frames += 1;
                    if self.voice_consumer.is_none() && voice_sample == 0.0 {
                        batch.observe_output(0.0, 0.0);
                        return (0.0, 0.0);
                    }
                    let v_out = soft_clip(voice_sample * vol);
                    batch.observe_output(v_out, v_out);
                    return (v_out, v_out);
                }
            }
            if consumed > 0 {
                batch.active_frames_delta += consumed;
            }
            self.transition_dsp.process_post_tail(al, ar)
        };

        (l, r) = self.eq.process_stereo(l, r);
        (l, r) = self.reverb.process_stereo(l, r);
        let music_gain = master * duck;
        batch.output_frames += 1;
        let (lim_l, lim_r) = self.limiter.process_stereo(
            (l * music_gain + voice_sample) * vol,
            (r * music_gain + voice_sample) * vol,
        );
        let out_l = soft_clip(lim_l);
        let out_r = soft_clip(lim_r);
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

    #[test]
    fn begin_seek_fade_freezes_position_and_underruns_and_recovers_safely() {
        let sr = 48_000_u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(16);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(16);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(sr, 2, 1.0, false, cmd_rx, garbage_tx, Arc::clone(&telemetry));

        let (mut prod, cons) = RingBuffer::<f32>::new(4_096);
        for _ in 0..500 {
            prod.push(0.5).unwrap();
            prod.push(-0.5).unwrap();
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

        let mut out = vec![0.0_f32; 512 * 2];
        mixer.render_stereo_f32(&mut out);
        cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
        mixer.render_stereo_f32(&mut out);
        let pos_after_fade = telemetry.active_frames_played.load(Ordering::Relaxed);
        let underruns_after_fade = telemetry.underruns.load(Ordering::Relaxed);

        // Drain 48,000 more frames while seek is pending with an empty-ish alive producer:
        // position MUST freeze, underruns MUST stay frozen, output MUST be silence.
        let mut block = vec![0.0_f32; 1_024 * 2];
        for _ in 0..47 {
            mixer.render_stereo_f32(&mut block);
            assert!(block.iter().all(|&s| s == 0.0));
        }
        assert_eq!(telemetry.active_frames_played.load(Ordering::Relaxed), pos_after_fade);
        assert_eq!(telemetry.underruns.load(Ordering::Relaxed), underruns_after_fade);

        // Explicit CancelSeekFade clears seek_pending and restores master_ramp.
        for _ in 0..600 {
            prod.push(0.5).unwrap();
            prod.push(-0.5).unwrap();
        }
        cmd_tx.push(MixerCommand::CancelSeekFade).unwrap();
        mixer.render_stereo_f32(&mut out);
        let tail_l = out[out.len() - 2];
        assert!(tail_l > 0.35, "expected CancelSeekFade to restore output, got {tail_l}");

        // Abandoned producer while seek_pending WITH >= 2 buffered samples remaining must still recover.
        for _ in 0..1_000 {
            prod.push(0.5).unwrap();
            prod.push(-0.5).unwrap();
        }
        cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
        mixer.render_stereo_f32(&mut out);
        assert!(mixer.seek_pending);
        let remaining_samples = mixer.deck_a.consumer.as_ref().unwrap().slots();
        assert!(
            remaining_samples >= 2,
            "expected >= 2 buffered samples remaining, got {remaining_samples}"
        );
        drop(prod);
        mixer.render_stereo_f32(&mut out);
        assert!(!mixer.seek_pending, "abandoned non-empty producer must clear seek_pending");
        assert_eq!(mixer.master_ramp.target(), 1.0, "abandoned non-empty producer must restore master_ramp");
        assert!(out[out.len() - 2] > 0.35, "remaining buffered audio should resume after seek recovery");

        // Direct BeginSeekFade + empty abandoned consumer clears seek_pending and restores master_ramp.
        let (dead_p2, dead_c2) = RingBuffer::<f32>::new(16);
        drop(dead_p2);
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: dead_c2,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 3,
            })
            .unwrap();
        cmd_tx.push(MixerCommand::BeginSeekFade).unwrap();
        mixer.render_stereo_f32(&mut out);
        assert!(!mixer.seek_pending);
        assert_eq!(mixer.master_ramp.target(), 1.0);
        assert!(telemetry.active_deck_drained.load(Ordering::Relaxed));
    }

    #[test]
    fn set_output_format_rescales_duck_release_duration() {
        let (_cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(8);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(8);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(48_000, 2, 1.0, false, cmd_rx, garbage_tx, telemetry);
        let initial_secs = mixer.duck_release_secs as f64;

        for sr in [96_000, 44_100, 192_000, 48_000, 8_000, 48_000] {
            mixer.set_output_format(sr, 2);
        }
        assert_eq!(
            mixer.duck_release_frames,
            ((0.44_f32 * 48_000.0).round() as usize),
            "repeated sample-rate toggles must not drift"
        );
        mixer.set_output_format(96_000, 2);
        let secs_96k = mixer.duck_release_frames as f64 / 96_000.0;
        assert!((secs_96k - initial_secs).abs() < 1e-4, "96k={secs_96k} init={initial_secs}");

        mixer.set_output_format(44_100, 2);
        let secs_44k = mixer.duck_release_frames as f64 / 44_100.0;
        assert!((secs_44k - initial_secs).abs() < 1e-4, "44k={secs_44k} init={initial_secs}");
    }

    #[test]
    fn varispeed_smooth_entry_unity_reentry_and_transient_underrun() {
        let mut slot = DeckSlot::empty();
        let (mut prod, cons) = RingBuffer::<f32>::new(4_096);
        // Push linear ramp 0.00, 0.01, 0.02, ..., 0.99 * 10 (1000 frames).
        for i in 0..1_000usize {
            let v = (i as f32) * 0.001;
            prod.push(v).unwrap();
            prod.push(-v).unwrap();
        }
        slot.consumer = Some(cons);

        let mut underruns = 0u64;
        // 1. Unity pops establish `last_l`/`last_r`.
        for i in 0..50usize {
            let (l, r, c) = slot.pop_stereo_varispeed(1.0, &mut underruns);
            assert_eq!(c, 1);
            assert!((l - (i as f32) * 0.001).abs() < 1e-6);
            assert!((r + (i as f32) * 0.001).abs() < 1e-6);
        }
        let prev_l = slot.last_l; // 0.049

        // 2. Entering varispeed starts continuously from `prev_l` (no jump/click).
        let (entry_l, _, _) = slot.pop_stereo_varispeed(1.15, &mut underruns);
        assert!(
            (entry_l - prev_l).abs() < 1e-6,
            "expected continuous varispeed entry at {prev_l}, got {entry_l}"
        );
        let mut last = entry_l;
        for _ in 0..120 {
            let (l, _, _) = slot.pop_stereo_varispeed(1.15, &mut underruns);
            assert!(
                (l - last).abs() < 0.003,
                "click on varispeed ramp: prev={last} cur={l}"
            );
            last = l;
        }
        assert!(slot.primed);

        // 3. Settling back to unity nudges `frac_pos` to 0.0 and drains lookahead without skipping.
        let mut reentered = false;
        for _ in 0..400 {
            let (l, _, _) = slot.pop_stereo_varispeed(1.0, &mut underruns);
            assert!(
                (l - last).abs() < 0.003,
                "click during unity re-entry: prev={last} cur={l}"
            );
            last = l;
            if !slot.primed && slot.drain_len == 0 {
                reentered = true;
                break;
            }
        }
        assert!(reentered, "expected unity bypass to re-engage cleanly");
        assert_eq!(underruns, 0);

        // 4. Transient underrun holds `frac_pos`, does NOT shift 0.0 into hist[3], and counts <= 1 underrun/frame.
        let mut slot2 = DeckSlot::empty();
        let (mut prod2, cons2) = RingBuffer::<f32>::new(16);
        for _ in 0..2 {
            prod2.push(0.5).unwrap();
            prod2.push(0.5).unwrap();
        }
        slot2.consumer = Some(cons2);
        let mut u2 = 0u64;
        // Prime varispeed consuming both frames; advancing by 1.5 hits 1 transient underrun on this frame.
        let _ = slot2.pop_stereo_varispeed(1.5, &mut u2);
        assert_eq!(u2, 1, "expected at most 1 underrun on priming output frame");
        let hist_before = slot2.hist_l;
        let frac_before = slot2.frac_pos;
        let u2_before = u2;
        let (ul, ur, uc) = slot2.pop_stereo_varispeed(1.5, &mut u2);
        assert_eq!(uc, 0);
        assert_eq!(u2 - u2_before, 1, "expected at most 1 underrun per output frame");
        assert_eq!(slot2.hist_l, hist_before, "transient underrun must not shift 0.0 into hist[3]");
        assert_eq!(slot2.frac_pos, frac_before, "transient underrun must hold frac_pos");
        assert!(ul.is_finite() && ur.is_finite());
        // Pushing 2 fresh frames resumes cleanly.
        prod2.push(0.5).unwrap();
        prod2.push(0.5).unwrap();
        prod2.push(0.5).unwrap();
        prod2.push(0.5).unwrap();
        let (rl, _, rc) = slot2.pop_stereo_varispeed(1.5, &mut u2);
        assert!(rc > 0);
        assert!(rl.abs() < 1e-6, "expected held frame 0.0 on first resume call, got {rl}");
        let (rl2, _, _) = slot2.pop_stereo_varispeed(1.5, &mut u2);
        assert!((rl2 - 0.5).abs() < 0.05, "expected resumed signal ~0.5, got {rl2}");
    }

    #[test]
    fn reverb_and_eq_cleared_on_discontinuities_and_paused_silence() {
        let sr = 48_000_u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(32);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(32);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer = DualDeckMixer::new(sr, 2, 1.0, false, cmd_rx, garbage_tx, telemetry);

        let (mut pa, ca) = RingBuffer::<f32>::new(48_000 * 2);
        let (mut pb, cb) = RingBuffer::<f32>::new(48_000 * 2);
        for _ in 0..8_000 {
            pa.push(0.6).unwrap();
            pa.push(0.6).unwrap();
            pb.push(0.6).unwrap();
            pb.push(0.6).unwrap();
        }
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: ca,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: cb,
                auto_level_gain: 1.0,
                make_active: false,
                generation: 2,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::SetReverb {
                mix: 0.5,
                room: 0.8,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::SetEq {
                enabled: true,
                bands_db: [9.0, 0.0, 0.0, 0.0, 0.0],
            })
            .unwrap();

        let mut buf = vec![0.0_f32; 2_048 * 2];
        mixer.render_stereo_f32(&mut buf);
        assert!(!mixer.reverb.is_cleared());

        // StartCrossfade must NOT clear reverb!
        cmd_tx
            .push(MixerCommand::StartCrossfade {
                duration_secs: 0.5,
                curve: CrossfadeCurve::Smooth,
                fx: TransitionDspFx::GainOnly,
            })
            .unwrap();
        let mut short_buf = vec![0.0_f32; 128 * 2];
        mixer.render_stereo_f32(&mut short_buf);
        assert!(!mixer.reverb.is_cleared(), "StartCrossfade must not clear reverb");

        // Pause -> once master reaches 0, reverb & EQ clear once.
        cmd_tx.push(MixerCommand::Pause).unwrap();
        mixer.render_stereo_f32(&mut buf);
        assert!(mixer.reverb_cleared_while_paused);
        assert!(mixer.reverb.is_cleared());

        // Resume and dirty reverb, then verify active-deck SwapDeckConsumer clears reverb.
        let (mut pa2, ca2) = RingBuffer::<f32>::new(48_000);
        for _ in 0..4_000 {
            pa2.push(0.6).unwrap();
            pa2.push(0.6).unwrap();
        }
        cmd_tx.push(MixerCommand::Resume).unwrap();
        mixer.render_stereo_f32(&mut short_buf);
        assert!(!mixer.reverb.is_cleared());
        let active_deck = mixer.active_deck;
        let active_gen = mixer.slot_mut(active_deck).generation;
        cmd_tx
            .push(MixerCommand::SwapDeckConsumer {
                deck: active_deck,
                consumer: ca2,
                generation: active_gen,
            })
            .unwrap();
        mixer.drain_commands();
        assert!(mixer.reverb.is_cleared(), "active-deck SwapDeckConsumer must clear reverb");

        // Dirty reverb, then verify LoadDeck { make_active: true } clears reverb.
        mixer.render_stereo_f32(&mut short_buf);
        assert!(!mixer.reverb.is_cleared());
        let (mut pa3, ca3) = RingBuffer::<f32>::new(48_000);
        for _ in 0..4_000 {
            pa3.push(0.6).unwrap();
            pa3.push(0.6).unwrap();
        }
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: ca3,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 10,
            })
            .unwrap();
        mixer.drain_commands();
        assert!(mixer.reverb.is_cleared(), "LoadDeck(make_active: true) must clear reverb");

        // Dirty reverb, then verify SoloFade::FadeOut completion clears reverb.
        mixer.render_stereo_f32(&mut short_buf);
        assert!(!mixer.reverb.is_cleared());
        cmd_tx
            .push(MixerCommand::StartFadeOut {
                duration_secs: 0.05,
                curve: CrossfadeCurve::Smooth,
            })
            .unwrap();
        let mut fade_buf = vec![0.0_f32; 2_500 * 2];
        mixer.render_stereo_f32(&mut fade_buf);
        assert!(mixer.reverb.is_cleared(), "SoloFade::FadeOut completion must clear reverb");
    }

    #[test]
    fn start_crossfade_with_reverb_afterglow_renders_wet_tail_after_completion() {
        let sr = 48_000_u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(16);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(16);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer =
            DualDeckMixer::new(sr, 2, 1.0, false, cmd_rx, garbage_tx, Arc::clone(&telemetry));

        let (mut pa, ca) = RingBuffer::<f32>::new(sr as usize * 4);
        let (mut pb, cb) = RingBuffer::<f32>::new(sr as usize * 4);
        for i in 0..sr as usize {
            let s = (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin() * 0.6;
            pa.push(s).unwrap();
            pa.push(s).unwrap();
            // Silent incoming deck so post-crossfade audio is purely the afterglow wet tail.
            pb.push(0.0).unwrap();
            pb.push(0.0).unwrap();
        }
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: ca,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: cb,
                auto_level_gain: 1.0,
                make_active: false,
                generation: 2,
            })
            .unwrap();

        let mut warmup = vec![0.0_f32; 512 * 2];
        mixer.render_stereo_f32(&mut warmup);

        // 0.25 s crossfade (12,000 frames) with ReverbAfterglow.
        cmd_tx
            .push(MixerCommand::StartCrossfade {
                duration_secs: 0.25,
                curve: CrossfadeCurve::Smooth,
                fx: TransitionDspFx::ReverbAfterglow,
            })
            .unwrap();
        let mut xfade = vec![0.0_f32; 12_000 * 2];
        mixer.render_stereo_f32(&mut xfade);
        assert_eq!(telemetry.crossfades_completed.load(Ordering::Relaxed), 1);
        assert_eq!(telemetry.active_deck.load(Ordering::Relaxed), 1);

        // Render the 0.5 s (24,000 frame) post-crossfade tail on a silent Deck B.
        let mut tail = vec![0.0_f32; 24_000 * 2];
        mixer.render_stereo_f32(&mut tail);
        assert!(tail.iter().all(|s| s.is_finite()));
        let rms = |slice: &[f32]| -> f32 {
            let sum: f64 = slice.iter().map(|&v| (v as f64) * (v as f64)).sum();
            (sum / slice.len().max(1) as f64).sqrt() as f32
        };
        let early_rms = rms(&tail[..4_000 * 2]);
        let late_rms = rms(&tail[tail.len() - 4_000 * 2..]);
        assert!(
            early_rms > 1e-3,
            "expected non-zero afterglow tail after crossfade completion, got {early_rms}"
        );
        assert!(
            late_rms < early_rms,
            "expected decaying afterglow tail: late={late_rms} early={early_rms}"
        );

        // After the 0.5 s tail expires, output returns strictly to silence.
        let mut after = vec![0.0_f32; 512 * 2];
        mixer.render_stereo_f32(&mut after);
        assert!(after.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn crossfade_telemetry_reports_live_incoming_position_and_hands_off_seamlessly() {
        let sr = 48_000_u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<MixerCommand>::new(16);
        let (garbage_tx, _garbage_rx) = RingBuffer::<Consumer<f32>>::new(16);
        let telemetry = MixerSharedTelemetry::new();
        let mut mixer =
            DualDeckMixer::new(sr, 2, 1.0, false, cmd_rx, garbage_tx, Arc::clone(&telemetry));

        let (mut pa, ca) = RingBuffer::<f32>::new(sr as usize * 4);
        let (mut pb, cb) = RingBuffer::<f32>::new(sr as usize * 4);
        for _ in 0..(sr as usize * 2) {
            pa.push(0.25).unwrap();
            pa.push(0.25).unwrap();
            pb.push(0.1).unwrap();
            pb.push(0.1).unwrap();
        }
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::A,
                consumer: ca,
                auto_level_gain: 1.0,
                make_active: true,
                generation: 1,
            })
            .unwrap();
        cmd_tx
            .push(MixerCommand::LoadDeck {
                deck: DeckId::B,
                consumer: cb,
                auto_level_gain: 1.0,
                make_active: false,
                generation: 2,
            })
            .unwrap();

        // Advance Deck A by 1.0 s (48,000 frames) so outgoing pos is far ahead of incoming Deck B.
        let mut pre = vec![0.0_f32; sr as usize * 2];
        mixer.render_stereo_f32(&mut pre);
        assert!(telemetry.active_frames_played.load(Ordering::Relaxed) >= sr as u64 - 16);

        // Start a 0.5 s (24,000 frame) crossfade.
        cmd_tx
            .push(MixerCommand::StartCrossfade {
                duration_secs: 0.5,
                curve: CrossfadeCurve::Smooth,
                fx: TransitionDspFx::GainOnly,
            })
            .unwrap();
        let mut block1 = vec![0.0_f32; 6_000 * 2];
        mixer.render_stereo_f32(&mut block1);
        let tel1 = crate::EngineTelemetry::from_shared(&telemetry, sr);
        assert!(tel1.crossfade_active);
        assert!(
            tel1.crossfade_in_position_secs > 0.05,
            "expected live incoming position > 0.05s, got {}",
            tel1.crossfade_in_position_secs
        );

        let mut block2 = vec![0.0_f32; 6_000 * 2];
        mixer.render_stereo_f32(&mut block2);
        let tel2 = crate::EngineTelemetry::from_shared(&telemetry, sr);
        assert!(tel2.crossfade_active);
        assert!(
            tel2.crossfade_in_position_secs > tel1.crossfade_in_position_secs,
            "expected monotonic incoming position: {} -> {}",
            tel1.crossfade_in_position_secs,
            tel2.crossfade_in_position_secs
        );

        // Finish remaining 12,000 frames of crossfade.
        let mut block3 = vec![0.0_f32; 12_000 * 2];
        mixer.render_stereo_f32(&mut block3);
        let tel3 = crate::EngineTelemetry::from_shared(&telemetry, sr);
        assert!(!tel3.crossfade_active);
        assert_eq!(tel3.crossfades_completed, 1);
        assert!(
            tel3.active_position_secs >= tel2.crossfade_in_position_secs
                && tel3.active_position_secs < 1.0,
            "expected seamless handoff to Deck B position, got {}",
            tel3.active_position_secs
        );
    }
}

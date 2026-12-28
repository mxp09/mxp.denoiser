use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, SampleFormat, SizedSample};
use serde::{Deserialize, Serialize};

use crate::audio_io::{AudioBuffer, TARGET_SAMPLE_RATE, resample_audio};
use crate::error::{AudioError, AudioResult};
use crate::loudness::{LoudnessStats, measure_loudness};

const SILENCE_THRESHOLD_LUFS: f64 = -69.5;
const MAX_MATCH_GAIN_DB: f64 = 18.0;
const CROSSFADE_SECS: f32 = 0.005;
const METER_RELEASE_SECS: f32 = 0.25;

#[inline]
fn pack_cursor(epoch: u32, pos: u32) -> u64 {
    ((epoch as u64) << 32) | (pos as u64)
}

#[inline]
fn unpack_cursor(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

/// Active playback source for sample-synchronized A/B (or 3-way Separator) comparison.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ABSource {
    Original,
    Processed,
    Instrumental,
}

impl ABSource {
    fn to_u8(self) -> u8 {
        match self {
            ABSource::Original => 0,
            ABSource::Processed => 1,
            ABSource::Instrumental => 2,
        }
    }

    fn from_u8(val: u8) -> Self {
        match val {
            1 => ABSource::Processed,
            2 => ABSource::Instrumental,
            _ => ABSource::Original,
        }
    }
}

/// Serializable playback state snapshot for UI synchronization.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub is_loaded: bool,
    pub is_playing: bool,
    pub active_source: ABSource,
    pub loudness_match: bool,
    pub match_gain_db: f64,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub position_sample: usize,
    pub total_samples: usize,
    pub loop_region: Option<(f64, f64)>,
    pub has_audio_device: bool,
    #[serde(default)]
    pub has_instrumental: bool,
    #[serde(default)]
    pub peak_l: f32,
    #[serde(default)]
    pub peak_r: f32,
}

/// Sample-aligned, sample-rate-matched planar buffers for zero-latency A/B/C switching.
#[derive(Clone, Debug)]
pub struct AlignedAudioPair {
    pub sample_rate: u32,
    pub num_channels: usize,
    pub total_samples: usize,
    pub original: Vec<Vec<f32>>,
    pub processed: Vec<Vec<f32>>,
    pub instrumental: Option<Vec<Vec<f32>>>,
    pub match_gain_lin: f32,
    pub match_gain_db: f64,
}

/// Lock-free real-time playback kernel shared between the audio callback and control handle.
pub struct PlaybackKernel {
    is_loaded: AtomicBool,
    is_playing: AtomicBool,
    has_audio_device: AtomicBool,
    has_instrumental: AtomicBool,
    target_source: AtomicU8,
    loudness_match: AtomicBool,
    match_gain_db_bits: AtomicU64,
    w_orig_bits: AtomicU32,
    w_proc_bits: AtomicU32,
    w_inst_bits: AtomicU32,
    peak_l_bits: AtomicU32,
    peak_r_bits: AtomicU32,
    sample_rate: AtomicU32,
    total_samples: AtomicUsize,
    /// Packed `(seek_epoch: u32 << 32) | (position_sample: u32)` preventing seek overwrite races.
    cursor_packed: AtomicU64,
    loop_enabled: AtomicBool,
    loop_start_sample: AtomicUsize,
    loop_end_sample: AtomicUsize,
    buffer_generation: AtomicU64,
    pending_pair: Mutex<Option<Arc<AlignedAudioPair>>>,
    current_pair: RwLock<Option<Arc<AlignedAudioPair>>>,
}

impl PlaybackKernel {
    /// Creates a new unloaded playback kernel configured for `target_sample_rate`.
    pub fn new(target_sample_rate: u32, has_audio_device: bool) -> Self {
        let sr = target_sample_rate.max(1);
        Self {
            is_loaded: AtomicBool::new(false),
            is_playing: AtomicBool::new(false),
            has_audio_device: AtomicBool::new(has_audio_device),
            has_instrumental: AtomicBool::new(false),
            target_source: AtomicU8::new(ABSource::Original.to_u8()),
            loudness_match: AtomicBool::new(false),
            match_gain_db_bits: AtomicU64::new(0.0_f64.to_bits()),
            w_orig_bits: AtomicU32::new(1.0_f32.to_bits()),
            w_proc_bits: AtomicU32::new(0.0_f32.to_bits()),
            w_inst_bits: AtomicU32::new(0.0_f32.to_bits()),
            peak_l_bits: AtomicU32::new(0.0_f32.to_bits()),
            peak_r_bits: AtomicU32::new(0.0_f32.to_bits()),
            sample_rate: AtomicU32::new(sr),
            total_samples: AtomicUsize::new(0),
            cursor_packed: AtomicU64::new(0),
            loop_enabled: AtomicBool::new(false),
            loop_start_sample: AtomicUsize::new(0),
            loop_end_sample: AtomicUsize::new(0),
            buffer_generation: AtomicU64::new(0),
            pending_pair: Mutex::new(None),
            current_pair: RwLock::new(None),
        }
    }

    pub fn target_sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Acquire).max(1)
    }

    fn set_cursor_new_epoch(&self, pos: usize) {
        let clamped = pos.min(u32::MAX as usize) as u32;
        let mut cur = self.cursor_packed.load(Ordering::Acquire);
        loop {
            let (epoch, _) = unpack_cursor(cur);
            let next = pack_cursor(epoch.wrapping_add(1), clamped);
            match self
                .cursor_packed
                .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    fn clear_peaks(&self) {
        self.peak_l_bits.store(0.0_f32.to_bits(), Ordering::Release);
        self.peak_r_bits.store(0.0_f32.to_bits(), Ordering::Release);
    }

    /// Renders the next interleaved `f32` frames from the currently loaded pair.
    pub fn render_next_frames(&self, out_interleaved: &mut [f32], out_channels: usize) {
        let pair = self
            .current_pair
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        self.render_with_pair(pair.as_deref(), out_interleaved, out_channels);
    }

    /// Real-time-safe frame renderer performing zero heap allocations and zero blocking locks.
    pub fn render_with_pair(
        &self,
        pair: Option<&AlignedAudioPair>,
        out_interleaved: &mut [f32],
        out_channels: usize,
    ) {
        if out_channels == 0 || out_interleaved.is_empty() {
            return;
        }

        let Some(pair) = pair.filter(|p| p.total_samples > 0 && p.num_channels > 0) else {
            out_interleaved.fill(0.0);
            self.clear_peaks();
            return;
        };

        if !self.is_loaded.load(Ordering::Acquire) || !self.is_playing.load(Ordering::Acquire) {
            out_interleaved.fill(0.0);
            return;
        }

        let start_cursor = self.cursor_packed.load(Ordering::Acquire);
        let (start_epoch, start_pos) = unpack_cursor(start_cursor);
        let mut pos = start_pos as usize;

        let target_src = ABSource::from_u8(self.target_source.load(Ordering::Acquire));
        let (t_orig, t_proc, t_inst) = match target_src {
            ABSource::Original => (1.0_f32, 0.0_f32, 0.0_f32),
            ABSource::Processed => (0.0_f32, 1.0_f32, 0.0_f32),
            ABSource::Instrumental => {
                if pair.instrumental.is_some() {
                    (0.0_f32, 0.0_f32, 1.0_f32)
                } else {
                    (0.0_f32, 1.0_f32, 0.0_f32)
                }
            }
        };

        let mut w_orig = f32::from_bits(self.w_orig_bits.load(Ordering::Acquire));
        let mut w_proc = f32::from_bits(self.w_proc_bits.load(Ordering::Acquire));
        let mut w_inst = f32::from_bits(self.w_inst_bits.load(Ordering::Acquire));

        let orig_gain = if self.loudness_match.load(Ordering::Acquire) {
            pair.match_gain_lin
        } else {
            1.0_f32
        };

        let loop_enabled = self.loop_enabled.load(Ordering::Acquire);
        let loop_start = self
            .loop_start_sample
            .load(Ordering::Acquire)
            .min(pair.total_samples);
        let loop_end = self
            .loop_end_sample
            .load(Ordering::Acquire)
            .min(pair.total_samples);
        let active_loop = loop_enabled && loop_end > loop_start;

        let crossfade_samples = (CROSSFADE_SECS * pair.sample_rate as f32).max(1.0);
        let step = 1.0_f32 / crossfade_samples;
        let mut ended = false;
        let mut block_peak_l = 0.0_f32;
        let mut block_peak_r = 0.0_f32;

        let mut chunks = out_interleaved.chunks_exact_mut(out_channels);
        let mut frames_rendered = 0usize;
        for frame in &mut chunks {
            if ended {
                frame.fill(0.0);
                continue;
            }

            if active_loop {
                if pos >= loop_end {
                    pos = loop_start;
                }
            } else if pos >= pair.total_samples {
                ended = true;
                frame.fill(0.0);
                continue;
            }

            w_orig = ramp_toward(w_orig, t_orig, step);
            w_proc = ramp_toward(w_proc, t_proc, step);
            w_inst = ramp_toward(w_inst, t_inst, step);

            let mix_ch = |src_ch: usize, p: usize| -> f32 {
                let a = pair.original[src_ch][p] * orig_gain;
                let b = pair.processed[src_ch][p];
                let c = pair
                    .instrumental
                    .as_ref()
                    .map(|inst| inst[src_ch][p])
                    .unwrap_or(0.0);
                (a * w_orig + b * w_proc + c * w_inst).clamp(-1.0, 1.0)
            };

            if pair.num_channels == 1 {
                let s = mix_ch(0, pos);
                block_peak_l = block_peak_l.max(s.abs());
                block_peak_r = block_peak_r.max(s.abs());
                if out_channels == 1 {
                    frame[0] = s;
                } else {
                    // Stereo outputs receive L/R; surround channels (>= 2) stay silent.
                    frame[0] = s;
                    frame[1] = s;
                    if out_channels > 2 {
                        frame[2..].fill(0.0);
                    }
                }
            } else if out_channels == 1 {
                let inv = 1.0_f32 / pair.num_channels as f32;
                let mut sum = 0.0_f32;
                for ch in 0..pair.num_channels {
                    sum += mix_ch(ch, pos);
                }
                let mono = (sum * inv).clamp(-1.0, 1.0);
                block_peak_l = block_peak_l.max(mono.abs());
                block_peak_r = block_peak_r.max(mono.abs());
                frame[0] = mono;
            } else {
                // Map channels 0 and 1 only; leave Center/LFE/Surrounds (>= 2) strictly silent.
                let l = mix_ch(0, pos);
                let r = mix_ch(1.min(pair.num_channels - 1), pos);
                block_peak_l = block_peak_l.max(l.abs());
                block_peak_r = block_peak_r.max(r.abs());
                frame[0] = l;
                frame[1] = r;
                if out_channels > 2 {
                    frame[2..].fill(0.0);
                }
            }

            pos += 1;
            frames_rendered += 1;
            if active_loop && pos >= loop_end {
                pos = loop_start;
            }
        }

        let rem = chunks.into_remainder();
        if !rem.is_empty() {
            rem.fill(0.0);
        }

        self.w_orig_bits.store(w_orig.to_bits(), Ordering::Release);
        self.w_proc_bits.store(w_proc.to_bits(), Ordering::Release);
        self.w_inst_bits.store(w_inst.to_bits(), Ordering::Release);

        // Exponential release peak meter update.
        let dt = frames_rendered as f32 / pair.sample_rate.max(1) as f32;
        let decay = (-dt / METER_RELEASE_SECS).exp();
        let prev_l = f32::from_bits(self.peak_l_bits.load(Ordering::Relaxed));
        let prev_r = f32::from_bits(self.peak_r_bits.load(Ordering::Relaxed));
        self.peak_l_bits
            .store(block_peak_l.max(prev_l * decay).to_bits(), Ordering::Release);
        self.peak_r_bits
            .store(block_peak_r.max(prev_r * decay).to_bits(), Ordering::Release);

        // Atomic CAS commit: never overwrite a newer seek/load epoch.
        let new_cursor = pack_cursor(start_epoch, pos.min(u32::MAX as usize) as u32);
        let _ = self.cursor_packed.compare_exchange(
            start_cursor,
            new_cursor,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if ended {
            self.is_playing.store(false, Ordering::Release);
            self.clear_peaks();
        }
    }
}

#[inline]
fn ramp_toward(current: f32, target: f32, step: f32) -> f32 {
    if (current - target).abs() <= step {
        target
    } else if current < target {
        current + step
    } else {
        current - step
    }
}

enum ControlMsg {
    EnsureStreamStarted,
    TryReopen,
    Shutdown,
}

struct InitResult {
    has_audio_device: bool,
    sample_rate: u32,
}

/// Thread-safe, sample-synchronized A/B/C audio player backed by `cpal` (with headless fallback).
pub struct SyncABPlayer {
    kernel: Arc<PlaybackKernel>,
    control_tx: Option<mpsc::Sender<ControlMsg>>,
    control_thread: Mutex<Option<JoinHandle<()>>>,
}

impl SyncABPlayer {
    /// Initializes a new player using the default output device, falling back to headless mode
    /// if no device responds within 2 seconds.
    pub fn new() -> Self {
        let kernel = Arc::new(PlaybackKernel::new(TARGET_SAMPLE_RATE, false));
        let (init_tx, init_rx) = mpsc::sync_channel::<InitResult>(1);
        let (ctrl_tx, ctrl_rx) = mpsc::channel::<ControlMsg>();

        let thread_kernel = Arc::clone(&kernel);
        let handle = thread::Builder::new()
            .name("mxp-ab-audio-ctrl".to_string())
            .spawn(move || {
                audio_control_loop(thread_kernel, init_tx, ctrl_rx);
            });

        match handle {
            Ok(join_handle) => {
                let init = init_rx
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap_or(InitResult {
                        has_audio_device: false,
                        sample_rate: TARGET_SAMPLE_RATE,
                    });
                kernel
                    .has_audio_device
                    .store(init.has_audio_device, Ordering::Release);
                kernel
                    .sample_rate
                    .store(init.sample_rate.max(1), Ordering::Release);

                Self {
                    kernel,
                    control_tx: Some(ctrl_tx),
                    control_thread: Mutex::new(Some(join_handle)),
                }
            }
            Err(err) => {
                tracing::warn!("Failed to spawn audio control thread, using headless mode: {}", err);
                Self {
                    kernel,
                    control_tx: None,
                    control_thread: Mutex::new(None),
                }
            }
        }
    }

    /// Creates a deterministic headless player without opening any OS audio device.
    pub fn new_headless() -> Self {
        Self {
            kernel: Arc::new(PlaybackKernel::new(TARGET_SAMPLE_RATE, false)),
            control_tx: None,
            control_thread: Mutex::new(None),
        }
    }

    pub fn kernel(&self) -> &Arc<PlaybackKernel> {
        &self.kernel
    }

    pub fn render_next_frames(&self, out_interleaved: &mut [f32], out_channels: usize) {
        self.kernel.render_next_frames(out_interleaved, out_channels);
    }

    /// Loads an Original/Processed pair, computing EBU R128 loudness match gain and attempting
    /// device reopen if previously disconnected.
    pub fn load_pair(
        &self,
        original: &AudioBuffer,
        processed: &AudioBuffer,
    ) -> AudioResult<PlayerSnapshot> {
        self.load_internal(original, processed, None)
    }

    /// Loads a 3-way Original / Vocals / Instrumental triplet for stem-separator auditioning.
    pub fn load_triplet(
        &self,
        original: &AudioBuffer,
        vocals: &AudioBuffer,
        instrumental: &AudioBuffer,
    ) -> AudioResult<PlayerSnapshot> {
        self.load_internal(original, vocals, Some(instrumental))
    }

    fn load_internal(
        &self,
        original: &AudioBuffer,
        processed: &AudioBuffer,
        instrumental: Option<&AudioBuffer>,
    ) -> AudioResult<PlayerSnapshot> {
        original.validate()?;
        processed.validate()?;
        if let Some(inst) = instrumental {
            inst.validate()?;
        }

        if !self.kernel.has_audio_device.load(Ordering::Acquire)
            && let Some(tx) = &self.control_tx
        {
            let _ = tx.send(ControlMsg::TryReopen);
        }

        let orig_stats = measure_loudness(original)?;
        let proc_stats = measure_loudness(processed)?;
        let (match_gain_db, match_gain_lin) = compute_match_gain(&orig_stats, &proc_stats);

        let target_sr = self.kernel.target_sample_rate();
        let orig_resampled = resample_audio(original, target_sr)?;
        let proc_resampled = resample_audio(processed, target_sr)?;
        let inst_resampled = instrumental
            .map(|inst| resample_audio(inst, target_sr))
            .transpose()?
            .map(|b| b.channels);

        let aligned = align_buffers(
            target_sr,
            orig_resampled.channels,
            proc_resampled.channels,
            inst_resampled,
            match_gain_lin,
            match_gain_db,
        );
        let has_inst = aligned.instrumental.is_some();
        let total_samples = aligned.total_samples;
        let pair = Arc::new(aligned);

        self.kernel.is_playing.store(false, Ordering::Release);
        self.kernel.set_cursor_new_epoch(0);
        self.kernel.loop_enabled.store(false, Ordering::Release);
        self.kernel.loop_start_sample.store(0, Ordering::Release);
        self.kernel.loop_end_sample.store(0, Ordering::Release);
        self.kernel.clear_peaks();

        let src = ABSource::from_u8(self.kernel.target_source.load(Ordering::Acquire));
        let (wo, wp, wi) = match src {
            ABSource::Original => (1.0_f32, 0.0_f32, 0.0_f32),
            ABSource::Processed => (0.0_f32, 1.0_f32, 0.0_f32),
            ABSource::Instrumental if has_inst => (0.0_f32, 0.0_f32, 1.0_f32),
            ABSource::Instrumental => (0.0_f32, 1.0_f32, 0.0_f32),
        };
        self.kernel.w_orig_bits.store(wo.to_bits(), Ordering::Release);
        self.kernel.w_proc_bits.store(wp.to_bits(), Ordering::Release);
        self.kernel.w_inst_bits.store(wi.to_bits(), Ordering::Release);
        self.kernel.has_instrumental.store(has_inst, Ordering::Release);

        self.kernel
            .match_gain_db_bits
            .store(match_gain_db.to_bits(), Ordering::Release);
        self.kernel
            .total_samples
            .store(total_samples, Ordering::Release);

        if let Ok(mut pending) = self.kernel.pending_pair.lock() {
            *pending = Some(Arc::clone(&pair));
        }
        if let Ok(mut current) = self.kernel.current_pair.write() {
            *current = Some(pair);
        }

        self.kernel.is_loaded.store(true, Ordering::Release);
        self.kernel.buffer_generation.fetch_add(1, Ordering::Release);

        Ok(self.snapshot())
    }

    pub fn unload(&self) {
        self.kernel.is_playing.store(false, Ordering::Release);
        self.kernel.is_loaded.store(false, Ordering::Release);
        self.kernel.has_instrumental.store(false, Ordering::Release);
        self.kernel.set_cursor_new_epoch(0);
        self.kernel.total_samples.store(0, Ordering::Release);
        self.kernel.loop_enabled.store(false, Ordering::Release);
        self.kernel.loop_start_sample.store(0, Ordering::Release);
        self.kernel.loop_end_sample.store(0, Ordering::Release);
        self.kernel
            .match_gain_db_bits
            .store(0.0_f64.to_bits(), Ordering::Release);
        self.kernel.clear_peaks();

        if let Ok(mut pending) = self.kernel.pending_pair.lock() {
            *pending = None;
        }
        if let Ok(mut current) = self.kernel.current_pair.write() {
            *current = None;
        }
        self.kernel.buffer_generation.fetch_add(1, Ordering::Release);
    }

    pub fn play(&self) {
        if !self.kernel.is_loaded.load(Ordering::Acquire) {
            return;
        }
        let total = self.kernel.total_samples.load(Ordering::Acquire);
        if total == 0 {
            return;
        }
        let (_, pos_u32) = unpack_cursor(self.kernel.cursor_packed.load(Ordering::Acquire));
        if (pos_u32 as usize) >= total {
            let restart = if self.kernel.loop_enabled.load(Ordering::Acquire) {
                self.kernel
                    .loop_start_sample
                    .load(Ordering::Acquire)
                    .min(total)
            } else {
                0
            };
            self.kernel.set_cursor_new_epoch(restart);
        }

        if let Some(tx) = &self.control_tx {
            let _ = tx.send(ControlMsg::EnsureStreamStarted);
        }
        self.kernel.is_playing.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.kernel.is_playing.store(false, Ordering::Release);
        self.kernel.clear_peaks();
    }

    pub fn stop(&self) {
        self.kernel.is_playing.store(false, Ordering::Release);
        self.kernel.set_cursor_new_epoch(0);
        self.kernel.clear_peaks();
    }

    pub fn set_source(&self, source: ABSource) {
        self.kernel
            .target_source
            .store(source.to_u8(), Ordering::Release);
    }

    pub fn set_loudness_match(&self, enabled: bool) {
        self.kernel.loudness_match.store(enabled, Ordering::Release);
    }

    pub fn seek_secs(&self, secs: f64) {
        let clamped_secs = if secs.is_finite() { secs.max(0.0) } else { 0.0 };
        let sr = self.kernel.target_sample_rate() as f64;
        let target_sample = (clamped_secs * sr).round() as usize;
        self.seek_sample(target_sample);
    }

    pub fn seek_sample(&self, sample: usize) {
        let total = self.kernel.total_samples.load(Ordering::Acquire);
        let clamped = sample.min(total);
        self.kernel.set_cursor_new_epoch(clamped);
    }

    pub fn set_loop_region(&self, region: Option<(f64, f64)>) {
        let Some((start_secs, end_secs)) = region else {
            self.kernel.loop_enabled.store(false, Ordering::Release);
            self.kernel.loop_start_sample.store(0, Ordering::Release);
            self.kernel.loop_end_sample.store(0, Ordering::Release);
            return;
        };

        if !start_secs.is_finite() || !end_secs.is_finite() {
            self.kernel.loop_enabled.store(false, Ordering::Release);
            return;
        }

        let total = self.kernel.total_samples.load(Ordering::Acquire);
        let sr = self.kernel.target_sample_rate() as f64;
        let start_sample = ((start_secs.max(0.0) * sr).round() as usize).min(total);
        let end_sample = ((end_secs.max(0.0) * sr).round() as usize).min(total);

        if end_sample <= start_sample {
            self.kernel.loop_enabled.store(false, Ordering::Release);
            self.kernel.loop_start_sample.store(0, Ordering::Release);
            self.kernel.loop_end_sample.store(0, Ordering::Release);
            return;
        }

        self.kernel
            .loop_start_sample
            .store(start_sample, Ordering::Release);
        self.kernel
            .loop_end_sample
            .store(end_sample, Ordering::Release);
        self.kernel.loop_enabled.store(true, Ordering::Release);
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        let is_loaded = self.kernel.is_loaded.load(Ordering::Acquire);
        let is_playing = self.kernel.is_playing.load(Ordering::Acquire);
        let active_source = ABSource::from_u8(self.kernel.target_source.load(Ordering::Acquire));
        let loudness_match = self.kernel.loudness_match.load(Ordering::Acquire);
        let match_gain_db = f64::from_bits(self.kernel.match_gain_db_bits.load(Ordering::Acquire));
        let sr = self.kernel.target_sample_rate() as f64;
        let total_samples = self.kernel.total_samples.load(Ordering::Acquire);
        let (_, pos_u32) = unpack_cursor(self.kernel.cursor_packed.load(Ordering::Acquire));
        let position_sample = (pos_u32 as usize).min(total_samples);

        let loop_region = if self.kernel.loop_enabled.load(Ordering::Acquire) {
            let start = self
                .kernel
                .loop_start_sample
                .load(Ordering::Acquire)
                .min(total_samples);
            let end = self
                .kernel
                .loop_end_sample
                .load(Ordering::Acquire)
                .min(total_samples);
            if end > start {
                Some((start as f64 / sr, end as f64 / sr))
            } else {
                None
            }
        } else {
            None
        };

        PlayerSnapshot {
            is_loaded,
            is_playing,
            active_source,
            loudness_match,
            match_gain_db,
            position_secs: position_sample as f64 / sr,
            duration_secs: total_samples as f64 / sr,
            position_sample,
            total_samples,
            loop_region,
            has_audio_device: self.kernel.has_audio_device.load(Ordering::Acquire),
            has_instrumental: self.kernel.has_instrumental.load(Ordering::Acquire),
            peak_l: f32::from_bits(self.kernel.peak_l_bits.load(Ordering::Acquire)),
            peak_r: f32::from_bits(self.kernel.peak_r_bits.load(Ordering::Acquire)),
        }
    }
}

impl Default for SyncABPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SyncABPlayer {
    fn drop(&mut self) {
        if let Some(tx) = self.control_tx.take() {
            let _ = tx.send(ControlMsg::Shutdown);
        }
        if let Ok(mut guard) = self.control_thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

fn compute_match_gain(orig: &LoudnessStats, proc_stats: &LoudnessStats) -> (f64, f32) {
    if !orig.integrated_lufs.is_finite()
        || !proc_stats.integrated_lufs.is_finite()
        || orig.integrated_lufs <= SILENCE_THRESHOLD_LUFS
        || proc_stats.integrated_lufs <= SILENCE_THRESHOLD_LUFS
    {
        return (0.0, 1.0);
    }

    let raw_diff_db = proc_stats.integrated_lufs - orig.integrated_lufs;
    let clamped_db = raw_diff_db.clamp(-MAX_MATCH_GAIN_DB, MAX_MATCH_GAIN_DB);
    let lin = 10.0_f64.powf(clamped_db / 20.0) as f32;
    (clamped_db, lin)
}

fn align_buffers(
    sample_rate: u32,
    mut orig_channels: Vec<Vec<f32>>,
    mut proc_channels: Vec<Vec<f32>>,
    mut inst_channels: Option<Vec<Vec<f32>>>,
    match_gain_lin: f32,
    match_gain_db: f64,
) -> AlignedAudioPair {
    let inst_ch = inst_channels.as_ref().map(Vec::len).unwrap_or(0);
    let num_channels = orig_channels
        .len()
        .max(proc_channels.len())
        .max(inst_ch)
        .max(1);
    normalize_channel_count(&mut orig_channels, num_channels);
    normalize_channel_count(&mut proc_channels, num_channels);
    if let Some(ref mut inst) = inst_channels {
        normalize_channel_count(inst, num_channels);
    }

    let orig_len = orig_channels.first().map(Vec::len).unwrap_or(0);
    let proc_len = proc_channels.first().map(Vec::len).unwrap_or(0);
    let inst_len = inst_channels
        .as_ref()
        .and_then(|c| c.first())
        .map(Vec::len)
        .unwrap_or(0);
    let total_samples = orig_len.max(proc_len).max(inst_len);

    for ch in &mut orig_channels {
        ch.resize(total_samples, 0.0);
    }
    for ch in &mut proc_channels {
        ch.resize(total_samples, 0.0);
    }
    if let Some(ref mut inst) = inst_channels {
        for ch in inst.iter_mut() {
            ch.resize(total_samples, 0.0);
        }
    }

    AlignedAudioPair {
        sample_rate,
        num_channels,
        total_samples,
        original: orig_channels,
        processed: proc_channels,
        instrumental: inst_channels,
        match_gain_lin,
        match_gain_db,
    }
}

fn normalize_channel_count(channels: &mut Vec<Vec<f32>>, target_channels: usize) {
    if channels.len() == target_channels {
        return;
    }
    if channels.is_empty() {
        channels.resize_with(target_channels, Vec::new);
        return;
    }
    if channels.len() < target_channels {
        let base_len = channels.len();
        for idx in base_len..target_channels {
            let src = channels[idx % base_len].clone();
            channels.push(src);
        }
    } else {
        channels.truncate(target_channels);
    }
}

fn audio_control_loop(
    kernel: Arc<PlaybackKernel>,
    init_tx: mpsc::SyncSender<InitResult>,
    ctrl_rx: mpsc::Receiver<ControlMsg>,
) {
    let (garbage_tx, garbage_rx) = mpsc::channel::<Arc<AlignedAudioPair>>();
    let mut stream_state: Option<(cpal::Stream, bool)> = None;

    match open_cpal_stream(Arc::clone(&kernel), garbage_tx.clone()) {
        Ok((stream, sample_rate)) => {
            let _ = init_tx.send(InitResult {
                has_audio_device: true,
                sample_rate,
            });
            stream_state = Some((stream, false));
        }
        Err(err) => {
            tracing::warn!("No audio output stream available ({}); running headless", err);
            let _ = init_tx.send(InitResult {
                has_audio_device: false,
                sample_rate: TARGET_SAMPLE_RATE,
            });
        }
    }

    loop {
        // Drain retired Arc<AlignedAudioPair> buffers off the real-time thread.
        while garbage_rx.try_recv().is_ok() {}

        match ctrl_rx.recv_timeout(Duration::from_millis(200)) {
            Ok(ControlMsg::EnsureStreamStarted) => {
                if let Some((ref stream, ref mut started)) = stream_state
                    && !*started
                {
                    match stream.play() {
                        Ok(()) => *started = true,
                        Err(err) => {
                            tracing::warn!("Failed to start audio stream: {}", err);
                            stream_state = None;
                            kernel.has_audio_device.store(false, Ordering::Release);
                        }
                    }
                }
            }
            Ok(ControlMsg::TryReopen) => {
                if stream_state.is_none()
                    && let Ok((stream, sr)) = open_cpal_stream(Arc::clone(&kernel), garbage_tx.clone())
                {
                    kernel.sample_rate.store(sr.max(1), Ordering::Release);
                    kernel.has_audio_device.store(true, Ordering::Release);
                    stream_state = Some((stream, false));
                }
            }
            Ok(ControlMsg::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    drop(stream_state);
    while garbage_rx.try_recv().is_ok() {}
}

fn open_cpal_stream(
    kernel: Arc<PlaybackKernel>,
    garbage_tx: mpsc::Sender<Arc<AlignedAudioPair>>,
) -> AudioResult<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| AudioError::Hardware("No default audio output device".to_string()))?;

    let supported_config = device
        .default_output_config()
        .map_err(|e| AudioError::Hardware(format!("Failed to read default output config: {}", e)))?;

    let sample_rate = supported_config.sample_rate();
    let channels = supported_config.channels() as usize;
    let sample_format = supported_config.sample_format();
    let stream_config: cpal::StreamConfig = supported_config.into();

    let stream = match sample_format {
        SampleFormat::F32 => {
            build_typed_stream::<f32>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::F64 => {
            build_typed_stream::<f64>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::I8 => {
            build_typed_stream::<i8>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::I16 => {
            build_typed_stream::<i16>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::I24 => {
            build_typed_stream::<I24>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::I32 => {
            build_typed_stream::<i32>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::I64 => {
            build_typed_stream::<i64>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::U8 => {
            build_typed_stream::<u8>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::U16 => {
            build_typed_stream::<u16>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::U32 => {
            build_typed_stream::<u32>(&device, stream_config, channels, kernel, garbage_tx)
        }
        SampleFormat::U64 => {
            build_typed_stream::<u64>(&device, stream_config, channels, kernel, garbage_tx)
        }
        other => Err(AudioError::Hardware(format!(
            "Unsupported output sample format: {}",
            other
        ))),
    }?;

    Ok((stream, sample_rate))
}

fn build_typed_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    out_channels: usize,
    kernel: Arc<PlaybackKernel>,
    garbage_tx: mpsc::Sender<Arc<AlignedAudioPair>>,
) -> AudioResult<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let mut scratch_f32: Vec<f32> = Vec::with_capacity(4096 * out_channels.max(1));
    let mut local_pair: Option<Arc<AlignedAudioPair>> = None;
    let mut local_gen: u64 = 0;

    let err_fn = |err: cpal::Error| {
        tracing::warn!("Audio output stream error: {}", err);
    };

    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let current_gen = kernel.buffer_generation.load(Ordering::Acquire);
                if current_gen != local_gen
                    && let Ok(guard) = kernel.pending_pair.try_lock()
                {
                    let next_pair = guard.clone();
                    if let Some(old) = std::mem::replace(&mut local_pair, next_pair) {
                        // Offload Arc drop to the control thread so deallocation never runs on RT thread.
                        let _ = garbage_tx.send(old);
                    }
                    local_gen = current_gen;
                }
                if scratch_f32.len() < data.len() {
                    scratch_f32.resize(data.len(), 0.0);
                }
                let buf = &mut scratch_f32[..data.len()];
                kernel.render_with_pair(local_pair.as_deref(), buf, out_channels);
                let is_float_fmt = matches!(T::FORMAT, SampleFormat::F32 | SampleFormat::F64);
                for (dst, &src) in data.iter_mut().zip(buf.iter()) {
                    let s = if is_float_fmt {
                        src
                    } else {
                        src.clamp(-1.0, 0.999_999_94)
                    };
                    *dst = T::from_sample(s);
                }
            },
            err_fn,
            None,
        )
        .map_err(|e| AudioError::Hardware(format!("Failed to build output stream: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn make_sine_buffer(sample_rate: u32, channels: usize, secs: f64, amp: f32) -> AudioBuffer {
        let frames = (sample_rate as f64 * secs).round() as usize;
        let ch: Vec<f32> = (0..frames)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                amp * (2.0 * PI * 1000.0 * t).sin()
            })
            .collect();
        AudioBuffer::from_channels(sample_rate, vec![ch; channels])
    }

    #[test]
    fn test_surround_maps_stereo_only_and_silences_extra_channels() {
        let player = SyncABPlayer::new_headless();
        let sr = 48_000_u32;
        let orig = AudioBuffer::from_channels(sr, vec![vec![0.4; 256], vec![-0.3; 256]]);
        let proc_b = orig.clone();
        player.load_pair(&orig, &proc_b).unwrap();
        player.play();

        let mut out = vec![9.0_f32; 16 * 6]; // 5.1 (6 channels)
        player.render_next_frames(&mut out, 6);
        for frame in out.as_chunks::<6>().0 {
            assert!((frame[0] - 0.4).abs() < 1e-6);
            assert!((frame[1] - (-0.3)).abs() < 1e-6);
            assert_eq!(frame[2], 0.0);
            assert_eq!(frame[3], 0.0);
            assert_eq!(frame[4], 0.0);
            assert_eq!(frame[5], 0.0);
        }
    }

    #[test]
    fn test_triplet_3way_switch_and_peak_meters() {
        let player = SyncABPlayer::new_headless();
        let sr = 48_000_u32;
        let orig = AudioBuffer::from_channels(sr, vec![vec![0.2; 2000]]);
        let vocals = AudioBuffer::from_channels(sr, vec![vec![0.5; 2000]]);
        let inst = AudioBuffer::from_channels(sr, vec![vec![0.8; 2000]]);

        let snap = player.load_triplet(&orig, &vocals, &inst).unwrap();
        assert!(snap.has_instrumental);

        player.set_source(ABSource::Instrumental);
        player.play();
        let mut buf = vec![0.0_f32; 500 * 2];
        player.render_next_frames(&mut buf, 2);
        let after = player.snapshot();
        assert!(after.peak_l > 0.7 && after.peak_r > 0.7);
        assert!((buf[998] - 0.8).abs() < 1e-3);
    }

    #[test]
    fn test_packed_cursor_seek_epoch_atomic_cas() {
        let player = SyncABPlayer::new_headless();
        let orig = make_sine_buffer(48_000, 1, 1.0, 0.2);
        let proc_b = orig.clone();
        player.load_pair(&orig, &proc_b).unwrap();

        let (e0, p0) = unpack_cursor(player.kernel().cursor_packed.load(Ordering::Acquire));
        player.seek_sample(12_345);
        let (e1, p1) = unpack_cursor(player.kernel().cursor_packed.load(Ordering::Acquire));
        assert_eq!(e1, e0.wrapping_add(1));
        assert_eq!(p1, 12_345);
        assert_ne!(p0, p1);
    }

    #[test]
    fn test_peaks_clear_on_natural_end() {
        let player = SyncABPlayer::new_headless();
        let orig = AudioBuffer::from_channels(48_000, vec![vec![0.6; 64]]);
        player.load_pair(&orig, &orig).unwrap();
        player.play();

        let mut buf = vec![0.0_f32; 32 * 2];
        player.render_next_frames(&mut buf, 2);
        let mid = player.snapshot();
        assert!(mid.is_playing);
        assert!(mid.peak_l > 0.5 && mid.peak_r > 0.5);

        let mut buf2 = vec![0.0_f32; 64 * 2];
        player.render_next_frames(&mut buf2, 2);
        let done = player.snapshot();
        assert!(!done.is_playing);
        assert_eq!(done.peak_l, 0.0);
        assert_eq!(done.peak_r, 0.0);
    }
}

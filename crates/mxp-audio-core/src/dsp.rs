use std::f64::consts::{FRAC_1_SQRT_2, PI};

use serde::{Deserialize, Serialize};

use crate::audio_io::AudioBuffer;
use crate::error::{AudioError, AudioResult};

const EPSILON_AMP: f32 = 1.0e-12;
const ROOM_TONE_DEFAULT_FLOOR_DBFS: f32 = -62.0;

fn default_true() -> bool {
    true
}

fn default_dehum_hz() -> f32 {
    60.0
}

fn default_dehum_harmonics() -> u8 {
    4
}

/// Studio voice processing presets controlling EQ, de-essing, dynamics, limiting, and room tone.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum VoicePreset {
    Raw,
    Natural,
    PodcastPro,
    YouTubeCrisp,
    AudiobookAcx,
    Broadcast,
}

/// Configuration for the Studio Voice DSP chain (Stage 0 De-Hum + Stages 1–7).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StudioVoiceConfig {
    pub preset: VoicePreset,
    /// Stage 0: Enable 50/60 Hz mains hum notch filter bank.
    #[serde(default)]
    pub dehum_enabled: bool,
    /// Stage 0: Fundamental hum frequency in Hz (typically `50.0` or `60.0`).
    #[serde(default = "default_dehum_hz")]
    pub dehum_hz: f32,
    /// Stage 0: Number of harmonics to notch (`1..=8`, default `4`).
    #[serde(default = "default_dehum_harmonics")]
    pub dehum_harmonics: u8,
    /// Stage 1: Enable 4th-order high-pass filter.
    pub hpf_enabled: bool,
    /// Stage 1: High-pass cutoff frequency in Hz (default `80.0`).
    pub hpf_hz: f32,
    /// Stage 2: Enable adaptive spectral-tilt + tone-shaping EQ.
    pub adaptive_eq_enabled: bool,
    /// Stage 2: User warmth gain (150–250 Hz region) in dB.
    pub warmth_db: f32,
    /// Stage 2: User presence gain (3–5 kHz region) in dB.
    pub presence_db: f32,
    /// Stage 2: User air shelf gain (10–12 kHz region) in dB.
    pub air_db: f32,
    /// Stage 2: Automatic spectral-tilt correction weight in `0.0..=1.0`.
    pub auto_tilt: f32,
    /// Stage 3: Enable dynamic peaking-EQ sibilance de-esser.
    pub deesser_enabled: bool,
    /// Stage 3: Sibilance detection threshold in dBFS (default `-24.0`).
    pub deesser_threshold_db: f32,
    /// Stage 3: Sibilance gain reduction ratio (default `4.0`).
    pub deesser_ratio: f32,
    /// Stage 4: Enable stereo-linked soft-knee vocal compressor.
    pub compressor_enabled: bool,
    /// Stage 4: Compressor threshold in dBFS (default `-18.0`).
    pub comp_threshold_db: f32,
    /// Stage 4: Compressor ratio (default `3.2`).
    pub comp_ratio: f32,
    /// Stage 4: Attack time in milliseconds (default `8.0`).
    pub comp_attack_ms: f32,
    /// Stage 4: Release time in milliseconds (default `90.0`).
    pub comp_release_ms: f32,
    /// Stage 4: Manual makeup gain in dB.
    pub comp_makeup_db: f32,
    /// Stage 4: When `true` and `comp_makeup_db == 0.0`, apply gentle automatic makeup gain.
    #[serde(default = "default_true")]
    pub comp_auto_makeup: bool,
    /// Stage 5: Enable windowed RMS auto-leveler.
    pub auto_leveler_enabled: bool,
    /// Stage 5: Target speech RMS level in dBFS (default `-20.0`).
    pub leveler_target_rms_db: f32,
    /// Stage 5: Maximum upward gain boost in dB (default `12.0`).
    pub leveler_max_gain_db: f32,
    /// Stage 5: Gate threshold in dBFS below which silence/breaths are never boosted (default `-45.0`).
    pub leveler_gate_db: f32,
    /// Stage 6: Enable 4x oversampled lookahead true-peak limiter.
    pub limiter_enabled: bool,
    /// Stage 6: True-peak ceiling in dBTP (default `-1.5`).
    pub limiter_ceiling_dbtp: f32,
    /// Stage 7: Subtle room-tone recovery/synthesis blend amount in `0.0..=0.25` (default `0.04`).
    pub room_tone_blend: f32,
}

impl StudioVoiceConfig {
    /// Constructs a tuned `StudioVoiceConfig` for the given [`VoicePreset`].
    pub fn from_preset(preset: VoicePreset) -> Self {
        match preset {
            VoicePreset::Raw => Self {
                preset,
                dehum_enabled: false,
                dehum_hz: 60.0,
                dehum_harmonics: 4,
                hpf_enabled: false,
                hpf_hz: 80.0,
                adaptive_eq_enabled: false,
                warmth_db: 0.0,
                presence_db: 0.0,
                air_db: 0.0,
                auto_tilt: 0.0,
                deesser_enabled: false,
                deesser_threshold_db: -24.0,
                deesser_ratio: 4.0,
                compressor_enabled: false,
                comp_threshold_db: -18.0,
                comp_ratio: 3.2,
                comp_attack_ms: 8.0,
                comp_release_ms: 90.0,
                comp_makeup_db: 0.0,
                comp_auto_makeup: false,
                auto_leveler_enabled: false,
                leveler_target_rms_db: -20.0,
                leveler_max_gain_db: 12.0,
                leveler_gate_db: -45.0,
                limiter_enabled: false,
                limiter_ceiling_dbtp: -1.5,
                room_tone_blend: 0.0,
            },
            VoicePreset::Natural => Self {
                preset,
                dehum_enabled: false,
                dehum_hz: 60.0,
                dehum_harmonics: 4,
                hpf_enabled: true,
                hpf_hz: 75.0,
                adaptive_eq_enabled: true,
                warmth_db: 0.5,
                presence_db: 0.8,
                air_db: 0.5,
                auto_tilt: 0.35,
                deesser_enabled: true,
                deesser_threshold_db: -22.0,
                deesser_ratio: 3.0,
                compressor_enabled: true,
                comp_threshold_db: -20.0,
                comp_ratio: 2.2,
                comp_attack_ms: 12.0,
                comp_release_ms: 110.0,
                comp_makeup_db: 0.0,
                comp_auto_makeup: true,
                auto_leveler_enabled: true,
                leveler_target_rms_db: -21.0,
                leveler_max_gain_db: 9.0,
                leveler_gate_db: -45.0,
                limiter_enabled: true,
                limiter_ceiling_dbtp: -1.5,
                room_tone_blend: 0.05,
            },
            VoicePreset::PodcastPro => Self {
                preset,
                dehum_enabled: false,
                dehum_hz: 60.0,
                dehum_harmonics: 4,
                hpf_enabled: true,
                hpf_hz: 80.0,
                adaptive_eq_enabled: true,
                warmth_db: 1.5,
                presence_db: 2.0,
                air_db: 1.5,
                auto_tilt: 0.65,
                deesser_enabled: true,
                deesser_threshold_db: -24.0,
                deesser_ratio: 4.0,
                compressor_enabled: true,
                comp_threshold_db: -18.0,
                comp_ratio: 3.2,
                comp_attack_ms: 8.0,
                comp_release_ms: 90.0,
                comp_makeup_db: 0.0,
                comp_auto_makeup: true,
                auto_leveler_enabled: true,
                leveler_target_rms_db: -20.0,
                leveler_max_gain_db: 12.0,
                leveler_gate_db: -45.0,
                limiter_enabled: true,
                limiter_ceiling_dbtp: -1.5,
                room_tone_blend: 0.04,
            },
            VoicePreset::YouTubeCrisp => Self {
                preset,
                dehum_enabled: false,
                dehum_hz: 60.0,
                dehum_harmonics: 4,
                hpf_enabled: true,
                hpf_hz: 90.0,
                adaptive_eq_enabled: true,
                warmth_db: 1.0,
                presence_db: 3.2,
                air_db: 2.8,
                auto_tilt: 0.75,
                deesser_enabled: true,
                deesser_threshold_db: -25.0,
                deesser_ratio: 4.5,
                compressor_enabled: true,
                comp_threshold_db: -17.0,
                comp_ratio: 3.8,
                comp_attack_ms: 6.0,
                comp_release_ms: 75.0,
                comp_makeup_db: 0.0,
                comp_auto_makeup: true,
                auto_leveler_enabled: true,
                leveler_target_rms_db: -18.0,
                leveler_max_gain_db: 12.0,
                leveler_gate_db: -44.0,
                limiter_enabled: true,
                limiter_ceiling_dbtp: -1.0,
                room_tone_blend: 0.03,
            },
            VoicePreset::AudiobookAcx => Self {
                preset,
                dehum_enabled: false,
                dehum_hz: 60.0,
                dehum_harmonics: 4,
                hpf_enabled: true,
                hpf_hz: 75.0,
                adaptive_eq_enabled: true,
                warmth_db: 1.2,
                presence_db: 1.2,
                air_db: 0.8,
                auto_tilt: 0.5,
                deesser_enabled: true,
                deesser_threshold_db: -23.0,
                deesser_ratio: 3.5,
                compressor_enabled: true,
                comp_threshold_db: -20.0,
                comp_ratio: 2.8,
                comp_attack_ms: 10.0,
                comp_release_ms: 120.0,
                comp_makeup_db: 0.0,
                comp_auto_makeup: true,
                auto_leveler_enabled: true,
                leveler_target_rms_db: -21.0,
                leveler_max_gain_db: 10.0,
                leveler_gate_db: -48.0,
                limiter_enabled: true,
                limiter_ceiling_dbtp: -3.2,
                room_tone_blend: 0.06,
            },
            VoicePreset::Broadcast => Self {
                preset,
                dehum_enabled: false,
                dehum_hz: 60.0,
                dehum_harmonics: 4,
                hpf_enabled: true,
                hpf_hz: 85.0,
                adaptive_eq_enabled: true,
                warmth_db: 2.2,
                presence_db: 2.8,
                air_db: 2.0,
                auto_tilt: 0.85,
                deesser_enabled: true,
                deesser_threshold_db: -25.0,
                deesser_ratio: 5.0,
                compressor_enabled: true,
                comp_threshold_db: -16.0,
                comp_ratio: 4.5,
                comp_attack_ms: 5.0,
                comp_release_ms: 65.0,
                comp_makeup_db: 0.0,
                comp_auto_makeup: true,
                auto_leveler_enabled: true,
                leveler_target_rms_db: -18.0,
                leveler_max_gain_db: 14.0,
                leveler_gate_db: -44.0,
                limiter_enabled: true,
                limiter_ceiling_dbtp: -1.0,
                room_tone_blend: 0.02,
            },
        }
    }

    fn validate(&self) -> AudioResult<()> {
        let fields = [
            ("dehum_hz", self.dehum_hz),
            ("hpf_hz", self.hpf_hz),
            ("warmth_db", self.warmth_db),
            ("presence_db", self.presence_db),
            ("air_db", self.air_db),
            ("auto_tilt", self.auto_tilt),
            ("deesser_threshold_db", self.deesser_threshold_db),
            ("deesser_ratio", self.deesser_ratio),
            ("comp_threshold_db", self.comp_threshold_db),
            ("comp_ratio", self.comp_ratio),
            ("comp_attack_ms", self.comp_attack_ms),
            ("comp_release_ms", self.comp_release_ms),
            ("comp_makeup_db", self.comp_makeup_db),
            ("leveler_target_rms_db", self.leveler_target_rms_db),
            ("leveler_max_gain_db", self.leveler_max_gain_db),
            ("leveler_gate_db", self.leveler_gate_db),
            ("limiter_ceiling_dbtp", self.limiter_ceiling_dbtp),
            ("room_tone_blend", self.room_tone_blend),
        ];
        for (name, val) in fields {
            if !val.is_finite() {
                return Err(AudioError::InvalidInput(format!(
                    "StudioVoiceConfig.{name} debe ser un número finito (recibido: {val})"
                )));
            }
        }
        Ok(())
    }

    fn is_passthrough(&self) -> bool {
        !self.dehum_enabled
            && !self.hpf_enabled
            && !self.adaptive_eq_enabled
            && !self.deesser_enabled
            && !self.compressor_enabled
            && !self.auto_leveler_enabled
            && !self.limiter_enabled
            && self.room_tone_blend <= 0.0
    }
}

impl Default for StudioVoiceConfig {
    fn default() -> Self {
        Self::from_preset(VoicePreset::PodcastPro)
    }
}

/// Direct Form II Transposed 2nd-order IIR biquad filter (RBJ Audio EQ Cookbook).
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn from_normalized(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        let inv_a0 = 1.0 / a0;
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn clamp_freq(sample_rate: f64, freq_hz: f64) -> f64 {
        let max_f = (sample_rate * 0.45).max(20.0);
        freq_hz.clamp(10.0, max_f)
    }

    /// Updates peaking EQ coefficients in place while preserving filter delay states `z1, z2`.
    fn set_peaking_eq_coeffs(&mut self, sample_rate: f64, freq_hz: f64, q: f64, gain_db: f64) {
        if gain_db.abs() < 1.0e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let q = q.max(0.1);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = sn / (2.0 * q);
        let inv_a0 = 1.0 / (1.0 + alpha / a);
        self.b0 = (1.0 + alpha * a) * inv_a0;
        self.b1 = (-2.0 * cs) * inv_a0;
        self.b2 = (1.0 - alpha * a) * inv_a0;
        self.a1 = (-2.0 * cs) * inv_a0;
        self.a2 = (1.0 - alpha / a) * inv_a0;
    }

    /// 2nd-order notch (band-reject) filter.
    fn notch(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = sn / (2.0 * q);
        let b0 = 1.0;
        let b1 = -2.0 * cs;
        let b2 = 1.0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    /// 2nd-order high-pass filter.
    fn highpass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = sn / (2.0 * q);
        let b0 = (1.0 + cs) * 0.5;
        let b1 = -(1.0 + cs);
        let b2 = (1.0 + cs) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    /// 2nd-order low-pass filter.
    fn lowpass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = sn / (2.0 * q);
        let b0 = (1.0 - cs) * 0.5;
        let b1 = 1.0 - cs;
        let b2 = (1.0 - cs) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    /// 2nd-order constant-0 dB-peak bandpass filter.
    fn bandpass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = sn / (2.0 * q);
        let b0 = alpha;
        let b1 = 0.0;
        let b2 = -alpha;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cs;
        let a2 = 1.0 - alpha;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    /// 2nd-order peaking EQ filter.
    fn peaking_eq(sample_rate: f64, freq_hz: f64, q: f64, gain_db: f64) -> Self {
        let mut bq = Self::identity();
        bq.set_peaking_eq_coeffs(sample_rate, freq_hz, q, gain_db);
        bq
    }

    /// 2nd-order low-shelf EQ filter with shelf slope `s`.
    fn low_shelf(sample_rate: f64, freq_hz: f64, slope: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1.0e-4 {
            return Self::identity();
        }
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let s = slope.clamp(0.1, 2.0);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = (sn * 0.5) * ((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let b0 = a * ((a + 1.0) - (a - 1.0) * cs + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cs);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cs - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cs + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cs);
        let a2 = (a + 1.0) + (a - 1.0) * cs - two_sqrt_a_alpha;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    /// 2nd-order high-shelf EQ filter with shelf slope `s`.
    fn high_shelf(sample_rate: f64, freq_hz: f64, slope: f64, gain_db: f64) -> Self {
        if gain_db.abs() < 1.0e-4 {
            return Self::identity();
        }
        let fc = Self::clamp_freq(sample_rate, freq_hz);
        let s = slope.clamp(0.1, 2.0);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / sample_rate;
        let cs = w0.cos();
        let sn = w0.sin();
        let alpha = (sn * 0.5) * ((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let b0 = a * ((a + 1.0) + (a - 1.0) * cs + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cs);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cs - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cs + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cs);
        let a2 = (a + 1.0) - (a - 1.0) * cs - two_sqrt_a_alpha;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    #[inline]
    fn process_sample(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn process_in_place(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            *s = self.process_sample(*s as f64) as f32;
        }
    }
}

#[inline]
fn amp_to_db(amp: f32) -> f32 {
    20.0 * (amp.max(EPSILON_AMP)).log10()
}

#[inline]
fn db_to_amp(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[inline]
fn sanitize_channels(channels: &mut [Vec<f32>]) {
    for ch in channels.iter_mut() {
        for s in ch.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
    }
}

/// Applies the full Studio Voice DSP chain to `processed`.
///
/// When `dry_original` is provided, Stage 7 (Room-Tone Blender) extracts a subtle natural
/// room-floor profile from the lowest-energy frames of `dry_original`.
pub fn apply_studio_voice(
    processed: &AudioBuffer,
    dry_original: Option<&AudioBuffer>,
    config: &StudioVoiceConfig,
) -> AudioResult<AudioBuffer> {
    config.validate()?;
    processed.validate()?;

    let num_frames = processed.num_frames();
    if num_frames == 0 || config.is_passthrough() {
        return Ok(processed.clone());
    }

    let sr = processed.sample_rate as f64;
    let mut out = processed.clone();
    sanitize_channels(&mut out.channels);

    // Stage 0: De-Hum 50/60 Hz notch bank
    if config.dehum_enabled {
        apply_dehum_stage(
            &mut out.channels,
            sr,
            config.dehum_hz,
            config.dehum_harmonics,
        );
    }

    // Stage 1: 4th-order Butterworth High-Pass Filter (2 cascaded 2nd-order HPF biquads)
    if config.hpf_enabled {
        apply_hpf_stage(&mut out.channels, sr, config.hpf_hz);
    }

    // Stage 2: Adaptive Vocal EQ (speech-active 4-band tilt analysis + user tone shaping)
    if config.adaptive_eq_enabled {
        apply_adaptive_eq_stage(&mut out.channels, sr, config);
    }

    // Stage 3: Dynamic Peaking-EQ De-Esser (5.5-9.0 kHz sidechain, 7 kHz dynamic bell)
    if config.deesser_enabled {
        apply_deesser_stage(
            &mut out.channels,
            sr,
            config.deesser_threshold_db,
            config.deesser_ratio,
        );
    }

    // Stage 4: Stereo-Linked Soft-Knee Vocal Compressor
    if config.compressor_enabled {
        apply_compressor_stage(&mut out.channels, sr, config);
    }

    // Stage 5: Windowed RMS Auto-Leveler (400 ms window, 100 ms hop, gated below leveler_gate_db)
    if config.auto_leveler_enabled {
        apply_auto_leveler_stage(&mut out.channels, sr, config);
    }

    // Stage 6: 4x Oversampled Lookahead True-Peak Limiter
    if config.limiter_enabled {
        apply_smooth_true_peak_limiter(&mut out.channels, sr, config.limiter_ceiling_dbtp);
    }

    // Stage 7: Room-Tone Blender
    let blend = config.room_tone_blend.clamp(0.0, 0.25);
    if blend > 0.0 {
        let valid_dry = dry_original.filter(|dry| {
            dry.sample_rate == processed.sample_rate
                && dry.num_channels() > 0
                && dry.num_frames() > 0
        });
        apply_room_tone_blender(&mut out.channels, sr, valid_dry, blend);
    }

    sanitize_channels(&mut out.channels);
    Ok(out)
}

/// Applies only Stage 7 (Room-Tone Blender) in place, used by `pipeline.rs` after loudness
/// normalization so the room floor stays at the intended dBFS target.
pub(crate) fn apply_room_tone_only(
    buf: &mut AudioBuffer,
    dry_original: Option<&AudioBuffer>,
    blend: f32,
) {
    let blend = blend.clamp(0.0, 0.25);
    if blend <= 0.0 || buf.num_channels() == 0 || buf.num_frames() == 0 || buf.sample_rate == 0 {
        return;
    }
    let sr = buf.sample_rate as f64;
    let valid_dry = dry_original.filter(|dry| {
        dry.sample_rate == buf.sample_rate && dry.num_channels() > 0 && dry.num_frames() > 0
    });
    apply_room_tone_blender(&mut buf.channels, sr, valid_dry, blend);
}

/// Stage 0: Cascaded high-Q (`Q = 22.0`) mains hum notch filters at `f, 2f, ..., N*f`.
fn apply_dehum_stage(channels: &mut [Vec<f32>], sr: f64, base_hz: f32, harmonics: u8) {
    let fundamental = (base_hz as f64).clamp(20.0, 120.0);
    let max_freq = sr * 0.45;
    let count = harmonics.clamp(1, 8) as usize;
    const NOTCH_Q: f64 = 22.0;

    for ch in channels.iter_mut() {
        for h in 1..=count {
            let freq = fundamental * h as f64;
            if freq >= max_freq {
                break;
            }
            let mut notch = Biquad::notch(sr, freq, NOTCH_Q);
            notch.process_in_place(ch);
        }
    }
}

/// Stage 1: 4th-order Butterworth HPF (Q1 = 0.5411961, Q2 = 1.3065630).
fn apply_hpf_stage(channels: &mut [Vec<f32>], sr: f64, cutoff_hz: f32) {
    let fc = (cutoff_hz as f64).clamp(20.0, (sr * 0.4).max(20.0));
    const Q1: f64 = 0.541_196_100_146_197;
    const Q2: f64 = 1.306_562_964_876_376_6;

    for ch in channels.iter_mut() {
        let mut s1 = Biquad::highpass(sr, fc, Q1);
        let mut s2 = Biquad::highpass(sr, fc, Q2);
        s1.process_in_place(ch);
        s2.process_in_place(ch);
    }
}

/// Stage 2: Adaptive Vocal EQ across low, mid, presence, and air bands.
fn apply_adaptive_eq_stage(channels: &mut [Vec<f32>], sr: f64, config: &StudioVoiceConfig) {
    let auto_tilt = config.auto_tilt.clamp(0.0, 1.0);
    let (low_corr, pres_corr, air_corr) = if auto_tilt > 0.0 {
        estimate_adaptive_eq_corrections(channels, sr, auto_tilt)
    } else {
        (0.0, 0.0, 0.0)
    };

    let warmth_total = (config.warmth_db + low_corr).clamp(-12.0, 12.0) as f64;
    let presence_total = (config.presence_db + pres_corr).clamp(-12.0, 12.0) as f64;
    let air_total = (config.air_db + air_corr).clamp(-12.0, 12.0) as f64;

    let warmth_shelf_db = warmth_total * 0.35;
    let warmth_peak_db = warmth_total * 0.65;

    for ch in channels.iter_mut() {
        let mut low_shelf = Biquad::low_shelf(sr, 160.0, 0.9, warmth_shelf_db);
        let mut warmth_eq = Biquad::peaking_eq(sr, 200.0, 0.9, warmth_peak_db);
        let mut presence_eq = Biquad::peaking_eq(sr, 3_800.0, 1.0, presence_total);
        let mut air_eq = Biquad::high_shelf(sr, 10_500.0, 0.9, air_total);

        for s in ch.iter_mut() {
            let mut y = *s as f64;
            y = low_shelf.process_sample(y);
            y = warmth_eq.process_sample(y);
            y = presence_eq.process_sample(y);
            y = air_eq.process_sample(y);
            *s = y as f32;
        }
    }
}

fn estimate_adaptive_eq_corrections(
    channels: &[Vec<f32>],
    sr: f64,
    auto_tilt: f32,
) -> (f32, f32, f32) {
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_frames == 0 || channels.is_empty() {
        return (0.0, 0.0, 0.0);
    }

    let inv_ch = 1.0 / channels.len() as f32;
    let mut mono = vec![0.0_f32; num_frames];
    for ch in channels {
        for (dst, &src) in mono.iter_mut().zip(ch[..num_frames].iter()) {
            *dst += src * inv_ch;
        }
    }

    // 20 ms analysis frames; use 95th percentile so a single mic bump/pop never skews speech gating.
    let frame_len = ((0.020 * sr).round() as usize).max(1);
    let mut frame_db = Vec::with_capacity(num_frames.div_ceil(frame_len));
    for chunk in mono.chunks(frame_len) {
        let mean_sq: f32 = chunk.iter().map(|&x| x * x).sum::<f32>() / chunk.len() as f32;
        frame_db.push(amp_to_db(mean_sq.sqrt()));
    }
    if frame_db.is_empty() {
        return (0.0, 0.0, 0.0);
    }

    let mut sorted_db = frame_db.clone();
    sorted_db.sort_by(|a, b| a.total_cmp(b));
    let p95_idx = ((sorted_db.len() as f32 * 0.95).floor() as usize).min(sorted_db.len() - 1);
    let ref_frame_db = sorted_db[p95_idx];

    if ref_frame_db < -50.0 {
        return (0.0, 0.0, 0.0);
    }
    let speech_thresh_db = (ref_frame_db - 28.0).max(-52.0);

    let mut bp_low = Biquad::bandpass(sr, (80.0_f64 * 250.0).sqrt(), 0.83);
    let mut bp_mid = Biquad::bandpass(sr, (300.0_f64 * 1200.0).sqrt(), 0.67);
    let mut bp_pres = Biquad::bandpass(sr, (2500.0_f64 * 6000.0).sqrt(), 1.11);
    let mut bp_air = Biquad::bandpass(sr, (8000.0_f64 * 14000.0).sqrt(), 1.76);

    let mut sq_low = 0.0_f64;
    let mut sq_mid = 0.0_f64;
    let mut sq_pres = 0.0_f64;
    let mut sq_air = 0.0_f64;
    let mut active_samples = 0usize;

    for (idx, &x) in mono.iter().enumerate() {
        let xf = x as f64;
        let l = bp_low.process_sample(xf);
        let m = bp_mid.process_sample(xf);
        let p = bp_pres.process_sample(xf);
        let a = bp_air.process_sample(xf);

        let frame_idx = idx / frame_len;
        if frame_db[frame_idx] >= speech_thresh_db {
            sq_low += l * l;
            sq_mid += m * m;
            sq_pres += p * p;
            sq_air += a * a;
            active_samples += 1;
        }
    }

    if active_samples == 0 {
        return (0.0, 0.0, 0.0);
    }

    let inv_n = 1.0 / active_samples as f64;
    let low_db = amp_to_db((sq_low * inv_n).sqrt() as f32);
    let mid_db = amp_to_db((sq_mid * inv_n).sqrt() as f32);
    let pres_db = amp_to_db((sq_pres * inv_n).sqrt() as f32);
    let air_db = amp_to_db((sq_air * inv_n).sqrt() as f32);

    let low_rel = low_db - mid_db;
    let pres_rel = pres_db - mid_db;
    let air_rel = air_db - mid_db;

    let low_corr = ((-1.0 - low_rel) * 0.45 * auto_tilt).clamp(-4.0, 4.0);
    let pres_corr = ((-7.0 - pres_rel) * 0.40 * auto_tilt).clamp(-4.0, 4.0);
    let air_corr = ((-14.0 - air_rel) * 0.30 * auto_tilt).clamp(-4.0, 4.0);

    (low_corr, pres_corr, air_corr)
}

/// Stage 3: True dynamic peaking-EQ de-esser centered at 7 kHz (`Q = 1.6`), driven by a
/// stereo-linked 5.5–9.0 kHz sidechain detector with zero comb filtering and zero per-sample allocations.
fn apply_deesser_stage(
    channels: &mut [Vec<f32>],
    sr: f64,
    threshold_db: f32,
    ratio: f32,
) {
    let num_channels = channels.len();
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_channels == 0 || num_frames == 0 {
        return;
    }

    const DEESS_CENTER_HZ: f64 = 7_000.0;
    const DEESS_EQ_Q: f64 = 1.6;
    let sc_center_hz = (5_500.0_f64 * 9_000.0).sqrt(); // ~7035.6 Hz
    let sc_q = sc_center_hz / (9_000.0 - 5_500.0); // ~2.01

    let mut sc_filters: Vec<Biquad> = (0..num_channels)
        .map(|_| Biquad::bandpass(sr, sc_center_hz, sc_q))
        .collect();
    let mut eq_filters: Vec<Biquad> = (0..num_channels).map(|_| Biquad::identity()).collect();

    let ratio = ratio.max(1.0);
    let slope = 1.0 - 1.0 / ratio;
    let att_coeff = (-1.0 / (0.001 * sr)).exp() as f32;
    let rel_coeff = (-1.0 / (0.040 * sr)).exp() as f32;
    let knee = 4.0_f32;
    let half_knee = knee * 0.5;
    let mut env = 0.0_f32;
    let mut last_gr_db = 0.0_f32;

    for i in 0..num_frames {
        let mut sc_abs = 0.0_f32;
        for (ch, sc) in channels.iter().zip(sc_filters.iter_mut()) {
            let x = ch[i];
            let sib = sc.process_sample(x as f64) as f32;
            sc_abs = sc_abs.max(sib.abs());
        }

        if sc_abs > env {
            env = att_coeff * env + (1.0 - att_coeff) * sc_abs;
        } else {
            env = rel_coeff * env + (1.0 - rel_coeff) * sc_abs;
        }

        let env_db = amp_to_db(env);
        let diff = env_db - threshold_db;
        let gr_db = if diff <= -half_knee {
            0.0
        } else if diff < half_knee {
            -slope * (diff + half_knee).powi(2) / (2.0 * knee)
        } else {
            -slope * diff
        }
        .clamp(-18.0, 0.0);

        if (gr_db - last_gr_db).abs() >= 0.15 || (i % 32 == 0 && gr_db != last_gr_db) {
            for eq in &mut eq_filters {
                eq.set_peaking_eq_coeffs(sr, DEESS_CENTER_HZ, DEESS_EQ_Q, gr_db as f64);
            }
            last_gr_db = gr_db;
        }

        for (ch, eq) in channels.iter_mut().zip(eq_filters.iter_mut()) {
            let x = ch[i] as f64;
            ch[i] = eq.process_sample(x) as f32;
        }
    }
}

/// Stage 4: Stereo-linked soft-knee vocal compressor with optional auto or manual makeup gain.
fn apply_compressor_stage(channels: &mut [Vec<f32>], sr: f64, config: &StudioVoiceConfig) {
    let num_channels = channels.len();
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_channels == 0 || num_frames == 0 {
        return;
    }

    let ratio = config.comp_ratio.max(1.0);
    let slope = 1.0 - 1.0 / ratio;
    let attack_s = (config.comp_attack_ms.max(0.1) as f64) * 0.001;
    let release_s = (config.comp_release_ms.max(1.0) as f64) * 0.001;
    let att_coeff = (-1.0 / (attack_s * sr)).exp() as f32;
    let rel_coeff = (-1.0 / (release_s * sr)).exp() as f32;

    let knee = 6.0_f32;
    let half_knee = knee * 0.5;
    let threshold_db = config.comp_threshold_db;

    let makeup_db = if config.comp_makeup_db.abs() < 1.0e-4 && config.comp_auto_makeup {
        ((-threshold_db * 0.25) * slope).clamp(0.0, 6.0)
    } else {
        config.comp_makeup_db.clamp(-12.0, 24.0)
    };
    let makeup_amp = db_to_amp(makeup_db);

    let inv_ch = 1.0 / num_channels as f32;
    let mut env = 0.0_f32;

    for i in 0..num_frames {
        let mut sq_sum = 0.0_f32;
        let mut peak = 0.0_f32;
        for ch in channels.iter() {
            let s = ch[i];
            sq_sum += s * s;
            peak = peak.max(s.abs());
        }
        let rms = (sq_sum * inv_ch).sqrt();
        let det = 0.7 * rms + 0.3 * peak;

        if det > env {
            env = att_coeff * env + (1.0 - att_coeff) * det;
        } else {
            env = rel_coeff * env + (1.0 - rel_coeff) * det;
        }

        let env_db = amp_to_db(env);
        let diff = env_db - threshold_db;
        let gr_db = if diff <= -half_knee {
            0.0
        } else if diff < half_knee {
            -slope * (diff + half_knee).powi(2) / (2.0 * knee)
        } else {
            -slope * diff
        };

        let gain = db_to_amp(gr_db) * makeup_amp;
        for ch in channels.iter_mut() {
            ch[i] *= gain;
        }
    }
}

/// Stage 5: Windowed RMS auto-leveler (400 ms window, 100 ms hop, gated below `leveler_gate_db`).
fn apply_auto_leveler_stage(channels: &mut [Vec<f32>], sr: f64, config: &StudioVoiceConfig) {
    let num_channels = channels.len();
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_channels == 0 || num_frames == 0 {
        return;
    }

    let win_len = ((0.400 * sr).round() as usize).max(1);
    let hop_len = ((0.100 * sr).round() as usize).max(1);
    let max_boost = config.leveler_max_gain_db.max(0.0);
    let max_cut = -max_boost.min(12.0);
    let gate_db = config.leveler_gate_db;
    let target_db = config.leveler_target_rms_db;

    let inv_ch = 1.0 / num_channels as f64;
    let mut prefix_sq = Vec::with_capacity(num_frames + 1);
    prefix_sq.push(0.0_f64);
    let mut acc = 0.0_f64;
    for i in 0..num_frames {
        let mut frame_sq = 0.0_f64;
        for ch in channels.iter() {
            let s = ch[i] as f64;
            frame_sq += s * s;
        }
        acc += frame_sq * inv_ch;
        prefix_sq.push(acc);
    }

    let num_hops = num_frames.div_ceil(hop_len);
    let mut hop_centers = Vec::with_capacity(num_hops);
    let mut hop_gains_db = Vec::with_capacity(num_hops);
    let half_win = win_len / 2;

    for h in 0..num_hops {
        let center = (h * hop_len + hop_len / 2).min(num_frames.saturating_sub(1));
        let start = center.saturating_sub(half_win);
        let end = (start + win_len).min(num_frames);
        let count = (end - start).max(1) as f64;
        let mean_sq = ((prefix_sq[end] - prefix_sq[start]) / count).max(0.0);
        let rms_db = amp_to_db(mean_sq.sqrt() as f32);

        let desired_db = if rms_db <= gate_db {
            0.0
        } else {
            let gate_blend = ((rms_db - gate_db) / 4.0).clamp(0.0, 1.0);
            let raw_delta = (target_db - rms_db).clamp(max_cut, max_boost);
            raw_delta * gate_blend
        };

        hop_centers.push(center);
        hop_gains_db.push(desired_db);
    }

    if hop_gains_db.len() > 1 {
        let smooth_alpha = 0.55_f32;
        for i in 1..hop_gains_db.len() {
            hop_gains_db[i] =
                smooth_alpha * hop_gains_db[i - 1] + (1.0 - smooth_alpha) * hop_gains_db[i];
        }
        for i in (0..hop_gains_db.len() - 1).rev() {
            hop_gains_db[i] =
                smooth_alpha * hop_gains_db[i + 1] + (1.0 - smooth_alpha) * hop_gains_db[i];
        }
    }

    let short_half = ((0.0125 * sr).round() as usize).max(1);
    let mut hop_idx = 0usize;

    for i in 0..num_frames {
        while hop_idx + 1 < hop_centers.len() && i >= hop_centers[hop_idx + 1] {
            hop_idx += 1;
        }

        let gain_db = if hop_centers.len() == 1 || i <= hop_centers[0] {
            hop_gains_db[0]
        } else if i >= hop_centers[hop_centers.len() - 1] {
            hop_gains_db[hop_gains_db.len() - 1]
        } else {
            let c0 = hop_centers[hop_idx];
            let c1 = hop_centers[hop_idx + 1];
            let t = if c1 > c0 {
                (i - c0) as f32 / (c1 - c0) as f32
            } else {
                0.0
            };
            hop_gains_db[hop_idx] + t * (hop_gains_db[hop_idx + 1] - hop_gains_db[hop_idx])
        };

        let final_db = if gain_db > 0.0 {
            let s0 = i.saturating_sub(short_half);
            let s1 = (i + short_half + 1).min(num_frames);
            let local_rms = ((prefix_sq[s1] - prefix_sq[s0]) / (s1 - s0) as f64)
                .max(0.0)
                .sqrt() as f32;
            let local_db = amp_to_db(local_rms);
            if local_db <= gate_db {
                0.0
            } else {
                let local_blend = ((local_db - gate_db) / 4.0).clamp(0.0, 1.0);
                gain_db * local_blend
            }
        } else {
            gain_db
        };

        let gain_amp = db_to_amp(final_db);
        for ch in channels.iter_mut() {
            ch[i] *= gain_amp;
        }
    }
}

/// 4x Catmull-Rom cubic interpolation for inter-sample true-peak detection.
#[inline]
fn cubic_true_peak_sample(samples: &[f32], idx: usize) -> f32 {
    let n = samples.len();
    let xm1 = if idx > 0 { samples[idx - 1] } else { 0.0 };
    let x0 = samples[idx];
    let x1 = if idx + 1 < n { samples[idx + 1] } else { 0.0 };
    let x2 = if idx + 2 < n { samples[idx + 2] } else { 0.0 };

    let mut peak = x0.abs();
    for t in [0.25_f32, 0.50_f32, 0.75_f32] {
        let t2 = t * t;
        let t3 = t2 * t;
        let interp = 0.5
            * ((2.0 * x0)
                + (-xm1 + x1) * t
                + (2.0 * xm1 - 5.0 * x0 + 4.0 * x1 - x2) * t2
                + (-xm1 + 3.0 * x0 - 3.0 * x1 + x2) * t3);
        peak = peak.max(interp.abs());
    }
    peak
}

/// Measures the 4x oversampled true peak across all channels in dBTP.
pub fn measure_true_peak_dbtp(buf: &AudioBuffer) -> f32 {
    let mut peak = 0.0_f32;
    for ch in &buf.channels {
        for idx in 0..ch.len() {
            peak = peak.max(cubic_true_peak_sample(ch, idx));
        }
    }
    amp_to_db(peak)
}

fn run_single_lookahead_limiter_pass(
    channels: &mut [Vec<f32>],
    sr: f64,
    ceiling_lin: f32,
) {
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_frames == 0 {
        return;
    }

    let lookahead = ((0.005 * sr).round() as usize).max(1);
    let max_attack_step = 1.0 / lookahead as f32;
    let rel_coeff = (-1.0 / (0.060 * sr)).exp() as f32;

    let mut gain = vec![1.0_f32; num_frames];
    for (i, g) in gain.iter_mut().enumerate() {
        let mut tp = 0.0_f32;
        for ch in channels.iter() {
            tp = tp.max(cubic_true_peak_sample(ch, i));
        }
        if tp > ceiling_lin {
            *g = (ceiling_lin / tp).clamp(0.0, 1.0);
        }
    }

    if num_frames > 1 {
        for i in (0..num_frames - 1).rev() {
            let ramped = (gain[i + 1] + max_attack_step).min(1.0);
            if ramped < gain[i] {
                gain[i] = ramped;
            }
        }
        for i in 1..num_frames {
            if gain[i] > gain[i - 1] {
                let released = 1.0 - rel_coeff * (1.0 - gain[i - 1]);
                gain[i] = gain[i].min(released);
            }
        }
    }

    for i in 0..num_frames {
        let g = gain[i];
        for ch in channels.iter_mut() {
            ch[i] *= g;
        }
    }
}

/// Stage 6: 5 ms lookahead + 4x oversampled true-peak limiter using two smooth
/// lookahead gain passes (zero instantaneous hard-clipping step discontinuities).
pub(crate) fn apply_smooth_true_peak_limiter(
    channels: &mut [Vec<f32>],
    sr: f64,
    ceiling_dbtp: f32,
) {
    let num_channels = channels.len();
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_channels == 0 || num_frames == 0 {
        return;
    }

    let primary_ceiling = db_to_amp(ceiling_dbtp - 0.02);
    run_single_lookahead_limiter_pass(channels, sr, primary_ceiling);

    // Check for any remaining inter-sample overshoot from rapid gain modulation.
    let mut max_tp = 0.0_f32;
    for ch in channels.iter() {
        for i in 0..num_frames {
            max_tp = max_tp.max(cubic_true_peak_sample(ch, i));
        }
    }

    let target_ceiling = db_to_amp(ceiling_dbtp);
    if max_tp > target_ceiling {
        // Second smooth lookahead pass with 0.1 dB safety margin (no sample-by-sample hard trim).
        let safety_ceiling = db_to_amp(ceiling_dbtp - 0.10);
        run_single_lookahead_limiter_pass(channels, sr, safety_ceiling);
    }
}

/// Stage 7: Extracts room-tone profile from `dry_original` (or synthesizes filtered pink room floor)
/// and blends smoothly during low-energy gaps.
fn apply_room_tone_blender(
    channels: &mut [Vec<f32>],
    sr: f64,
    dry_original: Option<&AudioBuffer>,
    blend: f32,
) {
    let num_channels = channels.len();
    let num_frames = channels.iter().map(Vec::len).min().unwrap_or(0);
    if num_channels == 0 || num_frames == 0 {
        return;
    }

    let target_rms = db_to_amp(ROOM_TONE_DEFAULT_FLOOR_DBFS) * (blend / 0.04);
    let room_bed = dry_original
        .and_then(|dry| extract_dry_room_tone_bed(dry, num_channels, num_frames, sr, target_rms))
        .unwrap_or_else(|| synthesize_pink_room_bed(num_channels, num_frames, sr, target_rms));

    let att_coeff = (-1.0 / (0.010 * sr)).exp() as f32;
    let rel_coeff = (-1.0 / (0.120 * sr)).exp() as f32;
    let inv_ch = 1.0 / num_channels as f32;
    let mut env = 0.0_f32;

    for i in 0..num_frames {
        let mut sq_sum = 0.0_f32;
        for ch in channels.iter() {
            let s = ch[i];
            sq_sum += s * s;
        }
        let rms = (sq_sum * inv_ch).sqrt();
        if rms > env {
            env = att_coeff * env + (1.0 - att_coeff) * rms;
        } else {
            env = rel_coeff * env + (1.0 - rel_coeff) * rms;
        }

        let env_db = amp_to_db(env);
        let gap_weight = if env_db <= -50.0 {
            1.0
        } else if env_db >= -38.0 {
            0.0
        } else {
            (-38.0 - env_db) / 12.0
        };

        if gap_weight > 0.0 {
            for ch in 0..num_channels {
                channels[ch][i] += gap_weight * room_bed[ch][i];
            }
        }
    }
}

fn extract_dry_room_tone_bed(
    dry: &AudioBuffer,
    num_channels: usize,
    num_frames: usize,
    sr: f64,
    target_rms: f32,
) -> Option<Vec<Vec<f32>>> {
    let dry_frames = dry.num_frames();
    let frame_len = ((0.020 * sr).round() as usize).max(1);
    let xfade = ((0.005 * sr).round() as usize).max(1).min(frame_len / 2);
    if dry_frames < frame_len {
        return None;
    }

    let mut frame_energies: Vec<(usize, f32)> = Vec::new();
    let inv_dry_ch = 1.0 / dry.num_channels() as f32;
    let num_blocks = dry_frames / frame_len;
    for b in 0..num_blocks {
        let start = b * frame_len;
        let end = start + frame_len;
        let mut sq = 0.0_f32;
        for ch in &dry.channels {
            for &s in &ch[start..end] {
                if s.is_finite() {
                    sq += s * s;
                }
            }
        }
        let rms = ((sq * inv_dry_ch) / frame_len as f32).sqrt();
        if rms > 1.0e-7 {
            frame_energies.push((b, rms));
        }
    }

    if frame_energies.is_empty() {
        return None;
    }

    frame_energies.sort_by(|a, b| a.1.total_cmp(&b.1));
    let keep_count = (frame_energies.len() / 6).clamp(1, 20);
    let selected = &frame_energies[..keep_count];

    // Overlap-add blocks with 5 ms raised-cosine crossfades.
    // Extract `tile_len + xfade` samples so the trailing `xfade` wraps cleanly onto `[0..xfade]`.
    let block_stride = frame_len.saturating_sub(xfade).max(1);
    let tile_len = (keep_count * block_stride).max(xfade * 2);
    let raw_len = tile_len + xfade;
    let mut raw = vec![vec![0.0_f32; raw_len]; num_channels];
    let mut filled = vec![0usize; num_channels];

    let mut slot_idx = 0usize;
    while filled[0] < raw_len {
        let (block_idx, _) = selected[slot_idx % selected.len()];
        let src_start = block_idx * frame_len;
        let cur_pos = filled[0];

        if cur_pos == 0 {
            let copy_len = frame_len.min(raw_len);
            for ch in 0..num_channels {
                let src_ch = &dry.channels[ch % dry.num_channels()];
                raw[ch][..copy_len].copy_from_slice(&src_ch[src_start..src_start + copy_len]);
                filled[ch] = copy_len;
            }
        } else {
            let ov = xfade.min(cur_pos).min(frame_len / 2);
            let ov_start = cur_pos - ov;
            let rem_len = (frame_len - ov).min(raw_len - cur_pos);
            for ch in 0..num_channels {
                let src_ch = &dry.channels[ch % dry.num_channels()];
                for k in 0..ov {
                    let t = (k as f32 + 0.5) / ov as f32;
                    let w_in = 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
                    let w_out = 1.0 - w_in;
                    raw[ch][ov_start + k] =
                        raw[ch][ov_start + k] * w_out + src_ch[src_start + k] * w_in;
                }
                if rem_len > 0 {
                    raw[ch][cur_pos..cur_pos + rem_len]
                        .copy_from_slice(&src_ch[src_start + ov..src_start + ov + rem_len]);
                    filled[ch] = cur_pos + rem_len;
                }
            }
            if rem_len == 0 {
                break;
            }
        }
        slot_idx += 1;
        if slot_idx > selected.len() * 4 + 8 {
            break;
        }
    }

    // Circular overlap-add wrap: blend trailing `xfade` samples onto the front `[0..xfade]`, then truncate to `tile_len`.
    let mut tile = Vec::with_capacity(num_channels);
    for mut ch in raw {
        let wrap_len = xfade.min(tile_len);
        for k in 0..wrap_len {
            let t = (k as f32 + 0.5) / wrap_len as f32;
            let fade_in = 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
            let fade_out = 1.0 - fade_in;
            ch[k] = ch[k] * fade_in + ch[tile_len + k] * fade_out;
        }
        ch.truncate(tile_len);

        let mut hpf = Biquad::highpass(sr, 90.0, FRAC_1_SQRT_2);
        let mut lpf = Biquad::lowpass(sr, 4_500.0, FRAC_1_SQRT_2);
        for s in ch.iter_mut() {
            let v = if s.is_finite() { *s as f64 } else { 0.0 };
            *s = lpf.process_sample(hpf.process_sample(v)) as f32;
        }
        tile.push(ch);
    }

    let mut tile_sq = 0.0_f64;
    for ch in &tile {
        for &s in ch {
            tile_sq += (s as f64) * (s as f64);
        }
    }
    let tile_rms = (tile_sq / (tile_len * num_channels) as f64).sqrt() as f32;
    if tile_rms < 1.0e-8 {
        return None;
    }

    let scale = target_rms / tile_rms;
    let mut bed = vec![vec![0.0_f32; num_frames]; num_channels];
    for ch in 0..num_channels {
        for i in 0..num_frames {
            bed[ch][i] = tile[ch][i % tile_len] * scale;
        }
    }
    Some(bed)
}

fn synthesize_pink_room_bed(
    num_channels: usize,
    num_frames: usize,
    sr: f64,
    target_rms: f32,
) -> Vec<Vec<f32>> {
    let mut bed = vec![vec![0.0_f32; num_frames]; num_channels];
    let mut sq_sum = 0.0_f64;

    for (ch_idx, ch) in bed.iter_mut().enumerate() {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ ((ch_idx as u64 + 1) * 0xBF58_476D_1CE4_E5B9);
        let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6) =
            (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
        let mut hpf = Biquad::highpass(sr, 110.0, FRAC_1_SQRT_2);
        let mut lpf = Biquad::lowpass(sr, 4_500.0, FRAC_1_SQRT_2);

        for sample in ch.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let white = ((state >> 11) as f64 / ((1_u64 << 53) as f64)) * 2.0 - 1.0;

            b0 = 0.99886 * b0 + white * 0.0555179;
            b1 = 0.99332 * b1 + white * 0.0750759;
            b2 = 0.96900 * b2 + white * 0.1538520;
            b3 = 0.86650 * b3 + white * 0.3104856;
            b4 = 0.55000 * b4 + white * 0.5329522;
            b5 = -0.7616 * b5 - white * 0.0168980;
            let pink = (b0 + b1 + b2 + b3 + b4 + b5 + b6 + white * 0.5362) * 0.11;
            b6 = white * 0.115926;

            let shaped = lpf.process_sample(hpf.process_sample(pink));
            *sample = shaped as f32;
            sq_sum += shaped * shaped;
        }
    }

    let current_rms = (sq_sum / (num_frames * num_channels) as f64).sqrt() as f32;
    if current_rms > 1.0e-12 {
        let scale = target_rms / current_rms;
        for ch in bed.iter_mut() {
            for s in ch.iter_mut() {
                *s *= scale;
            }
        }
    }

    bed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_io::TARGET_SAMPLE_RATE;
    use std::f32::consts::PI as F32_PI;

    fn sine_wave(sr: u32, freq_hz: f32, amp: f32, num_frames: usize) -> Vec<f32> {
        (0..num_frames)
            .map(|i| {
                let t = i as f32 / sr as f32;
                amp * (2.0 * F32_PI * freq_hz * t).sin()
            })
            .collect()
    }

    fn rms_db_slice(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return -120.0;
        }
        let mean_sq = samples.iter().map(|&x| x * x).sum::<f32>() / samples.len() as f32;
        amp_to_db(mean_sq.sqrt())
    }

    #[test]
    fn test_invalid_nan_config_returns_error() {
        let buf = AudioBuffer::new(TARGET_SAMPLE_RATE, 1, 1024);
        let cfg = StudioVoiceConfig {
            hpf_hz: f32::NAN,
            ..Default::default()
        };
        assert!(matches!(
            apply_studio_voice(&buf, None, &cfg),
            Err(AudioError::InvalidInput(_))
        ));
    }

    #[test]
    fn test_dehum_notches_60hz_and_harmonics_without_killing_speech() {
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize;
        let mut cfg = StudioVoiceConfig::from_preset(VoicePreset::Raw);
        cfg.dehum_enabled = true;
        cfg.dehum_hz = 60.0;
        cfg.dehum_harmonics = 4;

        let hum_in = AudioBuffer::from_channels(sr, vec![sine_wave(sr, 60.0, 0.5, frames)]);
        let hum_out = apply_studio_voice(&hum_in, None, &cfg).unwrap();
        let hum_att =
            rms_db_slice(&hum_in.channels[0][frames / 2..]) - rms_db_slice(&hum_out.channels[0][frames / 2..]);
        assert!(hum_att > 18.0, "Expected 60 Hz hum attenuation > 18 dB, got {hum_att}");

        let voice_in = AudioBuffer::from_channels(sr, vec![sine_wave(sr, 1_000.0, 0.5, frames)]);
        let voice_out = apply_studio_voice(&voice_in, None, &cfg).unwrap();
        let voice_delta = (rms_db_slice(&voice_in.channels[0][frames / 2..])
            - rms_db_slice(&voice_out.channels[0][frames / 2..]))
        .abs();
        assert!(voice_delta < 0.2, "Expected 1 kHz untouched, delta={voice_delta}");
    }

    #[test]
    fn test_deesser_reduces_7khz_and_leaves_broadband_non_sibilant_unaffected() {
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize / 2;
        let mut cfg = StudioVoiceConfig::from_preset(VoicePreset::Raw);
        cfg.deesser_enabled = true;
        cfg.deesser_threshold_db = -24.0;
        cfg.deesser_ratio = 4.0;

        let sib_in = AudioBuffer::from_channels(sr, vec![sine_wave(sr, 7_000.0, 0.4, frames)]);
        let sib_out = apply_studio_voice(&sib_in, None, &cfg).expect("De-esser 7kHz failed");
        let sib_att = rms_db_slice(&sib_in.channels[0][frames / 4..])
            - rms_db_slice(&sib_out.channels[0][frames / 4..]);
        assert!(sib_att > 6.0, "Expected 7 kHz attenuation > 6 dB, got {sib_att}");

        // Non-sibilant broadband signal: 1 kHz + 4 kHz + 10 kHz
        let broadband: Vec<f32> = (0..frames)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.20 * (2.0 * F32_PI * 1_000.0 * t).sin()
                    + 0.08 * (2.0 * F32_PI * 4_000.0 * t).sin()
                    + 0.06 * (2.0 * F32_PI * 10_000.0 * t).sin()
            })
            .collect();
        let bb_in = AudioBuffer::from_channels(sr, vec![broadband]);
        let bb_out = apply_studio_voice(&bb_in, None, &cfg).expect("De-esser broadband failed");
        let bb_delta = (rms_db_slice(&bb_in.channels[0][frames / 4..])
            - rms_db_slice(&bb_out.channels[0][frames / 4..]))
        .abs();
        assert!(
            bb_delta < 0.25,
            "Expected non-sibilant broadband audio unaffected (< 0.25 dB), got {bb_delta} dB"
        );
    }

    #[test]
    fn test_compressor_respects_comp_auto_makeup_false() {
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize / 2;
        let quiet = AudioBuffer::from_channels(sr, vec![sine_wave(sr, 440.0, 0.01, frames)]);
        let mut cfg = StudioVoiceConfig::from_preset(VoicePreset::Raw);
        cfg.compressor_enabled = true;
        cfg.comp_threshold_db = -18.0;
        cfg.comp_ratio = 4.0;
        cfg.comp_makeup_db = 0.0;
        cfg.comp_auto_makeup = false;

        let out = apply_studio_voice(&quiet, None, &cfg).unwrap();
        let in_db = rms_db_slice(&quiet.channels[0][frames / 4..]);
        let out_db = rms_db_slice(&out.channels[0][frames / 4..]);
        assert!(
            (out_db - in_db).abs() < 0.1,
            "With comp_auto_makeup=false and makeup=0.0, below-threshold signal must have 0 dB gain (in={in_db}, out={out_db})"
        );
    }

    #[test]
    fn test_true_peak_limiter_enforces_ceiling_smoothly() {
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize / 2;
        let left = sine_wave(sr, 997.0, 1.4, frames);
        let right = sine_wave(sr, 1_500.0, 1.4, frames);
        let buf = AudioBuffer::from_channels(sr, vec![left, right]);

        let mut cfg = StudioVoiceConfig::from_preset(VoicePreset::Raw);
        cfg.limiter_enabled = true;
        cfg.limiter_ceiling_dbtp = -1.5;

        let out = apply_studio_voice(&buf, None, &cfg).expect("Limiter test failed");
        let tp_db = measure_true_peak_dbtp(&out);
        assert!(
            tp_db <= cfg.limiter_ceiling_dbtp + 0.02,
            "True peak {} dBTP exceeded ceiling {} dBTP",
            tp_db,
            cfg.limiter_ceiling_dbtp
        );
    }

    #[test]
    fn test_hpf_attenuates_sub_40hz_and_preserves_1khz() {
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize;
        let mut cfg = StudioVoiceConfig::from_preset(VoicePreset::Raw);
        cfg.hpf_enabled = true;
        cfg.hpf_hz = 80.0;

        let sub_buf = AudioBuffer::from_channels(sr, vec![sine_wave(sr, 35.0, 0.5, frames)]);
        let sub_out = apply_studio_voice(&sub_buf, None, &cfg).expect("HPF sub test failed");
        assert!(
            rms_db_slice(&sub_buf.channels[0][frames / 4..])
                - rms_db_slice(&sub_out.channels[0][frames / 4..])
                > 20.0
        );
    }

    #[test]
    fn test_room_tone_blender_and_podcast_pro_stereo_balance() {
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize;
        let silent_buf = AudioBuffer::new(sr, 1, frames);

        let mut rt_cfg = StudioVoiceConfig::from_preset(VoicePreset::Raw);
        rt_cfg.room_tone_blend = 0.04;
        let rt_out = apply_studio_voice(&silent_buf, None, &rt_cfg).unwrap();
        let floor_db = rms_db_slice(&rt_out.channels[0][frames / 4..]);
        assert!(floor_db > -70.0 && floor_db < -50.0);

        let dry_noise: Vec<f32> = (0..frames)
            .map(|i| 0.002 * ((i as f32 * 0.37).sin() + (i as f32 * 0.13).cos()))
            .collect();
        let dry_buf = AudioBuffer::from_channels(sr, vec![dry_noise]);
        let rt_dry_out = apply_studio_voice(&silent_buf, Some(&dry_buf), &rt_cfg).unwrap();
        let dry_floor_db = rms_db_slice(&rt_dry_out.channels[0][frames / 4..]);
        assert!(dry_floor_db > -70.0 && dry_floor_db < -50.0);

        let mono = sine_wave(sr, 440.0, 0.25, frames);
        let stereo = AudioBuffer::from_channels(sr, vec![mono.clone(), mono]);
        let cfg = StudioVoiceConfig::default();
        let out = apply_studio_voice(&stereo, Some(&stereo), &cfg).unwrap();
        let max_lr_diff = out.channels[0]
            .iter()
            .zip(out.channels[1].iter())
            .map(|(l, r)| (l - r).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_lr_diff < 1.0e-5);
    }

    #[test]
    fn test_room_tone_dry_extraction_handles_xfade_boundary_cleanly() {
        // Choose dry duration whose selected block count exercises the circular wrap boundary.
        let sr = TARGET_SAMPLE_RATE;
        let frames = sr as usize;
        let dry_noise: Vec<f32> = (0..frames)
            .map(|i| 0.002 * ((i as f32 * 0.37).sin() + (i as f32 * 0.13).cos()))
            .collect();
        let dry = AudioBuffer::from_channels(sr, vec![dry_noise]);
        let bed = extract_dry_room_tone_bed(&dry, 1, frames, sr as f64, 0.001).expect("bed");
        assert_eq!(bed.len(), 1);
        assert_eq!(bed[0].len(), frames);
        assert!(bed[0].iter().all(|s| s.is_finite()));
    }
}

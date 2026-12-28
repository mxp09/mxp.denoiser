//! Voice Activity Detection (Silero VAD ONNX + deterministic offline fallback),
//! Auto-Trim silence removal with raised-cosine crossfades, De-Breath attenuation,
//! and CMX 3600 EDL / FCPXML v1.9 / Audacity Labels timeline export.

use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use ort::session::Session;
use ort::value::Tensor;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::audio_io::{AudioBuffer, resample_audio};
use crate::error::{AudioError, AudioResult};
use crate::ort_runtime;

const SILERO_SAMPLE_RATE: u32 = 16_000;
const SILERO_CHUNK_SAMPLES: usize = 512; // 32 ms @ 16 kHz
const SILERO_V5_CONTEXT_SAMPLES: usize = 64;

static SILERO_SESSION_CACHE: OnceLock<Mutex<Option<(PathBuf, Session)>>> = OnceLock::new();

fn session_cache() -> &'static Mutex<Option<(PathBuf, Session)>> {
    SILERO_SESSION_CACHE.get_or_init(|| Mutex::new(None))
}

/// Configuration for Voice Activity Detection, Auto-Trim, and De-Breath processing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VadConfig {
    pub auto_trim_enabled: bool,
    pub min_silence_ms: u32,
    pub padding_ms: u32,
    pub crossfade_ms: u32,
    pub speech_threshold: f32,
    pub debreath_enabled: bool,
    pub debreath_attenuation_db: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            auto_trim_enabled: false,
            min_silence_ms: 600,
            padding_ms: 120,
            crossfade_ms: 15,
            speech_threshold: 0.45,
            debreath_enabled: false,
            debreath_attenuation_db: -14.0,
        }
    }
}

/// Detected contiguous speech segment mapped to the input buffer's sample rate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpeechSegment {
    pub start_sample: usize,
    pub end_sample: usize,
    pub start_secs: f64,
    pub end_secs: f64,
    pub confidence: f32,
}

/// Summary of VAD segmentation, Auto-Trim savings, and De-Breath attenuation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VadAnalysisResult {
    pub segments: Vec<SpeechSegment>,
    pub used_silero_onnx: bool,
    pub total_duration_secs: f64,
    pub kept_duration_secs: f64,
    pub trimmed_secs: f64,
    pub breath_regions_attenuated: usize,
    #[serde(default)]
    pub auto_trim_skipped_for_video: bool,
}

/// Convenience wrapper for [`analyze_speech_vad`] without external cancellation.
pub fn analyze_speech_vad_no_cancel(
    buf: &AudioBuffer,
    config: &VadConfig,
) -> AudioResult<(Vec<SpeechSegment>, bool)> {
    let never = AtomicBool::new(false);
    analyze_speech_vad(buf, config, &never)
}

/// Analyzes `buf` for active speech regions.
///
/// Uses Silero VAD ONNX (`silero_vad.onnx` + `onnxruntime.dll`) at 16 kHz / 512-sample chunks
/// (with 64-sample context window for v5) when available, automatically falling back to a
/// deterministic adaptive energy + ZCR + Goertzel spectral detector otherwise.
///
/// Returns `(segments, used_silero_onnx)`.
pub fn analyze_speech_vad(
    buf: &AudioBuffer,
    config: &VadConfig,
    cancel: &AtomicBool,
) -> AudioResult<(Vec<SpeechSegment>, bool)> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if buf.sample_rate == 0 || buf.num_channels() == 0 {
        return Err(AudioError::Vad(
            "Cannot run VAD on buffer with zero sample rate or zero channels".to_string(),
        ));
    }

    let total_frames = buf.num_frames();
    if total_frames == 0 {
        return Ok((Vec::new(), false));
    }

    let mono = buf.to_mono();
    let mono_16k = if buf.sample_rate == SILERO_SAMPLE_RATE {
        mono
    } else {
        let mono_buf = AudioBuffer::from_channels(buf.sample_rate, vec![mono]);
        let resampled = resample_audio(&mono_buf, SILERO_SAMPLE_RATE)?;
        resampled.channels.into_iter().next().unwrap_or_default()
    };

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if mono_16k.is_empty() {
        return Ok((Vec::new(), false));
    }

    let model_path = ort_runtime::silero_vad_model_path();
    let (probs, hop_samples, used_silero) = if model_path.is_file() {
        match run_silero_vad(&model_path, &mono_16k, cancel) {
            Ok(probs) => {
                debug!("Silero VAD ONNX evaluated {} chunks", probs.len());
                (probs, SILERO_CHUNK_SAMPLES, true)
            }
            Err(AudioError::Cancelled) => return Err(AudioError::Cancelled),
            Err(err) => {
                warn!("Silero VAD ONNX unavailable or failed ({err}); using offline deterministic VAD fallback");
                let (probs, hop) = run_fallback_vad(&mono_16k);
                (probs, hop, false)
            }
        }
    } else {
        let (probs, hop) = run_fallback_vad(&mono_16k);
        (probs, hop, false)
    };

    let segments = probs_to_segments(
        &probs,
        hop_samples,
        SILERO_SAMPLE_RATE,
        buf.sample_rate,
        total_frames,
        config.speech_threshold,
    );

    Ok((segments, used_silero))
}

/// Runs Silero VAD ONNX over 16 kHz mono audio using a cached `Session`,
/// supporting both v5 (`state` `[2, 1, 128]` + `[1, 576]` input with 64-sample context)
/// and v4 (`h`/`c` `[2, 1, 64]` + `[1, 512]` input).
fn run_silero_vad(
    model_path: &Path,
    mono_16k: &[f32],
    cancel: &AtomicBool,
) -> AudioResult<Vec<f32>> {
    let mut cache_guard = session_cache()
        .lock()
        .map_err(|_| AudioError::Vad("Silero VAD session cache lock poisoned".to_string()))?;

    let needs_reload = cache_guard
        .as_ref()
        .map(|(cached_path, _)| cached_path != model_path)
        .unwrap_or(true);
    if needs_reload {
        let (new_session, _used_dml) = ort_runtime::build_session(model_path, false)?;
        *cache_guard = Some((model_path.to_path_buf(), new_session));
    }

    let (_, session) = cache_guard
        .as_mut()
        .ok_or_else(|| AudioError::Vad("Silero VAD session unavailable".to_string()))?;

    let input_name = session
        .inputs()
        .iter()
        .find(|o| o.name() == "input" || o.name() == "x")
        .or_else(|| session.inputs().first())
        .map(|o| o.name().to_string())
        .ok_or_else(|| AudioError::Vad("Silero VAD model has no inputs".to_string()))?;

    let has_v5_state = session.inputs().iter().any(|o| o.name() == "state");
    let has_v4_hc = session.inputs().iter().any(|o| o.name() == "h")
        && session.inputs().iter().any(|o| o.name() == "c");

    let sr_is_scalar = session
        .inputs()
        .iter()
        .find(|o| o.name() == "sr")
        .and_then(|o| o.dtype().tensor_shape())
        .map(|s| s.is_empty())
        .unwrap_or(true);

    let input_fixed_len = session
        .inputs()
        .iter()
        .find(|o| o.name() == input_name)
        .and_then(|o| o.dtype().tensor_shape())
        .and_then(|s| s.get(1).copied())
        .filter(|&d| d > 0)
        .map(|d| d as usize);

    if has_v5_state {
        let state_dims = resolve_3d_state_shape(session, "state", [2, 1, 128]);
        let state_len = state_dims[0] * state_dims[1] * state_dims[2];
        let mut state = vec![0.0_f32; state_len];
        let use_context = input_fixed_len != Some(SILERO_CHUNK_SAMPLES);
        let mut context = vec![0.0_f32; SILERO_V5_CONTEXT_SAMPLES];
        let mut probs = Vec::with_capacity(mono_16k.len().div_ceil(SILERO_CHUNK_SAMPLES));

        for (chunk_idx, chunk) in mono_16k.chunks(SILERO_CHUNK_SAMPLES).enumerate() {
            if chunk_idx % 8 == 0 && cancel.load(Ordering::Relaxed) {
                return Err(AudioError::Cancelled);
            }

            let mut padded = vec![0.0_f32; SILERO_CHUNK_SAMPLES];
            padded[..chunk.len()].copy_from_slice(chunk);

            let input_tensor = if use_context {
                let mut with_ctx =
                    Vec::with_capacity(SILERO_V5_CONTEXT_SAMPLES + SILERO_CHUNK_SAMPLES);
                with_ctx.extend_from_slice(&context);
                with_ctx.extend_from_slice(&padded);
                // Update rolling 64-sample context for the next chunk.
                context.copy_from_slice(&padded[SILERO_CHUNK_SAMPLES - SILERO_V5_CONTEXT_SAMPLES..]);
                Tensor::from_array((
                    [1_usize, SILERO_V5_CONTEXT_SAMPLES + SILERO_CHUNK_SAMPLES],
                    with_ctx,
                ))
            } else {
                Tensor::from_array(([1_usize, SILERO_CHUNK_SAMPLES], padded))
            }
            .map_err(|e| AudioError::Vad(format!("Failed to create VAD input tensor: {e}")))?;

            let state_tensor = Tensor::from_array((state_dims, std::mem::take(&mut state)))
                .map_err(|e| AudioError::Vad(format!("Failed to create VAD state tensor: {e}")))?;
            let sr_tensor = if sr_is_scalar {
                Tensor::from_array(((), vec![SILERO_SAMPLE_RATE as i64]))
            } else {
                Tensor::from_array(([1_usize], vec![SILERO_SAMPLE_RATE as i64]))
            }
            .map_err(|e| AudioError::Vad(format!("Failed to create VAD sr tensor: {e}")))?;

            let outputs = session
                .run(ort::inputs![
                    input_name.as_str() => input_tensor,
                    "state" => state_tensor,
                    "sr" => sr_tensor,
                ])
                .map_err(|e| AudioError::Vad(format!("Silero VAD v5 inference failed: {e}")))?;

            let out_val = outputs
                .get("output")
                .or_else(|| (outputs.len() > 0).then(|| &outputs[0]))
                .ok_or_else(|| AudioError::Vad("Silero VAD v5 returned no outputs".to_string()))?;
            let (_out_shape, out_data) = out_val
                .try_extract_tensor::<f32>()
                .map_err(|e| AudioError::Vad(format!("Failed to read VAD output: {e}")))?;
            let prob = out_data.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
            probs.push(prob);

            let next_state_val = outputs
                .get("stateN")
                .or_else(|| (outputs.len() > 1).then(|| &outputs[1]))
                .ok_or_else(|| AudioError::Vad("Silero VAD v5 missing stateN output".to_string()))?;
            let (_s_shape, s_data) = next_state_val
                .try_extract_tensor::<f32>()
                .map_err(|e| AudioError::Vad(format!("Failed to read VAD stateN: {e}")))?;
            state = if s_data.len() == state_len {
                s_data.to_vec()
            } else {
                let mut resized = vec![0.0_f32; state_len];
                let n = state_len.min(s_data.len());
                resized[..n].copy_from_slice(&s_data[..n]);
                resized
            };
        }
        Ok(probs)
    } else if has_v4_hc {
        let h_dims = resolve_3d_state_shape(session, "h", [2, 1, 64]);
        let c_dims = resolve_3d_state_shape(session, "c", [2, 1, 64]);
        let h_len = h_dims[0] * h_dims[1] * h_dims[2];
        let c_len = c_dims[0] * c_dims[1] * c_dims[2];
        let mut h_state = vec![0.0_f32; h_len];
        let mut c_state = vec![0.0_f32; c_len];
        let mut probs = Vec::with_capacity(mono_16k.len().div_ceil(SILERO_CHUNK_SAMPLES));

        for (chunk_idx, chunk) in mono_16k.chunks(SILERO_CHUNK_SAMPLES).enumerate() {
            if chunk_idx % 8 == 0 && cancel.load(Ordering::Relaxed) {
                return Err(AudioError::Cancelled);
            }

            let mut padded = vec![0.0_f32; SILERO_CHUNK_SAMPLES];
            padded[..chunk.len()].copy_from_slice(chunk);

            let input_tensor = Tensor::from_array(([1_usize, SILERO_CHUNK_SAMPLES], padded))
                .map_err(|e| AudioError::Vad(format!("Failed to create VAD input tensor: {e}")))?;
            let sr_tensor = if sr_is_scalar {
                Tensor::from_array(((), vec![SILERO_SAMPLE_RATE as i64]))
            } else {
                Tensor::from_array(([1_usize], vec![SILERO_SAMPLE_RATE as i64]))
            }
            .map_err(|e| AudioError::Vad(format!("Failed to create VAD sr tensor: {e}")))?;
            let h_tensor = Tensor::from_array((h_dims, std::mem::take(&mut h_state)))
                .map_err(|e| AudioError::Vad(format!("Failed to create VAD h tensor: {e}")))?;
            let c_tensor = Tensor::from_array((c_dims, std::mem::take(&mut c_state)))
                .map_err(|e| AudioError::Vad(format!("Failed to create VAD c tensor: {e}")))?;

            let outputs = session
                .run(ort::inputs![
                    input_name.as_str() => input_tensor,
                    "sr" => sr_tensor,
                    "h" => h_tensor,
                    "c" => c_tensor,
                ])
                .map_err(|e| AudioError::Vad(format!("Silero VAD v4 inference failed: {e}")))?;

            let out_val = outputs
                .get("output")
                .or_else(|| (outputs.len() > 0).then(|| &outputs[0]))
                .ok_or_else(|| AudioError::Vad("Silero VAD v4 returned no outputs".to_string()))?;
            let (_out_shape, out_data) = out_val
                .try_extract_tensor::<f32>()
                .map_err(|e| AudioError::Vad(format!("Failed to read VAD output: {e}")))?;
            let prob = out_data.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
            probs.push(prob);

            let hn_val = outputs
                .get("hn")
                .or_else(|| (outputs.len() > 1).then(|| &outputs[1]))
                .ok_or_else(|| AudioError::Vad("Silero VAD v4 missing hn output".to_string()))?;
            let cn_val = outputs
                .get("cn")
                .or_else(|| (outputs.len() > 2).then(|| &outputs[2]))
                .ok_or_else(|| AudioError::Vad("Silero VAD v4 missing cn output".to_string()))?;
            let (_, hn_data) = hn_val
                .try_extract_tensor::<f32>()
                .map_err(|e| AudioError::Vad(format!("Failed to read VAD hn: {e}")))?;
            let (_, cn_data) = cn_val
                .try_extract_tensor::<f32>()
                .map_err(|e| AudioError::Vad(format!("Failed to read VAD cn: {e}")))?;

            h_state = hn_data.to_vec();
            c_state = cn_data.to_vec();
        }
        Ok(probs)
    } else {
        Err(AudioError::Vad(
            "Unrecognized Silero VAD ONNX input signature (expected `state` or `h`/`c`)".to_string(),
        ))
    }
}

fn resolve_3d_state_shape(session: &Session, name: &str, defaults: [usize; 3]) -> [usize; 3] {
    let Some(outlet) = session.inputs().iter().find(|o| o.name() == name) else {
        return defaults;
    };
    let Some(shape) = outlet.dtype().tensor_shape() else {
        return defaults;
    };
    if shape.len() != 3 {
        return defaults;
    }
    [
        if shape[0] > 0 {
            shape[0] as usize
        } else {
            defaults[0]
        },
        if shape[1] > 0 {
            shape[1] as usize
        } else {
            defaults[1]
        },
        if shape[2] > 0 {
            shape[2] as usize
        } else {
            defaults[2]
        },
    ]
}

/// Deterministic offline VAD based on adaptive frame energy (SNR above noise floor),
/// zero-crossing rate (ZCR), and Goertzel voice-band spectral centroid / ratio.
fn run_fallback_vad(mono_16k: &[f32]) -> (Vec<f32>, usize) {
    const FRAME_LEN: usize = 512;
    const HOP_LEN: usize = 256;
    const PROBE_FREQS_HZ: [f32; 12] = [
        120.0, 200.0, 320.0, 480.0, 700.0, 1000.0, 1400.0, 2000.0, 2800.0, 3800.0, 5200.0, 6800.0,
    ];

    if mono_16k.is_empty() {
        return (Vec::new(), HOP_LEN);
    }

    struct FrameFeatures {
        rms_db: f32,
        zcr: f32,
        voice_ratio: f32,
        centroid_hz: f32,
    }

    let num_frames = if mono_16k.len() <= FRAME_LEN {
        1
    } else {
        (mono_16k.len() - FRAME_LEN) / HOP_LEN + 1
    };

    let mut features = Vec::with_capacity(num_frames);
    let mut rms_dbs = Vec::with_capacity(num_frames);

    for idx in 0..num_frames {
        let start = idx * HOP_LEN;
        let end = (start + FRAME_LEN).min(mono_16k.len());
        let slice = &mono_16k[start..end];
        let n = slice.len().max(1);

        let mut sq_sum = 0.0_f32;
        let mut crossings = 0_usize;
        for (i, &s) in slice.iter().enumerate() {
            sq_sum += s * s;
            if i > 0 && ((slice[i - 1] >= 0.0) != (s >= 0.0)) {
                crossings += 1;
            }
        }
        let rms = (sq_sum / n as f32).sqrt();
        let rms_db = if rms > 1e-8 {
            20.0 * rms.log10()
        } else {
            -160.0
        };
        let zcr = if n > 1 {
            crossings as f32 / (n - 1) as f32
        } else {
            0.0
        };

        let (voice_ratio, centroid_hz) = if rms > 1e-6 {
            let mut total_pow = 0.0_f32;
            let mut voice_pow = 0.0_f32;
            let mut weighted_freq = 0.0_f32;

            for &freq in &PROBE_FREQS_HZ {
                let p = goertzel_power(slice, freq, SILERO_SAMPLE_RATE as f32);
                total_pow += p;
                weighted_freq += freq * p;
                if (150.0..=4000.0).contains(&freq) {
                    voice_pow += p;
                }
            }

            if total_pow > 1e-12 {
                (voice_pow / total_pow, weighted_freq / total_pow)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };

        rms_dbs.push(rms_db);
        features.push(FrameFeatures {
            rms_db,
            zcr,
            voice_ratio,
            centroid_hz,
        });
    }

    let mut sorted_dbs = rms_dbs;
    sorted_dbs.sort_by(|a, b| a.total_cmp(b));
    let last_idx = sorted_dbs.len() - 1;
    let p10 = sorted_dbs[((sorted_dbs.len() as f32 * 0.10).floor() as usize).min(last_idx)];
    let p15 = sorted_dbs[((sorted_dbs.len() as f32 * 0.15).floor() as usize).min(last_idx)];
    let p90 = sorted_dbs[((sorted_dbs.len() as f32 * 0.90).floor() as usize).min(last_idx)];

    // Only treat p15 as a noise floor when there is meaningful dynamic range (> 10 dB);
    // for continuous speech clips, clamp conservatively to <= -55 dBFS so speech isn't dropped.
    let noise_floor_db = if (p90 - p10) > 10.0 {
        p15.clamp(-95.0, -28.0)
    } else {
        p15.min(-55.0).clamp(-95.0, -55.0)
    };

    let probs = features
        .into_iter()
        .map(|f| {
            if f.rms_db < -65.0 {
                return 0.0;
            }
            let snr_db = f.rms_db - noise_floor_db;
            let energy_score = ((snr_db - 4.0) / 14.0).clamp(0.0, 1.0);
            let abs_level_score = ((f.rms_db + 58.0) / 18.0).clamp(0.0, 1.0);

            let zcr_score = if (0.01..=0.32).contains(&f.zcr) {
                1.0
            } else if f.zcr < 0.01 {
                (f.zcr / 0.01).clamp(0.25, 1.0)
            } else {
                (1.0 - (f.zcr - 0.32) / 0.25).clamp(0.15, 1.0)
            };

            let centroid_score = if (160.0..=3600.0).contains(&f.centroid_hz) {
                1.0
            } else if f.centroid_hz < 160.0 {
                (f.centroid_hz / 160.0).clamp(0.3, 1.0)
            } else {
                (1.0 - (f.centroid_hz - 3600.0) / 3200.0).clamp(0.2, 1.0)
            };

            let spectral_score = 0.55 * f.voice_ratio.clamp(0.0, 1.0)
                + 0.25 * centroid_score
                + 0.20 * zcr_score;

            (energy_score * abs_level_score * (0.35 + 0.65 * spectral_score)).clamp(0.0, 1.0)
        })
        .collect();

    (probs, HOP_LEN)
}

fn goertzel_power(samples: &[f32], target_hz: f32, sample_rate_hz: f32) -> f32 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    let omega = 2.0 * PI * target_hz / sample_rate_hz;
    let coeff = 2.0 * omega.cos();
    let mut s_prev = 0.0_f32;
    let mut s_prev2 = 0.0_f32;
    for &x in samples {
        let s = x + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }
    (s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2).max(0.0)
}

fn probs_to_segments(
    probs: &[f32],
    hop_samples_16k: usize,
    vad_sr: u32,
    target_sr: u32,
    total_target_frames: usize,
    speech_threshold: f32,
) -> Vec<SpeechSegment> {
    if probs.is_empty() || total_target_frames == 0 {
        return Vec::new();
    }

    let pos_thresh = speech_threshold.clamp(0.05, 0.95);
    let neg_thresh = (pos_thresh - 0.15).max(0.04);

    let mut active = vec![false; probs.len()];
    let mut triggered = false;
    for (i, &p) in probs.iter().enumerate() {
        if !triggered && p >= pos_thresh {
            triggered = true;
        } else if triggered && p < neg_thresh {
            triggered = false;
        }
        active[i] = triggered;
    }

    let frame_ms = (hop_samples_16k as f64 / vad_sr as f64) * 1000.0;
    let max_bridge_frames = (80.0 / frame_ms).floor() as usize;
    let mut i = 0;
    while i < active.len() {
        if !active[i] {
            let gap_start = i;
            while i < active.len() && !active[i] {
                i += 1;
            }
            let gap_len = i - gap_start;
            if gap_start > 0 && i < active.len() && gap_len <= max_bridge_frames {
                for slot in &mut active[gap_start..i] {
                    *slot = true;
                }
            }
        } else {
            i += 1;
        }
    }

    let min_speech_frames = ((50.0 / frame_ms).ceil() as usize).max(1);
    let scale = target_sr as f64 / vad_sr as f64;
    let mut segments = Vec::new();
    let mut idx = 0;

    while idx < active.len() {
        if !active[idx] {
            idx += 1;
            continue;
        }
        let start_f = idx;
        let mut conf_sum = 0.0_f32;
        while idx < active.len() && active[idx] {
            conf_sum += probs[idx];
            idx += 1;
        }
        let end_f = idx;
        if end_f - start_f < min_speech_frames {
            continue;
        }

        let start_16k = start_f * hop_samples_16k;
        let end_16k = end_f * hop_samples_16k;

        let start_sample = ((start_16k as f64) * scale).round() as usize;
        let end_sample = (((end_16k as f64) * scale).round() as usize).min(total_target_frames);

        if start_sample < end_sample {
            let start_secs = start_sample as f64 / target_sr as f64;
            let end_secs = end_sample as f64 / target_sr as f64;
            let confidence = (conf_sum / (end_f - start_f) as f32).clamp(0.0, 1.0);
            segments.push(SpeechSegment {
                start_sample,
                end_sample,
                start_secs,
                end_secs,
                confidence,
            });
        }
    }

    segments
}

/// Computes merged and padded keep-regions from raw VAD segments. Shared across
/// [`auto_trim_silences`], [`export_edl`], [`export_fcpxml`], and [`export_audacity_labels`].
pub fn compute_trim_keep_regions(
    segments: &[SpeechSegment],
    total_duration_secs: f64,
    cfg: &VadConfig,
) -> Vec<SpeechSegment> {
    if segments.is_empty() || !total_duration_secs.is_finite() || total_duration_secs <= 0.0 {
        return Vec::new();
    }

    let pad_secs = cfg.padding_ms as f64 / 1000.0;
    let min_silence_secs = cfg.min_silence_ms as f64 / 1000.0;

    let mut raw: Vec<(f64, f64, f32, usize, usize)> = segments
        .iter()
        .map(|s| {
            let st = s.start_secs.clamp(0.0, total_duration_secs);
            let en = s.end_secs.clamp(st, total_duration_secs);
            (st, en, s.confidence, s.start_sample, s.end_sample)
        })
        .filter(|r| r.1 > r.0)
        .collect();
    if raw.is_empty() {
        return Vec::new();
    }
    raw.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Merge segments separated by less than min_silence_ms.
    let mut silence_merged: Vec<(f64, f64, f32, usize, usize)> = Vec::new();
    for item in raw {
        if let Some(last) = silence_merged.last_mut()
            && item.0 <= last.1 + min_silence_secs
        {
            last.1 = last.1.max(item.1);
            last.2 = last.2.max(item.2);
            last.4 = last.4.max(item.4);
            continue;
        }
        silence_merged.push(item);
    }

    // Pad each kept region and merge any overlapping padded windows.
    let mut kept: Vec<SpeechSegment> = Vec::new();
    for (s, e, conf, _ss, _es) in silence_merged {
        let ps = (s - pad_secs).max(0.0);
        let pe = (e + pad_secs).min(total_duration_secs);
        if let Some(last) = kept.last_mut()
            && ps <= last.end_secs
        {
            last.end_secs = last.end_secs.max(pe);
            last.confidence = last.confidence.max(conf);
            continue;
        }
        kept.push(SpeechSegment {
            start_sample: 0,
            end_sample: 0,
            start_secs: ps,
            end_secs: pe,
            confidence: conf,
        });
    }

    kept
}

/// Detects inter-phrase low-to-mid-level breath transients and attenuates them smoothly
/// using raised-cosine attack and release ramps without touching speech segments.
pub fn apply_debreath(
    buf: &AudioBuffer,
    segments: &[SpeechSegment],
    attenuation_db: f32,
) -> AudioResult<(AudioBuffer, usize)> {
    if buf.sample_rate == 0 || buf.num_channels() == 0 {
        return Err(AudioError::Vad(
            "Cannot run De-Breath on buffer with zero sample rate or zero channels".to_string(),
        ));
    }
    if !attenuation_db.is_finite() {
        return Err(AudioError::InvalidInput(
            "debreath_attenuation_db must be finite".to_string(),
        ));
    }

    let num_frames = buf.num_frames();
    if num_frames == 0 || attenuation_db >= -0.1 {
        return Ok((buf.clone(), 0));
    }

    let mono = buf.to_mono();
    let sr = buf.sample_rate as usize;
    let win_len = ((sr * 20) / 1000).max(16);
    let hop_len = ((sr * 10) / 1000).max(8);

    let mut all_rms = Vec::new();
    let mut pos = 0;
    while pos < num_frames {
        let end = (pos + win_len).min(num_frames);
        all_rms.push(slice_rms(&mono[pos..end]));
        pos += hop_len;
    }
    if all_rms.is_empty() {
        return Ok((buf.clone(), 0));
    }
    let mut sorted_rms = all_rms;
    sorted_rms.sort_by(|a, b| a.total_cmp(b));
    let noise_floor_rms = sorted_rms[(sorted_rms.len() as f32 * 0.10) as usize].max(1e-5);

    let speech_rms = if !segments.is_empty() {
        let mut sq = 0.0_f64;
        let mut count = 0_usize;
        for seg in segments {
            let s = seg.start_sample.min(num_frames);
            let e = seg.end_sample.min(num_frames);
            if e > s {
                for &v in &mono[s..e] {
                    let vf = v as f64;
                    sq += vf * vf;
                }
                count += e - s;
            }
        }
        if count > 0 {
            (sq / count as f64).sqrt() as f32
        } else {
            sorted_rms[(sorted_rms.len() as f32 * 0.80) as usize]
        }
    } else {
        sorted_rms[(sorted_rms.len() as f32 * 0.80) as usize]
    };

    if speech_rms <= noise_floor_rms * 1.5 {
        return Ok((buf.clone(), 0));
    }

    let gaps = compute_gap_intervals(num_frames, segments);

    let min_breath_rms = (noise_floor_rms * 2.0).max(1e-4);
    let max_breath_rms = speech_rms * 0.65;
    let min_breath_samples = (sr * 40) / 1000;
    let max_breath_samples = (sr * 1500) / 1000;
    let bridge_gap_samples = (sr * 60) / 1000;

    let mut breath_regions: Vec<(usize, usize)> = Vec::new();

    for (gap_start, gap_end) in gaps {
        if gap_end.saturating_sub(gap_start) < min_breath_samples {
            continue;
        }

        let mut raw_hits: Vec<(usize, usize)> = Vec::new();
        let mut cur = gap_start;
        while cur + win_len <= gap_end {
            let frame = &mono[cur..cur + win_len];
            let rms = slice_rms(frame);
            if rms >= min_breath_rms && rms <= max_breath_rms {
                let (zcr, hf_ratio) = frame_zcr_and_hf_ratio(frame);
                if zcr >= 0.045 || hf_ratio >= 0.08 {
                    raw_hits.push((cur, cur + win_len));
                }
            }
            cur += hop_len;
        }

        // Merge nearby breath frames strictly within the same gap (`last.0 >= gap_start`).
        for (s, e) in raw_hits {
            if let Some(last) = breath_regions.last_mut()
                && s <= last.1 + bridge_gap_samples
                && last.0 >= gap_start
            {
                last.1 = last.1.max(e);
                continue;
            }
            breath_regions.push((s, e));
        }
    }

    breath_regions.retain(|&(s, e)| {
        let len = e.saturating_sub(s);
        len >= min_breath_samples && len <= max_breath_samples
    });

    if breath_regions.is_empty() {
        return Ok((buf.clone(), 0));
    }

    let target_gain = 10.0_f32.powf(attenuation_db / 20.0).clamp(0.01, 1.0);
    let attack_samples = ((sr * 25) / 1000).max(1);
    let release_samples = ((sr * 35) / 1000).max(1);

    let mut gain_env = vec![1.0_f32; num_frames];
    for &(b_start, b_end) in &breath_regions {
        let s = b_start.min(num_frames);
        let e = b_end.min(num_frames);
        if e <= s {
            continue;
        }
        let len = e - s;
        let atk = attack_samples.min(len / 2);
        let rel = release_samples.min(len / 2);

        for i in 0..len {
            let g = if i < atk && atk > 0 {
                let t = i as f32 / atk as f32;
                let w = 0.5 * (1.0 - (PI * t).cos());
                1.0 - w * (1.0 - target_gain)
            } else if i >= len - rel && rel > 0 {
                let t = (len - 1 - i) as f32 / rel as f32;
                let w = 0.5 * (1.0 - (PI * t).cos());
                1.0 - w * (1.0 - target_gain)
            } else {
                target_gain
            };
            let idx = s + i;
            if g < gain_env[idx] {
                gain_env[idx] = g;
            }
        }
    }

    let mut out_channels = Vec::with_capacity(buf.num_channels());
    for ch in &buf.channels {
        let mut out_ch = Vec::with_capacity(num_frames);
        for (&sample, &g) in ch[..num_frames].iter().zip(gain_env.iter()) {
            out_ch.push(sample * g);
        }
        out_channels.push(out_ch);
    }

    Ok((
        AudioBuffer::from_channels(buf.sample_rate, out_channels),
        breath_regions.len(),
    ))
}

fn compute_gap_intervals(total_frames: usize, segments: &[SpeechSegment]) -> Vec<(usize, usize)> {
    if segments.is_empty() {
        return vec![(0, total_frames)];
    }

    let mut sorted: Vec<(usize, usize)> = segments
        .iter()
        .map(|s| (s.start_sample.min(total_frames), s.end_sample.min(total_frames)))
        .filter(|(s, e)| e > s)
        .collect();
    sorted.sort_by_key(|r| r.0);

    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in sorted {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }

    let mut gaps = Vec::new();
    let mut cursor = 0_usize;
    for (s, e) in merged {
        if s > cursor {
            gaps.push((cursor, s));
        }
        cursor = cursor.max(e);
    }
    if cursor < total_frames {
        gaps.push((cursor, total_frames));
    }
    gaps
}

fn slice_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sq / samples.len() as f32).sqrt()
}

fn frame_zcr_and_hf_ratio(samples: &[f32]) -> (f32, f32) {
    if samples.len() < 2 {
        return (0.0, 0.0);
    }
    let mut crossings = 0_usize;
    let mut total_energy = 0.0_f32;
    let mut diff_energy = 0.0_f32;
    for i in 0..samples.len() {
        let s = samples[i];
        total_energy += s * s;
        if i > 0 {
            let prev = samples[i - 1];
            if (prev >= 0.0) != (s >= 0.0) {
                crossings += 1;
            }
            let d = s - prev;
            diff_energy += d * d;
        }
    }
    let zcr = crossings as f32 / (samples.len() - 1) as f32;
    let hf_ratio = if total_energy > 1e-12 {
        (diff_energy / (4.0 * total_energy)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (zcr, hf_ratio)
}

/// Removes extended silences using [`compute_trim_keep_regions`] and joins kept segments
/// with smooth raised-cosine crossfades (ragged-channel safe).
pub fn auto_trim_silences(
    buf: &AudioBuffer,
    segments: &[SpeechSegment],
    config: &VadConfig,
) -> AudioResult<AudioBuffer> {
    if buf.sample_rate == 0 || buf.num_channels() == 0 {
        return Err(AudioError::Vad(
            "Cannot auto-trim buffer with zero sample rate or zero channels".to_string(),
        ));
    }

    let total_frames = buf.num_frames();
    let num_channels = buf.num_channels();
    if total_frames == 0 {
        return Ok(buf.clone());
    }

    let sr = buf.sample_rate as f64;
    let total_secs = total_frames as f64 / sr;
    let keep_secs = compute_trim_keep_regions(segments, total_secs, config);
    if keep_secs.is_empty() {
        return Ok(AudioBuffer::new(buf.sample_rate, num_channels, 0));
    }

    let kept_regions: Vec<(usize, usize)> = keep_secs
        .into_iter()
        .map(|seg| {
            let ps = (seg.start_secs * sr).round().max(0.0) as usize;
            let pe = ((seg.end_secs * sr).round().max(0.0) as usize).min(total_frames);
            (ps.min(total_frames), pe)
        })
        .filter(|(s, e)| e > s)
        .collect();
    if kept_regions.is_empty() {
        return Ok(AudioBuffer::new(buf.sample_rate, num_channels, 0));
    }

    let crossfade_samples = ((config.crossfade_ms as f64 / 1000.0) * sr).round() as usize;
    let mut out_channels = vec![Vec::<f32>::new(); num_channels];

    for (seg_idx, &(r_start, r_end)) in kept_regions.iter().enumerate() {
        let seg_len = r_end.saturating_sub(r_start);
        if seg_len == 0 {
            continue;
        }

        if seg_idx == 0 {
            for (dst, src) in out_channels.iter_mut().zip(buf.channels.iter()) {
                dst.extend_from_slice(&src[r_start..r_end]);
            }
            if r_start > 0 {
                let edge = ((sr * 0.002).round() as usize).min(seg_len);
                for ch in &mut out_channels {
                    for (i, sample) in ch.iter_mut().enumerate().take(edge) {
                        let w = 0.5 * (1.0 - (PI * (i as f32 + 0.5) / edge as f32).cos());
                        *sample *= w;
                    }
                }
            }
        } else {
            let cur_len = out_channels[0].len();
            let xfade = crossfade_samples.min(cur_len / 2).min(seg_len / 2);

            for (dst, src_ch) in out_channels.iter_mut().zip(buf.channels.iter()) {
                let src = &src_ch[r_start..r_end];
                let overlap_start = dst.len() - xfade;

                for i in 0..xfade {
                    let t = (i as f32 + 0.5) / xfade as f32;
                    let fade_in = 0.5 * (1.0 - (PI * t).cos());
                    let fade_out = 1.0 - fade_in;
                    dst[overlap_start + i] = dst[overlap_start + i] * fade_out + src[i] * fade_in;
                }
                dst.extend_from_slice(&src[xfade..]);
            }
        }
    }

    if let Some(&(_, last_end)) = kept_regions.last() {
        let out_len = out_channels[0].len();
        if last_end < total_frames && out_len > 0 {
            let edge = ((sr * 0.002).round() as usize).min(out_len);
            for ch in &mut out_channels {
                for i in 0..edge {
                    let w = 0.5 * (1.0 + (PI * (i as f32 + 0.5) / edge as f32).cos());
                    let idx = out_len - edge + i;
                    ch[idx] *= w;
                }
            }
        }
    }

    Ok(AudioBuffer::from_channels(buf.sample_rate, out_channels))
}

/// Exports detected speech segments as a valid CMX 3600 EDL (capped cleanly at 999 events).
pub fn export_edl(segments: &[SpeechSegment], source_name: &str, fps: f64) -> String {
    let fps_safe = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        24.0
    };
    let clean_title = sanitize_edl_name(source_name);

    let mut out = String::new();
    out.push_str(&format!("TITLE: {clean_title}\n"));
    out.push_str("FCM: NON-DROP FRAME\n\n");

    let mut rec_cursor = 0.0_f64;
    for (idx, seg) in segments.iter().take(999).enumerate() {
        let src_in = seg.start_secs.max(0.0);
        let src_out = seg.end_secs.max(src_in);
        let dur = src_out - src_in;
        let rec_in = rec_cursor;
        let rec_out = rec_cursor + dur;
        rec_cursor = rec_out;

        out.push_str(&format!(
            "{:03}  AX       AA/V  C        {} {} {} {}\n",
            idx + 1,
            format_smpte_ndf(src_in, fps_safe),
            format_smpte_ndf(src_out, fps_safe),
            format_smpte_ndf(rec_in, fps_safe),
            format_smpte_ndf(rec_out, fps_safe),
        ));
        out.push_str(&format!("* FROM CLIP NAME: {clean_title}\n"));
    }

    if segments.len() > 999 {
        out.push_str(&format!(
            "* NOTE: Truncated from {} segments to CMX 3600 limit of 999 events.\n",
            segments.len()
        ));
    }

    out
}

/// Exports speech segments as Audacity label track (`start\tend\tSpeech\n`).
pub fn export_audacity_labels(segments: &[SpeechSegment]) -> String {
    let mut out = String::new();
    for seg in segments {
        let start = seg.start_secs.max(0.0);
        let end = seg.end_secs.max(start);
        out.push_str(&format!("{start:.6}\t{end:.6}\tSpeech\n"));
    }
    out
}

fn sanitize_edl_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "MXP_AUDIO".to_string()
    } else {
        trimmed.replace(['\r', '\n'], " ")
    }
}

fn format_smpte_ndf(secs: f64, fps: f64) -> String {
    let fps_int = fps.round().max(1.0) as u64;
    let total_frames = (secs.max(0.0) * fps).round() as u64;
    let ff = total_frames % fps_int;
    let total_secs = total_frames / fps_int;
    let ss = total_secs % 60;
    let mm = (total_secs / 60) % 60;
    let hh = total_secs / 3600;
    format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}")
}

/// Exports detected speech segments as a valid Final Cut Pro XML (`<fcpxml version="1.9">`).
pub fn export_fcpxml(
    segments: &[SpeechSegment],
    source_path: &str,
    fps: f64,
    total_duration_secs: f64,
    is_video: bool,
) -> String {
    let fps_safe = if fps.is_finite() && fps > 0.0 {
        fps
    } else {
        24.0
    };
    let (frame_num, frame_den) = rational_frame_duration(fps_safe);

    let clip_name = Path::new(source_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("MXP_Audio");
    let escaped_name = xml_escape(clip_name);
    let src_uri = path_to_file_uri(source_path);
    let escaped_uri = xml_escape(&src_uri);

    let total_dur_rat = secs_to_fcpxml_time(total_duration_secs.max(0.0), frame_num, frame_den);

    let mut clips_xml = String::new();
    let mut rec_frames: u64 = 0;

    for seg in segments {
        let start_f = secs_to_frames(seg.start_secs.max(0.0), frame_num, frame_den);
        let end_f = secs_to_frames(seg.end_secs.max(seg.start_secs), frame_num, frame_den);
        let dur_f = end_f.saturating_sub(start_f);
        if dur_f == 0 {
            continue;
        }

        let offset_rat = frames_to_fcpxml_time(rec_frames, frame_num, frame_den);
        let start_rat = frames_to_fcpxml_time(start_f, frame_num, frame_den);
        let dur_rat = frames_to_fcpxml_time(dur_f, frame_num, frame_den);
        rec_frames += dur_f;

        clips_xml.push_str(&format!(
            "                        <asset-clip ref=\"r2\" offset=\"{offset_rat}\" name=\"{escaped_name}\" start=\"{start_rat}\" duration=\"{dur_rat}\" format=\"r1\"/>\n"
        ));
    }

    let seq_dur_rat = frames_to_fcpxml_time(rec_frames, frame_num, frame_den);
    let format_tag = if is_video {
        format!(
            "        <format id=\"r1\" name=\"FFVideoFormatRateUndefined\" frameDuration=\"{frame_num}/{frame_den}s\" width=\"1920\" height=\"1080\"/>"
        )
    } else {
        format!(
            "        <format id=\"r1\" name=\"FFVideoFormatRateUndefined\" frameDuration=\"{frame_num}/{frame_den}s\"/>"
        )
    };
    let has_video = if is_video { "1" } else { "0" };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE fcpxml>\n\
<fcpxml version=\"1.9\">\n\
    <resources>\n\
{format_tag}\n\
        <asset id=\"r2\" name=\"{escaped_name}\" src=\"{escaped_uri}\" start=\"0s\" duration=\"{total_dur_rat}\" hasVideo=\"{has_video}\" hasAudio=\"1\" format=\"r1\"/>\n\
    </resources>\n\
    <library>\n\
        <event name=\"MXP Denoiser Export\">\n\
            <project name=\"{escaped_name}\">\n\
                <sequence format=\"r1\" duration=\"{seq_dur_rat}\" tcStart=\"0s\" tcFormat=\"NDF\">\n\
                    <spine>\n\
{clips_xml}\
                    </spine>\n\
                </sequence>\n\
            </project>\n\
        </event>\n\
    </library>\n\
</fcpxml>\n"
    )
}

fn rational_frame_duration(fps: f64) -> (u64, u64) {
    if (fps - 23.976).abs() < 0.02 {
        (1001, 24_000)
    } else if (fps - 29.97).abs() < 0.02 {
        (1001, 30_000)
    } else if (fps - 59.94).abs() < 0.02 {
        (1001, 60_000)
    } else {
        let den = (fps.round().max(1.0) as u64) * 100;
        (100, den)
    }
}

fn secs_to_frames(secs: f64, frame_num: u64, frame_den: u64) -> u64 {
    let fps = frame_den as f64 / frame_num as f64;
    (secs.max(0.0) * fps).round() as u64
}

fn frames_to_fcpxml_time(frames: u64, frame_num: u64, frame_den: u64) -> String {
    if frames == 0 {
        "0s".to_string()
    } else {
        format!("{}/{}s", frames * frame_num, frame_den)
    }
}

fn secs_to_fcpxml_time(secs: f64, frame_num: u64, frame_den: u64) -> String {
    let frames = secs_to_frames(secs, frame_num, frame_den);
    frames_to_fcpxml_time(frames, frame_num, frame_den)
}

fn path_to_file_uri(source_path: &str) -> String {
    if source_path.starts_with("file://") {
        return source_path.to_string();
    }
    let normalized = source_path.replace('\\', "/");
    if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_io::TARGET_SAMPLE_RATE;

    fn make_tone(freq_hz: f32, amp: f32, sr: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i as f32 / sr as f32;
                (2.0 * PI * freq_hz * t).sin() * amp
            })
            .collect()
    }

    #[test]
    fn fallback_vad_continuous_speech_and_bursts() {
        let sr = TARGET_SAMPLE_RATE;
        // Continuous loud 440Hz speech has tiny dynamic range -> should still detect speech!
        let continuous = AudioBuffer::from_channels(sr, vec![make_tone(440.0, 0.35, sr, sr as usize)]);
        let (cont_segs, _) = analyze_speech_vad_no_cancel(&continuous, &VadConfig::default()).unwrap();
        assert!(!cont_segs.is_empty(), "continuous speech must be detected");

        let mut mono = vec![0.0_f32; sr as usize / 2];
        mono.extend(make_tone(440.0, 0.35, sr, (sr as f32 * 0.8) as usize));
        mono.extend(vec![0.0_f32; sr as usize]);
        mono.extend(make_tone(660.0, 0.35, sr, (sr as f32 * 0.8) as usize));
        mono.extend(vec![0.0_f32; sr as usize / 2]);

        let buf = AudioBuffer::from_channels(sr, vec![mono]);
        let (segments, _) = analyze_speech_vad_no_cancel(&buf, &VadConfig::default()).unwrap();
        assert_eq!(segments.len(), 2, "expected 2 speech segments, got {segments:?}");
    }

    #[test]
    fn auto_trim_and_compute_keep_regions_shared() {
        let sr = TARGET_SAMPLE_RATE;
        let mut mono = vec![0.0_f32; sr as usize];
        mono.extend(make_tone(440.0, 0.5, sr, sr as usize / 2));
        mono.extend(vec![0.0_f32; sr as usize * 2]);
        mono.extend(make_tone(550.0, 0.5, sr, sr as usize / 2));
        mono.extend(vec![0.0_f32; sr as usize]);

        let buf = AudioBuffer::from_channels(sr, vec![mono.clone(), mono]);
        let segments = vec![
            SpeechSegment {
                start_sample: sr as usize,
                end_sample: sr as usize + sr as usize / 2,
                start_secs: 1.0,
                end_secs: 1.5,
                confidence: 0.9,
            },
            SpeechSegment {
                start_sample: sr as usize * 3 + sr as usize / 2,
                end_sample: sr as usize * 4,
                start_secs: 3.5,
                end_secs: 4.0,
                confidence: 0.9,
            },
        ];

        let cfg = VadConfig {
            auto_trim_enabled: true,
            min_silence_ms: 600,
            padding_ms: 100,
            crossfade_ms: 15,
            ..Default::default()
        };

        let keep = compute_trim_keep_regions(&segments, 5.0, &cfg);
        assert_eq!(keep.len(), 2);
        assert!((keep[0].start_secs - 0.9).abs() < 1e-6);
        assert!((keep[0].end_secs - 1.6).abs() < 1e-6);

        let trimmed = auto_trim_silences(&buf, &segments, &cfg).unwrap();
        assert!(trimmed.duration_secs() < buf.duration_secs() * 0.5);
    }

    #[test]
    fn export_edl_caps_999_and_fcpxml_audio_vs_video_and_audacity() {
        let many: Vec<SpeechSegment> = (0..1050)
            .map(|i| SpeechSegment {
                start_sample: 0,
                end_sample: 4800,
                start_secs: i as f64 * 0.2,
                end_secs: i as f64 * 0.2 + 0.1,
                confidence: 0.9,
            })
            .collect();
        let edl = export_edl(&many, "Many", 24.0);
        assert!(edl.contains("999  AX"));
        assert!(!edl.contains("1000  AX"));

        let audio_xml = export_fcpxml(&many[..2], "C:\\pod.wav", 30.0, 10.0, false);
        assert!(audio_xml.contains("hasVideo=\"0\""));
        assert!(!audio_xml.contains("width=\"1920\""));

        let video_xml = export_fcpxml(&many[..2], "C:\\vid.mp4", 30.0, 10.0, true);
        assert!(video_xml.contains("hasVideo=\"1\""));
        assert!(video_xml.contains("width=\"1920\""));

        let labels = export_audacity_labels(&many[..2]);
        assert!(labels.contains("0.000000\t0.100000\tSpeech\n"));
        assert!(labels.contains("0.200000\t0.300000\tSpeech\n"));
    }

    #[test]
    fn vad_cancellation_stops_immediately() {
        let buf = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![vec![0.1; 48_000]]);
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            analyze_speech_vad(&buf, &VadConfig::default(), &cancel),
            Err(AudioError::Cancelled)
        ));
    }
}

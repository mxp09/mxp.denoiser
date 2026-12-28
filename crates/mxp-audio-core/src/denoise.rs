//! Native DeepFilterNet3 speech denoising via `deep-filter-rt`.
//!
//! Provides [`DeepFilterDenoiser`], [`DenoiseModel`], and [`DenoiseConfig`] for
//! sample-accurate, continuous-state streaming, cancellable speech enhancement
//! on 48 kHz planar [`AudioBuffer`]s.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use deep_filter_rt::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::Array2;
use serde::{Deserialize, Serialize};
use tracing::{debug, info};

use crate::audio_io::{AudioBuffer, TARGET_SAMPLE_RATE, resample_audio};
use crate::error::{AudioError, AudioResult};

/// Selectable neural speech denoising backend.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum DenoiseModel {
    #[default]
    DeepFilterNet3,
    GtcrnDns3,
    MossFormer2Se48k,
}

/// Configuration parameters for speech denoising.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DenoiseConfig {
    /// Selected AI denoising model (default `DeepFilterNet3`).
    #[serde(default)]
    pub model: DenoiseModel,
    /// Maximum noise attenuation limit in dB (`0.0..=100.0`). Values `>= 100.0` are unlimited.
    pub atten_lim_db: f32,
    /// Whether to apply the spectral post-filter to suppress residual noise.
    pub post_filter: bool,
    /// Post-filter strength parameter (`>= 0.0`, default `0.02`).
    pub post_filter_beta: f32,
    /// Dry/wet blend factor (`0.0` = original dry, `1.0` = fully denoised wet).
    pub intensity: f32,
    /// "Modo Intenso": runs a second denoising pass over the first pass output.
    pub double_pass: bool,
    /// Legacy chunk duration hint kept for serde backward compatibility.
    /// DeepFilterNet3 now streams each channel continuously through a single `DfTract`
    /// instance so GRU hidden states and noise-floor tracking never reset mid-file.
    pub chunk_secs: f32,
    /// Legacy overlap duration hint kept for serde backward compatibility.
    pub overlap_secs: f32,
}

impl Default for DenoiseConfig {
    fn default() -> Self {
        Self {
            model: DenoiseModel::DeepFilterNet3,
            atten_lim_db: 100.0,
            post_filter: true,
            post_filter_beta: 0.02,
            intensity: 0.85,
            double_pass: false,
            chunk_secs: 30.0,
            overlap_secs: 0.5,
        }
    }
}

/// Reusable DeepFilterNet3 denoiser holding loaded model weights.
#[derive(Clone)]
pub struct DeepFilterDenoiser {
    df_params: DfParams,
}

impl DeepFilterDenoiser {
    /// Creates a new denoiser using the embedded DeepFilterNet3 model weights.
    pub fn new() -> AudioResult<Self> {
        info!("Loading embedded DeepFilterNet3 model parameters");
        Ok(Self {
            df_params: DfParams::default(),
        })
    }

    /// Creates a new denoiser loading `config.ini`, `enc.onnx`, `erb_dec.onnx`,
    /// and `df_dec.onnx` from a custom directory.
    pub fn from_dir(dir: &Path) -> AudioResult<Self> {
        let df_params = DfParams::new(dir).map_err(|e| {
            AudioError::Denoise(format!(
                "Failed to load DeepFilterNet3 model from {}: {e}",
                dir.display()
            ))
        })?;
        Ok(Self { df_params })
    }

    /// Denoises `input` continuously per channel according to `config`, reporting progress
    /// in `0.0..=1.0` and aborting promptly with [`AudioError::Cancelled`] when `cancel` is set.
    pub fn process_buffer<F>(
        &self,
        input: &AudioBuffer,
        config: &DenoiseConfig,
        cancel: &AtomicBool,
        mut progress: F,
    ) -> AudioResult<AudioBuffer>
    where
        F: FnMut(f32, &str),
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        validate_inputs(input, config)?;

        let num_channels = input.num_channels();
        let input_frames = input.num_frames();
        if input_frames == 0 {
            progress(1.0, "Denoising complete");
            return Ok(AudioBuffer::from_channels(
                TARGET_SAMPLE_RATE,
                vec![Vec::new(); num_channels],
            ));
        }

        let working_owned: Option<AudioBuffer> = if input.sample_rate != TARGET_SAMPLE_RATE {
            progress(0.0, "Resampling to 48 kHz...");
            Some(resample_audio(input, TARGET_SAMPLE_RATE)?)
        } else {
            None
        };
        let working = working_owned.as_ref().unwrap_or(input);
        let n_frames = working.num_frames();

        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        let intensity = config.intensity.clamp(0.0, 1.0);
        if intensity == 0.0 {
            progress(1.0, "Denoising complete");
            return Ok(working.clone());
        }

        let runtime_params = build_runtime_params(config);
        let probe_df = DfTract::new(self.df_params.clone(), &runtime_params).map_err(|e| {
            AudioError::Denoise(format!("Failed to initialize DeepFilterNet3 runtime: {e}"))
        })?;

        let hop = probe_df.hop_size;
        let delay = probe_df.delay();
        let stft_frames_per_ch = (n_frames + delay).div_ceil(hop);
        let passes = if config.double_pass { 2 } else { 1 };
        let total_stft_frames = (passes * num_channels * stft_frames_per_ch).max(1);
        let mut done_stft_frames = 0usize;

        debug!(
            channels = num_channels,
            frames = n_frames,
            passes,
            atten_lim_db = config.atten_lim_db,
            post_filter = config.post_filter,
            intensity,
            "Starting continuous DeepFilterNet3 denoising"
        );

        let mut current_channels = working.channels.clone();
        for pass_idx in 0..passes {
            let label = if passes == 2 {
                if pass_idx == 0 {
                    "Denoising audio (pass 1/2)..."
                } else {
                    "Denoising audio (pass 2/2)..."
                }
            } else {
                "Denoising audio..."
            };

            if pass_idx == 0 {
                progress(0.0, label);
            }

            let mut pass_output = Vec::with_capacity(num_channels);
            for (ch_idx, ch_data) in current_channels.iter().enumerate() {
                // Reuse the already-constructed runtime for pass 0 ch 0; construct fresh state for others.
                let df = if pass_idx == 0 && ch_idx == 0 {
                    probe_df.clone()
                } else {
                    DfTract::new(self.df_params.clone(), &runtime_params).map_err(|e| {
                        AudioError::Denoise(format!(
                            "Failed to initialize DeepFilterNet3 channel runtime: {e}"
                        ))
                    })?
                };

                let denoised_ch = process_channel_continuous(
                    ch_data,
                    df,
                    cancel,
                    &mut done_stft_frames,
                    total_stft_frames,
                    label,
                    &mut progress,
                )?;
                pass_output.push(denoised_ch);
            }
            current_channels = pass_output;
        }

        // Dry/wet blend against the 48 kHz working buffer.
        if (intensity - 1.0).abs() > f32::EPSILON {
            let dry_gain = 1.0 - intensity;
            for (wet_ch, dry_ch) in current_channels.iter_mut().zip(working.channels.iter()) {
                for (w, &d) in wet_ch.iter_mut().zip(dry_ch.iter()) {
                    *w = dry_gain * d + intensity * *w;
                }
            }
        }

        progress(1.0, "Denoising complete");
        Ok(AudioBuffer::from_channels(TARGET_SAMPLE_RATE, current_channels))
    }
}

fn validate_inputs(input: &AudioBuffer, config: &DenoiseConfig) -> AudioResult<()> {
    input.validate()?;
    if !config.chunk_secs.is_finite() || config.chunk_secs <= 0.0 {
        return Err(AudioError::InvalidInput(format!(
            "Invalid chunk_secs: {}",
            config.chunk_secs
        )));
    }
    if !config.overlap_secs.is_finite() || config.overlap_secs < 0.0 {
        return Err(AudioError::InvalidInput(format!(
            "Invalid overlap_secs: {}",
            config.overlap_secs
        )));
    }
    if !config.atten_lim_db.is_finite()
        || !config.post_filter_beta.is_finite()
        || !config.intensity.is_finite()
    {
        return Err(AudioError::InvalidInput(
            "DenoiseConfig contains non-finite float values".to_string(),
        ));
    }
    Ok(())
}

fn build_runtime_params(config: &DenoiseConfig) -> RuntimeParams {
    let atten_lim_db = config.atten_lim_db.clamp(0.0, 100.0);
    let mut rp = RuntimeParams::default_with_ch(1).with_atten_lim(atten_lim_db);
    if config.post_filter && config.post_filter_beta > 0.0 {
        rp = rp.with_post_filter(config.post_filter_beta);
    } else {
        rp.post_filter = false;
        rp.post_filter_beta = 0.0;
    }
    rp
}

/// Processes a single mono channel continuously through one `DfTract` instance with exact
/// `df.delay()` padding/trimming so GRU hidden states and noise-floor estimator stay intact
/// across the entire file with zero chunk-boundary breathing artifacts.
fn process_channel_continuous<F>(
    input: &[f32],
    mut df: DfTract,
    cancel: &AtomicBool,
    done_stft_frames: &mut usize,
    total_stft_frames: usize,
    stage_label: &str,
    progress: &mut F,
) -> AudioResult<Vec<f32>>
where
    F: FnMut(f32, &str),
{
    let len = input.len();
    if len == 0 {
        return Ok(Vec::new());
    }

    let hop = df.hop_size;
    let delay = df.delay();
    let n_stft_frames = (len + delay).div_ceil(hop);

    let mut output = vec![0.0f32; len];
    let mut noisy_frame = Array2::<f32>::zeros((1, hop));
    let mut enh_frame = Array2::<f32>::zeros((1, hop));

    for frame_idx in 0..n_stft_frames {
        if frame_idx == 0 || frame_idx % 10 == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err(AudioError::Cancelled);
            }
            let frac = (*done_stft_frames as f32 / total_stft_frames as f32).clamp(0.0, 0.99);
            progress(frac, stage_label);
        }

        let in_start = frame_idx * hop;
        {
            let frame_slice = noisy_frame
                .as_slice_mut()
                .expect("contiguous frame buffer");
            if in_start >= len {
                frame_slice.fill(0.0);
            } else if in_start + hop <= len {
                frame_slice.copy_from_slice(&input[in_start..in_start + hop]);
            } else {
                let valid = len - in_start;
                frame_slice[..valid].copy_from_slice(&input[in_start..len]);
                frame_slice[valid..].fill(0.0);
            }
        }

        df.process(noisy_frame.view(), enh_frame.view_mut())
            .map_err(|e| AudioError::Denoise(format!("DeepFilterNet3 frame error: {e}")))?;

        let frame_start = frame_idx * hop;
        let frame_end = frame_start + hop;
        let keep_start = frame_start.max(delay);
        let keep_end = frame_end.min(delay + len);

        if keep_start < keep_end {
            let enh_slice = enh_frame.as_slice().expect("contiguous output frame");
            let src_start = keep_start - frame_start;
            let src_end = keep_end - frame_start;
            let dst_start = keep_start - delay;
            let dst_end = keep_end - delay;
            output[dst_start..dst_end].copy_from_slice(&enh_slice[src_start..src_end]);
        }

        *done_stft_frames += 1;
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{PI, TAU};

    fn make_vowel_signal(len: usize, sr: f32) -> Vec<f32> {
        let formants = [(700.0, 80.0), (1220.0, 90.0), (2600.0, 120.0)];
        let mut states = [[0.0f32; 2]; 3];
        (0..len)
            .map(|i| {
                let pulse = if i % 400 == 0 { 1.0 } else { 0.0 };
                let mut y = 0.0f32;
                for (&(freq, bw), s) in formants.iter().zip(states.iter_mut()) {
                    let r = (-PI * bw / sr).exp();
                    let out = pulse + 2.0 * r * (TAU * freq / sr).cos() * s[0] - r * r * s[1];
                    s[1] = s[0];
                    s[0] = out;
                    y += out;
                }
                let envelope = (0.5 - 0.5 * (TAU * 4.0 * i as f32 / sr).cos()).powi(2);
                0.03 * y * envelope
            })
            .collect()
    }

    fn make_white_noise(len: usize, amplitude: f32) -> Vec<f32> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                ((state >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0) * amplitude
            })
            .collect()
    }

    fn rms(xs: &[f32]) -> f32 {
        (xs.iter().map(|x| x * x).sum::<f32>() / xs.len() as f32).sqrt()
    }

    #[test]
    fn test_denoise_model_serde_default() {
        let legacy_json = r#"{
            "atten_lim_db": 100.0,
            "post_filter": true,
            "post_filter_beta": 0.02,
            "intensity": 0.85,
            "double_pass": false,
            "chunk_secs": 30.0,
            "overlap_secs": 0.5
        }"#;
        let cfg: DenoiseConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(cfg.model, DenoiseModel::DeepFilterNet3);
    }

    #[test]
    fn test_delay_compensation_alignment() {
        let denoiser = DeepFilterDenoiser::new().expect("load model");
        let n = TARGET_SAMPLE_RATE as usize;
        let sr = TARGET_SAMPLE_RATE as f32;

        let vowel = make_vowel_signal(n, sr);
        let signal: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / sr;
                let sine = 0.1 * (TAU * 440.0 * t).sin();
                let env = (0.5 - 0.5 * (TAU * 4.0 * t).cos()).powi(2);
                sine * env + vowel[i]
            })
            .collect();

        let input = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![signal.clone()]);
        let cancel = AtomicBool::new(false);

        let bypass_cfg = DenoiseConfig {
            atten_lim_db: 0.0,
            post_filter: false,
            intensity: 1.0,
            ..Default::default()
        };
        let bypass_out = denoiser
            .process_buffer(&input, &bypass_cfg, &cancel, |_, _| {})
            .expect("bypass denoise");
        assert_eq!(bypass_out.num_frames(), n);

        let start = 2000;
        let end = n - 2000;
        let mut best_lag = 0isize;
        let mut best_corr = f32::NEG_INFINITY;
        for lag in -2000isize..=2000isize {
            let corr: f32 = (start..end)
                .map(|i| signal[i] * bypass_out.channels[0][(i as isize + lag) as usize])
                .sum();
            if corr > best_corr {
                best_corr = corr;
                best_lag = lag;
            }
        }
        assert_eq!(best_lag, 0, "expected 0-sample lag alignment in bypass");
    }

    #[test]
    fn test_noise_reduction_reduces_noise_floor() {
        let denoiser = DeepFilterDenoiser::new().expect("load model");
        let sr = TARGET_SAMPLE_RATE as usize;
        let n = 2 * sr;

        let speech = make_vowel_signal(sr * 3 / 4, sr as f32);
        let noise = make_white_noise(n, 0.08);
        let mut combined = noise;
        for (dst, &s) in combined.iter_mut().zip(speech.iter()) {
            *dst += s;
        }

        let input = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![combined]);
        let cancel = AtomicBool::new(false);
        let config = DenoiseConfig {
            intensity: 1.0,
            ..Default::default()
        };

        let output = denoiser
            .process_buffer(&input, &config, &cancel, |_, _| {})
            .expect("denoise noise floor test");

        assert!(output.channels[0].iter().all(|x| x.is_finite()));
        let rms_in = rms(&input.channels[0][sr..]);
        let rms_out = rms(&output.channels[0][sr..]);
        assert!(
            rms_out < rms_in * 0.15,
            "expected noise floor RMS to drop substantially: in={rms_in}, out={rms_out}"
        );
    }

    #[test]
    fn test_continuous_streaming_independent_of_legacy_chunk_secs() {
        let denoiser = DeepFilterDenoiser::new().expect("load model");
        let sr = TARGET_SAMPLE_RATE as usize;
        let n = 3 * sr;
        let input = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![make_white_noise(n, 0.06)]);
        let cancel = AtomicBool::new(false);

        let cfg_small = DenoiseConfig {
            chunk_secs: 1.0,
            overlap_secs: 0.1,
            intensity: 1.0,
            ..Default::default()
        };
        let cfg_large = DenoiseConfig {
            chunk_secs: 60.0,
            overlap_secs: 0.5,
            intensity: 1.0,
            ..Default::default()
        };

        let out_small = denoiser
            .process_buffer(&input, &cfg_small, &cancel, |_, _| {})
            .unwrap();
        let out_large = denoiser
            .process_buffer(&input, &cfg_large, &cancel, |_, _| {})
            .unwrap();

        assert_eq!(out_small.num_frames(), n);
        assert_eq!(out_small.channels[0], out_large.channels[0]);
    }

    #[test]
    fn test_cancellation_on_tiny_clip() {
        let denoiser = DeepFilterDenoiser::new().expect("load model");
        let input = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![vec![0.05; 256]]);
        let config = DenoiseConfig::default();

        let cancel_immediate = AtomicBool::new(true);
        let res = denoiser.process_buffer(&input, &config, &cancel_immediate, |_, _| {});
        assert!(matches!(res, Err(AudioError::Cancelled)));

        let cancel_on_first = AtomicBool::new(false);
        let mut called = false;
        let res_mid = denoiser.process_buffer(&input, &config, &cancel_on_first, |_, _| {
            if !called {
                called = true;
                cancel_on_first.store(true, Ordering::Relaxed);
            }
        });
        assert!(matches!(res_mid, Err(AudioError::Cancelled)));
    }
}

//! Verified AI model catalog, atomic SHA-256 downloads, and on-device ONNX inference
//! engines for GTCRN DNS3 (16 kHz) and MossFormer2 SE 48K (48 kHz int8).

use std::f32::consts::PI;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mxp_common::net::download_verified;
use mxp_common::paths::models_dir;
use mxp_common::proc::Cancel;
use ort::value::Tensor;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::audio_io::{AudioBuffer, resample_audio};
use crate::error::{AudioError, AudioResult};
use crate::ort_runtime;

/// Functional category of an AI audio model in MXP Denoiser.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ModelCategory {
    Denoise,
    Separate,
    Vad,
}

/// Static catalog descriptor for a built-in or downloadable ONNX model.
#[derive(Clone, Debug, Serialize)]
pub struct AiModelInfo {
    pub key: &'static str,
    pub name: &'static str,
    pub category: ModelCategory,
    pub description: &'static str,
    pub sample_rate: u32,
    pub file: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    pub url: &'static str,
    pub built_in: bool,
}

/// Catalog entry paired with current local installation status.
#[derive(Clone, Debug, Serialize)]
pub struct AiModelStatus {
    #[serde(flatten)]
    pub info: AiModelInfo,
    pub installed: bool,
}

/// Verified model catalog with pinned HTTPS URLs, exact byte counts, and SHA-256 digests.
pub const MODELS: &[AiModelInfo] = &[
    AiModelInfo {
        key: "deepfilternet3",
        name: "DeepFilterNet3",
        category: ModelCategory::Denoise,
        description: "Motor integrado de eliminación de ruido neuronal a 48 kHz en tiempo real.",
        sample_rate: 48_000,
        file: "",
        bytes: 0,
        sha256: "",
        url: "",
        built_in: true,
    },
    AiModelInfo {
        key: "silero-vad-v5",
        name: "Silero VAD v5.1.2",
        category: ModelCategory::Vad,
        description: "Detector neuronal preciso de actividad de voz (16 kHz) para Auto-Trim y cortes.",
        sample_rate: 16_000,
        file: "silero_vad.onnx",
        bytes: 2_327_524,
        sha256: "2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f",
        url: "https://raw.githubusercontent.com/snakers4/silero-vad/v5.1.2/src/silero_vad/data/silero_vad.onnx",
        built_in: false,
    },
    AiModelInfo {
        key: "gtcrn-dns3",
        name: "GTCRN DNS3",
        category: ModelCategory::Denoise,
        description: "Modelo ligero y rápido de supresión de ruido DNS3 (16 kHz, solo 536 KB).",
        sample_rate: 16_000,
        file: "gtcrn_simple.onnx",
        bytes: 535_638,
        sha256: "e77603ac0c23dac3227dd2d7135b3a585cbee2679048aecfa886657d3ae1b534",
        url: "https://huggingface.co/bitsydarel/gtcrn-onnx/resolve/main/gtcrn_simple.onnx",
        built_in: false,
    },
    AiModelInfo {
        key: "mossformer2-se-48k",
        name: "MossFormer2 SE 48K (int8)",
        category: ModelCategory::Denoise,
        description: "Mejora de voz neuronal de alta calidad a 48 kHz (ClearerVoice / Apache-2.0, CPU optimizado).",
        sample_rate: 48_000,
        file: "mossformer2_se_48k_int8.onnx",
        bytes: 64_199_222,
        sha256: "127b799c4db86eb756660a83a3bd3005e1544ba2e6bcb417e2005227a6799dce",
        url: "https://huggingface.co/moonbox-dev/MossFormer2_SE_48K-ONNX/resolve/main/int8/model.onnx",
        built_in: false,
    },
    AiModelInfo {
        key: "mdx-vocal",
        name: "UVR MDX-Net (Kim Vocal 2)",
        category: ModelCategory::Separate,
        description: "Separador neuronal de voz e instrumental en estéreo a 44.1 kHz.",
        sample_rate: 44_100,
        file: "Kim_Vocal_2.onnx",
        bytes: 66_759_214,
        sha256: "ce74ef3b6a6024ce44211a07be9cf8bc6d87728cc852a68ab34eb8e58cde9c8b",
        url: "https://huggingface.co/seanghay/uvr_models/resolve/main/Kim_Vocal_2.onnx",
        built_in: false,
    },
];

/// Returns the catalog along with each model's installation state on disk.
pub fn list_models() -> Vec<AiModelStatus> {
    MODELS
        .iter()
        .map(|info| AiModelStatus {
            info: info.clone(),
            installed: is_model_installed(info.key),
        })
        .collect()
}

/// Looks up a model entry by its catalog `key`.
pub fn find_model(key: &str) -> Option<&'static AiModelInfo> {
    MODELS.iter().find(|m| m.key == key)
}

/// Returns the expected on-disk file path for a downloadable model key.
/// Returns `None` for unknown keys or built-in models without a file.
pub fn model_file_path(key: &str) -> Option<PathBuf> {
    let info = find_model(key)?;
    if info.built_in || info.file.is_empty() {
        return None;
    }
    Some(models_dir().join(info.file))
}

/// Returns `true` if the model is built-in or its file exists on disk with non-zero size.
pub fn is_model_installed(key: &str) -> bool {
    let Some(info) = find_model(key) else {
        return false;
    };
    if info.built_in {
        return true;
    }
    let Some(path) = model_file_path(key) else {
        return false;
    };
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

/// Downloads a catalog model via HTTPS with resumable chunks and mandatory SHA-256 verification.
pub fn download_model(
    key: &str,
    cancel: &Cancel,
    progress: &mut dyn FnMut(u64, u64),
) -> AudioResult<PathBuf> {
    let info = find_model(key)
        .ok_or_else(|| AudioError::InvalidInput(format!("Modelo desconocido: {key}")))?;
    if info.built_in {
        return Err(AudioError::InvalidInput(format!(
            "El modelo {} ya está integrado.",
            info.name
        )));
    }
    let dest = model_file_path(key).ok_or_else(|| {
        AudioError::InvalidInput(format!("El modelo {} no tiene ruta de destino.", info.name))
    })?;

    if is_model_installed(key) {
        let len = fs::metadata(&dest).map(|m| m.len()).unwrap_or(info.bytes);
        progress(len, len);
        return Ok(dest);
    }

    info!("Downloading AI model {} to {}", info.key, dest.display());
    download_verified(info.url, &dest, info.sha256, cancel, progress).map_err(|e| {
        if e == mxp_common::proc::CANCELLED {
            AudioError::Cancelled
        } else {
            AudioError::Hardware(format!("Error descargando {}: {e}", info.name))
        }
    })?;

    Ok(dest)
}

/// Deletes a downloaded model file from `models_dir()`.
pub fn delete_model(key: &str) -> AudioResult<()> {
    let info = find_model(key)
        .ok_or_else(|| AudioError::InvalidInput(format!("Modelo desconocido: {key}")))?;
    if info.built_in {
        return Err(AudioError::InvalidInput(format!(
            "No se puede eliminar el modelo integrado {}.",
            info.name
        )));
    }
    let dest = model_file_path(key)
        .ok_or_else(|| AudioError::InvalidInput(format!("Modelo sin archivo local: {key}")))?;
    if dest.exists() {
        fs::remove_file(&dest)?;
    }
    let mut part = dest.as_os_str().to_os_string();
    part.push(".part");
    let part_path = PathBuf::from(part);
    if part_path.exists() {
        let _ = fs::remove_file(part_path);
    }
    Ok(())
}

// ============================================================================
// GTCRN DNS3 (16 kHz stateful streaming ONNX)
// ============================================================================

const GTCRN_SR: u32 = 16_000;
const GTCRN_FFT: usize = 512;
const GTCRN_HOP: usize = 256;
const GTCRN_BINS: usize = GTCRN_FFT / 2 + 1; // 257

const GTCRN_CONV_SHAPE: [usize; 5] = [2, 1, 16, 16, 33];
const GTCRN_TRA_SHAPE: [usize; 5] = [2, 3, 1, 1, 16];
const GTCRN_INTER_SHAPE: [usize; 4] = [2, 1, 33, 16];

/// Runs on-device GTCRN DNS3 speech denoising with dry/wet `intensity` blend (`0.0..=1.0`).
///
/// Resamples internally to 16 kHz, processes each channel frame-by-frame with stateful
/// `conv_cache`, `tra_cache`, and `inter_cache`, and resamples back to `input.sample_rate`.
pub fn run_gtcrn_denoise(
    input: &AudioBuffer,
    intensity: f32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<AudioBuffer> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if input.num_channels() == 0 || input.sample_rate == 0 {
        return Err(AudioError::InvalidInput(
            "Cannot denoise audio with zero channels or zero sample rate".to_string(),
        ));
    }
    let wet = intensity.clamp(0.0, 1.0);
    if input.num_frames() == 0 || wet <= 0.0001 {
        return Ok(input.clone());
    }

    let model_path = model_file_path("gtcrn-dns3")
        .ok_or_else(|| AudioError::Denoise("GTCRN model path unavailable".to_string()))?;
    if !model_path.is_file() {
        return Err(AudioError::Denoise(
            "El modelo GTCRN DNS3 no está descargado. Descárgalo desde Modelos IA.".to_string(),
        ));
    }

    progress(2.0, "Cargando GTCRN DNS3...");
    let (mut session, used_dml) = ort_runtime::build_session(&model_path, true)?;
    info!("GTCRN DNS3 initialized (DirectML={used_dml})");

    let work_16k = if input.sample_rate == GTCRN_SR {
        input.clone()
    } else {
        resample_audio(input, GTCRN_SR)?
    };

    let sqrt_hann = make_sqrt_hann_window(GTCRN_FFT);
    let mut planner = FftPlanner::<f32>::new();
    let fft_fwd = planner.plan_fft_forward(GTCRN_FFT);
    let fft_inv = planner.plan_fft_inverse(GTCRN_FFT);

    let num_channels = work_16k.num_channels();
    let mut enhanced_16k = Vec::with_capacity(num_channels);

    for (ch_idx, ch_data) in work_16k.channels.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let ch_base = ch_idx as f32 / num_channels as f32;
        let ch_span = 1.0 / num_channels as f32;
        let out_ch = gtcrn_process_channel(
            &mut session,
            ch_data,
            &sqrt_hann,
            &fft_fwd,
            &fft_inv,
            cancel,
            &mut |frac| {
                let pct = 5.0 + (ch_base + frac * ch_span) * 85.0;
                progress(pct, "Procesando con GTCRN DNS3...");
            },
        )?;
        enhanced_16k.push(out_ch);
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(92.0, "Reconstruyendo audio a frecuencia original...");
    let enhanced_buf_16k = AudioBuffer::from_channels(GTCRN_SR, enhanced_16k);
    let mut wet_buf = if input.sample_rate == GTCRN_SR {
        enhanced_buf_16k
    } else {
        resample_audio(&enhanced_buf_16k, input.sample_rate)?
    };

    align_buffer_length(&mut wet_buf, input.num_frames());
    blend_dry_wet(input, &mut wet_buf, wet);
    progress(100.0, "GTCRN DNS3 completado");
    Ok(wet_buf)
}

fn gtcrn_process_channel(
    session: &mut ort::session::Session,
    samples: &[f32],
    window: &[f32],
    fft_fwd: &Arc<dyn Fft<f32>>,
    fft_inv: &Arc<dyn Fft<f32>>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(f32),
) -> AudioResult<Vec<f32>> {
    if samples.is_empty() {
        return Ok(Vec::new());
    }

    // Center-pad with hop zeros on both sides to match standard STFT/iSTFT alignment.
    let pad = GTCRN_FFT / 2;
    let padded_len = samples.len() + 2 * pad;
    let num_frames = if padded_len <= GTCRN_FFT {
        1
    } else {
        (padded_len - GTCRN_FFT).div_ceil(GTCRN_HOP) + 1
    };
    let buf_len = (num_frames - 1) * GTCRN_HOP + GTCRN_FFT;

    let mut padded = vec![0.0_f32; buf_len];
    padded[pad..pad + samples.len()].copy_from_slice(samples);

    let mut out_acc = vec![0.0_f32; buf_len];
    let mut norm_acc = vec![0.0_f32; buf_len];

    let conv_len: usize = GTCRN_CONV_SHAPE.iter().product();
    let tra_len: usize = GTCRN_TRA_SHAPE.iter().product();
    let inter_len: usize = GTCRN_INTER_SHAPE.iter().product();

    let mut conv_cache = vec![0.0_f32; conv_len];
    let mut tra_cache = vec![0.0_f32; tra_len];
    let mut inter_cache = vec![0.0_f32; inter_len];

    let mut spectrum = vec![Complex::new(0.0_f32, 0.0_f32); GTCRN_FFT];
    let inv_scale = 1.0_f32 / GTCRN_FFT as f32;

    for frame_idx in 0..num_frames {
        if frame_idx % 64 == 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err(AudioError::Cancelled);
            }
            on_progress(frame_idx as f32 / num_frames as f32);
        }

        let start = frame_idx * GTCRN_HOP;
        for i in 0..GTCRN_FFT {
            spectrum[i] = Complex::new(padded[start + i] * window[i], 0.0);
        }
        fft_fwd.process(&mut spectrum);

        let mut mix_data = Vec::with_capacity(GTCRN_BINS * 2);
        for bin in spectrum.iter().take(GTCRN_BINS) {
            mix_data.push(bin.re);
            mix_data.push(bin.im);
        }

        let mix_t = Tensor::from_array(([1_usize, GTCRN_BINS, 1, 2], mix_data))
            .map_err(|e| AudioError::Denoise(format!("GTCRN mix tensor error: {e}")))?;
        let conv_t = Tensor::from_array((GTCRN_CONV_SHAPE, std::mem::take(&mut conv_cache)))
            .map_err(|e| AudioError::Denoise(format!("GTCRN conv_cache tensor error: {e}")))?;
        let tra_t = Tensor::from_array((GTCRN_TRA_SHAPE, std::mem::take(&mut tra_cache)))
            .map_err(|e| AudioError::Denoise(format!("GTCRN tra_cache tensor error: {e}")))?;
        let inter_t = Tensor::from_array((GTCRN_INTER_SHAPE, std::mem::take(&mut inter_cache)))
            .map_err(|e| AudioError::Denoise(format!("GTCRN inter_cache tensor error: {e}")))?;

        let outputs = session
            .run(ort::inputs![
                "mix" => mix_t,
                "conv_cache" => conv_t,
                "tra_cache" => tra_t,
                "inter_cache" => inter_t,
            ])
            .map_err(|e| AudioError::Denoise(format!("GTCRN inference error: {e}")))?;

        let (_, enh_data) = outputs
            .get("enh")
            .unwrap_or(&outputs[0])
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioError::Denoise(format!("GTCRN enh extract error: {e}")))?;

        if enh_data.len() < GTCRN_BINS * 2 {
            return Err(AudioError::Denoise(format!(
                "GTCRN enh output too short: {}",
                enh_data.len()
            )));
        }

        let (_, conv_out) = outputs
            .get("conv_cache_out")
            .unwrap_or(&outputs[1])
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioError::Denoise(format!("GTCRN conv_cache_out error: {e}")))?;
        let (_, tra_out) = outputs
            .get("tra_cache_out")
            .unwrap_or(&outputs[2])
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioError::Denoise(format!("GTCRN tra_cache_out error: {e}")))?;
        let (_, inter_out) = outputs
            .get("inter_cache_out")
            .unwrap_or(&outputs[3])
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioError::Denoise(format!("GTCRN inter_cache_out error: {e}")))?;

        conv_cache = copy_or_pad(conv_out, conv_len);
        tra_cache = copy_or_pad(tra_out, tra_len);
        inter_cache = copy_or_pad(inter_out, inter_len);

        // Reconstruct Hermitian-symmetric spectrum for real iFFT.
        spectrum[0] = Complex::new(finite_or_zero(enh_data[0]), 0.0);
        spectrum[GTCRN_BINS - 1] =
            Complex::new(finite_or_zero(enh_data[(GTCRN_BINS - 1) * 2]), 0.0);
        for k in 1..(GTCRN_BINS - 1) {
            let re = finite_or_zero(enh_data[k * 2]);
            let im = finite_or_zero(enh_data[k * 2 + 1]);
            spectrum[k] = Complex::new(re, im);
            spectrum[GTCRN_FFT - k] = Complex::new(re, -im);
        }

        fft_inv.process(&mut spectrum);

        for i in 0..GTCRN_FFT {
            let w = window[i];
            out_acc[start + i] += spectrum[i].re * inv_scale * w;
            norm_acc[start + i] += w * w;
        }
    }

    let mut out = Vec::with_capacity(samples.len());
    for i in 0..samples.len() {
        let idx = pad + i;
        let denom = norm_acc[idx];
        let val = if denom > 1e-6 {
            out_acc[idx] / denom
        } else {
            out_acc[idx]
        };
        out.push(finite_or_zero(val));
    }

    on_progress(1.0);
    Ok(out)
}

// ============================================================================
// MossFormer2 SE 48K (ClearerVoice int8 ONNX)
// ============================================================================

const MF2_SR: u32 = 48_000;
const MF2_WIN_LEN: usize = 1920; // 40 ms @ 48 kHz
const MF2_HOP_LEN: usize = 384; // 8 ms @ 48 kHz
const MF2_STFT_FFT: usize = 1920;
const MF2_STFT_BINS: usize = MF2_STFT_FFT / 2 + 1; // 961
const MF2_FBANK_FFT: usize = 2048; // next power of 2 >= 1920
const MF2_FBANK_BINS: usize = MF2_FBANK_FFT / 2 + 1; // 1025
const MF2_NUM_MELS: usize = 60;
const MF2_FEAT_DIM: usize = MF2_NUM_MELS * 3; // 180
const MF2_MAX_WAV: f32 = 32_768.0;
const MF2_CHUNK_SAMPLES: usize = MF2_SR as usize * 4; // 4 s windows
const MF2_OVERLAP_SAMPLES: usize = MF2_SR as usize; // 1 s overlap
const MF2_STRIDE_SAMPLES: usize = MF2_CHUNK_SAMPLES - MF2_OVERLAP_SAMPLES; // 3 s stride

/// Runs on-device MossFormer2 SE 48K (int8 ONNX) speech enhancement with dry/wet `intensity` blend.
///
/// Follows ClearerVoice's exact feature & STFT contract:
/// - Input scaled by `32768.0`
/// - Kaldi 60-mel log-fbank (`win_len=1920`, `hop=384`, `fft=2048`, `remove_dc_offset`,
///   `preemphasis=0.97`, symmetric Hamming, `low_freq=20`, `high_freq=24000`, `dither=0.0`)
/// - 1st and 2nd order deltas (`win_length=5`, replicate edge padding) -> `[1, T, 180]`
/// - Predicted mask `[1, T, 961]` applied to symmetric-Hamming STFT (`n_fft=1920`, `hop=384`, `center=false`)
/// - Inverse STFT normalized by squared window sum, divided by `32768.0`
/// - Long audio processed in 4 s windows with 1 s raised-cosine crossfade overlap.
pub fn run_mossformer2_denoise(
    input: &AudioBuffer,
    intensity: f32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<AudioBuffer> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    if input.num_channels() == 0 || input.sample_rate == 0 {
        return Err(AudioError::InvalidInput(
            "Cannot denoise audio with zero channels or zero sample rate".to_string(),
        ));
    }
    let wet = intensity.clamp(0.0, 1.0);
    if input.num_frames() == 0 || wet <= 0.0001 {
        return Ok(input.clone());
    }

    let model_path = model_file_path("mossformer2-se-48k")
        .ok_or_else(|| AudioError::Denoise("MossFormer2 model path unavailable".to_string()))?;
    if !model_path.is_file() {
        return Err(AudioError::Denoise(
            "El modelo MossFormer2 SE 48K no está descargado. Descárgalo desde Modelos IA."
                .to_string(),
        ));
    }

    progress(2.0, "Cargando MossFormer2 SE 48K...");
    let threads = ort_runtime::recommended_cpu_threads();
    // MossFormer2 int8 has dynamic-length quantized ops that crash DirectML (0xC0000005); run on CPU EP.
    let (mut session, used_dml) =
        ort_runtime::build_session_with_threads(&model_path, false, threads)?;
    info!("MossFormer2 SE 48K initialized (DirectML={used_dml}, threads={threads})");

    let work_48k = if input.sample_rate == MF2_SR {
        input.clone()
    } else {
        resample_audio(input, MF2_SR)?
    };

    let hamming = make_symmetric_hamming_window(MF2_WIN_LEN);
    let mel_bank = build_kaldi_mel_bank(MF2_SR as f32, MF2_FBANK_FFT, MF2_NUM_MELS, 20.0, 24_000.0);

    let mut planner = FftPlanner::<f32>::new();
    let fbank_fft = planner.plan_fft_forward(MF2_FBANK_FFT);
    let stft_fwd = planner.plan_fft_forward(MF2_STFT_FFT);
    let stft_inv = planner.plan_fft_inverse(MF2_STFT_FFT);

    let num_channels = work_48k.num_channels();
    let mut enhanced_48k = Vec::with_capacity(num_channels);

    for (ch_idx, ch_data) in work_48k.channels.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let ch_base = ch_idx as f32 / num_channels as f32;
        let ch_span = 1.0 / num_channels as f32;
        let out_ch = mf2_process_channel(
            &mut session,
            ch_data,
            &hamming,
            &mel_bank,
            &fbank_fft,
            &stft_fwd,
            &stft_inv,
            cancel,
            &mut |frac| {
                let pct = 5.0 + (ch_base + frac * ch_span) * 87.0;
                progress(pct, "Mejorando voz con MossFormer2 SE 48K...");
            },
        )?;
        enhanced_48k.push(out_ch);
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(94.0, "Finalizando mezcla MossFormer2...");
    let enhanced_buf_48k = AudioBuffer::from_channels(MF2_SR, enhanced_48k);
    let mut wet_buf = if input.sample_rate == MF2_SR {
        enhanced_buf_48k
    } else {
        resample_audio(&enhanced_buf_48k, input.sample_rate)?
    };

    align_buffer_length(&mut wet_buf, input.num_frames());
    blend_dry_wet(input, &mut wet_buf, wet);
    progress(100.0, "MossFormer2 SE 48K completado");
    Ok(wet_buf)
}

#[allow(clippy::too_many_arguments)]
fn mf2_process_channel(
    session: &mut ort::session::Session,
    samples: &[f32],
    hamming: &[f32],
    mel_bank: &[(usize, Vec<f32>)],
    fbank_fft: &Arc<dyn Fft<f32>>,
    stft_fwd: &Arc<dyn Fft<f32>>,
    stft_inv: &Arc<dyn Fft<f32>>,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(f32),
) -> AudioResult<Vec<f32>> {
    let total = samples.len();
    if total == 0 {
        return Ok(Vec::new());
    }

    // Short audio fits in a single window.
    if total <= MF2_CHUNK_SAMPLES {
        let out = mf2_process_segment(
            session, samples, hamming, mel_bank, fbank_fft, stft_fwd, stft_inv,
        )?;
        on_progress(1.0);
        return Ok(out);
    }

    // Long audio: 4-second windows with 1-second raised-cosine crossfade overlap.
    let mut output = vec![0.0_f32; total];
    let mut weight_sum = vec![0.0_f32; total];

    let mut starts = Vec::new();
    let mut pos = 0usize;
    loop {
        starts.push(pos);
        if pos + MF2_CHUNK_SAMPLES >= total {
            break;
        }
        pos += MF2_STRIDE_SAMPLES;
    }

    let num_chunks = starts.len();
    for (idx, &start) in starts.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        on_progress(idx as f32 / num_chunks as f32);

        let end = (start + MF2_CHUNK_SAMPLES).min(total);
        let seg = &samples[start..end];
        let seg_out = mf2_process_segment(
            session, seg, hamming, mel_bank, fbank_fft, stft_fwd, stft_inv,
        )?;
        let seg_len = seg_out.len();

        let fade_in = if idx == 0 {
            0
        } else {
            MF2_OVERLAP_SAMPLES.min(seg_len)
        };
        let fade_out = if idx + 1 == num_chunks {
            0
        } else {
            MF2_OVERLAP_SAMPLES.min(seg_len)
        };

        for i in 0..seg_len {
            let mut w = 1.0_f32;
            if i < fade_in && fade_in > 0 {
                let t = i as f32 / fade_in as f32;
                w *= 0.5 * (1.0 - (PI * t).cos());
            }
            if i >= seg_len - fade_out && fade_out > 0 {
                let rem = seg_len - 1 - i;
                let t = rem as f32 / fade_out as f32;
                w *= 0.5 * (1.0 - (PI * t).cos());
            }
            output[start + i] += seg_out[i] * w;
            weight_sum[start + i] += w;
        }
    }

    for (o, w) in output.iter_mut().zip(weight_sum.iter()) {
        if *w > 1e-6 {
            *o = finite_or_zero(*o / *w);
        } else {
            *o = 0.0;
        }
    }

    on_progress(1.0);
    Ok(output)
}

fn mf2_process_segment(
    session: &mut ort::session::Session,
    segment: &[f32],
    hamming: &[f32],
    mel_bank: &[(usize, Vec<f32>)],
    fbank_fft: &Arc<dyn Fft<f32>>,
    stft_fwd: &Arc<dyn Fft<f32>>,
    stft_inv: &Arc<dyn Fft<f32>>,
) -> AudioResult<Vec<f32>> {
    let orig_len = segment.len();
    if orig_len == 0 {
        return Ok(Vec::new());
    }

    // Pad tail so at least one full 1920-sample frame exists and hop-aligned tail isn't clipped.
    let min_len = orig_len.max(MF2_WIN_LEN);
    let extra_tail = if (min_len - MF2_WIN_LEN).is_multiple_of(MF2_HOP_LEN) {
        0
    } else {
        MF2_HOP_LEN - ((min_len - MF2_WIN_LEN) % MF2_HOP_LEN)
    };
    let padded_len = min_len + extra_tail;

    let mut scaled = vec![0.0_f32; padded_len];
    for (dst, &src) in scaled.iter_mut().zip(segment.iter()) {
        *dst = finite_or_zero(src) * MF2_MAX_WAV;
    }

    let num_frames = 1 + (padded_len - MF2_WIN_LEN) / MF2_HOP_LEN;

    // 1. Compute Kaldi 60-mel log-fbanks (dither=0, remove_dc_offset, preemphasis=0.97, power spectrum)
    let mut fbanks_60 = vec![0.0_f32; num_frames * MF2_NUM_MELS];
    let mut fbank_buf = vec![Complex::new(0.0_f32, 0.0_f32); MF2_FBANK_FFT];
    let mut frame_scratch = vec![0.0_f32; MF2_WIN_LEN];
    let mut power_spec = vec![0.0_f32; MF2_FBANK_BINS];

    for t in 0..num_frames {
        let start = t * MF2_HOP_LEN;
        frame_scratch.copy_from_slice(&scaled[start..start + MF2_WIN_LEN]);

        // remove_dc_offset = True
        let mean: f32 = frame_scratch.iter().sum::<f32>() / MF2_WIN_LEN as f32;
        for s in &mut frame_scratch {
            *s -= mean;
        }

        // preemphasis_coefficient = 0.97 (Kaldi convention)
        for i in (1..MF2_WIN_LEN).rev() {
            frame_scratch[i] -= 0.97 * frame_scratch[i - 1];
        }
        frame_scratch[0] -= 0.97 * frame_scratch[0];

        // Hamming window + zero-pad to 2048
        for i in 0..MF2_WIN_LEN {
            fbank_buf[i] = Complex::new(frame_scratch[i] * hamming[i], 0.0);
        }
        for slot in &mut fbank_buf[MF2_WIN_LEN..MF2_FBANK_FFT] {
            *slot = Complex::new(0.0, 0.0);
        }

        fbank_fft.process(&mut fbank_buf);

        for k in 0..MF2_FBANK_BINS {
            let c = fbank_buf[k];
            power_spec[k] = c.re * c.re + c.im * c.im;
        }

        let row_offset = t * MF2_NUM_MELS;
        for (m, (start_bin, weights)) in mel_bank.iter().enumerate() {
            let mut energy = 0.0_f32;
            for (j, &w) in weights.iter().enumerate() {
                energy += power_spec[start_bin + j] * w;
            }
            fbanks_60[row_offset + m] = energy.max(f32::EPSILON).ln();
        }
    }

    // 2. First and second order deltas (torchaudio win_length=5, replicate padding)
    let delta1 = compute_deltas_win5(&fbanks_60, num_frames, MF2_NUM_MELS);
    let delta2 = compute_deltas_win5(&delta1, num_frames, MF2_NUM_MELS);

    let mut feat_180 = Vec::with_capacity(num_frames * MF2_FEAT_DIM);
    for t in 0..num_frames {
        let base = t * MF2_NUM_MELS;
        feat_180.extend_from_slice(&fbanks_60[base..base + MF2_NUM_MELS]);
        feat_180.extend_from_slice(&delta1[base..base + MF2_NUM_MELS]);
        feat_180.extend_from_slice(&delta2[base..base + MF2_NUM_MELS]);
    }

    // 3. Run ONNX mask predictor: fbanks [1, T, 180] -> mask [1, T, 961]
    let fb_tensor = Tensor::from_array(([1_usize, num_frames, MF2_FEAT_DIM], feat_180))
        .map_err(|e| AudioError::Denoise(format!("MossFormer2 fbanks tensor error: {e}")))?;

    let outputs = session
        .run(ort::inputs!["fbanks" => fb_tensor])
        .map_err(|e| AudioError::Denoise(format!("MossFormer2 inference error: {e}")))?;

    let (_, mask_data) = outputs
        .get("mask")
        .unwrap_or(&outputs[0])
        .try_extract_tensor::<f32>()
        .map_err(|e| AudioError::Denoise(format!("MossFormer2 mask extract error: {e}")))?;

    let expected_mask_len = num_frames * MF2_STFT_BINS;
    if mask_data.len() < expected_mask_len {
        return Err(AudioError::Denoise(format!(
            "MossFormer2 mask output too short: got {}, expected {expected_mask_len}",
            mask_data.len()
        )));
    }

    // 4. Symmetric-Hamming STFT (n_fft=1920, hop=384, center=false), apply mask, iSTFT
    let mut stft_buf = vec![Complex::new(0.0_f32, 0.0_f32); MF2_STFT_FFT];
    let mut out_acc = vec![0.0_f32; padded_len];
    let mut norm_acc = vec![0.0_f32; padded_len];
    let inv_scale = 1.0_f32 / MF2_STFT_FFT as f32;

    for t in 0..num_frames {
        let start = t * MF2_HOP_LEN;
        for i in 0..MF2_WIN_LEN {
            stft_buf[i] = Complex::new(scaled[start + i] * hamming[i], 0.0);
        }
        stft_fwd.process(&mut stft_buf);

        let mask_row = &mask_data[t * MF2_STFT_BINS..(t + 1) * MF2_STFT_BINS];
        stft_buf[0] = Complex::new(stft_buf[0].re * finite_or_zero(mask_row[0]), 0.0);
        let nyq = MF2_STFT_BINS - 1;
        stft_buf[nyq] = Complex::new(stft_buf[nyq].re * finite_or_zero(mask_row[nyq]), 0.0);
        for k in 1..nyq {
            let m = finite_or_zero(mask_row[k]);
            let re = stft_buf[k].re * m;
            let im = stft_buf[k].im * m;
            stft_buf[k] = Complex::new(re, im);
            stft_buf[MF2_STFT_FFT - k] = Complex::new(re, -im);
        }

        stft_inv.process(&mut stft_buf);

        for i in 0..MF2_WIN_LEN {
            let w = hamming[i];
            out_acc[start + i] += stft_buf[i].re * inv_scale * w;
            norm_acc[start + i] += w * w;
        }
    }

    let inv_wav = 1.0_f32 / MF2_MAX_WAV;
    let mut out = Vec::with_capacity(orig_len);
    for i in 0..orig_len {
        let denom = norm_acc[i];
        let val = if denom > 1e-6 {
            out_acc[i] / denom
        } else {
            out_acc[i]
        };
        out.push(finite_or_zero(val * inv_wav));
    }

    Ok(out)
}

/// Computes Kaldi-compatible 60-bin triangular Mel filterbank weights (sparse by non-zero range).
fn build_kaldi_mel_bank(
    sample_rate: f32,
    fft_size: usize,
    num_mels: usize,
    low_freq: f32,
    high_freq: f32,
) -> Vec<(usize, Vec<f32>)> {
    let mel = |f: f32| -> f32 { 1127.0 * (1.0 + f / 700.0).ln() };
    let nyquist = 0.5 * sample_rate;
    let hi = if high_freq <= 0.0 {
        nyquist + high_freq
    } else {
        high_freq.min(nyquist)
    };
    let mel_low = mel(low_freq.max(0.0));
    let mel_high = mel(hi);
    let mel_delta = (mel_high - mel_low) / (num_mels + 1) as f32;
    let fft_bin_width = sample_rate / fft_size as f32;
    let num_fft_bins = fft_size / 2; // Kaldi leaves Nyquist bin weight at 0.

    let mut bank = Vec::with_capacity(num_mels);
    for b in 0..num_mels {
        let left_mel = mel_low + b as f32 * mel_delta;
        let center_mel = mel_low + (b + 1) as f32 * mel_delta;
        let right_mel = mel_low + (b + 2) as f32 * mel_delta;

        let mut start_bin = 0usize;
        let mut weights = Vec::new();
        let mut started = false;

        for k in 0..num_fft_bins {
            let f_mel = mel(k as f32 * fft_bin_width);
            let up = (f_mel - left_mel) / (center_mel - left_mel);
            let down = (right_mel - f_mel) / (right_mel - center_mel);
            let w = up.min(down);
            if w > 0.0 {
                if !started {
                    start_bin = k;
                    started = true;
                }
                weights.push(w);
            } else if started {
                break;
            }
        }
        bank.push((start_bin, weights));
    }
    bank
}

/// Computes `torchaudio.functional.compute_deltas(..., win_length=5)` with replicate edge padding.
fn compute_deltas_win5(data: &[f32], num_frames: usize, feat_dim: usize) -> Vec<f32> {
    let mut out = vec![0.0_f32; num_frames * feat_dim];
    if num_frames == 0 {
        return out;
    }
    // n = (5 - 1) / 2 = 2; denom = 2 * (1^2 + 2^2) = 10.0
    const INV_DENOM: f32 = 1.0 / 10.0;
    let max_t = num_frames - 1;

    for t in 0..num_frames {
        let tm2 = t.saturating_sub(2) * feat_dim;
        let tm1 = t.saturating_sub(1) * feat_dim;
        let tp1 = (t + 1).min(max_t) * feat_dim;
        let tp2 = (t + 2).min(max_t) * feat_dim;
        let dst = t * feat_dim;

        for d in 0..feat_dim {
            let num = (data[tp1 + d] - data[tm1 + d]) + 2.0 * (data[tp2 + d] - data[tm2 + d]);
            out[dst + d] = num * INV_DENOM;
        }
    }
    out
}

// ============================================================================
// Shared DSP helpers
// ============================================================================

fn make_sqrt_hann_window(size: usize) -> Vec<f32> {
    (0..size)
        .map(|i| {
            let h = 0.5 * (1.0 - (2.0 * PI * i as f32 / size as f32).cos());
            h.max(0.0).sqrt()
        })
        .collect()
}

fn make_symmetric_hamming_window(size: usize) -> Vec<f32> {
    if size <= 1 {
        return vec![1.0; size];
    }
    let denom = (size - 1) as f32;
    (0..size)
        .map(|i| 0.54 - 0.46 * (2.0 * PI * i as f32 / denom).cos())
        .collect()
}

#[inline]
fn finite_or_zero(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

fn copy_or_pad(src: &[f32], len: usize) -> Vec<f32> {
    if src.len() == len {
        src.to_vec()
    } else {
        let mut out = vec![0.0_f32; len];
        let n = len.min(src.len());
        out[..n].copy_from_slice(&src[..n]);
        out
    }
}

fn align_buffer_length(buf: &mut AudioBuffer, target_len: usize) {
    for ch in &mut buf.channels {
        ch.resize(target_len, 0.0);
    }
}

fn blend_dry_wet(dry: &AudioBuffer, wet: &mut AudioBuffer, intensity: f32) {
    let w = intensity.clamp(0.0, 1.0);
    let d = 1.0 - w;
    for (dry_ch, wet_ch) in dry.channels.iter().zip(wet.channels.iter_mut()) {
        for (&dry_s, wet_s) in dry_ch.iter().zip(wet_ch.iter_mut()) {
            let mixed = dry_s * d + *wet_s * w;
            *wet_s = finite_or_zero(mixed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_expected_verified_models() {
        let models = list_models();
        assert_eq!(models.len(), 5);
        assert!(is_model_installed("deepfilternet3"));

        for key in ["silero-vad-v5", "gtcrn-dns3", "mossformer2-se-48k", "mdx-vocal"] {
            let info = find_model(key).expect("model present");
            assert_eq!(info.sha256.len(), 64);
            assert!(info.url.starts_with("https://"));
            assert!(info.bytes > 0);
            assert!(!info.file.is_empty());
        }
    }

    #[test]
    fn mel_bank_has_60_valid_non_empty_filters() {
        let bank = build_kaldi_mel_bank(48_000.0, 2048, 60, 20.0, 24_000.0);
        assert_eq!(bank.len(), 60);
        for (start, weights) in &bank {
            assert!(!weights.is_empty());
            assert!(*start + weights.len() <= 1024);
            assert!(weights.iter().all(|&w| w > 0.0 && w.is_finite()));
        }
    }

    #[test]
    fn delta_win5_constant_sequence_is_zero() {
        let data = vec![3.5_f32; 10 * 4];
        let d = compute_deltas_win5(&data, 10, 4);
        assert!(d.iter().all(|&v| v.abs() < 1e-6));
    }

    #[test]
    fn delta_win5_linear_ramp_interior_matches_slope() {
        // x[t] = t => delta = ((t+1)-(t-1) + 2*((t+2)-(t-2))) / 10 = (2 + 8)/10 = 1.0
        let data: Vec<f32> = (0..8).map(|t| t as f32).collect();
        let d = compute_deltas_win5(&data, 8, 1);
        for (t, &val) in d.iter().enumerate().take(6).skip(2) {
            assert!((val - 1.0).abs() < 1e-5, "t={t} d={val}");
        }
    }
}

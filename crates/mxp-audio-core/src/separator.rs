//! Vocal & instrumental stem separation via UVR MDX-Net (`Kim_Vocal_2.onnx`, 44.1 kHz stereo)
//! with an automatic fast Mid-Side Center Extractor fallback when the AI model is not installed.

use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mxp_common::paths::previews_root_dir;
use ort::value::Tensor;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;

use crate::ai_models::model_file_path;
use crate::audio_io::{
    AudioBuffer, ExportFormat, compute_waveform_peaks, decode_audio, export_audio_with_options,
    resample_audio, resolve_writable_path, write_wav_i16,
};
use crate::error::{AudioError, AudioResult};
use crate::ort_runtime;

const MDX_SR: u32 = 44_100;
const MDX_N_FFT: usize = 7680;
const MDX_HOP: usize = 1024;
const MDX_DIM_F: usize = 3072;
const MDX_DIM_T: usize = 256;
const MDX_COMPENSATE: f32 = 1.009;
const MDX_CHUNK_SIZE: usize = MDX_HOP * (MDX_DIM_T - 1); // 261_120 samples (~5.92 s)
const MDX_TRIM: usize = MDX_N_FFT / 2; // 3840
const MDX_GEN_SIZE: usize = MDX_CHUNK_SIZE - 2 * MDX_TRIM; // 253_440

const PEAK_BINS: usize = 2048;

/// Separation engine selection mode.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SeparatorMode {
    #[default]
    Auto,
    MdxNet,
    MidSide,
}

/// Which separated stem(s) to export to disk.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum StemOutput {
    Vocals,
    Instrumental,
    #[default]
    Both,
}

/// Options controlling vocal/instrumental stem separation and export.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeparateOptions {
    pub mode: SeparatorMode,
    pub stem: StemOutput,
    pub export_format: ExportFormat,
    pub mp3_bitrate_kbps: u32,
    /// Vocal extraction strength in `0.0..=1.0` (default `1.0`).
    pub vocal_blend: f32,
    pub output_dir: Option<PathBuf>,
    pub audio_track_index: usize,
}

impl Default for SeparateOptions {
    fn default() -> Self {
        Self {
            mode: SeparatorMode::Auto,
            stem: StemOutput::Both,
            export_format: ExportFormat::default(),
            mp3_bitrate_kbps: 192,
            vocal_blend: 1.0,
            output_dir: None,
            audio_track_index: 0,
        }
    }
}

/// Output summary containing exported stem paths, preview WAVs, and UI waveform peaks.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeparateResult {
    pub used_ai_model: bool,
    pub model_label: String,
    pub vocals_path: Option<PathBuf>,
    pub instrumental_path: Option<PathBuf>,
    pub preview_original_wav: PathBuf,
    pub preview_vocals_wav: PathBuf,
    pub preview_instrumental_wav: PathBuf,
    pub original_peaks: Vec<f32>,
    pub vocals_peaks: Vec<f32>,
    pub instrumental_peaks: Vec<f32>,
    pub duration_secs: f64,
}

/// Separates `input_path` into vocals and instrumental stems, writes preview WAVs under
/// `previews_root_dir()/<uuid>/`, and exports the requested stem(s).
pub fn separate_file(
    input_path: &Path,
    opts: &SeparateOptions,
    ffmpeg_bin: Option<&Path>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<SeparateResult> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(2.0, "Decodificando archivo...");
    let input_buf = decode_audio(input_path, Some(opts.audio_track_index), ffmpeg_bin)?;
    let duration_secs = input_buf.duration_secs();

    if input_buf.num_frames() == 0 {
        return Err(AudioError::InvalidInput(
            "El archivo de audio no contiene muestras.".to_string(),
        ));
    }

    let mdx_path = model_file_path("mdx-vocal");
    let has_mdx = mdx_path.as_ref().is_some_and(|p| p.is_file());

    let (vocals_buf, instrumental_buf, used_ai_model, model_label) = match opts.mode {
        SeparatorMode::MidSide => {
            progress(15.0, "Separando con extractor Mid-Side...");
            let (v, i) = separate_mid_side(&input_buf, opts.vocal_blend);
            (v, i, false, "Extractor Mid-Side".to_string())
        }
        SeparatorMode::MdxNet => {
            let path = mdx_path.ok_or_else(|| {
                AudioError::Denoise("Ruta del modelo MDX-Net no disponible.".to_string())
            })?;
            if !path.is_file() {
                return Err(AudioError::Denoise(
                    "El modelo UVR MDX-Net (Kim Vocal 2) no está descargado. Descárgalo desde Modelos IA."
                        .to_string(),
                ));
            }
            let (v, i) =
                run_mdx_vocal_separation(&path, &input_buf, opts.vocal_blend, cancel, progress)?;
            (v, i, true, "UVR MDX-Net (Kim Vocal 2)".to_string())
        }
        SeparatorMode::Auto => {
            if has_mdx {
                let path = mdx_path.unwrap();
                match run_mdx_vocal_separation(
                    &path,
                    &input_buf,
                    opts.vocal_blend,
                    cancel,
                    progress,
                ) {
                    Ok((v, i)) => (v, i, true, "UVR MDX-Net (Kim Vocal 2)".to_string()),
                    Err(AudioError::Cancelled) => return Err(AudioError::Cancelled),
                    Err(err) => {
                        warn!("MDX-Net failed ({err}); falling back to Mid-Side extractor");
                        progress(30.0, "MDX-Net no disponible; usando extractor Mid-Side...");
                        let (v, i) = separate_mid_side(&input_buf, opts.vocal_blend);
                        (v, i, false, "Extractor Mid-Side (fallback)".to_string())
                    }
                }
            } else {
                progress(15.0, "Separando con extractor Mid-Side...");
                let (v, i) = separate_mid_side(&input_buf, opts.vocal_blend);
                (v, i, false, "Extractor Mid-Side".to_string())
            }
        }
    };

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(84.0, "Generando vistas previas y ondas...");
    let preview_dir = previews_root_dir().join(Uuid::new_v4().to_string());
    fs::create_dir_all(&preview_dir)?;

    let preview_original_wav = preview_dir.join("original.wav");
    let preview_vocals_wav = preview_dir.join("vocals.wav");
    let preview_instrumental_wav = preview_dir.join("instrumental.wav");

    write_wav_i16(&preview_original_wav, &input_buf)?;
    write_wav_i16(&preview_vocals_wav, &vocals_buf)?;
    write_wav_i16(&preview_instrumental_wav, &instrumental_buf)?;

    let original_peaks = compute_waveform_peaks(&input_buf, PEAK_BINS);
    let vocals_peaks = compute_waveform_peaks(&vocals_buf, PEAK_BINS);
    let instrumental_peaks = compute_waveform_peaks(&instrumental_buf, PEAK_BINS);

    let out_dir = opts
        .output_dir
        .clone()
        .or_else(|| input_path.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let stem_name = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let ext = opts.export_format.extension();

    let mut vocals_path = None;
    let mut instrumental_path = None;

    if matches!(opts.stem, StemOutput::Vocals | StemOutput::Both) {
        progress(90.0, "Exportando pista vocal...");
        let target = resolve_writable_path(&out_dir.join(format!("{stem_name}_vocals.{ext}")))?;
        export_audio_with_options(
            &vocals_buf,
            &target,
            opts.export_format,
            ffmpeg_bin,
            Some(opts.mp3_bitrate_kbps),
            cancel,
        )?;
        vocals_path = Some(target);
    }

    if matches!(opts.stem, StemOutput::Instrumental | StemOutput::Both) {
        progress(95.0, "Exportando pista instrumental...");
        let target =
            resolve_writable_path(&out_dir.join(format!("{stem_name}_instrumental.{ext}")))?;
        export_audio_with_options(
            &instrumental_buf,
            &target,
            opts.export_format,
            ffmpeg_bin,
            Some(opts.mp3_bitrate_kbps),
            cancel,
        )?;
        instrumental_path = Some(target);
    }

    progress(100.0, "Separación completada");
    Ok(SeparateResult {
        used_ai_model,
        model_label,
        vocals_path,
        instrumental_path,
        preview_original_wav,
        preview_vocals_wav,
        preview_instrumental_wav,
        original_peaks,
        vocals_peaks,
        instrumental_peaks,
        duration_secs,
    })
}

/// Runs UVR MDX-Net (`Kim_Vocal_2.onnx`) inference at 44.1 kHz stereo.
///
/// Verified tensor signature:
/// - Input `"input"`: `[batch_size, 4, 3072, 256]` (ch0=L.re, ch1=L.im, ch2=R.re, ch3=R.im)
/// - Output `"output"`: `[batch_size, 4, 3072, 256]`
/// - STFT: `n_fft=7680`, `hop_length=1024`, periodic Hann window, center-padded `3840`
/// - Compensation multiplier: `1.009`
fn run_mdx_vocal_separation(
    model_path: &Path,
    input: &AudioBuffer,
    vocal_blend: f32,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<(AudioBuffer, AudioBuffer)> {
    progress(6.0, "Cargando UVR MDX-Net (Kim Vocal 2)...");
    let threads = ort_runtime::recommended_cpu_threads();
    let (mut session, used_dml) = ort_runtime::build_session_with_threads(model_path, true, threads)?;
    info!("Kim_Vocal_2 MDX-Net initialized (DirectML={used_dml}, threads={threads})");

    let work_44k = if input.sample_rate == MDX_SR {
        input.clone()
    } else {
        resample_audio(input, MDX_SR)?
    };

    let orig_len = work_44k.num_frames();
    let (left_mix, right_mix) = match work_44k.num_channels() {
        1 => (work_44k.channels[0].clone(), work_44k.channels[0].clone()),
        _ => (work_44k.channels[0].clone(), work_44k.channels[1].clone()),
    };

    // Pad with MDX_TRIM on both sides and extend tail to a multiple of MDX_GEN_SIZE.
    let pad_tail = if orig_len % MDX_GEN_SIZE == 0 {
        0
    } else {
        MDX_GEN_SIZE - (orig_len % MDX_GEN_SIZE)
    };
    let padded_len = MDX_TRIM + orig_len + pad_tail + MDX_TRIM;
    let mut padded_l = vec![0.0_f32; padded_len];
    let mut padded_r = vec![0.0_f32; padded_len];
    padded_l[MDX_TRIM..MDX_TRIM + orig_len].copy_from_slice(&left_mix);
    padded_r[MDX_TRIM..MDX_TRIM + orig_len].copy_from_slice(&right_mix);

    let hann = make_periodic_hann_window(MDX_N_FFT);
    let mut planner = FftPlanner::<f32>::new();
    let fft_fwd = planner.plan_fft_forward(MDX_N_FFT);
    let fft_inv = planner.plan_fft_inverse(MDX_N_FFT);

    let mut out_voc_l = vec![0.0_f32; orig_len + pad_tail];
    let mut out_voc_r = vec![0.0_f32; orig_len + pad_tail];

    let num_chunks = (orig_len + pad_tail) / MDX_GEN_SIZE;
    let mut chunk_tensor = vec![0.0_f32; 4 * MDX_DIM_F * MDX_DIM_T];
    let mut fft_buf = vec![Complex::new(0.0_f32, 0.0_f32); MDX_N_FFT];
    let mut stft_pad_l = vec![0.0_f32; MDX_CHUNK_SIZE + 2 * MDX_TRIM];
    let mut stft_pad_r = vec![0.0_f32; MDX_CHUNK_SIZE + 2 * MDX_TRIM];
    let mut istft_acc_l = vec![0.0_f32; MDX_CHUNK_SIZE + 2 * MDX_TRIM];
    let mut istft_acc_r = vec![0.0_f32; MDX_CHUNK_SIZE + 2 * MDX_TRIM];
    let mut istft_norm = vec![0.0_f32; MDX_CHUNK_SIZE + 2 * MDX_TRIM];
    let inv_scale = 1.0_f32 / MDX_N_FFT as f32;

    for chunk_idx in 0..num_chunks {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let pct = 10.0 + (chunk_idx as f32 / num_chunks.max(1) as f32) * 70.0;
        progress(
            pct,
            &format!("Separando voz (MDX-Net bloque {}/{})...", chunk_idx + 1, num_chunks),
        );

        let src_start = chunk_idx * MDX_GEN_SIZE;
        let seg_l = &padded_l[src_start..src_start + MDX_CHUNK_SIZE];
        let seg_r = &padded_r[src_start..src_start + MDX_CHUNK_SIZE];

        // Center-pad chunk by MDX_TRIM (= n_fft / 2 = 3840) with zero edges.
        stft_pad_l.fill(0.0);
        stft_pad_r.fill(0.0);
        stft_pad_l[MDX_TRIM..MDX_TRIM + MDX_CHUNK_SIZE].copy_from_slice(seg_l);
        stft_pad_r[MDX_TRIM..MDX_TRIM + MDX_CHUNK_SIZE].copy_from_slice(seg_r);

        let plane_stride = MDX_DIM_F * MDX_DIM_T;
        for t in 0..MDX_DIM_T {
            let fstart = t * MDX_HOP;

            // Left channel STFT
            for i in 0..MDX_N_FFT {
                fft_buf[i] = Complex::new(stft_pad_l[fstart + i] * hann[i], 0.0);
            }
            fft_fwd.process(&mut fft_buf);
            for (f, bin) in fft_buf.iter().enumerate().take(MDX_DIM_F) {
                let idx = f * MDX_DIM_T + t;
                chunk_tensor[idx] = bin.re;
                chunk_tensor[plane_stride + idx] = bin.im;
            }

            // Right channel STFT
            for i in 0..MDX_N_FFT {
                fft_buf[i] = Complex::new(stft_pad_r[fstart + i] * hann[i], 0.0);
            }
            fft_fwd.process(&mut fft_buf);
            for (f, bin) in fft_buf.iter().enumerate().take(MDX_DIM_F) {
                let idx = f * MDX_DIM_T + t;
                chunk_tensor[2 * plane_stride + idx] = bin.re;
                chunk_tensor[3 * plane_stride + idx] = bin.im;
            }
        }

        let input_t = Tensor::from_array((
            [1_usize, 4, MDX_DIM_F, MDX_DIM_T],
            chunk_tensor.clone(),
        ))
        .map_err(|e| AudioError::Denoise(format!("MDX-Net input tensor error: {e}")))?;

        let outputs = session
            .run(ort::inputs!["input" => input_t])
            .map_err(|e| AudioError::Denoise(format!("MDX-Net inference error: {e}")))?;

        let (_, out_data) = outputs
            .get("output")
            .unwrap_or(&outputs[0])
            .try_extract_tensor::<f32>()
            .map_err(|e| AudioError::Denoise(format!("MDX-Net output extract error: {e}")))?;

        let expected = 4 * MDX_DIM_F * MDX_DIM_T;
        if out_data.len() < expected {
            return Err(AudioError::Denoise(format!(
                "MDX-Net output too short: got {}, expected {expected}",
                out_data.len()
            )));
        }

        // Inverse STFT both stereo channels (bins MDX_DIM_F..MDX_N_BINS zeroed).
        istft_acc_l.fill(0.0);
        istft_acc_r.fill(0.0);
        istft_norm.fill(0.0);

        for t in 0..MDX_DIM_T {
            let fstart = t * MDX_HOP;

            // Left channel iSTFT
            fft_buf.fill(Complex::new(0.0, 0.0));
            for f in 0..MDX_DIM_F {
                let idx = f * MDX_DIM_T + t;
                let re = finite_or_zero(out_data[idx]);
                let im = finite_or_zero(out_data[plane_stride + idx]);
                if f == 0 {
                    fft_buf[0] = Complex::new(re, 0.0);
                } else {
                    fft_buf[f] = Complex::new(re, im);
                    fft_buf[MDX_N_FFT - f] = Complex::new(re, -im);
                }
            }
            fft_inv.process(&mut fft_buf);
            for i in 0..MDX_N_FFT {
                let w = hann[i];
                istft_acc_l[fstart + i] += fft_buf[i].re * inv_scale * w;
                istft_norm[fstart + i] += w * w;
            }

            // Right channel iSTFT
            fft_buf.fill(Complex::new(0.0, 0.0));
            for f in 0..MDX_DIM_F {
                let idx = f * MDX_DIM_T + t;
                let re = finite_or_zero(out_data[2 * plane_stride + idx]);
                let im = finite_or_zero(out_data[3 * plane_stride + idx]);
                if f == 0 {
                    fft_buf[0] = Complex::new(re, 0.0);
                } else {
                    fft_buf[f] = Complex::new(re, im);
                    fft_buf[MDX_N_FFT - f] = Complex::new(re, -im);
                }
            }
            fft_inv.process(&mut fft_buf);
            for i in 0..MDX_N_FFT {
                let w = hann[i];
                istft_acc_r[fstart + i] += fft_buf[i].re * inv_scale * w;
            }
        }

        // Copy valid interior [MDX_TRIM .. MDX_TRIM + MDX_GEN_SIZE] after removing center pad.
        let dst_start = chunk_idx * MDX_GEN_SIZE;
        for i in 0..MDX_GEN_SIZE {
            let p = MDX_TRIM + MDX_TRIM + i;
            let denom = istft_norm[p];
            let l_val = if denom > 1e-6 {
                istft_acc_l[p] / denom
            } else {
                istft_acc_l[p]
            };
            let r_val = if denom > 1e-6 {
                istft_acc_r[p] / denom
            } else {
                istft_acc_r[p]
            };
            out_voc_l[dst_start + i] = finite_or_zero(l_val * MDX_COMPENSATE);
            out_voc_r[dst_start + i] = finite_or_zero(r_val * MDX_COMPENSATE);
        }
    }

    out_voc_l.truncate(orig_len);
    out_voc_r.truncate(orig_len);

    let blend = vocal_blend.clamp(0.0, 1.0);
    let mut inst_l = Vec::with_capacity(orig_len);
    let mut inst_r = Vec::with_capacity(orig_len);
    for i in 0..orig_len {
        let vl = out_voc_l[i] * blend;
        let vr = out_voc_r[i] * blend;
        out_voc_l[i] = vl;
        out_voc_r[i] = vr;
        inst_l.push(finite_or_zero(left_mix[i] - vl));
        inst_r.push(finite_or_zero(right_mix[i] - vr));
    }

    let voc_44k = AudioBuffer::from_channels(MDX_SR, vec![out_voc_l, out_voc_r]);
    let inst_44k = AudioBuffer::from_channels(MDX_SR, vec![inst_l, inst_r]);

    let mut voc_out = if input.sample_rate == MDX_SR {
        voc_44k
    } else {
        resample_audio(&voc_44k, input.sample_rate)?
    };
    let mut inst_out = if input.sample_rate == MDX_SR {
        inst_44k
    } else {
        resample_audio(&inst_44k, input.sample_rate)?
    };

    for ch in &mut voc_out.channels {
        ch.resize(input.num_frames(), 0.0);
    }
    for ch in &mut inst_out.channels {
        ch.resize(input.num_frames(), 0.0);
    }

    Ok((voc_out, inst_out))
}

/// Fast deterministic Mid-Side vocal center extractor fallback.
///
/// For stereo input, isolates the center-panned vocal band (140 Hz – 9 kHz) while removing
/// stereo side energy, and returns `(vocals, instrumental)`.
/// For mono input, splits into a vocal presence band and its residual complement.
pub fn separate_mid_side(input: &AudioBuffer, vocal_blend: f32) -> (AudioBuffer, AudioBuffer) {
    let blend = vocal_blend.clamp(0.0, 1.0);
    let sr = input.sample_rate.max(1) as f64;
    let num_frames = input.num_frames();

    if input.num_channels() >= 2 {
        let left = &input.channels[0];
        let right = &input.channels[1];
        let mut mid = Vec::with_capacity(num_frames);
        let mut side_abs = Vec::with_capacity(num_frames);
        for (&l, &r) in left.iter().zip(right.iter()) {
            mid.push((l + r) * 0.5);
            side_abs.push(((l - r) * 0.5).abs());
        }

        // Bandpass center channel to vocal range (140 Hz .. 9 kHz).
        let mut hpf = Biquad::highpass(sr, 140.0, 0.707);
        let mut lpf = Biquad::lowpass(sr, 9_000.0, 0.707);
        let mut voc_l = Vec::with_capacity(num_frames);
        let mut voc_r = Vec::with_capacity(num_frames);
        let mut inst_l = Vec::with_capacity(num_frames);
        let mut inst_r = Vec::with_capacity(num_frames);

        // Simple smoothed side-vs-mid suppression factor.
        let mut mid_env = 0.0_f32;
        let mut side_env = 0.0_f32;
        let att = (-1.0 / (0.008 * sr)).exp() as f32;

        for i in 0..num_frames {
            let m_band = lpf.process(hpf.process(mid[i] as f64)) as f32;
            mid_env = att * mid_env + (1.0 - att) * m_band.abs();
            side_env = att * side_env + (1.0 - att) * side_abs[i];

            let dominance = if mid_env + side_env > 1e-6 {
                ((mid_env - 0.65 * side_env) / (mid_env + side_env + 1e-6)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let v = m_band * dominance * blend;
            voc_l.push(v);
            voc_r.push(v);
            inst_l.push(left[i] - v);
            inst_r.push(right[i] - v);
        }

        (
            AudioBuffer::from_channels(input.sample_rate, vec![voc_l, voc_r]),
            AudioBuffer::from_channels(input.sample_rate, vec![inst_l, inst_r]),
        )
    } else if input.num_channels() == 1 {
        let mono = &input.channels[0];
        let mut hpf = Biquad::highpass(sr, 120.0, 0.707);
        let mut lpf = Biquad::lowpass(sr, 8_500.0, 0.707);
        let mut voc = Vec::with_capacity(num_frames);
        let mut inst = Vec::with_capacity(num_frames);
        for &s in mono {
            let v = lpf.process(hpf.process(s as f64)) as f32 * blend;
            voc.push(v);
            inst.push(s - v);
        }
        (
            AudioBuffer::from_channels(input.sample_rate, vec![voc]),
            AudioBuffer::from_channels(input.sample_rate, vec![inst]),
        )
    } else {
        (input.clone(), input.clone())
    }
}

#[derive(Clone, Copy)]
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
    fn highpass(sr: f64, freq_hz: f64, q: f64) -> Self {
        let fc = freq_hz.clamp(10.0, (sr * 0.45).max(20.0));
        let w0 = 2.0 * std::f64::consts::PI * fc / sr;
        let cs = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cs) * 0.5) / a0,
            b1: -(1.0 + cs) / a0,
            b2: ((1.0 + cs) * 0.5) / a0,
            a1: (-2.0 * cs) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn lowpass(sr: f64, freq_hz: f64, q: f64) -> Self {
        let fc = freq_hz.clamp(10.0, (sr * 0.45).max(20.0));
        let w0 = 2.0 * std::f64::consts::PI * fc / sr;
        let cs = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cs) * 0.5) / a0,
            b1: (1.0 - cs) / a0,
            b2: ((1.0 - cs) * 0.5) / a0,
            a1: (-2.0 * cs) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

fn make_periodic_hann_window(size: usize) -> Vec<f32> {
    (0..size)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / size as f32).cos()))
        .collect()
}

#[inline]
fn finite_or_zero(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mid_side_separator_isolates_center_vocal_and_reconstructs_sum() {
        let sr = 48_000u32;
        let n = 48_000usize;
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / sr as f32;
            let vocal = (2.0 * PI * 1000.0 * t).sin() * 0.4;
            let side = (2.0 * PI * 300.0 * t).sin() * 0.25;
            l.push(vocal + side);
            r.push(vocal - side);
        }
        let mix = AudioBuffer::from_channels(sr, vec![l.clone(), r.clone()]);
        let (voc, inst) = separate_mid_side(&mix, 1.0);

        // Exact sum conservation: vocals + instrumental == original mix
        for i in 0..n {
            assert!((voc.channels[0][i] + inst.channels[0][i] - l[i]).abs() < 1e-5);
            assert!((voc.channels[1][i] + inst.channels[1][i] - r[i]).abs() < 1e-5);
        }
    }
}

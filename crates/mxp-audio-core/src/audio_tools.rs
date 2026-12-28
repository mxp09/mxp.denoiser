//! Everyday audio utilities: Analyze, Convert & Extract, Trim/Fade/Speed, and Merge/Concatenate.

use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mxp_common::proc::{self, CANCELLED, Cancel, TempDir};
use serde::{Deserialize, Serialize};

use crate::audio_io::{
    AudioBuffer, ExportFormat, TARGET_SAMPLE_RATE, decode_audio, export_audio_with_options,
    probe_media, resample_audio, resolve_writable_path, write_wav_f32,
};
use crate::error::{AudioError, AudioResult};
use crate::loudness::{LoudnessPreset, LoudnessStats, measure_loudness, normalize_loudness};
use crate::validator::{MetricCheck, ValidationStandard, validate_before_after};

/// Diagnostic report returned by [`analyze_audio_file`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioAnalysisReport {
    pub duration_secs: f64,
    pub sample_rate: u32,
    pub channels: usize,
    pub codec: String,
    pub file_size_bytes: u64,
    pub stats: LoudnessStats,
    pub clipping_samples: usize,
    pub dc_offset: f32,
    pub standard: ValidationStandard,
    pub overall_pass: bool,
    pub checks: Vec<MetricCheck>,
}

/// Analyzes an audio or video file for loudness, true peak, noise floor, clipping, DC offset,
/// and delivery compliance against `standard`.
pub fn analyze_audio_file(
    path: &Path,
    track_idx: usize,
    standard: ValidationStandard,
    ffmpeg_bin: Option<&Path>,
    ffprobe_bin: Option<&Path>,
) -> AudioResult<AudioAnalysisReport> {
    if !path.exists() {
        return Err(AudioError::InvalidInput(format!(
            "El archivo no existe: {}",
            path.display()
        )));
    }

    let file_size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let probe = probe_media(path, ffprobe_bin).ok();
    let track_info = probe
        .as_ref()
        .and_then(|p| p.audio_tracks.get(track_idx).or_else(|| p.audio_tracks.first()));

    let codec = track_info
        .map(|t| t.codec.clone())
        .or_else(|| probe.as_ref().map(|p| p.container.clone()))
        .unwrap_or_else(|| "desconocido".to_string());
    let native_sr = track_info.map(|t| t.sample_rate).unwrap_or(TARGET_SAMPLE_RATE);

    let buf = decode_audio(path, Some(track_idx), ffmpeg_bin)?;
    let duration_secs = buf.duration_secs();
    let channels = buf.num_channels();
    let stats = measure_loudness(&buf)?;
    let (clipping_samples, dc_offset) = measure_clipping_and_dc(&buf);

    let validation = validate_before_after(&stats, &stats, standard);

    Ok(AudioAnalysisReport {
        duration_secs,
        sample_rate: native_sr,
        channels,
        codec,
        file_size_bytes,
        stats,
        clipping_samples,
        dc_offset,
        standard,
        overall_pass: validation.overall_pass,
        checks: validation.checks,
    })
}

/// Options for [`convert_audio_file`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConvertOptions {
    pub format: ExportFormat,
    pub mp3_bitrate_kbps: u32,
    pub sample_rate: Option<u32>,
    pub mono: bool,
    pub remove_dc: bool,
    pub dehum_enabled: bool,
    pub dehum_hz: f32,
    pub loudness: LoudnessPreset,
    pub audio_track_index: usize,
    pub output_dir: Option<PathBuf>,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::default(),
            mp3_bitrate_kbps: 192,
            sample_rate: None,
            mono: false,
            remove_dc: false,
            dehum_enabled: false,
            dehum_hz: 60.0,
            loudness: LoudnessPreset::Off,
            audio_track_index: 0,
            output_dir: None,
        }
    }
}

/// Extracts and converts audio from an audio or video file with optional mono downmix,
/// DC removal, harmonic mains de-hum, loudness normalization, and sample-rate conversion.
pub fn convert_audio_file(
    input: &Path,
    opts: &ConvertOptions,
    ffmpeg_bin: Option<&Path>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<PathBuf> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(5.0, "Decodificando audio...");
    let mut buf = decode_audio(input, Some(opts.audio_track_index), ffmpeg_bin)?;

    if opts.mono && buf.num_channels() > 1 {
        progress(25.0, "Convirtiendo a mono...");
        let mono = buf.to_mono();
        buf = AudioBuffer::from_channels(buf.sample_rate, vec![mono]);
    }

    if opts.remove_dc {
        progress(35.0, "Eliminando offset DC...");
        remove_dc_offset(&mut buf);
    }

    if opts.dehum_enabled {
        progress(45.0, "Eliminando zumbido eléctrico (De-Hum)...");
        let base_hz = if opts.dehum_hz.is_finite() && opts.dehum_hz > 20.0 {
            opts.dehum_hz
        } else {
            60.0
        };
        apply_harmonic_dehum(&mut buf, base_hz);
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    if let Some(target_lufs) = opts.loudness.target_lufs() {
        progress(60.0, "Normalizando sonoridad (LUFS)...");
        buf = normalize_loudness(&buf, target_lufs, -1.5)?;
    }

    if let Some(target_sr) = opts.sample_rate
        && target_sr > 0
        && target_sr != buf.sample_rate
    {
        progress(75.0, "Remuestreando audio...");
        buf = resample_audio(&buf, target_sr)?;
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(88.0, "Exportando archivo convertido...");
    let out_dir = resolve_output_dir(input, opts.output_dir.as_deref());
    let stem = file_stem_or(input, "audio");
    let target = resolve_writable_path(&out_dir.join(format!(
        "{stem}_converted.{}",
        opts.format.extension()
    )))?;
    export_audio_with_options(
        &buf,
        &target,
        opts.format,
        ffmpeg_bin,
        Some(opts.mp3_bitrate_kbps),
        cancel,
    )?;

    progress(100.0, "Conversión completada");
    Ok(target)
}

/// Options for [`trim_and_fade_audio`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrimFadeOptions {
    pub start_secs: Option<f64>,
    pub end_secs: Option<f64>,
    pub fade_in_secs: f32,
    pub fade_out_secs: f32,
    /// Playback speed multiplier clamped to `0.5..=2.0`.
    pub speed: f32,
    pub preserve_pitch: bool,
    pub format: ExportFormat,
    pub mp3_bitrate_kbps: u32,
    pub audio_track_index: usize,
    pub output_dir: Option<PathBuf>,
}

impl Default for TrimFadeOptions {
    fn default() -> Self {
        Self {
            start_secs: None,
            end_secs: None,
            fade_in_secs: 0.0,
            fade_out_secs: 0.0,
            speed: 1.0,
            preserve_pitch: true,
            format: ExportFormat::default(),
            mp3_bitrate_kbps: 192,
            audio_track_index: 0,
            output_dir: None,
        }
    }
}

/// Trims an audio file to `[start_secs, end_secs]`, applies raised-cosine fade-in/fade-out,
/// optionally changes speed (pitch-preserved via FFmpeg `atempo` chain or varispeed resample),
/// and exports the result.
pub fn trim_and_fade_audio(
    input: &Path,
    opts: &TrimFadeOptions,
    ffmpeg_bin: Option<&Path>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<PathBuf> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(5.0, "Decodificando audio...");
    let mut buf = decode_audio(input, Some(opts.audio_track_index), ffmpeg_bin)?;
    let total_frames = buf.num_frames();
    let sr = buf.sample_rate as f64;

    if total_frames == 0 || sr <= 0.0 {
        return Err(AudioError::InvalidInput(
            "El archivo de audio no contiene muestras.".to_string(),
        ));
    }

    let start_frame = opts
        .start_secs
        .map(|s| (s.max(0.0) * sr).round() as usize)
        .unwrap_or(0)
        .min(total_frames);
    let end_frame = opts
        .end_secs
        .map(|s| (s.max(0.0) * sr).round() as usize)
        .unwrap_or(total_frames)
        .min(total_frames);

    if end_frame <= start_frame {
        return Err(AudioError::InvalidInput(
            "El tiempo final del recorte debe ser mayor que el inicial.".to_string(),
        ));
    }

    progress(25.0, "Recortando segmento...");
    let channels = buf
        .channels
        .into_iter()
        .map(|ch| ch[start_frame..end_frame].to_vec())
        .collect();
    buf = AudioBuffer::from_channels(buf.sample_rate, channels);

    let speed = opts.speed.clamp(0.5, 2.0);
    if (speed - 1.0).abs() > 0.005 {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        if opts.preserve_pitch {
            let ffmpeg = ffmpeg_bin.ok_or_else(|| {
                AudioError::Ffmpeg(
                    "Se requiere FFmpeg para cambiar la velocidad conservando el tono.".to_string(),
                )
            })?;
            progress(50.0, "Ajustando velocidad (conservando tono)...");
            buf = apply_atempo_ffmpeg(&buf, speed, ffmpeg, cancel)?;
        } else {
            progress(50.0, "Ajustando velocidad (varispeed)...");
            buf = apply_varispeed(&buf, speed);
        }
    }

    if opts.fade_in_secs > 0.0 || opts.fade_out_secs > 0.0 {
        progress(72.0, "Aplicando fundidos...");
        apply_raised_cosine_fades(&mut buf, opts.fade_in_secs, opts.fade_out_secs);
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }

    progress(88.0, "Exportando audio recortado...");
    let out_dir = resolve_output_dir(input, opts.output_dir.as_deref());
    let stem = file_stem_or(input, "audio");
    let target = resolve_writable_path(&out_dir.join(format!(
        "{stem}_trimmed.{}",
        opts.format.extension()
    )))?;
    export_audio_with_options(
        &buf,
        &target,
        opts.format,
        ffmpeg_bin,
        Some(opts.mp3_bitrate_kbps),
        cancel,
    )?;

    progress(100.0, "Recorte y fundidos completados");
    Ok(target)
}

/// Options for [`merge_audio_files`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeOptions {
    pub inputs: Vec<PathBuf>,
    /// Crossfade duration in milliseconds (`0..=3000`).
    pub crossfade_ms: u32,
    pub match_loudness: bool,
    pub target_lufs: f64,
    pub format: ExportFormat,
    pub mp3_bitrate_kbps: u32,
    pub output_dir: Option<PathBuf>,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            crossfade_ms: 0,
            match_loudness: false,
            target_lufs: -16.0,
            format: ExportFormat::default(),
            mp3_bitrate_kbps: 192,
            output_dir: None,
        }
    }
}

/// Concatenates multiple audio files at 48 kHz with optional per-clip loudness matching
/// and smooth raised-cosine crossfades.
pub fn merge_audio_files(
    opts: &MergeOptions,
    ffmpeg_bin: Option<&Path>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32, &str),
) -> AudioResult<PathBuf> {
    if opts.inputs.is_empty() {
        return Err(AudioError::InvalidInput(
            "Debes seleccionar al menos un archivo para unir.".to_string(),
        ));
    }

    let count = opts.inputs.len();
    let mut clips = Vec::with_capacity(count);
    let mut max_channels = 1usize;

    for (idx, path) in opts.inputs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let pct = 5.0 + (idx as f32 / count as f32) * 60.0;
        progress(pct, &format!("Cargando pista {}/{count}...", idx + 1));

        let mut clip = decode_audio(path, Some(0), ffmpeg_bin)?;
        if clip.sample_rate != TARGET_SAMPLE_RATE {
            clip = resample_audio(&clip, TARGET_SAMPLE_RATE)?;
        }
        if opts.match_loudness && clip.num_frames() > 0 {
            clip = normalize_loudness(&clip, opts.target_lufs, -1.5)?;
        }
        max_channels = max_channels.max(clip.num_channels().min(2));
        clips.push(clip);
    }

    progress(70.0, "Uniendo pistas con fundido cruzado...");
    let target_ch = max_channels.max(1);
    let crossfade_frames =
        ((opts.crossfade_ms.min(3000) as f64 / 1000.0) * TARGET_SAMPLE_RATE as f64).round() as usize;

    let mut merged = match_channel_count(clips.remove(0), target_ch);
    for next in clips {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let next_aligned = match_channel_count(next, target_ch);
        append_with_crossfade(&mut merged, &next_aligned, crossfade_frames);
    }

    progress(88.0, "Exportando audio unido...");
    let first = &opts.inputs[0];
    let out_dir = resolve_output_dir(first, opts.output_dir.as_deref());
    let stem = file_stem_or(first, "merged");
    let target = resolve_writable_path(&out_dir.join(format!(
        "{stem}_merged.{}",
        opts.format.extension()
    )))?;
    export_audio_with_options(
        &merged,
        &target,
        opts.format,
        ffmpeg_bin,
        Some(opts.mp3_bitrate_kbps),
        cancel,
    )?;

    progress(100.0, "Unión completada");
    Ok(target)
}

// ============================================================================
// Internal DSP & Utility Helpers
// ============================================================================

fn measure_clipping_and_dc(buf: &AudioBuffer) -> (usize, f32) {
    let mut clipping = 0usize;
    let mut max_dc = 0.0_f32;

    for ch in &buf.channels {
        if ch.is_empty() {
            continue;
        }
        let mut sum = 0.0_f64;
        for &s in ch {
            if s.abs() >= 0.9999 {
                clipping += 1;
            }
            sum += s as f64;
        }
        let mean = (sum / ch.len() as f64) as f32;
        if mean.abs() > max_dc.abs() {
            max_dc = mean;
        }
    }

    (clipping, max_dc)
}

fn remove_dc_offset(buf: &mut AudioBuffer) {
    for ch in &mut buf.channels {
        if ch.is_empty() {
            continue;
        }
        let mean = ch.iter().map(|&s| s as f64).sum::<f64>() / ch.len() as f64;
        for s in ch.iter_mut() {
            *s = (*s as f64 - mean) as f32;
        }
    }
}

fn apply_harmonic_dehum(buf: &mut AudioBuffer, base_hz: f32) {
    let sr = buf.sample_rate as f64;
    let nyquist = sr * 0.45;
    let harmonics: Vec<f64> = (1..=5)
        .map(|h| base_hz as f64 * h as f64)
        .filter(|&f| f < nyquist)
        .collect();

    for ch in &mut buf.channels {
        for &freq in &harmonics {
            let mut notch = notch_biquad(sr, freq, 30.0);
            for s in ch.iter_mut() {
                *s = notch.process(*s as f64) as f32;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct NotchBiquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl NotchBiquad {
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

fn notch_biquad(sr: f64, freq_hz: f64, q: f64) -> NotchBiquad {
    let w0 = 2.0 * std::f64::consts::PI * freq_hz / sr;
    let cs = w0.cos();
    let alpha = w0.sin() / (2.0 * q.max(0.5));
    let a0 = 1.0 + alpha;
    NotchBiquad {
        b0: 1.0 / a0,
        b1: (-2.0 * cs) / a0,
        b2: 1.0 / a0,
        a1: (-2.0 * cs) / a0,
        a2: (1.0 - alpha) / a0,
        z1: 0.0,
        z2: 0.0,
    }
}

fn apply_raised_cosine_fades(buf: &mut AudioBuffer, fade_in_secs: f32, fade_out_secs: f32) {
    let n = buf.num_frames();
    if n == 0 {
        return;
    }
    let sr = buf.sample_rate as f32;
    let fin = ((fade_in_secs.max(0.0) * sr).round() as usize).min(n);
    let fout = ((fade_out_secs.max(0.0) * sr).round() as usize).min(n);

    for ch in &mut buf.channels {
        for (i, sample) in ch.iter_mut().take(fin).enumerate() {
            let t = i as f32 / fin.max(1) as f32;
            let gain = 0.5 * (1.0 - (PI * t).cos());
            *sample *= gain;
        }
        for j in 0..fout {
            let t = j as f32 / fout.max(1) as f32;
            let gain = 0.5 * (1.0 - (PI * t).cos());
            ch[n - 1 - j] *= gain;
        }
    }
}

/// Builds a valid FFmpeg `atempo` filter chain (each stage in `0.5..=2.0`).
fn build_atempo_chain(speed: f32) -> String {
    let mut rem = speed.clamp(0.25, 4.0);
    let mut stages = Vec::new();
    while rem > 2.0 {
        stages.push("atempo=2.0".to_string());
        rem /= 2.0;
    }
    while rem < 0.5 {
        stages.push("atempo=0.5".to_string());
        rem /= 0.5;
    }
    stages.push(format!("atempo={rem:.6}"));
    stages.join(",")
}

fn apply_atempo_ffmpeg(
    buf: &AudioBuffer,
    speed: f32,
    ffmpeg_bin: &Path,
    cancel: &AtomicBool,
) -> AudioResult<AudioBuffer> {
    let temp_dir = TempDir::new("atempo")
        .map_err(|e| AudioError::Ffmpeg(format!("No se pudo crear carpeta temporal: {e}")))?;
    let in_wav = temp_dir.0.join("in.wav");
    let out_wav = temp_dir.0.join("out.wav");
    write_wav_f32(&in_wav, buf)?;

    let filter = build_atempo_chain(speed);
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.arg("-y")
        .arg("-i")
        .arg(&in_wav)
        .args(["-filter:a", &filter, "-c:a", "pcm_f32le"])
        .arg(&out_wav);

    let proc_cancel = Cancel::default();
    if cancel.load(Ordering::Relaxed) {
        return Err(AudioError::Cancelled);
    }
    let done = AtomicBool::new(false);
    let run_res = std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    proc_cancel.cancel();
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let res = proc::run(&mut cmd, &proc_cancel, &mut |_| false);
        done.store(true, Ordering::Relaxed);
        res
    });

    let exit = match run_res {
        Ok(e) => e,
        Err(e) if e == CANCELLED => return Err(AudioError::Cancelled),
        Err(e) => return Err(AudioError::Ffmpeg(format!("Error ejecutando FFmpeg atempo: {e}"))),
    };

    if !exit.ok {
        let tail = exit.tail.join("\n");
        return Err(AudioError::Ffmpeg(format!(
            "FFmpeg atempo falló: {}",
            tail.trim()
        )));
    }

    decode_audio(&out_wav, Some(0), Some(ffmpeg_bin))
}

fn apply_varispeed(buf: &AudioBuffer, speed: f32) -> AudioBuffer {
    let in_len = buf.num_frames();
    if in_len <= 1 {
        return buf.clone();
    }
    let out_len = ((in_len as f64) / speed as f64).round().max(1.0) as usize;
    let mut out_channels = Vec::with_capacity(buf.num_channels());

    for ch in &buf.channels {
        let mut out_ch = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let src_pos = (i as f64 * speed as f64).min((in_len - 1) as f64);
            let idx = src_pos.floor() as usize;
            let frac = (src_pos - idx as f64) as f32;
            let a = ch[idx];
            let b = ch[(idx + 1).min(in_len - 1)];
            out_ch.push(a + (b - a) * frac);
        }
        out_channels.push(out_ch);
    }

    AudioBuffer::from_channels(buf.sample_rate, out_channels)
}

fn match_channel_count(buf: AudioBuffer, target_channels: usize) -> AudioBuffer {
    if buf.num_channels() == target_channels {
        return buf;
    }
    if target_channels == 2 && buf.num_channels() == 1 {
        let ch = buf.channels[0].clone();
        return AudioBuffer::from_channels(buf.sample_rate, vec![ch.clone(), ch]);
    }
    if target_channels == 1 && buf.num_channels() > 1 {
        return AudioBuffer::from_channels(buf.sample_rate, vec![buf.to_mono()]);
    }
    let mut channels = buf.channels;
    channels.truncate(target_channels);
    while channels.len() < target_channels {
        let clone = channels
            .first()
            .cloned()
            .unwrap_or_else(|| vec![0.0_f32; 0]);
        channels.push(clone);
    }
    AudioBuffer::from_channels(buf.sample_rate, channels)
}

fn append_with_crossfade(dst: &mut AudioBuffer, src: &AudioBuffer, crossfade_frames: usize) {
    let dst_len = dst.num_frames();
    let src_len = src.num_frames();
    if src_len == 0 {
        return;
    }
    if dst_len == 0 {
        *dst = src.clone();
        return;
    }

    let xfade = crossfade_frames.min(dst_len).min(src_len);
    for (d_ch, s_ch) in dst.channels.iter_mut().zip(src.channels.iter()) {
        if xfade > 0 {
            let start = dst_len - xfade;
            for i in 0..xfade {
                let t = i as f32 / xfade as f32;
                let fade_in = 0.5 * (1.0 - (PI * t).cos());
                let fade_out = 1.0 - fade_in;
                d_ch[start + i] = d_ch[start + i] * fade_out + s_ch[i] * fade_in;
            }
        }
        d_ch.extend_from_slice(&s_ch[xfade..]);
    }
}

fn resolve_output_dir(input: &Path, output_dir: Option<&Path>) -> PathBuf {
    output_dir
        .map(|p| p.to_path_buf())
        .or_else(|| input.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn file_stem_or<'a>(path: &'a Path, fallback: &'a str) -> &'a str {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raised_cosine_fades_ramp_endpoints_to_zero() {
        let mut buf = AudioBuffer::from_channels(1000, vec![vec![1.0_f32; 1000]]);
        apply_raised_cosine_fades(&mut buf, 0.1, 0.1);
        assert!(buf.channels[0][0].abs() < 1e-5);
        assert!(buf.channels[0][999].abs() < 1e-5);
        assert!((buf.channels[0][500] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn crossfade_merge_length_and_continuity() {
        let mut a = AudioBuffer::from_channels(1000, vec![vec![1.0_f32; 500]]);
        let b = AudioBuffer::from_channels(1000, vec![vec![0.0_f32; 500]]);
        append_with_crossfade(&mut a, &b, 100);
        assert_eq!(a.num_frames(), 900);
        assert!((a.channels[0][0] - 1.0).abs() < 1e-5);
        assert!((a.channels[0][450] - 0.5).abs() < 0.05);
        assert!(a.channels[0][899].abs() < 1e-5);
    }

    #[test]
    fn atempo_chain_keeps_stages_in_valid_bounds() {
        assert_eq!(build_atempo_chain(1.5), "atempo=1.500000");
        assert!(build_atempo_chain(3.0).starts_with("atempo=2.0,atempo="));
        assert!(build_atempo_chain(0.25).starts_with("atempo=0.5,atempo="));
    }

    #[test]
    fn clipping_and_dc_detection_works() {
        let buf = AudioBuffer::from_channels(48_000, vec![vec![0.5, 0.5, 1.0, -1.0]]);
        let (clips, dc) = measure_clipping_and_dc(&buf);
        assert_eq!(clips, 2);
        assert!((dc - 0.25).abs() < 1e-6);
    }
}

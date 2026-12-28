use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use mxp_common::binaries::resolve_tool;
use mxp_common::paths::previews_root_dir;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;

use crate::ai_models;
use crate::audio_io::{
    AudioBuffer, DEFAULT_MP3_BITRATE_KBPS, ExportFormat, TARGET_SAMPLE_RATE,
    compute_waveform_peaks, decode_audio_cancellable, decode_audio_segment,
    export_audio_with_options, is_video_path, remux_audio_to_video, resample_audio,
    resolve_writable_path, write_wav_f32,
};
use crate::denoise::{DeepFilterDenoiser, DenoiseConfig, DenoiseModel};
use crate::dsp::{
    StudioVoiceConfig, apply_room_tone_only, apply_smooth_true_peak_limiter, apply_studio_voice,
};
use crate::error::{AudioError, AudioResult};
use crate::loudness::{
    LoudnessPreset, measure_loudness, measure_loudness_fast_gain_adjusted, normalize_loudness,
};
use crate::vad::{
    SpeechSegment, VadAnalysisResult, VadConfig, analyze_speech_vad, apply_debreath,
    auto_trim_silences, compute_trim_keep_regions, export_audacity_labels, export_edl,
    export_fcpxml,
};
use crate::validator::{BeforeAfterReport, ValidationStandard, validate_before_after_with_nr};

fn default_mp3_bitrate() -> u32 {
    DEFAULT_MP3_BITRATE_KBPS
}

/// Full configuration for processing an audio or video file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessingOptions {
    pub denoise: DenoiseConfig,
    pub studio_voice: StudioVoiceConfig,
    pub loudness: LoudnessPreset,
    pub vad: VadConfig,
    pub export_format: ExportFormat,
    #[serde(default = "default_mp3_bitrate")]
    pub mp3_bitrate_kbps: u32,
    pub audio_track_index: usize,
    pub validation_standard: ValidationStandard,
    pub output_dir: Option<PathBuf>,
}

impl Default for ProcessingOptions {
    fn default() -> Self {
        Self {
            denoise: DenoiseConfig::default(),
            studio_voice: StudioVoiceConfig::default(),
            loudness: LoudnessPreset::Podcast,
            vad: VadConfig::default(),
            export_format: ExportFormat::default(),
            mp3_bitrate_kbps: DEFAULT_MP3_BITRATE_KBPS,
            audio_track_index: 0,
            validation_standard: ValidationStandard::Podcast,
            output_dir: None,
        }
    }
}

/// Result returned by [`ProcessingPipeline::process_file`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessOutput {
    pub output_path: PathBuf,
    pub preview_id: String,
    pub preview_original_wav: PathBuf,
    pub preview_processed_wav: PathBuf,
    pub original_peaks: Vec<f32>,
    pub processed_peaks: Vec<f32>,
    pub vad_result: VadAnalysisResult,
    pub report: BeforeAfterReport,
    pub duration_secs: f64,
}

/// Result returned by [`ProcessingPipeline::quick_preview_10s`].
#[derive(Clone, Debug)]
pub struct QuickPreviewOutput {
    pub original: AudioBuffer,
    pub processed: AudioBuffer,
    pub original_peaks: Vec<f32>,
    pub processed_peaks: Vec<f32>,
    pub vad_result: VadAnalysisResult,
    pub report: BeforeAfterReport,
    pub start_secs: f64,
    pub duration_secs: f64,
}

/// Sweeps stale preview directories in `%TEMP%\MXPDenoiser_previews`, optionally keeping `keep_id`.
pub fn sweep_stale_previews(keep_id: Option<&str>) {
    let root = previews_root_dir();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(keep) = keep_id
            && name.to_string_lossy() == keep
        {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[derive(Clone, Debug)]
struct ToolPaths {
    ffmpeg_bin: Option<PathBuf>,
    ffprobe_bin: Option<PathBuf>,
}

/// Master processing pipeline orchestrating decode, AI denoising (`DeepFilterNet3` / `GTCRN` /
/// `MossFormer2`), Studio Voice DSP, VAD (De-Breath & Auto-Trim), EBU R128 loudness normalization,
/// Room-Tone blending, single-pass true-peak limiting, validation, and export/remux.
///
/// Cheaply `Clone`-able: tool paths live behind an `Arc<RwLock<_>>` so batch, preview,
/// watch folder, and `refresh_tools()` never block behind a single global `Mutex`.
#[derive(Clone)]
pub struct ProcessingPipeline {
    denoiser: Arc<DeepFilterDenoiser>,
    tools: Arc<RwLock<ToolPaths>>,
}

impl ProcessingPipeline {
    pub fn new() -> AudioResult<Self> {
        let denoiser = Arc::new(DeepFilterDenoiser::new()?);
        let tools = Arc::new(RwLock::new(ToolPaths {
            ffmpeg_bin: resolve_tool("ffmpeg"),
            ffprobe_bin: resolve_tool("ffprobe"),
        }));
        Ok(Self { denoiser, tools })
    }

    pub fn refresh_tools(&self) {
        let ffmpeg_bin = resolve_tool("ffmpeg");
        let ffprobe_bin = resolve_tool("ffprobe");
        if let Ok(mut guard) = self.tools.write() {
            guard.ffmpeg_bin = ffmpeg_bin;
            guard.ffprobe_bin = ffprobe_bin;
        }
    }

    pub fn ffmpeg_path(&self) -> Option<PathBuf> {
        self.tools.read().ok().and_then(|g| g.ffmpeg_bin.clone())
    }

    pub fn ffprobe_path(&self) -> Option<PathBuf> {
        self.tools.read().ok().and_then(|g| g.ffprobe_bin.clone())
    }

    /// Processes a file end-to-end, returning the final output path, preview WAVs,
    /// waveform envelopes, VAD segments, and Before/After validation report.
    pub fn process_file<F>(
        &self,
        input_path: &Path,
        options: &ProcessingOptions,
        cancel: &AtomicBool,
        mut progress: F,
    ) -> AudioResult<(ProcessOutput, AudioBuffer, AudioBuffer)>
    where
        F: FnMut(f32, &str),
    {
        if !input_path.is_file() {
            return Err(AudioError::InvalidInput(format!(
                "El archivo no existe: {}",
                input_path.display()
            )));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        let is_video = is_video_path(input_path);
        let ffmpeg_bin = self.ffmpeg_path();
        let ffprobe_bin = self.ffprobe_path();

        // Check FFmpeg availability upfront before spending time denoising!
        if (is_video || options.export_format.requires_ffmpeg()) && ffmpeg_bin.is_none() {
            return Err(AudioError::Ffmpeg(
                "FFmpeg no está disponible. Instálalo o configúralo para procesar videos o exportar este formato."
                    .to_string(),
            ));
        }

        progress(0.03, "Decodificando audio de origen...");
        let raw_buf = decode_audio_cancellable(
            input_path,
            Some(options.audio_track_index),
            ffmpeg_bin.as_deref(),
            cancel,
        )?;
        let source_buf = if raw_buf.sample_rate != TARGET_SAMPLE_RATE {
            resample_audio(&raw_buf, TARGET_SAMPLE_RATE)?
        } else {
            raw_buf
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        let (processed_buf, vad_result, report) = self.process_buffer_chain_inner(
            &source_buf,
            options,
            is_video,
            cancel,
            |frac, msg| {
                progress(0.08 + frac.clamp(0.0, 1.0) * 0.80, msg);
            },
        )?;

        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        let out_dir = options
            .output_dir
            .as_deref()
            .or_else(|| input_path.parent())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(out_dir)?;

        let stem = input_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("audio");

        let desired_output = if is_video {
            let ext = input_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("mp4");
            out_dir.join(format!("{stem}_MXPAudio.{ext}"))
        } else {
            out_dir.join(format!(
                "{stem}_MXPAudio.{}",
                options.export_format.extension()
            ))
        };
        let final_output_path = resolve_writable_path(&desired_output)?;

        let preview_id = Uuid::new_v4().simple().to_string();
        let preview_dir = previews_root_dir().join(&preview_id);
        std::fs::create_dir_all(&preview_dir)?;
        let preview_original_wav = preview_dir.join("original.wav");
        let preview_processed_wav = preview_dir.join("processed.wav");

        progress(0.90, "Guardando vistas previas A/B...");
        write_wav_f32(&preview_original_wav, &source_buf)?;
        write_wav_f32(&preview_processed_wav, &processed_buf)?;

        if is_video {
            progress(0.94, "Remuxando audio limpio en el contenedor de video...");
            let ffmpeg = ffmpeg_bin.as_deref().ok_or_else(|| {
                AudioError::Ffmpeg("FFmpeg no está disponible para remuxar el video.".to_string())
            })?;
            remux_audio_to_video(
                input_path,
                &preview_processed_wav,
                &final_output_path,
                options.audio_track_index,
                ffmpeg,
                ffprobe_bin.as_deref(),
                cancel,
            )?;
        } else {
            progress(0.94, "Exportando archivo de audio final...");
            export_audio_with_options(
                &processed_buf,
                &final_output_path,
                options.export_format,
                ffmpeg_bin.as_deref(),
                Some(options.mp3_bitrate_kbps),
                cancel,
            )?;
        }

        let original_peaks = compute_waveform_peaks(&source_buf, 1200);
        let processed_peaks = compute_waveform_peaks(&processed_buf, 1200);
        let duration_secs = processed_buf.duration_secs();

        info!(
            "Processed '{}' -> '{}' ({:.2}s, noise reduction {:.1} dB)",
            input_path.display(),
            final_output_path.display(),
            duration_secs,
            report.noise_reduction_db
        );

        progress(1.0, "Proceso completado.");
        Ok((
            ProcessOutput {
                output_path: final_output_path,
                preview_id,
                preview_original_wav,
                preview_processed_wav,
                original_peaks,
                processed_peaks,
                vad_result,
                report,
                duration_secs,
            },
            source_buf,
            processed_buf,
        ))
    }

    /// Runs a fast seeked 10-second preview starting at `start_secs` without writing an output file.
    pub fn quick_preview_10s<F>(
        &self,
        input_path: &Path,
        start_secs: f64,
        options: &ProcessingOptions,
        cancel: &AtomicBool,
        mut progress: F,
    ) -> AudioResult<QuickPreviewOutput>
    where
        F: FnMut(f32, &str),
    {
        if !input_path.is_file() {
            return Err(AudioError::InvalidInput(format!(
                "El archivo no existe: {}",
                input_path.display()
            )));
        }

        let ffmpeg_bin = self.ffmpeg_path();
        let is_video = is_video_path(input_path);
        progress(0.05, "Cargando fragmento rápido de 10 s...");

        let actual_start_secs = start_secs.max(0.0);
        let slice_raw = decode_audio_segment(
            input_path,
            actual_start_secs,
            10.0,
            Some(options.audio_track_index),
            ffmpeg_bin.as_deref(),
            cancel,
        )?;
        let slice_buf = if slice_raw.sample_rate != TARGET_SAMPLE_RATE {
            resample_audio(&slice_raw, TARGET_SAMPLE_RATE)?
        } else {
            slice_raw
        };

        let (processed, vad_result, report) = self.process_buffer_chain_inner(
            &slice_buf,
            options,
            is_video,
            cancel,
            |frac, msg| progress(0.10 + frac.clamp(0.0, 1.0) * 0.90, msg),
        )?;

        let original_peaks = compute_waveform_peaks(&slice_buf, 600);
        let processed_peaks = compute_waveform_peaks(&processed, 600);
        let duration_secs = processed.duration_secs();

        Ok(QuickPreviewOutput {
            original: slice_buf,
            processed,
            original_peaks,
            processed_peaks,
            vad_result,
            report,
            start_secs: actual_start_secs,
            duration_secs,
        })
    }

    /// Runs the in-memory processing chain (audio-only mode).
    pub fn process_buffer_chain<F>(
        &self,
        source_buf: &AudioBuffer,
        options: &ProcessingOptions,
        cancel: &AtomicBool,
        progress: F,
    ) -> AudioResult<(AudioBuffer, VadAnalysisResult, BeforeAfterReport)>
    where
        F: FnMut(f32, &str),
    {
        let resampled_owned = if source_buf.sample_rate != TARGET_SAMPLE_RATE {
            Some(resample_audio(source_buf, TARGET_SAMPLE_RATE)?)
        } else {
            None
        };
        let working = resampled_owned.as_ref().unwrap_or(source_buf);
        self.process_buffer_chain_inner(working, options, false, cancel, progress)
    }

    fn process_buffer_chain_inner<F>(
        &self,
        source_buf: &AudioBuffer,
        options: &ProcessingOptions,
        is_video: bool,
        cancel: &AtomicBool,
        mut progress: F,
    ) -> AudioResult<(AudioBuffer, VadAnalysisResult, BeforeAfterReport)>
    where
        F: FnMut(f32, &str),
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        let before_stats = measure_loudness(source_buf)?;
        let total_duration_secs = source_buf.duration_secs();

        // Route denoising to the selected AI model.
        let denoised = match options.denoise.model {
            DenoiseModel::DeepFilterNet3 => {
                progress(0.05, "Reduciendo ruido con DeepFilterNet3...");
                self.denoiser.process_buffer(
                    source_buf,
                    &options.denoise,
                    cancel,
                    |frac, msg| progress(0.05 + frac * 0.55, msg),
                )?
            }
            DenoiseModel::GtcrnDns3 => {
                progress(0.05, "Reduciendo ruido con GTCRN...");
                ai_models::run_gtcrn_denoise(
                    source_buf,
                    options.denoise.intensity,
                    cancel,
                    &mut |pct, msg| progress(0.05 + (pct / 100.0).clamp(0.0, 1.0) * 0.55, msg),
                )?
            }
            DenoiseModel::MossFormer2Se48k => {
                progress(0.05, "Reduciendo ruido con MossFormer2...");
                ai_models::run_mossformer2_denoise(
                    source_buf,
                    options.denoise.intensity,
                    cancel,
                    &mut |pct, msg| progress(0.05 + (pct / 100.0).clamp(0.0, 1.0) * 0.55, msg),
                )?
            }
        };

        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        // Measure true denoise noise reduction BEFORE auto-trim or loudness norm.
        let denoised_stats = measure_loudness(&denoised)?;
        let measured_denoise_nr_db =
            if before_stats.noise_floor_dbfs.is_finite() && denoised_stats.noise_floor_dbfs.is_finite() {
                before_stats.noise_floor_dbfs - denoised_stats.noise_floor_dbfs
            } else {
                0.0
            };

        progress(0.62, "Aplicando cadena Studio Voice DSP...");
        // Defer Stage 7 Room-Tone and Stage 6 Limiter until after loudness normalization
        // so there is zero double limiting and room tone sits at its true target floor.
        let mut dsp_cfg = options.studio_voice.clone();
        let requested_room_tone = dsp_cfg.room_tone_blend;
        let requested_limiter = dsp_cfg.limiter_enabled;
        dsp_cfg.room_tone_blend = 0.0;
        dsp_cfg.limiter_enabled = false;
        let dsp_out = apply_studio_voice(&denoised, Some(source_buf), &dsp_cfg)?;

        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        progress(0.75, "Analizando actividad vocal (VAD)...");
        let (segments, used_silero_onnx) = analyze_speech_vad(&dsp_out, &options.vad, cancel)?;

        let mut breath_regions_attenuated = 0usize;
        let debreathed = if options.vad.debreath_enabled {
            progress(0.80, "Atenuando respiraciones...");
            let (out, count) =
                apply_debreath(&dsp_out, &segments, options.vad.debreath_attenuation_db)?;
            breath_regions_attenuated = count;
            out
        } else {
            dsp_out
        };

        let pre_trim_stats = measure_loudness(&debreathed)?;
        let mut auto_trim_skipped_for_video = false;
        let did_auto_trim;
        let trimmed = if options.vad.auto_trim_enabled {
            if is_video {
                warn!("Auto-trim de silencios omitido en video para preservar la sincronía A/V.");
                auto_trim_skipped_for_video = true;
                did_auto_trim = false;
                debreathed
            } else {
                progress(0.84, "Recortando silencios muertos...");
                did_auto_trim = true;
                auto_trim_silences(&debreathed, &segments, &options.vad)?
            }
        } else {
            did_auto_trim = false;
            debreathed
        };

        let kept_duration_secs = trimmed.duration_secs();
        let trimmed_secs = (total_duration_secs - kept_duration_secs).max(0.0);

        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }

        let norm_ceiling = f64::from(options.studio_voice.limiter_ceiling_dbtp).min(-1.0);
        let mut normalized = if let Some(target_lufs) = options.loudness.target_lufs() {
            progress(0.90, "Normalizando volumen EBU R128...");
            normalize_loudness(&trimmed, target_lufs, norm_ceiling)?
        } else {
            trimmed
        };

        // Run Stage 7 Room-Tone AFTER loudness normalization so its dBFS target stays accurate.
        let rt_applied = requested_room_tone.clamp(0.0, 0.25) > 0.0;
        if rt_applied {
            apply_room_tone_only(&mut normalized, Some(source_buf), requested_room_tone);
        }

        // Single final true-peak limiter pass: run when loudness normalization didn't already run it,
        // or when room-tone was blended on top of normalized audio.
        let loudness_ran_limiter = options.loudness.target_lufs().is_some();
        if (requested_limiter && !loudness_ran_limiter) || (rt_applied && loudness_ran_limiter) {
            let sr = normalized.sample_rate as f64;
            let final_ceiling = if loudness_ran_limiter {
                norm_ceiling as f32
            } else {
                options.studio_voice.limiter_ceiling_dbtp
            };
            apply_smooth_true_peak_limiter(&mut normalized.channels, sr, final_ceiling);
        }

        let mut after_stats = measure_loudness(&normalized)?;
        // When auto-trim removed silences, estimate true noise floor from the pre-trim floor
        // shifted by the net loudness gain for accurate ACX compliance checking.
        if did_auto_trim && pre_trim_stats.integrated_lufs > -69.5 && after_stats.integrated_lufs > -69.5 {
            let net_gain_db = after_stats.integrated_lufs - pre_trim_stats.integrated_lufs;
            let adjusted_pre_trim =
                measure_loudness_fast_gain_adjusted(&pre_trim_stats, net_gain_db);
            after_stats.noise_floor_dbfs = adjusted_pre_trim.noise_floor_dbfs;
        }

        let report = validate_before_after_with_nr(
            &before_stats,
            &after_stats,
            options.validation_standard,
            Some(measured_denoise_nr_db),
        );

        let vad_result = VadAnalysisResult {
            segments,
            used_silero_onnx,
            total_duration_secs,
            kept_duration_secs,
            trimmed_secs,
            breath_regions_attenuated,
            auto_trim_skipped_for_video,
        };

        progress(1.0, "Cadena de audio completada.");
        Ok((normalized, vad_result, report))
    }

    /// Exports VAD speech segments using padded/merged keep regions to EDL, FCPXML v1.9, or Audacity Labels.
    pub fn export_timeline(
        segments: &[SpeechSegment],
        source_path: &Path,
        dest_path: &Path,
        format: TimelineFormat,
        fps: f64,
        total_duration_secs: f64,
        vad_config: Option<&VadConfig>,
    ) -> AudioResult<()> {
        let keep_segments = match vad_config {
            Some(cfg) => compute_trim_keep_regions(segments, total_duration_secs, cfg),
            None => segments.to_vec(),
        };
        let is_video = is_video_path(source_path);

        let content = match format {
            TimelineFormat::Edl => {
                let title = source_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("MXP_Audio");
                export_edl(&keep_segments, title, fps)
            }
            TimelineFormat::Fcpxml => export_fcpxml(
                &keep_segments,
                &source_path.to_string_lossy(),
                fps,
                total_duration_secs,
                is_video,
            ),
            TimelineFormat::Audacity => export_audacity_labels(&keep_segments),
        };
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(dest_path, content)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum TimelineFormat {
    Edl,
    Fcpxml,
    Audacity,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn pipeline_is_clone_and_processes_synthetic_noisy_wav() {
        let dir = std::env::temp_dir().join(format!("mxp_pipe_test_{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let input_wav = dir.join("noisy_voice.wav");

        let sr = TARGET_SAMPLE_RATE as usize;
        let total = sr * 2;
        let mut samples = Vec::with_capacity(total);
        let mut state: u32 = 0x1234_5678;
        for i in 0..total {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((state >> 16) as f32 / 32768.0 - 1.0) * 0.03;
            let t = i as f32 / sr as f32;
            let voice = if (0.5..=1.5).contains(&t) {
                0.25 * (2.0 * PI * 180.0 * t).sin() + 0.12 * (2.0 * PI * 420.0 * t).sin()
            } else {
                0.0
            };
            samples.push(voice + noise);
        }
        let buf = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![samples]);
        write_wav_f32(&input_wav, &buf).unwrap();

        let pipeline = ProcessingPipeline::new().unwrap();
        let _cloned = pipeline.clone();
        let mut opts = ProcessingOptions {
            output_dir: Some(dir.join("out")),
            ..Default::default()
        };
        opts.vad.debreath_enabled = true;

        let cancel = AtomicBool::new(false);
        let (out, orig, proc_buf) = pipeline
            .process_file(&input_wav, &opts, &cancel, |_, _| {})
            .unwrap();

        assert!(out.output_path.is_file());
        assert_eq!(orig.num_frames(), total);
        assert_eq!(proc_buf.num_frames(), total);
        assert!(out.report.noise_reduction_db > 3.0);
        assert!(out.report.overall_pass, "checks: {:?}", out.report.checks);

        let preview = pipeline
            .quick_preview_10s(&input_wav, 0.0, &opts, &cancel, |_, _| {})
            .unwrap();
        assert_eq!(preview.original.num_frames(), total);

        let audacity_path = dir.join("labels.txt");
        ProcessingPipeline::export_timeline(
            &out.vad_result.segments,
            &input_wav,
            &audacity_path,
            TimelineFormat::Audacity,
            24.0,
            out.duration_secs,
            Some(&opts.vad),
        )
        .unwrap();
        assert!(audacity_path.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn video_mode_skips_auto_trim_to_preserve_av_sync() {
        let pipeline = ProcessingPipeline::new().unwrap();
        let buf = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![vec![0.05; TARGET_SAMPLE_RATE as usize]]);
        let mut opts = ProcessingOptions::default();
        opts.vad.auto_trim_enabled = true;
        let cancel = AtomicBool::new(false);

        let (out, vad, _) = pipeline
            .process_buffer_chain_inner(&buf, &opts, true, &cancel, |_, _| {})
            .unwrap();
        assert!(vad.auto_trim_skipped_for_video);
        assert_eq!(out.num_frames(), buf.num_frames());
    }
}

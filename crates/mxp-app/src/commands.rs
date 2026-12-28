//! Tauri 2 IPC command surface (41 commands) matching the frontend contract.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mxp_audio_core::ai_models::{self, AiModelStatus};
use mxp_audio_core::audio_io::{
    AUDIO_EXTENSIONS, MediaProbeInfo, VIDEO_EXTENSIONS, compute_waveform_peaks, decode_audio,
    probe_media,
};
use mxp_audio_core::audio_tools::{AudioAnalysisReport, analyze_audio_file};
use mxp_audio_core::loudness::LoudnessStats;
use mxp_audio_core::ort_runtime::{self, HardwareAccelStatus};
use mxp_audio_core::pipeline::{ProcessingOptions, ProcessingPipeline, TimelineFormat};
use mxp_audio_core::player::{ABSource, SyncABPlayer};
use mxp_audio_core::vad::{SpeechSegment, VadAnalysisResult, VadConfig};
use mxp_audio_core::validator::{BeforeAfterReport, ValidationStandard, validate_before_after_with_nr};
use mxp_common::paths;
use mxp_common::platform;
use mxp_common::proc::{CANCELLED, Cancel};
use mxp_common::store::{self, HistoryEntry};
use mxp_common::updater::{self, UpdateChecker, UpdateInfo};
use mxp_common::version;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_opener::OpenerExt;

use crate::jobs::{Job, NewJob, Queue};
use crate::tools::{self, ToolStatus};
use crate::watch::{WatchManager, WatchStatusDto};

const EXTRA_OPEN_EXTENSIONS: &[&str] = &["edl", "fcpxml", "txt", "json", "log"];

struct ActiveEntry {
    token: u64,
    cancel: Cancel,
    flag: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct Active {
    map: Arc<Mutex<HashMap<String, ActiveEntry>>>,
    seq: Arc<AtomicU64>,
}

impl Active {
    pub fn start(&self, key: &str) -> (u64, Cancel, Arc<AtomicBool>) {
        let token = self.seq.fetch_add(1, Ordering::Relaxed);
        let cancel = Cancel::default();
        let flag = Arc::new(AtomicBool::new(false));
        let prev = {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(
                key.to_string(),
                ActiveEntry {
                    token,
                    cancel: cancel.clone(),
                    flag: Arc::clone(&flag),
                },
            )
        };
        if let Some(old) = prev {
            old.flag.store(true, Ordering::SeqCst);
            old.cancel.cancel();
        }
        (token, cancel, flag)
    }

    pub fn cancel(&self, key: &str) {
        let prev = {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(key)
        };
        if let Some(old) = prev {
            old.flag.store(true, Ordering::SeqCst);
            old.cancel.cancel();
        }
    }

    pub fn clear_if_token(&self, key: &str, token: u64) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(key).is_some_and(|e| e.token == token) {
            map.remove(key);
        }
    }
}

#[derive(Clone, Default)]
pub struct Updates(Arc<Mutex<Option<UpdateInfo>>>);

impl Updates {
    pub fn set(&self, info: Option<UpdateInfo>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = info;
    }

    pub fn get(&self) -> Option<UpdateInfo> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AppInfo {
    pub version: String,
    pub os: String,
    pub data_dir: String,
    pub models_dir: String,
    pub logs_dir: String,
    pub download_dir: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct QuickPreviewPayload {
    pub title: String,
    pub source_path: String,
    pub original_peaks: Vec<f32>,
    pub processed_peaks: Vec<f32>,
    pub vad_result: VadAnalysisResult,
    pub report: BeforeAfterReport,
    pub start_secs: f64,
    pub duration_secs: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlayerViewPayload {
    pub title: String,
    pub source_path: String,
    pub output_path: String,
    pub original_peaks: Vec<f32>,
    pub processed_peaks: Vec<f32>,
    pub instrumental_peaks: Option<Vec<f32>>,
    pub vad_result: Option<VadAnalysisResult>,
    pub report: Option<BeforeAfterReport>,
    pub duration_secs: f64,
    pub is_quick_preview: bool,
    pub preview_start_secs: f64,
    pub has_instrumental: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlayerSnapshotDto {
    pub is_loaded: bool,
    pub is_playing: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub active_source: String,
    pub loudness_match: bool,
    pub match_gain_db: f64,
    pub has_audio_device: bool,
    pub has_instrumental: bool,
    pub peak_l: f32,
    pub peak_r: f32,
}

#[derive(Clone, Debug, Serialize)]
struct ModelEventPayload {
    key: String,
    status: &'static str,
    done: u64,
    total: u64,
    error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct UpdateEventPayload {
    done: u64,
    total: u64,
    msg: String,
}

fn is_allowed_media_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    AUDIO_EXTENSIONS.contains(&lower.as_str()) || VIDEO_EXTENSIONS.contains(&lower.as_str())
}

fn is_allowed_open_path(path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    if !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    AUDIO_EXTENSIONS.contains(&lower.as_str())
        || VIDEO_EXTENSIONS.contains(&lower.as_str())
        || EXTRA_OPEN_EXTENSIONS.contains(&lower.as_str())
}

fn expected_timeline_extension(format: TimelineFormat) -> &'static str {
    match format {
        TimelineFormat::Edl => "edl",
        TimelineFormat::Fcpxml => "fcpxml",
        TimelineFormat::Audacity => "txt",
    }
}

// 1. app_info
#[tauri::command]
pub fn app_info() -> AppInfo {
    let (os, _) = platform::os_version();
    let download_dir = platform::known_downloads_dir()
        .unwrap_or_else(paths::app_data_dir)
        .display()
        .to_string();
    AppInfo {
        version: version::APP_VERSION.to_string(),
        os,
        data_dir: paths::app_data_dir().display().to_string(),
        models_dir: paths::models_dir().display().to_string(),
        logs_dir: paths::logs_dir().display().to_string(),
        download_dir,
    }
}

// 2. tools_status
#[tauri::command]
pub async fn tools_status() -> Result<Vec<ToolStatus>, String> {
    tauri::async_runtime::spawn_blocking(tools::check_all)
        .await
        .map_err(|e| e.to_string())
}

// 3. hardware_status
#[tauri::command]
pub async fn hardware_status() -> Result<HardwareAccelStatus, String> {
    tauri::async_runtime::spawn_blocking(ort_runtime::detect_hardware_status)
        .await
        .map_err(|e| e.to_string())
}

// 4. settings_load
#[tauri::command]
pub fn settings_load() -> Value {
    store::load_settings()
}

// 5. settings_save
#[tauri::command]
pub fn settings_save(settings: Value) -> Result<(), String> {
    store::try_save_settings(&settings)
}

// 6. open_file
#[tauri::command]
pub fn open_file(app: AppHandle, path: PathBuf) -> Result<(), String> {
    if !is_allowed_open_path(&path) {
        return Err(format!(
            "Por seguridad no se permite abrir este tipo de ruta: {}",
            path.display()
        ));
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("No se pudo abrir {}: {e}", path.display()))
}

// 7. open_logs_dir
#[tauri::command]
pub fn open_logs_dir(app: AppHandle) -> Result<(), String> {
    let dir = paths::logs_dir();
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("No se pudo abrir la carpeta de logs: {e}"))
}

// 8. probe_media_file
#[tauri::command]
pub async fn probe_media_file(
    pipeline: State<'_, Arc<ProcessingPipeline>>,
    path: PathBuf,
) -> Result<MediaProbeInfo, String> {
    let ffprobe = pipeline.ffprobe_path();
    tauri::async_runtime::spawn_blocking(move || probe_media(&path, ffprobe.as_deref()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

// 9. queue_list
#[tauri::command]
pub fn queue_list(queue: State<'_, Arc<Queue>>) -> Vec<Job> {
    queue.list()
}

// 10. queue_add
#[tauri::command]
pub fn queue_add(queue: State<'_, Arc<Queue>>, jobs: Vec<NewJob>) -> Vec<u64> {
    queue.add(jobs)
}

// 11. queue_cancel
#[tauri::command]
pub fn queue_cancel(queue: State<'_, Arc<Queue>>, ids: Vec<u64>) {
    queue.cancel(ids);
}

// 12. queue_retry
#[tauri::command]
pub fn queue_retry(queue: State<'_, Arc<Queue>>, ids: Vec<u64>) {
    queue.retry(ids);
}

// 13. queue_remove
#[tauri::command]
pub fn queue_remove(queue: State<'_, Arc<Queue>>, ids: Vec<u64>) {
    queue.remove(ids);
}

// 14. models_list
#[tauri::command]
pub fn models_list() -> Vec<AiModelStatus> {
    ai_models::list_models()
}

// 15. model_download
#[tauri::command]
pub fn model_download(app: AppHandle, active: State<'_, Active>, key: String) {
    let slot = format!("model:{key}");
    let (token, cancel, _flag) = active.start(&slot);
    let active_clone = active.inner().clone();

    let _ = app.emit(
        "model",
        ModelEventPayload {
            key: key.clone(),
            status: "downloading",
            done: 0,
            total: ai_models::find_model(&key).map(|m| m.bytes).unwrap_or(0),
            error: None,
        },
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        let res = ai_models::download_model(&key, &cancel, &mut |done, total| {
            let now = Instant::now();
            if now.duration_since(last_emit) >= Duration::from_millis(180)
                || (total > 0 && done >= total)
            {
                last_emit = now;
                let _ = app.emit(
                    "model",
                    ModelEventPayload {
                        key: key.clone(),
                        status: "downloading",
                        done,
                        total,
                        error: None,
                    },
                );
            }
        });

        active_clone.clear_if_token(&slot, token);

        match res {
            Ok(_) => {
                let total = ai_models::find_model(&key).map(|m| m.bytes).unwrap_or(0);
                let _ = app.emit(
                    "model",
                    ModelEventPayload {
                        key,
                        status: "done",
                        done: total,
                        total,
                        error: None,
                    },
                );
            }
            Err(mxp_audio_core::error::AudioError::Cancelled) => {
                let _ = app.emit(
                    "model",
                    ModelEventPayload {
                        key,
                        status: "cancelled",
                        done: 0,
                        total: 0,
                        error: None,
                    },
                );
            }
            Err(err) => {
                let status = if cancel.is_set() {
                    "cancelled"
                } else {
                    "error"
                };
                let _ = app.emit(
                    "model",
                    ModelEventPayload {
                        key,
                        status,
                        done: 0,
                        total: 0,
                        error: if status == "error" {
                            Some(err.to_string())
                        } else {
                            None
                        },
                    },
                );
            }
        }
    });
}

// 16. model_cancel
#[tauri::command]
pub fn model_cancel(active: State<'_, Active>, key: String) {
    active.cancel(&format!("model:{key}"));
}

// 17. model_delete
#[tauri::command]
pub fn model_delete(key: String) -> Result<(), String> {
    ai_models::delete_model(&key).map_err(|e| e.to_string())
}

// 18. quick_preview_10s
#[tauri::command]
pub async fn quick_preview_10s(
    pipeline: State<'_, Arc<ProcessingPipeline>>,
    player: State<'_, Arc<SyncABPlayer>>,
    active: State<'_, Active>,
    input: PathBuf,
    start_secs: f64,
    mut options: ProcessingOptions,
    audio_track_index: usize,
) -> Result<QuickPreviewPayload, String> {
    let (token, cancel, flag) = active.start("preview");
    let active_clone = active.inner().clone();
    let pipeline = Arc::clone(pipeline.inner());
    let player = Arc::clone(player.inner());
    options.audio_track_index = audio_track_index;

    tauri::async_runtime::spawn_blocking(move || {
        let out = pipeline
            .quick_preview_10s(&input, start_secs, &options, &flag, |_, _| {})
            .map_err(|e| {
                active_clone.clear_if_token("preview", token);
                e.to_string()
            })?;

        if cancel.is_set() || flag.load(Ordering::Relaxed) {
            active_clone.clear_if_token("preview", token);
            return Err(CANCELLED.to_string());
        }

        player
            .load_pair(&out.original, &out.processed)
            .map_err(|e| {
                active_clone.clear_if_token("preview", token);
                e.to_string()
            })?;

        let title = input
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Vista previa 10 s")
            .to_string();

        active_clone.clear_if_token("preview", token);

        Ok(QuickPreviewPayload {
            title,
            source_path: input.display().to_string(),
            original_peaks: out.original_peaks,
            processed_peaks: out.processed_peaks,
            vad_result: out.vad_result,
            report: out.report,
            start_secs: out.start_secs,
            duration_secs: out.duration_secs,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// 19. player_load_job
#[tauri::command]
pub async fn player_load_job(
    queue: State<'_, Arc<Queue>>,
    pipeline: State<'_, Arc<ProcessingPipeline>>,
    player: State<'_, Arc<SyncABPlayer>>,
    id: u64,
) -> Result<PlayerViewPayload, String> {
    let job = queue
        .get(id)
        .ok_or_else(|| format!("Trabajo #{id} no encontrado"))?;

    let orig_wav = job
        .preview_original_wav
        .clone()
        .ok_or_else(|| "Este trabajo no tiene vista previa A/B disponible.".to_string())?;
    let proc_wav = job
        .preview_processed_wav
        .clone()
        .ok_or_else(|| "Este trabajo no tiene pista procesada para previsualizar.".to_string())?;
    let inst_wav = job.preview_instrumental_wav.clone();
    let ffmpeg = pipeline.ffmpeg_path();
    let player = Arc::clone(player.inner());

    tauri::async_runtime::spawn_blocking(move || {
        let orig_buf =
            decode_audio(&orig_wav, Some(0), ffmpeg.as_deref()).map_err(|e| e.to_string())?;
        let proc_buf =
            decode_audio(&proc_wav, Some(0), ffmpeg.as_deref()).map_err(|e| e.to_string())?;
        let inst_buf = match inst_wav.as_deref().filter(|p| p.is_file()) {
            Some(p) => Some(decode_audio(p, Some(0), ffmpeg.as_deref()).map_err(|e| e.to_string())?),
            None => None,
        };

        let duration_secs = job
            .duration_secs
            .unwrap_or_else(|| proc_buf.duration_secs());
        let has_instrumental = inst_buf.is_some();

        if let Some(ref inst) = inst_buf {
            player
                .load_triplet(&orig_buf, &proc_buf, inst)
                .map_err(|e| e.to_string())?;
        } else {
            player
                .load_pair(&orig_buf, &proc_buf)
                .map_err(|e| e.to_string())?;
        }

        let original_peaks = job
            .original_peaks
            .unwrap_or_else(|| compute_waveform_peaks(&orig_buf, 1200));
        let processed_peaks = job
            .processed_peaks
            .unwrap_or_else(|| compute_waveform_peaks(&proc_buf, 1200));
        let instrumental_peaks = job.instrumental_peaks.or_else(|| {
            inst_buf
                .as_ref()
                .map(|b| compute_waveform_peaks(b, 1200))
        });

        let source_path = job
            .task
            .primary_input()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let output_path = job
            .file
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        Ok(PlayerViewPayload {
            title: job.title,
            source_path,
            output_path,
            original_peaks,
            processed_peaks,
            instrumental_peaks,
            vad_result: job.vad_result,
            report: job.report,
            duration_secs,
            is_quick_preview: false,
            preview_start_secs: 0.0,
            has_instrumental,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// 20. player_load_files
#[tauri::command]
pub async fn player_load_files(
    pipeline: State<'_, Arc<ProcessingPipeline>>,
    player: State<'_, Arc<SyncABPlayer>>,
    original_path: PathBuf,
    processed_path: PathBuf,
    instrumental_path: Option<PathBuf>,
    title: String,
) -> Result<PlayerViewPayload, String> {
    if !is_allowed_media_file(&original_path) {
        return Err(format!(
            "Por seguridad no se permite cargar como audio original: {}",
            original_path.display()
        ));
    }
    if !is_allowed_media_file(&processed_path) {
        return Err(format!(
            "Por seguridad no se permite cargar como audio procesado: {}",
            processed_path.display()
        ));
    }
    if let Some(ref inst_path) = instrumental_path
        && !is_allowed_media_file(inst_path)
    {
        return Err(format!(
            "Por seguridad no se permite cargar como pista instrumental: {}",
            inst_path.display()
        ));
    }

    let ffmpeg = pipeline.ffmpeg_path();
    let player = Arc::clone(player.inner());

    tauri::async_runtime::spawn_blocking(move || {
        let orig_buf = decode_audio(&original_path, Some(0), ffmpeg.as_deref())
            .map_err(|e| format!("No se pudo leer original: {e}"))?;
        let proc_buf = decode_audio(&processed_path, Some(0), ffmpeg.as_deref())
            .map_err(|e| format!("No se pudo leer procesado: {e}"))?;
        let inst_buf = match instrumental_path.as_deref().filter(|p| p.is_file()) {
            Some(p) => Some(
                decode_audio(p, Some(0), ffmpeg.as_deref())
                    .map_err(|e| format!("No se pudo leer instrumental: {e}"))?,
            ),
            None => None,
        };

        let has_instrumental = inst_buf.is_some();
        if let Some(ref inst) = inst_buf {
            player
                .load_triplet(&orig_buf, &proc_buf, inst)
                .map_err(|e| e.to_string())?;
        } else {
            player
                .load_pair(&orig_buf, &proc_buf)
                .map_err(|e| e.to_string())?;
        }

        let original_peaks = compute_waveform_peaks(&orig_buf, 1200);
        let processed_peaks = compute_waveform_peaks(&proc_buf, 1200);
        let instrumental_peaks = inst_buf
            .as_ref()
            .map(|b| compute_waveform_peaks(b, 1200));

        Ok(PlayerViewPayload {
            title,
            source_path: original_path.display().to_string(),
            output_path: processed_path.display().to_string(),
            original_peaks,
            processed_peaks,
            instrumental_peaks,
            vad_result: None,
            report: None,
            duration_secs: proc_buf.duration_secs(),
            is_quick_preview: false,
            preview_start_secs: 0.0,
            has_instrumental,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// 21. player_play
#[tauri::command]
pub fn player_play(player: State<'_, Arc<SyncABPlayer>>) {
    player.play();
}

// 22. player_pause
#[tauri::command]
pub fn player_pause(player: State<'_, Arc<SyncABPlayer>>) {
    player.pause();
}

// 23. player_stop
#[tauri::command]
pub fn player_stop(player: State<'_, Arc<SyncABPlayer>>) {
    player.stop();
}

// 24. player_seek
#[tauri::command]
pub fn player_seek(player: State<'_, Arc<SyncABPlayer>>, secs: f64) {
    player.seek_secs(secs);
}

// 25. player_set_source
#[tauri::command]
pub fn player_set_source(player: State<'_, Arc<SyncABPlayer>>, source: String) {
    let src = match source.to_ascii_lowercase().as_str() {
        "processed" | "b" | "vocals" => ABSource::Processed,
        "instrumental" | "c" => ABSource::Instrumental,
        _ => ABSource::Original,
    };
    player.set_source(src);
}

// 26. player_set_loudness_match
#[tauri::command]
pub fn player_set_loudness_match(player: State<'_, Arc<SyncABPlayer>>, enabled: bool) {
    player.set_loudness_match(enabled);
}

// 27. player_set_loop
#[tauri::command]
pub fn player_set_loop(
    player: State<'_, Arc<SyncABPlayer>>,
    start_secs: Option<f64>,
    end_secs: Option<f64>,
) {
    match (start_secs, end_secs) {
        (Some(s), Some(e)) => player.set_loop_region(Some((s, e))),
        _ => player.set_loop_region(None),
    }
}

// 28. player_snapshot
#[tauri::command]
pub fn player_snapshot(player: State<'_, Arc<SyncABPlayer>>) -> PlayerSnapshotDto {
    let s = player.snapshot();
    let active_source = match s.active_source {
        ABSource::Original => "original",
        ABSource::Processed => "processed",
        ABSource::Instrumental => "instrumental",
    }
    .to_string();

    PlayerSnapshotDto {
        is_loaded: s.is_loaded,
        is_playing: s.is_playing,
        position_secs: s.position_secs,
        duration_secs: s.duration_secs,
        active_source,
        loudness_match: s.loudness_match,
        match_gain_db: s.match_gain_db,
        has_audio_device: s.has_audio_device,
        has_instrumental: s.has_instrumental,
        peak_l: s.peak_l,
        peak_r: s.peak_r,
    }
}

// 29. analyze_audio
#[tauri::command]
pub async fn analyze_audio(
    pipeline: State<'_, Arc<ProcessingPipeline>>,
    path: PathBuf,
    track_index: usize,
    standard: ValidationStandard,
) -> Result<AudioAnalysisReport, String> {
    let ffmpeg = pipeline.ffmpeg_path();
    let ffprobe = pipeline.ffprobe_path();
    tauri::async_runtime::spawn_blocking(move || {
        analyze_audio_file(
            &path,
            track_index,
            standard,
            ffmpeg.as_deref(),
            ffprobe.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

// 30. revalidate_report
#[tauri::command]
pub fn revalidate_report(
    before: LoudnessStats,
    after: LoudnessStats,
    standard: ValidationStandard,
    noise_reduction_db: f32,
) -> BeforeAfterReport {
    validate_before_after_with_nr(&before, &after, standard, Some(f64::from(noise_reduction_db)))
}

// 31. export_timeline
#[tauri::command]
pub fn export_timeline(
    segments: Vec<SpeechSegment>,
    source_path: PathBuf,
    dest_path: PathBuf,
    format: TimelineFormat,
    fps: f64,
    total_duration_secs: f64,
    vad_config: Option<VadConfig>,
) -> Result<(), String> {
    let expected_ext = expected_timeline_extension(format);
    let actual_ext = dest_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if actual_ext.as_deref() != Some(expected_ext) {
        return Err(format!(
            "La extensión del archivo de salida debe ser .{expected_ext} para el formato seleccionado."
        ));
    }

    ProcessingPipeline::export_timeline(
        &segments,
        &source_path,
        &dest_path,
        format,
        fps,
        total_duration_secs,
        vad_config.as_ref(),
    )
    .map_err(|e| e.to_string())
}

// 32. watch_status
#[tauri::command]
pub fn watch_status(watch: State<'_, WatchManager>) -> WatchStatusDto {
    watch.status()
}

// 33. watch_start
#[tauri::command]
pub fn watch_start(
    watch: State<'_, WatchManager>,
    pipeline: State<'_, Arc<ProcessingPipeline>>,
    folder: PathBuf,
    output_dir: Option<PathBuf>,
    stability_ms: u64,
    recursive: bool,
    options: ProcessingOptions,
) -> Result<(), String> {
    watch.start(
        pipeline.inner().as_ref().clone(),
        folder,
        output_dir,
        stability_ms,
        recursive,
        options,
    )
}

// 34. watch_stop
#[tauri::command]
pub fn watch_stop(watch: State<'_, WatchManager>) {
    watch.stop();
}

// 35. watch_clear_log
#[tauri::command]
pub fn watch_clear_log(watch: State<'_, WatchManager>) {
    watch.clear_log();
}

// 36. history_list
#[tauri::command]
pub fn history_list() -> Vec<HistoryEntry> {
    store::history()
}

// 37. history_clear
#[tauri::command]
pub fn history_clear() {
    store::clear_history();
}

// 38. update_check
#[tauri::command]
pub async fn update_check(
    updates: State<'_, Updates>,
    force: bool,
) -> Result<Option<UpdateInfo>, String> {
    let info = tauri::async_runtime::spawn_blocking(move || UpdateChecker::new().check(force))
        .await
        .map_err(|e| e.to_string())??;
    updates.set(info.clone());
    Ok(info)
}

// 39. update_skip
#[tauri::command]
pub fn update_skip(version: String) {
    UpdateChecker::new().skip_version(&version);
}

// 40. update_install
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    updates: State<'_, Updates>,
    active: State<'_, Active>,
    queue: State<'_, Arc<Queue>>,
) -> Result<(), String> {
    let info = updates
        .get()
        .ok_or_else(|| "No hay ninguna actualización lista para instalar.".to_string())?;
    let (token, cancel, _flag) = active.start("update");
    let cancel_check = cancel.clone();
    let active_clone = active.inner().clone();
    let app_clone = app.clone();

    let staged = tauri::async_runtime::spawn_blocking(move || {
        updater::download_and_verify(&info, &cancel, |msg, pct| {
            let _ = app_clone.emit(
                "update",
                UpdateEventPayload {
                    done: pct.clamp(0.0, 100.0).round() as u64,
                    total: 100,
                    msg: msg.to_string(),
                },
            );
        })
    })
    .await
    .map_err(|e| e.to_string())?;

    active_clone.clear_if_token("update", token);

    let staged = staged?;
    if cancel_check.is_set() {
        return Err(CANCELLED.to_string());
    }
    staged.launch()?;
    queue.save_now();
    app.exit(0);
    Ok(())
}

// 41. update_cancel
#[tauri::command]
pub fn update_cancel(active: State<'_, Active>) {
    active.cancel("update");
}

#[cfg(test)]
mod tests {
    use super::*;
    use mxp_common::proc::TempDir;

    #[test]
    fn open_and_media_allowlists_block_executables() {
        let tmp = TempDir::new("cmd_allowlist").expect("temp dir");
        for name in ["voice.wav", "clip.mp4", "cuts.edl", "seq.fcpxml", "labels.txt"] {
            let p = tmp.0.join(name);
            std::fs::write(&p, b"test").expect("write");
            assert!(is_allowed_open_path(&p), "should allow open: {name}");
        }
        assert!(is_allowed_open_path(&tmp.0), "should allow directory");

        assert!(is_allowed_media_file(&tmp.0.join("voice.wav")));
        assert!(is_allowed_media_file(&tmp.0.join("clip.mp4")));
        assert!(!is_allowed_media_file(&tmp.0.join("cuts.edl")));
        assert!(!is_allowed_media_file(&tmp.0));

        for bad in ["evil.exe", "run.bat", "script.ps1", "shell.cmd", "lib.dll"] {
            let p = tmp.0.join(bad);
            std::fs::write(&p, b"bad").expect("write");
            assert!(!is_allowed_open_path(&p), "must block open: {bad}");
            assert!(!is_allowed_media_file(&p), "must block media: {bad}");
        }
    }

    #[test]
    fn expected_timeline_extensions_match_formats() {
        assert_eq!(expected_timeline_extension(TimelineFormat::Edl), "edl");
        assert_eq!(expected_timeline_extension(TimelineFormat::Fcpxml), "fcpxml");
        assert_eq!(expected_timeline_extension(TimelineFormat::Audacity), "txt");
    }

    #[test]
    fn active_tokens_prevent_stale_clear() {
        let active = Active::default();
        let (tok1, _c1, f1) = active.start("job");
        let (tok2, _c2, f2) = active.start("job");
        assert!(f1.load(Ordering::Relaxed), "old token must be cancelled");
        assert!(!f2.load(Ordering::Relaxed), "new token must remain active");

        active.clear_if_token("job", tok1);
        active.cancel("job");
        assert!(f2.load(Ordering::Relaxed), "stale clear must not detach tok2");
        active.clear_if_token("job", tok2);
    }
}

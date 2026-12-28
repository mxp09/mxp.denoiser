//! Persistent background processing queue with crash recovery, panic isolation,
//! throttled `"jobs"` events, per-job cancellation, and temp preview cleanup.

use std::collections::{HashMap, HashSet};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Local;
use mxp_audio_core::audio_tools::{
    ConvertOptions, MergeOptions, TrimFadeOptions, convert_audio_file, merge_audio_files,
    trim_and_fade_audio,
};
use mxp_audio_core::error::AudioError;
use mxp_audio_core::pipeline::{ProcessingOptions, ProcessingPipeline};
use mxp_audio_core::separator::{SeparateOptions, separate_file};
use mxp_audio_core::vad::VadAnalysisResult;
use mxp_audio_core::validator::BeforeAfterReport;
use mxp_common::paths::{self, previews_root_dir};
use mxp_common::store::{self, HistoryEntry};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tracing::{error, info, warn};
use uuid::Uuid;

const SAVE_DEBOUNCE: Duration = Duration::from_secs(1);
const EMIT_MIN_INTERVAL: Duration = Duration::from_millis(200); // max 5/s per job

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Task {
    CleanVoice {
        input: PathBuf,
        options: ProcessingOptions,
        #[serde(default)]
        audio_track_index: usize,
    },
    SeparateStems {
        input: PathBuf,
        options: SeparateOptions,
    },
    ConvertAudio {
        input: PathBuf,
        options: ConvertOptions,
    },
    TrimFade {
        input: PathBuf,
        options: TrimFadeOptions,
    },
    MergeAudio {
        options: MergeOptions,
    },
}

impl Task {
    pub fn is_heavy(&self) -> bool {
        matches!(self, Task::CleanVoice { .. } | Task::SeparateStems { .. })
    }

    pub fn limit(&self) -> usize {
        if self.is_heavy() { 1 } else { 2 }
    }

    pub fn tool_kind(&self) -> &'static str {
        match self {
            Task::CleanVoice { .. } => "clean",
            Task::SeparateStems { .. } => "separate",
            Task::ConvertAudio { .. } => "convert",
            Task::TrimFade { .. } => "trim",
            Task::MergeAudio { .. } => "merge",
        }
    }

    pub fn primary_input(&self) -> Option<&Path> {
        match self {
            Task::CleanVoice { input, .. }
            | Task::SeparateStems { input, .. }
            | Task::ConvertAudio { input, .. }
            | Task::TrimFade { input, .. } => Some(input.as_path()),
            Task::MergeAudio { options } => options.inputs.first().map(PathBuf::as_path),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewJob {
    pub title: String,
    pub task: Task,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub title: String,
    pub task: Task,
    pub state: JobState,
    pub percent: f64,
    pub message: String,
    #[serde(default)]
    pub file: Option<PathBuf>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub output_files: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_original_wav: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_processed_wav: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_instrumental_wav: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_peaks: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processed_peaks: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrumental_peaks: Option<Vec<f32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vad_result: Option<VadAnalysisResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<BeforeAfterReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_ai_model: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct PersistedQueue {
    next_id: u64,
    jobs: Vec<Job>,
}

struct QueueInner {
    next_id: u64,
    jobs: Vec<Job>,
    cancels: HashMap<u64, Arc<AtomicBool>>,
    last_emits: HashMap<u64, Instant>,
    save_scheduled: bool,
    dirty: bool,
    app: Option<AppHandle>,
}

pub struct Queue {
    inner: Arc<Mutex<QueueInner>>,
    pipeline: ProcessingPipeline,
}

impl Queue {
    pub fn load(pipeline: ProcessingPipeline) -> Arc<Self> {
        let mut persisted: PersistedQueue =
            store::read_json(&paths::queue_path()).unwrap_or_default();

        // Crash recovery: any job left Running on exit restarts as Waiting.
        let mut max_id = persisted.next_id;
        for job in &mut persisted.jobs {
            if job.id >= max_id {
                max_id = job.id + 1;
            }
            if job.state == JobState::Running {
                job.state = JobState::Waiting;
                job.percent = 0.0;
                job.message = "En cola (recuperado tras reinicio)".to_string();
                job.error = None;
            }
        }
        if max_id == 0 {
            max_id = 1;
        }

        Arc::new(Self {
            inner: Arc::new(Mutex::new(QueueInner {
                next_id: max_id,
                jobs: persisted.jobs,
                cancels: HashMap::new(),
                last_emits: HashMap::new(),
                save_scheduled: false,
                dirty: false,
                app: None,
            })),
            pipeline,
        })
    }

    pub fn set_app_handle(self: &Arc<Self>, app: AppHandle) {
        if let Ok(mut g) = self.inner.lock() {
            g.app = Some(app);
        }
        self.pump();
    }

    /// Returns set of preview directory names referenced by persisted jobs so
    /// startup sweep cleans only orphaned temp preview directories.
    pub fn referenced_preview_dirs(&self) -> HashSet<String> {
        let root = previews_root_dir();
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut keep = HashSet::new();
        for job in &g.jobs {
            for opt in [
                &job.preview_original_wav,
                &job.preview_processed_wav,
                &job.preview_instrumental_wav,
            ] {
                if let Some(p) = opt
                    && let Some(parent) = p.parent()
                    && parent.parent() == Some(root.as_path())
                    && let Some(name) = parent.file_name().and_then(|n| n.to_str())
                {
                    keep.insert(name.to_string());
                }
            }
        }
        keep
    }

    pub fn list(&self) -> Vec<Job> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs
            .clone()
    }

    pub fn get(&self, id: u64) -> Option<Job> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs
            .iter()
            .find(|j| j.id == id)
            .cloned()
    }

    pub fn add(self: &Arc<Self>, items: Vec<NewJob>) -> Vec<u64> {
        let mut ids = Vec::with_capacity(items.len());
        let app_and_jobs = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for item in items {
                let id = g.next_id;
                g.next_id = g.next_id.saturating_add(1).max(1);
                ids.push(id);
                g.jobs.push(Job {
                    id,
                    title: item.title,
                    task: item.task,
                    state: JobState::Waiting,
                    percent: 0.0,
                    message: "En cola...".to_string(),
                    file: None,
                    size: None,
                    error: None,
                    output_files: Vec::new(),
                    preview_original_wav: None,
                    preview_processed_wav: None,
                    preview_instrumental_wav: None,
                    original_peaks: None,
                    processed_peaks: None,
                    instrumental_peaks: None,
                    vad_result: None,
                    report: None,
                    duration_secs: None,
                    used_ai_model: None,
                    model_label: None,
                });
            }
            g.dirty = true;
            (g.app.clone(), g.jobs.clone())
        };
        emit_jobs(app_and_jobs.0.as_ref(), &app_and_jobs.1);
        self.schedule_save();
        self.pump();
        ids
    }

    pub fn cancel(self: &Arc<Self>, ids: Vec<u64>) {
        let id_set: HashSet<u64> = ids.into_iter().collect();
        let app_and_jobs = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for id in &id_set {
                if let Some(flag) = g.cancels.get(id) {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            for job in &mut g.jobs {
                if id_set.contains(&job.id)
                    && matches!(job.state, JobState::Waiting | JobState::Running)
                {
                    job.state = JobState::Cancelled;
                    job.message = "Cancelado".to_string();
                }
            }
            g.dirty = true;
            (g.app.clone(), g.jobs.clone())
        };
        emit_jobs(app_and_jobs.0.as_ref(), &app_and_jobs.1);
        self.schedule_save();
        self.pump();
    }

    pub fn retry(self: &Arc<Self>, ids: Vec<u64>) {
        let id_set: HashSet<u64> = ids.into_iter().collect();
        let app_and_jobs = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for job in &mut g.jobs {
                if id_set.contains(&job.id)
                    && matches!(job.state, JobState::Failed | JobState::Cancelled)
                {
                    job.state = JobState::Waiting;
                    job.percent = 0.0;
                    job.message = "En cola...".to_string();
                    job.error = None;
                }
            }
            g.dirty = true;
            (g.app.clone(), g.jobs.clone())
        };
        emit_jobs(app_and_jobs.0.as_ref(), &app_and_jobs.1);
        self.schedule_save();
        self.pump();
    }

    pub fn remove(self: &Arc<Self>, ids: Vec<u64>) {
        let id_set: HashSet<u64> = ids.into_iter().collect();
        let mut preview_dirs_to_delete = Vec::new();
        let root = previews_root_dir();

        let app_and_jobs = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for id in &id_set {
                if let Some(flag) = g.cancels.remove(id) {
                    flag.store(true, Ordering::SeqCst);
                }
                g.last_emits.remove(id);
            }
            g.jobs.retain(|job| {
                if id_set.contains(&job.id) {
                    for opt in [
                        &job.preview_original_wav,
                        &job.preview_processed_wav,
                        &job.preview_instrumental_wav,
                    ] {
                        if let Some(p) = opt
                            && let Some(parent) = p.parent()
                            && parent.parent() == Some(root.as_path())
                        {
                            preview_dirs_to_delete.push(parent.to_path_buf());
                        }
                    }
                    false
                } else {
                    true
                }
            });
            g.dirty = true;
            (g.app.clone(), g.jobs.clone())
        };

        // Deduplicate and remove owned temp preview directories off-lock.
        let unique_dirs: HashSet<PathBuf> = preview_dirs_to_delete.into_iter().collect();
        for dir in unique_dirs {
            if dir.is_dir() && dir.parent() == Some(root.as_path()) {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }

        emit_jobs(app_and_jobs.0.as_ref(), &app_and_jobs.1);
        self.schedule_save();
        self.pump();
    }

    pub fn save_now(&self) {
        let snapshot = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.dirty = false;
            PersistedQueue {
                next_id: g.next_id,
                jobs: g.jobs.clone(),
            }
        };
        if let Err(e) = store::write_json(&paths::queue_path(), &snapshot) {
            warn!("No se pudo guardar queue.json: {e}");
        }
    }

    fn schedule_save(self: &Arc<Self>) {
        let should_spawn = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.save_scheduled {
                false
            } else {
                g.save_scheduled = true;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let q = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("mxp-queue-save".to_string())
            .spawn(move || {
                thread::sleep(SAVE_DEBOUNCE);
                let snapshot = {
                    let mut g = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                    g.save_scheduled = false;
                    if !g.dirty {
                        return;
                    }
                    g.dirty = false;
                    PersistedQueue {
                        next_id: g.next_id,
                        jobs: g.jobs.clone(),
                    }
                };
                if let Err(e) = store::write_json(&paths::queue_path(), &snapshot) {
                    warn!("No se pudo guardar queue.json: {e}");
                }
            });
    }

    fn pump(self: &Arc<Self>) {
        let mut to_spawn: Vec<(u64, String, Task, Arc<AtomicBool>)> = Vec::new();
        let app_and_jobs = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut running_heavy = g
                .jobs
                .iter()
                .filter(|j| j.state == JobState::Running && j.task.is_heavy())
                .count();
            let mut running_light = g
                .jobs
                .iter()
                .filter(|j| j.state == JobState::Running && !j.task.is_heavy())
                .count();

            let mut started_cancels: Vec<(u64, Arc<AtomicBool>)> = Vec::new();
            for job in &mut g.jobs {
                if job.state != JobState::Waiting {
                    continue;
                }
                let can_start = if job.task.is_heavy() {
                    running_heavy < job.task.limit()
                } else {
                    running_light < job.task.limit()
                };
                if !can_start {
                    continue;
                }
                if job.task.is_heavy() {
                    running_heavy += 1;
                } else {
                    running_light += 1;
                }
                job.state = JobState::Running;
                job.percent = 0.0;
                job.message = "Iniciando...".to_string();
                job.error = None;
                let cancel = Arc::new(AtomicBool::new(false));
                started_cancels.push((job.id, Arc::clone(&cancel)));
                to_spawn.push((job.id, job.title.clone(), job.task.clone(), cancel));
            }
            for (id, cancel) in started_cancels {
                g.cancels.insert(id, cancel);
            }

            if to_spawn.is_empty() {
                None
            } else {
                g.dirty = true;
                Some((g.app.clone(), g.jobs.clone()))
            }
        };

        if let Some((app, jobs)) = app_and_jobs {
            emit_jobs(app.as_ref(), &jobs);
            self.schedule_save();
        }

        for (id, title, task, cancel) in to_spawn {
            let q = Arc::clone(self);
            let pipeline = self.pipeline.clone();
            let _ = thread::Builder::new()
                .name(format!("mxp-job-{id}"))
                .spawn(move || {
                    q.run_job(id, title, task, pipeline, cancel);
                });
        }
    }

    fn update_progress(&self, id: u64, cancel: &Arc<AtomicBool>, pct: f64, msg: &str) {
        let clamped = if pct.is_finite() {
            pct.clamp(0.0, 100.0)
        } else {
            0.0
        };
        let now = Instant::now();
        let emit_payload = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let is_owner = g
                .cancels
                .get(&id)
                .is_some_and(|cur| Arc::ptr_eq(cur, cancel));
            if !is_owner {
                return;
            }
            let Some(job) = g.jobs.iter_mut().find(|j| j.id == id) else {
                return;
            };
            if job.state != JobState::Running {
                return;
            }
            job.percent = clamped;
            job.message = msg.to_string();

            let allow_emit = g
                .last_emits
                .get(&id)
                .map(|prev| now.duration_since(*prev) >= EMIT_MIN_INTERVAL)
                .unwrap_or(true);
            if allow_emit || clamped >= 100.0 {
                g.last_emits.insert(id, now);
                Some((g.app.clone(), g.jobs.clone()))
            } else {
                None
            }
        };

        if let Some((app, jobs)) = emit_payload {
            emit_jobs(app.as_ref(), &jobs);
        }
    }

    fn run_job(
        self: &Arc<Self>,
        id: u64,
        title: String,
        task: Task,
        pipeline: ProcessingPipeline,
        cancel: Arc<AtomicBool>,
    ) {
        info!("Starting job #{id} ({}) '{}'", task.tool_kind(), title);
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            execute_task(&task, &pipeline, &cancel, |pct, msg| {
                self.update_progress(id, &cancel, pct, msg);
            })
        }));

        let completion: Result<TaskOutput, TaskError> = match outcome {
            Ok(res) => res,
            Err(panic_payload) => {
                let reason = panic_payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| panic_payload.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("pánico inesperado");
                error!("Job #{id} panicked: {reason}");
                Err(TaskError::Failed(format!("Error interno: {reason}")))
            }
        };

        let mut history_to_add = None;
        let app_and_jobs = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let is_owner = g
                .cancels
                .get(&id)
                .is_some_and(|cur| Arc::ptr_eq(cur, &cancel));
            if !is_owner {
                return;
            }
            g.cancels.remove(&id);
            g.last_emits.remove(&id);

            if let Some(job) = g.jobs.iter_mut().find(|j| j.id == id) {
                match completion {
                    Ok(done) => {
                        let primary_file = done.output_files.first().cloned();
                        let size = primary_file
                            .as_ref()
                            .and_then(|p| std::fs::metadata(p).ok())
                            .map(|m| m.len());
                        let fmt = primary_file
                            .as_ref()
                            .and_then(|p| p.extension())
                            .and_then(|e| e.to_str())
                            .unwrap_or("WAV")
                            .to_ascii_uppercase();
                        let src_str = task
                            .primary_input()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        let out_str = primary_file
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();

                        history_to_add = Some(HistoryEntry {
                            id: Uuid::new_v4().to_string(),
                            title: title.clone(),
                            source_path: src_str,
                            output_path: out_str,
                            tool_kind: task.tool_kind().to_string(),
                            format: fmt,
                            date: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                            duration_secs: done.duration_secs.unwrap_or(0.0),
                            noise_reduction_db: done
                                .report
                                .as_ref()
                                .map(|r| r.noise_reduction_db as f32)
                                .unwrap_or(0.0),
                            after_lufs: done
                                .report
                                .as_ref()
                                .map(|r| r.after.integrated_lufs as f32)
                                .unwrap_or(0.0),
                            passed: done.report.as_ref().map(|r| r.overall_pass),
                        });

                        job.state = JobState::Done;
                        job.percent = 100.0;
                        job.message = done.message;
                        job.file = primary_file;
                        job.size = size;
                        job.error = None;
                        job.output_files = done.output_files;
                        job.preview_original_wav = done.preview_original_wav;
                        job.preview_processed_wav = done.preview_processed_wav;
                        job.preview_instrumental_wav = done.preview_instrumental_wav;
                        job.original_peaks = done.original_peaks;
                        job.processed_peaks = done.processed_peaks;
                        job.instrumental_peaks = done.instrumental_peaks;
                        job.vad_result = done.vad_result;
                        job.report = done.report;
                        job.duration_secs = done.duration_secs;
                        job.used_ai_model = done.used_ai_model;
                        job.model_label = done.model_label;
                        info!("Job #{id} completed");
                    }
                    Err(TaskError::Cancelled) => {
                        job.state = JobState::Cancelled;
                        job.message = "Cancelado".to_string();
                        info!("Job #{id} cancelled");
                    }
                    Err(TaskError::Failed(msg)) => {
                        if cancel.load(Ordering::Relaxed) {
                            job.state = JobState::Cancelled;
                            job.message = "Cancelado".to_string();
                        } else {
                            error!("Job #{id} failed: {msg}");
                            job.state = JobState::Failed;
                            job.message = "Error".to_string();
                            job.error = Some(msg);
                        }
                    }
                }
            }
            g.dirty = true;
            (g.app.clone(), g.jobs.clone())
        };

        if let Some(entry) = history_to_add {
            store::add_history(entry);
        }

        emit_jobs(app_and_jobs.0.as_ref(), &app_and_jobs.1);
        self.schedule_save();
        self.pump();
    }
}

enum TaskError {
    Cancelled,
    Failed(String),
}

impl From<AudioError> for TaskError {
    fn from(err: AudioError) -> Self {
        match err {
            AudioError::Cancelled => TaskError::Cancelled,
            other => TaskError::Failed(other.to_string()),
        }
    }
}
struct TaskOutput {
    message: String,
    output_files: Vec<PathBuf>,
    preview_original_wav: Option<PathBuf>,
    preview_processed_wav: Option<PathBuf>,
    preview_instrumental_wav: Option<PathBuf>,
    original_peaks: Option<Vec<f32>>,
    processed_peaks: Option<Vec<f32>>,
    instrumental_peaks: Option<Vec<f32>>,
    vad_result: Option<VadAnalysisResult>,
    report: Option<BeforeAfterReport>,
    duration_secs: Option<f64>,
    used_ai_model: Option<bool>,
    model_label: Option<String>,
}

fn execute_task(
    task: &Task,
    pipeline: &ProcessingPipeline,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f64, &str),
) -> Result<TaskOutput, TaskError> {
    let ffmpeg = pipeline.ffmpeg_path();
    match task {
        Task::CleanVoice {
            input,
            options,
            audio_track_index,
        } => {
            let mut opts = options.clone();
            opts.audio_track_index = *audio_track_index;
            let (out, _, _) =
                pipeline.process_file(input, &opts, cancel, |frac, msg| {
                    on_progress(f64::from(frac) * 100.0, msg);
                })?;
            Ok(TaskOutput {
                message: format!(
                    "Listo ({:.1} dB NR, {:.1} LUFS)",
                    out.report.noise_reduction_db, out.report.after.integrated_lufs
                ),
                output_files: vec![out.output_path],
                preview_original_wav: Some(out.preview_original_wav),
                preview_processed_wav: Some(out.preview_processed_wav),
                preview_instrumental_wav: None,
                original_peaks: Some(out.original_peaks),
                processed_peaks: Some(out.processed_peaks),
                instrumental_peaks: None,
                vad_result: Some(out.vad_result),
                report: Some(out.report),
                duration_secs: Some(out.duration_secs),
                used_ai_model: Some(true),
                model_label: Some(format!("{:?}", opts.denoise.model)),
            })
        }
        Task::SeparateStems { input, options } => {
            let out = separate_file(
                input,
                options,
                ffmpeg.as_deref(),
                cancel,
                &mut |pct, msg| on_progress(f64::from(pct), msg),
            )?;
            let mut output_files = Vec::new();
            if let Some(p) = out.vocals_path {
                output_files.push(p);
            }
            if let Some(p) = out.instrumental_path {
                output_files.push(p);
            }
            Ok(TaskOutput {
                message: format!("Separado con {}", out.model_label),
                output_files,
                preview_original_wav: Some(out.preview_original_wav),
                preview_processed_wav: Some(out.preview_vocals_wav),
                preview_instrumental_wav: Some(out.preview_instrumental_wav),
                original_peaks: Some(out.original_peaks),
                processed_peaks: Some(out.vocals_peaks),
                instrumental_peaks: Some(out.instrumental_peaks),
                vad_result: None,
                report: None,
                duration_secs: Some(out.duration_secs),
                used_ai_model: Some(out.used_ai_model),
                model_label: Some(out.model_label),
            })
        }
        Task::ConvertAudio { input, options } => {
            let path = convert_audio_file(
                input,
                options,
                ffmpeg.as_deref(),
                cancel,
                &mut |pct, msg| on_progress(f64::from(pct), msg),
            )?;
            Ok(TaskOutput {
                message: "Conversión completada".to_string(),
                output_files: vec![path],
                preview_original_wav: None,
                preview_processed_wav: None,
                preview_instrumental_wav: None,
                original_peaks: None,
                processed_peaks: None,
                instrumental_peaks: None,
                vad_result: None,
                report: None,
                duration_secs: None,
                used_ai_model: None,
                model_label: None,
            })
        }
        Task::TrimFade { input, options } => {
            let path = trim_and_fade_audio(
                input,
                options,
                ffmpeg.as_deref(),
                cancel,
                &mut |pct, msg| on_progress(f64::from(pct), msg),
            )?;
            Ok(TaskOutput {
                message: "Recorte completado".to_string(),
                output_files: vec![path],
                preview_original_wav: None,
                preview_processed_wav: None,
                preview_instrumental_wav: None,
                original_peaks: None,
                processed_peaks: None,
                instrumental_peaks: None,
                vad_result: None,
                report: None,
                duration_secs: None,
                used_ai_model: None,
                model_label: None,
            })
        }
        Task::MergeAudio { options } => {
            let path = merge_audio_files(
                options,
                ffmpeg.as_deref(),
                cancel,
                &mut |pct, msg| on_progress(f64::from(pct), msg),
            )?;
            Ok(TaskOutput {
                message: "Unión completada".to_string(),
                output_files: vec![path],
                preview_original_wav: None,
                preview_processed_wav: None,
                preview_instrumental_wav: None,
                original_peaks: None,
                processed_peaks: None,
                instrumental_peaks: None,
                vad_result: None,
                report: None,
                duration_secs: None,
                used_ai_model: None,
                model_label: None,
            })
        }
    }
}

fn emit_jobs(app: Option<&AppHandle>, jobs: &[Job]) {
    if let Some(app) = app {
        let _ = app.emit("jobs", jobs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_queue(persisted: PersistedQueue) -> Arc<Queue> {
        let mut p = persisted;
        let mut max_id = p.next_id;
        for job in &mut p.jobs {
            if job.id >= max_id {
                max_id = job.id + 1;
            }
            if job.state == JobState::Running {
                job.state = JobState::Waiting;
                job.percent = 0.0;
                job.message = "En cola (recuperado tras reinicio)".to_string();
                job.error = None;
            }
        }
        if max_id == 0 {
            max_id = 1;
        }
        let pipeline = ProcessingPipeline::new().expect("pipeline init");
        Arc::new(Queue {
            inner: Arc::new(Mutex::new(QueueInner {
                next_id: max_id,
                jobs: p.jobs,
                cancels: HashMap::new(),
                last_emits: HashMap::new(),
                save_scheduled: true, // suppress background disk writes to real %APPDATA%
                dirty: false,
                app: None,
            })),
            pipeline,
        })
    }

    fn make_missing_job(id: u64, state: JobState, task: Task) -> Job {
        Job {
            id,
            title: format!("test-{id}"),
            task,
            state,
            percent: 42.0,
            message: "Procesando".to_string(),
            file: None,
            size: None,
            error: None,
            output_files: Vec::new(),
            preview_original_wav: None,
            preview_processed_wav: None,
            preview_instrumental_wav: None,
            original_peaks: None,
            processed_peaks: None,
            instrumental_peaks: None,
            vad_result: None,
            report: None,
            duration_secs: None,
            used_ai_model: None,
            model_label: None,
        }
    }

    #[test]
    fn crash_recovery_resets_running_jobs_to_waiting() {
        let running = make_missing_job(
            7,
            JobState::Running,
            Task::ConvertAudio {
                input: PathBuf::from("C:\\missing\\a.wav"),
                options: ConvertOptions::default(),
            },
        );
        let q = test_queue(PersistedQueue {
            next_id: 1,
            jobs: vec![running],
        });
        let list = q.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, JobState::Waiting);
        assert_eq!(list[0].percent, 0.0);
        assert_eq!(q.inner.lock().unwrap().next_id, 8);
    }

    #[test]
    fn all_five_task_variants_round_trip_json() {
        let tasks = vec![
            Task::CleanVoice {
                input: PathBuf::from("a.wav"),
                options: ProcessingOptions::default(),
                audio_track_index: 1,
            },
            Task::SeparateStems {
                input: PathBuf::from("b.mp3"),
                options: SeparateOptions::default(),
            },
            Task::ConvertAudio {
                input: PathBuf::from("c.mp4"),
                options: ConvertOptions::default(),
            },
            Task::TrimFade {
                input: PathBuf::from("d.flac"),
                options: TrimFadeOptions::default(),
            },
            Task::MergeAudio {
                options: MergeOptions {
                    inputs: vec![PathBuf::from("x.wav"), PathBuf::from("y.wav")],
                    ..Default::default()
                },
            },
        ];
        for task in tasks {
            let expected_kind = task.tool_kind();
            let json = serde_json::to_string(&task).expect("serialize task");
            let back: Task = serde_json::from_str(&json).expect("deserialize task");
            assert_eq!(back.tool_kind(), expected_kind);
        }
    }

    #[test]
    fn missing_input_fails_without_blocking_and_retry_remove_work() {
        let q = test_queue(PersistedQueue::default());
        let ids = q.add(vec![
            NewJob {
                title: "missing-1".to_string(),
                task: Task::ConvertAudio {
                    input: PathBuf::from("C:\\mxp_nonexistent_test\\missing_1.wav"),
                    options: ConvertOptions::default(),
                },
            },
            NewJob {
                title: "missing-2".to_string(),
                task: Task::TrimFade {
                    input: PathBuf::from("C:\\mxp_nonexistent_test\\missing_2.wav"),
                    options: TrimFadeOptions::default(),
                },
            },
        ]);
        assert_eq!(ids, vec![1, 2]);

        let start = Instant::now();
        while q.list().iter().any(|j| j.state != JobState::Failed) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "queue stalled: {:?}",
                q.list()
            );
            thread::sleep(Duration::from_millis(20));
        }

        // Pause auto-pump during retry state assertion by marking slot busy? Wait: retry pumps immediately,
        // so test cancel -> retry transition with an immediate remove check cleanly.
        let j1 = q.get(1).expect("job 1 exists");
        assert_eq!(j1.state, JobState::Failed);
        assert!(j1.error.is_some());

        q.remove(vec![1]);
        assert_eq!(q.list().iter().map(|j| j.id).collect::<Vec<_>>(), vec![2]);

        // Cancel a waiting job directly and confirm retry sets it back to active handling (runs & fails cleanly again).
        q.retry(vec![2]);
        let start2 = Instant::now();
        while q.get(2).is_some_and(|j| j.state != JobState::Failed) {
            assert!(start2.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(20));
        }
        q.remove(vec![2]);
        assert!(q.list().is_empty());
    }
}

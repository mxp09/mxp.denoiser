//! Non-blocking watch-folder manager emitting `"watch"` events to the UI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Local;
use mxp_audio_core::error::AudioError;
use mxp_audio_core::pipeline::{ProcessingOptions, ProcessingPipeline};
use mxp_audio_core::watcher::{FolderWatcher, WatchFolderConfig};
use mxp_common::store::{self, HistoryEntry};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tracing::{info, warn};
use uuid::Uuid;

const MAX_WATCH_EVENTS: usize = 200;

#[derive(Clone, Debug, Serialize)]
pub struct WatchLogEntry {
    pub timestamp: String,
    pub file_name: String,
    pub ok: bool,
    pub output_path: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WatchStatusDto {
    pub active: bool,
    pub folder: Option<String>,
    pub output_dir: Option<String>,
    pub processed_count: usize,
    pub events: Vec<WatchLogEntry>,
}

struct WatchInner {
    watcher: Option<FolderWatcher>,
    stop_flag: Option<Arc<AtomicBool>>,
    active: bool,
    folder: Option<PathBuf>,
    output_dir: Option<PathBuf>,
    processed_count: usize,
    events: Vec<WatchLogEntry>,
    app: Option<AppHandle>,
    session_id: u64,
}

impl WatchInner {
    fn snapshot(&self) -> WatchStatusDto {
        WatchStatusDto {
            active: self.active,
            folder: self.folder.as_ref().map(|p| p.display().to_string()),
            output_dir: self.output_dir.as_ref().map(|p| p.display().to_string()),
            processed_count: self.processed_count,
            events: self.events.clone(),
        }
    }
}

#[derive(Clone)]
pub struct WatchManager {
    inner: Arc<Mutex<WatchInner>>,
}

impl Default for WatchManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(WatchInner {
                watcher: None,
                stop_flag: None,
                active: false,
                folder: None,
                output_dir: None,
                processed_count: 0,
                events: Vec::new(),
                app: None,
                session_id: 0,
            })),
        }
    }

    pub fn set_app_handle(&self, app: AppHandle) {
        if let Ok(mut g) = self.inner.lock() {
            g.app = Some(app);
        }
    }

    pub fn status(&self) -> WatchStatusDto {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot()
    }

    pub fn start(
        &self,
        pipeline: ProcessingPipeline,
        folder: PathBuf,
        output_dir: Option<PathBuf>,
        stability_ms: u64,
        recursive: bool,
        mut options: ProcessingOptions,
    ) -> Result<(), String> {
        if !folder.is_dir() {
            return Err(format!(
                "La carpeta vigilada no existe o no es un directorio: {}",
                folder.display()
            ));
        }

        if let Some(ref out) = output_dir {
            let norm_folder = normalize_dir_path(&folder);
            let norm_out = normalize_dir_path(out);
            if norm_out == norm_folder {
                return Err(
                    "La carpeta de salida no puede ser idéntica a la carpeta vigilada (evitaría un bucle infinito)."
                        .to_string(),
                );
            }
        }

        // Detach any previous watcher cleanly without blocking.
        self.stop();

        options.output_dir = output_dir.clone();

        let (session_id, app_handle) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.session_id = g.session_id.wrapping_add(1);
            (g.session_id, g.app.clone())
        };

        let cfg = WatchFolderConfig {
            folder: folder.clone(),
            output_dir: output_dir.clone(),
            stability_wait_ms: if stability_ms == 0 {
                1500
            } else {
                stability_ms.max(100)
            },
            recursive,
        };

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cb_cancel = Arc::clone(&cancel_flag);
        let cb_inner = Arc::clone(&self.inner);

        let watcher = FolderWatcher::start(cfg, move |path| {
            if cb_cancel.load(Ordering::Relaxed) {
                return;
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("archivo")
                .to_string();

            let result = pipeline.process_file(&path, &options, &cb_cancel, |_, _| {});
            let timestamp = Local::now().format("%H:%M:%S").to_string();

            let (entry, is_ok, hist_entry) = match result {
                Ok((out, _, _)) => {
                    let out_str = out.output_path.display().to_string();
                    let fmt = out
                        .output_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("WAV")
                        .to_ascii_uppercase();
                    let msg = format!(
                        "Procesado ({:.1} dB NR, {:.1} LUFS)",
                        out.report.noise_reduction_db, out.report.after.integrated_lufs
                    );
                    let hist = HistoryEntry {
                        id: Uuid::new_v4().to_string(),
                        title: file_name.clone(),
                        source_path: path.display().to_string(),
                        output_path: out_str.clone(),
                        tool_kind: "clean".to_string(),
                        format: fmt,
                        date: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                        duration_secs: out.duration_secs,
                        noise_reduction_db: out.report.noise_reduction_db as f32,
                        after_lufs: out.report.after.integrated_lufs as f32,
                        passed: Some(out.report.overall_pass),
                    };
                    (
                        WatchLogEntry {
                            timestamp,
                            file_name,
                            ok: true,
                            output_path: Some(out_str),
                            message: msg,
                        },
                        true,
                        Some(hist),
                    )
                }
                Err(AudioError::Cancelled) => return,
                Err(err) => {
                    warn!("Watch folder processing failed for {}: {err}", path.display());
                    (
                        WatchLogEntry {
                            timestamp,
                            file_name,
                            ok: false,
                            output_path: None,
                            message: err.to_string(),
                        },
                        false,
                        None,
                    )
                }
            };

            if let Some(h) = hist_entry {
                store::add_history(h);
            }

            let snapshot_to_emit = {
                let mut g = cb_inner.lock().unwrap_or_else(|e| e.into_inner());
                if g.session_id != session_id {
                    return;
                }
                if is_ok {
                    g.processed_count += 1;
                }
                g.events.insert(0, entry);
                g.events.truncate(MAX_WATCH_EVENTS);
                (g.app.clone(), g.snapshot())
            };

            if let (Some(app), snap) = snapshot_to_emit {
                let _ = app.emit("watch", snap);
            }
        })
        .map_err(|e| e.to_string())?;

        let watcher_stop_flag = watcher.stop_flag();
        let emit_payload = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.session_id != session_id {
                // Another start/stop happened while starting; detach immediately.
                cancel_flag.store(true, Ordering::SeqCst);
                watcher_stop_flag.store(true, Ordering::SeqCst);
                spawn_detach_drop(watcher);
                return Ok(());
            }
            g.watcher = Some(watcher);
            // Share both stop flags by storing the external cancel flag and also setting watcher's on stop.
            g.stop_flag = Some(Arc::clone(&cancel_flag));
            g.active = true;
            g.folder = Some(folder.clone());
            g.output_dir = output_dir;
            g.snapshot()
        };

        info!("Watch folder started: {}", folder.display());
        if let Some(app) = app_handle {
            let _ = app.emit("watch", emit_payload);
        }
        Ok(())
    }

    /// Immediately signals stop and detaches `FolderWatcher` drop onto a background thread
    /// so callers and the UI thread never block waiting for an in-flight `process_file`.
    pub fn stop(&self) {
        let (watcher, stop_flag, app, snapshot) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.session_id = g.session_id.wrapping_add(1);
            let w = g.watcher.take();
            let sf = g.stop_flag.take();
            let was_active = g.active;
            g.active = false;
            if let Some(ref flag) = sf {
                flag.store(true, Ordering::SeqCst);
            }
            if let Some(ref watcher) = w {
                watcher.stop_flag().store(true, Ordering::SeqCst);
            }
            let snap = if was_active || w.is_some() {
                Some(g.snapshot())
            } else {
                None
            };
            (w, sf, g.app.clone(), snap)
        };

        if let Some(flag) = stop_flag {
            flag.store(true, Ordering::SeqCst);
        }

        if let Some(w) = watcher {
            info!("Stopping watch folder on background thread");
            spawn_detach_drop(w);
        }

        if let (Some(app), Some(snap)) = (app, snapshot) {
            let _ = app.emit("watch", snap);
        }
    }

    pub fn clear_log(&self) {
        let (app, snap) = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.events.clear();
            g.processed_count = 0;
            (g.app.clone(), g.snapshot())
        };
        if let Some(app) = app {
            let _ = app.emit("watch", snap);
        }
    }
}

fn normalize_dir_path(path: &std::path::Path) -> PathBuf {
    let base = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = base.to_string_lossy();
    let trimmed = s.trim_end_matches(['\\', '/']);
    #[cfg(windows)]
    let normalized = trimmed.to_ascii_lowercase();
    #[cfg(not(windows))]
    let normalized = trimmed.to_string();
    PathBuf::from(normalized)
}

fn spawn_detach_drop(mut watcher: FolderWatcher) {
    let _ = std::thread::Builder::new()
        .name("mxp-watch-stop".to_string())
        .spawn(move || {
            watcher.stop();
            drop(watcher);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn normalize_dir_path_handles_trailing_slashes_and_case() {
        let a = normalize_dir_path(Path::new(r"C:\MXP\Watch\"));
        let b = normalize_dir_path(Path::new(r"C:\MXP\Watch"));
        assert_eq!(a, b);

        #[cfg(windows)]
        {
            let c = normalize_dir_path(Path::new(r"c:\mxp\watch/"));
            assert_eq!(a, c);
        }
    }

    #[test]
    fn start_rejects_same_output_dir_without_error_panic() {
        let tmp = mxp_common::proc::TempDir::new("watch_same_dir").expect("temp dir");
        let mgr = WatchManager::new();
        let pipeline = ProcessingPipeline::new().expect("pipeline");
        let err = mgr
            .start(
                pipeline,
                tmp.0.clone(),
                Some(tmp.0.clone()),
                500,
                false,
                ProcessingOptions::default(),
            )
            .unwrap_err();
        assert!(err.contains("idéntica") || err.contains("bucle"));
        assert!(!mgr.status().active);
    }
}

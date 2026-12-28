//! Watch-folder automation built on `notify` v9 with write-stability debouncing,
//! `(len, modified_ns)` tracking, deleted-file pruning, readability checks, and
//! `_MXPAudio` output exclusion to prevent processing feedback loops.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::audio_io::{AUDIO_EXTENSIONS, VIDEO_EXTENSIONS};
use crate::error::{AudioError, AudioResult};

/// Configuration for [`FolderWatcher`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WatchFolderConfig {
    pub folder: PathBuf,
    pub output_dir: Option<PathBuf>,
    pub stability_wait_ms: u64,
    pub recursive: bool,
}

impl Default for WatchFolderConfig {
    fn default() -> Self {
        Self {
            folder: PathBuf::new(),
            output_dir: None,
            stability_wait_ms: 1500,
            recursive: false,
        }
    }
}

/// Active directory watcher that filters supported media files, ignores `_MXPAudio`
/// output artifacts, and waits for file size & mtime stability before emitting paths.
pub struct FolderWatcher {
    stop_flag: Arc<AtomicBool>,
    signal: Arc<(Mutex<Vec<PathBuf>>, Condvar)>,
    watcher: Option<RecommendedWatcher>,
    worker: Option<JoinHandle<()>>,
}

impl FolderWatcher {
    /// Starts watching `config.folder` and invokes `on_file` once each newly written
    /// or updated supported media file stabilizes and is readable.
    pub fn start<F>(config: WatchFolderConfig, on_file: F) -> AudioResult<Self>
    where
        F: Fn(PathBuf) + Send + Sync + 'static,
    {
        if !config.folder.is_dir() {
            return Err(AudioError::InvalidInput(format!(
                "La carpeta vigilada no existe o no es un directorio: {}",
                config.folder.display()
            )));
        }

        let norm_folder = normalize_for_prefix_check(&config.folder);
        let output_dir_norm = config.output_dir.as_deref().map(normalize_for_prefix_check);
        if let Some(ref out_norm) = output_dir_norm
            && out_norm == &norm_folder
        {
            return Err(AudioError::InvalidInput(
                "La carpeta de salida no puede ser idéntica a la carpeta vigilada (evitaría un bucle infinito)."
                    .to_string(),
            ));
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let signal = Arc::new((Mutex::new(Vec::<PathBuf>::new()), Condvar::new()));

        let notify_signal = Arc::clone(&signal);
        let notify_stop = Arc::clone(&stop_flag);
        let watcher_output_dir = output_dir_norm.clone();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if notify_stop.load(Ordering::Relaxed) {
                return;
            }
            let event = match res {
                Ok(ev) => ev,
                Err(err) => {
                    warn!("Watch folder notify error: {err}");
                    return;
                }
            };

            if !is_relevant_event_kind(&event.kind) {
                return;
            }

            let mut pushed = false;
            if let Ok(mut queue) = notify_signal.0.lock() {
                for path in event.paths {
                    if is_candidate_media_path(&path, watcher_output_dir.as_deref()) {
                        queue.push(path);
                        pushed = true;
                    }
                }
            }
            if pushed {
                notify_signal.1.notify_one();
            }
        })
        .map_err(|e| AudioError::Io(std::io::Error::other(format!("Failed to create watcher: {e}"))))?;

        let mode = if config.recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        watcher
            .watch(&config.folder, mode)
            .map_err(|e| AudioError::Io(std::io::Error::other(format!("Failed to watch folder: {e}"))))?;

        let worker_stop = Arc::clone(&stop_flag);
        let worker_signal = Arc::clone(&signal);
        let stability_wait = Duration::from_millis(config.stability_wait_ms.max(50));
        let callback = Arc::new(on_file);

        let worker = thread::Builder::new()
            .name("mxp-folder-watcher".to_string())
            .spawn(move || {
                run_stability_worker(
                    worker_stop,
                    worker_signal,
                    stability_wait,
                    output_dir_norm,
                    callback,
                );
            })
            .map_err(AudioError::Io)?;

        Ok(Self {
            stop_flag,
            signal,
            watcher: Some(watcher),
            worker: Some(worker),
        })
    }

    /// Starts watching `config.folder` and delivers stabilized file paths over an `mpsc::Receiver`.
    pub fn start_channel(config: WatchFolderConfig) -> AudioResult<(Self, mpsc::Receiver<PathBuf>)> {
        let (tx, rx) = mpsc::channel();
        let watcher = Self::start(config, move |path| {
            let _ = tx.send(path);
        })?;
        Ok((watcher, rx))
    }

    /// Returns a clone of the watcher's stop flag for prompt shutdown integration.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop_flag)
    }

    /// Returns `true` if the watcher has not been stopped.
    pub fn is_running(&self) -> bool {
        !self.stop_flag.load(Ordering::Relaxed)
    }

    /// Cleanly stops the filesystem watcher and joins the background stability thread.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.watcher.take();
        self.signal.1.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for FolderWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn file_signature(meta: &fs::Metadata) -> (u64, u128) {
    let len = meta.len();
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (len, modified_ns)
}

fn run_stability_worker<F>(
    stop_flag: Arc<AtomicBool>,
    signal: Arc<(Mutex<Vec<PathBuf>>, Condvar)>,
    stability_wait: Duration,
    output_dir_norm: Option<PathBuf>,
    callback: Arc<F>,
) where
    F: Fn(PathBuf) + Send + Sync + 'static,
{
    #[derive(Clone, Copy)]
    struct PendingState {
        sig: (u64, u128),
        last_changed: Instant,
    }

    let mut pending: HashMap<PathBuf, PendingState> = HashMap::new();
    let mut emitted_sigs: HashMap<PathBuf, (u64, u128)> = HashMap::new();
    let poll_step = Duration::from_millis(25)
        .min(stability_wait / 2)
        .max(Duration::from_millis(10));

    while !stop_flag.load(Ordering::Relaxed) {
        {
            let mut guard = match signal.0.lock() {
                Ok(g) => g,
                Err(_) => break,
            };

            if guard.is_empty() && pending.is_empty() {
                let (new_guard, _) = match signal.1.wait_timeout(guard, Duration::from_millis(100)) {
                    Ok(res) => res,
                    Err(_) => break,
                };
                guard = new_guard;
            }

            let now = Instant::now();
            for path in guard.drain(..) {
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                if !is_candidate_media_path(&path, output_dir_norm.as_deref()) {
                    continue;
                }
                let sig = fs::metadata(&path)
                    .map(|m| file_signature(&m))
                    .unwrap_or((0, 0));
                pending
                    .entry(path)
                    .and_modify(|st| {
                        if st.sig != sig {
                            st.sig = sig;
                            st.last_changed = now;
                        }
                    })
                    .or_insert(PendingState {
                        sig,
                        last_changed: now,
                    });
            }
        }

        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        // Prune deleted files so recreated/overwritten fixed-size files re-trigger cleanly.
        emitted_sigs.retain(|p, _| p.exists());

        if pending.is_empty() {
            continue;
        }

        // Interruptible short sleep so stop() returns promptly.
        let deadline = Instant::now() + poll_step;
        while Instant::now() < deadline {
            if stop_flag.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }

        let now = Instant::now();
        let mut ready: Vec<PathBuf> = Vec::new();
        let mut dropped: HashSet<PathBuf> = HashSet::new();

        for (path, state) in pending.iter_mut() {
            if stop_flag.load(Ordering::Relaxed) {
                return;
            }
            let Ok(meta) = fs::metadata(path) else {
                emitted_sigs.remove(path);
                dropped.insert(path.clone());
                continue;
            };
            if !meta.is_file() {
                dropped.insert(path.clone());
                continue;
            }

            let cur_sig = file_signature(&meta);
            if cur_sig != state.sig {
                state.sig = cur_sig;
                state.last_changed = now;
            } else if cur_sig.0 > 0 && now.duration_since(state.last_changed) >= stability_wait {
                if emitted_sigs.get(path).copied() != Some(cur_sig) {
                    // Verify file is unlocked/readable before emitting.
                    if fs::File::open(path).is_ok() {
                        emitted_sigs.insert(path.clone(), cur_sig);
                        ready.push(path.clone());
                        dropped.insert(path.clone());
                    } else {
                        // Still locked by writer (e.g. OBS); keep waiting.
                        state.last_changed = now;
                    }
                } else {
                    dropped.insert(path.clone());
                }
            }
        }

        for p in dropped {
            pending.remove(&p);
        }

        for path in ready {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            debug!("Watch folder emitting stabilized file: {}", path.display());
            callback(path);
        }
    }
}

fn is_relevant_event_kind(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
    )
}

/// Returns `true` if `path` has a supported audio/video extension and is not an `_MXPAudio`
/// output, temporary file, or inside `output_dir`.
pub fn is_candidate_media_path(path: &Path, output_dir_norm: Option<&Path>) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };

    if file_name.starts_with('.') || file_name.starts_with(".tmp_") {
        return false;
    }

    let lower_name = file_name.to_ascii_lowercase();
    if lower_name.contains("_mxpaudio") || lower_name.ends_with(".part") {
        return false;
    }

    if let Some(out_dir) = output_dir_norm {
        let norm_path = normalize_for_prefix_check(path);
        if norm_path.starts_with(out_dir) {
            return false;
        }
    }

    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower_ext = ext.to_ascii_lowercase();

    AUDIO_EXTENSIONS.iter().any(|&e| e == lower_ext)
        || VIDEO_EXTENSIONS.iter().any(|&e| e == lower_ext)
}

/// Normalizes paths for cross-platform prefix comparison (strips Windows `\\?\` UNC verbatim
/// prefix and lowercases on Windows for case-insensitive matching).
fn normalize_for_prefix_check(path: &Path) -> PathBuf {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canon.to_string_lossy();
    #[cfg(windows)]
    {
        let stripped = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            s.into_owned()
        };
        let normalized = stripped.replace('/', r"\").to_lowercase();
        PathBuf::from(normalized.trim_end_matches('\\').to_string())
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(s.into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use uuid::Uuid;

    #[test]
    fn filters_extensions_and_ignores_mxpaudio_outputs() {
        assert!(is_candidate_media_path(Path::new("C:/obs/take1.mkv"), None));
        assert!(is_candidate_media_path(Path::new("C:/obs/voice.WAV"), None));
        assert!(is_candidate_media_path(Path::new("C:/obs/voice.opus"), None));
        assert!(is_candidate_media_path(Path::new("C:/obs/clip.m2ts"), None));
        assert!(!is_candidate_media_path(
            Path::new("C:/obs/take1_MXPAudio.wav"),
            None
        ));
        assert!(!is_candidate_media_path(
            Path::new("C:/obs/notes.txt"),
            None
        ));
    }

    #[test]
    fn rejects_output_dir_equal_to_watched_folder() {
        let dir = std::env::temp_dir().join(format!("mxp_watcher_same_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = WatchFolderConfig {
            folder: dir.clone(),
            output_dir: Some(dir.clone()),
            stability_wait_ms: 100,
            recursive: false,
        };
        let res = FolderWatcher::start_channel(cfg);
        assert!(matches!(res, Err(AudioError::InvalidInput(_))));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_detects_new_file_and_ignores_mxpaudio_output() {
        let dir = std::env::temp_dir().join(format!("mxp_watcher_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let cfg = WatchFolderConfig {
            folder: dir.clone(),
            output_dir: None,
            stability_wait_ms: 120,
            recursive: false,
        };

        let (mut watcher, rx) = FolderWatcher::start_channel(cfg).unwrap();
        assert!(watcher.is_running());

        thread::sleep(Duration::from_millis(100));

        let ignored = dir.join("clip_MXPAudio.wav");
        fs::write(&ignored, b"RIFF0000WAVE").unwrap();

        let target = dir.join("obs_recording.wav");
        {
            let mut f = fs::File::create(&target).unwrap();
            f.write_all(b"RIFF").unwrap();
            f.flush().unwrap();
            thread::sleep(Duration::from_millis(60));
            f.write_all(b"1234WAVEfmt ").unwrap();
            f.flush().unwrap();
        }

        let detected = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("watcher should emit stabilized obs_recording.wav");
        assert_eq!(
            detected.file_name().and_then(|n| n.to_str()),
            Some("obs_recording.wav")
        );

        assert!(rx.recv_timeout(Duration::from_millis(350)).is_err());

        watcher.stop();
        assert!(!watcher.is_running());
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Almacenamiento JSON atómico para ajustes e historial en `%APPDATA%\MXPDenoiser`.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::binaries::atomic_replace;
use crate::paths;

/// Límite máximo de entradas guardadas en el historial (más recientes primero).
pub const HISTORY_LIMIT: usize = 500;

static LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Lee y deserializa un archivo JSON. Devuelve `None` si no existe o es inválido.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn temp_path_for(dest: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut os: OsString = dest.as_os_str().to_os_string();
    os.push(format!(".tmp.{}.{seq}", std::process::id()));
    PathBuf::from(os)
}

/// Escritura atómica: escribe a un archivo temporal en la misma carpeta,
/// ejecuta `sync_all()` y reemplaza `path` sin borrar nunca el destino antes
/// de que el rename tenga éxito.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("no se pudo crear la carpeta {}: {e}", parent.display()))?;
    }

    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| format!("no se pudo serializar JSON para {}: {e}", path.display()))?;
    let tmp = temp_path_for(path);

    let result = (|| -> Result<(), String> {
        let mut f = File::create(&tmp)
            .map_err(|e| format!("no se pudo crear temporal {}: {e}", tmp.display()))?;
        f.write_all(&bytes)
            .map_err(|e| format!("error escribiendo {}: {e}", tmp.display()))?;
        f.flush()
            .map_err(|e| format!("error vaciando buffer {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("error sincronizando {}: {e}", tmp.display()))?;
        drop(f);
        atomic_replace(&tmp, path)
            .map_err(|e| format!("no se pudo reemplazar {}: {e}", path.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }

    result
}

/// Entrada del historial de procesamiento de audio.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    #[serde(default)]
    pub id: String,
    pub title: String,
    pub source_path: String,
    pub output_path: String,
    pub tool_kind: String,
    pub format: String,
    pub date: String,
    #[serde(default)]
    pub duration_secs: f64,
    #[serde(default)]
    pub noise_reduction_db: f32,
    #[serde(default)]
    pub after_lufs: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<bool>,
}

/// Carga el historial completo desde `%APPDATA%\MXPDenoiser\history.json`.
pub fn history() -> Vec<HistoryEntry> {
    history_at(&paths::history_path())
}

fn history_at_unlocked(path: &Path) -> Vec<HistoryEntry> {
    read_json(path).unwrap_or_default()
}

pub fn history_at(path: &Path) -> Vec<HistoryEntry> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    history_at_unlocked(path)
}

/// Agrega una entrada al inicio del historial, recortando a [`HISTORY_LIMIT`].
pub fn add_history(entry: HistoryEntry) {
    if let Err(e) = add_history_at(&paths::history_path(), entry) {
        tracing::warn!("No se pudo guardar el historial: {e}");
    }
}

pub fn add_history_at(path: &Path, entry: HistoryEntry) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = history_at_unlocked(path);
    list.insert(0, entry);
    list.truncate(HISTORY_LIMIT);
    write_json(path, &list)
}

/// Vacía el historial persistido.
pub fn clear_history() {
    if let Err(e) = clear_history_at(&paths::history_path()) {
        tracing::warn!("No se pudo limpiar el historial: {e}");
    }
}

pub fn clear_history_at(path: &Path) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_json(path, &Vec::<HistoryEntry>::new())
}

/// Carga los ajustes como objeto JSON libre (`{}` si no existen o son inválidos).
pub fn load_settings() -> Value {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match read_json(&paths::settings_path()) {
        Some(v @ Value::Object(_)) => v,
        _ => Value::Object(Default::default()),
    }
}

/// Guarda los ajustes de forma atómica y thread-safe, devolviendo el error si falla.
pub fn try_save_settings(value: &Value) -> Result<(), String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_json(&paths::settings_path(), value)
}

/// Guarda los ajustes de forma atómica y thread-safe (registra advertencia si falla).
pub fn save_settings(value: &Value) {
    if let Err(e) = try_save_settings(value) {
        tracing::warn!("No se pudieron guardar los ajustes: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::TempDir;

    fn sample_entry(i: usize) -> HistoryEntry {
        HistoryEntry {
            id: format!("id-{i}"),
            title: format!("Audio {i}"),
            source_path: format!("C:/in/{i}.wav"),
            output_path: format!("C:/out/{i}.wav"),
            tool_kind: "denoise".into(),
            format: "WAV".into(),
            date: "2026-12-26 00:00:00".into(),
            duration_secs: 12.5,
            noise_reduction_db: 14.0,
            after_lufs: -16.0,
            passed: Some(true),
        }
    }

    #[test]
    fn write_and_read_json_round_trip_and_overwrite() {
        let dir = TempDir::new("store_rw").unwrap();
        let file = dir.0.join("nested").join("data.json");

        let v1 = serde_json::json!({ "preset": "podcast", "gain": 3 });
        write_json(&file, &v1).unwrap();
        assert_eq!(read_json::<Value>(&file), Some(v1));

        let v2 = serde_json::json!({ "preset": "voice", "gain": -1 });
        write_json(&file, &v2).unwrap();
        assert_eq!(read_json::<Value>(&file), Some(v2));
    }

    #[test]
    fn history_keeps_newest_first_and_caps_at_500() {
        let dir = TempDir::new("store_hist").unwrap();
        let path = dir.0.join("history.json");

        for i in 0..505 {
            add_history_at(&path, sample_entry(i)).unwrap();
        }

        let items = history_at(&path);
        assert_eq!(items.len(), HISTORY_LIMIT);
        assert_eq!(items[0].id, "id-504");
        assert_eq!(items[HISTORY_LIMIT - 1].id, "id-5");

        clear_history_at(&path).unwrap();
        assert!(history_at(&path).is_empty());
    }

    #[test]
    fn concurrent_add_history_preserves_all_entries() {
        let dir = TempDir::new("store_conc").unwrap();
        let path = dir.0.join("history.json");

        std::thread::scope(|s| {
            for t in 0..8usize {
                let p = &path;
                s.spawn(move || {
                    for i in 0..15usize {
                        add_history_at(p, sample_entry(t * 100 + i)).unwrap();
                    }
                });
            }
        });

        let items = history_at(&path);
        assert_eq!(items.len(), 8 * 15);
    }
}

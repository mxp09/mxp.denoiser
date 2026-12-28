//! Rutas de datos de la app.
//!
//! Todo lo que la app escribe vive bajo %APPDATA%\MXPDenoiser, %LOCALAPPDATA%\MXPDenoiser
//! o %TEMP%\MXPDenoiser_previews — nunca junto al ejecutable.

use std::path::PathBuf;

use crate::version::APP_ID;

fn ensure_dir(path: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&path);
    path
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `%APPDATA%\MXPDenoiser` (con respaldo a home o temp). Se crea si no existe.
pub fn app_data_dir() -> PathBuf {
    let base = non_empty_env_path("APPDATA")
        .or_else(|| non_empty_env_path("USERPROFILE"))
        .or_else(|| non_empty_env_path("HOME"))
        .unwrap_or_else(std::env::temp_dir);
    ensure_dir(base.join(APP_ID))
}

/// `%LOCALAPPDATA%\MXPDenoiser` (con respaldo a `app_data_dir()`). Se crea si no existe.
pub fn local_data_dir() -> PathBuf {
    match non_empty_env_path("LOCALAPPDATA") {
        Some(base) => ensure_dir(base.join(APP_ID)),
        None => app_data_dir(),
    }
}

/// `%APPDATA%\MXPDenoiser\bin` — binarios descargados o extraídos por el usuario (FFmpeg).
pub fn user_bin_dir() -> PathBuf {
    ensure_dir(app_data_dir().join("bin"))
}

/// `%APPDATA%\MXPDenoiser\logs` — nunca junto al ejecutable.
pub fn logs_dir() -> PathBuf {
    ensure_dir(app_data_dir().join("logs"))
}

/// `%LOCALAPPDATA%\MXPDenoiser\models` — compatible con v1.1.
pub fn models_dir() -> PathBuf {
    ensure_dir(local_data_dir().join("models"))
}

/// `%TEMP%\MXPDenoiser_previews` — archivos temporales de previsualización.
pub fn previews_root_dir() -> PathBuf {
    ensure_dir(std::env::temp_dir().join("MXPDenoiser_previews"))
}

/// Carpeta donde reside el ejecutable actual.
pub fn install_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Carpeta de herramientas incluidas con el instalador (`MXP_TOOLS_DIR` o `install_dir()\bin`).
pub fn bundled_bin_dir() -> PathBuf {
    if let Some(dir) = non_empty_env_path("MXP_TOOLS_DIR") {
        return dir;
    }
    install_dir().join("bin")
}

/// Carpeta de FFmpeg incluido offline (`bundled_bin_dir()\ffmpeg`).
pub fn bundled_ffmpeg_dir() -> PathBuf {
    bundled_bin_dir().join("ffmpeg")
}

/// Carpeta de ONNX Runtime incluido offline (`bundled_bin_dir()\ort`).
pub fn bundled_ort_dir() -> PathBuf {
    bundled_bin_dir().join("ort")
}

/// `%APPDATA%\MXPDenoiser\settings.json`.
pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

/// `%APPDATA%\MXPDenoiser\history.json`.
pub fn history_path() -> PathBuf {
    app_data_dir().join("history.json")
}

/// `%APPDATA%\MXPDenoiser\queue.json`.
pub fn queue_path() -> PathBuf {
    app_data_dir().join("queue.json")
}

/// `%APPDATA%\MXPDenoiser\update.json`.
pub fn update_state_path() -> PathBuf {
    app_data_dir().join("update.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_paths_are_non_empty_and_consistent() {
        let app = app_data_dir();
        let local = local_data_dir();
        let ubin = user_bin_dir();
        let logs = logs_dir();
        let models = models_dir();
        let previews = previews_root_dir();
        let install = install_dir();
        let bundled = bundled_bin_dir();
        let bundled_ffmpeg = bundled_ffmpeg_dir();
        let bundled_ort = bundled_ort_dir();
        let settings = settings_path();
        let history = history_path();
        let queue = queue_path();
        let update = update_state_path();

        for p in [
            &app,
            &local,
            &ubin,
            &logs,
            &models,
            &previews,
            &install,
            &bundled,
            &bundled_ffmpeg,
            &bundled_ort,
            &settings,
            &history,
            &queue,
            &update,
        ] {
            assert!(!p.as_os_str().is_empty(), "path should not be empty: {p:?}");
        }

        assert_eq!(app.file_name().and_then(|s| s.to_str()), Some(APP_ID));
        assert_eq!(local.file_name().and_then(|s| s.to_str()), Some(APP_ID));
        assert_eq!(ubin, app.join("bin"));
        assert_eq!(logs, app.join("logs"));
        assert_eq!(models, local.join("models"));
        assert_eq!(
            previews.file_name().and_then(|s| s.to_str()),
            Some("MXPDenoiser_previews")
        );
        assert_eq!(bundled_ffmpeg, bundled.join("ffmpeg"));
        assert_eq!(bundled_ort, bundled.join("ort"));
        assert_eq!(settings, app.join("settings.json"));
        assert_eq!(history, app.join("history.json"));
        assert_eq!(queue, app.join("queue.json"));
        assert_eq!(update, app.join("update.json"));
    }
}

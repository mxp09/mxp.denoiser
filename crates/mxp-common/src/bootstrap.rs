//! Instalación silenciosa de dependencias invocada por Inno Setup (`--setup-deps`).
//!
//! No realiza descargas automáticas sin firma: exige FFmpeg ya incluido offline
//! o un archivo local explícito mediante `--ffmpeg-zip <ruta>`.

use std::path::{Path, PathBuf};

use crate::binaries::{FFmpegManager, extract_ffmpeg_from_zip};

fn log_info(msg: &str) {
    tracing::info!("{msg}");
    println!("{msg}");
}

fn log_error(msg: &str) {
    tracing::error!("{msg}");
    println!("{msg}");
}

/// Instala y verifica FFmpeg desde un ZIP local explícito.
///
/// Devuelve `0` si `ffmpeg` y `ffprobe` quedan verificados, `1` en caso contrario.
pub fn run_setup(ffmpeg_zip: Option<&Path>) -> i32 {
    let mut mgr = FFmpegManager::new();

    if mgr.is_ready() {
        log_info("FFmpeg ya estaba instalado y responde.");
        log_info("LISTO");
        return 0;
    }

    let Some(zip_path) = ffmpeg_zip else {
        log_error("ERROR: falta el argumento --ffmpeg-zip <ruta> (no se descargan binarios sin firma).");
        log_info("INCOMPLETO");
        return 1;
    };

    if !zip_path.is_file() {
        log_error(&format!(
            "ERROR: el archivo ZIP de FFmpeg no existe o no es un archivo: {}",
            zip_path.display()
        ));
        log_info("INCOMPLETO");
        return 1;
    }

    log_info(&format!("Instalando FFmpeg desde {}...", zip_path.display()));
    if let Err(err) = extract_ffmpeg_from_zip(zip_path) {
        log_error(&format!("ERROR extrayendo FFmpeg: {err}"));
        log_info("INCOMPLETO");
        return 1;
    }

    mgr.refresh();
    if mgr.is_ready() {
        log_info("FFmpeg verificado.");
        log_info("LISTO");
        0
    } else {
        log_error(&format!(
            "ERROR: FFmpeg no quedó utilizable (faltan: {:?}).",
            mgr.missing()
        ));
        log_info("INCOMPLETO");
        1
    }
}

/// Revisa si `args` contiene `--setup-deps` (y `--ffmpeg-zip <ruta>`).
///
/// Devuelve `Some(codigo_salida)` si se ejecutó el setup, o `None` en arranque normal.
pub fn maybe_run_from_args(args: &[String]) -> Option<i32> {
    if !args.iter().any(|a| a == "--setup-deps") {
        return None;
    }

    let flag_pos = args.iter().position(|a| a == "--ffmpeg-zip");
    if let Some(idx) = flag_pos {
        match args.get(idx + 1) {
            Some(val) if !val.starts_with('-') => Some(run_setup(Some(Path::new(val)))),
            _ => {
                log_error("ERROR: --ffmpeg-zip requiere una ruta de archivo válida.");
                log_info("INCOMPLETO");
                Some(1)
            }
        }
    } else {
        let ffmpeg_zip: Option<PathBuf> = None;
        Some(run_setup(ffmpeg_zip.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maybe_run_returns_none_without_flag() {
        let args = vec!["MXP_Denoiser.exe".to_string(), "--self-test".to_string()];
        assert_eq!(maybe_run_from_args(&args), None);
    }

    #[test]
    fn maybe_run_rejects_missing_ffmpeg_zip_value() {
        let args = vec![
            "MXP_Denoiser.exe".to_string(),
            "--setup-deps".to_string(),
            "--ffmpeg-zip".to_string(),
        ];
        assert_eq!(maybe_run_from_args(&args), Some(1));
    }

    #[test]
    fn run_setup_returns_error_for_nonexistent_zip_when_ffmpeg_missing() {
        // Si el entorno de test no tiene ffmpeg en PATH, debe devolver 1.
        // Si sí tiene ffmpeg instalado, run_setup devolverá 0 porque ya está listo.
        let mgr = FFmpegManager::new();
        let nonexistent = Path::new("C:/__mxp_missing__/ffmpeg.zip");
        let code = run_setup(Some(nonexistent));
        if mgr.is_ready() {
            assert_eq!(code, 0);
        } else {
            assert_eq!(code, 1);
        }
    }
}

//! Logging diario en `%APPDATA%\MXPDenoiser\logs\mxp-denoiser.log.YYYY-MM-DD`.
//!
//! Mantiene los últimos 7 archivos diarios y respeta `RUST_LOG` (por defecto `info`).
//! Incluye [`redact`] para ocultar claves y tokens en URLs antes de registrarlas.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

/// Cantidad máxima de archivos diarios conservados en la carpeta de logs.
pub const MAX_LOG_FILES: usize = 7;

static LOG_INIT: OnceLock<()> = OnceLock::new();
static LOG_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

/// Elimina logs diarios antiguos dejando únicamente los `keep` más recientes.
pub fn cleanup_old_logs(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut logs: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            if !path.is_file() {
                return None;
            }
            let name = path.file_name()?.to_str()?;
            let is_mxp_log = name.starts_with("mxp-denoiser.log")
                || (name.starts_with("mxp-denoiser.") && name.ends_with(".log"));
            if !is_mxp_log {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();

    logs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, old_path) in logs.into_iter().skip(keep) {
        let _ = fs::remove_file(old_path);
    }
}

/// Inicializa el logging global hacia `%APPDATA%\MXPDenoiser\logs\mxp-denoiser.log`.
///
/// Devuelve `Some(WorkerGuard)` la primera vez para que `main` lo mantenga vivo
/// hasta salir y garantice el flush de los registros. Llamadas posteriores son
/// seguras (idempotentes) y devuelven `None`.
pub fn init() -> Option<WorkerGuard> {
    let mut guard_out = None;
    LOG_INIT.get_or_init(|| {
        let dir = crate::paths::logs_dir();
        cleanup_old_logs(&dir, MAX_LOG_FILES);

        let appender = match tracing_appender::rolling::RollingFileAppender::builder()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("mxp-denoiser.log")
            .build(&dir)
        {
            Ok(a) => a,
            Err(err) => {
                eprintln!("No se pudo inicializar el archivo de log en {}: {err}", dir.display());
                return;
            }
        };
        let (writer, guard) = tracing_appender::non_blocking(appender);
        let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

        if tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(writer)
            .with_ansi(false)
            .with_target(false)
            .try_init()
            .is_ok()
        {
            tracing::info!("=== Sesión iniciada ===");
            guard_out = Some(guard);
        }
    });
    guard_out
}

/// Variante conveniente que conserva el `WorkerGuard` en un `OnceLock` estático.
pub fn setup_logging() -> Option<()> {
    if let Some(guard) = init() {
        let _ = LOG_GUARD.set(guard);
    }
    Some(())
}

/// Quita credenciales (`user:pass@`) y lo que va tras `?` o `#` en cada enlace
/// para no filtrar tokens ni claves en registros que el usuario pueda enviar a soporte.
pub fn redact(text: &str) -> String {
    static USERINFO_RE: OnceLock<regex::Regex> = OnceLock::new();
    static QUERY_RE: OnceLock<regex::Regex> = OnceLock::new();
    let userinfo_re = USERINFO_RE
        .get_or_init(|| regex::Regex::new(r"(?i)(https?://)[^/\s@]+@").expect("regex"));
    let query_re = QUERY_RE
        .get_or_init(|| regex::Regex::new(r"(?i)(https?://[^\s?#]+)[?#]\S+").expect("regex"));
    let step1 = userinfo_re.replace_all(text, "$1***@");
    query_re.replace_all(&step1, "$1?…").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::TempDir;

    #[test]
    fn private_part_of_links_is_removed() {
        let s = redact("falló https://x.com/v/1?token=abc#z y https://y.com/a fin");
        assert_eq!(s, "falló https://x.com/v/1?… y https://y.com/a fin");
        let s2 = redact("cred HTTPS://user:secret@x.com/api?key=123");
        assert_eq!(s2, "cred HTTPS://***@x.com/api?…");
    }

    #[test]
    fn cleanup_old_logs_keeps_last_7() {
        let dir = TempDir::new("log_retention").unwrap();
        for day in 1..=10u32 {
            let file = dir.0.join(format!("mxp-denoiser.log.2026-12-{day:02}"));
            fs::write(&file, format!("log {day}")).unwrap();
            // Pequeña pausa para garantizar mtimes distintos en sistemas con granularidad gruesa.
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        // Un archivo ajeno no debe borrarse.
        let other = dir.0.join("notes.txt");
        fs::write(&other, "keep").unwrap();

        cleanup_old_logs(&dir.0, MAX_LOG_FILES);

        let remaining: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();

        assert!(remaining.contains(&"notes.txt".to_string()));
        let log_count = remaining
            .iter()
            .filter(|n| n.starts_with("mxp-denoiser.log."))
            .count();
        assert_eq!(log_count, MAX_LOG_FILES);
    }

    #[test]
    fn init_is_idempotent() {
        let _guard = init();
        assert!(init().is_none());
        assert_eq!(setup_logging(), Some(()));
    }
}

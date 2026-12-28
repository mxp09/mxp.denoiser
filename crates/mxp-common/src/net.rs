//! Red: descargas HTTPS verificadas con reanudación por trozos (Range)
//! y errores traducidos a español claro.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::binaries::atomic_replace;
use crate::proc::{CANCELLED, Cancel};

/// Tamaño de cada petición Range (16 MiB).
const CHUNK: u64 = 16 << 20;
/// Timeout por trozo: tolera conexiones lentas (~60 KB/s).
const CHUNK_TIME: Duration = Duration::from_secs(280);
/// Número máximo de reintentos con backoff exponencial por fallo transitorio.
const MAX_RETRIES: u32 = 5;

/// Traduce errores de `ureq` a mensajes comprensibles en español.
pub fn explain(e: &ureq::Error) -> String {
    let raw = crate::logs::redact(&e.to_string());
    let low = raw.to_lowercase();
    if low.contains("certificate") && (low.contains("expired") || low.contains("not yet valid")) {
        "la fecha u hora de tu PC está mal y la conexión segura falla (ajústala en Configuración → Hora e idioma)".into()
    } else if low.contains("certificate") || low.contains("tls") || low.contains("ssl") {
        format!(
            "conexión segura rechazada (¿antivirus o proxy de empresa inspeccionando HTTPS?): {raw}"
        )
    } else if low.contains("dns") || low.contains("resolve") || low.contains("no such host") {
        "sin conexión a internet (no se encuentra el servidor)".into()
    } else if low.contains("timed out") || low.contains("timeout") {
        "la conexión tardó demasiado; revisa tu internet".into()
    } else if let ureq::Error::StatusCode(code) = e {
        format!("el servidor respondió con error {code}")
    } else {
        format!("error de red: {raw}")
    }
}

/// Comprueba que `url` use estrictamente HTTPS, tenga host no vacío y no contenga
/// caracteres de control ni espacios.
pub fn validate_https_url(url: &str) -> Result<(), String> {
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("La URL debe usar estrictamente https://.".into());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("La URL debe usar estrictamente https://.".into());
    }
    Ok(())
}

/// Comprueba que `hash` sea exactamente un digest SHA-256 de 64 caracteres hexadecimales.
pub fn is_valid_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Calcula el SHA-256 en hexadecimal minúsculas de un archivo en disco.
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("no se pudo abrir archivo: {e}"))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .map_err(|e| format!("error calculando huella SHA-256: {e}"))?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// Cliente HTTP de la app. TLS nativo del sistema con `PlatformVerifier`
/// (funciona tras antivirus/proxies corporativos con certificado raíz propio).
/// Nunca baja a HTTP.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .https_only(true)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(20)))
        .user_agent(concat!("MXP-Denoiser/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Descarga el cuerpo de una URL HTTPS como texto UTF-8.
pub fn get_text(url: &str) -> Result<String, String> {
    get_text_with_accept(url, None)
}

/// Igual que [`get_text`], permitiendo indicar cabecera `Accept` opcional.
pub fn get_text_with_accept(url: &str, accept: Option<&str>) -> Result<String, String> {
    validate_https_url(url)?;
    let http = agent(Duration::from_secs(30));
    let mut req = http.get(url);
    if let Some(value) = accept {
        req = req.header("Accept", value);
    }
    req.call()
        .map_err(|e| explain(&e))?
        .into_body()
        .read_to_string()
        .map_err(|e| format!("error leyendo respuesta del servidor: {e}"))
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os: OsString = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn sleep_cancellable(duration: Duration, cancel: &Cancel) -> Result<(), String> {
    let step = Duration::from_millis(100);
    let mut remaining = duration;
    while !remaining.is_zero() {
        cancel.check()?;
        let wait = remaining.min(step);
        std::thread::sleep(wait);
        remaining = remaining.saturating_sub(wait);
    }
    cancel.check()
}

fn parse_content_range(header: &str) -> Option<(u64, u64, u64)> {
    let rest = header.trim().strip_prefix("bytes ")?;
    let (range, total_str) = rest.split_once('/')?;
    let (start_str, end_str) = range.split_once('-')?;
    let start: u64 = start_str.trim().parse().ok()?;
    let end: u64 = end_str.trim().parse().ok()?;
    let total: u64 = total_str.trim().parse().ok()?;
    if end < start || total == 0 || end >= total {
        return None;
    }
    Some((start, end, total))
}

/// Descarga un archivo HTTPS en trozos resumibles de 16 MiB hacia `<dest>.part`,
/// verifica su huella SHA-256 obligatoria (64 hex) y lo mueve atómicamente a `dest`.
///
/// Falla en cerrado si la URL no es HTTPS, si `expected_sha256` no tiene 64 dígitos
/// hexadecimales o si la huella no coincide (en cuyo caso elimina el archivo `.part`).
pub fn download_verified(
    url: &str,
    dest: &Path,
    expected_sha256: &str,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    validate_https_url(url)?;
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256(&expected) {
        return Err(
            "La huella SHA-256 esperada no es válida (debe tener 64 caracteres hexadecimales)."
                .into(),
        );
    }
    cancel.check()?;

    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("no se pudo crear la carpeta destino: {e}"))?;
    }

    let part = part_path_for(dest);
    let http = agent(CHUNK_TIME);
    let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let (mut total, mut fails) = (u64::MAX, 0u32);

    while have < total {
        cancel.check()?;
        match chunk(&http, url, &part, &mut have, &mut total, cancel, on_progress) {
            Ok(()) => fails = 0,
            Err(e) if e == CANCELLED => return Err(e),
            Err(e) => {
                fails += 1;
                if fails >= MAX_RETRIES {
                    return Err(e);
                }
                sleep_cancellable(Duration::from_secs(1 << fails), cancel)?;
            }
        }
    }

    let actual = sha256_file_hex(&part)?;
    if actual != expected {
        let _ = fs::remove_file(&part);
        return Err(
            "la descarga no coincide con su huella SHA-256 publicada y se ha descartado; vuelve a intentarlo"
                .into(),
        );
    }

    atomic_replace(&part, dest)
        .map_err(|e| format!("no se pudo instalar el archivo descargado: {e}"))?;
    Ok(())
}

fn chunk(
    agent: &ureq::Agent,
    url: &str,
    part: &Path,
    have: &mut u64,
    total: &mut u64,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let range_end = (*have).saturating_add(CHUNK - 1);
    let resp = match agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .header("Range", &format!("bytes={have}-{range_end}"))
        .call()
    {
        // 416: ya estaba entero de un intento anterior; lo confirmará el SHA-256.
        Err(ureq::Error::StatusCode(416)) if *have > 0 => {
            *total = *have;
            return Ok(());
        }
        r => r.map_err(|e| explain(&e))?,
    };

    let header = |k: &str| {
        resp.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .map(String::from)
    };

    if resp.status() == 206 {
        let Some((start, _end, range_total)) =
            header("content-range").and_then(|v| parse_content_range(&v))
        else {
            return Err("respuesta incompleta del servidor".into());
        };
        if start != *have {
            return Err("el servidor devolvió un rango inesperado durante la reanudación".into());
        }
        *total = range_total;
    } else {
        // El servidor no admite rangos: reescribe el archivo desde el byte 0.
        *have = 0;
        *total = header("content-length")
            .and_then(|v| v.parse().ok())
            .ok_or("el servidor no indica el tamaño del archivo")?;
    }

    let disk = |e: std::io::Error| format!("no se puede guardar la descarga: {e}");
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(*have == 0)
        .open(part)
        .map_err(disk)?;
    if *have > 0 {
        file.set_len(*have).map_err(disk)?;
    }
    file.seek(SeekFrom::Start(*have)).map_err(disk)?;

    let mut body = resp.into_body().into_reader();
    let mut buf = vec![0u8; 1 << 18];
    let before = *have;

    loop {
        cancel.check()?;
        let n = body
            .read(&mut buf)
            .map_err(|e| format!("se cortó la descarga: {e}"))?;
        if n == 0 {
            return if *have > before {
                file.flush().map_err(disk)?;
                Ok(())
            } else {
                Err("el servidor cortó la descarga".into())
            };
        }
        file.write_all(&buf[..n]).map_err(disk)?;
        *have += n as u64;
        on_progress(*have, *total);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_https_urls() {
        assert!(validate_https_url("https://github.com/mxp09/mxp.denoiser").is_ok());
        assert!(validate_https_url("http://github.com/mxp09/mxp.denoiser").is_err());
        assert!(validate_https_url("file:///C:/Windows/System32").is_err());
        assert!(validate_https_url("https://").is_err());
        assert!(validate_https_url("https:///path").is_err());
        assert!(validate_https_url("https://example.com/with space").is_err());
        assert!(validate_https_url("https://example.com/\r\nInjected").is_err());
    }

    #[test]
    fn parses_content_range_strictly() {
        assert_eq!(parse_content_range("bytes 0-99/1000"), Some((0, 99, 1000)));
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((100, 199, 200)));
        assert_eq!(parse_content_range("bytes 100-50/200"), None);
        assert_eq!(parse_content_range("bytes 0-200/200"), None);
        assert_eq!(parse_content_range("bytes 0-99/*"), None);
        assert_eq!(parse_content_range("bytes */200"), None);
        assert_eq!(parse_content_range("items 0-99/200"), None);
    }

    #[test]
    fn sleep_cancellable_exits_promptly_on_cancel() {
        let cancel = Cancel::default();
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            c2.cancel();
        });
        let start = std::time::Instant::now();
        assert_eq!(
            sleep_cancellable(Duration::from_secs(10), &cancel).err().unwrap(),
            CANCELLED
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn validates_strict_64_hex_sha256() {
        let good = "0123456789abcdefABCDEF01234567890123456789abcdef0123456789abcdef";
        assert!(is_valid_sha256(good));
        assert!(!is_valid_sha256("abc123"));
        assert!(!is_valid_sha256(&"a".repeat(63)));
        assert!(!is_valid_sha256(&"a".repeat(65)));
        assert!(!is_valid_sha256(&format!("{}g", "a".repeat(63))));
    }

    #[test]
    fn download_verified_rejects_http_and_bad_sha256_before_network() {
        let dest = std::env::temp_dir().join("mxp_net_should_not_exist.bin");
        let valid_sha = "a".repeat(64);
        assert!(
            download_verified(
                "http://example.com/file.bin",
                &dest,
                &valid_sha,
                &Cancel::default(),
                &mut |_, _| {}
            )
            .is_err()
        );
        assert!(
            download_verified(
                "https://example.com/file.bin",
                &dest,
                "not-a-sha256",
                &Cancel::default(),
                &mut |_, _| {}
            )
            .is_err()
        );
        assert!(!dest.exists());
    }

    #[test]
    fn explain_status_code() {
        assert_eq!(
            explain(&ureq::Error::StatusCode(404)),
            "el servidor respondió con error 404"
        );
    }
}

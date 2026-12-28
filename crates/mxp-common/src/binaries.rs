//! Resolución, verificación y extracción segura de binarios externos (FFmpeg).
//!
//! Regla principal: un binario no se considera válido porque el archivo exista,
//! sino porque **se ejecuta y responde** (`-version` con código de salida 0).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use zip::ZipArchive;

use crate::{paths, platform};

const VERIFY_TIMEOUT: Duration = Duration::from_secs(10);
const REQUIRED_FFMPEG_BINS: [&str; 2] = ["ffmpeg.exe", "ffprobe.exe"];
/// Tope de tamaño descomprimido por entrada ZIP (512 MiB) para evitar zip bombs.
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// Tope total descomprimido por extracción ZIP (1.5 GiB) contra zip bombs multi-archivo.
const MAX_TOTAL_BYTES: u64 = 1536 * 1024 * 1024;
/// Número máximo de archivos extraídos desde un ZIP de FFmpeg.
const MAX_EXTRACTED_FILES: usize = 256;

static TOOL_CACHE: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();

fn tool_cache() -> &'static Mutex<HashMap<String, PathBuf>> {
    TOOL_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Limpia la caché en memoria de rutas verificadas.
pub fn invalidate_tool_cache() {
    tool_cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os: OsString = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn bak_path_for(dest: &Path) -> PathBuf {
    let mut os: OsString = dest.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

/// Reemplazo atómico seguro: **nunca** elimina `dest` antes de que `rename` tenga éxito.
///
/// Estrategia: verifica que `src_part` exista antes de tocar `dest`, renombra
/// `dest -> dest.bak`, renombra `src_part -> dest` y elimina `dest.bak`. Si el
/// segundo rename falla, restaura `dest.bak -> dest` y reintenta hasta 5 veces
/// con backoff progresivo.
pub fn atomic_replace(src_part: &Path, dest: &Path) -> io::Result<()> {
    fs::symlink_metadata(src_part)?;

    let bak = bak_path_for(dest);
    let mut last_err = None;
    let mut moved_existing = false;

    for attempt in 0..5 {
        if !moved_existing && fs::symlink_metadata(dest).is_ok() {
            let _ = fs::remove_file(&bak);
            match fs::rename(dest, &bak) {
                Ok(()) => moved_existing = true,
                Err(err) => {
                    last_err = Some(err);
                    if attempt < 4 {
                        thread::sleep(Duration::from_millis(80 * (attempt + 1) as u64));
                    }
                    continue;
                }
            }
        }

        match fs::rename(src_part, dest) {
            Ok(()) => {
                if moved_existing {
                    let _ = fs::remove_file(&bak);
                }
                return Ok(());
            }
            Err(err) => {
                last_err = Some(err);
                if attempt < 4 {
                    thread::sleep(Duration::from_millis(80 * (attempt + 1) as u64));
                }
            }
        }
    }

    if moved_existing
        && let Err(restore_err) = fs::rename(&bak, dest)
    {
        tracing::warn!(
            "No se pudo restaurar {} tras fallo de reemplazo: {restore_err}",
            dest.display()
        );
    }

    Err(last_err.unwrap_or_else(|| io::Error::other("atomic rename failed")))
}

/// Ejecuta `[path, "-version"]` sin ventana visible y con timeout de 10 s.
///
/// Devuelve `true` únicamente si el ejecutable existe y sale con código 0.
pub fn verify_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }

    let mut cmd = Command::new(path);
    cmd.arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    platform::hide_console(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return false,
    };

    let deadline = Instant::now() + VERIFY_TIMEOUT;
    let mut sleep_ms = 5u64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                thread::sleep(Duration::from_millis(sleep_ms));
                sleep_ms = (sleep_ms * 2).min(50);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Busca una herramienta (`ffmpeg`, `ffprobe`, etc.) en orden de prioridad:
/// 1. `paths::bundled_ffmpeg_dir()` (`<tools_dir>\ffmpeg`)
/// 2. `paths::bundled_bin_dir()` (`MXP_TOOLS_DIR` o `<exe_dir>\bin`)
/// 3. `paths::user_bin_dir().join("ffmpeg")` (`%APPDATA%\MXPDenoiser\bin\ffmpeg`)
/// 4. `paths::user_bin_dir()` (`%APPDATA%\MXPDenoiser\bin`)
/// 5. Todas las coincidencias en `PATH` (`which::which_all`)
///
/// Cachea en memoria el primer candidato que pase [`verify_executable`].
pub fn resolve_tool(name: &str) -> Option<PathBuf> {
    let key = name.to_ascii_lowercase();
    {
        let mut cache = tool_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.get(&key) {
            if cached.is_file() {
                return Some(cached.clone());
            }
            cache.remove(&key);
        }
    }

    let exe_name = if cfg!(windows) && !key.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    let mut candidates = vec![
        paths::bundled_ffmpeg_dir().join(&exe_name),
        paths::bundled_bin_dir().join(&exe_name),
        paths::user_bin_dir().join("ffmpeg").join(&exe_name),
        paths::user_bin_dir().join(&exe_name),
    ];

    if let Ok(all_from_path) = which::which_all(name) {
        candidates.extend(all_from_path);
    }

    let found = candidates
        .into_iter()
        .find(|candidate| verify_executable(candidate))?;

    tool_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, found.clone());

    Some(found)
}

fn validate_zip_entry_name(raw_name: &str) -> Result<Vec<String>> {
    if raw_name.is_empty() || raw_name.chars().any(|c| c.is_control()) {
        bail!("Nombre de entrada inválido en ZIP");
    }
    let normalized = raw_name.replace('\\', "/");
    if normalized.starts_with('/') {
        bail!("Ruta absoluta no permitida en ZIP: {raw_name}");
    }
    let path = Path::new(&normalized);
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("Nombre no UTF-8 en ZIP: {raw_name}"))?;
                if s.contains(':') {
                    bail!("Nombre inseguro (flujo alternativo) en ZIP: {raw_name}");
                }
                if s.ends_with('.') || s.ends_with(' ') {
                    bail!("Nombre de segmento inválido en ZIP: {raw_name}");
                }
                parts.push(s.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Ruta insegura (path traversal) en ZIP: {raw_name}");
            }
        }
    }
    Ok(parts)
}

fn should_extract_ffmpeg_entry(parts: &[String]) -> Option<String> {
    let file_name = parts.last()?;
    let lower = file_name.to_ascii_lowercase();
    let is_target_file =
        REQUIRED_FFMPEG_BINS.contains(&lower.as_str()) || lower.ends_with(".dll");
    if !is_target_file {
        return None;
    }

    // Acepta archivos en la raíz del ZIP o directamente dentro de una carpeta `bin/`.
    let in_root = parts.len() == 1;
    let in_bin_dir = parts.len() >= 2 && parts[parts.len() - 2].eq_ignore_ascii_case("bin");
    if !in_root && !in_bin_dir {
        return None;
    }

    if let Some(canon) = REQUIRED_FFMPEG_BINS
        .iter()
        .find(|wanted| lower == **wanted)
    {
        Some((*canon).to_string())
    } else {
        Some(file_name.clone())
    }
}

/// Extrae `ffmpeg.exe`, `ffprobe.exe` y DLLs compañeras de `bin/` hacia `user_bin_dir()\ffmpeg`.
pub fn extract_ffmpeg_from_zip(zip_path: &Path) -> Result<()> {
    let dest_dir = paths::user_bin_dir().join("ffmpeg");
    extract_ffmpeg_from_zip_to(zip_path, &dest_dir)?;
    invalidate_tool_cache();
    Ok(())
}

/// Variante con carpeta destino explícita (permite pruebas aisladas sin tocar `%APPDATA%`).
pub fn extract_ffmpeg_from_zip_to(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(zip_path)
        .with_context(|| format!("No se pudo abrir el zip {}", zip_path.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .with_context(|| format!("ZIP inválido: {}", zip_path.display()))?;

    // Primera pasada de validación sin escribir nada en disco: detecta traversal,
    // symlinks, duplicados, binarios faltantes y zip bombs por tamaño declarado.
    let mut plan: Vec<(usize, String)> = Vec::new();
    let mut required_found = [false; 2];
    let mut seen_names = HashSet::new();
    let mut declared_total: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_symlink() {
            bail!("El archivo ZIP contiene un enlace simbólico no permitido: {}", entry.name());
        }
        let parts = validate_zip_entry_name(entry.name())?;
        if entry.is_dir() {
            continue;
        }

        let Some(out_name) = should_extract_ffmpeg_entry(&parts) else {
            continue;
        };

        let lower_name = out_name.to_ascii_lowercase();
        if !seen_names.insert(lower_name.clone()) {
            bail!("El archivo ZIP contiene entradas duplicadas para {out_name}");
        }

        if plan.len() >= MAX_EXTRACTED_FILES {
            bail!("El archivo ZIP contiene demasiados archivos (máximo {MAX_EXTRACTED_FILES})");
        }

        if entry.size() > MAX_ENTRY_BYTES {
            bail!(
                "Entrada demasiado grande en ZIP ({out_name}: {} bytes; máximo {MAX_ENTRY_BYTES})",
                entry.size()
            );
        }

        declared_total = declared_total.saturating_add(entry.size());
        if declared_total > MAX_TOTAL_BYTES {
            bail!(
                "El tamaño total descomprimido del ZIP supera el máximo permitido ({MAX_TOTAL_BYTES} bytes)"
            );
        }

        if let Some(idx) = REQUIRED_FFMPEG_BINS
            .iter()
            .position(|wanted| *wanted == lower_name.as_str())
        {
            required_found[idx] = true;
        }

        plan.push((i, out_name));
    }

    for (idx, found) in required_found.iter().enumerate() {
        if !found {
            bail!("El archivo ZIP no contiene {}", REQUIRED_FFMPEG_BINS[idx]);
        }
    }

    fs::create_dir_all(dest_dir)
        .with_context(|| format!("No se pudo crear {}", dest_dir.display()))?;

    let mut total_copied: u64 = 0;
    for (i, out_name) in plan {
        let entry = archive.by_index(i)?;
        let target = dest_dir.join(&out_name);
        let part = part_path_for(&target);
        let _ = fs::remove_file(&part);

        let remaining_total = MAX_TOTAL_BYTES.saturating_sub(total_copied);
        let entry_cap = MAX_ENTRY_BYTES.min(remaining_total);

        let write_res = (|| -> Result<u64> {
            let mut out = File::create(&part)
                .with_context(|| format!("No se pudo crear {}", part.display()))?;
            let copied = io::copy(&mut entry.take(entry_cap.saturating_add(1)), &mut out)?;
            if copied > MAX_ENTRY_BYTES {
                bail!("La entrada {out_name} supera el tamaño máximo permitido ({MAX_ENTRY_BYTES} bytes)");
            }
            if copied > remaining_total {
                bail!(
                    "El tamaño total descomprimido del ZIP supera el máximo permitido ({MAX_TOTAL_BYTES} bytes)"
                );
            }
            out.flush()?;
            drop(out);
            atomic_replace(&part, &target)?;
            Ok(copied)
        })();

        match write_res {
            Ok(copied) => total_copied = total_copied.saturating_add(copied),
            Err(err) => {
                let _ = fs::remove_file(&part);
                return Err(err);
            }
        }
    }

    Ok(())
}

/// Administra y cachea las rutas verificadas de `ffmpeg` y `ffprobe`.
#[derive(Debug, Clone)]
pub struct FFmpegManager {
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
}

impl Default for FFmpegManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FFmpegManager {
    /// Crea el gestor resolviendo las rutas actuales disponibles.
    pub fn new() -> Self {
        let mut mgr = Self {
            ffmpeg: None,
            ffprobe: None,
        };
        mgr.refresh();
        mgr
    }

    /// Ruta verificada de `ffmpeg`, si está disponible.
    pub fn ffmpeg(&self) -> Option<&Path> {
        self.ffmpeg.as_deref()
    }

    /// Ruta verificada de `ffprobe`, si está disponible.
    pub fn ffprobe(&self) -> Option<&Path> {
        self.ffprobe.as_deref()
    }

    /// `true` si tanto `ffmpeg` como `ffprobe` están listos y verificados.
    pub fn is_ready(&self) -> bool {
        self.ffmpeg.is_some() && self.ffprobe.is_some()
    }

    /// Lista de herramientas faltantes (`"ffmpeg"`, `"ffprobe"`).
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.ffmpeg.is_none() {
            out.push("ffmpeg");
        }
        if self.ffprobe.is_none() {
            out.push("ffprobe");
        }
        out
    }

    /// Invalida la caché y re-evalúa las rutas desde disco/PATH.
    pub fn refresh(&mut self) {
        invalidate_tool_cache();
        self.ffmpeg = resolve_tool("ffmpeg");
        self.ffprobe = resolve_tool("ffprobe");
    }

    /// Verifica que FFmpeg esté disponible offline o mediante un ZIP verificado.
    ///
    /// Por seguridad, ya no realiza descargas automáticas sin firma verificada.
    pub fn ensure(&mut self, mut progress_cb: impl FnMut(&str, f32)) -> Result<()> {
        self.refresh();
        if self.is_ready() {
            progress_cb("FFmpeg listo", 100.0);
            return Ok(());
        }

        let missing = self.missing().join(", ");
        progress_cb("FFmpeg no encontrado", -1.0);
        bail!(
            "No se encontraron {missing}. FFmpeg se distribuye offline con el instalador de MXP Denoiser o puede instalarse desde un ZIP verificado con `--setup-deps --ffmpeg-zip <ruta>`."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::TempDir;

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn verify_executable_rejects_missing_and_non_executable_files() {
        let missing = std::env::temp_dir().join("mxp_nonexistent_tool_12345.exe");
        assert!(!verify_executable(&missing));

        let dir = TempDir::new("verify_exec").unwrap();
        let fake = dir.0.join("fake.exe");
        fs::write(&fake, b"not an exe").unwrap();
        assert!(!verify_executable(&fake));
    }

    #[test]
    fn atomic_replace_replaces_and_preserves_dest_on_failure() {
        let dir = TempDir::new("atomic_rep").unwrap();
        let dest = dir.0.join("target.bin");
        let part = dir.0.join("target.bin.part");

        fs::write(&dest, b"old-data").unwrap();
        fs::write(&part, b"new-data").unwrap();
        atomic_replace(&part, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new-data");
        assert!(!part.exists());
        assert!(!bak_path_for(&dest).exists());

        // Si el archivo origen no existe, el destino previo debe conservarse intacto.
        let missing = dir.0.join("missing.part");
        assert!(atomic_replace(&missing, &dest).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"new-data");
    }

    #[test]
    fn extract_ffmpeg_from_zip_fails_when_missing_binaries() {
        let dir = TempDir::new("zip_missing").unwrap();
        let zip_path = dir.0.join("empty.zip");
        write_zip(&zip_path, &[("readme.txt", b"hello")]);
        let err = extract_ffmpeg_from_zip_to(&zip_path, &dir.0.join("out")).unwrap_err();
        assert!(err.to_string().contains("ffmpeg.exe"));
    }

    #[test]
    fn extract_ffmpeg_from_zip_extracts_bins_and_dlls_from_bin_dir() {
        let dir = TempDir::new("zip_shared").unwrap();
        let zip_path = dir.0.join("ffmpeg-shared.zip");
        let out = dir.0.join("out");
        write_zip(
            &zip_path,
            &[
                ("ffmpeg-7.0/bin/ffmpeg.exe", b"ff"),
                ("ffmpeg-7.0/bin/ffprobe.exe", b"fp"),
                ("ffmpeg-7.0/bin/avcodec-61.dll", b"dll"),
                ("ffmpeg-7.0/doc/ignored.dll", b"no"),
            ],
        );
        extract_ffmpeg_from_zip_to(&zip_path, &out).unwrap();
        assert_eq!(fs::read(out.join("ffmpeg.exe")).unwrap(), b"ff");
        assert_eq!(fs::read(out.join("ffprobe.exe")).unwrap(), b"fp");
        assert_eq!(fs::read(out.join("avcodec-61.dll")).unwrap(), b"dll");
        assert!(!out.join("ignored.dll").exists());
    }

    #[test]
    fn atomic_replace_handles_missing_dest_stale_bak_and_missing_src() {
        let dir = TempDir::new("atomic_rep_edges").unwrap();
        let dest = dir.0.join("fresh.bin");
        let part = dir.0.join("fresh.bin.part");
        let bak = bak_path_for(&dest);

        // Destino aún no existe.
        fs::write(&part, b"initial").unwrap();
        atomic_replace(&part, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"initial");
        assert!(!bak.exists());

        // Existe un .bak antiguo previo.
        fs::write(&bak, b"stale-backup").unwrap();
        fs::write(&part, b"updated").unwrap();
        atomic_replace(&part, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"updated");
        assert!(!bak.exists());

        // Si src_part no existe, no toca dest ni crea .bak.
        let missing = dir.0.join("does_not_exist.part");
        assert!(atomic_replace(&missing, &dest).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"updated");
        assert!(!bak.exists());
    }

    #[test]
    fn extract_ffmpeg_from_zip_rejects_traversal_and_duplicates() {
        let dir = TempDir::new("zip_bad").unwrap();

        let traversal = dir.0.join("traversal.zip");
        write_zip(&traversal, &[("ffmpeg.exe", b"ff"), ("../evil.exe", b"bad")]);
        let out1 = dir.0.join("out1");
        let err = extract_ffmpeg_from_zip_to(&traversal, &out1).unwrap_err();
        assert!(err.to_string().contains("path traversal"));
        assert!(!out1.exists());

        let ads = dir.0.join("ads.zip");
        write_zip(
            &ads,
            &[
                ("ffmpeg.exe", b"ff"),
                ("ffprobe.exe", b"fp"),
                ("bin/evil.dll:stream", b"bad"),
            ],
        );
        let out_ads = dir.0.join("out_ads");
        let err = extract_ffmpeg_from_zip_to(&ads, &out_ads).unwrap_err();
        assert!(err.to_string().contains("flujo alternativo"));
        assert!(!out_ads.exists());

        let dup = dir.0.join("dup.zip");
        write_zip(
            &dup,
            &[
                ("ffmpeg.exe", b"one"),
                ("pkg/bin/ffmpeg.exe", b"two"),
                ("ffprobe.exe", b"fp"),
            ],
        );
        let out2 = dir.0.join("out2");
        let err = extract_ffmpeg_from_zip_to(&dup, &out2).unwrap_err();
        assert!(err.to_string().contains("duplicadas"));
        assert!(!out2.exists());
    }

    #[test]
    fn extract_ffmpeg_from_zip_rejects_missing_ffprobe_without_partial_write() {
        let dir = TempDir::new("zip_partial").unwrap();
        let zip_path = dir.0.join("only_ffmpeg.zip");
        let out = dir.0.join("out");
        write_zip(&zip_path, &[("bin/ffmpeg.exe", b"ff")]);
        let err = extract_ffmpeg_from_zip_to(&zip_path, &out).unwrap_err();
        assert!(err.to_string().contains("ffprobe.exe"));
        assert!(!out.exists());
    }

    #[test]
    fn extract_ffmpeg_from_zip_rejects_symlink_entry() {
        let dir = TempDir::new("zip_symlink").unwrap();
        let zip_path = dir.0.join("sym.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.add_symlink("bin/ffmpeg.exe", "../target", options)
                .unwrap();
            zip.finish().unwrap();
        }
        let out = dir.0.join("out");
        let err = extract_ffmpeg_from_zip_to(&zip_path, &out).unwrap_err();
        assert!(err.to_string().contains("enlace simbólico"));
        assert!(!out.exists());
    }
}

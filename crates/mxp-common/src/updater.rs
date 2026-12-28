//! Comprobación, verificación criptográfica (Ed25519 + SHA-256) y lanzamiento
//! de actualizaciones desde GitHub Releases.
//!
//! Contrato compartido con MXP Suite v5: nada se descarga ni se ejecuta sin
//! `SHA256SUMS.txt`, su firma `SHA256SUMS.txt.sig` verificada con Ed25519
//! (`verify_strict`), validación del nombre del instalador y URLs `https://`.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine, prelude::BASE64_STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::proc::{Cancel, TempDir};
use crate::{net, paths, store, version};

/// Intervalo mínimo entre comprobaciones automáticas (6 horas).
pub const CHECK_INTERVAL_SECS: u64 = 6 * 3600;
/// Clave pública Ed25519 compartida con MXP Suite v5 (`scripts/sign.py`).
pub const PUBLIC_KEY: &str = "MPyiULpVFi65k7V8EMMNk2sVOmBTCbnmi/ibs09hMpM=";

const CHECKSUM_ASSET: &str = "SHA256SUMS.txt";
const SIG_ASSET: &str = "SHA256SUMS.txt.sig";
const NOT_SIGNED_MSG: &str =
    "La actualización no lleva una firma válida de MXP Suite: descarga rechazada.";

#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

/// Información de una versión nueva disponible en GitHub Releases.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub download_url: String,
    pub asset_name: String,
    pub size: u64,
    pub checksum_url: Option<String>,
    #[serde(default)]
    pub sig_url: Option<String>,
}

/// Instalador ya verificado y aislado en una carpeta temporal propia.
pub struct StagedUpdate {
    pub path: PathBuf,
    dir: TempDir,
}

impl StagedUpdate {
    /// Lanza el instalador con `current_dir` apuntando a la carpeta temporal aislada
    /// y desacopla la limpieza del directorio para que Inno Setup pueda leerlo.
    pub fn launch(self) -> Result<(), String> {
        let mut cmd = Command::new(&self.path);
        cmd.current_dir(&self.dir.0);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(DETACHED_PROCESS);
        }
        cmd.spawn()
            .map_err(|e| format!("No se pudo abrir el instalador: {e}"))?;
        // El instalador aún necesita esta carpeta después de que salga la app.
        std::mem::forget(self.dir);
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct UpdateState {
    #[serde(default)]
    last_check: u64,
    #[serde(default)]
    skipped_version: Option<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d+(?:\.\d+)+)").expect("valid version regex"))
}

static STATE_LOCK: Mutex<()> = Mutex::new(());

fn split_version(text: &str) -> (Vec<u64>, Option<&str>) {
    let trimmed = text.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = without_v.split('+').next().unwrap_or("");
    let (core_str, pre) = match without_build.split_once('-') {
        Some((core, rest)) if !rest.is_empty() && !core.chars().any(|c| c.is_ascii_digit()) => {
            match rest.split_once('-') {
                Some((c, p)) if !p.is_empty() => (c, Some(p)),
                Some((c, _)) => (c, None),
                None => (rest, None),
            }
        }
        Some((core, rest)) if !rest.is_empty() => (core, Some(rest)),
        Some((core, _)) => (core, None),
        None => (without_build, None),
    };
    let nums: Vec<u64> = core_str
        .split('.')
        .filter(|s| !s.is_empty())
        .filter_map(|p| p.parse::<u64>().ok())
        .collect();
    let core = if nums.is_empty() { vec![0] } else { nums };
    (core, pre)
}

/// Convierte `"v2.0.1-beta"` o `"2.0.1"` en `[2, 0, 1]`.
pub fn parse_version(text: &str) -> Vec<u64> {
    split_version(text).0
}

fn cmp_prerelease_ident(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// Compara dos versiones tolerando etiquetas `-prerelease` (SemVer).
/// Una versión estable es siempre mayor que una prerelease del mismo núcleo
/// (`"2.0.1" > "2.0.1-beta"`).
pub fn cmp_versions(candidate: &str, current: &str) -> Ordering {
    let (mut a, a_pre) = split_version(candidate);
    let (mut b, b_pre) = split_version(current);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);

    match a.cmp(&b) {
        Ordering::Equal => match (a_pre, b_pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(pa), Some(pb)) => {
                let mut ia = pa.split('.');
                let mut ib = pb.split('.');
                loop {
                    match (ia.next(), ib.next()) {
                        (None, None) => return Ordering::Equal,
                        (None, Some(_)) => return Ordering::Less,
                        (Some(_), None) => return Ordering::Greater,
                        (Some(xa), Some(xb)) => {
                            let c = cmp_prerelease_ident(xa, xb);
                            if c != Ordering::Equal {
                                return c;
                            }
                        }
                    }
                }
            }
        },
        other => other,
    }
}

/// Devuelve `true` si `candidate` es estrictamente mayor que `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    cmp_versions(candidate, current) == Ordering::Greater
}

/// Valida el nombre del instalador contra path traversal, caracteres de control,
/// prefijo esperado, extensión `.exe` y versión exacta `v<version>.exe`.
pub fn validate_asset_name(name: &str, asset_prefix: &str, version: &str) -> Result<(), String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(|c| c.is_control())
    {
        return Err(format!("Nombre de instalador inseguro rechazado: {name}"));
    }
    if !name.starts_with(asset_prefix) || !name.ends_with(".exe") {
        return Err(format!(
            "El archivo publicado no es un instalador válido de MXP Denoiser: {name}"
        ));
    }
    let has_version_suffix = name.ends_with(&format!("_v{version}.exe"))
        || name.ends_with(&format!("-v{version}.exe"))
        || name == format!("{asset_prefix}v{version}.exe");
    if !has_version_suffix {
        return Err("El instalador publicado no corresponde a esa versión.".into());
    }
    Ok(())
}

/// Busca el hash SHA-256 de `name` dentro de `SHA256SUMS.txt` (case-insensitive).
///
/// Tolera BOM UTF-8 (`\u{feff}`) y prefijo `*` en el nombre de archivo.
/// Solo acepta digests estrictamente de 64 caracteres hexadecimales.
pub fn find_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let clean_line = line.trim_start_matches('\u{feff}');
        let mut parts = clean_line.split_whitespace();
        let hash = parts.next()?.trim_start_matches('\u{feff}');
        let file = parts.next()?.trim_start_matches('*');
        let file_name = Path::new(file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(file);
        if file_name.eq_ignore_ascii_case(name) && net::is_valid_sha256(hash) {
            Some(hash.to_ascii_lowercase())
        } else {
            None
        }
    })
}

/// Verifica estrictamente una firma Ed25519 en Base64 contra `data`.
pub fn signature_ok(data: &[u8], sig_b64: &str, pub_key_b64: &str) -> bool {
    let decode = |s: &str| BASE64_STANDARD.decode(s.trim()).ok();
    (|| {
        let key_bytes: [u8; 32] = decode(pub_key_b64)?.try_into().ok()?;
        let key = VerifyingKey::from_bytes(&key_bytes).ok()?;
        let sig = Signature::from_slice(&decode(sig_b64)?).ok()?;
        key.verify_strict(data, &sig).ok()
    })()
    .is_some()
}

/// Convierte un release de GitHub en `UpdateInfo` si corresponde a esta app.
pub fn parse_release(release: &GitHubRelease) -> Option<UpdateInfo> {
    parse_release_with_prefix(release, version::ASSET_PREFIX)
}

pub fn parse_release_with_prefix(
    release: &GitHubRelease,
    asset_prefix: &str,
) -> Option<UpdateInfo> {
    if release.draft || release.prerelease {
        return None;
    }

    let installer = release.assets.iter().find(|asset| {
        asset.name.starts_with(asset_prefix)
            && asset.name.ends_with(".exe")
            && net::validate_https_url(&asset.browser_download_url).is_ok()
    })?;

    let re = version_regex();
    let version = re
        .captures(&release.tag_name)
        .or_else(|| re.captures(&installer.name))?
        .get(1)?
        .as_str()
        .to_string();

    validate_asset_name(&installer.name, asset_prefix, &version).ok()?;

    let find_https_asset = |name: &str| {
        release
            .assets
            .iter()
            .find(|a| a.name == name && net::validate_https_url(&a.browser_download_url).is_ok())
            .map(|a| a.browser_download_url.clone())
    };

    Some(UpdateInfo {
        version,
        tag: release.tag_name.clone(),
        notes: release.body.as_deref().unwrap_or("").trim().to_string(),
        download_url: installer.browser_download_url.clone(),
        asset_name: installer.name.clone(),
        size: installer.size,
        checksum_url: find_https_asset(CHECKSUM_ASSET),
        sig_url: find_https_asset(SIG_ASSET),
    })
}

/// Gestor de comprobación de actualizaciones con persistencia atómica en `update.json`.
#[derive(Debug, Clone)]
pub struct UpdateChecker {
    repo: String,
    current_version: String,
    asset_prefix: String,
    state_path: PathBuf,
}

impl Default for UpdateChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateChecker {
    /// Crea el checker con los metadatos oficiales de `version.rs` y `paths::update_state_path()`.
    pub fn new() -> Self {
        Self {
            repo: version::GITHUB_REPO.to_string(),
            current_version: version::APP_VERSION.to_string(),
            asset_prefix: version::ASSET_PREFIX.to_string(),
            state_path: paths::update_state_path(),
        }
    }

    /// Constructor configurable (útil para tests sin tocar `%APPDATA%`).
    pub fn with_config(
        repo: impl Into<String>,
        current_version: impl Into<String>,
        asset_prefix: impl Into<String>,
        state_path: PathBuf,
    ) -> Self {
        Self {
            repo: repo.into(),
            current_version: current_version.into(),
            asset_prefix: asset_prefix.into(),
            state_path,
        }
    }

    fn read_state(&self) -> UpdateState {
        store::read_json(&self.state_path).unwrap_or_default()
    }

    fn write_state(&self, state: &UpdateState) {
        if let Err(err) = store::write_json(&self.state_path, state) {
            tracing::warn!("No se pudo guardar el estado de actualizaciones: {err}");
        }
    }

    /// Marca `version` como omitida para no volver a ofrecerla en comprobaciones automáticas.
    pub fn skip_version(&self, version: &str) {
        let _g = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.read_state();
        state.skipped_version = Some(version.to_string());
        self.write_state(&state);
    }

    /// Indica si `version` fue marcada como omitida por el usuario.
    pub fn is_skipped(&self, version: &str) -> bool {
        self.read_state().skipped_version.as_deref() == Some(version)
    }

    /// Consulta GitHub Releases y devuelve la actualización más reciente para esta app.
    pub fn fetch_latest(&self) -> Result<Option<UpdateInfo>, String> {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=30",
            self.repo
        );
        let body = net::get_text_with_accept(&url, Some("application/vnd.github+json"))?;
        let releases: Vec<GitHubRelease> =
            serde_json::from_str(&body).map_err(|e| format!("JSON inválido de GitHub: {e}"))?;

        let best = releases
            .iter()
            .filter_map(|r| parse_release_with_prefix(r, &self.asset_prefix))
            .max_by(|a, b| cmp_versions(&a.version, &b.version));

        Ok(best)
    }

    fn filter_candidate(&self, candidate: Option<UpdateInfo>, state: &UpdateState, force: bool) -> Option<UpdateInfo> {
        let info = candidate?;
        if !is_newer(&info.version, &self.current_version) {
            return None;
        }
        if !force && state.skipped_version.as_deref() == Some(info.version.as_str()) {
            return None;
        }
        Some(info)
    }

    /// Comprueba si hay una versión más nueva disponible.
    ///
    /// Cuando `force == true`, ignora tanto el intervalo de 6 horas como `skipped_version`.
    /// Cuando `force == false`, respeta ambos.
    pub fn check(&self, force: bool) -> Result<Option<UpdateInfo>, String> {
        let initial_state = self.read_state();
        let now = now_secs();
        if !force && now.saturating_sub(initial_state.last_check) < CHECK_INTERVAL_SECS {
            return Ok(None);
        }

        let latest = self.fetch_latest()?;

        // Relee el estado bajo cerrojo para no pisar un `skip_version` concurrente.
        let state = {
            let _g = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut fresh = self.read_state();
            fresh.last_check = now;
            self.write_state(&fresh);
            fresh
        };

        Ok(self.filter_candidate(latest, &state, force))
    }
}

/// Descarga el instalador en una carpeta temporal aislada y verifica en cerrado:
/// 1. URLs estrictamente `https://` y nombre de instalador válido (`v<version>.exe`).
/// 2. Presencia de `SHA256SUMS.txt` y `SHA256SUMS.txt.sig`.
/// 3. Firma Ed25519 válida con `PUBLIC_KEY`.
/// 4. Digest SHA-256 exacto (64 hex) del instalador descargado.
pub fn download_and_verify(
    info: &UpdateInfo,
    cancel: &Cancel,
    mut progress_cb: impl FnMut(&str, f32),
) -> Result<StagedUpdate, String> {
    download_and_verify_with_key(info, PUBLIC_KEY, cancel, &mut progress_cb)
}

fn download_and_verify_with_key(
    info: &UpdateInfo,
    pub_key: &str,
    cancel: &Cancel,
    progress_cb: &mut dyn FnMut(&str, f32),
) -> Result<StagedUpdate, String> {
    cancel.check()?;
    validate_asset_name(&info.asset_name, version::ASSET_PREFIX, &info.version)?;
    net::validate_https_url(&info.download_url)?;

    let (checksum_url, sig_url) = info
        .checksum_url
        .as_deref()
        .zip(info.sig_url.as_deref())
        .ok_or_else(|| NOT_SIGNED_MSG.to_string())?;
    net::validate_https_url(checksum_url)?;
    net::validate_https_url(sig_url)?;

    progress_cb("Obteniendo sumas y firma Ed25519...", 2.0);
    let sums_text = net::get_text(checksum_url)?;
    let sig_text = net::get_text(sig_url)?;
    if !signature_ok(sums_text.as_bytes(), &sig_text, pub_key) {
        return Err(NOT_SIGNED_MSG.to_string());
    }

    let expected_hash = find_sum(&sums_text, &info.asset_name)
        .ok_or_else(|| format!("{} no figura con un hash válido en SHA256SUMS.txt.", info.asset_name))?;

    let dir = TempDir::new("update")?;
    let dest = dir.0.join(&info.asset_name);
    let msg = format!("Descargando versión {}...", info.version);
    progress_cb(&msg, 5.0);

    net::download_verified(
        &info.download_url,
        &dest,
        &expected_hash,
        cancel,
        &mut |done, total| {
            if total > 0 {
                let ratio = (done as f64 / total as f64).clamp(0.0, 1.0) as f32;
                progress_cb(&msg, 5.0 + ratio * 92.0);
            }
        },
    )?;

    progress_cb("Actualización verificada y lista", 100.0);
    Ok(StagedUpdate { path: dest, dir })
}

/// Lanza un instalador desde una ruta en proceso desacoplado (`DETACHED_PROCESS` en Windows),
/// estableciendo su directorio padre como `current_dir`.
pub fn launch_installer(path: &Path) -> Result<(), String> {
    let mut cmd = Command::new(path);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        cmd.current_dir(parent);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(DETACHED_PROCESS);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("No se pudo abrir el instalador: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn version_parsing_and_prerelease_comparison() {
        assert_eq!(parse_version("v2.0.0"), vec![2, 0, 0]);
        assert_eq!(parse_version("V2.10.3-rc1"), vec![2, 10, 3]);
        assert!(is_newer("2.0.1", "2.0.0"));
        assert!(is_newer("2.10.0", "2.9.9"));
        assert!(is_newer("2.0.0.1", "2.0.0"));
        assert!(!is_newer("2.0.0", "2.0.0"));
        assert!(!is_newer("1.9.9", "2.0.0"));
        assert!(!is_newer("2.0", "2.0.0"));

        // Prerelease semantics
        assert!(is_newer("2.0.1", "2.0.1-beta"));
        assert!(!is_newer("2.0.1-beta", "2.0.1"));
        assert!(is_newer("2.0.1-beta.2", "2.0.1-beta.1"));
        assert!(is_newer("2.0.1-beta.10", "2.0.1-beta.2"));
        assert!(is_newer("2.0.1-rc.1", "2.0.1-beta.9"));
        assert_eq!(cmp_versions("2.0.1-alpha+build.1", "2.0.1-alpha+build.2"), Ordering::Equal);
        assert_eq!(cmp_versions("release-2.0.1", "2.0.1"), Ordering::Equal);
        assert_eq!(cmp_versions("2.0.1-alpha.1", "2.0.1-alpha.beta"), Ordering::Less);
    }

    #[test]
    fn find_sum_enforces_64_hex_case_insensitive_and_bom() {
        let valid_hash = "AABBCC11223344556677889900AABBCCDDEEFF0011223344556677889900AABB";
        let lower_hash = valid_hash.to_ascii_lowercase();
        let other_hash = "deadbeef".repeat(8);
        let sums = format!(
            "\u{feff}{valid_hash}  MXP_Denoiser_Setup_v2.0.1.exe\n{other_hash} *otro.exe\nshort  mal.exe\n"
        );
        assert_eq!(
            find_sum(&sums, "mxp_denoiser_setup_v2.0.1.exe").as_deref(),
            Some(lower_hash.as_str())
        );
        assert_eq!(find_sum(&sums, "OTRO.EXE").as_deref(), Some(other_hash.as_str()));
        assert_eq!(find_sum(&sums, "mal.exe"), None);
        assert_eq!(find_sum(&sums, "inexistente.exe"), None);
    }

    #[test]
    fn validates_asset_name_against_traversal_and_mismatch() {
        assert!(validate_asset_name("MXP_Denoiser_Setup_v2.1.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_ok());
        assert!(validate_asset_name("MXP_Denoiser_Setup_../v2.1.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Denoiser_Setup/v2.1.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Denoiser_Setup\\v2.1.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Denoiser_Setup_v2.1.0.exe\n", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Denoiser_Setup_v2.0.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Denoiser_Setup_dev2.1.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Downloader_Setup_v2.1.0.exe", "MXP_Denoiser_Setup", "2.1.0").is_err());
        assert!(validate_asset_name("MXP_Denoiser_Setup_v2.1.0.zip", "MXP_Denoiser_Setup", "2.1.0").is_err());
    }

    #[test]
    fn ed25519_signature_verification() {
        let key = SigningKey::from_bytes(&[9; 32]);
        let pub_b64 = BASE64_STANDARD.encode(key.verifying_key().to_bytes());
        let payload = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  MXP_Denoiser_Setup_v2.1.0.exe\n";
        let sig_b64 = BASE64_STANDARD.encode(key.sign(payload).to_bytes());

        assert!(signature_ok(payload, &format!("{sig_b64}\n"), &pub_b64));
        assert!(!signature_ok(b"tampered", &sig_b64, &pub_b64));
        assert!(!signature_ok(payload, &sig_b64, PUBLIC_KEY));
        assert!(!signature_ok(payload, "not-base64!!!", &pub_b64));
    }

    #[test]
    fn parse_release_filters_draft_prerelease_insecure_urls_and_other_assets() {
        let make_release = |tag: &str, draft: bool, prerelease: bool, assets: Vec<(&str, &str)>| {
            GitHubRelease {
                tag_name: tag.to_string(),
                body: Some("Notas".to_string()),
                draft,
                prerelease,
                assets: assets
                    .into_iter()
                    .map(|(name, url)| ReleaseAsset {
                        name: name.to_string(),
                        browser_download_url: url.to_string(),
                        size: 1234,
                    })
                    .collect(),
            }
        };

        let valid = make_release(
            "v2.1.0",
            false,
            false,
            vec![
                ("MXP_Denoiser_Setup_v2.1.0.exe", "https://example.com/setup.exe"),
                ("SHA256SUMS.txt", "https://example.com/SHA256SUMS.txt"),
                ("SHA256SUMS.txt.sig", "https://example.com/SHA256SUMS.txt.sig"),
            ],
        );
        let parsed = parse_release(&valid).expect("valid release should parse");
        assert_eq!(parsed.version, "2.1.0");
        assert_eq!(parsed.checksum_url.as_deref(), Some("https://example.com/SHA256SUMS.txt"));
        assert_eq!(parsed.sig_url.as_deref(), Some("https://example.com/SHA256SUMS.txt.sig"));

        let http_only = make_release(
            "v2.1.0",
            false,
            false,
            vec![("MXP_Denoiser_Setup_v2.1.0.exe", "http://example.com/setup.exe")],
        );
        assert!(parse_release(&http_only).is_none());

        let draft = make_release(
            "v2.1.0",
            true,
            false,
            vec![("MXP_Denoiser_Setup_v2.1.0.exe", "https://example.com/setup.exe")],
        );
        assert!(parse_release(&draft).is_none());

        let pre = make_release(
            "v2.1.0-beta.1",
            false,
            true,
            vec![("MXP_Denoiser_Setup_v2.1.0.exe", "https://example.com/setup.exe")],
        );
        assert!(parse_release(&pre).is_none());

        let other_app = make_release(
            "v4.0.0",
            false,
            false,
            vec![("MXP_Downloader_Setup_v4.0.0.exe", "https://example.com/setup.exe")],
        );
        assert!(parse_release(&other_app).is_none());
    }

    #[test]
    fn skipped_version_persists_and_force_overrides_skip() {
        let dir = TempDir::new("updater_skip").unwrap();
        let state_path = dir.0.join("update.json");

        let checker = UpdateChecker::with_config(
            "mxp09/mxp.denoiser",
            "2.0.0",
            "MXP_Denoiser_Setup",
            state_path,
        );
        assert!(!checker.is_skipped("2.1.0"));
        checker.skip_version("2.1.0");
        assert!(checker.is_skipped("2.1.0"));
        assert!(!checker.is_skipped("2.2.0"));

        let candidate = UpdateInfo {
            version: "2.1.0".into(),
            tag: "v2.1.0".into(),
            notes: "".into(),
            download_url: "https://example.com/setup.exe".into(),
            asset_name: "MXP_Denoiser_Setup_v2.1.0.exe".into(),
            size: 100,
            checksum_url: Some("https://example.com/SHA256SUMS.txt".into()),
            sig_url: Some("https://example.com/SHA256SUMS.txt.sig".into()),
        };

        let state = checker.read_state();
        assert!(checker.filter_candidate(Some(candidate.clone()), &state, false).is_none());
        assert!(checker.filter_candidate(Some(candidate), &state, true).is_some());
    }

    #[test]
    fn download_and_verify_fails_closed_without_signature() {
        let missing_sig = UpdateInfo {
            version: "2.1.0".into(),
            tag: "v2.1.0".into(),
            notes: "".into(),
            download_url: "https://example.com/setup.exe".into(),
            asset_name: "MXP_Denoiser_Setup_v2.1.0.exe".into(),
            size: 100,
            checksum_url: Some("https://example.com/SHA256SUMS.txt".into()),
            sig_url: None,
        };
        let err = download_and_verify(&missing_sig, &Cancel::default(), |_, _| {})
            .err()
            .expect("must fail closed without sig_url");
        assert!(err.contains("firma"));

        let missing_sums = UpdateInfo {
            checksum_url: None,
            sig_url: Some("https://example.com/SHA256SUMS.txt.sig".into()),
            ..missing_sig
        };
        let err = download_and_verify(&missing_sums, &Cancel::default(), |_, _| {})
            .err()
            .expect("must fail closed without checksum_url");
        assert!(err.contains("firma"));
    }
}

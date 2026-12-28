//! Fuente única de verdad de la identidad y versión de MXP Denoiser.

/// Versión semántica leída en tiempo de compilación desde Cargo.toml.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Identificador interno de la app (carpeta en %APPDATA% y %LOCALAPPDATA%).
pub const APP_ID: &str = "MXPDenoiser";

/// Nombre corto visible de la aplicación.
pub const APP_NAME: &str = "MXP Denoiser";

/// Título completo de la ventana / branding.
pub const APP_DISPLAY_TITLE: &str = "MXP Voice Studio | MXP Denoiser";

/// Repositorio de GitHub donde se publican los releases.
pub const GITHUB_REPO: &str = "mxp09/mxp.denoiser";

/// Prefijo de los instaladores en GitHub Releases.
pub const ASSET_PREFIX: &str = "MXP_Denoiser_Setup";

/// Metadatos de compañía y descripción.
pub const COMPANY_NAME: &str = "MXP Productions";
pub const DESCRIPTION: &str =
    "Reducción de ruido con IA, estudio vocal, separación y herramientas de audio.";
pub const COPYRIGHT: &str = "© 2026 Iván Chong";

/// Devuelve la versión como vector de componentes numéricos.
pub fn version_tuple() -> Vec<u64> {
    crate::updater::parse_version(APP_VERSION)
}

/// Versión en formato de 4 componentes (MAJOR.MINOR.PATCH.BUILD).
pub fn version_info_4() -> String {
    let mut parts = version_tuple();
    parts.resize(4, 0);
    parts[..4]
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_v2_spec() {
        assert_eq!(APP_VERSION, "2.0.0");
        assert_eq!(APP_ID, "MXPDenoiser");
        assert_eq!(APP_NAME, "MXP Denoiser");
        assert_eq!(APP_DISPLAY_TITLE, "MXP Voice Studio | MXP Denoiser");
        assert_eq!(GITHUB_REPO, "mxp09/mxp.denoiser");
        assert_eq!(ASSET_PREFIX, "MXP_Denoiser_Setup");
        assert_eq!(COMPANY_NAME, "MXP Productions");
        assert_eq!(
            DESCRIPTION,
            "Reducción de ruido con IA, estudio vocal, separación y herramientas de audio."
        );
        assert_eq!(COPYRIGHT, "© 2026 Iván Chong");
    }

    #[test]
    fn version_helpers() {
        assert_eq!(version_tuple(), vec![2, 0, 0]);
        assert_eq!(version_info_4(), "2.0.0.0");
    }
}

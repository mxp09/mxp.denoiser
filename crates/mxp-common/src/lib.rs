//! Utilidades compartidas de MXP Denoiser v2: versión, rutas, plataforma,
//! procesos, red verificada, almacenamiento atómico, logging, gestión de
//! binarios externos (FFmpeg), bootstrap del instalador y updater firmado.

pub mod binaries;
pub mod bootstrap;
pub mod logs;
pub mod net;
pub mod paths;
pub mod platform;
pub mod proc;
pub mod store;
pub mod updater;
pub mod version;

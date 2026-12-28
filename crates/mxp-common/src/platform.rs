//! Todo lo específico del sistema operativo vive aquí. El resto de la app no
//! llama a APIs de Windows directamente.

/// Build mínimo soportado de Windows 10 (1809).
pub const MIN_WIN_BUILD: u32 = 17763;

/// Build a partir del cual Windows reporta Windows 11.
pub const WIN11_MIN_BUILD: u32 = 22000;

#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW,
    };
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    /// Ajustes de proceso que se aplican antes que nada.
    /// Evita diálogos modales de Windows cuando a un binario hijo le falta una DLL.
    pub fn init_process() {
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
        }
    }

    /// Permite que flags CLI (`--self-test`, `--setup-deps`) escriban en la consola padre.
    pub fn attach_parent_console() {
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    /// Mensaje de error nativo cuando no hay ventana de la app disponible.
    pub fn fatal_message(title: &str, body: &str) {
        let (t, b) = (wide(title), wide(body));
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                b.as_ptr(),
                t.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    /// Mensaje informativo nativo.
    pub fn info_message(title: &str, body: &str) {
        let (t, b) = (wide(title), wide(body));
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                b.as_ptr(),
                t.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    /// (versión legible, número de build). Windows 10 1809 = build 17763.
    pub fn os_version() -> (String, u32) {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let Ok(key) = key else {
            return ("desconocida".into(), 0);
        };
        let build: u32 = key
            .get_value::<String, _>("CurrentBuildNumber")
            .ok()
            .and_then(|b| b.parse().ok())
            .unwrap_or(0);
        let name: String = key.get_value("ProductName").unwrap_or_default();
        let display: String = key.get_value("DisplayVersion").unwrap_or_default();
        // ProductName reporta "Windows 10" también en Windows 11; el build lo desempata.
        let name = if build >= super::WIN11_MIN_BUILD {
            name.replace("Windows 10", "Windows 11")
        } else {
            name
        };
        (
            format!("{name} {display} (build {build})")
                .trim()
                .to_string(),
            build,
        )
    }

    /// Carpeta "Descargas" real del usuario (puede estar redirigida a OneDrive u otro disco).
    pub fn known_downloads_dir() -> Option<PathBuf> {
        unsafe {
            let mut ptr: *mut u16 = std::ptr::null_mut();
            if SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut ptr) != 0
                || ptr.is_null()
            {
                return None;
            }
            let len = (0..).take_while(|&i| *ptr.add(i) != 0).count();
            let path = OsString::from_wide(std::slice::from_raw_parts(ptr, len));
            CoTaskMemFree(ptr as _);
            Some(PathBuf::from(path))
        }
    }

    /// Lanza un proceso sin abrir ventana de consola.
    pub fn hide_console(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    /// Un proceso y todos sus hijos agrupados en un Job Object de Windows.
    /// Se cierran juntos al cancelar o cuando muere la app.
    pub struct ProcessGroup(isize);

    impl ProcessGroup {
        pub fn adopt(child: &Child) -> Self {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    tracing::warn!(
                        "No se pudo crear Job Object para proceso {}: {}",
                        child.id(),
                        std::io::Error::last_os_error()
                    );
                    return ProcessGroup(0);
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as _,
                    std::mem::size_of_val(&info) as u32,
                ) == 0
                {
                    tracing::warn!(
                        "No se pudo configurar KILL_ON_JOB_CLOSE para proceso {}: {}",
                        child.id(),
                        std::io::Error::last_os_error()
                    );
                }
                if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
                    tracing::warn!(
                        "No se pudo agrupar el proceso {}: {}",
                        child.id(),
                        std::io::Error::last_os_error()
                    );
                    CloseHandle(job);
                    return ProcessGroup(0);
                }
                ProcessGroup(job as isize)
            }
        }

        pub fn kill(&self) {
            if self.0 != 0 {
                unsafe {
                    TerminateJobObject(self.0 as _, 1);
                }
            }
        }
    }

    impl Drop for ProcessGroup {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    CloseHandle(self.0 as _);
                }
            }
        }
    }

    /// Oculta una carpeta o archivo de trabajo para no ensuciar la vista del usuario.
    pub fn hide_path(p: &Path) {
        let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            SetFileAttributesW(w.as_ptr(), FILE_ATTRIBUTE_HIDDEN);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};

    pub fn init_process() {}

    pub fn attach_parent_console() {}

    pub fn fatal_message(title: &str, body: &str) {
        eprintln!("[ERROR] {title}: {body}");
    }

    pub fn info_message(title: &str, body: &str) {
        println!("[INFO] {title}: {body}");
    }

    pub fn os_version() -> (String, u32) {
        (std::env::consts::OS.to_string(), 0)
    }

    pub fn known_downloads_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads"))
    }

    pub fn hide_console(_cmd: &mut Command) {}

    pub struct ProcessGroup(std::sync::Mutex<Option<u32>>);

    impl ProcessGroup {
        pub fn adopt(child: &Child) -> Self {
            ProcessGroup(std::sync::Mutex::new(Some(child.id())))
        }

        pub fn kill(&self) {
            if let Some(pid) = *self.0.lock().unwrap_or_else(|e| e.into_inner()) {
                let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
            }
        }
    }

    pub fn hide_path(_p: &Path) {}
}

pub use imp::{
    ProcessGroup, attach_parent_console, fatal_message, hide_console, hide_path, info_message,
    init_process, known_downloads_dir, os_version,
};

/// Indica si el build actual de Windows cumple el mínimo soportado (1809 / 17763).
pub fn is_supported_os_build(build: u32) -> bool {
    build == 0 || build >= MIN_WIN_BUILD
}

/// Traduce los códigos de salida de Windows que significan "no pudo ni arrancar".
pub fn explain_exit_code(code: i32) -> Option<&'static str> {
    match code as u32 {
        0xC000_0135 => Some("falta una DLL del sistema"),
        0xC000_007B => Some("binario de otra arquitectura (32/64 bits) o DLL dañada"),
        0xC000_001D => Some("tu procesador no soporta las instrucciones de este binario"),
        0xC000_0142 => Some("Windows no pudo inicializarlo (DLL bloqueada)"),
        0xC000_0005 => Some("se cerró por un acceso inválido a memoria"),
        _ => None,
    }
}

/// Explica por qué no arrancó un programa, en español claro.
pub fn explain_spawn_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(2) | Some(3) => "no está el archivo (¿lo borró el antivirus?)".into(),
        Some(5) => "Windows no deja ejecutarlo (permisos o antivirus)".into(),
        Some(193) => "el archivo está dañado o incompleto".into(),
        Some(225) => "el antivirus lo ha bloqueado como amenaza".into(),
        Some(1260) => "una directiva de Windows impide ejecutarlo".into(),
        _ => format!("no se pudo ejecutar ({e})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_known_windows_exit_codes() {
        assert_eq!(
            explain_exit_code(0xC000_0135u32 as i32),
            Some("falta una DLL del sistema")
        );
        assert_eq!(
            explain_exit_code(0xC000_007Bu32 as i32),
            Some("binario de otra arquitectura (32/64 bits) o DLL dañada")
        );
        assert_eq!(
            explain_exit_code(0xC000_001Du32 as i32),
            Some("tu procesador no soporta las instrucciones de este binario")
        );
        assert_eq!(
            explain_exit_code(0xC000_0142u32 as i32),
            Some("Windows no pudo inicializarlo (DLL bloqueada)")
        );
        assert_eq!(
            explain_exit_code(0xC000_0005u32 as i32),
            Some("se cerró por un acceso inválido a memoria")
        );
        assert_eq!(explain_exit_code(0), None);
        assert_eq!(explain_exit_code(1), None);
    }

    #[test]
    fn explains_known_spawn_errors() {
        let missing = std::io::Error::from_raw_os_error(2);
        assert!(explain_spawn_error(&missing).contains("no está el archivo"));
        let denied = std::io::Error::from_raw_os_error(5);
        assert!(explain_spawn_error(&denied).contains("permisos"));
        let av = std::io::Error::from_raw_os_error(225);
        assert!(explain_spawn_error(&av).contains("antivirus"));
        let other = std::io::Error::other("boom");
        assert!(explain_spawn_error(&other).contains("boom"));
    }

    #[test]
    fn os_version_and_build_helper() {
        let (label, build) = os_version();
        assert!(!label.is_empty());
        assert!(is_supported_os_build(0));
        assert!(!is_supported_os_build(17762));
        assert!(is_supported_os_build(MIN_WIN_BUILD));
        #[cfg(windows)]
        assert!(build > 0);
    }
}

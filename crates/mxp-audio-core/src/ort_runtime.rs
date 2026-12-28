//! Dynamic ONNX Runtime initialization, DirectML/DXGI hardware detection, and session builders.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use mxp_common::paths::{bundled_bin_dir, bundled_ort_dir, models_dir, user_bin_dir};
use mxp_common::proc::Cancel;
use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider};
use ort::session::Session;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::error::{AudioError, AudioResult};

#[cfg(target_os = "windows")]
const ORT_DYLIB_NAME: &str = "onnxruntime.dll";
#[cfg(target_os = "macos")]
const ORT_DYLIB_NAME: &str = "libonnxruntime.dylib";
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const ORT_DYLIB_NAME: &str = "libonnxruntime.so";

static ORT_ENV: OnceLock<(Environment, PathBuf)> = OnceLock::new();
static ORT_INIT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Status report describing ONNX Runtime dynamic library availability and hardware acceleration.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HardwareAccelStatus {
    pub backend: String,
    pub directml_available: bool,
    pub gpu_name: Option<String>,
    pub ort_dll_path: Option<String>,
    pub silero_vad_ready: bool,
    pub detail: String,
}

/// Returns a sensible intra-op CPU thread count capped at 4 for heavy ONNX models.
pub fn recommended_cpu_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, 4)
}

/// Searches for `onnxruntime.dll` (or platform equivalent) in:
/// 1. `bundled_ort_dir()`
/// 2. `bundled_bin_dir()`
/// 3. `user_bin_dir().join("ort")`
/// 4. `user_bin_dir()`
/// 5. `models_dir()`
/// 6. `ORT_DYLIB_PATH` environment variable (if set)
/// 7. System `PATH`
pub fn find_onnxruntime_dll() -> Option<PathBuf> {
    let mut candidates = vec![
        bundled_ort_dir().join(ORT_DYLIB_NAME),
        bundled_bin_dir().join(ORT_DYLIB_NAME),
        user_bin_dir().join("ort").join(ORT_DYLIB_NAME),
        user_bin_dir().join(ORT_DYLIB_NAME),
        models_dir().join(ORT_DYLIB_NAME),
    ];

    if let Some(env_path) = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(env_path));
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if !dir.as_os_str().is_empty() {
                candidates.push(dir.join(ORT_DYLIB_NAME));
            }
        }
    }

    candidates.into_iter().find(|p| p.is_file())
}

/// Probes the best non-software DXGI hardware GPU adapter on Windows.
///
/// Returns `None` on non-Windows platforms or if only software adapters
/// (e.g. Microsoft Basic Render Driver) are present.
#[cfg(windows)]
fn probe_dxgi_hardware_adapter() -> Option<String> {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: [u32; 2],
        flags: u32,
    }

    // COM vtable layouts matching Windows SDK dxgi.h (IUnknown -> IDXGIObject -> IDXGIFactory1).
    #[repr(C)]
    struct Factory1Vtbl {
        _query_interface: usize,
        _add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        _set_private_data: usize,
        _set_private_data_interface: usize,
        _get_private_data: usize,
        _get_parent: usize,
        _enum_adapters: usize,
        _make_window_association: usize,
        _get_window_association: usize,
        _create_swap_chain: usize,
        _create_software_adapter: usize,
        enum_adapters1: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32,
        _is_current: usize,
    }

    // IUnknown -> IDXGIObject -> IDXGIAdapter -> IDXGIAdapter1
    #[repr(C)]
    struct Adapter1Vtbl {
        _query_interface: usize,
        _add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        _set_private_data: usize,
        _set_private_data_interface: usize,
        _get_private_data: usize,
        _get_parent: usize,
        _enum_outputs: usize,
        _get_desc: usize,
        _check_interface_support: usize,
        get_desc1: unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32,
    }

    #[link(name = "dxgi")]
    unsafe extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, pp_factory: *mut *mut c_void) -> i32;
    }

    // IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
    const IID_DXGI_FACTORY1: Guid = Guid {
        data1: 0x770aae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };
    const DXGI_ERROR_NOT_FOUND: i32 = 0x887A_0002_u32 as i32;
    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;
    const MS_VENDOR_ID: u32 = 0x1414;
    const MS_BASIC_RENDER_DEVICE_ID: u32 = 0x008c;

    unsafe {
        let mut factory_ptr: *mut c_void = ptr::null_mut();
        let hr = CreateDXGIFactory1(&IID_DXGI_FACTORY1, &mut factory_ptr);
        if hr < 0 || factory_ptr.is_null() {
            return None;
        }

        let factory_vtbl = &**(factory_ptr as *const *const Factory1Vtbl);
        let mut best: Option<(usize, String)> = None;
        let mut index = 0u32;

        loop {
            let mut adapter_ptr: *mut c_void = ptr::null_mut();
            let enum_hr = (factory_vtbl.enum_adapters1)(factory_ptr, index, &mut adapter_ptr);
            index += 1;
            if enum_hr == DXGI_ERROR_NOT_FOUND || enum_hr < 0 || adapter_ptr.is_null() {
                break;
            }

            let adapter_vtbl = &**(adapter_ptr as *const *const Adapter1Vtbl);
            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            let desc_hr = (adapter_vtbl.get_desc1)(adapter_ptr, &mut desc);

            if desc_hr >= 0 {
                let is_software = (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0
                    || (desc.vendor_id == MS_VENDOR_ID
                        && desc.device_id == MS_BASIC_RENDER_DEVICE_ID);
                if !is_software {
                    let len = desc
                        .description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.description.len());
                    let name = String::from_utf16_lossy(&desc.description[..len])
                        .trim()
                        .to_string();
                    if !name.is_empty() {
                        let vram = desc.dedicated_video_memory;
                        let replace = best.as_ref().map(|(bv, _)| vram > *bv).unwrap_or(true);
                        if replace {
                            best = Some((vram, name));
                        }
                    }
                }
            }

            (adapter_vtbl.release)(adapter_ptr);
        }

        (factory_vtbl.release)(factory_ptr);
        best.map(|(_, name)| name)
    }
}

#[cfg(not(windows))]
fn probe_dxgi_hardware_adapter() -> Option<String> {
    None
}

/// Pre-loads bundled sibling DLLs (VC++ app-local runtime, DirectML, provider bridge)
/// from `dll_path`'s directory and temporarily sets `SetDllDirectoryW` around `ort::init_from`,
/// so `onnxruntime.dll` loads cleanly on fresh Windows 10/11 machines without VC++ Redistributable.
#[cfg(windows)]
struct ScopedOrtDllLoader;

#[cfg(windows)]
impl ScopedOrtDllLoader {
    fn enter(dll_path: &Path) -> Self {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use std::ptr;

        const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryExW(
                lp_lib_file_name: *const u16,
                h_file: *mut c_void,
                dw_flags: u32,
            ) -> *mut c_void;
            fn SetDllDirectoryW(lp_path_name: *const u16) -> i32;
        }

        if let Some(dir) = dll_path.parent() {
            let dir_wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
            unsafe {
                let _ = SetDllDirectoryW(dir_wide.as_ptr());
            }

            // Ordered strictly by dependency so each DLL resolves against already-loaded siblings.
            const SIBLINGS: &[&str] = &[
                "vcruntime140.dll",
                "vcruntime140_1.dll",
                "msvcp140.dll",
                "msvcp140_1.dll",
                "DirectML.dll",
                "onnxruntime_providers_shared.dll",
            ];
            for name in SIBLINGS {
                let p = dir.join(name);
                if p.is_file() {
                    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
                    // Intentionally kept loaded for the process lifetime while ONNX Runtime uses them.
                    let handle =
                        unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
                    if handle.is_null() {
                        warn!("Failed to pre-load ONNX Runtime sibling DLL: {}", p.display());
                    }
                }
            }
        }

        Self
    }
}

#[cfg(windows)]
impl Drop for ScopedOrtDllLoader {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetDllDirectoryW(lp_path_name: *const u16) -> i32;
        }
        unsafe {
            let _ = SetDllDirectoryW(std::ptr::null());
        }
    }
}

#[cfg(not(windows))]
struct ScopedOrtDllLoader;

#[cfg(not(windows))]
impl ScopedOrtDllLoader {
    fn enter(_dll_path: &Path) -> Self {
        Self
    }
}

/// Initializes the process-global ONNX Runtime [`Environment`] dynamically from disk if available.
fn ensure_ort_env() -> AudioResult<(&'static Environment, &'static PathBuf)> {
    if let Some((env, path)) = ORT_ENV.get() {
        return Ok((env, path));
    }

    let lock = ORT_INIT_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock
        .lock()
        .map_err(|_| AudioError::Hardware("ONNX Runtime initialization lock poisoned".to_string()))?;

    if let Some((env, path)) = ORT_ENV.get() {
        return Ok((env, path));
    }

    let dll_path = find_onnxruntime_dll().ok_or_else(|| {
        AudioError::Hardware(format!(
            "{} not found in bundled_ort_dir, bundled_bin_dir, user_bin_dir, models_dir, or PATH",
            ORT_DYLIB_NAME
        ))
    })?;

    info!("Initializing ONNX Runtime from {}", dll_path.display());

    let _dll_scope = ScopedOrtDllLoader::enter(&dll_path);

    let env = ort::init_from(&dll_path)
        .map_err(|e| {
            AudioError::Hardware(format!(
                "Failed to load ONNX Runtime library {}: {}",
                dll_path.display(),
                e
            ))
        })?
        .with_name("mxp-denoiser")
        .with_telemetry(false)
        .build()
        .map_err(|e| {
            AudioError::Hardware(format!("Failed to initialize ONNX Runtime environment: {e}"))
        })?;

    let _ = ORT_ENV.set((env, dll_path));
    let (env, path) = ORT_ENV
        .get()
        .ok_or_else(|| AudioError::Hardware("Failed to store ONNX Runtime environment".to_string()))?;
    Ok((env, path))
}

/// Detects whether ONNX Runtime and DirectML hardware acceleration are available without
/// panicking if `onnxruntime.dll` is missing.
///
/// DirectML is only reported available when BOTH the DirectML EP is present AND a real
/// non-software DXGI hardware GPU adapter is detected.
pub fn detect_hardware_status() -> HardwareAccelStatus {
    let silero_vad_ready = silero_vad_model_path().is_file();
    let gpu_name = probe_dxgi_hardware_adapter();

    match ensure_ort_env() {
        Ok((_env, dll_path)) => {
            let ep_available =
                ep::DirectML::is_available().unwrap_or(false) && ep::directml::api().is_some();
            let directml_available = ep_available && gpu_name.is_some();

            if directml_available {
                let gpu_label = gpu_name.clone().unwrap_or_else(|| "GPU DirectX 12".to_string());
                HardwareAccelStatus {
                    backend: "DirectML".to_string(),
                    directml_available: true,
                    gpu_name,
                    ort_dll_path: Some(dll_path.display().to_string()),
                    silero_vad_ready,
                    detail: format!(
                        "DirectML disponible en {gpu_label} ({})",
                        dll_path.display()
                    ),
                }
            } else if ep_available {
                HardwareAccelStatus {
                    backend: "CPU".to_string(),
                    directml_available: false,
                    gpu_name: None,
                    ort_dll_path: Some(dll_path.display().to_string()),
                    silero_vad_ready,
                    detail: format!(
                        "DirectML EP presente, pero no se detectó una GPU hardware DXGI ({})",
                        dll_path.display()
                    ),
                }
            } else {
                HardwareAccelStatus {
                    backend: "CPU".to_string(),
                    directml_available: false,
                    gpu_name,
                    ort_dll_path: Some(dll_path.display().to_string()),
                    silero_vad_ready,
                    detail: format!(
                        "ONNX Runtime cargado en CPU; DirectML EP no disponible ({})",
                        dll_path.display()
                    ),
                }
            }
        }
        Err(err) => HardwareAccelStatus {
            backend: "CPU".to_string(),
            directml_available: false,
            gpu_name,
            ort_dll_path: find_onnxruntime_dll().map(|p| p.display().to_string()),
            silero_vad_ready,
            detail: format!("CPU fallback ({err})"),
        },
    }
}

/// Builds an ONNX Runtime [`Session`] for `model_path` using 1 CPU intra-op thread.
///
/// Suitable for lightweight stateful streaming models such as Silero VAD and GTCRN.
/// Returns `(session, used_directml)`.
pub fn build_session(model_path: &Path, prefer_directml: bool) -> AudioResult<(Session, bool)> {
    build_session_with_threads(model_path, prefer_directml, 1)
}

/// Builds an ONNX Runtime [`Session`] for `model_path` with explicit CPU intra-op thread count.
///
/// When `prefer_directml` is `true` and a real DXGI hardware adapter is available, attempts
/// to register DirectML first and automatically falls back to CPU execution if DirectML is
/// unavailable or fails. Returns `(session, used_directml)`.
pub fn build_session_with_threads(
    model_path: &Path,
    prefer_directml: bool,
    intra_threads: usize,
) -> AudioResult<(Session, bool)> {
    if !model_path.is_file() {
        return Err(AudioError::InvalidInput(format!(
            "ONNX model file does not exist: {}",
            model_path.display()
        )));
    }

    let threads = intra_threads.max(1);
    let (env, _) = ensure_ort_env()?;

    if prefer_directml
        && ep::DirectML::is_available().unwrap_or(false)
        && probe_dxgi_hardware_adapter().is_some()
    {
        let dml_res: ort::Result<Session> = (|| {
            Session::builder(env)?
                .with_execution_providers([ep::DirectML::default().build().error_on_failure()])?
                .with_intra_threads(1)?
                .commit_from_file(model_path)
        })();

        match dml_res {
            Ok(session) => return Ok((session, true)),
            Err(err) => {
                warn!(
                    "DirectML session initialization failed for {}; falling back to CPU: {}",
                    model_path.display(),
                    err
                );
            }
        }
    }

    let cpu_session = (|| -> ort::Result<Session> {
        Session::builder(env)?
            .with_execution_providers([ep::CPU::default().build()])?
            .with_intra_threads(threads)?
            .commit_from_file(model_path)
    })()
    .map_err(|e| {
        AudioError::Hardware(format!(
            "Failed to build ONNX Runtime CPU session for {}: {}",
            model_path.display(),
            e
        ))
    })?;

    Ok((cpu_session, false))
}

/// Returns the local path where the Silero VAD ONNX model is stored.
pub fn silero_vad_model_path() -> PathBuf {
    models_dir().join("silero_vad.onnx")
}

/// Ensures `silero_vad.onnx` exists in [`models_dir()`], delegating verified download
/// to [`crate::ai_models::download_model`].
pub fn ensure_silero_vad_model(mut progress_cb: impl FnMut(&str, f32)) -> AudioResult<PathBuf> {
    let dest = silero_vad_model_path();
    if dest.is_file()
        && std::fs::metadata(&dest)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        progress_cb("Silero VAD listo", 100.0);
        return Ok(dest);
    }

    let cancel = Cancel::default();
    let path = crate::ai_models::download_model("silero-vad-v5", &cancel, &mut |have, total| {
        let pct = if total > 0 {
            ((have as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        progress_cb("Descargando Silero VAD v5...", pct);
    })?;
    progress_cb("Silero VAD listo", 100.0);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silero_vad_path_ends_with_expected_filename() {
        let path = silero_vad_model_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("silero_vad.onnx")
        );
        assert_eq!(path.parent(), Some(models_dir().as_path()));
    }

    #[test]
    fn detect_hardware_status_never_panics_when_dll_missing() {
        let status = detect_hardware_status();
        assert!(!status.backend.is_empty());
        assert!(!status.detail.is_empty());
        if !status.directml_available {
            assert_eq!(status.backend, "CPU");
        }
    }

    #[test]
    fn build_session_rejects_missing_model_path() {
        let missing = std::env::temp_dir().join("mxp_nonexistent_model_99999.onnx");
        let err = build_session(&missing, true).unwrap_err();
        assert!(matches!(err, AudioError::InvalidInput(_)));
    }
}

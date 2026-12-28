//! Status inspection for bundled/external audio tools and AI runtimes.

use std::path::Path;
use std::process::{Command, Stdio};

use mxp_audio_core::ort_runtime;
use mxp_common::binaries::resolve_tool;
use mxp_common::platform;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct ToolStatus {
    pub tool: String,
    pub label: String,
    pub ok: bool,
    pub essential: bool,
    pub version: Option<String>,
    pub problem: Option<String>,
    pub path: Option<String>,
}

fn first_version_line(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::hide_console(&mut cmd);

    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = if out.stdout.is_empty() {
        String::from_utf8_lossy(&out.stderr)
    } else {
        String::from_utf8_lossy(&out.stdout)
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn check_ffmpeg_tool(name: &str, label: &str) -> ToolStatus {
    match resolve_tool(name) {
        Some(path) => {
            let version = first_version_line(&path);
            ToolStatus {
                tool: name.to_string(),
                label: label.to_string(),
                ok: true,
                essential: true,
                version,
                problem: None,
                path: Some(path.display().to_string()),
            }
        }
        None => ToolStatus {
            tool: name.to_string(),
            label: label.to_string(),
            ok: false,
            essential: true,
            version: None,
            problem: Some(format!(
                "{name} no está instalado o no responde. Se requiere para video y formatos comprimidos."
            )),
            path: None,
        },
    }
}

/// Checks availability and status of FFmpeg, FFprobe, ONNX Runtime, and DeepFilterNet3.
pub fn check_all() -> Vec<ToolStatus> {
    let ffmpeg = check_ffmpeg_tool("ffmpeg", "FFmpeg");
    let ffprobe = check_ffmpeg_tool("ffprobe", "FFprobe");

    let hw = ort_runtime::detect_hardware_status();
    let ort_ok = hw.ort_dll_path.is_some();
    let ort = ToolStatus {
        tool: "ort".to_string(),
        label: "ONNX Runtime".to_string(),
        ok: ort_ok,
        essential: false,
        version: Some(if hw.directml_available {
            match &hw.gpu_name {
                Some(gpu) => format!("DirectML ({gpu})"),
                None => "DirectML".to_string(),
            }
        } else if ort_ok {
            "CPU".to_string()
        } else {
            "No instalado".to_string()
        }),
        problem: if ort_ok {
            None
        } else {
            Some(
                "onnxruntime.dll no encontrado (opcional; necesario para Silero VAD, GTCRN, MossFormer2 y MDX-Net)."
                    .to_string(),
            )
        },
        path: hw.ort_dll_path,
    };

    let dfn = ToolStatus {
        tool: "deepfilternet3".to_string(),
        label: "DeepFilterNet3".to_string(),
        ok: true,
        essential: true,
        version: Some("Integrado (48 kHz)".to_string()),
        problem: None,
        path: None,
    };

    vec![ffmpeg, ffprobe, ort, dfn]
}

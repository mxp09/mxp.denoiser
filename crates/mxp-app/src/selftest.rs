//! CLI diagnostic runner: `--self-test [--full] [--summary <path>] [--report <path>]`.

use std::f32::consts::PI;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use mxp_audio_core::audio_io::{AudioBuffer, TARGET_SAMPLE_RATE, write_wav_f32};
use mxp_audio_core::ort_runtime;
use mxp_audio_core::pipeline::{ProcessingOptions, ProcessingPipeline};
use mxp_common::paths;
use mxp_common::platform;
use mxp_common::proc::TempDir;
use mxp_common::version;
use serde::Serialize;

use crate::tools;

#[derive(Clone, Debug, Serialize)]
struct SelfTestCheck {
    id: String,
    label: String,
    ok: bool,
    essential: bool,
    detail: String,
}

#[derive(Clone, Debug, Serialize)]
struct SelfTestReport {
    version: String,
    os: String,
    build: u32,
    ok: bool,
    full: bool,
    checks: Vec<SelfTestCheck>,
}

fn check_dir_writable(dir: &Path) -> Result<String, String> {
    if let Err(e) = std::fs::create_dir_all(dir) {
        return Err(format!("no se pudo crear {}: {e}", dir.display()));
    }
    let probe = dir.join(".mxp-write-test");
    std::fs::write(&probe, b"ok")
        .and_then(|_| std::fs::remove_file(&probe))
        .map(|_| dir.display().to_string())
        .map_err(|e| format!("no se puede escribir en {}: {e}", dir.display()))
}

fn cpu_features_detail() -> String {
    #[cfg(target_arch = "x86_64")]
    {
        let mut feats = Vec::new();
        if std::arch::is_x86_feature_detected!("sse4.2") {
            feats.push("SSE4.2");
        }
        if std::arch::is_x86_feature_detected!("avx") {
            feats.push("AVX");
        }
        if std::arch::is_x86_feature_detected!("avx2") {
            feats.push("AVX2");
        }
        if std::arch::is_x86_feature_detected!("fma") {
            feats.push("FMA");
        }
        if feats.is_empty() {
            "x86_64 básico".to_string()
        } else {
            feats.join(", ")
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        std::env::consts::ARCH.to_string()
    }
}

fn run_synthetic_pipeline_test(pipeline: &ProcessingPipeline) -> Result<String, String> {
    let tmp = TempDir::new("selftest")?;
    let input_wav = tmp.0.join("noisy_voice.wav");
    let out_dir = tmp.0.join("out");

    let sr = TARGET_SAMPLE_RATE as usize;
    let total = sr * 2;
    let mut samples = Vec::with_capacity(total);
    let mut state: u32 = 0x1234_5678;
    for i in 0..total {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = ((state >> 16) as f32 / 32768.0 - 1.0) * 0.03;
        let t = i as f32 / sr as f32;
        let voice = if (0.5..=1.5).contains(&t) {
            0.25 * (2.0 * PI * 180.0 * t).sin() + 0.12 * (2.0 * PI * 420.0 * t).sin()
        } else {
            0.0
        };
        samples.push(voice + noise);
    }

    let buf = AudioBuffer::from_channels(TARGET_SAMPLE_RATE, vec![samples]);
    write_wav_f32(&input_wav, &buf).map_err(|e| format!("write_wav_f32: {e}"))?;

    let mut opts = ProcessingOptions {
        output_dir: Some(out_dir),
        ..Default::default()
    };
    opts.vad.debreath_enabled = true;

    let cancel = AtomicBool::new(false);
    let (out, _orig, _proc) = pipeline
        .process_file(&input_wav, &opts, &cancel, |_, _| {})
        .map_err(|e| format!("pipeline falló: {e}"))?;

    if !out.output_path.is_file() {
        return Err("no se generó el archivo WAV de salida".to_string());
    }

    let detail = format!(
        "NR={:.1} dB, LUFS={:.1}, TP={:.1} dBTP, pass={}",
        out.report.noise_reduction_db,
        out.report.after.integrated_lufs,
        out.report.after.true_peak_dbtp,
        out.report.overall_pass
    );

    if out.report.noise_reduction_db <= 1.0 {
        return Err(format!("reducción de ruido insuficiente ({detail})"));
    }
    if !out.report.overall_pass {
        return Err(format!("validación no cumplida ({detail})"));
    }

    Ok(detail)
}

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

pub fn run_self_test(args: &[String]) -> i32 {
    let full = args.iter().any(|a| a == "--full");
    let allow_missing_ffmpeg = args.iter().any(|a| a == "--allow-missing-ffmpeg");
    let mut checks: Vec<SelfTestCheck> = Vec::new();

    // 1. OS version check (Windows 10 1809+ / build 17763)
    let (os_label, build) = platform::os_version();
    let os_ok = platform::is_supported_os_build(build);
    checks.push(SelfTestCheck {
        id: "os".to_string(),
        label: "Sistema operativo (Windows 10 1809+)".to_string(),
        ok: os_ok,
        essential: true,
        detail: if os_ok {
            os_label.clone()
        } else {
            format!("{os_label} (requiere build >= {})", platform::MIN_WIN_BUILD)
        },
    });

    // 2. CPU features
    checks.push(SelfTestCheck {
        id: "cpu".to_string(),
        label: "Instrucciones de CPU".to_string(),
        ok: true,
        essential: false,
        detail: cpu_features_detail(),
    });

    // 3. WebView2
    let wv = tauri::webview_version();
    let (wv_ok, wv_detail) = match wv {
        Ok(ver) => (true, format!("WebView2 {ver}")),
        Err(e) => (false, format!("WebView2 no disponible: {e}")),
    };
    checks.push(SelfTestCheck {
        id: "webview2".to_string(),
        label: "Microsoft Edge WebView2".to_string(),
        ok: wv_ok,
        essential: cfg!(windows),
        detail: wv_detail,
    });

    // 4. Writable directories
    for (id, label, dir) in [
        ("dir_data", "Carpeta de datos (%APPDATA%)", paths::app_data_dir()),
        ("dir_logs", "Carpeta de logs", paths::logs_dir()),
        ("dir_models", "Carpeta de modelos", paths::models_dir()),
    ] {
        match check_dir_writable(&dir) {
            Ok(d) => checks.push(SelfTestCheck {
                id: id.to_string(),
                label: label.to_string(),
                ok: true,
                essential: true,
                detail: d,
            }),
            Err(e) => checks.push(SelfTestCheck {
                id: id.to_string(),
                label: label.to_string(),
                ok: false,
                essential: true,
                detail: e,
            }),
        }
    }

    // 5. External tools & runtime status
    for tool in tools::check_all() {
        let is_ffmpeg = tool.tool == "ffmpeg" || tool.tool == "ffprobe";
        let essential = if is_ffmpeg && allow_missing_ffmpeg {
            false
        } else {
            tool.essential
        };
        let detail = if tool.ok {
            match (tool.version, tool.path) {
                (Some(v), Some(p)) => format!("{v} ({p})"),
                (Some(v), None) => v,
                (None, Some(p)) => p,
                (None, None) => "listo".to_string(),
            }
        } else {
            tool.problem.unwrap_or_else(|| "no disponible".to_string())
        };
        checks.push(SelfTestCheck {
            id: format!("tool_{}", tool.tool),
            label: tool.label,
            ok: tool.ok,
            essential,
            detail,
        });
    }

    // 6. DeepFilterNet3 load check
    let pipeline_res = ProcessingPipeline::new();
    match &pipeline_res {
        Ok(_) => checks.push(SelfTestCheck {
            id: "dfn3_load".to_string(),
            label: "Carga de DeepFilterNet3".to_string(),
            ok: true,
            essential: true,
            detail: "DeepFilterNet3 inicializado correctamente".to_string(),
        }),
        Err(e) => checks.push(SelfTestCheck {
            id: "dfn3_load".to_string(),
            label: "Carga de DeepFilterNet3".to_string(),
            ok: false,
            essential: true,
            detail: format!("DeepFilterNet3 falló: {e}"),
        }),
    }

    // 7. ONNX Runtime hardware status detail
    let hw = ort_runtime::detect_hardware_status();
    checks.push(SelfTestCheck {
        id: "ort_hw".to_string(),
        label: "Aceleración ONNX Runtime".to_string(),
        ok: hw.ort_dll_path.is_some(),
        essential: false,
        detail: hw.detail,
    });

    // 8. Optional --full synthetic pipeline verification
    if full {
        match &pipeline_res {
            Ok(pipeline) => match run_synthetic_pipeline_test(pipeline) {
                Ok(detail) => checks.push(SelfTestCheck {
                    id: "full_pipeline".to_string(),
                    label: "Prueba sintética (Denoise + DSP + LUFS + Validación)".to_string(),
                    ok: true,
                    essential: true,
                    detail,
                }),
                Err(e) => checks.push(SelfTestCheck {
                    id: "full_pipeline".to_string(),
                    label: "Prueba sintética (Denoise + DSP + LUFS + Validación)".to_string(),
                    ok: false,
                    essential: true,
                    detail: e,
                }),
            },
            Err(_) => checks.push(SelfTestCheck {
                id: "full_pipeline".to_string(),
                label: "Prueba sintética (Denoise + DSP + LUFS + Validación)".to_string(),
                ok: false,
                essential: true,
                detail: "Omitida porque DeepFilterNet3 no cargó".to_string(),
            }),
        }
    }

    let mut essential_failures = Vec::new();
    for c in &checks {
        if c.ok {
            println!("[OK   ] {}: {}", c.label, c.detail);
            tracing::info!("self-test ok: {} -> {}", c.label, c.detail);
        } else if c.essential {
            println!("[FALLA] {}: {}", c.label, c.detail);
            tracing::error!("self-test fail: {} -> {}", c.label, c.detail);
            essential_failures.push(format!("{}: {}", c.label, c.detail));
        } else {
            println!("[WARN ] {}: {}", c.label, c.detail);
            tracing::warn!("self-test warn: {} -> {}", c.label, c.detail);
        }
    }

    let ok = essential_failures.is_empty();
    println!(
        "{}",
        if ok {
            "RESULTADO: todo listo"
        } else {
            "RESULTADO: faltan componentes esenciales"
        }
    );

    if let Some(summary_path) = flag_value(args, "--summary") {
        let text = if ok {
            "OK\n".to_string()
        } else {
            format!("{}\n", essential_failures.join("\n"))
        };
        let bytes: Vec<u8> = [0xEF_u8, 0xBB, 0xBF]
            .into_iter()
            .chain(text.into_bytes())
            .collect();
        if let Err(e) = std::fs::write(summary_path, bytes) {
            tracing::warn!("No se pudo escribir resumen self-test: {e}");
        }
    }

    if let Some(report_path) = flag_value(args, "--report") {
        let report = SelfTestReport {
            version: version::APP_VERSION.to_string(),
            os: os_label,
            build,
            ok,
            full,
            checks,
        };
        match serde_json::to_vec_pretty(&report) {
            Ok(json) => {
                if let Err(e) = std::fs::write(report_path, json) {
                    tracing::warn!("No se pudo escribir reporte JSON self-test: {e}");
                }
            }
            Err(e) => tracing::warn!("No se pudo serializar reporte self-test: {e}"),
        }
    }

    if ok { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_value_extracts_following_arg_and_handles_missing() {
        let args = vec![
            "MXP_Denoiser.exe".to_string(),
            "--summary".to_string(),
            "out.txt".to_string(),
            "--report".to_string(),
        ];
        assert_eq!(flag_value(&args, "--summary"), Some("out.txt"));
        assert_eq!(flag_value(&args, "--report"), None);
        assert_eq!(flag_value(&args, "--absent"), None);
    }

    #[test]
    fn run_self_test_writes_bom_summary_and_json_report() {
        let tmp = TempDir::new("selftest_unit").expect("temp dir");
        let summary = tmp.0.join("summary.txt");
        let report = tmp.0.join("report.json");
        let args = vec![
            "MXP_Denoiser.exe".to_string(),
            "--self-test".to_string(),
            "--allow-missing-ffmpeg".to_string(),
            "--summary".to_string(),
            summary.display().to_string(),
            "--report".to_string(),
            report.display().to_string(),
        ];
        let _code = run_self_test(&args);
        let sum_bytes = std::fs::read(&summary).expect("summary exists");
        assert!(sum_bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "summary must have UTF-8 BOM");
        let json_text = std::fs::read_to_string(&report).expect("report exists");
        let parsed: serde_json::Value = serde_json::from_str(&json_text).expect("valid JSON");
        assert_eq!(parsed["version"], version::APP_VERSION);
        assert!(parsed["checks"].as_array().is_some_and(|a| a.len() >= 6));
    }
}

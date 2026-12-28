// Sin consola en release; `--setup-deps`, `--self-test` y `--has-webview2` se enganchan a la consola padre.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod jobs;
mod selftest;
mod tools;
mod watch;

use std::sync::Arc;

use mxp_audio_core::pipeline::ProcessingPipeline;
use mxp_audio_core::player::SyncABPlayer;
use mxp_common::bootstrap;
use mxp_common::logs;
use mxp_common::paths::previews_root_dir;
use mxp_common::platform;
use mxp_common::version;
use tauri::{Manager, RunEvent};
use tracing::{error, info, warn};

use crate::commands::{Active, Updates};
use crate::jobs::Queue;
use crate::watch::WatchManager;

fn sweep_orphaned_previews(keep: &std::collections::HashSet<String>) {
    let root = previews_root_dir();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if keep.contains(name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn main() {
    platform::init_process();
    let _log_guard = logs::init();
    info!("=== {} {} ===", version::APP_NAME, version::APP_VERSION);

    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--has-webview2") {
        platform::attach_parent_console();
        match tauri::webview_version() {
            Ok(ver) => {
                println!("{ver}");
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("WebView2 no disponible: {err}");
                std::process::exit(1);
            }
        }
    }

    if args.iter().any(|a| a == "--setup-deps") {
        platform::attach_parent_console();
        if let Some(code) = bootstrap::maybe_run_from_args(&args) {
            std::process::exit(code);
        }
        std::process::exit(0);
    }

    if args.iter().any(|a| a == "--self-test") {
        platform::attach_parent_console();
        std::process::exit(selftest::run_self_test(&args));
    }

    if let Err(err) = tauri::webview_version() {
        error!("WebView2 runtime no encontrado: {err}");
        platform::fatal_message(
            "MXP Denoiser — Falta WebView2",
            &format!(
                "No se encontró Microsoft Edge WebView2 Runtime en este equipo.\n\n\
                 Instálalo desde https://developer.microsoft.com/microsoft-edge/webview2/\n\n\
                 Detalle: {err}"
            ),
        );
        std::process::exit(1);
    }

    let pipeline = match ProcessingPipeline::new() {
        Ok(p) => Arc::new(p),
        Err(e) => {
            error!("No se pudo inicializar el motor de audio/IA: {e}");
            platform::fatal_message(
                "MXP Denoiser no pudo iniciar",
                &format!("Error cargando el motor DeepFilterNet3:\n{e}"),
            );
            std::process::exit(1);
        }
    };

    let queue = Queue::load(pipeline.as_ref().clone());
    let keep_previews = queue.referenced_preview_dirs();
    sweep_orphaned_previews(&keep_previews);

    let player = Arc::new(SyncABPlayer::new());
    let active = Active::default();
    let updates = Updates::default();
    let watch_mgr = WatchManager::new();

    let queue_for_setup = Arc::clone(&queue);
    let watch_for_setup = watch_mgr.clone();
    let queue_for_exit = Arc::clone(&queue);
    let watch_for_exit = watch_mgr.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            warn!("Segunda instancia detectada; enfocando ventana principal.");
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .manage(pipeline)
        .manage(player)
        .manage(queue)
        .manage(active)
        .manage(updates)
        .manage(watch_mgr)
        .setup(move |app| {
            let handle = app.handle().clone();
            queue_for_setup.set_app_handle(handle.clone());
            watch_for_setup.set_app_handle(handle);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::tools_status,
            commands::hardware_status,
            commands::settings_load,
            commands::settings_save,
            commands::open_file,
            commands::open_logs_dir,
            commands::probe_media_file,
            commands::queue_list,
            commands::queue_add,
            commands::queue_cancel,
            commands::queue_retry,
            commands::queue_remove,
            commands::models_list,
            commands::model_download,
            commands::model_cancel,
            commands::model_delete,
            commands::quick_preview_10s,
            commands::player_load_job,
            commands::player_load_files,
            commands::player_play,
            commands::player_pause,
            commands::player_stop,
            commands::player_seek,
            commands::player_set_source,
            commands::player_set_loudness_match,
            commands::player_set_loop,
            commands::player_snapshot,
            commands::analyze_audio,
            commands::revalidate_report,
            commands::export_timeline,
            commands::watch_status,
            commands::watch_start,
            commands::watch_stop,
            commands::watch_clear_log,
            commands::history_list,
            commands::history_clear,
            commands::update_check,
            commands::update_skip,
            commands::update_install,
            commands::update_cancel,
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(a) => a,
        Err(err) => {
            error!("Error construyendo aplicación Tauri: {err}");
            platform::fatal_message(
                "MXP Denoiser — Error al iniciar",
                &format!("No se pudo inicializar la ventana Tauri/WebView2:\n{err}"),
            );
            std::process::exit(1);
        }
    };

    app.run(move |_handle, event| {
        if let RunEvent::Exit = event {
            watch_for_exit.stop();
            queue_for_exit.save_now();
        }
    });
}

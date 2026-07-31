mod app_state;
mod audio;
mod commands;
mod deepgram;
pub mod openai;

use app_state::AppState;
use tauri::Manager;

pub fn run() {
    tracing_subscriber::fmt()
        // Default to useful terminal diagnostics in development; RUST_LOG can still
        // override this for more or less detail.
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    tracing::info!("Spanish Call Assistant runtime tracing initialized");
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            commands::get_audio_devices,
            commands::start_listening,
            commands::stop_listening,
            commands::get_listening_status,
            commands::get_configuration_status,
            commands::debug_capture_wav,
            commands::regenerate_reply,
            commands::process_utterance,
            commands::save_settings,
            commands::reset_personal_context,
            commands::load_settings,
            commands::clear_conversation,
            commands::add_user_turn
        ])
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_always_on_top(true);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Spanish Call Assistant");
}

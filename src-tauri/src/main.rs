#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cockpit_core::{ProviderQuota, TurnEvent};
use tauri::Emitter;

#[tauri::command]
async fn check_provider_quotas() -> Result<Vec<ProviderQuota>, String> {
    Ok(cockpit_core::quota::check_all_provider_quotas().await)
}

/// The only Phase 0 IPC command: no providers, persistence, or services are started.
#[tauri::command]
async fn stream_mock_turn(window: tauri::WebviewWindow) -> Result<(), String> {
    for text in [
        "Hello", " from", " Cockpit.", " This", " text", " arrived", " over", " the", " event",
        " channel.",
    ] {
        window
            .emit(
                "cockpit://turn-event",
                TurnEvent::TextDelta { text: text.into() },
            )
            .map_err(|error| error.to_string())?;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    window
        .emit(
            "cockpit://turn-event",
            TurnEvent::TurnComplete {
                stop_reason: Some("mock_complete".into()),
            },
        )
        .map_err(|error| error.to_string())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            stream_mock_turn,
            check_provider_quotas
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Cockpit desktop shell");
}

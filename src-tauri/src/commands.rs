use crate::{
    app_state::{AppState, ConfigurationStatus, ConversationTurn},
    audio::{devices::AudioDevice, loopback},
    deepgram::{self, client::CompletedUtterance},
    openai::{self, models::UserSettings},
};
use anyhow::{Context, Result};
use std::{sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ListeningStatus {
    Idle,
    Connecting,
    Listening,
    SpeechDetected,
    Processing,
    Reconnecting,
    Error,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartListeningRequest {
    pub device_id: String,
    pub settings: UserSettings,
}
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateRequest {
    pub source_spanish: String,
    pub action: String,
    pub settings: UserSettings,
}

#[tauri::command]
pub fn get_audio_devices() -> Result<Vec<AudioDevice>, String> {
    crate::audio::devices::output_devices().map_err(|error| {
        let detail = crate::audio::devices::describe_error(&error);
        tracing::error!(error = %detail, "Windows output-device enumeration failed");
        detail
    })
}
#[tauri::command]
pub async fn get_configuration_status(
    state: State<'_, Arc<AppState>>,
) -> Result<ConfigurationStatus, String> {
    Ok(state.configuration.clone())
}
#[tauri::command]
pub async fn get_listening_status(
    state: State<'_, Arc<AppState>>,
) -> Result<ListeningStatus, String> {
    Ok(*state.status.lock().await)
}

#[tauri::command]
pub async fn start_listening(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: StartListeningRequest,
) -> Result<(), String> {
    if !state.configuration.deepgram_available {
        return Err(
            "DEEPGRAM_API_KEY is missing. Add it to your local .env file before listening.".into(),
        );
    }
    if request.device_id.trim().is_empty() {
        return Err("Select a Windows output device before listening.".into());
    }
    stop_current(&state).await;
    *state.settings.lock().await = request.settings.clone();
    *state.status.lock().await = ListeningStatus::Connecting;
    app.emit("status-changed", serde_json::json!({"status":"connecting", "message":"Starting WASAPI loopback and Deepgram"})).map_err(|error| error.to_string())?;
    let cancel = CancellationToken::new();
    *state.cancellation.lock().await = Some(cancel.clone());
    let (frame_tx, frame_rx) = mpsc::channel::<Vec<u8>>(32);
    let (utterance_tx, utterance_rx) = mpsc::channel::<CompletedUtterance>(8);
    let capture_app = app.clone();
    let capture_cancel = cancel.clone();
    let device_id = request.device_id.clone();
    std::thread::Builder::new()
        .name("wasapi-loopback".into())
        .spawn(move || {
            tracing::info!("WASAPI capture thread started");
            let mut last_level = std::time::Instant::now();
            let outcome =
                loopback::run_loopback(&device_id, capture_cancel, None, |frame, level| {
                    if last_level.elapsed() >= Duration::from_millis(50) {
                        let _ = capture_app.emit("audio-level", level);
                        last_level = std::time::Instant::now();
                    }
                    if frame_tx.try_send(frame).is_err() {
                        tracing::warn!(
                            "audio channel full; dropping a capture frame to retain bounded memory"
                        );
                    }
                });
            match outcome {
                Ok(format) => {
                    let _ = capture_app.emit(
                        "capture-format",
                        serde_json::json!({"format":format.to_string()}),
                    );
                }
                Err(error) => {
                    let detail = crate::audio::devices::describe_error(&error);
                    tracing::error!(error = %detail, "WASAPI capture failed");
                    let _ =
                        capture_app.emit("capture-error", serde_json::json!({"message":detail}));
                }
            }
        })
        .map_err(|error| format!("Could not start WASAPI capture thread: {error}"))?;
    let state_copy = state.inner().clone();
    let worker_app = app.clone();
    let worker_cancel = cancel.clone();
    tokio::spawn(process_utterances(
        worker_app,
        state_copy,
        utterance_rx,
        worker_cancel,
    ));
    tokio::spawn(deepgram::client::stream(
        app,
        frame_rx,
        utterance_tx,
        request.settings,
        cancel,
    ));
    Ok(())
}

#[tauri::command]
pub async fn stop_listening(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    stop_current(&state).await;
    *state.status.lock().await = ListeningStatus::Idle;
    let _ = app.emit("status-changed", serde_json::json!({"status":"idle"}));
    Ok(())
}
async fn stop_current(state: &Arc<AppState>) {
    if let Some(cancel) = state.cancellation.lock().await.take() {
        cancel.cancel();
    }
}

#[tauri::command]
pub async fn debug_capture_wav(app: AppHandle, device_id: String) -> Result<String, String> {
    if device_id.trim().is_empty() {
        return Err("Select a Windows output device for the WAV test.".into());
    }
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let path = directory.join("loopback-diagnostic.wav");
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("wasapi-loopback-diagnostic".into())
        .spawn(move || {
            tracing::info!("WASAPI diagnostic capture thread started");
            let result = (|| -> Result<_> {
                let mut pcm = Vec::new();
                loopback::run_loopback(
                    &device_id,
                    CancellationToken::new(),
                    Some(Duration::from_secs(5)),
                    |frame, _| pcm.extend(frame),
                )?;
                std::fs::write(&path, loopback::wav_bytes(&pcm))
                    .context("Could not write loopback diagnostic WAV")?;
                Ok(path.display().to_string())
            })()
            .map_err(|error| crate::audio::devices::describe_error(&error));
            let _ = result_tx.send(result);
        })
        .map_err(|error| format!("Could not start WASAPI diagnostic thread: {error}"))?;
    let output = result_rx
        .await
        .map_err(|_| "WASAPI diagnostic thread exited before returning a result".to_string())??;
    Ok(output)
}

#[tauri::command]
pub async fn process_utterance(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    source_spanish: String,
) -> Result<(), String> {
    process_one(app, state.inner().clone(), source_spanish, "new", true)
        .await
        .map_err(|error| error.to_string())
}
#[tauri::command]
pub async fn regenerate_reply(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: RegenerateRequest,
) -> Result<(), String> {
    *state.settings.lock().await = request.settings;
    process_one(
        app,
        state.inner().clone(),
        request.source_spanish,
        &request.action,
        false,
    )
    .await
    .map_err(|error| error.to_string())
}
async fn process_utterances(
    app: AppHandle,
    state: Arc<AppState>,
    mut receiver: mpsc::Receiver<CompletedUtterance>,
    cancel: CancellationToken,
) {
    while let Some(utterance) = receiver.recv().await {
        if cancel.is_cancelled() {
            break;
        }
        let _ = app.emit(
            "utterance-complete",
            serde_json::json!({"id":utterance.id,"text":utterance.text}),
        );
        if let Err(error) =
            process_one(app.clone(), state.clone(), utterance.text, "new", true).await
        {
            let _ = app.emit(
                "assistant-error",
                serde_json::json!({"message":error.to_string()}),
            );
        }
    }
}
async fn process_one(
    app: AppHandle,
    state: Arc<AppState>,
    source: String,
    variation: &str,
    add_remote_turn: bool,
) -> Result<()> {
    if !state.configuration.openai_available {
        anyhow::bail!("OPENAI_API_KEY is missing. Add it to your local .env file to generate translations and replies.");
    }
    *state.status.lock().await = ListeningStatus::Processing;
    let _ = app.emit(
        "status-changed",
        serde_json::json!({"status":"processing", "message":"Translating and generating reply"}),
    );
    let settings = state.settings.lock().await.clone();
    let snapshot: Vec<_> = state.conversation.lock().await.iter().cloned().collect();
    let result = match openai::client::generate(&source, &snapshot, &settings, variation).await {
        Ok(result) => result,
        Err(first) => {
            tracing::warn!(%first, "retrying OpenAI request once");
            openai::client::generate(
                &source,
                &snapshot,
                &settings,
                "Use different wording and return strict JSON.",
            )
            .await?
        }
    };
    if add_remote_turn {
        let mut conversation = state.conversation.lock().await;
        conversation.push_back(ConversationTurn {
            id: uuid::Uuid::new_v4().to_string(),
            speaker: "remote".into(),
            spanish: source,
            english: Some(result.english_translation.clone()),
            created_at: now(),
        });
        while conversation.len() > 10 {
            conversation.pop_front();
        }
    }
    app.emit("assistant-result", result)?;
    *state.status.lock().await = ListeningStatus::Listening;
    let _ = app.emit("status-changed", serde_json::json!({"status":"listening"}));
    Ok(())
}

#[tauri::command]
pub async fn add_user_turn(
    state: State<'_, Arc<AppState>>,
    spanish: String,
    english: String,
) -> Result<(), String> {
    let mut conversation = state.conversation.lock().await;
    conversation.push_back(ConversationTurn {
        id: uuid::Uuid::new_v4().to_string(),
        speaker: "user".into(),
        spanish,
        english: Some(english),
        created_at: now(),
    });
    while conversation.len() > 10 {
        conversation.pop_front();
    }
    Ok(())
}
#[tauri::command]
pub async fn clear_conversation(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    state.conversation.lock().await.clear();
    Ok(())
}
#[tauri::command]
pub async fn load_settings(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<UserSettings, String> {
    let path = settings_path(&app)?;
    if let Ok(data) = tokio::fs::read_to_string(path).await {
        let settings =
            serde_json::from_str::<UserSettings>(&data).map_err(|error| error.to_string())?;
        *state.settings.lock().await = settings.clone();
        Ok(settings)
    } else {
        Ok(state.settings.lock().await.clone())
    }
}
#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    settings: UserSettings,
) -> Result<(), String> {
    let path = settings_path(&app)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| error.to_string())?;
    }
    tokio::fs::write(
        path,
        serde_json::to_vec_pretty(&settings).map_err(|error| error.to_string())?,
    )
    .await
    .map_err(|error| error.to_string())?;
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_always_on_top(settings.always_on_top);
    }
    *state.settings.lock().await = settings;
    Ok(())
}
fn settings_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?
        .join("settings.json"))
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

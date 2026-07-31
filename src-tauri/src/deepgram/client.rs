use super::messages::DeepgramMessage;
use crate::openai::models::UserSettings;
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct CompletedUtterance {
    pub id: String,
    pub text: String,
}
struct UtteranceAssembler {
    segments: Vec<String>,
    recent: VecDeque<String>,
}
impl UtteranceAssembler {
    fn new() -> Self {
        Self {
            segments: Vec::new(),
            recent: VecDeque::with_capacity(24),
        }
    }
    fn add(&mut self, text: String) {
        if !self.recent.iter().any(|value| value == &text) {
            self.segments.push(text.clone());
            self.recent.push_back(text);
            if self.recent.len() > 24 {
                self.recent.pop_front();
            }
        }
    }
    fn complete(&mut self) -> Option<String> {
        let text = self.segments.join(" ");
        self.segments.clear();
        (!text.trim().is_empty()).then_some(text)
    }
}

pub async fn stream(
    app: AppHandle,
    mut frames: mpsc::Receiver<Vec<u8>>,
    utterances: mpsc::Sender<CompletedUtterance>,
    settings: UserSettings,
    cancel: CancellationToken,
) {
    let key = match std::env::var("DEEPGRAM_API_KEY") {
        Ok(value) if !value.trim().is_empty() => value,
        _ => {
            emit_error(
                &app,
                "Deepgram API key is missing. Add DEEPGRAM_API_KEY to .env.",
            );
            return;
        }
    };
    let mut delay = Duration::from_millis(500);
    let mut assembler = UtteranceAssembler::new();
    while !cancel.is_cancelled() {
        let request = match request(&key, &settings) {
            Ok(value) => value,
            Err(error) => {
                emit_error(&app, &error.to_string());
                return;
            }
        };
        let connection = connect_async(request).await;
        let (socket, _) = match connection {
            Ok(value) => {
                delay = Duration::from_millis(500);
                let _ = app.emit("status-changed", serde_json::json!({"status":"listening"}));
                value
            }
            Err(error) => {
                let _ = app.emit("status-changed", serde_json::json!({"status":"reconnecting", "message": format!("Deepgram reconnecting: {error}")}));
                tokio::select! { _ = cancel.cancelled() => break, _ = tokio::time::sleep(delay) => {} }
                delay = (delay * 2).min(Duration::from_secs(8));
                continue;
            }
        };
        let (mut writer, mut reader) = socket.split();
        let mut keep_alive = tokio::time::interval(Duration::from_secs(5));
        let mut fallback = tokio::time::interval(Duration::from_millis(100));
        let mut last_final = None;
        let mut disconnected = false;
        while !cancel.is_cancelled() && !disconnected {
            tokio::select! {
                _ = cancel.cancelled() => {}, _ = keep_alive.tick() => { if writer.send(Message::Text("{\"type\":\"KeepAlive\"}".into())).await.is_err() { disconnected = true; } },
                _ = fallback.tick() => { if last_final.is_some_and(|at: Instant| at.elapsed() >= Duration::from_millis(settings.utterance_end_ms as u64)) { if let Some(text) = assembler.complete() { send_completed(&utterances, text).await; } last_final = None; } },
                frame = frames.recv() => match frame { Some(bytes) => { if writer.send(Message::Binary(bytes.into())).await.is_err() { disconnected = true; } }, None => { let _ = writer.send(Message::Close(None)).await; return; } },
                message = reader.next() => match message { Some(Ok(Message::Text(raw))) => handle_message(&app, &mut assembler, &utterances, &mut last_final, raw.as_str()).await, Some(Ok(Message::Close(_))) | Some(Err(_)) | None => disconnected = true, _ => {} }
            }
        }
        if let Some(text) = assembler.complete() {
            send_completed(&utterances, text).await;
        }
    }
}
fn request(
    key: &str,
    settings: &UserSettings,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
    let url = format!("wss://api.deepgram.com/v1/listen?model=nova-3&language=es&encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&endpointing={}&utterance_end_ms={}&vad_events=true", settings.endpointing_ms, settings.utterance_end_ms);
    let mut request = url
        .into_client_request()
        .context("Could not prepare Deepgram WebSocket request")?;
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Token {key}")).context("Deepgram API key is invalid")?,
    );
    Ok(request)
}
async fn handle_message(
    app: &AppHandle,
    assembler: &mut UtteranceAssembler,
    utterances: &mpsc::Sender<CompletedUtterance>,
    last_final: &mut Option<Instant>,
    raw: &str,
) {
    let parsed = match serde_json::from_str::<DeepgramMessage>(raw) {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(%error, "Ignoring non-transcript Deepgram message");
            return;
        }
    };
    match parsed {
        DeepgramMessage::Results {
            channel,
            is_final,
            speech_final,
            start,
            duration,
        } => {
            if let Some(alternative) = channel.alternatives.into_iter().next() {
                let text = alternative.transcript.trim().to_string();
                if !text.is_empty() {
                    if is_final {
                        let _ = app.emit(
                            "transcript-final",
                            serde_json::json!({"text":text, "start":start, "duration":duration}),
                        );
                        assembler.add(text);
                        *last_final = Some(Instant::now());
                        if speech_final {
                            if let Some(utterance) = assembler.complete() {
                                send_completed(utterances, utterance).await;
                            }
                            *last_final = None;
                        }
                    } else {
                        let _ = app.emit(
                            "status-changed",
                            serde_json::json!({"status":"speech_detected"}),
                        );
                        let _ = app.emit("transcript-interim", serde_json::json!({"text":text}));
                    }
                }
            }
        }
        DeepgramMessage::UtteranceEnd {} => {
            if let Some(text) = assembler.complete() {
                send_completed(utterances, text).await;
            }
            *last_final = None;
        }
        DeepgramMessage::SpeechStarted {} => {
            let _ = app.emit(
                "status-changed",
                serde_json::json!({"status":"speech_detected"}),
            );
        }
        DeepgramMessage::Error { description } => emit_error(
            app,
            &description.unwrap_or_else(|| "Deepgram reported an error".into()),
        ),
        _ => {}
    }
}
async fn send_completed(sender: &mpsc::Sender<CompletedUtterance>, text: String) {
    let id = uuid::Uuid::new_v4().to_string();
    match sender.try_send(CompletedUtterance { id, text }) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => {
            tracing::warn!("utterance queue full; dropping newest completed utterance")
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {}
    }
}
fn emit_error(app: &AppHandle, message: &str) {
    tracing::warn!(%message, "Deepgram failure");
    let _ = app.emit("deepgram-error", serde_json::json!({"message":message}));
    let _ = app.emit(
        "status-changed",
        serde_json::json!({"status":"error", "message":message}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_final_segment_is_ignored() {
        let mut value = UtteranceAssembler::new();
        value.add("hola".into());
        value.add("hola".into());
        assert_eq!(value.complete(), Some("hola".into()));
    }
    #[test]
    fn assembly_clears_after_completion() {
        let mut value = UtteranceAssembler::new();
        value.add("buenos".into());
        value.add("días".into());
        assert_eq!(value.complete(), Some("buenos días".into()));
        assert_eq!(value.complete(), None);
    }
}

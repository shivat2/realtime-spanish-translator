use crate::{
    app_state::{
        ActiveLogicalQuestion, ActiveRemoteRequest, AppState, CaptureSession, ConfigurationStatus,
        ConversationTurn, RequestScope,
    },
    audio::{
        devices, devices::AudioDevice, loopback, session::AudioStream, AudioSource, ListeningMode,
    },
    credentials::Provider,
    deepgram::{
        self,
        client::{CompletedUtterance, StreamConfig},
    },
    openai::{
        self,
        models::{PersonalContext, UserSettings},
    },
    window_management::{self, SourceActivity},
};
use anyhow::{Context, Result};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Delays a remote turn only long enough to merge adjacent Deepgram utterances.
/// Keep this named constant so it can become a user setting without changing timer logic.
const REMOTE_TURN_DEBOUNCE: Duration = Duration::from_millis(300);
/// A generated question remains attachable after its request starts.  This is
/// intentionally separate from the response debounce: generation starts after
/// 300 ms, while a short dependent follow-up can still revise the question.
const CONTINUATION_ATTACHMENT_WINDOW: Duration = Duration::from_millis(3_000);

#[derive(Debug, Clone)]
struct RemoteTurn {
    id: String,
    text: String,
    completed_at: std::time::Instant,
    completed_at_unix_ms: u128,
    display_generation: u64,
}

#[derive(Debug, Clone)]
struct RequestLaunch {
    scope: RequestScope,
    source: String,
    superseded: bool,
    continuation: bool,
    previous_combined_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ContinuationDecision {
    is_continuation: bool,
    reason: &'static str,
}

/// The Deepgram transcript remains the user-visible text. This value is only
/// used to make a high-confidence semantic correction before building the
/// logical question sent to OpenAI.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SemanticSegment {
    raw_segment: String,
    semantic_segment: String,
    stt_correction_applied: bool,
    correction_reason: Option<&'static str>,
}

/// Holds completed Deepgram utterances until a short pause establishes a
/// conversational turn. A generation makes an obsolete timer harmless.
#[derive(Debug, Default)]
struct PendingRemoteTurn {
    utterances: Vec<String>,
    generation: u64,
    last_completed_at: Option<std::time::Instant>,
    last_completed_at_unix_ms: Option<u128>,
    display_generation: Option<u64>,
}

impl PendingRemoteTurn {
    #[cfg(test)]
    fn append(&mut self, utterance: String) -> u64 {
        self.append_at(utterance, std::time::Instant::now(), now() as u128, 0)
    }

    fn append_at(
        &mut self,
        utterance: String,
        completed_at: std::time::Instant,
        completed_at_unix_ms: u128,
        display_generation: u64,
    ) -> u64 {
        let utterance = normalize_whitespace(&utterance);
        if !utterance.is_empty() {
            self.utterances.push(utterance);
            self.last_completed_at = Some(completed_at);
            self.last_completed_at_unix_ms = Some(completed_at_unix_ms);
            self.display_generation = Some(display_generation);
        }
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Returns the buffer only when this is still the current debounce timer.
    fn take_if_current(&mut self, generation: u64) -> Option<String> {
        (generation == self.generation).then(|| self.take())?
    }

    /// Invalidate any scheduled timer while taking the buffer exactly once.
    fn take(&mut self) -> Option<String> {
        self.generation = self.generation.wrapping_add(1);
        self.last_completed_at = None;
        self.last_completed_at_unix_ms = None;
        self.display_generation = None;
        let text = normalize_whitespace(&std::mem::take(&mut self.utterances).join(" "));
        (!text.is_empty()).then_some(text)
    }

    /// A Clear boundary must erase every piece of task-local aggregation state,
    /// including the debounce token and the previous merge timestamp.
    fn discard(&mut self) -> bool {
        let had_pending = !self.utterances.is_empty();
        self.utterances.clear();
        self.last_completed_at = None;
        self.last_completed_at_unix_ms = None;
        self.display_generation = None;
        self.generation = self.generation.wrapping_add(1);
        had_pending
    }

    fn last_completion(&self) -> Option<(std::time::Instant, u128)> {
        self.last_completed_at.zip(self.last_completed_at_unix_ms)
    }

    fn display_generation(&self) -> Option<u64> {
        self.display_generation
    }
}

fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalizes only what the continuation grammar needs: casing, Spanish
/// diacritics, punctuation, and whitespace.  Keeping it deterministic avoids
/// accidentally turning a complete independent question into a continuation.
fn normalize_continuation_text(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|character| match character {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            value if value.is_alphanumeric() => value,
            _ => ' ',
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_likely_plural_noun(word: &str) -> bool {
    // Restrict this to the common Spanish plural endings. In particular, do
    // not treat a singular word such as "país" as plural merely because it
    // ends in "s" after diacritic normalization.
    matches!(
        word,
        "problemas" | "ventajas" | "actividades" | "razones" | "clases" | "paises" | "cosas"
    ) || (word.ends_with("os") || word.ends_with("as") || word.ends_with("es"))
        && !matches!(
            word,
            "cuales"
                | "haces"
                | "tienes"
                | "quieres"
                | "puedes"
                | "ves"
                | "has"
                | "vas"
                | "eres"
                | "estas"
                | "es"
                | "mas"
                | "antes"
                | "despues"
                | "entonces"
        )
}

/// Returns true only for parent questions that strongly invite an answer made
/// up of several items. This deliberately avoids guessing from context alone.
fn parent_question_expects_multiple_items(parent_question: &str) -> bool {
    let normalized_parent = normalize_continuation_text(parent_question);
    let words: Vec<_> = normalized_parent.split_whitespace().collect();

    // "¿Qué problemas/ventajas/actividades ...?" is the most reliable pattern:
    // an interrogative qué immediately introduces a plural noun.
    if words
        .windows(2)
        .any(|pair| pair[0] == "que" && is_likely_plural_noun(pair[1]))
    {
        return true;
    }

    // A plural determiner followed by a likely plural noun and explicit list
    // prompts such as "¿Cuáles son ...?" are also high-confidence cues.
    words.windows(2).any(|pair| {
        matches!(
            pair[0],
            "los"
                | "las"
                | "unos"
                | "unas"
                | "muchos"
                | "muchas"
                | "varios"
                | "varias"
                | "algunos"
                | "algunas"
                | "otros"
                | "otras"
        ) && is_likely_plural_noun(pair[1])
    }) || words.windows(2).any(|pair| pair == ["cuales", "son"])
}

fn semantic_segment_for_parent(
    parent_question: &str,
    raw_segment: &str,
    elapsed_ms: i64,
) -> SemanticSegment {
    let raw_segment = normalize_whitespace(raw_segment);
    let within_window =
        elapsed_ms >= 0 && elapsed_ms <= CONTINUATION_ATTACHMENT_WINDOW.as_millis() as i64;
    let correction_applies = within_window
        && normalize_continuation_text(&raw_segment) == "cual es"
        && parent_question_expects_multiple_items(parent_question);

    SemanticSegment {
        semantic_segment: if correction_applies {
            "¿Cuáles?".into()
        } else {
            raw_segment.clone()
        },
        raw_segment,
        stt_correction_applied: correction_applies,
        correction_reason: correction_applies.then_some("plural antecedent in active question"),
    }
}

fn classify_continuation(
    previous_combined_text: &str,
    new_segment: &str,
    elapsed_ms: i64,
) -> ContinuationDecision {
    if previous_combined_text.trim().is_empty()
        || elapsed_ms < 0
        || elapsed_ms > CONTINUATION_ATTACHMENT_WINDOW.as_millis() as i64
    {
        return ContinuationDecision {
            is_continuation: false,
            reason: "outside continuation attachment window",
        };
    }

    let normalized = normalize_continuation_text(new_segment);
    let reason = match normalized.as_str() {
        "por que" | "y por que" => Some("short dependent why follow-up"),
        "como" | "cuales" | "cual" | "que mas" | "y tu" | "por ejemplo" | "en que sentido" => {
            Some("short dependent follow-up")
        }
        _ => None,
    };
    ContinuationDecision {
        is_continuation: reason.is_some(),
        reason: reason.unwrap_or("independent question"),
    }
}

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
    pub capture_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub mode: ListeningMode,
    pub microphone_device_id: Option<String>,
}
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartListeningResult {
    pub display_generation: u64,
}
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateRequest {
    pub source_spanish: String,
    pub action: String,
    pub settings: UserSettings,
}

#[tauri::command]
pub async fn get_audio_devices(source: Option<AudioSource>) -> Result<Vec<AudioDevice>, String> {
    tokio::task::spawn_blocking(move || devices::enumerate(source.unwrap_or(AudioSource::System)))
        .await
        .map_err(|error| format!("Audio device enumeration failed: {error}"))?
        .map_err(|error| devices::describe_error(&error))
}
#[tauri::command]
pub async fn get_configuration_status() -> Result<ConfigurationStatus, String> {
    tokio::task::spawn_blocking(ConfigurationStatus::read)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn store_provider_key(provider: Provider) -> Result<ConfigurationStatus, String> {
    tokio::task::spawn_blocking(move || {
        provider.store_environment_key()?;
        Ok(ConfigurationStatus::read())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| error.to_string())
}

#[tauri::command]
pub async fn remove_provider_key(provider: Provider) -> Result<ConfigurationStatus, String> {
    tokio::task::spawn_blocking(move || {
        provider.remove_stored_key()?;
        Ok(ConfigurationStatus::read())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error: anyhow::Error| error.to_string())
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
    technical: State<'_, crate::technical::Handle>,
    request: StartListeningRequest,
) -> Result<StartListeningResult, String> {
    if request.device_id.trim().is_empty() {
        return Err("Select a Windows output device before listening.".into());
    }
    if request
        .microphone_device_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty() || request.mode != ListeningMode::Technical)
    {
        return Err("Select a microphone in Technical English mode before enabling it.".into());
    }
    if request.mode == ListeningMode::Technical
        && request.settings.technical.question_source
            == crate::openai::models::QuestionSource::Microphone
        && request.microphone_device_id.is_none()
    {
        return Err("Select a microphone before starting microphone-triggered questions.".into());
    }
    let (deepgram_key, openai_available) = tokio::task::spawn_blocking(|| {
        Provider::Deepgram
            .key()
            .map(|key| (key, Provider::OpenAi.key().is_ok()))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    let technical_mode = request.mode == ListeningMode::Technical;
    let timing = &request.settings.technical;
    let transcription = StreamConfig {
        key: deepgram_key.into(),
        requested_endpointing_ms: if technical_mode {
            timing.endpointing_ms
        } else {
            request.settings.endpointing_ms
        },
        requested_utterance_end_ms: request.settings.utterance_end_ms,
        endpointing_ms: if technical_mode {
            timing.endpointing_ms.clamp(100, 3_000)
        } else {
            request.settings.endpointing_ms
        },
        utterance_end_ms: if technical_mode {
            request.settings.utterance_end_ms.max(1_000)
        } else {
            request.settings.utterance_end_ms
        },
        fallback_ms: if technical_mode {
            timing.fallback_ms.clamp(250, 5_000)
        } else {
            request.settings.utterance_end_ms
        },
    };
    let mut session = state.capture.lock().await;
    if state.quitting.load(Ordering::Acquire) {
        return Err("The application is closing.".into());
    }
    if let Some(previous) = session.take() {
        previous.cancel.cancel();
    }
    let display_generation = advance_display_generation(&state, "new listening session").await;
    *state.settings.lock().await = request.settings.clone();
    *state.status.lock().await = ListeningStatus::Connecting;
    let cancel = CancellationToken::new();
    let capture_id = request.capture_id.unwrap_or_else(uuid::Uuid::new_v4);
    *session = Some(CaptureSession {
        id: capture_id,
        cancel: cancel.clone(),
        diagnostic: false,
    });
    window_management::capture_starting(&app, capture_id, request.microphone_device_id.is_some());
    if technical_mode {
        if let Some(knowledge) = app.try_state::<crate::knowledge::Knowledge>() {
            let knowledge = knowledge.inner().clone();
            tokio::spawn(async move {
                knowledge.log_configuration(capture_id).await;
            });
        }
    }
    technical.set_capture((technical_mode && openai_available).then_some(
        crate::technical::Capture {
            id: capture_id,
            question_source: timing.question_source,
            continuation: Duration::from_millis(timing.continuation_ms.clamp(500, 15_000).into()),
            pending_retention: Duration::from_millis(
                timing.pending_retention_ms.clamp(1_000, 60_000).into(),
            ),
            depth: timing.answer_depth,
        },
    ));
    let utterances = if request.mode == ListeningMode::Spanish {
        let (utterance_tx, utterance_rx) = mpsc::channel::<CompletedUtterance>(8);
        let (remote_turn_tx, remote_turn_rx) = mpsc::channel::<RemoteTurn>(8);
        tokio::spawn(aggregate_remote_turns(
            utterance_rx,
            remote_turn_tx,
            state.inner().clone(),
            state.generation_updates.subscribe(),
        ));
        tokio::spawn(process_remote_turns(
            app.clone(),
            state.inner().clone(),
            remote_turn_rx,
        ));
        Some(utterance_tx)
    } else if openai_available {
        Some(technical.turns.clone())
    } else {
        None
    };
    let inputs = std::iter::once((AudioSource::System, request.device_id)).chain(
        request
            .microphone_device_id
            .map(|id| (AudioSource::Microphone, id)),
    );
    for (source, device_id) in inputs {
        let stream = AudioStream {
            capture_id,
            source,
            mode: request.mode,
        };
        let source_cancel = cancel.child_token();
        let frames = stream.start_capture(
            app.clone(),
            device_id,
            source_cancel.clone(),
            state.capture_tasks.token(),
        );
        state.capture_tasks.spawn(deepgram::client::stream(
            app.clone(),
            stream,
            frames,
            utterances.clone(),
            transcription.clone(),
            source_cancel,
            state.generation_updates.subscribe(),
        ));
    }
    Ok(StartListeningResult { display_generation })
}

#[tauri::command]
pub async fn stop_listening(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    technical: State<'_, crate::technical::Handle>,
) -> Result<(), String> {
    let mut session = state.capture.lock().await;
    technical.set_capture(None);
    if let Some(active) = session.take() {
        window_management::capture_stopping(&app, active.id);
        active.cancel.cancel();
        let _ = app.emit(
            "capture-stopped",
            serde_json::json!({"captureId": active.id}),
        );
    }
    *state.status.lock().await = ListeningStatus::Idle;
    let display_generation = current_display_generation(&state).await;
    let _ = app.emit(
        "status-changed",
        serde_json::json!({"status":"idle", "displayGeneration": display_generation}),
    );
    Ok(())
}
#[tauri::command]
pub async fn debug_capture_wav(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    device_id: String,
) -> Result<String, String> {
    if device_id.trim().is_empty() {
        return Err("Select a Windows output device for the WAV test.".into());
    }
    let mut session = state.capture.lock().await;
    if state.quitting.load(Ordering::Acquire) {
        return Err("The application is closing.".into());
    }
    if session.is_some() {
        return Err("Stop listening before running the WAV test.".into());
    }
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let path = directory.join("loopback-diagnostic.wav");
    let id = uuid::Uuid::new_v4();
    let cancel = CancellationToken::new();
    *session = Some(CaptureSession {
        id,
        cancel: cancel.clone(),
        diagnostic: true,
    });
    window_management::capture_starting(&app, id, false);
    let capture_app = app.clone();
    let task = state.capture_tasks.token();
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    let worker = std::thread::Builder::new()
        .name("wasapi-loopback-diagnostic".into())
        .spawn(move || {
            let _task = task;
            tracing::info!("WASAPI diagnostic capture thread started");
            let result = (|| -> Result<_> {
                let mut pcm = Vec::new();
                loopback::run_capture(
                    AudioSource::System,
                    &device_id,
                    cancel.clone(),
                    Some(Duration::from_secs(5)),
                    800,
                    |_| {
                        window_management::audio_source_changed(
                            &capture_app,
                            id,
                            AudioSource::System,
                            SourceActivity::Active,
                        )
                    },
                    |frame, _, _| pcm.extend(frame),
                )?;
                anyhow::ensure!(!cancel.is_cancelled(), "WAV diagnostic stopped.");
                std::fs::write(&path, loopback::wav_bytes(&pcm))
                    .context("Could not write loopback diagnostic WAV")?;
                Ok(path.display().to_string())
            })()
            .map_err(|error| crate::audio::devices::describe_error(&error));
            window_management::capture_ended(&capture_app, id);
            let _ = result_tx.send(result);
        });
    drop(session);
    let output = match worker {
        Ok(_) => result_rx
            .await
            .map_err(|_| "WASAPI diagnostic thread exited before returning a result".to_string())
            .and_then(|result| result),
        Err(error) => Err(format!("Could not start WASAPI diagnostic thread: {error}")),
    };
    let mut session = state.capture.lock().await;
    if session.as_ref().is_some_and(|active| active.id == id) {
        *session = None;
    }
    window_management::capture_ended(&app, id);
    output
}

#[tauri::command]
pub async fn process_utterance(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    source_spanish: String,
) -> Result<(), String> {
    let launch = begin_manual_request(&state, source_spanish).await;
    process_request(app, state.inner().clone(), launch, "new", true, None)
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
    let launch = begin_manual_request(&state, request.source_spanish).await;
    process_request(
        app,
        state.inner().clone(),
        launch,
        &request.action,
        false,
        None,
    )
    .await
    .map_err(|error| error.to_string())
}
async fn aggregate_remote_turns(
    mut receiver: mpsc::Receiver<CompletedUtterance>,
    sender: mpsc::Sender<RemoteTurn>,
    state: Arc<AppState>,
    mut generation_updates: tokio::sync::watch::Receiver<u64>,
) {
    let mut pending = PendingRemoteTurn::default();
    let mut timer: Option<(u64, std::pin::Pin<Box<tokio::time::Sleep>>)> = None;
    let mut display_generation = *generation_updates.borrow();

    loop {
        tokio::select! {
            // If a receive and a timer wake at once, include the already-arrived
            // utterance and restart the debounce rather than prematurely flushing.
            biased;
            changed = generation_updates.changed() => {
                if changed.is_err() { break; }
                let old_generation = display_generation;
                display_generation = *generation_updates.borrow_and_update();
                let discarded = pending.discard();
                timer = None;
                tracing::info!(old_generation, new_generation = display_generation, pending_buffer_discarded = discarded, debounce_cancelled = true, "Clear/new listening session reset remote-turn aggregation");
            },
            utterance = receiver.recv() => match utterance {
                Some(utterance) => {
                    tracing::info!(utterance_id = %utterance.id, completed_at_unix_ms = utterance.completed_at_unix_ms, display_generation = utterance.display_generation, "Completed Deepgram utterance received");
                    if utterance.display_generation != display_generation {
                        tracing::info!(utterance_id = %utterance.id, utterance_generation = utterance.display_generation, current_generation = display_generation, reason = "completed utterance belongs to an older listening session", "Completed utterance discarded");
                        continue;
                    }
                    let generation = pending.append_at(
                        utterance.text,
                        utterance.completed_at,
                        utterance.completed_at_unix_ms,
                        utterance.display_generation,
                    );
                    tracing::debug!(generation, "Pending remote-turn buffer updated");
                    timer = Some((generation, Box::pin(tokio::time::sleep(REMOTE_TURN_DEBOUNCE))));
                    tracing::debug!(generation, debounce_ms = REMOTE_TURN_DEBOUNCE.as_millis(), "Remote-turn debounce timer restarted");
                }
                None => {
                    // Stop closes the Deepgram sender after it has delivered its final
                    // assembled utterance. Flush immediately so it is not lost.
                    let completion = pending.last_completion();
                    let display_generation = pending.display_generation();
                    if let (Some(text), Some((completed_at, completed_at_unix_ms)), Some(display_generation)) = (pending.take(), completion, display_generation) {
                        if display_generation == current_display_generation(&state).await {
                            flush_remote_turn(&sender, text, completed_at, completed_at_unix_ms, display_generation, "input closed while stopping").await;
                        }
                    }
                    break;
                }
            },
            _ = async { if let Some((_, timer)) = &mut timer { timer.as_mut().await } }, if timer.is_some() => {
                let generation = timer.as_ref().expect("timer checked above").0;
                let completion = pending.last_completion();
                let display_generation = pending.display_generation();
                if let (Some(text), Some((completed_at, completed_at_unix_ms)), Some(display_generation)) = (pending.take_if_current(generation), completion, display_generation) {
                    tracing::info!(generation, "Remote-turn debounce timer expired");
                    if display_generation == current_display_generation(&state).await {
                        flush_remote_turn(&sender, text, completed_at, completed_at_unix_ms, display_generation, "debounce expired").await;
                    } else {
                        tracing::info!(display_generation, "Pending remote turn discarded after Clear generation invalidation");
                    }
                }
                timer = None;
            }
        }
    }
}

async fn flush_remote_turn(
    sender: &mpsc::Sender<RemoteTurn>,
    text: String,
    completed_at: std::time::Instant,
    completed_at_unix_ms: u128,
    display_generation: u64,
    reason: &str,
) {
    let turn = RemoteTurn {
        id: uuid::Uuid::new_v4().to_string(),
        text,
        completed_at,
        completed_at_unix_ms,
        display_generation,
    };
    tracing::info!(
        turn_id = %turn.id,
        reason,
        completed_at_unix_ms = turn.completed_at_unix_ms,
        debounce_duration_ms = turn.completed_at.elapsed().as_millis(),
        "Remote-turn debounce flushed; preparing OpenAI request"
    );
    if sender.send(turn).await.is_err() {
        tracing::debug!("Remote-turn processor stopped before the combined turn could be sent");
    }
}

async fn process_remote_turns(
    app: AppHandle,
    state: Arc<AppState>,
    mut receiver: mpsc::Receiver<RemoteTurn>,
) {
    while let Some(turn) = receiver.recv().await {
        if turn.display_generation != current_display_generation(&state).await {
            tracing::info!(turn_id = %turn.id, turn_generation = turn.display_generation, "Stale remote turn discarded before request start");
            continue;
        }
        let Some(launch) = begin_remote_request(
            &state,
            turn.text,
            turn.completed_at_unix_ms,
            turn.display_generation,
        )
        .await
        else {
            tracing::info!(turn_id = %turn.id, turn_generation = turn.display_generation, reason = "generation changed while waiting to assign an OpenAI revision", "Stale remote turn discarded before request start");
            continue;
        };
        if launch.superseded {
            tracing::info!(
                request_revision = launch.scope.revision,
                continuation = launch.continuation,
                "OpenAI request superseded by newer remote speech"
            );
        }
        let _ = app.emit(
            "utterance-complete",
            serde_json::json!({
                "id":turn.id,
                "text":launch.source,
                "revision":launch.scope.revision,
                "displayGeneration":launch.scope.display_generation,
                "updating":launch.continuation
            }),
        );
        let request_app = app.clone();
        let request_state = state.clone();
        tokio::spawn(async move {
            let error_scope = launch.scope.clone();
            if let Err(error) = process_request(
                request_app.clone(),
                request_state,
                launch,
                "new",
                true,
                Some(turn.completed_at),
            )
            .await
            {
                if !error.to_string().contains("superseded") {
                    let _ = request_app.emit(
                        "assistant-error",
                        serde_json::json!({"message":error.to_string(), "revision": error_scope.revision, "displayGeneration": error_scope.display_generation}),
                    );
                }
            }
        });
    }
}
async fn process_request(
    app: AppHandle,
    state: Arc<AppState>,
    launch: RequestLaunch,
    variation: &str,
    add_remote_turn: bool,
    transcript_completed_at: Option<std::time::Instant>,
) -> Result<()> {
    if !is_current_request(&state, &launch.scope).await {
        tracing::info!(
            request_revision = launch.scope.revision,
            display_generation = launch.scope.display_generation,
            reason = "request invalidated before processing began",
            "OpenAI request discarded"
        );
        return Ok(());
    }
    tracing::info!(
        request_revision = launch.scope.revision,
        display_generation = launch.scope.display_generation,
        "OpenAI request generation and revision"
    );
    *state.status.lock().await = ListeningStatus::Processing;
    let _ = app.emit(
        "status-changed",
        serde_json::json!({"status":"processing", "message": if launch.continuation { "Updating with continued speech..." } else { "Translating..." }, "displayGeneration": launch.scope.display_generation}),
    );
    let settings = state.settings.lock().await.clone();
    // Confirmed user answers are authoritative; remote context remains separate.
    let user_snapshot: Vec<_> = state
        .confirmed_user_turns
        .lock()
        .await
        .iter()
        .rev()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let remote_snapshot: Vec<_> = state
        .remote_conversation
        .lock()
        .await
        .iter()
        .rev()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut remote_snapshot = remote_snapshot;
    // If the first request has not finished yet, its question is not in
    // completed history.  Preserve that parent as request context when its
    // dependent follow-up replaces the request.
    add_logical_parent_context(&mut remote_snapshot, &launch);
    let progress_app = app.clone();
    let progress_source = launch.source.clone();
    let progress_scope = launch.scope.clone();
    let cancellation = launch.scope.cancellation.clone();
    let streamed = openai::client::generate_streaming(
        &launch.source,
        &remote_snapshot,
        &user_snapshot,
        &settings,
        variation,
        None,
        cancellation.clone(),
        move |update| {
            if !cancellation.is_cancelled() {
                let phase = match update.phase {
                    openai::client::StreamPhase::Translating => "translating",
                    openai::client::StreamPhase::KeyIdeas => "key_ideas",
                    openai::client::StreamPhase::GeneratingReply => "generating_reply",
                };
                let _ = progress_app.emit(
                    "assistant-progress",
                    serde_json::json!({
                        "revision": progress_scope.revision,
                        "displayGeneration": progress_scope.display_generation,
                        "sourceSpanish": progress_source,
                        "phase": phase,
                        "translation": update.sections.translation,
                        "keyIdeas": update.sections.key_ideas,
                        "suggestedReplySpanish": update.sections.spanish_reply,
                        "suggestedReplyEnglish": update.sections.english_reply
                    }),
                );
            }
        },
    )
    .await;
    let streamed = match streamed {
        Ok(value) => value,
        Err(error) if error.is_cancelled() || !is_current_request(&state, &launch.scope).await => {
            tracing::info!(
                request_revision = launch.scope.revision,
                display_generation = launch.scope.display_generation,
                reason = if error.is_cancelled() {
                    "request cancellation token was cancelled"
                } else {
                    "request revision or generation is no longer current"
                },
                "Stale result discarded"
            );
            return Ok(());
        }
        Err(error) if error.is_retryable() => {
            tracing::warn!(%error, request_revision = launch.scope.revision, "stream failed; retrying once");
            openai::client::generate_streaming(
                &launch.source,
                &remote_snapshot,
                &user_snapshot,
                &settings,
                "Use a different concise wording.",
                None,
                launch.scope.cancellation.clone(),
                |_| {},
            )
            .await?
        }
        Err(error) => return Err(error.into()),
    };
    let result = streamed.result;
    let frontend_emit_started = std::time::Instant::now();
    // Keep the revision lock through the final state mutation and event emission:
    // Clear or a continuation cannot interleave an obsolete final result here.
    let mut requests = state.remote_requests.lock().await;
    if !scope_is_current(&requests, &launch.scope) {
        tracing::info!(
            request_revision = launch.scope.revision,
            display_generation = launch.scope.display_generation,
            current_generation = requests.display_generation,
            reason = "final result revision or generation is no longer active",
            "Stale result discarded"
        );
        return Ok(());
    }
    if add_remote_turn {
        let mut conversation = state.remote_conversation.lock().await;
        if let Some(previous) = &launch.previous_combined_text {
            if let Some(existing) = conversation
                .iter_mut()
                .rev()
                .find(|turn| turn.speaker == "remote" && turn.spanish == *previous)
            {
                existing.spanish = launch.source.clone();
                existing.english = Some(result.english_translation.clone());
                existing.created_at = now();
            } else {
                conversation.push_back(ConversationTurn {
                    id: uuid::Uuid::new_v4().to_string(),
                    speaker: "remote".into(),
                    spanish: launch.source.clone(),
                    english: Some(result.english_translation.clone()),
                    created_at: now(),
                });
            }
        } else {
            conversation.push_back(ConversationTurn {
                id: uuid::Uuid::new_v4().to_string(),
                speaker: "remote".into(),
                spanish: launch.source.clone(),
                english: Some(result.english_translation.clone()),
                created_at: now(),
            });
        }
        while conversation.len() > 10 {
            conversation.pop_front();
        }
    }
    app.emit(
        "assistant-result",
        serde_json::json!({
            "revision":launch.scope.revision,
            "displayGeneration":launch.scope.display_generation,
            "result":result
        }),
    )?;
    tracing::info!(
        request_revision = launch.scope.revision,
        display_generation = launch.scope.display_generation,
        "Assistant result accepted for current generation"
    );
    requests.active = None;
    drop(requests);
    let frontend_emission_ms = frontend_emit_started.elapsed().as_millis();
    if let Some(completed_at) = transcript_completed_at {
        tracing::info!(
            frontend_emission_ms,
            total_transcript_to_result_ms = completed_at.elapsed().as_millis(),
            "Frontend assistant-result event emitted"
        );
    } else {
        tracing::info!(
            frontend_emission_ms,
            "Frontend assistant-result event emitted"
        );
    }
    *state.status.lock().await = ListeningStatus::Listening;
    let _ = app.emit("status-changed", serde_json::json!({"status":"listening", "displayGeneration": launch.scope.display_generation}));
    Ok(())
}

fn add_logical_parent_context(remote_snapshot: &mut Vec<ConversationTurn>, launch: &RequestLaunch) {
    if let Some(previous) = &launch.previous_combined_text {
        if !remote_snapshot.iter().any(|turn| turn.spanish == *previous) {
            remote_snapshot.push(ConversationTurn {
                id: format!("logical-context-{}", launch.scope.revision),
                speaker: "remote".into(),
                spanish: previous.clone(),
                english: None,
                created_at: now(),
            });
        }
    }
}

async fn begin_remote_request(
    state: &Arc<AppState>,
    text: String,
    completed_at_unix_ms: u128,
    expected_generation: u64,
) -> Option<RequestLaunch> {
    let mut requests = state.remote_requests.lock().await;
    if requests.display_generation != expected_generation {
        return None;
    }
    let text = normalize_whitespace(&text);
    let completed_at_ms = completed_at_unix_ms.min(i64::MAX as u128) as i64;
    let mut continuation = false;
    let mut previous_combined_text = None;
    let mut continuation_elapsed_ms = None;
    let source = if let Some(logical) = requests.active_logical_question.as_mut() {
        let elapsed_ms = completed_at_ms.saturating_sub(logical.last_completed_at_ms);
        let semantic = semantic_segment_for_parent(&logical.combined_text, &text, elapsed_ms);
        let decision = classify_continuation(
            &logical.combined_text,
            &semantic.semantic_segment,
            elapsed_ms,
        );
        if decision.is_continuation {
            continuation = true;
            continuation_elapsed_ms = Some(elapsed_ms);
            previous_combined_text = Some(logical.combined_text.clone());
            logical.raw_segments.push(semantic.raw_segment.clone());
            logical.segments.push(semantic.semantic_segment.clone());
            logical.combined_text = normalize_whitespace(&format!(
                "{} {}",
                logical.combined_text, semantic.semantic_segment
            ));
            logical.last_completed_at_ms = completed_at_ms;
            logical.finalized = false;
            tracing::info!(
                continuation = true,
                continuation_elapsed_ms = elapsed_ms,
                logical_question_age_ms = completed_at_ms.saturating_sub(logical.first_completed_at_ms),
                stt_correction_applied = semantic.stt_correction_applied,
                correction_reason = semantic.correction_reason.unwrap_or("none"),
                reason = decision.reason,
                logical_question_id = %logical.id,
                "Dependent Deepgram segment attached to active logical question"
            );
            logical.combined_text.clone()
        } else {
            logical.finalized = true;
            let question = ActiveLogicalQuestion {
                id: uuid::Uuid::new_v4(),
                segments: vec![text.clone()],
                raw_segments: vec![text.clone()],
                combined_text: text.clone(),
                first_completed_at_ms: completed_at_ms,
                last_completed_at_ms: completed_at_ms,
                latest_request_revision: None,
                finalized: false,
            };
            tracing::info!(
                continuation = false,
                continuation_elapsed_ms = elapsed_ms,
                stt_correction_applied = semantic.stt_correction_applied,
                correction_reason = semantic.correction_reason.unwrap_or("none"),
                reason = decision.reason,
                "New independent Deepgram question replaced active logical question"
            );
            *logical = question;
            text.clone()
        }
    } else {
        requests.active_logical_question = Some(ActiveLogicalQuestion {
            id: uuid::Uuid::new_v4(),
            segments: vec![text.clone()],
            raw_segments: vec![text.clone()],
            combined_text: text.clone(),
            first_completed_at_ms: completed_at_ms,
            last_completed_at_ms: completed_at_ms,
            latest_request_revision: None,
            finalized: false,
        });
        text.clone()
    };
    let superseded = requests
        .active
        .take()
        .map(|active| {
            active.cancellation.cancel();
            true
        })
        .unwrap_or(false);
    requests.next_revision = requests.next_revision.wrapping_add(1);
    let cancellation = CancellationToken::new();
    let scope = RequestScope {
        revision: requests.next_revision,
        display_generation: requests.display_generation,
        cancellation: cancellation.clone(),
    };
    requests.active = Some(ActiveRemoteRequest {
        revision: scope.revision,
        display_generation: scope.display_generation,
        cancellation,
    });
    if let Some(logical) = requests.active_logical_question.as_mut() {
        logical.latest_request_revision = Some(scope.revision);
    }
    tracing::info!(
        request_revision = scope.revision,
        display_generation = scope.display_generation,
        continuation,
        continuation_elapsed_ms,
        logical_question_id = %requests.active_logical_question.as_ref().expect("logical question assigned above").id,
        "OpenAI request revision assigned"
    );
    Some(RequestLaunch {
        scope,
        source,
        superseded,
        continuation,
        previous_combined_text,
    })
}

async fn begin_manual_request(state: &Arc<AppState>, source: String) -> RequestLaunch {
    let mut requests = state.remote_requests.lock().await;
    let superseded = requests
        .active
        .take()
        .map(|active| {
            active.cancellation.cancel();
            true
        })
        .unwrap_or(false);
    requests.next_revision = requests.next_revision.wrapping_add(1);
    let cancellation = CancellationToken::new();
    let scope = RequestScope {
        revision: requests.next_revision,
        display_generation: requests.display_generation,
        cancellation: cancellation.clone(),
    };
    requests.active = Some(ActiveRemoteRequest {
        revision: scope.revision,
        display_generation: scope.display_generation,
        cancellation,
    });
    tracing::info!(
        request_revision = scope.revision,
        display_generation = scope.display_generation,
        "OpenAI request revision assigned"
    );
    RequestLaunch {
        scope,
        source,
        superseded,
        continuation: false,
        previous_combined_text: None,
    }
}

fn scope_is_current(requests: &crate::app_state::RemoteRequestState, scope: &RequestScope) -> bool {
    requests.active.as_ref().is_some_and(|active| {
        active.revision == scope.revision
            && active.display_generation == scope.display_generation
            && !scope.cancellation.is_cancelled()
    })
}
fn invalidate_display(requests: &mut crate::app_state::RemoteRequestState) -> u64 {
    if let Some(active) = requests.active.take() {
        active.cancellation.cancel();
    }
    requests.active_logical_question = None;
    requests.display_generation = requests.display_generation.wrapping_add(1);
    requests.next_revision = requests.next_revision.wrapping_add(1);
    requests.display_generation
}
pub(crate) async fn advance_display_generation(state: &Arc<AppState>, reason: &str) -> u64 {
    let (old_generation, new_generation, active_request_invalidated) = {
        let mut requests = state.remote_requests.lock().await;
        let old_generation = requests.display_generation;
        let active_request_invalidated = requests.active.is_some();
        let new_generation = invalidate_display(&mut requests);
        (old_generation, new_generation, active_request_invalidated)
    };
    state.generation_updates.send_replace(new_generation);
    tracing::info!(%reason, old_generation, new_generation, active_request_invalidated, "Listening display generation advanced");
    new_generation
}
async fn current_display_generation(state: &Arc<AppState>) -> u64 {
    state.remote_requests.lock().await.display_generation
}
async fn is_current_request(state: &Arc<AppState>, scope: &RequestScope) -> bool {
    scope_is_current(&*state.remote_requests.lock().await, scope)
}

#[tauri::command]
pub async fn add_user_turn(
    state: State<'_, Arc<AppState>>,
    spanish: String,
    english: String,
) -> Result<(), String> {
    let mut conversation = state.confirmed_user_turns.lock().await;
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
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearConversationResult {
    pub display_generation: u64,
    pub status: ListeningStatus,
}

#[tauri::command]
pub async fn clear_conversation(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<ClearConversationResult, String> {
    tracing::info!("Clear requested");
    let session = state.capture.lock().await;
    let display_generation = advance_display_generation(&state, "Clear requested").await;
    state.remote_conversation.lock().await.clear();
    state.confirmed_user_turns.lock().await.clear();
    let status = if session.as_ref().is_some_and(|active| !active.diagnostic) {
        ListeningStatus::Listening
    } else {
        ListeningStatus::Idle
    };
    *state.status.lock().await = status;
    let _ = app.emit(
        "status-changed",
        serde_json::json!({"status": status, "message": "", "displayGeneration": display_generation}),
    );
    Ok(ClearConversationResult {
        display_generation,
        status,
    })
}
#[tauri::command]
pub async fn load_settings(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<UserSettings, String> {
    let path = settings_path(&app)?;
    if let Ok(data) = tokio::fs::read_to_string(path).await {
        let mut settings =
            serde_json::from_str::<UserSettings>(&data).map_err(|error| error.to_string())?;
        if settings.personal_context.free_form.trim().is_empty()
            && !settings.known_facts.trim().is_empty()
        {
            settings.personal_context.free_form = std::mem::take(&mut settings.known_facts);
        }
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
    window_management::apply_preferences(&app, &settings).map_err(|error| error.to_string())?;
    *state.settings.lock().await = settings;
    Ok(())
}
#[tauri::command]
pub async fn reset_personal_context(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<UserSettings, String> {
    let mut settings = state.settings.lock().await.clone();
    settings.personal_context = PersonalContext::default();
    settings.known_facts.clear();
    let path = settings_path(&app)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| error.to_string())?;
    }
    tokio::fs::write(
        &path,
        serde_json::to_vec_pretty(&settings).map_err(|error| error.to_string())?,
    )
    .await
    .map_err(|error| error.to_string())?;
    *state.settings.lock().await = settings.clone();
    Ok(settings)
}
pub(crate) fn settings_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|error| error.to_string())?
        .join("settings.json"))
}
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_utterance_flushes_after_300_ms() {
        assert_eq!(REMOTE_TURN_DEBOUNCE, Duration::from_millis(300));
        let mut pending = PendingRemoteTurn::default();
        let generation = pending.append(" Hola,  ¿cómo estás? ".into());
        assert_eq!(
            pending.take_if_current(generation),
            Some("Hola, ¿cómo estás?".into())
        );
        assert_eq!(pending.take_if_current(generation), None);
    }

    #[test]
    fn two_utterances_inside_window_are_combined_in_order() {
        let mut pending = PendingRemoteTurn::default();
        let old_generation = pending.append("Hola, ¿cómo estás?".into());
        let generation = pending.append(" ¿Cómo   te llamas? ".into());
        assert_eq!(pending.take_if_current(old_generation), None);
        assert_eq!(
            pending.take_if_current(generation),
            Some("Hola, ¿cómo estás? ¿Cómo te llamas?".into())
        );
    }

    #[test]
    fn two_utterances_outside_window_are_separate_turns() {
        let mut pending = PendingRemoteTurn::default();
        let first = pending.append("Hola".into());
        assert_eq!(pending.take_if_current(first), Some("Hola".into()));
        let second = pending.append("¿Cómo estás?".into());
        assert_eq!(pending.take_if_current(second), Some("¿Cómo estás?".into()));
    }

    #[test]
    fn three_rapid_utterances_form_one_turn() {
        let mut pending = PendingRemoteTurn::default();
        pending.append("Uno".into());
        pending.append("Dos".into());
        let generation = pending.append("Tres".into());
        assert_eq!(
            pending.take_if_current(generation),
            Some("Uno Dos Tres".into())
        );
    }

    #[test]
    fn stale_timer_cannot_flush_newer_buffer() {
        let mut pending = PendingRemoteTurn::default();
        let stale_generation = pending.append("Primero".into());
        let current_generation = pending.append("Segundo".into());
        assert_eq!(pending.take_if_current(stale_generation), None);
        assert_eq!(
            pending.take_if_current(current_generation),
            Some("Primero Segundo".into())
        );
    }

    #[test]
    fn stopping_flushes_pending_text_once() {
        let mut pending = PendingRemoteTurn::default();
        pending.append("La frase final".into());
        assert_eq!(pending.take(), Some("La frase final".into()));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn one_openai_request_per_combined_turn() {
        let mut pending = PendingRemoteTurn::default();
        let generation = pending.append("Solo una vez".into());
        assert_eq!(
            pending.take_if_current(generation),
            Some("Solo una vez".into())
        );
        assert_eq!(pending.take_if_current(generation), None);
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn current_scope_prevents_an_older_result_from_committing() {
        let old_cancel = CancellationToken::new();
        let old = RequestScope {
            revision: 1,
            display_generation: 0,
            cancellation: old_cancel.clone(),
        };
        let new_cancel = CancellationToken::new();
        let state = crate::app_state::RemoteRequestState {
            next_revision: 2,
            display_generation: 0,
            active: Some(ActiveRemoteRequest {
                revision: 2,
                display_generation: 0,
                cancellation: new_cancel.clone(),
            }),
            active_logical_question: None,
        };
        old_cancel.cancel();
        assert!(!scope_is_current(&state, &old));
        assert!(scope_is_current(
            &state,
            &RequestScope {
                revision: 2,
                display_generation: 0,
                cancellation: new_cancel
            }
        ));
    }

    #[test]
    fn continuation_classifier_normalizes_short_dependent_followups() {
        let previous = "¿Crees que es mejor vivir en un pueblo o en una ciudad?";
        let decision = classify_continuation(previous, " ¿POR   QUÉ?! ", 1_458);
        assert!(decision.is_continuation);
        assert_eq!(decision.reason, "short dependent why follow-up");
        assert!(classify_continuation(previous, "¿Por qué?", 2_900).is_continuation);
        assert!(!classify_continuation(previous, "¿Por qué?", 3_001).is_continuation);
    }

    #[test]
    fn continuation_classifier_covers_required_dependent_prompts() {
        let previous = "¿Qué opinas de vivir cerca de la universidad?";
        for follow_up in [
            "¿Y por qué?",
            "¿Cómo?",
            "¿Cuáles?",
            "¿Cuál?",
            "¿Qué más?",
            "¿Y tú?",
            "¿Por ejemplo?",
            "¿En qué sentido?",
        ] {
            assert!(
                classify_continuation(previous, follow_up, 1_000).is_continuation,
                "{follow_up} should attach"
            );
        }
    }

    #[test]
    fn cual_es_stt_ambiguity_is_corrected_for_a_plural_parent_question() {
        let parent = "¿Qué problemas ves en tu ciudad?";
        let semantic = semantic_segment_for_parent(parent, "¿Cuál es?", 1_000);

        assert_eq!(semantic.raw_segment, "¿Cuál es?");
        assert_eq!(semantic.semantic_segment, "¿Cuáles?");
        assert!(semantic.stt_correction_applied);
        assert_eq!(
            semantic.correction_reason,
            Some("plural antecedent in active question")
        );
        assert!(classify_continuation(parent, &semantic.semantic_segment, 1_000).is_continuation);
    }

    #[test]
    fn cual_es_correction_requires_a_clear_plural_antecedent() {
        let plural_parent = "¿Qué ventajas tiene?";
        let plural = semantic_segment_for_parent(plural_parent, "¿Cuál es?", 1_000);
        assert_eq!(plural.semantic_segment, "¿Cuáles?");
        assert!(
            classify_continuation(plural_parent, &plural.semantic_segment, 1_000).is_continuation
        );

        let singular_parent = "¿Qué ventaja tiene?";
        let singular = semantic_segment_for_parent(singular_parent, "¿Cuál es?", 1_000);
        assert_eq!(singular.semantic_segment, "¿Cuál es?");
        assert!(!singular.stt_correction_applied);
        assert!(
            !classify_continuation(singular_parent, &singular.semantic_segment, 1_000)
                .is_continuation
        );
    }

    #[test]
    fn standalone_cual_questions_are_never_corrected() {
        for standalone in ["¿Cuál es tu nombre?", "¿Cuál es tu clase favorita?"] {
            let semantic = semantic_segment_for_parent("", standalone, 1_000);
            assert_eq!(semantic.raw_segment, standalone);
            assert_eq!(semantic.semantic_segment, standalone);
            assert!(!semantic.stt_correction_applied);
        }
    }

    #[test]
    fn raw_cuales_keeps_existing_continuation_behavior() {
        let parent = "¿Qué actividades haces los fines de semana?";
        let semantic = semantic_segment_for_parent(parent, "¿Cuáles?", 1_000);
        assert_eq!(semantic.semantic_segment, "¿Cuáles?");
        assert!(!semantic.stt_correction_applied);
        assert!(classify_continuation(parent, &semantic.semantic_segment, 1_000).is_continuation);
    }

    #[test]
    fn independent_question_inside_attachment_window_does_not_attach() {
        let decision = classify_continuation(
            "¿Qué opinas de vivir en una ciudad?",
            "¿Qué haces normalmente los fines de semana?",
            1_000,
        );
        assert!(!decision.is_continuation);
        assert_eq!(decision.reason, "independent question");
    }

    #[tokio::test]
    async fn active_question_is_retained_after_generation_starts() {
        let state = AppState::new();
        let launch = begin_remote_request(&state, "¿Qué opinas de esta ciudad?".into(), 1_000, 0)
            .await
            .expect("first remote question should start");
        let requests = state.remote_requests.lock().await;
        let logical = requests
            .active_logical_question
            .as_ref()
            .expect("logical question must outlive the debounce and request launch");
        assert_eq!(logical.combined_text, launch.source);
        assert_eq!(logical.latest_request_revision, Some(launch.scope.revision));
        assert!(!logical.finalized);
    }

    #[tokio::test]
    async fn dependent_followup_cancels_revision_and_replacement_receives_combined_text() {
        let state = AppState::new();
        let first = begin_remote_request(
            &state,
            "¿Crees que es mejor vivir en un pueblo o en una ciudad?".into(),
            12_34_24_477,
            0,
        )
        .await
        .expect("comparison should start");
        let replacement = begin_remote_request(&state, "¿Por qué?".into(), 12_34_25_935, 0)
            .await
            .expect("dependent follow-up should replace the request");

        assert!(first.scope.cancellation.is_cancelled());
        assert!(replacement.continuation);
        assert_eq!(
            replacement.previous_combined_text.as_deref(),
            Some("¿Crees que es mejor vivir en un pueblo o en una ciudad?")
        );
        assert_eq!(
            replacement.source,
            "¿Crees que es mejor vivir en un pueblo o en una ciudad? ¿Por qué?"
        );
        assert!(replacement.scope.revision > first.scope.revision);

        let mut remote_context = Vec::new();
        add_logical_parent_context(&mut remote_context, &replacement);
        assert_eq!(
            remote_context.len(),
            1,
            "replacement must include its parent context"
        );
        assert_eq!(
            remote_context[0].spanish,
            "¿Crees que es mejor vivir en un pueblo o en una ciudad?"
        );
    }

    #[tokio::test]
    async fn corrected_cual_es_replaces_the_active_request_with_a_semantic_question() {
        let state = AppState::new();
        let first =
            begin_remote_request(&state, "¿Qué problemas ves en tu ciudad?".into(), 1_000, 0)
                .await
                .expect("plural parent should start");
        let replacement = begin_remote_request(&state, "¿Cuál es?".into(), 2_000, 0)
            .await
            .expect("ambiguous short follow-up should replace the request");

        assert!(first.scope.cancellation.is_cancelled());
        assert!(replacement.continuation);
        assert_eq!(
            replacement.source,
            "¿Qué problemas ves en tu ciudad? ¿Cuáles?"
        );
        let requests = state.remote_requests.lock().await;
        let logical = requests.active_logical_question.as_ref().unwrap();
        assert_eq!(
            logical.raw_segments,
            vec![
                String::from("¿Qué problemas ves en tu ciudad?"),
                String::from("¿Cuál es?")
            ]
        );
        assert_eq!(
            logical.segments,
            vec![
                String::from("¿Qué problemas ves en tu ciudad?"),
                String::from("¿Cuáles?")
            ]
        );
    }

    #[tokio::test]
    async fn longer_cual_es_question_remains_independent() {
        let state = AppState::new();
        begin_remote_request(&state, "¿Dónde vives?".into(), 1_000, 0)
            .await
            .expect("parent question should start");
        let next = begin_remote_request(&state, "¿Cuál es tu dirección?".into(), 2_000, 0)
            .await
            .expect("independent question should start");

        assert!(!next.continuation);
        assert_eq!(next.source, "¿Cuál es tu dirección?");
    }

    #[tokio::test]
    async fn exact_split_question_log_reproduces_comparison_continuation() {
        let state = AppState::new();
        let previous = "¿Crees que es mejor vivir en un pueblo o en una ciudad?";
        let first = begin_remote_request(&state, previous.into(), 1_724_778_064_477, 0)
            .await
            .expect("first segment should start immediately after debounce");
        let replacement = begin_remote_request(&state, "¿Por qué?".into(), 1_724_778_065_935, 0)
            .await
            .expect("follow-up should replace the first request");

        assert!(replacement.continuation);
        assert_eq!(replacement.scope.revision, first.scope.revision + 1);
        assert_eq!(
            replacement.source,
            "¿Crees que es mejor vivir en un pueblo o en una ciudad? ¿Por qué?"
        );
        assert_eq!(
            crate::openai::prompt::classify_question(&replacement.source),
            crate::openai::prompt::QuestionType::Comparison
        );
        assert_eq!(
            crate::openai::prompt::sentence_range(
                crate::openai::prompt::classify_question(&replacement.source),
                &crate::openai::models::AssistantMode::Interview,
                &crate::openai::models::ReplyLength::Balanced,
            ),
            (4, 6)
        );
    }

    #[tokio::test]
    async fn cancelled_revision_cannot_update_the_frontend_scope() {
        let state = AppState::new();
        let first = begin_remote_request(&state, "¿Qué opinas?".into(), 1_000, 0)
            .await
            .expect("first request");
        let replacement = begin_remote_request(&state, "¿Y por qué?".into(), 2_000, 0)
            .await
            .expect("replacement request");
        let requests = state.remote_requests.lock().await;
        assert!(!scope_is_current(&requests, &first.scope));
        assert!(scope_is_current(&requests, &replacement.scope));
    }

    #[test]
    fn clear_invalidates_inflight_work_and_new_speech_can_use_new_generation() {
        let cancelled = CancellationToken::new();
        let stale_scope = RequestScope {
            revision: 3,
            display_generation: 4,
            cancellation: cancelled.clone(),
        };
        let mut state = crate::app_state::RemoteRequestState {
            next_revision: 3,
            display_generation: 4,
            active: Some(ActiveRemoteRequest {
                revision: 3,
                display_generation: 4,
                cancellation: cancelled,
            }),
            active_logical_question: None,
        };
        assert_eq!(invalidate_display(&mut state), 5);
        assert!(stale_scope.cancellation.is_cancelled());
        assert!(!scope_is_current(&state, &stale_scope));
        let fresh_cancel = CancellationToken::new();
        state.active = Some(ActiveRemoteRequest {
            revision: 5,
            display_generation: 5,
            cancellation: fresh_cancel.clone(),
        });
        assert!(scope_is_current(
            &state,
            &RequestScope {
                revision: 5,
                display_generation: 5,
                cancellation: fresh_cancel
            }
        ));
    }

    #[test]
    fn clear_with_a_debounce_pending_discards_old_text_and_accepts_new_speech() {
        let mut pending = PendingRemoteTurn::default();
        let stale_timer =
            pending.append_at("texto anterior".into(), std::time::Instant::now(), 1, 7);
        assert!(pending.discard());
        assert_eq!(pending.take_if_current(stale_timer), None);

        let fresh_timer = pending.append_at("texto nuevo".into(), std::time::Instant::now(), 2, 8);
        assert_eq!(pending.display_generation(), Some(8));
        assert_eq!(
            pending.take_if_current(fresh_timer),
            Some("texto nuevo".into())
        );
    }

    #[test]
    fn clear_twice_advances_the_authoritative_generation_once_per_clear() {
        let mut requests = crate::app_state::RemoteRequestState {
            next_revision: 0,
            display_generation: 11,
            active: None,
            active_logical_question: None,
        };
        assert_eq!(invalidate_display(&mut requests), 12);
        assert_eq!(invalidate_display(&mut requests), 13);
        assert_eq!(requests.display_generation, 13);
        assert_eq!(requests.next_revision, 2);
    }

    #[tokio::test]
    async fn clear_does_not_merge_post_clear_speech_with_an_old_successful_turn() {
        let state = AppState::new();
        let old_cancellation = CancellationToken::new();
        {
            let mut requests = state.remote_requests.lock().await;
            requests.display_generation = 4;
            requests.active = Some(ActiveRemoteRequest {
                revision: 9,
                display_generation: 4,
                cancellation: old_cancellation.clone(),
            });
        }
        assert_eq!(advance_display_generation(&state, "test clear").await, 5);
        assert!(old_cancellation.is_cancelled());
        let launch = begin_remote_request(&state, "¿Cómo te llamas?".into(), now() as u128, 5)
            .await
            .expect("post-Clear utterance must use the current generation");
        assert_eq!(launch.scope.display_generation, 5);
        assert!(!launch.continuation);
        assert_eq!(launch.source, "¿Cómo te llamas?");
    }

    #[test]
    fn clear_while_streaming_cancels_the_old_stream_scope() {
        let cancellation = CancellationToken::new();
        let mut requests = crate::app_state::RemoteRequestState {
            next_revision: 2,
            display_generation: 3,
            active: Some(ActiveRemoteRequest {
                revision: 2,
                display_generation: 3,
                cancellation: cancellation.clone(),
            }),
            active_logical_question: None,
        };
        let new_generation = invalidate_display(&mut requests);
        assert_eq!(new_generation, 4);
        assert!(cancellation.is_cancelled());
        assert!(requests.active.is_none());
    }
}

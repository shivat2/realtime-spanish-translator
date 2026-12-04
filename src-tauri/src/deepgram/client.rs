use super::messages::{Alternative, DeepgramMessage};
use crate::{
    audio::{
        session::{AudioFrame, AudioStream},
        AudioSource, ListeningMode,
    },
    commands::ListeningStatus,
};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const TECHNICAL_TERMS: &[&str] = &[
    "API",
    "SQL",
    "Kubernetes",
    "WebSocket",
    "TypeScript",
    "WASAPI",
    "OAuth",
    "idempotency",
    "backpressure",
    "cache invalidation",
    "distributed consensus",
    "eventual consistency",
    "binary search",
    "dynamic programming",
];

#[derive(Clone)]
pub struct StreamConfig {
    pub key: Arc<str>,
    pub endpointing_ms: u32,
    pub utterance_end_ms: u32,
    pub fallback_ms: u32,
    pub requested_endpointing_ms: u32,
    pub requested_utterance_end_ms: u32,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionEvent<'a> {
    capture_id: Uuid,
    source: AudioSource,
    status: ListeningStatus,
    message: Option<&'a str>,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptEvent {
    capture_id: Uuid,
    source: AudioSource,
    display_generation: u64,
    text: String,
    start: f64,
    duration: f64,
    segment_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct CompletedUtterance {
    pub id: String,
    pub text: String,
    pub source: AudioSource,
    pub capture_id: Uuid,
    pub connection_id: Uuid,
    pub segment_ids: Vec<Uuid>,
    pub boundary_reason: BoundaryReason,
    pub audio_timing: Option<AudioTiming>,
    pub final_received_at: Instant,
    pub speech_end_estimate: Option<Instant>,
    /// Monotonic timestamp used to measure this completed transcript through UI result.
    pub completed_at: Instant,
    /// Wall-clock timestamp retained in logs so it can be correlated with Deepgram events.
    pub completed_at_unix_ms: u128,
    /// The listening/display generation in which Deepgram assembled this text.
    pub display_generation: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryReason {
    SpeechFinal,
    UtteranceEnd,
    LocalSilenceTimeout,
    AdaptiveCompleteness,
    SegmentLimit,
    ConnectionClosed,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTiming {
    pub frame_age_ms: f64,
    pub queue_residence_ms: f64,
    pub resampling_ms: f64,
    pub websocket_send_ms: f64,
    pub last_word_send_to_final_ms: Option<f64>,
    pub device_clock: bool,
}

struct FinalSegment {
    id: Uuid,
    start: f64,
    text: String,
}

#[derive(Default)]
struct UtteranceAssembler {
    segments: Vec<FinalSegment>,
    recent: VecDeque<(f64, f64)>,
    covered_words: VecDeque<(f64, f64)>,
    final_received_at: Option<Instant>,
    speech_end_estimate: Option<Instant>,
    latest_activity: Option<Instant>,
    last_word_end: Option<f64>,
    audio_timing: Option<AudioTiming>,
    interim_pending: bool,
    interim_end: Option<f64>,
    adaptive_ready: bool,
}

const ADAPTIVE_GRACE_MS: u64 = 120;

impl UtteranceAssembler {
    fn new() -> Self {
        Self::default()
    }

    fn add(&mut self, text: &str, start: f64, duration: f64) -> bool {
        if self.recent.contains(&(start, duration)) || text.trim().is_empty() {
            return false;
        }
        let index = self
            .segments
            .partition_point(|segment| segment.start <= start);
        self.segments.insert(
            index,
            FinalSegment {
                id: Uuid::new_v4(),
                start,
                text: text.into(),
            },
        );
        self.recent.push_back((start, duration));
        if self.recent.len() > 128 {
            self.recent.pop_front();
        }
        true
    }

    fn add_final(
        &mut self,
        alternative: &Alternative,
        start: f64,
        duration: f64,
        technical: bool,
    ) -> Option<(Uuid, String)> {
        if self.recent.contains(&(start, duration)) {
            return None;
        }
        let is_covered = |word: &super::messages::Word| {
            word.start.is_some_and(|start| {
                let midpoint = (start + word.end) / 2.0;
                self.covered_words
                    .iter()
                    .any(|(lo, hi)| *lo <= midpoint && midpoint < *hi)
            })
        };
        let has_words = technical
            && !alternative.words.is_empty()
            && alternative
                .words
                .iter()
                .all(|word| word.start.is_some() && !word.word.is_empty());
        let text = if has_words && alternative.words.iter().any(is_covered) {
            alternative
                .words
                .iter()
                .filter(|word| !is_covered(word))
                .map(|word| word.punctuated_word.as_deref().unwrap_or(&word.word))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            alternative.transcript.trim().to_owned()
        };
        if !self.add(&text, start, duration) {
            return None;
        }
        if has_words {
            self.covered_words.extend(
                alternative
                    .words
                    .iter()
                    .filter_map(|word| word.start.map(|start| (start, word.end))),
            );
            while self.covered_words.len() > 512 {
                self.covered_words.pop_front();
            }
        }
        let id = self
            .segments
            .iter()
            .rfind(|segment| segment.start == start)
            .expect("just inserted")
            .id;
        Some((id, text))
    }

    fn text(&self) -> String {
        self.segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn complete(&mut self) -> Option<String> {
        let text = self.text();
        self.segments.clear();
        (!text.trim().is_empty()).then_some(text)
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn boundary_deadline(
        &self,
        delay_ms: u32,
        quiet: bool,
    ) -> Option<(tokio::time::Instant, BoundaryReason)> {
        let at = tokio::time::Instant::from_std(
            self.latest_activity
                .filter(|_| self.final_received_at.is_some())?,
        );
        if self.adaptive_ready && !self.interim_pending && quiet {
            return Some((
                at + Duration::from_millis(ADAPTIVE_GRACE_MS.min(delay_ms.into())),
                BoundaryReason::AdaptiveCompleteness,
            ));
        }
        Some((
            at + Duration::from_millis(delay_ms.into()),
            BoundaryReason::LocalSilenceTimeout,
        ))
    }

    fn utterance_end_applies(&self, last_word_end: Option<f64>) -> bool {
        !self.interim_pending
            && last_word_end.is_none_or(|end| {
                end >= 0.0
                    && self
                        .last_word_end
                        .is_none_or(|current| end + 0.03 >= current)
            })
    }

    fn result_boundary(
        &self,
        speech_final: bool,
        result_end: f64,
        technical: bool,
    ) -> Option<BoundaryReason> {
        if speech_final
            && (!technical
                || self
                    .last_word_end
                    .is_none_or(|current| result_end + 0.03 >= current))
        {
            Some(BoundaryReason::SpeechFinal)
        } else if self.segments.len() >= 32 {
            Some(BoundaryReason::SegmentLimit)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
struct FrameStamp {
    captured_at: Instant,
    sent_at: Instant,
    timing: AudioTiming,
}

#[derive(Default)]
struct AudioClock {
    samples_sent: u64,
    frames: VecDeque<(u64, u64, FrameStamp)>,
}
impl AudioClock {
    fn record(&mut self, samples: u64, stamp: FrameStamp) {
        let start = self.samples_sent;
        self.samples_sent += samples;
        self.frames.push_back((start, self.samples_sent, stamp));
        if self.frames.len() > 4096 {
            self.frames.pop_front();
        }
    }

    fn word_end(&self, word_end: f64, received_at: Instant) -> Option<(Instant, AudioTiming)> {
        if !word_end.is_finite() || word_end <= 0.0 {
            return None;
        }
        let sample = (word_end * 16_000.0).round() as u64;
        let (_, end, stamp) = self
            .frames
            .iter()
            .rev()
            .find(|(start, end, _)| *start < sample && sample <= *end)?;
        let captured_at = stamp
            .captured_at
            .checked_sub(Duration::from_secs_f64((end - sample) as f64 / 16_000.0))?;
        let timing = AudioTiming {
            last_word_send_to_final_ms: Some(ms(
                received_at.saturating_duration_since(stamp.sent_at)
            )),
            ..stamp.timing
        };
        Some((captured_at, timing))
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

pub async fn stream(
    app: AppHandle,
    stream: AudioStream,
    mut frames: mpsc::Receiver<AudioFrame>,
    utterances: Option<mpsc::Sender<CompletedUtterance>>,
    config: StreamConfig,
    cancel: CancellationToken,
    mut generation_updates: tokio::sync::watch::Receiver<u64>,
) {
    let mut display_generation = *generation_updates.borrow();
    let model = std::env::var("DEEPGRAM_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "nova-3".into());
    let mut delay = Duration::from_millis(500);
    let mut assembler = UtteranceAssembler::new();
    while !cancel.is_cancelled() {
        if frames.is_closed() {
            return;
        }
        assembler.clear();
        if generation_updates.has_changed().unwrap_or(false) {
            let old_generation = display_generation;
            display_generation = *generation_updates.borrow_and_update();
            assembler.clear();
            tracing::info!(
                old_generation,
                new_generation = display_generation,
                pending_buffer_discarded = true,
                deduplication_ids_cleared = true,
                "Clear/new listening session reset Deepgram utterance state"
            );
        }
        let request = match request(&model, stream.mode, &config) {
            Ok(value) => value,
            Err(error) => {
                emit_connection(
                    &app,
                    &stream,
                    ListeningStatus::Error,
                    Some(&error.to_string()),
                );
                cancel.cancel();
                return;
            }
        };
        let connection = tokio::select! {
            _ = cancel.cancelled() => return,
            result = tokio::time::timeout(Duration::from_secs(10), connect_async(request)) => result,
        };
        let (socket, _) = match connection {
            Ok(Ok(value)) => {
                delay = Duration::from_millis(500);
                emit_connection(&app, &stream, ListeningStatus::Listening, None);
                value
            }
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response)))
                if matches!(response.status().as_u16(), 400 | 401 | 403 | 404 | 422) =>
            {
                let message = format!(
                    "Deepgram rejected the connection (HTTP {}). Check the API key and model.",
                    response.status()
                );
                emit_connection(&app, &stream, ListeningStatus::Error, Some(&message));
                cancel.cancel();
                return;
            }
            _ => {
                emit_connection(
                    &app,
                    &stream,
                    ListeningStatus::Reconnecting,
                    Some("Deepgram connection unavailable. Retrying."),
                );
                if !wait_to_reconnect(&mut frames, &cancel, delay).await {
                    return;
                }
                delay = (delay * 2).min(Duration::from_secs(8));
                continue;
            }
        };
        let connection_id = Uuid::new_v4();
        tracing::info!(session_id = %stream.capture_id, ?stream.source, %connection_id, %model,
            requested_endpointing_ms = config.requested_endpointing_ms, sent_endpointing_ms = config.endpointing_ms,
            requested_utterance_end_ms = config.requested_utterance_end_ms, sent_utterance_end_ms = config.utterance_end_ms,
            local_fallback_ms = config.fallback_ms, encoding = "linear16", sample_rate = 16_000, channels = 1,
            samples_per_frame = stream.frame_samples(), bytes_per_frame = stream.frame_samples() * 2,
            nominal_frames_per_sec = 16_000 / stream.frame_samples(), "Deepgram connected with audio configuration");
        let (mut writer, mut reader) = socket.split();
        let mut keep_alive = tokio::time::interval(Duration::from_secs(5));
        let mut audio_clock = AudioClock::default();
        let mut quiet_samples = 0_u64;
        let mut cadence_started = Instant::now();
        let mut frames_in_window = 0_u32;
        let mut disconnected = false;
        while !cancel.is_cancelled() && !disconnected {
            let deadline = assembler.boundary_deadline(config.fallback_ms, quiet_samples >= 1_920);
            let scope = StreamScope {
                stream: &stream,
                connection_id,
                display_generation,
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {},
                changed = generation_updates.changed() => {
                    if changed.is_err() { return; }
                    let old_generation = display_generation;
                    display_generation = *generation_updates.borrow_and_update();
                    assembler.clear();
                    tracing::info!(old_generation, new_generation = display_generation, pending_buffer_discarded = true, deduplication_ids_cleared = true, "Clear/new listening session reset Deepgram utterance state");
                },
                message = reader.next() => match message {
                    Some(Ok(Message::Text(raw))) => handle_message(&app, &scope, &mut assembler, utterances.as_ref(), &audio_clock, raw.as_str()),
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => disconnected = true,
                    _ => {}
                },
                _ = keep_alive.tick() => { disconnected = !send_message(&mut writer, &cancel, Message::Text("{\"type\":\"KeepAlive\"}".into())).await; },
                boundary = async {
                    match deadline {
                        Some((at, reason)) => { tokio::time::sleep_until(at).await; reason }
                        None => std::future::pending().await,
                    }
                } => {
                    complete(&mut assembler, utterances.as_ref(), &scope, boundary);

                    emit_connection(&app, &stream, ListeningStatus::Listening, None);
                },
                frame = frames.recv() => match frame {
                    Some(frame) => {
                        let samples = (frame.bytes.len() / 2) as u64;
                        quiet_samples = if frame.level <= 0.003 { quiet_samples.saturating_add(samples) } else { 0 };
                        let send_started = Instant::now();
                        disconnected = !send_message(&mut writer, &cancel, Message::Binary(frame.bytes.into())).await;
                        let sent_at = Instant::now();
                        if !disconnected {
                            let timing = AudioTiming {
                                frame_age_ms: ms(send_started.saturating_duration_since(frame.captured_at)),
                                queue_residence_ms: ms(send_started.saturating_duration_since(frame.queued_at)),
                                resampling_ms: ms(frame.resampling), websocket_send_ms: ms(sent_at.duration_since(send_started)),
                                last_word_send_to_final_ms: None, device_clock: frame.device_clock,
                            };
                            audio_clock.record(samples, FrameStamp { captured_at: frame.captured_at, sent_at, timing });
                            frames_in_window += 1;
                            let window = sent_at.duration_since(cadence_started);
                            if window >= Duration::from_secs(5) {
                                tracing::debug!(session_id = %stream.capture_id, ?stream.source, %connection_id,
                                    observed_frames_per_sec = f64::from(frames_in_window) / window.as_secs_f64(),
                                    queued_frames = frames.len(), ?timing, "Sent PCM frame timing sample");
                                cadence_started = sent_at;
                                frames_in_window = 0;
                            }
                        }
                    }
                    None => break,
                },
            }
        }
        complete(
            &mut assembler,
            utterances.as_ref(),
            &StreamScope {
                stream: &stream,
                connection_id,
                display_generation,
            },
            BoundaryReason::ConnectionClosed,
        );
        if !disconnected || cancel.is_cancelled() {
            let _ = tokio::time::timeout(
                Duration::from_millis(250),
                writer.send(Message::Close(None)),
            )
            .await;
            return;
        }
        emit_connection(
            &app,
            &stream,
            ListeningStatus::Reconnecting,
            Some("Deepgram disconnected. Retrying."),
        );
        if !wait_to_reconnect(&mut frames, &cancel, delay).await {
            return;
        }
    }
}

async fn send_message(
    writer: &mut (impl futures_util::Sink<Message> + Unpin),
    cancel: &CancellationToken,
    message: Message,
) -> bool {
    tokio::select! {
        _ = cancel.cancelled() => false,
        result = tokio::time::timeout(Duration::from_secs(3), writer.send(message)) => matches!(result, Ok(Ok(()))),
    }
}

async fn wait_to_reconnect(
    frames: &mut mpsc::Receiver<AudioFrame>,
    cancel: &CancellationToken,
    delay: Duration,
) -> bool {
    let timer = tokio::time::sleep(delay);
    tokio::pin!(timer);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return false,
            _ = &mut timer => return !frames.is_closed(),
            // Discard audio while the connection is down. Sending it after a
            // reconnect would delay live transcription and blur turn boundaries.
            frame = frames.recv() => if frame.is_none() { return false; },
        }
    }
}

fn request(
    model: &str,
    mode: ListeningMode,
    config: &StreamConfig,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
    let mut url = url::Url::parse("wss://api.deepgram.com/v1/listen?encoding=linear16&sample_rate=16000&channels=1&interim_results=true&punctuate=true&smart_format=true&vad_events=true")?;
    let language = match mode {
        ListeningMode::Spanish => "es",
        ListeningMode::Technical => "en",
    };
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("model", model)
            .append_pair("language", language)
            .append_pair("endpointing", &config.endpointing_ms.to_string())
            .append_pair("utterance_end_ms", &config.utterance_end_ms.to_string());
        if mode == ListeningMode::Technical && model.starts_with("nova-3") {
            for term in TECHNICAL_TERMS {
                params.append_pair("keyterm", term);
            }
        }
    }
    let mut request = url
        .as_str()
        .into_client_request()
        .context("Could not prepare Deepgram WebSocket request")?;
    let mut authorization = HeaderValue::from_str(&format!("Token {}", config.key))
        .context("Deepgram API key is invalid")?;
    authorization.set_sensitive(true);
    request.headers_mut().insert("Authorization", authorization);
    Ok(request)
}
struct StreamScope<'a> {
    stream: &'a AudioStream,
    connection_id: Uuid,
    display_generation: u64,
}

fn handle_message(
    app: &AppHandle,
    scope: &StreamScope<'_>,
    assembler: &mut UtteranceAssembler,
    utterances: Option<&mpsc::Sender<CompletedUtterance>>,
    audio_clock: &AudioClock,
    raw: &str,
) {
    let stream = scope.stream;
    let technical = stream.mode == ListeningMode::Technical;
    let received_at = Instant::now();
    let parsed = match serde_json::from_str::<DeepgramMessage>(raw) {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(category = ?error.classify(), "Ignoring non-transcript Deepgram message");
            return;
        }
    };
    let boundary = match parsed {
        DeepgramMessage::Results {
            channel,
            is_final,
            speech_final,
            start,
            duration,
        } => {
            let mut result_end = start + duration;
            if let Some(alternative) = channel.alternatives.into_iter().next() {
                let word_end = alternative.words.last().map(|word| word.end);
                result_end = word_end.unwrap_or(result_end);
                let event = if is_final {
                    assembler
                        .add_final(&alternative, start, duration, technical)
                        .map(|(id, text)| {
                            assembler.final_received_at = Some(received_at);
                            assembler.latest_activity = Some(received_at);
                            if assembler
                                .interim_end
                                .is_none_or(|end| result_end + 0.03 >= end)
                            {
                                assembler.interim_pending = false;
                                assembler.interim_end = None;
                            }
                            if assembler
                                .last_word_end
                                .is_none_or(|last| word_end.is_some_and(|end| end >= last))
                            {
                                assembler.last_word_end = word_end;
                                let estimate =
                                    word_end.and_then(|end| audio_clock.word_end(end, received_at));
                                assembler.speech_end_estimate = estimate.map(|(end, _)| end);
                                assembler.audio_timing = estimate.map(|(_, timing)| timing);
                            }
                            assembler.adaptive_ready = technical
                                && crate::technical::question::safe_early_boundary(
                                    &assembler.text(),
                                );
                            (Some(id), text)
                        })
                } else if !alternative.transcript.trim().is_empty() {
                    if technical
                        && assembler
                            .last_word_end
                            .is_none_or(|last| result_end > last + 0.02)
                        && assembler
                            .interim_end
                            .is_none_or(|end| result_end > end + 0.005)
                    {
                        assembler.interim_pending = true;
                        assembler.interim_end = Some(result_end);
                        assembler.latest_activity = Some(received_at);
                    }
                    Some((None, alternative.transcript.trim().to_owned()))
                } else {
                    None
                };
                if let Some((segment_id, text)) = event {
                    let _ = app.emit(
                        if is_final {
                            "transcript-final"
                        } else {
                            "transcript-interim"
                        },
                        TranscriptEvent {
                            capture_id: stream.capture_id,
                            source: stream.source,
                            display_generation: scope.display_generation,
                            text,
                            start,
                            duration,
                            segment_id,
                        },
                    );
                }
            }
            assembler.result_boundary(speech_final, result_end, technical)
        }
        DeepgramMessage::UtteranceEnd { last_word_end }
            if !technical || assembler.utterance_end_applies(last_word_end) =>
        {
            Some(BoundaryReason::UtteranceEnd)
        }
        DeepgramMessage::SpeechStarted {} => {
            if technical && assembler.final_received_at.is_some() {
                assembler.interim_pending = true;
                assembler.latest_activity = Some(received_at);
            }
            emit_connection(app, stream, ListeningStatus::SpeechDetected, None);
            None
        }
        DeepgramMessage::Error {} => {
            emit_connection(
                app,
                stream,
                ListeningStatus::Error,
                Some("Deepgram reported a transcription error."),
            );
            None
        }
        _ => None,
    };
    if let Some(reason) = boundary {
        complete(assembler, utterances, scope, reason);
        emit_connection(app, stream, ListeningStatus::Listening, None);
    }
}

fn complete(
    assembler: &mut UtteranceAssembler,
    sender: Option<&mpsc::Sender<CompletedUtterance>>,
    scope: &StreamScope<'_>,
    boundary_reason: BoundaryReason,
) {
    let final_received_at = assembler.final_received_at.take();
    let speech_end_estimate = assembler.speech_end_estimate.take();
    let audio_timing = assembler.audio_timing.take();
    assembler.latest_activity = None;
    assembler.last_word_end = None;
    assembler.interim_pending = false;
    assembler.interim_end = None;
    assembler.adaptive_ready = false;
    let segment_ids = assembler
        .segments
        .iter()
        .map(|segment| segment.id)
        .collect::<Vec<_>>();
    let text = assembler.complete();
    let (Some(text), Some(sender)) = (text, sender) else {
        return;
    };
    let id = Uuid::new_v4().to_string();
    let completed_at = Instant::now();
    let final_received_at = final_received_at.unwrap_or(completed_at);
    let completed_at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    tracing::info!(utterance_id = %id, session_id = %scope.stream.capture_id, source = ?scope.stream.source,
        connection_id = %scope.connection_id, ?boundary_reason, ?segment_ids, ?audio_timing,
        final_to_boundary_ms = ms(completed_at.saturating_duration_since(final_received_at)),
        completed_at_unix_ms, display_generation = scope.display_generation, "Deepgram utterance boundary");
    match sender.try_send(CompletedUtterance {
        id,
        text,
        source: scope.stream.source,
        capture_id: scope.stream.capture_id,
        connection_id: scope.connection_id,
        boundary_reason,
        segment_ids,
        audio_timing,
        final_received_at,
        speech_end_estimate,
        completed_at,
        completed_at_unix_ms,
        display_generation: scope.display_generation,
    }) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => {
            tracing::warn!("utterance queue full; dropping newest completed utterance")
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {}
    }
}
fn emit_connection(
    app: &AppHandle,
    stream: &AudioStream,
    status: ListeningStatus,
    message: Option<&str>,
) {
    let _ = app.emit(
        "audio-connection",
        ConnectionEvent {
            capture_id: stream.capture_id,
            source: stream.source,
            status,
            message,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_final_segment_is_ignored() {
        let mut value = UtteranceAssembler::new();
        assert!(value.add("hola", 0.0, 0.5));
        assert!(!value.add("hola", 0.0, 0.5));
        assert_eq!(value.complete(), Some("hola".into()));
    }
    #[test]
    fn assembly_clears_after_completion() {
        let mut value = UtteranceAssembler::new();
        value.add("buenos", 0.0, 0.5);
        value.add("días", 0.5, 0.5);
        assert_eq!(value.complete(), Some("buenos días".into()));
        assert_eq!(value.complete(), None);
    }

    #[test]
    fn repeated_words_at_different_times_are_kept() {
        let mut value = UtteranceAssembler::new();
        assert!(value.add("yes", 0.0, 0.5));
        assert_eq!(value.complete().as_deref(), Some("yes"));
        assert!(value.add("yes", 1.0, 0.5));
        assert_eq!(value.complete().as_deref(), Some("yes"));
    }

    #[test]
    fn fallback_deadline_is_exact_and_moves_when_speech_resumes() {
        let mut assembler = UtteranceAssembler::new();
        let now = Instant::now();
        assembler.latest_activity = Some(now);
        assert!(assembler.boundary_deadline(650, false).is_none());
        assembler.final_received_at = Some(now);
        let expected = tokio::time::Instant::from_std(now);
        assert_eq!(
            assembler.boundary_deadline(650, false),
            Some((
                expected + Duration::from_millis(650),
                BoundaryReason::LocalSilenceTimeout
            ))
        );
        assembler.latest_activity = Some(now + Duration::from_millis(300));
        assert_eq!(
            assembler.boundary_deadline(650, false),
            Some((
                expected + Duration::from_millis(950),
                BoundaryReason::LocalSilenceTimeout
            ))
        );
        assembler.clear();
        assert!(assembler.boundary_deadline(650, false).is_none());
    }

    #[test]
    fn provider_boundaries_commit_immediately_and_complete_quiet_finals_use_short_grace() {
        let now = Instant::now();
        let mut assembler = UtteranceAssembler {
            latest_activity: Some(now),
            final_received_at: Some(now),
            last_word_end: Some(1.8),
            adaptive_ready: true,
            ..UtteranceAssembler::default()
        };
        assert_eq!(
            assembler.result_boundary(true, 1.9, true),
            Some(BoundaryReason::SpeechFinal)
        );
        assert_eq!(assembler.result_boundary(true, 1.0, true), None);
        assert!(assembler.utterance_end_applies(Some(1.8)));
        assert!(!assembler.utterance_end_applies(Some(-1.0)));
        assert!(!assembler.utterance_end_applies(Some(1.2)));
        let deadline = tokio::time::Instant::from_std(now);
        assert_eq!(
            assembler.boundary_deadline(650, true),
            Some((
                deadline + Duration::from_millis(120),
                BoundaryReason::AdaptiveCompleteness
            ))
        );
        assert_eq!(
            assembler.boundary_deadline(650, false),
            Some((
                deadline + Duration::from_millis(650),
                BoundaryReason::LocalSilenceTimeout
            ))
        );
        assembler.interim_pending = true;
        assert!(!assembler.utterance_end_applies(Some(1.8)));
        assert_eq!(
            assembler.boundary_deadline(650, true).unwrap().1,
            BoundaryReason::LocalSilenceTimeout
        );
    }

    #[test]
    fn timestamped_overlaps_keep_only_new_words_and_late_segments_are_ordered() {
        let mut assembler = UtteranceAssembler::new();
        let head: Alternative = serde_json::from_str(
            r#"{
            "transcript":"Implement a cache", "words":[
                {"word":"implement","punctuated_word":"Implement","start":0,"end":0.5},
                {"word":"a","start":0.5,"end":0.6},
                {"word":"cache","start":0.6,"end":1}
            ]
        }"#,
        )
        .unwrap();
        let tail: Alternative = serde_json::from_str(
            r#"{
            "transcript":"a cache in Python?", "words":[
                {"word":"a","start":0.5,"end":0.6},
                {"word":"cache","start":0.6,"end":1},
                {"word":"in","start":1.05,"end":1.15},
                {"word":"python","punctuated_word":"Python?","start":1.15,"end":1.5}
            ]
        }"#,
        )
        .unwrap();
        let (_, first) = assembler.add_final(&head, 0.0, 1.0, true).unwrap();
        assert_eq!(first, "Implement a cache");
        assert!(assembler.add_final(&head, 0.0, 1.0, true).is_none());
        assert_eq!(
            assembler.add_final(&tail, 0.5, 1.0, true).unwrap().1,
            "in Python?"
        );
        assert_eq!(
            assembler.complete().unwrap(),
            "Implement a cache in Python?"
        );
        assert!(assembler.add("later", 4.0, 0.3));
        assert!(assembler.add("earlier", 3.0, 0.3));
        assert_eq!(assembler.complete().unwrap(), "earlier later");
    }

    #[test]
    fn audio_clock_estimates_word_end_only_for_samples_sent_to_the_provider() {
        let now = Instant::now();
        let mut clock = AudioClock::default();
        for at in [now, now + Duration::from_millis(100)] {
            clock.record(
                800,
                FrameStamp {
                    captured_at: at,
                    sent_at: at + Duration::from_millis(5),
                    timing: AudioTiming {
                        frame_age_ms: 2.0,
                        queue_residence_ms: 1.0,
                        resampling_ms: 0.1,
                        websocket_send_ms: 3.0,
                        last_word_send_to_final_ms: None,
                        device_clock: true,
                    },
                },
            );
        }
        let received = now + Duration::from_millis(150);
        assert_eq!(clock.word_end(0.05, received).unwrap().0, now);
        let (end, metrics) = clock.word_end(0.075, received).unwrap();
        assert_eq!(end, now + Duration::from_millis(75));
        assert_eq!(metrics.last_word_send_to_final_ms, Some(45.0));
        assert!(clock.word_end(0.12, received).is_none());
    }

    #[test]
    fn request_selects_language_and_encodes_technical_terms() {
        for (mode, language, endpointing) in [
            (ListeningMode::Spanish, "es", 500),
            (ListeningMode::Technical, "en", 300),
        ] {
            let config = StreamConfig {
                key: "test".into(),
                endpointing_ms: endpointing,
                utterance_end_ms: 1000,
                fallback_ms: 650,
                requested_endpointing_ms: endpointing,
                requested_utterance_end_ms: 1000,
            };
            let request = request("nova-3", mode, &config).unwrap();
            let uri = url::Url::parse(&request.uri().to_string()).unwrap();
            let options: Vec<_> = uri.query_pairs().collect();
            assert!(options
                .iter()
                .any(|(key, value)| key == "language" && value == language));
            assert!(options
                .iter()
                .any(|(key, value)| key == "endpointing" && *value == endpointing.to_string()));
            assert_eq!(
                options
                    .iter()
                    .any(|(key, value)| key == "keyterm" && value == "cache invalidation"),
                mode == ListeningMode::Technical
            );
        }
    }
}

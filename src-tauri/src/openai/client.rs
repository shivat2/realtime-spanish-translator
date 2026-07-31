use super::{
    models::{AssistantResult, UserSettings},
    prompt,
};
use crate::app_state::ConversationTurn;
use futures_util::StreamExt;
use serde_json::json;
use std::{fmt, time::Duration};
use tokio_util::sync::CancellationToken;

const RESPONSES_URL: &str = "https://api.openai.com/v1/responses";

#[derive(Debug)]
pub struct GenerateError {
    message: String,
    retryable: bool,
    cancelled: bool,
}
impl GenerateError {
    fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            cancelled: false,
        }
    }
    fn non_retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            cancelled: false,
        }
    }
    fn cancelled() -> Self {
        Self {
            message: "OpenAI request was superseded".into(),
            retryable: false,
            cancelled: true,
        }
    }
    pub fn is_retryable(&self) -> bool {
        self.retryable
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}
impl fmt::Display for GenerateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for GenerateError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamPhase {
    Translating,
    KeyIdeas,
    GeneratingReply,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamSections {
    pub translation: String,
    pub key_ideas: Vec<String>,
    pub spanish_reply: String,
    pub english_reply: String,
}
#[derive(Debug, Clone)]
pub struct StreamUpdate {
    pub phase: StreamPhase,
    pub sections: StreamSections,
}
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamMetrics {
    pub model: String,
    pub first_event_ms: Option<u128>,
    pub first_visible_translation_ms: Option<u128>,
    pub first_visible_key_ideas_ms: Option<u128>,
    pub first_visible_reply_ms: Option<u128>,
    pub completion_ms: u128,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}
pub struct StreamedResult {
    pub result: AssistantResult,
    pub metrics: StreamMetrics,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkSample {
    pub model: String,
    pub request_number: usize,
    pub first_event_ms: Option<u128>,
    pub first_visible_translation_ms: Option<u128>,
    pub completion_ms: Option<u128>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub estimated_credits: Option<f64>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkReport {
    pub samples: Vec<BenchmarkSample>,
}

/// Runs the same concise prompt ten times against each candidate model.  Pricing
/// is recorded as API credits because that is the current published rate card.
pub async fn benchmark_models(requests_per_model: usize) -> BenchmarkReport {
    let settings = UserSettings::default();
    let source = "¿Qué opinas del calendario del proyecto para la próxima semana?";
    let mut samples = Vec::with_capacity(requests_per_model * 2);
    for model in ["gpt-5.6-luna", "gpt-5.6-terra"] {
        for request_number in 1..=requests_per_model {
            let outcome = generate_streaming(
                source,
                &[],
                &[],
                &settings,
                "benchmark",
                Some(model),
                CancellationToken::new(),
                |_| {},
            )
            .await;
            let sample = match outcome {
                Ok(value) => BenchmarkSample {
                    model: model.into(),
                    request_number,
                    first_event_ms: value.metrics.first_event_ms,
                    first_visible_translation_ms: value.metrics.first_visible_translation_ms,
                    completion_ms: Some(value.metrics.completion_ms),
                    input_tokens: value.metrics.input_tokens,
                    output_tokens: value.metrics.output_tokens,
                    estimated_credits: estimated_credits(
                        model,
                        value.metrics.input_tokens,
                        value.metrics.output_tokens,
                    ),
                    failure: None,
                },
                Err(error) => BenchmarkSample {
                    model: model.into(),
                    request_number,
                    first_event_ms: None,
                    first_visible_translation_ms: None,
                    completion_ms: None,
                    input_tokens: None,
                    output_tokens: None,
                    estimated_credits: None,
                    failure: Some(error.to_string()),
                },
            };
            tracing::info!(model = %sample.model, request_number, first_event_ms = sample.first_event_ms, first_visible_translation_ms = sample.first_visible_translation_ms, completion_ms = sample.completion_ms, input_tokens = sample.input_tokens, output_tokens = sample.output_tokens, estimated_credits = sample.estimated_credits, failure = ?sample.failure, "OpenAI model benchmark sample");
            samples.push(sample);
        }
    }
    BenchmarkReport { samples }
}

fn estimated_credits(
    model: &str,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
) -> Option<f64> {
    let (input_rate, output_rate) = match model {
        "gpt-5.6-terra" => (50.0, 300.0),
        "gpt-5.6-luna" => (5.0, 30.0),
        _ => return None,
    };
    Some(
        input_tokens? as f64 / 1_000_000.0 * input_rate
            + output_tokens? as f64 / 1_000_000.0 * output_rate,
    )
}

/// A deliberately small parser for the fixed text protocol. It never exposes a
/// section label as user text and final validation requires all three sections.
#[derive(Debug, Default)]
pub struct SectionStreamParser {
    raw: String,
    last: StreamSections,
}
impl SectionStreamParser {
    pub fn push(&mut self, delta: &str) -> Option<StreamUpdate> {
        self.raw.push_str(delta);
        let next = parse_sections(&self.raw);
        if next == self.last {
            return None;
        }
        self.last = next.clone();
        let phase = if next.key_ideas.is_empty() {
            StreamPhase::Translating
        } else if next.spanish_reply.is_empty() && next.english_reply.is_empty() {
            StreamPhase::KeyIdeas
        } else {
            StreamPhase::GeneratingReply
        };
        Some(StreamUpdate {
            phase,
            sections: next,
        })
    }
    pub fn finish(self, source: &str) -> std::result::Result<AssistantResult, GenerateError> {
        let value = parse_sections(&self.raw);
        validate_sections(&value)?;
        Ok(AssistantResult {
            source_spanish: source.to_owned(),
            english_translation: value.translation,
            key_ideas: value.key_ideas,
            suggested_reply_spanish: value.spanish_reply,
            suggested_reply_english: value.english_reply,
            needs_user_information: false,
            question_for_user: None,
        })
    }
}

fn parse_sections(raw: &str) -> StreamSections {
    let mut result = StreamSections::default();
    let Some(translation_at) = raw.find("TRANSLATION") else {
        return result;
    };
    let translation_start = after_line(raw, translation_at + "TRANSLATION".len());
    let key_ideas_at = raw.find("KEY_IDEAS");
    let spanish_at = raw.find("SPANISH_REPLY");
    let english_at = raw.find("ENGLISH_REPLY");
    result.translation = clean_section(&raw[translation_start..key_ideas_at.unwrap_or(raw.len())]);
    if key_ideas_at.is_none() {
        result.translation = strip_trailing_marker_prefix(result.translation, "KEY_IDEAS");
    }
    if let Some(key_ideas_at) = key_ideas_at {
        let start = after_line(raw, key_ideas_at + "KEY_IDEAS".len());
        let ideas = clean_section(&raw[start..spanish_at.unwrap_or(raw.len())]);
        result.key_ideas = ideas
            .lines()
            .map(|line| line.trim().trim_start_matches(['-', '•', ' ']))
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if spanish_at.is_none() && !result.key_ideas.is_empty() {
            let last = result.key_ideas.len() - 1;
            result.key_ideas[last] = strip_trailing_marker_prefix(
                std::mem::take(&mut result.key_ideas[last]),
                "SPANISH_REPLY",
            );
        }
    }
    if let Some(spanish_at) = spanish_at {
        let start = after_line(raw, spanish_at + "SPANISH_REPLY".len());
        result.spanish_reply = clean_section(&raw[start..english_at.unwrap_or(raw.len())]);
        if english_at.is_none() {
            result.spanish_reply =
                strip_trailing_marker_prefix(result.spanish_reply, "ENGLISH_REPLY");
        }
    }
    if let Some(english_at) = english_at {
        let start = after_line(raw, english_at + "ENGLISH_REPLY".len());
        result.english_reply = clean_section(&raw[start..]);
    }
    result
}

fn after_line(raw: &str, marker_end: usize) -> usize {
    raw[marker_end..]
        .find('\n')
        .map(|offset| marker_end + offset + 1)
        .unwrap_or(raw.len())
}
fn clean_section(value: &str) -> String {
    value
        .trim_matches(|c: char| c == '\r' || c == '\n' || c.is_whitespace())
        .to_owned()
}
fn strip_trailing_marker_prefix(value: String, marker: &str) -> String {
    for length in (1..marker.len()).rev() {
        let prefix = &marker[..length];
        if value.ends_with(prefix)
            && (value.len() == prefix.len()
                || value.as_bytes()[value.len() - prefix.len() - 1] == b'\n')
        {
            return value[..value.len() - prefix.len()].trim_end().to_owned();
        }
    }
    value
}
fn validate_sections(value: &StreamSections) -> std::result::Result<(), GenerateError> {
    for (name, text) in [
        ("translation", &value.translation),
        ("Spanish reply", &value.spanish_reply),
        ("English reply", &value.english_reply),
    ] {
        if text.trim().is_empty()
            || text.contains("TRANSLATION")
            || text.contains("SPANISH_REPLY")
            || text.contains("ENGLISH_REPLY")
        {
            return Err(GenerateError::non_retryable(format!(
                "Streamed {name} section was malformed or incomplete"
            )));
        }
    }
    if value.key_ideas.len() < 2
        || value.key_ideas.len() > 5
        || value
            .key_ideas
            .iter()
            .any(|idea| idea.contains("KEY_IDEAS"))
    {
        return Err(GenerateError::non_retryable(
            "Streamed key ideas were malformed or incomplete",
        ));
    }
    Ok(())
}

pub async fn generate_streaming<F>(
    source: &str,
    remote_turns: &[ConversationTurn],
    user_turns: &[ConversationTurn],
    settings: &UserSettings,
    variation: &str,
    model_override: Option<&str>,
    cancellation: CancellationToken,
    mut on_update: F,
) -> std::result::Result<StreamedResult, GenerateError>
where
    F: FnMut(StreamUpdate),
{
    let key = std::env::var("OPENAI_API_KEY").map_err(|_| {
        GenerateError::non_retryable("OPENAI_API_KEY is missing. Add it to your local .env file.")
    })?;
    let model = model_override
        .map(str::to_owned)
        .or_else(|| std::env::var("OPENAI_MODEL").ok())
        .unwrap_or_else(|| "gpt-5.6-terra".into());
    let body = request_body(
        &model,
        source,
        remote_turns,
        user_turns,
        settings,
        variation,
    );
    let payload_bytes = serde_json::to_vec(&body)
        .map_err(|error| {
            GenerateError::non_retryable(format!("Could not serialize OpenAI request: {error}"))
        })?
        .len();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| {
            GenerateError::non_retryable(format!("Could not build OpenAI HTTP client: {error}"))
        })?;
    let started = std::time::Instant::now();
    let context = prompt::relevant_context(source, &settings.personal_context);
    tracing::info!(model = %model, request_payload_bytes = payload_bytes, remote_turns_sent = remote_turns.len(), confirmed_user_turns_sent = user_turns.len(), question_type = ?prompt::classify_question(source), response_sentence_range = ?prompt::sentence_range(prompt::classify_question(source), &settings.mode, &settings.reply_length), context_fields_used = ?context.fields_used, personal_context_used = !context.fields_used.is_empty(), request_started_unix_ms = crate::commands::now(), "OpenAI interview request started");
    let send = client
        .post(RESPONSES_URL)
        .bearer_auth(key)
        .json(&body)
        .send();
    let response = tokio::select! { _ = cancellation.cancelled() => return Err(GenerateError::cancelled()), response = send => response.map_err(|error| GenerateError::retryable(format!("OpenAI network request failed: {error}")))? };
    let status = response.status();
    if !status.is_success() {
        let raw = response.text().await.unwrap_or_default();
        let message = format!("OpenAI request failed ({status}): {}", safe_error(&raw));
        return Err(if retryable_status(status) {
            GenerateError::retryable(message)
        } else {
            GenerateError::non_retryable(message)
        });
    }
    let mut decoder = SseDecoder::default();
    let mut parser = SectionStreamParser::default();
    let mut metrics = StreamMetrics {
        model: model.clone(),
        ..Default::default()
    };
    let mut completed = false;
    let mut stream = response.bytes_stream();
    loop {
        let chunk = tokio::select! { _ = cancellation.cancelled() => return Err(GenerateError::cancelled()), value = stream.next() => value };
        let Some(chunk) = chunk else {
            break;
        };
        let chunk = chunk.map_err(|error| {
            GenerateError::retryable(format!("Could not read OpenAI stream: {error}"))
        })?;
        for event in decoder.push(&chunk) {
            if metrics.first_event_ms.is_none() {
                metrics.first_event_ms = Some(started.elapsed().as_millis());
                tracing::info!(model = %model, first_stream_event_latency_ms = metrics.first_event_ms, "OpenAI first stream event received");
            }
            if event.kind == "response.output_text.delta" {
                if let Some(delta) = event.delta {
                    if let Some(update) = parser.push(&delta) {
                        if metrics.first_visible_translation_ms.is_none()
                            && !update.sections.translation.is_empty()
                        {
                            metrics.first_visible_translation_ms =
                                Some(started.elapsed().as_millis());
                            tracing::info!(model = %model, first_visible_translation_latency_ms = metrics.first_visible_translation_ms, "OpenAI first visible translation text received");
                        }
                        if metrics.first_visible_reply_ms.is_none()
                            && (!update.sections.spanish_reply.is_empty()
                                || !update.sections.english_reply.is_empty())
                        {
                            metrics.first_visible_reply_ms = Some(started.elapsed().as_millis());
                            tracing::info!(model = %model, first_visible_reply_latency_ms = metrics.first_visible_reply_ms, "OpenAI first visible reply text received");
                        }
                        if metrics.first_visible_key_ideas_ms.is_none()
                            && !update.sections.key_ideas.is_empty()
                        {
                            metrics.first_visible_key_ideas_ms =
                                Some(started.elapsed().as_millis());
                            tracing::info!(model = %model, first_visible_key_idea_latency_ms = metrics.first_visible_key_ideas_ms, key_idea_count = update.sections.key_ideas.len(), "OpenAI first visible key idea received");
                        }
                        on_update(update);
                    }
                }
            } else if event.kind == "response.completed" {
                completed = true;
                metrics.input_tokens = event.input_tokens;
                metrics.output_tokens = event.output_tokens;
            } else if event.kind == "error" {
                return Err(GenerateError::non_retryable(
                    event
                        .message
                        .unwrap_or_else(|| "OpenAI streaming error".into()),
                ));
            }
        }
    }
    metrics.completion_ms = started.elapsed().as_millis();
    if !completed {
        return Err(GenerateError::retryable(
            "OpenAI stream ended before response.completed",
        ));
    }
    let result = parser.finish(source)?;
    tracing::info!(model = %model, full_completion_latency_ms = metrics.completion_ms, input_tokens = metrics.input_tokens, output_tokens = metrics.output_tokens, final_sentence_count = result.suggested_reply_spanish.matches(['.', '!', '?']).count(), key_idea_count = result.key_ideas.len(), "OpenAI streamed response completed");
    Ok(StreamedResult { result, metrics })
}

fn request_body(
    model: &str,
    source: &str,
    remote_turns: &[ConversationTurn],
    user_turns: &[ConversationTurn],
    settings: &UserSettings,
    variation: &str,
) -> serde_json::Value {
    let max_output_tokens = if matches!(settings.reply_length, super::models::ReplyLength::Detailed)
    {
        300
    } else {
        220
    };
    json!({ "model": model, "stream": true, "instructions": prompt::INSTRUCTIONS, "input": prompt::input(source, remote_turns, user_turns, settings, variation), "reasoning": { "effort": "none" }, "max_output_tokens": max_output_tokens, "text": { "verbosity": "low" } })
}

#[derive(Debug)]
struct SseEvent {
    kind: String,
    delta: Option<String>,
    message: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}
#[derive(Default)]
struct SseDecoder {
    buffer: Vec<u8>,
}
impl SseDecoder {
    fn push(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = event_end(&self.buffer) {
            let block: Vec<u8> = self.buffer.drain(..end).collect();
            while self
                .buffer
                .first()
                .is_some_and(|b| *b == b'\n' || *b == b'\r')
            {
                self.buffer.remove(0);
            }
            let text = String::from_utf8_lossy(&block);
            let mut kind = None;
            let mut data = String::new();
            for line in text.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    kind = Some(value.trim().to_owned());
                }
                if let Some(value) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(value.trim_start());
                }
            }
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) {
                let event_kind = kind
                    .or_else(|| {
                        value
                            .get("type")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                let usage = value
                    .pointer("/response/usage")
                    .or_else(|| value.get("usage"));
                events.push(SseEvent {
                    kind: event_kind,
                    delta: value
                        .get("delta")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    message: value
                        .pointer("/error/message")
                        .or_else(|| value.get("message"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    input_tokens: usage
                        .and_then(|u| u.get("input_tokens"))
                        .and_then(serde_json::Value::as_u64),
                    output_tokens: usage
                        .and_then(|u| u.get("output_tokens"))
                        .and_then(serde_json::Value::as_u64),
                });
            }
        }
        events
    }
}
fn event_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(2)
        .position(|w| w == b"\n\n")
        .or_else(|| bytes.windows(4).position(|w| w == b"\r\n\r\n"))
        .map(|p| if bytes[p] == b'\r' { p } else { p })
}
fn safe_error(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "Unexpected API error".into())
}
fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 409 | 429) || status.is_server_error()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_sections_incrementally_without_showing_labels() {
        let mut parser = SectionStreamParser::default();
        assert_eq!(
            parser
                .push("TRANSLATION\nHello\nKEY_")
                .unwrap()
                .sections
                .translation,
            "Hello"
        );
        let update = parser
            .push("IDEAS\nidea uno\nidea dos\nSPANISH_REPLY\nHola\nENGLISH_REPLY\nHello")
            .unwrap();
        assert_eq!(
            update.sections,
            StreamSections {
                translation: "Hello".into(),
                key_ideas: vec!["idea uno".into(), "idea dos".into()],
                spanish_reply: "Hola".into(),
                english_reply: "Hello".into()
            }
        );
        assert!(parser.finish("Hola").is_ok());
    }
    #[test]
    fn incomplete_stream_cannot_be_finalized() {
        assert!(SectionStreamParser::default().finish("hola").is_err());
    }
    #[test]
    fn decodes_sse_chunks_and_usage() {
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}").is_empty());
        let events = decoder.push(b"\n\n event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":3}}}\n\n");
        assert_eq!(events[0].delta.as_deref(), Some("x"));
        assert_eq!(events[1].input_tokens, Some(4));
    }
    #[test]
    fn request_caps_output_and_uses_streaming() {
        let body = request_body("model", "hola", &[], &[], &UserSettings::default(), "new");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_output_tokens"], 220);
    }
    #[test]
    fn key_ideas_and_multiline_reply_are_preserved() {
        let mut parser = SectionStreamParser::default();
        parser.push("TRANSLATION\nWhat problems do you see?\nKEY_IDEAS\nhigh housing cost\ntraffic\nSPANISH_REPLY\nVeo mucho tráfico.\n\nAdemás, la vivienda es cara.\nENGLISH_REPLY\nI see a lot of traffic.\n\nAlso, housing is expensive.");
        let result = parser.finish("¿Qué problemas ves?").unwrap();
        assert_eq!(result.key_ideas, vec!["high housing cost", "traffic"]);
        assert!(result.suggested_reply_spanish.contains("\n\n"));
    }
    #[test]
    fn benchmark_cost_instrumentation_uses_each_model_rate_card() {
        assert_eq!(
            estimated_credits("gpt-5.6-terra", Some(1_000_000), Some(1_000_000)),
            Some(350.0)
        );
        assert_eq!(
            estimated_credits("gpt-5.6-luna", Some(1_000_000), Some(1_000_000)),
            Some(35.0)
        );
    }
}

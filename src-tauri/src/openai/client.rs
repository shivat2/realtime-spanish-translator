use super::{
    models::{AssistantResult, UserSettings},
    prompt,
};
use crate::{app_state::ConversationTurn, credentials::Provider};
use futures_util::StreamExt;
use serde_json::json;
use std::{
    fmt,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const RESPONSES_URL: &str = "https://api.openai.com/v1/responses";

#[derive(Debug)]
pub struct GenerateError {
    message: String,
    retryable: bool,
    cancelled: bool,
    pub reason: TerminationReason,
    pub usage: TokenUsage,
    pub http_status: Option<u16>,
    pub incomplete_reason: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminationReason {
    Completed,
    Cancelled,
    RequestError,
    HttpError,
    Timeout,
    NetworkDisconnect,
    MissingTerminalEvent,
    SseDecode,
    ProviderIncomplete,
    MaxOutputTokens,
    ContentFilter,
    ProviderError,
    Refusal,
    EmptyOutput,
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

impl GenerateError {
    fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            cancelled: false,
            reason: TerminationReason::RequestError,
            usage: TokenUsage::default(),
            http_status: None,
            incomplete_reason: None,
        }
    }
    pub(crate) fn non_retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            cancelled: false,
            reason: TerminationReason::RequestError,
            usage: TokenUsage::default(),
            http_status: None,
            incomplete_reason: None,
        }
    }
    fn cancelled() -> Self {
        Self {
            message: "OpenAI request was superseded".into(),
            retryable: false,
            cancelled: true,
            reason: TerminationReason::Cancelled,
            usage: TokenUsage::default(),
            http_status: None,
            incomplete_reason: None,
        }
    }
    pub fn is_retryable(&self) -> bool {
        self.retryable
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    pub(crate) fn because(mut self, reason: TerminationReason) -> Self {
        self.reason = reason;
        self
    }

    pub fn can_retry_technical(&self) -> bool {
        self.retryable
            && matches!(
                self.reason,
                TerminationReason::HttpError
                    | TerminationReason::Timeout
                    | TerminationReason::NetworkDisconnect
                    | TerminationReason::MissingTerminalEvent
                    | TerminationReason::ProviderError
            )
    }

    pub fn can_continue_technical(&self) -> bool {
        self.can_retry_technical()
            || matches!(
                self.reason,
                TerminationReason::MaxOutputTokens
                    | TerminationReason::ProviderIncomplete
                    | TerminationReason::ProviderError
                    | TerminationReason::SseDecode
            )
    }
}

fn transport_error(error: reqwest::Error, operation: &'static str) -> GenerateError {
    if error.is_timeout() {
        GenerateError::retryable("OpenAI response timed out.").because(TerminationReason::Timeout)
    } else {
        GenerateError::retryable(operation).because(TerminationReason::NetworkDisconnect)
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
    pub reasoning_tokens: Option<u64>,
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
    let model = model_override
        .map(str::to_owned)
        .unwrap_or_else(configured_model);
    let body = request_body(
        &model,
        source,
        remote_turns,
        user_turns,
        settings,
        variation,
    );
    let context = prompt::relevant_context(source, &settings.personal_context);
    tracing::info!(%model, remote_turns_sent = remote_turns.len(), confirmed_user_turns_sent = user_turns.len(), question_type = ?prompt::classify_question(source), response_sentence_range = ?prompt::sentence_range(prompt::classify_question(source), &settings.mode, &settings.reply_length), context_fields_used = ?context.fields_used, request_started_unix_ms = crate::commands::now(), "OpenAI interview request started");

    let mut parser = SectionStreamParser::default();
    let mut first_translation = None;
    let mut first_key_ideas = None;
    let mut first_reply = None;
    let mut metrics = stream_response(&model, body, cancellation, |delta, elapsed| {
        if let Some(update) = parser.push(delta) {
            if first_translation.is_none() && !update.sections.translation.is_empty() {
                first_translation = Some(elapsed);
                tracing::info!(%model, first_visible_translation_latency_ms = elapsed, "OpenAI first translation text received");
            }
            if first_key_ideas.is_none() && !update.sections.key_ideas.is_empty() {
                first_key_ideas = Some(elapsed);
                tracing::info!(%model, first_visible_key_idea_latency_ms = elapsed, "OpenAI first key idea received");
            }
            if first_reply.is_none() && (!update.sections.spanish_reply.is_empty() || !update.sections.english_reply.is_empty()) {
                first_reply = Some(elapsed);
                tracing::info!(%model, first_visible_reply_latency_ms = elapsed, "OpenAI first reply text received");
            }
            on_update(update);
        }
    }).await?;
    metrics.first_visible_translation_ms = first_translation;
    metrics.first_visible_key_ideas_ms = first_key_ideas;
    metrics.first_visible_reply_ms = first_reply;
    let result = parser.finish(source)?;
    Ok(StreamedResult { result, metrics })
}

pub(super) fn configured_model() -> String {
    std::env::var("OPENAI_MODEL")
        .ok()
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| "gpt-5.6-terra".into())
}

pub(super) async fn stream_response(
    model: &str,
    body: serde_json::Value,
    cancellation: CancellationToken,
    mut on_delta: impl FnMut(&str, u128),
) -> Result<StreamMetrics, GenerateError> {
    let mut started = Instant::now();
    stream_observed(
        model,
        move || body,
        Duration::from_secs(20),
        cancellation,
        |notice| match notice {
            StreamNotice::RequestStarted(at, _) => started = at,
            StreamNotice::Delta(text, at) => on_delta(text, at.duration_since(started).as_millis()),
            StreamNotice::FirstEvent(_) => {}
        },
    )
    .await
}

pub(super) enum StreamNotice<'a> {
    RequestStarted(Instant, Option<&'a [u8]>),
    FirstEvent(Instant),
    Delta(&'a str, Instant),
}

pub(super) async fn stream_observed(
    model: &str,
    prepare: impl FnOnce() -> serde_json::Value,
    timeout: Duration,
    cancellation: CancellationToken,
    observe: impl FnMut(StreamNotice<'_>),
) -> Result<StreamMetrics, GenerateError> {
    let key = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(GenerateError::cancelled()),
        result = tokio::task::spawn_blocking(|| Provider::OpenAi.key()) => result
            .map_err(|_| GenerateError::non_retryable("Could not load the OpenAI key."))?
            .map_err(|error| GenerateError::non_retryable(error.to_string()))?,
    };
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, reqwest::Error>> =
        std::sync::OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
        })
        .as_ref()
        .map_err(|_| {
            GenerateError::non_retryable("Could not initialize the OpenAI HTTP client.")
        })?;
    send_stream(
        model,
        responses_request(client, RESPONSES_URL, timeout, &prepare()).bearer_auth(key),
        cancellation,
        observe,
    )
    .await
}

pub(super) fn responses_request(
    client: &reqwest::Client,
    url: impl reqwest::IntoUrl,
    timeout: Duration,
    body: &serde_json::Value,
) -> reqwest::RequestBuilder {
    client
        .post(url)
        .timeout(timeout)
        .header(reqwest::header::ACCEPT, "text/event-stream")
        .json(body)
}

pub(super) async fn send_stream(
    model: &str,
    request: reqwest::RequestBuilder,
    cancellation: CancellationToken,
    mut observe: impl FnMut(StreamNotice<'_>),
) -> Result<StreamMetrics, GenerateError> {
    let (client, request) = request.build_split();
    let request =
        request.map_err(|_| GenerateError::non_retryable("Could not build the OpenAI request."))?;
    if cancellation.is_cancelled() {
        return Err(GenerateError::cancelled());
    }
    let started = Instant::now();
    observe(StreamNotice::RequestStarted(
        started,
        request.body().and_then(reqwest::Body::as_bytes),
    ));
    let send = client.execute(request);
    let response = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(GenerateError::cancelled()),
        response = send => response.map_err(|error| transport_error(error, "OpenAI network request failed."))?,
    };
    let status = response.status();
    if !status.is_success() {
        let description = match status.as_u16() {
            401 | 403 => "Check the configured API key and model access.",
            400 | 404 => "Check the model and its supported response options.",
            429 => "Rate or usage limit reached.",
            _ => "The provider could not complete the request.",
        };
        let message = format!("OpenAI request failed ({status}). {description}");
        let mut error = if retryable_status(status) {
            GenerateError::retryable(message)
        } else {
            GenerateError::non_retryable(message)
        }
        .because(TerminationReason::HttpError);
        error.http_status = Some(status.as_u16());
        return Err(error);
    }

    let mut decoder = SseDecoder::default();
    let mut metrics = StreamMetrics {
        model: model.into(),
        ..Default::default()
    };
    let mut stream = response.bytes_stream();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(GenerateError::cancelled()),
            value = stream.next() => value,
        };
        let Some(chunk) = chunk else {
            break;
        };
        let chunk =
            chunk.map_err(|error| transport_error(error, "Could not read the OpenAI stream."))?;
        let mut bytes = chunk.as_ref();
        while let Some(event) = decoder.next(&mut bytes)? {
            if cancellation.is_cancelled() {
                return Err(GenerateError::cancelled());
            }
            let at = Instant::now();
            let elapsed = at.duration_since(started).as_millis();
            if metrics.first_event_ms.is_none() {
                metrics.first_event_ms = Some(elapsed);
                observe(StreamNotice::FirstEvent(at));
                tracing::info!(%model, first_stream_event_latency_ms = elapsed, "OpenAI first stream event received");
            }
            match event.kind.as_str() {
                "response.output_text.delta" => {
                    if let Some(delta) = event.delta {
                        observe(StreamNotice::Delta(&delta, at));
                    }
                }
                "response.completed" => {
                    metrics.completion_ms = elapsed;
                    metrics.input_tokens = event.usage.input_tokens;
                    metrics.output_tokens = event.usage.output_tokens;
                    metrics.reasoning_tokens = event.usage.reasoning_tokens;
                    tracing::info!(%model, full_completion_latency_ms = elapsed, usage = ?event.usage, "OpenAI streamed response completed");
                    return Ok(metrics);
                }
                "response.incomplete" => {
                    let (reason, message) = match event.incomplete_reason {
                        Some("max_output_tokens") => (
                            TerminationReason::MaxOutputTokens,
                            "OpenAI reached its output token limit.",
                        ),
                        Some("content_filter") => (
                            TerminationReason::ContentFilter,
                            "OpenAI stopped the response due to content filtering.",
                        ),
                        _ => (
                            TerminationReason::ProviderIncomplete,
                            "OpenAI marked the response incomplete.",
                        ),
                    };
                    let mut error = if reason == TerminationReason::ContentFilter {
                        GenerateError::non_retryable(message)
                    } else {
                        GenerateError::retryable(message)
                    }
                    .because(reason);
                    error.usage = event.usage;
                    error.incomplete_reason = event.incomplete_reason;
                    return Err(error);
                }
                "response.refusal.delta" | "response.refusal.done" => {
                    return Err(GenerateError::non_retryable(
                        "OpenAI declined to answer this request.",
                    )
                    .because(TerminationReason::Refusal))
                }
                "error" | "response.failed" => {
                    let message = "OpenAI reported a streaming error.";
                    let mut error = if event.transient_error {
                        GenerateError::retryable(message)
                    } else {
                        GenerateError::non_retryable(message)
                    }
                    .because(TerminationReason::ProviderError);
                    error.usage = event.usage;
                    return Err(error);
                }
                _ => {}
            }
        }
    }
    Err(
        GenerateError::retryable("OpenAI stream ended before response.completed")
            .because(TerminationReason::MissingTerminalEvent),
    )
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
    json!({ "model": model, "stream": true, "store": false, "instructions": prompt::INSTRUCTIONS, "input": prompt::input(source, remote_turns, user_turns, settings, variation), "reasoning": { "effort": "none" }, "max_output_tokens": max_output_tokens, "text": { "verbosity": "low" } })
}

#[derive(Debug)]
struct SseEvent {
    kind: String,
    delta: Option<String>,
    usage: TokenUsage,
    incomplete_reason: Option<&'static str>,
    transient_error: bool,
}
const MAX_SSE_EVENT_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct SseDecoder {
    line: Vec<u8>,
    event: Option<String>,
    data: String,
    skip_lf: bool,
}

impl SseDecoder {
    fn next(&mut self, bytes: &mut &[u8]) -> Result<Option<SseEvent>, GenerateError> {
        while let Some((&byte, rest)) = bytes.split_first() {
            *bytes = rest;
            if std::mem::take(&mut self.skip_lf) && byte == b'\n' {
                continue;
            }
            if matches!(byte, b'\r' | b'\n') {
                self.skip_lf = byte == b'\r';
                if let Some(event) = self.finish_line()? {
                    return Ok(Some(event));
                }
            } else {
                if self.line.len() + self.data.len() >= MAX_SSE_EVENT_BYTES {
                    return Err(GenerateError::non_retryable(
                        "OpenAI sent an oversized stream event.",
                    )
                    .because(TerminationReason::SseDecode));
                }
                self.line.push(byte);
            }
        }
        Ok(None)
    }

    fn finish_line(&mut self) -> Result<Option<SseEvent>, GenerateError> {
        if self.line.is_empty() {
            let kind = self.event.take();
            let data = std::mem::take(&mut self.data);
            if data.is_empty() || data.trim_end() == "[DONE]" {
                return Ok(None);
            }
            let value: serde_json::Value = serde_json::from_str(&data).map_err(|_| {
                GenerateError::retryable("OpenAI sent malformed stream data.")
                    .because(TerminationReason::SseDecode)
            })?;
            let usage = value
                .pointer("/response/usage")
                .or_else(|| value.get("usage"));
            return Ok(Some(SseEvent {
                kind: kind
                    .or_else(|| {
                        value
                            .get("type")
                            .and_then(|kind| kind.as_str())
                            .map(str::to_owned)
                    })
                    .unwrap_or_default(),
                delta: value
                    .get("delta")
                    .and_then(|delta| delta.as_str())
                    .map(str::to_owned),
                usage: TokenUsage {
                    input_tokens: usage
                        .and_then(|usage| usage.get("input_tokens"))
                        .and_then(|value| value.as_u64()),
                    output_tokens: usage
                        .and_then(|usage| usage.get("output_tokens"))
                        .and_then(|value| value.as_u64()),
                    reasoning_tokens: usage
                        .and_then(|usage| usage.pointer("/output_tokens_details/reasoning_tokens"))
                        .and_then(|value| value.as_u64()),
                },
                incomplete_reason: value
                    .pointer("/response/incomplete_details/reason")
                    .or_else(|| value.pointer("/incomplete_details/reason"))
                    .and_then(|value| value.as_str())
                    .map(|reason| match reason {
                        "max_output_tokens" => "max_output_tokens",
                        "content_filter" => "content_filter",
                        _ => "other",
                    }),
                transient_error: value
                    .pointer("/response/error/code")
                    .or_else(|| value.get("code"))
                    .and_then(|value| value.as_str())
                    .is_some_and(|code| matches!(code, "server_error" | "rate_limit_exceeded")),
            }));
        }
        // Decode only a complete line so a UTF-8 code point may span network chunks.
        let line = std::str::from_utf8(&self.line).map_err(|_| {
            GenerateError::retryable("OpenAI sent invalid UTF-8 stream data.")
                .because(TerminationReason::SseDecode)
        })?;
        if let Some((field, value)) = line.split_once(':') {
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = Some(value.trim().to_owned()),
                "data" => {
                    self.data.push_str(value);
                    self.data.push('\n');
                }
                _ => {}
            }
        }
        self.line.clear();
        Ok(None)
    }
}

fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 409 | 429) || status.is_server_error()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn decode(decoder: &mut SseDecoder, mut bytes: &[u8]) -> Vec<SseEvent> {
        std::iter::from_fn(|| decoder.next(&mut bytes).unwrap()).collect()
    }

    #[test]
    fn decodes_utf8_comments_and_event_fields_split_at_every_byte() {
        let mut decoder = SseDecoder::default();
        let bytes = ": keepalive\r\nevent: response.output_text.delta\r\ndata: {\"delta\":\r\ndata: \"café 🧠\"}\r\n\r\n".as_bytes();
        let events: Vec<_> = bytes
            .iter()
            .flat_map(|byte| decode(&mut decoder, std::slice::from_ref(byte)))
            .collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "response.output_text.delta");
        assert_eq!(events[0].delta.as_deref(), Some("café 🧠"));
    }

    // Real local HTTP streaming with a test-controlled gap before the terminal event.
    fn mock_stream(
        write: impl FnOnce(std::net::TcpStream) + Send + 'static,
    ) -> (reqwest::RequestBuilder, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                connection.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            connection.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").unwrap();
            write(connection);
        });
        (
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()
                .unwrap()
                .post(url),
            server,
        )
    }

    fn write_chunk(writer: &mut std::net::TcpStream, data: &[u8]) {
        write!(writer, "{:x}\r\n", data.len()).unwrap();
        writer.write_all(data).unwrap();
        writer.write_all(b"\r\n").unwrap();
        writer.flush().unwrap();
    }

    const PARTIAL: &[u8] =
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"A neural network\"}\n\n";
    const COMPLETE: &[u8] = b"data: {\"type\":\"response.completed\"}\n\n";

    #[tokio::test]
    async fn forwards_delta_before_mock_http_provider_can_finish() {
        let (seen, gate) = std::sync::mpsc::channel();
        let (request, server) = mock_stream(move |mut connection| {
            write_chunk(&mut connection, &PARTIAL[..27]);
            write_chunk(&mut connection, &PARTIAL[27..]);
            // The server cannot emit more text or completion until the consumer
            // has observed the first text. This fails if HTTP or parsing buffers.
            gate.recv_timeout(Duration::from_secs(2)).unwrap();
            std::thread::sleep(Duration::from_millis(25));
            write_chunk(&mut connection, b"data: {\"type\":\"response.output_text.delta\",\"delta\":\" learns patterns.\"}\n\n");
            write_chunk(&mut connection, COMPLETE);
        });
        let mut text = String::new();
        let metrics = send_stream("mock", request, CancellationToken::new(), |event| {
            if let StreamNotice::Delta(delta, _) = event {
                if text.is_empty() {
                    seen.send(()).unwrap();
                }
                text.push_str(delta);
            }
        })
        .await
        .unwrap();
        server.join().unwrap();
        assert_eq!(text, "A neural network learns patterns.");
        assert!(metrics.completion_ms >= metrics.first_event_ms.unwrap() + 20);
    }

    #[tokio::test]
    async fn cancellation_blocks_later_events_even_when_they_share_a_network_chunk() {
        let (request, server) = mock_stream(|mut connection| {
            write_chunk(&mut connection, &[PARTIAL, PARTIAL, COMPLETE].concat());
        });
        let cancellation = CancellationToken::new();
        let mut seen = 0;
        let error = send_stream("mock", request, cancellation.clone(), |event| {
            if matches!(event, StreamNotice::Delta(..)) {
                seen += 1;
                cancellation.cancel();
            }
        })
        .await
        .unwrap_err();
        server.join().unwrap();
        assert!(error.is_cancelled());
        assert_eq!(error.reason, TerminationReason::Cancelled);
        assert!(!error.can_retry_technical());
        assert_eq!(seen, 1);
    }

    #[tokio::test]
    async fn provider_failure_or_truncation_preserves_the_already_forwarded_prefix() {
        for (end, expected, reason) in [
            (
                b"data: {\"type\":\"response.failed\"}\n\n".as_slice(),
                "OpenAI reported a streaming error.",
                TerminationReason::ProviderError,
            ),
            (
                b"".as_slice(),
                "OpenAI stream ended before response.completed",
                TerminationReason::MissingTerminalEvent,
            ),
            (
                b"data: invalid json\n\n".as_slice(),
                "OpenAI sent malformed stream data.",
                TerminationReason::SseDecode,
            ),
        ] {
            let (request, server) = mock_stream(move |mut connection| {
                write_chunk(&mut connection, &[PARTIAL, end].concat());
                connection.write_all(b"0\r\n\r\n").unwrap();
            });
            let mut text = String::new();
            let error = send_stream("mock", request, CancellationToken::new(), |event| {
                if let StreamNotice::Delta(delta, _) = event {
                    text.push_str(delta);
                }
            })
            .await
            .unwrap_err();
            server.join().unwrap();
            assert_eq!(text, "A neural network");
            assert_eq!(error.to_string(), expected);
            assert_eq!(error.reason, reason);
        }
    }

    #[tokio::test]
    async fn token_exhaustion_keeps_partial_text_and_reports_reason_and_usage() {
        let incomplete = b"data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"},\"usage\":{\"input_tokens\":200,\"output_tokens\":2400,\"output_tokens_details\":{\"reasoning_tokens\":700}}}}\n\n";
        let (request, server) = mock_stream(move |mut connection| {
            write_chunk(&mut connection, &[PARTIAL, incomplete].concat());
        });
        let mut text = String::new();
        let result = send_stream("mock", request, CancellationToken::new(), |event| {
            if let StreamNotice::Delta(delta, _) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap_err();
        server.join().unwrap();
        assert_eq!(text, "A neural network");
        assert_eq!(result.reason, TerminationReason::MaxOutputTokens);
        assert_eq!(result.incomplete_reason, Some("max_output_tokens"));
        assert_eq!(result.usage.output_tokens, Some(2400));
        assert_eq!(result.usage.reasoning_tokens, Some(700));
        assert!(!result.can_retry_technical());
        assert!(result.can_continue_technical());
    }

    #[tokio::test]
    async fn incomplete_content_filter_is_distinct_from_exhaustion() {
        let (request, server) = mock_stream(|mut connection| {
            write_chunk(&mut connection, b"data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"}}}\n\n");
        });
        let result = send_stream("mock", request, CancellationToken::new(), |_| {})
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(result.reason, TerminationReason::ContentFilter);
        assert!(!result.can_retry_technical());
        assert!(!result.can_continue_technical());
    }

    #[tokio::test]
    async fn timeout_and_network_disconnect_have_different_reasons() {
        let (request, server) = mock_stream(|_| std::thread::sleep(Duration::from_millis(200)));
        let error = send_stream(
            "mock",
            request.timeout(Duration::from_millis(75)),
            CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.reason, TerminationReason::Timeout);
        assert!(error.can_retry_technical());

        let (request, server) = mock_stream(|mut connection| {
            write_chunk(&mut connection, PARTIAL);
            connection.write_all(b"40\r\ntruncated chunk").unwrap();
        });
        let error = send_stream("mock", request, CancellationToken::new(), |_| {})
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(error.reason, TerminationReason::NetworkDisconnect);
        assert!(error.can_retry_technical());
    }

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
        assert!(decode(&mut decoder, b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"x\"}").is_empty());
        let events = decode(&mut decoder, b"\n\n event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":3}}}\n\n");
        assert_eq!(events[0].delta.as_deref(), Some("x"));
        assert_eq!(events[1].usage.input_tokens, Some(4));
    }
    #[test]
    fn decodes_mixed_sse_line_endings_in_order() {
        let mut decoder = SseDecoder::default();
        let events = decode(&mut decoder, b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"first\"}\r\n\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"second\"}\n\n");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].delta.as_deref(), Some("first"));
        assert_eq!(events[1].delta.as_deref(), Some("second"));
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

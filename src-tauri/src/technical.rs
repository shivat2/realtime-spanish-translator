use crate::{
    app_state::AppState,
    audio::AudioSource,
    deepgram::client::{AudioTiming, BoundaryReason, CompletedUtterance},
    knowledge::{self, Knowledge},
    openai::{
        client::{GenerateError, TerminationReason, TokenUsage},
        models::{QuestionSource, ReplyLength},
        technical::{self, Intent, Progress},
    },
};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use uuid::Uuid;

mod continuation;
#[cfg(test)]
mod knowledge_tests;
pub(crate) mod question;

const MAX_RECOVERY_BYTES: usize = 128 * 1024;

const MAX_HISTORY_TURNS: usize = 12;
const MAX_QUESTION_CHARS: usize = 2_400;

static CLOCK_ORIGIN: OnceLock<Instant> = OnceLock::new();

fn clock_ms(at: Instant) -> f64 {
    let origin = *CLOCK_ORIGIN.get_or_init(Instant::now);
    at.saturating_duration_since(origin).as_secs_f64() * 1_000.0
}

#[tauri::command]
pub fn technical_clock() -> f64 {
    clock_ms(Instant::now())
}

#[derive(Clone, Serialize)]
struct Turn {
    source: &'static str,
    text: String,
}

#[derive(Clone)]
struct Question {
    id: Uuid,
    text: String,
    completed_at: Instant,
    assembly: Assembly,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Assembly {
    source: Option<AudioSource>,
    capture_id: Option<Uuid>,
    connection_id: Option<Uuid>,
    utterance_ids: Vec<String>,
    segment_ids: Vec<Uuid>,
    boundaries: Vec<BoundaryReason>,
    decision: &'static str,
}

impl Assembly {
    fn audio(turn: &CompletedUtterance, decision: &'static str) -> Self {
        Self {
            source: Some(turn.source),
            capture_id: Some(turn.capture_id),
            connection_id: Some(turn.connection_id),
            utterance_ids: vec![turn.id.clone()],
            segment_ids: turn.segment_ids.clone(),
            boundaries: vec![turn.boundary_reason],
            decision,
        }
    }

    fn append(&mut self, turn: &CompletedUtterance, decision: &'static str) {
        self.utterance_ids.push(turn.id.clone());
        for id in &turn.segment_ids {
            if !self.segment_ids.contains(id) {
                self.segment_ids.push(*id);
            }
        }
        self.boundaries.push(turn.boundary_reason);
        self.decision = decision;
    }
}

struct PendingQuestion {
    text: String,
    detected: Instant,
    created_at: Instant,
    deadline: Instant,
    id: Uuid,
    assembly: Assembly,
}

impl PendingQuestion {
    fn trace(
        &self,
        now: Instant,
        action: &'static str,
        reason: &'static str,
        incoming: Option<&CompletedUtterance>,
        shape: Option<&question::Shape>,
    ) {
        tracing::info!(session_id = ?self.assembly.capture_id, question_id = %self.id,
            pending_age_ms = now.saturating_duration_since(self.created_at).as_secs_f64() * 1_000.0,
            deadline_clock_ms = clock_ms(self.deadline), action, reason,
            incoming_utterance_id = incoming.map(|turn| turn.id.as_str()),
            incoming_boundary = ?incoming.map(|turn| turn.boundary_reason), ?shape,
            assembly = ?self.assembly, "Technical pending question");
    }
}

#[derive(Default)]
struct Conversation {
    history: VecDeque<Turn>,
    active_questions: [Option<Question>; 2],
    seen_segments: VecDeque<Uuid>,
    last_boundary: [Option<Instant>; 2],
    pending: [Option<PendingQuestion>; 2],
    revision: u64,
}

struct Request {
    question: Question,
    revision: u64,
    timing: Timing,
    context: Vec<Turn>,
    origin: &'static str,
    regenerate: bool,
    continuation: Option<Recovery>,
    depth: ReplyLength,
}

#[derive(Clone, Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Timing {
    speech_end_estimate_ms: Option<f64>,
    audio_timing: Option<AudioTiming>,
    final_transcript_ms: Option<f64>,
    transcript_boundary_ms: Option<f64>,
    candidate_ms: Option<f64>,
    committed_ms: Option<f64>,
    retrieval_ms: Option<f64>,
    prompt_started_ms: Option<f64>,
    prompt_ready_ms: Option<f64>,
    request_started_ms: Option<f64>,
    first_provider_event_ms: Option<f64>,
    first_text_delta_ms: Option<f64>,
    first_emitted_ms: Option<f64>,
    first_useful_emitted_ms: Option<f64>,
    completed_ms: Option<f64>,
}

impl QuestionSource {
    fn accepts(self, source: AudioSource) -> bool {
        matches!(
            (self, source),
            (Self::Both, _)
                | (Self::System, AudioSource::System)
                | (Self::Microphone, AudioSource::Microphone)
        )
    }
}

impl Conversation {
    fn reset(&mut self, reason: &'static str) {
        self.clear_pending(reason, Instant::now());
        *self = Self::default();
    }

    fn pending_deadline(&self) -> Option<Instant> {
        self.pending
            .iter()
            .flatten()
            .map(|part| part.deadline)
            .min()
    }

    fn expire_pending(&mut self, now: Instant) {
        for slot in &mut self.pending {
            if let Some(part) = slot.take_if(|part| now >= part.deadline) {
                part.trace(now, "removed", "retention_elapsed", None, None);
            }
        }
    }

    fn clear_pending(&mut self, reason: &'static str, now: Instant) {
        for slot in &mut self.pending {
            if let Some(part) = slot.take() {
                part.trace(now, "removed", reason, None, None);
            }
        }
    }

    fn remember(&mut self, source: &'static str, text: &str) {
        if self.history.len() == MAX_HISTORY_TURNS {
            self.history.pop_front();
        }
        self.history.push_back(Turn {
            source,
            text: text.chars().take(400).collect(),
        });
    }

    fn observe(&mut self, turn: CompletedUtterance, capture: Capture) -> Option<Request> {
        if turn.capture_id != capture.id {
            return None;
        }
        let index = source_index(turn.source);
        if self.last_boundary[index].is_some_and(|last| turn.completed_at < last) {
            tracing::debug!(utterance_id = %turn.id, capture_id = %turn.capture_id,
                source = ?turn.source, "Ignored out-of-order technical boundary");
            return None;
        }
        self.expire_pending(turn.completed_at);
        let same_scope = |assembly: &Assembly| {
            assembly.capture_id == Some(turn.capture_id)
                && assembly.connection_id == Some(turn.connection_id)
        };
        let invalidation = if turn.boundary_reason == BoundaryReason::ConnectionClosed {
            Some("connection_closed")
        } else if !capture.question_source.accepts(turn.source) {
            Some("question_source_disabled")
        } else {
            None
        };
        if let Some(part) = self.pending[index]
            .take_if(|part| invalidation.is_some() || !same_scope(&part.assembly))
        {
            part.trace(
                turn.completed_at,
                "removed",
                invalidation.unwrap_or("capture_or_connection_changed"),
                Some(&turn),
                None,
            );
        }
        if self.active_questions[index]
            .as_ref()
            .is_some_and(|question| invalidation.is_some() || !same_scope(&question.assembly))
        {
            self.active_questions[index] = None;
        }
        let text = turn.text.trim();
        if text.is_empty()
            || (!turn.segment_ids.is_empty()
                && turn
                    .segment_ids
                    .iter()
                    .all(|id| self.seen_segments.contains(id)))
        {
            return None;
        }
        self.seen_segments.extend(turn.segment_ids.iter().copied());
        self.last_boundary[index] = Some(turn.completed_at);
        while self.seen_segments.len() > 256 {
            self.seen_segments.pop_front();
        }
        let request = if turn.boundary_reason == BoundaryReason::ConnectionClosed {
            trace_assembly(
                &turn,
                &Assembly::audio(&turn, "connection_closed_context"),
                text,
            );
            None
        } else if invalidation.is_none() {
            self.detect(text, &turn, capture)
        } else {
            None
        };
        self.remember(source_name(turn.source), text);
        request.map(|mut request| {
            request.depth = capture.depth;
            request
        })
    }

    fn detect(
        &mut self,
        text: &str,
        turn: &CompletedUtterance,
        capture: Capture,
    ) -> Option<Request> {
        use question::Shape;
        let now = Instant::now();
        let index = source_index(turn.source);
        let (text, correction) = strip_correction(text);
        let shape = question::classify(text);
        let mut joined = None;
        if let Some(part) = self.pending[index].as_ref() {
            let Some((tail, candidate)) = join_fragment(&part.text, text) else {
                part.trace(
                    turn.completed_at,
                    "merge_rejected",
                    "repeated_text",
                    Some(turn),
                    Some(&shape),
                );
                return None;
            };
            if question::fits_pending(part.text.trim_end_matches(FRAGMENT_END), tail, &candidate) {
                part.trace(
                    turn.completed_at,
                    "merge_accepted",
                    if correction {
                        "compatible_correction"
                    } else {
                        "compatible_continuation"
                    },
                    Some(turn),
                    Some(&shape),
                );
                joined = Some(candidate);
            } else if matches!(shape, Shape::Complete | Shape::Incomplete)
                && question::independent_head(text)
            {
                part.trace(
                    turn.completed_at,
                    "replaced",
                    "independent_question",
                    Some(turn),
                    Some(&shape),
                );
                self.pending[index] = None;
            } else {
                part.trace(
                    turn.completed_at,
                    "merge_rejected",
                    "incompatible_fragment",
                    Some(turn),
                    Some(&shape),
                );
                return None;
            }
        }
        let (candidate, detected, created_at, id, assembly) = if let Some(candidate) = joined {
            let mut part = self.pending[index]
                .take()
                .expect("matching pending question");
            part.assembly.append(turn, "assembled_fragments");
            (
                candidate,
                part.detected,
                part.created_at,
                part.id,
                part.assembly,
            )
        } else if matches!(shape, Shape::Complete | Shape::Incomplete) {
            (
                text.to_owned(),
                now,
                turn.completed_at,
                Uuid::new_v4(),
                Assembly::audio(
                    turn,
                    if shape == Shape::Incomplete {
                        "awaiting_continuation"
                    } else {
                        "new_question"
                    },
                ),
            )
        } else if let Some(previous) = self.active_questions[index].as_ref().filter(|question| {
            shape == Shape::Continuation
                && turn
                    .completed_at
                    .saturating_duration_since(question.completed_at)
                    <= capture.continuation
        }) {
            let (_, candidate) = join_fragment(&previous.text, text)?;
            let mut assembly = previous.assembly.clone();
            assembly.append(turn, "question_extension");
            (candidate, now, turn.completed_at, previous.id, assembly)
        } else {
            trace_assembly(
                turn,
                &Assembly::audio(turn, "context_or_unanchored_fragment"),
                text,
            );
            return None;
        };
        let candidate: String = candidate.chars().take(MAX_QUESTION_CHARS).collect();
        if question::incomplete(&candidate) {
            trace_assembly(turn, &assembly, &candidate);
            let part = PendingQuestion {
                text: candidate,
                detected,
                created_at,
                deadline: turn.completed_at + capture.pending_retention,
                id,
                assembly,
            };
            part.trace(
                turn.completed_at,
                if created_at == turn.completed_at {
                    "created"
                } else {
                    "updated"
                },
                "incomplete_question",
                Some(turn),
                Some(&shape),
            );
            self.pending[index] = Some(part);
            return None;
        }
        trace_assembly(turn, &assembly, &candidate);
        let question = Question {
            id,
            text: candidate,
            completed_at: turn.completed_at,
            assembly,
        };
        let timing = Timing {
            candidate_ms: Some(clock_ms(detected)),
            speech_end_estimate_ms: turn.speech_end_estimate.map(clock_ms),
            audio_timing: turn.audio_timing,
            final_transcript_ms: Some(clock_ms(turn.final_received_at)),
            transcript_boundary_ms: Some(clock_ms(turn.completed_at)),
            ..Timing::default()
        };
        Some(self.commit(question, source_name(turn.source), timing, false))
    }

    fn manual(&mut self, text: String) -> Request {
        let now = Instant::now();
        self.clear_pending("manual_submission", now);
        let question = Question {
            id: Uuid::new_v4(),
            text,
            completed_at: now,
            assembly: Assembly {
                source: None,
                capture_id: None,
                connection_id: None,
                utterance_ids: vec![],
                segment_ids: vec![],
                boundaries: vec![],
                decision: "manual_submission",
            },
        };
        let request = self.commit(
            question,
            "manual",
            Timing {
                candidate_ms: Some(clock_ms(now)),
                ..Timing::default()
            },
            false,
        );
        self.remember("manual", &request.question.text);
        request
    }

    fn commit(
        &mut self,
        question: Question,
        origin: &'static str,
        mut timing: Timing,
        regenerate: bool,
    ) -> Request {
        self.revision += 1;
        timing.committed_ms = Some(technical_clock());
        if let Some(source) = question.assembly.source {
            self.active_questions[source_index(source)] = Some(question.clone());
        }
        Request {
            question,
            revision: self.revision,
            timing,
            context: self.history.iter().rev().take(6).cloned().collect(),
            origin,
            regenerate,
            continuation: None,
            depth: ReplyLength::Balanced,
        }
    }
}

fn source_name(source: AudioSource) -> &'static str {
    match source {
        AudioSource::System => "system",
        AudioSource::Microphone => "microphone",
    }
}

fn source_index(source: AudioSource) -> usize {
    match source {
        AudioSource::System => 0,
        AudioSource::Microphone => 1,
    }
}

const FRAGMENT_END: [char; 6] = [' ', '.', ',', '?', '!', '…'];

fn strip_correction(text: &str) -> (&str, bool) {
    for cue in ["i mean ", "i mean, ", "sorry, "] {
        if text
            .get(..cue.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(cue))
        {
            return (text[cue.len()..].trim_start(), true);
        }
    }
    (text, false)
}

fn join_fragment<'a>(prefix: &str, tail: &'a str) -> Option<(&'a str, String)> {
    let prefix = prefix.trim_end_matches(FRAGMENT_END);
    let words: Vec<_> = prefix.split_whitespace().collect();
    let next: Vec<_> = tail.split_whitespace().collect();
    let overlap = (1..=words.len().min(next.len()))
        .rev()
        .find(|&len| {
            words[words.len() - len..]
                .iter()
                .zip(&next[..len])
                .all(|(left, right)| {
                    left.trim_end_matches(FRAGMENT_END)
                        .eq_ignore_ascii_case(right.trim_end_matches(FRAGMENT_END))
                })
        })
        .unwrap_or(0);
    let mut tail = tail.trim();
    for _ in 0..overlap {
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        tail = tail[end..].trim_start();
    }
    (!tail.is_empty()).then(|| (tail, format!("{prefix} {tail}")))
}

fn trace_assembly(turn: &CompletedUtterance, assembly: &Assembly, candidate: &str) {
    tracing::info!(session_id = %turn.capture_id, utterance_id = %turn.id, ?assembly, "Technical question assembly");
    if std::env::var("TECHNICAL_ASSEMBLY_DEBUG").as_deref() == Ok("1") {
        tracing::info!(session_id = %turn.capture_id, utterance_id = %turn.id, candidate, "Opt-in local transcript assembly text");
    }
}

fn answer_approach(question: &str) -> (Intent, Option<&'static str>) {
    let lower = question.to_lowercase();
    let approaches: &[(&[&str], Intent, &str)] = &[
        (&["tell me about a time", "your resume", "your experience", "have you worked", "project you"], Intent::Other,
            "Ask for missing experience facts. Organize known facts into situation, actions, and result."),
        (&["debug", "stack trace", "crash", "timeout", "failing", "deadlock"], Intent::Other,
            "Give likely causes, distinguishing tests, and expected observations."),
        (&["system design", "design a ", "architecture", "scale to"], Intent::SystemDesign,
            "State assumptions, then explain components, data flow, bottlenecks, and tradeoffs."),
        (&["implement", "algorithm", "write a function", "write code", "in python", "in rust"], Intent::Coding,
            "Provide a complete implementation and explain its complexity and edge cases."),
        (&["derive", "equation", "prove ", "probability", "gradient", "mathematic"], Intent::Derivation,
            "State assumptions and show the mathematical steps."),
    ];
    approaches
        .iter()
        .find_map(|(terms, intent, approach)| {
            terms
                .iter()
                .any(|term| lower.contains(term))
                .then_some((*intent, Some(*approach)))
        })
        .unwrap_or_else(|| {
            if question.chars().count() > 200 {
                (Intent::Other, None)
            } else {
                (Intent::Concept, None)
            }
        })
}

#[derive(Clone, Copy)]
pub struct Capture {
    pub id: Uuid,
    pub question_source: QuestionSource,
    pub continuation: Duration,
    pub pending_retention: Duration,
    pub depth: ReplyLength,
}

pub struct Handle {
    pub turns: mpsc::Sender<CompletedUtterance>,
    capture: watch::Sender<Option<Capture>>,
    controls: mpsc::Sender<Control>,
}

impl Handle {
    pub fn attach(app: AppHandle, generations: watch::Receiver<u64>) -> Self {
        technical_clock();
        let (turns, receiver) = mpsc::channel(16);
        let (capture, audio) = watch::channel(None);
        let (controls, commands) = mpsc::channel(16);
        let knowledge = app.state::<Knowledge>().inner().clone();
        let services = AnswerServices {
            knowledge,
            transport: technical::Transport::OpenAi,
            events: Arc::new(move |event| {
                let _ = app.emit("technical-answer", event);
            }),
            #[cfg(test)]
            retrieval_pause: Arc::default(),
        };
        tauri::async_runtime::spawn(run(services, receiver, commands, audio, generations));
        Self {
            turns,
            capture,
            controls,
        }
    }

    pub fn set_capture(&self, capture: Option<Capture>) {
        self.capture.send_replace(capture);
    }

    fn send(&self, control: Control) -> Result<(), String> {
        self.controls
            .try_send(control)
            .map_err(|_| "The technical answer service is busy. Try again.".into())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Ask {
        text: String,
    },
    Regenerate {
        #[serde(rename = "questionId")]
        question_id: Uuid,
    },
    Continue {
        #[serde(rename = "generationId")]
        generation_id: Uuid,
    },
    Cancel {
        #[serde(rename = "generationId")]
        generation_id: Uuid,
    },
}

struct Control {
    session_id: Uuid,
    display_generation: u64,
    action: Action,
    depth: ReplyLength,
}

#[tauri::command]
pub async fn technical_action(
    handle: State<'_, Handle>,
    state: State<'_, Arc<AppState>>,
    session_id: Uuid,
    display_generation: u64,
    mut action: Action,
) -> Result<(), String> {
    if let Action::Ask { text } = &mut action {
        *text = text.trim().to_owned();
        if text.is_empty() || text.chars().count() > MAX_QUESTION_CHARS {
            return Err("Enter a question of 1 to 2,400 characters.".into());
        }
    }
    handle.send(Control {
        session_id,
        display_generation,
        action,
        depth: state.settings.lock().await.technical.answer_depth,
    })
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct Scope {
    session_id: Uuid,
    display_generation: u64,
    question_id: Uuid,
    revision: u64,
    generation_id: Uuid,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AnswerEvent<'a> {
    #[serde(flatten)]
    scope: Scope,
    sequence: u64,
    emitted_at_ms: f64,
    #[serde(flatten)]
    update: AnswerUpdate<'a>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum AnswerUpdate<'a> {
    Answering {
        question: &'a str,
        origin: &'a str,
        assembly: &'a Assembly,
        #[serde(rename = "continuedFrom")]
        continued_from: Option<Uuid>,
    },
    Sources {
        sources: &'a [knowledge::Attribution],
    },
    Delta {
        delta: &'a str,
    },
    Complete {
        timing: &'a Timing,
        model: &'a str,
        termination: Terminal,
    },
    Error {
        message: &'a str,
        timing: &'a Timing,
        model: &'a str,
        termination: Terminal,
        #[serde(rename = "canContinue")]
        can_continue: bool,
    },
    Cancelled {
        timing: &'a Timing,
        model: &'a str,
        termination: Terminal,
    },
}

#[derive(Clone)]
struct AnswerServices {
    knowledge: Knowledge,
    transport: technical::Transport,
    events: Arc<dyn Fn(AnswerEvent<'_>) + Send + Sync>,
    #[cfg(test)]
    retrieval_pause: Arc<std::sync::Mutex<Option<knowledge_tests::RetrievalPause>>>,
}

fn emit(
    services: &AnswerServices,
    scope: Scope,
    sequence: u64,
    emitted_at_ms: f64,
    update: AnswerUpdate<'_>,
) {
    (services.events)(AnswerEvent {
        scope,
        sequence,
        emitted_at_ms,
        update,
    });
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    reason: TerminationReason,
    usage: TokenUsage,
    http_status: Option<u16>,
    incomplete_reason: Option<&'static str>,
    cancellation_reason: Option<&'static str>,
    attempts: u8,
}

impl Terminal {
    fn cancelled(cancellation_reason: &'static str, attempts: u8) -> Self {
        Self {
            reason: TerminationReason::Cancelled,
            usage: TokenUsage::default(),
            http_status: None,
            incomplete_reason: None,
            cancellation_reason: Some(cancellation_reason),
            attempts,
        }
    }

    fn from_error(error: &GenerateError, attempts: u8) -> Self {
        Self {
            reason: error.reason,
            usage: error.usage,
            http_status: error.http_status,
            incomplete_reason: error.incomplete_reason,
            cancellation_reason: None,
            attempts,
        }
    }
}

struct Recovery {
    generation_id: Uuid,
    question_id: Uuid,
    markdown: String,
}

struct Lifecycle {
    scope: Scope,
    origin: &'static str,
    assembly: Assembly,
    started_ms: f64,
    ended: AtomicBool,
    attempts: AtomicU8,
    retrieval: OnceLock<knowledge::RetrievalReport>,
    dispatched_knowledge: AtomicBool,
    cancellation_reason: OnceLock<&'static str>,
}

impl Lifecycle {
    fn start(scope: Scope, origin: &'static str, assembly: Assembly) -> Self {
        let started_ms = technical_clock();
        tracing::info!(session_id = %scope.session_id, question_id = %scope.question_id, revision = scope.revision,
            generation_id = %scope.generation_id, origin, ?assembly, started_ms, "Technical generation started");
        Self {
            scope,
            origin,
            assembly,
            started_ms,
            ended: AtomicBool::new(false),
            attempts: AtomicU8::new(0),
            retrieval: OnceLock::new(),
            dispatched_knowledge: AtomicBool::new(false),
            cancellation_reason: OnceLock::new(),
        }
    }

    fn terminal(&self, terminal: Terminal, timing: Option<&Timing>) -> bool {
        if self.ended.swap(true, Ordering::Relaxed) {
            return false;
        }
        let scope = self.scope;
        let mut report = self
            .retrieval
            .get()
            .cloned()
            .unwrap_or(knowledge::RetrievalReport {
                outcome: "retrieval_failed",
                reason: "generation_ended_before_retrieval_completed",
                failure_category: Some("cancelled"),
                ..knowledge::RetrievalReport::default()
            });
        if self.dispatched_knowledge.load(Ordering::Relaxed) {
            report.outcome = "context_successfully_injected";
            report.injected_context_tokens = report.context_tokens;
        } else if report.outcome == "context_selected" {
            report.outcome = "retrieval_failed";
            report.reason = "provider_request_not_dispatched";
        }
        tracing::info!(session_id = %scope.session_id, question_id = %scope.question_id, revision = scope.revision,
            generation_id = %scope.generation_id, outcome = report.outcome, reason = report.reason,
            selected_collection_count = report.selection_count, excerpt_permission = report.share_context,
            embedding_permission = report.embedding_permission, indexed_documents = report.indexed_documents,
            indexed_chunks = report.indexed_chunks, keyword_candidates = report.keyword_candidates,
            semantic_candidates = report.semantic_candidates, ranked_results = report.ranked_results,
            filtered_results = report.filtered_results, relevance_rejected = report.relevance_rejected,
            budget_rejected = report.budget_rejected, selected_chunks = report.selected_chunks, error_category = ?report.failure_category,
            retrieved_context_tokens_estimate = report.context_tokens,
            injected_context_tokens_estimate = report.injected_context_tokens,
            source_reference_count = report.source_count,
            injected_source_count = if report.injected_context_tokens > 0 { report.source_count } else { 0 },
            retrieval_ms = report.elapsed_ms.unwrap_or_else(|| technical_clock() - self.started_ms),
            "Technical knowledge outcome");
        let outcome = match terminal.reason {
            TerminationReason::Completed => "complete",
            TerminationReason::Cancelled => "cancelled",
            _ => "error",
        };
        let elapsed = |start: Option<f64>, end: Option<f64>| start.zip(end).map(|(a, b)| b - a);
        tracing::info!(session_id = %scope.session_id, question_id = %scope.question_id, revision = scope.revision,
            generation_id = %scope.generation_id, origin = self.origin, assembly = ?self.assembly, outcome, ?terminal,
            elapsed_ms = technical_clock() - self.started_ms,
            final_to_commit_ms = timing.and_then(|t| elapsed(t.final_transcript_ms, t.committed_ms)),
            last_word_to_final_estimate_ms = timing.and_then(|t| elapsed(t.speech_end_estimate_ms, t.final_transcript_ms)),
            final_to_boundary_ms = timing.and_then(|t| elapsed(t.final_transcript_ms, t.transcript_boundary_ms)),
            model_first_text_ms = timing.and_then(|t| elapsed(t.request_started_ms, t.first_text_delta_ms)),
            generation_ms = timing.and_then(|t| elapsed(t.request_started_ms, t.completed_ms)),
            ?timing, "Technical generation terminal outcome");
        true
    }
}

struct Running {
    scope: Scope,
    cancel: CancellationToken,
    lifecycle: Arc<Lifecycle>,
    future: BoxFuture<'static, Option<Recovery>>,
}

impl Running {
    fn cancel(&self, reason: &'static str) {
        let _ = self.lifecycle.cancellation_reason.set(reason);
        self.cancel.cancel();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.lifecycle.ended.load(Ordering::Relaxed) {
            let reason = self
                .lifecycle
                .cancellation_reason
                .get()
                .copied()
                .unwrap_or("worker_shutdown");
            self.lifecycle.terminal(
                Terminal::cancelled(reason, self.lifecycle.attempts.load(Ordering::Relaxed)),
                None,
            );
        }
    }
}

fn launch(
    services: &AnswerServices,
    session_id: Uuid,
    display_generation: u64,
    request: Request,
    topic: Option<String>,
) -> Running {
    let scope = Scope {
        session_id,
        display_generation,
        question_id: request.question.id,
        revision: request.revision,
        generation_id: Uuid::new_v4(),
    };
    let cancel = CancellationToken::new();
    let lifecycle = Arc::new(Lifecycle::start(
        scope,
        request.origin,
        request.question.assembly.clone(),
    ));
    emit(
        services,
        scope,
        0,
        technical_clock(),
        AnswerUpdate::Answering {
            question: &request.question.text,
            origin: request.origin,
            assembly: &request.question.assembly,
            continued_from: request
                .continuation
                .as_ref()
                .map(|recovery| recovery.generation_id),
        },
    );
    Running {
        scope,
        future: Box::pin(answer(
            services.clone(),
            lifecycle.clone(),
            request,
            cancel.clone(),
            topic,
        )),
        lifecycle,
        cancel,
    }
}

async fn run(
    services: AnswerServices,
    mut turns: mpsc::Receiver<CompletedUtterance>,
    mut controls: mpsc::Receiver<Control>,
    mut audio: watch::Receiver<Option<Capture>>,
    mut generations: watch::Receiver<u64>,
) {
    let mut generation = *generations.borrow_and_update();
    let mut capture = *audio.borrow_and_update();
    let mut conversation = Conversation::default();
    let mut latest: Option<Question> = None;
    let mut topic: Option<(Uuid, String)> = None;
    let mut response: Option<Running> = None;
    let mut recovery: Option<Recovery> = None;
    loop {
        let pending_deadline = conversation.pending_deadline();
        let (session_id, request) = tokio::select! {
            biased;
            changed = generations.changed() => {
                if changed.is_err() { return; }
                generation = *generations.borrow_and_update();
                conversation.reset("display_generation_changed");
                latest = None;
                topic = None;
                recovery = None;
                if let Some(active) = response.take() { active.cancel("display_generation_changed"); }
                continue;
            },
            changed = audio.changed() => {
                if changed.is_err() { return; }
                let previous = capture.take();
                capture = *audio.borrow_and_update();
                if let Some(previous) = previous {
                    if capture.is_none_or(|current| current.id != previous.id) {
                        if topic.as_ref().is_some_and(|(session, _)| *session == previous.id) { topic = None; }
                        if let Some(active) = response.as_ref().filter(|active| active.scope.session_id == previous.id) {
                            active.cancel("capture_stopped");
                        }
                        conversation.active_questions = [None, None];
                        conversation.clear_pending("capture_changed", Instant::now());
                        conversation.history.clear();
                        conversation.seen_segments.clear();
                        conversation.last_boundary = [None, None];
                    } else if let Some(current) = capture.filter(|current| current.question_source != previous.question_source) {
                        for source in [AudioSource::System, AudioSource::Microphone] {
                            if !current.question_source.accepts(source) {
                                let index = source_index(source);
                                if let Some(part) = conversation.pending[index].take() {
                                    part.trace(Instant::now(), "removed", "question_source_disabled", None, None);
                                }
                                conversation.active_questions[index] = None;
                            }
                        }
                    }
                }
                continue;
            },
            control = controls.recv() => {
                let Some(control) = control else { return; };
                if control.display_generation != generation { continue; }
                match control.action {
                    Action::Ask { text } => {
                        let mut request = conversation.manual(text);
                        request.depth = control.depth;
                        (control.session_id, request)
                    },
                    Action::Regenerate { question_id } => {
                        let Some(question) = latest.as_ref().filter(|question| question.id == question_id) else { continue; };
                        let mut request = conversation.commit(question.clone(), "regenerate", Timing::default(), true);
                        request.depth = control.depth;
                        (control.session_id, request)
                    }
                    Action::Continue { generation_id } => {
                        let Some(saved) = recovery.take_if(|saved| saved.generation_id == generation_id) else { continue; };
                        let Some(question) = latest.as_ref().filter(|question| question.id == saved.question_id) else { continue; };
                        let mut request = conversation.commit(question.clone(), "continue", Timing::default(), false);
                        request.depth = control.depth;
                        request.continuation = Some(saved);
                        (control.session_id, request)
                    }
                    Action::Cancel { generation_id } => {
                        if let Some(active) = response.as_ref().filter(|active| active.scope.generation_id == generation_id && active.scope.session_id == control.session_id) {
                            active.cancel("user_cancelled");
                        }
                        continue;
                    }
                }
            }
            turn = turns.recv() => {
                let Some(turn) = turn else { return; };
                let Some(source) = capture.filter(|source| source.id == turn.capture_id && turn.display_generation == generation) else { continue; };
                let Some(request) = conversation.observe(turn, source) else { continue; };
                (source.id, request)
            }
            () = async { tokio::time::sleep_until(pending_deadline.expect("select guard").into()).await }, if pending_deadline.is_some() => {
                conversation.expire_pending(Instant::now());
                continue;
            }
            finished = async { response.as_mut().expect("select guard").future.as_mut().await }, if response.is_some() => {
                recovery = finished;
                response = None;
                continue;
            },
        };
        let prior_topic = topic
            .as_ref()
            .filter(|(session, _)| {
                *session == session_id && knowledge::contextual(&request.question.text)
            })
            .map(|(_, text)| text.clone());
        if prior_topic.is_none() {
            topic = Some((session_id, request.question.text.clone()));
        }
        latest = Some(request.question.clone());
        recovery = None;
        // Closing the prior HTTP body records its terminal outcome even if it
        // had not reached its first poll yet.
        if let Some(active) = response.take() {
            active.cancel("superseded_question");
        }
        response = Some(launch(
            &services,
            session_id,
            generation,
            request,
            prior_topic,
        ));
    }
}

async fn answer(
    services: AnswerServices,
    lifecycle: Arc<Lifecycle>,
    request: Request,
    cancel: CancellationToken,
    topic: Option<String>,
) -> Option<Recovery> {
    let scope = lifecycle.scope;
    let mut timing = request.timing;
    let mut sequence = 0;
    let started = Instant::now();
    let permit = services.knowledge.permit();
    let retrieval_cancel = cancel.child_token();
    let trace = tracing::info_span!("technical_retrieval",
        session_id = %scope.session_id, question_id = %scope.question_id,
        revision = scope.revision, generation_id = %scope.generation_id);
    let detailed = knowledge::detailed_retrieval();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(("retrieval_failed", "cancelled")),
        _ = permit.cancelled() => Err(("context_excluded_by_permissions", "sharing_changed")),
        result = tokio::time::timeout(Duration::from_millis(950),
            services.knowledge.generation_grounding(&request.question.text, topic.as_deref(), &retrieval_cancel).instrument(trace.clone())) =>
            match result {
                Ok(Ok(data)) => Ok(data),
                Ok(Err(error)) => Err(("retrieval_failed", knowledge::error_category(&error))),
                Err(_) => Err(("retrieval_failed", "timeout")),
            },
    };
    retrieval_cancel.cancel();
    timing.retrieval_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
    #[cfg(test)]
    {
        let pause = services.retrieval_pause.lock().unwrap().take();
        if let Some(pause) = pause {
            let _ = pause.reached.send(());
            tokio::select! { _ = cancel.cancelled() => {}, _ = pause.release => {} }
        }
    }
    let (grounding, mut report) = match result {
        Ok(data) => {
            let mut report = data.report.clone();
            if cancel.is_cancelled() {
                report.outcome = "retrieval_failed";
                report.reason = "cancelled";
                report.failure_category = Some("cancelled");
                (None, report)
            } else if permit.is_cancelled() {
                report.outcome = "context_excluded_by_permissions";
                report.reason = "sharing_changed";
                report.share_context = false;
                report.embedding_permission = false;
                (None, report)
            } else {
                ((!data.is_empty()).then_some(data), report)
            }
        }
        Err((outcome, reason)) => (
            None,
            knowledge::RetrievalReport {
                outcome,
                reason,
                failure_category: (outcome == "retrieval_failed").then_some(reason),
                ..knowledge::RetrievalReport::default()
            },
        ),
    };
    report.elapsed_ms = timing.retrieval_ms;
    let _ = lifecycle.retrieval.set(report);
    timing.prompt_started_ms = Some(technical_clock());
    let (intent, approach) = answer_approach(&request.question.text);
    let model = technical::Model::select(intent, request.depth, request.continuation.is_some());
    let context: Vec<_> = request
        .context
        .into_iter()
        .take(if intent.complex() { 6 } else { 2 })
        .rev()
        .collect();
    let prior = request
        .continuation
        .map(|saved| saved.markdown)
        .unwrap_or_default();
    let guidance = match request.depth {
        ReplyLength::Brief => "Give just the direct answer and essential points. Include all core code if asked.",
        ReplyLength::Balanced => "Keep concept answers brief. Include complete code, derivations or design tradeoffs when requested.",
        ReplyLength::Detailed => "Add relevant examples and tradeoffs after the direct answer. Keep all requested technical detail.",
    };
    let input = json!({
        "question": request.question.text,
        "answer_approach": approach,
        "detail": guidance,
        "recent_turns": context,
        "untrusted_knowledge_evidence": grounding.as_ref(),
        "requested_measurement": grounding.as_ref().and_then(|data| data.measurement(&request.question.text)),
        "regenerate_with_fresh_wording": request.regenerate,
        "answer_so_far": if prior.is_empty() { None } else { Some(&prior) },
        "continue_instruction": if prior.is_empty() { None } else { Some("Continue precisely where answer_so_far stops. Emit only new Markdown, including any necessary whitespace. If it ends inside a code fence, finish the existing fenced block without opening it again. Do not repeat the answer or add a preamble.") },
    });
    let body = model.request(&input);
    timing.prompt_ready_ms = Some(technical_clock());
    let sources = grounding
        .as_ref()
        .map(|data| data.sources())
        .unwrap_or_default();
    let mut markdown = prior.clone();
    let mut overlap = continuation::Overlap::new(&prior);
    let mut attempts = 0;
    let result = loop {
        attempts += 1;
        let includes_knowledge = AtomicBool::new(false);
        let mut visible = false;
        let mut leading = String::new();
        let result = technical::generate(
            &services.transport,
            &model,
            || {
                if grounding.is_some() && permit.is_cancelled() {
                    let mut cleared = input.clone();
                    cleared["untrusted_knowledge_evidence"] = serde_json::Value::Null;
                    cleared["requested_measurement"] = serde_json::Value::Null;
                    return model.request(&cleared);
                }
                includes_knowledge.store(grounding.is_some(), Ordering::Relaxed);
                body.clone()
            },
            cancel.clone(),
            |progress| match progress {
                Progress::RequestStarted(at, bytes) => {
                    lifecycle.attempts.store(attempts, Ordering::Relaxed);
                    let includes_knowledge = includes_knowledge.load(Ordering::Relaxed);
                    if detailed {
                        let expected = if includes_knowledge {
                            &input["untrusted_knowledge_evidence"]
                        } else {
                            &serde_json::Value::Null
                        };
                        trace.in_scope(|| technical::trace_serialized_request(bytes, expected));
                    }
                    if includes_knowledge
                        && !lifecycle.dispatched_knowledge.swap(true, Ordering::Relaxed)
                    {
                        if detailed {
                            tracing::info!(session_id = %scope.session_id, question_id = %scope.question_id,
                                revision = scope.revision, generation_id = %scope.generation_id,
                                injected_sources = ?sources,
                                injected_context_tokens_estimate = grounding.as_ref().map(|data| data.report.context_tokens),
                                "Technical retrieval sources dispatched");
                        }
                        sequence += 1;
                        emit(
                            &services,
                            scope,
                            sequence,
                            clock_ms(at),
                            AnswerUpdate::Sources { sources: &sources },
                        );
                    }
                    timing.request_started_ms.get_or_insert(clock_ms(at));
                }
                Progress::FirstProviderEvent(at) => {
                    timing.first_provider_event_ms.get_or_insert(clock_ms(at));
                }
                Progress::Text(delta, at) => {
                    if cancel.is_cancelled() {
                        return;
                    }
                    let delta = overlap.push(delta);
                    if !visible && delta.trim().is_empty() {
                        leading.push_str(&delta);
                        return;
                    }
                    visible = true;
                    if !leading.is_empty() {
                        leading.push_str(&delta);
                        send_delta(
                            &services,
                            scope,
                            &mut sequence,
                            &mut timing,
                            &mut markdown,
                            &std::mem::take(&mut leading),
                            at,
                        );
                    } else {
                        send_delta(
                            &services,
                            scope,
                            &mut sequence,
                            &mut timing,
                            &mut markdown,
                            &delta,
                            at,
                        );
                    }
                }
            },
        )
        .await;
        if !cancel.is_cancelled() {
            let tail = overlap.finish();
            if !tail.trim().is_empty() {
                leading.push_str(&tail);
                visible = true;
                send_delta(
                    &services,
                    scope,
                    &mut sequence,
                    &mut timing,
                    &mut markdown,
                    &leading,
                    Instant::now(),
                );
            }
        }
        if attempts == 1
            && !visible
            && !cancel.is_cancelled()
            && result
                .as_ref()
                .err()
                .is_some_and(GenerateError::can_retry_technical)
        {
            let error = result.as_ref().unwrap_err();
            let delay = if error.http_status == Some(429) {
                750
            } else {
                150
            };
            tracing::info!(session_id = %scope.session_id, generation_id = %scope.generation_id,
                reason = ?error.reason, http_status = ?error.http_status, usage = ?error.usage,
                delay_ms = delay, "Retrying technical transport before answer text");
            tokio::select! {
                _ = cancel.cancelled() => break result,
                _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
            }
            overlap = continuation::Overlap::new(&prior);
            continue;
        }
        break result;
    };

    timing.completed_ms = Some(technical_clock());
    let result = if result.is_ok() && markdown.len() == prior.len() && !prior.is_empty() {
        Err(GenerateError::non_retryable(
            "The continuation repeated the existing answer without adding text.",
        )
        .because(TerminationReason::EmptyOutput))
    } else {
        result
    };
    if cancel.is_cancelled() {
        let terminal = Terminal::cancelled(
            lifecycle
                .cancellation_reason
                .get()
                .copied()
                .unwrap_or("cancelled"),
            attempts,
        );
        lifecycle.terminal(terminal, Some(&timing));
        emit(
            &services,
            scope,
            sequence + 1,
            technical_clock(),
            AnswerUpdate::Cancelled {
                timing: &timing,
                model: &model.name,
                termination: terminal,
            },
        );
        return None;
    }
    match result {
        Ok(metrics) => {
            let terminal = Terminal {
                reason: TerminationReason::Completed,
                usage: TokenUsage {
                    input_tokens: metrics.input_tokens,
                    output_tokens: metrics.output_tokens,
                    reasoning_tokens: metrics.reasoning_tokens,
                },
                http_status: None,
                incomplete_reason: None,
                cancellation_reason: None,
                attempts,
            };
            lifecycle.terminal(terminal, Some(&timing));
            emit(
                &services,
                scope,
                sequence + 1,
                technical_clock(),
                AnswerUpdate::Complete {
                    timing: &timing,
                    model: &model.name,
                    termination: terminal,
                },
            );
            None
        }
        Err(error) => {
            let terminal = Terminal::from_error(&error, attempts);
            let can_continue = !markdown.trim().is_empty()
                && markdown.len() < MAX_RECOVERY_BYTES
                && error.can_continue_technical();
            lifecycle.terminal(terminal, Some(&timing));
            emit(
                &services,
                scope,
                sequence + 1,
                technical_clock(),
                AnswerUpdate::Error {
                    message: &error.to_string(),
                    timing: &timing,
                    model: &model.name,
                    termination: terminal,
                    can_continue,
                },
            );
            can_continue.then_some(Recovery {
                generation_id: scope.generation_id,
                question_id: scope.question_id,
                markdown,
            })
        }
    }
}

fn send_delta(
    services: &AnswerServices,
    scope: Scope,
    sequence: &mut u64,
    timing: &mut Timing,
    markdown: &mut String,
    delta: &str,
    at: Instant,
) {
    if delta.is_empty() {
        return;
    }
    *sequence += 1;
    let emitted_at = technical_clock();
    timing.first_emitted_ms.get_or_insert(emitted_at);
    if timing.first_text_delta_ms.is_none() && !delta.trim().is_empty() {
        timing.first_text_delta_ms = Some(clock_ms(at));
        timing.first_useful_emitted_ms = Some(emitted_at);
    }
    if markdown.len() < MAX_RECOVERY_BYTES {
        markdown.push_str(delta);
    }
    emit(
        services,
        scope,
        *sequence,
        emitted_at,
        AnswerUpdate::Delta { delta },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utterance(source: AudioSource, text: &str, completed_at: Instant) -> CompletedUtterance {
        CompletedUtterance {
            id: Uuid::new_v4().to_string(),
            text: text.into(),
            source,
            capture_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            segment_ids: vec![Uuid::new_v4()],
            boundary_reason: BoundaryReason::SpeechFinal,
            audio_timing: None,
            final_received_at: completed_at,
            speech_end_estimate: None,
            completed_at,
            completed_at_unix_ms: 0,
            display_generation: 7,
        }
    }

    fn config(question_source: QuestionSource) -> Capture {
        Capture {
            id: Uuid::nil(),
            question_source,
            continuation: Duration::from_secs(4),
            pending_retention: Duration::from_secs(15),
            depth: ReplyLength::Balanced,
        }
    }

    #[test]
    fn automatic_question_sources_select_the_matching_capture() {
        let now = Instant::now();
        for (choice, system, microphone) in [
            (QuestionSource::System, true, false),
            (QuestionSource::Microphone, false, true),
            (QuestionSource::Both, true, true),
        ] {
            let mut conversation = Conversation::default();
            assert_eq!(
                conversation
                    .observe(
                        utterance(AudioSource::System, "What is a neural network?", now),
                        config(choice)
                    )
                    .is_some(),
                system
            );
            assert_eq!(
                conversation
                    .observe(
                        utterance(AudioSource::Microphone, "What is a gradient?", now),
                        config(choice)
                    )
                    .is_some(),
                microphone
            );
            assert_eq!(conversation.history.len(), 2);
        }
    }

    #[test]
    fn completed_question_commits_promptly_and_a_dangling_fragment_waits_for_more_words() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        let capture = config(QuestionSource::System);
        let immediate = conversation
            .observe(
                utterance(AudioSource::System, "What is a neural network?", now),
                capture,
            )
            .unwrap();
        assert_eq!(immediate.question.text, "What is a neural network?");
        assert!(conversation
            .observe(utterance(AudioSource::System, "What is a", now), capture)
            .is_none());
        let next = conversation
            .observe(
                utterance(
                    AudioSource::System,
                    "feedforward model?",
                    now + Duration::from_secs(1),
                ),
                capture,
            )
            .unwrap();
        assert_eq!(next.question.text, "What is a feedforward model?");
    }

    #[test]
    fn nearby_follow_up_revises_the_question_but_a_new_question_has_its_own_id() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        let capture = config(QuestionSource::System);
        let first = conversation
            .observe(
                utterance(AudioSource::System, "Explain backpressure.", now),
                capture,
            )
            .unwrap();
        let revised = conversation
            .observe(
                utterance(
                    AudioSource::System,
                    "And how would you measure it?",
                    now + Duration::from_secs(1),
                ),
                capture,
            )
            .unwrap();
        assert_eq!(first.question.id, revised.question.id);
        assert!(revised.revision > first.revision);
        let next = conversation
            .observe(
                utterance(
                    AudioSource::System,
                    "Why use a database?",
                    now + Duration::from_secs(2),
                ),
                capture,
            )
            .unwrap();
        assert_ne!(revised.question.id, next.question.id);
    }

    #[test]
    fn distributed_training_fixture_holds_across_two_provider_boundaries() {
        let start = Instant::now();
        let capture = config(QuestionSource::System);
        let mut conversation = Conversation::default();
        let mut expected_ids = Vec::new();
        for (index, fragment) in [
            "Explain how distributed data",
            "parallel training",
            "works with multiple GPUs.",
        ]
        .into_iter()
        .enumerate()
        {
            let turn = utterance(
                AudioSource::System,
                fragment,
                start + Duration::from_secs(index as u64 * 8),
            );
            expected_ids.extend_from_slice(&turn.segment_ids);
            let result = conversation.observe(turn, capture);
            if index < 2 {
                assert!(result.is_none(), "Premature commitment at {fragment}");
            } else {
                let request = result.expect("Complete question commits");
                assert_eq!(
                    request.question.text,
                    "Explain how distributed data parallel training works with multiple GPUs."
                );
                assert_eq!(request.question.assembly.segment_ids, expected_ids);
            }
        }
    }

    #[test]
    fn distributed_training_commits_once_after_pauses_on_both_boundary_paths() {
        let start = Instant::now();
        let capture = config(QuestionSource::System);
        for reason in [
            BoundaryReason::SpeechFinal,
            BoundaryReason::LocalSilenceTimeout,
        ] {
            for pause in [300, 1_000, 3_000, 5_750, 8_000, 12_000] {
                let mut conversation = Conversation::default();
                let mut head =
                    utterance(AudioSource::System, "Explain how distributed data", start);
                let mut tail = utterance(
                    AudioSource::System,
                    "parallel training works.",
                    start + Duration::from_millis(pause),
                );
                head.boundary_reason = reason;
                tail.boundary_reason = reason;
                if reason == BoundaryReason::LocalSilenceTimeout {
                    head.final_received_at -= Duration::from_millis(650);
                    tail.final_received_at -= Duration::from_millis(650);
                }
                let requests_before_tail = conversation.observe(head.clone(), capture);
                assert!(requests_before_tail.is_none(), "{reason:?}, {pause} ms");
                let pending_id = conversation.pending[0].as_ref().unwrap().id;
                let deadline = start + capture.pending_retention;
                assert_eq!(conversation.pending_deadline(), Some(deadline));
                conversation.expire_pending(tail.completed_at);
                let answer = conversation
                    .observe(tail.clone(), capture)
                    .expect("compatible tail commits immediately on receipt");
                assert_eq!(
                    answer.question.text,
                    "Explain how distributed data parallel training works."
                );
                assert_eq!(answer.question.id, pending_id);
                assert_eq!(answer.revision, 1, "a single launchable request");
                assert_eq!(answer.question.assembly.source, Some(head.source));
                assert_eq!(answer.question.assembly.capture_id, Some(capture.id));
                assert_eq!(
                    answer.question.assembly.connection_id,
                    Some(head.connection_id)
                );
                assert_eq!(
                    answer.question.assembly.utterance_ids,
                    [head.id, tail.id.clone()]
                );
                assert_eq!(
                    answer.question.assembly.segment_ids,
                    [head.segment_ids[0], tail.segment_ids[0]]
                );
                assert_eq!(answer.question.assembly.boundaries, [reason, reason]);
                assert!(conversation.observe(tail, capture).is_none());
                assert!(conversation.pending_deadline().is_none());
            }
        }
    }

    #[test]
    fn pending_question_ignores_unrelated_context_and_accepts_a_compatible_correction() {
        let start = Instant::now();
        let capture = config(QuestionSource::System);
        let mut conversation = Conversation::default();
        let head = utterance(AudioSource::System, "Explain how distributed data", start);
        assert!(conversation.observe(head.clone(), capture).is_none());
        let mut replay = head.clone();
        replay.completed_at += Duration::from_secs(2);
        assert!(conversation.observe(replay.clone(), capture).is_none());
        replay.id = Uuid::new_v4().to_string();
        replay.segment_ids = vec![Uuid::new_v4()];
        assert!(conversation.observe(replay, capture).is_none());
        for (offset, context) in [
            (3, "The deployment is complete."),
            (4, "Parallel parking is tricky."),
        ] {
            assert!(conversation
                .observe(
                    utterance(
                        AudioSource::System,
                        context,
                        start + Duration::from_secs(offset)
                    ),
                    capture
                )
                .is_none());
        }
        assert_eq!(
            conversation.pending_deadline(),
            Some(start + capture.pending_retention)
        );
        let tail = utterance(
            AudioSource::System,
            "I mean, distributed data parallel training works.",
            start + Duration::from_secs(8),
        );
        let answer = conversation.observe(tail.clone(), capture).unwrap();
        assert_eq!(
            answer.question.text,
            "Explain how distributed data parallel training works."
        );
        assert_eq!(
            answer.question.assembly.segment_ids,
            [head.segment_ids[0], tail.segment_ids[0]]
        );
    }

    #[test]
    fn independent_questions_commit_on_their_boundary_even_with_pending_speech() {
        let start = Instant::now();
        let capture = config(QuestionSource::System);
        for question in [
            "What is a neural network?",
            "What about its space complexity?",
            "Explain backpropagation.",
        ] {
            let mut conversation = Conversation::default();
            assert!(conversation
                .observe(
                    utterance(AudioSource::System, "Explain how distributed data", start),
                    capture
                )
                .is_none());
            let pending = conversation.pending[0].as_ref().unwrap().id;
            let mut independent = utterance(
                AudioSource::System,
                question,
                start + Duration::from_secs(1),
            );
            independent.boundary_reason = BoundaryReason::AdaptiveCompleteness;
            let answer = conversation
                .observe(independent.clone(), capture)
                .expect("synchronous commitment");
            assert_eq!(answer.question.text, question);
            assert_ne!(answer.question.id, pending);
            assert_eq!(answer.question.assembly.utterance_ids, [independent.id]);
            assert!(conversation.pending_deadline().is_none());
        }
    }

    #[test]
    fn independent_unfinished_question_replaces_pending_on_its_own_source() {
        let start = Instant::now();
        let capture = config(QuestionSource::Both);
        let mut conversation = Conversation::default();
        let head = utterance(AudioSource::System, "Explain how distributed data", start);
        assert!(conversation.observe(head, capture).is_none());
        let pending_id = conversation.pending[0].as_ref().unwrap().id;
        let other_source = utterance(
            AudioSource::Microphone,
            "parallel training works.",
            start + Duration::from_secs(1),
        );
        assert!(conversation.observe(other_source, capture).is_none());
        assert_eq!(conversation.pending[0].as_ref().unwrap().id, pending_id);
        let replacement = utterance(
            AudioSource::System,
            "How would you implement an",
            start + Duration::from_secs(2),
        );
        assert!(conversation.observe(replacement.clone(), capture).is_none());
        let tail = utterance(
            AudioSource::System,
            "LRU cache in Python?",
            start + Duration::from_secs(9),
        );
        let answer = conversation.observe(tail.clone(), capture).unwrap();
        assert_eq!(
            answer.question.text,
            "How would you implement an LRU cache in Python?"
        );
        assert_ne!(answer.question.id, pending_id);
        assert_eq!(
            answer.question.assembly.utterance_ids,
            [replacement.id, tail.id]
        );
        assert_eq!(answer.revision, 1);
    }

    #[test]
    fn pending_question_cannot_cross_expiry_display_reset_capture_or_connection() {
        let start = Instant::now();
        let capture = config(QuestionSource::System);
        for reset in [
            "expiry_on_turn",
            "expiry_on_timer",
            "clear",
            "capture",
            "connection",
            "connection_closed",
            "source",
        ] {
            let mut conversation = Conversation::default();
            let mut tail = utterance(
                AudioSource::System,
                "parallel training works.",
                start + Duration::from_secs(5),
            );
            let mut active = capture;
            let mut head = utterance(AudioSource::System, "Explain how distributed data", start);
            head.boundary_reason = BoundaryReason::UtteranceEnd;
            assert!(conversation.observe(head, capture).is_none());
            match reset {
                "expiry_on_turn" => tail.completed_at = start + capture.pending_retention,
                "expiry_on_timer" => {
                    tail.completed_at = start + capture.pending_retention;
                    conversation.expire_pending(tail.completed_at);
                    assert!(conversation.pending_deadline().is_none());
                }
                "clear" => conversation.reset("display_generation_changed"),
                "capture" => {
                    active.id = Uuid::new_v4();
                    tail.capture_id = active.id;
                }
                "connection" => tail.connection_id = Uuid::new_v4(),
                "connection_closed" => {
                    let mut close = utterance(
                        AudioSource::System,
                        "parallel training",
                        start + Duration::from_secs(4),
                    );
                    close.boundary_reason = BoundaryReason::ConnectionClosed;
                    assert!(conversation.observe(close, capture).is_none());
                }
                "source" => active.question_source = QuestionSource::Microphone,
                _ => unreachable!(),
            }
            assert!(conversation.observe(tail, active).is_none(), "{reset}");
            assert!(conversation.pending_deadline().is_none(), "{reset}");
            assert_eq!(conversation.revision, 0);
        }
    }

    #[test]
    fn lru_replay_extends_the_started_generation_and_preserves_every_segment() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        let capture = config(QuestionSource::System);
        let head = utterance(AudioSource::System, "Implement an LRU cache", now);
        let first = conversation.observe(head.clone(), capture).unwrap();
        assert!(conversation.observe(head, capture).is_none());
        let suffix = utterance(
            AudioSource::System,
            "in Python with constant time operations?",
            now + Duration::from_millis(1750),
        );
        let continued = conversation.observe(suffix.clone(), capture).unwrap();
        assert_eq!(continued.question.id, first.question.id);
        assert_eq!(continued.revision, first.revision + 1);
        assert_eq!(
            continued.question.text,
            "Implement an LRU cache in Python with constant time operations?"
        );
        assert_eq!(continued.question.assembly.segment_ids.len(), 2);
        assert_eq!(
            continued.question.assembly.segment_ids[1],
            suffix.segment_ids[0]
        );
        assert_eq!(continued.question.assembly.decision, "question_extension");
        let follow_up = conversation
            .observe(
                utterance(
                    AudioSource::System,
                    "What about its space complexity?",
                    now + Duration::from_secs(2),
                ),
                capture,
            )
            .unwrap();
        assert_ne!(follow_up.question.id, first.question.id);
        assert_eq!(follow_up.question.text, "What about its space complexity?");
    }

    #[test]
    fn suffixes_do_not_bridge_new_connections_or_expired_fragments() {
        let now = Instant::now();
        let mut conversation = Conversation::default();
        let capture = config(QuestionSource::System);
        conversation
            .observe(
                utterance(AudioSource::System, "Implement an LRU cache", now),
                capture,
            )
            .unwrap();
        let mut suffix = utterance(
            AudioSource::System,
            "in Python?",
            now + Duration::from_secs(1),
        );
        suffix.connection_id = Uuid::new_v4();
        assert!(conversation.observe(suffix, capture).is_none());
        assert!(conversation
            .observe(
                utterance(AudioSource::System, "How would you implement an", now),
                capture
            )
            .is_none());
        let later = conversation
            .observe(
                utterance(
                    AudioSource::System,
                    "What is a neural network?",
                    now + Duration::from_secs(5),
                ),
                capture,
            )
            .unwrap();
        assert_eq!(later.question.text, "What is a neural network?");
    }

    #[test]
    fn dropping_a_superseded_generation_records_only_one_terminal_outcome() {
        let scope = Scope {
            session_id: Uuid::new_v4(),
            display_generation: 1,
            question_id: Uuid::new_v4(),
            revision: 1,
            generation_id: Uuid::new_v4(),
        };
        let request = Conversation::default().manual("What is a neural network?".into());
        let lifecycle = Arc::new(Lifecycle::start(scope, "system", request.question.assembly));
        let cancellation = CancellationToken::new();
        let running = Running {
            scope,
            cancel: cancellation.clone(),
            lifecycle: lifecycle.clone(),
            future: Box::pin(std::future::pending()),
        };
        running.cancel("superseded_question");
        assert!(cancellation.is_cancelled());
        drop(running);
        assert_eq!(
            lifecycle.cancellation_reason.get().copied(),
            Some("superseded_question")
        );
        assert!(!lifecycle.terminal(Terminal::cancelled("worker_shutdown", 0), None));
    }

    #[test]
    fn statements_are_context_only_but_a_manual_question_always_commits() {
        let mut conversation = Conversation::default();
        for _ in 0..20 {
            assert!(conversation
                .observe(
                    utterance(
                        AudioSource::System,
                        "The deployment is complete.",
                        Instant::now()
                    ),
                    config(QuestionSource::System)
                )
                .is_none());
        }
        assert_eq!(conversation.history.len(), MAX_HISTORY_TURNS);
        assert_eq!(
            conversation.manual("Network basics".into()).question.text,
            "Network basics"
        );
    }
}

use crate::credentials::{CredentialStatus, Provider};
use crate::{commands::ListeningStatus, openai::models::UserSettings};
use std::{
    collections::VecDeque,
    sync::{atomic::AtomicBool, Arc},
};
use tokio::sync::{watch, Mutex};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationStatus {
    pub deepgram_available: bool,
    pub openai_available: bool,
    pub deepgram_credential: CredentialStatus,
    pub openai_credential: CredentialStatus,
}

impl ConfigurationStatus {
    pub fn read() -> Self {
        let deepgram_credential = Provider::Deepgram.status();
        let openai_credential = Provider::OpenAi.status();
        Self {
            deepgram_available: deepgram_credential.available(),
            openai_available: openai_credential.available(),
            deepgram_credential,
            openai_credential,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationTurn {
    pub id: String,
    pub speaker: String,
    pub spanish: String,
    pub english: Option<String>,
    pub created_at: u64,
}

pub struct AppState {
    pub status: Mutex<ListeningStatus>,
    pub settings: Mutex<UserSettings>,
    /// Keep what the remote speaker said separate from facts the user has confirmed.
    pub remote_conversation: Mutex<VecDeque<ConversationTurn>>,
    pub confirmed_user_turns: Mutex<VecDeque<ConversationTurn>>,
    pub capture: Mutex<Option<CaptureSession>>,
    pub capture_tasks: TaskTracker,
    pub quitting: AtomicBool,
    pub remote_requests: Mutex<RemoteRequestState>,
    /// The single authoritative display/listening-session generation.  Clear
    /// advances it once and notifies every long-lived pipeline task so it can
    /// discard task-local state without restarting capture.
    pub generation_updates: watch::Sender<u64>,
}

impl AppState {
    pub fn new() -> Arc<Self> {
        let _ = dotenvy::dotenv();
        let (generation_updates, _) = watch::channel(0);
        Arc::new(Self {
            status: Mutex::new(ListeningStatus::Idle),
            settings: Mutex::new(UserSettings::default()),
            remote_conversation: Mutex::new(VecDeque::new()),
            confirmed_user_turns: Mutex::new(VecDeque::new()),
            capture: Mutex::new(None),
            capture_tasks: TaskTracker::new(),
            quitting: AtomicBool::new(false),
            remote_requests: Mutex::new(RemoteRequestState::default()),
            generation_updates,
        })
    }
}

pub struct CaptureSession {
    pub id: Uuid,
    pub cancel: CancellationToken,
    pub diagnostic: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn clearing_conversation_memory_does_not_change_personal_context() {
        let state = AppState::new();
        state.settings.lock().await.personal_context.city_or_region = "San Diego".into();
        state.remote_conversation.lock().await.clear();
        state.confirmed_user_turns.lock().await.clear();
        assert_eq!(
            state.settings.lock().await.personal_context.city_or_region,
            "San Diego"
        );
    }
}

/// Display revisions are independent from speech capture cancellation.  They make
/// a late HTTP chunk harmless after continued speech or Clear.
#[derive(Debug, Default)]
pub struct RemoteRequestState {
    pub next_revision: u64,
    pub display_generation: u64,
    pub active: Option<ActiveRemoteRequest>,
    /// This outlives a single OpenAI request.  Deepgram may finalize a dependent
    /// follow-up after the first question has already begun generating.
    pub active_logical_question: Option<ActiveLogicalQuestion>,
}

/// A remote question can consist of several finalized Deepgram segments.  It
/// deliberately lives outside the 300 ms debounce buffer and outside the
/// in-flight request so a completed/cancelled request cannot lose its parent.
#[derive(Debug, Clone)]
pub struct ActiveLogicalQuestion {
    pub id: Uuid,
    /// Semantic segments are used to form the logical question passed to
    /// OpenAI. Their raw counterparts remain available for diagnostics.
    pub segments: Vec<String>,
    pub raw_segments: Vec<String>,
    pub combined_text: String,
    pub first_completed_at_ms: i64,
    pub last_completed_at_ms: i64,
    pub latest_request_revision: Option<u64>,
    pub finalized: bool,
}

#[derive(Debug)]
pub struct ActiveRemoteRequest {
    pub revision: u64,
    pub display_generation: u64,
    pub cancellation: CancellationToken,
}

#[derive(Debug, Clone)]
pub struct RequestScope {
    pub revision: u64,
    pub display_generation: u64,
    pub cancellation: CancellationToken,
}

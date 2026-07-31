use crate::{commands::ListeningStatus, openai::models::UserSettings};
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationStatus {
    pub deepgram_available: bool,
    pub openai_available: bool,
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
    pub conversation: Mutex<VecDeque<ConversationTurn>>,
    pub cancellation: Mutex<Option<CancellationToken>>,
    pub configuration: ConfigurationStatus,
}

impl AppState {
    pub fn new() -> Arc<Self> {
        let _ = dotenvy::dotenv();
        Arc::new(Self {
            status: Mutex::new(ListeningStatus::Idle),
            settings: Mutex::new(UserSettings::default()),
            conversation: Mutex::new(VecDeque::new()),
            cancellation: Mutex::new(None),
            configuration: ConfigurationStatus {
                deepgram_available: std::env::var("DEEPGRAM_API_KEY")
                    .is_ok_and(|v| !v.trim().is_empty()),
                openai_available: std::env::var("OPENAI_API_KEY")
                    .is_ok_and(|v| !v.trim().is_empty()),
            },
        })
    }
}

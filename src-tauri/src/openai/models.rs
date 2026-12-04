#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantResult {
    pub source_spanish: String,
    pub english_translation: String,
    pub suggested_reply_spanish: String,
    pub suggested_reply_english: String,
    #[serde(default)]
    pub key_ideas: Vec<String>,
    pub needs_user_information: bool,
    pub question_for_user: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSettings {
    #[serde(default)]
    pub personal_context: PersonalContext,
    /// Retained only so existing local settings files can be migrated safely.
    #[serde(default)]
    pub known_facts: String,
    #[serde(default)]
    pub mode: AssistantMode,
    pub tone: Tone,
    #[serde(default)]
    pub reply_length: ReplyLength,
    pub spanish_variant: SpanishVariant,
    #[serde(default = "default_endpointing_ms")]
    pub endpointing_ms: u32,
    #[serde(default = "default_utterance_end_ms")]
    pub utterance_end_ms: u32,
    #[serde(default = "default_enabled")]
    pub always_on_top: bool,
    #[serde(default = "default_enabled")]
    pub show_in_taskbar: bool,
    #[serde(default = "default_enabled")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub technical: TechnicalSettings,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TechnicalSettings {
    pub question_source: QuestionSource,
    pub endpointing_ms: u32,
    pub fallback_ms: u32,
    pub continuation_ms: u32,
    pub pending_retention_ms: u32,
    pub answer_depth: ReplyLength,
}

impl Default for TechnicalSettings {
    fn default() -> Self {
        Self {
            question_source: QuestionSource::System,
            endpointing_ms: 300,
            fallback_ms: 650,
            continuation_ms: 4_000,
            pending_retention_ms: 15_000,
            answer_depth: ReplyLength::Balanced,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionSource {
    #[default]
    System,
    Microphone,
    Both,
}
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalContext {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub city_or_region: String,
    #[serde(default)]
    pub field_of_study: String,
    #[serde(default)]
    pub job_or_career_goal: String,
    #[serde(default)]
    pub dietary_preferences: String,
    #[serde(default)]
    pub hobbies: String,
    #[serde(default)]
    pub family_or_pets: String,
    #[serde(default)]
    pub exercise_habits: String,
    #[serde(default)]
    pub travel_experiences: String,
    #[serde(default)]
    pub future_goals: String,
    #[serde(default)]
    pub spanish_level: String,
    #[serde(default)]
    pub other_facts: String,
    #[serde(default)]
    pub free_form: String,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssistantMode {
    Conversation,
    Interview,
    LongForm,
}
impl Default for AssistantMode {
    fn default() -> Self {
        Self::Interview
    }
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Casual,
    Neutral,
    Professional,
}
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyLength {
    #[serde(alias = "very_short")]
    Brief,
    #[serde(alias = "short", alias = "medium")]
    Balanced,
    Detailed,
}
impl Default for ReplyLength {
    fn default() -> Self {
        Self::Balanced
    }
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanishVariant {
    NeutralLatam,
    Mexican,
    Spain,
}
impl Default for UserSettings {
    fn default() -> Self {
        Self {
            personal_context: PersonalContext::default(),
            known_facts: String::new(),
            mode: AssistantMode::Interview,
            tone: Tone::Neutral,
            reply_length: ReplyLength::Balanced,
            spanish_variant: SpanishVariant::NeutralLatam,
            endpointing_ms: 500,
            utterance_end_ms: 1000,
            always_on_top: true,
            show_in_taskbar: true,
            minimize_to_tray: true,
            technical: TechnicalSettings::default(),
        }
    }
}
fn default_endpointing_ms() -> u32 {
    500
}
fn default_utterance_end_ms() -> u32 {
    1000
}
fn default_enabled() -> bool {
    true
}

/// The exact Structured Outputs payload requested from the Responses API.
///
/// Keep these serde names in lockstep with `openai::client::schema`.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct StructuredAssistantResult {
    pub english_translation: String,
    pub suggested_reply_spanish: String,
    pub suggested_reply_english: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ResponsesApiResponse {
    pub status: Option<String>,
    #[serde(default)]
    pub incomplete_details: Option<serde_json::Value>,
    #[serde(default)]
    pub output: Vec<OutputItem>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct OutputItem {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Vec<ContentItem>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ContentItem {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub refusal: Option<String>,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn assistant_result_deserializes() {
        let result: AssistantResult = serde_json::from_str(r#"{"sourceSpanish":"hola","englishTranslation":"hello","suggestedReplySpanish":"Hola","suggestedReplyEnglish":"Hello","needsUserInformation":false,"questionForUser":null}"#).unwrap();
        assert_eq!(result.english_translation, "hello");
    }
    #[test]
    fn settings_round_trip() {
        let value = serde_json::to_string(&UserSettings::default()).unwrap();
        let parsed: UserSettings = serde_json::from_str(&value).unwrap();
        assert_eq!(parsed.endpointing_ms, 500);
        assert_eq!(parsed.technical.pending_retention_ms, 15_000);
    }

    #[test]
    fn legacy_technical_settings_keep_their_extension_window() {
        let parsed: TechnicalSettings = serde_json::from_str(r#"{"continuationMs":3000}"#).unwrap();
        assert_eq!(parsed.continuation_ms, 3_000);
        assert_eq!(parsed.pending_retention_ms, 15_000);
        let custom: TechnicalSettings =
            serde_json::from_str(r#"{"pendingRetentionMs":8000}"#).unwrap();
        assert_eq!(custom.pending_retention_ms, 8_000);
        assert_eq!(custom.continuation_ms, 4_000);
    }

    #[test]
    fn structured_assistant_result_deserializes_exact_schema() {
        let result: StructuredAssistantResult = serde_json::from_str(
            r#"{"english_translation":"hello","suggested_reply_spanish":"Hola","suggested_reply_english":"Hello"}"#,
        )
        .unwrap();
        assert_eq!(result.suggested_reply_spanish, "Hola");
    }
}

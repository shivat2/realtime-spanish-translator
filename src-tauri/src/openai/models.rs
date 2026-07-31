#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantResult {
    pub source_spanish: String,
    pub english_translation: String,
    pub suggested_reply_spanish: String,
    pub suggested_reply_english: String,
    pub needs_user_information: bool,
    pub question_for_user: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSettings {
    pub known_facts: String,
    pub tone: Tone,
    pub reply_length: ReplyLength,
    pub spanish_variant: SpanishVariant,
    pub endpointing_ms: u32,
    pub utterance_end_ms: u32,
    pub always_on_top: bool,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Casual,
    Neutral,
    Professional,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyLength {
    VeryShort,
    Short,
    Medium,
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
            known_facts: String::new(),
            tone: Tone::Neutral,
            reply_length: ReplyLength::Short,
            spanish_variant: SpanishVariant::NeutralLatam,
            endpointing_ms: 500,
            utterance_end_ms: 1000,
            always_on_top: true,
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ResponsesApiResponse {
    pub output: Vec<OutputItem>,
}
#[derive(Debug, Clone, serde::Deserialize)]
pub struct OutputItem {
    #[serde(default)]
    pub content: Vec<ContentItem>,
}
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ContentItem {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub text: String,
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
    }
}

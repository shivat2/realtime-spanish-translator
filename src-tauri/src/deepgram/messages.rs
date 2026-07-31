#[derive(Debug, serde::Deserialize)]
#[serde(tag = "type")]
pub enum DeepgramMessage {
    Results {
        channel: Channel,
        is_final: bool,
        speech_final: bool,
        start: f64,
        duration: f64,
    },
    SpeechStarted {},
    UtteranceEnd {},
    Metadata {},
    Error {
        description: Option<String>,
    },
    #[serde(other)]
    Unknown,
}
#[derive(Debug, serde::Deserialize)]
pub struct Channel {
    pub alternatives: Vec<Alternative>,
}
#[derive(Debug, serde::Deserialize)]
pub struct Alternative {
    pub transcript: String,
}

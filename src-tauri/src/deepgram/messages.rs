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
    UtteranceEnd {
        #[serde(default)]
        last_word_end: Option<f64>,
    },
    Metadata {},
    Error {},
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
    #[serde(default)]
    pub words: Vec<Word>,
}

#[derive(Debug, serde::Deserialize)]
pub struct Word {
    #[serde(default)]
    pub start: Option<f64>,
    pub end: f64,
    #[serde(default)]
    pub word: String,
    #[serde(default)]
    pub punctuated_word: Option<String>,
}

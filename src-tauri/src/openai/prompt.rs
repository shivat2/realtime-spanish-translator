use crate::{
    app_state::ConversationTurn,
    openai::models::{ReplyLength, SpanishVariant, Tone, UserSettings},
};

pub const INSTRUCTIONS: &str = "You are a live Spanish conversation assistant. Translate the latest completed Spanish utterance into natural English. Then suggest one concise, natural Spanish response the user could say aloud using supplied conversation context. Never invent personal facts, experiences, relationships, qualifications, opinions, commitments, availability, dates, preferences, or biographical details. Use only Known user facts and confirmed User turns. If unknown personal information is required, set needsUserInformation true and questionForUser to a brief English question. Keep Spanish easy to read aloud. Return only the schema data.";
pub fn input(
    source: &str,
    turns: &[ConversationTurn],
    settings: &UserSettings,
    variation: &str,
) -> String {
    let recent = turns
        .iter()
        .rev()
        .take(6)
        .rev()
        .map(|t| {
            format!(
                "{}: {}",
                if t.speaker == "user" {
                    "User"
                } else {
                    "Remote"
                },
                t.spanish
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("Latest remote utterance:\n{source}\n\nRecent confirmed context:\n{recent}\n\nKnown user facts:\n{}\n\nTone: {}\nReply length: {}\nSpanish variant: {}\nWording direction: {variation}", settings.known_facts, tone(&settings.tone), length(&settings.reply_length), variant(&settings.spanish_variant))
}
fn tone(value: &Tone) -> &'static str {
    match value {
        Tone::Casual => "casual",
        Tone::Neutral => "neutral",
        Tone::Professional => "professional",
    }
}
fn length(value: &ReplyLength) -> &'static str {
    match value {
        ReplyLength::VeryShort => "very short",
        ReplyLength::Short => "short",
        ReplyLength::Medium => "medium",
    }
}
fn variant(value: &SpanishVariant) -> &'static str {
    match value {
        SpanishVariant::NeutralLatam => "neutral Latin American",
        SpanishVariant::Mexican => "Mexican",
        SpanishVariant::Spain => "Spain",
    }
}

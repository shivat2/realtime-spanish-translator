use super::{
    models::{AssistantResult, ResponsesApiResponse, UserSettings},
    prompt,
};
use crate::app_state::ConversationTurn;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;
use std::time::Duration;

pub async fn generate(
    source: &str,
    turns: &[ConversationTurn],
    settings: &UserSettings,
    variation: &str,
) -> Result<AssistantResult> {
    let key = std::env::var("OPENAI_API_KEY")
        .context("OPENAI_API_KEY is missing. Add it to your local .env file.")?;
    let model = std::env::var("OPENAI_MODEL").unwrap_or_else(|_| "gpt-5.6-luna".into());
    let body = json!({ "model": model, "instructions": prompt::INSTRUCTIONS, "input": prompt::input(source, turns, settings, variation), "reasoning": { "effort": "none" }, "text": { "format": { "type": "json_schema", "name": "assistant_result", "strict": true, "schema": schema() } } });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()?;
    let started = std::time::Instant::now();
    let response = client
        .post("https://api.openai.com/v1/responses")
        .bearer_auth(key)
        .json(&body)
        .send()
        .await
        .context("OpenAI network request failed")?;
    let status = response.status();
    let raw = response
        .text()
        .await
        .context("Could not read OpenAI response")?;
    tracing::info!(elapsed_ms = started.elapsed().as_millis(), status = %status, "OpenAI Responses request completed");
    if !status.is_success() {
        bail!("OpenAI request failed ({status}): {}", safe_error(&raw));
    }
    parse_result(&raw).or_else(|error| {
        tracing::warn!(%error, "OpenAI structured response could not be parsed");
        Err(error)
    })
}

fn parse_result(raw: &str) -> Result<AssistantResult> {
    let response: ResponsesApiResponse =
        serde_json::from_str(raw).context("OpenAI returned an invalid Responses API payload")?;
    let text = response
        .output
        .into_iter()
        .flat_map(|item| item.content.into_iter())
        .find(|content| content.kind == "output_text")
        .map(|content| content.text)
        .ok_or_else(|| anyhow!("OpenAI did not return structured text output"))?;
    let result: AssistantResult =
        serde_json::from_str(&text).context("OpenAI returned invalid structured response JSON")?;
    if result.source_spanish.trim().is_empty()
        || result.english_translation.trim().is_empty()
        || result.suggested_reply_spanish.trim().is_empty()
        || result.suggested_reply_english.trim().is_empty()
    {
        bail!("OpenAI response omitted a required assistant field");
    }
    Ok(result)
}
fn safe_error(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "Unexpected API error".into())
}
fn schema() -> serde_json::Value {
    json!({ "type": "object", "additionalProperties": false, "properties": { "sourceSpanish": { "type": "string" }, "englishTranslation": { "type": "string" }, "suggestedReplySpanish": { "type": "string" }, "suggestedReplyEnglish": { "type": "string" }, "needsUserInformation": { "type": "boolean" }, "questionForUser": { "type": ["string", "null"] } }, "required": ["sourceSpanish", "englishTranslation", "suggestedReplySpanish", "suggestedReplyEnglish", "needsUserInformation", "questionForUser"] })
}

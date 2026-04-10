/// PostHog analytics integration.
///
/// Rust equivalent of ClickyAnalytics.swift — but with a critical difference:
/// this version NEVER uploads transcript text, response text, or raw error
/// messages to PostHog. Only event names, character counts, and categorical
/// error codes are sent. This fixes the PII leak identified in the macOS review.
use crate::config::ClickyConfig;
use reqwest::Client;
use serde_json::json;
use tracing::warn;

/// PostHog capture endpoint.
const POSTHOG_CAPTURE_URL: &str = "https://us.i.posthog.com/capture/";

/// Fire-and-forget PostHog event capture.
/// If analytics are disabled in config, this is a no-op.
pub fn track_event(config: &ClickyConfig, event_name: &str, properties: serde_json::Value) {
    let Some(project_key) = config.posthog_project_key.as_ref() else {
        return;
    };
    if project_key.is_empty() {
        return;
    }

    let project_key = project_key.clone();
    let event_name = event_name.to_string();

    tokio::spawn(async move {
        let client = Client::new();
        let payload = json!({
            "api_key": project_key,
            "event": event_name,
            "properties": properties,
            "distinct_id": "windows-app",
        });

        if let Err(error) = client
            .post(POSTHOG_CAPTURE_URL)
            .json(&payload)
            .send()
            .await
        {
            warn!("[analytics] Failed to send event: {error}");
        }
    });
}

/// Track that a user message was sent. Only sends character count, NOT the transcript.
pub fn track_user_message_sent(config: &ClickyConfig, character_count: usize) {
    track_event(
        config,
        "user_message_sent",
        json!({"character_count": character_count}),
    );
}

/// Track that an AI response was received. Only sends character count, NOT the response.
pub fn track_ai_response_received(config: &ClickyConfig, character_count: usize) {
    track_event(
        config,
        "ai_response_received",
        json!({"character_count": character_count}),
    );
}

/// Track a Claude API error. Only sends a category code, NOT the raw error string.
pub fn track_response_error(config: &ClickyConfig, error_category: &str) {
    track_event(
        config,
        "response_error",
        json!({"error_category": error_category}),
    );
}

/// Track a TTS error. Only sends a category code.
pub fn track_tts_error(config: &ClickyConfig, error_category: &str) {
    track_event(
        config,
        "tts_error",
        json!({"error_category": error_category}),
    );
}

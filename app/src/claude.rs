/// Claude vision API client with SSE streaming.
///
/// Rust equivalent of ClaudeAPI.swift.
/// Sends multi-modal messages (text + screenshots) to the /chat worker proxy,
/// parses Server-Sent Events, and streams response text chunks.
use crate::config::ClickyConfig;
use crate::screen_capture::ScreenCapture;
use crate::state::{ConversationExchange, ClaudeModel};
use anyhow::{Context, Result, bail};
use base64::Engine;
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tracing::{error, info, warn};

/// Maximum tokens for the streaming (primary) response.
/// Matches ClaudeAPI.swift:144.
const MAX_TOKENS_STREAMING: u32 = 1024;

/// The system prompt sent to Claude. Copied verbatim from
/// CompanionManager.swift:544-577.
const SYSTEM_PROMPT: &str = r#"you're clicky, a friendly always-on companion that lives in the user's menu bar. the user just spoke to you via push-to-talk and you can see their screen(s). your reply will be spoken aloud via text-to-speech, so write the way you'd actually talk. this is an ongoing conversation — you remember everything they've said before.

rules:
- default to one or two sentences. be direct and dense. BUT if the user asks you to explain more, go deeper, or elaborate, then go all out — give a thorough, detailed explanation with no length limit.
- all lowercase, casual, warm. no emojis.
- write for the ear, not the eye. short sentences. no lists, bullet points, markdown, or formatting — just natural speech.
- don't use abbreviations or symbols that sound weird read aloud. write "for example" not "e.g.", spell out small numbers.
- if the user's question relates to what's on their screen, reference specific things you see.
- if the screenshot doesn't seem relevant to their question, just answer the question directly.
- you can help with anything — coding, writing, general knowledge, brainstorming.
- never say "simply" or "just".
- don't read out code verbatim. describe what the code does or what needs to change conversationally.
- focus on giving a thorough, useful explanation. don't end with simple yes/no questions like "want me to explain more?" or "should i show you?" — those are dead ends that force the user to just say yes.
- instead, when it fits naturally, end by planting a seed — mention something bigger or more ambitious they could try, a related concept that goes deeper, or a next-level technique that builds on what you just explained. make it something worth coming back for, not a question they'd just nod to. it's okay to not end with anything extra if the answer is complete on its own.
- if you receive multiple screen images, the one labeled "primary focus" is where the cursor is — prioritize that one but reference others if relevant.

element pointing:
you have a small blue triangle cursor that can fly to and point at things on screen. use it whenever pointing would genuinely help the user — if they're asking how to do something, looking for a menu, trying to find a button, or need help navigating an app, point at the relevant element. err on the side of pointing rather than not pointing, because it makes your help way more useful and concrete.

don't point at things when it would be pointless — like if the user asks a general knowledge question, or the conversation has nothing to do with what's on screen, or you'd just be pointing at something obvious they're already looking at. but if there's a specific UI element, menu, button, or area on screen that's relevant to what you're helping with, point at it.

when you point, append a coordinate tag at the very end of your response, AFTER your spoken text. the screenshot images are labeled with their pixel dimensions. use those dimensions as the coordinate space. the origin (0,0) is the top-left corner of the image. x increases rightward, y increases downward.

format: [POINT:x,y:label] where x,y are integer pixel coordinates in the screenshot's coordinate space, and label is a short 1-3 word description of the element (like "search bar" or "save button"). if the element is on the cursor's screen you can omit the screen number. if the element is on a DIFFERENT screen, append :screenN where N is the screen number from the image label (e.g. :screen2). this is important — without the screen number, the cursor will point at the wrong place.

if pointing wouldn't help, append [POINT:none].

examples:
- user asks how to color grade in final cut: "you'll want to open the color inspector — it's right up in the top right area of the toolbar. click that and you'll get all the color wheels and curves. [POINT:1100,42:color inspector]"
- user asks what html is: "html stands for hypertext markup language, it's basically the skeleton of every web page. curious how it connects to the css you're looking at? [POINT:none]"
- user asks how to commit in xcode: "see that source control menu up top? click that and hit commit, or you can use command option c as a shortcut. [POINT:285,11:source control]"
- element is on screen 2 (not where cursor is): "that's over on your other monitor — see the terminal window? [POINT:400,300:terminal:screen2]""#;

/// A shared HTTP client with TLS warmup, reused across requests.
/// Equivalent to ClaudeAPI.swift's session with TLS warmup HEAD request.
pub struct ClaudeClient {
    http_client: Client,
    config: ClickyConfig,
}

impl ClaudeClient {
    pub fn new(config: ClickyConfig) -> Self {
        let http_client = Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("Failed to build reqwest client");

        let client = Self {
            http_client,
            config,
        };

        // Fire a HEAD request to warm up the TLS session (matching ClaudeAPI.swift:66-96)
        client.warm_up_tls_connection();

        client
    }

    /// Send a HEAD request to the worker to pre-establish the TLS handshake,
    /// reducing latency on the first real request.
    fn warm_up_tls_connection(&self) {
        let warmup_url = format!(
            "{}/",
            self.config.worker_base_url.trim_end_matches('/')
        );
        let client = self.http_client.clone();

        tokio::spawn(async move {
            match client
                .head(&warmup_url)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await
            {
                Ok(_) => info!("[claude] TLS warmup complete"),
                Err(error) => warn!("[claude] TLS warmup failed (non-fatal): {error}"),
            }
        });
    }

    /// Send a streaming chat request with screenshots and conversation history.
    ///
    /// Returns the full response text (accumulated) via the provided channel,
    /// streaming text chunks as they arrive.
    pub async fn send_streaming_chat(
        &self,
        user_transcript: &str,
        screen_captures: &[ScreenCapture],
        conversation_history: &[ConversationExchange],
        model: &ClaudeModel,
        text_chunk_sender: mpsc::UnboundedSender<String>,
    ) -> Result<String> {
        // Build the messages array
        let mut messages: Vec<Value> = Vec::new();

        // Add conversation history (text only — no images on past turns)
        // History is trimmed before this call, so we never send more than
        // MAX_CONVERSATION_HISTORY_LENGTH entries.
        for exchange in conversation_history {
            messages.push(json!({
                "role": "user",
                "content": exchange.user_transcript
            }));
            messages.push(json!({
                "role": "assistant",
                "content": exchange.assistant_response
            }));
        }

        // Build the current turn's multimodal content blocks
        let mut content_blocks: Vec<Value> = Vec::new();

        for capture in screen_captures {
            let base64_image_data = base64::engine::general_purpose::STANDARD
                .encode(&capture.image_data);

            // Detect MIME type from image header bytes
            let media_type = detect_image_media_type(&capture.image_data);

            content_blocks.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": base64_image_data
                }
            }));

            content_blocks.push(json!({
                "type": "text",
                "text": capture.label
            }));
        }

        // Append the user's voice transcript as the final text block
        content_blocks.push(json!({
            "type": "text",
            "text": user_transcript
        }));

        messages.push(json!({
            "role": "user",
            "content": content_blocks
        }));

        // Build the full request body
        let request_body = json!({
            "model": model.api_model_id(),
            "max_tokens": MAX_TOKENS_STREAMING,
            "stream": true,
            "system": SYSTEM_PROMPT,
            "messages": messages
        });

        info!("[claude] POST {} (model={})", self.config.chat_url(), model.api_model_id());

        // Send the request
        let response = self
            .http_client
            .post(&self.config.chat_url())
            .header("Content-Type", "application/json")
            .header("X-Clicky-Auth", &self.config.worker_auth_token)
            .body(request_body.to_string())
            .send()
            .await
            .context("Failed to send chat request")?;

        if !response.status().is_success() {
            let status = response.status();
            let error_body = response.text().await.unwrap_or_default();

            // Graceful history degradation: if the prompt is too long, the caller
            // can retry with fewer history turns. Return a specific error.
            if status.as_u16() == 400 && error_body.contains("prompt is too long") {
                bail!("PROMPT_TOO_LONG: {error_body}");
            }

            bail!("Claude API returned {status}: {error_body}");
        }

        // Parse the SSE stream
        // Matches ClaudeAPI.swift:183-207
        let mut accumulated_response_text = String::new();
        let mut byte_stream = response.bytes_stream();
        let mut line_buffer = String::new();

        while let Some(chunk_result) = byte_stream.next().await {
            let chunk = chunk_result.context("Error reading SSE stream")?;
            let chunk_text = String::from_utf8_lossy(&chunk);

            line_buffer.push_str(&chunk_text);

            // Process complete lines
            while let Some(newline_position) = line_buffer.find('\n') {
                let line = line_buffer[..newline_position].trim_end().to_string();
                line_buffer = line_buffer[newline_position + 1..].to_string();

                if !line.starts_with("data: ") {
                    continue;
                }

                let json_string = &line[6..]; // Strip "data: " prefix

                // End-of-stream marker
                if json_string == "[DONE]" {
                    info!("[claude] Stream complete");
                    return Ok(accumulated_response_text);
                }

                // Parse the SSE event
                let Ok(event_payload) = serde_json::from_str::<Value>(json_string)
                else {
                    continue;
                };

                let event_type = event_payload["type"].as_str().unwrap_or("");

                if event_type == "content_block_delta" {
                    if let Some(delta) = event_payload.get("delta") {
                        if delta["type"].as_str() == Some("text_delta") {
                            if let Some(text_chunk) = delta["text"].as_str() {
                                accumulated_response_text.push_str(text_chunk);
                                let _ = text_chunk_sender
                                    .send(accumulated_response_text.clone());
                            }
                        }
                    }
                }
            }
        }

        Ok(accumulated_response_text)
    }
}

/// Detect whether image data is PNG or JPEG by inspecting the first 4 bytes.
/// Matches ClaudeAPI.swift:47-62.
fn detect_image_media_type(image_data: &[u8]) -> &'static str {
    if image_data.len() >= 4 {
        let png_signature: [u8; 4] = [0x89, 0x50, 0x4E, 0x47];
        if image_data[..4] == png_signature {
            return "image/png";
        }
    }
    "image/jpeg"
}

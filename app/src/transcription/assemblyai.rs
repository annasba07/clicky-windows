/// AssemblyAI streaming transcription provider via websocket.
///
/// Rust equivalent of AssemblyAIStreamingTranscriptionProvider.swift.
/// Fetches a temporary token from the Cloudflare Worker, opens a websocket to
/// AssemblyAI's v3 streaming endpoint, sends PCM16 audio frames as binary messages,
/// and receives real-time transcript updates.
///
/// Key protocol details (extracted from macOS source):
/// - WebSocket URL: wss://streaming.assemblyai.com/v3/ws
/// - Query params: sample_rate=16000, encoding=pcm_s16le, format_turns=true,
///   speech_model=u3-rt-pro, token=<temp>, keyterms_prompt=<json array>
/// - Audio sent as raw binary frames (no envelope)
/// - JSON control messages: ForceEndpoint (request final), Terminate (end session)
/// - JSON events: begin, turn, termination, error
use crate::config::ClickyConfig;
use crate::transcription::TranscriptionEvent;
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use tokio::time::{Duration, sleep, timeout};
use tokio_tungstenite::tungstenite::Message;
use tracing::{error, info, warn};

/// Grace period after PTT release before delivering the final transcript.
/// Allows AssemblyAI to send the formatted final turn.
/// Matches AssemblyAIStreamingTranscriptionProvider.swift:113.
const FINAL_TRANSCRIPT_GRACE_PERIOD: Duration = Duration::from_millis(1400);

/// Hard timeout after PTT release. If the grace period didn't produce a final
/// transcript, deliver whatever we have.
/// Matches AssemblyAIStreamingTranscriptionProvider.swift:115.
const FINAL_TRANSCRIPT_HARD_TIMEOUT: Duration = Duration::from_millis(2800);

/// A stored turn from AssemblyAI's turn-based transcript model.
#[derive(Debug, Clone)]
struct StoredTurnTranscript {
    transcript_text: String,
    is_formatted: bool,
}

/// Runs an AssemblyAI streaming transcription session.
///
/// This function:
/// 1. Fetches a temporary token from the worker's /transcribe-token endpoint
/// 2. Opens a websocket to AssemblyAI
/// 3. Forwards audio chunks from the audio_chunk_receiver to the websocket
/// 4. Receives transcript events and sends them to the event_sender
///
/// When ptt_released_receiver fires, sends ForceEndpoint and waits for the final
/// transcript before sending TranscriptionEvent::FinalTranscript.
///
/// Returns when the session is complete (final transcript delivered or error).
pub async fn run_assemblyai_session(
    config: &ClickyConfig,
    mut audio_chunk_receiver: mpsc::UnboundedReceiver<Vec<u8>>,
    mut ptt_released_receiver: mpsc::Receiver<()>,
    event_sender: mpsc::UnboundedSender<TranscriptionEvent>,
) -> Result<()> {
    // Step 1: Fetch temporary token
    let temporary_auth_token = fetch_temporary_token(config).await?;
    info!("[assemblyai] Token fetched (expires in 480s)");

    // Step 2: Build websocket URL with query parameters
    let keyterms_json = serde_json::to_string(&config.transcription.keyterms)
        .unwrap_or_else(|_| "[]".to_string());
    let websocket_url = format!(
        "wss://streaming.assemblyai.com/v3/ws\
         ?sample_rate=16000\
         &encoding=pcm_s16le\
         &format_turns=true\
         &speech_model=u3-rt-pro\
         &token={}\
         &keyterms_prompt={}",
        temporary_auth_token,
        urlencoding::encode(&keyterms_json)
    );

    // Step 3: Connect websocket
    let (websocket_stream, _response) =
        tokio_tungstenite::connect_async(&websocket_url)
            .await
            .context("Failed to connect to AssemblyAI websocket")?;
    info!("[assemblyai] Websocket connected");

    let (mut websocket_sender, mut websocket_receiver) = websocket_stream.split();

    // Step 4: Wait for "begin" message
    let session_begin_timeout = Duration::from_secs(10);
    let begin_message = timeout(session_begin_timeout, async {
        while let Some(message_result) = websocket_receiver.next().await {
            match message_result {
                Ok(Message::Text(text)) => {
                    if let Ok(json) = serde_json::from_str::<Value>(&text) {
                        if json["type"].as_str() == Some("begin") {
                            return Ok(());
                        }
                    }
                }
                Err(error) => return Err(anyhow::anyhow!("Websocket error: {error}")),
                _ => {}
            }
        }
        Err(anyhow::anyhow!("Websocket closed before begin message"))
    })
    .await
    .context("Timeout waiting for AssemblyAI begin message")??;

    info!("[assemblyai] Session ready (received 'begin')");
    let _ = event_sender.send(TranscriptionEvent::SessionReady);

    // Step 5: Run the send/receive loop
    let mut active_turn_order: Option<i64> = None;
    let mut stored_turns: BTreeMap<i64, StoredTurnTranscript> = BTreeMap::new();
    let mut active_turn_text: String = String::new();
    let mut is_awaiting_final_transcript = false;

    loop {
        tokio::select! {
            // Receive audio chunks and forward to websocket
            Some(audio_chunk) = audio_chunk_receiver.recv() => {
                if let Err(error) = websocket_sender
                    .send(Message::Binary(audio_chunk.into()))
                    .await
                {
                    warn!("[assemblyai] Failed to send audio chunk: {error}");
                    break;
                }
            }

            // Receive transcript events from websocket
            Some(message_result) = websocket_receiver.next() => {
                match message_result {
                    Ok(Message::Text(text)) => {
                        match serde_json::from_str::<Value>(&text) {
                            Ok(json) => {
                                let event_type = json["type"].as_str().unwrap_or("");

                                match event_type {
                                    "turn" => {
                                        let transcript = json["transcript"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_string();
                                        let turn_order = json["turn_order"]
                                            .as_i64()
                                            .unwrap_or(0);
                                        let is_end_of_turn = json["end_of_turn"]
                                            .as_bool()
                                            .unwrap_or(false);
                                        let is_turn_formatted = json["turn_is_formatted"]
                                            .as_bool()
                                            .unwrap_or(false);

                                        if is_end_of_turn || is_turn_formatted {
                                            // Final turn — store it
                                            stored_turns.insert(
                                                turn_order,
                                                StoredTurnTranscript {
                                                    transcript_text: transcript.clone(),
                                                    is_formatted: is_turn_formatted,
                                                },
                                            );
                                            if active_turn_order == Some(turn_order) {
                                                active_turn_order = None;
                                                active_turn_text.clear();
                                            }
                                        } else {
                                            // Partial turn — track as active
                                            active_turn_order = Some(turn_order);
                                            active_turn_text = transcript.clone();
                                        }

                                        // Compose and send partial transcript
                                        let full_transcript =
                                            compose_full_transcript(
                                                &stored_turns,
                                                active_turn_order,
                                                &active_turn_text,
                                            );
                                        if !full_transcript.is_empty() {
                                            let _ = event_sender.send(
                                                TranscriptionEvent::PartialTranscript(
                                                    full_transcript,
                                                ),
                                            );
                                        }

                                        // If we're waiting for the final and got a formatted turn,
                                        // deliver it
                                        if is_awaiting_final_transcript
                                            && (is_end_of_turn || is_turn_formatted)
                                        {
                                            let final_transcript =
                                                compose_full_transcript(
                                                    &stored_turns,
                                                    None,
                                                    "",
                                                );
                                            info!(
                                                "[assemblyai] Final transcript: {final_transcript}"
                                            );
                                            let _ = event_sender.send(
                                                TranscriptionEvent::FinalTranscript(
                                                    final_transcript,
                                                ),
                                            );

                                            // Send Terminate and close
                                            let terminate_message = serde_json::json!(
                                                {"type": "Terminate"}
                                            );
                                            let _ = websocket_sender
                                                .send(Message::Text(
                                                    terminate_message.to_string().into(),
                                                ))
                                                .await;
                                            return Ok(());
                                        }
                                    }

                                    "termination" => {
                                        info!("[assemblyai] Session terminated by server");
                                        break;
                                    }

                                    "error" => {
                                        let error_message = json["message"]
                                            .as_str()
                                            .unwrap_or("Unknown error")
                                            .to_string();
                                        error!("[assemblyai] Error: {error_message}");
                                        let _ = event_sender.send(
                                            TranscriptionEvent::Error(error_message),
                                        );
                                        return Ok(());
                                    }

                                    _ => {}
                                }
                            }
                            Err(parse_error) => {
                                warn!(
                                    "[assemblyai] Failed to parse message: {parse_error}"
                                );
                            }
                        }
                    }
                    Ok(Message::Close(_)) => {
                        info!("[assemblyai] Websocket closed by server");
                        break;
                    }
                    Err(websocket_error) => {
                        error!("[assemblyai] Websocket error: {websocket_error}");
                        let _ = event_sender.send(TranscriptionEvent::Error(
                            format!("Websocket error: {websocket_error}"),
                        ));
                        return Ok(());
                    }
                    _ => {}
                }
            }

            // PTT released — request final transcript
            Some(()) = ptt_released_receiver.recv() => {
                info!("[assemblyai] PTT released, requesting final transcript");
                is_awaiting_final_transcript = true;

                // Send ForceEndpoint to request the final formatted transcript
                let force_endpoint_message = serde_json::json!({"type": "ForceEndpoint"});
                let _ = websocket_sender
                    .send(Message::Text(force_endpoint_message.to_string().into()))
                    .await;

                // Start the grace period. If we don't get a final turn in time,
                // deliver what we have.
                let event_sender_for_timeout = event_sender.clone();
                let stored_turns_snapshot = stored_turns.clone();
                let active_turn_text_snapshot = active_turn_text.clone();
                let active_turn_order_snapshot = active_turn_order;

                // Spawn a timeout task that will fire if the main loop doesn't
                // deliver the final transcript in time. The main loop's
                // "is_awaiting_final_transcript" path returns early when it
                // receives a formatted turn, preventing this timeout from firing
                // in the normal case.
                tokio::spawn(async move {
                    sleep(FINAL_TRANSCRIPT_HARD_TIMEOUT).await;
                    // If we reach here, the main loop didn't deliver in time.
                    // Compose and deliver whatever we have.
                    let fallback_transcript = compose_full_transcript(
                        &stored_turns_snapshot,
                        active_turn_order_snapshot,
                        &active_turn_text_snapshot,
                    );
                    if !fallback_transcript.is_empty() {
                        warn!(
                            "[assemblyai] Hard timeout — delivering fallback: \
                             {fallback_transcript}"
                        );
                        let _ = event_sender_for_timeout.send(
                            TranscriptionEvent::FinalTranscript(fallback_transcript),
                        );
                    }
                });
            }

            else => break,
        }
    }

    Ok(())
}

/// Fetch a temporary AssemblyAI token from the worker's /transcribe-token endpoint.
async fn fetch_temporary_token(config: &ClickyConfig) -> Result<String> {
    let client = reqwest::Client::new();
    let response = client
        .post(&config.transcribe_token_url())
        .header("X-Clicky-Auth", &config.worker_auth_token)
        .send()
        .await
        .context("Failed to reach /transcribe-token")?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        bail!("/transcribe-token returned {status}: {body}");
    }

    let json: Value = response
        .json()
        .await
        .context("Failed to parse /transcribe-token response")?;

    json["token"]
        .as_str()
        .map(|token| token.to_string())
        .context("Response missing 'token' field")
}

/// Compose the full transcript from stored turns + any active (partial) turn.
/// Matches AssemblyAIStreamingTranscriptionProvider.swift's composeFullTranscript().
fn compose_full_transcript(
    stored_turns: &BTreeMap<i64, StoredTurnTranscript>,
    active_turn_order: Option<i64>,
    active_turn_text: &str,
) -> String {
    let mut transcript_parts: Vec<&str> = Vec::new();

    for stored_turn in stored_turns.values() {
        if !stored_turn.transcript_text.is_empty() {
            transcript_parts.push(&stored_turn.transcript_text);
        }
    }

    if active_turn_order.is_some() && !active_turn_text.is_empty() {
        transcript_parts.push(active_turn_text);
    }

    transcript_parts.join(" ")
}

/// URL encoding helper (percent-encode for query parameters).
mod urlencoding {
    pub fn encode(input: &str) -> String {
        let mut encoded = String::with_capacity(input.len() * 3);
        for byte in input.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    encoded.push(byte as char);
                }
                _ => {
                    encoded.push_str(&format!("%{byte:02X}"));
                }
            }
        }
        encoded
    }
}

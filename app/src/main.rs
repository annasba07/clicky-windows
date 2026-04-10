/// Clicky — Windows companion app.
///
/// This is the entry point for the Windows port. It wires together:
///   System tray → Push-to-talk hotkey → Audio capture → AssemblyAI transcription →
///   Screen capture → Claude streaming → [POINT:] parsing → ElevenLabs TTS playback
///
/// Equivalent to leanring_buddyApp.swift + CompanionManager.swift on macOS.
mod analytics;
mod audio;
mod claude;
mod config;
mod coords;
mod errors;
mod hotkey;
mod overlay;
mod point_parser;
mod screen_capture;
mod state;
mod transcription;
mod tray;
mod tts;

use crate::claude::ClaudeClient;
use crate::config::ClickyConfig;
use crate::hotkey::PushToTalkEvent;
use crate::state::{
    CompanionState, ConversationExchange, VoiceState, create_shared_companion_state,
};
use crate::overlay::OverlayCommand;
use crate::transcription::TranscriptionEvent;
use crossbeam_channel::Sender as CrossbeamSender;
use std::sync::Arc;
use tokio::sync::{mpsc, Notify};
use tracing::{error, info, warn};

#[tokio::main]
async fn main() {
    // Initialize structured logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "clicky=info".into()),
        )
        .init();

    info!("Clicky starting up (Windows)");

    // Load configuration
    let config = match ClickyConfig::load() {
        Ok(config) => {
            info!("[config] Loaded successfully");
            config
        }
        Err(error) => {
            error!("[config] {error}");
            #[cfg(windows)]
            {
                // Show a message box on Windows before exiting
                use windows::core::w;
                use windows::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, MB_ICONERROR, MB_OK,
                };
                let message: Vec<u16> = format!("{error}")
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                unsafe {
                    MessageBoxW(
                        None,
                        windows::core::PCWSTR(message.as_ptr()),
                        w!("Clicky — Configuration Error"),
                        MB_ICONERROR | MB_OK,
                    );
                }
            }
            std::process::exit(1);
        }
    };

    // Create shared state
    let companion_state = create_shared_companion_state();

    // Create the shutdown signal
    let shutdown_notify = Arc::new(Notify::new());

    // Initialize the Claude client (also warms up TLS)
    let claude_client = Arc::new(ClaudeClient::new(config.clone()));

    // Start the push-to-talk hotkey monitor
    let mut ptt_event_receiver =
        match hotkey::start_push_to_talk_monitor(shutdown_notify.clone()) {
            Ok(receiver) => receiver,
            Err(error) => {
                error!("[hotkey] Failed to start: {error}");
                std::process::exit(1);
            }
        };

    // Spawn the system tray on a dedicated OS thread
    let tray_state = companion_state.clone();
    let tray_shutdown = shutdown_notify.clone();
    std::thread::Builder::new()
        .name("clicky-tray".into())
        .spawn(move || {
            if let Err(error) =
                tray::run_tray_message_loop(tray_state, tray_shutdown)
            {
                error!("[tray] Error: {error}");
            }
        })
        .expect("Failed to spawn tray thread");

    // Spawn the overlay on a dedicated OS thread
    let (overlay_command_sender, overlay_command_receiver) =
        crossbeam_channel::unbounded::<OverlayCommand>();
    std::thread::Builder::new()
        .name("clicky-overlay".into())
        .spawn(move || {
            if let Err(error) =
                overlay::window::run_overlay_message_loop(overlay_command_receiver)
            {
                error!("[overlay] Error: {error}");
            }
        })
        .expect("Failed to spawn overlay thread");

    info!("Clicky ready — hold Ctrl+Alt to talk");

    // Main event loop: listen for PTT events and orchestrate the voice pipeline
    let main_config = config.clone();
    let main_shutdown = shutdown_notify.clone();
    let main_overlay_sender = overlay_command_sender.clone();

    loop {
        tokio::select! {
            // Handle push-to-talk events
            Some(ptt_event) = ptt_event_receiver.recv() => {
                match ptt_event {
                    PushToTalkEvent::Pressed => {
                        handle_ptt_pressed(
                            &main_config,
                            companion_state.clone(),
                            claude_client.clone(),
                            &mut ptt_event_receiver,
                            main_overlay_sender.clone(),
                        )
                        .await;
                    }
                    PushToTalkEvent::Released => {
                        // Released without a matching press — ignore
                        warn!("[main] PTT released without prior press");
                    }
                }
            }

            // Handle shutdown
            _ = main_shutdown.notified() => {
                info!("[main] Shutdown requested");
                break;
            }
        }

        // Check if shutdown was requested via the state
        let state = companion_state.lock().await;
        if state.shutdown_requested {
            break;
        }
    }

    // Signal the overlay to shut down
    let _ = overlay_command_sender.send(OverlayCommand::Shutdown);

    info!("Clicky shutting down");
}

/// Handle a push-to-talk press: capture audio, transcribe, screenshot, query Claude, play TTS.
///
/// This function runs the full pipeline for one voice interaction:
/// 1. Start audio capture
/// 2. Stream audio to AssemblyAI via websocket
/// 3. Wait for PTT release, then get the final transcript
/// 4. Capture screenshots of all monitors
/// 5. Send transcript + screenshots to Claude (streaming)
/// 6. Parse [POINT:] tags from Claude's response
/// 7. Play the response via ElevenLabs TTS
async fn handle_ptt_pressed(
    config: &ClickyConfig,
    companion_state: state::SharedCompanionState,
    claude_client: Arc<ClaudeClient>,
    ptt_event_receiver: &mut mpsc::UnboundedReceiver<PushToTalkEvent>,
    overlay_sender: CrossbeamSender<OverlayCommand>,
) {
    // Update state to Listening
    {
        let mut state = companion_state.lock().await;
        state.voice_state = VoiceState::Listening;
    }
    let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Listening));
    let _ = overlay_sender.send(OverlayCommand::SetOverlayVisible(true));
    info!("[main] PTT pressed — starting voice capture");

    // Start audio capture
    let (audio_capture_session, mut audio_chunk_receiver, mut audio_power_receiver, capture_format) =
        match audio::capture::start_audio_capture() {
            Ok(result) => result,
            Err(error) => {
                error!("[main] Audio capture failed: {error}");
                let mut state = companion_state.lock().await;
                state.voice_state = VoiceState::Idle;
                let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Idle));
                let _ = overlay_sender.send(OverlayCommand::SetOverlayVisible(false));
                return;
            }
        };

    info!(
        "[audio] Capture format: {} {}Hz {}ch",
        capture_format.device_sample_format,
        capture_format.device_sample_rate,
        capture_format.device_channel_count
    );

    // Create channels for the transcription session
    let (transcription_audio_sender, transcription_audio_receiver) =
        mpsc::unbounded_channel::<Vec<u8>>();
    let (ptt_released_sender, ptt_released_receiver) = mpsc::channel::<()>(1);
    let (transcription_event_sender, mut transcription_event_receiver) =
        mpsc::unbounded_channel::<TranscriptionEvent>();

    // Spawn the AssemblyAI session
    let session_config = config.clone();
    let transcription_task = tokio::spawn(async move {
        if let Err(error) = transcription::assemblyai::run_assemblyai_session(
            &session_config,
            transcription_audio_receiver,
            ptt_released_receiver,
            transcription_event_sender,
        )
        .await
        {
            error!("[assemblyai] Session error: {error}");
        }
    });

    // Forward audio chunks from capture to transcription
    let audio_forward_task = tokio::spawn(async move {
        while let Some(chunk) = audio_chunk_receiver.recv().await {
            if transcription_audio_sender.send(chunk).is_err() {
                break; // Transcription session closed
            }
        }
    });

    // Forward audio power levels to state and overlay
    let power_state = companion_state.clone();
    let power_overlay_sender = overlay_sender.clone();
    let audio_power_task = tokio::spawn(async move {
        while let Some(power_level) = audio_power_receiver.recv().await {
            {
                let mut state = power_state.lock().await;
                state.current_audio_power_level = power_level;
            }
            let _ = power_overlay_sender
                .send(OverlayCommand::SetAudioPowerLevel(power_level));
        }
    });

    // Wait for PTT release
    let mut final_transcript: Option<String> = None;

    loop {
        tokio::select! {
            Some(ptt_event) = ptt_event_receiver.recv() => {
                if ptt_event == PushToTalkEvent::Released {
                    info!("[main] PTT released");
                    // Signal the transcription session that PTT was released
                    let _ = ptt_released_sender.send(()).await;
                    break;
                }
            }
            Some(transcription_event) = transcription_event_receiver.recv() => {
                match transcription_event {
                    TranscriptionEvent::PartialTranscript(text) => {
                        info!("[assemblyai] Partial: {text}");
                    }
                    TranscriptionEvent::FinalTranscript(text) => {
                        info!("[assemblyai] Final: {text}");
                        final_transcript = Some(text);
                        break;
                    }
                    TranscriptionEvent::Error(error) => {
                        error!("[assemblyai] Error: {error}");
                        analytics::track_response_error(config, "transcription_error");
                        break;
                    }
                    TranscriptionEvent::SessionReady => {
                        info!("[assemblyai] Session ready");
                    }
                }
            }
        }
    }

    // If we haven't received a final transcript yet, wait for it
    if final_transcript.is_none() {
        info!("[main] Waiting for final transcript...");
        while let Some(event) = transcription_event_receiver.recv().await {
            match event {
                TranscriptionEvent::FinalTranscript(text) => {
                    info!("[assemblyai] Final: {text}");
                    final_transcript = Some(text);
                    break;
                }
                TranscriptionEvent::PartialTranscript(text) => {
                    info!("[assemblyai] Partial (waiting): {text}");
                }
                TranscriptionEvent::Error(error) => {
                    error!("[assemblyai] Error while waiting: {error}");
                    break;
                }
                _ => {}
            }
        }
    }

    // Drop the capture session to stop the audio stream
    drop(audio_capture_session);
    audio_forward_task.abort();
    audio_power_task.abort();

    let transcript = match final_transcript {
        Some(text) if !text.trim().is_empty() => text,
        _ => {
            info!("[main] No transcript received — returning to idle");
            let mut state = companion_state.lock().await;
            state.voice_state = VoiceState::Idle;
            let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Idle));
            let _ = overlay_sender.send(OverlayCommand::SetOverlayVisible(false));
            return;
        }
    };

    // Track the user message (character count only, no PII)
    analytics::track_user_message_sent(config, transcript.len());

    // Update state to Processing
    {
        let mut state = companion_state.lock().await;
        state.voice_state = VoiceState::Processing;
    }
    let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Processing));
    info!("[main] Processing transcript: {transcript}");

    // Capture screenshots of all monitors
    let screen_captures = match screen_capture::capture_all_monitors().await {
        Ok(captures) => {
            info!(
                "[screen_capture] Captured {} monitor(s)",
                captures.len()
            );
            captures
        }
        Err(error) => {
            warn!("[screen_capture] Failed: {error} — proceeding without screenshots");
            vec![]
        }
    };

    // Get conversation history from state
    let conversation_history = {
        let state = companion_state.lock().await;
        state.conversation_history.clone()
    };

    // Send to Claude with streaming
    let (text_chunk_sender, mut text_chunk_receiver) = mpsc::unbounded_channel::<String>();

    let model = {
        let state = companion_state.lock().await;
        state.selected_model.clone()
    };

    // Update state to Responding once we start getting text, and stream to overlay
    let response_state = companion_state.clone();
    let streaming_overlay_sender = overlay_sender.clone();
    let streaming_display_task = tokio::spawn(async move {
        let mut first_chunk = true;
        while let Some(accumulated_text) = text_chunk_receiver.recv().await {
            {
                let mut state = response_state.lock().await;
                if state.voice_state == VoiceState::Processing {
                    state.voice_state = VoiceState::Responding;
                }
            }
            if first_chunk {
                let _ = streaming_overlay_sender
                    .send(OverlayCommand::SetVoiceState(VoiceState::Responding));
                let _ = streaming_overlay_sender
                    .send(OverlayCommand::SetResponseBubbleVisible(true));
                first_chunk = false;
            }
            let _ = streaming_overlay_sender
                .send(OverlayCommand::SetStreamingResponseText(accumulated_text));
        }
    });

    let claude_result = claude_client
        .send_streaming_chat(
            &transcript,
            &screen_captures,
            &conversation_history,
            &model,
            text_chunk_sender,
        )
        .await;

    // Wait for the display task to finish processing all chunks
    let _ = streaming_display_task.await;

    let full_response = match claude_result {
        Ok(response) => response,
        Err(error) => {
            let error_string = error.to_string();

            // If prompt is too long, retry with fewer history turns
            if error_string.starts_with("PROMPT_TOO_LONG") {
                warn!("[claude] Prompt too long — retrying with halved history");
                let halved_history: Vec<ConversationExchange> = {
                    let state = companion_state.lock().await;
                    let half = state.conversation_history.len() / 2;
                    state.conversation_history[half..].to_vec()
                };

                let (retry_sender, _retry_receiver) = mpsc::unbounded_channel();
                match claude_client
                    .send_streaming_chat(
                        &transcript,
                        &screen_captures,
                        &halved_history,
                        &model,
                        retry_sender,
                    )
                    .await
                {
                    Ok(response) => response,
                    Err(retry_error) => {
                        error!("[claude] Retry also failed: {retry_error}");
                        analytics::track_response_error(config, "claude_api_error");
                        let mut state = companion_state.lock().await;
                        state.voice_state = VoiceState::Idle;
                        let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Idle));
                        let _ = overlay_sender.send(OverlayCommand::SetOverlayVisible(false));
                        return;
                    }
                }
            } else {
                error!("[claude] API error: {error}");
                analytics::track_response_error(config, "claude_api_error");
                let mut state = companion_state.lock().await;
                state.voice_state = VoiceState::Idle;
                let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Idle));
                let _ = overlay_sender.send(OverlayCommand::SetOverlayVisible(false));
                return;
            }
        }
    };

    info!("[claude] Full response: {full_response}");
    analytics::track_ai_response_received(config, full_response.len());

    // Parse [POINT:] tags
    let pointing_result = point_parser::parse_pointing_coordinates(&full_response);

    // Store the pointing result and update conversation history
    {
        let mut state = companion_state.lock().await;

        if let Some(ref coord) = pointing_result.coordinate {
            info!(
                "[point_parser] Point=({}, {}), label={:?}, screen={:?}",
                coord.0,
                coord.1,
                pointing_result.element_label,
                pointing_result.screen_number
            );

            // Map to virtual desktop coordinates and navigate the overlay cursor
            let target_capture = coords::find_target_screen_capture(
                &screen_captures,
                pointing_result.screen_number,
            );
            if let Some(capture) = target_capture {
                let virtual_desktop_point = coords::claude_point_to_virtual_desktop(
                    coords::ScreenPoint {
                        x: coord.0,
                        y: coord.1,
                    },
                    capture,
                );
                info!(
                    "[coords] Virtual desktop = ({}, {})",
                    virtual_desktop_point.x, virtual_desktop_point.y
                );

                // Hide the response bubble and fly the cursor to the target
                let _ = overlay_sender
                    .send(OverlayCommand::SetResponseBubbleVisible(false));
                let _ = overlay_sender.send(OverlayCommand::NavigateToTarget {
                    target_x: virtual_desktop_point.x,
                    target_y: virtual_desktop_point.y,
                    bubble_text: pointing_result.element_label.clone(),
                });
            }
        } else {
            info!("[point_parser] No pointing (label={:?})", pointing_result.element_label);
        }

        // Add to conversation history (trim happens inside push_conversation_exchange)
        state.push_conversation_exchange(ConversationExchange {
            user_transcript: transcript.clone(),
            assistant_response: full_response.clone(),
        });

        state.last_pointing_result = Some(pointing_result.clone());
    }

    // Play TTS with the spoken text (tag stripped)
    {
        let mut state = companion_state.lock().await;
        state.voice_state = VoiceState::Responding;
    }

    if !pointing_result.spoken_text.trim().is_empty() {
        if let Err(error) = tts::speak_text(config, &pointing_result.spoken_text).await {
            error!("[tts] Playback failed: {error}");
            analytics::track_tts_error(config, "tts_playback_error");
        }
    }

    // Return to idle
    {
        let mut state = companion_state.lock().await;
        state.voice_state = VoiceState::Idle;
        state.current_audio_power_level = 0.0;
    }
    let _ = overlay_sender.send(OverlayCommand::SetResponseBubbleVisible(false));
    let _ = overlay_sender.send(OverlayCommand::SetVoiceState(VoiceState::Idle));
    let _ = overlay_sender.send(OverlayCommand::SetOverlayVisible(false));
    info!("[main] Interaction complete — idle");
}

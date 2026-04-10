/// ElevenLabs text-to-speech client.
///
/// Rust equivalent of ElevenLabsTTSClient.swift.
/// Sends text to the /tts worker proxy, receives MP3 audio, decodes and plays it.
use crate::audio::playback;
use crate::config::ClickyConfig;
use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde_json::json;
use tracing::{error, info};

/// ElevenLabs TTS model ID. Matches ElevenLabsTTSClient.swift:41.
const TTS_MODEL_ID: &str = "eleven_flash_v2_5";

/// Voice settings matching ElevenLabsTTSClient.swift:43-44.
const TTS_STABILITY: f64 = 0.5;
const TTS_SIMILARITY_BOOST: f64 = 0.75;

/// Speak the given text via ElevenLabs TTS.
///
/// This function:
/// 1. POSTs the text to the /tts worker proxy
/// 2. Receives MP3 audio bytes
/// 3. Decodes the MP3 and plays it through the default output device
/// 4. Returns when playback is complete
///
/// Unlike the macOS version (which has no AVAudioPlayerDelegate and therefore
/// no reliable completion detection), this function awaits until the audio
/// actually finishes playing.
pub async fn speak_text(config: &ClickyConfig, text: &str) -> Result<()> {
    let text_length = text.len();
    info!("[tts] POST /tts, text length={text_length}");

    let request_body = json!({
        "text": text,
        "model_id": TTS_MODEL_ID,
        "voice_settings": {
            "stability": TTS_STABILITY,
            "similarity_boost": TTS_SIMILARITY_BOOST,
        }
    });

    let client = Client::new();
    let response = client
        .post(&config.tts_url())
        .header("Content-Type", "application/json")
        .header("Accept", "audio/mpeg")
        .header("X-Clicky-Auth", &config.worker_auth_token)
        .body(request_body.to_string())
        .send()
        .await
        .context("Failed to send TTS request")?;

    if !response.status().is_success() {
        let status = response.status();
        let error_body = response.text().await.unwrap_or_default();
        bail!("TTS API returned {status}: {error_body}");
    }

    let mp3_audio_bytes = response
        .bytes()
        .await
        .context("Failed to read TTS response body")?;

    info!("[tts] Received {} MP3 bytes", mp3_audio_bytes.len());

    // Decode and play the MP3
    playback::play_mp3_bytes(mp3_audio_bytes.to_vec()).await?;

    Ok(())
}

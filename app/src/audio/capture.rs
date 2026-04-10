/// Microphone capture via cpal (WASAPI shared-mode on Windows).
///
/// Equivalent to the AVAudioEngine tap in BuddyDictationManager.swift.
/// Captures audio in the device's native format, converts to PCM16 mono 16kHz
/// on the capture callback thread, and sends chunks to a channel for the
/// transcription provider to consume.
use crate::audio::convert;
use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{error, info, warn};

/// A chunk of PCM16 mono 16kHz audio data ready for the transcription websocket.
/// Each chunk corresponds to one audio callback buffer (~1024 frames at device rate,
/// downsampled to ~341 frames at 16kHz for a 48kHz device).
pub type AudioChunk = Vec<u8>;

/// Handle to a running audio capture session. Drop to stop capturing.
pub struct AudioCaptureSession {
    _stream: Stream,
}

/// Information about the capture format negotiated with the audio device.
#[derive(Debug, Clone)]
pub struct CaptureFormatInfo {
    pub device_sample_rate: u32,
    pub device_channel_count: u16,
    pub device_sample_format: SampleFormat,
}

/// Starts capturing audio from the default input device.
///
/// Returns:
/// - An AudioCaptureSession (drop to stop)
/// - An mpsc receiver that yields PCM16 mono 16kHz chunks
/// - An mpsc receiver that yields audio power levels (0.0–1.0) for waveform visualization
/// - Information about the negotiated capture format
pub fn start_audio_capture() -> Result<(
    AudioCaptureSession,
    mpsc::UnboundedReceiver<AudioChunk>,
    mpsc::UnboundedReceiver<f32>,
    CaptureFormatInfo,
)> {
    let host = cpal::default_host();
    let input_device = host
        .default_input_device()
        .context("No default audio input device found")?;

    let device_name = input_device
        .name()
        .unwrap_or_else(|_| "unknown".to_string());
    info!("[audio] Using input device: {device_name}");

    let supported_config = input_device
        .default_input_config()
        .context("Failed to get default input config")?;

    let sample_format = supported_config.sample_format();
    let config: StreamConfig = supported_config.into();

    let device_sample_rate = config.sample_rate.0;
    let device_channel_count = config.channels;

    info!(
        "[audio] Device format: {} {}Hz {}ch",
        sample_format, device_sample_rate, device_channel_count
    );

    let (audio_chunk_sender, audio_chunk_receiver) = mpsc::unbounded_channel::<AudioChunk>();
    let (audio_power_sender, audio_power_receiver) = mpsc::unbounded_channel::<f32>();

    let capture_sample_rate = device_sample_rate;
    let capture_channel_count = device_channel_count;

    let stream = match sample_format {
        SampleFormat::F32 => build_input_stream_f32(
            &input_device,
            &config,
            capture_sample_rate,
            capture_channel_count,
            audio_chunk_sender,
            audio_power_sender,
        )?,
        SampleFormat::I16 => build_input_stream_i16(
            &input_device,
            &config,
            capture_sample_rate,
            capture_channel_count,
            audio_chunk_sender,
            audio_power_sender,
        )?,
        other => {
            anyhow::bail!("Unsupported sample format: {other}. Expected f32 or i16.");
        }
    };

    stream.play().context("Failed to start audio stream")?;
    info!("[audio] Capture started");

    let format_info = CaptureFormatInfo {
        device_sample_rate,
        device_channel_count,
        device_sample_format: sample_format,
    };

    Ok((
        AudioCaptureSession { _stream: stream },
        audio_chunk_receiver,
        audio_power_receiver,
        format_info,
    ))
}

/// Build a cpal input stream for f32 sample format (the most common on Windows WASAPI).
fn build_input_stream_f32(
    device: &Device,
    config: &StreamConfig,
    sample_rate: u32,
    channel_count: u16,
    audio_chunk_sender: mpsc::UnboundedSender<AudioChunk>,
    audio_power_sender: mpsc::UnboundedSender<f32>,
) -> Result<Stream> {
    let stream = device.build_input_stream(
        config,
        move |data: &[f32], _info: &cpal::InputCallbackInfo| {
            // Compute RMS power for waveform visualization
            let rms_power = compute_rms_power_f32(data);
            let _ = audio_power_sender.send(rms_power);

            // Convert to PCM16 mono 16kHz for AssemblyAI
            let pcm16_chunk = convert::convert_f32_buffer_to_pcm16_mono_16khz(
                data,
                sample_rate,
                channel_count,
            );

            if !pcm16_chunk.is_empty() {
                let _ = audio_chunk_sender.send(pcm16_chunk);
            }
        },
        move |error| {
            error!("[audio] Capture stream error: {error}");
        },
        None, // No timeout
    )?;

    Ok(stream)
}

/// Build a cpal input stream for i16 sample format.
fn build_input_stream_i16(
    device: &Device,
    config: &StreamConfig,
    sample_rate: u32,
    channel_count: u16,
    audio_chunk_sender: mpsc::UnboundedSender<AudioChunk>,
    audio_power_sender: mpsc::UnboundedSender<f32>,
) -> Result<Stream> {
    let stream = device.build_input_stream(
        config,
        move |data: &[i16], _info: &cpal::InputCallbackInfo| {
            // Convert i16 → f32 for uniform processing
            let f32_samples: Vec<f32> = data
                .iter()
                .map(|&sample| sample as f32 / i16::MAX as f32)
                .collect();

            // Compute RMS power
            let rms_power = compute_rms_power_f32(&f32_samples);
            let _ = audio_power_sender.send(rms_power);

            // Convert to PCM16 mono 16kHz
            let pcm16_chunk = convert::convert_f32_buffer_to_pcm16_mono_16khz(
                &f32_samples,
                sample_rate,
                channel_count,
            );

            if !pcm16_chunk.is_empty() {
                let _ = audio_chunk_sender.send(pcm16_chunk);
            }
        },
        move |error| {
            error!("[audio] Capture stream error: {error}");
        },
        None,
    )?;

    Ok(stream)
}

/// Compute the RMS (root mean square) power of an f32 sample buffer.
/// Returns a value in 0.0–1.0 range suitable for waveform display.
fn compute_rms_power_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_of_squares: f32 = samples.iter().map(|sample| sample * sample).sum();
    let mean_square = sum_of_squares / samples.len() as f32;
    mean_square.sqrt()
}

/// Audio playback for TTS output.
///
/// Decodes MP3 bytes (from ElevenLabs) via symphonia and plays them through
/// the default output device via cpal.
use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use tokio::sync::Notify;
use tracing::{error, info};

/// Decode MP3 bytes and play them through the default audio output device.
///
/// This is the Rust equivalent of ElevenLabsTTSClient.swift's speakText method.
/// Unlike the macOS version (which uses AVAudioPlayer and has no completion delegate),
/// this function awaits until playback actually finishes, giving reliable scheduling
/// for transient cursor timing.
///
/// Returns when playback is complete or an error occurs.
pub async fn play_mp3_bytes(mp3_audio_data: Vec<u8>) -> Result<()> {
    // Decode on a blocking thread to avoid blocking the tokio runtime
    let decoded_samples = tokio::task::spawn_blocking(move || decode_mp3_to_f32(&mp3_audio_data))
        .await
        .context("MP3 decode task panicked")?
        .context("MP3 decoding failed")?;

    info!(
        "[playback] Decoded {} samples, {}Hz {}ch",
        decoded_samples.samples.len(),
        decoded_samples.sample_rate,
        decoded_samples.channel_count
    );

    // Play on a blocking thread (cpal's callback model needs a real thread)
    let playback_complete_notify = Arc::new(Notify::new());
    let playback_complete_notify_clone = playback_complete_notify.clone();

    tokio::task::spawn_blocking(move || {
        if let Err(error) =
            play_decoded_audio(&decoded_samples, playback_complete_notify_clone.clone())
        {
            error!("[playback] Playback error: {error}");
            playback_complete_notify_clone.notify_one();
        }
    });

    // Wait for playback to finish
    playback_complete_notify.notified().await;
    info!("[playback] Complete");
    Ok(())
}

/// Decoded audio data ready for playback.
struct DecodedAudio {
    samples: Vec<f32>,
    sample_rate: u32,
    channel_count: u16,
}

/// Decode MP3 bytes into f32 interleaved samples using symphonia.
fn decode_mp3_to_f32(mp3_bytes: &[u8]) -> Result<DecodedAudio> {
    let cursor = Cursor::new(mp3_bytes.to_vec());
    let media_source_stream =
        MediaSourceStream::new(Box::new(cursor), Default::default());

    let mut hint = Hint::new();
    hint.with_extension("mp3");

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            media_source_stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context("Failed to probe MP3 format")?;

    let mut format_reader = probed.format;
    let audio_track = format_reader
        .tracks()
        .first()
        .context("No audio track found in MP3")?
        .clone();

    let mut decoder = symphonia::default::get_codecs()
        .make(&audio_track.codec_params, &DecoderOptions::default())
        .context("Failed to create MP3 decoder")?;

    let sample_rate = audio_track
        .codec_params
        .sample_rate
        .context("MP3 missing sample rate")?;
    let channel_count = audio_track
        .codec_params
        .channels
        .map(|channels| channels.count() as u16)
        .unwrap_or(1);

    let mut all_samples: Vec<f32> = Vec::new();

    loop {
        let packet = match format_reader.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(ref error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break; // End of stream
            }
            Err(error) => return Err(error.into()),
        };

        if packet.track_id() != audio_track.id {
            continue;
        }

        let decoded_buffer = decoder.decode(&packet)?;
        let spec = *decoded_buffer.spec();
        let duration = decoded_buffer.capacity();

        let mut sample_buffer = SampleBuffer::<f32>::new(duration as u64, spec);
        sample_buffer.copy_interleaved_ref(decoded_buffer);
        all_samples.extend_from_slice(sample_buffer.samples());
    }

    info!(
        "[playback] MP3 decoded: {} total samples, {sample_rate}Hz, {channel_count}ch",
        all_samples.len()
    );

    Ok(DecodedAudio {
        samples: all_samples,
        sample_rate,
        channel_count,
    })
}

/// Play decoded f32 audio through the default output device.
fn play_decoded_audio(
    decoded_audio: &DecodedAudio,
    playback_complete_notify: Arc<Notify>,
) -> Result<()> {
    let host = cpal::default_host();
    let output_device = host
        .default_output_device()
        .context("No default audio output device")?;

    let output_device_name = output_device
        .name()
        .unwrap_or_else(|_| "unknown".to_string());
    info!("[playback] Using output device: {output_device_name}");

    let supported_config = output_device
        .default_output_config()
        .context("No default output config")?;

    let output_sample_rate = supported_config.sample_rate().0;
    let output_channel_count = supported_config.channels();
    let output_sample_format = supported_config.sample_format();

    // Resample decoded audio to match the output device format
    let resampled_samples = resample_for_output(
        &decoded_audio.samples,
        decoded_audio.sample_rate,
        decoded_audio.channel_count,
        output_sample_rate,
        output_channel_count,
    );

    let samples_arc = Arc::new(resampled_samples);
    let playback_position = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let is_playback_finished = Arc::new(AtomicBool::new(false));

    let samples_for_callback = samples_arc.clone();
    let position_for_callback = playback_position.clone();
    let finished_for_callback = is_playback_finished.clone();
    let notify_for_callback = playback_complete_notify.clone();

    let config = StreamConfig {
        channels: output_channel_count,
        sample_rate: cpal::SampleRate(output_sample_rate),
        buffer_size: cpal::BufferSize::Default,
    };

    let stream = match output_sample_format {
        SampleFormat::F32 => output_device.build_output_stream(
            &config,
            move |output_data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                let samples = &samples_for_callback;
                let mut current_position = position_for_callback.load(Ordering::Relaxed);

                for output_sample in output_data.iter_mut() {
                    if current_position < samples.len() {
                        *output_sample = samples[current_position];
                        current_position += 1;
                    } else {
                        *output_sample = 0.0;
                        if !finished_for_callback.swap(true, Ordering::SeqCst) {
                            notify_for_callback.notify_one();
                        }
                    }
                }

                position_for_callback.store(current_position, Ordering::Relaxed);
            },
            move |error| {
                error!("[playback] Output stream error: {error}");
            },
            None,
        )?,
        _ => {
            anyhow::bail!("Unsupported output sample format: {output_sample_format}");
        }
    };

    stream.play().context("Failed to start output stream")?;

    // Block this thread until playback finishes
    // The notify will fire from the audio callback when all samples are consumed
    loop {
        if is_playback_finished.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    // Brief tail silence to let the audio hardware flush
    std::thread::sleep(std::time::Duration::from_millis(100));
    drop(stream);

    Ok(())
}

/// Resample and remix decoded audio to match the output device format.
fn resample_for_output(
    input_samples: &[f32],
    input_sample_rate: u32,
    input_channel_count: u16,
    output_sample_rate: u32,
    output_channel_count: u16,
) -> Vec<f32> {
    // Step 1: Convert to mono if needed for resampling
    let mono_samples: Vec<f32> = if input_channel_count == 1 {
        input_samples.to_vec()
    } else {
        let channels = input_channel_count as usize;
        let frame_count = input_samples.len() / channels;
        (0..frame_count)
            .map(|frame_index| {
                let start = frame_index * channels;
                let end = start + channels;
                let sum: f32 = input_samples[start..end].iter().sum();
                sum / channels as f32
            })
            .collect()
    };

    // Step 2: Resample
    let resampled_mono = if input_sample_rate == output_sample_rate {
        mono_samples
    } else {
        crate::audio::convert::resample_linear_public(
            &mono_samples,
            input_sample_rate,
            output_sample_rate,
        )
    };

    // Step 3: Expand to output channel count (duplicate mono → stereo if needed)
    if output_channel_count == 1 {
        resampled_mono
    } else {
        let output_channels = output_channel_count as usize;
        resampled_mono
            .iter()
            .flat_map(|&sample| std::iter::repeat(sample).take(output_channels))
            .collect()
    }
}

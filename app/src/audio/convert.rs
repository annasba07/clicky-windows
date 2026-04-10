/// Audio format conversion: arbitrary input format → PCM16 mono 16kHz little-endian.
///
/// This is the Rust equivalent of BuddyAudioConversionSupport.swift.
/// AssemblyAI expects `pcm_s16le` at 16000 Hz, mono.
///
/// The conversion pipeline:
///   1. Convert sample format (f32/i32/etc → i16) via dasp_sample
///   2. Mix channels to mono (if stereo: average L+R)
///   3. Resample from device sample rate to 16000 Hz (linear interpolation)
///   4. Output as &[u8] (little-endian i16 bytes)
use dasp_sample::Sample;

/// Target format constants matching AssemblyAI's requirements.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const TARGET_CHANNELS: u16 = 1;

/// Converts a buffer of f32 interleaved samples at a given sample rate and channel count
/// to PCM16 mono at 16 kHz. Returns the raw little-endian i16 bytes.
///
/// This function is called from the audio capture callback for every buffer (1024 frames).
/// It must be fast — no allocations in the hot path beyond the output Vec.
pub fn convert_f32_buffer_to_pcm16_mono_16khz(
    input_samples: &[f32],
    input_sample_rate: u32,
    input_channel_count: u16,
) -> Vec<u8> {
    if input_samples.is_empty() {
        return Vec::new();
    }

    // Step 1: Mix to mono by averaging channels per frame
    let mono_samples: Vec<f32> = if input_channel_count == 1 {
        input_samples.to_vec()
    } else {
        let channels = input_channel_count as usize;
        let frame_count = input_samples.len() / channels;
        let mut mono_buffer = Vec::with_capacity(frame_count);
        for frame_index in 0..frame_count {
            let start = frame_index * channels;
            let end = start + channels;
            let channel_sum: f32 = input_samples[start..end].iter().sum();
            mono_buffer.push(channel_sum / channels as f32);
        }
        mono_buffer
    };

    // Step 2: Resample from input rate to 16 kHz using linear interpolation
    let resampled_samples = if input_sample_rate == TARGET_SAMPLE_RATE {
        mono_samples
    } else {
        resample_linear(&mono_samples, input_sample_rate, TARGET_SAMPLE_RATE)
    };

    // Step 3: Convert f32 → i16 and serialize as little-endian bytes
    let mut output_bytes = Vec::with_capacity(resampled_samples.len() * 2);
    for sample_f32 in &resampled_samples {
        let sample_i16: i16 = sample_f32.to_sample();
        output_bytes.extend_from_slice(&sample_i16.to_le_bytes());
    }

    output_bytes
}

/// Public version of resample_linear for use by playback.rs.
pub fn resample_linear_public(
    input_samples: &[f32],
    source_sample_rate: u32,
    target_sample_rate: u32,
) -> Vec<f32> {
    resample_linear(input_samples, source_sample_rate, target_sample_rate)
}

/// Simple linear interpolation resampler.
///
/// This is adequate for voice audio (narrow bandwidth, tolerant of aliasing)
/// and avoids pulling in a heavy resampling library. For production quality
/// music/wideband audio, consider `rubato` or `libsamplerate` instead.
fn resample_linear(
    input_samples: &[f32],
    source_sample_rate: u32,
    target_sample_rate: u32,
) -> Vec<f32> {
    let sample_rate_ratio = source_sample_rate as f64 / target_sample_rate as f64;
    let output_sample_count =
        ((input_samples.len() as f64) / sample_rate_ratio).ceil() as usize;
    let mut output_samples = Vec::with_capacity(output_sample_count);

    for output_index in 0..output_sample_count {
        let source_position = output_index as f64 * sample_rate_ratio;
        let source_index_floor = source_position as usize;
        let interpolation_fraction = (source_position - source_index_floor as f64) as f32;

        let sample_at_floor = input_samples
            .get(source_index_floor)
            .copied()
            .unwrap_or(0.0);
        let sample_at_ceil = input_samples
            .get(source_index_floor + 1)
            .copied()
            .unwrap_or(sample_at_floor);

        let interpolated_sample =
            sample_at_floor + interpolation_fraction * (sample_at_ceil - sample_at_floor);
        output_samples.push(interpolated_sample);
    }

    output_samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mono_passthrough_at_16khz_produces_correct_byte_count() {
        let input_samples = vec![0.0f32; 1024];
        let output_bytes =
            convert_f32_buffer_to_pcm16_mono_16khz(&input_samples, 16_000, 1);
        // 1024 mono samples × 2 bytes per i16 = 2048 bytes
        assert_eq!(output_bytes.len(), 2048);
    }

    #[test]
    fn test_stereo_48khz_downsamples_correctly() {
        // 1024 stereo frames at 48 kHz = 2048 samples
        let input_samples = vec![0.5f32; 2048];
        let output_bytes =
            convert_f32_buffer_to_pcm16_mono_16khz(&input_samples, 48_000, 2);
        // 1024 frames / (48000/16000) ratio ≈ 342 output frames × 2 bytes
        let expected_frame_count = (1024.0_f64 / 3.0).ceil() as usize;
        assert_eq!(output_bytes.len(), expected_frame_count * 2);
    }

    #[test]
    fn test_empty_input_returns_empty() {
        let output_bytes = convert_f32_buffer_to_pcm16_mono_16khz(&[], 48_000, 2);
        assert!(output_bytes.is_empty());
    }
}

/// Cursor visual elements drawn with Direct2D.
///
/// Three visual states:
///   - Idle/Responding: blue equilateral triangle with glow
///   - Listening: 5-bar waveform that reacts to audio power
///   - Processing: spinning arc loader
///
/// All drawing is relative to the cursor position, which is provided by
/// the navigation state machine.

#[cfg(windows)]
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// Design system colors — matches DS.Colors in the macOS DesignSystem.swift.
#[cfg(windows)]
pub mod colors {
    use super::D2D1_COLOR_F;

    /// The cursor triangle fill color: #3380FF (Clicky blue).
    pub const CURSOR_BLUE: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 1.0,
    };

    /// Glow rings around the cursor (same blue, decreasing alpha).
    pub const CURSOR_GLOW_INNER: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 0.3,
    };

    pub const CURSOR_GLOW_MIDDLE: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 0.15,
    };

    pub const CURSOR_GLOW_OUTER: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 0.06,
    };

    /// Waveform bar fill color (same Clicky blue).
    pub const WAVEFORM_BAR: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 0.9,
    };

    /// Spinner arc color (Clicky blue, full opacity at the leading edge).
    pub const SPINNER_ARC: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 1.0,
    };

    /// Spinner arc tail color (fades to transparent).
    pub const SPINNER_ARC_TAIL: D2D1_COLOR_F = D2D1_COLOR_F {
        r: 0.2,
        g: 0.502,
        b: 1.0,
        a: 0.1,
    };
}

/// Triangle geometry: equilateral, 16px side length.
/// Vertices defined relative to center (0, 0), pointing upward.
pub const TRIANGLE_SIZE: f64 = 16.0;

/// Compute the three vertices of the cursor triangle relative to its center.
///
/// The triangle points upward; rotation is applied as a transform during rendering.
pub fn triangle_vertices() -> [(f64, f64); 3] {
    let half_side = TRIANGLE_SIZE / 2.0;
    let height = TRIANGLE_SIZE * (3.0_f64).sqrt() / 2.0;

    [
        (0.0, -height * 2.0 / 3.0),         // top vertex
        (-half_side, height * 1.0 / 3.0),    // bottom-left
        (half_side, height * 1.0 / 3.0),     // bottom-right
    ]
}

/// Glow ring radii (concentric circles behind the cursor triangle).
pub const GLOW_RADII: [f32; 3] = [12.0, 18.0, 26.0];

/// Waveform bar parameters.
///
/// 5 vertical rounded bars centered around the cursor position.
/// Heights react to audio_power_level with per-bar amplitude profiles.
pub const WAVEFORM_BAR_COUNT: usize = 5;
pub const WAVEFORM_BAR_WIDTH: f32 = 2.0;
pub const WAVEFORM_BAR_SPACING: f32 = 2.0;

/// Per-bar amplitude profile — center bar is tallest, outer bars are shorter.
const WAVEFORM_BAR_AMPLITUDE_PROFILE: [f32; 5] = [0.4, 0.7, 1.0, 0.7, 0.4];

/// Compute the height of each waveform bar for the current frame.
///
/// Parameters:
/// - audio_power_level: 0.0–1.0, the current mic input level
/// - waveform_phase: continuously incrementing phase for the idle pulse animation
///
/// Returns an array of 5 bar heights in pixels.
pub fn compute_waveform_bar_heights(
    audio_power_level: f32,
    waveform_phase: f64,
) -> [f32; WAVEFORM_BAR_COUNT] {
    let mut bar_heights = [0.0f32; WAVEFORM_BAR_COUNT];

    for (bar_index, height) in bar_heights.iter_mut().enumerate() {
        let profile = WAVEFORM_BAR_AMPLITUDE_PROFILE[bar_index];

        // Idle pulse: gentle sine wave when there's no audio input
        let idle_pulse = ((waveform_phase + bar_index as f64 * 0.35).sin() + 1.0)
            / 2.0
            * 1.5;

        // Audio-reactive height: power clamped, raised to a curve, scaled by profile
        let clamped_power = (audio_power_level * 2.85).min(1.0);
        let curved_power = clamped_power.powf(0.76);
        let audio_driven_height = curved_power * 10.0 * profile;

        *height = 3.0 + audio_driven_height + idle_pulse as f32;
    }

    bar_heights
}

/// Total width of the waveform (for centering).
pub fn waveform_total_width() -> f32 {
    WAVEFORM_BAR_COUNT as f32 * WAVEFORM_BAR_WIDTH
        + (WAVEFORM_BAR_COUNT as f32 - 1.0) * WAVEFORM_BAR_SPACING
}

/// Spinner parameters.
///
/// 14x14 arc (85% of a full ring), 2.5px stroke width.
/// Rotates continuously at 360° per 0.8 seconds.
pub const SPINNER_RADIUS: f32 = 7.0;
pub const SPINNER_STROKE_WIDTH: f32 = 2.5;
/// Arc sweep in degrees (85% of 360°).
pub const SPINNER_ARC_SWEEP_DEGREES: f32 = 306.0;

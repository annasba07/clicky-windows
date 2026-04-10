/// Transparent cursor overlay system for the Windows port.
///
/// Renders a blue triangle cursor, response text bubble, waveform bars, and spinner
/// on a transparent, click-through, always-on-top overlay window spanning the entire
/// virtual desktop. Animates the cursor along bezier arcs to [POINT:] targets.
///
/// Architecture:
///   - Dedicated OS thread with Win32 message pump (same pattern as tray.rs)
///   - Main tokio thread sends OverlayCommand via crossbeam-channel
///   - 60fps SetTimer drives the render loop
///   - Direct2D renders to a BGRA bitmap
///   - UpdateLayeredWindow provides per-pixel alpha transparency

pub mod animation;
pub mod cursor_visuals;
pub mod navigation;
pub mod renderer;
pub mod text_bubble;
pub mod window;

/// Commands sent from the main tokio thread to the overlay OS thread.
///
/// These mirror the voice pipeline stages in main.rs. The overlay thread
/// receives them via a crossbeam_channel::Receiver and updates its internal
/// state accordingly each frame.
#[derive(Debug, Clone)]
pub enum OverlayCommand {
    /// Update the current voice state (idle, listening, processing, responding).
    SetVoiceState(crate::state::VoiceState),

    /// Update the current audio power level (0.0–1.0) for waveform visualization.
    SetAudioPowerLevel(f32),

    /// Update the streaming response text displayed in the text bubble.
    SetStreamingResponseText(String),

    /// Show or hide the response text bubble.
    SetResponseBubbleVisible(bool),

    /// Fly the cursor to a target point on screen, optionally showing a navigation bubble.
    NavigateToTarget {
        target_x: f64,
        target_y: f64,
        bubble_text: Option<String>,
    },

    /// Show or hide the entire overlay (for transient cursor mode).
    SetOverlayVisible(bool),

    /// Shut down the overlay thread and clean up resources.
    Shutdown,
}

/// Navigation state machine for the cursor overlay.
///
/// Controls the cursor's lifecycle: following the mouse, flying to a target,
/// pointing at it with a bubble, then returning. Mirrors the macOS
/// OverlayWindow's pointAtElement / returnFromPointing behavior.
use super::animation::{
    self, OverlayPoint, CURSOR_FOLLOW_SPRING_FACTOR,
    CURSOR_OFFSET_X, CURSOR_OFFSET_Y, CURSOR_RESTING_ROTATION_DEGREES,
    RETURN_FLIGHT_CANCEL_DISTANCE,
};
use crate::state::VoiceState;
use rand::Rng;

/// Phrases shown when the cursor arrives at a POINT target.
/// Matches the macOS version's random phrase pool.
const ARRIVAL_PHRASES: &[&str] = &[
    "right here!",
    "this one!",
    "over here!",
    "here it is!",
    "this one right here!",
    "look here!",
    "right there!",
    "here!",
];

/// How long (in frames at 60fps) to hold the navigation bubble at the target.
const POINTING_HOLD_FRAME_COUNT: u32 = 180; // 3 seconds

/// How many frames for the bubble fade-out after the hold period.
const BUBBLE_FADE_OUT_FRAME_COUNT: u32 = 30; // 0.5 seconds

/// Frames for the overlay fade-in when using transient cursor mode.
const TRANSIENT_FADE_IN_FRAME_COUNT: u32 = 24; // 0.4 seconds

/// Frames for the overlay fade-out when using transient cursor mode.
const TRANSIENT_FADE_OUT_FRAME_COUNT: u32 = 24; // 0.4 seconds

/// Delay after TTS + pointing before fading out (transient mode), in frames.
const TRANSIENT_POST_INTERACTION_DELAY_FRAMES: u32 = 60; // 1 second

/// Character-by-character streaming speed for navigation bubble text.
/// Each character appears every 2-4 frames (30-60ms at 60fps).
const CHARS_PER_FRAME_MIN: f64 = 0.25; // 1 char per 4 frames = 67ms
const CHARS_PER_FRAME_MAX: f64 = 0.5; // 1 char per 2 frames = 33ms

/// The current phase of the cursor's navigation behavior.
#[derive(Debug, Clone)]
pub enum NavigationPhase {
    /// Cursor smoothly follows the mouse position.
    FollowingCursor,

    /// Cursor is flying along a bezier arc toward a target point.
    NavigatingToTarget {
        start_position: OverlayPoint,
        target_position: OverlayPoint,
        current_frame_index: u32,
        total_frame_count: u32,
        /// Text to show in the navigation bubble on arrival.
        bubble_text: Option<String>,
        /// The mouse position when the flight started (for return flight cancellation).
        mouse_position_at_flight_start: OverlayPoint,
    },

    /// Cursor has arrived at the target and is displaying the navigation bubble.
    PointingAtTarget {
        target_position: OverlayPoint,
        /// Frames remaining in the hold period.
        hold_frames_remaining: u32,
        /// The full bubble text.
        bubble_text: String,
        /// How many characters of the bubble text are currently visible
        /// (character-by-character reveal).
        visible_character_count: f64,
        /// The mouse position when the flight started (for return flight cancellation).
        mouse_position_at_flight_start: OverlayPoint,
    },

    /// Bubble is fading out after the hold period, before the return flight.
    BubbleFadingOut {
        target_position: OverlayPoint,
        fade_frames_remaining: u32,
        /// The mouse position when the flight started (for return flight cancellation).
        mouse_position_at_flight_start: OverlayPoint,
    },

    /// Cursor is flying back to the current mouse position after pointing.
    ReturningToCursor {
        start_position: OverlayPoint,
        /// Updated each frame to the current mouse position.
        target_position: OverlayPoint,
        current_frame_index: u32,
        total_frame_count: u32,
    },
}

/// Full state of the overlay's navigation and rendering.
pub struct OverlayNavigationState {
    /// Current navigation phase.
    pub phase: NavigationPhase,

    /// The current overlay cursor position (smoothed, in virtual desktop coordinates).
    pub cursor_position: OverlayPoint,

    /// The current rotation of the cursor triangle in degrees.
    pub cursor_rotation_degrees: f64,

    /// The current scale of the cursor triangle (1.0 = normal, up to 1.3 during flight).
    pub cursor_scale: f64,

    /// The current voice state (for choosing which visual to show).
    pub voice_state: VoiceState,

    /// Audio power level for waveform visualization (0.0–1.0).
    pub audio_power_level: f32,

    /// The streaming response text (updated progressively by Claude SSE).
    pub streaming_response_text: String,

    /// Whether the response text bubble is visible.
    pub is_response_bubble_visible: bool,

    /// Navigation bubble text (arrival phrase, shown character-by-character).
    pub navigation_bubble_text: String,

    /// How many characters of the navigation bubble are visible.
    pub navigation_bubble_visible_chars: usize,

    /// Navigation bubble opacity (0.0–1.0, fades out after hold period).
    pub navigation_bubble_opacity: f32,

    /// Whether the overlay is visible at all (for transient mode).
    pub is_overlay_visible: bool,

    /// Overlay-wide opacity (0–255, for transient fade in/out).
    pub overlay_opacity: u8,

    /// Whether a transient fade-in is in progress.
    transient_fade_in_frames_remaining: u32,

    /// Whether a transient fade-out is in progress.
    transient_fade_out_frames_remaining: u32,

    /// Post-interaction delay countdown before transient fade-out.
    transient_post_interaction_delay_remaining: u32,

    /// Whether we're in transient cursor mode (show only during interaction).
    pub is_transient_mode: bool,

    /// Spinner rotation angle (degrees, incremented each frame).
    pub spinner_angle_degrees: f64,

    /// Waveform animation phase (incremented each frame for idle pulse).
    pub waveform_phase: f64,
}

impl OverlayNavigationState {
    pub fn new() -> Self {
        Self {
            phase: NavigationPhase::FollowingCursor,
            cursor_position: OverlayPoint { x: 0.0, y: 0.0 },
            cursor_rotation_degrees: CURSOR_RESTING_ROTATION_DEGREES,
            cursor_scale: 1.0,
            voice_state: VoiceState::Idle,
            audio_power_level: 0.0,
            streaming_response_text: String::new(),
            is_response_bubble_visible: false,
            navigation_bubble_text: String::new(),
            navigation_bubble_visible_chars: 0,
            navigation_bubble_opacity: 0.0,
            is_overlay_visible: true,
            overlay_opacity: 255,
            transient_fade_in_frames_remaining: 0,
            transient_fade_out_frames_remaining: 0,
            transient_post_interaction_delay_remaining: 0,
            is_transient_mode: false,
            spinner_angle_degrees: 0.0,
            waveform_phase: 0.0,
        }
    }

    /// Advance the navigation state by one frame (~16.67ms at 60fps).
    ///
    /// Parameters:
    /// - current_mouse_position: the mouse's current position in virtual desktop coords
    pub fn advance_frame(&mut self, current_mouse_position: OverlayPoint) {
        // Always advance continuous animations
        self.spinner_angle_degrees =
            (self.spinner_angle_degrees + 360.0 / 48.0) % 360.0; // 0.8s per revolution at 60fps
        self.waveform_phase += 0.08;

        // Handle transient fade-in/out
        self.advance_transient_opacity();

        // Advance the navigation phase
        match self.phase.clone() {
            NavigationPhase::FollowingCursor => {
                self.advance_following_cursor(current_mouse_position);
            }
            NavigationPhase::NavigatingToTarget {
                start_position,
                target_position,
                current_frame_index,
                total_frame_count,
                bubble_text,
                mouse_position_at_flight_start,
            } => {
                self.advance_navigating_to_target(
                    start_position,
                    target_position,
                    current_frame_index,
                    total_frame_count,
                    bubble_text,
                    mouse_position_at_flight_start,
                );
            }
            NavigationPhase::PointingAtTarget {
                target_position,
                hold_frames_remaining,
                bubble_text,
                visible_character_count,
                mouse_position_at_flight_start,
            } => {
                self.advance_pointing_at_target(
                    target_position,
                    hold_frames_remaining,
                    bubble_text,
                    visible_character_count,
                    mouse_position_at_flight_start,
                );
            }
            NavigationPhase::BubbleFadingOut {
                target_position,
                fade_frames_remaining,
                mouse_position_at_flight_start,
            } => {
                self.advance_bubble_fading_out(
                    target_position,
                    fade_frames_remaining,
                    current_mouse_position,
                    mouse_position_at_flight_start,
                );
            }
            NavigationPhase::ReturningToCursor {
                start_position,
                current_frame_index,
                total_frame_count,
                ..
            } => {
                self.advance_returning_to_cursor(
                    start_position,
                    current_mouse_position,
                    current_frame_index,
                    total_frame_count,
                );
            }
        }
    }

    /// Start a bezier arc flight to a target point.
    pub fn navigate_to_target(
        &mut self,
        target: OverlayPoint,
        bubble_text: Option<String>,
        current_mouse_position: OverlayPoint,
    ) {
        let distance = self.cursor_position.distance_to(target);
        let duration_seconds = animation::flight_duration_seconds(distance);
        let total_frame_count = (duration_seconds * 60.0).round() as u32;

        self.phase = NavigationPhase::NavigatingToTarget {
            start_position: self.cursor_position,
            target_position: target,
            current_frame_index: 0,
            total_frame_count: total_frame_count.max(1),
            bubble_text,
            mouse_position_at_flight_start: current_mouse_position,
        };
    }

    /// Begin transient fade-in (when PTT is pressed and transient mode is active).
    pub fn begin_transient_fade_in(&mut self) {
        self.is_overlay_visible = true;
        self.transient_fade_in_frames_remaining = TRANSIENT_FADE_IN_FRAME_COUNT;
        self.transient_fade_out_frames_remaining = 0;
        self.transient_post_interaction_delay_remaining = 0;
    }

    /// Begin transient fade-out countdown (when TTS + pointing are complete).
    pub fn begin_transient_fade_out_countdown(&mut self) {
        self.transient_post_interaction_delay_remaining =
            TRANSIENT_POST_INTERACTION_DELAY_FRAMES;
    }

    // --- Private phase advancement methods ---

    fn advance_following_cursor(&mut self, mouse_position: OverlayPoint) {
        // Spring-smooth the cursor position toward the mouse + offset
        let target_x = mouse_position.x + CURSOR_OFFSET_X;
        let target_y = mouse_position.y + CURSOR_OFFSET_Y;

        self.cursor_position.x +=
            (target_x - self.cursor_position.x) * CURSOR_FOLLOW_SPRING_FACTOR;
        self.cursor_position.y +=
            (target_y - self.cursor_position.y) * CURSOR_FOLLOW_SPRING_FACTOR;

        // Settle rotation and scale to resting values
        self.cursor_rotation_degrees = CURSOR_RESTING_ROTATION_DEGREES;
        self.cursor_scale = 1.0;
    }

    fn advance_navigating_to_target(
        &mut self,
        start_position: OverlayPoint,
        target_position: OverlayPoint,
        current_frame_index: u32,
        total_frame_count: u32,
        bubble_text: Option<String>,
        mouse_position_at_flight_start: OverlayPoint,
    ) {
        let next_frame_index = current_frame_index + 1;

        if next_frame_index >= total_frame_count {
            // Flight complete — transition to PointingAtTarget
            self.cursor_position = target_position;
            self.cursor_rotation_degrees = CURSOR_RESTING_ROTATION_DEGREES;
            self.cursor_scale = 1.0;

            let arrival_text = bubble_text.unwrap_or_else(|| {
                let mut rng = rand::thread_rng();
                ARRIVAL_PHRASES[rng.gen_range(0..ARRIVAL_PHRASES.len())].to_string()
            });

            self.navigation_bubble_text = arrival_text.clone();
            self.navigation_bubble_visible_chars = 0;
            self.navigation_bubble_opacity = 1.0;

            self.phase = NavigationPhase::PointingAtTarget {
                target_position,
                hold_frames_remaining: POINTING_HOLD_FRAME_COUNT,
                bubble_text: arrival_text,
                visible_character_count: 0.0,
                mouse_position_at_flight_start,
            };
            return;
        }

        // Compute bezier frame
        let frame_result = animation::compute_bezier_frame(
            start_position,
            target_position,
            next_frame_index,
            total_frame_count,
        );

        self.cursor_position = frame_result.position;
        self.cursor_rotation_degrees = frame_result.rotation_degrees;
        self.cursor_scale = frame_result.scale;

        self.phase = NavigationPhase::NavigatingToTarget {
            start_position,
            target_position,
            current_frame_index: next_frame_index,
            total_frame_count,
            bubble_text,
            mouse_position_at_flight_start,
        };
    }

    fn advance_pointing_at_target(
        &mut self,
        target_position: OverlayPoint,
        hold_frames_remaining: u32,
        bubble_text: String,
        visible_character_count: f64,
        mouse_position_at_flight_start: OverlayPoint,
    ) {
        // Advance character-by-character reveal
        let mut rng = rand::thread_rng();
        let chars_this_frame =
            rng.gen_range(CHARS_PER_FRAME_MIN..=CHARS_PER_FRAME_MAX);
        let new_visible_count =
            (visible_character_count + chars_this_frame).min(bubble_text.len() as f64);

        self.navigation_bubble_visible_chars = new_visible_count as usize;

        // Scale spring: 0.5 → 1.0 on first visible character
        if visible_character_count < 1.0 && new_visible_count >= 1.0 {
            self.cursor_scale = 0.5;
        }
        if self.cursor_scale < 1.0 {
            self.cursor_scale += (1.0 - self.cursor_scale) * 0.15;
            if (self.cursor_scale - 1.0).abs() < 0.01 {
                self.cursor_scale = 1.0;
            }
        }

        if hold_frames_remaining == 0 {
            // Hold period complete — transition to bubble fade-out
            self.phase = NavigationPhase::BubbleFadingOut {
                target_position,
                fade_frames_remaining: BUBBLE_FADE_OUT_FRAME_COUNT,
                mouse_position_at_flight_start,
            };
            return;
        }

        self.phase = NavigationPhase::PointingAtTarget {
            target_position,
            hold_frames_remaining: hold_frames_remaining - 1,
            bubble_text,
            visible_character_count: new_visible_count,
            mouse_position_at_flight_start,
        };
    }

    fn advance_bubble_fading_out(
        &mut self,
        target_position: OverlayPoint,
        fade_frames_remaining: u32,
        current_mouse_position: OverlayPoint,
        mouse_position_at_flight_start: OverlayPoint,
    ) {
        // Update bubble opacity
        self.navigation_bubble_opacity =
            fade_frames_remaining as f32 / BUBBLE_FADE_OUT_FRAME_COUNT as f32;

        if fade_frames_remaining == 0 {
            // Fade complete — start return flight
            self.navigation_bubble_opacity = 0.0;
            self.navigation_bubble_text.clear();
            self.navigation_bubble_visible_chars = 0;

            self.start_return_flight(
                target_position,
                current_mouse_position,
                mouse_position_at_flight_start,
            );
            return;
        }

        self.phase = NavigationPhase::BubbleFadingOut {
            target_position,
            fade_frames_remaining: fade_frames_remaining - 1,
            mouse_position_at_flight_start,
        };
    }

    fn start_return_flight(
        &mut self,
        from_position: OverlayPoint,
        current_mouse_position: OverlayPoint,
        mouse_position_at_flight_start: OverlayPoint,
    ) {
        // If the mouse has moved significantly since the flight started,
        // skip the return flight and snap back to following the cursor.
        let mouse_movement_distance = mouse_position_at_flight_start
            .distance_to(current_mouse_position);
        if mouse_movement_distance > RETURN_FLIGHT_CANCEL_DISTANCE {
            self.phase = NavigationPhase::FollowingCursor;
            return;
        }

        let target = OverlayPoint {
            x: current_mouse_position.x + CURSOR_OFFSET_X,
            y: current_mouse_position.y + CURSOR_OFFSET_Y,
        };
        let distance = from_position.distance_to(target);
        let duration_seconds = animation::flight_duration_seconds(distance);
        let total_frame_count = (duration_seconds * 60.0).round() as u32;

        self.phase = NavigationPhase::ReturningToCursor {
            start_position: from_position,
            target_position: target,
            current_frame_index: 0,
            total_frame_count: total_frame_count.max(1),
        };
    }

    fn advance_returning_to_cursor(
        &mut self,
        start_position: OverlayPoint,
        current_mouse_position: OverlayPoint,
        current_frame_index: u32,
        total_frame_count: u32,
    ) {
        let next_frame_index = current_frame_index + 1;

        // Update the return target to track the mouse as it moves
        let updated_target = OverlayPoint {
            x: current_mouse_position.x + CURSOR_OFFSET_X,
            y: current_mouse_position.y + CURSOR_OFFSET_Y,
        };

        if next_frame_index >= total_frame_count {
            // Return flight complete — transition to following cursor
            self.cursor_position = updated_target;
            self.cursor_rotation_degrees = CURSOR_RESTING_ROTATION_DEGREES;
            self.cursor_scale = 1.0;
            self.phase = NavigationPhase::FollowingCursor;
            return;
        }

        let frame_result = animation::compute_bezier_frame(
            start_position,
            updated_target,
            next_frame_index,
            total_frame_count,
        );

        self.cursor_position = frame_result.position;
        self.cursor_rotation_degrees = frame_result.rotation_degrees;
        self.cursor_scale = frame_result.scale;

        self.phase = NavigationPhase::ReturningToCursor {
            start_position,
            target_position: updated_target,
            current_frame_index: next_frame_index,
            total_frame_count,
        };
    }

    fn advance_transient_opacity(&mut self) {
        if self.transient_fade_in_frames_remaining > 0 {
            self.transient_fade_in_frames_remaining -= 1;
            let progress = 1.0
                - (self.transient_fade_in_frames_remaining as f32
                    / TRANSIENT_FADE_IN_FRAME_COUNT as f32);
            self.overlay_opacity = (progress * 255.0) as u8;
        }

        if self.transient_post_interaction_delay_remaining > 0 {
            self.transient_post_interaction_delay_remaining -= 1;
            if self.transient_post_interaction_delay_remaining == 0
                && self.is_transient_mode
            {
                self.transient_fade_out_frames_remaining =
                    TRANSIENT_FADE_OUT_FRAME_COUNT;
            }
        }

        if self.transient_fade_out_frames_remaining > 0 {
            self.transient_fade_out_frames_remaining -= 1;
            let progress = self.transient_fade_out_frames_remaining as f32
                / TRANSIENT_FADE_OUT_FRAME_COUNT as f32;
            self.overlay_opacity = (progress * 255.0) as u8;
            if self.transient_fade_out_frames_remaining == 0 {
                self.is_overlay_visible = false;
            }
        }
    }

    /// Whether the cursor is currently in a flight (navigating or returning).
    pub fn is_in_flight(&self) -> bool {
        matches!(
            self.phase,
            NavigationPhase::NavigatingToTarget { .. }
                | NavigationPhase::ReturningToCursor { .. }
        )
    }

    /// Whether the navigation bubble should be drawn.
    pub fn should_draw_navigation_bubble(&self) -> bool {
        !self.navigation_bubble_text.is_empty()
            && self.navigation_bubble_opacity > 0.01
    }
}

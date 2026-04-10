/// Bezier arc flight animation math.
///
/// Ported line-for-line from OverlayWindow.swift:495-568.
/// The cursor flies along a quadratic bezier curve with smoothstep easing,
/// a parabolic scale pulse, and tangent-based rotation.

/// A 2D point used throughout the overlay animation system.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayPoint {
    pub x: f64,
    pub y: f64,
}

impl OverlayPoint {
    pub fn distance_to(&self, other: OverlayPoint) -> f64 {
        let delta_x = other.x - self.x;
        let delta_y = other.y - self.y;
        (delta_x * delta_x + delta_y * delta_y).sqrt()
    }
}

/// The result of computing one frame of the bezier arc flight.
#[derive(Debug, Clone, Copy)]
pub struct BezierFrameResult {
    /// The cursor position for this frame.
    pub position: OverlayPoint,
    /// The rotation angle in degrees (tangent to the curve).
    pub rotation_degrees: f64,
    /// The scale factor (pulses 1.0 → 1.3 → 1.0 across the flight).
    pub scale: f64,
}

/// Compute the cursor position, rotation, and scale for one frame of a bezier arc flight.
///
/// Ported from OverlayWindow.swift:495-568 — same math, same variable names.
///
/// Parameters:
/// - start_position: where the flight begins (cursor's current position)
/// - end_position: where the flight ends (the [POINT:] target)
/// - current_frame_index: which frame we're on (0..total_frame_count)
/// - total_frame_count: total number of frames in the flight
pub fn compute_bezier_frame(
    start_position: OverlayPoint,
    end_position: OverlayPoint,
    current_frame_index: u32,
    total_frame_count: u32,
) -> BezierFrameResult {
    let linear_progress = current_frame_index as f64 / total_frame_count as f64;

    // Smoothstep easing (Hermite interpolation): 3t² - 2t³
    // Makes the flight start slow, accelerate through the middle, and decelerate at the end.
    let smoothed_progress =
        linear_progress * linear_progress * (3.0 - 2.0 * linear_progress);
    let one_minus_smoothed = 1.0 - smoothed_progress;

    // Arc control point: midpoint between start and end, lifted upward by 20% of
    // the distance (capped at 80px). This creates the arc shape.
    let distance = start_position.distance_to(end_position);
    let arc_lift_height = (distance * 0.2).min(80.0);
    let midpoint = OverlayPoint {
        x: (start_position.x + end_position.x) / 2.0,
        y: (start_position.y + end_position.y) / 2.0,
    };
    let control_point = OverlayPoint {
        x: midpoint.x,
        y: midpoint.y - arc_lift_height,
    };

    // Quadratic Bezier: B(t) = (1-t)² P₀ + 2(1-t)t P₁ + t² P₂
    let bezier_x = one_minus_smoothed * one_minus_smoothed * start_position.x
        + 2.0 * one_minus_smoothed * smoothed_progress * control_point.x
        + smoothed_progress * smoothed_progress * end_position.x;
    let bezier_y = one_minus_smoothed * one_minus_smoothed * start_position.y
        + 2.0 * one_minus_smoothed * smoothed_progress * control_point.y
        + smoothed_progress * smoothed_progress * end_position.y;

    // Tangent for rotation: B'(t) = 2(1-t)(P₁-P₀) + 2t(P₂-P₁)
    // The cursor rotates to face the direction of travel.
    let tangent_x = 2.0 * one_minus_smoothed * (control_point.x - start_position.x)
        + 2.0 * smoothed_progress * (end_position.x - control_point.x);
    let tangent_y = 2.0 * one_minus_smoothed * (control_point.y - start_position.y)
        + 2.0 * smoothed_progress * (end_position.y - control_point.y);
    let rotation_radians =
        tangent_y.atan2(tangent_x) + std::f64::consts::FRAC_PI_2;

    // Scale pulse: sinusoidal 1.0 → 1.3 → 1.0 across the flight.
    // Makes the cursor "bulge" at the peak of the arc.
    let scale_pulse = (linear_progress * std::f64::consts::PI).sin();
    let flight_scale = 1.0 + scale_pulse * 0.3;

    BezierFrameResult {
        position: OverlayPoint {
            x: bezier_x,
            y: bezier_y,
        },
        rotation_degrees: rotation_radians.to_degrees(),
        scale: flight_scale,
    }
}

/// Calculate the flight duration in seconds based on distance.
///
/// From OverlayWindow.swift:510 — longer flights take more time,
/// clamped to a comfortable 0.6–1.4 second range.
pub fn flight_duration_seconds(distance: f64) -> f64 {
    (distance / 800.0).clamp(0.6, 1.4)
}

/// The resting rotation of the cursor triangle in degrees.
/// Matches the macOS overlay's default cursor angle.
pub const CURSOR_RESTING_ROTATION_DEGREES: f64 = -35.0;

/// Spring-smoothing factor for cursor following (0.0 = no smoothing, 1.0 = instant).
/// Lower values create a softer, more organic follow.
pub const CURSOR_FOLLOW_SPRING_FACTOR: f64 = 0.25;

/// Offset of the cursor triangle from the actual mouse position.
/// Positive X = right, positive Y = down.
pub const CURSOR_OFFSET_X: f64 = 35.0;
pub const CURSOR_OFFSET_Y: f64 = 25.0;

/// Minimum mouse movement distance (in pixels) to cancel a return flight
/// and snap the overlay cursor back to following the mouse.
pub const RETURN_FLIGHT_CANCEL_DISTANCE: f64 = 100.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bezier_start_and_end_positions() {
        let start = OverlayPoint { x: 100.0, y: 100.0 };
        let end = OverlayPoint { x: 500.0, y: 300.0 };

        // First frame should be at the start
        let first_frame = compute_bezier_frame(start, end, 0, 60);
        assert!((first_frame.position.x - start.x).abs() < 0.01);
        assert!((first_frame.position.y - start.y).abs() < 0.01);

        // Last frame should be at the end
        let last_frame = compute_bezier_frame(start, end, 60, 60);
        assert!((last_frame.position.x - end.x).abs() < 0.01);
        assert!((last_frame.position.y - end.y).abs() < 0.01);
    }

    #[test]
    fn test_scale_pulse_peaks_at_midpoint() {
        let start = OverlayPoint { x: 0.0, y: 0.0 };
        let end = OverlayPoint { x: 800.0, y: 0.0 };

        let mid_frame = compute_bezier_frame(start, end, 30, 60);
        // Scale should be at or near its peak (1.3) at the midpoint
        assert!(mid_frame.scale > 1.2);
        assert!(mid_frame.scale <= 1.3 + 0.01);
    }

    #[test]
    fn test_flight_duration_clamping() {
        // Very short distance
        assert!((flight_duration_seconds(10.0) - 0.6).abs() < 0.01);
        // Medium distance
        assert!((flight_duration_seconds(800.0) - 1.0).abs() < 0.01);
        // Very long distance
        assert!((flight_duration_seconds(5000.0) - 1.4).abs() < 0.01);
    }

    #[test]
    fn test_arc_lifts_above_straight_line() {
        let start = OverlayPoint { x: 0.0, y: 200.0 };
        let end = OverlayPoint { x: 400.0, y: 200.0 };

        // At midpoint, the arc should lift above (lower Y) the straight line
        let mid_frame = compute_bezier_frame(start, end, 30, 60);
        assert!(mid_frame.position.y < 200.0);
    }
}

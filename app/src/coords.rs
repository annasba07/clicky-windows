/// Coordinate mapping from Claude's screenshot space to Windows virtual desktop space.
///
/// Rust equivalent of the coordinate pipeline in CompanionManager.swift:648-674.
///
/// Coordinate spaces involved:
///   1. Claude screenshot space: top-left origin (0,0), dimensions match the JPEG sent
///   2. Display physical pixels: top-left origin, dimensions from GetMonitorInfoW
///   3. Virtual desktop space: top-left origin, monitors offset by rcMonitor origin
///
/// On Windows, all three spaces share a top-left origin convention, so there is
/// NO Y-axis inversion (unlike the macOS version which must flip for AppKit's
/// bottom-left origin). This makes the mapping simpler.
use crate::screen_capture::ScreenCapture;

/// A 2D point in any coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

/// Map a point from Claude's screenshot coordinate space to Windows virtual desktop space.
///
/// Parameters:
/// - claude_point: The (x, y) from a [POINT:x,y:...] tag in screenshot pixels
/// - screen_capture: The ScreenCapture from which Claude saw this screen
///
/// Returns the point in virtual desktop pixel coordinates (suitable for SetCursorPos
/// or overlay window positioning).
pub fn claude_point_to_virtual_desktop(
    claude_point: ScreenPoint,
    screen_capture: &ScreenCapture,
) -> ScreenPoint {
    let screenshot_width = screen_capture.screenshot_width_pixels as f64;
    let screenshot_height = screen_capture.screenshot_height_pixels as f64;
    let display_width = screen_capture.display_width_physical_pixels as f64;
    let display_height = screen_capture.display_height_physical_pixels as f64;

    // Step 1: Clamp to the screenshot's pixel bounds
    let clamped_x = claude_point.x.clamp(0.0, screenshot_width);
    let clamped_y = claude_point.y.clamp(0.0, screenshot_height);

    // Step 2: Scale from screenshot pixels to display physical pixels
    let display_local_x = clamped_x * (display_width / screenshot_width);
    let display_local_y = clamped_y * (display_height / screenshot_height);

    // Step 3: Offset by the monitor's origin in virtual desktop space
    // Windows uses top-left origin for both screenshot and desktop space,
    // so NO Y-flip is needed (unlike macOS AppKit which uses bottom-left).
    ScreenPoint {
        x: display_local_x + screen_capture.display_origin_x as f64,
        y: display_local_y + screen_capture.display_origin_y as f64,
    }
}

/// Find the ScreenCapture that matches a given 1-based screen number from a [POINT:] tag.
///
/// If screen_number is None or out of range, returns the first capture (cursor screen).
/// This matches the macOS fallback behavior at CompanionManager.swift:642.
pub fn find_target_screen_capture<'a>(
    screen_captures: &'a [ScreenCapture],
    screen_number: Option<u32>,
) -> Option<&'a ScreenCapture> {
    if screen_captures.is_empty() {
        return None;
    }

    match screen_number {
        Some(number) if number >= 1 && (number as usize) <= screen_captures.len() => {
            screen_captures.get((number - 1) as usize)
        }
        _ => screen_captures.first(), // Default to cursor screen (always index 0)
    }
}

/// Check if a point falls within a monitor's bounds (using its virtual desktop coordinates).
/// Uses midpoint-containment only — no floating-point equality, fixing the macOS
/// fragility at OverlayWindow.swift:380-383.
pub fn is_point_on_monitor(point: ScreenPoint, screen_capture: &ScreenCapture) -> bool {
    let left = screen_capture.display_origin_x as f64;
    let top = screen_capture.display_origin_y as f64;
    let right = left + screen_capture.display_width_physical_pixels as f64;
    let bottom = top + screen_capture.display_height_physical_pixels as f64;

    point.x >= left && point.x < right && point.y >= top && point.y < bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_capture(
        screenshot_width: u32,
        screenshot_height: u32,
        display_width: u32,
        display_height: u32,
        origin_x: i32,
        origin_y: i32,
    ) -> ScreenCapture {
        ScreenCapture {
            image_data: vec![],
            label: String::new(),
            is_cursor_screen: true,
            display_width_physical_pixels: display_width,
            display_height_physical_pixels: display_height,
            display_origin_x: origin_x,
            display_origin_y: origin_y,
            screenshot_width_pixels: screenshot_width,
            screenshot_height_pixels: screenshot_height,
        }
    }

    #[test]
    fn test_single_monitor_identity_mapping() {
        // 1920x1080 monitor, screenshot downscaled to 1280x720
        let capture = make_test_capture(1280, 720, 1920, 1080, 0, 0);
        let result = claude_point_to_virtual_desktop(
            ScreenPoint { x: 640.0, y: 360.0 },
            &capture,
        );
        // (640/1280)*1920 = 960, (360/720)*1080 = 540
        assert!((result.x - 960.0).abs() < 0.01);
        assert!((result.y - 540.0).abs() < 0.01);
    }

    #[test]
    fn test_second_monitor_offset() {
        // Second monitor at (1920, 0) in virtual desktop
        let capture = make_test_capture(1280, 720, 1920, 1080, 1920, 0);
        let result = claude_point_to_virtual_desktop(
            ScreenPoint { x: 0.0, y: 0.0 },
            &capture,
        );
        // Top-left of second monitor = (1920, 0)
        assert!((result.x - 1920.0).abs() < 0.01);
        assert!((result.y - 0.0).abs() < 0.01);
    }

    #[test]
    fn test_clamping() {
        let capture = make_test_capture(1280, 720, 1920, 1080, 0, 0);
        let result = claude_point_to_virtual_desktop(
            ScreenPoint { x: -50.0, y: 9999.0 },
            &capture,
        );
        // x clamped to 0, y clamped to 720 → (0, 1080)
        assert!((result.x - 0.0).abs() < 0.01);
        assert!((result.y - 1080.0).abs() < 0.01);
    }
}

/// Text bubble rendering parameters for the cursor overlay.
///
/// Two types of text bubble:
///   1. Response bubble: shows Claude's streaming response text next to the cursor
///   2. Navigation bubble: shows arrival phrases when cursor reaches a POINT target
///
/// Both use DirectWrite for text layout and Direct2D for the dark rounded-rect
/// background with subtle border and shadow.

/// Response text bubble layout parameters.
pub const RESPONSE_BUBBLE_MAX_CONTENT_WIDTH: f32 = 300.0;
pub const RESPONSE_BUBBLE_HORIZONTAL_PADDING: f32 = 14.0;
pub const RESPONSE_BUBBLE_VERTICAL_PADDING: f32 = 10.0;

/// Offset of the response bubble from the cursor position.
pub const RESPONSE_BUBBLE_OFFSET_X: f32 = 22.0;
pub const RESPONSE_BUBBLE_OFFSET_Y: f32 = 6.0;

/// Navigation bubble layout parameters (smaller than response bubble).
pub const NAVIGATION_BUBBLE_MAX_CONTENT_WIDTH: f32 = 200.0;
pub const NAVIGATION_BUBBLE_HORIZONTAL_PADDING: f32 = 10.0;
pub const NAVIGATION_BUBBLE_VERTICAL_PADDING: f32 = 6.0;
pub const NAVIGATION_BUBBLE_OFFSET_X: f32 = 20.0;
pub const NAVIGATION_BUBBLE_OFFSET_Y: f32 = -20.0;

/// Font settings — Segoe UI, the standard Windows UI font.
pub const FONT_FAMILY: &str = "Segoe UI";
pub const RESPONSE_FONT_SIZE: f32 = 13.0;
pub const NAVIGATION_FONT_SIZE: f32 = 12.0;
pub const LINE_SPACING: f32 = 3.0;

/// Background color: dark semi-transparent.
/// RGBA(30, 30, 30, 242) — same tone as macOS overlay.
#[cfg(windows)]
pub fn bubble_background_color() -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: 30.0 / 255.0,
        g: 30.0 / 255.0,
        b: 30.0 / 255.0,
        a: 242.0 / 255.0,
    }
}

/// Border color: subtle white.
#[cfg(windows)]
pub fn bubble_border_color() -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 0.12,
    }
}

/// Text color: white.
#[cfg(windows)]
pub fn bubble_text_color() -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    }
}

/// Shadow color: black semi-transparent.
#[cfg(windows)]
pub fn bubble_shadow_color() -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.4,
    }
}

/// Corner radius for bubble rounded rectangles.
pub const BUBBLE_CORNER_RADIUS: f32 = 8.0;

/// Shadow offset behind the bubble.
pub const BUBBLE_SHADOW_OFFSET_X: f32 = 2.0;
pub const BUBBLE_SHADOW_OFFSET_Y: f32 = 3.0;
pub const BUBBLE_SHADOW_EXTRA_SIZE: f32 = 4.0;

/// Computed bubble dimensions after text layout.
///
/// Used by the renderer to position and size the bubble rectangle.
#[derive(Debug, Clone, Copy)]
pub struct BubbleDimensions {
    /// Total bubble width including padding.
    pub width: f32,
    /// Total bubble height including padding.
    pub height: f32,
}

/// Compute the bubble dimensions for a given text width and height.
///
/// Parameters:
/// - text_width: the width of the laid-out text from DirectWrite
/// - text_height: the height of the laid-out text from DirectWrite
/// - is_navigation_bubble: if true, uses navigation bubble padding
pub fn compute_bubble_dimensions(
    text_width: f32,
    text_height: f32,
    is_navigation_bubble: bool,
) -> BubbleDimensions {
    let (horizontal_padding, vertical_padding) = if is_navigation_bubble {
        (
            NAVIGATION_BUBBLE_HORIZONTAL_PADDING,
            NAVIGATION_BUBBLE_VERTICAL_PADDING,
        )
    } else {
        (
            RESPONSE_BUBBLE_HORIZONTAL_PADDING,
            RESPONSE_BUBBLE_VERTICAL_PADDING,
        )
    };

    BubbleDimensions {
        width: text_width + horizontal_padding * 2.0,
        height: text_height + vertical_padding * 2.0,
    }
}

/// Determine whether to flip the bubble to the left or upward based on
/// screen edge proximity.
///
/// Parameters:
/// - cursor_x, cursor_y: cursor position in virtual desktop coords
/// - bubble_width, bubble_height: computed bubble dimensions
/// - screen_width, screen_height: virtual desktop size
///
/// Returns (flip_horizontal, flip_vertical).
pub fn compute_bubble_flip(
    cursor_x: f32,
    cursor_y: f32,
    bubble_width: f32,
    bubble_height: f32,
    screen_width: f32,
    screen_height: f32,
) -> (bool, bool) {
    let flip_horizontal =
        cursor_x + RESPONSE_BUBBLE_OFFSET_X + bubble_width > screen_width;
    let flip_vertical =
        cursor_y + RESPONSE_BUBBLE_OFFSET_Y + bubble_height > screen_height;

    (flip_horizontal, flip_vertical)
}

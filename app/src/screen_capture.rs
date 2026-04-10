/// Multi-monitor screen capture via Windows.Graphics.Capture (Win10 1903+).
///
/// Rust equivalent of CompanionScreenCaptureUtility.swift.
/// Captures each connected monitor as a JPEG image at max 1280px dimension,
/// labels them for Claude (cursor screen first, with dimension annotations).
use anyhow::{Context, Result};
use tracing::{info, warn};

/// A captured screenshot from a single monitor.
#[derive(Debug, Clone)]
pub struct ScreenCapture {
    /// JPEG-encoded image data.
    pub image_data: Vec<u8>,

    /// Human-readable label for Claude (includes "cursor is here", dimensions, etc.).
    pub label: String,

    /// Whether the mouse cursor was on this screen at capture time.
    pub is_cursor_screen: bool,

    /// The monitor's physical pixel dimensions in virtual desktop space.
    pub display_width_physical_pixels: u32,
    pub display_height_physical_pixels: u32,

    /// The monitor's origin in the virtual desktop coordinate system.
    pub display_origin_x: i32,
    pub display_origin_y: i32,

    /// The actual pixel dimensions of the captured screenshot (after downscaling to 1280px max).
    pub screenshot_width_pixels: u32,
    pub screenshot_height_pixels: u32,
}

/// Maximum dimension (width or height) for screenshots sent to Claude.
/// Matches CompanionScreenCaptureUtility.swift:84.
const MAX_SCREENSHOT_DIMENSION: u32 = 1280;

/// JPEG compression quality (0–100). 80 matches the macOS 0.8 compression factor.
const JPEG_QUALITY: u8 = 80;

/// Capture all connected monitors and return labeled screenshots.
///
/// The cursor's screen is always returned first in the list, matching the
/// macOS behavior (CompanionScreenCaptureUtility.swift:61-68).
pub async fn capture_all_monitors() -> Result<Vec<ScreenCapture>> {
    #[cfg(windows)]
    {
        capture_all_monitors_windows().await
    }
    #[cfg(not(windows))]
    {
        // Stub for non-Windows development: return a single fake screenshot
        warn!("[screen_capture] Non-Windows stub — returning placeholder");
        Ok(vec![ScreenCapture {
            image_data: create_placeholder_jpeg(1280, 800)?,
            label: "user's screen (cursor is here) (image dimensions: 1280x800 pixels)"
                .to_string(),
            is_cursor_screen: true,
            display_width_physical_pixels: 1920,
            display_height_physical_pixels: 1080,
            display_origin_x: 0,
            display_origin_y: 0,
            screenshot_width_pixels: 1280,
            screenshot_height_pixels: 800,
        }])
    }
}

#[cfg(windows)]
async fn capture_all_monitors_windows() -> Result<Vec<ScreenCapture>> {
    use windows::Win32::Foundation::{BOOL, LPARAM, POINT, RECT, TRUE};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    // Get cursor position to determine which monitor is the "cursor screen"
    let mut cursor_position = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor_position);
    }

    // Enumerate all monitors
    let mut monitor_infos: Vec<MonitorInfo> = Vec::new();

    unsafe extern "system" fn enum_monitors_callback(
        monitor_handle: HMONITOR,
        _device_context: HDC,
        _monitor_rect: *mut RECT,
        user_data: LPARAM,
    ) -> BOOL {
        let monitors = &mut *(user_data.0 as *mut Vec<MonitorInfo>);

        let mut monitor_info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(monitor_handle, &mut monitor_info).as_bool() {
            monitors.push(MonitorInfo {
                handle: monitor_handle,
                work_rect: monitor_info.rcMonitor,
                is_primary: (monitor_info.dwFlags & 1) != 0, // MONITORINFOF_PRIMARY
            });
        }

        TRUE
    }

    unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitors_callback),
            LPARAM(&mut monitor_infos as *mut _ as isize),
        )?;
    }

    if monitor_infos.is_empty() {
        anyhow::bail!("No monitors found");
    }

    info!("[screen_capture] Found {} monitor(s)", monitor_infos.len());

    // Determine which monitor contains the cursor
    for monitor in &mut monitor_infos {
        let rect = &monitor.work_rect;
        monitor.contains_cursor = cursor_position.x >= rect.left
            && cursor_position.x < rect.right
            && cursor_position.y >= rect.top
            && cursor_position.y < rect.bottom;
    }

    // Sort: cursor screen first (matches macOS behavior)
    monitor_infos.sort_by(|a, b| b.contains_cursor.cmp(&a.contains_cursor));

    // Capture each monitor
    let total_monitor_count = monitor_infos.len();
    let mut captures: Vec<ScreenCapture> = Vec::with_capacity(total_monitor_count);

    for (monitor_index, monitor) in monitor_infos.iter().enumerate() {
        let monitor_width =
            (monitor.work_rect.right - monitor.work_rect.left) as u32;
        let monitor_height =
            (monitor.work_rect.bottom - monitor.work_rect.top) as u32;

        // Calculate scaled dimensions (max 1280px on longest side)
        let (screenshot_width, screenshot_height) =
            calculate_scaled_dimensions(monitor_width, monitor_height);

        // Capture the monitor contents using GDI BitBlt
        // (Windows.Graphics.Capture requires more setup; GDI works for v1)
        let image_data = capture_monitor_gdi(
            monitor.work_rect,
            screenshot_width,
            screenshot_height,
        )?;

        // Build the label string matching macOS format
        let label = build_screen_label(
            monitor.contains_cursor,
            monitor_index + 1, // 1-based index
            total_monitor_count,
            screenshot_width,
            screenshot_height,
        );

        captures.push(ScreenCapture {
            image_data,
            label,
            is_cursor_screen: monitor.contains_cursor,
            display_width_physical_pixels: monitor_width,
            display_height_physical_pixels: monitor_height,
            display_origin_x: monitor.work_rect.left,
            display_origin_y: monitor.work_rect.top,
            screenshot_width_pixels: screenshot_width,
            screenshot_height_pixels: screenshot_height,
        });
    }

    info!(
        "[screen_capture] Captured {} monitor(s)",
        captures.len()
    );
    Ok(captures)
}

#[cfg(windows)]
struct MonitorInfo {
    handle: windows::Win32::Graphics::Gdi::HMONITOR,
    work_rect: windows::Win32::Foundation::RECT,
    is_primary: bool,
    contains_cursor: bool,
}

#[cfg(windows)]
impl Default for MonitorInfo {
    fn default() -> Self {
        Self {
            handle: windows::Win32::Graphics::Gdi::HMONITOR::default(),
            work_rect: windows::Win32::Foundation::RECT::default(),
            is_primary: false,
            contains_cursor: false,
        }
    }
}

/// Capture a monitor region using GDI BitBlt and encode as JPEG.
///
/// This is a v1 implementation using the legacy GDI approach. For v2,
/// switch to Windows.Graphics.Capture for better DWM/HDR compatibility.
#[cfg(windows)]
fn capture_monitor_gdi(
    monitor_rect: windows::Win32::Foundation::RECT,
    target_width: u32,
    target_height: u32,
) -> Result<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDCW, DeleteDC,
        DeleteObject, GetDIBits, SelectObject, SetStretchBltMode, StretchBlt,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, SRCCOPY,
    };

    let source_width = (monitor_rect.right - monitor_rect.left) as i32;
    let source_height = (monitor_rect.bottom - monitor_rect.top) as i32;

    unsafe {
        // Create a device context for the entire screen
        let screen_dc =
            CreateDCW(windows::core::w!("DISPLAY"), None, None, None)?;
        let memory_dc = CreateCompatibleDC(Some(screen_dc))?;

        // Create a bitmap for the scaled output
        let bitmap = CreateCompatibleBitmap(
            screen_dc,
            target_width as i32,
            target_height as i32,
        )?;
        let old_bitmap = SelectObject(memory_dc, bitmap);

        // High-quality scaling
        SetStretchBltMode(memory_dc, HALFTONE)?;

        // Capture and scale in one step
        StretchBlt(
            memory_dc,
            0,
            0,
            target_width as i32,
            target_height as i32,
            screen_dc,
            monitor_rect.left,
            monitor_rect.top,
            source_width,
            source_height,
            SRCCOPY,
        )?;

        // Read the bitmap pixels into a buffer
        let mut bitmap_info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: target_width as i32,
                biHeight: -(target_height as i32), // Negative = top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let pixel_byte_count = (target_width * target_height * 4) as usize;
        let mut pixel_buffer: Vec<u8> = vec![0; pixel_byte_count];

        GetDIBits(
            memory_dc,
            bitmap,
            0,
            target_height,
            Some(pixel_buffer.as_mut_ptr() as *mut _),
            &mut bitmap_info,
            DIB_RGB_COLORS,
        );

        // Clean up GDI objects
        SelectObject(memory_dc, old_bitmap);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(memory_dc);
        let _ = DeleteDC(screen_dc);

        // Convert BGRA → RGB and encode as JPEG
        let rgb_buffer = bgra_to_rgb(&pixel_buffer, target_width, target_height);
        encode_rgb_to_jpeg(&rgb_buffer, target_width, target_height)
    }
}

/// Convert BGRA pixel buffer to RGB (image crate expects RGB).
fn bgra_to_rgb(bgra_pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    let pixel_count = (width * height) as usize;
    let mut rgb_buffer = Vec::with_capacity(pixel_count * 3);
    for pixel_index in 0..pixel_count {
        let offset = pixel_index * 4;
        rgb_buffer.push(bgra_pixels[offset + 2]); // R
        rgb_buffer.push(bgra_pixels[offset + 1]); // G
        rgb_buffer.push(bgra_pixels[offset]);     // B
    }
    rgb_buffer
}

/// Encode RGB pixel data as JPEG.
fn encode_rgb_to_jpeg(rgb_pixels: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    use image::codecs::jpeg::JpegEncoder;
    use image::ColorType;
    use std::io::Cursor;

    let mut jpeg_output_buffer = Cursor::new(Vec::new());
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg_output_buffer, JPEG_QUALITY);
    encoder
        .encode(rgb_pixels, width, height, ColorType::Rgb8.into())
        .context("JPEG encoding failed")?;

    Ok(jpeg_output_buffer.into_inner())
}

/// Create a placeholder JPEG (solid gray) for non-Windows development.
#[allow(dead_code)]
fn create_placeholder_jpeg(width: u32, height: u32) -> Result<Vec<u8>> {
    let pixel_count = (width * height) as usize;
    let rgb_pixels: Vec<u8> = vec![128; pixel_count * 3]; // Gray
    encode_rgb_to_jpeg(&rgb_pixels, width, height)
}

/// Calculate the scaled dimensions keeping aspect ratio within MAX_SCREENSHOT_DIMENSION.
/// Matches CompanionScreenCaptureUtility.swift:83-92.
fn calculate_scaled_dimensions(source_width: u32, source_height: u32) -> (u32, u32) {
    let aspect_ratio = source_width as f64 / source_height as f64;
    if source_width >= source_height {
        let scaled_width = MAX_SCREENSHOT_DIMENSION;
        let scaled_height = (MAX_SCREENSHOT_DIMENSION as f64 / aspect_ratio) as u32;
        (scaled_width, scaled_height)
    } else {
        let scaled_height = MAX_SCREENSHOT_DIMENSION;
        let scaled_width = (MAX_SCREENSHOT_DIMENSION as f64 * aspect_ratio) as u32;
        (scaled_width, scaled_height)
    }
}

/// Build the screen label string matching the macOS format.
/// Matches CompanionScreenCaptureUtility.swift:103-111 + CompanionManager.swift:603-605.
fn build_screen_label(
    is_cursor_screen: bool,
    screen_number_one_based: usize,
    total_screen_count: usize,
    screenshot_width: u32,
    screenshot_height: u32,
) -> String {
    let dimension_suffix =
        format!(" (image dimensions: {screenshot_width}x{screenshot_height} pixels)");

    if total_screen_count == 1 {
        format!("user's screen (cursor is here){dimension_suffix}")
    } else if is_cursor_screen {
        format!(
            "screen {screen_number_one_based} of {total_screen_count} \
             — cursor is on this screen (primary focus){dimension_suffix}"
        )
    } else {
        format!(
            "screen {screen_number_one_based} of {total_screen_count} \
             — secondary screen{dimension_suffix}"
        )
    }
}

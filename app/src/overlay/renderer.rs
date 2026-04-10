/// Direct2D rendering pipeline for the cursor overlay.
///
/// Initializes Direct2D and DirectWrite factories, creates a DC render target,
/// and draws the cursor visuals + text bubbles to a BGRA bitmap each frame.
/// The bitmap is presented to the layered window via UpdateLayeredWindow.
///
/// Render order per frame:
///   1. Clear bitmap to fully transparent
///   2. Draw glow rings behind cursor
///   3. Draw cursor visual (triangle, waveform, or spinner) at cursor position
///   4. Draw response text bubble (if visible)
///   5. Draw navigation bubble (if visible)
///   6. Present via UpdateLayeredWindow

#[cfg(windows)]
use super::cursor_visuals::{self, colors};
#[cfg(windows)]
use super::navigation::OverlayNavigationState;
#[cfg(windows)]
use super::text_bubble;
#[cfg(windows)]
use crate::state::VoiceState;

#[cfg(windows)]
use windows::Win32::{
    Foundation::{HWND, POINT, SIZE},
    Graphics::{
        Direct2D::{
            Common::{
                D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
                D2D_POINT_2F, D2D_RECT_F,
            },
            D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
            ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            D2D1_BRUSH_PROPERTIES, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
            D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
            D2D1_ROUNDED_RECT,
        },
        DirectWrite::{
            DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_REGULAR,
            DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_WRAP,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
            BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        },
    },
    UI::WindowsAndMessaging::{
        UpdateLayeredWindow, ULW_ALPHA,
    },
};

#[cfg(windows)]
use windows::Win32::Graphics::Gdi::BLENDFUNCTION;

#[cfg(windows)]
use windows::core::PCWSTR;

/// Holds all Direct2D and DirectWrite resources needed for rendering.
#[cfg(windows)]
pub struct OverlayRenderer {
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,

    /// The DC render target bound to our memory DC.
    render_target: Option<ID2D1DCRenderTarget>,

    /// Reusable brushes (created once per render target).
    cursor_blue_brush: Option<ID2D1SolidColorBrush>,
    glow_inner_brush: Option<ID2D1SolidColorBrush>,
    glow_middle_brush: Option<ID2D1SolidColorBrush>,
    glow_outer_brush: Option<ID2D1SolidColorBrush>,
    white_brush: Option<ID2D1SolidColorBrush>,
    bubble_bg_brush: Option<ID2D1SolidColorBrush>,
    bubble_border_brush: Option<ID2D1SolidColorBrush>,
    bubble_shadow_brush: Option<ID2D1SolidColorBrush>,
    waveform_brush: Option<ID2D1SolidColorBrush>,
    spinner_brush: Option<ID2D1SolidColorBrush>,

    /// DirectWrite text formats.
    response_text_format: Option<IDWriteTextFormat>,
    navigation_text_format: Option<IDWriteTextFormat>,

    /// The bitmap dimensions (matches the virtual desktop).
    bitmap_width: i32,
    bitmap_height: i32,
}

#[cfg(windows)]
impl OverlayRenderer {
    pub fn new() -> anyhow::Result<Self> {
        let d2d_factory: ID2D1Factory = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?
        };

        let dwrite_factory: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?
        };

        Ok(Self {
            d2d_factory,
            dwrite_factory,
            render_target: None,
            cursor_blue_brush: None,
            glow_inner_brush: None,
            glow_middle_brush: None,
            glow_outer_brush: None,
            white_brush: None,
            bubble_bg_brush: None,
            bubble_border_brush: None,
            bubble_shadow_brush: None,
            waveform_brush: None,
            spinner_brush: None,
            response_text_format: None,
            navigation_text_format: None,
            bitmap_width: 0,
            bitmap_height: 0,
        })
    }

    /// Initialize (or re-initialize) the render target and brushes for the given
    /// bitmap dimensions. Called on startup and when monitors change.
    pub fn initialize_render_target(
        &mut self,
        width: i32,
        height: i32,
    ) -> anyhow::Result<()> {
        self.bitmap_width = width;
        self.bitmap_height = height;

        // Create a DC render target (renders to a GDI-compatible DC)
        let render_target_properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };

        let render_target: ID2D1DCRenderTarget = unsafe {
            self.d2d_factory
                .CreateDCRenderTarget(&render_target_properties)?
        };

        unsafe {
            render_target
                .SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }

        // Create brushes
        let brush_properties = D2D1_BRUSH_PROPERTIES {
            opacity: 1.0,
            ..Default::default()
        };

        self.cursor_blue_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(&colors::CURSOR_BLUE, Some(&brush_properties))?
        });
        self.glow_inner_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(&colors::CURSOR_GLOW_INNER, Some(&brush_properties))?
        });
        self.glow_middle_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(&colors::CURSOR_GLOW_MIDDLE, Some(&brush_properties))?
        });
        self.glow_outer_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(&colors::CURSOR_GLOW_OUTER, Some(&brush_properties))?
        });
        self.white_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(
                &text_bubble::bubble_text_color(),
                Some(&brush_properties),
            )?
        });
        self.bubble_bg_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(
                &text_bubble::bubble_background_color(),
                Some(&brush_properties),
            )?
        });
        self.bubble_border_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(
                &text_bubble::bubble_border_color(),
                Some(&brush_properties),
            )?
        });
        self.bubble_shadow_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(
                &text_bubble::bubble_shadow_color(),
                Some(&brush_properties),
            )?
        });
        self.waveform_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(&colors::WAVEFORM_BAR, Some(&brush_properties))?
        });
        self.spinner_brush = Some(unsafe {
            render_target.CreateSolidColorBrush(&colors::SPINNER_ARC, Some(&brush_properties))?
        });

        // Create text formats
        let font_family_wide: Vec<u16> = text_bubble::FONT_FAMILY
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        self.response_text_format = Some(unsafe {
            self.dwrite_factory.CreateTextFormat(
                PCWSTR(font_family_wide.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                text_bubble::RESPONSE_FONT_SIZE,
                PCWSTR(w_str("en-us").as_ptr()),
            )?
        });

        if let Some(ref format) = self.response_text_format {
            unsafe {
                format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            }
        }

        self.navigation_text_format = Some(unsafe {
            self.dwrite_factory.CreateTextFormat(
                PCWSTR(font_family_wide.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                text_bubble::NAVIGATION_FONT_SIZE,
                PCWSTR(w_str("en-us").as_ptr()),
            )?
        });

        if let Some(ref format) = self.navigation_text_format {
            unsafe {
                format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            }
        }

        self.render_target = Some(render_target);

        Ok(())
    }

    /// Render one frame of the overlay and present it to the layered window.
    ///
    /// Parameters:
    /// - overlay_window_handle: the HWND of the layered overlay window
    /// - navigation_state: the current state of the cursor, voice, and text bubbles
    /// - virtual_desktop_origin_x/y: the top-left of the virtual desktop
    pub fn render_frame(
        &self,
        overlay_window_handle: HWND,
        navigation_state: &OverlayNavigationState,
        virtual_desktop_origin_x: i32,
        virtual_desktop_origin_y: i32,
    ) -> anyhow::Result<()> {
        let Some(ref render_target) = self.render_target else {
            return Ok(());
        };

        if !navigation_state.is_overlay_visible {
            return Ok(());
        }

        unsafe {
            // Create a compatible DC and DIB section for the render target
            let screen_dc = windows::Win32::Graphics::Gdi::GetDC(None);
            let memory_dc = CreateCompatibleDC(Some(screen_dc));

            let bitmap_info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.bitmap_width,
                    biHeight: -self.bitmap_height, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bitmap_bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib_section = CreateDIBSection(
                Some(memory_dc),
                &bitmap_info,
                DIB_RGB_COLORS,
                &mut bitmap_bits,
                None,
                0,
            )?;

            let old_bitmap = SelectObject(memory_dc, dib_section);

            // Bind the render target to the memory DC
            let bind_rect = windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: self.bitmap_width,
                bottom: self.bitmap_height,
            };
            render_target.BindDC(memory_dc, &bind_rect)?;

            // Begin drawing
            render_target.BeginDraw();

            // Clear to fully transparent
            render_target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            // Convert cursor position from virtual desktop to bitmap-local coordinates
            let cursor_bitmap_x =
                navigation_state.cursor_position.x as f32 - virtual_desktop_origin_x as f32;
            let cursor_bitmap_y =
                navigation_state.cursor_position.y as f32 - virtual_desktop_origin_y as f32;

            // Draw glow rings behind the cursor
            self.draw_cursor_glow(render_target, cursor_bitmap_x, cursor_bitmap_y);

            // Draw the appropriate cursor visual based on voice state
            match navigation_state.voice_state {
                VoiceState::Listening => {
                    self.draw_waveform(
                        render_target,
                        cursor_bitmap_x,
                        cursor_bitmap_y,
                        navigation_state.audio_power_level,
                        navigation_state.waveform_phase,
                    );
                }
                VoiceState::Processing => {
                    self.draw_spinner(
                        render_target,
                        cursor_bitmap_x,
                        cursor_bitmap_y,
                        navigation_state.spinner_angle_degrees,
                    );
                }
                _ => {
                    self.draw_cursor_triangle(
                        render_target,
                        cursor_bitmap_x,
                        cursor_bitmap_y,
                        navigation_state.cursor_rotation_degrees,
                        navigation_state.cursor_scale,
                    );
                }
            }

            // Draw response text bubble
            if navigation_state.is_response_bubble_visible
                && !navigation_state.streaming_response_text.is_empty()
            {
                self.draw_text_bubble(
                    render_target,
                    &navigation_state.streaming_response_text,
                    cursor_bitmap_x,
                    cursor_bitmap_y,
                    false, // is_navigation_bubble
                    1.0,   // opacity
                );
            }

            // Draw navigation bubble
            if navigation_state.should_draw_navigation_bubble() {
                let visible_text: String = navigation_state
                    .navigation_bubble_text
                    .chars()
                    .take(navigation_state.navigation_bubble_visible_chars)
                    .collect();

                if !visible_text.is_empty() {
                    self.draw_text_bubble(
                        render_target,
                        &visible_text,
                        cursor_bitmap_x,
                        cursor_bitmap_y,
                        true, // is_navigation_bubble
                        navigation_state.navigation_bubble_opacity,
                    );
                }
            }

            // End drawing
            render_target.EndDraw(None, None)?;

            // Present via UpdateLayeredWindow
            let window_position = POINT {
                x: virtual_desktop_origin_x,
                y: virtual_desktop_origin_y,
            };
            let bitmap_size = SIZE {
                cx: self.bitmap_width,
                cy: self.bitmap_height,
            };
            let source_point = POINT { x: 0, y: 0 };
            let blend_function = BLENDFUNCTION {
                BlendOp: 0, // AC_SRC_OVER
                BlendFlags: 0,
                SourceConstantAlpha: navigation_state.overlay_opacity,
                AlphaFormat: 1, // AC_SRC_ALPHA
            };

            UpdateLayeredWindow(
                overlay_window_handle,
                Some(screen_dc),
                Some(&window_position),
                Some(&bitmap_size),
                Some(memory_dc),
                Some(&source_point),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend_function),
                ULW_ALPHA,
            )?;

            // Clean up GDI resources
            SelectObject(memory_dc, old_bitmap);
            DeleteObject(dib_section);
            let _ = DeleteDC(memory_dc);
            windows::Win32::Graphics::Gdi::ReleaseDC(None, screen_dc);
        }

        Ok(())
    }

    // --- Private drawing helpers ---

    unsafe fn draw_cursor_glow(
        &self,
        render_target: &ID2D1DCRenderTarget,
        center_x: f32,
        center_y: f32,
    ) {
        let glow_brushes = [
            &self.glow_outer_brush,
            &self.glow_middle_brush,
            &self.glow_inner_brush,
        ];

        for (ring_index, brush_option) in glow_brushes.iter().enumerate() {
            let reversed_index = cursor_visuals::GLOW_RADII.len() - 1 - ring_index;
            if let Some(brush) = brush_option {
                let ellipse = D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: center_x,
                        y: center_y,
                    },
                    radiusX: cursor_visuals::GLOW_RADII[reversed_index],
                    radiusY: cursor_visuals::GLOW_RADII[reversed_index],
                };
                render_target.FillEllipse(&ellipse, brush);
            }
        }
    }

    unsafe fn draw_cursor_triangle(
        &self,
        render_target: &ID2D1DCRenderTarget,
        center_x: f32,
        center_y: f32,
        rotation_degrees: f64,
        scale: f64,
    ) {
        let Some(ref brush) = self.cursor_blue_brush else {
            return;
        };

        // Create a path geometry for the triangle
        let geometry = match self.d2d_factory.CreatePathGeometry() {
            Ok(geom) => geom,
            Err(_) => return,
        };

        let sink = match geometry.Open() {
            Ok(sink) => sink,
            Err(_) => return,
        };

        let vertices = cursor_visuals::triangle_vertices();

        // Apply rotation and scale, then translate to cursor position
        let cos_r = (rotation_degrees.to_radians()).cos();
        let sin_r = (rotation_degrees.to_radians()).sin();

        let transform_vertex = |vx: f64, vy: f64| -> D2D_POINT_2F {
            let scaled_x = vx * scale;
            let scaled_y = vy * scale;
            let rotated_x = scaled_x * cos_r - scaled_y * sin_r;
            let rotated_y = scaled_x * sin_r + scaled_y * cos_r;
            D2D_POINT_2F {
                x: center_x + rotated_x as f32,
                y: center_y + rotated_y as f32,
            }
        };

        let p0 = transform_vertex(vertices[0].0, vertices[0].1);
        let p1 = transform_vertex(vertices[1].0, vertices[1].1);
        let p2 = transform_vertex(vertices[2].0, vertices[2].1);

        sink.BeginFigure(p0, windows::Win32::Graphics::Direct2D::D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(p1);
        sink.AddLine(p2);
        sink.EndFigure(windows::Win32::Graphics::Direct2D::D2D1_FIGURE_END_CLOSED);
        let _ = sink.Close();

        render_target.FillGeometry(&geometry, brush, None);
    }

    unsafe fn draw_waveform(
        &self,
        render_target: &ID2D1DCRenderTarget,
        center_x: f32,
        center_y: f32,
        audio_power_level: f32,
        waveform_phase: f64,
    ) {
        let Some(ref brush) = self.waveform_brush else {
            return;
        };

        let bar_heights =
            cursor_visuals::compute_waveform_bar_heights(audio_power_level, waveform_phase);
        let total_width = cursor_visuals::waveform_total_width();
        let start_x = center_x - total_width / 2.0;

        for (bar_index, bar_height) in bar_heights.iter().enumerate() {
            let bar_x = start_x
                + bar_index as f32
                    * (cursor_visuals::WAVEFORM_BAR_WIDTH + cursor_visuals::WAVEFORM_BAR_SPACING);

            let bar_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bar_x,
                    top: center_y - bar_height / 2.0,
                    right: bar_x + cursor_visuals::WAVEFORM_BAR_WIDTH,
                    bottom: center_y + bar_height / 2.0,
                },
                radiusX: 1.0,
                radiusY: 1.0,
            };

            render_target.FillRoundedRectangle(&bar_rect, brush);
        }
    }

    unsafe fn draw_spinner(
        &self,
        render_target: &ID2D1DCRenderTarget,
        center_x: f32,
        center_y: f32,
        angle_degrees: f64,
    ) {
        let Some(ref brush) = self.spinner_brush else {
            return;
        };

        // Draw the spinner as a partial ellipse arc using a path geometry.
        // The arc sweeps SPINNER_ARC_SWEEP_DEGREES starting from angle_degrees.
        let geometry = match self.d2d_factory.CreatePathGeometry() {
            Ok(geom) => geom,
            Err(_) => return,
        };

        let sink = match geometry.Open() {
            Ok(sink) => sink,
            Err(_) => return,
        };

        let start_angle_rad = angle_degrees.to_radians();
        let sweep_rad =
            (cursor_visuals::SPINNER_ARC_SWEEP_DEGREES as f64).to_radians();
        let radius = cursor_visuals::SPINNER_RADIUS;

        // Number of segments to approximate the arc
        let segment_count = 32;
        let angle_step = sweep_rad / segment_count as f64;

        let arc_point = |angle: f64| -> D2D_POINT_2F {
            D2D_POINT_2F {
                x: center_x + (radius * angle.cos() as f32),
                y: center_y + (radius * angle.sin() as f32),
            }
        };

        let start_point = arc_point(start_angle_rad);
        sink.BeginFigure(
            start_point,
            windows::Win32::Graphics::Direct2D::D2D1_FIGURE_BEGIN_HOLLOW,
        );

        for segment_index in 1..=segment_count {
            let current_angle =
                start_angle_rad + angle_step * segment_index as f64;
            sink.AddLine(arc_point(current_angle));
        }

        sink.EndFigure(windows::Win32::Graphics::Direct2D::D2D1_FIGURE_END_OPEN);
        let _ = sink.Close();

        render_target.DrawGeometry(
            &geometry,
            brush,
            cursor_visuals::SPINNER_STROKE_WIDTH,
            None,
        );
    }

    unsafe fn draw_text_bubble(
        &self,
        render_target: &ID2D1DCRenderTarget,
        text: &str,
        cursor_x: f32,
        cursor_y: f32,
        is_navigation_bubble: bool,
        opacity: f32,
    ) {
        let text_format = if is_navigation_bubble {
            &self.navigation_text_format
        } else {
            &self.response_text_format
        };

        let Some(ref format) = text_format else {
            return;
        };

        let max_width = if is_navigation_bubble {
            text_bubble::NAVIGATION_BUBBLE_MAX_CONTENT_WIDTH
        } else {
            text_bubble::RESPONSE_BUBBLE_MAX_CONTENT_WIDTH
        };

        // Create a DirectWrite text layout to measure the text
        let text_wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let text_layout: IDWriteTextLayout = match self.dwrite_factory.CreateTextLayout(
            &text_wide[..text_wide.len() - 1], // exclude null terminator
            format,
            max_width,
            f32::MAX,
        ) {
            Ok(layout) => layout,
            Err(_) => return,
        };

        // Get text metrics for sizing
        let metrics = match text_layout.GetMetrics() {
            Ok(m) => m,
            Err(_) => return,
        };

        let bubble_dims = text_bubble::compute_bubble_dimensions(
            metrics.width,
            metrics.height,
            is_navigation_bubble,
        );

        // Compute bubble position with edge flipping
        let (offset_x, offset_y) = if is_navigation_bubble {
            (
                text_bubble::NAVIGATION_BUBBLE_OFFSET_X,
                text_bubble::NAVIGATION_BUBBLE_OFFSET_Y,
            )
        } else {
            (
                text_bubble::RESPONSE_BUBBLE_OFFSET_X,
                text_bubble::RESPONSE_BUBBLE_OFFSET_Y,
            )
        };

        let (flip_h, flip_v) = text_bubble::compute_bubble_flip(
            cursor_x,
            cursor_y,
            bubble_dims.width,
            bubble_dims.height,
            self.bitmap_width as f32,
            self.bitmap_height as f32,
        );

        let bubble_x = if flip_h {
            cursor_x - offset_x - bubble_dims.width
        } else {
            cursor_x + offset_x
        };
        let bubble_y = if flip_v {
            cursor_y - offset_y.abs() - bubble_dims.height
        } else {
            cursor_y + offset_y
        };

        // Draw shadow
        if let Some(ref shadow_brush) = self.bubble_shadow_brush {
            let shadow_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bubble_x + text_bubble::BUBBLE_SHADOW_OFFSET_X,
                    top: bubble_y + text_bubble::BUBBLE_SHADOW_OFFSET_Y,
                    right: bubble_x
                        + bubble_dims.width
                        + text_bubble::BUBBLE_SHADOW_OFFSET_X
                        + text_bubble::BUBBLE_SHADOW_EXTRA_SIZE,
                    bottom: bubble_y
                        + bubble_dims.height
                        + text_bubble::BUBBLE_SHADOW_OFFSET_Y
                        + text_bubble::BUBBLE_SHADOW_EXTRA_SIZE,
                },
                radiusX: text_bubble::BUBBLE_CORNER_RADIUS,
                radiusY: text_bubble::BUBBLE_CORNER_RADIUS,
            };
            render_target.FillRoundedRectangle(&shadow_rect, shadow_brush);
        }

        // Draw background
        if let Some(ref bg_brush) = self.bubble_bg_brush {
            // Adjust opacity for the brush if needed
            if opacity < 1.0 {
                bg_brush.SetOpacity(opacity);
            }
            let bg_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: bubble_x,
                    top: bubble_y,
                    right: bubble_x + bubble_dims.width,
                    bottom: bubble_y + bubble_dims.height,
                },
                radiusX: text_bubble::BUBBLE_CORNER_RADIUS,
                radiusY: text_bubble::BUBBLE_CORNER_RADIUS,
            };
            render_target.FillRoundedRectangle(&bg_rect, bg_brush);

            // Draw border
            if let Some(ref border_brush) = self.bubble_border_brush {
                if opacity < 1.0 {
                    border_brush.SetOpacity(opacity);
                }
                render_target.DrawRoundedRectangle(&bg_rect, border_brush, 0.5, None);
                if opacity < 1.0 {
                    border_brush.SetOpacity(1.0);
                }
            }

            if opacity < 1.0 {
                bg_brush.SetOpacity(1.0);
            }
        }

        // Draw text
        if let Some(ref text_brush) = self.white_brush {
            let (h_pad, v_pad) = if is_navigation_bubble {
                (
                    text_bubble::NAVIGATION_BUBBLE_HORIZONTAL_PADDING,
                    text_bubble::NAVIGATION_BUBBLE_VERTICAL_PADDING,
                )
            } else {
                (
                    text_bubble::RESPONSE_BUBBLE_HORIZONTAL_PADDING,
                    text_bubble::RESPONSE_BUBBLE_VERTICAL_PADDING,
                )
            };

            if opacity < 1.0 {
                text_brush.SetOpacity(opacity);
            }

            let text_origin = D2D_POINT_2F {
                x: bubble_x + h_pad,
                y: bubble_y + v_pad,
            };

            render_target.DrawTextLayout(text_origin, &text_layout, text_brush, Default::default());

            if opacity < 1.0 {
                text_brush.SetOpacity(1.0);
            }
        }
    }
}

/// Helper to create a null-terminated wide string from a &str.
fn w_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

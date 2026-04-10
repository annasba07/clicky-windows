/// Overlay window management and thread entry point.
///
/// Creates a transparent, click-through, always-on-top, no-taskbar-entry
/// layered window that spans the entire virtual desktop. Runs a Win32
/// message pump on a dedicated OS thread with a 16ms timer for 60fps rendering.
///
/// Communication with the main tokio thread happens via crossbeam_channel.
use super::navigation::OverlayNavigationState;
#[cfg(windows)]
use super::renderer::OverlayRenderer;
use super::OverlayCommand;
use crate::state::VoiceState;
use super::animation::OverlayPoint;
use crossbeam_channel::Receiver;
use tracing::info;
#[cfg(windows)]
use tracing::{error, warn};

/// Timer ID for the 60fps render loop.
const RENDER_TIMER_ID: usize = 1;

/// Timer interval in milliseconds (~60fps).
const RENDER_TIMER_INTERVAL_MS: u32 = 16;

/// Run the overlay on a dedicated OS thread with its own Win32 message pump.
///
/// This function blocks until the overlay receives a Shutdown command.
/// Must be called from a dedicated std::thread (not a tokio task).
pub fn run_overlay_message_loop(
    command_receiver: Receiver<OverlayCommand>,
) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        unsafe { run_overlay_message_loop_windows(command_receiver) }
    }
    #[cfg(not(windows))]
    {
        // Stub for cross-compilation / development on non-Windows
        info!("[overlay] Non-Windows stub — draining commands until shutdown");
        loop {
            match command_receiver.recv() {
                Ok(OverlayCommand::Shutdown) | Err(_) => break,
                Ok(command) => {
                    info!("[overlay] (stub) Received command: {command:?}");
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
unsafe fn run_overlay_message_loop_windows(
    command_receiver: Receiver<OverlayCommand>,
) -> anyhow::Result<()> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            GetCursorPos, GetMessageW, KillTimer, PeekMessageW, PostQuitMessage,
            RegisterClassW, SetTimer, CS_HREDRAW, CS_VREDRAW, MSG, PM_REMOVE,
            WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    };

    let instance = GetModuleHandleW(None)?;

    // Register the overlay window class
    let class_name = w!("ClickyOverlayWindow");
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(overlay_window_proc),
        hInstance: instance.into(),
        lpszClassName: class_name,
        style: CS_HREDRAW | CS_VREDRAW,
        ..Default::default()
    };
    RegisterClassW(&window_class);

    // Query virtual desktop dimensions
    let virtual_desktop_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let virtual_desktop_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let virtual_desktop_width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let virtual_desktop_height = GetSystemMetrics(SM_CYVIRTUALSCREEN);

    info!(
        "[overlay] Virtual desktop: origin=({}, {}), size={}x{}",
        virtual_desktop_x, virtual_desktop_y, virtual_desktop_width, virtual_desktop_height
    );

    // Create the layered, transparent, always-on-top, no-activate, no-taskbar overlay window
    let overlay_window = CreateWindowExW(
        WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW,
        class_name,
        w!("Clicky Overlay"),
        WS_POPUP,
        virtual_desktop_x,
        virtual_desktop_y,
        virtual_desktop_width,
        virtual_desktop_height,
        None,
        None,
        Some(instance.into()),
        None,
    )?;

    // Show the window (WS_POPUP starts hidden)
    windows::Win32::UI::WindowsAndMessaging::ShowWindow(
        overlay_window,
        windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
    );

    info!("[overlay] Overlay window created");

    // Initialize the renderer
    let mut renderer = match OverlayRenderer::new() {
        Ok(r) => r,
        Err(error) => {
            error!("[overlay] Failed to create renderer: {error}");
            DestroyWindow(overlay_window)?;
            return Err(error);
        }
    };

    if let Err(error) = renderer.initialize_render_target(
        virtual_desktop_width,
        virtual_desktop_height,
    ) {
        error!("[overlay] Failed to initialize render target: {error}");
        DestroyWindow(overlay_window)?;
        return Err(error);
    }

    // Initialize the navigation state
    let mut navigation_state = OverlayNavigationState::new();

    // Start the 60fps render timer
    SetTimer(Some(overlay_window), RENDER_TIMER_ID, RENDER_TIMER_INTERVAL_MS, None);
    info!("[overlay] Render timer started at {}ms interval", RENDER_TIMER_INTERVAL_MS);

    // Message loop
    let mut message = MSG::default();
    let mut should_quit = false;

    loop {
        // Process all pending Win32 messages (non-blocking)
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if message.message == WM_TIMER && message.wParam.0 == RENDER_TIMER_ID {
                // Drain all pending commands from the main thread
                while let Ok(command) = command_receiver.try_recv() {
                    apply_overlay_command(&mut navigation_state, command, &mut should_quit);
                }

                if should_quit {
                    break;
                }

                // Get current mouse position
                let mut mouse_point = POINT::default();
                let _ = GetCursorPos(&mut mouse_point);
                let current_mouse_position = OverlayPoint {
                    x: mouse_point.x as f64,
                    y: mouse_point.y as f64,
                };

                // Advance the navigation state machine by one frame
                navigation_state.advance_frame(current_mouse_position);

                // Render and present
                if let Err(error) = renderer.render_frame(
                    overlay_window,
                    &navigation_state,
                    virtual_desktop_x,
                    virtual_desktop_y,
                ) {
                    // Log but don't crash — rendering errors are usually transient
                    warn!("[overlay] Render error: {error}");
                }
            } else {
                let _ = DispatchMessageW(&message);
            }
        }

        if should_quit {
            break;
        }

        // Block until the next message (timer, quit, etc.)
        let has_message = GetMessageW(&mut message, None, 0, 0);
        if !has_message.as_bool() {
            // WM_QUIT received
            break;
        }

        // Process the message we just got from GetMessageW
        if message.message == WM_TIMER && message.wParam.0 == RENDER_TIMER_ID {
            // Drain commands
            while let Ok(command) = command_receiver.try_recv() {
                apply_overlay_command(&mut navigation_state, command, &mut should_quit);
            }

            if should_quit {
                break;
            }

            let mut mouse_point = POINT::default();
            let _ = GetCursorPos(&mut mouse_point);
            let current_mouse_position = OverlayPoint {
                x: mouse_point.x as f64,
                y: mouse_point.y as f64,
            };

            navigation_state.advance_frame(current_mouse_position);

            if let Err(error) = renderer.render_frame(
                overlay_window,
                &navigation_state,
                virtual_desktop_x,
                virtual_desktop_y,
            ) {
                warn!("[overlay] Render error: {error}");
            }
        } else {
            let _ = DispatchMessageW(&message);
        }
    }

    // Cleanup
    KillTimer(Some(overlay_window), RENDER_TIMER_ID)?;
    DestroyWindow(overlay_window)?;
    info!("[overlay] Overlay window destroyed, thread exiting");

    Ok(())
}

/// Apply an OverlayCommand to the navigation state.
fn apply_overlay_command(
    navigation_state: &mut OverlayNavigationState,
    command: OverlayCommand,
    should_quit: &mut bool,
) {
    match command {
        OverlayCommand::SetVoiceState(voice_state) => {
            navigation_state.voice_state = voice_state;

            // If entering listening state in transient mode, fade in
            if voice_state == VoiceState::Listening && navigation_state.is_transient_mode {
                navigation_state.begin_transient_fade_in();
            }
        }
        OverlayCommand::SetAudioPowerLevel(level) => {
            navigation_state.audio_power_level = level;
        }
        OverlayCommand::SetStreamingResponseText(text) => {
            navigation_state.streaming_response_text = text;
        }
        OverlayCommand::SetResponseBubbleVisible(visible) => {
            navigation_state.is_response_bubble_visible = visible;
            if !visible {
                navigation_state.streaming_response_text.clear();
            }
        }
        OverlayCommand::NavigateToTarget {
            target_x,
            target_y,
            bubble_text,
        } => {
            let target = OverlayPoint {
                x: target_x,
                y: target_y,
            };
            // Use the current cursor position as the mouse position for flight cancellation tracking
            let current_cursor = navigation_state.cursor_position;
            navigation_state.navigate_to_target(target, bubble_text, current_cursor);
        }
        OverlayCommand::SetOverlayVisible(visible) => {
            if visible {
                navigation_state.is_overlay_visible = true;
                navigation_state.overlay_opacity = 255;
            } else if navigation_state.is_transient_mode {
                navigation_state.begin_transient_fade_out_countdown();
            } else {
                navigation_state.is_overlay_visible = visible;
            }
        }
        OverlayCommand::Shutdown => {
            *should_quit = true;
        }
    }
}

/// Window procedure for the overlay window.
/// Minimal — just handles WM_DESTROY and delegates everything else to DefWindowProc.
#[cfg(windows)]
unsafe extern "system" fn overlay_window_proc(
    window_handle: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, PostQuitMessage, WM_DESTROY};

    match message {
        WM_DESTROY => {
            PostQuitMessage(0);
            windows::Win32::Foundation::LRESULT(0)
        }
        _ => DefWindowProcW(window_handle, message, wparam, lparam),
    }
}

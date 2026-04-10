use crate::state::SharedCompanionState;
use anyhow::Result;
use std::sync::Arc;
use tokio::sync::Notify;
use tracing::{error, info};

#[cfg(windows)]
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
            Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
            DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, LoadImageW,
            PostQuitMessage, RegisterClassW, SetForegroundWindow, TrackPopupMenu, CS_HREDRAW,
            CS_VREDRAW, HMENU, IDI_APPLICATION, IMAGE_ICON, LR_SHARED, MF_STRING, MSG,
            TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_COMMAND, WM_DESTROY,
            WM_USER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
        },
    },
};

/// Custom window message for tray icon interactions.
/// WM_USER = 0x0400
#[cfg(windows)]
const WM_TRAY_ICON: u32 = WM_USER + 1;

/// Context menu item IDs.
#[cfg(windows)]
const MENU_ITEM_ID_QUIT: u16 = 1001;

/// Runs the system tray on its own thread with a Win32 message pump.
/// This function blocks until the tray is shut down (either by the user
/// clicking Quit or the shutdown_notify firing).
///
/// Must be called from a dedicated thread (not a tokio task), because
/// the Win32 message pump requires a real OS thread with GetMessage/DispatchMessage.
pub fn run_tray_message_loop(
    _companion_state: SharedCompanionState,
    shutdown_notify: Arc<Notify>,
) -> Result<()> {
    #[cfg(windows)]
    {
        unsafe { run_tray_message_loop_windows(shutdown_notify) }
    }
    #[cfg(not(windows))]
    {
        // Stub for cross-compilation / development on non-Windows
        info!("[tray] Non-Windows stub — waiting for shutdown signal");
        let runtime_handle = tokio::runtime::Handle::current();
        runtime_handle.block_on(shutdown_notify.notified());
        Ok(())
    }
}

#[cfg(windows)]
unsafe fn run_tray_message_loop_windows(shutdown_notify: Arc<Notify>) -> Result<()> {
    use windows::core::{w, PCWSTR};

    let instance = GetModuleHandleW(None)?;

    // Register a hidden window class for receiving tray messages
    let class_name = w!("ClickyTrayWindow");
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(tray_window_proc),
        hInstance: instance.into(),
        lpszClassName: class_name,
        style: CS_HREDRAW | CS_VREDRAW,
        ..Default::default()
    };
    RegisterClassW(&window_class);

    // Create a hidden message-only window
    let hidden_window = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        class_name,
        w!("Clicky Tray"),
        WS_OVERLAPPEDWINDOW,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance.into()),
        None,
    )?;

    // Load the default application icon (placeholder — replace with custom .ico later)
    let tray_icon_handle = LoadImageW(
        None,
        IDI_APPLICATION,
        IMAGE_ICON,
        16,
        16,
        LR_SHARED,
    )?;

    // Set up the notify icon data
    let mut notify_icon_data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hidden_window,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: std::mem::transmute(tray_icon_handle),
        ..Default::default()
    };

    // Set tooltip text: "Clicky"
    let tooltip_text: Vec<u16> = "Clicky".encode_utf16().chain(std::iter::once(0)).collect();
    let tooltip_length = tooltip_text.len().min(notify_icon_data.szTip.len());
    notify_icon_data.szTip[..tooltip_length]
        .copy_from_slice(&tooltip_text[..tooltip_length]);

    // Add the icon to the system tray
    Shell_NotifyIconW(NIM_ADD, &notify_icon_data)?;
    info!("[tray] System tray icon added");

    // Run the message loop
    let mut message = MSG::default();
    loop {
        // Check if shutdown was requested from outside (e.g., by the hotkey/main loop)
        if shutdown_notify.try_wait() {
            break;
        }

        let has_message = GetMessageW(&mut message, None, 0, 0);
        if !has_message.as_bool() {
            // WM_QUIT received
            break;
        }

        let _ = DispatchMessageW(&message);
    }

    // Clean up tray icon
    Shell_NotifyIconW(NIM_DELETE, &notify_icon_data)?;
    DestroyWindow(hidden_window)?;
    info!("[tray] System tray icon removed, window destroyed");

    // Signal all other tasks to shut down
    shutdown_notify.notify_waiters();

    Ok(())
}

/// Window procedure for the hidden tray message window.
/// Handles tray icon click events and context menu selections.
#[cfg(windows)]
unsafe extern "system" fn tray_window_proc(
    window_handle: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP;

    match message {
        WM_TRAY_ICON => {
            let tray_event = (lparam.0 & 0xFFFF) as u32;
            if tray_event == WM_RBUTTONUP {
                show_context_menu(window_handle);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let menu_item_id = (wparam.0 & 0xFFFF) as u16;
            if menu_item_id == MENU_ITEM_ID_QUIT {
                info!("[tray] Quit selected");
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window_handle, message, wparam, lparam),
    }
}

#[cfg(windows)]
unsafe fn show_context_menu(window_handle: HWND) {
    use windows::core::w;

    let context_menu: HMENU = CreatePopupMenu().expect("Failed to create popup menu");

    let _ = AppendMenuW(
        context_menu,
        MF_STRING,
        MENU_ITEM_ID_QUIT as usize,
        w!("Quit Clicky"),
    );

    // Get cursor position for menu placement
    let mut cursor_position = windows::Win32::Foundation::POINT::default();
    let _ = GetCursorPos(&mut cursor_position);

    // SetForegroundWindow is required before TrackPopupMenu so it dismisses on outside click
    let _ = SetForegroundWindow(window_handle);

    TrackPopupMenu(
        context_menu,
        TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
        cursor_position.x,
        cursor_position.y,
        0,
        window_handle,
        None,
    );

    let _ = DestroyMenu(context_menu);
}

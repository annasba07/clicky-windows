use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
use tracing::{error, info};

/// Events emitted by the global push-to-talk hotkey monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushToTalkEvent {
    /// The Ctrl+Alt combination was pressed (both keys now held).
    Pressed,
    /// The Ctrl+Alt combination was released (one or both keys released).
    Released,
}

/// Whether the low-level keyboard hook is currently installed.
/// Ensures idempotent start() calls — addresses the macOS review's MEDIUM-4 finding
/// where the CGEvent tap was started unconditionally every 1.5 seconds.
static IS_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

/// Virtual key codes for the modifier keys we're tracking.
/// VK_CONTROL = 0x11, VK_MENU (Alt/Option) = 0x12
const VK_CONTROL: u32 = 0x11;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_MENU: u32 = 0x12;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;

/// Starts the global push-to-talk hotkey monitor on a dedicated OS thread.
///
/// Uses SetWindowsHookEx(WH_KEYBOARD_LL) which runs a callback on every keypress
/// system-wide. This is the Windows equivalent of the macOS CGEventTap used in
/// GlobalPushToTalkShortcutMonitor.swift.
///
/// The returned mpsc::Receiver yields PushToTalkEvent::Pressed when Ctrl+Alt is
/// first held, and PushToTalkEvent::Released when either key is released.
///
/// The monitor thread runs its own message pump (required for WH_KEYBOARD_LL).
/// It terminates when the shutdown_notify fires.
pub fn start_push_to_talk_monitor(
    shutdown_notify: std::sync::Arc<tokio::sync::Notify>,
) -> Result<mpsc::UnboundedReceiver<PushToTalkEvent>> {
    if IS_HOOK_INSTALLED.swap(true, Ordering::SeqCst) {
        // Already installed — return a dummy receiver
        let (_sender, receiver) = mpsc::unbounded_channel();
        return Ok(receiver);
    }

    let (event_sender, event_receiver) = mpsc::unbounded_channel();

    std::thread::Builder::new()
        .name("clicky-hotkey".into())
        .spawn(move || {
            #[cfg(windows)]
            {
                if let Err(error) =
                    unsafe { run_keyboard_hook_loop(event_sender, shutdown_notify.clone()) }
                {
                    error!("[hotkey] Keyboard hook loop failed: {error}");
                }
            }
            #[cfg(not(windows))]
            {
                // Stub for non-Windows development
                info!("[hotkey] Non-Windows stub — hotkey monitor inactive");
                let runtime_handle = tokio::runtime::Handle::current();
                runtime_handle.block_on(shutdown_notify.notified());
                drop(event_sender);
            }
            IS_HOOK_INSTALLED.store(false, Ordering::SeqCst);
            info!("[hotkey] Keyboard hook thread exiting");
        })?;

    Ok(event_receiver)
}

#[cfg(windows)]
unsafe fn run_keyboard_hook_loop(
    event_sender: mpsc::UnboundedSender<PushToTalkEvent>,
    shutdown_notify: std::sync::Arc<tokio::sync::Notify>,
) -> Result<()> {
    use std::cell::Cell;
    use windows::Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW,
            UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
            WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    };

    // Thread-local state for the hook callback (WH_KEYBOARD_LL callbacks run on this thread)
    thread_local! {
        static HOOK_STATE: Cell<HookCallbackState> = Cell::new(HookCallbackState {
            is_control_held: false,
            is_alt_held: false,
            was_shortcut_previously_active: false,
        });
        static EVENT_SENDER: std::cell::RefCell<Option<mpsc::UnboundedSender<PushToTalkEvent>>> =
            std::cell::RefCell::new(None);
    }

    #[derive(Clone, Copy)]
    struct HookCallbackState {
        is_control_held: bool,
        is_alt_held: bool,
        was_shortcut_previously_active: bool,
    }

    // Store the sender in thread-local so the hook callback can access it
    EVENT_SENDER.with(|sender_cell| {
        *sender_cell.borrow_mut() = Some(event_sender);
    });

    // The low-level keyboard hook callback
    unsafe extern "system" fn keyboard_hook_callback(
        hook_code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if hook_code >= 0 {
            let keyboard_event = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let virtual_key_code = keyboard_event.vkCode;
            let is_key_down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let is_key_up = matches!(wparam.0 as u32, WM_KEYUP | WM_SYSKEYUP);

            let is_control_key = matches!(virtual_key_code, VK_CONTROL | VK_LCONTROL | VK_RCONTROL);
            let is_alt_key = matches!(virtual_key_code, VK_MENU | VK_LMENU | VK_RMENU);

            if is_control_key || is_alt_key {
                HOOK_STATE.with(|state_cell| {
                    let mut state = state_cell.get();

                    if is_control_key {
                        state.is_control_held = is_key_down;
                    }
                    if is_alt_key {
                        state.is_alt_held = is_key_down;
                    }

                    let is_shortcut_currently_active =
                        state.is_control_held && state.is_alt_held;

                    if is_shortcut_currently_active && !state.was_shortcut_previously_active {
                        // Ctrl+Alt just pressed
                        EVENT_SENDER.with(|sender_cell| {
                            if let Some(sender) = sender_cell.borrow().as_ref() {
                                let _ = sender.send(PushToTalkEvent::Pressed);
                            }
                        });
                    } else if !is_shortcut_currently_active
                        && state.was_shortcut_previously_active
                    {
                        // Ctrl+Alt just released
                        EVENT_SENDER.with(|sender_cell| {
                            if let Some(sender) = sender_cell.borrow().as_ref() {
                                let _ = sender.send(PushToTalkEvent::Released);
                            }
                        });
                    }

                    state.was_shortcut_previously_active = is_shortcut_currently_active;
                    state_cell.set(state);
                });
            }
        }

        CallNextHookEx(None, hook_code, wparam, lparam)
    }

    let instance = GetModuleHandleW(None)?;
    let hook_handle = SetWindowsHookExW(
        WH_KEYBOARD_LL,
        Some(keyboard_hook_callback),
        Some(instance.into()),
        0, // All threads (system-wide)
    )?;
    info!("[hotkey] Low-level keyboard hook installed (Ctrl+Alt push-to-talk)");

    // Message pump — required for WH_KEYBOARD_LL to receive events
    let mut message = MSG::default();
    loop {
        if shutdown_notify.try_wait() {
            break;
        }

        let has_message = GetMessageW(&mut message, None, 0, 0);
        if !has_message.as_bool() {
            break;
        }
        let _ = DispatchMessageW(&message);
    }

    let _ = UnhookWindowsHookEx(hook_handle);
    info!("[hotkey] Low-level keyboard hook removed");

    // Clean up thread-local sender
    EVENT_SENDER.with(|sender_cell| {
        *sender_cell.borrow_mut() = None;
    });

    Ok(())
}

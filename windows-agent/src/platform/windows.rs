// The Win32 calls here are all FFI; wrapping each one in its own block inside these unsafe fns adds noise, not safety.
#![allow(unsafe_op_in_unsafe_fn)]

use super::{InputCommand, InputEvent};
use crate::core::capture::{RawInput, Session};
use crate::core::keys::{Mods, modifier_of, vk};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, mpsc as std_mpsc};
use tokio::sync::mpsc::UnboundedSender;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------------------------
// Input: one thread owns the low-level hooks, the toggle hotkey and their message loop. Hook
// callbacks must return quickly or Windows drops the hook, so they only decide and enqueue.

static INPUT_THREAD: AtomicU32 = AtomicU32::new(0);
static COMMANDS: Mutex<VecDeque<InputCommand>> = Mutex::new(VecDeque::new());
const WM_COMMANDS: u32 = WM_APP + 1;
/// A capture ended inside a hook; take the hooks out from the message loop, not the callback.
const WM_SETTLE: u32 = WM_APP + 2;
const HOTKEY_ID: i32 = 1;

pub struct Input;

impl Input {
    pub fn start(events: UnboundedSender<InputEvent>) -> Input {
        let (ready_tx, ready_rx) = std_mpsc::channel();
        std::thread::Builder::new()
            .name("input".into())
            .spawn(move || input_thread(events, ready_tx))
            .expect("input thread");
        let _ = ready_rx.recv();
        Input
    }

    pub fn send(&self, command: InputCommand) {
        COMMANDS.lock().unwrap().push_back(command);
        unsafe { PostThreadMessageW(INPUT_THREAD.load(Ordering::SeqCst), WM_COMMANDS, 0, 0) };
    }
}

enum Mode {
    Idle,
    Capture(Session),
    Record {
        any_key: bool,
        swallowed: HashSet<u16>,
    },
}

struct Hooks {
    events: UnboundedSender<InputEvent>,
    mode: Mode,
    keyboard: HHOOK,
    mouse: HHOOK,
    /// The cursor is parked here while capturing; each move is measured from it.
    anchor: POINT,
    restore: POINT,
}

thread_local! {
    static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
}

fn input_thread(events: UnboundedSender<InputEvent>, ready: std_mpsc::Sender<()>) {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        // Creates this thread's message queue before anyone posts to it.
        PeekMessageW(&mut msg, null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
        INPUT_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        HOOKS.with(|h| {
            *h.borrow_mut() = Some(Hooks {
                events,
                mode: Mode::Idle,
                keyboard: null_mut(),
                mouse: null_mut(),
                anchor: POINT { x: 0, y: 0 },
                restore: POINT { x: 0, y: 0 },
            })
        });
        let _ = ready.send(());
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            match msg.message {
                WM_COMMANDS => loop {
                    let Some(command) = COMMANDS.lock().unwrap().pop_front() else {
                        break;
                    };
                    run_command(command);
                },
                WM_SETTLE => settle(),
                WM_HOTKEY if msg.wParam == HOTKEY_ID as usize => emit(InputEvent::Hotkey),
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

fn emit(event: InputEvent) {
    HOOKS.with(|h| {
        if let Some(h) = h.borrow().as_ref() {
            let _ = h.events.send(event);
        }
    });
}

unsafe fn run_command(command: InputCommand) {
    match command {
        InputCommand::SetHotkey(shortcut) => {
            UnregisterHotKey(null_mut(), HOTKEY_ID);
            let m = shortcut.mods;
            let modifiers = MOD_NOREPEAT
                | if m.ctrl { MOD_CONTROL } else { 0 }
                | if m.alt { MOD_ALT } else { 0 }
                | if m.shift { MOD_SHIFT } else { 0 }
                | if m.win { MOD_WIN } else { 0 };
            let result =
                if RegisterHotKey(null_mut(), HOTKEY_ID, modifiers, shortcut.vk as u32) != 0 {
                    Ok(())
                } else {
                    Err(format!(
                        "{} is already in use by another app",
                        shortcut.display()
                    ))
                };
            emit(InputEvent::HotkeyRegistered(result));
        }
        InputCommand::BeginCapture(config) => {
            end_mode();
            let ok = begin_capture(config);
            emit(InputEvent::CaptureStarted(ok));
        }
        InputCommand::EndCapture => {
            HOOKS.with(|h| {
                if let Some(Hooks {
                    mode: Mode::Capture(session),
                    ..
                }) = h.borrow_mut().as_mut()
                {
                    session.end();
                }
            });
            settle();
        }
        InputCommand::CancelRecord => {
            let recording = HOOKS.with(|h| {
                matches!(
                    h.borrow().as_ref().map(|h| &h.mode),
                    Some(Mode::Record { .. })
                )
            });
            if recording {
                end_mode();
            }
        }
        InputCommand::Record { any_key } => {
            end_mode();
            let hook = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(keyboard_proc),
                GetModuleHandleW(null()),
                0,
            );
            HOOKS.with(|h| {
                let mut h = h.borrow_mut();
                let h = h.as_mut().unwrap();
                h.keyboard = hook;
                h.mode = if hook.is_null() {
                    Mode::Idle
                } else {
                    Mode::Record {
                        any_key,
                        swallowed: HashSet::new(),
                    }
                };
            });
            if hook.is_null() {
                emit(InputEvent::Recorded(None));
            }
        }
    }
}

/// Keys already down (the toggle chord) pass their release through to Windows.
unsafe fn keys_down() -> Vec<u16> {
    (0x08u16..=0xFE)
        .filter(|&code| GetAsyncKeyState(code as i32) < 0)
        .collect()
}

unsafe fn begin_capture(config: crate::core::capture::CaptureConfig) -> bool {
    let session = Session::new(config, keys_down());
    let keyboard = SetWindowsHookExW(
        WH_KEYBOARD_LL,
        Some(keyboard_proc),
        GetModuleHandleW(null()),
        0,
    );
    let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), GetModuleHandleW(null()), 0);
    if keyboard.is_null() || mouse.is_null() {
        if !keyboard.is_null() {
            UnhookWindowsHookEx(keyboard);
        }
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        return false;
    }
    let mut restore = POINT { x: 0, y: 0 };
    GetCursorPos(&mut restore);
    let anchor = POINT {
        x: GetSystemMetrics(SM_CXSCREEN) / 2,
        y: GetSystemMetrics(SM_CYSCREEN) / 2,
    };
    SetCursorPos(anchor.x, anchor.y);
    HOOKS.with(|h| {
        let mut h = h.borrow_mut();
        let h = h.as_mut().unwrap();
        h.keyboard = keyboard;
        h.mouse = mouse;
        h.anchor = anchor;
        h.restore = restore;
        h.mode = Mode::Capture(session);
    });
    true
}

/// After a capture ended: give the mouse back at once, and the keyboard once every key the
/// phone saw go down has come back up.
unsafe fn settle() {
    let (drained, mouse, restore) = HOOKS.with(|h| {
        let mut h = h.borrow_mut();
        let h = h.as_mut().unwrap();
        match &h.mode {
            Mode::Capture(session) if session.is_ended() => (
                session.drained(),
                std::mem::replace(&mut h.mouse, null_mut()),
                h.restore,
            ),
            _ => (false, null_mut(), h.restore),
        }
    });
    if !mouse.is_null() {
        UnhookWindowsHookEx(mouse);
        SetCursorPos(restore.x, restore.y);
    }
    if drained {
        end_mode();
    }
}

unsafe fn end_mode() {
    let (was_capturing, restore) = HOOKS.with(|h| {
        let mut h = h.borrow_mut();
        let h = h.as_mut().unwrap();
        let had_mouse = !h.mouse.is_null();
        for hook in [
            std::mem::replace(&mut h.keyboard, null_mut()),
            std::mem::replace(&mut h.mouse, null_mut()),
        ] {
            if !hook.is_null() {
                UnhookWindowsHookEx(hook);
            }
        }
        let mode = std::mem::replace(&mut h.mode, Mode::Idle);
        (matches!(mode, Mode::Capture(_)) && had_mouse, h.restore)
    });
    if was_capturing {
        SetCursorPos(restore.x, restore.y);
    }
}

fn current_mods() -> Mods {
    let down = |code: u16| unsafe { GetAsyncKeyState(code as i32) < 0 };
    Mods {
        ctrl: down(vk::LCONTROL) || down(vk::RCONTROL),
        alt: down(vk::LMENU) || down(vk::RMENU),
        shift: down(vk::LSHIFT) || down(vk::RSHIFT),
        win: down(vk::LWIN) || down(vk::RWIN),
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        if event.flags & LLKHF_INJECTED == 0 {
            let down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let key = event.vkCode as u16;
            let swallow = HOOKS.with(|h| {
                let mut h = h.borrow_mut();
                let Some(h) = h.as_mut() else { return false };
                match &mut h.mode {
                    Mode::Idle => false,
                    Mode::Capture(session) => {
                        let (swallow, out) = session.handle(RawInput::Key {
                            vk: key,
                            scan: event.scanCode as u16,
                            extended: event.flags & LLKHF_EXTENDED != 0,
                            down,
                        });
                        for emit in out {
                            let _ = h.events.send(InputEvent::Emit(emit));
                        }
                        if session.is_ended() {
                            PostThreadMessageW(
                                INPUT_THREAD.load(Ordering::SeqCst),
                                WM_SETTLE,
                                0,
                                0,
                            );
                        }
                        swallow
                    }
                    Mode::Record { any_key, swallowed } => {
                        if !down {
                            return swallowed.remove(&key);
                        }
                        if !*any_key && modifier_of(key).is_some() {
                            return false;
                        }
                        swallowed.insert(key);
                        let mods = current_mods();
                        let result =
                            (key != vk::ESCAPE || mods != Mods::default()).then_some((key, mods));
                        let _ = h.events.send(InputEvent::Recorded(result));
                        // The hook comes out once this callback returns; the key's release then reaches Windows unmatched, which is harmless.
                        COMMANDS
                            .lock()
                            .unwrap()
                            .push_back(InputCommand::CancelRecord);
                        PostThreadMessageW(INPUT_THREAD.load(Ordering::SeqCst), WM_COMMANDS, 0, 0);
                        true
                    }
                }
            });
            if swallow {
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = &*(lparam as *const MSLLHOOKSTRUCT);
        if event.flags & LLMHF_INJECTED == 0 {
            let wheel = (event.mouseData >> 16) as u16 as i16 as i32;
            let swallow = HOOKS.with(|h| {
                let mut h = h.borrow_mut();
                let Some(h) = h.as_mut() else { return false };
                let Mode::Capture(session) = &mut h.mode else {
                    return false;
                };
                let input = match wparam as u32 {
                    WM_MOUSEMOVE => RawInput::Move {
                        dx: event.pt.x - h.anchor.x,
                        dy: event.pt.y - h.anchor.y,
                    },
                    WM_LBUTTONDOWN => RawInput::Button {
                        button: 1,
                        down: true,
                    },
                    WM_LBUTTONUP => RawInput::Button {
                        button: 1,
                        down: false,
                    },
                    WM_RBUTTONDOWN => RawInput::Button {
                        button: 2,
                        down: true,
                    },
                    WM_RBUTTONUP => RawInput::Button {
                        button: 2,
                        down: false,
                    },
                    WM_MBUTTONDOWN => RawInput::Button {
                        button: 3,
                        down: true,
                    },
                    WM_MBUTTONUP => RawInput::Button {
                        button: 3,
                        down: false,
                    },
                    WM_MOUSEWHEEL => RawInput::Wheel {
                        vertical: wheel,
                        horizontal: 0,
                    },
                    WM_MOUSEHWHEEL => RawInput::Wheel {
                        vertical: 0,
                        horizontal: wheel,
                    },
                    _ => return !session.is_ended(),
                };
                let (swallow, out) = session.handle(input);
                for emit in out {
                    let _ = h.events.send(InputEvent::Emit(emit));
                }
                if session.is_ended() {
                    PostThreadMessageW(INPUT_THREAD.load(Ordering::SeqCst), WM_SETTLE, 0, 0);
                }
                swallow
            });
            if swallow {
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

// ---------------------------------------------------------------------------------------------
// The device token is sealed to this Windows user with DPAPI.

pub fn seal(data: &[u8]) -> Option<Vec<u8>> {
    crypt(data, true)
}

pub fn unseal(data: &[u8]) -> Option<Vec<u8>> {
    crypt(data, false)
}

fn crypt(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return None;
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as _);
        Some(bytes)
    }
}

// ---------------------------------------------------------------------------------------------
// Start at login through the per-user Run key.

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "LiteBridge";

pub fn autostart_enabled() -> bool {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            null_mut(),
        ) == ERROR_SUCCESS
    }
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    let status = unsafe {
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let command = wide(&format!("\"{}\" --background", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                REG_SZ,
                command.as_ptr() as _,
                (command.len() * 2) as u32,
            )
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                status => status,
            }
        }
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("Registry error {status}"))
    }
}

// ---------------------------------------------------------------------------------------------
// Clipboard helpers arboard does not cover.

pub fn clipboard_sequence() -> Option<u32> {
    Some(unsafe { GetClipboardSequenceNumber() })
}

/// Password managers mark what they copy with these formats, and some are simply in front.
pub fn clipboard_is_private() -> bool {
    let marked = [
        "ExcludeClipboardContentFromMonitorProcessing",
        "Clipboard Viewer Ignore",
    ]
    .iter()
    .any(|name| unsafe {
        let format = RegisterClipboardFormatW(wide(name).as_ptr());
        format != 0 && IsClipboardFormatAvailable(format) != 0
    });
    marked
        || foreground_exe().is_some_and(|exe| {
            [
                "1password.exe",
                "bitwarden.exe",
                "keepassxc.exe",
                "keepass.exe",
            ]
            .contains(&exe.as_str())
        })
}

fn foreground_exe() -> Option<String> {
    unsafe {
        let window = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        );
        CloseHandle(process);
        (ok != 0).then(|| {
            let path = String::from_utf16_lossy(&buffer[..length as usize]);
            path.rsplit('\\').next().unwrap_or("").to_ascii_lowercase()
        })
    }
}

pub fn open(target: &str) {
    let (verb, target) = (wide("open"), wide(target));
    unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
}

/// False when another LiteBridge already runs for this user.
pub fn claim_single_instance() -> bool {
    let name = wide("Local\\LiteBridge");
    unsafe {
        let handle = CreateMutexW(null(), 0, name.as_ptr());
        !handle.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// A release build has no console; the user needs to see why the app did not start.
pub fn fatal(message: &str) {
    message_box(message, MB_ICONERROR);
}

pub fn notice(message: &str) {
    message_box(message, MB_ICONINFORMATION);
}

fn message_box(message: &str, icon: MESSAGEBOX_STYLE) {
    let (text, title) = (wide(message), wide("LiteBridge"));
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), icon | MB_OK) };
}

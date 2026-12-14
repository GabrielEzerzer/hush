//! The Windows resident: a hidden process that owns the hotkey and the second-launch listener and starts a
//! short-lived `--window` child each time the window is shown, so no key, value or UI state outlives a hide.

use std::ffi::OsString;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, SetEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
};

use crate::instance::Instance;
use crate::window;

const HOTKEY_ID: i32 = 1;
const VK_H: u32 = 0x48;
const WM_SUMMON: u32 = WM_APP + 1;

pub fn control(args: &[OsString]) -> Option<(String, u32)> {
    let after = |flag: &str| args.get(args.iter().position(|a| a == flag)? + 1)?.to_str();
    Some((after("--control")?.to_owned(), after("--parent")?.parse().ok()?))
}

struct Event(HANDLE);

impl Event {
    fn create(name: &str) -> Option<Event> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name is a NUL-terminated UTF-16 string that outlives the call.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        (!handle.is_null()).then_some(Event(handle))
    }

    fn set(&self) -> bool {
        // SAFETY: the handle is an open event owned by self.
        unsafe { SetEvent(self.0) != 0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is an open event owned by self and closed only here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct WindowProcess {
    child: Child,
    show: Event,
    hide: Event,
}

impl WindowProcess {
    fn spawn() -> Option<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let pid = std::process::id();
        let prefix = format!("Local\\hush-gui-{pid}-{}", SEQ.fetch_add(1, Ordering::Relaxed));
        let show = Event::create(&format!("{prefix}-s"))?;
        let hide = Event::create(&format!("{prefix}-h"))?;
        let exe = std::env::current_exe().ok()?;
        window::let_the_running_window_take_focus();
        let child = Command::new(exe)
            .args(["--window", "--control", &prefix, "--parent", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        Some(Self { child, show, hide })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

fn summon(active: &mut Option<WindowProcess>) {
    if let Some(shown) = active
        && shown.is_alive()
    {
        window::let_the_running_window_take_focus();
        if shown.show.set() {
            return;
        }
    }
    *active = WindowProcess::spawn();
}

fn toggle(active: &mut Option<WindowProcess>) {
    if let Some(mut shown) = active.take()
        && shown.is_alive()
    {
        shown.hide.set();
    } else {
        summon(active);
    }
}

pub fn run(instance: Option<Instance>, hidden: bool) -> ExitCode {
    // SAFETY: MSG is a plain Win32 struct whose all-zero representation is valid.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: PeekMessageW with PM_NOREMOVE only creates this thread's message queue.
    unsafe {
        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }
    // SAFETY: RegisterHotKey binds a thread-owned hotkey and takes no pointers.
    let registered = unsafe {
        RegisterHotKey(
            std::ptr::null_mut(),
            HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            VK_H,
        )
    } != 0;
    // SAFETY: GetCurrentThreadId takes no arguments.
    let thread = unsafe { GetCurrentThreadId() };
    let _lock = instance.map(|i| {
        i.listen(move || {
            // SAFETY: PostThreadMessageW posts a private message to the resident thread and takes no pointers.
            unsafe {
                PostThreadMessageW(thread, WM_SUMMON, 0, 0);
            }
        })
    });

    let mut active = None;
    if !hidden {
        summon(&mut active);
    }
    // SAFETY: GetMessageW blocks until a message arrives for this thread and writes it to msg.
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        match msg.message {
            WM_HOTKEY if msg.wParam == HOTKEY_ID as usize => toggle(&mut active),
            WM_SUMMON => summon(&mut active),
            _ => {}
        }
    }
    if registered {
        // SAFETY: UnregisterHotKey releases the hotkey registered on this thread.
        unsafe {
            UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
        }
    }
    ExitCode::SUCCESS
}

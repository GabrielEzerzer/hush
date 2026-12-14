//! The hush-gui binary, a resident search window over the hush vault. Ctrl+Alt+H shows and hides it, a second
//! launch shows the running copy, and `--hidden` starts it without showing the window. While hidden it holds no key,
//! no value and no UI state.
#![windows_subsystem = "windows"]

mod app;
mod instance;
mod look;
mod preferences;
mod software;
mod window;

use std::ffi::OsString;
#[cfg(not(windows))]
use std::io::{Read, Write};
#[cfg(not(windows))]
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
#[cfg(not(windows))]
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(any(windows, target_os = "linux"))]
use std::process::{Child, Command, Stdio};
#[cfg(not(windows))]
use std::sync::Arc;
#[cfg(not(windows))]
use std::time::Duration;

#[cfg(not(windows))]
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
#[cfg(not(windows))]
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

#[cfg(not(windows))]
use crate::app::{App, Shared};
use crate::instance::{Claim, Instance};

#[cfg(any(windows, target_os = "linux"))]
const CMD_SHOW: u8 = b's';
#[cfg(any(windows, target_os = "linux"))]
const CMD_HIDE: u8 = b'h';

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "--window") {
        let home = hushvault::vault::home().map_err(|e| format!("{e:#}"));
        #[cfg(windows)]
        return software::win::run(home, false, true, parse_win_control(&args), None);
        #[cfg(not(windows))]
        return run_window(home, false, true, parse_control_port(&args), None);
    }

    let hidden = args.iter().any(|a| a == "--hidden");
    let home = hushvault::vault::home().map_err(|e| format!("{e:#}"));
    let instance = match &home {
        Ok(home) => {
            window::let_the_running_window_take_focus();
            match instance::claim(home) {
                Ok(Claim::First(instance)) => Some(instance),
                Ok(Claim::AlreadyRunning) => return ExitCode::SUCCESS,
                Err(_) => None,
            }
        }
        _ => None,
    };

    #[cfg(any(windows, target_os = "linux"))]
    if let Some(instance) = instance {
        return run_resident(instance, hidden);
    }

    #[cfg(windows)]
    return software::win::run(home, hidden, false, None, instance);
    #[cfg(not(windows))]
    run_window(home, hidden, false, None, instance)
}

#[cfg(windows)]
fn parse_win_control(args: &[OsString]) -> Option<(String, u32)> {
    let cpos = args.iter().position(|a| a == "--control")?;
    let prefix = args.get(cpos + 1)?.to_str()?.to_owned();
    let ppos = args.iter().position(|a| a == "--parent")?;
    let parent = args.get(ppos + 1)?.to_str()?.parse().ok()?;
    Some((prefix, parent))
}

#[cfg(not(windows))]
fn parse_control_port(args: &[OsString]) -> Option<u16> {
    let pos = args.iter().position(|a| a == "--control")?;
    args.get(pos + 1)?.to_str()?.parse().ok()
}

#[cfg(windows)]
struct ManagedChild {
    child: Child,
    show_event: windows_sys::Win32::Foundation::HANDLE,
    hide_event: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl ManagedChild {
    fn spawn() -> Option<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::CreateEventW;

        static SEQ: AtomicU64 = AtomicU64::new(1);
        let pid = std::process::id();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let prefix = format!("Local\\hush-gui-{pid}-{seq}");
        let show_name: Vec<u16> = format!("{prefix}-s\0").encode_utf16().collect();
        let hide_name: Vec<u16> = format!("{prefix}-h\0").encode_utf16().collect();
        // SAFETY: CreateEventW creates auto-reset named events with valid UTF-16 names.
        let show_event = unsafe { CreateEventW(std::ptr::null(), 0, 0, show_name.as_ptr()) };
        if show_event.is_null() {
            return None;
        }
        // SAFETY: CreateEventW creates auto-reset named events with valid UTF-16 names.
        let hide_event = unsafe { CreateEventW(std::ptr::null(), 0, 0, hide_name.as_ptr()) };
        if hide_event.is_null() {
            // SAFETY: show_event is a valid handle created above.
            unsafe {
                CloseHandle(show_event);
            }
            return None;
        }
        let Ok(exe) = std::env::current_exe() else {
            // SAFETY: both event handles were created above.
            unsafe {
                CloseHandle(show_event);
                CloseHandle(hide_event);
            }
            return None;
        };
        window::let_the_running_window_take_focus();
        let Ok(child) = Command::new(exe)
            .args(["--window", "--control", &prefix, "--parent", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            // SAFETY: both event handles were created above.
            unsafe {
                CloseHandle(show_event);
                CloseHandle(hide_event);
            }
            return None;
        };
        Some(Self {
            child,
            show_event,
            hide_event,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send(&mut self, cmd: u8) -> bool {
        use windows_sys::Win32::System::Threading::SetEvent;
        let handle = if cmd == CMD_HIDE {
            self.hide_event
        } else {
            self.show_event
        };
        // SAFETY: handle is an open Win32 event owned by self until Drop.
        unsafe { SetEvent(handle) != 0 }
    }
}

#[cfg(windows)]
impl Drop for ManagedChild {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        // SAFETY: show_event and hide_event are valid handles owned by self.
        unsafe {
            CloseHandle(self.show_event);
            CloseHandle(self.hide_event);
        }
    }
}

#[cfg(target_os = "linux")]
struct ManagedChild {
    child: Child,
    listener: TcpListener,
    stream: Option<TcpStream>,
}

#[cfg(target_os = "linux")]
impl ManagedChild {
    fn spawn() -> Option<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        listener.set_nonblocking(true).ok()?;
        let exe = std::env::current_exe().ok()?;
        window::let_the_running_window_take_focus();
        let child = Command::new(exe)
            .args(["--window", "--control", &port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        Some(Self {
            child,
            listener,
            stream: None,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn send(&mut self, cmd: u8) -> bool {
        if self.stream.is_none()
            && let Ok((stream, _)) = self.listener.accept()
        {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
            self.stream = Some(stream);
        }
        if let Some(stream) = self.stream.as_mut() {
            stream.write_all(&[cmd]).is_ok()
        } else {
            true
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
struct Supervisor {
    active: Option<ManagedChild>,
    closing: Vec<ManagedChild>,
}

#[cfg(any(windows, target_os = "linux"))]
impl Supervisor {
    fn new() -> Self {
        Self {
            active: None,
            closing: Vec::new(),
        }
    }

    fn reap(&mut self) {
        self.closing.retain_mut(ManagedChild::is_alive);
        if let Some(active) = self.active.as_mut()
            && !active.is_alive()
        {
            self.active = None;
        }
    }

    fn summon(&mut self) {
        self.reap();
        if let Some(active) = self.active.as_mut() {
            window::let_the_running_window_take_focus();
            if active.send(CMD_SHOW) {
                return;
            }
            if let Some(old) = self.active.take() {
                self.closing.push(old);
            }
        }
        self.active = ManagedChild::spawn();
    }

    fn toggle(&mut self) {
        self.reap();
        if let Some(mut active) = self.active.take() {
            let _ = active.send(CMD_HIDE);
            self.closing.push(active);
        } else {
            self.summon();
        }
    }
}

#[cfg(windows)]
fn run_resident(instance: Instance, hidden: bool) -> ExitCode {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
    };

    const HOTKEY_ID: i32 = 1;
    const VK_H: u32 = 0x48;
    const WM_SUMMON: u32 = WM_APP + 1;

    // SAFETY: MSG is a plain Win32 POD struct whose all-zero representation is valid.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: PeekMessageW with PM_NOREMOVE initializes the current thread's message queue.
    unsafe {
        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }
    // SAFETY: RegisterHotKey binds a thread-owned hotkey with no pointers.
    let registered = unsafe {
        RegisterHotKey(
            std::ptr::null_mut(),
            HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            VK_H,
        )
    } != 0;
    // SAFETY: GetCurrentThreadId takes no arguments and returns this thread's Win32 id.
    let main_tid = unsafe { GetCurrentThreadId() };
    let _lock = instance.listen(move || {
        // SAFETY: PostThreadMessageW posts a private WM_APP notification to the resident thread.
        unsafe {
            PostThreadMessageW(main_tid, WM_SUMMON, 0, 0);
        }
    });

    let mut supervisor = Supervisor::new();
    if !hidden {
        supervisor.summon();
    }

    loop {
        // SAFETY: GetMessageW blocks until a message arrives for this thread.
        let status = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        match msg.message {
            WM_HOTKEY if msg.wParam == HOTKEY_ID as usize => supervisor.toggle(),
            WM_SUMMON => supervisor.summon(),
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

#[cfg(target_os = "linux")]
fn run_resident(instance: Instance, hidden: bool) -> ExitCode {
    use std::sync::mpsc;

    enum Signal {
        Summon,
        Toggle,
    }

    let (tx, rx) = mpsc::channel();
    let hotkey = GlobalHotKeyManager::new().ok().filter(|manager| {
        manager
            .register(HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyH))
            .is_ok()
    });
    let on_key = tx.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed {
            let _ = on_key.send(Signal::Toggle);
        }
    }));
    let on_launch = tx;
    let _lock = instance.listen(move || {
        let _ = on_launch.send(Signal::Summon);
    });

    let mut supervisor = Supervisor::new();
    if !hidden {
        supervisor.summon();
    }
    for signal in rx {
        match signal {
            Signal::Summon => supervisor.summon(),
            Signal::Toggle => supervisor.toggle(),
        }
    }
    drop(hotkey);
    ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn spawn_control_reader(port: u16, shared: Arc<Shared>) {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    std::thread::spawn(move || {
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else {
            shared.request_hide();
            return;
        };
        let mut buf = [0u8; 1];
        loop {
            match stream.read(&mut buf) {
                Ok(1) if buf[0] == CMD_SHOW => shared.summon(),
                Ok(1) if buf[0] == CMD_HIDE => {
                    shared.request_hide();
                    return;
                }
                Ok(0) | Err(_) => {
                    shared.request_hide();
                    return;
                }
                Ok(_) => {}
            }
        }
    });
}

#[cfg(not(windows))]
fn run_window(
    home: Result<PathBuf, String>,
    hidden: bool,
    exit_on_hide: bool,
    control_port: Option<u16>,
    instance: Option<Instance>,
) -> ExitCode {
    let preferences = preferences::Preferences::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("hush")
            .with_inner_size(preferences.size(None))
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(!hidden),
        centered: true,
        #[cfg(target_os = "linux")]
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            builder.with_x11();
        })),
        ..Default::default()
    };
    let started = eframe::run_native(
        "hush",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(preferences.theme());
            look::install_fonts(&cc.egui_ctx);
            look::install_style(&cc.egui_ctx);
            let shared = Shared::new(cc.egui_ctx.clone(), window::Window::of(cc), !hidden);
            if let Some(port) = control_port {
                spawn_control_reader(port, shared.clone());
            }
            let hotkey = if exit_on_hide {
                None
            } else {
                let on_key = shared.clone();
                GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                    if event.state == HotKeyState::Pressed {
                        on_key.toggle();
                    }
                }));
                GlobalHotKeyManager::new().ok().filter(|manager| {
                    manager
                        .register(HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyH))
                        .is_ok()
                })
            };
            let lock = instance.map(|i| {
                let on_launch = shared.clone();
                i.listen(move || on_launch.summon())
            });
            Ok(Box::new(Resident {
                app: App::new(shared, home, preferences, exit_on_hide),
                _hotkey: hotkey,
                _lock: lock,
            }))
        }),
    );
    if started.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(not(windows))]
struct Resident {
    app: App,
    _hotkey: Option<GlobalHotKeyManager>,
    _lock: Option<std::fs::File>,
}

#[cfg(not(windows))]
impl eframe::App for Resident {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.update(ctx, frame);
    }
}

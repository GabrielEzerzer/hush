//! The hush-gui binary, a resident search window over the hush vault. Ctrl+Alt+H shows and hides it, a second
//! launch shows the running copy, and `--hidden` starts it without showing the window. While hidden it holds no key
//! and no value; on Windows the window is a separate process that exits when it hides.
#![windows_subsystem = "windows"]

mod app;
mod instance;
mod look;
mod preferences;
#[cfg(windows)]
mod resident;
#[cfg(windows)]
mod software;
mod window;

use std::process::ExitCode;

#[cfg(not(windows))]
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
#[cfg(not(windows))]
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

#[cfg(not(windows))]
use crate::app::{App, Shared};
use crate::instance::Claim;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let home = hushvault::vault::home().map_err(|e| format!("{e:#}"));
    #[cfg(windows)]
    if args.iter().any(|a| a == "--window") {
        return software::win::run(home, resident::control(&args));
    }
    let hidden = args.iter().any(|a| a == "--hidden");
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

    #[cfg(windows)]
    return resident::run(instance, hidden);
    #[cfg(not(windows))]
    run_window(home, hidden, instance)
}

#[cfg(not(windows))]
fn run_window(
    home: Result<std::path::PathBuf, String>,
    hidden: bool,
    instance: Option<crate::instance::Instance>,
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
            let hotkey = GlobalHotKeyManager::new().ok().filter(|manager| {
                manager
                    .register(HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyH))
                    .is_ok()
            });
            let on_key = shared.clone();
            GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                if event.state == HotKeyState::Pressed {
                    on_key.toggle();
                }
            }));
            let lock = instance.map(|i| {
                let on_launch = shared.clone();
                i.listen(move || on_launch.summon())
            });
            Ok(Box::new(Resident {
                app: App::new(shared, home, preferences),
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

//! Showing the window from outside its frame loop. A hidden window gets no repaint on Windows, so the hotkey and the
//! second-launch signal show it with Win32 calls there; other systems get a viewport command and a repaint.

use eframe::egui::{Context, ViewportCommand};

#[derive(Clone, Copy)]
pub struct Window {
    #[cfg(windows)]
    hwnd: isize,
}

impl Window {
    pub fn of(cc: &eframe::CreationContext) -> Window {
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
                _ => 0,
            };
            Window { hwnd }
        }
        #[cfg(not(windows))]
        {
            let _ = cc;
            Window {}
        }
    }

    pub fn show(self, ctx: &Context) {
        #[cfg(windows)]
        if self.hwnd != 0 {
            use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOW, SetForegroundWindow, ShowWindow};
            let hwnd = self.hwnd as windows_sys::Win32::Foundation::HWND;
            // SAFETY: the handle names this process's own top-level window, which lives until the process exits.
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
            }
        }
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }
}

pub fn let_the_running_window_take_focus() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        // SAFETY: AllowSetForegroundWindow takes a process id and no pointers.
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
        }
    }
}

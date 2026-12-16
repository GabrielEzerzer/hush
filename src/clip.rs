//! `hush copy`: a detached copy of hush puts one value on the clipboard, then clears it after a delay if the
//! clipboard still holds that value. The value never passes through argv, the environment or a pipe.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use zeroize::Zeroizing;

pub const CLEAR_AFTER: Duration = Duration::from_secs(30);
pub const READY: &str = "hush-copy-ready";
const ATTEMPTS: u32 = 20;
const RETRY_PAUSE: Duration = Duration::from_millis(100);

pub enum Content {
    Text(Zeroizing<String>),
    NoText,
    Unreadable,
}

pub trait Board {
    fn content(&mut self) -> Content;
    fn clear(&mut self) -> bool;
}

pub fn clear_if_unchanged(board: &mut impl Board, copied: &str, pause: Duration) -> bool {
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(pause);
        }
        match board.content() {
            Content::Text(now) if now.as_str() == copied => {
                if board.clear() {
                    return true;
                }
            }
            Content::Text(_) | Content::NoText => return false,
            Content::Unreadable => {}
        }
    }
    false
}

pub struct System(arboard::Clipboard);

impl Board for System {
    fn content(&mut self) -> Content {
        match self.0.get_text() {
            Ok(text) => Content::Text(Zeroizing::new(text)),
            Err(arboard::Error::ContentNotAvailable) => Content::NoText,
            Err(_) => Content::Unreadable,
        }
    }

    fn clear(&mut self) -> bool {
        self.0.clear().is_ok()
    }
}

fn unavailable(e: arboard::Error) -> anyhow::Error {
    anyhow!("the clipboard is not available here: {e}")
}

pub fn put(value: &str) -> Result<System> {
    let mut board = arboard::Clipboard::new().map_err(unavailable)?;
    let set = board.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        set.exclude_from_history()
            .exclude_from_cloud()
            .exclude_from_monitoring()
    };
    #[cfg(target_os = "macos")]
    let set = {
        use arboard::SetExtApple;
        set.exclude_from_history()
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let set = {
        use arboard::SetExtLinux;
        set.exclude_from_history()
    };
    let written = set.text(value);
    let mut board = System(board);
    if let Err(e) = written {
        clear_if_unchanged(&mut board, value, RETRY_PAUSE);
        return Err(unavailable(e));
    }
    Ok(board)
}

pub fn hold(mut board: System, copied: &str) {
    std::thread::sleep(CLEAR_AFTER);
    clear_if_unchanged(&mut board, copied, RETRY_PAUSE);
}

pub fn spawn_holder(exe: &Path, home: &Path, args: &[OsString]) -> Result<std::process::Child> {
    let home = std::path::absolute(home).context("resolving the vault folder")?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env("HUSH_HOME", home)
        .env_remove("CLICOLOR_FORCE")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    detach(&mut cmd);
    keep_own_stdio();
    let mut child = cmd.spawn().context("starting the clipboard helper")?;
    let mut report = BufReader::new(child.stderr.take().context("no pipe from the clipboard helper")?);
    let mut line = String::new();
    report
        .read_line(&mut line)
        .context("waiting for the clipboard helper")?;
    if line.trim_end() == READY {
        return Ok(child);
    }
    report
        .read_to_string(&mut line)
        .context("reading the clipboard helper's error")?;
    child.wait().context("waiting for the clipboard helper")?;
    let message = line.trim();
    let message = message.strip_prefix("hush:").unwrap_or(message).trim();
    if message.is_empty() {
        bail!("the clipboard helper stopped before copying");
    }
    bail!("{message}")
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(windows)]
fn keep_own_stdio() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle takes no pointers, and SetHandleInformation only clears a flag on the handle it returned.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(unix)]
fn keep_own_stdio() {}

#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        reads: Vec<Option<&'static str>>,
        clears_fail: u32,
        cleared: bool,
    }

    impl Board for Fake {
        fn content(&mut self) -> Content {
            match self.reads.first().copied() {
                None => Content::Unreadable,
                Some(read) => {
                    if self.reads.len() > 1 {
                        self.reads.remove(0);
                    }
                    match read {
                        Some("") => Content::NoText,
                        Some(text) => Content::Text(Zeroizing::new(text.to_owned())),
                        None => Content::Unreadable,
                    }
                }
            }
        }

        fn clear(&mut self) -> bool {
            if self.clears_fail > 0 {
                self.clears_fail -= 1;
                return false;
            }
            self.cleared = true;
            true
        }
    }

    fn board(reads: &[Option<&'static str>]) -> Fake {
        Fake {
            reads: reads.to_vec(),
            clears_fail: 0,
            cleared: false,
        }
    }

    fn clears(board: &mut Fake) -> bool {
        let done = clear_if_unchanged(board, "s3cret", Duration::ZERO);
        assert_eq!(done, board.cleared);
        done
    }

    #[test]
    fn the_clipboard_is_cleared_only_while_it_still_holds_the_copied_value() {
        assert!(clears(&mut board(&[Some("s3cret")])));
        for text in ["copied by the user since", "s3cret ", ""] {
            assert!(!clears(&mut board(&[Some(text)])), "{text:?} was cleared");
        }
    }

    #[test]
    fn a_busy_clipboard_is_retried_before_giving_up() {
        assert!(clears(&mut board(&[None, None, Some("s3cret")])));
        assert!(!clears(&mut board(&[None, Some("copied by the user since")])));
        let mut failing = board(&[Some("s3cret")]);
        failing.clears_fail = 3;
        assert!(clears(&mut failing));
        assert!(!clears(&mut board(&[None])), "an unreadable clipboard was cleared");
    }
}

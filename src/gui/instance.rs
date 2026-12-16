//! One window per vault: the first copy holds `gui.lock` in the vault folder and listens on a loopback port named in
//! `gui.port`; a later copy finds the lock taken, asks the running one to show itself and exits.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const SHOW: &[u8; 4] = b"show";

pub enum Claim {
    First(Instance),
    AlreadyRunning,
}

pub struct Instance {
    _lock: File,
    listener: TcpListener,
}

pub fn claim(home: &Path) -> io::Result<Claim> {
    hushvault::vault::create_private_dir(home).map_err(io::Error::other)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("gui.lock"))?;
    match lock.try_lock() {
        Ok(()) => {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            fs::write(home.join("gui.port"), listener.local_addr()?.port().to_string())?;
            Ok(Claim::First(Instance { _lock: lock, listener }))
        }
        Err(TryLockError::WouldBlock) => {
            let _ = ask_to_show(home);
            Ok(Claim::AlreadyRunning)
        }
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn ask_to_show(home: &Path) -> io::Result<()> {
    let mut last = io::Error::other("the running window did not answer");
    for _ in 0..20 {
        let port = fs::read_to_string(home.join("gui.port"))
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok());
        if let Some(port) = port {
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            match TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                Ok(mut stream) => return stream.write_all(SHOW),
                Err(e) => last = e,
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(last)
}

impl Instance {
    pub fn listen(self, on_show: impl Fn() + Send + 'static) -> File {
        let listener = self.listener;
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut word = [0u8; 4];
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                if stream.read_exact(&mut word).is_ok() && &word == SHOW {
                    on_show();
                }
            }
        });
        self._lock
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_second_claim_asks_the_first_to_show_itself() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("not-set-up");
        let Claim::First(first) = claim(&path).unwrap() else {
            panic!("the first claim found a running window");
        };
        let (shown, asked) = mpsc::channel();
        let _lock = first.listen(move || shown.send(()).unwrap());
        assert!(matches!(claim(&path).unwrap(), Claim::AlreadyRunning));
        asked.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

//! Only one DualVoice per user.
//!
//! The first instance holds an exclusive lock on a file and listens on a
//! loopback port. A second instance finds the lock taken, asks the first one to
//! show its window, and exits.

use std::fs::{File, OpenOptions};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Loopback port the running instance listens on for "show yourself".
pub const CONTROL_PORT: u16 = 39474;
const SHOW: &[u8] = b"dualvoice-show";

/// What [`SingleInstance::acquire`] found.
#[derive(Debug)]
pub enum Instance {
    /// We are the first: keep the guard alive for the whole run.
    First(SingleInstance),
    /// Another instance runs; it has been asked to show its window.
    Second,
}

/// Held by the running instance.
#[derive(Debug)]
pub struct SingleInstance {
    _lock: File,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SingleInstance {
    /// Takes the lock stored in `dir`, or tells the running instance to show up.
    /// `on_show` is called (from another thread) when a second launch happens.
    pub fn acquire(
        dir: &Path,
        port: u16,
        on_show: impl Fn() + Send + 'static,
    ) -> std::io::Result<Instance> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("instance.lock"))?;
        if file.try_lock().is_err() {
            if let Ok(socket) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) {
                let _ = socket.send_to(SHOW, SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
            }
            return Ok(Instance::Second);
        }
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = socket.ok().and_then(|socket| {
            socket
                .set_read_timeout(Some(Duration::from_millis(250)))
                .ok()?;
            let stop = stop.clone();
            thread::Builder::new()
                .name("dv-single".to_string())
                .spawn(move || {
                    let mut buffer = [0u8; 32];
                    while !stop.load(Ordering::Relaxed) {
                        if let Ok((length, _)) = socket.recv_from(&mut buffer)
                            && buffer.get(..length) == Some(SHOW)
                        {
                            on_show();
                        }
                    }
                })
                .ok()
        });
        Ok(Instance::First(Self {
            _lock: file,
            stop,
            thread,
        }))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn the_second_launch_is_refused_and_wakes_the_first() {
        let dir = std::env::temp_dir().join(format!("dualvoice-single-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shown = Arc::new(AtomicUsize::new(0));
        let counter = shown.clone();
        let first = SingleInstance::acquire(&dir, 43_474, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        let Instance::First(guard) = first else {
            panic!("first launch must win")
        };

        let second = SingleInstance::acquire(&dir, 43_474, || {}).unwrap();
        assert!(matches!(second, Instance::Second));
        for _ in 0..40 {
            if shown.load(Ordering::SeqCst) > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(shown.load(Ordering::SeqCst), 1);

        drop(guard);
        let third = SingleInstance::acquire(&dir, 43_474, || {}).unwrap();
        assert!(
            matches!(third, Instance::First(_)),
            "the lock is released on exit"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

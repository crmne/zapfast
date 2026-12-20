//! Graceful shutdown on SIGTERM/SIGINT (Unix only).
//!
//! The process installs a minimal signal handler whose only jobs
//! are setting an atomic flag and writing one byte to a self-pipe;
//! both are async-signal-safe. A dedicated watcher thread blocks
//! reading that pipe and calls the shell `Waker` from normal
//! thread context, which also ends the headless shell sleep. The
//! app polls [`requested`] at the top of every background frame
//! and then takes the ordinary quit path (`quit_requested` plus
//! viewport close), so the existing `App::shutdown` teardown
//! (settings flush, draft flush, backend stop with a bounded
//! wait, file flush) runs exactly as for a tray quit, and the
//! process exits 0 instead of dying by signal.
//!
//! The handler deliberately does no allocation, locking or Rust
//! calls beyond the atomic store and `write(2)`. The pipe fds and
//! the libc entry points are declared directly instead of adding
//! a `libc` dependency on macOS, where this crate is not already
//! a direct dependency; the numeric constants used (SIGINT 2,
//! SIGTERM 15, F_GETFL/F_SETFL, F_SETFD, O_NONBLOCK) are the same
//! on Linux and macOS.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::backend::Waker;

static REQUESTED: AtomicBool = AtomicBool::new(false);
static READ_FD: AtomicI32 = AtomicI32::new(-1);
static WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static INSTALLED: std::sync::Once = std::sync::Once::new();

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const O_NONBLOCK: i32 = 0x0004;

unsafe extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
    fn pipe(fds: *mut i32) -> i32;
    fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    fn write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
}

/// The whole signal handler: record the request and wake the
/// watcher thread through the pipe. Nothing else is safe here.
extern "C" fn handle_signal(_signum: i32) {
    REQUESTED.store(true, Ordering::SeqCst);
    let fd = WRITE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = [1u8; 1];
        // SAFETY: a one-byte write to a non-blocking pipe fd is
        // async-signal-safe and cannot block even if unread.
        unsafe {
            write(fd, byte.as_ptr().cast(), 1);
        }
    }
}

/// Whether SIGTERM or SIGINT has been received since install.
pub fn requested() -> bool {
    REQUESTED.load(Ordering::SeqCst)
}

/// Create the self-pipe once, with the write end non-blocking and
/// both ends close-on-exec. Returns false if pipe creation fails.
fn ensure_pipe() -> bool {
    if READ_FD.load(Ordering::SeqCst) >= 0 {
        return true;
    }
    let mut fds = [0i32; 2];
    // SAFETY: `fds` is a valid two-element array for `pipe`.
    let rc = unsafe { pipe(fds.as_mut_ptr()) };
    if rc != 0 {
        return false;
    }
    for fd in fds {
        // SAFETY: fds are freshly created and valid.
        unsafe {
            fcntl(fd, F_SETFD, FD_CLOEXEC);
        }
    }
    // SAFETY: fds are freshly created and valid.
    let flags = unsafe { fcntl(fds[1], F_GETFL, 0) };
    if flags >= 0 {
        // SAFETY: same fd validity; setting O_NONBLOCK on the
        // write end keeps the signal handler non-blocking.
        unsafe {
            fcntl(fds[1], F_SETFL, flags | O_NONBLOCK);
        }
    }
    READ_FD.store(fds[0], Ordering::SeqCst);
    WRITE_FD.store(fds[1], Ordering::SeqCst);
    true
}

/// Install SIGTERM/SIGINT handlers and the watcher thread that
/// wakes the shell. Idempotent; intended to be called once from
/// `main` before the shell starts. If pipe creation fails the
/// atomic flag still works for the windowed loop, which polls it
/// every frame; only the headless wakeup is lost.
pub fn install(waker: Waker) {
    INSTALLED.call_once(|| {
        if !ensure_pipe() {
            return;
        }
        let handler = handle_signal as *const () as usize;
        // SAFETY: `handle_signal` is a valid extern "C" handler.
        unsafe {
            signal(SIGTERM, handler);
            signal(SIGINT, handler);
        }
        let read_fd = READ_FD.load(Ordering::SeqCst);
        std::thread::Builder::new()
            .name("signal-watcher".into())
            .spawn(move || {
                let mut buf = [0u8; 64];
                loop {
                    // SAFETY: read_fd is the pipe read end created
                    // in ensure_pipe and never closed.
                    let n = unsafe { read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n > 0 {
                        waker.wake();
                    } else if n < 0 {
                        match std::io::Error::last_os_error().raw_os_error() {
                            Some(4) => continue, // EINTR: a signal with no byte, retry.
                            _ => break,
                        }
                    } else {
                        break; // Write end closed: process is going away.
                    }
                }
            })
            .ok();
    });
}

/// Test support: forget any recorded request. The pipe byte (if
/// any) is left for the watcher thread to drain.
#[cfg(test)]
pub(crate) fn reset_for_test() {
    REQUESTED.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_records_request_without_installing_signals() {
        assert!(ensure_pipe());
        reset_for_test();
        assert!(!requested());
        handle_signal(SIGTERM);
        assert!(requested());
        handle_signal(SIGINT);
        assert!(requested());
        reset_for_test();
        assert!(!requested());
    }
}

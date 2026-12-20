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
//! wait, file flush) runs exactly as for a tray quit. As with
//! tray Quit, shutdown is bounded and best-effort: exit status 0
//! indicates that the ordinary quit path finished, not a hard
//! guarantee that every asynchronous backend write completed
//! before the deadline.
//!
//! The handler deliberately does no allocation, locking or Rust
//! calls beyond the atomic store and `write(2)`. The pipe fds and
//! the libc entry points are declared directly instead of adding
//! a `libc` dependency on macOS, where this crate is not already
//! a direct dependency.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::backend::Waker;

static REQUESTED: AtomicBool = AtomicBool::new(false);
static READ_FD: AtomicI32 = AtomicI32::new(-1);
static WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static INSTALLED: std::sync::Once = std::sync::Once::new();

const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;

// `O_NONBLOCK` differs between BSD/macOS and Linux ABIs.
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
const O_NONBLOCK: i32 = 0x0004;
#[cfg(all(target_os = "linux", any(target_arch = "mips", target_arch = "mips64")))]
const O_NONBLOCK: i32 = 0x0080;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "sparc", target_arch = "sparc64")
))]
const O_NONBLOCK: i32 = 0x4000;
#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "sparc",
        target_arch = "sparc64"
    ))
))]
const O_NONBLOCK: i32 = 0x0800;

const EINTR: i32 = 4;

unsafe extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
    fn pipe(fds: *mut i32) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    fn write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
}

/// The whole signal handler: record the request, wake the watcher
/// thread through the pipe, and restore `SIG_DFL` so a second
/// SIGTERM/SIGINT still terminates the process if the main thread
/// is stalled. Nothing else is safe here.
extern "C" fn handle_signal(signum: i32) {
    // SAFETY: `signal(signum, SIG_DFL)` is async-signal-safe and lets
    // a repeated signal terminate a stalled instance.
    unsafe {
        signal(signum, SIG_DFL);
    }
    record_signal_request();
}

fn record_signal_request() {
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

/// Create and configure the self-pipe once: both ends close-on-exec,
/// write end non-blocking. Returns `Some((read_fd, write_fd))` only
/// when every descriptor configuration step succeeded; otherwise
/// closes both fds and returns `None` without publishing them.
fn create_pipe() -> Option<(i32, i32)> {
    let mut fds = [0i32; 2];
    // SAFETY: `fds` is a valid two-element array for `pipe`.
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    let fail = |fds: [i32; 2]| -> Option<(i32, i32)> {
        // SAFETY: both fds were just created and are not yet published.
        unsafe {
            close(fds[0]);
            close(fds[1]);
        }
        None
    };
    for fd in fds {
        // SAFETY: fds are freshly created and valid.
        if unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) } == -1 {
            return fail(fds);
        }
    }
    // SAFETY: write end is freshly created and valid.
    let flags = unsafe { fcntl(fds[1], F_GETFL, 0) };
    if flags < 0 {
        return fail(fds);
    }
    // SAFETY: setting O_NONBLOCK on the write end keeps the signal
    // handler non-blocking even if the pipe fills before draining.
    if unsafe { fcntl(fds[1], F_SETFL, flags | O_NONBLOCK) } == -1 {
        return fail(fds);
    }
    Some((fds[0], fds[1]))
}

/// Install SIGTERM/SIGINT handlers and the watcher thread that
/// wakes the shell. Idempotent; intended to be called once from
/// `main` before the shell starts.
///
/// The pipe and watcher thread must both be ready before either
/// signal disposition is replaced; if setup fails, the OS default
/// signal behaviour is preserved and a warning is logged.
pub fn install(waker: Waker) {
    INSTALLED.call_once(|| {
        let Some((read_fd, write_fd)) = create_pipe() else {
            log::warn!("could not create shutdown signal pipe; keeping default SIGTERM/SIGINT");
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("signal-watcher".into())
            .spawn(move || {
                let mut buf = [0u8; 64];
                loop {
                    // SAFETY: read_fd is the pipe read end created in
                    // create_pipe and kept open for process lifetime.
                    let n = unsafe { read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
                    if n > 0 {
                        waker.wake();
                    } else if n < 0 {
                        match std::io::Error::last_os_error().raw_os_error() {
                            Some(EINTR) => continue,
                            _ => break,
                        }
                    } else {
                        break; // Write end closed: process is going away.
                    }
                }
            });
        if let Err(error) = spawned {
            // SAFETY: neither fd was published and no handler was installed.
            unsafe {
                close(read_fd);
                close(write_fd);
            }
            log::warn!(
                "could not spawn shutdown signal watcher ({error}); keeping default SIGTERM/SIGINT"
            );
            return;
        }
        READ_FD.store(read_fd, Ordering::SeqCst);
        WRITE_FD.store(write_fd, Ordering::SeqCst);
        let handler = handle_signal as *const () as usize;
        // SAFETY: `handle_signal` is a valid extern "C" handler and the
        // non-blocking pipe and watcher thread are already running.
        // Preserve a launcher's explicit `SIG_IGN` disposition (e.g. an
        // async child started by a non-job-control shell).
        for sig in [SIGTERM, SIGINT] {
            unsafe {
                let prev = signal(sig, handler);
                if prev == SIG_IGN {
                    signal(sig, SIG_IGN);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_sets_nonblocking_write_and_closes_cleanly() {
        let (read_fd, write_fd) = create_pipe().expect("pipe creation succeeds");
        // SAFETY: write_fd is valid and owned by this test.
        let flags = unsafe { fcntl(write_fd, F_GETFL, 0) };
        assert!(flags >= 0);
        assert_ne!(
            flags & O_NONBLOCK,
            0,
            "write end must be configured with O_NONBLOCK"
        );
        // SAFETY: both fds are owned by this test and closed once.
        unsafe {
            close(read_fd);
            close(write_fd);
        }
    }

    #[test]
    fn handler_records_request_without_installing_signals() {
        // Hold a local mutex so repeated/parallel calls do not race on
        // the process-wide flag, and do not publish a shared pipe fd.
        static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = GUARD.lock().unwrap_or_else(|p| p.into_inner());
        let prev = REQUESTED.load(Ordering::SeqCst);
        let prev_write = WRITE_FD.swap(-1, Ordering::SeqCst);
        REQUESTED.store(false, Ordering::SeqCst);
        record_signal_request();
        let after_first = requested();
        REQUESTED.store(false, Ordering::SeqCst);
        record_signal_request();
        let after_second = requested();
        WRITE_FD.store(prev_write, Ordering::SeqCst);
        REQUESTED.store(prev, Ordering::SeqCst);
        assert!(after_first);
        assert!(after_second);
    }
}

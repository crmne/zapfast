//! Graceful shutdown on SIGTERM/SIGINT (Unix only).
//!
//! A small Tokio task awaits the first SIGTERM or SIGINT, records the
//! request in an atomic flag, and wakes the shell. The app polls
//! [`requested`] at the top of every background frame and then takes
//! the ordinary quit path (`quit_requested` plus viewport close), so
//! the existing `App::shutdown` teardown (settings flush, draft
//! flush, backend stop with a bounded wait, file flush) runs exactly
//! as for a tray quit. As with tray Quit, shutdown is bounded and
//! best-effort: exit status 0 indicates that the ordinary quit path
//! finished, not a hard guarantee that every asynchronous backend
//! write completed before the deadline.
//!
//! A second SIGTERM or SIGINT exits the process at once, without
//! cleanup, so an instance whose main thread has stalled can still
//! be stopped from a terminal or session manager. That forced exit
//! uses a nonzero status, so a launcher can tell it apart from an
//! ordinary quit that finished cleanup.
//!
//! Registration replaces any inherited disposition, including an
//! inherited `SIG_IGN`: a background process started with SIGINT
//! ignored begins ordinary shutdown on SIGINT once installed
//! (Tokio does not expose the previous disposition). If both
//! registrations fail, the OS default behaviour is untouched; if
//! only SIGTERM registers, that stream alone drives shutdown, so
//! SIGTERM cannot be left neither terminating nor recording a
//! request. Two closely spaced deliveries of the same signal kind
//! can coalesce into one Tokio notification before the first is
//! recorded, in which case a third delivery is needed for the
//! forced exit; a SIGTERM/SIGINT pair does not coalesce.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::Waker;

static REQUESTED: AtomicBool = AtomicBool::new(false);
static INSTALLED: std::sync::Once = std::sync::Once::new();
/// Set inside the signal task once both handlers are registered, so
/// callers (and the child-process test) can wait for real readiness
/// instead of racing the thread spawn.
static REGISTERED: AtomicBool = AtomicBool::new(false);

/// Whether signal handling is ready: SIGTERM is registered, and
/// SIGINT is registered unless it failed, in which case SIGTERM
/// alone drives shutdown. False if installation has not run or
/// the runtime/handler setup failed before any registration.
pub fn registered() -> bool {
    REGISTERED.load(Ordering::SeqCst)
}

/// Whether SIGTERM or SIGINT has been received since install.
pub fn requested() -> bool {
    REQUESTED.load(Ordering::SeqCst)
}

/// Await the next SIGTERM or SIGINT on either stream. With no
/// interrupt stream (registration failed), only SIGTERM is awaited.
async fn next_signal(
    terminate: &mut tokio::signal::unix::Signal,
    interrupt: &mut Option<tokio::signal::unix::Signal>,
) {
    match interrupt {
        Some(interrupt) => {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        }
        None => {
            terminate.recv().await;
        }
    }
}

/// Install SIGTERM/SIGINT handling on a dedicated Tokio runtime
/// thread and wake the shell when a signal arrives. Idempotent;
/// intended to be called once from `main` before the shell starts.
/// If both registrations fail, the OS default signal behaviour is
/// kept and a warning is logged.
pub fn install(waker: Waker) {
    INSTALLED.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("zapfast-signals".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::warn!(
                            "could not start shutdown signal runtime ({error}); \
                             keeping default SIGTERM/SIGINT"
                        );
                        return;
                    }
                };
                runtime.block_on(async move {
                    use tokio::signal::unix::{SignalKind, signal};
                    let mut terminate = match signal(SignalKind::terminate()) {
                        Ok(stream) => stream,
                        Err(error) => {
                            log::warn!(
                                "could not listen for SIGTERM ({error}); \
                                 keeping default SIGTERM/SIGINT"
                            );
                            return;
                        }
                    };
                    // SIGINT is best-effort: if it cannot register,
                    // keep listening on SIGTERM alone rather than
                    // dropping that stream (Tokio keeps its handler
                    // installed for the process lifetime, which would
                    // leave SIGTERM neither terminating nor recorded).
                    let mut interrupt = match signal(SignalKind::interrupt()) {
                        Ok(stream) => Some(stream),
                        Err(error) => {
                            log::warn!(
                                "could not listen for SIGINT ({error}); \
                                 SIGTERM alone will drive shutdown"
                            );
                            None
                        }
                    };
                    REGISTERED.store(true, Ordering::SeqCst);
                    // First signal: record the request and wake the
                    // shell so the ordinary quit path runs. The wake
                    // goes through a blocking thread without awaiting
                    // it: waking can contend on the egui context lock,
                    // and a main thread stalled holding it must not
                    // stop this task reaching the forced exit below.
                    next_signal(&mut terminate, &mut interrupt).await;
                    REQUESTED.store(true, Ordering::SeqCst);
                    let wake_waker = waker.clone();
                    if std::thread::Builder::new()
                        .name("zapfast-signal-wake".into())
                        .spawn(move || wake_waker.wake())
                        .is_err()
                    {
                        // The detached wake could not start (resource
                        // limit). Wake inline rather than dropping the
                        // request: a hidden, idle shell has no other
                        // wake due, so the latched flag alone would
                        // never start the quit path.
                        log::warn!("could not spawn signal wake thread; waking inline");
                        waker.wake();
                    }
                    // Second signal: exit at once with a nonzero
                    // status. This is the escape hatch for a main
                    // thread too stalled to poll the flag, so no
                    // cleanup is attempted here.
                    next_signal(&mut terminate, &mut interrupt).await;
                    std::process::exit(1);
                });
            });
        if let Err(error) = spawned {
            log::warn!(
                "could not spawn shutdown signal thread ({error}); \
                 keeping default SIGTERM/SIGINT"
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    /// A real SIGTERM delivered to a child process that installed
    /// the handlers records the request there. The child signals
    /// readiness on stdout first so the parent's kill cannot race
    /// handler installation.
    #[test]
    fn sigterm_records_request_in_child_process() {
        const CHILD_ENV: &str = "ZAPFAST_TEST_SIGTERM_CHILD";
        if std::env::var_os(CHILD_ENV).is_some() {
            install(Waker::default());
            // `install` returns after spawning the thread; the
            // handlers register inside its runtime. Announce
            // readiness only once they are actually in place, or
            // the parent's SIGTERM could arrive before registration
            // and kill this process by default disposition.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !registered() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert!(registered(), "signal handlers never registered");
            println!("ready");
            use std::io::Write;
            let _ = std::io::stdout().flush();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !requested() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if !requested() {
                std::process::exit(3);
            }
            println!("requested");
            let _ = std::io::stdout().flush();
            // Stay alive until the parent's second signal forces the
            // exit; the 10 s bound stops a leaked child lingering.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            std::process::exit(4);
        }
        let exe = std::env::current_exe().expect("current test binary");
        let mut child = Command::new(exe)
            .env(CHILD_ENV, "1")
            .args([
                "--exact",
                "signal_shutdown::tests::sigterm_records_request_in_child_process",
                "--nocapture",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn SIGTERM child test");
        let mut reader = BufReader::new(child.stdout.take().expect("child stdout"));
        let mut ready = false;
        let mut seen = Vec::new();
        for line in (&mut reader).lines() {
            match line {
                Ok(line) if line.starts_with("ready") => {
                    ready = true;
                    break;
                }
                Ok(line) => seen.push(line),
                Err(_) => break,
            }
        }
        assert!(ready, "child test did not signal readiness: {seen:?}");
        let kill_term = |child: &std::process::Child| {
            Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .is_ok_and(|status| status.success())
        };
        assert!(
            kill_term(&child),
            "could not send first SIGTERM to child test"
        );
        // Wait until the child reports the request was recorded, so
        // the second signal exercises the forced-exit path instead
        // of coalescing with the first.
        let mut recorded = false;
        for line in (&mut reader).lines() {
            match line {
                Ok(line) if line.starts_with("requested") => {
                    recorded = true;
                    break;
                }
                Ok(line) => seen.push(line),
                Err(_) => break,
            }
        }
        assert!(recorded, "child did not record the first SIGTERM: {seen:?}");
        assert!(
            kill_term(&child),
            "could not send second SIGTERM to child test"
        );
        let status = child.wait().expect("wait for SIGTERM child test");
        drop(reader);
        assert_eq!(
            status.code(),
            Some(1),
            "second signal must force exit 1, got {status}"
        );
    }
}

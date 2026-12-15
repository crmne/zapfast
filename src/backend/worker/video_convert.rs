//! Optional `ffmpeg` conversion of non-MP4 videos to WhatsApp-playable MP4.
//!
//! WhatsApp delivers inline video messages only as MP4 and drops other
//! containers without notifying either side (#553). Native screen recorders on
//! macOS write QuickTime `.mov` files and Linux recorders often write `.mkv`
//! or `.webm`. When `ffmpeg` is available on `PATH` with `libx264` or
//! `libopenh264`, those attachments are transcoded to H.264 (`yuv420p`) + AAC
//! MP4 with `+faststart` before upload. When `ffmpeg` is absent or conversion
//! fails, the caller falls back to sending the original file as a document.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::model::{ATTACHMENT_DOWNLOAD_LIMIT, UploadGate};

/// Maximum converted MP4 size sent as a video message. Larger clips fall back
/// to sending the original file as a document, matching the 64 MiB limit used
/// across attachments.
const MAX_CONVERTED_BYTES: u64 = ATTACHMENT_DOWNLOAD_LIMIT;
/// Headroom above [`MAX_CONVERTED_BYTES`] before aborting a running `ffmpeg`
/// process early so oversized conversions do not fill disk.
const ABORT_OUTPUT_BYTES: u64 = MAX_CONVERTED_BYTES + 4 * 1024 * 1024;
/// Upper bound on a single conversion so a malformed input cannot stall a task.
const CONVERT_TIMEOUT: Duration = Duration::from_secs(300);
/// Upper bound on the one-time `ffmpeg -encoders` capability probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on stdout captured from `ffmpeg -encoders`.
const MAX_PROBE_BYTES: u64 = 2 * 1024 * 1024;
/// Poll interval while waiting for `ffmpeg`, checking cancellation and timeout.
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Maximum wait for in-flight conversions to reap their `ffmpeg` child and
/// remove temporary directories during worker shutdown or account reset.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
/// Maximum concurrent `ffmpeg` conversions across all accounts. Software H.264
/// encoders already use multiple threads, so serializing encodes avoids CPU
/// contention, limits temporary disk usage, and pipelines converting the next
/// batch item while the previous one uploads.
const MAX_CONCURRENT_CONVERSIONS: usize = 1;

/// Result of attempting to convert an outgoing non-MP4 video.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Converted MP4 bytes ready to upload as `video/mp4`.
    Converted(Vec<u8>),
    /// Conversion was unavailable or failed; send the original file as a document.
    Fallback,
    /// The upload or worker was cancelled while converting; do not send anything.
    Cancelled,
}

/// Account-owned lifecycle for outgoing video conversions.
///
/// Tracks every in-flight conversion started by a worker so quitting, logging
/// out, or removing an account cancels queued and running conversions and
/// waits for `ffmpeg` children and temporary directories to finish cleaning up.
pub(super) struct State {
    generation: Arc<Generation>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            generation: Arc::new(Generation::new()),
        }
    }
}

impl State {
    /// Returns a clonable handle bound to the worker's current conversion
    /// generation.
    pub(super) fn handle(&self) -> Handle {
        Handle {
            generation: Arc::clone(&self.generation),
        }
    }

    /// Cancels all queued and running conversions for the current generation
    /// and waits (bounded by [`STOP_TIMEOUT`]) for running `ffmpeg` children
    /// and their temporary directories to clean up. Replaces the generation so
    /// a later account linked in the same worker can convert normally.
    pub(super) async fn stop(&mut self) {
        let previous = std::mem::replace(&mut self.generation, Arc::new(Generation::new()));
        let pending = previous.stop_and_drain();
        if pending.is_empty() {
            return;
        }
        let deadline = tokio::time::Instant::now() + STOP_TIMEOUT;
        for done in pending {
            let _ = tokio::time::timeout_at(deadline, done).await;
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = self.generation.stop_and_drain();
    }
}

/// Clonable handle given to attachment send tasks to run a conversion under
/// the worker's lifecycle and the process-wide concurrency limit.
#[derive(Clone)]
pub(super) struct Handle {
    generation: Arc<Generation>,
}

impl Handle {
    /// Converts `path` (with pinned `demuxer`) to an H.264 + AAC MP4 in a
    /// temporary directory, respecting upload cancellation, worker shutdown,
    /// the shared conversion concurrency limit, and bounded timeouts.
    pub(super) async fn convert(
        &self,
        path: PathBuf,
        demuxer: &'static str,
        gate: UploadGate,
    ) -> Outcome {
        self.convert_using(
            conversion_slots(),
            &ENCODER_CACHE,
            OsString::from("ffmpeg"),
            path,
            demuxer,
            gate,
            CONVERT_TIMEOUT,
            PROBE_TIMEOUT,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn convert_using(
        &self,
        slots: &Arc<Semaphore>,
        cache: &'static EncoderCache,
        ffmpeg_bin: OsString,
        path: PathBuf,
        demuxer: &'static str,
        gate: UploadGate,
        convert_timeout: Duration,
        probe_timeout: Duration,
    ) -> Outcome {
        let mut stopped = self.generation.stopped.subscribe();
        if gate.is_cancelled() || *stopped.borrow() {
            gate.cancel();
            return Outcome::Cancelled;
        }

        let Some(permit) = acquire_slot(slots, &gate, &mut stopped).await else {
            gate.cancel();
            return Outcome::Cancelled;
        };

        let Some(registration) = self.generation.register(gate.clone()) else {
            drop(permit);
            gate.cancel();
            return Outcome::Cancelled;
        };

        let cancel = CancelSignal {
            gate: gate.clone(),
            stopped,
        };
        let outcome = tokio::task::spawn_blocking(move || {
            // Declared first so reverse drop order releases the semaphore slot
            // and signals shutdown completion only after `ChildGuard` and
            // `TempDir` inside conversion/probing have finished cleaning up.
            let _registration = registration;
            let _permit = permit;
            convert_blocking(
                cache,
                &ffmpeg_bin,
                &path,
                demuxer,
                &cancel,
                convert_timeout,
                probe_timeout,
            )
        })
        .await
        .unwrap_or(Outcome::Fallback);

        if outcome == Outcome::Cancelled {
            gate.cancel();
        }
        outcome
    }
}

struct Generation {
    stopped: watch::Sender<bool>,
    in_flight: Mutex<HashMap<u64, InFlight>>,
    next_id: AtomicU64,
}

struct InFlight {
    gate: UploadGate,
    done: oneshot::Receiver<()>,
}

struct RegistrationGuard {
    generation: Arc<Generation>,
    id: u64,
    _done: oneshot::Sender<()>,
}

impl Drop for RegistrationGuard {
    fn drop(&mut self) {
        let mut in_flight = self
            .generation
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        in_flight.remove(&self.id);
    }
}

impl Generation {
    fn new() -> Self {
        let (stopped, _) = watch::channel(false);
        Self {
            stopped,
            in_flight: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
        }
    }

    fn register(self: &Arc<Self>, gate: UploadGate) -> Option<RegistrationGuard> {
        let mut in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *self.stopped.borrow() || gate.is_cancelled() {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (done_tx, done_rx) = oneshot::channel();
        in_flight.insert(
            id,
            InFlight {
                gate,
                done: done_rx,
            },
        );
        Some(RegistrationGuard {
            generation: Arc::clone(self),
            id,
            _done: done_tx,
        })
    }

    fn stop_and_drain(&self) -> Vec<oneshot::Receiver<()>> {
        let mut in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = self.stopped.send(true);
        in_flight
            .drain()
            .map(|(_, entry)| {
                entry.gate.cancel();
                entry.done
            })
            .collect()
    }
}

/// Shared concurrency limit across all accounts.
fn conversion_slots() -> &'static Arc<Semaphore> {
    static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_CONVERSIONS)))
}

async fn acquire_slot(
    slots: &Arc<Semaphore>,
    gate: &UploadGate,
    stopped: &mut watch::Receiver<bool>,
) -> Option<OwnedSemaphorePermit> {
    let acquire = Arc::clone(slots).acquire_owned();
    tokio::pin!(acquire);
    loop {
        if gate.is_cancelled() || *stopped.borrow() {
            return None;
        }
        let permit = tokio::select! {
            biased;
            _ = stopped.wait_for(|&is_stopped| is_stopped) => return None,
            permit = &mut acquire => permit.ok(),
            _ = tokio::time::sleep(POLL_INTERVAL) => continue,
        };
        if gate.is_cancelled() || *stopped.borrow() {
            return None;
        }
        return permit;
    }
}

#[derive(Clone)]
struct CancelSignal {
    gate: UploadGate,
    stopped: watch::Receiver<bool>,
}

impl CancelSignal {
    fn is_cancelled(&self) -> bool {
        self.gate.is_cancelled() || *self.stopped.borrow()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum H264Encoder {
    Libx264,
    Libopenh264,
}

impl H264Encoder {
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Libx264 => &[
                "-c:v",
                "libx264",
                "-profile:v",
                "main",
                "-preset",
                "fast",
                "-crf",
                "23",
                "-pix_fmt",
                "yuv420p",
            ],
            Self::Libopenh264 => &["-c:v", "libopenh264", "-pix_fmt", "yuv420p"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeState {
    Unknown,
    Probing,
    Known(Option<H264Encoder>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeOutcome {
    Resolved(Option<H264Encoder>),
    Fallback,
    Cancelled,
}

struct EncoderCache {
    state: Mutex<ProbeState>,
    ready: Condvar,
}

static ENCODER_CACHE: EncoderCache = EncoderCache::new();

impl EncoderCache {
    const fn new() -> Self {
        Self {
            state: Mutex::new(ProbeState::Unknown),
            ready: Condvar::new(),
        }
    }

    /// Resolves the available H.264 encoder once per run while bounding both
    /// the active `ffmpeg -encoders` probe and any concurrent waiters by
    /// `timeout` and `cancel`.
    fn resolve(
        &self,
        ffmpeg_bin: &OsStr,
        cancel: &CancelSignal,
        timeout: Duration,
    ) -> ProbeOutcome {
        let started = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return ProbeOutcome::Cancelled;
            }
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match *guard {
                ProbeState::Known(encoder) => return ProbeOutcome::Resolved(encoder),
                ProbeState::Unknown => {
                    let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
                        return ProbeOutcome::Fallback;
                    };
                    *guard = ProbeState::Probing;
                    drop(guard);
                    return self.run_probe(ffmpeg_bin, cancel, remaining);
                }
                ProbeState::Probing => {
                    let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
                        return ProbeOutcome::Fallback;
                    };
                    let wait = remaining.min(POLL_INTERVAL);
                    let (new_guard, _) = self
                        .ready
                        .wait_timeout(guard, wait)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    drop(new_guard);
                }
            }
        }
    }

    fn run_probe(
        &self,
        ffmpeg_bin: &OsStr,
        cancel: &CancelSignal,
        timeout: Duration,
    ) -> ProbeOutcome {
        struct ResetOnExit<'a> {
            cache: &'a EncoderCache,
            committed: bool,
        }

        impl Drop for ResetOnExit<'_> {
            fn drop(&mut self) {
                if !self.committed {
                    let mut guard = self
                        .cache
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if matches!(*guard, ProbeState::Probing) {
                        *guard = ProbeState::Unknown;
                    }
                    self.cache.ready.notify_all();
                }
            }
        }

        let mut reset = ResetOnExit {
            cache: self,
            committed: false,
        };
        let outcome = detect_encoder_bounded(ffmpeg_bin, cancel, timeout);
        if let ProbeOutcome::Resolved(encoder) = outcome {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = ProbeState::Known(encoder);
            reset.committed = true;
            self.ready.notify_all();
        }
        outcome
    }
}

/// Kills and reaps a spawned `ffmpeg` child on every exit path, including
/// cancellation, timeout, and early returns (#132).
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let Some(child) = self.0.as_mut() else {
            return Ok(None);
        };
        let status = child.try_wait()?;
        if status.is_some() {
            self.0 = None;
        }
        Ok(status)
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// The pinned `ffmpeg` demuxer for a non-MP4 video container, or `None` when
/// the file is already MP4 or not a supported convertible video container.
///
/// Pinning the demuxer alongside `-protocol_whitelist file` prevents `ffmpeg`
/// from probing disguised playlists (such as `.m3u8` or `.sdp`) or reaching
/// the network outside ZapFast's proxy.
pub(super) fn demuxer_for(path: &Path, mime: &str) -> Option<&'static str> {
    if super::whatsapp_video_mime(mime) {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "mov" | "m4v" | "3gp" | "3gpp" => Some("mov"),
        "mkv" | "webm" => Some("matroska"),
        "avi" => Some("avi"),
        "wmv" => Some("asf"),
        _ => None,
    }
}

/// Rewrites a converted attachment's file name to `.mp4` so the local media
/// cache stores the converted bytes under the matching extension.
pub(super) fn mp4_file_name(file_name: Option<&str>) -> Option<String> {
    let name = file_name?;
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    Some(format!("{stem}.mp4"))
}

/// Guards a relative path starting with `-`, or carrying `:` before any path
/// separator (such as `12:30.mov`), against being parsed by `ffmpeg` as a flag
/// or protocol scheme.
fn safe_input_path(path: &Path) -> PathBuf {
    if path.is_relative()
        && let Some(text) = path.to_str()
    {
        let leading_dash = text.starts_with('-');
        let colon_before_sep = text
            .find(':')
            .is_some_and(|colon| !text[..colon].contains(['/', '\\']));
        if leading_dash || colon_before_sep {
            return Path::new(".").join(path);
        }
    }
    path.to_path_buf()
}

/// Hides the console window when spawning `ffmpeg` on Windows.
fn configure_command(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Runs `ffmpeg -encoders` with stdout redirected to a temporary file (to
/// avoid pipe deadlocks while polling) under `ChildGuard`, `cancel`, and
/// `timeout`.
fn detect_encoder_bounded(
    ffmpeg_bin: &OsStr,
    cancel: &CancelSignal,
    timeout: Duration,
) -> ProbeOutcome {
    if cancel.is_cancelled() {
        return ProbeOutcome::Cancelled;
    }
    if timeout.is_zero() {
        return ProbeOutcome::Fallback;
    }
    let Ok(dir) = tempfile::tempdir() else {
        return ProbeOutcome::Fallback;
    };
    let output_path = dir.path().join("encoders.txt");
    let Ok(stdout_file) = std::fs::File::create(&output_path) else {
        return ProbeOutcome::Fallback;
    };

    let spawn_result = {
        let mut command = Command::new(ffmpeg_bin);
        configure_command(&mut command);
        command
            .args(["-hide_banner", "-v", "error", "-encoders"])
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::null())
            .spawn()
    };
    let child = match spawn_result {
        Ok(child) => child,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            return ProbeOutcome::Resolved(None);
        }
        Err(_) => return ProbeOutcome::Fallback,
    };

    let mut guard = ChildGuard::new(child);
    let started = Instant::now();
    let status = loop {
        if cancel.is_cancelled() {
            guard.kill_and_reap();
            return ProbeOutcome::Cancelled;
        }
        if started.elapsed() >= timeout {
            guard.kill_and_reap();
            return ProbeOutcome::Fallback;
        }
        if std::fs::metadata(&output_path)
            .ok()
            .is_some_and(|meta| meta.len() > MAX_PROBE_BYTES)
        {
            guard.kill_and_reap();
            return ProbeOutcome::Fallback;
        }
        match guard.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(_) => {
                guard.kill_and_reap();
                return ProbeOutcome::Fallback;
            }
        }
    };

    if cancel.is_cancelled() {
        return ProbeOutcome::Cancelled;
    }
    if !status.success() {
        return ProbeOutcome::Resolved(None);
    }
    let Ok(file) = std::fs::File::open(&output_path) else {
        return ProbeOutcome::Fallback;
    };
    let mut bytes = Vec::new();
    if file.take(MAX_PROBE_BYTES).read_to_end(&mut bytes).is_err() {
        return ProbeOutcome::Fallback;
    }
    let list = String::from_utf8_lossy(&bytes);
    ProbeOutcome::Resolved(parse_encoder(&list))
}

fn parse_encoder(list: &str) -> Option<H264Encoder> {
    let has = |name: &str| {
        list.lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .any(|encoder| encoder == name)
    };
    if has("libx264") {
        Some(H264Encoder::Libx264)
    } else if has("libopenh264") {
        Some(H264Encoder::Libopenh264)
    } else {
        None
    }
}

fn convert_blocking(
    cache: &EncoderCache,
    ffmpeg_bin: &OsStr,
    path: &Path,
    demuxer: &str,
    cancel: &CancelSignal,
    convert_timeout: Duration,
    probe_timeout: Duration,
) -> Outcome {
    if cancel.is_cancelled() {
        return Outcome::Cancelled;
    }
    let encoder = match cache.resolve(ffmpeg_bin, cancel, probe_timeout) {
        ProbeOutcome::Resolved(Some(encoder)) => encoder,
        ProbeOutcome::Resolved(None) | ProbeOutcome::Fallback => return Outcome::Fallback,
        ProbeOutcome::Cancelled => return Outcome::Cancelled,
    };
    convert_with(ffmpeg_bin, encoder, path, demuxer, cancel, convert_timeout)
}

fn convert_with(
    ffmpeg_bin: &OsStr,
    encoder: H264Encoder,
    path: &Path,
    demuxer: &str,
    cancel: &CancelSignal,
    timeout: Duration,
) -> Outcome {
    if cancel.is_cancelled() {
        return Outcome::Cancelled;
    }
    let Ok(dir) = tempfile::tempdir() else {
        return Outcome::Fallback;
    };
    let output = dir.path().join("video.mp4");
    let input = safe_input_path(path);

    let child = {
        let mut command = Command::new(ffmpeg_bin);
        configure_command(&mut command);
        command
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-protocol_whitelist",
                "file",
                "-f",
                demuxer,
                "-i",
            ])
            .arg(&input)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "0:a:0?",
                "-sn",
                "-dn",
                // macOS region screen recordings often have odd dimensions, which
                // H.264 yuv420p rejects unless truncated to even pixels.
                "-vf",
                "scale=trunc(iw/2)*2:trunc(ih/2)*2",
            ])
            .args(encoder.args())
            .args([
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-ac",
                "2",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ])
            .arg(&output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let Ok(child) = command.spawn() else {
            return Outcome::Fallback;
        };
        child
    };

    let mut guard = ChildGuard::new(child);
    let started = Instant::now();

    let status = loop {
        if cancel.is_cancelled() {
            guard.kill_and_reap();
            return Outcome::Cancelled;
        }
        if started.elapsed() >= timeout {
            guard.kill_and_reap();
            return Outcome::Fallback;
        }
        if std::fs::metadata(&output)
            .ok()
            .is_some_and(|meta| meta.len() > ABORT_OUTPUT_BYTES)
        {
            guard.kill_and_reap();
            return Outcome::Fallback;
        }
        match guard.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(_) => {
                guard.kill_and_reap();
                return Outcome::Fallback;
            }
        }
    };

    if cancel.is_cancelled() {
        return Outcome::Cancelled;
    }
    if !status.success() {
        return Outcome::Fallback;
    }
    let Ok(meta) = std::fs::metadata(&output) else {
        return Outcome::Fallback;
    };
    if meta.len() == 0 || meta.len() > MAX_CONVERTED_BYTES {
        return Outcome::Fallback;
    }
    let Ok(bytes) = std::fs::read(&output) else {
        return Outcome::Fallback;
    };
    // Verify the converted MP4 is readable by ZapFast's own poster/player
    // path before uploading it as a video message.
    if crate::animation::poster(&bytes).is_none() {
        return Outcome::Fallback;
    }
    Outcome::Converted(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cancel(gate: UploadGate) -> (CancelSignal, watch::Sender<bool>) {
        let (tx, rx) = watch::channel(false);
        (CancelSignal { gate, stopped: rx }, tx)
    }

    fn system_encoder() -> Option<H264Encoder> {
        let (cancel, _tx) = test_cancel(UploadGate::default());
        match ENCODER_CACHE.resolve(OsStr::new("ffmpeg"), &cancel, PROBE_TIMEOUT) {
            ProbeOutcome::Resolved(encoder) => encoder,
            ProbeOutcome::Fallback | ProbeOutcome::Cancelled => None,
        }
    }

    #[cfg(unix)]
    fn write_stalling_script(dir: &Path, name: &str, pid_file: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script = dir.join(name);
        let pid_str = pid_file.display();
        let body = format!(
            "#!/bin/sh\nprintf '%s\\n' $$ > '{pid_str}.tmp'\nmv '{pid_str}.tmp' '{pid_str}'\nexec sleep 30\n"
        );
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        script
    }

    #[cfg(unix)]
    fn wait_for_pid(pid_file: &Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(pid_file) {
                let pid = text.trim().to_owned();
                if !pid.is_empty() {
                    return pid;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for child pid file"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn process_is_alive(pid: &str) -> bool {
        Command::new("/bin/sh")
            .args(["-c", &format!("kill -0 {pid} 2>/dev/null")])
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn demuxer_matches_convertible_video_containers_and_excludes_mp4_and_playlists() {
        let check = |name: &str| {
            let path = Path::new(name);
            let mime = mime_guess2::from_path(path)
                .first_or_octet_stream()
                .to_string();
            demuxer_for(path, &mime)
        };
        assert_eq!(check("recording.mov"), Some("mov"));
        assert_eq!(check("RECORDING.MOV"), Some("mov"));
        assert_eq!(check("clip.m4v"), Some("mov"));
        assert_eq!(check("clip.3gp"), Some("mov"));
        assert_eq!(check("clip.3gpp"), Some("mov"));
        assert_eq!(check("clip.mkv"), Some("matroska"));
        assert_eq!(check("clip.webm"), Some("matroska"));
        assert_eq!(check("clip.avi"), Some("avi"));
        assert_eq!(check("clip.wmv"), Some("asf"));

        // Already MP4, non-videos, and playlist/network formats must not be converted.
        for excluded in [
            "clip.mp4",
            "CLIP.MP4",
            "stream.m3u8",
            "session.sdp",
            "photo.png",
            "notes.pdf",
            "no-extension",
        ] {
            assert_eq!(check(excluded), None, "{excluded}");
        }
    }

    #[test]
    fn mp4_file_name_rewrites_extension_for_cached_converted_videos() {
        assert_eq!(
            mp4_file_name(Some("Screen Recording 2026-12-15.mov")),
            Some("Screen Recording 2026-12-15.mp4".to_owned())
        );
        assert_eq!(
            mp4_file_name(Some("archive.v1.mkv")),
            Some("archive.v1.mp4".to_owned())
        );
        assert_eq!(mp4_file_name(Some("clip")), Some("clip.mp4".to_owned()));
        assert_eq!(mp4_file_name(Some(".mov")), Some(".mov.mp4".to_owned()));
        assert_eq!(mp4_file_name(None), None);
    }

    #[test]
    fn safe_input_path_prefixes_relative_leading_dash_and_colon_names() {
        assert_eq!(
            safe_input_path(Path::new("-evil.mov")),
            PathBuf::from("./-evil.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("12:30.mov")),
            PathBuf::from("./12:30.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("normal.mov")),
            PathBuf::from("normal.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("dir/12:30.mov")),
            PathBuf::from("dir/12:30.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("/abs/-dash.mov")),
            PathBuf::from("/abs/-dash.mov")
        );
    }

    #[test]
    fn parse_encoder_prefers_libx264_and_falls_back_to_libopenh264() {
        let both = " V....D libx264  H.264\n V..... libopenh264  OpenH264\n";
        assert_eq!(parse_encoder(both), Some(H264Encoder::Libx264));

        let openh264_only = " V..... libopenh264  OpenH264\n";
        assert_eq!(parse_encoder(openh264_only), Some(H264Encoder::Libopenh264));

        let none = " V..... mpeg4  MPEG-4\n";
        assert_eq!(parse_encoder(none), None);
    }

    #[test]
    fn cancelled_upload_returns_cancelled_without_spawning_ffmpeg() {
        let gate = UploadGate::default();
        gate.cancel();
        let (cancel, _tx) = test_cancel(gate);
        let outcome = convert_with(
            OsStr::new("zapfast-nonexistent-ffmpeg"),
            H264Encoder::Libx264,
            Path::new("recording.mov"),
            "mov",
            &cancel,
            CONVERT_TIMEOUT,
        );
        assert_eq!(outcome, Outcome::Cancelled);
    }

    #[test]
    fn missing_ffmpeg_binary_falls_back_to_document() {
        let (cancel, _tx) = test_cancel(UploadGate::default());
        let outcome = convert_with(
            OsStr::new("zapfast-nonexistent-ffmpeg"),
            H264Encoder::Libx264,
            Path::new("recording.mov"),
            "mov",
            &cancel,
            CONVERT_TIMEOUT,
        );
        assert_eq!(outcome, Outcome::Fallback);
    }

    #[tokio::test]
    async fn cancel_while_waiting_for_conversion_slot_returns_cancelled() {
        static CACHE: EncoderCache = EncoderCache::new();
        let slots = Arc::new(Semaphore::new(1));
        let _held = slots.clone().acquire_owned().await.unwrap();

        let state = State::default();
        let handle = state.handle();
        let gate = UploadGate::default();
        let task_gate = gate.clone();
        let task_slots = Arc::clone(&slots);
        let task = tokio::spawn(async move {
            handle
                .convert_using(
                    &task_slots,
                    &CACHE,
                    OsString::from("zapfast-nonexistent-ffmpeg"),
                    PathBuf::from("recording.mov"),
                    "mov",
                    task_gate,
                    CONVERT_TIMEOUT,
                    PROBE_TIMEOUT,
                )
                .await
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        gate.cancel();

        let outcome = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("queued conversion should unblock on upload cancel")
            .unwrap();
        assert_eq!(outcome, Outcome::Cancelled);
        assert!(gate.is_cancelled());
    }

    #[tokio::test]
    async fn stop_cancels_queued_conversion_and_allows_fresh_generation() {
        static CACHE: EncoderCache = EncoderCache::new();
        let slots = Arc::new(Semaphore::new(1));
        let held = slots.clone().acquire_owned().await.unwrap();

        let mut state = State::default();
        let old_handle = state.handle();
        let gate = UploadGate::default();
        let task_gate = gate.clone();
        let task_slots = Arc::clone(&slots);
        let task = tokio::spawn(async move {
            old_handle
                .convert_using(
                    &task_slots,
                    &CACHE,
                    OsString::from("zapfast-nonexistent-ffmpeg"),
                    PathBuf::from("recording.mov"),
                    "mov",
                    task_gate,
                    CONVERT_TIMEOUT,
                    PROBE_TIMEOUT,
                )
                .await
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        state.stop().await;

        let outcome = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("queued conversion should unblock on worker stop")
            .unwrap();
        assert_eq!(outcome, Outcome::Cancelled);
        assert!(gate.is_cancelled());

        // After stopping (e.g. logout), the fresh generation is usable again.
        drop(held);
        let fresh_outcome = state
            .handle()
            .convert_using(
                &slots,
                &CACHE,
                OsString::from("zapfast-nonexistent-ffmpeg"),
                PathBuf::from("recording.mov"),
                "mov",
                UploadGate::default(),
                CONVERT_TIMEOUT,
                PROBE_TIMEOUT,
            )
            .await;
        assert_eq!(fresh_outcome, Outcome::Fallback);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_kills_and_reaps_running_conversion_before_returning() {
        static CACHE: EncoderCache = EncoderCache {
            state: Mutex::new(ProbeState::Known(Some(H264Encoder::Libx264))),
            ready: Condvar::new(),
        };
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("convert.pid");
        let script = write_stalling_script(dir.path(), "fake-ffmpeg", &pid_file);
        let slots = Arc::new(Semaphore::new(1));

        let mut state = State::default();
        let handle = state.handle();
        let gate = UploadGate::default();
        let task_gate = gate.clone();
        let task_slots = Arc::clone(&slots);
        let task = tokio::spawn(async move {
            handle
                .convert_using(
                    &task_slots,
                    &CACHE,
                    script.into_os_string(),
                    PathBuf::from("recording.mov"),
                    "mov",
                    task_gate,
                    Duration::from_secs(30),
                    PROBE_TIMEOUT,
                )
                .await
        });

        let pid = tokio::task::spawn_blocking(move || wait_for_pid(&pid_file))
            .await
            .unwrap();
        assert!(process_is_alive(&pid), "fake ffmpeg should be running");

        state.stop().await;

        assert!(
            !process_is_alive(&pid),
            "stop() must kill and reap the running ffmpeg child before returning"
        );
        let outcome = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("stopped conversion task should complete promptly")
            .unwrap();
        assert_eq!(outcome, Outcome::Cancelled);
        assert!(gate.is_cancelled());
    }

    #[cfg(unix)]
    #[test]
    fn stalled_encoder_probe_respects_timeout_and_resets_cache() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("probe-timeout.pid");
        let script = write_stalling_script(dir.path(), "stalling-probe", &pid_file);
        let cache = EncoderCache::new();
        let (cancel, _tx) = test_cancel(UploadGate::default());

        let outcome = cache.resolve(script.as_os_str(), &cancel, Duration::from_millis(150));
        assert_eq!(outcome, ProbeOutcome::Fallback);
        if let Ok(pid) = std::fs::read_to_string(&pid_file) {
            let pid = pid.trim();
            if !pid.is_empty() {
                assert!(!process_is_alive(pid), "timed-out probe must be reaped");
            }
        }
        assert_eq!(
            *cache.state.lock().unwrap(),
            ProbeState::Unknown,
            "timed-out probe must not permanently poison the cache"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stalled_encoder_probe_is_cancellable_for_prober_and_waiters() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("probe-cancel.pid");
        let script = write_stalling_script(dir.path(), "stalling-probe", &pid_file);
        let cache = Arc::new(EncoderCache::new());

        let prober_gate = UploadGate::default();
        let (prober_cancel, _tx1) = test_cancel(prober_gate.clone());
        let prober_cache = Arc::clone(&cache);
        let prober_script = script.clone();
        let prober = std::thread::spawn(move || {
            prober_cache.resolve(
                prober_script.as_os_str(),
                &prober_cancel,
                Duration::from_secs(30),
            )
        });

        let pid = wait_for_pid(&pid_file);
        assert!(process_is_alive(&pid), "probe child should be running");

        // A second waiter must be able to cancel independently while the probe is running.
        let waiter_gate = UploadGate::default();
        let (waiter_cancel, _tx2) = test_cancel(waiter_gate.clone());
        let waiter_cache = Arc::clone(&cache);
        let waiter_script = script.clone();
        let waiter = std::thread::spawn(move || {
            waiter_cache.resolve(
                waiter_script.as_os_str(),
                &waiter_cancel,
                Duration::from_secs(30),
            )
        });
        std::thread::sleep(Duration::from_millis(30));
        waiter_gate.cancel();
        assert_eq!(waiter.join().unwrap(), ProbeOutcome::Cancelled);

        // Cancelling the prober kills and reaps the child and resets the cache.
        prober_gate.cancel();
        assert_eq!(prober.join().unwrap(), ProbeOutcome::Cancelled);
        assert!(!process_is_alive(&pid), "cancelled probe must be reaped");
        assert_eq!(*cache.state.lock().unwrap(), ProbeState::Unknown);
    }

    #[test]
    fn disguised_non_video_file_falls_back_to_document() {
        let Some(encoder) = system_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("playlist.mov");
        std::fs::write(&fake, b"#EXTM3U\nhttps://example.invalid/stream.ts\n").unwrap();
        let (cancel, _tx) = test_cancel(UploadGate::default());
        let outcome = convert_with(
            OsStr::new("ffmpeg"),
            encoder,
            &fake,
            "mov",
            &cancel,
            CONVERT_TIMEOUT,
        );
        assert_eq!(outcome, Outcome::Fallback);
    }

    #[test]
    fn odd_sized_silent_mov_converts_to_playable_mp4_with_poster() {
        let Some(encoder) = system_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mov = dir.path().join("screen-recording.mov");
        let made = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=65x49:rate=10",
                "-c:v",
                "mpeg4",
                "-f",
                "mov",
            ])
            .arg(&mov)
            .status()
            .is_ok_and(|status| status.success());
        if !made {
            return;
        }
        let (cancel, _tx) = test_cancel(UploadGate::default());
        let Outcome::Converted(bytes) = convert_with(
            OsStr::new("ffmpeg"),
            encoder,
            &mov,
            "mov",
            &cancel,
            CONVERT_TIMEOUT,
        ) else {
            panic!("expected odd-sized silent .mov to convert to MP4");
        };
        let poster = crate::animation::poster(&bytes).expect("converted MP4 yields a poster");
        assert_eq!((poster.width, poster.height), (64, 48));
        assert!(poster.picture.is_some(), "H.264 decodes in-process");
    }

    #[test]
    fn mov_with_audio_and_mkv_convert_to_playable_mp4() {
        let Some(encoder) = system_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("clip.mov", "mov", "mov"),
            ("clip.mkv", "matroska", "matroska"),
        ];
        for (name, out_fmt, demuxer) in cases {
            let input = dir.path().join(name);
            let made = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=1:size=64x48:rate=10",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-c:v",
                    "mpeg4",
                    "-c:a",
                    "aac",
                    "-f",
                    out_fmt,
                ])
                .arg(&input)
                .status()
                .is_ok_and(|status| status.success());
            if !made {
                return;
            }
            let (cancel, _tx) = test_cancel(UploadGate::default());
            let Outcome::Converted(bytes) = convert_with(
                OsStr::new("ffmpeg"),
                encoder,
                &input,
                demuxer,
                &cancel,
                CONVERT_TIMEOUT,
            ) else {
                panic!("expected {name} to convert to MP4");
            };
            let size = bytes.len() as u64;
            let mp4 = mp4::Mp4Reader::read_header(std::io::Cursor::new(&bytes), size)
                .expect("valid MP4 container");
            assert!(
                mp4.tracks()
                    .values()
                    .any(|t| t.media_type().ok() == Some(mp4::MediaType::H264)),
                "{name}: expected H.264 video track"
            );
            assert!(
                mp4.tracks()
                    .values()
                    .any(|t| t.media_type().ok() == Some(mp4::MediaType::AAC)),
                "{name}: expected AAC audio track"
            );
        }
    }
}

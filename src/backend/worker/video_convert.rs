//! Optional `ffmpeg` conversion of non-MP4 videos to WhatsApp-playable MP4 (#553).
//!
//! Transcodes supported containers to H.264 (`yuv420p`) + AAC MP4 (`+faststart`)
//! when `ffmpeg` with `libx264` or `libopenh264` is on `PATH`; otherwise falls
//! back to sending the original file as a document.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::model::{ATTACHMENT_DOWNLOAD_LIMIT, UploadGate};

const MAX_CONVERTED_BYTES: u64 = ATTACHMENT_DOWNLOAD_LIMIT;
const ABORT_OUTPUT_BYTES: u64 = MAX_CONVERTED_BYTES + 4 * 1024 * 1024;
const CONVERT_TIMEOUT: Duration = Duration::from_secs(300);
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_PROBE_BYTES: u64 = 2 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
// Software H.264 encoders already multithread; 1 concurrent encode across
// accounts avoids CPU/disk contention and pipelines conversion with uploads.
const MAX_CONCURRENT_CONVERSIONS: usize = 1;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Converted(Vec<u8>),
    Fallback,
    Cancelled,
}

/// Worker-owned conversion lifecycle; cancels and reaps in-flight `ffmpeg`
/// children on shutdown, logout, account removal, or drop.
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
    pub(super) fn handle(&self) -> Handle {
        Handle {
            generation: Arc::clone(&self.generation),
        }
    }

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

#[derive(Clone)]
pub(super) struct Handle {
    generation: Arc<Generation>,
}

impl Handle {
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
            // Dropped last so `ChildGuard` and `TempDir` clean up before the
            // semaphore slot releases or `State::stop` returns.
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
    in_flight: Mutex<HashMap<u64, (UploadGate, oneshot::Receiver<()>)>>,
    next_id: AtomicU64,
}

struct RegistrationGuard {
    generation: Arc<Generation>,
    id: u64,
    _done: oneshot::Sender<()>,
}

impl Drop for RegistrationGuard {
    fn drop(&mut self) {
        lock_unpoisoned(&self.generation.in_flight).remove(&self.id);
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
        let mut in_flight = lock_unpoisoned(&self.in_flight);
        if *self.stopped.borrow() || gate.is_cancelled() {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (done_tx, done_rx) = oneshot::channel();
        in_flight.insert(id, (gate, done_rx));
        Some(RegistrationGuard {
            generation: Arc::clone(self),
            id,
            _done: done_tx,
        })
    }

    fn stop_and_drain(&self) -> Vec<oneshot::Receiver<()>> {
        let mut in_flight = lock_unpoisoned(&self.in_flight);
        // `send_replace` stores `true` even when no handle has subscribed yet.
        let _ = self.stopped.send_replace(true);
        in_flight
            .drain()
            .map(|(_, (gate, done))| {
                gate.cancel();
                done
            })
            .collect()
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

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

type EncoderCache = Mutex<Option<Option<H264Encoder>>>;
static ENCODER_CACHE: EncoderCache = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeOutcome {
    Resolved(Option<H264Encoder>),
    Fallback,
    Cancelled,
}

enum ChildExit {
    Exited(ExitStatus),
    Failed,
    Cancelled,
}

/// Kills and reaps a spawned `ffmpeg` child on every exit path (#132).
struct ChildGuard(Option<Child>);

impl ChildGuard {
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

fn wait_child(
    child: Child,
    cancel: &CancelSignal,
    timeout: Duration,
    output: &Path,
    max_bytes: u64,
) -> ChildExit {
    let mut guard = ChildGuard(Some(child));
    let started = Instant::now();
    loop {
        if cancel.is_cancelled() {
            guard.kill_and_reap();
            return ChildExit::Cancelled;
        }
        if started.elapsed() >= timeout
            || std::fs::metadata(output)
                .ok()
                .is_some_and(|meta| meta.len() > max_bytes)
        {
            guard.kill_and_reap();
            return ChildExit::Failed;
        }
        match guard.0.as_mut().and_then(|c| c.try_wait().transpose()) {
            Some(Ok(status)) => {
                guard.0 = None;
                return ChildExit::Exited(status);
            }
            None => std::thread::sleep(POLL_INTERVAL),
            Some(Err(_)) => {
                guard.kill_and_reap();
                return ChildExit::Failed;
            }
        }
    }
}

/// Pinned `ffmpeg` demuxer for a convertible non-MP4 container. Pinning alongside
/// `-protocol_whitelist file` blocks disguised playlists and network access.
pub(super) fn demuxer_for(path: &Path, mime: &str) -> Option<&'static str> {
    if super::whatsapp_video_mime(mime) {
        return None;
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mov" | "m4v" | "3gp" | "3gpp" => Some("mov"),
        "mkv" | "webm" => Some("matroska"),
        "avi" => Some("avi"),
        "wmv" => Some("asf"),
        _ => None,
    }
}

pub(super) fn mp4_file_name(file_name: Option<&str>) -> Option<String> {
    let name = file_name?;
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    Some(format!("{stem}.mp4"))
}

// Prefix relative names starting with `-` or containing `:` before a separator
// so `ffmpeg` never parses them as flags or protocol schemes.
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

fn configure_command(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
}

fn resolve_encoder(
    cache: &EncoderCache,
    ffmpeg_bin: &OsStr,
    cancel: &CancelSignal,
    timeout: Duration,
) -> ProbeOutcome {
    if cancel.is_cancelled() {
        return ProbeOutcome::Cancelled;
    }
    if let Some(cached) = *lock_unpoisoned(cache) {
        return ProbeOutcome::Resolved(cached);
    }
    let outcome = detect_encoder(ffmpeg_bin, cancel, timeout);
    if let ProbeOutcome::Resolved(encoder) = outcome {
        *lock_unpoisoned(cache) = Some(encoder);
    }
    outcome
}

fn detect_encoder(ffmpeg_bin: &OsStr, cancel: &CancelSignal, timeout: Duration) -> ProbeOutcome {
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
    let status = match wait_child(child, cancel, timeout, &output_path, MAX_PROBE_BYTES) {
        ChildExit::Exited(status) => status,
        ChildExit::Cancelled => return ProbeOutcome::Cancelled,
        ChildExit::Failed => return ProbeOutcome::Fallback,
    };
    if cancel.is_cancelled() {
        return ProbeOutcome::Cancelled;
    }
    if !status.success() {
        return ProbeOutcome::Fallback;
    }
    let Ok(file) = std::fs::File::open(&output_path) else {
        return ProbeOutcome::Fallback;
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_PROBE_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > MAX_PROBE_BYTES
    {
        return ProbeOutcome::Fallback;
    }
    ProbeOutcome::Resolved(parse_encoder(&String::from_utf8_lossy(&bytes)))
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
    let encoder = match resolve_encoder(cache, ffmpeg_bin, cancel, probe_timeout) {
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
                // Uppercase `V` skips attached cover-art streams (e.g. in `.m4v`).
                "-map",
                "0:V:0",
                "-map",
                "0:a:0?",
                "-sn",
                "-dn",
                // macOS region recordings can have odd dimensions, which yuv420p rejects.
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
    let status = match wait_child(child, cancel, timeout, &output, ABORT_OUTPUT_BYTES) {
        ChildExit::Exited(status) => status,
        ChildExit::Cancelled => return Outcome::Cancelled,
        ChildExit::Failed => return Outcome::Fallback,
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
        match resolve_encoder(&ENCODER_CACHE, OsStr::new("ffmpeg"), &cancel, PROBE_TIMEOUT) {
            ProbeOutcome::Resolved(encoder) => encoder,
            ProbeOutcome::Fallback | ProbeOutcome::Cancelled => None,
        }
    }

    async fn run_test_convert(
        handle: Handle,
        slots: Arc<Semaphore>,
        cache: &'static EncoderCache,
        bin: impl Into<OsString>,
        gate: UploadGate,
    ) -> Outcome {
        handle
            .convert_using(
                &slots,
                cache,
                bin.into(),
                PathBuf::from("recording.mov"),
                "mov",
                gate,
                Duration::from_secs(30),
                PROBE_TIMEOUT,
            )
            .await
    }

    #[cfg(unix)]
    fn write_stalling_script(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;

        let script = dir.join(name);
        let pid_file = dir.join("child.pid");
        let body = "#!/bin/sh\ndir=$(dirname \"$0\")\nprintf '%s\\n' $$ > \"$dir/child.pid.tmp\"\nmv \"$dir/child.pid.tmp\" \"$dir/child.pid\"\nexec sleep 30\n";
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        (script, pid_file)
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
            assert!(Instant::now() < deadline, "timed out waiting for child pid");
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
        for (name, expected) in [
            ("recording.mov", Some("mov")),
            ("RECORDING.MOV", Some("mov")),
            ("clip.m4v", Some("mov")),
            ("clip.3gp", Some("mov")),
            ("clip.3gpp", Some("mov")),
            ("clip.mkv", Some("matroska")),
            ("clip.webm", Some("matroska")),
            ("clip.avi", Some("avi")),
            ("clip.wmv", Some("asf")),
            ("clip.mp4", None),
            ("CLIP.MP4", None),
            ("stream.m3u8", None),
            ("session.sdp", None),
            ("photo.png", None),
            ("notes.pdf", None),
            ("no-extension", None),
        ] {
            assert_eq!(check(name), expected, "{name}");
        }
    }

    #[test]
    fn mp4_file_name_and_safe_input_path() {
        assert_eq!(
            mp4_file_name(Some("Screen Recording.mov")),
            Some("Screen Recording.mp4".to_owned())
        );
        assert_eq!(
            mp4_file_name(Some("archive.v1.mkv")),
            Some("archive.v1.mp4".to_owned())
        );
        assert_eq!(mp4_file_name(Some("clip")), Some("clip.mp4".to_owned()));
        assert_eq!(mp4_file_name(Some(".mov")), Some(".mov.mp4".to_owned()));
        assert_eq!(mp4_file_name(None), None);

        assert_eq!(
            safe_input_path(Path::new("-evil.mov")),
            PathBuf::from("./-evil.mov")
        );
        assert_eq!(
            safe_input_path(Path::new("12:30.mov")),
            PathBuf::from("./12:30.mov")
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
        assert_eq!(
            parse_encoder(" V....D libx264 H.264\n V..... libopenh264 OpenH264\n"),
            Some(H264Encoder::Libx264)
        );
        assert_eq!(
            parse_encoder(" V..... libopenh264 OpenH264\n"),
            Some(H264Encoder::Libopenh264)
        );
        assert_eq!(parse_encoder(" V..... mpeg4 MPEG-4\n"), None);
    }

    #[test]
    fn cancelled_and_missing_ffmpeg_outcomes() {
        let cancelled_gate = UploadGate::default();
        cancelled_gate.cancel();
        let (cancel, _tx) = test_cancel(cancelled_gate);
        assert_eq!(
            convert_with(
                OsStr::new("zapfast-nonexistent-ffmpeg"),
                H264Encoder::Libx264,
                Path::new("recording.mov"),
                "mov",
                &cancel,
                CONVERT_TIMEOUT,
            ),
            Outcome::Cancelled
        );

        let (open, _tx) = test_cancel(UploadGate::default());
        assert_eq!(
            convert_with(
                OsStr::new("zapfast-nonexistent-ffmpeg"),
                H264Encoder::Libx264,
                Path::new("recording.mov"),
                "mov",
                &open,
                CONVERT_TIMEOUT,
            ),
            Outcome::Fallback
        );
    }

    #[tokio::test]
    async fn slot_cancel_and_stop_lifecycle() {
        static CACHE: EncoderCache = Mutex::new(None);
        let slots = Arc::new(Semaphore::new(1));
        let held = slots.clone().acquire_owned().await.unwrap();

        // Upload cancel unblocks a queued conversion without acquiring the slot.
        let mut state = State::default();
        let gate = UploadGate::default();
        let task = tokio::spawn(run_test_convert(
            state.handle(),
            Arc::clone(&slots),
            &CACHE,
            "zapfast-nonexistent-ffmpeg",
            gate.clone(),
        ));
        tokio::time::sleep(Duration::from_millis(30)).await;
        gate.cancel();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Outcome::Cancelled
        );

        // A handle captured before `stop()` (even without subscribing yet) stays cancelled.
        let late_handle = state.handle();
        state.stop().await;
        drop(held);
        let late_gate = UploadGate::default();
        assert_eq!(
            run_test_convert(
                late_handle,
                Arc::clone(&slots),
                &CACHE,
                "zapfast-nonexistent-ffmpeg",
                late_gate.clone(),
            )
            .await,
            Outcome::Cancelled
        );
        assert!(late_gate.is_cancelled());

        // The fresh generation after `stop()` runs normally.
        assert_eq!(
            run_test_convert(
                state.handle(),
                slots,
                &CACHE,
                "zapfast-nonexistent-ffmpeg",
                UploadGate::default(),
            )
            .await,
            Outcome::Fallback
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_kills_and_reaps_running_conversion() {
        static CACHE: EncoderCache = Mutex::new(Some(Some(H264Encoder::Libx264)));
        let dir = tempfile::tempdir().unwrap();
        let (script, pid_file) = write_stalling_script(dir.path(), "fake-ffmpeg");
        let slots = Arc::new(Semaphore::new(1));

        let mut state = State::default();
        let gate = UploadGate::default();
        let task = tokio::spawn(run_test_convert(
            state.handle(),
            slots,
            &CACHE,
            script,
            gate.clone(),
        ));

        let pid = tokio::task::spawn_blocking(move || wait_for_pid(&pid_file))
            .await
            .unwrap();
        assert!(process_is_alive(&pid));

        state.stop().await;

        assert!(!process_is_alive(&pid));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap(),
            Outcome::Cancelled
        );
        assert!(gate.is_cancelled());
    }

    #[cfg(unix)]
    #[test]
    fn stalled_probe_times_out_or_cancels_and_reaps_child() {
        let dir = tempfile::tempdir().unwrap();
        let (script, pid_file) = write_stalling_script(dir.path(), "stalling-probe");
        let cache = Arc::new(EncoderCache::new(None));

        // Timeout case: wait for child startup so timeout + reaping are actually exercised.
        let (cancel, _tx) = test_cancel(UploadGate::default());
        let timeout_cache = Arc::clone(&cache);
        let timeout_script = script.clone();
        let prober = std::thread::spawn(move || {
            resolve_encoder(
                &timeout_cache,
                timeout_script.as_os_str(),
                &cancel,
                Duration::from_millis(400),
            )
        });
        let pid = wait_for_pid(&pid_file);
        assert_eq!(prober.join().unwrap(), ProbeOutcome::Fallback);
        assert!(!process_is_alive(&pid));
        assert_eq!(*lock_unpoisoned(&cache), None);
        let _ = std::fs::remove_file(&pid_file);

        // Cancel case: cancelling kills and reaps the child and leaves cache unset.
        let gate = UploadGate::default();
        let (cancel, _tx) = test_cancel(gate.clone());
        let cancel_cache = Arc::clone(&cache);
        let cancel_script = script;
        let prober = std::thread::spawn(move || {
            resolve_encoder(
                &cancel_cache,
                cancel_script.as_os_str(),
                &cancel,
                Duration::from_secs(30),
            )
        });
        let pid = wait_for_pid(&pid_file);
        assert!(process_is_alive(&pid));
        gate.cancel();
        assert_eq!(prober.join().unwrap(), ProbeOutcome::Cancelled);
        assert!(!process_is_alive(&pid));
        assert_eq!(*lock_unpoisoned(&cache), None);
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
        assert_eq!(
            convert_with(
                OsStr::new("ffmpeg"),
                encoder,
                &fake,
                "mov",
                &cancel,
                CONVERT_TIMEOUT,
            ),
            Outcome::Fallback
        );
    }

    #[test]
    fn odd_sized_silent_mov_and_av_containers_convert_to_playable_mp4() {
        let Some(encoder) = system_encoder() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();

        let odd_mov = dir.path().join("screen-recording.mov");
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
            .arg(&odd_mov)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            return;
        }
        let (cancel, _tx) = test_cancel(UploadGate::default());
        let Outcome::Converted(bytes) = convert_with(
            OsStr::new("ffmpeg"),
            encoder,
            &odd_mov,
            "mov",
            &cancel,
            CONVERT_TIMEOUT,
        ) else {
            panic!("expected odd-sized silent .mov to convert to MP4");
        };
        let poster = crate::animation::poster(&bytes).expect("converted MP4 yields a poster");
        assert_eq!((poster.width, poster.height), (64, 48));
        assert!(poster.picture.is_some());

        for (name, out_fmt, demuxer) in [
            ("clip.mov", "mov", "mov"),
            ("clip.mkv", "matroska", "matroska"),
        ] {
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
                .is_ok_and(|s| s.success());
            if !made {
                return;
            }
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
            let mp4 = mp4::Mp4Reader::read_header(std::io::Cursor::new(&bytes), bytes.len() as u64)
                .expect("valid MP4 container");
            assert!(
                mp4.tracks()
                    .values()
                    .any(|t| t.media_type().ok() == Some(mp4::MediaType::H264))
            );
            assert!(
                mp4.tracks()
                    .values()
                    .any(|t| t.media_type().ok() == Some(mp4::MediaType::AAC))
            );
        }
    }
}

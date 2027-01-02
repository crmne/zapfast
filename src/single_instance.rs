//! One running ZapFast per user, through fastframe-instance.
//!
//! The crate holds the lock in the per-user runtime directory and serves the
//! private channel a later launch hands its request over (a socket only the
//! user can open, or a token-checked loopback port on Windows). ZapFast keeps
//! its verbs, its directory, and the `fastsapp:` prefix, so a new launch still
//! reaches an older copy that is already running, and an older launch this
//! one. Copies from before the lock (0.15 and earlier) only know a fixed
//! port, which this module still answers.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Stable wire identity shared with FastsApp so upgrades surface a running
/// older copy before migrating its session files. On the wire every request
/// and reply starts with `fastsapp:`.
const NAME: &str = "fastsapp";
const PREFIX: &str = "fastsapp:";
/// What ZapFast answers a request it takes: `fastsapp:ok` on the wire.
const OK: &str = "ok";

/// Fixed port of copies that predate the lock. They never take it.
const LEGACY_PORT: u16 = 47_119;
/// Asks the copy on the fixed port which user it runs for.
const WHOSE: &str = "whose";
/// Longest request accepted on the legacy port.
const LEGACY_REQUEST_LIMIT: usize = 256;
/// Time a client gets to send its whole request on the legacy port.
const REQUEST_TIME: Duration = Duration::from_secs(1);
/// Time to wait for an older copy's reply.
const REPLY_TIME: Duration = Duration::from_secs(5);

pub enum Outcome {
    /// This process owns the instance guard.
    Only(Guard),
    /// Another instance is running and received the request.
    Surfaced,
    /// Another instance is running but could not take the request (an older
    /// copy that does not know the verb), so it was asked to show its window
    /// instead.
    Outdated,
    /// Another instance holds the lock but did not answer.
    Unanswered,
}

/// Request from another launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlCommand {
    /// Shows or creates the window.
    Show,
    /// Reload local theme files without opening the window.
    ReloadThemes,
    /// Quits, as the tray's Quit does: from the launcher's Quit action.
    Quit,
    /// Confirms an instance is running and changes nothing.
    Ping,
    /// Opens the chat a link named, showing the window as it does.
    OpenChat(crate::target::Request),
    /// Opens the invite dialog for the group a link named.
    OpenInvite(String),
    /// Opens the chat picker to share text into a chosen chat's composer.
    ShareText(String),
}

type Queue = Arc<Mutex<Vec<ControlCommand>>>;

/// Marks this process as the running instance until it exits.
pub struct Guard {
    /// Requests queued by later launches.
    commands: Queue,
    /// Why the legacy port is not answered, when it is not. Logging starts
    /// after the guard is taken, so the caller logs it.
    legacy: Option<String>,
    /// Held until the process exits.
    _claim: fastframe_instance::Guard,
}

impl Guard {
    /// Shared request queue drained by the app.
    pub fn commands(&self) -> Queue {
        Arc::clone(&self.commands)
    }

    /// Why launches from 0.15 and earlier cannot reach this copy, if they
    /// cannot: the fixed port could not be bound. ZapFast runs regardless.
    pub fn legacy_unavailable(&self) -> Option<&str> {
        self.legacy.as_deref()
    }
}

/// ZapFast's slot: its runtime directory, with the prefix older copies use.
fn slot(dir: &Path) -> fastframe_instance::Slot {
    fastframe_instance::Slot::at(dir, NAME)
}

/// Becomes the running instance, or hands `verb` to the one already running.
///
/// Whatever the running copy makes of `verb`, a launch that finds one never
/// runs beside it on the same archive and linked device: a copy too old to
/// know the verb is asked to show its window instead.
pub fn acquire(dir: &Path, waker: &crate::backend::Waker, verb: &str) -> Outcome {
    let commands = Queue::default();
    let claim = match claim(dir, verb, &commands, waker) {
        fastframe_instance::Claim::First(claim) => claim,
        fastframe_instance::Claim::Running(_) => return Outcome::Surfaced,
        // The copy declined the verb, or ignored it as copies from before
        // `fastframe-instance` ignore what they do not know (or answered in
        // a way this build does not know): it holds the slot either way, so
        // it is at most brought forward.
        _ => {
            return fall_back(verb, || matches!(send(dir, "show"), Sent::Taken));
        }
    };
    // A copy from before the lock only knows `show` and `ping`. Anything else
    // asked of one surfaces its window rather than running a second ZapFast
    // beside it.
    let legacy = legacy_verb(verb);
    let user = user_of(dir);
    if legacy_instance_answers(legacy, user.as_deref()) {
        return if legacy == verb {
            Outcome::Surfaced
        } else {
            Outcome::Outdated
        };
    }
    let legacy = listen_legacy(Arc::clone(&commands), waker.clone(), user).err();
    Outcome::Only(Guard {
        commands,
        legacy,
        _claim: claim,
    })
}

/// What a launch reports when the copy holding the slot did not take `verb`.
/// A request beyond showing the window is retried as `show`, which every
/// copy answers; `show` and `ping` themselves are not, as their answer is
/// already the one being waited for.
fn fall_back(verb: &str, show: impl FnOnce() -> bool) -> Outcome {
    if matches!(verb, "show" | "ping") {
        return Outcome::Unanswered;
    }
    // One more try, without waiting for a copy that may still be starting:
    // the first request already waited for it.
    if show() {
        Outcome::Outdated
    } else {
        Outcome::Unanswered
    }
}

/// The verb a copy from before the lock understands in place of `verb`.
fn legacy_verb(verb: &str) -> &str {
    match verb {
        "ping" => "ping",
        _ => "show",
    }
}

/// Takes the slot, queueing what later launches ask for, or hands `verb` to
/// the copy that holds it.
fn claim(
    dir: &Path,
    verb: &str,
    commands: &Queue,
    waker: &crate::backend::Waker,
) -> fastframe_instance::Claim {
    let (commands, waker) = (Arc::clone(commands), waker.clone());
    slot(dir).claim(verb, move |request| {
        let command = parse(request)?;
        commands
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(command);
        waker.wake();
        Some(OK.to_owned())
    })
}

/// What became of a request [`send`] made of the running copy.
#[derive(Debug)]
pub enum Sent {
    /// The running copy took the request.
    Taken,
    /// No copy is running.
    NotRunning,
    /// A copy is running that does not know the request: one with the lock
    /// declines it or, before declining existed, closes without a word, and
    /// one from before the lock (0.15 and earlier) only listens on its
    /// fixed port.
    Older,
    /// A copy holds the slot but could not be asked.
    Failed(std::io::Error),
}

/// Sends one request to the running copy, without becoming it when there is
/// none: for a command-line action that only makes sense while ZapFast runs.
pub fn send(dir: &Path, verb: &str) -> Sent {
    sent(slot(dir).send(verb).map(drop), || {
        legacy_instance_answers_ping(user_of(dir).as_deref())
    })
}

/// Reads the result of a request. A copy from before the lock is asked
/// (`legacy`) only when the slot has none, as it holds no slot.
fn sent(result: std::io::Result<()>, legacy: impl FnOnce() -> bool) -> Sent {
    use std::io::ErrorKind;
    match result {
        Ok(()) => Sent::Taken,
        Err(error) => match error.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                if legacy() {
                    Sent::Older
                } else {
                    Sent::NotRunning
                }
            }
            // Only ZapFast listens in the slot, so a refusal or a silent
            // close comes from a copy older than the request.
            ErrorKind::PermissionDenied | ErrorKind::InvalidData | ErrorKind::UnexpectedEof => {
                Sent::Older
            }
            _ => Sent::Failed(error),
        },
    }
}

/// Whether a copy from before the lock answers `ping` on its fixed port.
/// Unlike [`legacy_instance_answers`], a port held by something that does
/// not answer as ZapFast counts as no copy.
fn legacy_instance_answers_ping(user: Option<&str>) -> bool {
    if TcpListener::bind((Ipv4Addr::LOCALHOST, LEGACY_PORT)).is_ok() {
        return false;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, LEGACY_PORT));
    if another_users_copy(address, user) {
        return false;
    }
    TcpStream::connect_timeout(&address, REPLY_TIME)
        .and_then(|stream| legacy_request(stream, "ping"))
        .is_ok()
}

/// The verbs another launch may send. Anything else is declined.
///
/// `open` carries the whole request, so it is read and held to the same rule
/// [`crate::target::parse`] applies rather than being trusted as it arrives.
fn parse(verb: &str) -> Option<ControlCommand> {
    if let Some(request) = verb.strip_prefix("open ") {
        return crate::target::Request::from_verb(request).map(ControlCommand::OpenChat);
    }
    if let Some(code) = verb.strip_prefix("invite ") {
        // Held to the rule a clicked link meets, not trusted as it arrives.
        let url = format!("https://chat.whatsapp.com/{code}");
        return crate::safety::group_invite_code(&url).map(ControlCommand::OpenInvite);
    }
    if let Some(encoded) = verb.strip_prefix("share ") {
        return crate::target::share_from_verb(encoded).map(ControlCommand::ShareText);
    }
    match verb {
        "show" => Some(ControlCommand::Show),
        "reload-themes" => Some(ControlCommand::ReloadThemes),
        "quit" => Some(ControlCommand::Quit),
        "ping" => Some(ControlCommand::Ping),
        _ => None,
    }
}

/// Asks a running copy that predates the lock to handle `verb`.
fn legacy_instance_answers(verb: &str, user: Option<&str>) -> bool {
    // The port is free, and released at once, when no older copy runs.
    if TcpListener::bind((Ipv4Addr::LOCALHOST, LEGACY_PORT)).is_ok() {
        return false;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, LEGACY_PORT));
    if another_users_copy(address, user) {
        return false;
    }
    legacy_port_holds_a_copy(
        verb,
        TcpStream::connect_timeout(&address, REPLY_TIME),
        legacy_request,
    )
}

/// Whose copies share the slot in `dir`, which only its user can write to.
#[cfg(unix)]
fn user_of(dir: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    Some(std::fs::metadata(dir).ok()?.uid().to_string())
}

#[cfg(not(unix))]
fn user_of(_dir: &Path) -> Option<String> {
    std::env::var("USERNAME")
        .ok()
        .filter(|name| !name.is_empty())
}

/// Whether the copy on the fixed port says it runs for someone other than
/// `user`. The slot is private to each user but the port is shared by the
/// whole computer, so without asking, a second user's launch showed the first
/// user's window and quit (#1110). A copy too old to say counts as ours.
fn another_users_copy(address: SocketAddr, user: Option<&str>) -> bool {
    let Some(user) = user else {
        return false;
    };
    TcpStream::connect_timeout(&address, REQUEST_TIME)
        .and_then(|stream| legacy_ask(stream, WHOSE, REQUEST_TIME))
        .ok()
        .as_deref()
        .and_then(|reply| reply.lines().next())
        .and_then(|line| line.strip_prefix(PREFIX)?.strip_prefix(WHOSE))
        .is_some_and(|theirs| !theirs.trim().is_empty() && theirs.trim() != user)
}

/// What a launch makes of the fixed port it could not bind, given whether a
/// connection to it was accepted. A port nobody listens on holds no copy of
/// ZapFast: Windows reserves whole ranges of ports (WSL2's mirrored
/// networking, Hyper-V's excluded ranges) that no program can bind, and a
/// hidden start that took one for a running copy quit at login (#1120).
fn legacy_port_holds_a_copy(
    verb: &str,
    connected: std::io::Result<TcpStream>,
    ask: impl FnOnce(TcpStream, &str) -> std::io::Result<()>,
) -> bool {
    let Ok(stream) = connected else {
        return false;
    };
    // A background start never runs beside a copy that may be ZapFast,
    // including older ones that do not answer `ping`.
    ask(stream, verb).is_ok() || verb == "ping"
}

/// Sends `verb` the way copies before the lock expect it, and checks the
/// reply.
fn legacy_request(stream: TcpStream, verb: &str) -> std::io::Result<()> {
    let reply = legacy_ask(stream, verb, REPLY_TIME)?;
    if reply.lines().next() == Some(&format!("{PREFIX}{OK}")) {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the port is held by something other than ZapFast",
        ))
    }
}

/// Sends one line to the fixed port and returns whatever comes back.
fn legacy_ask(mut stream: TcpStream, verb: &str, wait: Duration) -> std::io::Result<String> {
    stream.set_read_timeout(Some(wait))?;
    stream.set_write_timeout(Some(wait))?;
    stream.write_all(format!("{PREFIX}{verb}\n").as_bytes())?;
    let mut reply = String::new();
    stream
        .take(LEGACY_REQUEST_LIMIT as u64)
        .read_to_string(&mut reply)?;
    Ok(reply)
}

/// Answers copies that predate the lock (0.15 and earlier), which only look
/// for the fixed port: without a reply they would start beside this one on
/// the same archive and linked device. Only `show` and `ping` are accepted
/// there, as nothing on that port proves who is asking, and they at most
/// bring the window forward. A copy with the lock also asks there whose copy
/// this is, before it takes the answer for its own user's.
/// Failing to listen is never fatal: the error says why, for the log.
fn listen_legacy(
    commands: Queue,
    waker: crate::backend::Waker,
    user: Option<String>,
) -> Result<(), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, LEGACY_PORT))
        .map_err(|error| format!("port {LEGACY_PORT}: {error}"))?;
    std::thread::Builder::new()
        .name("zapfast-legacy-instance".to_owned())
        .spawn(move || serve_legacy(listener, &commands, &waker, user.as_deref()))
        .map(drop)
        .map_err(|error| error.to_string())
}

fn serve_legacy(
    listener: TcpListener,
    commands: &Mutex<Vec<ControlCommand>>,
    waker: &crate::backend::Waker,
    user: Option<&str>,
) {
    for mut stream in listener.incoming().flatten() {
        let line = read_legacy_line(&mut stream);
        let verb = line
            .as_deref()
            .and_then(|line| line.trim_end().strip_prefix(PREFIX));
        if verb == Some(WHOSE) {
            if let Some(user) = user {
                let _ = stream.write_all(format!("{PREFIX}{WHOSE} {user}\n").as_bytes());
            }
            continue;
        }
        let command = verb.and_then(parse);
        if let Some(command @ (ControlCommand::Show | ControlCommand::Ping)) = command {
            let _ = stream.write_all(format!("{PREFIX}{OK}\n").as_bytes());
            commands
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(command);
            waker.wake();
        }
    }
}

/// Reads one line within the size and time limits. Refuses read errors,
/// oversized input, and clients that stall.
fn read_legacy_line(stream: &mut TcpStream) -> Option<String> {
    let deadline = Instant::now() + REQUEST_TIME;
    let mut buffer = [0u8; LEGACY_REQUEST_LIMIT];
    let mut filled = 0;
    loop {
        if filled == buffer.len() {
            return None;
        }
        let left = deadline.checked_duration_since(Instant::now())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => {
                filled += read;
                if buffer[..filled].contains(&b'\n') {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let line = buffer[..filled].split(|&byte| byte == b'\n').next()?;
    String::from_utf8(line.to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_verbs_are_understood() {
        assert_eq!(parse("show"), Some(ControlCommand::Show));
        assert_eq!(parse("ping"), Some(ControlCommand::Ping));
        assert_eq!(parse("reload-themes"), Some(ControlCommand::ReloadThemes));
        assert_eq!(
            parse("open 20123456789@s.whatsapp.net"),
            Some(ControlCommand::OpenChat(crate::target::Request {
                chat: "20123456789@s.whatsapp.net".into(),
                text: None
            }))
        );
        assert_eq!(
            parse("open 20123456789@s.whatsapp.net\tHello%20there"),
            Some(ControlCommand::OpenChat(crate::target::Request {
                chat: "20123456789@s.whatsapp.net".into(),
                text: Some("Hello there".into())
            }))
        );
        assert_eq!(
            parse("invite AbCdEf1234567890XyZ"),
            Some(ControlCommand::OpenInvite("AbCdEf1234567890XyZ".into()))
        );
        assert_eq!(parse("invite ../evil"), None);
        assert_eq!(parse("invite short"), None);
        assert_eq!(
            parse("share Hello%0Ahttps%3A%2F%2Fmaps.example%2Fplace"),
            Some(ControlCommand::ShareText(
                "Hello\nhttps://maps.example/place".into()
            ))
        );
        assert_eq!(parse("share "), None);
        assert_eq!(parse("share %20%0A"), None);
        // A chat this copy would not have opened is declined, not acted on.
        assert_eq!(parse("open 20123456789@lid"), None);
        assert_eq!(parse("open"), None);
        assert_eq!(parse("quit"), Some(ControlCommand::Quit));
        assert_eq!(parse("GET / HTTP/1.1"), None);
        assert_eq!(parse("frobnicate"), None);
        assert_eq!(parse(""), None);
    }

    const INVITE: &str = "invite AbCdEf1234567890XyZ";

    /// What a copy holding the slot was asked for.
    type Seen = Arc<Mutex<Vec<String>>>;

    /// A copy from before `invite` declines it. The launch must not start
    /// beside it, so the copy is asked to show its window instead.
    #[test]
    fn a_copy_that_declines_the_verb_is_brought_forward() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("runtime");
        let seen = Seen::default();
        let record = Arc::clone(&seen);
        let fastframe_instance::Claim::First(older) = slot(&dir).claim("show", move |request| {
            record.lock().unwrap().push(request.to_owned());
            (request == "show").then(|| OK.to_owned())
        }) else {
            panic!("the older copy takes the slot");
        };
        let outcome = acquire(&dir, &crate::backend::Waker::default(), INVITE);
        assert!(matches!(outcome, Outcome::Outdated));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![INVITE.to_owned(), "show".to_owned()]
        );
        drop(older);
    }

    /// A copy that closes the connection on a verb it does not know, without
    /// a reply, is still running: it is asked to show its window too.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_ignores_the_verb_is_brought_forward() {
        use std::io::BufRead;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("runtime");
        std::fs::create_dir_all(&dir).unwrap();
        let lock = std::fs::File::create(dir.join("instance.lock")).unwrap();
        lock.try_lock().expect("the older copy's lock");
        let listener = std::os::unix::net::UnixListener::bind(dir.join("instance.sock")).unwrap();
        let seen = Seen::default();
        let record = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                let mut reader = std::io::BufReader::new(&stream);
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let line = line.trim_end().to_owned();
                if line == "fastsapp:show" {
                    let _ = (&stream).write_all(b"fastsapp:ok\n");
                }
                record.lock().unwrap().push(line);
            }
        });
        let outcome = acquire(&dir, &crate::backend::Waker::default(), INVITE);
        assert!(matches!(outcome, Outcome::Outdated));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.last().map(String::as_str), Some("fastsapp:show"));
        assert!(seen.iter().any(|line| line == &format!("{PREFIX}{INVITE}")));
        drop(lock);
    }

    /// Showing the window is the fallback, so a copy that does not take
    /// `show` or `ping` is not asked again, and one that answers nothing at
    /// all is reported as before.
    #[test]
    fn only_requests_beyond_the_window_fall_back_to_showing_it() {
        let never = || -> bool { panic!("not asked again") };
        assert!(matches!(fall_back("show", never), Outcome::Unanswered));
        assert!(matches!(fall_back("ping", never), Outcome::Unanswered));
        assert!(matches!(fall_back(INVITE, || true), Outcome::Outdated));
        assert!(matches!(fall_back(INVITE, || false), Outcome::Unanswered));
        assert!(matches!(
            fall_back("open 20123456789@s.whatsapp.net", || true),
            Outcome::Outdated
        ));
        assert!(matches!(
            fall_back("share Hello", || true),
            Outcome::Outdated
        ));
    }

    /// A copy from before the lock knows only `show` and `ping`, so anything
    /// else is sent to it as `show`.
    #[test]
    fn older_copies_are_asked_only_what_they_know() {
        assert_eq!(legacy_verb("show"), "show");
        assert_eq!(legacy_verb("ping"), "ping");
        assert_eq!(legacy_verb(INVITE), "show");
        assert_eq!(legacy_verb("open 20123456789@s.whatsapp.net"), "show");
    }

    fn connect(port: u16) -> TcpStream {
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("a connection")
    }

    /// A port that cannot be bound but takes no connection, as one Windows
    /// reserves for WSL2, is no running copy, even for a hidden start (#1120).
    #[test]
    fn a_reserved_legacy_port_does_not_stop_a_hidden_start() {
        let refused = || {
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "nothing listens",
            ))
        };
        let never = |_: TcpStream, _: &str| -> std::io::Result<()> {
            unreachable!("nothing was connected")
        };
        assert!(!legacy_port_holds_a_copy("ping", refused(), never));
        assert!(!legacy_port_holds_a_copy("show", refused(), never));
        // Something that listens but does not answer may be an old copy that
        // does not know `ping`, so a hidden start still stays out of its way.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let silent = |_: TcpStream, _: &str| {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "not ZapFast",
            ))
        };
        assert!(legacy_port_holds_a_copy("ping", Ok(connect(port)), silent));
        assert!(!legacy_port_holds_a_copy("show", Ok(connect(port)), silent));
        assert!(legacy_port_holds_a_copy(
            "show",
            Ok(connect(port)),
            |_, _| Ok(())
        ));
    }

    #[test]
    fn older_copies_may_only_ask_for_the_window() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let commands = Queue::default();
        let queue = Arc::clone(&commands);
        std::thread::spawn(move || {
            serve_legacy(listener, &queue, &crate::backend::Waker::default(), None)
        });
        legacy_request(connect(port), "show").expect("an older launch surfaces this one");
        legacy_request(connect(port), "ping").expect("a background start sees this one");
        assert!(legacy_request(connect(port), "reload-themes").is_err());
        assert_eq!(
            *commands.lock().unwrap(),
            vec![ControlCommand::Show, ControlCommand::Ping]
        );
    }

    /// #1110: the fixed port is shared by every user of the computer, so a
    /// launch asks whose copy holds it before leaving it the request.
    #[test]
    fn another_users_copy_on_the_fixed_port_is_not_ours() {
        let answering = |user: Option<&'static str>| {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                serve_legacy(
                    listener,
                    &Queue::default(),
                    &crate::backend::Waker::default(),
                    user,
                )
            });
            address
        };
        let theirs = answering(Some("1001"));
        assert!(another_users_copy(theirs, Some("1000")));
        assert!(!another_users_copy(theirs, Some("1001")), "our own copy");
        assert!(!another_users_copy(theirs, None), "our user is unknown");
        // A copy from before the question closes without a word, and may be
        // ours, so nothing starts beside it.
        assert!(!another_users_copy(answering(None), Some("1000")));
    }

    /// Sends `line` the way a copy from before fastframe-instance does, with
    /// `token` first on Windows, and returns the raw reply.
    fn raw_request(dir: &Path, line: &str, token: Option<&str>) -> String {
        #[cfg(unix)]
        let mut stream = {
            let _ = token;
            std::os::unix::net::UnixStream::connect(dir.join("instance.sock")).unwrap()
        };
        #[cfg(not(unix))]
        let mut stream = {
            let key = std::fs::read_to_string(dir.join("instance.key")).unwrap();
            let mut key = key.lines();
            let port: u16 = key.next().unwrap().parse().unwrap();
            let written = key.next().unwrap().to_owned();
            let mut stream = connect(port);
            let token = token.map_or(written, str::to_owned);
            stream.write_all(format!("{token}\n").as_bytes()).unwrap();
            stream
        };
        stream.write_all(format!("{line}\n").as_bytes()).unwrap();
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        reply
    }

    /// A second launch reaches the first, whether it is this version or one
    /// from before fastframe-instance, which writes and expects the same
    /// lines: `fastsapp:show` in, `fastsapp:ok` out. Themes reload without a
    /// window. Unknown verbs are declined, and on Windows a wrong token gets
    /// no reply.
    #[test]
    fn a_second_launch_reaches_the_queue_on_the_old_wire() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("runtime");
        let waker = crate::backend::Waker::default();
        let commands = Queue::default();
        let fastframe_instance::Claim::First(first) = claim(&dir, "show", &commands, &waker) else {
            panic!("the first launch takes the slot");
        };

        // A launch of this version.
        let second = claim(&dir, "show", &Queue::default(), &waker);
        assert!(matches!(second, fastframe_instance::Claim::Running(reply) if reply == OK));
        assert!(matches!(send(&dir, "reload-themes"), Sent::Taken));
        assert!(matches!(send(&dir, "quit"), Sent::Taken));
        assert!(
            matches!(send(&dir, "frobnicate"), Sent::Older),
            "a verb this copy does not know is declined"
        );
        assert!(matches!(
            claim(&dir, "frobnicate", &Queue::default(), &waker),
            fastframe_instance::Claim::Declined
        ));

        // A launch of an older version.
        assert_eq!(raw_request(&dir, "fastsapp:show", None), "fastsapp:ok\n");
        assert_eq!(
            raw_request(&dir, "fastsapp:frobnicate", None),
            "fastsapp!declined\n",
            "which an older copy reads as no answer"
        );
        #[cfg(not(unix))]
        assert_eq!(
            raw_request(&dir, "fastsapp:show", Some(&"0".repeat(64))),
            "",
            "a wrong token is refused"
        );

        assert_eq!(
            *commands.lock().unwrap(),
            vec![
                ControlCommand::Show,
                ControlCommand::ReloadThemes,
                ControlCommand::Quit,
                ControlCommand::Show,
            ]
        );
        drop(first);
    }

    /// `zapfast quit` against a copy from before the verb: one that declines
    /// it is left running and reported as older, and nothing new starts.
    #[test]
    fn a_copy_that_declines_quit_is_reported_as_older() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("runtime");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        // The handler of a copy that knows only `show` and `ping`.
        let fastframe_instance::Claim::First(older) = slot(&dir).claim("show", move |request| {
            seen.lock().unwrap().push(request.to_owned());
            matches!(request, "show" | "ping").then(|| OK.to_owned())
        }) else {
            panic!("the older copy takes the slot");
        };
        assert!(matches!(send(&dir, "quit"), Sent::Older));
        assert_eq!(*asked.lock().unwrap(), vec!["quit".to_owned()]);
        drop(older);
    }

    /// Copies from before declining existed close the connection without a
    /// word when they do not know a verb.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_ignores_quit_is_reported_as_older() {
        let home = tempfile::tempdir().unwrap();
        let socket = home.path().join("instance.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let older = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = [0u8; 64];
            let _ = stream.read(&mut line);
        });
        assert!(matches!(send(home.path(), "quit"), Sent::Older));
        older.join().unwrap();
    }

    /// No copy in the slot means none runs, unless a copy from before the
    /// lock answers on its fixed port; anything else that goes wrong is
    /// reported, never read as permission to start.
    #[test]
    fn a_request_reads_who_answered() {
        use std::io::{Error, ErrorKind};
        let none = || Error::from(ErrorKind::NotFound);
        assert!(matches!(sent(Ok(()), || unreachable!()), Sent::Taken));
        assert!(matches!(sent(Err(none()), || false), Sent::NotRunning));
        assert!(matches!(
            sent(Err(ErrorKind::ConnectionRefused.into()), || false),
            Sent::NotRunning
        ));
        assert!(matches!(sent(Err(none()), || true), Sent::Older));
        assert!(matches!(
            sent(Err(ErrorKind::PermissionDenied.into()), || unreachable!()),
            Sent::Older
        ));
        assert!(matches!(
            sent(Err(ErrorKind::TimedOut.into()), || unreachable!()),
            Sent::Failed(_)
        ));
    }
}

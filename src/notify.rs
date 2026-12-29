//! Desktop notifications when the app is hidden, unfocused, or on another chat.
//!
//! Delivery uses the platform notification service. Each notification runs on
//! its own thread because delivery and click handling can block. A click hands
//! back the chat and the message it announced, with the activation token the
//! notification server sent for the window raised in answer.

use crate::settings::NotificationSound;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use fastframe_dock::Badge;
#[cfg(target_os = "windows")]
pub use fastframe_dock::Taskbar;

/// The localized accessible text for the Windows unread overlay.
#[cfg(any(target_os = "windows", test))]
pub fn badge_description(count: u32, locale: crate::i18n::Locale) -> String {
    crate::i18n::ngettext(locale, "{} unread message", "{} unread messages", count)
        .replace("{}", &count.to_string())
}

/// Chat and message a clicked notification opens. The message id travels with
/// the click, so the reader lands on what was announced instead of on the end
/// of the chat. An incoming call has no message: its click only brings the
/// window up, where the call is waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationTarget {
    pub account: crate::model::AccountId,
    pub chat: String,
    pub message: Option<String>,
}

/// The xdg-activation token a notification server sends with a click (GNOME
/// and KDE do), for the window raised in answer. GNOME shows ZapFast as
/// starting until a window is activated with it (#1072). Each is single use.
/// It is never logged: `Debug` leaves it out.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivationToken(String);

impl ActivationToken {
    pub fn new(token: String) -> Self {
        Self(token)
    }
}

impl std::fmt::Debug for ActivationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ActivationToken(..)")
    }
}

/// A clicked notification: what it opens, and the token for the window that
/// comes up for it, when the server sent one.
#[derive(Debug, PartialEq, Eq)]
pub struct Click {
    pub target: NotificationTarget,
    pub activation: Option<ActivationToken>,
}

impl Click {
    fn new(target: NotificationTarget, activation_token: Option<String>) -> Self {
        Self {
            target,
            activation: activation_token
                .filter(|token| !token.is_empty())
                .map(ActivationToken),
        }
    }
}

impl From<NotificationTarget> for Click {
    fn from(target: NotificationTarget) -> Self {
        Self::new(target, None)
    }
}

/// Hands `token` to the next window eframe creates, which activates itself
/// with it on Linux (Wayland and X11), ending the desktop's busy cursor.
///
/// eframe offers no option for it: the apps' egui fork reads
/// `XDG_ACTIVATION_TOKEN` (and `DESKTOP_STARTUP_ID`) as it creates each window,
/// passes it to winit's `with_activation_token`, and clears both. So the token
/// goes through that variable, set just before the window is made.
#[cfg(target_os = "linux")]
pub fn hand_to_next_window(token: ActivationToken) {
    // SAFETY: not provably sound. Writing the environment races with any
    // other thread reading it at the same moment, and ZapFast's runtimes,
    // audio and notification threads keep running while a window is made
    // (none of ZapFast's own code reads or writes the environment there).
    // This is called on the UI thread right before `eframe::run_native`, and
    // eframe itself removes this variable a moment later on the same thread
    // with the same threads running (egui-winit's call to winit's
    // `reset_activation_token_env`), so it adds a write of the kind eframe
    // already makes for every window, not a new hazard. Making it sound needs
    // a window option for the token in the egui fork.
    unsafe { std::env::set_var("XDG_ACTIVATION_TOKEN", token.0) };
}

/// The key a call's notification waits under, apart from the chat's message
/// notifications: answering a call takes back its own notification and leaves
/// a message that arrived meanwhile on the desktop.
fn call_key(chat: &str) -> String {
    format!("call:{chat}")
}

/// Notifications that may still wait for a click. Each one waiting holds a
/// thread, a runtime, and a D-Bus connection, about five file descriptors,
/// and the desktop may never say it closed: KDE Plasma files notifications
/// that arrive during Do Not Disturb (on by default while sharing the screen)
/// straight into its history without a signal. Without a limit they piled up
/// until the process ran out of descriptors and aborted.
const WAITING_LIMIT: usize = 32;

/// How long a chat stays quiet after a notification when its notifications
/// are limited. Opening the chat ends the wait early.
const THROTTLE_WINDOW: Duration = Duration::from_secs(10 * 60);

/// How long any chat stays quiet after a notification, so several messages in
/// quick succession make one sound and one banner, not one each. Opening the
/// chat ends the wait early.
pub(crate) const BURST_WINDOW: Duration = Duration::from_secs(5);

/// How long a chat stays quiet after it shows a notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quiet {
    /// Not at all: a mention of us or a reply to us in a group, which neither
    /// starts nor uses a wait.
    Never,
    /// For a burst of messages.
    Burst,
    /// For `THROTTLE_WINDOW`: the chat's repeat notifications are limited.
    Limited,
}

impl Quiet {
    fn window(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::Burst => Some(BURST_WINDOW),
            Self::Limited => Some(THROTTLE_WINDOW),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ThrottleEntry {
    /// Stable identity so failure cleanup still finds a moved entry.
    id: u64,
    at: Instant,
}

#[derive(Default)]
struct ThrottleState {
    next_id: u64,
    entries: std::collections::HashMap<(String, String), ThrottleEntry>,
}

type Throttle = Arc<Mutex<ThrottleState>>;

type PendingByAccountChat =
    std::collections::HashMap<(String, String), Vec<(u64, tokio::sync::oneshot::Sender<Stop>)>>;

/// How a notification stops waiting for a click.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// The chat was read: take the notification off the desktop.
    Close,
    /// Newer notifications took its place: leave it on the desktop, but stop
    /// waiting, so a click on it no longer opens the chat.
    Release,
}

/// What a notification still to be shown was told meanwhile: `None` when its
/// chat was read (don't show it), else whether it may wait for a click. A
/// notification released in a burst before it appeared is still shown.
fn before_showing(cancelled: &mut tokio::sync::oneshot::Receiver<Stop>) -> Option<bool> {
    match cancelled.try_recv() {
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Some(true),
        Ok(Stop::Release) => Some(false),
        Ok(Stop::Close) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => None,
    }
}

/// Cancellation is registered before delivery starts, so reading a chat while
/// its notification is still being delivered cannot leave a stale notification.
#[derive(Default)]
pub struct Notifications {
    pending: PendingByAccountChat,
    /// Order of registration, so the oldest waiting notification is released first.
    registered: u64,
    /// When each chat last showed a notification. Shared so a failed
    /// delivery, which happens on the notification's own thread, can undo it.
    throttle: Throttle,
    /// What unit tests would have shown, recorded instead of shown on the
    /// desktop. Always empty outside tests.
    pub shown: Vec<Shown>,
}

/// A notification a unit test asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub body: String,
    pub picture: Option<PathBuf>,
    pub sound: NotificationSound,
}

impl Notifications {
    /// Moves a merged chat's waiting notifications and its quiet period to
    /// the chat the privacy id resolved to, so a click still opens a chat
    /// that exists and the merged chat is not notified twice.
    pub fn rename(&mut self, account: &crate::model::AccountId, from: &str, to: &str) {
        let account = account.as_str().to_owned();
        for (source, target) in [
            (from.to_owned(), to.to_owned()),
            (call_key(from), call_key(to)),
        ] {
            if let Some(entries) = self.pending.remove(&(account.clone(), source)) {
                self.pending
                    .entry((account.clone(), target))
                    .or_default()
                    .extend(entries);
            }
        }
        let mut throttle = self.throttle.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(moved) = throttle.entries.remove(&(account.clone(), from.to_owned())) {
            throttle
                .entries
                .entry((account, to.to_owned()))
                .and_modify(|latest| {
                    if moved.at > latest.at || (moved.at == latest.at && moved.id > latest.id) {
                        *latest = moved;
                    }
                })
                .or_insert(moved);
        }
    }

    fn register(
        &mut self,
        account: &crate::model::AccountId,
        chat: &str,
    ) -> tokio::sync::oneshot::Receiver<Stop> {
        self.pending.retain(|_, entries| {
            entries.retain(|(_, entry)| !entry.is_closed());
            !entries.is_empty()
        });
        while self.pending.values().map(Vec::len).sum::<usize>() >= WAITING_LIMIT {
            self.release_oldest();
        }
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        self.registered += 1;
        self.pending
            .entry((account.as_str().to_owned(), chat.to_owned()))
            .or_default()
            .push((self.registered, cancel));
        cancelled
    }

    fn release_oldest(&mut self) {
        let oldest = self
            .pending
            .iter()
            .flat_map(|(key, entries)| entries.iter().map(move |(order, _)| (*order, key)))
            .min()
            .map(|(order, key)| (order, key.clone()));
        let Some((order, key)) = oldest else {
            return;
        };
        if let Some(entries) = self.pending.get_mut(&key) {
            if let Some(index) = entries.iter().position(|(entry, _)| *entry == order) {
                let (_, cancel) = entries.remove(index);
                let _ = cancel.send(Stop::Release);
            }
            if entries.is_empty() {
                self.pending.remove(&key);
            }
        }
    }

    pub fn clear(&mut self, account: &crate::model::AccountId, chat: &str) {
        if let Some(entries) = self
            .pending
            .remove(&(account.as_str().to_owned(), chat.to_owned()))
        {
            for (_, cancel) in entries {
                let _ = cancel.send(Stop::Close);
            }
        }
    }

    /// Takes back a call's notification, and only that one.
    pub fn clear_call(&mut self, account: &crate::model::AccountId, chat: &str) {
        self.clear(account, &call_key(chat));
    }

    /// Whether a notification for this chat may be shown at `now`. Unless
    /// `quiet` is [`Quiet::Never`], the chat is allowed once, then refused for
    /// the quiet window counted from the message that was allowed;
    /// refused messages do not extend the wait. The wait starts here, so a
    /// burst of messages shows one notification; [`Self::show`] ends it again
    /// if the desktop then fails to show that notification.
    pub fn allow(
        &self,
        account: &crate::model::AccountId,
        chat: &str,
        now: Instant,
        quiet: Quiet,
    ) -> bool {
        let Some(window) = quiet.window() else {
            return true;
        };
        let key = (account.as_str().to_owned(), chat.to_owned());
        let mut throttle = self.throttle.lock().unwrap_or_else(|p| p.into_inner());
        // Every chat that notifies leaves an entry. None can matter past the
        // longest window, whichever window the chat's next message uses.
        throttle
            .entries
            .retain(|_, last| now.saturating_duration_since(last.at) < THROTTLE_WINDOW);
        if throttle
            .entries
            .get(&key)
            .is_some_and(|last| now.saturating_duration_since(last.at) < window)
        {
            return false;
        }
        throttle.next_id = throttle.next_id.wrapping_add(1);
        let id = throttle.next_id;
        throttle.entries.insert(key, ThrottleEntry { id, at: now });
        true
    }

    /// Lets the chat's next message notify at once, because the chat was looked at.
    pub fn reset_throttle(&self, account: &crate::model::AccountId, chat: &str) {
        self.throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .remove(&(account.as_str().to_owned(), chat.to_owned()));
    }

    /// Ends the wait the chat has now, unless a newer one has replaced it by
    /// the time the returned function runs.
    fn undo_throttle(
        &self,
        account: &crate::model::AccountId,
        chat: &str,
    ) -> Box<dyn FnOnce() + Send> {
        let account = account.as_str().to_owned();
        let key = (account.clone(), chat.to_owned());
        let throttle = Arc::clone(&self.throttle);
        let token = throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .get(&key)
            .map(|entry| entry.id);
        Box::new(move || {
            let Some(token) = token else {
                return;
            };
            let mut throttle = throttle.lock().unwrap_or_else(|p| p.into_inner());
            throttle.entries.retain(|(entry_account, _), entry| {
                !(entry_account == &account && entry.id == token)
            });
        })
    }

    /// Moves every wait back by `by`, as if that much time had passed.
    #[cfg(test)]
    pub fn elapse(&self, by: Duration) {
        for last in self
            .throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .values_mut()
        {
            last.at = last.at.checked_sub(by).unwrap_or(last.at);
        }
    }

    pub fn clear_account(&mut self, account: &crate::model::AccountId) {
        let account = account.as_str();
        self.throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries
            .retain(|(id, _), _| id != account);
        let keys: Vec<_> = self
            .pending
            .keys()
            .filter(|(id, _)| id == account)
            .cloned()
            .collect();
        for key in keys {
            if let Some(entries) = self.pending.remove(&key) {
                for (_, cancel) in entries {
                    let _ = cancel.send(Stop::Close);
                }
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.pending.clear();
    }

    /// Shows a notification; platform delivery runs outside the interface thread.
    #[expect(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        locale: crate::i18n::Locale,
        title: String,
        body: String,
        picture: Option<PathBuf>,
        sound: NotificationSound,
        target: NotificationTarget,
        opened: Arc<Mutex<Vec<Click>>>,
        wake: impl Fn() + Send + 'static,
        waits: bool,
    ) {
        let key = match target.message {
            Some(_) => target.chat.clone(),
            None => call_key(&target.chat),
        };
        let cancelled = self.register(&target.account, &key);
        // The chat's wait ends again if the desktop does not show this.
        let failed: Box<dyn FnOnce() + Send> = if waits {
            self.undo_throttle(&target.account, &target.chat)
        } else {
            Box::new(|| {})
        };
        if cfg!(test) {
            self.shown.push(Shown {
                title,
                body,
                picture,
                sound,
            });
            return;
        }
        let undo = Arc::new(Mutex::new(Some(failed)));
        let undo_spawn = Arc::clone(&undo);
        let spawned = std::thread::Builder::new()
            .name("notification".into())
            .spawn(move || {
                let failed = move || {
                    if let Some(undo) = undo_spawn.lock().unwrap_or_else(|p| p.into_inner()).take()
                    {
                        undo();
                    }
                };
                if !played_by_notification(&sound) {
                    play_sound(sound.clone());
                }
                deliver(
                    locale,
                    &title,
                    &body,
                    picture.as_deref(),
                    &sound,
                    target,
                    opened,
                    wake,
                    cancelled,
                    failed,
                )
            });
        if let Err(error) = spawned {
            log::debug!("no thread for a notification: {error}");
            if let Some(undo) = undo.lock().unwrap_or_else(|p| p.into_inner()).take() {
                undo();
            }
        }
    }
}

/// Pidgin's message and alert sounds (GPL-2.0, see `assets/sounds/README.md`).
const RECEIVE: &[u8] = include_bytes!("../assets/sounds/receive.wav");
const ALERT: &[u8] = include_bytes!("../assets/sounds/alert.wav");

/// Whether the notification itself plays the sound, instead of ZapFast. On
/// macOS a sound the notification plays is silenced along with the banner by
/// Do Not Disturb, Focus, and the app's notification settings, so Pidgin's
/// sounds go with it when the application bundle carries them.
fn sound_file(sound: &NotificationSound) -> Option<&'static str> {
    match sound {
        NotificationSound::Receive => Some("zapfast-receive.wav"),
        NotificationSound::Alert => Some("zapfast-alert.wav"),
        _ => None,
    }
}

fn played_by_notification(sound: &NotificationSound) -> bool {
    sound_file(sound).is_some_and(fastframe_notifications::bundled_sound_exists)
}

fn native_sound(sound: &NotificationSound) -> fastframe_notifications::Sound {
    use fastframe_notifications::Sound;
    if *sound == NotificationSound::System {
        Sound::Default
    } else if let Some(name) =
        sound_file(sound).filter(|name| fastframe_notifications::bundled_sound_exists(name))
    {
        Sound::Named(name.into())
    } else {
        Sound::Silent
    }
}

/// Plays a notification sound on its own thread, for notifications and
/// their preview in Settings. System sounds and silence play nothing here.
pub fn play_sound(sound: NotificationSound) {
    let source: Box<dyn Fn() -> std::io::Result<Box<dyn ReadSeek>> + Send> = match sound {
        NotificationSound::Receive => Box::new(|| Ok(Box::new(std::io::Cursor::new(RECEIVE)))),
        NotificationSound::Alert => Box::new(|| Ok(Box::new(std::io::Cursor::new(ALERT)))),
        NotificationSound::Custom(path) => Box::new(move || {
            Ok(Box::new(std::io::BufReader::new(std::fs::File::open(
                &path,
            )?)))
        }),
        NotificationSound::System | NotificationSound::None => return,
    };
    let spawned = std::thread::Builder::new()
        .name("notification-sound".into())
        .spawn(move || {
            let played = (|| -> Result<(), String> {
                let reader = source().map_err(|error| error.to_string())?;
                let decoder = rodio::Decoder::new(reader).map_err(|error| error.to_string())?;
                let device = crate::audio::open_output(None)?;
                let player = rodio::Player::connect_new(device.mixer());
                player.append(decoder);
                // Not `sleep_until_end`: a stream that keeps failing plays nothing, so the
                // sound would never end and the stream would stay open (#507).
                while !player.empty() {
                    if device.failed() {
                        return Err("the sound output failed".to_owned());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Ok(())
            })();
            if let Err(error) = played {
                log::debug!("notification sound not played: {error}");
            }
        });
    if let Err(error) = spawned {
        log::debug!("no thread for a notification sound: {error}");
    }
}

trait ReadSeek: std::io::Read + std::io::Seek + Send + Sync {}
impl<T: std::io::Read + std::io::Seek + Send + Sync> ReadSeek for T {}

/// The title and body of a notification while the app lock is on, or with
/// notification content turned off, which name neither the chat nor the
/// sender and carry none of the message. The body has a context of its own:
/// without one, catalogs gave it the composer placeholder's translation
/// ("Type a message").
pub fn locked_lines(locale: crate::i18n::Locale) -> (String, String) {
    (
        "ZapFast".to_owned(),
        // Translators: the body of a notification that hides who wrote and
        // what: a message has arrived.
        crate::i18n::pgettext(locale, "notification", "New message").into_owned(),
    )
}

/// Builds the notification title and body, including the group sender.
pub fn lines(
    locale: crate::i18n::Locale,
    chat_name: &str,
    is_group: bool,
    sender: &str,
    summary: &str,
    account: Option<&str>,
) -> (String, String) {
    // Filled in one pass: a name that reads like a placeholder of the text
    // around it is put in as it is.
    let body = if is_group {
        crate::a11y::fill(
            &crate::i18n::gettext(locale, "{sender}: {summary}"),
            &[("sender", sender), ("summary", summary)],
        )
    } else {
        summary.to_owned()
    };
    let title = match account {
        Some(account) => crate::a11y::fill(
            &crate::i18n::gettext(locale, "{chat_name} · {account}"),
            &[("chat_name", chat_name), ("account", account)],
        ),
        None => chat_name.to_owned(),
    };
    (title, body)
}

/// The bundle identifier packaging/macos gives the app.
const MACOS_BUNDLE_ID: &str = "me.paolino.fastsapp";

/// The identity notifications are sent under. macOS refuses a client whose
/// identity is not the running bundle's before it asks for permission, so a
/// mismatch leaves the app out of Notification Center: no banners, no sound,
/// and no Dock badge. Elsewhere it is the app id the desktop entry and the
/// Windows shortcuts use.
fn notification_app_id() -> &'static str {
    if cfg!(target_os = "macos") {
        MACOS_BUNDLE_ID
    } else {
        "me.paolino.zapfast"
    }
}

/// Fastframe owns the platform adapters and one bounded native worker. This
/// thread only keeps ZapFast's account-scoped cancellation and click routing.
#[expect(clippy::too_many_arguments)]
fn deliver(
    locale: crate::i18n::Locale,
    title: &str,
    body: &str,
    picture: Option<&std::path::Path>,
    sound: &NotificationSound,
    target: NotificationTarget,
    opened: Arc<Mutex<Vec<Click>>>,
    wake: impl Fn() + Send + 'static,
    mut cancelled: tokio::sync::oneshot::Receiver<Stop>,
    failed: impl FnOnce(),
) {
    use fastframe_notifications::{App, Client, Event, Notification};
    static CLIENT: std::sync::OnceLock<Result<Client, fastframe_notifications::Error>> =
        std::sync::OnceLock::new();
    let Some(may_wait) = before_showing(&mut cancelled) else {
        return;
    };
    let client = match CLIENT.get_or_init(|| {
        Client::new(
            App::new(notification_app_id(), "ZapFast")
                .desktop_entry("zapfast")
                .icon("zapfast")
                // ZapFast's green, the theme's accent, behind the logo on
                // Windows toasts, so Windows 11's dark theme leaves it as drawn.
                .logo(
                    include_bytes!("../packaging/macos/icon-1024.png"),
                    [0x00, 0xa8, 0x84],
                ),
        )
    }) {
        Ok(client) => client,
        Err(_) => {
            failed();
            return;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            failed();
            return;
        }
    };
    runtime.block_on(async {
        // Retain the existing permission request on first notification. The
        // framework rechecks OS settings without caching a permission denial.
        if let Err(error) = client.request_permission().await {
            log::debug!("native notification permission unavailable: {error}");
            failed();
            return;
        }
        // Reading the chat during a permission prompt must suppress delivery.
        let may_wait = if may_wait {
            let Some(wait) = before_showing(&mut cancelled) else { return; };
            wait
        } else { false };
        let mut notification = Notification::new(title).body(body).category("im.received").sound(native_sound(sound)).action("default", crate::i18n::gettext(locale, "Open").as_ref());
        if let Some(picture) = picture { notification = notification.image(picture); }
        let (events, mut responses) = tokio::sync::mpsc::unbounded_channel();
        let handle = match client.show_with(notification, move |event| { let _ = events.send(event); }) {
            Ok(handle) => handle,
            Err(error) => { log::debug!("native notification unavailable: {error}"); failed(); return; }
        };
        loop {
            tokio::select! {
                biased;
                stop = &mut cancelled, if may_wait => {
                    if stop != Ok(Stop::Release) { handle.close(); }
                    return;
                }
                response = responses.recv() => match response {
                    Some(Event::Shown) if may_wait => {},
                    Some(Event::Shown) => return,
                    Some(Event::Activated { activation_token }) => {
                        opened.lock().unwrap_or_else(|p| p.into_inner()).push(Click::new(target, activation_token));
                        wake();
                        return;
                    }
                    Some(Event::Failed(error)) => { log::debug!("native notification unavailable: {error}"); failed(); return; }
                    _ => return,
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    /// Notifications on macOS need the bundle's own identifier, or the
    /// system never asks for permission.
    #[test]
    fn the_macos_notification_identity_is_the_bundle_identifier() {
        let plist = include_str!("../packaging/macos/Info.plist");
        let key = "<key>CFBundleIdentifier</key>";
        let after = &plist[plist.find(key).expect("Info.plist names the bundle") + key.len()..];
        let value = after
            .trim_start()
            .strip_prefix("<string>")
            .and_then(|rest| rest.split_once("</string>"))
            .map(|(value, _)| value);
        assert_eq!(value, Some(super::MACOS_BUNDLE_ID));
        #[cfg(target_os = "macos")]
        assert_eq!(super::notification_app_id(), super::MACOS_BUNDLE_ID);
    }

    #[test]
    fn badge_description_agrees_with_the_count() {
        use crate::i18n::Locale;
        assert_eq!(
            super::badge_description(1, Locale::English),
            "1 unread message"
        );
        assert_eq!(
            super::badge_description(3, Locale::English),
            "3 unread messages"
        );
    }

    use super::*;
    use crate::model::AccountId;

    fn account(id: &str) -> AccountId {
        AccountId(id.into())
    }
    #[test]
    fn native_sound_preserves_system_sound_and_silence() {
        assert_eq!(
            native_sound(&NotificationSound::System),
            fastframe_notifications::Sound::Default
        );
        assert_eq!(
            native_sound(&NotificationSound::None),
            fastframe_notifications::Sound::Silent
        );
    }

    #[test]
    fn the_bundle_script_ships_every_built_in_sound() {
        let script = include_str!("../packaging/macos/bundle.sh");
        for sound in [NotificationSound::Receive, NotificationSound::Alert] {
            assert!(script.contains(sound_file(&sound).expect("bundled sound")));
        }
        assert_eq!(
            sound_file(&NotificationSound::Custom("/a.wav".into())),
            None
        );
    }

    #[test]
    fn the_windows_shortcut_uses_the_notification_identity() {
        let installer = include_str!("../packaging/windows/zapfast.iss");
        let shortcuts: Vec<_> = installer
            .lines()
            .filter(|line| {
                line.starts_with("Name: \"{autoprograms}")
                    || line.starts_with("Name: \"{autodesktop}")
            })
            .collect();
        assert_eq!(shortcuts.len(), 2);
        for shortcut in shortcuts {
            assert!(shortcut.contains("AppUserModelID: \"me.paolino.zapfast\""));
        }
    }

    /// A privacy-id chat that merges takes its waiting notifications and its
    /// quiet period to the chat that remains, so a click opens a chat that
    /// exists and the merged chat is not notified twice.
    #[test]
    fn renaming_a_merged_chat_moves_its_waiting_notifications() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let _message = notifications.register(&one, "9@lid");
        let _call = notifications.register(&one, &call_key("9@lid"));
        let now = Instant::now();
        assert!(notifications.allow(&one, "9@lid", now, Quiet::Limited));

        notifications.rename(&one, "9@lid", "1@s.whatsapp.net");

        let mut keys: Vec<_> = notifications.pending.keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                ("1".to_owned(), "1@s.whatsapp.net".to_owned()),
                ("1".to_owned(), call_key("1@s.whatsapp.net")),
            ]
        );
        let throttle = notifications.throttle.lock().unwrap();
        assert!(
            throttle
                .entries
                .contains_key(&("1".to_owned(), "1@s.whatsapp.net".to_owned()))
        );
        assert!(
            !throttle
                .entries
                .contains_key(&("1".to_owned(), "9@lid".to_owned()))
        );
    }

    /// Answering a call takes back its own notification and leaves a
    /// message that arrived while it rang on the desktop.
    #[test]
    fn answering_a_call_leaves_its_chats_message_notifications_alone() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut message = notifications.register(&one, "a");
        let mut call = notifications.register(&one, &call_key("a"));
        notifications.clear_call(&one, "a");
        assert_eq!(call.try_recv(), Ok(Stop::Close));
        assert_eq!(
            message.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
    }

    #[test]
    fn reading_cancels_delivered_and_pending_notifications_for_only_that_chat() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut first = notifications.register(&one, "a");
        let mut second = notifications.register(&one, "a");
        let mut other = notifications.register(&one, "b");
        notifications.clear(&one, "a");
        assert_eq!(first.try_recv(), Ok(Stop::Close));
        assert_eq!(second.try_recv(), Ok(Stop::Close));
        assert_eq!(
            other.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        let mut next = notifications.register(&one, "a");
        assert_eq!(
            next.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        notifications.clear_all();
        assert!(other.try_recv().is_err());
        assert_eq!(
            next.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
    }

    #[test]
    fn a_limited_chat_notifies_once_then_waits_ten_minutes() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Limited));
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(1), Quiet::Limited));
        // Refused messages do not push the end of the wait back.
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(599), Quiet::Limited));
        assert!(notifications.allow(&one, "a", start + THROTTLE_WINDOW, Quiet::Limited));
        assert!(!notifications.allow(&one, "a", start + THROTTLE_WINDOW, Quiet::Limited));
    }

    #[test]
    fn a_burst_of_messages_notifies_once() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Burst));
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(1), Quiet::Burst));
        // Refused messages do not push the end of the wait back.
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(4), Quiet::Burst));
        assert!(notifications.allow(&one, "a", start + BURST_WINDOW, Quiet::Burst));
        // Another chat's burst is its own.
        assert!(notifications.allow(&one, "b", start + BURST_WINDOW, Quiet::Burst));
    }

    #[test]
    fn a_limited_chat_waits_longer_than_a_burst() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Burst));
        assert!(!notifications.allow(&one, "a", start + BURST_WINDOW, Quiet::Limited));
        assert!(notifications.allow(&one, "a", start + BURST_WINDOW, Quiet::Burst));
    }

    #[test]
    fn a_wait_past_the_longest_window_is_forgotten() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Burst));
        assert!(notifications.allow(&one, "b", start + Duration::from_secs(1), Quiet::Limited));
        assert!(notifications.allow(&one, "c", start + THROTTLE_WINDOW, Quiet::Burst));
        let throttle = notifications.throttle.lock().unwrap();
        assert!(!throttle.entries.contains_key(&("1".into(), "a".into())));
        assert!(throttle.entries.contains_key(&("1".into(), "b".into())));
        assert!(throttle.entries.contains_key(&("1".into(), "c".into())));
    }

    #[test]
    fn a_notification_that_was_not_shown_does_not_start_the_wait() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Limited));
        let undo = notifications.undo_throttle(&one, "a");
        undo();
        assert!(notifications.allow(&one, "a", start, Quiet::Limited));

        // A wait that has since been replaced is left alone.
        let undo = notifications.undo_throttle(&one, "a");
        notifications.reset_throttle(&one, "a");
        let later = start + THROTTLE_WINDOW;
        assert!(notifications.allow(&one, "a", later, Quiet::Limited));
        undo();
        assert!(!notifications.allow(&one, "a", later, Quiet::Limited));

        // Even a replacement at the exact same instant keeps its own identity.
        let undo = notifications.undo_throttle(&one, "a");
        notifications.reset_throttle(&one, "a");
        assert!(notifications.allow(&one, "a", later, Quiet::Limited));
        undo();
        assert!(!notifications.allow(&one, "a", later, Quiet::Limited));
    }

    #[test]
    fn failed_delivery_clears_a_moved_throttle_without_dropping_a_newer_one() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let t0 = Instant::now();

        // Single and chained renames keep failure cleanup attached.
        assert!(notifications.allow(&one, "9@lid", t0, Quiet::Limited));
        let undo = notifications.undo_throttle(&one, "9@lid");
        notifications.rename(&one, "9@lid", "10@lid");
        notifications.rename(&one, "10@lid", "1@s.whatsapp.net");
        undo();
        assert!(notifications.allow(&one, "1@s.whatsapp.net", t0, Quiet::Limited));

        // A newer wait on the destination survives cleanup of the older alias.
        assert!(notifications.allow(&one, "11@lid", t0, Quiet::Limited));
        let undo = notifications.undo_throttle(&one, "11@lid");
        assert!(notifications.allow(
            &one,
            "2@s.whatsapp.net",
            t0 + Duration::from_secs(1),
            Quiet::Limited
        ));
        notifications.rename(&one, "11@lid", "2@s.whatsapp.net");
        undo();
        assert!(!notifications.allow(
            &one,
            "2@s.whatsapp.net",
            t0 + Duration::from_secs(2),
            Quiet::Limited
        ));
    }

    #[test]
    fn unlimited_chats_always_notify_and_leave_no_state() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Never));
        assert!(notifications.allow(&one, "a", start, Quiet::Never));
        assert!(notifications.throttle.lock().unwrap().entries.is_empty());
    }

    #[test]
    fn opening_a_chat_lets_its_next_message_notify() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, Quiet::Limited));
        assert!(notifications.allow(&one, "b", start, Quiet::Limited));
        notifications.reset_throttle(&one, "a");
        assert!(notifications.allow(&one, "a", start, Quiet::Limited));
        assert!(!notifications.allow(&one, "b", start, Quiet::Limited));
    }

    #[test]
    fn the_wait_is_kept_per_account_and_chat() {
        let mut notifications = Notifications::default();
        let start = Instant::now();
        assert!(notifications.allow(&account("1"), "a", start, Quiet::Limited));
        assert!(notifications.allow(&account("2"), "a", start, Quiet::Limited));
        assert!(notifications.allow(&account("1"), "b", start, Quiet::Limited));
        assert!(!notifications.allow(&account("1"), "a", start, Quiet::Limited));
        notifications.clear_account(&account("1"));
        assert!(notifications.allow(&account("1"), "a", start, Quiet::Limited));
        assert!(!notifications.allow(&account("2"), "a", start, Quiet::Limited));
        // Locking the app closes notifications but keeps the waits.
        notifications.clear_all();
        assert!(!notifications.allow(&account("2"), "a", start, Quiet::Limited));
    }

    #[test]
    fn expired_notifications_do_not_accumulate() {
        let mut notifications = Notifications::default();
        drop(notifications.register(&account("1"), "a"));
        let _next = notifications.register(&account("1"), "b");
        assert!(
            !notifications
                .pending
                .contains_key(&("1".into(), "a".into()))
        );
    }

    #[test]
    fn the_oldest_waiting_notification_is_released_without_closing_it() {
        use tokio::sync::oneshot::error::TryRecvError;
        let mut notifications = Notifications::default();
        let mut waiting: Vec<_> = (0..WAITING_LIMIT)
            .map(|index| notifications.register(&account("1"), &format!("chat {}", index % 3)))
            .collect();
        let mut newest = notifications.register(&account("1"), "chat 0");
        assert_eq!(waiting[0].try_recv(), Ok(Stop::Release));
        for later in &mut waiting[1..] {
            assert_eq!(later.try_recv(), Err(TryRecvError::Empty));
        }
        assert_eq!(newest.try_recv(), Err(TryRecvError::Empty));
        let count: usize = notifications.pending.values().map(Vec::len).sum();
        assert_eq!(count, WAITING_LIMIT);

        // Reading a chat still closes what is left of it.
        notifications.clear(&account("1"), "chat 0");
        assert_eq!(newest.try_recv(), Ok(Stop::Close));
        assert_eq!(waiting[3].try_recv(), Ok(Stop::Close));
        assert_eq!(waiting[1].try_recv(), Err(TryRecvError::Empty));
    }

    /// A burst past the limit releases notifications that have not appeared
    /// yet: they are still shown, only not waited on. A read chat's are not.
    #[test]
    fn a_notification_released_before_it_appears_is_still_shown() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut first = notifications.register(&one, "a");
        let mut read = notifications.register(&one, "b");
        let _waiting: Vec<_> = (0..WAITING_LIMIT - 1)
            .map(|index| notifications.register(&one, &format!("chat {index}")))
            .collect();
        notifications.clear(&one, "b");
        assert_eq!(before_showing(&mut first), Some(false));
        assert_eq!(before_showing(&mut read), None);
        let mut fresh = notifications.register(&one, "c");
        assert_eq!(before_showing(&mut fresh), Some(true));
    }

    #[test]
    fn finished_notifications_do_not_count_against_the_limit() {
        let mut notifications = Notifications::default();
        for index in 0..WAITING_LIMIT * 2 {
            drop(notifications.register(&account("1"), &format!("chat {index}")));
        }
        let mut waiting: Vec<_> = (0..WAITING_LIMIT)
            .map(|index| notifications.register(&account("1"), &format!("chat {index}")))
            .collect();
        for receiver in &mut waiting {
            assert_eq!(
                receiver.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            );
        }
    }

    /// Shows a test notification with an optional cached picture:
    /// `cargo test --all-features shows_one -- --ignored --nocapture`.
    #[test]
    #[ignore = "shows a real notification"]
    fn shows_one_on_this_desktop() {
        let picture = std::fs::read_dir(crate::paths::AppDirs::discover().avatar_cache_dir())
            .ok()
            .and_then(|entries| entries.flatten().map(|entry| entry.path()).next());
        let mut notifications = Notifications::default();
        notifications.show(
            crate::i18n::Locale::default(),
            "Ada Lovelace".into(),
            "A test from ZapFast, with a picture".into(),
            picture,
            NotificationSound::System,
            NotificationTarget {
                account: crate::model::AccountId::first(),
                chat: "test".into(),
                message: Some("test-message".into()),
            },
            Default::default(),
            || {},
            false,
        );
        std::thread::sleep(std::time::Duration::from_secs(2));
    }

    #[test]
    fn a_click_carries_its_activation_token_without_showing_it() {
        let target = NotificationTarget {
            account: crate::model::AccountId::first(),
            chat: "1@s.whatsapp.net".into(),
            message: Some("m1".into()),
        };
        let click = Click::new(target.clone(), Some("gnome-shell/ZapFast/42".into()));
        assert_eq!(click.target, target);
        assert_eq!(
            click.activation,
            Some(ActivationToken::new("gnome-shell/ZapFast/42".into()))
        );
        assert!(
            !format!("{click:?}").contains("gnome-shell"),
            "the token is never logged"
        );
        assert_eq!(
            Click::new(target.clone(), Some(String::new())).activation,
            None
        );
        assert_eq!(Click::from(target).activation, None);
    }

    #[test]
    fn reading_one_account_leaves_the_same_chat_on_another() {
        let mut notifications = Notifications::default();
        let first = account("1");
        let second = account("2");
        let mut theirs = notifications.register(&second, "shared");
        notifications.clear(&first, "shared");
        assert_eq!(
            theirs.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        notifications.clear(&second, "shared");
        assert_eq!(theirs.try_recv(), Ok(Stop::Close));
    }

    #[test]
    fn a_hidden_notification_says_new_message_in_every_language() {
        use crate::i18n::Locale;
        for (locale, body) in [
            (Locale::English, "New message"),
            (Locale::PortugueseBrazil, "Nova mensagem"),
            (Locale::PortuguesePortugal, "Nova mensagem"),
            (Locale::German, "Neue Nachricht"),
            (Locale::Spanish, "Mensaje nuevo"),
            (Locale::Italian, "Nuovo messaggio"),
            (Locale::French, "Nouveau message"),
            (Locale::Russian, "Новое сообщение"),
            (Locale::ChineseSimplified, "新消息"),
            (Locale::ChineseTraditional, "新訊息"),
            (Locale::Turkish, "Yeni mesaj"),
            (Locale::Indonesian, "Pesan baru"),
        ] {
            assert_eq!(locked_lines(locale).1, body, "{locale:?}");
        }
    }

    #[test]
    fn a_group_names_the_sender_and_a_chat_does_not() {
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "Rust Berlin",
                true,
                "Mira",
                "Save me a seat",
                None,
            ),
            ("Rust Berlin".to_owned(), "Mira: Save me a seat".to_owned())
        );
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "Ada Lovelace",
                false,
                "Ada Lovelace",
                "Photo",
                Some("Work"),
            )
            .0,
            "Ada Lovelace · Work"
        );
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "Ada Lovelace",
                false,
                "Ada Lovelace",
                "Photo",
                None,
            ),
            ("Ada Lovelace".to_owned(), "Photo".to_owned())
        );
    }

    /// A name is put in as it is, even when it reads like a placeholder of
    /// the text around it.
    #[test]
    fn a_name_that_reads_like_a_placeholder_is_put_in_as_it_is() {
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "{account}",
                true,
                "{summary}",
                "Hello",
                Some("Work"),
            ),
            ("{account} · Work".to_owned(), "{summary}: Hello".to_owned())
        );
    }
}
